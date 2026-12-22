//! Read side of the price history: references of a cart, publication status and evidence of a rule.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use gelyan_types::{CurrencyCode, GelyanError, Money};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use super::db_err;
use super::evaluate::{
    ANY_PRODUCT, Campaign, OfferBlock, Proof, Recorded, RecordedRow, prove, recorded_by_product,
};
use super::facts::{destination_tokens, instant, internal, window_start};
use super::partition::{Market, load_markets};
use super::project::{Pin, RECORDED_DAYS, stale_products};
use crate::pricing::PriceInterval;
use crate::promotions::LineReference;

/// Where a rule stands, whatever its requested activation (decision 24).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicationStatus {
    #[default]
    Inactive,
    Scheduled,
    /// The price history does not cover 30 days yet, or is being brought up to date.
    Warming,
    /// Offered on some of the products it targets.
    PartiallyReady,
    Ready,
    Blocked,
    Exhausted,
    Ended,
}

impl PublicationStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inactive => "inactive",
            Self::Scheduled => "scheduled",
            Self::Warming => "warming",
            Self::PartiallyReady => "partially_ready",
            Self::Ready => "ready",
            Self::Blocked => "blocked",
            Self::Exhausted => "exhausted",
            Self::Ended => "ended",
        }
    }
}

/// Publication of one rule. Counts are products, and stay at zero for a rule that announces nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulePublication {
    pub status: PublicationStatus,
    pub affected_count: i64,
    pub ready_count: i64,
    pub next_check_at: Option<OffsetDateTime>,
    pub reasons: Vec<OfferBlock>,
}

#[derive(sqlx::FromRow)]
struct RuleHead {
    id: Uuid,
    is_active: bool,
    offer_class: String,
    started: bool,
    ended: bool,
    health: String,
    behind: bool,
    diverged: bool,
}

#[derive(sqlx::FromRow)]
struct RuleCounts {
    rule_id: Uuid,
    affected: i64,
    ready: i64,
    any_live: bool,
    next_check_at: Option<OffsetDateTime>,
    reasons: Vec<String>,
}

fn parse_block(raw: &str) -> Result<OfferBlock, GelyanError> {
    serde_json::from_value(Value::String(raw.to_owned())).map_err(|err| internal(err.to_string()))
}

/// Publication status of the given rules.
pub async fn rule_publications(
    pool: &PgPool,
    rule_ids: &[Uuid],
) -> Result<BTreeMap<Uuid, RulePublication>, GelyanError> {
    let heads: Vec<RuleHead> = sqlx::query_as(
        "SELECT r.id, r.is_active, r.offer_class,
                lower(r.valid_period) <= cart_offer_clock() AS started,
                COALESCE(upper(r.valid_period) <= cart_offer_clock(), FALSE) AS ended,
                o.health,
                o.swept_revision < o.head_revision
                    OR o.partition_revision < o.partition_dirty_revision
                    OR EXISTS (SELECT 1 FROM cart_offer_progress p
                               WHERE p.channel_id = r.channel_id AND NOT p.blocked
                                 AND p.next_boundary <= cart_offer_clock()) AS behind,
                EXISTS (SELECT 1 FROM cart_offer_progress p
                        WHERE p.channel_id = r.channel_id AND p.blocked
                          AND p.state -> 'rules' ? r.id::text) AS diverged
         FROM sales_rules r JOIN cart_offer_channels o ON o.channel_id = r.channel_id
         WHERE r.id = ANY ($1)",
    )
    .bind(rule_ids)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let running: Vec<String> = heads
        .iter()
        .filter(|r| r.is_active && r.started && !r.ended && r.offer_class == "announced")
        .map(|r| r.id.to_string())
        .collect();
    let counts: HashMap<Uuid, RuleCounts> = if running.is_empty() {
        HashMap::new()
    } else {
        // A campaign left without launch nor reason no longer reaches the product. A market the
        // rule does not target is not one of its products either.
        sqlx::query_as::<_, RuleCounts>(
            "WITH offers AS (
                 SELECT c.key::uuid AS rule_id, p.product_id,
                        COALESCE(jsonb_typeof(c.value -> 'launch') = 'object', FALSE)
                            AND NOT COALESCE((c.value ->> 'suspended')::boolean, FALSE) AS live,
                        c.value ->> 'reason' AS reason,
                        (c.value ->> 'retry')::numeric AS retry
                 FROM sales_rules r
                 JOIN cart_offer_progress p ON p.channel_id = r.channel_id
                 CROSS JOIN LATERAL jsonb_each(p.state -> 'rules') AS c(key, value)
                 WHERE r.id = ANY ($1::uuid[]) AND c.key = r.id::text
                   AND (c.value ->> 'generation')::bigint = r.offer_generation
                   AND NOT COALESCE((p.state ->> 'done')::boolean, FALSE)
                   AND (jsonb_typeof(c.value -> 'launch') = 'object' OR c.value ->> 'reason' IS NOT NULL)),
             products AS (
                 SELECT rule_id, product_id, bool_and(live) AS ready, bool_or(live) AS any_live
                 FROM offers WHERE live OR reason IS DISTINCT FROM 'destination'
                 GROUP BY rule_id, product_id),
             details AS (
                 SELECT rule_id,
                        to_timestamp(min(retry) FILTER (WHERE NOT live) / 1000000) AS next_check_at,
                        COALESCE(array_agg(DISTINCT reason) FILTER (WHERE NOT live AND reason IS NOT NULL),
                                 '{}') AS reasons
                 FROM offers GROUP BY rule_id)
             SELECT d.rule_id, count(p.product_id) AS affected,
                    count(p.product_id) FILTER (WHERE p.ready) AS ready,
                    COALESCE(bool_or(p.any_live), FALSE) AS any_live, d.next_check_at, d.reasons
             FROM details d LEFT JOIN products p ON p.rule_id = d.rule_id
             GROUP BY d.rule_id, d.next_check_at, d.reasons",
        )
        .bind(&running)
        .fetch_all(pool)
        .await
        .map_err(db_err)?
        .into_iter()
        .map(|row| (row.rule_id, row))
        .collect()
    };

    let mut publications = BTreeMap::new();
    for head in heads {
        let mut publication = RulePublication::default();
        publication.status = if !head.is_active {
            PublicationStatus::Inactive
        } else if head.ended {
            PublicationStatus::Ended
        } else if !head.started {
            PublicationStatus::Scheduled
        } else if head.offer_class != "announced" {
            PublicationStatus::Ready
        } else {
            let counts = counts.get(&head.id);
            if let Some(counts) = counts {
                publication.affected_count = counts.affected;
                publication.ready_count = counts.ready;
                publication.next_check_at = counts.next_check_at;
                for reason in &counts.reasons {
                    publication.reasons.push(parse_block(reason)?);
                }
                publication.reasons.sort();
            }
            let blocked_by: BTreeSet<OfferBlock> = publication
                .reasons
                .iter()
                .copied()
                .filter(|reason| *reason != OfferBlock::Destination)
                .collect();
            if head.health == "blocked" || head.diverged {
                PublicationStatus::Blocked
            } else if head.behind {
                // The projector has not caught up with the channel, its changes or the passing
                // of time (a step, an end, a window): its counts so far are provisional and must
                // not read as a finished publication (review P14I-010).
                PublicationStatus::Warming
            } else if publication.affected_count > 0
                && publication.ready_count == publication.affected_count
            {
                PublicationStatus::Ready
            } else if counts.is_some_and(|counts| counts.any_live) {
                PublicationStatus::PartiallyReady
            } else if blocked_by.contains(&OfferBlock::Coverage) {
                PublicationStatus::Warming
            } else if blocked_by.len() == 1 && blocked_by.contains(&OfferBlock::Quota) {
                PublicationStatus::Exhausted
            } else {
                PublicationStatus::Blocked
            }
        };
        publications.insert(head.id, publication);
    }
    Ok(publications)
}

/// Seconds after which a late history stops holding checkouts: the claim is paused instead.
const MAX_LAG_SECONDS: i32 = 60;

/// Price references of the announced rules a cart may use.
#[derive(Debug, Default)]
pub(crate) struct CartReferences {
    by_line: BTreeMap<(Uuid, Uuid), LineReference>,
    /// First scheduled instant that changes them.
    pub valid_until: Option<OffsetDateTime>,
}

impl CartReferences {
    pub fn of_product(&self, product: Uuid) -> BTreeMap<Uuid, LineReference> {
        self.by_line
            .range((product, Uuid::nil())..=(product, Uuid::max()))
            .map(|((_, rule), reference)| (*rule, *reference))
            .collect()
    }
}

#[derive(sqlx::FromRow)]
struct CartKey {
    product_id: Uuid,
    rules: Option<Value>,
    /// The immutable launches the state names, by id: the only source of a served reference.
    launches: Option<Value>,
    next_boundary: Option<OffsetDateTime>,
    stale: bool,
    /// The history has been late for more than [`MAX_LAG_SECONDS`].
    paused: bool,
}

enum KeyRead {
    Current(BTreeMap<Uuid, Campaign>, BTreeMap<Uuid, LaunchProof>),
    Late,
    Paused,
}

/// A row of `cart_offer_launches`, as the cart reads it.
#[derive(Debug, Clone, Copy, serde::Deserialize)]
struct LaunchProof {
    reference: Decimal,
    /// Microseconds.
    at: i64,
}

/// Read the frozen references for a shopper. The caller holds the channel guard, shared or
/// exclusive, so the answer stays true until its transaction ends or `valid_until`.
///
/// `destination` is `None` while the shopper has not given a delivery country.
pub(crate) async fn cart_references(
    conn: &mut PgConnection,
    channel_id: Uuid,
    customer_group_id: Uuid,
    destination: Option<(&str, &str)>,
    products: &[Uuid],
    rules: &[(Uuid, i64)],
) -> Result<CartReferences, GelyanError> {
    let mut references = CartReferences::default();
    if rules.is_empty() || products.is_empty() {
        return Ok(references);
    }
    let tokens = destination_tokens(destination);
    let any_destination = tokens.as_ref().is_none_or(|tokens| tokens.len() > 1);
    let channel: Option<(bool, bool, bool, i64)> = sqlx::query_as(
        "SELECT ch.health = 'blocked', ch.partition_revision < ch.partition_dirty_revision,
                EXISTS (SELECT 1 FROM cart_offer_changes c
                        WHERE c.channel_id = $1 AND c.revision = ch.partition_dirty_revision
                          AND c.effective_at < cart_offer_clock() - make_interval(secs => $2)),
                cart_offer_us(cart_offer_coverage_at(ch.trusted_since, le.timezone))
         FROM cart_offer_channels ch
         JOIN channels c ON c.id = ch.channel_id
         JOIN legal_entities le ON le.id = c.legal_entity_id
         WHERE ch.channel_id = $1",
    )
    .bind(channel_id)
    .bind(MAX_LAG_SECONDS)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?;
    let covered = channel.map_or(i64::MAX, |(_, _, _, covered)| covered);
    let everywhere = match channel {
        None | Some((true, _, _, _)) | Some((_, true, true, _)) => Some(LineReference::Blocked),
        Some((_, true, false, _)) => Some(LineReference::Pending),
        Some((false, false, _, _)) => None,
    };
    if let Some(reference) = everywhere {
        for product in products {
            for (rule, _) in rules {
                references.by_line.insert((*product, *rule), reference);
            }
        }
        return Ok(references);
    }

    let keys: Vec<CartKey> = sqlx::query_as(
        "SELECT w.product_id, p.state -> 'rules' AS rules, proofs.launches, p.next_boundary,
                p.product_id IS NULL OR p.blocked OR late.due OR late.since IS NOT NULL AS stale,
                COALESCE(p.blocked OR p.next_boundary < t.clock - make_interval(secs => $6), FALSE)
                OR COALESCE(late.since < t.clock - make_interval(secs => $6), FALSE) AS paused
         FROM cart_offer_channels ch
         CROSS JOIN LATERAL (SELECT cart_offer_clock() AS clock) t
         JOIN cart_offer_market_members m ON m.channel_id = ch.channel_id
              AND m.customer_group_id = $2 AND upper_inf(m.valid_during)
              AND ($3::text[] IS NULL OR m.destination = ANY ($3))
         CROSS JOIN unnest($4::uuid[]) AS w(product_id)
         LEFT JOIN cart_offer_progress p ON p.market_id = m.market_id
              AND p.product_id = w.product_id AND p.customer_group_id = m.customer_group_id
         CROSS JOIN LATERAL (
             SELECT jsonb_object_agg(l.id, jsonb_build_object(
                        'reference', l.reference_amount::text, 'at', cart_offer_us(l.launched_at)))
                    AS launches
             FROM jsonb_each(COALESCE(p.state -> 'rules', '{}'::jsonb)) AS r(rule, campaign)
             JOIN cart_offer_launches l ON l.id = (r.campaign -> 'launch' ->> 'id')::uuid
                  AND l.market_id = p.market_id AND l.product_id = p.product_id
                  AND l.customer_group_id = p.customer_group_id AND l.rule_id = r.rule::uuid
                  AND l.generation = (r.campaign ->> 'generation')::bigint
             WHERE jsonb_typeof(r.campaign -> 'launch') = 'object') proofs
         CROSS JOIN LATERAL (
             SELECT COALESCE(p.next_boundary <= t.clock, FALSE) AS due, min(c.effective_at) AS since
             FROM cart_offer_change_scopes s
             JOIN cart_offer_changes c ON c.channel_id = s.channel_id AND c.revision = s.revision
             WHERE s.channel_id = $1
               AND s.revision > COALESCE(p.applied_revision, ch.swept_revision)
               AND (s.product_id = ANY (p.witness_ids || ARRAY[w.product_id, $5])
                    OR $7 = ANY (p.witness_ids))) late
         WHERE ch.channel_id = $1",
    )
    .bind(channel_id)
    .bind(customer_group_id)
    .bind(&tokens)
    .bind(products)
    .bind(Uuid::nil())
    .bind(MAX_LAG_SECONDS)
    .bind(ANY_PRODUCT)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;

    let mut found: BTreeMap<Uuid, Vec<KeyRead>> = BTreeMap::new();
    for key in keys {
        // A paused key is served at the ordinary price, and said so: its passed boundary must not
        // also refuse that new quote at checkout (review P14I-011).
        if !key.paused {
            references.valid_until = references
                .valid_until
                .into_iter()
                .chain(key.next_boundary)
                .min();
        }
        let read = match key.rules {
            _ if key.paused => KeyRead::Paused,
            Some(rules) if !key.stale => KeyRead::Current(
                serde_json::from_value(rules).map_err(|err| internal(err.to_string()))?,
                match key.launches {
                    Some(launches) => {
                        serde_json::from_value(launches).map_err(|err| internal(err.to_string()))?
                    }
                    None => BTreeMap::new(),
                },
            ),
            _ => KeyRead::Late,
        };
        found.entry(key.product_id).or_default().push(read);
    }
    for product in products {
        let keys = found.get(product).map(Vec::as_slice).unwrap_or_default();
        for (rule, generation) in rules {
            let states: Vec<Option<LineReference>> = keys
                .iter()
                .filter_map(|key| {
                    campaign_reference(key, *rule, *generation, any_destination, covered)
                })
                .collect();
            let reference = if keys.is_empty() || states.is_empty() {
                // The destination is not served.
                Some(LineReference::Blocked)
            } else {
                common_reference(&states)
            };
            if let Some(reference) = reference {
                references.by_line.insert((*product, *rule), reference);
            }
        }
    }
    Ok(references)
}

/// State of one rule in one market. The outer `None` skips a market where nobody can be served,
/// which only matters while the destination is unknown.
///
/// The amount served is the one of the immutable launch. A state that names a missing launch, or
/// disagrees with it, or a launch frozen before `covered` (the coverage of the current epoch),
/// blocks the line.
fn campaign_reference(
    key: &KeyRead,
    rule: Uuid,
    generation: i64,
    any_destination: bool,
    covered: i64,
) -> Option<Option<LineReference>> {
    let (campaigns, proofs) = match key {
        KeyRead::Current(campaigns, proofs) => (campaigns, proofs),
        KeyRead::Late => return Some(Some(LineReference::Pending)),
        KeyRead::Paused => return Some(Some(LineReference::Blocked)),
    };
    let Some(campaign) = campaigns.get(&rule) else {
        return Some(None);
    };
    if campaign.generation != generation {
        return Some(Some(LineReference::Pending));
    }
    if let Some(launch) = campaign.live() {
        let proven = proofs
            .get(&launch.id)
            .filter(|proof| {
                proof.reference == launch.reference && proof.at == launch.at && proof.at >= covered
            })
            .map_or(LineReference::Blocked, |proof| LineReference::Frozen {
                launch_id: launch.id,
                unit_amount: proof.reference,
            });
        return Some(Some(proven));
    }
    match campaign.reason {
        Some(OfferBlock::NotPayable) if any_destination => None,
        Some(OfferBlock::Destination) | None => Some(None),
        Some(_) => Some(Some(LineReference::Blocked)),
    }
}

/// Without a delivery country, a reference only counts when every possible destination agrees.
fn common_reference(states: &[Option<LineReference>]) -> Option<LineReference> {
    let first = states.first().copied().flatten();
    let same = |state: &Option<LineReference>| match (state, &first) {
        (
            Some(LineReference::Frozen { unit_amount: a, .. }),
            Some(LineReference::Frozen { unit_amount: b, .. }),
        ) => a == b,
        (a, b) => a == b,
    };
    if states.iter().all(same) {
        first
    } else if states.contains(&Some(LineReference::Pending)) {
        Some(LineReference::Pending)
    } else {
        Some(LineReference::PendingDestination)
    }
}

/// Minimum of the last 30 days of each product in each market of `targets`, for a campaign launched
/// now. The simulation and the preview of a publication read the same (review P14I-062).
struct Proofs<'m> {
    markets: BTreeMap<Uuid, &'m Market>,
    recorded: BTreeMap<Uuid, Vec<Recorded>>,
    /// Products whose history is not brought up to now: it cannot tell the minimum (review
    /// P14I-007).
    late: BTreeSet<Uuid>,
    timezone: String,
    now: i64,
    trusted_since: Option<i64>,
}

impl<'m> Proofs<'m> {
    async fn read(
        conn: &mut PgConnection,
        channel_id: Uuid,
        pin: &Pin,
        targets: Vec<&'m Market>,
        products: &[Uuid],
    ) -> Result<Self, GelyanError> {
        let timezone: String = sqlx::query_scalar(
            "SELECT le.timezone FROM channels ch JOIN legal_entities le ON le.id = ch.legal_entity_id
             WHERE ch.id = $1",
        )
        .bind(channel_id)
        .fetch_one(&mut *conn)
        .await
        .map_err(db_err)?;
        let history: BTreeSet<Uuid> = targets
            .iter()
            .flat_map(|market| market.history.iter().copied())
            .collect();
        // One instant for the whole read: the clock is volatile and would be asked for every row.
        // The groups of a market mostly share their prices, and a proof needs each only once.
        let rows: Vec<RecordedRow> = sqlx::query_as(
            "SELECT product_id, any_value(id), market_id, cart_offer_us(lower(validity)),
                    cart_offer_us(upper(validity)), unit_amount, witness_kind <> 'uncertain'
             FROM cart_offer_intervals
             WHERE product_id = ANY ($1) AND market_id = ANY ($2)
               AND validity && tstzrange($3::timestamptz - make_interval(days => $4), NULL)
             GROUP BY product_id, market_id, validity, unit_amount, witness_kind <> 'uncertain'",
        )
        .bind(products)
        .bind(history.into_iter().collect::<Vec<_>>())
        .bind(instant(pin.now)?)
        .bind(RECORDED_DAYS)
        .fetch_all(&mut *conn)
        .await
        .map_err(db_err)?;
        let late = stale_products(&mut *conn, channel_id, products).await?;
        Ok(Self {
            markets: targets.into_iter().map(|m| (m.id, m)).collect(),
            recorded: recorded_by_product(rows),
            late: late.into_iter().collect(),
            timezone,
            now: pin.now,
            trusted_since: pin.healthy.then_some(pin.trusted_since),
        })
    }

    /// `None` while the history of the product is late.
    fn of(&self, product: Uuid, market: &Market) -> Result<Option<Proof>, GelyanError> {
        if self.late.contains(&product) {
            return Ok(None);
        }
        let past: Vec<&Recorded> = self
            .recorded
            .get(&product)
            .into_iter()
            .flatten()
            .filter(|r| market.history.contains(&r.market))
            .collect();
        prove(&past, self.now, self.trusted_since, &self.timezone).map(Some)
    }
}

/// Keys (product, market, customer group) whose customers do not all pay one price now, as the last
/// evaluation found it with the delivery and payment methods of the channel.
async fn several_prices(
    conn: &mut PgConnection,
    channel_id: Uuid,
    products: &[Uuid],
) -> Result<BTreeSet<(Uuid, Uuid, Uuid)>, GelyanError> {
    let keys: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(
        "SELECT product_id, market_id, customer_group_id FROM cart_offer_progress
         WHERE channel_id = $1 AND product_id = ANY ($2)
           AND (state ->> 'several_prices')::boolean",
    )
    .bind(channel_id)
    .bind(products)
    .fetch_all(conn)
    .await
    .map_err(db_err)?;
    Ok(keys.into_iter().collect())
}

/// References a campaign launched now would freeze, for a simulation. Nothing is written.
pub(crate) async fn provisional_references(
    conn: &mut PgConnection,
    channel_id: Uuid,
    customer_group_id: Uuid,
    destination: Option<(&str, &str)>,
    products: &[Uuid],
) -> Result<BTreeMap<Uuid, LineReference>, GelyanError> {
    let Some(pin) = Pin::read(&mut *conn, channel_id).await? else {
        return Ok(BTreeMap::new());
    };
    let tokens = destination_tokens(destination);
    let markets = load_markets(&mut *conn, channel_id).await?;
    let targets = markets
        .values()
        .filter(|market| {
            market.members.iter().any(|member| {
                member.group == customer_group_id
                    && member.to.is_none()
                    && tokens
                        .as_ref()
                        .is_none_or(|tokens| tokens.contains(&member.destination))
            })
        })
        .collect();
    let perishable: Vec<Uuid> = sqlx::query_scalar(
        "SELECT p.id FROM products p LEFT JOIN products par ON par.id = p.parent_id
         WHERE p.id = ANY ($1)
           AND (p.rapidly_perishable OR COALESCE(par.rapidly_perishable, FALSE))",
    )
    .bind(products)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let proofs = Proofs::read(&mut *conn, channel_id, &pin, targets, products).await?;
    let several = several_prices(&mut *conn, channel_id, products).await?;
    let mut references = BTreeMap::new();
    for product in products.iter().filter(|p| !perishable.contains(p)) {
        let mut states = Vec::with_capacity(proofs.markets.len());
        for market in proofs.markets.values() {
            let key = (*product, market.id, customer_group_id);
            let proof = proofs.of(*product, market)?;
            states.push(Some(match proof {
                // No launch starts while the address decides the price (review P14I-083).
                Some(_) if several.contains(&key) => LineReference::Blocked,
                Some(Proof::Found { reference, .. }) => LineReference::Frozen {
                    launch_id: Uuid::nil(),
                    unit_amount: reference,
                },
                Some(Proof::Missing { .. }) => LineReference::Blocked,
                None => LineReference::Pending,
            }));
        }
        let reference = if proofs.late.contains(product) {
            LineReference::Pending
        } else {
            common_reference(&states).unwrap_or(LineReference::Blocked)
        };
        references.insert(*product, reference);
    }
    Ok(references)
}

/// A product an announced draft would leave out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExcludedProduct {
    pub product_id: Uuid,
    pub sku: String,
    /// `perishable` (sold at its current price only), `unavailable` (no cart can order it now) or
    /// `coverage` (fewer than 30 days of history).
    pub reason: String,
}

/// A product an announced draft reaches, but whose reference price nothing proves now for some of
/// its customers: they pay the current price until it is (review P14I-062).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnverifiedProduct {
    pub product_id: Uuid,
    pub sku: String,
    /// Other customer groups or destinations do have a verified reference.
    pub partial: bool,
    /// First instant at which one of the missing references can be verified, when it is known.
    pub next_check_at: Option<OffsetDateTime>,
}

/// Products an announced draft would reach.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DraftScope {
    pub affected_count: i64,
    /// Among them, those with a verified reference price for every customer the draft reaches.
    /// `None` for a draft that does not start now: its references are verified at its launch.
    pub verified_count: Option<i64>,
    /// First products without one, by SKU.
    pub unverified: Vec<UnverifiedProduct>,
    pub excluded_count: i64,
    /// First excluded products, by SKU.
    pub excluded: Vec<ExcludedProduct>,
}

/// Whom a draft reaches, and when.
pub(crate) struct DraftAudience<'a> {
    pub groups: &'a [Uuid],
    /// Empty for every country.
    pub countries: &'a [String],
    pub is_active: bool,
    pub from: OffsetDateTime,
    pub to: Option<OffsetDateTime>,
    /// The saved campaign and its generation, when the draft keeps its frozen references.
    pub running: Option<(Uuid, i64)>,
}

impl DraftAudience<'_> {
    /// Groups of `market` the draft reaches.
    fn groups_in(&self, market: &Market) -> BTreeSet<Uuid> {
        market
            .members
            .iter()
            .filter(|member| {
                let country = member.destination.trim_end_matches('!');
                member.to.is_none()
                    && self.groups.contains(&member.group)
                    && (self.countries.is_empty()
                        || self
                            .countries
                            .iter()
                            .any(|c| c.eq_ignore_ascii_case(country)))
            })
            .map(|member| member.group)
            .collect()
    }
}

const MAX_EXCLUDED_SHOWN: usize = 20;

/// Products covered by the filters of a draft, read from the recorded catalogue, and those whose
/// reference price a launch now would freeze.
pub(crate) async fn draft_scope(
    conn: &mut PgConnection,
    channel_id: Uuid,
    conditions: &Value,
    audience: &DraftAudience<'_>,
) -> Result<DraftScope, GelyanError> {
    let Some(pin) = Pin::read(&mut *conn, channel_id).await? else {
        return Ok(DraftScope::default());
    };
    let now = instant(pin.now)?;
    // The bound the launch itself uses: a number of local days in the time zone of the seller,
    // whatever the zone of the session (review P14I-070).
    let timezone: String = sqlx::query_scalar(
        "SELECT le.timezone FROM channels ch JOIN legal_entities le ON le.id = ch.legal_entity_id
         WHERE ch.id = $1",
    )
    .bind(channel_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(db_err)?;
    let window = instant(window_start(pin.now, &timezone)?)?;
    let markets = load_markets(&mut *conn, channel_id).await?;
    let targets: Vec<(&Market, BTreeSet<Uuid>)> = markets
        .values()
        .map(|market| (market, audience.groups_in(market)))
        .filter(|(_, groups)| !groups.is_empty())
        .collect();
    let history: BTreeSet<Uuid> = targets
        .iter()
        .flat_map(|(market, _)| market.history.iter().copied())
        .collect();
    let rows: Vec<(Uuid, String, bool, bool, bool)> = sqlx::query_as(
        "SELECT f.entity_key::uuid, f.payload ->> 'sku', (f.payload ->> 'perishable')::boolean,
                f.payload ->> 'stock' = 'available',
                EXISTS (SELECT 1 FROM cart_offer_intervals i
                        WHERE i.product_id = f.entity_key::uuid AND i.market_id = ANY ($3)
                          AND lower(i.validity) <= $4)
         FROM cart_offer_facts f
         WHERE f.channel_id = $1 AND f.kind = 'product' AND f.to_revision IS NULL
           AND f.payload -> 'stores' <> '[]'::jsonb AND f.payload -> 'prices' <> '[]'::jsonb
           AND cart_offer_rule_covers($2, f.payload)
         ORDER BY 2, 1",
    )
    .bind(channel_id)
    .bind(conditions)
    .bind(history.into_iter().collect::<Vec<_>>())
    .bind(window)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let mut scope = DraftScope::default();
    let mut reached = Vec::new();
    for (product_id, sku, perishable, available, recorded) in rows {
        // A product nobody can order has no public price to freeze: it waits for its stock, whatever
        // its history (P14I-003), and its history is not what it lacks.
        let reason = match (perishable, available, recorded) {
            (true, _, _) => "perishable",
            (false, false, _) => "unavailable",
            (false, true, false) => "coverage",
            (false, true, true) => {
                scope.affected_count += 1;
                reached.push((product_id, sku));
                continue;
            }
        };
        scope.excluded_count += 1;
        if scope.excluded.len() < MAX_EXCLUDED_SHOWN {
            scope.excluded.push(ExcludedProduct {
                product_id,
                sku,
                reason: reason.to_owned(),
            });
        }
    }
    if audience.is_active && audience.from <= now && audience.to.is_none_or(|to| to > now) {
        verify_scope(
            conn, channel_id, &pin, &targets, audience, reached, &mut scope,
        )
        .await?;
    }
    Ok(scope)
}

/// Tell apart the `reached` products whose reference is proven now for the whole audience.
async fn verify_scope(
    conn: &mut PgConnection,
    channel_id: Uuid,
    pin: &Pin,
    targets: &[(&Market, BTreeSet<Uuid>)],
    audience: &DraftAudience<'_>,
    reached: Vec<(Uuid, String)>,
    scope: &mut DraftScope,
) -> Result<(), GelyanError> {
    let products: Vec<Uuid> = reached.iter().map(|(product, _)| *product).collect();
    let proofs = Proofs::read(
        &mut *conn,
        channel_id,
        pin,
        targets.iter().map(|(market, _)| *market).collect(),
        &products,
    )
    .await?;
    // A campaign that keeps its terms keeps the references it froze.
    let frozen: BTreeSet<(Uuid, Uuid, Uuid)> = match audience.running {
        Some((rule, generation)) => sqlx::query_as(
            "SELECT product_id, market_id, customer_group_id FROM cart_offer_progress
             WHERE channel_id = $1 AND product_id = ANY ($2)
               AND jsonb_typeof(state -> 'rules' -> $3 -> 'launch') = 'object'
               AND (state -> 'rules' -> $3 ->> 'generation')::bigint = $4",
        )
        .bind(channel_id)
        .bind(&products)
        .bind(rule.to_string())
        .bind(generation)
        .fetch_all(&mut *conn)
        .await
        .map_err(db_err)?
        .into_iter()
        .collect(),
        None => BTreeSet::new(),
    };
    let several = several_prices(&mut *conn, channel_id, &products).await?;
    let mut verified = 0;
    for (product_id, sku) in reached {
        let mut found = false;
        let mut missing = false;
        let mut next: Option<i64> = None;
        for (market, groups) in targets {
            let kept = |group: &Uuid| frozen.contains(&(product_id, market.id, *group));
            let proof = proofs.of(product_id, market)?;
            let split = |group: &Uuid| several.contains(&(product_id, market.id, *group));
            match proof {
                // The minimum is known, but no launch starts from it while the address decides the
                // price (review P14I-083).
                Some(Proof::Found { .. }) => {
                    let waits = |group: &Uuid| split(group) && !kept(group);
                    missing |= groups.iter().any(waits);
                    found |= !groups.iter().all(waits);
                }
                Some(Proof::Missing { retry, .. }) => {
                    found |= groups.iter().any(kept);
                    if !groups.iter().all(kept) {
                        missing = true;
                        next = [next, retry].into_iter().flatten().min();
                    }
                }
                None => missing = true,
            }
        }
        if !missing {
            verified += 1;
        } else if scope.unverified.len() < MAX_EXCLUDED_SHOWN {
            scope.unverified.push(UnverifiedProduct {
                product_id,
                sku,
                partial: found,
                next_check_at: next.map(instant).transpose()?,
            });
        }
    }
    scope.verified_count = Some(verified);
    Ok(())
}

/// Evidence of one rule on one product, for one group and one set of destinations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleReference {
    pub product_id: Uuid,
    pub sku: String,
    pub product_name: String,
    pub customer_group_name: String,
    /// Country codes. `CC!` stands for the part of a country under other VAT rules.
    pub destinations: Vec<String>,
    pub status: PublicationStatus,
    pub reason: Option<OfferBlock>,
    pub launched_at: Option<OffsetDateTime>,
    pub window_start: Option<OffsetDateTime>,
    pub reference: Option<Money>,
    pub reference_display: Option<String>,
    pub offered: Option<Money>,
    pub offered_display: Option<String>,
    /// Where the lowest price came from: `catalogue`, `automatic` or `code`.
    pub source_kind: Option<String>,
    pub next_check_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaginatedRuleReferences {
    pub items: Vec<RuleReference>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

#[derive(sqlx::FromRow)]
struct ReferenceRow {
    product_id: Uuid,
    sku: Option<String>,
    product_name: Option<String>,
    group_name: Option<String>,
    destinations: Vec<String>,
    current: bool,
    suspended: bool,
    reason: Option<String>,
    diverged: bool,
    waiting: bool,
    launched_at: Option<OffsetDateTime>,
    window_start: Option<OffsetDateTime>,
    reference_amount: Option<Decimal>,
    offered_amount: Option<Decimal>,
    source_kind: Option<String>,
    next_check_at: Option<OffsetDateTime>,
    currency_code: String,
    minor_units: i16,
    total: i64,
}

/// Evidence of a rule, current offers first, then its past launches. It outlives the rule.
pub async fn list_rule_references(
    pool: &PgPool,
    rule_id: Uuid,
    query: Option<&str>,
    page: i64,
    per_page: i64,
) -> Result<PaginatedRuleReferences, GelyanError> {
    let page = page.max(1);
    let per_page = per_page.clamp(1, 100);
    let offset = (page - 1)
        .checked_mul(per_page)
        .ok_or_else(|| GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "page is out of range".to_owned(),
            fields: BTreeMap::from([("page".to_owned(), vec!["is out of range".to_owned()])]),
        })?;
    let known: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sales_rules WHERE id = $1)
             OR EXISTS (SELECT 1 FROM cart_offer_launches WHERE rule_id = $1)",
    )
    .bind(rule_id)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    if !known {
        return Err(GelyanError::NotFound {
            resource: format!("sales_rule {rule_id}"),
        });
    }
    let pattern = query
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(|q| format!("%{}%", crate::orders::escape_ilike_pattern(q)));
    let rows: Vec<ReferenceRow> = sqlx::query_as(
        "WITH keys AS (
             -- Each key is read with the freshness the cart applies to it (review P14I-044): a
             -- passed boundary, a change it has not applied yet or a partition being redrawn
             -- leave it waiting; a divergence or a blocked channel leave it blocked.
             SELECT p.market_id, p.product_id, p.customer_group_id, p.state -> 'rules' -> $2 AS c,
                    p.blocked OR ch.health = 'blocked' AS diverged,
                    COALESCE(p.next_boundary <= cart_offer_clock(), FALSE)
                    OR ch.partition_revision < ch.partition_dirty_revision
                    OR EXISTS (SELECT 1 FROM cart_offer_change_scopes s
                               WHERE s.channel_id = p.channel_id
                                 AND s.revision > COALESCE(p.applied_revision, ch.swept_revision)
                                 AND (s.product_id = ANY (p.witness_ids || ARRAY[p.product_id, $6])
                                      OR $7 = ANY (p.witness_ids))) AS waiting
             FROM sales_rules r JOIN cart_offer_progress p ON p.channel_id = r.channel_id
             JOIN cart_offer_channels ch ON ch.channel_id = r.channel_id
             WHERE r.id = $1 AND r.is_active AND p.state -> 'rules' ? $2
               AND (p.state -> 'rules' -> $2 ->> 'generation')::bigint = r.offer_generation
               AND NOT COALESCE((p.state ->> 'done')::boolean, FALSE)),
         current AS (
             SELECT market_id, product_id, customer_group_id, (c -> 'launch' ->> 'id')::uuid AS launch_id,
                    COALESCE((c ->> 'suspended')::boolean, FALSE) AS suspended, c ->> 'reason' AS reason,
                    (c ->> 'offered')::numeric AS offered,
                    to_timestamp((c ->> 'retry')::numeric / 1000000) AS next_check_at,
                    diverged, waiting
             FROM keys WHERE jsonb_typeof(c -> 'launch') = 'object' OR c ->> 'reason' IS NOT NULL),
         lines AS (
             SELECT c.*, TRUE AS current FROM current c
             UNION ALL
             SELECT l.market_id, l.product_id, l.customer_group_id, l.id, FALSE, NULL,
                    NULL, NULL, FALSE, FALSE, FALSE
             FROM cart_offer_launches l
             WHERE l.rule_id = $1
               AND NOT EXISTS (SELECT 1 FROM current c WHERE c.launch_id = l.id)
               AND NOT EXISTS (SELECT 1 FROM cart_offer_launches n WHERE n.inherited_from = l.id)),
         listed AS (
         SELECT x.product_id, COALESCE(pr.sku, f.payload ->> 'sku') AS sku,
                (SELECT pt.name FROM product_translations pt JOIN stores s ON s.id = pt.store_id
                 WHERE pt.product_id IN (pr.id, pr.parent_id) AND s.channel_id = m.channel_id
                 ORDER BY pt.product_id = pr.id DESC, s.is_default DESC LIMIT 1) AS product_name,
                g.name AS group_name, m.destinations, x.current, x.suspended, x.reason,
                x.diverged, x.waiting,
                l.launched_at, l.window_start, l.reference_amount,
                COALESCE(x.offered, (SELECT min(i.unit_amount) FROM cart_offer_interval_launches il
                                     JOIN cart_offer_intervals i ON i.id = il.interval_id
                                     WHERE il.launch_id = l.id)) AS offered_amount,
                src.path_kind AS source_kind, x.next_check_at,
                btrim(m.currency_code) AS currency_code, cur.minor_units,
                m.zone_key, l.id AS launch_key
         FROM lines x
         JOIN cart_offer_markets m ON m.id = x.market_id
         JOIN currencies cur ON cur.code = m.currency_code
         LEFT JOIN cart_offer_launches l ON l.id = x.launch_id
         LEFT JOIN cart_offer_intervals src ON src.id = l.source_interval
         LEFT JOIN products pr ON pr.id = x.product_id
         LEFT JOIN customer_groups g ON g.id = x.customer_group_id
         LEFT JOIN LATERAL (
             SELECT payload FROM cart_offer_facts
             WHERE channel_id = m.channel_id AND kind = 'product' AND entity_key = x.product_id::text
             ORDER BY from_revision DESC LIMIT 1) f ON TRUE)
         SELECT *, count(*) OVER () AS total FROM listed
         WHERE $3::text IS NULL OR sku ILIKE $3 ESCAPE '\\' OR product_name ILIKE $3 ESCAPE '\\'
         ORDER BY listed.current DESC, launched_at DESC NULLS LAST, sku, group_name, zone_key, launch_key
         LIMIT $4 OFFSET $5",
    )
    .bind(rule_id)
    .bind(rule_id.to_string())
    .bind(pattern)
    .bind(per_page)
    .bind(offset)
    .bind(Uuid::nil())
    .bind(ANY_PRODUCT)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let total = rows.first().map_or(0, |row| row.total);
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let currency: CurrencyCode = crate::invoicing::parse_currency(&row.currency_code)?;
        let units = u32::try_from(row.minor_units).unwrap_or(2);
        let money = |amount: Option<Decimal>| {
            let money = amount.map(|amount| Money::rounded(amount, currency, units));
            let display = money
                .as_ref()
                .map(|m| m.display_for_locale_with_minor_units("fr-FR", units));
            (money, display)
        };
        let (reference, reference_display) = money(row.reference_amount);
        // A current price of a key that waits or diverges is not offered: the launch stays as
        // evidence, the price comes back once the key is up to date (review P14I-044).
        let unsettled = row.current && (row.waiting || row.diverged);
        let (offered, offered_display) = if unsettled {
            (None, None)
        } else {
            money(row.offered_amount)
        };
        let reason = row.reason.as_deref().map(parse_block).transpose()?;
        let status = match (row.current, row.launched_at, row.suspended, reason) {
            (false, _, _, _) => PublicationStatus::Ended,
            _ if row.diverged => PublicationStatus::Blocked,
            _ if row.waiting => PublicationStatus::Warming,
            (true, Some(_), false, _) => PublicationStatus::Ready,
            (true, _, _, Some(OfferBlock::Quota)) => PublicationStatus::Exhausted,
            (true, _, _, Some(OfferBlock::Coverage)) => PublicationStatus::Warming,
            _ => PublicationStatus::Blocked,
        };
        let sku = row.sku.unwrap_or_default();
        items.push(RuleReference {
            product_id: row.product_id,
            product_name: row.product_name.unwrap_or_else(|| sku.clone()),
            sku,
            customer_group_name: row.group_name.unwrap_or_default(),
            destinations: row.destinations,
            status,
            reason,
            launched_at: row.launched_at,
            window_start: row.window_start,
            reference,
            reference_display,
            offered,
            offered_display,
            source_kind: row.source_kind,
            next_check_at: row.next_check_at,
        });
    }
    Ok(PaginatedRuleReferences {
        items,
        total,
        page,
        per_page,
    })
}

/// Cart prices the public could get on a product, for a comparison shown in the catalogue
/// (decision 5: one public history in both directions).
#[derive(Debug, Clone, Default)]
pub(crate) struct CartPrices {
    pub intervals: Vec<PriceInterval>,
    /// The history is late or broken: no comparison can be shown.
    pub unverified: bool,
}

#[derive(sqlx::FromRow)]
struct CartPriceRow {
    product_id: Uuid,
    starts_at: OffsetDateTime,
    ends_at: Option<OffsetDateTime>,
    amount: Decimal,
}

/// Prices given by announced reductions to the open audience of the default country of the
/// channel. Empty while the channel never announced any.
///
/// Only the cart prices that can reach the comparison at `at` are read (review P14I-022): those
/// still valid 31 days (30 calendar days in any time zone) before the start of the run of
/// back-to-back catalogue promotions covering `at`. That run starts no later than the chain the
/// evaluation walks, a chain of any length included; a product with no promotion at `at` shows no
/// comparison and needs none.
pub(crate) async fn catalogue_cart_prices(
    conn: &mut PgConnection,
    channel_id: Uuid,
    currency_code: &str,
    products: &[Uuid],
    at: OffsetDateTime,
) -> Result<BTreeMap<Uuid, CartPrices>, GelyanError> {
    let mut prices: BTreeMap<Uuid, CartPrices> = BTreeMap::new();
    if products.is_empty() {
        return Ok(prices);
    }
    // After a restart the older cart prices are not trusted until the new epoch covers 30 days.
    let blocked: Option<bool> = sqlx::query_scalar(
        "SELECT health = 'blocked' OR (health = 'warming' AND announced_since < trusted_since)
         FROM cart_offer_channels
         WHERE channel_id = $1 AND announced_since IS NOT NULL",
    )
    .bind(channel_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?;
    let Some(blocked) = blocked else {
        return Ok(prices);
    };
    let unverified = if blocked {
        products.to_vec()
    } else {
        stale_products(&mut *conn, channel_id, products).await?
    };
    for product in unverified {
        prices.entry(product).or_default().unverified = true;
    }
    let rows: Vec<CartPriceRow> = sqlx::query_as(
        "WITH runs AS (
             SELECT product_id, range_agg(valid_period) AS periods FROM product_promotions
             WHERE product_id = ANY ($2) AND channel_id = $1 AND currency_code = $3
               AND customer_group_id IS NULL
             GROUP BY product_id),
         since AS (
             SELECT runs.product_id,
                    COALESCE(lower(run) - interval '31 days', '-infinity') AS since
             FROM runs CROSS JOIN LATERAL unnest(runs.periods) AS run
             WHERE run @> $4::timestamptz)
         SELECT DISTINCT i.product_id, lower(i.validity) AS starts_at, upper(i.validity) AS ends_at,
                i.unit_amount AS amount
         FROM cart_offer_markets m
         JOIN channels ch ON ch.id = m.channel_id AND ch.default_country = ANY (m.destinations)
         JOIN cart_offer_intervals i ON i.market_id = ANY (m.history_market_ids)
              AND i.product_id = ANY ($2) AND i.path_kind <> 'catalogue'
         JOIN since s ON s.product_id = i.product_id
         WHERE m.channel_id = $1 AND m.currency_code = $3 AND m.audience = 'open'
           AND m.closed_revision IS NULL
           AND (upper(i.validity) IS NULL OR upper(i.validity) > s.since)",
    )
    .bind(channel_id)
    .bind(products)
    .bind(currency_code)
    .bind(at)
    .fetch_all(conn)
    .await
    .map_err(db_err)?;
    for row in rows {
        prices
            .entry(row.product_id)
            .or_default()
            .intervals
            .push(PriceInterval {
                start: row.starts_at,
                end: row.ends_at,
                amount: row.amount,
            });
    }
    Ok(prices)
}
