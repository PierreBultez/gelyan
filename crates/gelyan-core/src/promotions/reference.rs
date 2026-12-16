//! 30-day prior price of an announced cart reduction (`docs/specs/cart-price-rules-and-coupons.md §4`,
//! `vat-and-rounding.md §6`).
//!
//! The reference of an announced rule is the lowest price offered to everyone during the 30 days
//! **before its campaign started** (review P14E-005), including the prices that other public
//! campaigns offered to the same audience in that window (review P14E-006). Campaign periods come
//! from `sales_rule_revisions`, the append-only log of every committed state of a rule.

use std::collections::BTreeMap;

use gelyan_types::{GelyanError, round_currency, subtract_calendar_days_in_timezone};
use rust_decimal::Decimal;
use sqlx::{Postgres, Row, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use super::calc::is_announced_reduction;
use super::types::{Announcement, RuleActionType, RuleConditions};
use crate::pricing::OfferedPriceTimeline;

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

/// A period during which a rule was offered: `[start, end)`, `end = None` while it still runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Run {
    pub start: OffsetDateTime,
    pub end: Option<OffsetDateTime>,
}

/// Merge a rule's revisions (sorted by `recorded_at`) into the periods during which `offered`
/// held: each revision is in force from its commit until the next one, within its validity.
pub(crate) fn runs(
    revisions: &[&RuleRevision],
    offered: impl Fn(&RuleRevision) -> bool,
) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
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
        match out.last_mut() {
            Some(last) if last.end == Some(start) => last.end = end,
            _ => out.push(Run { start, end }),
        }
    }
    out
}

/// Start of the run that contains `now`, or `now` itself (a draft, or a rule whose revisions do
/// not cover `now` yet).
pub(crate) fn campaign_start(runs: &[Run], now: OffsetDateTime) -> OffsetDateTime {
    runs.iter()
        .find(|run| run.start <= now && run.end.is_none_or(|end| now < end))
        .map_or(now, |run| run.start)
}

/// Price after an announced action, in the timeline's basis.
fn discounted(
    price: Decimal,
    action_type: RuleActionType,
    value: Decimal,
    minor_units: u32,
) -> Decimal {
    match action_type {
        RuleActionType::Percent => round_currency(
            price * (Decimal::ONE - value / Decimal::ONE_HUNDRED),
            minor_units,
        )
        .max(Decimal::ZERO),
        RuleActionType::FixedPerItem => (price - value).max(Decimal::ZERO),
        RuleActionType::FixedCart | RuleActionType::FreeShipping => price,
    }
}

/// A public campaign that may have lowered the price of the product in the window.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PastCampaign {
    pub run: Run,
    pub action_type: RuleActionType,
    pub action_value: Decimal,
}

/// Lowest unit price offered to everyone in `[window_start, window_end)`: the catalogue sweep,
/// and, for every public campaign run overlapping the window, the catalogue's lowest price in the
/// overlap after that campaign's reduction. `None` when the product was not offered at all.
pub(crate) fn reference_price(
    timeline: &OfferedPriceTimeline,
    window_start: OffsetDateTime,
    window_end: OffsetDateTime,
    campaigns: &[PastCampaign],
    minor_units: u32,
) -> Option<Decimal> {
    let mut lowest = timeline.lowest_between(window_start, window_end, minor_units);
    for campaign in campaigns {
        let start = campaign.run.start.max(window_start);
        let end = campaign
            .run
            .end
            .map_or(window_end, |end| end.min(window_end));
        if end <= start {
            continue;
        }
        if let Some(price) = timeline.lowest_between(start, end, minor_units) {
            let after = discounted(
                price,
                campaign.action_type,
                campaign.action_value,
                minor_units,
            );
            lowest = Some(lowest.map_or(after, |current| current.min(after)));
        }
    }
    lowest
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
    use crate::pricing::PriceInterval;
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
        let periods = runs(&all, |r| r.is_active && r.announced);
        assert_eq!(periods.len(), 2);
        assert_eq!(
            campaign_start(&periods, datetime!(2026-03-04 12:00 UTC)),
            datetime!(2026-03-01 09:00 UTC)
        );
        assert_eq!(
            campaign_start(&periods, datetime!(2026-03-25 12:00 UTC)),
            datetime!(2026-03-20 09:00 UTC)
        );
    }

    /// P14E-005: 80 € from D-29 to D-28, then 100 €. Anchored at the launch D, the reference
    /// stays 80 € four days later, when the 80 € period has left a window ending "now".
    #[test]
    fn the_reference_is_taken_before_the_launch() {
        let launch = datetime!(2026-06-30 00:00 UTC);
        let timeline = OfferedPriceTimeline {
            base: vec![
                PriceInterval {
                    start: datetime!(2026-06-01 00:00 UTC),
                    end: Some(datetime!(2026-06-02 00:00 UTC)),
                    amount: d("80"),
                },
                PriceInterval {
                    start: datetime!(2026-06-02 00:00 UTC),
                    end: None,
                    amount: d("100"),
                },
            ],
            ..OfferedPriceTimeline::default()
        };
        let at_launch = window_before(launch, "Europe/Paris").expect("window");
        assert_eq!(
            reference_price(&timeline, at_launch, launch, &[], 2),
            Some(d("80"))
        );
        let four_days_later = datetime!(2026-07-04 00:00 UTC);
        let sliding = window_before(four_days_later, "Europe/Paris").expect("window");
        assert_eq!(
            reference_price(&timeline, sliding, four_days_later, &[], 2),
            Some(d("100")),
            "a window sliding with the evaluation would lose the 80 € price"
        );
    }

    /// P14E-006: a public -20 % campaign a week long, then a -10 % campaign ten days later: the
    /// second one's reference is 80 €, the price everyone could get during the first.
    #[test]
    fn earlier_public_campaigns_lower_the_reference() {
        let timeline = OfferedPriceTimeline {
            base: vec![PriceInterval {
                start: datetime!(2026-01-01 00:00 UTC),
                end: None,
                amount: d("100"),
            }],
            ..OfferedPriceTimeline::default()
        };
        let first = PastCampaign {
            run: Run {
                start: datetime!(2026-06-01 00:00 UTC),
                end: Some(datetime!(2026-06-08 00:00 UTC)),
            },
            action_type: RuleActionType::Percent,
            action_value: d("20"),
        };
        let launch = datetime!(2026-06-18 00:00 UTC);
        let start = window_before(launch, "Europe/Paris").expect("window");
        assert_eq!(
            reference_price(&timeline, start, launch, &[first], 2),
            Some(d("80.00"))
        );
        assert_eq!(
            reference_price(&timeline, start, launch, &[], 2),
            Some(d("100"))
        );
    }
}
