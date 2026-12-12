//! Credit-memo refund reconciliation. Anomaly refunds use the independent payment workflow.

use gelyan_types::{GelyanError, Money, PaymentRefundStatus};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::{Postgres, Row, Transaction, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::invoicing::{CreditMemoRefundSummary, db_err, parse_currency};
use crate::orders::PaymentSettlementEvent;
use crate::payments::JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY;

pub(crate) async fn lock_credit_refund(
    tx: &mut Transaction<'_, Postgres>,
    refund_id: Uuid,
) -> Result<Option<PgRow>, GelyanError> {
    crate::privacy::begin_archive_work(tx, refund_id, "refund", "open_refund", None).await?;
    let payment = sqlx::query(
        "SELECT op.order_id, op.id FROM payment_refunds pr JOIN order_payments op
         ON op.id = pr.order_payment_id WHERE pr.id = $1 AND pr.credit_memo_id IS NOT NULL",
    )
    .bind(refund_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;
    let Some(payment) = payment else {
        return Ok(None);
    };
    let order_id: Uuid = payment.try_get("order_id").map_err(db_err)?;
    let payment_id: Uuid = payment.try_get("id").map_err(db_err)?;
    sqlx::query("SELECT id FROM orders WHERE id = $1 FOR UPDATE")
        .bind(order_id)
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    sqlx::query("SELECT id FROM order_payments WHERE id = $1 FOR UPDATE")
        .bind(payment_id)
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;

    sqlx::query(
        r#"
        SELECT pr.*, op.order_id, op.amount_captured, op.amount_refunded, op.provider_transaction_id,
               op.metadata AS payment_metadata, o.total_paid, o.total_refunded, o.order_status,
               o.payment_status, o.fulfillment_status, o.legal_entity_id, o.channel_id, o.store_id,
               cur.minor_units
        FROM payment_refunds pr
        JOIN order_payments op ON op.id = pr.order_payment_id
        JOIN orders o ON o.id = op.order_id
        JOIN currencies cur ON cur.code = pr.currency_code
        WHERE pr.id = $1
        FOR UPDATE OF pr
        "#,
    )
    .bind(refund_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)
}

pub(crate) async fn pending_credit_refunds(
    tx: &mut Transaction<'_, Postgres>,
    payment_id: Uuid,
) -> Result<Decimal, GelyanError> {
    sqlx::query_scalar(
        "SELECT COALESCE(SUM(amount), 0::numeric) FROM payment_refunds
         WHERE order_payment_id = $1 AND credit_memo_id IS NOT NULL
           AND (status = 'pending' OR (status = 'failed' AND NOT psp_terminal))",
    )
    .bind(payment_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)
}

pub(crate) fn remaining_refundable(row: &PgRow) -> Result<Decimal, GelyanError> {
    Ok((row
        .try_get::<Decimal, _>("amount_captured")
        .map_err(db_err)?
        - row
            .try_get::<Decimal, _>("amount_refunded")
            .map_err(db_err)?)
    .min(
        row.try_get::<Decimal, _>("total_paid").map_err(db_err)?
            - row
                .try_get::<Decimal, _>("total_refunded")
                .map_err(db_err)?,
    ))
}

pub(crate) fn ensure_balance(amount: Decimal, remaining: Decimal) -> Result<(), GelyanError> {
    if amount > remaining {
        return Err(GelyanError::Conflict {
            code: "refund_exceeds_paid_amount".to_owned(),
            message: "refund exceeds the available balance on the captured payment".to_owned(),
        });
    }
    Ok(())
}

pub(crate) fn credit_refund_can_confirm(row: &PgRow) -> Result<bool, GelyanError> {
    let status: String = row.try_get("status").map_err(db_err)?;
    let metadata: Value = row.try_get("metadata").map_err(db_err)?;
    Ok(
        (status == "pending" && metadata["refund_mode"] == "offline")
            || (status == "failed" && row.try_get::<bool, _>("psp_terminal").map_err(db_err)?),
    )
}

pub(crate) fn summary(
    row: &PgRow,
    status: PaymentRefundStatus,
    updated_at: OffsetDateTime,
) -> Result<CreditMemoRefundSummary, GelyanError> {
    let metadata: Value = row.try_get("metadata").map_err(db_err)?;
    Ok(CreditMemoRefundSummary {
        id: row.try_get("id").map_err(db_err)?,
        order_payment_id: row.try_get("order_payment_id").map_err(db_err)?,
        provider_code: row.try_get("provider_code").map_err(db_err)?,
        provider_refund_id: row.try_get("provider_refund_id").map_err(db_err)?,
        currency_code: parse_currency(row.try_get("currency_code").map_err(db_err)?)?,
        amount: row.try_get("amount").map_err(db_err)?,
        created_at: row.try_get("created_at").map_err(db_err)?,
        refund_mode: metadata["refund_mode"]
            .as_str()
            .unwrap_or("offline")
            .to_owned(),
        status,
        updated_at,
    })
}

pub(crate) struct RefundSettlement<'a> {
    pub provider_refund_id: Option<&'a str>,
    pub metadata: &'a Value,
    pub comment: &'a str,
    pub actor_name: Option<&'a str>,
    pub admin_id: Option<Uuid>,
}

pub(crate) async fn settle_credit_refund(
    tx: &mut Transaction<'_, Postgres>,
    row: &PgRow,
    settlement: RefundSettlement<'_>,
) -> Result<(CreditMemoRefundSummary, Option<PaymentSettlementEvent>), GelyanError> {
    let refund_id: Uuid = row.try_get("id").map_err(db_err)?;
    let current_status: &str = row.try_get("status").map_err(db_err)?;
    if current_status == "succeeded" {
        return Ok((
            summary(
                row,
                PaymentRefundStatus::Succeeded,
                row.try_get("updated_at").map_err(db_err)?,
            )?,
            None,
        ));
    }
    let amount: Decimal = row.try_get("amount").map_err(db_err)?;
    let order_id: Uuid = row.try_get("order_id").map_err(db_err)?;
    let order_payment_id: Uuid = row.try_get("order_payment_id").map_err(db_err)?;
    ensure_balance(amount, remaining_refundable(row)?)?;

    let updated_at: OffsetDateTime = sqlx::query_scalar(
        "UPDATE payment_refunds SET status = 'succeeded', updated_at = now(),
            provider_refund_id = COALESCE(provider_refund_id, $2), metadata = metadata || $3
         WHERE id = $1 RETURNING updated_at",
    )
    .bind(refund_id)
    .bind(settlement.provider_refund_id)
    .bind(settlement.metadata)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;

    sqlx::query(
        "UPDATE order_payments SET amount_refunded = amount_refunded + $2, updated_at = now(),
            status = CASE WHEN amount_refunded + $2 = amount_captured
                          THEN 'refunded' ELSE 'partially_refunded' END WHERE id = $1",
    )
    .bind(order_payment_id)
    .bind(amount)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    sqlx::query(
        "WITH settled AS (
            UPDATE orders SET total_refunded = total_refunded + $2, updated_at = now(),
                payment_status = CASE WHEN total_refunded + $2 = total_paid
                                      THEN 'refunded' ELSE 'partially_refunded' END WHERE id = $1
            RETURNING id, order_status, payment_status, fulfillment_status
         )
         INSERT INTO order_status_history (
            order_id, order_status, payment_status, fulfillment_status,
            comment, actor_origin, actor_name, created_by_admin_id
         )
         SELECT id, order_status, payment_status, fulfillment_status, $3,
                CASE WHEN $4::uuid IS NULL THEN 'system' ELSE 'admin' END, $5, $4 FROM settled",
    )
    .bind(order_id)
    .bind(amount)
    .bind(settlement.comment)
    .bind(settlement.admin_id)
    .bind(settlement.actor_name)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut result = summary(row, PaymentRefundStatus::Succeeded, updated_at)?;
    if result.provider_refund_id.is_none() {
        result.provider_refund_id = settlement.provider_refund_id.map(str::to_owned);
    }
    let event = PaymentSettlementEvent {
        legal_entity_id: row.try_get("legal_entity_id").map_err(db_err)?,
        order_id,
        order_payment_id,
        payment_refund_id: Some(refund_id),
        event_kind: "refund_succeeded",
        amount: Money::rounded(
            amount,
            result.currency_code,
            row.try_get::<i16, _>("minor_units").map_err(db_err)? as u32,
        ),
        settled_at: updated_at,
    };
    Ok((result, Some(event)))
}

pub(crate) async fn alert_credit_refund(
    tx: &mut Transaction<'_, Postgres>,
    row: &PgRow,
    reason: &str,
    diagnostic: &str,
) -> Result<(), GelyanError> {
    // The refund is locked by the caller. Mark the alert before inserting the outbox entry.
    let payload = json!({
        "reason": reason,
        "error": diagnostic,
        "order_id": row.try_get::<Uuid, _>("order_id").map_err(db_err)?,
        "payment_refund_id": row.try_get::<Uuid, _>("id").map_err(db_err)?,
        "provider_code": row.try_get::<&str, _>("provider_code").map_err(db_err)?,
    });
    sqlx::query(
        "WITH alerted AS (
            UPDATE payment_refunds SET metadata = metadata || jsonb_build_object($2::text, psp_attempt)
            WHERE id = $1 AND metadata->($2::text) IS DISTINCT FROM to_jsonb(psp_attempt)
            RETURNING id
         )
         INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
         SELECT 'default', $3, $4, 3 FROM alerted",
    )
    .bind(row.try_get::<Uuid, _>("id").map_err(db_err)?)
    .bind(reason)
    .bind(JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY)
    .bind(payload)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

pub(crate) struct ProviderRefundUpdate<'a> {
    pub attempt: i32,
    pub provider_refund_id: &'a str,
    pub status: &'a str,
    pub metadata: &'a Value,
}

pub(crate) async fn reconcile_credit_refund(
    tx: &mut Transaction<'_, Postgres>,
    row: &PgRow,
    result: ProviderRefundUpdate<'_>,
) -> Result<Option<PaymentSettlementEvent>, GelyanError> {
    let current_status: &str = row.try_get("status").map_err(db_err)?;
    let existing_ref: Option<&str> = row.try_get("provider_refund_id").map_err(db_err)?;
    let refund_id: Uuid = row.try_get("id").map_err(db_err)?;
    let metadata: Value = row.try_get("metadata").map_err(db_err)?;
    if result.attempt != row.try_get::<i32, _>("psp_attempt").map_err(db_err)?
        || existing_ref.is_some_and(|id| id != result.provider_refund_id)
        || metadata["previous_psp_ids"].as_array().is_some_and(|ids| {
            ids.iter()
                .any(|id| id.as_str() == Some(result.provider_refund_id))
        })
        || current_status == "succeeded"
        || (current_status == "failed" && row.try_get::<bool, _>("psp_terminal").map_err(db_err)?)
        || metadata["refund_mode"] != "online"
    {
        return Ok(None);
    }

    match result.status {
        "succeeded" => {
            let comment = format!(
                "Online credit memo refund settled (ref: {})",
                result.provider_refund_id
            );
            let (_, event) = settle_credit_refund(
                tx,
                row,
                RefundSettlement {
                    provider_refund_id: Some(result.provider_refund_id),
                    metadata: result.metadata,
                    comment: &comment,
                    actor_name: None,
                    admin_id: None,
                },
            )
            .await?;
            return Ok(event);
        }
        status => {
            let terminal = matches!(status, "failed" | "canceled");
            sqlx::query(
                "UPDATE payment_refunds SET provider_refund_id = COALESCE(provider_refund_id, $2),
                    status = CASE WHEN $3 THEN 'failed' ELSE status END, psp_terminal = $3,
                    metadata = metadata || $4 || jsonb_build_object('psp_status', $5::text),
                    updated_at = now() WHERE id = $1",
            )
            .bind(refund_id)
            .bind(result.provider_refund_id)
            .bind(terminal)
            .bind(result.metadata)
            .bind(status)
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
            if terminal {
                alert_credit_refund(tx, row, "credit_memo_refund_failed", status).await?;
            }
        }
    }
    Ok(None)
}
