//! Carrier shipping labels from the Admin (P1.4h, `docs/specs/pickup-point-carriers.md §6`).
//!
//! The module owns the label state machine and its side effects:
//! - a request creates a `requested` row and a `shipping.create_label` job in one transaction;
//! - the worker records an attempt **before** calling the carrier, calls it outside any SQL
//!   transaction, writes the PDF under a private storage key, then records the digest, parcel
//!   number and tracking row in a short transaction;
//! - a definite refusal becomes `failed`; any ambiguous outcome becomes `uncertain` and is never
//!   retried automatically — only an explicit operator retry (recorded on the row and in the order
//!   history) may re-open it;
//! - retention deletes the files 90 days after delivery/return/void of the shipment, and erasure
//!   deletes them immediately; the row keeps the parcel number and the SHA-256 digest.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use gelyan_ext::{
    CancelLabelRequest, GelyanRegistry, LabelError, LabelFailureReason, LabelFormat, LabelParty,
    LabelPickupPoint, LabelReadiness, LabelReadinessStatus, LabelRequest, MediaStorage,
    ShippingCarrier,
};
use gelyan_types::{Address, GelyanError};
use serde_json::{Value as JsonValue, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};
use time::OffsetDateTime;
use tokio::io::AsyncReadExt;
use uuid::Uuid;

use crate::pickup::PickupPointSnapshot;
use crate::worker::{AsyncJobHandler, ClaimedAsyncJob, enqueue_async_job_on};

/// Job type creating one carrier label (payload: identifiers only).
pub const JOB_TYPE_SHIPPING_CREATE_LABEL: &str = "shipping.create_label";
/// Private storage prefix of label PDFs
/// (`shipping-labels/{legal_entity_id}/{shipment_id}/{label_id}-a{attempt}.pdf`).
pub const LABEL_STORAGE_PREFIX: &str = "shipping-labels";
/// Maximum label weight accepted by the database (highest mode ceiling of both carriers).
pub const MAX_LABEL_WEIGHT_GRAMS: i64 = 30_000;
/// Maximum accepted label PDF size (matching the carrier download validation, 5 MiB).
pub const MAX_LABEL_PDF_BYTES: usize = 5 * 1024 * 1024;
/// Days a label file is kept after the shipment is delivered, returned or canceled.
pub const LABEL_RETENTION_DAYS: i64 = 90;
/// A `requested` row with an attempt older than this is a crash: it becomes `uncertain`.
pub const LABEL_ATTEMPT_TIMEOUT_SECS: i64 = 600;
/// First deferral after a failed label-file deletion; doubles per attempt up to the cap.
pub const LABEL_CLEANUP_RETRY_BASE_SECS: i64 = 300;
/// Maximum deferral between two deletion attempts of the same file.
pub const LABEL_CLEANUP_RETRY_MAX_SECS: i64 = 6 * 60 * 60;
/// Default queue receiving label jobs (drained by the main worker).
const LABEL_JOB_QUEUE: &str = "default";
/// Attempts of the job itself (transient before-send errors only; never after a carrier call).
const LABEL_JOB_MAX_ATTEMPTS: i32 = 4;
/// Batch size of one retention sweep.
const LABEL_PURGE_BATCH: i32 = 100;
/// Bounded pagination budget of one retention sweep (at most 1000 due files and 1000 orphans).
const LABEL_PURGE_MAX_PAGES: usize = 10;

/// Registry view of the registered shipping carriers, cheap to clone and pass to background jobs.
#[derive(Clone, Default)]
pub struct LabelCarriers {
    map: BTreeMap<String, Arc<dyn ShippingCarrier>>,
}

impl LabelCarriers {
    /// Snapshot every registered carrier of a [`GelyanRegistry`].
    #[must_use]
    pub fn from_registry(registry: &GelyanRegistry) -> Self {
        Self {
            map: registry
                .shipping_carriers_vec()
                .into_iter()
                .map(|carrier| (carrier.code().to_owned(), carrier))
                .collect(),
        }
    }

    /// Build the view from an explicit carrier list (tests and scoped callers).
    #[must_use]
    pub fn from_carriers(carriers: Vec<Arc<dyn ShippingCarrier>>) -> Self {
        Self {
            map: carriers
                .into_iter()
                .map(|carrier| (carrier.code().to_owned(), carrier))
                .collect(),
        }
    }

    /// Resolve a carrier by its stable code.
    #[must_use]
    pub fn get(&self, carrier_code: &str) -> Option<Arc<dyn ShippingCarrier>> {
        self.map.get(carrier_code.trim()).cloned()
    }

    /// Every registered carrier, ordered by code.
    #[must_use]
    pub fn all(&self) -> Vec<Arc<dyn ShippingCarrier>> {
        self.map.values().cloned().collect()
    }
}

/// Persisted status of a shipment label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LabelStatus {
    Requested,
    Created,
    Failed,
    Uncertain,
    Voided,
}

impl LabelStatus {
    /// Stable code stored in `shipment_labels.status`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Requested => "requested",
            Self::Created => "created",
            Self::Failed => "failed",
            Self::Uncertain => "uncertain",
            Self::Voided => "voided",
        }
    }

    /// Parse a stored status.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        Some(match raw {
            "requested" => Self::Requested,
            "created" => Self::Created,
            "failed" => Self::Failed,
            "uncertain" => Self::Uncertain,
            "voided" => Self::Voided,
            _ => return None,
        })
    }
}

/// How a label is voided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelVoidMode {
    /// The published carrier cancellation service confirmed the cancellation.
    Carrier,
    /// The operator confirmed the cancellation on the carrier portal.
    Portal,
}

impl LabelVoidMode {
    /// Stable code stored in `shipment_labels.void_mode`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Carrier => "carrier",
            Self::Portal => "portal",
        }
    }
}

/// Admin/domain projection of one `shipment_labels` row plus its latest job status.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShipmentLabelRecord {
    pub id: Uuid,
    pub shipment_id: Uuid,
    pub carrier_code: String,
    pub status: LabelStatus,
    pub weight_grams: i64,
    pub carrier_reference: String,
    pub parcel_number: Option<String>,
    pub label_storage_key: Option<String>,
    pub label_sha256: Option<String>,
    pub label_format: Option<LabelFormat>,
    pub failure_category: Option<String>,
    /// Request/retry generation owning the current `shipping.create_label` job.
    pub generation: i32,
    pub attempts: i32,
    pub attempt_started_at: Option<OffsetDateTime>,
    pub attempt_finished_at: Option<OffsetDateTime>,
    pub requested_by_admin_id: Uuid,
    pub requested_by_admin_name: Option<String>,
    pub operator_retry_at: Option<OffsetDateTime>,
    pub operator_retry_by_admin_id: Option<Uuid>,
    pub operator_retry_by_admin_name: Option<String>,
    pub operator_retry_reason: Option<String>,
    pub voided_at: Option<OffsetDateTime>,
    pub voided_by_admin_id: Option<Uuid>,
    pub voided_by_admin_name: Option<String>,
    pub void_mode: Option<String>,
    pub void_reason: Option<String>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub file_deleted_at: Option<OffsetDateTime>,
    /// Latest `shipping.create_label` job status (`pending`, `processing`, `completed`, `dead`).
    pub job_status: Option<String>,
    pub job_attempts: Option<i32>,
}

/// Stable opaque version token of one label attempt (P14H-016).
///
/// Built from the attempt generation, attempt count and start instant so the Admin can echo the
/// exact attempt it displayed. The token is `generation:attempts:unix_nanos`; `0` stands for an
/// attempt that has not started yet.
#[must_use]
pub fn label_attempt_version(
    generation: i32,
    attempts: i32,
    attempt_started_at: Option<OffsetDateTime>,
) -> String {
    let started_nanos = attempt_started_at.map_or(0, |started| started.unix_timestamp_nanos());
    format!("{generation}:{attempts}:{started_nanos}")
}

impl ShipmentLabelRecord {
    /// Opaque version token of the attempt currently shown to the operator (P14H-016).
    #[must_use]
    pub fn attempt_version(&self) -> String {
        label_attempt_version(self.generation, self.attempts, self.attempt_started_at)
    }

    /// Whether the label file is currently downloadable.
    #[must_use]
    pub fn has_live_file(&self) -> bool {
        self.status == LabelStatus::Created
            && self.file_deleted_at.is_none()
            && self.label_storage_key.is_some()
    }
}

/// Everything the worker or the Admin needs to know about a shipment before generating a label.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShipmentLabelContext {
    pub shipment_id: Uuid,
    pub shipment_number: String,
    pub shipment_status: String,
    pub carrier_code: String,
    pub method_code: String,
    pub order_id: Uuid,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    pub suggested_weight_grams: i64,
}

/// Preview of the recipient shown in the label dialog. The API masks it for roles without the
/// customer-data permission.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LabelRecipientPreview {
    pub first_name: String,
    pub last_name: String,
    pub company: Option<String>,
    pub street_lines: Vec<String>,
    pub postcode: String,
    pub city: String,
    pub country_code: String,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub pickup_point: Option<LabelPickupPoint>,
}

/// Downloaded label file, after integrity verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelFile {
    pub bytes: Vec<u8>,
    pub format: LabelFormat,
    pub parcel_number: String,
    pub sha256: String,
}

/// Summary of one retention or erasure sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct LabelPurgeReport {
    pub scanned: usize,
    pub deleted: usize,
    pub failures: usize,
    pub skipped: usize,
}

/// Summary of one crash-recovery sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct LabelRecoveryReport {
    pub attempts_recovered: u64,
    pub orphan_requests_failed: u64,
}

/// Summary of the immediate label-file deletion after one erasure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct LabelEraseReport {
    pub deleted: usize,
    /// Storage, prefix or database failures: the retention sweep (or a replay) retries them.
    pub failures: usize,
    /// Files already removed by a concurrent void or retention run.
    pub skipped: usize,
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "shipment labels database error");
    GelyanError::Internal {
        message: "database operation failed".to_owned(),
    }
}

/// Constraint name of a PostgreSQL unique violation, when the error is one.
fn unique_violation_constraint(err: &sqlx::Error) -> Option<&str> {
    match err {
        sqlx::Error::Database(info) if info.code().as_deref() == Some("23505") => info.constraint(),
        _ => None,
    }
}

/// Build the carrier-side reference for a label. It is derived from the label id so a carrier-side
/// duplicate can be recognised, and fits the Mondial Relay `OrderNo` format (`[0-9A-Z_-]{0,15}`).
///
/// It hashes the full UUID: taking the first hex characters of a UUIDv7 would only encode its
/// millisecond timestamp, so labels created in the same 16 ms window would share one carrier
/// reference. The `LBL-` prefix plus 11 uppercase hex digits is exactly 15 characters.
#[must_use]
pub fn carrier_reference_for_label(label_id: Uuid) -> String {
    let digest = sha256_hex(label_id.as_bytes());
    let short: String = digest
        .chars()
        .take(11)
        .collect::<String>()
        .to_ascii_uppercase();
    format!("LBL-{short}")
}

/// Private storage key of a label PDF.
///
/// The attempt suffix makes every carrier attempt write a distinct object: a stale worker that
/// finishes after an operator retry can neither overwrite nor delete the newer attempt's file,
/// and crash recovery knows exactly which object to record as an orphan.
#[must_use]
pub fn label_storage_key(
    legal_entity_id: Uuid,
    shipment_id: Uuid,
    label_id: Uuid,
    attempt: i32,
) -> String {
    format!("{LABEL_STORAGE_PREFIX}/{legal_entity_id}/{shipment_id}/{label_id}-a{attempt}.pdf")
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn orphan_key_is_private(label_id: Uuid, storage_key: &str) -> bool {
    if storage_key.starts_with(&format!("{LABEL_STORAGE_PREFIX}/")) {
        true
    } else {
        tracing::error!(
            label_id = %label_id,
            "refusing to record an orphan label key outside the private prefix"
        );
        false
    }
}

/// Insert one orphan key inside the caller's transaction. An insertion failure aborts the
/// transition: when the transaction rolls back, no orphan row survives.
async fn record_label_orphan_tx(
    tx: &mut Transaction<'_, Postgres>,
    label_id: Uuid,
    storage_key: &str,
) -> Result<(), GelyanError> {
    if !orphan_key_is_private(label_id, storage_key) {
        return Err(GelyanError::Internal {
            message: "refusing to record an orphan label key outside the private prefix".to_owned(),
        });
    }
    sqlx::query(
        "INSERT INTO label_orphan_files (storage_key, label_id) VALUES ($1, $2)
         ON CONFLICT (storage_key) DO NOTHING",
    )
    .bind(storage_key)
    .bind(label_id)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

async fn record_label_orphan_pool(
    pool: &PgPool,
    label_id: Uuid,
    storage_key: &str,
) -> Result<(), GelyanError> {
    if !orphan_key_is_private(label_id, storage_key) {
        return Err(GelyanError::Internal {
            message: "refusing to record an orphan label key outside the private prefix".to_owned(),
        });
    }
    sqlx::query(
        "INSERT INTO label_orphan_files (storage_key, label_id) VALUES ($1, $2)
         ON CONFLICT (storage_key) DO NOTHING",
    )
    .bind(storage_key)
    .bind(label_id)
    .execute(pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Remove an attempt-scoped object that no row references anymore. The orphan row is recorded
/// first so a crash or a deletion failure never loses track of the object; the row is cleared
/// once the object is gone.
async fn discard_unreferenced_label_file(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    label_id: Uuid,
    storage_key: &str,
) {
    let recorded = match record_label_orphan_pool(pool, label_id, storage_key).await {
        Ok(()) => true,
        Err(err) => {
            tracing::error!(
                label_id = %label_id,
                error = %err,
                "orphan label file could not be recorded for later deletion"
            );
            false
        }
    };
    match storage.delete(storage_key).await {
        Ok(()) => {
            if recorded
                && let Err(err) =
                    sqlx::query("DELETE FROM label_orphan_files WHERE storage_key = $1")
                        .bind(storage_key)
                        .execute(pool)
                        .await
            {
                tracing::warn!(
                    label_id = %label_id,
                    error = %err,
                    "could not clear the orphan row of a deleted label file; the sweep will retry it"
                );
            }
        }
        Err(err) => {
            tracing::error!(
                label_id = %label_id,
                error_kind = ?std::mem::discriminant(&err),
                "unreferenced label file could not be deleted; the orphan queue retries it"
            );
        }
    }
}

/// Whether any label row still references `storage_key` (P14H-007).
///
/// After a lost `LostRace` close the winning transaction has committed, so a fresh statement sees
/// a row that references our attempt key. Any live reference, and any database doubt, keeps the
/// file. An orphan row alone is not a live reference: it is a cleanup request for exactly this
/// attempt-scoped key (for example the attempt's earlier crash recovery), so removing it with the
/// unreferenced object is correct.
async fn label_file_is_referenced(pool: &PgPool, storage_key: &str) -> Result<bool, GelyanError> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM shipment_labels WHERE label_storage_key = $1)")
        .bind(storage_key)
        .fetch_one(pool)
        .await
        .map_err(db_err)
}

/// Deferral for a failed label-file deletion: exponential backoff from the base delay, capped.
fn cleanup_retry_delay(attempts: i32) -> time::Duration {
    let exponent = u32::try_from(attempts.saturating_sub(1).max(0))
        .unwrap_or(0)
        .min(16);
    let multiplier = 1_i64.checked_shl(exponent).unwrap_or(i64::MAX);
    let seconds = LABEL_CLEANUP_RETRY_BASE_SECS
        .saturating_mul(multiplier)
        .min(LABEL_CLEANUP_RETRY_MAX_SECS);
    time::Duration::seconds(seconds)
}

fn next_cleanup_attempt_at(now: OffsetDateTime, attempts: i32) -> OffsetDateTime {
    now + cleanup_retry_delay(attempts)
}

fn validate_weight_grams(weight_grams: i64) -> Result<i32, GelyanError> {
    if !(1..=MAX_LABEL_WEIGHT_GRAMS).contains(&weight_grams) {
        let mut fields = BTreeMap::new();
        fields.insert(
            "weight_grams".to_owned(),
            vec![format!(
                "must be between 1 and {MAX_LABEL_WEIGHT_GRAMS} grams"
            )],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "label weight is out of range".to_owned(),
            fields,
        });
    }
    i32::try_from(weight_grams).map_err(|_| GelyanError::Validation {
        code: "validation_failed".to_owned(),
        message: "label weight is out of range".to_owned(),
        fields: BTreeMap::new(),
    })
}

fn clean_optional(raw: Option<&str>, max_len: usize) -> Result<Option<String>, GelyanError> {
    let Some(value) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if value.chars().count() > max_len {
        let mut fields = BTreeMap::new();
        fields.insert(
            "reason".to_owned(),
            vec![format!("must be at most {max_len} characters")],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "reason is too long".to_owned(),
            fields,
        });
    }
    Ok(Some(value.to_owned()))
}

/// Readiness of a label carrier for a scope, without calling the carrier.
pub async fn label_readiness_for_shipment(
    pool: &PgPool,
    carriers: &LabelCarriers,
    shipment_id: Uuid,
) -> Result<(String, LabelReadiness), GelyanError> {
    let row = sqlx::query(
        "SELECT s.carrier_code, o.channel_id, o.store_id
           FROM shipments s JOIN orders o ON o.id = s.order_id
          WHERE s.id = $1",
    )
    .bind(shipment_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("shipment {shipment_id}"),
    })?;
    let carrier_code: String = row.try_get("carrier_code").map_err(db_err)?;
    let channel_id: Uuid = row.try_get("channel_id").map_err(db_err)?;
    let store_id: Uuid = row.try_get("store_id").map_err(db_err)?;
    let readiness = match carriers.get(&carrier_code) {
        Some(carrier) if carrier.supports_labels() => {
            carrier.label_readiness(channel_id, store_id).await
        }
        _ => LabelReadiness::not_supported(),
    };
    Ok((carrier_code, readiness))
}

/// Suggested parcel weight of a shipment, computed from the products of its lines.
pub async fn suggested_label_weight_grams(
    pool: &PgPool,
    shipment_id: Uuid,
) -> Result<i64, GelyanError> {
    let weight: i64 = sqlx::query_scalar(
        "SELECT COALESCE(CEIL(SUM(COALESCE(p.weight_grams, 0)::numeric * si.qty)), 0)::bigint
           FROM shipment_items si
           JOIN order_items oi ON oi.id = si.order_item_id
           LEFT JOIN products p ON p.id = oi.product_id
          WHERE si.shipment_id = $1",
    )
    .bind(shipment_id)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    Ok(weight.max(0))
}

/// Suggested weight for bulk generation, with a completeness flag: every physical line must have
/// a known positive product weight. The single-shipment dialog lets the operator enter a weight,
/// but a bulk request must never send a parcel priced from only part of its physical contents
/// (P14H-015).
async fn suggested_label_weight_for_bulk(
    pool: &PgPool,
    shipment_id: Uuid,
) -> Result<(i64, bool), GelyanError> {
    let (weight, complete): (i64, bool) = sqlx::query_as(
        "SELECT COALESCE(CEIL(SUM(
                    CASE WHEN oi.product_type IN ('virtual', 'downloadable') THEN 0
                         ELSE COALESCE(p.weight_grams, 0)::numeric * si.qty END
                )), 0)::bigint,
                COALESCE(bool_and(
                    oi.product_type IN ('virtual', 'downloadable')
                    OR (p.weight_grams IS NOT NULL AND p.weight_grams > 0)
                ), TRUE)
           FROM shipment_items si
           JOIN order_items oi ON oi.id = si.order_item_id
           LEFT JOIN products p ON p.id = oi.product_id
          WHERE si.shipment_id = $1",
    )
    .bind(shipment_id)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    Ok((weight.max(0), complete))
}

/// Suggested parcel weight for every shipment of an order, in one query.
pub async fn suggested_label_weights_for_order(
    pool: &PgPool,
    order_id: Uuid,
) -> Result<BTreeMap<Uuid, i64>, GelyanError> {
    let rows = sqlx::query(
        "SELECT s.id AS shipment_id,
                COALESCE(CEIL(SUM(COALESCE(p.weight_grams, 0)::numeric * si.qty)), 0)::bigint AS weight
           FROM shipments s
           LEFT JOIN shipment_items si ON si.shipment_id = s.id
           LEFT JOIN order_items oi ON oi.id = si.order_item_id
           LEFT JOIN products p ON p.id = oi.product_id
          WHERE s.order_id = $1
          GROUP BY s.id",
    )
    .bind(order_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut out = BTreeMap::new();
    for row in rows {
        let shipment_id: Uuid = row.try_get("shipment_id").map_err(db_err)?;
        let weight: i64 = row.try_get("weight").map_err(db_err)?;
        out.insert(shipment_id, weight.max(0));
    }
    Ok(out)
}

/// Context of one shipment for label generation (carrier, scope, suggested weight).
pub async fn load_shipment_label_context(
    pool: &PgPool,
    shipment_id: Uuid,
) -> Result<ShipmentLabelContext, GelyanError> {
    let row = sqlx::query(
        "SELECT s.id, s.shipment_number, s.status, s.carrier_code, s.method_code, s.order_id,
                o.channel_id, o.store_id
           FROM shipments s JOIN orders o ON o.id = s.order_id
          WHERE s.id = $1",
    )
    .bind(shipment_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("shipment {shipment_id}"),
    })?;
    let suggested = suggested_label_weight_grams(pool, shipment_id).await?;
    Ok(ShipmentLabelContext {
        shipment_id,
        shipment_number: row.try_get("shipment_number").map_err(db_err)?,
        shipment_status: row.try_get("status").map_err(db_err)?,
        carrier_code: row.try_get("carrier_code").map_err(db_err)?,
        method_code: row.try_get("method_code").map_err(db_err)?,
        order_id: row.try_get("order_id").map_err(db_err)?,
        channel_id: row.try_get("channel_id").map_err(db_err)?,
        store_id: row.try_get("store_id").map_err(db_err)?,
        suggested_weight_grams: suggested,
    })
}

/// Whether a shipment status still allows generating or retrying a label.
#[must_use]
pub fn shipment_status_labelable(status: &str) -> bool {
    matches!(status, "created" | "shipped" | "in_transit")
}

fn readiness_error(carrier_code: &str, readiness: &LabelReadiness) -> GelyanError {
    match readiness.status {
        LabelReadinessStatus::NotSupported => GelyanError::Validation {
            code: "label_not_supported".to_owned(),
            message: format!("carrier '{carrier_code}' does not support shipping labels"),
            fields: BTreeMap::new(),
        },
        _ => GelyanError::Conflict {
            code: "label_configuration_incomplete".to_owned(),
            message: format!(
                "shipping labels for carrier '{carrier_code}' are not ready: check its label credentials, sender address and contract settings"
            ),
        },
    }
}

async fn recipient_preview(
    pool: &PgPool,
    shipment_id: Uuid,
) -> Result<LabelRecipientPreview, GelyanError> {
    let row = sqlx::query(
        "SELECT s.shipping_address_snapshot, s.pickup_point_snapshot, o.customer_email
           FROM shipments s JOIN orders o ON o.id = s.order_id
          WHERE s.id = $1",
    )
    .bind(shipment_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("shipment {shipment_id}"),
    })?;
    let snapshot: JsonValue = row.try_get("shipping_address_snapshot").map_err(db_err)?;
    let pickup_snapshot: Option<JsonValue> =
        row.try_get("pickup_point_snapshot").map_err(db_err)?;
    let email: String = row.try_get("customer_email").map_err(db_err)?;
    let address: Address =
        serde_json::from_value(snapshot).map_err(|_| GelyanError::Validation {
            code: "invalid_shipping_address_snapshot".to_owned(),
            message: "the shipment shipping address snapshot is malformed".to_owned(),
            fields: BTreeMap::new(),
        })?;
    let mut street_lines = vec![address.street_line1.trim().to_owned()];
    if let Some(line2) = address.street_line2.as_deref().map(str::trim)
        && !line2.is_empty()
    {
        street_lines.push(line2.to_owned());
    }
    Ok(LabelRecipientPreview {
        first_name: address.first_name.trim().to_owned(),
        last_name: address.last_name.trim().to_owned(),
        company: address
            .company
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty()),
        street_lines,
        postcode: address.postcode.trim().to_owned(),
        city: address.city.trim().to_owned(),
        country_code: address.country_code.trim().to_ascii_uppercase(),
        phone: address
            .phone
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty()),
        email: Some(email.trim().to_owned()).filter(|e| !e.is_empty()),
        pickup_point: pickup_snapshot
            .as_ref()
            .and_then(|value| PickupPointSnapshot::from_json_value(value).ok())
            .map(|snap| LabelPickupPoint {
                point_id: snap.point_id,
                name: snap.name,
                street_lines: snap.street_lines,
                postcode: snap.postcode,
                city: snap.city,
                country_code: snap.country_code,
            }),
    })
}

/// Recipient preview for the label dialog (read-only; the API masks it for operators).
pub async fn label_recipient_preview(
    pool: &PgPool,
    shipment_id: Uuid,
) -> Result<LabelRecipientPreview, GelyanError> {
    recipient_preview(pool, shipment_id).await
}

fn party_from_preview(preview: &LabelRecipientPreview) -> LabelParty {
    LabelParty {
        first_name: preview.first_name.clone(),
        last_name: preview.last_name.clone(),
        company: preview.company.clone(),
        street_line1: preview.street_lines.first().cloned().unwrap_or_default(),
        street_line2: if preview.street_lines.len() > 1 {
            Some(preview.street_lines[1..].join(", "))
        } else {
            None
        },
        postcode: preview.postcode.clone(),
        city: preview.city.clone(),
        country_code: preview.country_code.clone(),
        phone: preview.phone.clone(),
        email: preview.email.clone(),
    }
}

// ============================================================================
// Reads
// ============================================================================

/// Full label projection. The tail is always a compile-time literal, so the SQL stays static.
macro_rules! label_select_sql {
    ($tail:literal) => {
        concat!(
            r#"
            SELECT l.id, l.shipment_id, l.carrier_code, l.status, l.weight_grams, l.carrier_reference,
                   l.parcel_number, l.label_storage_key, l.label_sha256, l.label_format,
                   l.failure_category, l.generation, l.attempts, l.attempt_started_at,
                   l.attempt_finished_at,
                   l.requested_by_admin_id, l.operator_retry_at, l.operator_retry_by_admin_id,
                   l.operator_retry_reason, l.voided_at, l.voided_by_admin_id, l.void_mode,
                   l.void_reason, l.created_at, l.updated_at, l.file_deleted_at,
                   j.status AS job_status, j.attempts AS job_attempts,
                   NULLIF(BTRIM(ra.first_name || ' ' || ra.last_name), '') AS requested_by_admin_name,
                   NULLIF(BTRIM(oa.first_name || ' ' || oa.last_name), '') AS operator_retry_by_admin_name,
                   NULLIF(BTRIM(va.first_name || ' ' || va.last_name), '') AS voided_by_admin_name
              FROM shipment_labels l
              LEFT JOIN LATERAL (
                  SELECT j.status, j.attempts
                    FROM async_jobs j
                   WHERE j.job_type = 'shipping.create_label'
                     AND j.payload ->> 'label_id' = l.id::text
                   ORDER BY j.created_at DESC, j.id DESC
                   LIMIT 1
              ) j ON TRUE
              LEFT JOIN admin_users ra ON ra.id = l.requested_by_admin_id
              LEFT JOIN admin_users oa ON oa.id = l.operator_retry_by_admin_id
              LEFT JOIN admin_users va ON va.id = l.voided_by_admin_id
            "#,
            $tail
        )
    };
}

const LABEL_SELECT_ONE: &str = label_select_sql!(" WHERE l.id = $1");
const LABEL_SELECT_BY_SHIPMENT: &str =
    label_select_sql!(" WHERE l.shipment_id = $1 ORDER BY l.created_at DESC, l.id DESC");
const LABEL_SELECT_BY_ORDER: &str = label_select_sql!(
    " JOIN shipments s ON s.id = l.shipment_id WHERE s.order_id = $1 ORDER BY l.created_at DESC, l.id DESC"
);

fn label_from_row(row: &sqlx::postgres::PgRow) -> Result<ShipmentLabelRecord, GelyanError> {
    let status_raw: String = row.try_get("status").map_err(db_err)?;
    let status = LabelStatus::parse(&status_raw).ok_or_else(|| GelyanError::Internal {
        message: "stored shipment label status is invalid".to_owned(),
    })?;
    let format_raw: Option<String> = row.try_get("label_format").map_err(db_err)?;
    let label_format = format_raw.as_deref().and_then(LabelFormat::parse);
    let weight: i32 = row.try_get("weight_grams").map_err(db_err)?;
    Ok(ShipmentLabelRecord {
        id: row.try_get("id").map_err(db_err)?,
        shipment_id: row.try_get("shipment_id").map_err(db_err)?,
        carrier_code: row.try_get("carrier_code").map_err(db_err)?,
        status,
        weight_grams: i64::from(weight),
        carrier_reference: row.try_get("carrier_reference").map_err(db_err)?,
        parcel_number: row.try_get("parcel_number").map_err(db_err)?,
        label_storage_key: row.try_get("label_storage_key").map_err(db_err)?,
        label_sha256: row.try_get("label_sha256").map_err(db_err)?,
        label_format,
        failure_category: row.try_get("failure_category").map_err(db_err)?,
        generation: row.try_get("generation").map_err(db_err)?,
        attempts: row.try_get("attempts").map_err(db_err)?,
        attempt_started_at: row.try_get("attempt_started_at").map_err(db_err)?,
        attempt_finished_at: row.try_get("attempt_finished_at").map_err(db_err)?,
        requested_by_admin_id: row.try_get("requested_by_admin_id").map_err(db_err)?,
        requested_by_admin_name: row.try_get("requested_by_admin_name").map_err(db_err)?,
        operator_retry_at: row.try_get("operator_retry_at").map_err(db_err)?,
        operator_retry_by_admin_id: row.try_get("operator_retry_by_admin_id").map_err(db_err)?,
        operator_retry_by_admin_name: row
            .try_get("operator_retry_by_admin_name")
            .map_err(db_err)?,
        operator_retry_reason: row.try_get("operator_retry_reason").map_err(db_err)?,
        voided_at: row.try_get("voided_at").map_err(db_err)?,
        voided_by_admin_id: row.try_get("voided_by_admin_id").map_err(db_err)?,
        voided_by_admin_name: row.try_get("voided_by_admin_name").map_err(db_err)?,
        void_mode: row.try_get("void_mode").map_err(db_err)?,
        void_reason: row.try_get("void_reason").map_err(db_err)?,
        created_at: row.try_get("created_at").map_err(db_err)?,
        updated_at: row.try_get("updated_at").map_err(db_err)?,
        file_deleted_at: row.try_get("file_deleted_at").map_err(db_err)?,
        job_status: row.try_get("job_status").map_err(db_err)?,
        job_attempts: row.try_get("job_attempts").map_err(db_err)?,
    })
}

/// Fetch one label by id.
pub async fn get_shipment_label(
    pool: &PgPool,
    label_id: Uuid,
) -> Result<ShipmentLabelRecord, GelyanError> {
    let row = sqlx::query(LABEL_SELECT_ONE)
        .bind(label_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
        .ok_or_else(|| GelyanError::NotFound {
            resource: format!("shipment label {label_id}"),
        })?;
    label_from_row(&row)
}

/// List every label of a shipment, newest first.
pub async fn list_shipment_labels(
    pool: &PgPool,
    shipment_id: Uuid,
) -> Result<Vec<ShipmentLabelRecord>, GelyanError> {
    let rows = sqlx::query(LABEL_SELECT_BY_SHIPMENT)
        .bind(shipment_id)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
    rows.iter().map(label_from_row).collect()
}

/// List every label of every shipment of an order, grouped by shipment id.
pub async fn list_order_shipment_labels(
    pool: &PgPool,
    order_id: Uuid,
) -> Result<BTreeMap<Uuid, Vec<ShipmentLabelRecord>>, GelyanError> {
    let rows = sqlx::query(LABEL_SELECT_BY_ORDER)
        .bind(order_id)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
    let mut out: BTreeMap<Uuid, Vec<ShipmentLabelRecord>> = BTreeMap::new();
    for row in &rows {
        let record = label_from_row(row)?;
        out.entry(record.shipment_id).or_default().push(record);
    }
    Ok(out)
}

// ============================================================================
// Request
// ============================================================================

/// Create a `requested` label and its job in one transaction (`POST /shipments/{id}/labels`).
///
/// Refuses a canceled/terminal shipment, a non-physical shipment, an unsupported or unready
/// carrier, a weight out of range, and a second active label (`label_already_exists`).
pub async fn request_shipment_label(
    pool: &PgPool,
    carriers: &LabelCarriers,
    shipment_id: Uuid,
    weight_grams: i64,
    requested_by_admin_id: Uuid,
    actor_name: Option<&str>,
) -> Result<ShipmentLabelRecord, GelyanError> {
    let weight = validate_weight_grams(weight_grams)?;
    let context = load_shipment_label_context(pool, shipment_id).await?;
    if !shipment_status_labelable(&context.shipment_status) {
        return Err(GelyanError::Conflict {
            code: "shipment_not_labelable".to_owned(),
            message: "a label cannot be generated for a canceled, delivered or returned shipment"
                .to_owned(),
        });
    }
    let physical: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM shipment_items si JOIN order_items oi ON oi.id = si.order_item_id
              WHERE si.shipment_id = $1 AND oi.product_type NOT IN ('virtual', 'downloadable')
         )",
    )
    .bind(shipment_id)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    if !physical {
        return Err(GelyanError::Validation {
            code: "shipment_not_physical".to_owned(),
            message: "a label can only be generated for a physical shipment".to_owned(),
            fields: BTreeMap::new(),
        });
    }
    let carrier = carriers
        .get(&context.carrier_code)
        .ok_or_else(|| GelyanError::Validation {
            code: "label_not_supported".to_owned(),
            message: format!(
                "carrier '{}' does not support shipping labels",
                context.carrier_code
            ),
            fields: BTreeMap::new(),
        })?;
    if !carrier.supports_labels() {
        return Err(GelyanError::Validation {
            code: "label_not_supported".to_owned(),
            message: format!(
                "carrier '{}' does not support shipping labels",
                context.carrier_code
            ),
            fields: BTreeMap::new(),
        });
    }
    let readiness = carrier
        .label_readiness(context.channel_id, context.store_id)
        .await;
    if !readiness.is_ready() {
        return Err(readiness_error(&context.carrier_code, &readiness));
    }
    if let Err(error) = carrier
        .label_settings(context.channel_id, context.store_id)
        .await
    {
        return Err(label_error_to_api(error, "label_configuration_incomplete"));
    }

    let mut tx = pool.begin().await.map_err(db_err)?;
    let locked = sqlx::query(
        "SELECT s.shipment_number, s.status, s.carrier_code, s.order_id,
                o.channel_id, o.store_id, o.legal_entity_id
           FROM shipments s JOIN orders o ON o.id = s.order_id
          WHERE s.id = $1
          FOR UPDATE OF s",
    )
    .bind(shipment_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("shipment {shipment_id}"),
    })?;
    let status: String = locked.try_get("status").map_err(db_err)?;
    let carrier_code: String = locked.try_get("carrier_code").map_err(db_err)?;
    let order_id: Uuid = locked.try_get("order_id").map_err(db_err)?;
    if !shipment_status_labelable(&status) {
        return Err(GelyanError::Conflict {
            code: "shipment_not_labelable".to_owned(),
            message: "a label cannot be generated for a canceled, delivered or returned shipment"
                .to_owned(),
        });
    }
    if carrier_code != context.carrier_code {
        return Err(GelyanError::Conflict {
            code: "shipment_changed".to_owned(),
            message: "the shipment carrier changed while the label was being requested".to_owned(),
        });
    }
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM shipment_labels
          WHERE shipment_id = $1 AND status IN ('requested', 'created', 'uncertain')
          LIMIT 1",
    )
    .bind(shipment_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;
    if existing.is_some() {
        return Err(GelyanError::Conflict {
            code: "label_already_exists".to_owned(),
            message: "an active label already exists for this shipment".to_owned(),
        });
    }

    let label_id = Uuid::now_v7();
    let carrier_reference = carrier_reference_for_label(label_id);
    let shipment_number: String = locked.try_get("shipment_number").map_err(db_err)?;
    let generation: i32 = 1;
    let insert = sqlx::query(
        "INSERT INTO shipment_labels
             (id, shipment_id, carrier_code, status, weight_grams, carrier_reference,
              requested_by_admin_id, generation)
         VALUES ($1, $2, $3, 'requested', $4, $5, $6, $7)",
    )
    .bind(label_id)
    .bind(shipment_id)
    .bind(&carrier_code)
    .bind(weight)
    .bind(&carrier_reference)
    .bind(requested_by_admin_id)
    .bind(generation)
    .execute(&mut *tx)
    .await;
    if let Err(err) = insert {
        match unique_violation_constraint(&err) {
            // The active-label partial unique index: a concurrent request won the slot.
            Some("idx_shipment_labels_one_active_per_shipment") => {
                return Err(GelyanError::Conflict {
                    code: "label_already_exists".to_owned(),
                    message: "an active label already exists for this shipment".to_owned(),
                });
            }
            // Any other unique violation (a 44-bit reference collision, a UUID collision) is an
            // internal error, not evidence that another label is active for this shipment.
            Some(_) => {
                tracing::error!(error = %err, "shipment label unique constraint violation");
                return Err(db_err(err));
            }
            None => return Err(db_err(err)),
        }
    }
    enqueue_async_job_on(
        &mut tx,
        LABEL_JOB_QUEUE,
        JOB_TYPE_SHIPPING_CREATE_LABEL,
        &json!({ "label_id": label_id, "shipment_id": shipment_id, "generation": generation }),
        LABEL_JOB_MAX_ATTEMPTS,
    )
    .await?;
    insert_label_history_tx(
        &mut tx,
        order_id,
        &format!(
            "Shipment label {carrier_reference} requested for shipment {shipment_number} ({carrier_code}, {weight_grams} g)"
        ),
        requested_by_admin_id,
        actor_name,
    )
    .await?;
    tx.commit().await.map_err(db_err)?;
    get_shipment_label(pool, label_id).await
}

/// Bulk generation from the orders list: one transaction and one job per eligible shipment.
///
/// The caller supplies order ids; each non-terminal shipment of a label-supported carrier gets a
/// label requested with the weight computed from its items (or the caller's override for that
/// shipment). The report has one entry per shipment, plus one `rejected` entry when an order has no
/// shipment at all. No carrier call happens here.
pub async fn request_labels_for_orders(
    pool: &PgPool,
    carriers: &LabelCarriers,
    order_ids: &[Uuid],
    requested_by_admin_id: Uuid,
    actor_name: Option<&str>,
) -> Result<Vec<BulkLabelOutcome>, GelyanError> {
    let mut outcomes = Vec::new();
    let mut seen_orders = BTreeSet::new();
    for &order_id in order_ids {
        // A duplicated order id is reported once: the report has one entry per shipment, not per
        // position in the request.
        if !seen_orders.insert(order_id) {
            continue;
        }
        let shipments = sqlx::query(
            "SELECT s.id, s.shipment_number, s.carrier_code, s.status
               FROM shipments s WHERE s.order_id = $1
              ORDER BY s.created_at ASC, s.id ASC",
        )
        .bind(order_id)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
        if shipments.is_empty() {
            outcomes.push(BulkLabelOutcome {
                order_id,
                shipment_id: None,
                shipment_number: None,
                carrier_code: None,
                status: "rejected".to_owned(),
                label_id: None,
                message: Some("Aucune expédition à étiqueter pour cette commande.".to_owned()),
            });
            continue;
        }
        for shipment in shipments {
            let shipment_id: Uuid = shipment.try_get("id").map_err(db_err)?;
            let shipment_number: String = shipment.try_get("shipment_number").map_err(db_err)?;
            let carrier_code: String = shipment.try_get("carrier_code").map_err(db_err)?;
            let status: String = shipment.try_get("status").map_err(db_err)?;
            if !shipment_status_labelable(&status) {
                outcomes.push(BulkLabelOutcome {
                    order_id,
                    shipment_id: Some(shipment_id),
                    shipment_number: Some(shipment_number),
                    carrier_code: Some(carrier_code),
                    status: "rejected".to_owned(),
                    label_id: None,
                    message: Some("L’expédition est annulée, livrée ou retournée.".to_owned()),
                });
                continue;
            }
            let supported = carriers
                .get(&carrier_code)
                .is_some_and(|c| c.supports_labels());
            if !supported {
                outcomes.push(BulkLabelOutcome {
                    order_id,
                    shipment_id: Some(shipment_id),
                    shipment_number: Some(shipment_number),
                    carrier_code: Some(carrier_code),
                    status: "not_supported".to_owned(),
                    label_id: None,
                    message: Some(
                        "Ce transporteur ne prend pas en charge les étiquettes.".to_owned(),
                    ),
                });
                continue;
            }
            let (weight, complete) = suggested_label_weight_for_bulk(pool, shipment_id)
                .await
                .unwrap_or_default();
            if !complete || weight <= 0 {
                outcomes.push(BulkLabelOutcome {
                    order_id,
                    shipment_id: Some(shipment_id),
                    shipment_number: Some(shipment_number),
                    carrier_code: Some(carrier_code),
                    status: "rejected".to_owned(),
                    label_id: None,
                    message: Some(
                        "Poids des articles inconnu : ouvrez la commande pour saisir le poids."
                            .to_owned(),
                    ),
                });
                continue;
            }
            match request_shipment_label(
                pool,
                carriers,
                shipment_id,
                weight,
                requested_by_admin_id,
                actor_name,
            )
            .await
            {
                Ok(label) => outcomes.push(BulkLabelOutcome {
                    order_id,
                    shipment_id: Some(shipment_id),
                    shipment_number: Some(shipment_number),
                    carrier_code: Some(carrier_code),
                    status: "requested".to_owned(),
                    label_id: Some(label.id),
                    message: None,
                }),
                Err(GelyanError::Conflict { code, .. }) if code == "label_already_exists" => {
                    outcomes.push(BulkLabelOutcome {
                        order_id,
                        shipment_id: Some(shipment_id),
                        shipment_number: Some(shipment_number),
                        carrier_code: Some(carrier_code),
                        status: "already_exists".to_owned(),
                        label_id: None,
                        message: Some(
                            "Une étiquette existe déjà pour cette expédition.".to_owned(),
                        ),
                    })
                }
                Err(GelyanError::Validation { code, .. }) if code == "label_not_supported" => {
                    outcomes.push(BulkLabelOutcome {
                        order_id,
                        shipment_id: Some(shipment_id),
                        shipment_number: Some(shipment_number),
                        carrier_code: Some(carrier_code),
                        status: "not_supported".to_owned(),
                        label_id: None,
                        message: Some(
                            "Ce transporteur ne prend pas en charge les étiquettes.".to_owned(),
                        ),
                    })
                }
                Err(err) => outcomes.push(BulkLabelOutcome {
                    order_id,
                    shipment_id: Some(shipment_id),
                    shipment_number: Some(shipment_number),
                    carrier_code: Some(carrier_code),
                    status: "rejected".to_owned(),
                    label_id: None,
                    message: Some(bulk_error_message(&err)),
                }),
            }
        }
    }
    Ok(outcomes)
}

/// One line of the bulk generation report.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BulkLabelOutcome {
    pub order_id: Uuid,
    pub shipment_id: Option<Uuid>,
    pub shipment_number: Option<String>,
    pub carrier_code: Option<String>,
    /// `requested`, `rejected`, `already_exists` or `not_supported`.
    pub status: String,
    pub label_id: Option<Uuid>,
    pub message: Option<String>,
}

fn bulk_error_message(err: &GelyanError) -> String {
    match err {
        GelyanError::Conflict { code, .. } if code == "label_configuration_incomplete" => {
            "Configuration d’étiquette incomplète pour ce transporteur.".to_owned()
        }
        GelyanError::Conflict { code, .. } if code == "shipment_not_labelable" => {
            "L’expédition ne permet plus de générer une étiquette.".to_owned()
        }
        GelyanError::Validation { code, .. } if code == "shipment_not_physical" => {
            "L’expédition ne contient aucun article physique.".to_owned()
        }
        GelyanError::Validation { code, .. } if code == "validation_failed" => {
            "Poids invalide.".to_owned()
        }
        GelyanError::NotFound { .. } => "Expédition introuvable.".to_owned(),
        _ => "Génération impossible pour cette expédition.".to_owned(),
    }
}

// ============================================================================
// Retry (explicit operator decision)
// ============================================================================

/// Re-open an `uncertain` label after an explicit, audited operator confirmation.
///
/// A new `shipping.create_label` job is created; the same carrier reference and label row are
/// kept. The database trigger refuses `uncertain -> requested` without both the operator id and
/// its timestamp.
pub async fn retry_shipment_label(
    pool: &PgPool,
    carriers: &LabelCarriers,
    label_id: Uuid,
    operator_admin_id: Uuid,
    actor_name: Option<&str>,
    reason: Option<&str>,
) -> Result<ShipmentLabelRecord, GelyanError> {
    retry_shipment_label_versioned(
        pool,
        carriers,
        label_id,
        operator_admin_id,
        actor_name,
        reason,
        None,
    )
    .await
}

/// [`retry_shipment_label`] gated on the attempt version displayed to the operator (P14H-016).
///
/// When `expected_attempt_version` is `Some`, the row read must still describe that exact attempt
/// before any readiness work or carrier call; otherwise the request is refused with
/// `label_retry_not_allowed`. The final transition repeats the generation/attempt predicate, so a
/// race between the read and the write loses safely.
pub async fn retry_shipment_label_versioned(
    pool: &PgPool,
    carriers: &LabelCarriers,
    label_id: Uuid,
    operator_admin_id: Uuid,
    actor_name: Option<&str>,
    reason: Option<&str>,
    expected_attempt_version: Option<&str>,
) -> Result<ShipmentLabelRecord, GelyanError> {
    let reason = clean_optional(reason, 500)?;
    let row = sqlx::query(
        "SELECT l.status, l.carrier_code, l.shipment_id, s.status AS shipment_status,
                l.generation, l.attempts, l.attempt_started_at,
                s.shipment_number, s.order_id, o.channel_id, o.store_id
           FROM shipment_labels l
           JOIN shipments s ON s.id = l.shipment_id
           JOIN orders o ON o.id = s.order_id
          WHERE l.id = $1",
    )
    .bind(label_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("shipment label {label_id}"),
    })?;
    let status: String = row.try_get("status").map_err(db_err)?;
    let generation: i32 = row.try_get("generation").map_err(db_err)?;
    let attempts: i32 = row.try_get("attempts").map_err(db_err)?;
    let attempt_started_at: Option<OffsetDateTime> =
        row.try_get("attempt_started_at").map_err(db_err)?;
    // Bind the confirmation to the attempt the operator saw, before any readiness work or carrier
    // call: a confirmation given for one attempt must never retry a newer one (P14H-016).
    if let Some(expected) = expected_attempt_version {
        let current = label_attempt_version(generation, attempts, attempt_started_at);
        if current != expected {
            return Err(GelyanError::Conflict {
                code: "label_retry_not_allowed".to_owned(),
                message: "the label attempt changed since it was displayed; reload the label and confirm the retry again".to_owned(),
            });
        }
    }
    if status != "uncertain" {
        return Err(GelyanError::Conflict {
            code: "label_retry_not_allowed".to_owned(),
            message: "only an uncertain label can be retried by an operator".to_owned(),
        });
    }
    let shipment_status: String = row.try_get("shipment_status").map_err(db_err)?;
    if !shipment_status_labelable(&shipment_status) {
        return Err(GelyanError::Conflict {
            code: "shipment_not_labelable".to_owned(),
            message: "the shipment is no longer eligible for a label".to_owned(),
        });
    }
    let carrier_code: String = row.try_get("carrier_code").map_err(db_err)?;
    let channel_id: Uuid = row.try_get("channel_id").map_err(db_err)?;
    let store_id: Uuid = row.try_get("store_id").map_err(db_err)?;
    let shipment_id: Uuid = row.try_get("shipment_id").map_err(db_err)?;
    let shipment_number: String = row.try_get("shipment_number").map_err(db_err)?;
    let order_id: Uuid = row.try_get("order_id").map_err(db_err)?;
    let carrier = carriers
        .get(&carrier_code)
        .ok_or_else(|| GelyanError::Validation {
            code: "label_not_supported".to_owned(),
            message: format!("carrier '{carrier_code}' does not support shipping labels"),
            fields: BTreeMap::new(),
        })?;
    if !carrier.supports_labels() {
        return Err(GelyanError::Validation {
            code: "label_not_supported".to_owned(),
            message: format!("carrier '{carrier_code}' does not support shipping labels"),
            fields: BTreeMap::new(),
        });
    }
    let readiness = carrier.label_readiness(channel_id, store_id).await;
    if !readiness.is_ready() {
        return Err(readiness_error(&carrier_code, &readiness));
    }
    if let Err(error) = carrier.label_settings(channel_id, store_id).await {
        return Err(label_error_to_api(error, "label_configuration_incomplete"));
    }

    let mut tx = pool.begin().await.map_err(db_err)?;
    // Re-check the shipment under a share lock: a concurrent delivery/cancellation must answer
    // shipment_not_labelable (409), not trip the database trigger into a 500.
    let current_shipment_status: Option<String> =
        sqlx::query_scalar("SELECT status FROM shipments WHERE id = $1 FOR SHARE")
            .bind(shipment_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
    if !current_shipment_status
        .as_deref()
        .is_some_and(shipment_status_labelable)
    {
        return Err(GelyanError::Conflict {
            code: "shipment_not_labelable".to_owned(),
            message: "the shipment is no longer eligible for a label".to_owned(),
        });
    }
    // The predicate pins the exact attempt read above (and therefore the displayed
    // `attempt_version`): a confirmation given for one attempt never transitions a newer one.
    let updated = sqlx::query(
        "UPDATE shipment_labels
            SET status = 'requested',
                generation = generation + 1,
                operator_retry_at = now(),
                operator_retry_by_admin_id = $2,
                operator_retry_reason = $3,
                attempt_started_at = NULL,
                attempt_finished_at = NULL,
                failure_category = NULL,
                parcel_number = NULL,
                label_sha256 = NULL,
                label_format = NULL,
                label_storage_key = NULL,
                file_deleted_at = NULL,
                updated_at = now()
          WHERE id = $1 AND status = 'uncertain'
            AND generation = $4 AND attempts = $5
            AND attempt_started_at IS NOT DISTINCT FROM $6
          RETURNING carrier_reference, attempts, generation",
    )
    .bind(label_id)
    .bind(operator_admin_id)
    .bind(reason.as_deref())
    .bind(generation)
    .bind(attempts)
    .bind(attempt_started_at)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|err| {
        if matches!(&err, sqlx::Error::Database(info) if info.code().as_deref() == Some("23514")) {
            // The trigger re-checks the shipment and label state in the same statement.
            GelyanError::Conflict {
                code: "shipment_not_labelable".to_owned(),
                message: "the shipment is no longer eligible for a label".to_owned(),
            }
        } else {
            db_err(err)
        }
    })?;
    let Some(updated) = updated else {
        return Err(GelyanError::Conflict {
            code: "label_retry_not_allowed".to_owned(),
            message: "the label is no longer uncertain or its attempt changed; reload the label and confirm the retry again".to_owned(),
        });
    };
    let carrier_reference: String = updated.try_get("carrier_reference").map_err(db_err)?;
    let attempts: i32 = updated.try_get("attempts").map_err(db_err)?;
    let generation: i32 = updated.try_get("generation").map_err(db_err)?;
    enqueue_async_job_on(
        &mut tx,
        LABEL_JOB_QUEUE,
        JOB_TYPE_SHIPPING_CREATE_LABEL,
        &json!({ "label_id": label_id, "shipment_id": shipment_id, "generation": generation }),
        LABEL_JOB_MAX_ATTEMPTS,
    )
    .await?;
    let comment = match reason.as_deref() {
        Some(note) => format!(
            "Shipment label {carrier_reference} retry confirmed by operator for shipment {shipment_number} (previous attempts: {attempts}); note: {note}"
        ),
        None => format!(
            "Shipment label {carrier_reference} retry confirmed by operator for shipment {shipment_number} (previous attempts: {attempts})"
        ),
    };
    insert_label_history_tx(&mut tx, order_id, &comment, operator_admin_id, actor_name).await?;
    tx.commit().await.map_err(db_err)?;
    get_shipment_label(pool, label_id).await
}

// ============================================================================
// Void
// ============================================================================

/// Void a label. Chronopost confirms the cancellation through the published `TrackingServiceWS`;
/// Mondial Relay has no published cancellation service, so the operator must have cancelled the
/// letter of transport on the carrier portal. A voided label releases the active-label index and
/// removes the tracking row it created; its file is deleted while the parcel number and digest
/// stay on the row.
#[allow(
    clippy::too_many_arguments,
    reason = "voiding a label carries the pool, carriers, storage and every audit field explicitly; the service API stays flat for the HTTP handler and tests"
)]
pub async fn void_shipment_label(
    pool: &PgPool,
    carriers: &LabelCarriers,
    storage: &dyn MediaStorage,
    label_id: Uuid,
    mode: LabelVoidMode,
    confirmed: bool,
    operator_admin_id: Uuid,
    actor_name: Option<&str>,
    reason: Option<&str>,
) -> Result<ShipmentLabelRecord, GelyanError> {
    void_shipment_label_versioned(
        pool,
        carriers,
        storage,
        label_id,
        mode,
        confirmed,
        operator_admin_id,
        actor_name,
        reason,
        None,
    )
    .await
}

/// [`void_shipment_label`] gated on the attempt version displayed to the operator (P14H-016).
///
/// When `expected_attempt_version` is `Some`, the row read must still describe that exact attempt
/// before any carrier cancellation call, file deletion, tracking change or audit note; otherwise
/// the request is refused with `label_void_not_allowed`. The final transition repeats the
/// generation/attempt predicate, so a race between the read and the write loses safely.
#[allow(
    clippy::too_many_arguments,
    reason = "voiding a label carries the pool, carriers, storage and every audit field explicitly plus the displayed attempt version; the service API stays flat for the HTTP handler and tests"
)]
pub async fn void_shipment_label_versioned(
    pool: &PgPool,
    carriers: &LabelCarriers,
    storage: &dyn MediaStorage,
    label_id: Uuid,
    mode: LabelVoidMode,
    confirmed: bool,
    operator_admin_id: Uuid,
    actor_name: Option<&str>,
    reason: Option<&str>,
    expected_attempt_version: Option<&str>,
) -> Result<ShipmentLabelRecord, GelyanError> {
    if !confirmed {
        return Err(GelyanError::Validation {
            code: "confirmation_required".to_owned(),
            message: "voiding a label requires an explicit operator confirmation".to_owned(),
            fields: BTreeMap::new(),
        });
    }
    let reason = clean_optional(reason, 500)?;
    let row = sqlx::query(
        "SELECT l.status, l.carrier_code, l.parcel_number, l.label_storage_key, l.shipment_id,
                l.carrier_reference, l.attempts, l.generation, l.attempt_started_at,
                s.shipment_number, s.order_id, s.legal_entity_id,
                o.channel_id, o.store_id
           FROM shipment_labels l
           JOIN shipments s ON s.id = l.shipment_id
           JOIN orders o ON o.id = s.order_id
          WHERE l.id = $1",
    )
    .bind(label_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("shipment label {label_id}"),
    })?;
    let status: String = row.try_get("status").map_err(db_err)?;
    let carrier_code: String = row.try_get("carrier_code").map_err(db_err)?;
    let parcel_number: Option<String> = row.try_get("parcel_number").map_err(db_err)?;
    let storage_key: Option<String> = row.try_get("label_storage_key").map_err(db_err)?;
    let shipment_number: String = row.try_get("shipment_number").map_err(db_err)?;
    let order_id: Uuid = row.try_get("order_id").map_err(db_err)?;
    let carrier_reference: String = row.try_get("carrier_reference").map_err(db_err)?;
    let attempts: i32 = row.try_get("attempts").map_err(db_err)?;
    let generation: i32 = row.try_get("generation").map_err(db_err)?;
    let attempt_started_at: Option<OffsetDateTime> =
        row.try_get("attempt_started_at").map_err(db_err)?;
    let shipment_id: Uuid = row.try_get("shipment_id").map_err(db_err)?;
    let legal_entity_id: Uuid = row.try_get("legal_entity_id").map_err(db_err)?;
    let channel_id: Uuid = row.try_get("channel_id").map_err(db_err)?;
    let store_id: Uuid = row.try_get("store_id").map_err(db_err)?;
    // Bind the confirmation to the attempt the operator saw, before any carrier call, file
    // deletion, tracking change or audit note: a stale dialog must never void a newer attempt
    // (P14H-016).
    if let Some(expected) = expected_attempt_version {
        let current = label_attempt_version(generation, attempts, attempt_started_at);
        if current != expected {
            return Err(GelyanError::Conflict {
                code: "label_void_not_allowed".to_owned(),
                message: "the label attempt changed since it was displayed; reload the label and confirm the cancellation again".to_owned(),
            });
        }
    }
    let attempt_key = label_storage_key(legal_entity_id, shipment_id, label_id, attempts);
    match status.as_str() {
        "created" => {}
        "uncertain" if mode == LabelVoidMode::Portal => {}
        "uncertain" => {
            return Err(GelyanError::Conflict {
                code: "label_void_not_allowed".to_owned(),
                message: "an uncertain label can only be voided after confirming the cancellation on the carrier portal"
                    .to_owned(),
            });
        }
        _ => {
            return Err(GelyanError::Conflict {
                code: "label_void_not_allowed".to_owned(),
                message: "only a created or uncertain label can be voided".to_owned(),
            });
        }
    }

    if mode == LabelVoidMode::Carrier {
        let carrier = carriers
            .get(&carrier_code)
            .ok_or_else(|| GelyanError::Conflict {
                code: "label_not_supported".to_owned(),
                message: format!("carrier '{carrier_code}' is not registered"),
            })?;
        if !carrier.supports_label_cancellation() {
            return Err(GelyanError::Conflict {
                code: "label_cancel_unsupported".to_owned(),
                message: format!(
                    "carrier '{carrier_code}' has no published cancellation service; cancel on its portal and confirm"
                ),
            });
        }
        let parcel_number = parcel_number.clone().ok_or_else(|| GelyanError::Conflict {
            code: "label_void_not_allowed".to_owned(),
            message: "the label has no parcel number to cancel at the carrier".to_owned(),
        })?;
        let request = CancelLabelRequest {
            label_id,
            channel_id,
            store_id,
            carrier_reference: carrier_reference.clone(),
            parcel_number,
        };
        match carrier.cancel_label(&request).await {
            Ok(()) => {}
            Err(error) if error.is_definite_failure() => {
                let category = error
                    .failure_reason()
                    .map_or("cancel_refused", LabelFailureReason::as_str);
                tracing::warn!(
                    label_id = %label_id,
                    carrier = %carrier_code,
                    category,
                    "carrier refused label cancellation"
                );
                return Err(GelyanError::Conflict {
                    code: "label_cancel_refused".to_owned(),
                    message: "the carrier refused to cancel the letter of transport".to_owned(),
                });
            }
            Err(error) => {
                tracing::warn!(
                    label_id = %label_id,
                    carrier = %carrier_code,
                    category = error.category_code(),
                    "label cancellation outcome is uncertain"
                );
                return Err(GelyanError::ServiceUnavailableCode {
                    code: "label_cancel_uncertain".to_owned(),
                    message: "the cancellation could not be confirmed; check the carrier portal before trying again"
                        .to_owned(),
                });
            }
        }
    }

    // Delete the file before recording the void. In carrier mode the carrier already confirmed
    // the cancellation, so the DB transition must still happen; an orphan file is recorded for
    // the housekeeping sweep and never leaves a downloadable label behind. An uncertain label
    // has no recorded key, but a crash between its storage write and result save may have left
    // its attempt-scoped object behind: remove it too.
    //
    // The key is recorded in `label_orphan_files` inside the void transaction below, so a
    // rolled-back void can never leave an orphan row that the sweep would use to delete a file
    // still referenced by a `created` row (P14H-006).
    let mut orphan_file_key: Option<String> = None;
    if let Some(key) = storage_key.as_deref()
        && let Err(err) = storage.delete(key).await
    {
        tracing::error!(
            label_id = %label_id,
            carrier = %carrier_code,
            error_kind = ?std::mem::discriminant(&err),
            "label file deletion failed during void"
        );
        if mode == LabelVoidMode::Portal {
            return Err(GelyanError::ServiceUnavailableCode {
                code: "label_file_delete_failed".to_owned(),
                message: "the label file could not be deleted; no change was made".to_owned(),
            });
        }
        orphan_file_key = Some(key.to_owned());
    } else if storage_key.is_none()
        && status == "uncertain"
        && let Err(err) = storage.delete(&attempt_key).await
    {
        tracing::error!(
            label_id = %label_id,
            carrier = %carrier_code,
            error_kind = ?std::mem::discriminant(&err),
            "uncertain label attempt file could not be deleted during void"
        );
        orphan_file_key = Some(attempt_key.clone());
    }

    let transition = VoidTransition {
        label_id,
        previous_status: if status == "created" {
            LabelStatus::Created
        } else {
            LabelStatus::Uncertain
        },
        mode,
        generation,
        attempts,
        attempt_started_at,
        operator_admin_id,
        reason: reason.as_deref(),
        orphan_file_key: orphan_file_key.as_deref(),
        order_id,
        carrier_reference: &carrier_reference,
        shipment_number: &shipment_number,
        actor_name,
    };
    match apply_void_transition(pool, &transition).await {
        Ok(VoidTransitionOutcome::Applied) => {}
        Ok(VoidTransitionOutcome::LabelChanged) => {
            return Err(GelyanError::Conflict {
                code: "label_void_not_allowed".to_owned(),
                message: "the label attempt changed while it was being voided; reload the label and confirm the cancellation again".to_owned(),
            });
        }
        Err(err) => {
            if mode == LabelVoidMode::Carrier {
                tracing::error!(
                    label_id = %label_id,
                    error = %err,
                    "carrier-confirmed label void could not be recorded; the local state is unchanged"
                );
                return Err(GelyanError::ServiceUnavailableCode {
                    code: "label_cancel_uncertain".to_owned(),
                    message: "the carrier confirmed the cancellation but the local void could not be recorded; check the carrier portal and confirm the cancellation".to_owned(),
                });
            }
            return Err(err);
        }
    }
    if orphan_file_key.is_some() {
        tracing::error!(
            label_id = %label_id,
            "voided label left an orphan file in private storage; recorded for the retention sweep"
        );
    }
    get_shipment_label(pool, label_id).await
}

enum VoidTransitionOutcome {
    Applied,
    LabelChanged,
}

struct VoidTransition<'a> {
    label_id: Uuid,
    previous_status: LabelStatus,
    mode: LabelVoidMode,
    generation: i32,
    attempts: i32,
    attempt_started_at: Option<OffsetDateTime>,
    operator_admin_id: Uuid,
    reason: Option<&'a str>,
    orphan_file_key: Option<&'a str>,
    order_id: Uuid,
    carrier_reference: &'a str,
    shipment_number: &'a str,
    actor_name: Option<&'a str>,
}

/// Apply the void transition, the tracking-row removal, the audit note and the orphan-key record
/// in one transaction. The final predicate compares the generation, attempt count and attempt
/// start read before the carrier/storage work — the same values the displayed `attempt_version`
/// is built from — so a portal confirmation can never be attributed to a newer attempt that
/// started meanwhile (P14H-016). When the transaction rolls back, no orphan row and no audit note
/// survive (P14H-006).
async fn apply_void_transition(
    pool: &PgPool,
    transition: &VoidTransition<'_>,
) -> Result<VoidTransitionOutcome, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let updated = match transition.previous_status {
        LabelStatus::Created => sqlx::query(
            "UPDATE shipment_labels
                SET status = 'voided',
                    voided_at = now(),
                    voided_by_admin_id = $2,
                    void_mode = $3,
                    void_reason = $4,
                    label_storage_key = NULL,
                    file_deleted_at = COALESCE(file_deleted_at, now()),
                    updated_at = now()
              WHERE id = $1 AND status = 'created'
                AND generation = $5 AND attempts = $6
                AND attempt_started_at IS NOT DISTINCT FROM $7
              RETURNING id",
        )
        .bind(transition.label_id)
        .bind(transition.operator_admin_id)
        .bind(transition.mode.as_str())
        .bind(transition.reason)
        .bind(transition.generation)
        .bind(transition.attempts)
        .bind(transition.attempt_started_at)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?,
        _ => sqlx::query(
            "UPDATE shipment_labels
                SET status = 'voided',
                    voided_at = now(),
                    voided_by_admin_id = $2,
                    void_mode = 'portal',
                    void_reason = $3,
                    updated_at = now()
              WHERE id = $1 AND status = 'uncertain'
                AND generation = $4 AND attempts = $5
                AND attempt_started_at IS NOT DISTINCT FROM $6
              RETURNING id",
        )
        .bind(transition.label_id)
        .bind(transition.operator_admin_id)
        .bind(transition.reason)
        .bind(transition.generation)
        .bind(transition.attempts)
        .bind(transition.attempt_started_at)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?,
    };
    if updated.is_none() {
        tx.rollback().await.map_err(db_err)?;
        return Ok(VoidTransitionOutcome::LabelChanged);
    }
    if let Some(key) = transition.orphan_file_key {
        record_label_orphan_tx(&mut tx, transition.label_id, key).await?;
    }
    // Remove exactly the tracking row added by this label; manually entered rows stay.
    sqlx::query("DELETE FROM shipment_tracks WHERE source_label_id = $1")
        .bind(transition.label_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    let comment = match transition.reason {
        Some(note) => format!(
            "Shipment label {} voided for shipment {} ({}); note: {note}",
            transition.carrier_reference,
            transition.shipment_number,
            transition.mode.as_str()
        ),
        None => format!(
            "Shipment label {} voided for shipment {} ({})",
            transition.carrier_reference,
            transition.shipment_number,
            transition.mode.as_str()
        ),
    };
    insert_label_history_tx(
        &mut tx,
        transition.order_id,
        &comment,
        transition.operator_admin_id,
        transition.actor_name,
    )
    .await?;
    tx.commit().await.map_err(db_err)?;
    Ok(VoidTransitionOutcome::Applied)
}

// ============================================================================
// Download
// ============================================================================

/// Download a created label PDF after verifying its SHA-256 digest.
///
/// The digest is verified **before** any byte is returned. A missing file on disk is recorded as
/// deleted so the row stays coherent; a mismatching digest refuses the download and logs an alert.
pub async fn download_shipment_label(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    label_id: Uuid,
) -> Result<LabelFile, GelyanError> {
    let label = get_shipment_label(pool, label_id).await?;
    // The PDF is personal data of the recipient. Once the order is restricted (erasure, purpose
    // ended) or anonymised, no byte may be delivered to any Admin role, even when the storage
    // deletion failed and the key still exists for the retry/sweep (P14H-001).
    let order_open: bool = sqlx::query_scalar(
        "SELECT privacy_order_open(s.order_id)
           FROM shipment_labels l
           JOIN shipments s ON s.id = l.shipment_id
          WHERE l.id = $1",
    )
    .bind(label_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .unwrap_or(false);
    if !order_open {
        return Err(GelyanError::Conflict {
            code: "label_file_deleted".to_owned(),
            message:
                "the order is no longer open for label download; the file is reserved for cleanup"
                    .to_owned(),
        });
    }
    // A deleted file (void, retention, erasure) always answers with the clear deleted message,
    // even when the label is no longer `created` (a voided label).
    if label.file_deleted_at.is_some() {
        return Err(GelyanError::Conflict {
            code: "label_file_deleted".to_owned(),
            message: "the label file has been deleted (retention, erasure or void); the parcel number and digest remain on record"
                .to_owned(),
        });
    }
    if label.status != LabelStatus::Created {
        if label.status == LabelStatus::Voided {
            return Err(GelyanError::Conflict {
                code: "label_file_deleted".to_owned(),
                message: "the label was voided; no file is available".to_owned(),
            });
        }
        return Err(GelyanError::Conflict {
            code: "label_not_ready".to_owned(),
            message: "the label is not ready for download yet".to_owned(),
        });
    }
    let Some(key) = label.label_storage_key.as_deref() else {
        return Err(GelyanError::Conflict {
            code: "label_file_deleted".to_owned(),
            message: "the label file is no longer available".to_owned(),
        });
    };
    let bytes = match read_bounded_label_pdf(storage, key).await? {
        LabelPdfRead::Missing => {
            // The database thought the file existed: reconcile and report a clear,
            // non-retryable state instead of an internal error.
            let now = OffsetDateTime::now_utc();
            let _ = sqlx::query(
                "UPDATE shipment_labels
                    SET label_storage_key = NULL, file_deleted_at = $2, updated_at = $2
                  WHERE id = $1 AND status = 'created' AND file_deleted_at IS NULL",
            )
            .bind(label_id)
            .bind(now)
            .execute(pool)
            .await;
            tracing::error!(
                label_id = %label_id,
                shipment_id = %label.shipment_id,
                "label file missing from private storage; row marked deleted"
            );
            return Err(GelyanError::Conflict {
                code: "label_file_deleted".to_owned(),
                message: "the label file is missing from private storage".to_owned(),
            });
        }
        LabelPdfRead::Oversized => {
            tracing::error!(
                label_id = %label_id,
                shipment_id = %label.shipment_id,
                max_bytes = MAX_LABEL_PDF_BYTES,
                "label file exceeds the accepted size; download refused"
            );
            return Err(GelyanError::Conflict {
                code: "label_integrity_failed".to_owned(),
                message: "the label file exceeds the accepted size; download refused".to_owned(),
            });
        }
        LabelPdfRead::Bytes(bytes) => bytes,
    };
    let expected = label.label_sha256.as_deref().unwrap_or_default();
    let actual = sha256_hex(&bytes);
    if expected.is_empty() || !constant_time_eq(expected.as_bytes(), actual.as_bytes()) {
        tracing::error!(
            label_id = %label_id,
            shipment_id = %label.shipment_id,
            "label file digest mismatch; download refused"
        );
        return Err(GelyanError::Conflict {
            code: "label_integrity_failed".to_owned(),
            message: "the label file digest does not match the recorded digest; download refused"
                .to_owned(),
        });
    }
    Ok(LabelFile {
        bytes,
        format: label.label_format.unwrap_or_default(),
        parcel_number: label.parcel_number.unwrap_or_default(),
        sha256: actual,
    })
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    left.len() == right.len() && bool::from(left.ct_eq(right))
}

enum LabelPdfRead {
    Missing,
    Oversized,
    Bytes(Vec<u8>),
}

fn label_storage_unavailable() -> GelyanError {
    GelyanError::ServiceUnavailableCode {
        code: "label_storage_unavailable".to_owned(),
        message: "private label storage is unavailable".to_owned(),
    }
}

/// Read one label object with a hard memory bound. The metadata probe refuses an oversized
/// object on backends that can report a size without reading it (local disk), and the bounded
/// `open` read (`MAX_LABEL_PDF_BYTES + 1` bytes) still protects against an object that grew after
/// the probe or a backend whose metadata is unavailable/lies. The accepted buffer is then
/// verified against the recorded SHA-256 digest before any byte is returned.
async fn read_bounded_label_pdf(
    storage: &dyn MediaStorage,
    key: &str,
) -> Result<LabelPdfRead, GelyanError> {
    let max_bytes = u64::try_from(MAX_LABEL_PDF_BYTES).unwrap_or(u64::MAX);
    let Some(size) = storage
        .metadata(key)
        .await
        .map_err(|_| label_storage_unavailable())?
    else {
        return Ok(LabelPdfRead::Missing);
    };
    if size > max_bytes {
        return Ok(LabelPdfRead::Oversized);
    }
    let Some(reader) = storage
        .open(key)
        .await
        .map_err(|_| label_storage_unavailable())?
    else {
        return Ok(LabelPdfRead::Missing);
    };
    let mut limited = reader.take(max_bytes.saturating_add(1));
    let initial_capacity = usize::try_from(size).unwrap_or(0).min(MAX_LABEL_PDF_BYTES);
    let mut bytes = Vec::with_capacity(initial_capacity);
    limited
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| label_storage_unavailable())?;
    if bytes.len() > MAX_LABEL_PDF_BYTES {
        return Ok(LabelPdfRead::Oversized);
    }
    Ok(LabelPdfRead::Bytes(bytes))
}

// ============================================================================
// Worker
// ============================================================================

struct LabelSource {
    shipment_id: Uuid,
    shipment_status: String,
    order_number: String,
    legal_entity_id: Uuid,
    channel_id: Uuid,
    store_id: Uuid,
    carrier_code: String,
    method_code: String,
    label_status: String,
    weight_grams: i32,
    carrier_reference: String,
    generation: i32,
    attempts: i32,
    attempt_started_at: Option<OffsetDateTime>,
}

async fn load_label_source(
    pool: &PgPool,
    label_id: Uuid,
) -> Result<Option<LabelSource>, GelyanError> {
    let row = sqlx::query(
        "SELECT l.shipment_id, l.carrier_code, l.status AS label_status,
                l.weight_grams, l.carrier_reference, l.generation, l.attempts,
                l.attempt_started_at,
                s.status AS shipment_status, s.method_code, s.legal_entity_id,
                o.order_number, o.channel_id, o.store_id
           FROM shipment_labels l
           JOIN shipments s ON s.id = l.shipment_id
           JOIN orders o ON o.id = s.order_id
          WHERE l.id = $1",
    )
    .bind(label_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(LabelSource {
        shipment_id: row.try_get("shipment_id").map_err(db_err)?,
        shipment_status: row.try_get("shipment_status").map_err(db_err)?,
        order_number: row.try_get("order_number").map_err(db_err)?,
        legal_entity_id: row.try_get("legal_entity_id").map_err(db_err)?,
        channel_id: row.try_get("channel_id").map_err(db_err)?,
        store_id: row.try_get("store_id").map_err(db_err)?,
        carrier_code: row.try_get("carrier_code").map_err(db_err)?,
        method_code: row.try_get("method_code").map_err(db_err)?,
        label_status: row.try_get("label_status").map_err(db_err)?,
        weight_grams: row.try_get("weight_grams").map_err(db_err)?,
        carrier_reference: row.try_get("carrier_reference").map_err(db_err)?,
        generation: row.try_get("generation").map_err(db_err)?,
        attempts: row.try_get("attempts").map_err(db_err)?,
        attempt_started_at: row.try_get("attempt_started_at").map_err(db_err)?,
    }))
}

/// Test-only fault injection for the label worker (hidden from documentation; production code
/// always uses the default no-op hooks installed by [`ShipmentLabelJobHandler::new`]).
#[doc(hidden)]
#[derive(Default)]
pub struct LabelHandlerTestHooks {
    save_fault: AtomicU8,
    reconcile_unavailable: AtomicBool,
    recovery_gate: Mutex<Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
    reconcile_close_gate: Mutex<Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
}

impl LabelHandlerTestHooks {
    const SAVE_FAULT_AFTER_COMMIT: u8 = 1;
    const SAVE_FAULT_ROLLBACK: u8 = 2;

    /// Make the next `save_created` commit for real and then report a lost acknowledgement.
    #[doc(hidden)]
    pub fn fail_next_save_after_commit(&self) {
        self.save_fault
            .store(Self::SAVE_FAULT_AFTER_COMMIT, Ordering::SeqCst);
    }

    /// Make the next `save_created` roll its transaction back and report an error.
    #[doc(hidden)]
    pub fn fail_next_save_with_rollback(&self) {
        self.save_fault
            .store(Self::SAVE_FAULT_ROLLBACK, Ordering::SeqCst);
    }

    /// Make the next post-save reconciliation report that the database state is unavailable.
    #[doc(hidden)]
    pub fn make_next_reconcile_unavailable(&self) {
        self.reconcile_unavailable.store(true, Ordering::SeqCst);
    }

    /// Pause the interrupted-attempt recovery after loading the label and before its transition.
    #[doc(hidden)]
    pub fn pause_recovery_before_transition(
        &self,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    ) {
        if let Ok(mut gate) = self.recovery_gate.lock() {
            *gate = Some((entered, release));
        }
    }

    /// Pause save reconciliation after its initial read and before its conditional close
    /// (P14H-007 regression test: a concurrent created row wins the close).
    #[doc(hidden)]
    pub fn pause_reconcile_before_close(
        &self,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    ) {
        if let Ok(mut gate) = self.reconcile_close_gate.lock() {
            *gate = Some((entered, release));
        }
    }

    fn take_save_fault(&self) -> u8 {
        self.save_fault.swap(0, Ordering::SeqCst)
    }

    fn take_reconcile_unavailable(&self) -> bool {
        self.reconcile_unavailable.swap(false, Ordering::SeqCst)
    }

    async fn wait_recovery_gate(&self) {
        let gate = self
            .recovery_gate
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Some((entered, release)) = gate {
            entered.notify_one();
            release.notified().await;
        }
    }

    async fn wait_reconcile_close_gate(&self) {
        let gate = self
            .reconcile_close_gate
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Some((entered, release)) = gate {
            entered.notify_one();
            release.notified().await;
        }
    }
}

enum SaveCreatedOutcome {
    Created,
    AttemptNoLongerCurrent,
}

enum CloseAttemptOutcome {
    Closed,
    LostRace,
}

/// Background handler for `shipping.create_label`.
pub struct ShipmentLabelJobHandler {
    pool: PgPool,
    carriers: LabelCarriers,
    storage: Arc<dyn MediaStorage>,
    hooks: LabelHandlerTestHooks,
}

impl ShipmentLabelJobHandler {
    /// Build the handler from the worker's pool, carrier registry and private storage.
    #[must_use]
    pub fn new(pool: PgPool, carriers: LabelCarriers, storage: Arc<dyn MediaStorage>) -> Self {
        Self {
            pool,
            carriers,
            storage,
            hooks: LabelHandlerTestHooks::default(),
        }
    }

    /// Install test-only fault injection (integration tests only; the worker never calls this).
    #[doc(hidden)]
    #[must_use]
    pub fn with_test_hooks(mut self, hooks: LabelHandlerTestHooks) -> Self {
        self.hooks = hooks;
        self
    }

    async fn fail_without_attempt(
        &self,
        label_id: Uuid,
        shipment_id: Uuid,
        generation: i32,
        reason: LabelFailureReason,
    ) -> Result<(), GelyanError> {
        let changed = sqlx::query(
            "UPDATE shipment_labels
                SET status = 'failed', failure_category = $3, updated_at = now()
              WHERE id = $1 AND status = 'requested' AND generation = $2
                AND attempt_started_at IS NULL",
        )
        .bind(label_id)
        .bind(generation)
        .bind(reason.as_str())
        .execute(&self.pool)
        .await
        .map_err(db_err)?
        .rows_affected();
        if changed > 0 {
            tracing::warn!(
                label_id = %label_id,
                shipment_id = %shipment_id,
                failure_category = reason.as_str(),
                "label failed before any carrier call"
            );
        }
        Ok(())
    }

    /// Move the current attempt to `uncertain` only when it is still the attempt that produced
    /// this result. A late response from an older attempt is ignored (P14H-003).
    async fn mark_uncertain(
        &self,
        label_id: Uuid,
        shipment_id: Uuid,
        generation: i32,
        attempt_number: i32,
        started_at: OffsetDateTime,
        reason: LabelFailureReason,
    ) -> Result<bool, GelyanError> {
        let changed = sqlx::query(
            "UPDATE shipment_labels
                SET status = 'uncertain', failure_category = $5,
                    attempt_finished_at = now(), updated_at = now()
              WHERE id = $1 AND status = 'requested' AND generation = $2
                AND attempts = $3 AND attempt_started_at = $4",
        )
        .bind(label_id)
        .bind(generation)
        .bind(attempt_number)
        .bind(started_at)
        .bind(reason.as_str())
        .execute(&self.pool)
        .await
        .map_err(db_err)?
        .rows_affected();
        if changed == 0 {
            tracing::warn!(
                label_id = %label_id,
                shipment_id = %shipment_id,
                generation,
                attempt = attempt_number,
                failure_category = reason.as_str(),
                "late label result ignored: the attempt or generation changed"
            );
            return Ok(false);
        }
        tracing::warn!(
            label_id = %label_id,
            shipment_id = %shipment_id,
            failure_category = reason.as_str(),
            changed,
            "label outcome is uncertain; no automatic retry"
        );
        Ok(true)
    }

    /// Recover an attempt left open by a vanished worker (crash or lost lease). The worker must
    /// never call the carrier again for this attempt: it wins the conditional
    /// `requested -> uncertain` transition and records the attempt-scoped file key as an orphan
    /// in the same transaction **before** deleting anything. If a concurrent creation or a
    /// newer request already changed the label, the transition loses and the file is left
    /// untouched (P14H-005).
    async fn recover_interrupted_attempt(
        &self,
        source: &LabelSource,
        label_id: Uuid,
    ) -> Result<(), GelyanError> {
        let Some(started_at) = source.attempt_started_at else {
            return Ok(());
        };
        let attempt_number = source.attempts;
        let attempt_key = label_storage_key(
            source.legal_entity_id,
            source.shipment_id,
            label_id,
            attempt_number,
        );
        self.hooks.wait_recovery_gate().await;
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let updated = sqlx::query(
            "UPDATE shipment_labels
                SET status = 'uncertain', failure_category = $5,
                    attempt_finished_at = now(), updated_at = now()
              WHERE id = $1 AND status = 'requested' AND generation = $2
                AND attempts = $3 AND attempt_started_at = $4
              RETURNING id",
        )
        .bind(label_id)
        .bind(source.generation)
        .bind(attempt_number)
        .bind(started_at)
        .bind(LabelFailureReason::Interrupted.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
        if updated.is_none() {
            tx.rollback().await.map_err(db_err)?;
            tracing::warn!(
                label_id = %label_id,
                shipment_id = %source.shipment_id,
                attempt = attempt_number,
                "interrupted attempt recovery lost the transition; the winning attempt is left untouched"
            );
            return Ok(());
        }
        record_label_orphan_tx(&mut tx, label_id, &attempt_key).await?;
        tx.commit().await.map_err(db_err)?;
        // We won the transition and the orphan key is durably queued: only now delete the object.
        match self.storage.delete(&attempt_key).await {
            Ok(()) => {
                if let Err(err) =
                    sqlx::query("DELETE FROM label_orphan_files WHERE storage_key = $1")
                        .bind(&attempt_key)
                        .execute(&self.pool)
                        .await
                {
                    tracing::warn!(
                        label_id = %label_id,
                        error = %err,
                        "could not clear the orphan row of the recovered attempt file; the sweep will retry it"
                    );
                }
                tracing::warn!(
                    label_id = %label_id,
                    shipment_id = %source.shipment_id,
                    attempt = attempt_number,
                    "interrupted label attempt recovered as uncertain"
                );
            }
            Err(err) => {
                tracing::error!(
                    label_id = %label_id,
                    error_kind = ?std::mem::discriminant(&err),
                    "interrupted attempt label file could not be deleted; orphan recorded for the sweep"
                );
            }
        }
        Ok(())
    }

    /// Conditionally close an attempt that is still open and uncreated after a save error, and
    /// queue its attempt-scoped PDF as an orphan in the same transaction. The PDF is deleted only
    /// after the transaction commits for the winner.
    async fn close_uncreated_attempt_with_orphan(
        &self,
        label_id: Uuid,
        generation: i32,
        attempt_number: i32,
        started_at: OffsetDateTime,
        storage_key: &str,
    ) -> Result<CloseAttemptOutcome, GelyanError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let updated = sqlx::query(
            "UPDATE shipment_labels
                SET status = 'uncertain', failure_category = $5,
                    attempt_finished_at = now(), updated_at = now()
              WHERE id = $1 AND status = 'requested' AND generation = $2
                AND attempts = $3 AND attempt_started_at = $4
              RETURNING id",
        )
        .bind(label_id)
        .bind(generation)
        .bind(attempt_number)
        .bind(started_at)
        .bind(LabelFailureReason::Interrupted.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
        if updated.is_none() {
            tx.rollback().await.map_err(db_err)?;
            return Ok(CloseAttemptOutcome::LostRace);
        }
        record_label_orphan_tx(&mut tx, label_id, storage_key).await?;
        tx.commit().await.map_err(db_err)?;
        match self.storage.delete(storage_key).await {
            Ok(()) => {
                if let Err(err) =
                    sqlx::query("DELETE FROM label_orphan_files WHERE storage_key = $1")
                        .bind(storage_key)
                        .execute(&self.pool)
                        .await
                {
                    tracing::warn!(
                        label_id = %label_id,
                        error = %err,
                        "could not clear the orphan row after closing an unrecorded attempt; the sweep will retry it"
                    );
                }
                tracing::warn!(
                    label_id = %label_id,
                    attempt = attempt_number,
                    "unrecorded label attempt closed as uncertain; attempt PDF removed"
                );
            }
            Err(err) => {
                tracing::error!(
                    label_id = %label_id,
                    error_kind = ?std::mem::discriminant(&err),
                    "unrecorded label attempt PDF could not be deleted; orphan recorded for the sweep"
                );
            }
        }
        Ok(CloseAttemptOutcome::Closed)
    }

    /// Reconcile a failed or superseded `save_created` on a fresh connection (P14H-007).
    ///
    /// - If the row is now `created` with our attempt key, digest and parcel number, the commit
    ///   actually succeeded despite the error: keep the PDF.
    /// - If our attempt is still open and uncreated, close it conditionally with an orphan record.
    /// - If the attempt/generation changed, leave the newer work untouched and remove only our
    ///   attempt-scoped object.
    /// - If the database state cannot be established, leave the attempt and the file for recovery.
    #[allow(
        clippy::too_many_arguments,
        reason = "reconciliation needs the exact attempt identity and the artifact triple that identifies our committed row"
    )]
    async fn reconcile_save_failure(
        &self,
        label_id: Uuid,
        shipment_id: Uuid,
        generation: i32,
        attempt_number: i32,
        started_at: OffsetDateTime,
        storage_key: &str,
        sha256: &str,
        parcel_number: &str,
    ) -> Result<(), GelyanError> {
        if self.hooks.take_reconcile_unavailable() {
            tracing::error!(
                label_id = %label_id,
                shipment_id = %shipment_id,
                "label save reconciliation is unavailable; leaving the attempt and file for recovery"
            );
            return Err(GelyanError::Internal {
                message: "label save outcome could not be reconciled; attempt left for recovery"
                    .to_owned(),
            });
        }
        let row = sqlx::query(
            "SELECT status, generation, attempts, attempt_started_at,
                    label_storage_key, label_sha256, parcel_number
               FROM shipment_labels WHERE id = $1",
        )
        .bind(label_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| {
            tracing::error!(
                label_id = %label_id,
                error = %err,
                "label save reconciliation failed; leaving the attempt and file for recovery"
            );
            db_err(err)
        })?
        .ok_or_else(|| {
            tracing::error!(
                label_id = %label_id,
                "label disappeared during save reconciliation; leaving the file for recovery"
            );
            GelyanError::Internal {
                message: "label save outcome could not be reconciled".to_owned(),
            }
        })?;
        let status: String = row.try_get("status").map_err(db_err)?;
        let row_generation: i32 = row.try_get("generation").map_err(db_err)?;
        let row_attempts: i32 = row.try_get("attempts").map_err(db_err)?;
        let row_started_at: Option<OffsetDateTime> =
            row.try_get("attempt_started_at").map_err(db_err)?;
        let row_key: Option<String> = row.try_get("label_storage_key").map_err(db_err)?;
        let row_sha: Option<String> = row.try_get("label_sha256").map_err(db_err)?;
        let row_parcel: Option<String> = row.try_get("parcel_number").map_err(db_err)?;
        let ours = row_generation == generation
            && row_attempts == attempt_number
            && row_started_at == Some(started_at);
        if status == "created"
            && row_key.as_deref() == Some(storage_key)
            && row_sha.as_deref() == Some(sha256)
            && row_parcel.as_deref() == Some(parcel_number)
        {
            tracing::info!(
                label_id = %label_id,
                shipment_id = %shipment_id,
                attempt = attempt_number,
                "saved label confirmed after a commit ambiguity; keeping the live PDF"
            );
            return Ok(());
        }
        if status == "created" && row_key.as_deref() == Some(storage_key) {
            // A created row references our key (only possible after an unexpected metadata
            // divergence): never delete a file a row may still reference.
            tracing::warn!(
                label_id = %label_id,
                shipment_id = %shipment_id,
                "created label references the attempt key; leaving the PDF in place"
            );
            return Ok(());
        }
        if status == "requested" && ours && row_key.is_none() {
            self.hooks.wait_reconcile_close_gate().await;
            return match self
                .close_uncreated_attempt_with_orphan(
                    label_id,
                    generation,
                    attempt_number,
                    started_at,
                    storage_key,
                )
                .await?
            {
                CloseAttemptOutcome::Closed => Ok(()),
                CloseAttemptOutcome::LostRace => {
                    // Another actor won the transition (typically a still-in-flight commit that
                    // applied our created row). Re-read the reference after the lost close before
                    // deleting: deleting on the blind LostRace branch would remove the winning
                    // PDF (P14H-007).
                    match label_file_is_referenced(&self.pool, storage_key).await {
                        Ok(true) => {
                            tracing::warn!(
                                label_id = %label_id,
                                shipment_id = %shipment_id,
                                attempt = attempt_number,
                                "attempt changed during save reconciliation but the PDF is referenced; keeping it"
                            );
                            Ok(())
                        }
                        Ok(false) => {
                            tracing::warn!(
                                label_id = %label_id,
                                shipment_id = %shipment_id,
                                attempt = attempt_number,
                                "attempt changed during save reconciliation; removing only our unreferenced attempt-scoped file"
                            );
                            discard_unreferenced_label_file(
                                &self.pool,
                                self.storage.as_ref(),
                                label_id,
                                storage_key,
                            )
                            .await;
                            Ok(())
                        }
                        Err(err) => {
                            tracing::error!(
                                label_id = %label_id,
                                error = %err,
                                "could not verify whether a label PDF is referenced during reconciliation; leaving it for recovery"
                            );
                            Err(err)
                        }
                    }
                }
            };
        }
        match label_file_is_referenced(&self.pool, storage_key).await {
            Ok(true) => {
                tracing::warn!(
                    label_id = %label_id,
                    shipment_id = %shipment_id,
                    attempt = attempt_number,
                    "label attempt is superseded but its PDF is still referenced; keeping it"
                );
                return Ok(());
            }
            Ok(false) => {}
            Err(err) => {
                tracing::error!(
                    label_id = %label_id,
                    error = %err,
                    "could not verify whether a label PDF is referenced during reconciliation; leaving it for recovery"
                );
                return Err(err);
            }
        }
        tracing::warn!(
            label_id = %label_id,
            shipment_id = %shipment_id,
            attempt = attempt_number,
            generation,
            row_status = %status,
            row_attempts,
            row_generation,
            "label result belongs to a superseded attempt; removing only its attempt-scoped file"
        );
        discard_unreferenced_label_file(&self.pool, self.storage.as_ref(), label_id, storage_key)
            .await;
        Ok(())
    }
}

#[async_trait::async_trait]
impl AsyncJobHandler for ShipmentLabelJobHandler {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        let label_id = job
            .payload
            .get("label_id")
            .and_then(JsonValue::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| GelyanError::Validation {
                code: "invalid_job_payload".to_owned(),
                message: "shipping.create_label job is missing a valid label_id".to_owned(),
                fields: BTreeMap::new(),
            })?;
        let generation = job
            .payload
            .get("generation")
            .and_then(JsonValue::as_i64)
            .and_then(|value| i32::try_from(value).ok())
            .filter(|value| *value >= 1)
            .ok_or_else(|| GelyanError::Validation {
                code: "invalid_job_payload".to_owned(),
                message: "shipping.create_label job is missing a valid generation".to_owned(),
                fields: BTreeMap::new(),
            })?;
        self.process(label_id, generation).await
    }
}

impl ShipmentLabelJobHandler {
    async fn process(&self, label_id: Uuid, job_generation: i32) -> Result<(), GelyanError> {
        let Some(source) = load_label_source(&self.pool, label_id).await? else {
            tracing::warn!(label_id = %label_id, "label job references a missing label");
            return Ok(());
        };
        let shipment_id = source.shipment_id;
        if source.generation != job_generation {
            // A confirmed operator retry opened a new generation with a new job: this older job
            // must not touch the label, mark an attempt uncertain or delete a file (P14H-004).
            tracing::warn!(
                label_id = %label_id,
                shipment_id = %shipment_id,
                job_generation,
                current_generation = source.generation,
                "stale label job ignored: a newer request generation owns the label"
            );
            return Ok(());
        }
        if source.label_status != "requested" {
            // Already resolved (created, failed, uncertain or voided): replay is a no-op.
            return Ok(());
        }
        if source.attempt_started_at.is_some() {
            // A previous worker started an attempt and vanished (crash or lost lease). Never call
            // the carrier again for this label: the outcome is uncertain until an operator acts.
            return self.recover_interrupted_attempt(&source, label_id).await;
        }
        if !shipment_status_labelable(&source.shipment_status) {
            self.fail_without_attempt(
                label_id,
                shipment_id,
                source.generation,
                LabelFailureReason::ShipmentNotLabelable,
            )
            .await?;
            return Ok(());
        }
        let Some(carrier) = self.carriers.get(&source.carrier_code) else {
            self.fail_without_attempt(
                label_id,
                shipment_id,
                source.generation,
                LabelFailureReason::NotSupported,
            )
            .await?;
            return Ok(());
        };
        if !carrier.supports_labels() {
            self.fail_without_attempt(
                label_id,
                shipment_id,
                source.generation,
                LabelFailureReason::NotSupported,
            )
            .await?;
            return Ok(());
        }
        let settings = match carrier
            .label_settings(source.channel_id, source.store_id)
            .await
        {
            Ok(settings) => settings,
            Err(error) => {
                let reason = error
                    .failure_reason()
                    .unwrap_or(LabelFailureReason::InvalidRequest);
                self.fail_without_attempt(label_id, shipment_id, source.generation, reason)
                    .await?;
                return Ok(());
            }
        };
        let preview = match recipient_preview(&self.pool, shipment_id).await {
            Ok(preview) => preview,
            Err(_) => {
                self.fail_without_attempt(
                    label_id,
                    shipment_id,
                    source.generation,
                    LabelFailureReason::InvalidRecipient,
                )
                .await?;
                return Ok(());
            }
        };
        let recipient = party_from_preview(&preview);
        if !recipient.is_complete() {
            self.fail_without_attempt(
                label_id,
                shipment_id,
                source.generation,
                LabelFailureReason::InvalidRecipient,
            )
            .await?;
            return Ok(());
        }
        let pickup_point = preview.pickup_point.clone();
        if carrier.method_supports_pickup_points(&source.method_code) && pickup_point.is_none() {
            self.fail_without_attempt(
                label_id,
                shipment_id,
                source.generation,
                LabelFailureReason::PickupPointUnknown,
            )
            .await?;
            return Ok(());
        }
        if let Some(point) = pickup_point.as_ref()
            && point.point_id.trim().is_empty()
        {
            self.fail_without_attempt(
                label_id,
                shipment_id,
                source.generation,
                LabelFailureReason::PickupPointUnknown,
            )
            .await?;
            return Ok(());
        }
        let request = LabelRequest {
            label_id,
            carrier_reference: source.carrier_reference.clone(),
            channel_id: source.channel_id,
            store_id: source.store_id,
            carrier_code: source.carrier_code.clone(),
            method_code: source.method_code.clone(),
            weight_grams: i64::from(source.weight_grams),
            format: settings.format,
            sender: settings.sender.clone(),
            recipient,
            pickup_point,
        };

        // Record the attempt durably BEFORE the carrier call, in a short transaction that also
        // re-checks the shipment state. The carrier call happens with no transaction open.
        let started = {
            let mut tx = self.pool.begin().await.map_err(db_err)?;
            let shipment_status: Option<String> =
                sqlx::query_scalar("SELECT status FROM shipments WHERE id = $1 FOR SHARE")
                    .bind(shipment_id)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db_err)?;
            if !shipment_status
                .as_deref()
                .is_some_and(shipment_status_labelable)
            {
                tx.rollback().await.map_err(db_err)?;
                self.fail_without_attempt(
                    label_id,
                    shipment_id,
                    source.generation,
                    LabelFailureReason::ShipmentNotLabelable,
                )
                .await?;
                return Ok(());
            }
            let row = sqlx::query(
                "UPDATE shipment_labels
                    SET attempts = attempts + 1,
                        attempt_started_at = now(),
                        attempt_finished_at = NULL,
                        updated_at = now()
                  WHERE id = $1 AND status = 'requested' AND generation = $2
                    AND attempt_started_at IS NULL
                  RETURNING attempts, attempt_started_at",
            )
            .bind(label_id)
            .bind(source.generation)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
            tx.commit().await.map_err(db_err)?;
            match row {
                Some(row) => Some((
                    row.try_get::<i32, _>("attempts").map_err(db_err)?,
                    row.try_get::<OffsetDateTime, _>("attempt_started_at")
                        .map_err(db_err)?,
                )),
                None => None,
            }
        };
        let Some((attempt_number, started_at)) = started else {
            // Another worker or the maintenance sweep already took over this label.
            tracing::warn!(
                label_id = %label_id,
                shipment_id = %shipment_id,
                "label attempt not started: another owner already holds or resolved it"
            );
            return Ok(());
        };

        tracing::info!(
            label_id = %label_id,
            shipment_id = %shipment_id,
            carrier = %source.carrier_code,
            attempt = attempt_number,
            order_number = %source.order_number,
            "calling carrier to create shipment label"
        );
        let result = carrier.create_label(&request).await;
        match result {
            Ok(label_result) => {
                let sha256 = sha256_hex(&label_result.pdf);
                let storage_key = label_storage_key(
                    source.legal_entity_id,
                    shipment_id,
                    label_id,
                    attempt_number,
                );
                if let Err(err) = self
                    .storage
                    .put(&storage_key, label_result.pdf, "application/pdf")
                    .await
                {
                    tracing::error!(
                        label_id = %label_id,
                        shipment_id = %shipment_id,
                        error_kind = ?std::mem::discriminant(&err),
                        "label PDF could not be stored; marking uncertain"
                    );
                    let _ = self
                        .mark_uncertain(
                            label_id,
                            shipment_id,
                            source.generation,
                            attempt_number,
                            started_at,
                            LabelFailureReason::StorageError,
                        )
                        .await?;
                    // A failed put normally leaves nothing, but a backend could have written the
                    // object before reporting an error. The key is attempt-scoped and no row
                    // references it in any case: remove it (or queue it as an orphan).
                    discard_unreferenced_label_file(
                        &self.pool,
                        self.storage.as_ref(),
                        label_id,
                        &storage_key,
                    )
                    .await;
                    return Ok(());
                }
                let tracking_url = carrier.label_tracking_url(&label_result.parcel_number);
                match self
                    .save_created(
                        label_id,
                        shipment_id,
                        &source.carrier_code,
                        &label_result.parcel_number,
                        &storage_key,
                        &sha256,
                        label_result.format,
                        tracking_url.as_deref(),
                        source.generation,
                        attempt_number,
                        started_at,
                    )
                    .await
                {
                    Ok(SaveCreatedOutcome::Created) => Ok(()),
                    Ok(SaveCreatedOutcome::AttemptNoLongerCurrent) => {
                        tracing::warn!(
                            label_id = %label_id,
                            shipment_id = %shipment_id,
                            attempt = attempt_number,
                            "created label result could not be attached: the attempt changed; reconciling"
                        );
                        self.reconcile_save_failure(
                            label_id,
                            shipment_id,
                            source.generation,
                            attempt_number,
                            started_at,
                            &storage_key,
                            &sha256,
                            &label_result.parcel_number,
                        )
                        .await
                    }
                    Err(err) => {
                        // Never delete the PDF merely because `save_created` returned an error:
                        // the commit may have applied and its acknowledgement been lost. Probe
                        // the label on a fresh connection before deciding (P14H-007).
                        tracing::error!(
                            label_id = %label_id,
                            shipment_id = %shipment_id,
                            error = %err,
                            "recording the created label failed; reconciling the save outcome"
                        );
                        self.reconcile_save_failure(
                            label_id,
                            shipment_id,
                            source.generation,
                            attempt_number,
                            started_at,
                            &storage_key,
                            &sha256,
                            &label_result.parcel_number,
                        )
                        .await
                    }
                }
            }
            Err(error) if error.is_uncertain() => {
                let reason = error
                    .failure_reason()
                    .unwrap_or(LabelFailureReason::CarrierUnavailable);
                let _ = self
                    .mark_uncertain(
                        label_id,
                        shipment_id,
                        source.generation,
                        attempt_number,
                        started_at,
                        reason,
                    )
                    .await?;
                Ok(())
            }
            Err(error) if error.is_definite_failure() => {
                let reason = error
                    .failure_reason()
                    .unwrap_or(LabelFailureReason::CarrierRefused);
                let changed = sqlx::query(
                    "UPDATE shipment_labels
                        SET status = 'failed', failure_category = $2,
                            attempt_finished_at = now(), updated_at = now()
                      WHERE id = $1 AND status = 'requested'
                        AND generation = $5
                        AND attempts = $3 AND attempt_started_at = $4",
                )
                .bind(label_id)
                .bind(reason.as_str())
                .bind(attempt_number)
                .bind(started_at)
                .bind(source.generation)
                .execute(&self.pool)
                .await
                .map_err(db_err)?
                .rows_affected();
                tracing::warn!(
                    label_id = %label_id,
                    shipment_id = %shipment_id,
                    carrier = %source.carrier_code,
                    failure_category = reason.as_str(),
                    changed,
                    "carrier refused the label"
                );
                Ok(())
            }
            Err(LabelError::UnavailableBeforeSend) => {
                // The request never reached the carrier: clear the open-attempt marker so the
                // job's own retry may start a fresh attempt. This is the only automatic retry.
                let cleared = sqlx::query(
                    "UPDATE shipment_labels
                        SET attempt_started_at = NULL, attempt_finished_at = NULL, updated_at = now()
                      WHERE id = $1 AND status = 'requested'
                        AND generation = $4
                        AND attempts = $2 AND attempt_started_at = $3",
                )
                .bind(label_id)
                .bind(attempt_number)
                .bind(started_at)
                .bind(source.generation)
                .execute(&self.pool)
                .await
                .map_err(db_err)?
                .rows_affected();
                if cleared == 0 {
                    tracing::warn!(
                        label_id = %label_id,
                        shipment_id = %shipment_id,
                        "label changed before the before-send retry could be recorded"
                    );
                    return Ok(());
                }
                tracing::warn!(
                    label_id = %label_id,
                    shipment_id = %shipment_id,
                    carrier = %source.carrier_code,
                    attempt = attempt_number,
                    "carrier unavailable before the label request was sent; job will retry"
                );
                Err(GelyanError::ServiceUnavailableCode {
                    code: "label_carrier_unavailable".to_owned(),
                    message: "carrier unavailable before the label request was sent".to_owned(),
                })
            }
            Err(other) => {
                // Defensive: an error category not covered above is treated as uncertain, never
                // retried, because the carrier may have received the request.
                tracing::warn!(
                    label_id = %label_id,
                    shipment_id = %shipment_id,
                    category = other.category_code(),
                    "unclassified label error; marking uncertain"
                );
                let _ = self
                    .mark_uncertain(
                        label_id,
                        shipment_id,
                        source.generation,
                        attempt_number,
                        started_at,
                        LabelFailureReason::Unknown,
                    )
                    .await?;
                Ok(())
            }
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "one short transaction recording the created label and its tracking row"
    )]
    async fn save_created(
        &self,
        label_id: Uuid,
        shipment_id: Uuid,
        carrier_code: &str,
        parcel_number: &str,
        storage_key: &str,
        sha256: &str,
        format: LabelFormat,
        tracking_url: Option<&str>,
        generation: i32,
        attempt_number: i32,
        started_at: OffsetDateTime,
    ) -> Result<SaveCreatedOutcome, GelyanError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let fault = self.hooks.take_save_fault();
        let updated = sqlx::query(
            "UPDATE shipment_labels
                SET status = 'created',
                    parcel_number = $2,
                    label_storage_key = $3,
                    label_sha256 = $4,
                    label_format = $5,
                    attempt_finished_at = now(),
                    updated_at = now()
              WHERE id = $1 AND status = 'requested'
                AND generation = $8
                AND attempts = $6 AND attempt_started_at = $7
              RETURNING id",
        )
        .bind(label_id)
        .bind(parcel_number)
        .bind(storage_key)
        .bind(sha256)
        .bind(format.as_str())
        .bind(attempt_number)
        .bind(started_at)
        .bind(generation)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
        if updated.is_none() {
            tx.rollback().await.map_err(db_err)?;
            return Ok(SaveCreatedOutcome::AttemptNoLongerCurrent);
        }
        sqlx::query(
            "INSERT INTO shipment_tracks (shipment_id, carrier_code, tracking_number, tracking_url, source_label_id)
             SELECT $1, $2, $3, $4, $5
              WHERE NOT EXISTS (SELECT 1 FROM shipment_tracks WHERE source_label_id = $5)",
        )
        .bind(shipment_id)
        .bind(carrier_code)
        .bind(parcel_number)
        .bind(tracking_url)
        .bind(label_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        if fault == LabelHandlerTestHooks::SAVE_FAULT_ROLLBACK {
            tx.rollback().await.map_err(db_err)?;
            return Err(GelyanError::Internal {
                message: "injected label save rollback".to_owned(),
            });
        }
        if fault == LabelHandlerTestHooks::SAVE_FAULT_AFTER_COMMIT {
            // Commit for real, then report a lost acknowledgement: the caller must reconcile on a
            // fresh connection instead of deleting a valid PDF (P14H-007).
            tx.commit().await.map_err(db_err)?;
            return Err(GelyanError::Internal {
                message: "injected lost label commit acknowledgement".to_owned(),
            });
        }
        tx.commit().await.map_err(db_err)?;
        Ok(SaveCreatedOutcome::Created)
    }
}

// ============================================================================
// Maintenance: crash recovery, orphan requests and file retention
// ============================================================================

/// Recover open attempts left by a crashed worker and fail pending requests that no longer have a
/// live job (for example after their job was dead-lettered).
pub async fn recover_label_attempts(
    pool: &PgPool,
    now: OffsetDateTime,
) -> Result<LabelRecoveryReport, GelyanError> {
    let cutoff = now - time::Duration::seconds(LABEL_ATTEMPT_TIMEOUT_SECS);
    // The SECURITY DEFINER function marks stale attempts uncertain and records their
    // attempt-scoped file keys as orphans in the same statement, so crash recovery reaches
    // restricted erasure archives and anonymised orders through RLS as well.
    let recovered: i64 = sqlx::query_scalar("SELECT recover_label_attempts_with_orphans($1, $2)")
        .bind(cutoff)
        .bind(now)
        .fetch_one(pool)
        .await
        .map_err(db_err)?;
    let recovered = u64::try_from(recovered).unwrap_or(0);
    let orphaned = sqlx::query(
        "UPDATE shipment_labels l
            SET status = 'failed', failure_category = 'carrier_unavailable', updated_at = $1
          WHERE l.status = 'requested'
            AND l.attempt_started_at IS NULL
            AND NOT EXISTS (
                SELECT 1 FROM async_jobs j
                 WHERE j.job_type = 'shipping.create_label'
                   AND j.payload ->> 'label_id' = l.id::text
                   AND j.payload ->> 'generation' = l.generation::text
                   AND j.status IN ('pending', 'processing')
            )",
    )
    .bind(now)
    .execute(pool)
    .await
    .map_err(db_err)?
    .rows_affected();
    if recovered > 0 || orphaned > 0 {
        tracing::warn!(
            attempts_recovered = recovered,
            orphan_requests_failed = orphaned,
            "shipment label maintenance recovered open attempts"
        );
    }
    Ok(LabelRecoveryReport {
        attempts_recovered: recovered,
        orphan_requests_failed: orphaned,
    })
}

/// Delete label files 90 days after delivery/return/cancellation (or immediately for an erased
/// order), then clear the storage key and stamp `file_deleted_at`. The row keeps the parcel number
/// and the digest. Files are deleted before the row is stamped so a failure is retried.
pub async fn purge_due_label_files(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    now: OffsetDateTime,
) -> Result<LabelPurgeReport, GelyanError> {
    let cutoff = now - time::Duration::days(LABEL_RETENTION_DAYS);
    let mut report = LabelPurgeReport::default();
    let batch_limit = usize::try_from(LABEL_PURGE_BATCH).unwrap_or(100);

    // Due label files. Each sweep processes at most `LABEL_PURGE_MAX_PAGES` pages of
    // `LABEL_PURGE_BATCH` keys. A failed deletion is deferred (exponential backoff in
    // `file_cleanup_next_attempt_at`) and ends the current page loop, so the next sweep starts
    // with the rotated queue instead of retrying the same failing keys forever (P14H-017).
    let mut pages = 0_usize;
    while pages < LABEL_PURGE_MAX_PAGES {
        pages += 1;
        let due = sqlx::query(
            // SECURITY DEFINER helper: the worker's `gelyan_app` role cannot see restricted
            // erasure archives or anonymised orders through RLS, so a direct join would skip the
            // very customers whose label files must be retried after a failed deletion.
            "SELECT label_id AS id, storage_key AS label_storage_key, legal_entity_id,
                    cleanup_attempts
               FROM label_files_due_for_retention($1, $2, $3)",
        )
        .bind(cutoff)
        .bind(now)
        .bind(LABEL_PURGE_BATCH)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
        if due.is_empty() {
            break;
        }
        let batch_len = due.len();
        report.scanned += batch_len;
        let mut deferred = false;
        for row in due {
            let label_id: Uuid = row.try_get("id").map_err(db_err)?;
            let key: String = row.try_get("label_storage_key").map_err(db_err)?;
            let legal_entity_id: Uuid = row.try_get("legal_entity_id").map_err(db_err)?;
            let previous_attempts: i32 = row.try_get("cleanup_attempts").map_err(db_err)?;
            let expected_prefix = format!("{LABEL_STORAGE_PREFIX}/{legal_entity_id}/");
            if !key.starts_with(&expected_prefix) {
                tracing::error!(
                    label_id = %label_id,
                    "refusing to delete a label file outside its private prefix"
                );
                defer_label_file_cleanup(pool, label_id, now, previous_attempts).await?;
                report.skipped += 1;
                deferred = true;
                continue;
            }
            if let Err(err) = storage.delete(&key).await {
                tracing::warn!(
                    label_id = %label_id,
                    error_kind = ?std::mem::discriminant(&err),
                    "label file retention deletion failed; retried later"
                );
                defer_label_file_cleanup(pool, label_id, now, previous_attempts).await?;
                report.failures += 1;
                deferred = true;
                continue;
            }
            let marked = sqlx::query(
                "UPDATE shipment_labels
                    SET label_storage_key = NULL, file_deleted_at = $2, updated_at = $2
                  WHERE id = $1 AND status = 'created' AND file_deleted_at IS NULL",
            )
            .bind(label_id)
            .bind(now)
            .execute(pool)
            .await
            .map_err(db_err)?
            .rows_affected();
            if marked > 0 {
                report.deleted += 1;
            } else {
                report.skipped += 1;
            }
        }
        if deferred || batch_len < batch_limit {
            break;
        }
    }

    // Retry the private files whose deletion failed earlier (void after a carrier cancellation,
    // crash between the storage write and the result save, erasure under a storage outage).
    // Same bounded pagination and deferral as the due-file sweep.
    let mut pages = 0_usize;
    while pages < LABEL_PURGE_MAX_PAGES {
        pages += 1;
        let orphans = sqlx::query(
            "SELECT storage_key, cleanup_attempts
               FROM label_orphan_files
              WHERE next_attempt_at IS NULL OR next_attempt_at <= $1
              ORDER BY next_attempt_at ASC NULLS FIRST, created_at ASC, storage_key ASC
              LIMIT $2",
        )
        .bind(now)
        .bind(LABEL_PURGE_BATCH)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
        if orphans.is_empty() {
            break;
        }
        let batch_len = orphans.len();
        report.scanned += batch_len;
        let mut deferred = false;
        for row in orphans {
            let key: String = row.try_get("storage_key").map_err(db_err)?;
            let previous_attempts: i32 = row.try_get("cleanup_attempts").map_err(db_err)?;
            if !key.starts_with(&format!("{LABEL_STORAGE_PREFIX}/")) {
                tracing::error!(
                    storage_key = %key,
                    "refusing to delete an orphan label file outside the private prefix"
                );
                defer_orphan_cleanup(pool, &key, now, previous_attempts).await?;
                report.failures += 1;
                deferred = true;
                continue;
            }
            match storage.delete(&key).await {
                Ok(()) => {
                    sqlx::query("DELETE FROM label_orphan_files WHERE storage_key = $1")
                        .bind(&key)
                        .execute(pool)
                        .await
                        .map_err(db_err)?;
                    report.deleted += 1;
                }
                Err(err) => {
                    tracing::warn!(
                        error_kind = ?std::mem::discriminant(&err),
                        "orphan label file deletion failed; retried later"
                    );
                    defer_orphan_cleanup(pool, &key, now, previous_attempts).await?;
                    report.failures += 1;
                    deferred = true;
                }
            }
        }
        if deferred || batch_len < batch_limit {
            break;
        }
    }
    Ok(report)
}

/// Defer one due label file after a failed deletion; `previous_attempts` comes from
/// `label_files_due_for_retention`.
async fn defer_label_file_cleanup(
    pool: &PgPool,
    label_id: Uuid,
    now: OffsetDateTime,
    previous_attempts: i32,
) -> Result<(), GelyanError> {
    let attempts = previous_attempts.saturating_add(1);
    let next_attempt_at = next_cleanup_attempt_at(now, attempts);
    sqlx::query(
        "UPDATE shipment_labels
            SET file_cleanup_attempts = $3,
                file_cleanup_last_attempt_at = $2,
                file_cleanup_next_attempt_at = $4
          WHERE id = $1 AND status = 'created' AND file_deleted_at IS NULL",
    )
    .bind(label_id)
    .bind(now)
    .bind(attempts)
    .bind(next_attempt_at)
    .execute(pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Defer one orphan key after a failed deletion.
async fn defer_orphan_cleanup(
    pool: &PgPool,
    storage_key: &str,
    now: OffsetDateTime,
    previous_attempts: i32,
) -> Result<(), GelyanError> {
    let attempts = previous_attempts.saturating_add(1);
    let next_attempt_at = next_cleanup_attempt_at(now, attempts);
    sqlx::query(
        "UPDATE label_orphan_files
            SET cleanup_attempts = $2, last_attempt_at = $3, next_attempt_at = $4
          WHERE storage_key = $1",
    )
    .bind(storage_key)
    .bind(attempts)
    .bind(now)
    .bind(next_attempt_at)
    .execute(pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Delete the label files of the orders included in a verified erasure request, immediately after
/// the erasure transaction commits. Idempotent: a replay finds nothing left to delete. A failure
/// leaves the label live so the retention sweep (which sees restricted orders through
/// `label_files_due_for_retention`) retries it, and the caller can surface `failures` to the
/// operator.
pub async fn erase_label_files_for_request(
    privacy_pool: &PgPool,
    app_pool: &PgPool,
    storage: &dyn MediaStorage,
    request_id: Uuid,
    now: OffsetDateTime,
) -> Result<LabelEraseReport, GelyanError> {
    let rows = sqlx::query("SELECT label_id, storage_key FROM privacy_erasure_label_files($1)")
        .bind(request_id)
        .fetch_all(privacy_pool)
        .await
        .map_err(db_err)?;
    let mut report = LabelEraseReport::default();
    for row in rows {
        let label_id: Uuid = row.try_get("label_id").map_err(db_err)?;
        let key: String = row.try_get("storage_key").map_err(db_err)?;
        if !key.starts_with(&format!("{LABEL_STORAGE_PREFIX}/")) {
            tracing::error!(
                label_id = %label_id,
                "refusing to erase a label file outside the private prefix"
            );
            report.failures += 1;
            continue;
        }
        if let Err(err) = storage.delete(&key).await {
            tracing::error!(
                label_id = %label_id,
                error_kind = ?std::mem::discriminant(&err),
                "erased customer label file deletion failed"
            );
            report.failures += 1;
            continue;
        }
        let marked = sqlx::query(
            "UPDATE shipment_labels
                SET label_storage_key = NULL, file_deleted_at = $2, updated_at = $2
              WHERE id = $1 AND status = 'created' AND file_deleted_at IS NULL",
        )
        .bind(label_id)
        .bind(now)
        .execute(app_pool)
        .await
        .map_err(db_err)?
        .rows_affected();
        if marked > 0 {
            report.deleted += 1;
        } else {
            report.skipped += 1;
        }
    }
    Ok(report)
}

// ============================================================================
// Helpers
// ============================================================================

fn label_error_to_api(error: LabelError, code: &str) -> GelyanError {
    let category = error.category_code();
    match error {
        LabelError::Misconfigured { reason } => GelyanError::Conflict {
            code: code.to_owned(),
            message: format!(
                "label configuration is incomplete or refused ({})",
                reason.as_str()
            ),
        },
        _ => {
            tracing::warn!(category, "label settings could not be resolved");
            GelyanError::Conflict {
                code: code.to_owned(),
                message: "label configuration is incomplete".to_owned(),
            }
        }
    }
}

async fn insert_label_history_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    comment: &str,
    actor_admin_id: Uuid,
    actor_name: Option<&str>,
) -> Result<(), GelyanError> {
    let row = sqlx::query(
        "SELECT order_status, payment_status, fulfillment_status FROM orders WHERE id = $1",
    )
    .bind(order_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    let order_status: String = row.try_get("order_status").map_err(db_err)?;
    let payment_status: String = row.try_get("payment_status").map_err(db_err)?;
    let fulfillment_status: String = row.try_get("fulfillment_status").map_err(db_err)?;
    sqlx::query(
        "INSERT INTO order_status_history
             (order_id, order_status, payment_status, fulfillment_status, comment,
              actor_origin, actor_name, created_by_admin_id)
         VALUES ($1, $2, $3, $4, $5, 'admin', $6, $7)",
    )
    .bind(order_id)
    .bind(&order_status)
    .bind(&payment_status)
    .bind(&fulfillment_status)
    .bind(comment)
    .bind(actor_name.map(str::trim).filter(|s| !s.is_empty()))
    .bind(actor_admin_id)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}
