//! 30-day prior price of an announced cart reduction (`docs/specs/cart-price-rules-and-coupons.md §4`,
//! `vat-and-rounding.md §6`).
//!
//! The reference of an announced rule is the lowest price offered to everyone during the 30 days
//! **before its campaign started** (review P14E-005), including the prices that other public
//! campaigns offered to the same audience in that window (review P14E-006), read from the journal
//! of accessible prices (`super::accessible`, reviews P14E-047 to P14E-049). Campaign periods come
//! from `sales_rule_revisions`, the append-only log of every committed state of a rule, and are
//! taken per product and audience: a product added to a running campaign starts its own period
//! (review P14E-045).

use std::collections::BTreeMap;

use gelyan_types::{GelyanError, subtract_calendar_days_in_timezone};
use rust_decimal::Decimal;
use sqlx::{Postgres, Row, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use super::calc::is_announced_reduction;
use super::types::{Announcement, RuleActionType, RuleConditions};

/// One committed state of a rule.
#[derive(Debug, Clone)]
pub(crate) struct RuleRevision {
    pub rule_id: Uuid,
    pub recorded_at: OffsetDateTime,
    pub is_active: bool,
    pub valid_from: OffsetDateTime,
    pub valid_to: Option<OffsetDateTime>,
    pub announced: bool,
    pub action_type: RuleActionType,
    pub action_value: Decimal,
    pub conditions: RuleConditions,
    pub customer_group_ids: Vec<Uuid>,
}

/// Campaign start in force at `now`: the anchor of the stretch that contains it, or `now` itself
/// (a draft, a rule whose revisions do not cover `now` yet, or a product just added to it).
pub(crate) fn campaign_start(pieces: &[CampaignPiece], now: OffsetDateTime) -> OffsetDateTime {
    pieces
        .iter()
        .find(|piece| piece.start <= now && piece.end.is_none_or(|end| now < end))
        .map_or(now, |piece| piece.anchor)
}

/// One revision's stretch of a public campaign on one product for one audience: `[start, end)`,
/// with `anchor`, the start of the uninterrupted period it belongs to (its campaign start).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CampaignPiece {
    pub start: OffsetDateTime,
    pub end: Option<OffsetDateTime>,
    pub anchor: OffsetDateTime,
    pub action_type: RuleActionType,
    pub action_value: Decimal,
}

/// Split a rule's revisions (sorted by `recorded_at`) into the stretches during which `offered`
/// held, each carrying the start of its uninterrupted period. An edit that keeps the offer keeps
/// the anchor; an interruption (pause, product left the conditions, deletion) ends it.
pub(crate) fn campaign_pieces(
    revisions: &[&RuleRevision],
    offered: impl Fn(&RuleRevision) -> bool,
) -> Vec<CampaignPiece> {
    let mut out: Vec<CampaignPiece> = Vec::new();
    for (index, revision) in revisions.iter().enumerate() {
        if !offered(revision) {
            continue;
        }
        let in_force_until = revisions.get(index + 1).map(|next| next.recorded_at);
        let start = revision.recorded_at.max(revision.valid_from);
        let end = match (in_force_until, revision.valid_to) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, b) => b,
        };
        if end.is_some_and(|end| end <= start) {
            continue;
        }
        let anchor = match out.last() {
            Some(last) if last.end == Some(start) => last.anchor,
            _ => start,
        };
        out.push(CampaignPiece {
            start,
            end,
            anchor,
            action_type: revision.action_type,
            action_value: revision.action_value,
        });
    }
    out
}

/// 30-day window ending at `anchor`, in calendar days of the legal entity's time zone.
pub(crate) fn window_before(
    anchor: OffsetDateTime,
    timezone: &str,
) -> Result<OffsetDateTime, GelyanError> {
    subtract_calendar_days_in_timezone(anchor, 30, timezone).map_err(|err| GelyanError::Internal {
        message: format!("failed to compute 30-day Omnibus lookback window: {err}"),
    })
}

/// Revisions of the channel's rules that matter at `now`: every revision of the `rule_ids` (to
/// find when their campaigns started) and the public revisions in force at or after `since`.
pub(crate) async fn load_rule_revisions_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
    rule_ids: &[Uuid],
    since: OffsetDateTime,
    now: OffsetDateTime,
) -> Result<BTreeMap<Uuid, Vec<RuleRevision>>, GelyanError> {
    let rows = sqlx::query(
        r#"
        WITH relevant AS (
            SELECT r.*,
                   lead(r.recorded_at) OVER (PARTITION BY r.rule_id ORDER BY r.recorded_at, r.id) AS next_at
            FROM sales_rule_revisions r
            WHERE r.channel_id = $1 AND r.recorded_at <= $4
              AND (r.rule_id = ANY($2) OR r.rule_id IN (
                    SELECT p.rule_id FROM sales_rule_revisions p
                    WHERE p.channel_id = $1 AND p.announcement = 'public'))
        )
        SELECT rule_id, recorded_at, is_active, lower(valid_period) AS valid_from,
               CASE WHEN upper_inf(valid_period) THEN NULL ELSE upper(valid_period) END AS valid_to,
               announcement, action_type, action_value, conditions, customer_group_ids
        FROM relevant
        WHERE rule_id = ANY($2) OR next_at IS NULL OR next_at > $3
        ORDER BY rule_id, recorded_at, id
        "#,
    )
    .bind(channel_id)
    .bind(rule_ids)
    .bind(since)
    .bind(now)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut out: BTreeMap<Uuid, Vec<RuleRevision>> = BTreeMap::new();
    for row in rows {
        let announcement =
            Announcement::parse(&row.try_get::<String, _>("announcement").map_err(db_err)?)?;
        let action_type =
            RuleActionType::parse(&row.try_get::<String, _>("action_type").map_err(db_err)?)?;
        let conditions: RuleConditions = serde_json::from_value(
            row.try_get::<serde_json::Value, _>("conditions")
                .map_err(db_err)?,
        )
        .unwrap_or_default();
        let revision = RuleRevision {
            rule_id: row.try_get("rule_id").map_err(db_err)?,
            recorded_at: row.try_get("recorded_at").map_err(db_err)?,
            is_active: row.try_get("is_active").map_err(db_err)?,
            valid_from: row.try_get("valid_from").map_err(db_err)?,
            valid_to: row.try_get("valid_to").map_err(db_err)?,
            announced: is_announced_reduction(announcement, action_type, &conditions),
            action_type,
            action_value: row.try_get("action_value").map_err(db_err)?,
            conditions,
            customer_group_ids: row.try_get("customer_group_ids").map_err(db_err)?,
        };
        out.entry(revision.rule_id).or_default().push(revision);
    }
    Ok(out)
}

fn db_err(err: sqlx::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("promotions database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn d(value: &str) -> Decimal {
        value.parse().expect("decimal")
    }

    fn revision(at: OffsetDateTime, active: bool) -> RuleRevision {
        RuleRevision {
            rule_id: Uuid::nil(),
            recorded_at: at,
            is_active: active,
            valid_from: datetime!(2026-01-01 00:00 UTC),
            valid_to: None,
            announced: true,
            action_type: RuleActionType::Percent,
            action_value: d("20"),
            conditions: RuleConditions::default(),
            customer_group_ids: Vec::new(),
        }
    }

    #[test]
    fn a_campaign_starts_at_its_last_activation_and_edits_do_not_restart_it() {
        let created = revision(datetime!(2026-03-01 09:00 UTC), true);
        let renamed = revision(datetime!(2026-03-03 09:00 UTC), true);
        let paused = revision(datetime!(2026-03-05 09:00 UTC), false);
        let resumed = revision(datetime!(2026-03-20 09:00 UTC), true);
        let all = [&created, &renamed, &paused, &resumed];
        let pieces = campaign_pieces(&all, |r| r.is_active && r.announced);
        assert_eq!(pieces.len(), 3);
        assert_eq!(
            campaign_start(&pieces, datetime!(2026-03-04 12:00 UTC)),
            datetime!(2026-03-01 09:00 UTC)
        );
        assert_eq!(
            campaign_start(&pieces, datetime!(2026-03-25 12:00 UTC)),
            datetime!(2026-03-20 09:00 UTC)
        );
        assert_eq!(
            campaign_start(&pieces, datetime!(2026-03-10 12:00 UTC)),
            datetime!(2026-03-10 12:00 UTC),
            "while paused, a draft-like evaluation starts now"
        );
    }

    /// P14E-045: a product that enters the conditions of a running campaign starts its own period
    /// when it enters, not when the campaign started for other products.
    #[test]
    fn a_product_added_later_starts_its_own_period() {
        let mut first = revision(datetime!(2026-03-01 09:00 UTC), true);
        first.conditions.include_skus = vec!["OTHER".to_owned()];
        let mut widened = revision(datetime!(2026-03-15 09:00 UTC), true);
        widened.conditions.include_skus = vec!["OTHER".to_owned(), "TARGET".to_owned()];
        let all = [&first, &widened];
        let pieces = campaign_pieces(&all, |r| {
            r.is_active && r.conditions.include_skus.iter().any(|s| s == "TARGET")
        });
        assert_eq!(
            campaign_start(&pieces, datetime!(2026-03-20 00:00 UTC)),
            datetime!(2026-03-15 09:00 UTC)
        );
    }
}
