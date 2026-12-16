//! P1.4d — product CSV import (`docs/specs/product-csv-import.md`).
//!
//! Every route needs the « Catalogue — import » permission and answers `Cache-Control:
//! no-store` (Admin router). The upload streams the multipart fields straight to the private
//! import folder: neither file is ever held in memory.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::Response;
use gelyan_core::catalog_import::files::{self, UploadError};
use gelyan_core::catalog_import::report::ReportEntry;
use gelyan_core::catalog_import::report::ReportFilter;
use gelyan_core::catalog_import::runner::CatalogImportRuntime;
use gelyan_core::catalog_import::service;
use gelyan_core::catalog_import::{
    CatalogImportView, CreatedProductLink, DateFormat, ErrorHandling, ExportLanguage, ImportCounts,
    ImportMappings, ImportOptions, ImportStatus, MappingNeeds, PreviewProduct, Severity,
};
use gelyan_core::{CATALOG_IMPORT_ROLES, can_import_catalog};
use gelyan_types::WeightUnit;
use gelyan_types::{GelyanError, ProblemDetails};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::error::{AdminJson, AdminMultipart, AdminPath, AdminQuery};
use crate::security::AuthenticatedAdmin;
use crate::{ApiError, AppState};

const BASE: &str = "/api/admin/v1/catalog-imports";

// ---------------------------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------------------------

/// Lifecycle of an import.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CatalogImportStatusDto {
    Uploaded,
    Analysing,
    AwaitingMapping,
    Checking,
    Checked,
    Importing,
    Completed,
    CompletedWithErrors,
    Failed,
    Canceled,
}

impl From<ImportStatus> for CatalogImportStatusDto {
    fn from(s: ImportStatus) -> Self {
        match s {
            ImportStatus::Uploaded => Self::Uploaded,
            ImportStatus::Analysing => Self::Analysing,
            ImportStatus::AwaitingMapping => Self::AwaitingMapping,
            ImportStatus::Checking => Self::Checking,
            ImportStatus::Checked => Self::Checked,
            ImportStatus::Importing => Self::Importing,
            ImportStatus::Completed => Self::Completed,
            ImportStatus::CompletedWithErrors => Self::CompletedWithErrors,
            ImportStatus::Failed => Self::Failed,
            ImportStatus::Canceled => Self::Canceled,
        }
    }
}

/// Language of the exporting shop's Admin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CatalogImportLanguageDto {
    Fr,
    En,
}

/// Unit of the weights in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CatalogImportWeightUnitDto {
    Kilogram,
    Pound,
}

/// Day order of the dates in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CatalogImportDateFormatDto {
    DayMonthYear,
    MonthDayYear,
    YearMonthDay,
}

/// What happens to rows in error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CatalogImportErrorHandlingDto {
    StopOnError,
    SkipErrors,
}

/// Options of an import (§4).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CatalogImportOptionsDto {
    pub export_language: CatalogImportLanguageDto,
    /// Prices in the file include VAT (prefilled from the channel's display mode).
    pub prices_include_tax: bool,
    pub weight_unit: CatalogImportWeightUnitDto,
    pub date_format: CatalogImportDateFormatDto,
    /// Round prices with more decimals than the currency instead of refusing them.
    pub allow_price_rounding: bool,
    pub create_categories: bool,
    pub create_options: bool,
    pub error_handling: CatalogImportErrorHandlingDto,
    #[schema(minimum = 0, maximum = 100000)]
    pub allowed_errors: u32,
}

impl From<ImportOptions> for CatalogImportOptionsDto {
    fn from(o: ImportOptions) -> Self {
        Self {
            export_language: match o.export_language {
                ExportLanguage::Fr => CatalogImportLanguageDto::Fr,
                ExportLanguage::En => CatalogImportLanguageDto::En,
            },
            prices_include_tax: o.prices_include_tax,
            weight_unit: match o.weight_unit {
                WeightUnit::Kilogram => CatalogImportWeightUnitDto::Kilogram,
                WeightUnit::Pound => CatalogImportWeightUnitDto::Pound,
            },
            date_format: match o.date_format {
                DateFormat::DayMonthYear => CatalogImportDateFormatDto::DayMonthYear,
                DateFormat::MonthDayYear => CatalogImportDateFormatDto::MonthDayYear,
                DateFormat::YearMonthDay => CatalogImportDateFormatDto::YearMonthDay,
            },
            allow_price_rounding: o.allow_price_rounding,
            create_categories: o.create_categories,
            create_options: o.create_options,
            error_handling: match o.error_handling {
                ErrorHandling::StopOnError => CatalogImportErrorHandlingDto::StopOnError,
                ErrorHandling::SkipErrors => CatalogImportErrorHandlingDto::SkipErrors,
            },
            allowed_errors: o.allowed_errors,
        }
    }
}

impl From<CatalogImportOptionsDto> for ImportOptions {
    fn from(o: CatalogImportOptionsDto) -> Self {
        Self {
            export_language: match o.export_language {
                CatalogImportLanguageDto::Fr => ExportLanguage::Fr,
                CatalogImportLanguageDto::En => ExportLanguage::En,
            },
            prices_include_tax: o.prices_include_tax,
            weight_unit: match o.weight_unit {
                CatalogImportWeightUnitDto::Kilogram => WeightUnit::Kilogram,
                CatalogImportWeightUnitDto::Pound => WeightUnit::Pound,
            },
            date_format: match o.date_format {
                CatalogImportDateFormatDto::DayMonthYear => DateFormat::DayMonthYear,
                CatalogImportDateFormatDto::MonthDayYear => DateFormat::MonthDayYear,
                CatalogImportDateFormatDto::YearMonthDay => DateFormat::YearMonthDay,
            },
            allow_price_rounding: o.allow_price_rounding,
            create_categories: o.create_categories,
            create_options: o.create_options,
            error_handling: match o.error_handling {
                CatalogImportErrorHandlingDto::StopOnError => ErrorHandling::StopOnError,
                CatalogImportErrorHandlingDto::SkipErrors => ErrorHandling::SkipErrors,
            },
            allowed_errors: o.allowed_errors,
        }
    }
}

/// Mappings: value found in the file → Gelyan id. A store view mapped to `null` is ignored.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct CatalogImportMappingsDto {
    /// Website code → channel id.
    #[serde(default)]
    pub website: BTreeMap<String, Uuid>,
    /// Store view code → store id, or `null` to ignore its rows.
    #[serde(default)]
    #[schema(value_type = BTreeMap<String, Option<Uuid>>)]
    pub store_view: BTreeMap<String, Option<Uuid>>,
    /// First level of the category paths → root category id.
    #[serde(default)]
    pub category_root: BTreeMap<String, Uuid>,
    /// Tax class label → tax class id.
    #[serde(default)]
    pub tax_class: BTreeMap<String, Uuid>,
    /// Attribute set name → attribute set id.
    #[serde(default)]
    pub attribute_set: BTreeMap<String, Uuid>,
}

impl From<ImportMappings> for CatalogImportMappingsDto {
    fn from(m: ImportMappings) -> Self {
        Self {
            website: m.website,
            store_view: m.store_view,
            category_root: m.category_root,
            tax_class: m.tax_class,
            attribute_set: m.attribute_set,
        }
    }
}

impl From<CatalogImportMappingsDto> for ImportMappings {
    fn from(m: CatalogImportMappingsDto) -> Self {
        Self {
            website: m.website,
            store_view: m.store_view,
            category_root: m.category_root,
            tax_class: m.tax_class,
            attribute_set: m.attribute_set,
        }
    }
}

/// Values found by the analysis that need a mapping, with the number of rows using each.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct CatalogImportMappingNeedsDto {
    pub website: BTreeMap<String, u64>,
    pub store_view: BTreeMap<String, u64>,
    pub category_root: BTreeMap<String, u64>,
    pub tax_class: BTreeMap<String, u64>,
    pub attribute_set: BTreeMap<String, u64>,
}

impl From<MappingNeeds> for CatalogImportMappingNeedsDto {
    fn from(n: MappingNeeds) -> Self {
        Self {
            website: n.website,
            store_view: n.store_view,
            category_root: n.category_root,
            tax_class: n.tax_class,
            attribute_set: n.attribute_set,
        }
    }
}

/// Counters of the check or of the apply run.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct CatalogImportCountsDto {
    pub rows: u64,
    pub skus: u64,
    pub created: u64,
    pub updated: u64,
    pub unchanged: u64,
    pub failed: u64,
    pub categories_created: u64,
    pub options_created: u64,
    pub images_added: u64,
    pub variants_linked: u64,
    pub errors: u64,
    pub warnings: u64,
    pub infos: u64,
    pub processed_skus: u64,
    pub processed_parents: u64,
    pub configurable_parents: u64,
    pub can_apply: bool,
    pub stopped_early: bool,
}

impl From<ImportCounts> for CatalogImportCountsDto {
    fn from(c: ImportCounts) -> Self {
        Self {
            rows: c.rows,
            skus: c.skus,
            created: c.created,
            updated: c.updated,
            unchanged: c.unchanged,
            failed: c.failed,
            categories_created: c.categories_created,
            options_created: c.options_created,
            images_added: c.images_added,
            variants_linked: c.variants_linked,
            errors: c.errors,
            warnings: c.warnings,
            infos: c.infos,
            processed_skus: c.processed_skus,
            processed_parents: c.processed_parents,
            configurable_parents: c.configurable_parents,
            can_apply: c.can_apply,
            stopped_early: c.stopped_early,
        }
    }
}

/// One product of the price preview: the imported price and the price customers will see.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CatalogImportPreviewDto {
    pub sku: String,
    pub name: String,
    pub channel_code: String,
    pub imported_price_display: String,
    pub imported_tax_included: bool,
    pub displayed_price_display: String,
    pub displayed_tax_included: bool,
    pub is_new: bool,
}

impl From<PreviewProduct> for CatalogImportPreviewDto {
    fn from(p: PreviewProduct) -> Self {
        Self {
            sku: p.sku,
            name: p.name,
            channel_code: p.channel_code,
            imported_price_display: p.imported_price_display,
            imported_tax_included: p.imported_tax_included,
            displayed_price_display: p.displayed_price_display,
            displayed_tax_included: p.displayed_tax_included,
            is_new: p.is_new,
        }
    }
}

/// Product created by the import, linked from the final summary.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CatalogImportCreatedProductDto {
    pub product_id: Uuid,
    pub sku: String,
}

impl From<CreatedProductLink> for CatalogImportCreatedProductDto {
    fn from(p: CreatedProductLink) -> Self {
        Self {
            product_id: p.product_id,
            sku: p.sku,
        }
    }
}

/// One import.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CatalogImportDto {
    pub id: Uuid,
    pub status: CatalogImportStatusDto,
    pub csv_bytes: i64,
    pub images_bytes: Option<i64>,
    pub options: CatalogImportOptionsDto,
    pub mappings: CatalogImportMappingsDto,
    pub mapping_needs: CatalogImportMappingNeedsDto,
    pub counts: CatalogImportCountsDto,
    pub preview: Vec<CatalogImportPreviewDto>,
    pub has_report: bool,
    pub can_resume: bool,
    /// Machine code of the failure (`import_interrupted`, `encoding_invalid`, …).
    pub failure_code: Option<String>,
    pub created_by_admin_id: Option<Uuid>,
    pub created_by_name: Option<String>,
    /// RFC 3339.
    pub created_at: String,
    pub updated_at: String,
    pub finished_at: Option<String>,
    pub files_deleted_at: Option<String>,
    pub created_products: Vec<CatalogImportCreatedProductDto>,
}

fn rfc3339(t: OffsetDateTime) -> String {
    t.format(&Rfc3339).unwrap_or_default()
}

impl From<CatalogImportView> for CatalogImportDto {
    fn from(v: CatalogImportView) -> Self {
        Self {
            id: v.id,
            status: v.status.into(),
            csv_bytes: v.csv_bytes,
            images_bytes: v.images_bytes,
            options: v.options.into(),
            mappings: v.mappings.into(),
            mapping_needs: v.mapping_needs.into(),
            counts: v.counts.into(),
            preview: v.preview.into_iter().map(Into::into).collect(),
            has_report: v.has_report,
            can_resume: v.can_resume,
            failure_code: v.failure_code,
            created_by_admin_id: v.created_by_admin_id,
            created_by_name: v.created_by_name,
            created_at: rfc3339(v.created_at),
            updated_at: rfc3339(v.updated_at),
            finished_at: v.finished_at.map(rfc3339),
            files_deleted_at: v.files_deleted_at.map(rfc3339),
            created_products: v.created_products.into_iter().map(Into::into).collect(),
        }
    }
}

/// A page of imports, newest first.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CatalogImportListDto {
    pub items: Vec<CatalogImportDto>,
    pub total: i64,
}

/// Mappings and options sent from step 2 (« Correspondances »).
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateCatalogImportMappingsDto {
    pub mappings: CatalogImportMappingsDto,
    pub options: CatalogImportOptionsDto,
}

/// Severity of a report entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CatalogImportSeverityDto {
    Error,
    Warning,
    Info,
}

impl From<Severity> for CatalogImportSeverityDto {
    fn from(s: Severity) -> Self {
        match s {
            Severity::Error => Self::Error,
            Severity::Warning => Self::Warning,
            Severity::Info => Self::Info,
        }
    }
}

impl From<CatalogImportSeverityDto> for Severity {
    fn from(s: CatalogImportSeverityDto) -> Self {
        match s {
            CatalogImportSeverityDto::Error => Self::Error,
            CatalogImportSeverityDto::Warning => Self::Warning,
            CatalogImportSeverityDto::Info => Self::Info,
        }
    }
}

/// One report entry. `message` is French text for the operator; `code` is stable.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CatalogImportReportEntryDto {
    /// Physical line of the CSV (`null` for file-level and grouped entries).
    pub line: Option<u64>,
    pub sku: Option<String>,
    pub column: Option<String>,
    pub severity: CatalogImportSeverityDto,
    pub code: String,
    pub message: String,
    /// Occurrences grouped in this entry.
    pub count: u64,
}

impl From<ReportEntry> for CatalogImportReportEntryDto {
    fn from(e: ReportEntry) -> Self {
        Self {
            line: e.line,
            sku: e.sku,
            column: e.column,
            severity: e.severity.into(),
            code: e.code.as_str().to_owned(),
            message: e.message,
            count: e.count,
        }
    }
}

/// A page of the report.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CatalogImportReportPageDto {
    pub total: u64,
    pub items: Vec<CatalogImportReportEntryDto>,
}

/// Paging of the import list.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListCatalogImportsQuery {
    /// 1–100, default 20.
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// Filter and paging of the report table.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CatalogImportReportQuery {
    pub severity: Option<CatalogImportSeverityDto>,
    pub offset: Option<u64>,
    /// 1–500, default 100.
    pub limit: Option<u64>,
}

/// Upload form (step 1).
#[derive(Debug, ToSchema)]
#[allow(dead_code)]
pub struct UploadCatalogImportFormDto {
    /// Product export (`.csv`, UTF-8, comma-separated).
    #[schema(value_type = String, format = Binary)]
    pub csv: Vec<u8>,
    /// Optional ZIP of the image folder.
    #[schema(value_type = Option<String>, format = Binary)]
    pub images: Option<Vec<u8>>,
}

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

fn ensure_permission(auth: &AuthenticatedAdmin, instance: &str) -> Result<(), ApiError> {
    let admin = &auth.session.admin;
    if can_import_catalog(&admin.role_code) {
        return Ok(());
    }
    tracing::warn!(
        target: "gelyan::audit",
        admin_id = %admin.id,
        role = %admin.role_code,
        "catalog import rejected: missing permission"
    );
    Err(ApiError::from(GelyanError::ForbiddenCode {
        code: "insufficient_role".to_owned(),
        message: format!(
            "role '{}' cannot import the catalogue (requires one of: {})",
            admin.role_code,
            CATALOG_IMPORT_ROLES.join(", ")
        ),
    })
    .with_instance(instance))
}

fn runtime(state: &AppState, instance: &str) -> Result<Arc<CatalogImportRuntime>, ApiError> {
    state.catalog_import.clone().ok_or_else(|| {
        ApiError::from(GelyanError::ServiceUnavailable {
            message: "catalog import is not configured".to_owned(),
        })
        .with_instance(instance)
    })
}

fn file_too_large(field: &str, limit: u64, instance: &str) -> ApiError {
    ApiError::from_problem(
        ProblemDetails::new("file_too_large", "Payload Too Large", 413)
            .with_detail(format!("the {field} file exceeds the allowed size"))
            .with_extension("field", serde_json::Value::from(field))
            .with_extension("max_bytes", serde_json::Value::from(limit)),
    )
    .with_instance(instance)
}

fn invalid_upload(detail: &str, instance: &str) -> ApiError {
    let mut fields = BTreeMap::new();
    fields.insert("csv".to_owned(), vec![detail.to_owned()]);
    ApiError::from(GelyanError::Validation {
        code: "invalid_multipart".to_owned(),
        message: detail.to_owned(),
        fields,
    })
    .with_instance(instance)
}

/// Body limit of the upload route: both files plus the multipart framing.
#[must_use]
pub fn upload_body_limit(runtime: &CatalogImportRuntime) -> usize {
    let total = runtime
        .limits
        .max_csv_bytes
        .saturating_add(runtime.limits.max_zip_bytes)
        .saturating_add(1024 * 1024);
    usize::try_from(total).unwrap_or(usize::MAX)
}

/// Stream a file in 64 KiB chunks without holding it in memory.
fn file_stream(
    mut file: tokio::fs::File,
) -> tokio_stream::wrappers::ReceiverStream<Result<Vec<u8>, std::io::Error>> {
    use tokio::io::AsyncReadExt;
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    tokio::spawn(async move {
        let mut buf = vec![0_u8; 64 * 1024];
        loop {
            match file.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(Ok(buf[..n].to_vec())).await.is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(e)).await;
                    break;
                }
            }
        }
    });
    tokio_stream::wrappers::ReceiverStream::new(rx)
}

// ---------------------------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------------------------

/// Upload a product export and, optionally, a ZIP of the image folder; the analysis starts.
#[utoipa::path(
    post,
    path = "/api/admin/v1/catalog-imports",
    operation_id = "createAdminCatalogImport",
    tag = "admin",
    request_body(content = UploadCatalogImportFormDto, content_type = "multipart/form-data"),
    responses(
        (status = 201, description = "Files stored; analysis queued", body = CatalogImportDto),
        (status = 403, description = "Missing « Catalogue — import » permission", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Another import is open (`import_already_running`)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 413, description = "A file exceeds its limit (`file_too_large`)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Missing CSV or invalid form", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_catalog_import(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminMultipart(mut multipart): AdminMultipart,
) -> Result<(StatusCode, Json<CatalogImportDto>), ApiError> {
    ensure_permission(&auth, BASE)?;
    let rt = runtime(&state, BASE)?;
    service::ensure_no_open_import(&state.db)
        .await
        .map_err(|e| ApiError::from(e).with_instance(BASE))?;

    let id = Uuid::now_v7();
    rt.files
        .create_import_dir(id)
        .await
        .map_err(|e| ApiError::from(e).with_instance(BASE))?;
    let result = receive_files(&rt, id, &mut multipart).await;
    let (csv_bytes, zip_bytes) = match result {
        Ok(v) => v,
        Err(err) => {
            let _ = rt.files.delete_import(id).await;
            return Err(err);
        }
    };
    let view = match service::register_import(
        &state.db,
        id,
        Some(auth.session.admin.id),
        csv_bytes,
        zip_bytes,
    )
    .await
    {
        Ok(v) => v,
        Err(err) => {
            // Delete the files only when the import is certainly not registered: once the
            // COMMIT was sent the row may exist, or still be committing, even if a new
            // connection does not see it yet. Folders left behind without a row are removed
            // by the orphan sweep after a day (P14D-064).
            if err.certainly_unregistered {
                let _ = rt.files.delete_import(id).await;
            }
            return Err(ApiError::from(err.error).with_instance(BASE));
        }
    };
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        import_id = %id,
        csv_bytes,
        zip_bytes = zip_bytes.unwrap_or(0),
        "admin uploaded a catalog import"
    );
    Ok((StatusCode::CREATED, Json(view.into())))
}

async fn receive_files(
    rt: &CatalogImportRuntime,
    id: Uuid,
    multipart: &mut axum::extract::Multipart,
) -> Result<(u64, Option<u64>), ApiError> {
    let mut csv_bytes = None;
    let mut zip_bytes = None;
    // The field being read when the whole body went over its limit (the CSV comes first).
    let mut current = "csv".to_owned();
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(err) if err.status() == StatusCode::PAYLOAD_TOO_LARGE => {
                let limit = if current == "images" {
                    rt.limits.max_zip_bytes
                } else {
                    rt.limits.max_csv_bytes
                };
                return Err(file_too_large(&current, limit, BASE));
            }
            Err(_) => return Err(invalid_upload("the upload could not be read", BASE)),
        };
        let name = field.name().unwrap_or_default().to_owned();
        if name == "csv" || name == "images" {
            current.clone_from(&name);
        }
        let (file_name, limit) = match name.as_str() {
            "csv" if csv_bytes.is_none() => (files::CSV_FILE, rt.limits.max_csv_bytes),
            "images" if zip_bytes.is_none() => (files::ZIP_FILE, rt.limits.max_zip_bytes),
            _ => continue,
        };
        let mut writer = rt
            .files
            .begin_upload(id, file_name, limit)
            .await
            .map_err(|e| ApiError::from(e).with_instance(BASE))?;
        let mut field = field;
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) => match writer.write_chunk(&chunk).await {
                    Ok(()) => {}
                    Err(UploadError::TooLarge) => {
                        writer.abort().await;
                        return Err(file_too_large(&name, limit, BASE));
                    }
                    Err(UploadError::Io(e)) => {
                        writer.abort().await;
                        return Err(ApiError::from(e).with_instance(BASE));
                    }
                },
                Ok(None) => break,
                Err(err) => {
                    writer.abort().await;
                    if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
                        return Err(file_too_large(&name, limit, BASE));
                    }
                    return Err(invalid_upload("the upload was interrupted", BASE));
                }
            }
        }
        if writer.written() == 0 {
            writer.abort().await;
            if name == "csv" {
                return Err(invalid_upload("the CSV file is empty", BASE));
            }
            continue;
        }
        let written = writer
            .finish()
            .await
            .map_err(|e| ApiError::from(e).with_instance(BASE))?;
        if name == "csv" {
            csv_bytes = Some(written);
        } else {
            zip_bytes = Some(written);
        }
    }
    let csv = csv_bytes.ok_or_else(|| invalid_upload("a CSV file is required", BASE))?;
    Ok((csv, zip_bytes))
}

/// List imports, newest first.
#[utoipa::path(
    get,
    path = "/api/admin/v1/catalog-imports",
    operation_id = "listAdminCatalogImports",
    tag = "admin",
    params(ListCatalogImportsQuery),
    responses(
        (status = 200, description = "Imports", body = CatalogImportListDto),
        (status = 403, description = "Missing permission", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_catalog_imports(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<ListCatalogImportsQuery>,
) -> Result<Json<CatalogImportListDto>, ApiError> {
    ensure_permission(&auth, BASE)?;
    let (items, total) = service::list_imports(
        &state.db,
        query.limit.unwrap_or(20),
        query.offset.unwrap_or(0),
    )
    .await
    .map_err(|e| ApiError::from(e).with_instance(BASE))?;
    Ok(Json(CatalogImportListDto {
        items: items.into_iter().map(Into::into).collect(),
        total,
    }))
}

/// One import (polled by the Admin while a job runs).
#[utoipa::path(
    get,
    path = "/api/admin/v1/catalog-imports/{id}",
    operation_id = "getAdminCatalogImport",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Import id")),
    responses(
        (status = 200, description = "Import", body = CatalogImportDto),
        (status = 404, description = "Unknown import", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_catalog_import(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<CatalogImportDto>, ApiError> {
    let inst = format!("{BASE}/{id}");
    ensure_permission(&auth, &inst)?;
    let view = service::get_import(&state.db, id)
        .await
        .map_err(|e| ApiError::from(e).with_instance(&inst))?;
    Ok(Json(view.into()))
}

/// Save the mappings and options and run the check (step 2 → 3).
#[utoipa::path(
    put,
    path = "/api/admin/v1/catalog-imports/{id}/mappings",
    operation_id = "updateAdminCatalogImportMappings",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Import id")),
    request_body = UpdateCatalogImportMappingsDto,
    responses(
        (status = 200, description = "Saved; check queued", body = CatalogImportDto),
        (status = 409, description = "Wrong state (`import_state_conflict`)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "A value has no mapping (`mapping_missing`)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_catalog_import_mappings(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<UpdateCatalogImportMappingsDto>,
) -> Result<Json<CatalogImportDto>, ApiError> {
    let inst = format!("{BASE}/{id}/mappings");
    ensure_permission(&auth, &inst)?;
    let view = service::update_mappings(&state.db, id, &body.mappings.into(), &body.options.into())
        .await
        .map_err(|e| ApiError::from(e).with_instance(&inst))?;
    Ok(Json(view.into()))
}

macro_rules! transition_handler {
    ($name:ident, $path:literal, $op:literal, $suffix:literal, $call:path, $audit:literal, $doc:literal) => {
        #[doc = $doc]
        #[utoipa::path(
            post,
            path = $path,
            operation_id = $op,
            tag = "admin",
            params(("id" = Uuid, Path, description = "Import id")),
            responses(
                (status = 200, description = "Import", body = CatalogImportDto),
                (status = 404, description = "Unknown import", body = ProblemDetails, content_type = "application/problem+json"),
                (status = 409, description = "Wrong state (`import_state_conflict`, `import_already_running`)", body = ProblemDetails, content_type = "application/problem+json"),
            )
        )]
        pub async fn $name(
            State(state): State<AppState>,
            auth: AuthenticatedAdmin,
            AdminPath(id): AdminPath<Uuid>,
        ) -> Result<Json<CatalogImportDto>, ApiError> {
            let inst = format!("{BASE}/{id}/{}", $suffix);
            ensure_permission(&auth, &inst)?;
            let view = $call(&state.db, id)
                .await
                .map_err(|e| ApiError::from(e).with_instance(&inst))?;
            tracing::info!(
                target: "gelyan::audit",
                admin_id = %auth.session.admin.id,
                import_id = %id,
                $audit
            );
            Ok(Json(view.into()))
        }
    };
}

transition_handler!(
    post_apply_catalog_import,
    "/api/admin/v1/catalog-imports/{id}/apply",
    "applyAdminCatalogImport",
    "apply",
    service::apply_import,
    "admin started a catalog import",
    "Start writing the checked import into the catalogue."
);
transition_handler!(
    post_resume_catalog_import,
    "/api/admin/v1/catalog-imports/{id}/resume",
    "resumeAdminCatalogImport",
    "resume",
    service::resume_import,
    "admin resumed a catalog import",
    "Resume an interrupted import from its last committed batch."
);
transition_handler!(
    post_cancel_catalog_import,
    "/api/admin/v1/catalog-imports/{id}/cancel",
    "cancelAdminCatalogImport",
    "cancel",
    service::cancel_import,
    "admin canceled a catalog import",
    "Cancel an open import (batches already committed stay)."
);

/// A page of the report, filtered by severity (grouped entries first).
#[utoipa::path(
    get,
    path = "/api/admin/v1/catalog-imports/{id}/report",
    operation_id = "getAdminCatalogImportReport",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Import id"), CatalogImportReportQuery),
    responses(
        (status = 200, description = "Report entries", body = CatalogImportReportPageDto),
        (status = 404, description = "Unknown import or files deleted", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_catalog_import_report(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminQuery(query): AdminQuery<CatalogImportReportQuery>,
) -> Result<Json<CatalogImportReportPageDto>, ApiError> {
    let inst = format!("{BASE}/{id}/report");
    ensure_permission(&auth, &inst)?;
    let rt = runtime(&state, &inst)?;
    let page = service::report_entries(
        &state.db,
        &rt.files,
        id,
        ReportFilter {
            severity: query.severity.map(Into::into),
            offset: query.offset.unwrap_or(0),
            limit: query.limit.unwrap_or(100),
        },
    )
    .await
    .map_err(|e| ApiError::from(e).with_instance(&inst))?;
    Ok(Json(CatalogImportReportPageDto {
        total: page.total,
        items: page.entries.into_iter().map(Into::into).collect(),
    }))
}

/// Download the report as CSV (UTF-8 BOM, `;`, formulas escaped).
#[utoipa::path(
    get,
    path = "/api/admin/v1/catalog-imports/{id}/report.csv",
    operation_id = "downloadAdminCatalogImportReport",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Import id")),
    responses(
        (status = 200, description = "Report CSV", content_type = "text/csv", body = String),
        (status = 404, description = "Unknown import or files deleted", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_catalog_import_report_csv(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Response, ApiError> {
    let inst = format!("{BASE}/{id}/report.csv");
    ensure_permission(&auth, &inst)?;
    let rt = runtime(&state, &inst)?;
    let download = service::report_csv_file(&state.db, &rt.files, id)
        .await
        .map_err(|e| ApiError::from(e).with_instance(&inst))?;
    let opened = tokio::fs::File::open(&download.path).await;
    if download.temporary {
        // The open handle keeps the data readable; the per-request copy leaves no trace.
        let _ = tokio::fs::remove_file(&download.path).await;
    }
    let file = opened.map_err(|_| {
        ApiError::from(GelyanError::NotFound {
            resource: "catalog import report".to_owned(),
        })
        .with_instance(&inst)
    })?;
    let body = Body::from_stream(file_stream(file));
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/csv; charset=utf-8")
        .header(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"rapport-import-catalogue.csv\"",
        )
        .header(header::CACHE_CONTROL, "no-store")
        .body(body)
        .map_err(|err| {
            ApiError::from(GelyanError::Internal {
                message: format!("failed to build the report response: {err}"),
            })
            .with_instance(&inst)
        })
}
