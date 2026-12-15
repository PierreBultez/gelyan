//! The two jobs of the import (`product-csv-import.md` §7), on the dedicated
//! `catalog_import` queue:
//!
//! - `catalog_import.analyse_check`: the analysis after the upload (`analysing →
//!   awaiting_mapping`) and the dry-run check after the mappings (`checking → checked`);
//! - `catalog_import.apply`: pass 1 (products, 100 SKUs per batch) then pass 2 (configurable
//!   links, 20 parents per batch). Each batch is one short transaction committed with its
//!   checkpoint; the job works in time slices and re-enqueues itself, under a lease stored in
//!   `catalog_imports` so two workers never apply the same import.
//!
//! Logs carry the import id, counters and codes only: never a cell value or a file path.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::sync::{Arc, Mutex};
use std::time::{Duration as StdDuration, Instant};

use async_trait::async_trait;
use gelyan_ext::MediaStorage;
use gelyan_types::{GelyanError, Money};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use super::context::{ImportContext, load_saved_mappings};
use super::csv_stream::ImportCsvReader;
use super::existing::{ExistingProduct, load_existing, slugs_taken};
use super::files::{self, ImportFileStore};
use super::images::{ImageStore, Sha256Digest, SharedImageStore, stage_for_product, with_store};
use super::links::{ChildInfo, ParentInfo, plan_links};
use super::magento::{self, Cell, ColumnIndex, SourceProductType, col};
use super::model::{
    CATALOG_IMPORT_QUEUE, CREATED_SAMPLE_SIZE, CatalogImportLimits, CreatedProductLink, DateFormat,
    ErrorHandling, ImportCheckpoint, ImportCounts, ImportMappings, ImportOptions, ImportStatus,
    JOB_TYPE_CATALOG_IMPORT_ANALYSE_CHECK, JOB_TYPE_CATALOG_IMPORT_APPLY, MappingKind,
    MappingNeeds, PASS1_BATCH_SKUS, PASS2_BATCH_PARENTS, PREVIEW_PRODUCTS, PreviewProduct,
    ReportCode, Severity,
};
use super::plan::{OptionRegistry, Planner};
use super::report::{
    ReportBuffer, ReportEntry, SeverityTotals, append_jsonl, quote, truncate_jsonl,
    write_report_csv,
};
use super::resolve::{Desired, ResolveEnv, ResolveState, resolve};
use super::scan::{GroupScanner, ScanStop, SkuGroup, scan_stop_entry};
use super::write::{BatchCreated, WriteOutcome, WriteStats, try_activate, write_product};
use super::zip_images::ArchiveProblem;
use crate::invoicing::db_err;
use crate::media::{StagedProductMedia, delete_blobs};
use crate::variants::{VariantAxisInput, attach_product_variants_tx, set_product_variant_axes_tx};
use crate::worker::{AsyncJobHandler, ClaimedAsyncJob, enqueue_async_job_on};

/// Configuration and shared resources of the import jobs.
#[derive(Clone)]
pub struct CatalogImportRuntime {
    pub pool: PgPool,
    pub files: ImportFileStore,
    pub media: Arc<dyn MediaStorage>,
    pub limits: CatalogImportLimits,
    /// Work done by one apply job before it re-enqueues itself.
    pub slice: StdDuration,
    /// Lease of one apply worker, renewed at every batch.
    pub lease: StdDuration,
    /// Testing only: fail the apply job after this many committed batches (crash injection).
    pub fail_after_batches: Option<u64>,
}

impl CatalogImportRuntime {
    #[must_use]
    pub fn new(pool: PgPool, files: ImportFileStore, media: Arc<dyn MediaStorage>) -> Self {
        Self {
            pool,
            files,
            media,
            limits: CatalogImportLimits::default(),
            slice: StdDuration::from_secs(60),
            lease: StdDuration::from_secs(15 * 60),
            fail_after_batches: None,
        }
    }
}

/// `async_jobs` handler of both job types.
pub struct CatalogImportJobHandler {
    pub runtime: Arc<CatalogImportRuntime>,
}

#[async_trait]
impl AsyncJobHandler for CatalogImportJobHandler {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        let id = job
            .payload
            .get("import_id")
            .and_then(serde_json::Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| GelyanError::Validation {
                code: "invalid_job_payload".to_owned(),
                message: "catalog import job without import_id".to_owned(),
                fields: BTreeMap::new(),
            })?;
        match job.job_type.as_str() {
            JOB_TYPE_CATALOG_IMPORT_ANALYSE_CHECK => self.runtime.run_analyse_check(id).await,
            JOB_TYPE_CATALOG_IMPORT_APPLY => self.runtime.run_apply(id).await,
            _ => Ok(()),
        }
    }
}

/// Job payload of an import.
#[must_use]
pub fn job_payload(id: Uuid) -> serde_json::Value {
    serde_json::json!({ "import_id": id.to_string() })
}

/// One row of `catalog_imports` as the jobs need it.
#[derive(Debug, Clone)]
pub(crate) struct ImportRow {
    pub id: Uuid,
    pub status: ImportStatus,
    pub has_zip: bool,
    pub options: ImportOptions,
    pub mappings: ImportMappings,
    #[allow(dead_code)]
    pub needs: MappingNeeds,
    pub counts: ImportCounts,
    pub checkpoint: Option<ImportCheckpoint>,
}

pub(crate) async fn load_row(pool: &PgPool, id: Uuid) -> Result<Option<ImportRow>, GelyanError> {
    let Some(r) = sqlx::query!(
        r#"
        SELECT id, status, images_storage_key, options, mappings, mapping_needs, counts, checkpoint
        FROM catalog_imports WHERE id = $1
        "#,
        id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    else {
        return Ok(None);
    };
    Ok(Some(ImportRow {
        id: r.id,
        status: ImportStatus::parse(&r.status)?,
        has_zip: r.images_storage_key.is_some(),
        options: serde_json::from_value(r.options).unwrap_or_default(),
        mappings: serde_json::from_value(r.mappings).unwrap_or_default(),
        needs: serde_json::from_value(r.mapping_needs).unwrap_or_default(),
        counts: serde_json::from_value(r.counts).unwrap_or_default(),
        checkpoint: r.checkpoint.and_then(|c| serde_json::from_value(c).ok()),
    }))
}

fn to_json<T: serde::Serialize>(v: &T) -> Result<serde_json::Value, GelyanError> {
    serde_json::to_value(v).map_err(|e| GelyanError::Internal {
        message: format!("catalog import serialization failed: {e}"),
    })
}

/// Result of an apply slice.
enum SliceEnd {
    Done,
    Continue,
    Stopped,
    /// Status changed under us (cancel) or the lease was taken over.
    Lost,
}

/// Products of one pass-1 batch, after planning.
struct PlannedBatch {
    desired: Vec<Desired>,
    report: ReportBuffer,
    failed: u64,
    last_sku: Option<String>,
    groups: u64,
}

impl CatalogImportRuntime {
    fn csv_path(&self, id: Uuid) -> std::path::PathBuf {
        self.files.file(id, files::CSV_FILE)
    }

    fn zip_path(&self, row: &ImportRow) -> Option<std::path::PathBuf> {
        row.has_zip
            .then(|| self.files.file(row.id, files::ZIP_FILE))
    }

    fn open_scanner(&self, id: Uuid) -> Result<GroupScanner<File>, ScanStop> {
        let reader = ImportCsvReader::open(&self.csv_path(id)).map_err(ScanStop::Csv)?;
        Ok(GroupScanner::new(reader, self.limits.max_csv_rows))
    }

    async fn open_images(&self, row: &ImportRow) -> Result<SharedImageStore, ArchiveProblem> {
        let zip = self.zip_path(row);
        let work = self.files.work_dir(row.id);
        let store = tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&work).map_err(|_| ArchiveProblem::Unreadable)?;
            ImageStore::open(zip.as_deref(), work)
        })
        .await
        .map_err(|_| ArchiveProblem::Unreadable)??;
        Ok(Arc::new(Mutex::new(store)))
    }

    // ----------------------------------------------------------------------------------------
    // analyse_check
    // ----------------------------------------------------------------------------------------

    /// Run the analysis or the check, depending on the status.
    pub async fn run_analyse_check(&self, id: Uuid) -> Result<(), GelyanError> {
        let Some(row) = load_row(&self.pool, id).await? else {
            return Ok(());
        };
        match row.status {
            ImportStatus::Uploaded => {
                if !self
                    .transition(id, ImportStatus::Uploaded, ImportStatus::Analysing)
                    .await?
                {
                    return Ok(());
                }
                self.analyse_or_fail(&row).await
            }
            ImportStatus::Analysing => self.analyse_or_fail(&row).await,
            ImportStatus::Checking => match self.check(&row).await {
                Ok(()) => Ok(()),
                Err(err) => {
                    tracing::error!(import_id = %id, error = %err, "catalog import check failed");
                    self.fail(id, ImportStatus::Checking, "check_failed").await
                }
            },
            _ => Ok(()),
        }
    }

    /// An unexpected error during the analysis (database, report I/O) fails the import, as
    /// the check does, instead of leaving it open and blocking every other import.
    async fn analyse_or_fail(&self, row: &ImportRow) -> Result<(), GelyanError> {
        match self.analyse(row).await {
            Ok(()) => Ok(()),
            Err(err) => {
                tracing::error!(import_id = %row.id, error = %err, "catalog import analysis failed");
                self.fail(row.id, ImportStatus::Analysing, "analysis_failed")
                    .await
            }
        }
    }

    async fn transition(
        &self,
        id: Uuid,
        from: ImportStatus,
        to: ImportStatus,
    ) -> Result<bool, GelyanError> {
        let done = sqlx::query!(
            r#"
            UPDATE catalog_imports
            SET status = $3,
                finished_at = CASE WHEN $4 THEN now() ELSE finished_at END
            WHERE id = $1 AND status = $2
            "#,
            id,
            from.as_str(),
            to.as_str(),
            to.is_final(),
        )
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(done.rows_affected() == 1)
    }

    async fn fail(&self, id: Uuid, from: ImportStatus, code: &str) -> Result<(), GelyanError> {
        sqlx::query!(
            r#"
            UPDATE catalog_imports
            SET status = 'failed', failure_code = $3, finished_at = now(),
                lease_owner = NULL, lease_expires_at = NULL
            WHERE id = $1 AND status = $2
            "#,
            id,
            from.as_str(),
            code,
        )
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    /// Write a fresh report made of `entries` (file-level failures).
    fn write_fresh_report(&self, id: Uuid, entries: &[ReportEntry]) -> Result<u64, GelyanError> {
        let jsonl = self.files.file(id, files::REPORT_JSONL_FILE);
        truncate_jsonl(&jsonl, 0)?;
        append_jsonl(&jsonl, entries)
    }

    #[allow(clippy::too_many_lines)]
    async fn analyse(&self, row: &ImportRow) -> Result<(), GelyanError> {
        let id = row.id;
        let csv = self.csv_path(id);
        let max_rows = self.limits.max_csv_rows;
        let outcome = tokio::task::spawn_blocking(move || analyse_file(&csv, max_rows))
            .await
            .map_err(|e| GelyanError::Internal {
                message: format!("analysis task failed: {e}"),
            })?;
        let analysis = match outcome {
            Ok(a) => a,
            Err(stop) => {
                let entry = scan_stop_entry(&stop);
                self.write_fresh_report(id, std::slice::from_ref(&entry))?;
                let counts = ImportCounts {
                    errors: 1,
                    ..ImportCounts::default()
                };
                sqlx::query!(
                    "UPDATE catalog_imports SET counts = $2 WHERE id = $1",
                    id,
                    to_json(&counts)?
                )
                .execute(&self.pool)
                .await
                .map_err(db_err)?;
                tracing::info!(import_id = %id, code = entry.code.as_str(), "catalog import file refused");
                return self
                    .fail(id, ImportStatus::Analysing, entry.code.as_str())
                    .await;
            }
        };
        if let Err(problem) = self.open_images(row).await {
            let entry = ReportEntry::new(
                Severity::Error,
                ReportCode::ArchiveInvalid,
                None,
                None,
                None,
                archive_problem_fr(problem),
            );
            self.write_fresh_report(id, std::slice::from_ref(&entry))?;
            tracing::info!(import_id = %id, "catalog import image archive refused");
            return self
                .fail(
                    id,
                    ImportStatus::Analysing,
                    ReportCode::ArchiveInvalid.as_str(),
                )
                .await;
        }

        let ctx = ImportContext::load(&self.pool).await?;
        let saved = load_saved_mappings(&self.pool).await?;
        let mappings = ctx.prefill_mappings(&analysis.needs, &saved);
        let mut options = ImportOptions::default();
        if let Some(d) = analysis.date_format {
            options.date_format = d;
        }
        let target_channel = mappings
            .website
            .values()
            .next()
            .and_then(|id| ctx.channels.get(id))
            .or_else(|| ctx.channels.values().next());
        if let Some(ch) = target_channel {
            options.prices_include_tax = ch.default_tax_included;
        }
        let counts = ImportCounts {
            rows: analysis.rows,
            skus: analysis.skus,
            configurable_parents: analysis.parents,
            ..ImportCounts::default()
        };
        // A fresh, empty report: the check fills it.
        self.write_fresh_report(id, &[])?;
        let updated = sqlx::query!(
            r#"
            UPDATE catalog_imports
            SET status = 'awaiting_mapping', mapping_needs = $2, mappings = $3, options = $4,
                counts = $5
            WHERE id = $1 AND status = 'analysing'
            "#,
            id,
            to_json(&analysis.needs)?,
            to_json(&mappings)?,
            to_json(&options)?,
            to_json(&counts)?,
        )
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        tracing::info!(
            import_id = %id,
            rows = analysis.rows,
            skus = analysis.skus,
            moved = updated.rows_affected(),
            "catalog import analysed"
        );
        Ok(())
    }

    // ----------------------------------------------------------------------------------------
    // Dry-run check
    // ----------------------------------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    async fn check(&self, row: &ImportRow) -> Result<(), GelyanError> {
        let id = row.id;
        let started = Instant::now();
        let ctx = ImportContext::load(&self.pool).await?;
        let images = match self.open_images(row).await {
            Ok(s) => s,
            Err(_) => {
                return self
                    .fail(id, ImportStatus::Checking, "archive_invalid")
                    .await;
            }
        };
        let jsonl = self.files.file(id, files::REPORT_JSONL_FILE);
        truncate_jsonl(&jsonl, 0)?;
        let mut scanner = match self.open_scanner(id) {
            Ok(s) => s,
            Err(stop) => {
                let entry = scan_stop_entry(&stop);
                self.write_fresh_report(id, std::slice::from_ref(&entry))?;
                return self
                    .fail(id, ImportStatus::Checking, entry.code.as_str())
                    .await;
            }
        };
        let columns = scanner.columns().clone();
        let planner = Planner {
            ctx: &ctx,
            options: &row.options,
            mappings: &row.mappings,
            columns: &columns,
        };
        let env = ResolveEnv {
            ctx: &ctx,
            options: &row.options,
            now: OffsetDateTime::now_utc(),
        };
        let mut registry = OptionRegistry::default();
        let mut state = ResolveState::default();
        let mut grouped = ReportBuffer::default();
        let mut totals = SeverityTotals::default();
        let mut counts = ImportCounts {
            rows: row.counts.rows,
            skus: row.counts.skus,
            configurable_parents: row.counts.configurable_parents,
            ..ImportCounts::default()
        };
        let mut preview_candidates: Vec<(Desired, String)> = Vec::new();
        let mut children: HashMap<String, ChildInfo> = HashMap::new();
        let mut parents: Vec<(ParentInfo, Vec<magento::VariationGroup>)> = Vec::new();
        let mut file_error = false;

        loop {
            let (groups, stop) = read_batch(&mut scanner, PASS1_BATCH_SKUS);
            if let Some(stop) = stop {
                let entry = scan_stop_entry(&stop);
                totals.add(&entry);
                append_jsonl(&jsonl, &[entry])?;
                file_error = true;
                break;
            }
            if groups.is_empty() {
                break;
            }
            let mut batch = self
                .plan_batch(
                    &groups,
                    &planner,
                    &env,
                    &mut registry,
                    &mut state,
                    &images,
                    &columns,
                )
                .await?;
            counts.failed += batch.failed;
            for d in batch.desired.drain(..) {
                if d.is_new() {
                    counts.created += 1;
                } else if d.has_changes() {
                    counts.updated += 1;
                } else {
                    counts.unchanged += 1;
                }
                counts.images_added += d.images.len() as u64;
                if !d.activate && !d.blockers.is_empty() {
                    batch
                        .report
                        .push(imported_as_draft(&d, &d.blockers.join(", ")));
                }
                match d.kind {
                    SourceProductType::Simple | SourceProductType::Virtual => {
                        children.insert(
                            d.sku.clone(),
                            ChildInfo {
                                id: d.existing_id,
                                product_type: d.kind.gelyan_type().unwrap_or("simple").to_owned(),
                                attribute_set_id: d.attribute_set_id,
                                parent_id: d.parent_id,
                                attributes: d.attributes.clone(),
                            },
                        );
                    }
                    _ => {}
                }
                if preview_candidates.len() < PREVIEW_PRODUCTS && d.preview_price.is_some() {
                    let name = d
                        .translations
                        .first()
                        .map(|t| t.name.clone())
                        .unwrap_or_default();
                    preview_candidates.push((d.clone(), name));
                }
            }
            // Configurable parents of the batch, for the link check.
            for g in groups.iter().filter(|g| g.is_valid()) {
                if let Some((info, vars)) = parent_of_group(g, &columns, &row.mappings, &ctx) {
                    parents.push((info, vars));
                }
            }
            counts.processed_skus += batch.groups;
            for e in &batch.report.entries {
                totals.add(e);
            }
            append_jsonl(&jsonl, &batch.report.entries)?;
            grouped.absorb(ReportBuffer {
                entries: Vec::new(),
                grouped: std::mem::take(&mut batch.report.grouped),
            });
        }

        // Pass 2 check: children from the file, then from the catalogue.
        if !file_error && !parents.is_empty() {
            let missing: Vec<String> = parents
                .iter()
                .flat_map(|(_, g)| g.iter().map(|v| v.child_sku.clone()))
                .filter(|s| !children.contains_key(s))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let mut conn = self.pool.acquire().await.map_err(db_err)?;
            for chunk in missing.chunks(500) {
                let found = load_existing(&mut conn, chunk).await?;
                for (sku, e) in found {
                    children.insert(sku, child_info(&e));
                }
            }
            let parent_skus: Vec<String> = parents.iter().map(|(p, _)| p.sku.clone()).collect();
            let mut parent_existing = HashMap::new();
            for chunk in parent_skus.chunks(500) {
                parent_existing.extend(load_existing(&mut conn, chunk).await?);
            }
            drop(conn);
            let mut report = ReportBuffer::default();
            // Options planned in pass 1 exist when pass 2 runs for real.
            let mut link_ctx = ctx.clone();
            registry.extend_context(&mut link_ctx, row.options.export_language);
            for (mut info, groups) in parents {
                if let Some(e) = parent_existing.get(&info.sku) {
                    info.id = Some(e.id);
                    info.axis_attribute_ids.clone_from(&e.axis_attribute_ids);
                    for c in children.values_mut() {
                        if c.id.is_some_and(|cid| e.variant_children.contains(&cid)) {
                            c.parent_id = Some(e.id);
                        }
                    }
                }
                if let Some(plan) = plan_links(
                    &info,
                    &groups,
                    &children,
                    &link_ctx,
                    &row.options,
                    &mut report,
                ) {
                    counts.variants_linked += plan.attach.len() as u64;
                }
            }
            for e in &report.entries {
                totals.add(e);
            }
            append_jsonl(&jsonl, &report.entries)?;
        }

        counts.categories_created = state.planned_categories.len() as u64;
        counts.options_created = registry.planned() as u64;
        let grouped_entries: Vec<ReportEntry> = grouped.grouped.into_values().collect();
        for e in &grouped_entries {
            totals.add(e);
        }
        counts.errors = totals.errors;
        counts.warnings = totals.warnings;
        counts.infos = totals.infos;
        let writable = counts.created + counts.updated + counts.unchanged;
        counts.can_apply = !file_error
            && writable > 0
            && match row.options.error_handling {
                ErrorHandling::StopOnError => {
                    counts.errors <= u64::from(row.options.allowed_errors)
                }
                ErrorHandling::SkipErrors => true,
            };
        write_grouped(&self.files, id, &grouped_entries)?;

        let preview = self
            .preview(&ctx, &row.options, &preview_candidates)
            .await?;
        let moved = sqlx::query!(
            r#"
            UPDATE catalog_imports
            SET status = 'checked', counts = $2, preview = $3, checkpoint = NULL
            WHERE id = $1 AND status = 'checking'
            "#,
            id,
            to_json(&counts)?,
            to_json(&preview)?,
        )
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        tracing::info!(
            import_id = %id,
            created = counts.created,
            updated = counts.updated,
            unchanged = counts.unchanged,
            errors = counts.errors,
            elapsed_ms = started.elapsed().as_millis() as u64,
            moved = moved.rows_affected(),
            "catalog import checked"
        );
        Ok(())
    }

    /// Plan and resolve one batch of groups (shared by the check and pass 1).
    #[allow(clippy::too_many_arguments)]
    async fn plan_batch(
        &self,
        groups: &[SkuGroup],
        planner: &Planner<'_>,
        env: &ResolveEnv<'_>,
        registry: &mut OptionRegistry,
        state: &mut ResolveState,
        images: &SharedImageStore,
        columns: &ColumnIndex,
    ) -> Result<PlannedBatch, GelyanError> {
        let mut report = ReportBuffer::default();
        let mut failed = 0_u64;
        let skus: Vec<String> = groups
            .iter()
            .filter(|g| g.is_valid())
            .map(|g| g.sku.clone())
            .collect();
        let existing = {
            let mut conn = self.pool.acquire().await.map_err(db_err)?;
            load_existing(&mut conn, &skus).await?
        };
        // Unread columns: one grouped warning per column (§3.3 "never one per row").
        for g in groups {
            for row in &g.rows {
                for (pos, name) in columns.unread_columns() {
                    if row.fields.get(pos).is_some_and(|v| !v.trim().is_empty()) {
                        report.push_grouped(ReportEntry::new(
                            Severity::Warning,
                            ReportCode::ColumnIgnored,
                            Some(row.line),
                            None,
                            Some(&name),
                            format!("La colonne {} n'est pas importée par Gelyan.", quote(&name)),
                        ));
                    }
                }
            }
        }
        let mut plans = Vec::new();
        for g in groups {
            if !g.is_valid() {
                for e in &g.errors {
                    report.push(e.clone());
                }
                failed += 1;
                continue;
            }
            let plan = planner.plan(&g.sku, &g.rows, existing.get(&g.sku), registry, &mut report);
            plans.push(plan);
        }
        // Digest every image of the batch once, on the blocking pool.
        let paths: Vec<String> = plans
            .iter()
            .flat_map(|p| p.images.iter().map(|i| i.path.clone()))
            .collect();
        if !paths.is_empty() {
            with_store(images, move |s| s.prepare(&paths)).await?;
        }
        let empty = HashMap::new();
        let mut desired = Vec::new();
        for plan in &plans {
            match resolve(
                plan,
                existing.get(&plan.sku),
                env,
                state,
                Some(images),
                &empty,
                &mut report,
            )? {
                Some(d) => desired.push(d),
                None => failed += 1,
            }
        }
        // Slugs used by other products already in the catalogue.
        let pairs: Vec<(Uuid, String)> = desired
            .iter()
            .flat_map(|d| d.translations.iter().map(|t| (t.store_id, t.slug.clone())))
            .collect();
        let taken = {
            let mut conn = self.pool.acquire().await.map_err(db_err)?;
            slugs_taken(&mut conn, &pairs).await?
        };
        desired.retain(|d| {
            let conflict = d.translations.iter().find_map(|t| {
                taken
                    .get(&(t.store_id, t.slug.clone()))
                    .filter(|other| **other != d.sku)
                    .map(|other| (t.slug.clone(), other.clone()))
            });
            if let Some((slug, other)) = conflict {
                report.push(ReportEntry::new(
                    Severity::Error,
                    ReportCode::UrlKeyConflict,
                    Some(d.line),
                    Some(&d.sku),
                    Some(col::URL_KEY),
                    format!(
                        "La clé d'URL « {slug} » est déjà utilisée par le produit {} dans la même boutique.",
                        quote(&other)
                    ),
                ));
                failed += 1;
                false
            } else {
                true
            }
        });
        Ok(PlannedBatch {
            desired,
            report,
            failed,
            last_sku: groups.last().map(|g| g.sku.clone()),
            groups: groups.len() as u64,
        })
    }

    async fn preview(
        &self,
        ctx: &ImportContext,
        options: &ImportOptions,
        candidates: &[(Desired, String)],
    ) -> Result<Vec<PreviewProduct>, GelyanError> {
        let mut out = Vec::new();
        if candidates.is_empty() {
            return Ok(out);
        }
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        for (d, name) in candidates {
            let Some((ch_id, amount)) = d.preview_price else {
                continue;
            };
            let Some(ch) = ctx.channels.get(&ch_id) else {
                continue;
            };
            let locale = ch
                .store_ids
                .first()
                .and_then(|s| ctx.stores.get(s))
                .map_or("fr-FR", |s| s.locale.as_str());
            let imported = Money::new(amount, ch.currency)
                .display_for_locale_with_minor_units(locale, ch.minor_units);
            let displayed_amount = if options.prices_include_tax == ch.default_tax_included {
                amount
            } else {
                let rate = crate::pricing::resolve_channel_default_vat_rate_for_class_tx(
                    &mut tx,
                    d.tax_class_id,
                    ch_id,
                )
                .await?;
                crate::pricing::convert_tax_basis(
                    amount,
                    ch.default_tax_included,
                    rate,
                    ch.minor_units,
                )
            };
            out.push(PreviewProduct {
                sku: d.sku.clone(),
                name: name.clone(),
                channel_code: ch.code.clone(),
                imported_price_display: imported,
                imported_tax_included: options.prices_include_tax,
                displayed_price_display: Money::new(displayed_amount, ch.currency)
                    .display_for_locale_with_minor_units(locale, ch.minor_units),
                displayed_tax_included: ch.default_tax_included,
                is_new: d.is_new(),
            });
        }
        tx.rollback().await.map_err(db_err)?;
        Ok(out)
    }

    // ----------------------------------------------------------------------------------------
    // Apply
    // ----------------------------------------------------------------------------------------

    /// Run one time slice of the apply job.
    pub async fn run_apply(&self, id: Uuid) -> Result<(), GelyanError> {
        let Some(row) = load_row(&self.pool, id).await? else {
            return Ok(());
        };
        if row.status != ImportStatus::Importing {
            return Ok(());
        }
        let token = Uuid::now_v7();
        let lease_secs = i64::try_from(self.lease.as_secs()).unwrap_or(900);
        let acquired = sqlx::query_scalar!(
            r#"
            UPDATE catalog_imports
            SET lease_owner = $2, lease_expires_at = now() + make_interval(secs => $3)
            WHERE id = $1 AND status = 'importing'
              AND (lease_owner IS NULL OR lease_expires_at < now())
            RETURNING id
            "#,
            id,
            token,
            lease_secs as f64,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        if acquired.is_none() {
            tracing::info!(import_id = %id, "catalog import apply skipped: lease held");
            return Ok(());
        }
        match self.apply_slice(&row, token).await {
            Ok(SliceEnd::Continue) => {
                let mut tx = self.pool.begin().await.map_err(db_err)?;
                let released = sqlx::query!(
                    r#"
                    UPDATE catalog_imports SET lease_owner = NULL, lease_expires_at = NULL
                    WHERE id = $1 AND status = 'importing' AND lease_owner = $2
                    "#,
                    id,
                    token,
                )
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
                if released.rows_affected() == 1 {
                    enqueue_async_job_on(
                        &mut tx,
                        CATALOG_IMPORT_QUEUE,
                        JOB_TYPE_CATALOG_IMPORT_APPLY,
                        &job_payload(id),
                        3,
                    )
                    .await?;
                }
                tx.commit().await.map_err(db_err)?;
                Ok(())
            }
            Ok(SliceEnd::Done | SliceEnd::Stopped | SliceEnd::Lost) => Ok(()),
            Err(err) => {
                tracing::error!(import_id = %id, error = %err, "catalog import apply failed; resumable");
                sqlx::query!(
                    r#"
                    UPDATE catalog_imports
                    SET status = 'failed', failure_code = 'import_interrupted', finished_at = now(),
                        lease_owner = NULL, lease_expires_at = NULL
                    WHERE id = $1 AND status = 'importing' AND lease_owner = $2
                    "#,
                    id,
                    token,
                )
                .execute(&self.pool)
                .await
                .map_err(db_err)?;
                Ok(())
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn apply_slice(&self, row: &ImportRow, token: Uuid) -> Result<SliceEnd, GelyanError> {
        let id = row.id;
        let started = Instant::now();
        let jsonl = self.files.file(id, files::REPORT_JSONL_FILE);
        let mut cp = row.checkpoint.clone().unwrap_or(ImportCheckpoint {
            pass: 1,
            ..ImportCheckpoint::default()
        });
        let mut counts = row.counts.clone();
        truncate_jsonl(&jsonl, cp.report_offset)?;
        let mut ctx = ImportContext::load(&self.pool).await?;
        let images = self
            .open_images(row)
            .await
            .map_err(|_| GelyanError::Internal {
                message: "image archive unreadable".to_owned(),
            })?;
        let mut scanner = self.open_scanner(id).map_err(|_| GelyanError::Internal {
            message: "import file unreadable".to_owned(),
        })?;
        let columns = scanner.columns().clone();

        if cp.pass == 1 {
            // Skip the groups already committed (the scanner still records their SKUs).
            let mut skipped = 0_u64;
            while skipped < cp.next_group {
                match scanner.next_group() {
                    Ok(Some(_)) => skipped += 1,
                    Ok(None) => break,
                    Err(_) => break,
                }
            }
            let mut registry = OptionRegistry::default();
            let mut state = ResolveState::default();
            loop {
                let (groups, stop) = read_batch(&mut scanner, PASS1_BATCH_SKUS);
                if stop.is_some() {
                    return Err(GelyanError::Internal {
                        message: "import file changed since the check".to_owned(),
                    });
                }
                if groups.is_empty() {
                    cp.pass = 2;
                    cp.next_group = 0;
                    break;
                }
                let env = ResolveEnv {
                    ctx: &ctx,
                    options: &row.options,
                    now: OffsetDateTime::now_utc(),
                };
                let planner = Planner {
                    ctx: &ctx,
                    options: &row.options,
                    mappings: &row.mappings,
                    columns: &columns,
                };
                let batch = self
                    .plan_batch(
                        &groups,
                        &planner,
                        &env,
                        &mut registry,
                        &mut state,
                        &images,
                        &columns,
                    )
                    .await?;
                let created = match self
                    .write_batch(
                        row,
                        token,
                        &ctx,
                        batch,
                        &images,
                        &mut cp,
                        &mut counts,
                        &jsonl,
                    )
                    .await?
                {
                    BatchEnd::Committed(created) => created,
                    BatchEnd::Stopped => return Ok(SliceEnd::Stopped),
                    BatchEnd::Lost => return Ok(SliceEnd::Lost),
                };
                created.commit_into(&mut ctx);
                if let Some(n) = self.fail_after_batches
                    && cp.batches_committed >= n
                {
                    return Err(GelyanError::Internal {
                        message: "injected failure after committed batch".to_owned(),
                    });
                }
                if started.elapsed() >= self.slice {
                    return Ok(SliceEnd::Continue);
                }
            }
        }

        // Pass 2: configurable links.
        let mut scanner = self.open_scanner(id).map_err(|_| GelyanError::Internal {
            message: "import file unreadable".to_owned(),
        })?;
        let mut ordinal = 0_u64;
        let mut batch: Vec<(ParentInfo, Vec<magento::VariationGroup>)> = Vec::new();
        loop {
            let next = scanner.next_group().map_err(|_| GelyanError::Internal {
                message: "import file changed since the check".to_owned(),
            })?;
            let end = next.is_none();
            if let Some(g) = next
                && g.is_valid()
                && let Some(p) = parent_of_group(&g, &columns, &row.mappings, &ctx)
            {
                if ordinal >= cp.next_group {
                    batch.push(p);
                }
                ordinal += 1;
            }
            if batch.len() >= PASS2_BATCH_PARENTS || (end && !batch.is_empty()) {
                match self
                    .link_batch(
                        row,
                        token,
                        &ctx,
                        std::mem::take(&mut batch),
                        &mut cp,
                        &mut counts,
                        &jsonl,
                        ordinal,
                    )
                    .await?
                {
                    BatchEnd::Committed(_) => {}
                    BatchEnd::Stopped => return Ok(SliceEnd::Stopped),
                    BatchEnd::Lost => return Ok(SliceEnd::Lost),
                }
                if !end && started.elapsed() >= self.slice {
                    return Ok(SliceEnd::Continue);
                }
            }
            if end {
                break;
            }
        }
        self.finish(row, token, &cp, &mut counts, false).await
    }

    /// Write one pass-1 batch: images first (outside the transaction), then one transaction
    /// with a savepoint per SKU, the report lines and the checkpoint.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    async fn write_batch(
        &self,
        row: &ImportRow,
        token: Uuid,
        ctx: &ImportContext,
        mut batch: PlannedBatch,
        images: &SharedImageStore,
        cp: &mut ImportCheckpoint,
        counts: &mut ImportCounts,
        jsonl: &std::path::Path,
    ) -> Result<BatchEnd, GelyanError> {
        let id = row.id;
        let planned_errors = batch.report.error_count();
        let errors_so_far = cp.row_errors + grouped_errors(&cp.grouped);
        if row.options.error_handling == ErrorHandling::StopOnError
            && errors_so_far + planned_errors > u64::from(row.options.allowed_errors)
        {
            // Stop before writing this batch (§7 "Stop on error").
            batch.report.push(ReportEntry::new(
                Severity::Error,
                ReportCode::ImportStopped,
                batch.desired.first().map(|d| d.line),
                None,
                None,
                format!(
                    "Import arrêté : plus de {} erreurs. Les lots précédents sont enregistrés ; corrigez le fichier puis importez-le à nouveau.",
                    row.options.allowed_errors
                ),
            ));
            counts.failed += batch.failed + batch.desired.len() as u64;
            counts.stopped_early = true;
            self.commit_report_only(row, token, batch.report, cp, counts, jsonl)
                .await?;
            let mut c = counts.clone();
            return match self.finish(row, token, cp, &mut c, true).await? {
                SliceEnd::Lost => Ok(BatchEnd::Lost),
                _ => Ok(BatchEnd::Stopped),
            };
        }

        // Encode each distinct image once per import, then copy it under each product.
        let positions: Vec<usize> = batch
            .desired
            .iter()
            .flat_map(|d| d.images.iter().map(|i| i.entry_pos))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let usable: HashMap<usize, bool> = if positions.is_empty() {
            HashMap::new()
        } else {
            with_store(images, move |s| {
                positions
                    .iter()
                    .map(|p| (*p, s.ensure_encoded(*p).unwrap_or(false)))
                    .collect()
            })
            .await?
        };
        let work_dir = self.files.work_dir(id);
        let mut product_ids: HashMap<String, Uuid> = HashMap::new();
        let mut staged: HashMap<String, HashMap<Sha256Digest, StagedProductMedia>> = HashMap::new();
        let mut blobs: HashMap<String, Vec<String>> = HashMap::new();
        for d in &mut batch.desired {
            let pid = d.existing_id.unwrap_or_else(Uuid::now_v7);
            product_ids.insert(d.sku.clone(), pid);
            let mut kept = Vec::new();
            for img in std::mem::take(&mut d.images) {
                if !usable.get(&img.entry_pos).copied().unwrap_or(false) {
                    batch.report.push(ReportEntry::new(
                        Severity::Warning,
                        ReportCode::ImageInvalid,
                        Some(d.line),
                        Some(&d.sku),
                        None,
                        "Une image n'a pas pu être lue comme image : le produit est importé sans elle.",
                    ));
                    continue;
                }
                match stage_for_product(&work_dir, &img.sha, self.media.as_ref(), pid).await {
                    Ok((s, keys)) => {
                        staged.entry(d.sku.clone()).or_default().insert(img.sha, s);
                        blobs.entry(d.sku.clone()).or_default().extend(keys);
                        kept.push(img);
                    }
                    Err(err) => {
                        self.delete_all(&blobs).await;
                        return Err(err);
                    }
                }
            }
            d.images = kept;
        }

        // From here on staged files exist in public media storage: any early exit must remove
        // them, or they would stay served for products that were never committed.
        macro_rules! or_cleanup {
            ($e:expr) => {
                match $e {
                    Ok(value) => value,
                    Err(err) => {
                        self.delete_all(&blobs).await;
                        return Err(err);
                    }
                }
            };
        }
        let mut tx = or_cleanup!(self.pool.begin().await.map_err(db_err));
        // Lock stock rows in ascending product order, as every stock writer does.
        let lock_ids: Vec<Uuid> = batch
            .desired
            .iter()
            .filter(|d| d.inventory.is_some())
            .filter_map(|d| d.existing_id)
            .collect();
        if !lock_ids.is_empty() {
            or_cleanup!(
                sqlx::query!(
                    r#"
                SELECT id FROM inventory_items
                WHERE product_id = ANY($1) AND source_code = 'default'
                ORDER BY product_id
                FOR UPDATE
                "#,
                    &lock_ids,
                )
                .fetch_all(&mut *tx)
                .await
                .map_err(db_err)
            );
        }
        let now: OffsetDateTime = or_cleanup!(
            sqlx::query_scalar!(r#"SELECT now() AS "now!""#)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_err)
        );
        let mut created = BatchCreated::default();
        let mut stats = WriteStats::default();
        let mut failed_blobs: Vec<String> = Vec::new();
        let empty_staged = HashMap::new();
        for d in &batch.desired {
            let pid = product_ids
                .get(&d.sku)
                .copied()
                .unwrap_or_else(Uuid::now_v7);
            let mut sp = or_cleanup!(sqlx::Acquire::begin(&mut *tx).await.map_err(db_err));
            let mut sku_created = BatchCreated::default();
            let mut sku_stats = WriteStats::default();
            let result = write_product(
                &mut sp,
                ctx,
                &created,
                &mut sku_created,
                d,
                pid,
                staged.get(&d.sku).unwrap_or(&empty_staged),
                now,
                &mut sku_stats,
            )
            .await;
            match result {
                Ok(outcome) => {
                    let mut activation_error = None;
                    if d.activate
                        && let Err(e) = or_cleanup!(try_activate(&mut sp, pid).await)
                    {
                        activation_error = Some(e);
                    }
                    or_cleanup!(sp.commit().await.map_err(db_err));
                    created.absorb(sku_created);
                    stats.options_created += sku_stats.options_created;
                    stats.categories_created += sku_stats.categories_created;
                    stats.images_added += sku_stats.images_added;
                    if let Some(err) = activation_error {
                        batch
                            .report
                            .push(imported_as_draft(d, &activation_reason(&err)));
                    } else if !d.activate && !d.blockers.is_empty() {
                        batch
                            .report
                            .push(imported_as_draft(d, &d.blockers.join(", ")));
                    }
                    match outcome {
                        WriteOutcome::Created(pid) => {
                            counts.created += 1;
                            if cp.created_sample.len() < CREATED_SAMPLE_SIZE {
                                cp.created_sample.push(CreatedProductLink {
                                    product_id: pid,
                                    sku: d.sku.clone(),
                                });
                            }
                        }
                        WriteOutcome::Updated(_) => counts.updated += 1,
                        WriteOutcome::Unchanged(_) => counts.unchanged += 1,
                    }
                }
                Err(err) => {
                    or_cleanup!(sp.rollback().await.map_err(db_err));
                    counts.failed += 1;
                    if let Some(keys) = blobs.get(&d.sku) {
                        failed_blobs.extend(keys.iter().cloned());
                    }
                    let (code, column) = write_error_code(&err);
                    batch.report.push(ReportEntry::new(
                        Severity::Error,
                        code,
                        Some(d.line),
                        Some(&d.sku),
                        column,
                        write_error_message(&err),
                    ));
                }
            }
        }
        counts.failed += batch.failed;
        counts.options_created += stats.options_created;
        counts.categories_created += stats.categories_created;
        counts.images_added += stats.images_added;
        counts.processed_skus += batch.groups;
        cp.next_group += batch.groups;
        cp.last_sku = batch.last_sku.clone();

        let committed = self
            .commit_batch(row, token, tx, batch.report, cp, counts, jsonl)
            .await;
        match committed {
            Ok(true) => {
                delete_blobs(self.media.as_ref(), &failed_blobs).await;
                tracing::info!(
                    import_id = %id,
                    batch = cp.batches_committed,
                    created = counts.created,
                    updated = counts.updated,
                    failed = counts.failed,
                    "catalog import batch committed"
                );
                Ok(BatchEnd::Committed(created))
            }
            Ok(false) => {
                self.delete_all(&blobs).await;
                Ok(BatchEnd::Lost)
            }
            Err(err) => {
                self.delete_all(&blobs).await;
                Err(err)
            }
        }
    }

    async fn delete_all(&self, blobs: &HashMap<String, Vec<String>>) {
        let all: Vec<String> = blobs.values().flatten().cloned().collect();
        delete_blobs(self.media.as_ref(), &all).await;
    }

    /// Append the batch's report lines and commit the checkpoint, under the lease. Returns
    /// `false` when the import was cancelled or the lease lost (nothing committed).
    #[allow(clippy::too_many_arguments)]
    async fn commit_batch(
        &self,
        row: &ImportRow,
        token: Uuid,
        mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
        report: ReportBuffer,
        cp: &mut ImportCheckpoint,
        counts: &mut ImportCounts,
        jsonl: &std::path::Path,
    ) -> Result<bool, GelyanError> {
        let previous_offset = cp.report_offset;
        let previous = cp.clone();
        let mut totals = SeverityTotals::default();
        for e in &report.entries {
            totals.add(e);
        }
        cp.row_errors += totals.errors;
        cp.row_warnings += totals.warnings;
        cp.row_infos += totals.infos;
        cp.grouped = report.merge_grouped_into(&cp.grouped);
        cp.batches_committed += 1;
        let new_offset = append_jsonl(jsonl, &report.entries)?;
        cp.report_offset = new_offset;
        apply_totals(counts, cp);
        let lease_secs = i64::try_from(self.lease.as_secs()).unwrap_or(900);
        let updated = sqlx::query!(
            r#"
            UPDATE catalog_imports
            SET checkpoint = $3, counts = $4,
                lease_expires_at = now() + make_interval(secs => $5)
            WHERE id = $1 AND status = 'importing' AND lease_owner = $2
            "#,
            row.id,
            token,
            to_json(&*cp)?,
            to_json(&*counts)?,
            lease_secs as f64,
        )
        .execute(&mut *tx)
        .await;
        let ok = match updated {
            Ok(r) => r.rows_affected() == 1,
            Err(e) => {
                let _ = tx.rollback().await;
                truncate_jsonl(jsonl, previous_offset)?;
                *cp = previous;
                return Err(db_err(e));
            }
        };
        if !ok {
            let _ = tx.rollback().await;
            truncate_jsonl(jsonl, previous_offset)?;
            *cp = previous;
            return Ok(false);
        }
        if let Err(e) = tx.commit().await {
            // The outcome of a failed COMMIT is unknown: keep the appended lines. Resume
            // truncates the report to whichever offset the database actually holds.
            *cp = previous;
            return Err(db_err(e));
        }
        Ok(true)
    }

    async fn commit_report_only(
        &self,
        row: &ImportRow,
        token: Uuid,
        report: ReportBuffer,
        cp: &mut ImportCheckpoint,
        counts: &mut ImportCounts,
        jsonl: &std::path::Path,
    ) -> Result<bool, GelyanError> {
        let tx = self.pool.begin().await.map_err(db_err)?;
        self.commit_batch(row, token, tx, report, cp, counts, jsonl)
            .await
    }

    /// Pass 2: link a batch of configurable parents.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    async fn link_batch(
        &self,
        row: &ImportRow,
        token: Uuid,
        ctx: &ImportContext,
        parents: Vec<(ParentInfo, Vec<magento::VariationGroup>)>,
        cp: &mut ImportCheckpoint,
        counts: &mut ImportCounts,
        jsonl: &std::path::Path,
        next_ordinal: u64,
    ) -> Result<BatchEnd, GelyanError> {
        let mut report = ReportBuffer::default();
        let parent_skus: Vec<String> = parents.iter().map(|(p, _)| p.sku.clone()).collect();
        let child_skus: Vec<String> = parents
            .iter()
            .flat_map(|(_, g)| g.iter().map(|v| v.child_sku.clone()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let (parent_rows, child_rows) = {
            let mut conn = self.pool.acquire().await.map_err(db_err)?;
            let p = load_existing(&mut conn, &parent_skus).await?;
            let mut c = HashMap::new();
            for chunk in child_skus.chunks(500) {
                c.extend(load_existing(&mut conn, chunk).await?);
            }
            (p, c)
        };
        let children: HashMap<String, ChildInfo> = child_rows
            .iter()
            .map(|(s, e)| (s.clone(), child_info(e)))
            .collect();

        let mut tx = self.pool.begin().await.map_err(db_err)?;
        for (mut info, groups) in parents {
            // A parent that failed in pass 1 was already reported.
            let Some(parent) = parent_rows.get(&info.sku) else {
                continue;
            };
            if parent.status == "archived" || parent.product_type != "configurable" {
                continue;
            }
            info.id = Some(parent.id);
            info.attribute_set_id = parent.attribute_set_id;
            info.axis_attribute_ids
                .clone_from(&parent.axis_attribute_ids);
            let Some(plan) = plan_links(&info, &groups, &children, ctx, &row.options, &mut report)
            else {
                continue;
            };
            if plan.attach.is_empty() && plan.set_axes.is_empty() && parent.status != "draft" {
                continue;
            }
            let mut sp = sqlx::Acquire::begin(&mut *tx).await.map_err(db_err)?;
            let result: Result<u64, GelyanError> = async {
                if !plan.set_axes.is_empty() && !plan.attach.is_empty() {
                    let axes: Vec<VariantAxisInput> = plan
                        .set_axes
                        .iter()
                        .enumerate()
                        .map(|(i, a)| VariantAxisInput {
                            attribute_id: *a,
                            position: i32::try_from(i).unwrap_or(0),
                        })
                        .collect();
                    set_product_variant_axes_tx(&mut sp, parent.id, &axes).await?;
                }
                let ids: Vec<Uuid> = plan
                    .attach
                    .iter()
                    .filter_map(|(sku, id)| id.or_else(|| child_rows.get(sku).map(|c| c.id)))
                    .collect();
                if !ids.is_empty() {
                    attach_product_variants_tx(&mut sp, parent.id, &ids).await?;
                }
                Ok(ids.len() as u64)
            }
            .await;
            match result {
                Ok(linked) => {
                    let has_children = linked > 0 || plan.already_attached > 0;
                    let enabled = parent.channels.values().any(|e| *e);
                    let mut activation_error = None;
                    // A parent with a link error stays a draft (§3.9) even if other children
                    // were attached: the merchant fixes it in the Admin.
                    if parent.status == "draft"
                        && enabled
                        && has_children
                        && plan.errors == 0
                        && let Err(e) = try_activate(&mut sp, parent.id).await?
                    {
                        activation_error = Some(e);
                    }
                    sp.commit().await.map_err(db_err)?;
                    counts.variants_linked += linked;
                    if let Some(err) = activation_error {
                        report.push(ReportEntry::new(
                            Severity::Warning,
                            ReportCode::ImportedAsDraft,
                            Some(info.line),
                            Some(&info.sku),
                            None,
                            format!(
                                "Le produit configurable est importé en brouillon : {}.",
                                activation_reason(&err)
                            ),
                        ));
                    } else if parent.status == "draft" && enabled && plan.errors > 0 {
                        report.push(ReportEntry::new(
                            Severity::Warning,
                            ReportCode::ImportedAsDraft,
                            Some(info.line),
                            Some(&info.sku),
                            None,
                            "Le produit configurable est importé en brouillon : corrigez ses variantes en erreur puis activez-le.",
                        ));
                    } else if parent.status == "draft" && enabled && !has_children {
                        report.push(ReportEntry::new(
                            Severity::Warning,
                            ReportCode::ImportedAsDraft,
                            Some(info.line),
                            Some(&info.sku),
                            None,
                            "Le produit configurable est importé en brouillon : aucune variante rattachée.",
                        ));
                    }
                }
                Err(err) => {
                    sp.rollback().await.map_err(db_err)?;
                    let (code, _) = write_error_code(&err);
                    report.push(ReportEntry::new(
                        Severity::Error,
                        code,
                        Some(info.line),
                        Some(&info.sku),
                        Some(col::VARIATIONS),
                        write_error_message(&err),
                    ));
                }
            }
            counts.processed_parents += 1;
        }
        cp.pass = 2;
        cp.next_group = next_ordinal;
        match self
            .commit_batch(row, token, tx, report, cp, counts, jsonl)
            .await?
        {
            true => Ok(BatchEnd::Committed(BatchCreated::default())),
            false => Ok(BatchEnd::Lost),
        }
    }

    /// Final status, report files and release of the lease.
    async fn finish(
        &self,
        row: &ImportRow,
        token: Uuid,
        cp: &ImportCheckpoint,
        counts: &mut ImportCounts,
        stopped: bool,
    ) -> Result<SliceEnd, GelyanError> {
        let id = row.id;
        apply_totals(counts, cp);
        counts.stopped_early = counts.stopped_early || stopped;
        write_grouped(&self.files, id, &cp.grouped)?;
        let jsonl = self.files.file(id, files::REPORT_JSONL_FILE);
        let csv = self.files.file(id, files::REPORT_CSV_FILE);
        let grouped = cp.grouped.clone();
        tokio::task::spawn_blocking(move || write_report_csv(&jsonl, &grouped, &csv))
            .await
            .map_err(|e| GelyanError::Internal {
                message: format!("report task failed: {e}"),
            })??;
        let status = if counts.errors == 0 && counts.failed == 0 && !counts.stopped_early {
            ImportStatus::Completed
        } else {
            ImportStatus::CompletedWithErrors
        };
        let report_key = ImportFileStore::storage_key(id, files::REPORT_CSV_FILE);
        let done = sqlx::query!(
            r#"
            UPDATE catalog_imports
            SET status = $3, counts = $4, checkpoint = $5, report_storage_key = $6,
                finished_at = now(), lease_owner = NULL, lease_expires_at = NULL
            WHERE id = $1 AND status = 'importing' AND lease_owner = $2
            "#,
            id,
            token,
            status.as_str(),
            to_json(&*counts)?,
            to_json(cp)?,
            report_key,
        )
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        if done.rows_affected() == 0 {
            return Ok(SliceEnd::Lost);
        }
        tracing::info!(
            import_id = %id,
            status = status.as_str(),
            created = counts.created,
            updated = counts.updated,
            unchanged = counts.unchanged,
            failed = counts.failed,
            "catalog import finished"
        );
        Ok(if stopped {
            SliceEnd::Stopped
        } else {
            SliceEnd::Done
        })
    }
}

enum BatchEnd {
    Committed(BatchCreated),
    Stopped,
    Lost,
}

fn grouped_errors(grouped: &[ReportEntry]) -> u64 {
    grouped
        .iter()
        .filter(|e| e.severity == Severity::Error)
        .map(|e| e.count)
        .sum()
}

fn apply_totals(counts: &mut ImportCounts, cp: &ImportCheckpoint) {
    let mut g = SeverityTotals::default();
    for e in &cp.grouped {
        g.add(e);
    }
    counts.errors = cp.row_errors + g.errors;
    counts.warnings = cp.row_warnings + g.warnings;
    counts.infos = cp.row_infos + g.infos;
}

fn write_grouped(
    store: &ImportFileStore,
    id: Uuid,
    grouped: &[ReportEntry],
) -> Result<(), GelyanError> {
    let path = store.file(id, files::GROUPED_FILE);
    let tmp = store.file(id, "grouped.json.tmp");
    let json = serde_json::to_vec(grouped).map_err(|e| GelyanError::Internal {
        message: format!("report serialization failed: {e}"),
    })?;
    std::fs::write(&tmp, json).map_err(files::io_err)?;
    std::fs::rename(tmp, path).map_err(files::io_err)
}

/// Read up to `n` groups; a file-level stop is returned with the groups read before it.
fn read_batch<R: std::io::Read>(
    scanner: &mut GroupScanner<R>,
    n: usize,
) -> (Vec<SkuGroup>, Option<ScanStop>) {
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        match scanner.next_group() {
            Ok(Some(g)) => out.push(g),
            Ok(None) => break,
            Err(stop) => return (out, Some(stop)),
        }
    }
    (out, None)
}

fn child_info(e: &ExistingProduct) -> ChildInfo {
    ChildInfo {
        id: Some(e.id),
        product_type: e.product_type.clone(),
        attribute_set_id: e.attribute_set_id,
        parent_id: e.parent_id,
        attributes: e.attributes.clone(),
    }
}

/// The configurable parent of a group, with its variations (global row).
fn parent_of_group(
    g: &SkuGroup,
    columns: &ColumnIndex,
    mappings: &ImportMappings,
    ctx: &ImportContext,
) -> Option<(ParentInfo, Vec<magento::VariationGroup>)> {
    let global = g.rows.iter().find(|r| r.store_view(columns).is_none())?;
    if global.cell(columns, col::PRODUCT_TYPE).trimmed() != Some("configurable") {
        return None;
    }
    let raw = global.cell(columns, col::VARIATIONS).value()?;
    let groups: Vec<magento::VariationGroup> = magento::parse_variations(raw)
        .into_iter()
        .filter_map(Result::ok)
        .collect();
    if groups.is_empty() {
        return None;
    }
    let set_id = global
        .cell(columns, col::ATTRIBUTE_SET)
        .trimmed()
        .and_then(|c| mappings.attribute_set.get(c).copied())
        .or_else(|| ctx.attribute_sets.first().map(|s| s.id))?;
    Some((
        ParentInfo {
            sku: g.sku.clone(),
            line: global.line,
            id: None,
            attribute_set_id: set_id,
            axis_attribute_ids: Vec::new(),
        },
        groups,
    ))
}

fn imported_as_draft(d: &Desired, reason: &str) -> ReportEntry {
    ReportEntry::new(
        Severity::Warning,
        ReportCode::ImportedAsDraft,
        Some(d.line),
        Some(&d.sku),
        None,
        format!("Le produit est importé en brouillon : {reason}."),
    )
}

fn activation_reason(err: &GelyanError) -> String {
    match err {
        GelyanError::Validation { fields, .. } if !fields.is_empty() => {
            let names: Vec<String> = fields
                .keys()
                .map(|k| k.rsplit('.').next().unwrap_or(k).to_owned())
                .collect();
            format!(
                "informations manquantes ou invalides ({})",
                names.join(", ")
            )
        }
        GelyanError::Validation { code, .. } | GelyanError::Conflict { code, .. } => {
            format!("activation refusée ({code})")
        }
        _ => "activation refusée".to_owned(),
    }
}

fn write_error_code(err: &GelyanError) -> (ReportCode, Option<&'static str>) {
    match err {
        GelyanError::Conflict { code, .. } if code == "product_slug_already_exists" => {
            (ReportCode::UrlKeyConflict, Some(col::URL_KEY))
        }
        GelyanError::Conflict { code, .. } if code.starts_with("variant_combination") => (
            ReportCode::VariantCombinationDuplicate,
            Some(col::VARIATIONS),
        ),
        GelyanError::Validation { fields, .. } if fields.keys().any(|k| k.contains("quantity")) => {
            (ReportCode::StockBelowReservations, Some(col::QTY))
        }
        _ => (ReportCode::WriteFailed, None),
    }
}

fn write_error_message(err: &GelyanError) -> String {
    match err {
        GelyanError::Conflict { code, .. } if code == "product_slug_already_exists" => {
            "La clé d'URL est déjà utilisée par un autre produit de la même boutique.".to_owned()
        }
        GelyanError::Validation { code, fields, .. } => {
            let names: Vec<&str> = fields.keys().map(String::as_str).collect();
            if names.is_empty() {
                format!("Gelyan a refusé l'enregistrement du produit ({code}).")
            } else {
                format!(
                    "Gelyan a refusé l'enregistrement du produit ({code} : {}).",
                    names.join(", ")
                )
            }
        }
        GelyanError::Conflict { code, .. } => {
            format!("Gelyan a refusé l'enregistrement du produit ({code}).")
        }
        _ => "L'enregistrement du produit a échoué ; il sera repris à la prochaine importation."
            .to_owned(),
    }
}

fn archive_problem_fr(p: ArchiveProblem) -> String {
    match p {
        ArchiveProblem::Unreadable => {
            "Le ZIP d'images est illisible. Créez-le à nouveau depuis le dossier d'images.".to_owned()
        }
        ArchiveProblem::TooManyEntries => {
            "Le ZIP contient plus de 100 000 fichiers. Retirez le dossier « cache » avant de le compresser.".to_owned()
        }
        ArchiveProblem::TotalTooLarge => {
            "Le ZIP dépasse 10 Go une fois décompressé. Retirez le dossier « cache » ou découpez l'envoi.".to_owned()
        }
    }
}

/// Result of the analysis of the file.
#[derive(Debug, Default)]
pub(crate) struct Analysis {
    pub rows: u64,
    pub skus: u64,
    pub parents: u64,
    #[allow(dead_code)]
    pub needs: MappingNeeds,
    pub date_format: Option<DateFormat>,
}

/// Read the whole file once (blocking) and collect the values that need a mapping (§2).
pub(crate) fn analyse_file(path: &std::path::Path, max_rows: u64) -> Result<Analysis, ScanStop> {
    let reader = ImportCsvReader::open(path).map_err(ScanStop::Csv)?;
    let mut scanner = GroupScanner::new(reader, max_rows);
    let columns = scanner.columns().clone();
    let mut a = Analysis::default();
    let mut dmy = 0_u64;
    let mut mdy = 0_u64;
    let mut ymd = 0_u64;
    while let Some(g) = scanner.next_group()? {
        a.skus += 1;
        for row in &g.rows {
            a.rows += 1;
            if row.fields.len() != columns.len() {
                continue;
            }
            if let Some(code) = row.store_view(&columns) {
                a.needs.bump(MappingKind::StoreView, code);
                continue;
            }
            if let Some(v) = row.cell(&columns, col::WEBSITES).value() {
                for w in magento::split_list(v) {
                    a.needs.bump(MappingKind::Website, &w);
                }
            }
            if let Some(v) = row.cell(&columns, col::TAX_CLASS).value() {
                a.needs.bump(MappingKind::TaxClass, v.trim());
            }
            if let Some(v) = row.cell(&columns, col::ATTRIBUTE_SET).trimmed() {
                a.needs.bump(MappingKind::AttributeSet, v);
            }
            if let Some(v) = row.cell(&columns, col::CATEGORIES).value() {
                let mut roots = BTreeSet::new();
                for (i, levels) in magento::parse_category_paths(v).into_iter().enumerate() {
                    // A one-level piece after a path is a name split at a comma (§3.7).
                    if levels.len() == 1 && i > 0 {
                        continue;
                    }
                    if let Some(root) = levels.first().filter(|r| !r.is_empty()) {
                        roots.insert(root.clone());
                    }
                }
                for root in roots {
                    a.needs.bump(MappingKind::CategoryRoot, &root);
                }
            }
            if row.cell(&columns, col::PRODUCT_TYPE).trimmed() == Some("configurable") {
                a.parents += 1;
            }
            for column in [col::SPECIAL_FROM, col::SPECIAL_TO] {
                if let Cell::Value(v) = row.cell(&columns, column) {
                    match magento::detect_date_order(v) {
                        Some(DateFormat::DayMonthYear) => dmy += 1,
                        Some(DateFormat::MonthDayYear) => mdy += 1,
                        Some(DateFormat::YearMonthDay) => ymd += 1,
                        None => {}
                    }
                }
            }
        }
    }
    a.date_format = if ymd > dmy.max(mdy) {
        Some(DateFormat::YearMonthDay)
    } else if mdy > dmy {
        Some(DateFormat::MonthDayYear)
    } else if dmy > 0 {
        Some(DateFormat::DayMonthYear)
    } else {
        None
    };
    Ok(a)
}
