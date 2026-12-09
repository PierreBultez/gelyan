//! Persisted, acknowledgeable payment anomaly alerts (review Lot D, `m11`).
//!
//! Every `admin.alert_payment_anomaly` job (`docs/specs/checkout-and-payment-state-machine.md §6.6`)
//! becomes one `payment_alerts` row, idempotent on the job id, so the Admin sees late webhooks,
//! overpayments, currency mismatches, untracked PSP refunds and permanently failed refunds until a
//! merchant acknowledges them. Previously the worker only wrote a log line.

use async_trait::async_trait;
use gelyan_types::{CurrencyCode, DEFAULT_DISPLAY_LOCALE, GelyanError, Money};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::worker::{AsyncJobHandler, ClaimedAsyncJob};

/// Maximum number of alerts returned by one list call.
pub const PAYMENT_ALERTS_MAX_LIMIT: i64 = 100;

/// Why a payment anomaly alert was raised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentAlertReason {
    /// A PSP capture arrived after the order was canceled or expired (stock already released).
    LateWebhookAfterExpiry,
    /// A second capture or an amount above `grand_total`.
    Overpayment,
    /// The PSP settled in another currency than the order.
    CurrencyMismatch,
    /// The PSP settled in a currency Gelyan does not know.
    UnsupportedSettledCurrency,
    /// A refund was issued at the PSP (e.g. Stripe Dashboard) without a Gelyan refund row.
    UntrackedProviderRefund,
    /// An automatic refund failed permanently: the customer has not been paid back.
    RefundFailed,
    /// The PSP has not confirmed the outcome of an online credit refund.
    CreditMemoRefundUnknown,
    /// The captured balance includes quantities canceled before invoicing.
    PaidOrderItemsCanceled,
    /// A reason this version does not know (forward compatibility with newer modules).
    Other,
}

impl PaymentAlertReason {
    /// Parse a stored reason code, mapping unknown codes to [`PaymentAlertReason::Other`].
    #[must_use]
    pub fn from_code(code: &str) -> Self {
        match code {
            "late_webhook_after_expiry" => Self::LateWebhookAfterExpiry,
            "overpayment" => Self::Overpayment,
            "currency_mismatch" => Self::CurrencyMismatch,
            "unsupported_settled_currency" => Self::UnsupportedSettledCurrency,
            "untracked_provider_refund" => Self::UntrackedProviderRefund,
            "refund_failed" | "credit_memo_refund_failed" => Self::RefundFailed,
            "credit_memo_refund_unknown" => Self::CreditMemoRefundUnknown,
            "paid_order_items_canceled" => Self::PaidOrderItemsCanceled,
            _ => Self::Other,
        }
    }
}

/// One payment anomaly alert as shown in the Admin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminPaymentAlertView {
    pub id: Uuid,
    pub reason: PaymentAlertReason,
    pub order_id: Option<Uuid>,
    pub order_number: Option<String>,
    pub payment_refund_id: Option<Uuid>,
    /// Amount to reconcile, formatted for the order's store locale.
    pub amount_display: Option<String>,
    pub created_at: OffsetDateTime,
    pub acknowledged_at: Option<OffsetDateTime>,
    pub acknowledged_by_display: Option<String>,
}

/// Which alerts to list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentAlertStatusFilter {
    #[default]
    Open,
    All,
}

/// Filter for [`list_payment_alerts`].
#[derive(Debug, Clone, Default)]
pub struct PaymentAlertListFilter {
    pub status: PaymentAlertStatusFilter,
    pub order_id: Option<Uuid>,
    pub limit: i64,
}

/// A page of alerts plus the install-wide count of alerts still open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentAlertPage {
    pub items: Vec<AdminPaymentAlertView>,
    pub open_total: i64,
}

/// Worker handler persisting `admin.alert_payment_anomaly` jobs into `payment_alerts`.
pub struct PaymentAnomalyAlertHandler {
    pool: PgPool,
}

impl PaymentAnomalyAlertHandler {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl AsyncJobHandler for PaymentAnomalyAlertHandler {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        let alert_id = record_payment_alert(&self.pool, job.id, &job.payload).await?;
        tracing::error!(
            job_id = %job.id,
            alert_id = ?alert_id,
            payload = %job.payload,
            "ADMIN PAYMENT ANOMALY ALERT recorded in payment_alerts: late webhook, overpayment, currency mismatch, untracked or failed refund"
        );
        Ok(())
    }
}

/// Persist one alert from an `admin.alert_payment_anomaly` payload.
///
/// Idempotent on `source_job_id`: a retried job never creates a second alert (returns `None`).
/// Order and refund ids that do not exist are stored as `NULL` so a malformed payload can never
/// dead-letter the alert itself.
pub async fn record_payment_alert(
    pool: &PgPool,
    source_job_id: Uuid,
    payload: &serde_json::Value,
) -> Result<Option<Uuid>, GelyanError> {
    let uuid_field = |key: &str| {
        payload
            .get(key)
            .and_then(serde_json::Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
    };
    let reason = payload
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|code| is_valid_reason_code(code))
        .unwrap_or("other");

    let row = sqlx::query(
        r#"
        INSERT INTO payment_alerts (source_job_id, order_id, payment_refund_id, reason, details)
        VALUES (
            $1,
            (SELECT id FROM orders WHERE id = $2),
            (SELECT id FROM payment_refunds WHERE id = $3),
            $4,
            $5
        )
        ON CONFLICT (source_job_id) DO NOTHING
        RETURNING id
        "#,
    )
    .bind(source_job_id)
    .bind(uuid_field("order_id"))
    .bind(uuid_field("payment_refund_id"))
    .bind(reason)
    .bind(payload)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    row.map(|r| r.try_get::<Uuid, _>("id").map_err(db_err))
        .transpose()
}

/// Mirror of the `payment_alerts.reason` CHECK (`^[a-z][a-z0-9_]{0,63}$`).
fn is_valid_reason_code(code: &str) -> bool {
    let mut chars = code.chars();
    matches!(chars.next(), Some('a'..='z'))
        && code.len() <= 64
        && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
}

/// Shared projection, kept as a literal so `concat!` builds static (`SqlSafeStr`) statements.
macro_rules! alert_select_sql {
    () => {
        r#"
    SELECT
        pa.id, pa.reason, pa.order_id, o.order_number, pa.payment_refund_id,
        pr.amount AS refund_amount, cur.code AS refund_currency, cur.minor_units, pa.details,
        COALESCE(s.locale, $1) AS locale,
        pa.created_at, pa.acknowledged_at,
        NULLIF(BTRIM(CONCAT_WS(' ', au.first_name, au.last_name)), '') AS acknowledged_by_display
    FROM payment_alerts pa
    LEFT JOIN orders o ON o.id = pa.order_id
    LEFT JOIN stores s ON s.id = o.store_id
    LEFT JOIN payment_refunds pr ON pr.id = pa.payment_refund_id
    LEFT JOIN currencies cur ON cur.code = COALESCE(pr.currency_code, o.currency_code)
    LEFT JOIN admin_users au ON au.id = pa.acknowledged_by_admin_id
"#
    };
}

/// List alerts (newest first) and count the alerts still open install-wide.
pub async fn list_payment_alerts(
    pool: &PgPool,
    filter: &PaymentAlertListFilter,
) -> Result<PaymentAlertPage, GelyanError> {
    let limit = filter.limit.clamp(1, PAYMENT_ALERTS_MAX_LIMIT);
    let open_only = filter.status == PaymentAlertStatusFilter::Open;
    let mut tx = crate::orders::begin_admin_read(pool).await?;
    let rows = sqlx::query(concat!(
        alert_select_sql!(),
        "WHERE ($2::boolean IS FALSE OR pa.acknowledged_at IS NULL)
          AND ($3::uuid IS NULL OR pa.order_id = $3)
        ORDER BY pa.created_at DESC, pa.id DESC
        LIMIT $4"
    ))
    .bind(DEFAULT_DISPLAY_LOCALE)
    .bind(open_only)
    .bind(filter.order_id)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    let open_total: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM payment_alerts WHERE acknowledged_at IS NULL")
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    let items = rows
        .iter()
        .map(alert_from_row)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(PaymentAlertPage { items, open_total })
}

/// Acknowledge an alert. Idempotent: acknowledging it again returns the first acknowledgement.
pub async fn acknowledge_payment_alert(
    pool: &PgPool,
    alert_id: Uuid,
    admin_id: Option<Uuid>,
) -> Result<AdminPaymentAlertView, GelyanError> {
    sqlx::query(
        r#"
        UPDATE payment_alerts
        SET acknowledged_at = now(), acknowledged_by_admin_id = $2
        WHERE id = $1 AND acknowledged_at IS NULL
        "#,
    )
    .bind(alert_id)
    .bind(admin_id)
    .execute(pool)
    .await
    .map_err(db_err)?;
    let row = sqlx::query(concat!(alert_select_sql!(), "WHERE pa.id = $2"))
        .bind(DEFAULT_DISPLAY_LOCALE)
        .bind(alert_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
        .ok_or_else(|| GelyanError::NotFound {
            resource: format!("payment_alert {alert_id}"),
        })?;
    alert_from_row(&row)
}

fn alert_from_row(row: &sqlx::postgres::PgRow) -> Result<AdminPaymentAlertView, GelyanError> {
    let reason: String = row.try_get("reason").map_err(db_err)?;
    let reason = PaymentAlertReason::from_code(&reason);
    let mut amount: Option<Decimal> = row.try_get("refund_amount").map_err(db_err)?;
    if reason == PaymentAlertReason::PaidOrderItemsCanceled {
        let details: serde_json::Value = row.try_get("details").map_err(db_err)?;
        amount = details["amount"]
            .as_str()
            .and_then(|amount| amount.parse().ok());
    }
    let currency: Option<String> = row.try_get("refund_currency").map_err(db_err)?;
    let minor_units: Option<i16> = row.try_get("minor_units").map_err(db_err)?;
    let locale: String = row.try_get("locale").map_err(db_err)?;
    let amount_display = match (amount, currency, minor_units) {
        (Some(amount), Some(code), Some(minor)) => {
            let currency =
                CurrencyCode::parse(code.trim()).map_err(|err| GelyanError::Internal {
                    message: format!("invalid refund currency on payment alert: {err}"),
                })?;
            let minor = u32::try_from(minor).unwrap_or(2);
            Some(
                Money::rounded(amount, currency, minor)
                    .display_for_locale_with_minor_units(&locale, minor),
            )
        }
        _ => None,
    };
    Ok(AdminPaymentAlertView {
        id: row.try_get("id").map_err(db_err)?,
        reason,
        order_id: row.try_get("order_id").map_err(db_err)?,
        order_number: row.try_get("order_number").map_err(db_err)?,
        payment_refund_id: row.try_get("payment_refund_id").map_err(db_err)?,
        amount_display,
        created_at: row.try_get("created_at").map_err(db_err)?,
        acknowledged_at: row.try_get("acknowledged_at").map_err(db_err)?,
        acknowledged_by_display: row.try_get("acknowledged_by_display").map_err(db_err)?,
    })
}

fn db_err(err: sqlx::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("payment alert database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reason_codes_round_trip_and_unknown_codes_fall_back_to_other() {
        for (code, reason) in [
            (
                "late_webhook_after_expiry",
                PaymentAlertReason::LateWebhookAfterExpiry,
            ),
            ("overpayment", PaymentAlertReason::Overpayment),
            ("currency_mismatch", PaymentAlertReason::CurrencyMismatch),
            (
                "unsupported_settled_currency",
                PaymentAlertReason::UnsupportedSettledCurrency,
            ),
            (
                "untracked_provider_refund",
                PaymentAlertReason::UntrackedProviderRefund,
            ),
            ("refund_failed", PaymentAlertReason::RefundFailed),
        ] {
            assert_eq!(PaymentAlertReason::from_code(code), reason);
            assert_eq!(
                serde_json::to_value(reason).unwrap(),
                serde_json::json!(code)
            );
        }
        assert_eq!(
            PaymentAlertReason::from_code("brand_new_reason"),
            PaymentAlertReason::Other
        );
    }

    #[test]
    fn reason_code_validation_mirrors_the_sql_check() {
        assert!(is_valid_reason_code("refund_failed"));
        assert!(is_valid_reason_code("a1"));
        assert!(!is_valid_reason_code(""));
        assert!(!is_valid_reason_code("Refund"));
        assert!(!is_valid_reason_code("1refund"));
        assert!(!is_valid_reason_code("refund-failed"));
        assert!(!is_valid_reason_code(&"a".repeat(65)));
    }
}
