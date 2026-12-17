//! 30-day prior price of an announced cart reduction (`docs/specs/cart-price-rules-and-coupons.md §4`,
//! `vat-and-rounding.md §6`).
//!
//! The reference of an announced rule is the lowest price offered to everyone during the 30 days
//! **before its campaign started** (review P14E-005), including the prices that other public
//! campaigns offered to the same audience in that window (review P14E-006). Campaign periods come
//! from `sales_rule_revisions`, the append-only log of every committed state of a rule, and are
//! taken per product and audience: a product added to a running campaign starts its own period
//! (review P14E-045). The price an earlier campaign offered is rebuilt from that campaign's own
//! reference, in date order (review P14E-043).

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

/// Campaign start in force at `now`: the anchor of the stretch that contains it, or `now` itself
/// (a draft, a rule whose revisions do not cover `now` yet, or a product just added to it).
pub(crate) fn campaign_start(pieces: &[CampaignPiece], now: OffsetDateTime) -> OffsetDateTime {
    pieces
        .iter()
        .find(|piece| piece.start <= now && piece.end.is_none_or(|end| now < end))
        .map_or(now, |piece| piece.anchor)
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

/// Inputs shared by every reference computed for one product and one audience.
pub(crate) struct ReferenceInputs<'a> {
    pub timeline: &'a OfferedPriceTimeline,
    /// Every public campaign stretch on this product for this audience, any rule.
    pub pieces: &'a [CampaignPiece],
    pub timezone: &'a str,
    pub minor_units: u32,
}

/// Lowest unit price offered to everyone during the 30 days before `anchor`: the catalogue sweep,
/// and, for every public campaign stretch in the window, the price it offered — the catalogue's
/// lowest price in the overlap or, when lower, that campaign's own reference, after its reduction
/// (`announced_basis`). Each earlier campaign's reference is computed the same way, from earlier
/// still, and memoised by anchor. `None` when the product was not offered at all.
pub(crate) fn reference_at(
    inputs: &ReferenceInputs<'_>,
    anchor: OffsetDateTime,
    memo: &mut BTreeMap<OffsetDateTime, Option<Decimal>>,
) -> Result<Option<Decimal>, GelyanError> {
    if let Some(known) = memo.get(&anchor) {
        return Ok(*known);
    }
    let window_start = window_before(anchor, inputs.timezone)?;
    let mut lowest = inputs
        .timeline
        .lowest_between(window_start, anchor, inputs.minor_units);
    for piece in inputs.pieces {
        let start = piece.start.max(window_start);
        let end = piece.end.map_or(anchor, |end| end.min(anchor));
        if end <= start {
            continue;
        }
        let Some(catalogue) = inputs
            .timeline
            .lowest_between(start, end, inputs.minor_units)
        else {
            continue;
        };
        // `piece.anchor <= piece.start < anchor`: the recursion only goes back in time.
        let basis = match reference_at(inputs, piece.anchor, memo)? {
            Some(reference) => catalogue.min(reference),
            None => catalogue,
        };
        let after = discounted(
            basis,
            piece.action_type,
            piece.action_value,
            inputs.minor_units,
        );
        lowest = Some(lowest.map_or(after, |current| current.min(after)));
    }
    memo.insert(anchor, lowest);
    Ok(lowest)
}

/// How far before the earliest window the history of earlier campaigns is read. A chain of
/// back-to-back campaigns older than this is rebuilt from the prices of this period only.
pub(crate) const CAMPAIGN_HISTORY_DAYS: i64 = 365;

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

    fn flat(amount: &str) -> OfferedPriceTimeline {
        OfferedPriceTimeline {
            base: vec![PriceInterval {
                start: datetime!(2026-01-01 00:00 UTC),
                end: None,
                amount: d(amount),
            }],
            ..OfferedPriceTimeline::default()
        }
    }

    fn reference(
        timeline: &OfferedPriceTimeline,
        pieces: &[CampaignPiece],
        anchor: OffsetDateTime,
    ) -> Option<Decimal> {
        let inputs = ReferenceInputs {
            timeline,
            pieces,
            timezone: "Europe/Paris",
            minor_units: 2,
        };
        reference_at(&inputs, anchor, &mut BTreeMap::new()).expect("reference")
    }

    fn piece(
        start: OffsetDateTime,
        end: Option<OffsetDateTime>,
        anchor: OffsetDateTime,
        percent: &str,
    ) -> CampaignPiece {
        CampaignPiece {
            start,
            end,
            anchor,
            action_type: RuleActionType::Percent,
            action_value: d(percent),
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
        assert_eq!(reference(&timeline, &[], launch), Some(d("80")));
        assert_eq!(
            reference(&timeline, &[], datetime!(2026-07-04 00:00 UTC)),
            Some(d("100")),
            "a window sliding with the evaluation would lose the 80 € price"
        );
    }

    /// P14E-006: a public -20 % campaign a week long, then a -10 % campaign ten days later: the
    /// second one's reference is 80 €, the price everyone could get during the first.
    #[test]
    fn earlier_public_campaigns_lower_the_reference() {
        let timeline = flat("100");
        let first = piece(
            datetime!(2026-06-01 00:00 UTC),
            Some(datetime!(2026-06-08 00:00 UTC)),
            datetime!(2026-06-01 00:00 UTC),
            "20",
        );
        let launch = datetime!(2026-06-18 00:00 UTC);
        assert_eq!(reference(&timeline, &[first], launch), Some(d("80.00")));
        assert_eq!(reference(&timeline, &[], launch), Some(d("100")));
    }

    /// P14E-043: 80 € at D-35, 100 € from D-34. A -20 % campaign from D-20 to D-13 offered 64 €
    /// (its own reference was 80 €), so a campaign launched at D has a 64 € reference, not 80 €.
    #[test]
    fn an_earlier_campaign_offered_its_own_reference_price() {
        let day = datetime!(2026-07-01 00:00 UTC);
        let timeline = OfferedPriceTimeline {
            base: vec![
                PriceInterval {
                    start: day - time::Duration::days(35),
                    end: Some(day - time::Duration::days(34)),
                    amount: d("80"),
                },
                PriceInterval {
                    start: day - time::Duration::days(34),
                    end: None,
                    amount: d("100"),
                },
            ],
            ..OfferedPriceTimeline::default()
        };
        let first_start = day - time::Duration::days(20);
        let first = piece(
            first_start,
            Some(day - time::Duration::days(13)),
            first_start,
            "20",
        );
        assert_eq!(reference(&timeline, &[first], first_start), Some(d("80")));
        assert_eq!(reference(&timeline, &[first], day), Some(d("64.00")));
    }
}
