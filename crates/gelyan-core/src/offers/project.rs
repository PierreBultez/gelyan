//! Projection of the price history: keeps markets, public prices and launches up to date.
//!
//! The durable change stream is authoritative. Work is computed outside any lock from immutable
//! facts and published by compare-and-swap, so a late or concurrent projector can only repeat or
//! skip a step, never rewrite one.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gelyan_ext::{GelyanRegistry, PaymentProvider, ShippingCarrier};
use gelyan_types::GelyanError;
use rust_decimal::Decimal;
use serde_json::Value;
use sqlx::{Connection, PgConnection, PgPool};
use time::OffsetDateTime;
use tokio::sync::Mutex;
use uuid::Uuid;

use super::evaluate::{
    ANY_PRODUCT, Checkpoint, Environment, KeyState, Memo, Output, PastLaunch, Published, Recorded,
    RecordedRow, evaluate_product, recorded_by_product,
};
use super::facts::{History, internal};
use super::partition::{Market, load_markets, plan};
use super::{db_err, share_channel};

/// Most keys (SKU, market and group) published by one guarded transaction (decision 26): about
/// 20 ms of guard hold on the reference hardware, under the 50 ms budget of A26.
const MAX_KEYS_PER_BATCH: usize = 100;
/// Guard hold a batch aims at. Above it the next batches shrink, well below it they grow back to
/// [`MAX_KEYS_PER_BATCH`], so a loaded database keeps under the 50 ms of A26 (review P14I-037).
const TARGET_GUARD_HOLD: Duration = Duration::from_millis(20);
/// Longest guard hold A26 accepts at p95.
pub const GUARD_HOLD_BUDGET: Duration = Duration::from_millis(50);

/// Products per batch for a budget of keys: never fewer than one product, whose keys are
/// published together.
fn products_per_batch(key_budget: usize, keys_per_product: usize) -> usize {
    (key_budget / keys_per_product.max(1)).max(1)
}

/// Next key budget after a batch held the guard for `hold`.
fn next_key_budget(budget: usize, hold: Duration, keys_per_product: usize) -> usize {
    if hold > TARGET_GUARD_HOLD {
        (budget / 2).max(keys_per_product.clamp(1, MAX_KEYS_PER_BATCH))
    } else if hold < TARGET_GUARD_HOLD / 4 {
        (budget * 2).min(MAX_KEYS_PER_BATCH)
    } else {
        budget
    }
}

/// Family of each market: the markets linked through their history or their predecessors, by
/// the smallest id among them.
fn market_families(markets: &BTreeMap<Uuid, Market>) -> BTreeMap<Uuid, Uuid> {
    let mut root: BTreeMap<Uuid, Uuid> = BTreeMap::new();
    fn find(root: &mut BTreeMap<Uuid, Uuid>, market: Uuid) -> Uuid {
        let mut current = market;
        while let Some(&parent) = root.get(&current) {
            if parent == current {
                break;
            }
            current = parent;
        }
        root.insert(market, current);
        current
    }
    for market in markets.values() {
        root.entry(market.id).or_insert(market.id);
        for other in market.history.iter().chain(&market.predecessors) {
            root.entry(*other).or_insert(*other);
            let (a, b) = (find(&mut root, market.id), find(&mut root, *other));
            let (low, high) = if a < b { (a, b) } else { (b, a) };
            root.insert(high, low);
        }
    }
    let ids: Vec<Uuid> = root.keys().copied().collect();
    ids.into_iter()
        .map(|market| (market, find(&mut root, market)))
        .collect()
}

/// Keys of one product: one per market and group it may be sold to.
async fn keys_per_product(
    conn: &mut PgConnection,
    channel_id: Uuid,
    revision: i64,
) -> Result<usize, GelyanError> {
    let keys: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT (mm.market_id, mm.customer_group_id))
         FROM cart_offer_market_members mm
         JOIN cart_offer_markets m ON m.id = mm.market_id AND m.channel_id = mm.channel_id
         WHERE m.channel_id = $1 AND (m.closed_revision IS NULL OR m.closed_revision > $2)",
    )
    .bind(channel_id)
    .bind(revision)
    .fetch_one(conn)
    .await
    .map_err(db_err)?;
    Ok(usize::try_from(keys.max(1)).unwrap_or(1))
}
/// Products tried as the paid companion of a free line.
const MAX_COMPANIONS: i64 = 20;
/// Days of intervals read before an edge: the window, and the gap that may precede it.
pub(super) const RECORDED_DAYS: i32 = 62;
const DAY_US: i64 = 86_400_000_000;

/// Delivery and payment modules the history is evaluated with.
#[derive(Clone)]
pub struct OfferEngine {
    carriers: Vec<Arc<dyn ShippingCarrier>>,
    payments: Vec<Arc<dyn PaymentProvider>>,
    /// Shared by the clones of one engine: the projector and the storefront of a process.
    defaults: Arc<StartupDefaults>,
}

/// Whether the startup defaults of this process are part of the price history. Nothing is
/// published before (review P14I-055): an evaluation reads the recorded values, which would be
/// those of an earlier process.
#[derive(Default)]
struct StartupDefaults {
    recorded: AtomicBool,
    /// Clock of the history at the first attempt that could not record them, whoever made it.
    uncertain_since: Mutex<Option<OffsetDateTime>>,
}

impl std::fmt::Debug for OfferEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OfferEngine")
            .field("carriers", &self.carriers.len())
            .field("payments", &self.payments.len())
            .finish()
    }
}

/// Evaluated keys of one batch, not yet published.
#[derive(Debug, Clone)]
pub struct PreparedOutput {
    channel_id: Uuid,
    wanted: usize,
    output: serde_json::Value,
}

impl PreparedOutput {
    /// The evaluated output exactly as `cart_offer_publish_keys` receives it, for audits and
    /// contract tests of the publication checks.
    pub fn output(&self) -> &serde_json::Value {
        &self.output
    }

    /// Second half of a pass, under the channel guard. Returns the published and the skipped keys:
    /// a key another projector moved first is skipped, never written twice.
    pub async fn publish(&self, conn: &mut PgConnection) -> Result<(usize, usize), GelyanError> {
        let outcome = self.publish_timed(conn).await?;
        Ok((outcome.published, outcome.skipped))
    }

    /// [`Self::publish`], with the wait for the channel guard and the time it was held.
    pub async fn publish_timed(
        &self,
        conn: &mut PgConnection,
    ) -> Result<PublishOutcome, GelyanError> {
        let mut tx = conn.begin().await.map_err(db_err)?;
        let waiting = Instant::now();
        sqlx::query("SELECT cart_offer_take_guard(ARRAY[$1]::uuid[])")
            .bind(self.channel_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        let guard_wait = waiting.elapsed();
        let held = Instant::now();
        let accepted: Vec<String> = sqlx::query_scalar("SELECT cart_offer_publish_keys($1, $2)")
            .bind(self.channel_id)
            .bind(&self.output)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        Ok(PublishOutcome {
            published: accepted.len(),
            skipped: self.wanted - accepted.len(),
            guard_wait,
            guard_hold: held.elapsed(),
        })
    }
}

/// What one guarded publication did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublishOutcome {
    pub published: usize,
    /// Keys another projector moved first.
    pub skipped: usize,
    pub guard_wait: Duration,
    /// From taking the channel guard to the commit.
    pub guard_hold: Duration,
}

/// What one pass over a channel did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProjectionReport {
    pub products: usize,
    pub published_keys: usize,
    /// Keys another projector moved first.
    pub stale_keys: usize,
    pub batches: usize,
    /// Longest batch, from reading its inputs to publishing it.
    pub slowest_batch: Duration,
    /// Total wait for the channel guard, held by carts, orders and Admin edits.
    pub guard_wait: Duration,
    /// Longest time the projector held the channel guard, from taking it to the commit: what a
    /// cart, a checkout or an Admin edit can wait for it.
    pub longest_guard_hold: Duration,
    /// Publications that held the guard longer than [`GUARD_HOLD_BUDGET`]: within budget at p95
    /// while at most 5 % of `batches`.
    pub holds_over_budget: usize,
    /// Most keys one guarded publication held: at most [`MAX_KEYS_PER_BATCH`] unless one market
    /// family alone has more (review P14I-023).
    pub largest_batch_keys: usize,
    /// Publications above [`MAX_KEYS_PER_BATCH`] keys. A market family of one product (its
    /// markets and the markets of their history, for every customer group) is always published
    /// in one transaction, whatever its size: a launch reads the intervals of every group of its
    /// comparison market, so publishing part of the family would let a reference rest on
    /// intervals not yet at the same revision (decision 26). The bound applies to how families
    /// are packed; a family above it is published alone, counted here and logged as a warning,
    /// so a catalogue with that many customer groups is seen (review P14I-023).
    pub oversized_batches: usize,
    /// The pass stopped at its deadline with products left; the next one resumes there.
    pub yielded: bool,
    /// The channel was entirely up to date at the end.
    pub complete: bool,
}

/// Health of the price history of a channel, for monitoring.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ProjectionLag {
    pub channel_id: Uuid,
    pub health: String,
    pub pending_revisions: i64,
    pub oldest_pending_seconds: i64,
    pub overdue_boundaries: i64,
    pub blocked_keys: i64,
}

/// State of the channel pinned under its guard.
#[derive(Debug, Clone, Copy)]
pub(super) struct Pin {
    pub head: i64,
    pub now: i64,
    pub trusted_since: i64,
    pub healthy: bool,
    pub swept: i64,
}

impl Pin {
    /// Read the head and the clock while no writer can commit. Any later change is stamped after
    /// `now`, so nothing can appear in the period an evaluation seals.
    pub async fn take(
        conn: &mut PgConnection,
        channel_id: Uuid,
    ) -> Result<Option<Self>, GelyanError> {
        let mut tx = conn.begin().await.map_err(db_err)?;
        share_channel(&mut tx, channel_id).await?;
        let pin = Self::read(&mut tx, channel_id).await?;
        tx.commit().await.map_err(db_err)?;
        Ok(pin)
    }

    /// Same as [`Self::take`], for a transaction that already holds the guard.
    pub async fn read(
        conn: &mut PgConnection,
        channel_id: Uuid,
    ) -> Result<Option<Self>, GelyanError> {
        let row: Option<(i64, i64, i64, String, i64)> = sqlx::query_as(
            "SELECT head_revision,
                    GREATEST(cart_offer_us(last_effective_at), cart_offer_us(cart_offer_clock()) - 1),
                    cart_offer_us(trusted_since), health, swept_revision
             FROM cart_offer_channels WHERE channel_id = $1",
        )
        .bind(channel_id)
        .fetch_optional(conn)
        .await
        .map_err(db_err)?;
        Ok(row.map(|(head, now, trusted_since, health, swept)| Self {
            head,
            now,
            trusted_since,
            healthy: health != "blocked",
            swept,
        }))
    }
}

/// Everything read for one batch of products.
pub(super) struct Batch {
    history: History,
    markets: BTreeMap<Uuid, Market>,
    companions: Vec<Uuid>,
    /// Every candidate was read.
    exhausted: bool,
    published: Published,
    checkpoints: BTreeMap<Uuid, Vec<Checkpoint>>,
    recorded: BTreeMap<Uuid, Vec<Recorded>>,
}

/// Add the published keys of `products` to `into`.
async fn read_checkpoints(
    conn: &mut PgConnection,
    channel_id: Uuid,
    products: &[Uuid],
    into: &mut BTreeMap<Uuid, Vec<Checkpoint>>,
) -> Result<(), GelyanError> {
    if products.is_empty() {
        return Ok(());
    }
    // `(product, market, group, applied revision, evaluated through, state, witnesses, next)`.
    type ProgressRow = (Uuid, Uuid, Uuid, i64, i64, Value, Vec<Uuid>, Option<i64>);
    let rows: Vec<ProgressRow> = sqlx::query_as(
        "SELECT product_id, market_id, customer_group_id, applied_revision,
                cart_offer_us(evaluated_through), state, witness_ids,
                cart_offer_us(next_boundary)
         FROM cart_offer_progress WHERE channel_id = $1 AND product_id = ANY ($2)",
    )
    .bind(channel_id)
    .bind(products)
    .fetch_all(conn)
    .await
    .map_err(db_err)?;
    for (product, market, group, applied, through, state, witnesses, next_boundary) in rows {
        let state: KeyState = serde_json::from_value(state)
            .map_err(|err| internal(format!("unreadable price history state: {err}")))?;
        into.entry(product).or_default().push(Checkpoint {
            market,
            group,
            applied,
            through,
            state,
            witnesses: witnesses.into_iter().collect(),
            next_boundary,
        });
    }
    Ok(())
}

/// Lower `floor` and `since` to the first revision and instant left to evaluate for `products`.
fn reach_back(
    markets: &BTreeMap<Uuid, Market>,
    products: &[Uuid],
    checkpoints: &BTreeMap<Uuid, Vec<Checkpoint>>,
    floor: &mut i64,
    since: &mut i64,
) {
    let mut known: BTreeSet<(Uuid, Uuid, Uuid)> = BTreeSet::new();
    for product in products {
        for checkpoint in checkpoints.get(product).into_iter().flatten() {
            known.insert((*product, checkpoint.market, checkpoint.group));
            if !checkpoint.state.done {
                *floor = (*floor).min(checkpoint.applied);
                *since = (*since).min(checkpoint.through);
            }
        }
    }
    for market in markets.values() {
        let missing = market.groups().into_iter().any(|group| {
            products
                .iter()
                .any(|product| !known.contains(&(*product, market.id, group)))
        });
        if missing {
            *floor = (*floor).min(market.opened_revision);
            *since = (*since).min(market.from);
        }
    }
}

/// Published launches of the companions, oldest first, for the rules still in force.
async fn read_launches(
    conn: &mut PgConnection,
    companions: &[Uuid],
    markets: &[Uuid],
    rules: impl Iterator<Item = Uuid>,
) -> Result<BTreeMap<Uuid, Vec<PastLaunch>>, GelyanError> {
    // `(product, market, group, rule, generation, id, launched at, reference, seen until)`.
    type LaunchRow = (Uuid, Uuid, Uuid, Uuid, i64, Uuid, i64, Decimal, i64);
    let rows: Vec<LaunchRow> = sqlx::query_as(
        "SELECT l.product_id, l.market_id, l.customer_group_id, l.rule_id, l.generation, l.id,
                cart_offer_us(l.launched_at), l.reference_amount,
                COALESCE(seen.until, cart_offer_us(l.launched_at))
         FROM cart_offer_launches l
         CROSS JOIN LATERAL (
             SELECT CASE WHEN bool_or(upper_inf(i.validity)) THEN 9223372036854775807
                         ELSE max(cart_offer_us(upper(i.validity))) END AS until
             FROM cart_offer_interval_launches il JOIN cart_offer_intervals i ON i.id = il.interval_id
             WHERE il.launch_id = l.id) seen
         WHERE l.product_id = ANY ($1) AND l.market_id = ANY ($2) AND l.rule_id = ANY ($3)
         ORDER BY l.launched_at, l.ordinal",
    )
    .bind(companions)
    .bind(markets)
    .bind(rules.collect::<Vec<_>>())
    .fetch_all(conn)
    .await
    .map_err(db_err)?;
    let mut launches: BTreeMap<Uuid, Vec<PastLaunch>> = BTreeMap::new();
    for (product, market, group, rule, generation, id, at, reference, seen_until) in rows {
        launches.entry(product).or_default().push(PastLaunch {
            market,
            group,
            rule,
            generation,
            id,
            at,
            reference,
            seen_until,
        });
    }
    Ok(launches)
}

impl OfferEngine {
    #[must_use]
    pub fn new(registry: &GelyanRegistry) -> Self {
        Self::from_parts(
            registry.shipping_carriers_vec(),
            registry.payment_providers().cloned().collect(),
        )
    }

    #[must_use]
    pub fn from_parts(
        carriers: Vec<Arc<dyn ShippingCarrier>>,
        payments: Vec<Arc<dyn PaymentProvider>>,
    ) -> Self {
        Self {
            carriers,
            payments,
            defaults: Arc::default(),
        }
    }

    /// Records the startup defaults that carriers and payment methods fall back to under recorded
    /// settings, as the modules declare them (no secret). A restart with other defaults becomes a
    /// change of the price history of every channel, dated now, and an earlier instant keeps the
    /// values recorded then (review P14I-038); an unchanged start writes nothing. Returns the
    /// modules recorded.
    pub async fn record_runtime_defaults(&self, pool: &PgPool) -> Result<i32, GelyanError> {
        self.record_defaults_from(pool, true).await
    }

    async fn record_defaults_from(&self, pool: &PgPool, serving: bool) -> Result<i32, GelyanError> {
        let mut conn = pool.acquire().await.map_err(db_err)?;
        let mut since = self.defaults.uncertain_since.lock().await;
        self.record_defaults(&mut conn, &mut since, serving).await
    }

    /// [`Self::record_runtime_defaults`] for a server that serves nobody yet, tried `attempts`
    /// times: a server that cannot record its own values must not start (review P14I-055).
    pub async fn record_startup_defaults(
        &self,
        pool: &PgPool,
        attempts: u32,
    ) -> Result<i32, GelyanError> {
        let mut delay = Duration::from_millis(100);
        let mut attempt = 1;
        loop {
            match self.record_defaults_from(pool, false).await {
                Err(err) if attempt < attempts => {
                    tracing::warn!(error = %err, attempt, "startup defaults not recorded, retrying");
                    tokio::time::sleep(delay).await;
                    delay *= 2;
                    attempt += 1;
                }
                outcome => return outcome,
            }
        }
    }

    /// Barrier of every publication: the startup defaults are recorded first, or the caller gets
    /// the error and publishes nothing. When an earlier call failed, the shop may have been served
    /// since with values the history does not hold: `cart_offer_record_defaults` then restarts the
    /// coverage of the channels where something changed meanwhile (review P14I-055).
    pub(super) async fn require_defaults(&self, pool: &PgPool) -> Result<(), GelyanError> {
        if self.defaults.recorded.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut conn = pool.acquire().await.map_err(db_err)?;
        self.require_defaults_on(&mut conn).await?;
        Ok(())
    }

    /// [`Self::require_defaults`] on a connection of the caller, outside any transaction: the
    /// defaults must be committed on their own, whatever happens to the output prepared next.
    async fn require_defaults_on(&self, conn: &mut PgConnection) -> Result<(), GelyanError> {
        if self.defaults.recorded.load(Ordering::Acquire) {
            return Ok(());
        }
        if conn.is_in_transaction() {
            return Err(internal(
                "startup defaults must be recorded before the caller opens a transaction",
            ));
        }
        let mut since = self.defaults.uncertain_since.lock().await;
        if self.defaults.recorded.load(Ordering::Acquire) {
            return Ok(());
        }
        self.record_defaults(conn, &mut since, true).await?;
        Ok(())
    }

    /// The only way the defaults are recorded, by an explicit call or by a publication: `since` is
    /// the instant of the first attempt that failed, whichever it was, and is only forgotten once
    /// they are recorded (review P14I-086). A server that is not `serving` yet leaves no such
    /// period behind, but keeps the one an earlier attempt opened.
    async fn record_defaults(
        &self,
        conn: &mut PgConnection,
        since: &mut Option<OffsetDateTime>,
        serving: bool,
    ) -> Result<i32, GelyanError> {
        let mut defaults = serde_json::Map::new();
        let described = self
            .carriers
            .iter()
            .filter_map(|carrier| carrier.recorded_defaults())
            .chain(self.payments.iter().filter_map(|p| p.recorded_defaults()));
        for (module, startup) in described {
            if startup.is_object() {
                defaults.insert(module.to_owned(), startup);
            }
        }
        if defaults.is_empty() {
            self.defaults.recorded.store(true, Ordering::Release);
            return Ok(0);
        }
        let uncertain_since = *since;
        if serving && since.is_none() {
            *since = Some(
                sqlx::query_scalar("SELECT cart_offer_clock()")
                    .fetch_one(&mut *conn)
                    .await
                    .map_err(db_err)?,
            );
        }
        let mut tx = conn.begin().await.map_err(db_err)?;
        let changed: i32 = sqlx::query_scalar("SELECT cart_offer_record_defaults($1, $2)")
            .bind(Value::Object(defaults))
            .bind(uncertain_since)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        *since = None;
        self.defaults.recorded.store(true, Ordering::Release);
        Ok(changed)
    }

    /// Apply the partition revisions not applied yet, in order.
    pub(super) async fn sync_markets(
        &self,
        conn: &mut PgConnection,
        channel_id: Uuid,
    ) -> Result<(), GelyanError> {
        loop {
            let next: Option<(i64, i64)> = sqlx::query_as(
                "SELECT ch.partition_revision, min(c.revision)
                 FROM cart_offer_channels ch
                 JOIN cart_offer_changes c ON c.channel_id = ch.channel_id AND c.touches_partition
                      AND c.revision > ch.partition_revision
                 WHERE ch.channel_id = $1 AND ch.partition_dirty_revision > ch.partition_revision
                 GROUP BY ch.partition_revision",
            )
            .bind(channel_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db_err)?;
            let Some((expected, revision)) = next else {
                return Ok(());
            };
            let history = History::load(conn, channel_id, revision, revision, &[]).await?;
            let markets = load_markets(conn, channel_id).await?;
            let change = plan(&history, &markets, &self.carriers, channel_id, revision)?;
            // FALSE means another projector applied it: the loop reads the new position.
            sqlx::query("SELECT cart_offer_publish_markets($1, $2, $3, $4)")
                .bind(channel_id)
                .bind(expected)
                .bind(revision)
                .bind(serde_json::to_value(&change).map_err(|err| internal(err.to_string()))?)
                .execute(&mut *conn)
                .await
                .map_err(db_err)?;
        }
    }

    pub(super) async fn load_batch(
        &self,
        conn: &mut PgConnection,
        channel_id: Uuid,
        pin: Pin,
        products: &[Uuid],
        companion_limit: i64,
    ) -> Result<Batch, GelyanError> {
        let markets = load_markets(conn, channel_id).await?;
        let mut checkpoints: BTreeMap<Uuid, Vec<Checkpoint>> = BTreeMap::new();
        let mut floor = pin.head;
        let mut since = pin.now;
        read_checkpoints(conn, channel_id, products, &mut checkpoints).await?;
        reach_back(&markets, products, &checkpoints, &mut floor, &mut since);

        // Candidates for the paid companion of a free line, among products a shopper can really
        // buy over the batch's revisions: published in a store, in stock, priced, deliverable.
        // None is read before a line is found free, once its price is rounded (review P14I-058),
        // or was: [`Self::prepare_parts`] then reads the first `limit` in key order, and more while
        // a free line found no companion (P14I-012). What a candidate costs, and whether it has a
        // price, is decided at each instant by the evaluator (review P14I-039).
        let examined: BTreeSet<Uuid> = checkpoints
            .values()
            .flatten()
            .filter(|checkpoint| !checkpoint.state.done)
            .flat_map(|checkpoint| checkpoint.witnesses.iter().copied())
            .collect();
        let companion_limit = if examined.is_empty() {
            companion_limit
        } else {
            companion_limit.max(MAX_COMPANIONS)
        };
        let candidates: Vec<Uuid> = sqlx::query_scalar(
            "SELECT entity_key::uuid FROM (
                 SELECT DISTINCT f.entity_key FROM cart_offer_facts f
                 WHERE f.channel_id = $1 AND f.kind = 'product' AND f.from_revision <= $2
                   AND (f.to_revision IS NULL OR f.to_revision > $3)
                   AND f.payload ->> 'stock' = 'available' AND f.payload -> 'prices' <> '[]'::jsonb
                   AND f.payload -> 'stores' <> '[]'::jsonb
                   AND (f.payload ->> 'type' IN ('virtual', 'downloadable', 'configurable')
                        OR COALESCE((f.payload ->> 'weight')::bigint, 0) > 0)
                 ORDER BY entity_key LIMIT $4) p",
        )
        .bind(channel_id)
        .bind(pin.head)
        .bind(floor)
        .bind(companion_limit)
        .fetch_all(&mut *conn)
        .await
        .map_err(db_err)?;
        let exhausted = i64::try_from(candidates.len()).unwrap_or(i64::MAX) < companion_limit;
        // The ones a free line already relies on are read whatever their rank.
        let companions: BTreeSet<Uuid> = candidates
            .into_iter()
            .chain(examined.into_iter().filter(|id| *id != ANY_PRODUCT))
            .collect();
        let companions: Vec<Uuid> = companions.into_iter().collect();
        let mut published = Published::default();
        read_checkpoints(conn, channel_id, &companions, &mut published.checkpoints).await?;
        reach_back(
            &markets,
            &companions,
            &published.checkpoints,
            &mut floor,
            &mut since,
        );
        let wanted: BTreeSet<Uuid> = products.iter().chain(&companions).copied().collect();
        let wanted: Vec<Uuid> = wanted.into_iter().collect();
        let history = History::load(conn, channel_id, floor, pin.head, &wanted).await?;

        let ids: Vec<Uuid> = markets.keys().copied().collect();
        let rows: Vec<RecordedRow> = sqlx::query_as(
            "SELECT product_id, id, market_id, cart_offer_us(lower(validity)),
                        cart_offer_us(upper(validity)), unit_amount,
                        witness_kind <> 'uncertain'
                 FROM cart_offer_intervals
                 WHERE product_id = ANY ($1) AND market_id = ANY ($2)
                   AND validity && tstzrange(to_timestamp($3::numeric / 1000000), NULL)",
        )
        .bind(&wanted)
        .bind(&ids)
        .bind(since - i64::from(RECORDED_DAYS) * DAY_US)
        .fetch_all(&mut *conn)
        .await
        .map_err(db_err)?;
        let recorded = recorded_by_product(rows);
        for companion in &companions {
            if let Some(rows) = recorded.get(companion) {
                published.recorded.insert(*companion, rows.clone());
            }
        }
        if !companions.is_empty() {
            published.launches =
                read_launches(conn, &companions, &ids, history.rules.keys().copied()).await?;
        }
        Ok(Batch {
            history,
            markets,
            companions,
            exhausted,
            published,
            checkpoints,
            recorded,
        })
    }

    pub(super) fn evaluate_batch(
        &self,
        channel_id: Uuid,
        pin: Pin,
        mut batch: Batch,
        products: &[Uuid],
    ) -> Result<Output, GelyanError> {
        let env = Environment {
            channel_id,
            history: &batch.history,
            markets: &batch.markets,
            carriers: &self.carriers,
            payments: &self.payments,
            trusted_since: pin.trusted_since,
            healthy: pin.healthy,
            head: pin.head,
            now: pin.now,
            companions: &batch.companions,
            published: &batch.published,
        };
        let mut memo = Memo::default();
        let mut output = Output::default();
        for product in products {
            output.append(evaluate_product(
                &env,
                *product,
                batch.checkpoints.remove(product).unwrap_or_default(),
                batch.recorded.remove(product).unwrap_or_default(),
                &mut memo,
            )?);
        }
        Ok(output)
    }

    /// Evaluate and publish the given products, in publications of at most
    /// [`MAX_KEYS_PER_BATCH`] keys (review P14I-023); empty when nothing was left to publish.
    async fn project_products(
        &self,
        conn: &mut PgConnection,
        channel_id: Uuid,
        products: &[Uuid],
    ) -> Result<Vec<PublishOutcome>, GelyanError> {
        let parts = self
            .prepare_parts(conn, channel_id, products, MAX_KEYS_PER_BATCH)
            .await?;
        let mut outcomes = Vec::with_capacity(parts.len());
        for part in parts {
            outcomes.push(part.publish_timed(conn).await?);
            tokio::task::yield_now().await;
        }
        Ok(outcomes)
    }

    /// First half of a pass: read one snapshot and evaluate it, without any lock held. Anything
    /// committed afterwards is only seen by the next pass; [`PreparedOutput::publish`] refuses an
    /// output another projector already superseded.
    pub async fn prepare_products(
        &self,
        conn: &mut PgConnection,
        channel_id: Uuid,
        products: &[Uuid],
    ) -> Result<Option<PreparedOutput>, GelyanError> {
        Ok(self
            .prepare_parts(conn, channel_id, products, usize::MAX)
            .await?
            .pop())
    }

    /// [`Self::prepare_products`], split into outputs of at most `max_keys` keys that each hold
    /// whole market families (see [`Output::split`]). Each one is published by its own guarded
    /// transaction; the keys of one family are never published apart.
    pub async fn prepare_parts(
        &self,
        conn: &mut PgConnection,
        channel_id: Uuid,
        products: &[Uuid],
        max_keys: usize,
    ) -> Result<Vec<PreparedOutput>, GelyanError> {
        // Every preparation comes through here, the ones published later by another caller included
        // (review P14I-072).
        self.require_defaults_on(conn).await?;
        // Other settings can split the markets: the output must describe the new ones, whoever
        // recorded the change (review P14I-087). Nothing is written while they are up to date.
        self.sync_markets(conn, channel_id).await?;
        let Some(pin) = Pin::take(conn, channel_id).await? else {
            return Ok(Vec::new());
        };
        // Without any free line, no companion is read. A free line looks for a paid one among the
        // first candidates in key order, then among twice as many while none was found and more
        // exist (reviews P14I-012, P14I-058). Every evaluation starts over from the first ones, so
        // the companion found does not depend on the passes before.
        let mut limit = 0;
        let (output, families) = loop {
            // One snapshot for the checkpoints, the facts and the recorded prices.
            let mut tx = conn
                .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
                .await
                .map_err(db_err)?;
            let batch = self
                .load_batch(&mut tx, channel_id, pin, products, limit)
                .await?;
            tx.commit().await.map_err(db_err)?;
            if batch.markets.is_empty() {
                return Ok(Vec::new());
            }
            let families = market_families(&batch.markets);
            let exhausted = batch.exhausted;
            let output = self.evaluate_batch(channel_id, pin, batch, products)?;
            if exhausted || !output.lacks_companion() {
                break (output, families);
            }
            limit = limit.saturating_mul(2).max(MAX_COMPANIONS);
        };
        if output.key_count() == 0 {
            return Ok(Vec::new());
        }
        output
            .split(max_keys, |market| {
                families.get(&market).copied().unwrap_or(market)
            })
            .into_iter()
            .filter(|part| part.key_count() > 0)
            .map(|part| {
                Ok(PreparedOutput {
                    channel_id,
                    wanted: part.key_count(),
                    output: serde_json::to_value(&part).map_err(|err| internal(err.to_string()))?,
                })
            })
            .collect()
    }

    /// Bring a few products up to date before reading their reference prices.
    pub async fn catch_up_products(
        &self,
        pool: &PgPool,
        channel_id: Uuid,
        products: &[Uuid],
    ) -> Result<(), GelyanError> {
        self.require_defaults(pool).await?;
        let mut conn = pool.acquire().await.map_err(db_err)?;
        self.sync_markets(&mut conn, channel_id).await?;
        // The same bound on keys as the projector: a long cart is several short publications,
        // and the caller's budget can stop between them (review P14I-023).
        let keys = keys_per_product(&mut conn, channel_id, i64::MAX).await?;
        for chunk in products.chunks(products_per_batch(MAX_KEYS_PER_BATCH, keys)) {
            self.project_products(&mut conn, channel_id, chunk).await?;
            tokio::task::yield_now().await;
        }
        Ok(())
    }

    /// Bring the cart of a shopper up to date before it is priced, within `budget`.
    ///
    /// Only a head start for the projector: whatever is left after the budget, or after an error,
    /// is shown as pending by the cart itself.
    pub async fn catch_up_cart(
        &self,
        pool: &PgPool,
        cart_token: Option<&str>,
        added_product: Option<Uuid>,
        budget: Duration,
    ) {
        let work = async {
            let token_hash = cart_token.map(crate::cart::hash_opaque_token);
            let targets: Vec<(Uuid, Vec<Uuid>)> = sqlx::query_as(
                "WITH cart AS (SELECT id, channel_id FROM carts WHERE guest_token_hash = $1)
                 SELECT ch.channel_id, p.products
                 FROM cart_offer_channels ch
                 CROSS JOIN LATERAL (
                     SELECT array_agg(DISTINCT product_id ORDER BY product_id) AS products FROM (
                         SELECT i.product_id FROM cart JOIN cart_items i ON i.cart_id = cart.id
                         WHERE cart.channel_id = ch.channel_id
                         UNION ALL
                         SELECT pc.product_id FROM product_channels pc
                         WHERE pc.channel_id = ch.channel_id AND pc.product_id = $2
                           AND ch.channel_id = COALESCE((SELECT channel_id FROM cart), ch.channel_id)
                     ) listed) p
                 WHERE ch.announced_since IS NOT NULL AND p.products IS NOT NULL",
            )
            .bind(token_hash)
            .bind(added_product)
            .fetch_all(pool)
            .await
            .map_err(db_err)?;
            for (channel_id, products) in targets {
                let mut conn = pool.acquire().await.map_err(db_err)?;
                let late = stale_products(&mut conn, channel_id, &products).await?;
                drop(conn);
                if !late.is_empty() {
                    self.catch_up_products(pool, channel_id, &late).await?;
                }
            }
            Ok::<(), GelyanError>(())
        };
        match tokio::time::timeout(budget, work).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::warn!(error = %err, "cart price history catch-up failed"),
            Err(_) => tracing::debug!("cart price history catch-up left to the projector"),
        }
    }

    /// Process everything the channel has pending.
    pub async fn project_channel(
        &self,
        pool: &PgPool,
        channel_id: Uuid,
    ) -> Result<ProjectionReport, GelyanError> {
        self.project_channel_until(pool, channel_id, None).await
    }

    /// [`Self::project_channel`] that stops after the first publication ending past `deadline`
    /// (review P14I-032): the report says `yielded`, and the next call resumes after the last
    /// published batch, since a product already published at the head is not evaluated again.
    pub async fn project_channel_until(
        &self,
        pool: &PgPool,
        channel_id: Uuid,
        deadline: Option<Instant>,
    ) -> Result<ProjectionReport, GelyanError> {
        self.require_defaults(pool).await?;
        let mut report = ProjectionReport::default();
        let mut conn = pool.acquire().await.map_err(db_err)?;
        self.sync_markets(&mut conn, channel_id).await?;
        let waiting = Instant::now();
        let Some(pin) = Pin::take(&mut conn, channel_id).await? else {
            return Ok(report);
        };
        report.guard_wait = waiting.elapsed();
        // A product already published at the head (an earlier slice of this run) is left out,
        // unless one of its instants fell due since. All its keys must be there: a pass stopped
        // between two families, by an error, a deadline or a restart, left the others behind (review
        // P14I-060). The keys a product must have are those `plan_work` evaluates: a group that was
        // in the market after the product was first recorded.
        let products: Vec<Uuid> = sqlx::query_scalar(
            "WITH changed AS (
                 SELECT DISTINCT product_id FROM cart_offer_change_scopes
                 WHERE channel_id = $1 AND revision > $2 AND revision <= $3),
             everything AS (
                 SELECT EXISTS (SELECT 1 FROM changed WHERE product_id = $4)
                     OR EXISTS (SELECT 1 FROM cart_offer_markets WHERE channel_id = $1
                                AND (partition_version > $2 OR closed_revision > $2)) AS yes),
             wanted AS (
                 SELECT product_id FROM changed WHERE product_id <> $4
                 UNION
                 SELECT product_id FROM cart_offer_progress
                 WHERE channel_id = $1 AND witness_ids <> '{}' AND EXISTS (SELECT 1 FROM changed)
                   AND ($5 = ANY (witness_ids)
                        OR witness_ids && ARRAY(SELECT product_id FROM changed))
                 UNION
                 SELECT entity_key::uuid FROM cart_offer_facts
                 WHERE channel_id = $1 AND kind = 'product' AND (SELECT yes FROM everything)),
             expected AS MATERIALIZED (
                 SELECT market_id, customer_group_id, min(lower(valid_during)) AS joined,
                        max(COALESCE(upper(valid_during), 'infinity')) AS gone
                 FROM cart_offer_market_members WHERE channel_id = $1
                 GROUP BY market_id, customer_group_id),
             first_seen AS MATERIALIZED (
                 SELECT f.entity_key::uuid AS product_id, min(c.effective_at) AS at
                 FROM cart_offer_facts f
                 JOIN cart_offer_changes c ON c.channel_id = f.channel_id AND c.revision = f.from_revision
                 WHERE f.channel_id = $1 AND f.kind = 'product'
                   AND f.entity_key IN (SELECT product_id::text FROM wanted)
                 GROUP BY f.entity_key)
             SELECT s.product_id FROM first_seen s
             WHERE EXISTS (
                 SELECT 1 FROM expected e
                 LEFT JOIN cart_offer_progress p ON p.market_id = e.market_id
                      AND p.product_id = s.product_id AND p.customer_group_id = e.customer_group_id
                 WHERE GREATEST(e.joined, s.at) < e.gone
                   AND (p.product_id IS NULL
                        OR p.applied_revision < $3 AND NOT p.blocked
                           AND NOT COALESCE((p.state ->> 'done')::boolean, FALSE)))
             UNION
             SELECT product_id FROM cart_offer_progress
             WHERE channel_id = $1 AND next_boundary <= cart_offer_clock() AND NOT blocked
             ORDER BY 1",
        )
        .bind(channel_id)
        .bind(pin.swept)
        .bind(pin.head)
        .bind(Uuid::nil())
        .bind(ANY_PRODUCT)
        .fetch_all(&mut *conn)
        .await
        .map_err(db_err)?;
        report.products = products.len();

        let keys = keys_per_product(&mut conn, channel_id, pin.swept).await?;
        let mut budget = MAX_KEYS_PER_BATCH;
        let mut rest: &[Uuid] = &products;
        while !rest.is_empty() {
            let (chunk, next) = rest.split_at(products_per_batch(budget, keys).min(rest.len()));
            rest = next;
            let started = Instant::now();
            let outcomes = self.project_products(&mut conn, channel_id, chunk).await?;
            report.slowest_batch = report.slowest_batch.max(started.elapsed());
            for outcome in &outcomes {
                report.longest_guard_hold = report.longest_guard_hold.max(outcome.guard_hold);
                report.holds_over_budget += usize::from(outcome.guard_hold > GUARD_HOLD_BUDGET);
                report.guard_wait += outcome.guard_wait;
                report.published_keys += outcome.published;
                report.stale_keys += outcome.skipped;
                let batch_keys = outcome.published + outcome.skipped;
                report.largest_batch_keys = report.largest_batch_keys.max(batch_keys);
                if batch_keys > MAX_KEYS_PER_BATCH {
                    report.oversized_batches += 1;
                    tracing::warn!(
                        %channel_id,
                        keys = batch_keys,
                        hold_ms = outcome.guard_hold.as_millis(),
                        "one market family exceeded the cart offer batch bound"
                    );
                }
                budget = next_key_budget(budget, outcome.guard_hold, keys);
            }
            report.batches += outcomes.len().max(1);
            if !rest.is_empty() && deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                report.yielded = true;
                report.complete = false;
                return Ok(report);
            }
            tokio::task::yield_now().await;
        }
        if report.stale_keys == 0 && pin.head > pin.swept {
            report.complete = sqlx::query_scalar("SELECT cart_offer_mark_swept($1, $2, $3)")
                .bind(channel_id)
                .bind(pin.swept)
                .bind(pin.head)
                .fetch_one(&mut *conn)
                .await
                .map_err(db_err)?;
        } else {
            report.complete = report.stale_keys == 0;
        }
        Ok(report)
    }

    /// Process every channel that has work, in order. Returns `None` when nothing was pending.
    pub async fn project_pending(
        &self,
        pool: &PgPool,
    ) -> Result<Option<ProjectionReport>, GelyanError> {
        let channels = pending_channels(pool).await?;
        let mut total: Option<ProjectionReport> = None;
        for channel_id in channels {
            let report = self.project_channel(pool, channel_id).await?;
            let sum = total.get_or_insert(ProjectionReport {
                complete: true,
                ..ProjectionReport::default()
            });
            sum.products += report.products;
            sum.published_keys += report.published_keys;
            sum.stale_keys += report.stale_keys;
            sum.batches += report.batches;
            sum.slowest_batch = sum.slowest_batch.max(report.slowest_batch);
            sum.guard_wait += report.guard_wait;
            sum.longest_guard_hold = sum.longest_guard_hold.max(report.longest_guard_hold);
            sum.holds_over_budget += report.holds_over_budget;
            sum.largest_batch_keys = sum.largest_batch_keys.max(report.largest_batch_keys);
            sum.oversized_batches += report.oversized_batches;
            sum.complete &= report.complete;
        }
        Ok(total)
    }
}

/// Products, among those given, whose reference prices are not known up to now: a key missing,
/// due, blocked after a divergence, or behind a recorded change (review P14I-013).
pub(super) async fn stale_products(
    conn: &mut PgConnection,
    channel_id: Uuid,
    products: &[Uuid],
) -> Result<Vec<Uuid>, GelyanError> {
    sqlx::query_scalar(
        "SELECT w.product_id
         FROM cart_offer_channels ch
         CROSS JOIN LATERAL (SELECT cart_offer_clock() AS clock) t
         CROSS JOIN unnest($2::uuid[]) AS w(product_id)
         WHERE ch.channel_id = $1
           AND (ch.partition_revision < ch.partition_dirty_revision
                OR EXISTS (
                    SELECT 1 FROM cart_offer_markets m
                    LEFT JOIN cart_offer_progress p ON p.market_id = m.id
                         AND p.product_id = w.product_id
                    WHERE m.channel_id = $1 AND m.closed_revision IS NULL
                      AND (p.product_id IS NULL OR p.blocked OR p.next_boundary <= t.clock
                           OR EXISTS (
                               SELECT 1 FROM cart_offer_change_scopes s
                               WHERE s.channel_id = $1 AND s.revision > p.applied_revision
                                 AND (s.product_id = ANY (p.witness_ids || ARRAY[w.product_id, $3])
                                      OR $4 = ANY (p.witness_ids))))))",
    )
    .bind(channel_id)
    .bind(products)
    .bind(Uuid::nil())
    .bind(ANY_PRODUCT)
    .fetch_all(conn)
    .await
    .map_err(db_err)
}

/// Channels with recorded changes or scheduled instants still to evaluate.
pub async fn pending_channels(pool: &PgPool) -> Result<Vec<Uuid>, GelyanError> {
    sqlx::query_scalar(
        "SELECT channel_id FROM cart_offer_channels ch
         WHERE swept_revision < head_revision
            OR partition_revision < partition_dirty_revision
            OR EXISTS (SELECT 1 FROM cart_offer_progress p
                       WHERE p.channel_id = ch.channel_id AND p.next_boundary <= cart_offer_clock()
                         AND NOT p.blocked)
         ORDER BY channel_id",
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)
}

/// Time left before the next scheduled instant of any channel.
pub async fn next_boundary(pool: &PgPool) -> Result<Option<Duration>, GelyanError> {
    let millis: Option<i64> = sqlx::query_scalar(
        "SELECT ceil(extract(epoch FROM min(due) - cart_offer_clock()) * 1000)::bigint
         FROM cart_offer_channels ch, LATERAL (
             SELECT next_boundary AS due FROM cart_offer_progress p
             WHERE p.channel_id = ch.channel_id AND p.next_boundary > cart_offer_clock()
               AND NOT p.blocked
             ORDER BY p.next_boundary LIMIT 1) d",
    )
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    Ok(millis.map(|millis| Duration::from_millis(u64::try_from(millis).unwrap_or(0))))
}

/// Backlog of every channel. Anything older than a minute deserves an alert.
pub async fn projection_lag(pool: &PgPool) -> Result<Vec<ProjectionLag>, GelyanError> {
    sqlx::query_as(
        "SELECT ch.channel_id, ch.health, ch.head_revision - ch.swept_revision AS pending_revisions,
                GREATEST(
                    COALESCE((SELECT floor(extract(epoch FROM cart_offer_clock() - c.effective_at))::bigint
                              FROM cart_offer_changes c
                              WHERE c.channel_id = ch.channel_id AND c.revision = ch.swept_revision + 1), 0),
                    COALESCE((SELECT floor(extract(epoch FROM cart_offer_clock() - min(p.next_boundary)))::bigint
                              FROM cart_offer_progress p
                              WHERE p.channel_id = ch.channel_id AND NOT p.blocked
                                AND p.next_boundary <= cart_offer_clock()), 0)) AS oldest_pending_seconds,
                (SELECT count(*) FROM cart_offer_progress p
                 WHERE p.channel_id = ch.channel_id AND p.next_boundary <= cart_offer_clock()) AS overdue_boundaries,
                (SELECT count(*) FROM cart_offer_progress p
                 WHERE p.channel_id = ch.channel_id AND p.blocked) AS blocked_keys
         FROM cart_offer_channels ch ORDER BY ch.channel_id",
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)
}

#[cfg(test)]
mod batch_tests {
    use super::*;

    /// Reviews P14I-023, P14I-037: batches stay within the key budget, shrink under contention and
    /// grow back, never below one product.
    #[test]
    fn batches_follow_the_key_budget() {
        assert_eq!(products_per_batch(100, 8), 12);
        assert_eq!(products_per_batch(100, 101), 1);
        let slow = TARGET_GUARD_HOLD * 2;
        let fast = TARGET_GUARD_HOLD / 8;
        assert_eq!(next_key_budget(100, slow, 8), 50);
        assert_eq!(next_key_budget(12, slow, 8), 8);
        assert_eq!(next_key_budget(50, fast, 8), 100);
        assert_eq!(next_key_budget(100, fast, 8), 100);
        assert_eq!(next_key_budget(64, TARGET_GUARD_HOLD, 8), 64);
        assert_eq!(next_key_budget(100, slow, 400), 100);
    }
}
