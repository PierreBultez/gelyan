//! Domain types of the product CSV import (`product-csv-import.md` §2, §4, §6, §8).

use std::collections::{BTreeMap, BTreeSet};

use gelyan_types::{GelyanError, WeightUnit};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

/// Dedicated `async_jobs` queue: a long import never delays e-mails or payment jobs.
pub const CATALOG_IMPORT_QUEUE: &str = "catalog_import";
/// Analysis (after upload) and dry-run check (after the mappings) of one import.
pub const JOB_TYPE_CATALOG_IMPORT_ANALYSE_CHECK: &str = "catalog_import.analyse_check";
/// Batch application of one import (re-enqueued for each time slice).
pub const JOB_TYPE_CATALOG_IMPORT_APPLY: &str = "catalog_import.apply";

/// SKUs written per pass-1 batch (one short SQL transaction each).
pub const PASS1_BATCH_SKUS: usize = 100;
/// Configurable parents linked per pass-2 batch.
pub const PASS2_BATCH_PARENTS: usize = 20;
/// Products shown in the price preview of the check.
pub const PREVIEW_PRODUCTS: usize = 5;
/// Default number of errors allowed by *Stop on error* (Magento form default).
pub const DEFAULT_ALLOWED_ERRORS: u32 = 10;
/// Days the uploaded files and the report are kept after the import ends.
pub const IMPORT_FILE_RETENTION_DAYS: i64 = 30;
/// Maximum variants linked to one configurable parent (P1.1).
pub const MAX_VARIANTS_PER_PARENT: usize = 200;
/// Longest SKU accepted (`products.sku` rule).
pub const MAX_SKU_CHARS: usize = 64;

/// Import status (`catalog_imports.status`, §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportStatus {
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

impl ImportStatus {
    pub const ALL: [Self; 10] = [
        Self::Uploaded,
        Self::Analysing,
        Self::AwaitingMapping,
        Self::Checking,
        Self::Checked,
        Self::Importing,
        Self::Completed,
        Self::CompletedWithErrors,
        Self::Failed,
        Self::Canceled,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Uploaded => "uploaded",
            Self::Analysing => "analysing",
            Self::AwaitingMapping => "awaiting_mapping",
            Self::Checking => "checking",
            Self::Checked => "checked",
            Self::Importing => "importing",
            Self::Completed => "completed",
            Self::CompletedWithErrors => "completed_with_errors",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, GelyanError> {
        Self::ALL
            .into_iter()
            .find(|s| s.as_str() == raw)
            .ok_or_else(|| GelyanError::Internal {
                message: format!("unknown catalog import status '{raw}'"),
            })
    }

    /// Final states (`finished_at` is set).
    #[must_use]
    pub const fn is_final(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::CompletedWithErrors | Self::Failed | Self::Canceled
        )
    }

    /// States an operator may cancel from (§2: before `importing` and between batches).
    #[must_use]
    pub const fn is_cancelable(self) -> bool {
        matches!(
            self,
            Self::Uploaded
                | Self::Analysing
                | Self::AwaitingMapping
                | Self::Checking
                | Self::Checked
                | Self::Importing
        )
    }
}

/// Report severity (§6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }

    /// French label used in the downloadable report.
    #[must_use]
    pub const fn label_fr(self) -> &'static str {
        match self {
            Self::Error => "Erreur",
            Self::Warning => "Avertissement",
            Self::Info => "Information",
        }
    }
}

macro_rules! report_codes {
    ($($variant:ident => $code:literal),+ $(,)?) => {
        /// Stable report codes (§6). The serialized form is the code itself.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum ReportCode { $($variant),+ }

        impl ReportCode {
            pub const ALL: &'static [ReportCode] = &[$(ReportCode::$variant),+];

            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self { $(ReportCode::$variant => $code),+ }
            }
        }
    };
}

report_codes! {
    // §6 codes
    EncodingInvalid => "encoding_invalid",
    HeaderMissingSku => "header_missing_sku",
    FieldCountMismatch => "field_count_mismatch",
    SkuNotContiguous => "sku_not_contiguous",
    ScopeDuplicate => "scope_duplicate",
    QuoteUnclosed => "quote_unclosed",
    TypeNotSupported => "type_not_supported",
    TypeChangeRefused => "type_change_refused",
    MappingMissing => "mapping_missing",
    LabelUnknown => "label_unknown",
    ValueInvalid => "value_invalid",
    PriceNotExact => "price_not_exact",
    DateInvalid => "date_invalid",
    DateFormatSuspect => "date_format_suspect",
    UrlKeyConflict => "url_key_conflict",
    CategoryAmbiguous => "category_ambiguous",
    AttributeUnknown => "attribute_unknown",
    OptionMissing => "option_missing",
    AxisInvalid => "axis_invalid",
    VariantMissing => "variant_missing",
    VariantCombinationDuplicate => "variant_combination_duplicate",
    StockBelowReservations => "stock_below_reservations",
    ImageNotFound => "image_not_found",
    ImageAmbiguous => "image_ambiguous",
    ImageInvalid => "image_invalid",
    ImportedAsDraft => "imported_as_draft",
    ColumnIgnored => "column_ignored",
    // Codes added by P1.4d (documented in the spec's implementation notes)
    FileTooLarge => "file_too_large",
    HeaderInvalid => "header_invalid",
    ArchiveInvalid => "archive_invalid",
    ImagesArchiveMissing => "images_archive_missing",
    ImageEntryUnsafe => "image_entry_unsafe",
    GlobalRowMissing => "global_row_missing",
    StoreViewIgnored => "store_view_ignored",
    StoreOverrideIgnored => "store_override_ignored",
    StoreStatusConflict => "store_status_conflict",
    ProductArchived => "product_archived",
    PriceRounded => "price_rounded",
    SpecialPriceNotLower => "special_price_not_lower",
    SpecialPriceExpired => "special_price_expired",
    StockStatusIgnored => "stock_status_ignored",
    CategoryNotFound => "category_not_found",
    CategoryCreated => "category_created",
    AttributeNotInSet => "attribute_not_in_set",
    OptionCreated => "option_created",
    ValueFragmentAttached => "value_fragment_attached",
    VariantAxisMismatch => "variant_axis_mismatch",
    VariantAttachedElsewhere => "variant_attached_elsewhere",
    VariantLimitExceeded => "variant_limit_exceeded",
    DescriptionSanitized => "description_sanitized",
    WriteFailed => "write_failed",
    ImportStopped => "import_stopped",
    ImportInterrupted => "import_interrupted",
}

/// Language of the exporting shop's Admin (§3.6, §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportLanguage {
    Fr,
    En,
}

impl ExportLanguage {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Fr => "fr",
            Self::En => "en",
        }
    }
}

/// Day order of the dates in the file (§4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateFormat {
    /// `dd/mm/yyyy`
    DayMonthYear,
    /// `mm/dd/yyyy`
    MonthDayYear,
    /// `yyyy-mm-dd`
    YearMonthDay,
}

/// What happens to rows in error (§4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorHandling {
    /// Stop when more than `allowed_errors` errors are found.
    StopOnError,
    /// Import every valid SKU and report the others.
    SkipErrors,
}

/// Import options (§4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportOptions {
    pub export_language: ExportLanguage,
    /// Prefilled from the target channel's `default_tax_included` (owner decision).
    pub prices_include_tax: bool,
    pub weight_unit: WeightUnit,
    pub date_format: DateFormat,
    pub allow_price_rounding: bool,
    pub create_categories: bool,
    pub create_options: bool,
    pub error_handling: ErrorHandling,
    pub allowed_errors: u32,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self {
            export_language: ExportLanguage::Fr,
            prices_include_tax: true,
            weight_unit: WeightUnit::Kilogram,
            date_format: DateFormat::DayMonthYear,
            allow_price_rounding: false,
            create_categories: true,
            create_options: true,
            error_handling: ErrorHandling::StopOnError,
            allowed_errors: DEFAULT_ALLOWED_ERRORS,
        }
    }
}

/// Kind of value that needs a mapping (`catalog_import_mappings.source_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MappingKind {
    Website,
    StoreView,
    CategoryRoot,
    TaxClass,
    AttributeSet,
}

impl MappingKind {
    pub const ALL: [Self; 5] = [
        Self::Website,
        Self::StoreView,
        Self::CategoryRoot,
        Self::TaxClass,
        Self::AttributeSet,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Website => "website",
            Self::StoreView => "store_view",
            Self::CategoryRoot => "category_root",
            Self::TaxClass => "tax_class",
            Self::AttributeSet => "attribute_set",
        }
    }
}

/// Mappings chosen by the operator: source value → Gelyan id (`None` = ignore, store views only).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportMappings {
    #[serde(default)]
    pub website: BTreeMap<String, Uuid>,
    #[serde(default)]
    pub store_view: BTreeMap<String, Option<Uuid>>,
    #[serde(default)]
    pub category_root: BTreeMap<String, Uuid>,
    #[serde(default)]
    pub tax_class: BTreeMap<String, Uuid>,
    #[serde(default)]
    pub attribute_set: BTreeMap<String, Uuid>,
}

impl ImportMappings {
    /// Gelyan stores that at least one source store view is mapped to.
    pub fn mapped_stores(&self) -> std::collections::BTreeSet<Uuid> {
        self.store_view.values().flatten().copied().collect()
    }
}

/// Values found by the analysis that need a mapping, with the number of rows concerned.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MappingNeeds {
    #[serde(default)]
    pub website: BTreeMap<String, u64>,
    #[serde(default)]
    pub store_view: BTreeMap<String, u64>,
    #[serde(default)]
    pub category_root: BTreeMap<String, u64>,
    #[serde(default)]
    pub tax_class: BTreeMap<String, u64>,
    #[serde(default)]
    pub attribute_set: BTreeMap<String, u64>,
}

impl MappingNeeds {
    #[must_use]
    pub fn values(&self, kind: MappingKind) -> &BTreeMap<String, u64> {
        match kind {
            MappingKind::Website => &self.website,
            MappingKind::StoreView => &self.store_view,
            MappingKind::CategoryRoot => &self.category_root,
            MappingKind::TaxClass => &self.tax_class,
            MappingKind::AttributeSet => &self.attribute_set,
        }
    }

    pub fn bump(&mut self, kind: MappingKind, value: &str) {
        let map = match kind {
            MappingKind::Website => &mut self.website,
            MappingKind::StoreView => &mut self.store_view,
            MappingKind::CategoryRoot => &mut self.category_root,
            MappingKind::TaxClass => &mut self.tax_class,
            MappingKind::AttributeSet => &mut self.attribute_set,
        };
        *map.entry(value.to_owned()).or_insert(0) += 1;
    }
}

/// Counters shown in the Admin (`catalog_imports.counts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportCounts {
    pub rows: u64,
    pub skus: u64,
    pub created: u64,
    pub updated: u64,
    pub unchanged: u64,
    /// SKUs not written because of an error.
    pub failed: u64,
    pub categories_created: u64,
    pub options_created: u64,
    pub images_added: u64,
    pub variants_linked: u64,
    pub errors: u64,
    pub warnings: u64,
    pub infos: u64,
    /// SKU groups (pass 1) and configurable parents (pass 2) already processed.
    pub processed_skus: u64,
    pub processed_parents: u64,
    pub configurable_parents: u64,
    /// Set by the check: whether « Importer » is allowed.
    pub can_apply: bool,
    /// Set when *Stop on error* stopped the apply job.
    pub stopped_early: bool,
}

/// One product of the price preview, with the price **as it will be displayed** (§2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewProduct {
    pub sku: String,
    pub name: String,
    pub channel_code: String,
    /// Imported amount with its tax mode, e.g. `12,50 €`.
    pub imported_price_display: String,
    pub imported_tax_included: bool,
    /// Amount the storefront will show customers on that channel (its `default_tax_included`).
    pub displayed_price_display: String,
    pub displayed_tax_included: bool,
    pub is_new: bool,
}

/// Restart point of an apply run (§7).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportCheckpoint {
    /// `1` writes products, `2` links configurable parents.
    pub pass: u8,
    /// Ordinal (0-based) of the next SKU group to process in this pass.
    pub next_group: u64,
    /// Last committed SKU (for the operator).
    pub last_sku: Option<String>,
    /// Committed length of `report.jsonl`; a resumed run truncates the file to it.
    pub report_offset: u64,
    pub batches_committed: u64,
    /// Grouped report entries (one per code and column) accumulated so far.
    #[serde(default)]
    pub grouped: Vec<super::report::ReportEntry>,
    /// First products created by the run, for the final summary links.
    #[serde(default)]
    pub created_sample: Vec<CreatedProductLink>,
    /// Severity totals of the entries already in `report.jsonl` (grouped entries excluded).
    #[serde(default)]
    pub row_errors: u64,
    #[serde(default)]
    pub row_warnings: u64,
    #[serde(default)]
    pub row_infos: u64,
    /// Configurable parents written without error in pass 1, with whether pass 1 counted
    /// them as unchanged. Pass 2 links and publishes only them (a parent rejected in pass 1
    /// keeps its current state) and counts a parent it changes as updated.
    #[serde(default)]
    pub accepted_parents: BTreeMap<String, bool>,
    /// Accepted parents the file asks to publish (new, or `product_online` enabled). Pass 2
    /// publishes a draft parent only when it is listed here: attaching variants never
    /// publishes a configurable the merchant keeps in preparation (P14D-012). A checkpoint
    /// written before this field publishes nothing.
    #[serde(default)]
    pub publish_parents: BTreeSet<String>,
}

/// Products listed in the final summary.
pub const CREATED_SAMPLE_SIZE: usize = 50;

/// Read model of one import for the Admin API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogImportView {
    pub id: Uuid,
    pub status: ImportStatus,
    pub csv_bytes: i64,
    pub images_bytes: Option<i64>,
    pub options: ImportOptions,
    pub mappings: ImportMappings,
    pub mapping_needs: MappingNeeds,
    pub counts: ImportCounts,
    pub preview: Vec<PreviewProduct>,
    pub has_report: bool,
    pub can_resume: bool,
    pub failure_code: Option<String>,
    pub created_by_admin_id: Option<Uuid>,
    pub created_by_name: Option<String>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub finished_at: Option<OffsetDateTime>,
    pub files_deleted_at: Option<OffsetDateTime>,
    /// Products created by this import (first 50) for the final summary links.
    pub created_products: Vec<CreatedProductLink>,
}

/// Link to a product created by the import (final summary).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedProductLink {
    pub product_id: Uuid,
    pub sku: String,
}

/// Configurable limits of the upload and the files (§2, `.env.example`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatalogImportLimits {
    pub max_csv_bytes: u64,
    pub max_csv_rows: u64,
    pub max_zip_bytes: u64,
}

impl Default for CatalogImportLimits {
    fn default() -> Self {
        Self {
            max_csv_bytes: 100 * 1024 * 1024,
            max_csv_rows: 200_000,
            max_zip_bytes: 2 * 1024 * 1024 * 1024,
        }
    }
}
