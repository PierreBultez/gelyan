use std::collections::{BTreeMap, BTreeSet};

use gelyan_types::GelyanError;
use jiff::tz::TimeZone;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Transaction};
use time::{Date, Month, OffsetDateTime};
use uuid::Uuid;

use super::deadline::{deadline, due_days, local_date};
use super::{Receipt, StoredDeclaration, bounded, db_error, invalid_field};

#[derive(Default)]
pub struct Filter {
    pub channel_id: Option<Uuid>,
    pub status: Option<String>,
    pub unmatched: bool,
    pub due_soon: bool,
    pub receipt_failed: bool,
    pub order_id: Option<Uuid>,
    pub offset: i64,
}

#[derive(sqlx::FromRow, Serialize)]
pub struct Summary {
    pub id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub confirmed_at: OffsetDateTime,
    pub status: String,
    pub order_id: Option<Uuid>,
    pub order_number: Option<String>,
    pub deadline: Option<Date>,
    pub review_flags: Vec<String>,
    pub receipt_status: Option<String>,
    pub receipt_transport: Option<String>,
    /// Combined delivery state of the receipt; the last known one once the message is purged.
    pub receipt_state: Option<String>,
    pub receipt_needs_attention: bool,
}

#[derive(sqlx::FromRow, Serialize)]
pub struct OrderLine {
    pub id: Uuid,
    pub product_name: String,
    pub ordered_qty: String,
    pub exclusion_reason: Option<String>,
}

#[derive(Deserialize, Serialize, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
pub struct LineDecision {
    pub order_item_id: Uuid,
    pub accepted_qty: i32,
    pub rejected_qty: i32,
    pub reason: String,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Action {
    pub actor_name: String,
    pub kind: String,
    pub reason: String,
    pub evidence: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub recorded_at: OffsetDateTime,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct MailEvent {
    pub attempt: i32,
    pub status: String,
    #[serde(with = "time::serde::rfc3339")]
    pub recorded_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub accepted_at: Option<OffsetDateTime>,
    /// Provider time of a remote outcome.
    #[serde(with = "time::serde::rfc3339::option")]
    pub occurred_at: Option<OffsetDateTime>,
    pub failure_code: Option<String>,
}

/// The receipt reached the customer by another durable channel.
#[derive(Serialize, sqlx::FromRow)]
pub struct Handoff {
    pub actor_name: String,
    pub channel: String,
    pub handed_at: OffsetDateTime,
    pub evidence: String,
    pub recorded_at: OffsetDateTime,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Credit {
    pub id: Uuid,
    pub number: String,
    pub refund_id: Option<Uuid>,
    pub refund_mode: Option<String>,
    pub refund_status: Option<String>,
}

#[derive(Serialize)]
pub struct Detail {
    pub summary: Summary,
    pub receipt: Receipt,
    pub revision: i32,
    pub order_lines: Vec<OrderLine>,
    pub decisions: Vec<LineDecision>,
    pub actions: Vec<Action>,
    pub credits: Vec<Credit>,
    pub email_id: Option<Uuid>,
    pub email_history: Vec<MailEvent>,
    pub handoffs: Vec<Handoff>,
    /// Original text of the receipt frozen when the withdrawal was filed.
    pub receipt_text: String,
    pub invoice_required: bool,
}

#[derive(sqlx::FromRow)]
pub(crate) struct Review {
    pub(crate) order_id: Option<Uuid>,
    pub(crate) status: String,
    revision: i32,
    store_id: Uuid,
}

fn not_found() -> GelyanError {
    GelyanError::NotFound {
        resource: "withdrawal".to_owned(),
    }
}

pub(crate) fn conflict(why: &'static str) -> GelyanError {
    GelyanError::Conflict {
        code: why.to_owned(),
        message: "withdrawal action is not available in the current state".to_owned(),
    }
}

pub async fn default_channel(pool: &PgPool) -> Result<Uuid, GelyanError> {
    sqlx::query_scalar("SELECT channel_id FROM stores WHERE id = $1")
        .bind(super::default_store_id(pool).await?)
        .fetch_optional(pool)
        .await
        .map_err(db_error)?
        .ok_or_else(not_found)
}

pub async fn linked_cases(
    pool: &PgPool,
    order_id: Uuid,
    channel: Option<Uuid>,
) -> Result<Vec<Uuid>, GelyanError> {
    sqlx::query_scalar(
        "SELECT r.withdrawal_id FROM withdrawal_reviews r JOIN stores s ON s.id = r.store_id
         WHERE r.order_id = $1 AND ($2::uuid IS NULL OR s.channel_id = $2)
         ORDER BY r.withdrawal_id LIMIT 50",
    )
    .bind(order_id)
    .bind(channel)
    .fetch_all(pool)
    .await
    .map_err(db_error)
}

pub async fn list(pool: &PgPool, filter: &Filter) -> Result<Vec<Summary>, GelyanError> {
    if filter.status.as_deref().is_some_and(|s| {
        !matches!(
            s,
            "submitted" | "matched" | "approved" | "rejected" | "completed"
        )
    }) || !(0..=100_000).contains(&filter.offset)
    {
        return Err(invalid_field("filter"));
    }
    let mut tx = pool.begin().await.map_err(db_error)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let days = if filter.due_soon {
        let now = sqlx::query_scalar("SELECT now()")
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        due_days(now)
    } else {
        serde_json::json!([])
    };
    let mut rows = queue_page(&mut tx, filter, &days).await?;
    if filter.due_soon {
        let ids: Vec<_> = rows.iter().map(|row| row.id).collect();
        let facts = timing_facts(&mut tx, &ids).await?;
        let mut timings: BTreeMap<_, _> = facts
            .into_iter()
            .map(|fact| Ok((fact.id, timing_from_facts(&fact)?)))
            .collect::<Result<_, GelyanError>>()?;
        for row in &mut rows {
            if let Some(timing) = timings.remove(&row.id) {
                row.deadline = timing.deadline;
                row.review_flags.extend(timing.flags);
            }
        }
    }
    tx.commit().await.map_err(db_error)?;
    Ok(rows)
}

async fn queue_page(
    tx: &mut Transaction<'_, Postgres>,
    filter: &Filter,
    days: &serde_json::Value,
) -> Result<Vec<Summary>, GelyanError> {
    sqlx::query_as::<_, Summary>(
        "SELECT w.id, w.confirmed_at, r.status, r.order_id, o.order_number,
                r.deadline, CASE WHEN $4 THEN ARRAY[]::text[] ELSE r.review_flags END ||
                    CASE WHEN delivery.withdrawal_id IS NULL THEN ARRAY[]::text[]
                         ELSE ARRAY['shipping_refund_pending'] END AS review_flags,
                COALESCE(e.status, history.status) AS receipt_status,
                COALESCE(e.transport_code, history.transport) AS receipt_transport,
                COALESCE(ds.state, history.state) AS receipt_state,
                COALESCE(ds.needs_attention, FALSE) AS receipt_needs_attention
         FROM withdrawal_reviews r JOIN withdrawal_requests w ON w.id = r.withdrawal_id
         JOIN stores s ON s.id = r.store_id JOIN channels c ON c.id = s.channel_id
         LEFT JOIN orders o ON o.id = r.order_id
         LEFT JOIN withdrawal_delivery_refund_review delivery ON delivery.withdrawal_id = r.withdrawal_id
         LEFT JOIN email_outbox e ON e.template_id = 'withdrawal_acknowledgment'
             AND e.payload ->> 'withdrawal_id' = w.id::text
         LEFT JOIN LATERAL (
             SELECT CASE WHEN starts_with(h.status, 'remote_') THEN 'sent' ELSE h.status END AS status, h.transport,
                    CASE WHEN starts_with(h.status, 'remote_') THEN replace(substr(h.status, 8), 'suppressed', 'blocked')
                         WHEN h.status = 'sent' THEN CASE h.transport WHEN 'kulamail' THEN 'accepted'
                             WHEN 'capture' THEN 'captured' ELSE 'relayed' END
                         WHEN h.status = 'uncertain' THEN 'to_check' WHEN h.status = 'failed' THEN 'failed'
                         ELSE 'waiting' END AS state
             FROM withdrawal_mail_history h WHERE h.withdrawal_id = w.id ORDER BY h.id DESC LIMIT 1
         ) history ON true
         LEFT JOIN mail_delivery_states ds ON ds.email_id = e.id
         WHERE ($1::uuid IS NULL OR c.id = $1)
           AND ($2::text IS NULL OR r.status = $2)
           AND (NOT $3 OR r.order_id IS NULL)
           AND (NOT $4 OR (r.status IN ('matched', 'approved') AND EXISTS (
               SELECT 1 FROM withdrawal_order_timing_facts f
               JOIN jsonb_to_recordset($8) d(today date, period_start date, informed boolean)
                 ON d.today = (now() AT TIME ZONE f.timezone)::date
                AND d.period_start = (f.period_start AT TIME ZONE f.timezone)::date
                AND d.informed = f.informed
               WHERE f.order_id = r.order_id
           )))
           AND (NOT $5 OR ds.needs_attention
                OR (e.status IN ('pending', 'in_progress', 'sending') AND e.failure_code IS NOT NULL))
           AND ($6::uuid IS NULL OR r.order_id = $6)
         ORDER BY w.confirmed_at DESC, w.id DESC LIMIT 50 OFFSET $7",
    )
    .bind(filter.channel_id).bind(&filter.status).bind(filter.unmatched)
    .bind(filter.due_soon).bind(filter.receipt_failed).bind(filter.order_id).bind(filter.offset).bind(days)
    .fetch_all(&mut **tx).await.map_err(db_error)
}

#[derive(sqlx::FromRow)]
struct DetailHeader {
    #[sqlx(flatten)]
    summary: Summary,
    revision: i32,
    email_id: Option<Uuid>,
    shipping_refund_pending: bool,
}

pub async fn detail(pool: &PgPool, id: Uuid, channel: Option<Uuid>) -> Result<Detail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let DetailHeader { mut summary, revision, email_id, shipping_refund_pending } = sqlx::query_as(
        "SELECT w.id, w.confirmed_at, r.revision, r.order_id, o.order_number, r.status, r.deadline,
                r.review_flags, delivery.withdrawal_id IS NOT NULL AS shipping_refund_pending, e.id AS email_id, COALESCE(e.status, history.status) AS receipt_status,
                COALESCE(e.transport_code, history.transport) AS receipt_transport,
                COALESCE(ds.state, history.state) AS receipt_state,
                COALESCE(ds.needs_attention, FALSE) AS receipt_needs_attention
         FROM withdrawal_reviews r JOIN withdrawal_requests w ON w.id = r.withdrawal_id
         JOIN stores s ON s.id = r.store_id LEFT JOIN orders o ON o.id = r.order_id
         LEFT JOIN withdrawal_delivery_refund_review delivery ON delivery.withdrawal_id = r.withdrawal_id
         LEFT JOIN email_outbox e ON e.template_id = 'withdrawal_acknowledgment'
            AND e.payload ->> 'withdrawal_id' = r.withdrawal_id::text
         LEFT JOIN LATERAL (
             SELECT CASE WHEN starts_with(h.status, 'remote_') THEN 'sent' ELSE h.status END AS status, h.transport,
                    CASE WHEN starts_with(h.status, 'remote_') THEN replace(substr(h.status, 8), 'suppressed', 'blocked')
                         WHEN h.status = 'sent' THEN CASE h.transport WHEN 'kulamail' THEN 'accepted'
                             WHEN 'capture' THEN 'captured' ELSE 'relayed' END
                         WHEN h.status = 'uncertain' THEN 'to_check' WHEN h.status = 'failed' THEN 'failed'
                         ELSE 'waiting' END AS state
             FROM withdrawal_mail_history h WHERE h.withdrawal_id = r.withdrawal_id ORDER BY h.id DESC LIMIT 1
         ) history ON true
         LEFT JOIN mail_delivery_states ds ON ds.email_id = e.id
         WHERE r.withdrawal_id = $1 AND ($2::uuid IS NULL OR s.channel_id = $2)",
    ).bind(id).bind(channel).fetch_optional(&mut *tx).await.map_err(db_error)?.ok_or_else(not_found)?;
    if summary.order_id.is_some() && matches!(summary.status.as_str(), "matched" | "approved") {
        let timing = review_timing(&mut tx, id).await?;
        summary.deadline = timing.deadline;
        summary.review_flags = timing.flags;
    }
    if shipping_refund_pending {
        summary
            .review_flags
            .push("shipping_refund_pending".to_owned());
    }
    let declaration = sqlx::query_as::<_, StoredDeclaration>(
        "SELECT id, confirmed_at, given_name, family_name, submitted_order_reference, customer_email,
                requested_items, reason, durable_receipt_content FROM withdrawal_requests WHERE id = $1",
    ).bind(id).fetch_one(&mut *tx).await.map_err(db_error)?;
    let order_lines = sqlx::query_as(
        "SELECT oi.id, oi.product_name, trim_scale(oi.qty_ordered)::text AS ordered_qty,
                (SELECT line ->> 'withdrawal_exclusion_reason' FROM
                    jsonb_array_elements(COALESCE(o.contract_snapshot -> 'items', '[]')) line
                 WHERE line ->> 'sku' = oi.sku AND line ->> 'is_withdrawal_excluded' = 'true'
                 LIMIT 1) AS exclusion_reason
         FROM order_items oi JOIN orders o ON o.id = oi.order_id WHERE oi.order_id = $1 ORDER BY oi.id",
    ).bind(summary.order_id).fetch_all(&mut *tx).await.map_err(db_error)?;
    let decisions = sqlx::query_as(
        "SELECT order_item_id, accepted_qty, rejected_qty, reason FROM withdrawal_line_decisions
         WHERE withdrawal_id = $1 ORDER BY order_item_id",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let actions = sqlx::query_as(
        "SELECT concat_ws(' ', u.first_name, u.last_name) AS actor_name, a.kind, a.reason, a.evidence, a.recorded_at
         FROM withdrawal_actions a JOIN admin_users u ON u.id = a.actor_id WHERE a.withdrawal_id = $1
         ORDER BY a.revision",
    ).bind(id).fetch_all(&mut *tx).await.map_err(db_error)?;
    let credits = sqlx::query_as(
        "SELECT cm.id, cm.credit_memo_number AS number, pr.id AS refund_id,
                pr.metadata ->> 'refund_mode' AS refund_mode, pr.status AS refund_status
         FROM withdrawal_credits wc JOIN credit_memos cm ON cm.id = wc.credit_memo_id
         LEFT JOIN payment_refunds pr ON pr.credit_memo_id = cm.id
         WHERE wc.withdrawal_id = $1 ORDER BY wc.created_at, cm.id",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let email_history = sqlx::query_as(
        "SELECT attempt, status, recorded_at, accepted_at, occurred_at, failure_code FROM withdrawal_mail_history
         WHERE withdrawal_id = $1 ORDER BY id",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let handoffs = sqlx::query_as(
        "SELECT concat_ws(' ', u.first_name, u.last_name) AS actor_name, h.channel, h.handed_at,
                h.evidence, h.recorded_at
         FROM withdrawal_receipt_handoffs h JOIN admin_users u ON u.id = h.actor_id
         WHERE h.withdrawal_id = $1 ORDER BY h.id",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let receipt_text = declaration.receipt_text().to_owned();
    let invoice_required = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM orders o WHERE o.id = $1 AND o.total_paid > 0
           AND NOT EXISTS (SELECT 1 FROM invoices i WHERE i.order_id = o.id))",
    )
    .bind(summary.order_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(Detail {
        summary,
        receipt: declaration.into(),
        revision,
        order_lines,
        decisions,
        actions,
        credits,
        email_id,
        email_history,
        handoffs,
        receipt_text,
        invoice_required,
    })
}

/// Record that the receipt was handed over by another durable channel, at its actual date.
/// The filing time and the delivery history stay as they are.
pub async fn record_handoff(
    pool: &PgPool,
    id: Uuid,
    channel: Option<Uuid>,
    actor_id: Uuid,
    means: &str,
    handed_at: OffsetDateTime,
    evidence: &str,
) -> Result<(), GelyanError> {
    if !matches!(means, "email" | "post" | "in_person" | "other") {
        return Err(invalid_field("channel"));
    }
    if !bounded(evidence, 2000, true) {
        return Err(invalid_field("evidence"));
    }
    let mut tx = pool.begin().await.map_err(db_error)?;
    lock(&mut tx, id, channel).await?;
    // Forms state the handoff to the minute: the filing minute itself is acceptable.
    let in_range: bool = sqlx::query_scalar(
        "SELECT $2 BETWEEN date_trunc('minute', confirmed_at) AND now() FROM withdrawal_requests WHERE id = $1",
    )
    .bind(id)
    .bind(handed_at)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(not_found)?;
    if !in_range {
        return Err(invalid_field("handed_at"));
    }
    sqlx::query(
        "INSERT INTO withdrawal_receipt_handoffs (withdrawal_id, actor_id, channel, handed_at, evidence)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(actor_id)
    .bind(means)
    .bind(handed_at)
    .bind(evidence.trim())
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)
}

pub(crate) async fn lock(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    channel: Option<Uuid>,
) -> Result<Review, GelyanError> {
    sqlx::query_as(
        "SELECT r.order_id, r.status, r.revision, r.store_id FROM withdrawal_reviews r
         JOIN stores s ON s.id = r.store_id WHERE r.withdrawal_id = $1
         AND ($2::uuid IS NULL OR s.channel_id = $2) FOR UPDATE OF r",
    )
    .bind(id)
    .bind(channel)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or_else(not_found)
}

pub struct Command {
    pub id: Uuid,
    pub actor_id: Uuid,
    pub channel: Option<Uuid>,
    pub revision: i32,
    pub reason: String,
}

impl Command {
    async fn start<'a>(
        &self,
        pool: &'a PgPool,
    ) -> Result<(Transaction<'a, Postgres>, Review), GelyanError> {
        if !bounded(&self.reason, 4000, true) {
            return Err(invalid_field("reason"));
        }
        let mut tx = pool.begin().await.map_err(db_error)?;
        let current = lock(&mut tx, self.id, self.channel).await?;
        if current.revision != self.revision {
            return Err(conflict("withdrawal_changed"));
        }
        Ok((tx, current))
    }

    async fn log(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        kind: &str,
        evidence: Option<&str>,
    ) -> Result<i32, GelyanError> {
        if evidence.is_some_and(|s| !bounded(s, 4000, true)) {
            return Err(invalid_field("evidence"));
        }
        let revision = self.revision + 1;
        sqlx::query(
            "INSERT INTO withdrawal_actions (withdrawal_id, revision, actor_id, kind, reason, evidence)
             VALUES ($1, $2, $3, $4, $5, $6)",
        ).bind(self.id).bind(revision).bind(self.actor_id).bind(kind).bind(&self.reason).bind(evidence)
            .execute(&mut **tx).await.map_err(db_error)?;
        Ok(revision)
    }
}

struct Timing {
    deadline: Option<Date>,
    flags: Vec<String>,
}

#[derive(sqlx::FromRow)]
struct TimingFacts {
    id: Uuid,
    confirmed_at: OffsetDateTime,
    period_start: Option<OffsetDateTime>,
    physical: bool,
    informed: bool,
    excluded_count: i64,
    known_count: i64,
    timezone: String,
}

async fn timing_facts(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[Uuid],
) -> Result<Vec<TimingFacts>, GelyanError> {
    sqlx::query_as(
        "SELECT w.id, w.confirmed_at, f.period_start, f.physical, f.informed,
                f.excluded_count, f.known_count, f.timezone
         FROM withdrawal_requests w JOIN withdrawal_reviews r ON r.withdrawal_id = w.id
         JOIN withdrawal_order_timing_facts f ON f.order_id = r.order_id
         WHERE w.id = ANY($1)",
    )
    .bind(ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)
}

async fn review_timing(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<Timing, GelyanError> {
    let mut facts = timing_facts(tx, &[id]).await?;
    timing_from_facts(&facts.pop().ok_or_else(not_found)?)
}

fn timing_from_facts(fact: &TimingFacts) -> Result<Timing, GelyanError> {
    let mut flags = Vec::new();
    if fact.excluded_count > 0 {
        flags.push(if fact.excluded_count < fact.known_count {
            "mixed_basket"
        } else {
            "sale_exclusion"
        });
    }
    if fact.known_count == 0 {
        flags.push("unknown_exclusions");
    }
    if !fact.informed {
        flags.push("missing_information");
    }
    if fact.physical && fact.period_start.is_none() {
        flags.push("missing_delivery");
    }
    let zone = TimeZone::get(&fact.timezone).map_err(|_| conflict("withdrawal_calendar"))?;
    let start = fact.period_start.and_then(|ts| local_date(ts, &zone));
    let end = start.and_then(|date| deadline(date, !fact.informed));
    if let Some((end, shifted)) = end {
        if shifted {
            flags.push("non_working_day");
        }
        if local_date(fact.confirmed_at, &zone).is_some_and(|day| day > end) {
            flags.push("after_deadline");
        }
        if local_date(fact.confirmed_at, &zone)
            .zip(start)
            .is_some_and(|(day, start)| day < start)
        {
            flags.push("before_delivery");
        }
    }
    let date = end.and_then(|(end, _)| {
        let month = Month::try_from(end.month() as u8).ok()?;
        Date::from_calendar_date(i32::from(end.year()), month, end.day() as u8).ok()
    });
    Ok(Timing {
        deadline: date,
        flags: flags.into_iter().map(str::to_owned).collect(),
    })
}

pub async fn match_order(
    pool: &PgPool,
    command: Command,
    number: Option<&str>,
    evidence: &str,
) -> Result<(), GelyanError> {
    if !bounded(evidence, 4000, true) {
        return Err(invalid_field("evidence"));
    }
    let (mut tx, current) = command.start(pool).await?;
    if current.status != "submitted" {
        return Err(conflict("withdrawal_not_matchable"));
    }
    if let Some(number) = number {
        if !bounded(number, 100, false) {
            return Err(invalid_field("order_number"));
        }
        let order_id: Uuid = sqlx::query_scalar(
            "SELECT id FROM orders WHERE order_number = $1 AND store_id = $2 AND anonymized_at IS NULL",
        ).bind(number.trim()).bind(current.store_id).fetch_optional(&mut *tx).await.map_err(db_error)?
            .ok_or_else(|| conflict("withdrawal_order_unavailable"))?;
        let fact: TimingFacts = sqlx::query_as(
            "SELECT w.id, w.confirmed_at, f.period_start, f.physical, f.informed,
                    f.excluded_count, f.known_count, f.timezone
             FROM withdrawal_requests w JOIN withdrawal_order_timing_facts f ON f.order_id = $2
             WHERE w.id = $1",
        )
        .bind(command.id)
        .bind(order_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        let timing = timing_from_facts(&fact)?;
        let revision = command.log(&mut tx, "match", Some(evidence)).await?;
        sqlx::query(
            "UPDATE withdrawal_reviews SET order_id = $2, status = 'matched', revision = $3,
                    deadline = $4, review_flags = $5 WHERE withdrawal_id = $1",
        )
        .bind(command.id)
        .bind(order_id)
        .bind(revision)
        .bind(timing.deadline)
        .bind(&timing.flags)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    } else {
        let revision = command.log(&mut tx, "evidence", Some(evidence)).await?;
        sqlx::query("UPDATE withdrawal_reviews SET revision = $2 WHERE withdrawal_id = $1")
            .bind(command.id)
            .bind(revision)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)
}

pub async fn decide(
    pool: &PgPool,
    command: Command,
    lines: Vec<LineDecision>,
    further_information: Option<&str>,
) -> Result<(), GelyanError> {
    let (mut tx, current) = command.start(pool).await?;
    if lines.len() > 200 {
        return Err(invalid_field("lines"));
    }
    let revision = command
        .log(&mut tx, "decision", further_information)
        .await?;
    let mut approved = false;
    match (current.status.as_str(), current.order_id) {
        ("submitted", None) => {
            if !lines.is_empty() || further_information.is_none() || current.revision == 0 {
                return Err(conflict("withdrawal_requires_follow_up"));
            }
        }
        ("matched", Some(order_id)) => {
            if lines.is_empty() {
                return Err(invalid_field("lines"));
            }
            // Serialize overlapping decisions and the existing invoice/credit/cancellation services.
            sqlx::query("SELECT id FROM orders WHERE id = $1 FOR UPDATE")
                .bind(order_id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            let available: Vec<(Uuid, Decimal, Decimal)> = sqlx::query_as(
                "SELECT oi.id, oi.qty_ordered,
                        oi.qty_ordered - oi.qty_canceled - COALESCE((
                          SELECT SUM(d.accepted_qty) FROM withdrawal_line_decisions d
                          WHERE d.order_item_id = oi.id
                        ), 0) - COALESCE((
                          SELECT SUM(ci.qty) FROM credit_memo_items ci
                          WHERE ci.order_item_id = oi.id AND NOT EXISTS (
                              SELECT 1 FROM withdrawal_credits wc WHERE wc.credit_memo_id = ci.credit_memo_id
                          )
                        ), 0)
                 FROM order_items oi WHERE oi.order_id = $1",
            ).bind(order_id).fetch_all(&mut *tx).await.map_err(db_error)?;
            let available: BTreeMap<_, _> = available
                .into_iter()
                .map(|(id, ordered, remaining)| (id, (ordered, remaining)))
                .collect();
            let mut seen = BTreeSet::new();
            for line in lines {
                if !bounded(&line.reason, 2000, true)
                    || line.accepted_qty < 0
                    || line.rejected_qty < 0
                    || !seen.insert(line.order_item_id)
                {
                    return Err(invalid_field("lines"));
                }
                let total = Decimal::from(line.accepted_qty) + Decimal::from(line.rejected_qty);
                let Some(&(ordered, remaining)) = available.get(&line.order_item_id) else {
                    return Err(conflict("withdrawal_line_unavailable"));
                };
                if total <= Decimal::ZERO
                    || total > ordered
                    || Decimal::from(line.accepted_qty) > remaining.max(Decimal::ZERO)
                {
                    return Err(conflict("withdrawal_line_unavailable"));
                }
                approved |= line.accepted_qty > 0;
                sqlx::query(
                    "INSERT INTO withdrawal_line_decisions
                        (withdrawal_id, order_id, order_item_id, revision, accepted_qty, rejected_qty, reason)
                     VALUES ($1, $2, $3, $4, $5, $6, $7)",
                ).bind(command.id).bind(order_id).bind(line.order_item_id).bind(revision)
                    .bind(line.accepted_qty).bind(line.rejected_qty).bind(line.reason)
                    .execute(&mut *tx).await.map_err(db_error)?;
            }
        }
        _ => return Err(conflict("withdrawal_not_decidable")),
    }
    let status = if approved { "approved" } else { "rejected" };
    sqlx::query(
        "UPDATE withdrawal_reviews SET status = $2, revision = $3 WHERE withdrawal_id = $1",
    )
    .bind(command.id)
    .bind(status)
    .bind(revision)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)
}

pub(crate) async fn check_credit(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    channel: Option<Uuid>,
    order_id: Uuid,
    input: &crate::invoicing::CreateCreditMemoInput,
) -> Result<(), GelyanError> {
    let review = lock(tx, id, channel).await?;
    if review.status != "approved" || review.order_id != Some(order_id) || input.items.is_empty() {
        return Err(conflict("withdrawal_credit_not_available"));
    }
    let linked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM withdrawal_credits WHERE withdrawal_id = $1 AND invoice_id = $2)",
    ).bind(id).bind(input.invoice_id).fetch_one(&mut **tx).await.map_err(db_error)?;
    if linked {
        return Err(conflict("withdrawal_credit_already_created"));
    }
    let available: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT d.order_item_id, d.accepted_qty - COALESCE((
            SELECT SUM(ci.qty) FROM withdrawal_credits wc JOIN credit_memo_items ci ON ci.credit_memo_id = wc.credit_memo_id
            WHERE wc.withdrawal_id = d.withdrawal_id AND ci.order_item_id = d.order_item_id
         ), 0)
         FROM withdrawal_line_decisions d WHERE d.withdrawal_id = $1",
    ).bind(id).fetch_all(&mut **tx).await.map_err(db_error)?;
    let mut available: BTreeMap<_, _> = available.into_iter().collect();
    for line in &input.items {
        let remaining = available.entry(line.order_item_id).or_default();
        if line.qty <= Decimal::ZERO || line.qty > *remaining {
            return Err(conflict("withdrawal_line_unavailable"));
        }
        *remaining -= line.qty;
    }
    Ok(())
}

pub async fn complete(pool: &PgPool, command: Command, evidence: &str) -> Result<(), GelyanError> {
    if !bounded(evidence, 4000, true) {
        return Err(invalid_field("evidence"));
    }
    let (mut tx, current) = command.start(pool).await?;
    let Some(order_id) = current.order_id.filter(|_| current.status == "approved") else {
        return Err(conflict("withdrawal_not_completable"));
    };
    let (paid, order_status): (Decimal, String) =
        sqlx::query_as("SELECT total_paid, order_status FROM orders WHERE id = $1 FOR UPDATE")
            .bind(order_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    if paid == Decimal::ZERO {
        let fully_approved: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS(
                SELECT 1 FROM order_items oi LEFT JOIN withdrawal_line_decisions d
                  ON d.order_item_id = oi.id AND d.withdrawal_id = $2
                WHERE oi.order_id = $1 AND COALESCE(d.accepted_qty, 0) < oi.qty_ordered - oi.qty_canceled
             )",
        ).bind(order_id).bind(command.id).fetch_one(&mut *tx).await.map_err(db_error)?;
        if order_status != "canceled" {
            if !fully_approved {
                return Err(conflict("withdrawal_unpaid_partial"));
            }
            crate::orders::cancel_order_tx(
                &mut tx,
                order_id,
                Some("Online withdrawal"),
                Some(command.actor_id),
            )
            .await?;
        }
    } else {
        let settled: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS(
                SELECT 1 FROM withdrawal_line_decisions d
                WHERE d.withdrawal_id = $1 AND d.accepted_qty > COALESCE((
                    SELECT SUM(ci.qty)
                    FROM withdrawal_credits wc
                    JOIN credit_memo_items ci ON ci.credit_memo_id = wc.credit_memo_id
                    JOIN payment_refunds pr ON pr.credit_memo_id = wc.credit_memo_id AND pr.status = 'succeeded'
                    WHERE wc.withdrawal_id = d.withdrawal_id AND ci.order_item_id = d.order_item_id
                ), 0)
             )",
        ).bind(command.id).fetch_one(&mut *tx).await.map_err(db_error)?;
        if !settled {
            return Err(conflict("withdrawal_refund_pending"));
        }
    }
    let revision = command.log(&mut tx, "complete", Some(evidence)).await?;
    sqlx::query(
        "UPDATE withdrawal_reviews SET status = 'completed', revision = $2 WHERE withdrawal_id = $1",
    ).bind(command.id).bind(revision).execute(&mut *tx).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)
}
