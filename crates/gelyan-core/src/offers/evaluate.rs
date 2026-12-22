//! Ordered evaluation of the public unit prices of one product (decisions 18, 20 and 21).
//!
//! The evaluator walks every instant at which something could change, recorded or scheduled, and
//! replays the cart engine on one unit. It reads recorded facts only: the result is the same
//! whenever it runs, so a late worker never changes a reference price.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use gelyan_ext::{PaymentProvider, ShippingCarrier, ShippingRateRequest};
use gelyan_types::{GelyanError, round_currency};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize, Serializer};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::facts::{
    Availability, ContextFact, History, Period, PlacedPrice, ProductFact, Regime, RuleFact,
    SettingsFact, ShelfPrice, TaxFact, coverage_at, instant, internal, sample_address,
    shelf_prices, window_clears, window_start,
};
use super::partition::{Market, stable_id};
use crate::cart::QuotedSubtotal;
use crate::promotions::calc::{
    LineReference, PromotionCalcInput, PromotionLineInput, PromotionRuleInput,
    evaluate_cart_promotions, line_matches_conditions,
};
use crate::promotions::service::parse_rule_action;
use crate::promotions::{Announcement, RuleAction, RuleActionType};

/// Witness meaning "any product of the channel could become the companion".
pub(super) const ANY_PRODUCT: Uuid = Uuid::max();

const SAMPLE_CODE: &str = "code";

/// Most companions traced for one free line among those that only stay payable while their own
/// announced offers are blocked.
const MAX_TRACED_FREE_COMPANIONS: usize = 20;
/// Most announced offers of one companion whose end the history cannot date exactly.
const MAX_UNDATED_OFFERS: usize = 3;

/// Why an announced reduction is not offered on a product.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OfferBlock {
    /// Fewer than 30 proven days of history.
    Coverage,
    Destination,
    UnsupportedMarket,
    /// No delivery or payment route gives a positive total, or the prior price is zero.
    NotPayable,
    /// Another rule applies first, or the reduction changes nothing.
    Priority,
    /// Every code is used or reserved.
    Quota,
    /// The price rose during the campaign: a new campaign is needed.
    Gap,
}

impl OfferBlock {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Coverage => "coverage",
            Self::Destination => "destination",
            Self::UnsupportedMarket => "unsupported_market",
            Self::NotPayable => "not_payable",
            Self::Priority => "priority",
            Self::Quota => "quota",
            Self::Gap => "gap",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Launch {
    pub id: Uuid,
    pub at: i64,
    pub window_start: i64,
    pub reference: Decimal,
    pub source: Uuid,
}

/// One announced rule on one product, for one group in one market.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Campaign {
    pub generation: i64,
    /// Launches so far in this generation.
    pub ordinal: i32,
    pub launch: Option<Launch>,
    /// The last use or unit is reserved: the same launch resumes if it comes back.
    #[serde(default)]
    pub suspended: bool,
    /// Lowest price the rule gave on its own since the launch.
    pub low: Option<Decimal>,
    /// The same where it costs the most, when the address decides the price.
    #[serde(default)]
    pub high: Option<Decimal>,
    /// Unit price right after the rule on its path.
    pub offered: Option<Decimal>,
    pub reason: Option<OfferBlock>,
    /// When a block ends by itself.
    pub retry: Option<i64>,
}

impl Campaign {
    /// Reference of the running offer, if it can be used now.
    pub fn live(&self) -> Option<&Launch> {
        self.launch.as_ref().filter(|_| !self.suspended)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum PathKind {
    Catalogue,
    Automatic,
    Code,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Witness {
    pub kind: String,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct OpenPath {
    pub id: Uuid,
    pub kind: PathKind,
    pub from: i64,
    pub amount: Decimal,
    pub launches: Vec<Uuid>,
    pub witness: Witness,
}

/// Evaluator state of a key, stored in `cart_offer_progress.state`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct KeyState {
    pub open: BTreeMap<Uuid, OpenPath>,
    pub rules: BTreeMap<Uuid, Campaign>,
    /// The market closed or the group left it: nothing changes here any more.
    #[serde(default)]
    pub done: bool,
    /// The address, the store or the yearly threshold decides the price: no launch can start
    /// (review P14I-083).
    #[serde(default)]
    pub several_prices: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Checkpoint {
    pub market: Uuid,
    pub group: Uuid,
    pub applied: i64,
    pub through: i64,
    pub state: KeyState,
    /// Companions the last evaluation examined (review P14I-048): their boundaries wake the key.
    pub witnesses: BTreeSet<Uuid>,
    /// Next instant at which the key can change without a new revision.
    pub next_boundary: Option<i64>,
}

/// A past or running public price of the product.
#[derive(Debug, Clone)]
pub(super) struct Recorded {
    pub id: Uuid,
    pub market: Uuid,
    pub from: i64,
    pub to: Option<i64>,
    pub amount: Decimal,
    /// `false` for a catalogue price a module could not confirm as orderable (review P14I-047).
    pub proven: bool,
}

/// Witness of a catalogue price a payment or delivery module could not confirm as orderable.
pub(super) const UNCERTAIN: &str = "uncertain";

/// A stored price as read: `(product, id, market, from, to, amount, proven)`.
pub(super) type RecordedRow = (Uuid, Uuid, Uuid, i64, Option<i64>, Decimal, bool);

/// Stored prices grouped by product.
pub(super) fn recorded_by_product(rows: Vec<RecordedRow>) -> BTreeMap<Uuid, Vec<Recorded>> {
    let mut recorded: BTreeMap<Uuid, Vec<Recorded>> = BTreeMap::new();
    for (product, id, market, from, to, amount, proven) in rows {
        recorded.entry(product).or_default().push(Recorded {
            id,
            market,
            from,
            to,
            amount,
            proven,
        });
    }
    recorded
}

/// Microseconds written as an RFC 3339 instant.
#[derive(Debug, Clone, Copy)]
struct Stamp(i64);

impl Serialize for Stamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let at = instant(self.0).map_err(serde::ser::Error::custom)?;
        time::serde::rfc3339::serialize(&at, serializer)
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
struct KeyRef {
    market_id: Uuid,
    product_id: Uuid,
    customer_group_id: Uuid,
}

#[derive(Debug, Serialize)]
struct Close {
    #[serde(flatten)]
    key: KeyRef,
    interval_id: Uuid,
    ends_at: Stamp,
}

#[derive(Debug, Serialize)]
struct NewInterval {
    #[serde(flatten)]
    key: KeyRef,
    id: Uuid,
    path_id: Uuid,
    path_kind: PathKind,
    starts_at: Stamp,
    ends_at: Option<Stamp>,
    unit_amount: Decimal,
    witness_kind: String,
    witness_key: String,
    input_revision: i64,
}

#[derive(Debug, Serialize)]
struct NewLaunch {
    #[serde(flatten)]
    key: KeyRef,
    id: Uuid,
    rule_id: Uuid,
    generation: i64,
    ordinal: i32,
    launched_at: Stamp,
    window_start: Stamp,
    reference_amount: Decimal,
    source_interval: Uuid,
    input_revision: i64,
    inherited_from: Option<Uuid>,
}

#[derive(Debug, Serialize)]
struct Link {
    #[serde(flatten)]
    key: KeyRef,
    interval_id: Uuid,
    position: usize,
    launch_id: Uuid,
}

#[derive(Debug, Serialize)]
struct KeyOutput {
    #[serde(flatten)]
    key: KeyRef,
    expected_revision: Option<i64>,
    expected_through: Option<Stamp>,
    applied_revision: i64,
    evaluated_through: Stamp,
    next_boundary: Option<Stamp>,
    witness_ids: BTreeSet<Uuid>,
    state: KeyState,
    digest: String,
}

/// Input of `cart_offer_publish_keys`.
#[derive(Debug, Default, Serialize)]
pub(super) struct Output {
    keys: Vec<KeyOutput>,
    closes: Vec<Close>,
    intervals: Vec<NewInterval>,
    launches: Vec<NewLaunch>,
    links: Vec<Link>,
    /// At some evaluated instant, a free line found no paid companion among the candidates read.
    #[serde(skip)]
    lacking: bool,
}

impl Output {
    pub fn key_count(&self) -> usize {
        self.keys.len()
    }

    /// At some evaluated instant, a free line found no paid companion among the candidates read
    /// (review P14I-012): not only at the last one.
    pub fn lacks_companion(&self) -> bool {
        self.lacking
    }

    /// Split into outputs of at most `max_keys` keys, each holding whole market families: a key's
    /// launches read the intervals of every group of its market and of the markets in its history
    /// (decision 26, step 2 of the evaluation), so those keys are published together. A family
    /// larger than `max_keys` is published alone (review P14I-023). `family` gives the family of
    /// a market.
    pub fn split(self, max_keys: usize, family: impl Fn(Uuid) -> Uuid) -> Vec<Self> {
        if self.keys.len() <= max_keys {
            return vec![self];
        }
        let mut sizes: BTreeMap<Uuid, usize> = BTreeMap::new();
        for key in &self.keys {
            *sizes.entry(family(key.key.market_id)).or_default() += 1;
        }
        let mut part_of: BTreeMap<Uuid, usize> = BTreeMap::new();
        let mut filled: Vec<usize> = Vec::new();
        for (root, size) in sizes {
            match filled.last_mut() {
                Some(last) if *last + size <= max_keys => *last += size,
                _ => filled.push(size),
            }
            part_of.insert(root, filled.len() - 1);
        }
        let mut parts: Vec<Self> = filled.iter().map(|_| Self::default()).collect();
        let index = |market: Uuid| part_of.get(&family(market)).copied().unwrap_or(0);
        for key in self.keys {
            parts[index(key.key.market_id)].keys.push(key);
        }
        for close in self.closes {
            parts[index(close.key.market_id)].closes.push(close);
        }
        for interval in self.intervals {
            parts[index(interval.key.market_id)]
                .intervals
                .push(interval);
        }
        for launch in self.launches {
            parts[index(launch.key.market_id)].launches.push(launch);
        }
        for link in self.links {
            parts[index(link.key.market_id)].links.push(link);
        }
        for part in &mut parts {
            part.lacking = self.lacking;
        }
        parts
    }

    pub fn append(&mut self, mut other: Self) {
        self.lacking |= other.lacking;
        self.keys.append(&mut other.keys);
        self.closes.append(&mut other.closes);
        self.intervals.append(&mut other.intervals);
        self.launches.append(&mut other.launches);
        self.links.append(&mut other.links);
    }
}

/// What the evaluation needs besides the facts of the product.
pub(super) struct Environment<'a> {
    pub channel_id: Uuid,
    pub history: &'a History,
    pub markets: &'a BTreeMap<Uuid, Market>,
    pub carriers: &'a [Arc<dyn ShippingCarrier>],
    pub payments: &'a [Arc<dyn PaymentProvider>],
    pub trusted_since: i64,
    /// No new announcement starts while the history of the channel is blocked.
    pub healthy: bool,
    pub head: i64,
    pub now: i64,
    /// Ordinary products used to prove that a free line can be bought with something else.
    pub companions: &'a [Uuid],
    /// What is already published for those products.
    pub published: &'a Published,
}

/// Published state of the companions: their announced offers are part of what a pair costs.
#[derive(Debug, Default)]
pub(super) struct Published {
    pub checkpoints: BTreeMap<Uuid, Vec<Checkpoint>>,
    pub recorded: BTreeMap<Uuid, Vec<Recorded>>,
    pub launches: BTreeMap<Uuid, Vec<PastLaunch>>,
}

/// A launch of a companion, as published.
#[derive(Debug, Clone)]
pub(super) struct PastLaunch {
    pub market: Uuid,
    pub group: Uuid,
    pub rule: Uuid,
    pub generation: i64,
    pub id: Uuid,
    pub at: i64,
    pub reference: Decimal,
    /// End of the last price it belongs to, `i64::MAX` while one is open, `at` without any.
    pub seen_until: i64,
}

/// Traces read once for a batch of products.
#[derive(Default)]
pub(super) struct Memo {
    traces: HashMap<Uuid, Option<Rc<Trace>>>,
}

struct Work {
    market: Uuid,
    group: Uuid,
    expected: Option<(i64, i64)>,
    start: i64,
    fresh: bool,
    /// Finished, or already further than this evaluation: read, never written.
    inert: bool,
    state: KeyState,
    witnesses: BTreeSet<Uuid>,
    /// A companion traced for another product needed the offers of a third one: from then on its
    /// own offers are unknown.
    unresolved: bool,
    /// Rules the current step refused for lack of a proven minimum.
    unproven: BTreeSet<Uuid>,
    output: Output,
}

/// An ordinary product beside a free line.
struct Companion<'a> {
    id: Uuid,
    product: &'a ProductFact,
    price: ShelfPrice,
    /// Stores that sell it beside the free line, to an address that pays this price.
    stores: Vec<Uuid>,
    line: PromotionLineInput,
    /// Rules in force that reach it on the tested path.
    rules: Vec<(&'a RuleFact, PromotionRuleInput)>,
    /// One of them is announced: its price depends on the history of the product.
    announced: bool,
}

impl Companion<'_> {
    /// Every announced rule running from the current price.
    fn announced_at(&self, price: ShelfPrice) -> BTreeMap<Uuid, Decimal> {
        self.rules
            .iter()
            .filter(|(rule, _)| rule.is_announced())
            .map(|(_, input)| (input.rule_id, price.amount))
            .collect()
    }
}

/// Announced offers of one product over the evaluated period, for the products it is the paid
/// companion of: what is published up to the checkpoint of each key, then the evaluation itself.
struct Trace {
    keys: BTreeMap<(Uuid, Uuid), KeyTrace>,
}

#[derive(Default)]
struct KeyTrace {
    /// Published launches of the key, oldest first.
    launches: Vec<PastLaunch>,
    /// Launches running at the checkpoint, suspended ones included.
    running: BTreeSet<Uuid>,
    steps: Vec<TraceStep>,
    witnesses: BTreeSet<Uuid>,
    /// Next instant its own offers can change after the evaluated period.
    wake: Option<i64>,
}

struct TraceStep {
    at: i64,
    references: BTreeMap<Uuid, Decimal>,
    resolved: bool,
}

/// Prior prices of the offers a shopper can use in this state.
fn live_references(state: &KeyState) -> BTreeMap<Uuid, Decimal> {
    state
        .rules
        .iter()
        .filter_map(|(rule, campaign)| Some((*rule, campaign.live()?.reference)))
        .collect()
}

/// Whether some version of an announced rule reaches some version of the product.
fn announced_ever(history: &History, id: Uuid) -> bool {
    let Some(product) = history.products.get(&id) else {
        return false;
    };
    history.rules.values().any(|versions| {
        versions
            .all()
            .any(|rule| rule.is_announced() && product.all().any(|p| rule_covers(rule, id, p)))
    })
}

impl Trace {
    fn of(env: &Environment<'_>, id: Uuid) -> Result<Self, GelyanError> {
        let published = env.published;
        let checkpoints = published.checkpoints.get(&id).cloned().unwrap_or_default();
        let mut keys: BTreeMap<(Uuid, Uuid), KeyTrace> = BTreeMap::new();
        for checkpoint in &checkpoints {
            let key = keys
                .entry((checkpoint.market, checkpoint.group))
                .or_default();
            key.running = checkpoint
                .state
                .rules
                .values()
                .filter_map(|campaign| Some(campaign.launch.as_ref()?.id))
                .collect();
            key.steps.push(TraceStep {
                at: checkpoint.through,
                references: live_references(&checkpoint.state),
                resolved: true,
            });
            key.witnesses.clone_from(&checkpoint.witnesses);
        }
        for launch in published.launches.get(&id).into_iter().flatten() {
            keys.entry((launch.market, launch.group))
                .or_default()
                .launches
                .push(launch.clone());
        }
        let mut work = plan_work(env, id, checkpoints);
        let mut evaluator = Evaluator {
            env,
            product: id,
            recorded: published.recorded.get(&id).cloned().unwrap_or_default(),
            routes: HashMap::new(),
            memo: None,
        };
        evaluator.replay(&mut work, |item, at| {
            let key = keys.entry((item.market, item.group)).or_default();
            key.steps.push(TraceStep {
                at,
                references: live_references(&item.state),
                resolved: !item.unresolved,
            });
            key.witnesses.extend(item.witnesses.iter().copied());
        })?;
        for item in &work {
            let wake = evaluator.boundary(item)?;
            keys.entry((item.market, item.group)).or_default().wake = wake;
        }
        Ok(Self { keys })
    }

    fn witnesses(&self, key: (Uuid, Uuid)) -> BTreeSet<Uuid> {
        self.keys
            .get(&key)
            .map(|key| key.witnesses.clone())
            .unwrap_or_default()
    }

    /// Next instant after `cursor` its offers changed, or can change.
    fn next_change(&self, key: (Uuid, Uuid), cursor: i64) -> Option<i64> {
        let key = self.keys.get(&key)?;
        key.launches
            .iter()
            .flat_map(|launch| [launch.at, launch.seen_until])
            .filter(|at| *at != i64::MAX)
            .chain(key.steps.iter().map(|step| step.at))
            .chain(key.wake)
            .filter(|at| *at > cursor)
            .min()
    }

    /// The prior prices its offers could have at `at`: one state, or the few the history allows
    /// when an offer ended at an instant no recorded price dates. None when they are unknown.
    fn references(
        &self,
        key: (Uuid, Uuid),
        at: i64,
        rules: &[(&RuleFact, PromotionRuleInput)],
    ) -> Vec<BTreeMap<Uuid, Decimal>> {
        let Some(key) = self.keys.get(&key) else {
            return vec![BTreeMap::new()];
        };
        if let Some(step) = key.steps.iter().rev().find(|step| step.at <= at) {
            return if step.resolved {
                vec![step.references.clone()]
            } else {
                Vec::new()
            };
        }
        let mut certain = BTreeMap::new();
        let mut undated = Vec::new();
        for (rule, input) in rules.iter().filter(|(rule, _)| rule.is_announced()) {
            let launch = key.launches.iter().rfind(|launch| {
                launch.rule == input.rule_id
                    && launch.generation == rule.generation
                    && launch.at <= at
            });
            let Some(launch) = launch else {
                continue;
            };
            if at < launch.seen_until || key.running.contains(&launch.id) {
                certain.insert(input.rule_id, launch.reference);
            } else {
                undated.push((input.rule_id, launch.reference));
            }
        }
        if undated.len() > MAX_UNDATED_OFFERS {
            return Vec::new();
        }
        let mut states = vec![certain];
        for (rule, reference) in undated {
            for index in 0..states.len() {
                let mut running = states[index].clone();
                running.insert(rule, reference);
                states.push(running);
            }
        }
        states
    }
}

/// Facts in force at one instant.
struct Moment<'a> {
    at: i64,
    revision: i64,
    context: &'a ContextFact,
    tax: &'a [TaxFact],
    settings: &'a SettingsFact,
    product: Option<&'a ProductFact>,
    stores: Vec<Uuid>,
    rules: Vec<(&'a RuleFact, PromotionRuleInput)>,
}

/// A way to deliver and pay the basket.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Route {
    key: String,
    method: Option<(String, String)>,
    amount: Decimal,
}

struct Path {
    amount: Decimal,
    /// Announced rules applied, in priority order, with the unit price after each.
    applied: Vec<(Uuid, Decimal)>,
    witness: Witness,
}

#[derive(Default)]
struct PathTest {
    path: Option<Path>,
    /// Announced rules applied on a payable basket.
    reached: BTreeMap<Uuid, Decimal>,
    /// Announced rules applied on a basket nobody can pay.
    unpayable: BTreeSet<Uuid>,
    /// Lowest unit price they give on such a basket.
    unpaid: Option<Decimal>,
}

impl PathTest {
    /// Rules only applied where there is nothing to pay.
    fn unproven(&self) -> impl Iterator<Item = &Uuid> {
        self.unpayable
            .iter()
            .filter(|id| !self.reached.contains_key(id))
    }

    /// Whether this larger basket can be paid and proves `alone`, the same path on one unit: it
    /// reaches every rule left without a proof there, at the same unit price. A companion can stop
    /// those rules, or change what they give (review P14I-069).
    fn proves(&self, alone: &Self) -> bool {
        alone.unproven().all(|id| self.reached.contains_key(id))
            && self.path.as_ref().map(|path| path.amount) == alone.unpaid
            && self.path.is_some()
    }

    /// Take the proof of a larger basket that [`Self::proves`] this one.
    fn prove_with(&mut self, larger: Self) {
        for (id, amount) in larger.reached {
            self.reached.entry(id).or_insert(amount);
        }
        self.path = larger.path;
    }
}

pub(super) enum Proof {
    Found {
        window_start: i64,
        reference: Decimal,
        source: Uuid,
    },
    Missing {
        reason: OfferBlock,
        retry: Option<i64>,
    },
}

struct Evaluator<'a, 'm> {
    env: &'a Environment<'a>,
    product: Uuid,
    recorded: Vec<Recorded>,
    routes: HashMap<(i64, Vec<Uuid>, Shipment), Routes>,
    /// Traces of the companions, `None` while a companion is itself traced.
    memo: Option<&'m mut Memo>,
}

/// Delivery and payment routes of one basket, and whether a module could not tell.
#[derive(Debug, Clone, Default)]
struct Routes {
    found: Vec<Route>,
    /// A payment method or a carrier answered `None` where it mattered: an empty `found` is then
    /// no proof that nobody could order.
    unknown: bool,
    /// Some store takes a payment method, whatever the delivery.
    payable: bool,
}

fn published_stores(context: &ContextFact, product: Option<&ProductFact>) -> Vec<Uuid> {
    let Some(product) = product.filter(|_| context.active) else {
        return Vec::new();
    };
    context
        .stores
        .iter()
        .copied()
        .filter(|store| product.stores.as_ref().is_none_or(|s| s.contains(store)))
        .collect()
}

/// What a carrier is asked to quote: the destination (its sample postcode included) and the
/// basket.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Shipment {
    country: String,
    postcode: &'static str,
    subtotal: QuotedSubtotal,
    weight: i64,
    delivered: bool,
    items: usize,
}

fn needs_delivery(product: &ProductFact) -> bool {
    crate::cart::product_requires_shipping(&product.product_type)
}

fn unit_line(id: Uuid, product: &ProductFact, price: ShelfPrice) -> PromotionLineInput {
    PromotionLineInput {
        item_id: id,
        product_id: id,
        sku: product.sku.clone(),
        qty: Decimal::ONE,
        eff_unit_price: price.amount,
        raw_line_total: price.amount,
        is_on_sale: price.on_sale,
        category_ids: product.categories.clone(),
        attribute_options: product.options.clone(),
        references: BTreeMap::new(),
    }
}

/// Whether a rule can ever touch the product, whatever its price.
pub(super) fn rule_covers(rule: &RuleFact, id: Uuid, product: &ProductFact) -> bool {
    let line = unit_line(
        id,
        product,
        ShelfPrice {
            amount: Decimal::ZERO,
            on_sale: false,
            quoted: (Decimal::ZERO, true),
        },
    );
    line_matches_conditions(&line, &rule.conditions)
}

/// Evaluate one product in all its markets up to `env.now`.
pub(super) fn evaluate_product(
    env: &Environment<'_>,
    product: Uuid,
    checkpoints: Vec<Checkpoint>,
    recorded: Vec<Recorded>,
    memo: &mut Memo,
) -> Result<Output, GelyanError> {
    let mut work = plan_work(env, product, checkpoints);
    let mut evaluator = Evaluator {
        env,
        product,
        recorded,
        routes: HashMap::new(),
        memo: Some(memo),
    };
    evaluator.replay(&mut work, |_, _| {})?;

    let mut output = Output::default();
    for mut item in work {
        if item.inert {
            continue;
        }
        let next_boundary = evaluator.boundary(&item)?;
        let key = KeyRef {
            market_id: item.market,
            product_id: product,
            customer_group_id: item.group,
        };
        let mut hasher = Sha256::new();
        let canonical = serde_json::to_vec(&(
            &item.output.closes,
            &item.output.intervals,
            &item.output.launches,
            &item.output.links,
            &item.state,
            next_boundary,
        ))
        .map_err(|err| internal(err.to_string()))?;
        hasher.update(canonical);
        item.output.keys.push(KeyOutput {
            key,
            expected_revision: item.expected.map(|(revision, _)| revision),
            expected_through: item.expected.map(|(_, through)| Stamp(through)),
            applied_revision: env.head,
            evaluated_through: Stamp(env.now),
            next_boundary: next_boundary.map(Stamp),
            witness_ids: item.witnesses,
            state: item.state,
            digest: hasher
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        });
        output.append(item.output);
    }
    Ok(output)
}

/// Existing keys, plus the ones the current markets and the product call for.
fn plan_work(env: &Environment<'_>, product: Uuid, checkpoints: Vec<Checkpoint>) -> Vec<Work> {
    let mut work: BTreeMap<(Uuid, Uuid), Work> = checkpoints
        .into_iter()
        .map(|c| {
            let item = Work {
                market: c.market,
                group: c.group,
                expected: Some((c.applied, c.through)),
                start: c.through,
                fresh: false,
                // A key at the head and not due is current: a pass that completes the other
                // families of the product leaves it alone (review P14I-060).
                inert: c.state.done
                    || c.applied > env.head
                    || c.through >= env.now
                    || (c.applied == env.head && c.next_boundary.is_none_or(|at| at > env.now)),
                state: c.state,
                witnesses: c.witnesses,
                unresolved: false,
                unproven: BTreeSet::new(),
                output: Output::default(),
            };
            ((c.market, c.group), item)
        })
        .collect();
    let first_seen = env
        .history
        .products
        .get(&product)
        .and_then(super::facts::Versions::first)
        .map(|revision| env.history.revisions.get(&revision).copied().unwrap_or(0));
    if let Some(first_seen) = first_seen {
        for market in env.markets.values() {
            for group in market.groups() {
                let joined = market
                    .members
                    .iter()
                    .filter(|m| m.group == group)
                    .map(|m| m.from)
                    .min()
                    .unwrap_or(market.from);
                let start = joined.max(first_seen);
                let left = market
                    .members
                    .iter()
                    .filter(|m| m.group == group)
                    .map(|m| m.to.unwrap_or(i64::MAX))
                    .max()
                    .unwrap_or(i64::MAX);
                if start > env.now || start >= left {
                    continue;
                }
                work.entry((market.id, group)).or_insert_with(|| Work {
                    market: market.id,
                    group,
                    expected: None,
                    start,
                    fresh: true,
                    inert: false,
                    state: KeyState::default(),
                    witnesses: BTreeSet::new(),
                    unresolved: false,
                    unproven: BTreeSet::new(),
                    output: Output::default(),
                });
            }
        }
    }
    let mut work: Vec<Work> = work.into_values().collect();
    // A market comes after the ones it replaces, whose launches it takes over.
    work.sort_by_key(|w| {
        let opened = env.markets.get(&w.market).map_or(0, |m| m.from);
        (opened, w.market, w.group)
    });
    work
}

impl<'a> Evaluator<'a, '_> {
    /// Bring every key up to `env.now`, one instant at a time. `observe` sees each key after each
    /// of its steps.
    fn replay(
        &mut self,
        work: &mut [Work],
        mut observe: impl FnMut(&Work, i64),
    ) -> Result<(), GelyanError> {
        let Some(mut cursor) = work
            .iter()
            .filter(|w| !w.inert)
            .map(|w| if w.fresh { w.start - 1 } else { w.start })
            .min()
        else {
            return Ok(());
        };
        while let Some(edge) = self.next_edge(cursor, work)? {
            if edge > self.env.now {
                break;
            }
            let moment = self.moment(edge)?;
            let mut stepped = Vec::new();
            for index in 0..work.len() {
                let reached = if work[index].fresh {
                    edge >= work[index].start
                } else {
                    edge > work[index].start
                };
                if reached && !work[index].inert && !work[index].state.done {
                    self.step(&moment, work, index)?;
                    stepped.push(index);
                }
            }
            for index in stepped {
                self.date_proof(&moment, &mut work[index])?;
                observe(&work[index], edge);
            }
            cursor = edge;
        }
        Ok(())
    }

    /// The minimum of a step was judged before the prices that end at its instant were closed, those
    /// of the other groups of the market included. They stay in the window either way, but only
    /// their end tells when it leaves them out (review P14I-059).
    fn date_proof(&self, moment: &Moment<'_>, item: &mut Work) -> Result<(), GelyanError> {
        let Some(market) = self
            .env
            .markets
            .get(&item.market)
            .filter(|_| !item.unproven.is_empty())
        else {
            return Ok(());
        };
        if let Proof::Missing { retry, .. } = self.proof(moment, market)? {
            for id in &item.unproven {
                if let Some(campaign) = item.state.rules.get_mut(id) {
                    campaign.retry = retry;
                }
            }
        }
        Ok(())
    }

    /// Next instant after the evaluated period at which the offers of a key can change.
    fn boundary(&mut self, item: &Work) -> Result<Option<i64>, GelyanError> {
        if item.state.done {
            return Ok(None);
        }
        let (now, head) = (self.env.now, self.env.head);
        let examined = self.examined(&item.witnesses);
        let companions = self.companion_change(item, &examined, now)?;
        Ok(item
            .state
            .rules
            .values()
            .filter_map(|campaign| campaign.retry)
            .filter(|at| *at > now)
            .chain(self.next_scheduled(now, head, &examined))
            .chain(companions)
            .min())
    }

    /// Next instant after `cursor` at which the announced offers of the companions examined by a
    /// key change by themselves: a launch once its coverage is reached, or its end (review
    /// P14I-056).
    fn companion_change(
        &mut self,
        item: &Work,
        examined: &[Uuid],
        cursor: i64,
    ) -> Result<Option<i64>, GelyanError> {
        let mut next: Option<i64> = None;
        for id in examined {
            if let Some(trace) = self.trace(*id)? {
                next = next
                    .into_iter()
                    .chain(trace.next_change((item.market, item.group), cursor))
                    .min();
            }
        }
        Ok(next)
    }

    fn revision_at(&self, at: i64) -> Option<i64> {
        self.env
            .history
            .revisions
            .iter()
            .rev()
            .find(|(revision, effective)| **effective <= at && **revision <= self.env.head)
            .map(|(revision, _)| *revision)
    }

    /// Next recorded or scheduled instant after `cursor`.
    fn next_edge(&mut self, cursor: i64, work: &[Work]) -> Result<Option<i64>, GelyanError> {
        let mut companions = Vec::new();
        for item in work.iter().filter(|w| !w.inert && !w.state.done) {
            let examined = self.examined(&item.witnesses);
            companions.extend(self.companion_change(item, &examined, cursor)?);
        }
        let history = self.env.history;
        let recorded = history
            .revisions
            .iter()
            .filter(|(_, at)| **at > cursor)
            .find(|(revision, _)| {
                history.scopes.get(revision).is_some_and(|scope| {
                    scope.contains(&Uuid::nil())
                        || scope.contains(&self.product)
                        || self.env.companions.iter().any(|c| scope.contains(c))
                })
            })
            .map(|(_, at)| *at);
        let keys = work
            .iter()
            .filter(|w| !w.inert && !w.state.done)
            .flat_map(|w| {
                let market = self.env.markets.get(&w.market);
                let ends = market
                    .into_iter()
                    .flat_map(|m| &m.members)
                    .filter(|m| m.group == w.group)
                    .filter_map(|m| m.to);
                let retries = w.state.rules.values().filter_map(|c| c.retry);
                retries.chain(ends).chain(w.fresh.then_some(w.start))
            });
        let witnesses: BTreeSet<Uuid> = work
            .iter()
            .filter(|w| !w.inert && !w.state.done)
            .flat_map(|w| w.witnesses.iter().copied())
            .collect();
        let examined = self.examined(&witnesses);
        let scheduled = match self.revision_at(cursor) {
            Some(revision) => self.next_scheduled(cursor, revision, &examined),
            None => None,
        };
        Ok(keys
            .filter(|at| *at > cursor)
            .chain(recorded)
            .chain(scheduled)
            .chain(companions)
            .min())
    }

    /// The companions free lines examined, or every candidate while one found none.
    fn examined(&self, witnesses: &BTreeSet<Uuid>) -> Vec<Uuid> {
        if witnesses.contains(&ANY_PRODUCT) {
            self.env.companions.to_vec()
        } else {
            witnesses.iter().copied().collect()
        }
    }

    /// Next start or end already written in the facts of `revision`: of the evaluated product and
    /// of the companions its free lines examined, whose prices, taxes and rules decide whether a
    /// basket with a paid companion exists (review P14I-048). While no companion proved a basket,
    /// `companions` holds every candidate.
    fn next_scheduled(&self, after: i64, revision: i64, companions: &[Uuid]) -> Option<i64> {
        let history = self.env.history;
        let product = history.products.get(&self.product)?.at(revision)?;
        let involved: Vec<(Uuid, &ProductFact)> = std::iter::once((self.product, product))
            .chain(companions.iter().filter_map(|id| {
                let companion = history.products.get(id)?.at(revision)?;
                Some((*id, companion))
            }))
            .collect();
        let prices = involved
            .iter()
            .flat_map(|(_, p)| p.prices.iter().chain(&p.promotions))
            .flat_map(|price| price.period().edges());
        // A delivered product also needs the rate of its delivery.
        let shipping = history.context.at(revision).and_then(|c| c.shipping_class);
        let classes: BTreeSet<Uuid> = involved
            .iter()
            .map(|(_, p)| p.tax_class)
            .chain(shipping)
            .collect();
        let taxes = history
            .tax
            .at(revision)
            .into_iter()
            .flatten()
            .filter(|rule| classes.contains(&rule.product))
            .flat_map(TaxFact::periods)
            .flat_map(Period::edges);
        let rules = history
            .rules
            .values()
            .filter_map(|versions| versions.at(revision))
            .filter(|rule| {
                involved
                    .iter()
                    .any(|(id, fact)| rule_covers(rule, *id, fact))
            })
            .flat_map(RuleFact::edges);
        prices
            .chain(taxes)
            .chain(rules)
            .filter(|at| *at > after)
            .min()
    }

    fn moment(&self, at: i64) -> Result<Moment<'a>, GelyanError> {
        static NO_TAX: Vec<TaxFact> = Vec::new();
        let history = self.env.history;
        let revision = self
            .revision_at(at)
            .ok_or_else(|| internal("no price history at the evaluated instant"))?;
        let context = history
            .context
            .at(revision)
            .ok_or_else(|| internal("price history without channel context"))?;
        let settings = history
            .settings
            .at(revision)
            .ok_or_else(|| internal("price history without settings"))?;
        let product = history
            .products
            .get(&self.product)
            .and_then(|versions| versions.at(revision));
        let mut rules = Vec::new();
        if let Some(product) = product {
            for (id, versions) in &history.rules {
                let Some(rule) = versions.at(revision) else {
                    continue;
                };
                // Codes that announce nothing are tied or personal benefits: not a public price.
                let relevant = rule.period().contains(at)
                    && (rule.is_announced() && !product.perishable
                        || !rule.is_announced() && rule.is_automatic())
                    && rule_covers(rule, self.product, product);
                if relevant {
                    rules.push((rule, rule_input(*id, rule, at)?));
                }
            }
        }
        Ok(Moment {
            at,
            revision,
            context,
            tax: history.tax.at(revision).unwrap_or(&NO_TAX),
            settings,
            product,
            stores: published_stores(context, product),
            rules,
        })
    }

    /// Bring one key to the state it has from `moment` on.
    fn step(
        &mut self,
        moment: &Moment<'_>,
        work: &mut [Work],
        index: usize,
    ) -> Result<(), GelyanError> {
        let (market_id, group) = (work[index].market, work[index].group);
        let env = self.env;
        let market = env
            .markets
            .get(&market_id)
            .ok_or_else(|| internal("price history key without market"))?;
        if work[index].fresh && work[index].start == moment.at {
            let inherited = self.inherited_launches(market, work, index, moment)?;
            work[index].state.rules.extend(inherited);
        }
        let item = &mut work[index];
        item.witnesses.clear();
        item.unproven.clear();

        let Some(token) = market.sample(group, moment.at) else {
            // Running launches stay in the state: the market that follows takes them over.
            self.apply_paths(item, moment, Vec::new());
            let gone = market
                .members
                .iter()
                .filter(|m| m.group == group)
                .all(|m| m.to.is_some_and(|to| to <= moment.at));
            item.state.done = gone;
            return Ok(());
        };
        let customer_class = moment
            .context
            .groups
            .iter()
            .find(|g| g.id == group)
            .map(|g| g.tax_class.as_str());
        let regime = Regime::resolve(moment.context, moment.settings, env.channel_id, token);
        let sold = moment.product.zip(customer_class).map(|(product, class)| {
            let prices = shelf_prices(
                moment.context,
                moment.tax,
                product,
                class,
                &regime,
                &moment.stores,
                moment.at,
            );
            (product, class, prices)
        });
        item.state.several_prices = false;
        let Some((product, class, mut prices)) = sold.filter(|(_, _, prices)| !prices.is_empty())
        else {
            for campaign in item.state.rules.values_mut() {
                end_launch(campaign, None, None);
            }
            self.apply_paths(item, moment, Vec::new());
            return Ok(());
        };

        // A price nobody can buy is not a practised price: while the last units are gone or held
        // by an order (review P14I-003), or while no payment method or carrier could take the
        // order (review P14I-041), the history keeps its coverage but records no amount. When a
        // module cannot tell, the amount is recorded as uncertain (review P14I-047): it never
        // proves a reference, and while it is lower than the proven minimum of a window, that
        // minimum is unknown and no reduction is announced. Back-orders count as available.
        // Where the address decides, the lowest price somebody can order counts (review P14I-076).
        let mut orderable = Vec::with_capacity(prices.len());
        for placed in &prices {
            orderable.push(self.orderable(moment, product, placed, token)?);
        }
        let mut desired = Vec::new();
        let practised = prices
            .iter()
            .zip(&orderable)
            .find(|(_, answer)| **answer != Some(false))
            .filter(|_| product.stock == Availability::Available);
        if let Some((placed, answer)) = practised {
            let kind = if *answer == Some(true) {
                "published"
            } else {
                UNCERTAIN
            };
            desired.push((
                PathKind::Catalogue,
                stable_id(&[&"path", &"catalogue"]),
                placed.price.amount,
                Vec::new(),
                Witness {
                    kind: kind.to_owned(),
                    key: String::new(),
                },
            ));
        }
        if orderable.iter().any(|answer| *answer != Some(false)) {
            let mut answers = orderable.iter();
            prices.retain(|_| answers.next() != Some(&Some(false)));
        }
        item.state.several_prices = prices.len() > 1;
        let offers = self.offers(
            moment, item, market, token, &regime, product, class, &prices,
        )?;
        desired.extend(offers);
        self.apply_paths(item, moment, desired);
        // Only a rule that launched here has to be remembered once it leaves the product.
        item.state
            .rules
            .retain(|_, campaign| campaign.ordinal > 0 || campaign.reason.is_some());
        Ok(())
    }

    /// Launches still running in the market this key replaces.
    fn inherited_launches(
        &self,
        market: &Market,
        work: &mut [Work],
        index: usize,
        moment: &Moment<'_>,
    ) -> Result<BTreeMap<Uuid, Campaign>, GelyanError> {
        let group = work[index].group;
        let Some(previous) = work.iter().find(|w| {
            w.group == group
                && market.predecessors.contains(&w.market)
                && w.state.done
                && self.env.markets.get(&w.market).is_some_and(|m| {
                    m.members
                        .iter()
                        .any(|member| member.group == group && member.to == Some(market.from))
                })
        }) else {
            return Ok(BTreeMap::new());
        };
        let mut inherited = previous.state.rules.clone();
        let key = self.key(&work[index]);
        for (rule, campaign) in &mut inherited {
            campaign.ordinal = i32::from(campaign.launch.is_some());
            let Some(launch) = &mut campaign.launch else {
                continue;
            };
            let id = launch_id(key, *rule, campaign.generation, campaign.ordinal);
            work[index].output.launches.push(NewLaunch {
                key,
                id,
                rule_id: *rule,
                generation: campaign.generation,
                ordinal: campaign.ordinal,
                launched_at: Stamp(launch.at),
                window_start: Stamp(launch.window_start),
                reference_amount: launch.reference,
                source_interval: launch.source,
                input_revision: moment.revision,
                inherited_from: Some(launch.id),
            });
            launch.id = id;
        }
        Ok(inherited)
    }

    fn key(&self, item: &Work) -> KeyRef {
        KeyRef {
            market_id: item.market,
            product_id: self.product,
            customer_group_id: item.group,
        }
    }

    /// Decide which announced rules are offered now, launch the new ones and return their paths.
    #[expect(
        clippy::too_many_arguments,
        reason = "one private call site, the arguments are the resolved terms of one key"
    )]
    fn offers(
        &mut self,
        moment: &Moment<'_>,
        item: &mut Work,
        market: &Market,
        token: &str,
        regime: &Regime,
        product: &ProductFact,
        class: &str,
        prices: &[PlacedPrice],
    ) -> Result<Vec<DesiredPath>, GelyanError> {
        let (country, postcode) = sample_address(token);
        let Some(first) = prices.first() else {
            return Ok(Vec::new());
        };
        // Only the amount tells the prices apart: any of them says which rules reach the product.
        let line = unit_line(self.product, product, first.price);
        let mut basket =
            self.basket(moment, country, vec![line.clone()], needs_delivery(product))?;

        let applicable: Vec<&(&RuleFact, PromotionRuleInput)> = moment
            .rules
            .iter()
            .filter(|(rule, _)| {
                rule.groups.contains(&item.group)
                    && line_matches_conditions(&line, &rule.conditions)
            })
            .collect();
        let announced: BTreeMap<Uuid, &(&RuleFact, PromotionRuleInput)> = applicable
            .iter()
            .filter(|(rule, _)| rule.is_announced())
            .map(|entry| (entry.1.rule_id, *entry))
            .collect();

        // A rule that no longer reaches the product ends its launch. Coming back starts another.
        for (id, campaign) in &mut item.state.rules {
            if !announced.contains_key(id) {
                end_launch(campaign, None, None);
            }
        }

        // A launch frozen before the coverage of the current epoch relied on a history that was
        // restarted since: it ends, and the campaign starts again once the new history covers it.
        let covered = coverage_at(self.env.trusted_since, &moment.context.timezone)?;
        let mut proof = None;
        let mut running: BTreeMap<Uuid, Decimal> = BTreeMap::new();
        let mut fresh: BTreeMap<Uuid, (i64, Uuid)> = BTreeMap::new();
        for (id, (rule, input)) in &announced {
            let campaign = item.state.rules.entry(*id).or_default();
            if campaign.generation != rule.generation {
                *campaign = Campaign {
                    generation: rule.generation,
                    ..Campaign::default()
                };
            }
            if campaign
                .launch
                .as_ref()
                .is_some_and(|launch| launch.at < covered)
            {
                end_launch(campaign, Some(OfferBlock::Coverage), Some(covered));
            }
            if !rule.targets(country) {
                end_launch(campaign, Some(OfferBlock::Destination), None);
                continue;
            }
            let access = [
                (product.stock, OfferBlock::NotPayable),
                (rule.availability, OfferBlock::Quota),
            ];
            if let Some((_, reason)) = access
                .iter()
                .find(|(a, _)| matches!(a, Availability::Exhausted | Availability::None))
            {
                end_launch(campaign, Some(*reason), None);
                continue;
            }
            if access.iter().any(|(a, _)| *a == Availability::Reserved) {
                campaign.suspended = campaign.launch.is_some();
                campaign.offered = None;
                if campaign.reason != Some(OfferBlock::Gap) {
                    campaign.reason = Some(OfferBlock::Quota);
                    campaign.retry = None;
                }
                continue;
            }
            if let Some(launch) = &campaign.launch {
                let (low, high) = self.alone(&basket, input, launch.reference, prices)?;
                if campaign.low.is_some_and(|before| low > before)
                    || campaign.high.is_some_and(|before| high > before)
                {
                    end_launch(campaign, Some(OfferBlock::Gap), None);
                    continue;
                }
                campaign.low = Some(campaign.low.map_or(low, |before| before.min(low)));
                campaign.high = Some(campaign.high.map_or(high, |before| before.min(high)));
                running.insert(*id, launch.reference);
                continue;
            }
            // A price that rose during the campaign blocks it until the merchant starts a new one.
            if campaign.reason == Some(OfferBlock::Gap) {
                continue;
            }
            // No single prior price can be announced to customers who do not pay the same one.
            if prices.len() > 1 {
                end_launch(campaign, Some(OfferBlock::UnsupportedMarket), None);
                continue;
            }
            if proof.is_none() {
                proof = Some(self.proof(moment, market)?);
            }
            match &proof {
                Some(Proof::Found {
                    window_start,
                    reference,
                    source,
                }) => {
                    running.insert(*id, *reference);
                    fresh.insert(*id, (*window_start, *source));
                }
                Some(Proof::Missing { reason, retry }) => {
                    end_launch(campaign, Some(*reason), *retry);
                    item.unproven.insert(*id);
                }
                None => {}
            }
        }

        // Only offers somebody can really buy are launched. Dropping one can free another, so the
        // paths are tested again until every remaining rule is reached.
        let (automatic, codes) = loop {
            basket.lines[0].references = running
                .iter()
                .map(|(id, unit_amount)| {
                    let reference = LineReference::Frozen {
                        launch_id: *id,
                        unit_amount: *unit_amount,
                    };
                    (*id, reference)
                })
                .collect();
            let shared: Vec<PromotionRuleInput> = applicable
                .iter()
                .filter(|(rule, input)| {
                    rule.is_automatic()
                        && (!rule.is_announced() || running.contains_key(&input.rule_id))
                })
                .map(|(_, input)| input.clone())
                .collect();
            let preferred = |path: &Uuid, state: &KeyState| {
                state.open.get(path).map(|open| open.witness.key.clone())
            };
            let mut reached: BTreeMap<Uuid, Decimal> = BTreeMap::new();
            let mut unpayable: BTreeSet<Uuid> = BTreeSet::new();
            let mut note = |test: &PathTest| {
                for (id, amount) in &test.reached {
                    let lowest = reached.entry(*id).or_insert(*amount);
                    *lowest = (*lowest).min(*amount);
                }
                unpayable.extend(&test.unpayable);
            };
            let tested = !running.is_empty();
            // The lowest price of each path, wherever the address leads.
            let mut automatic: Option<Path> = None;
            let mut codes: BTreeMap<Uuid, Path> = BTreeMap::new();
            for placed in prices.iter().filter(|_| tested) {
                let amount = placed.price.amount;
                basket.lines[0].eff_unit_price = amount;
                basket.lines[0].raw_line_total = amount;
                let prefer = preferred(&automatic_path(), &item.state);
                let test = self.test_path(
                    moment,
                    item,
                    &mut basket,
                    regime,
                    product,
                    class,
                    placed,
                    &shared,
                    None,
                    prefer,
                    postcode,
                )?;
                note(&test);
                automatic =
                    lower_path(automatic, test.path.filter(|path| !path.applied.is_empty()));
                for id in running.keys() {
                    let Some((rule, input)) = announced.get(id).copied() else {
                        continue;
                    };
                    if !rule.is_automatic() {
                        let mut rules = shared.clone();
                        rules.push(input.clone());
                        let prefer = preferred(id, &item.state);
                        let test = self.test_path(
                            moment,
                            item,
                            &mut basket,
                            regime,
                            product,
                            class,
                            placed,
                            &rules,
                            Some(*id),
                            prefer,
                            postcode,
                        )?;
                        note(&test);
                        let applies = |path: &Path| path.applied.iter().any(|(rule, _)| rule == id);
                        let path = lower_path(codes.remove(id), test.path.filter(applies));
                        codes.extend(path.map(|path| (*id, path)));
                    }
                    // One unit stays below the minimum: several units can still use the offer, so
                    // its reference is needed although no unit price is announced.
                    let units = moment.context.minor_units;
                    if rule
                        .conditions
                        .min_subtotal
                        .is_some_and(|min| amount < round_currency(min, units))
                    {
                        let mut rules = shared.clone();
                        rules.retain(|other| other.rule_id != *id);
                        let mut relaxed = input.clone();
                        relaxed.conditions.min_subtotal = None;
                        rules.push(relaxed);
                        let coupon = (!rule.is_automatic()).then_some(*id);
                        let mut test = self.test_path(
                            moment,
                            item,
                            &mut basket,
                            regime,
                            product,
                            class,
                            placed,
                            &rules,
                            coupon,
                            None,
                            postcode,
                        )?;
                        test.reached.retain(|other, _| other == id);
                        note(&test);
                    }
                }
            }
            let lost: Vec<Uuid> = running
                .keys()
                .copied()
                .filter(|id| !reached.contains_key(id))
                .collect();
            if lost.is_empty() {
                for (id, offered) in reached {
                    if let Some(campaign) = item.state.rules.get_mut(&id) {
                        campaign.offered = Some(offered);
                        campaign.reason = None;
                        campaign.retry = None;
                        campaign.suspended = false;
                    }
                }
                break (automatic, codes);
            }
            let first_unpayable = lost
                .iter()
                .filter(|id| unpayable.contains(id))
                .min_by_key(|id| announced.get(id).map(|(_, input)| (input.priority, **id)))
                .copied();
            let (dropped, reason) = match first_unpayable {
                Some(id) => (vec![id], OfferBlock::NotPayable),
                None => (lost, OfferBlock::Priority),
            };
            for id in dropped {
                running.remove(&id);
                fresh.remove(&id);
                if let Some(campaign) = item.state.rules.get_mut(&id) {
                    end_launch(campaign, Some(reason), None);
                }
            }
        };

        let key = self.key(item);
        for (id, (window_start, source)) in fresh {
            let Some((campaign, reference)) = item.state.rules.get_mut(&id).zip(running.get(&id))
            else {
                continue;
            };
            let Some((_, input)) = announced.get(&id).copied() else {
                continue;
            };
            campaign.ordinal += 1;
            let launch = Launch {
                id: launch_id(key, id, campaign.generation, campaign.ordinal),
                at: moment.at,
                window_start,
                reference: *reference,
                source,
            };
            item.output.launches.push(NewLaunch {
                key,
                id: launch.id,
                rule_id: id,
                generation: campaign.generation,
                ordinal: campaign.ordinal,
                launched_at: Stamp(launch.at),
                window_start: Stamp(window_start),
                reference_amount: launch.reference,
                source_interval: source,
                input_revision: moment.revision,
                inherited_from: None,
            });
            let (low, high) = self.alone(&basket, input, *reference, prices)?;
            campaign.low = Some(low);
            campaign.high = Some(high);
            campaign.launch = Some(launch);
        }

        let launch_ids = |path: &Path| -> Vec<Uuid> {
            path.applied
                .iter()
                .filter_map(|(id, _)| Some(item.state.rules.get(id)?.launch.as_ref()?.id))
                .collect()
        };
        let mut desired = Vec::new();
        if let Some(path) = automatic {
            let launches = launch_ids(&path);
            desired.push((
                PathKind::Automatic,
                automatic_path(),
                path.amount,
                launches,
                path.witness,
            ));
        }
        for (id, path) in codes {
            let launches = launch_ids(&path);
            desired.push((PathKind::Code, id, path.amount, launches, path.witness));
        }
        Ok(desired)
    }

    fn basket(
        &self,
        moment: &Moment<'_>,
        country: &str,
        lines: Vec<PromotionLineInput>,
        requires_shipping: bool,
    ) -> Result<PromotionCalcInput, GelyanError> {
        Ok(PromotionCalcInput {
            currency: moment.context.currency()?,
            minor_units: moment.context.minor_units,
            locale: "fr-FR".to_owned(),
            requires_shipping,
            has_explicit_destination: true,
            destination_country: country.to_owned(),
            selected_shipping: None,
            raw_shipping_amount: Decimal::ZERO,
            lines,
            rules: Vec::new(),
            cart_coupon_rule_id: None,
            cart_coupon_code: None,
        })
    }

    /// Lowest and highest unit price the rule alone gives from `reference`, whatever its minimum.
    fn alone(
        &self,
        basket: &PromotionCalcInput,
        rule: &PromotionRuleInput,
        reference: Decimal,
        prices: &[PlacedPrice],
    ) -> Result<(Decimal, Decimal), GelyanError> {
        let mut input = basket.clone();
        let mut rule = rule.clone();
        rule.conditions.min_subtotal = None;
        input.lines.truncate(1);
        input.lines[0].references = BTreeMap::from([(
            rule.rule_id,
            LineReference::Frozen {
                launch_id: rule.rule_id,
                unit_amount: reference,
            },
        )]);
        input.rules = vec![rule];
        let mut bounds: Option<(Decimal, Decimal)> = None;
        for placed in prices {
            input.lines[0].eff_unit_price = placed.price.amount;
            input.lines[0].raw_line_total = placed.price.amount;
            let out = evaluate_cart_promotions(&input)?;
            let amount = placed.price.amount - out.line_discounts[0];
            bounds = Some(bounds.map_or((amount, amount), |(low, high)| {
                (low.min(amount), high.max(amount))
            }));
        }
        bounds.ok_or_else(|| internal("announced rule without a unit price"))
    }

    /// Run the cart engine on one unit, over every route.
    #[expect(
        clippy::too_many_arguments,
        reason = "private helper of one evaluation step"
    )]
    fn test_path(
        &mut self,
        moment: &Moment<'_>,
        item: &mut Work,
        basket: &mut PromotionCalcInput,
        regime: &Regime,
        product: &ProductFact,
        class: &str,
        placed: &PlacedPrice,
        rules: &[PromotionRuleInput],
        coupon: Option<Uuid>,
        prefer: Option<String>,
        postcode: &'static str,
    ) -> Result<PathTest, GelyanError> {
        let price = placed.price;
        basket.rules = rules.to_vec();
        basket.cart_coupon_rule_id = coupon;
        basket.cart_coupon_code = coupon.map(|_| SAMPLE_CODE.to_owned());
        let country = basket.destination_country.clone();
        let delivered = needs_delivery(product);
        let weight = if delivered { product.weight } else { Some(0) };
        let Some(weight) = weight.filter(|w| !delivered || *w > 0) else {
            return blocked_route(basket);
        };
        let shipment = Shipment {
            country,
            postcode,
            subtotal: quoted_subtotal(moment.context, &[price]),
            weight,
            delivered,
            items: 1,
        };
        let routes = self.scan_routes(moment, placed.stores(), shipment)?;
        // Nobody can be delivered or pay one unit: the rules that would apply announce nothing,
        // unless they make the line free. It then only exists beside a paid one, and that basket
        // may be large enough for the carrier (review P14I-071). A country nobody serves has no
        // recorded price to announce a reduction from, so it is never searched here.
        let mut test = if routes.found.is_empty() {
            let test = blocked_route(basket)?;
            if !routes.payable || test.unpaid != Some(Decimal::ZERO) {
                return Ok(test);
            }
            test
        } else {
            run_routes(basket, &routes.found, "route", prefer.as_deref())?
        };
        if test.unproven().next().is_none() {
            return Ok(test);
        }

        // The line is free: prove it with an ordinary product in the same basket. What that
        // product costs beside the line is what the cart would charge: every rule in force that
        // reaches it, with the prior prices its own announced offers have at this instant
        // (reviews P14I-001, P14I-056, P14I-065).
        let mut dependent: Vec<Companion<'a>> = Vec::new();
        for id in self.env.companions {
            for companion in self.companions(
                moment, item.group, basket, regime, class, *id, coupon, placed,
            )? {
                item.witnesses.insert(*id);
                if companion.announced {
                    dependent.push(companion);
                    continue;
                }
                let paired = self.pair(
                    moment,
                    basket,
                    (product, price),
                    &companion,
                    &BTreeMap::new(),
                    postcode,
                    prefer.as_deref(),
                )?;
                if paired.proves(&test) {
                    test.prove_with(paired);
                    return Ok(test);
                }
            }
        }
        // The announced offers of the other candidates depend on their own history, which is only
        // read at one level: while a companion is traced for another product, a basket that would
        // need the offers of a third one proves nothing (review P14I-056).
        if self.memo.is_none() {
            item.unresolved |= !dependent.is_empty();
        } else {
            // Those that stay payable once their offers run come first: the others only help while
            // their offers are blocked, and a bounded number of them is traced.
            let mut unlikely = Vec::new();
            let mut ordered = Vec::new();
            for companion in dependent {
                let running = companion.announced_at(companion.price);
                let paired = self.pair(
                    moment,
                    basket,
                    (product, price),
                    &companion,
                    &running,
                    postcode,
                    prefer.as_deref(),
                )?;
                if paired.proves(&test) {
                    ordered.push(companion);
                } else {
                    unlikely.push(companion);
                }
            }
            unlikely.truncate(MAX_TRACED_FREE_COMPANIONS);
            ordered.append(&mut unlikely);
            for companion in ordered {
                let Some(trace) = self.trace(companion.id)? else {
                    continue;
                };
                let key = (item.market, item.group);
                item.witnesses.extend(trace.witnesses(key));
                // Every state the history allows must keep the tested path and leave something to
                // pay.
                let mut proven: Option<PathTest> = None;
                for references in trace.references(key, moment.at, &companion.rules) {
                    let paired = self.pair(
                        moment,
                        basket,
                        (product, price),
                        &companion,
                        &references,
                        postcode,
                        prefer.as_deref(),
                    )?;
                    if !paired.proves(&test) {
                        proven = None;
                        break;
                    }
                    proven.get_or_insert(paired);
                }
                if let Some(paired) = proven {
                    test.prove_with(paired);
                    return Ok(test);
                }
            }
        }
        item.witnesses.insert(ANY_PRODUCT);
        item.output.lacking = true;
        Ok(test)
    }

    /// Product `id` as the possible paid companion of a free line, when a shopper of `group` can
    /// buy it at this instant in one of the stores and at one of the addresses of `placed`: a cart
    /// belongs to one store (review P14I-084). One candidate for each price it has there.
    #[expect(
        clippy::too_many_arguments,
        reason = "private helper of one evaluation step"
    )]
    fn companions(
        &self,
        moment: &Moment<'_>,
        group: Uuid,
        basket: &PromotionCalcInput,
        regime: &Regime,
        class: &str,
        id: Uuid,
        coupon: Option<Uuid>,
        placed: &PlacedPrice,
    ) -> Result<Vec<Companion<'a>>, GelyanError> {
        if id == self.product {
            return Ok(Vec::new());
        }
        let env = self.env;
        let Some(product) = env
            .history
            .products
            .get(&id)
            .and_then(|v| v.at(moment.revision))
        else {
            return Ok(Vec::new());
        };
        let deliverable = !needs_delivery(product) || product.weight.is_some_and(|w| w > 0);
        if !deliverable || product.stock != Availability::Available {
            return Ok(Vec::new());
        }
        let prices = shelf_prices(
            moment.context,
            moment.tax,
            product,
            class,
            regime,
            &published_stores(moment.context, Some(product)),
            moment.at,
        );
        let shared: Vec<PlacedPrice> = prices
            .into_iter()
            .filter(|other| other.price.amount > Decimal::ZERO)
            .map(|other| PlacedPrice {
                places: &other.places & &placed.places,
                ..other
            })
            .filter(|other| !other.places.is_empty())
            .collect();
        let Some(first) = shared.first() else {
            return Ok(Vec::new());
        };
        // The rules in force at this instant, read from the history: a rule recorded later never
        // removes a companion from an earlier instant (review P14I-039). A path holds one code at
        // most (decision 20): the rules of another code can never apply in it (review P14I-049).
        // Neither can those of another destination (review P14I-057).
        let line = unit_line(id, product, first.price);
        let mut rules = Vec::new();
        for (rule_id, versions) in &env.history.rules {
            let Some(rule) = versions.at(moment.revision) else {
                continue;
            };
            let relevant = rule.period().contains(moment.at)
                && (rule.is_announced() && !product.perishable
                    || !rule.is_announced() && rule.is_automatic())
                && (rule.is_automatic() || coupon == Some(*rule_id))
                && rule.targets(&basket.destination_country)
                && rule.groups.contains(&group)
                && rule_covers(rule, id, product)
                && line_matches_conditions(&line, &rule.conditions);
            if relevant {
                rules.push((rule, rule_input(*rule_id, rule, moment.at)?));
            }
        }
        Ok(shared
            .iter()
            .map(|other| Companion {
                id,
                product,
                price: other.price,
                stores: other.stores(),
                line: unit_line(id, product, other.price),
                announced: rules.iter().any(|(rule, _)| rule.is_announced()),
                rules: rules.clone(),
            })
            .collect())
    }

    /// Run the cart engine on the free line and one unit of `companion`, whose announced offers
    /// have the given prior prices.
    #[expect(
        clippy::too_many_arguments,
        reason = "private helper of one evaluation step"
    )]
    fn pair(
        &mut self,
        moment: &Moment<'_>,
        basket: &PromotionCalcInput,
        (product, price): (&ProductFact, ShelfPrice),
        companion: &Companion<'_>,
        references: &BTreeMap<Uuid, Decimal>,
        postcode: &'static str,
        prefer: Option<&str>,
    ) -> Result<PathTest, GelyanError> {
        let delivered = needs_delivery(product) || needs_delivery(companion.product);
        let weight = [product, companion.product]
            .iter()
            .filter(|p| needs_delivery(p))
            .try_fold(0_i64, |sum, p| Some(sum + p.weight.filter(|w| *w > 0)?));
        let Some(weight) = weight else {
            return Ok(PathTest::default());
        };
        let routes = self.routes(
            moment,
            companion.stores.clone(),
            Shipment {
                country: basket.destination_country.clone(),
                postcode,
                subtotal: quoted_subtotal(moment.context, &[price, companion.price]),
                weight,
                delivered,
                items: 2,
            },
        )?;
        if routes.is_empty() {
            return Ok(PathTest::default());
        }
        let mut pair = basket.clone();
        pair.requires_shipping = delivered;
        let mut line = companion.line.clone();
        line.references = references
            .iter()
            .map(|(rule, unit_amount)| {
                let reference = LineReference::Frozen {
                    launch_id: *rule,
                    unit_amount: *unit_amount,
                };
                (*rule, reference)
            })
            .collect();
        pair.lines.push(line);
        for (_, input) in &companion.rules {
            if !pair.rules.iter().any(|r| r.rule_id == input.rule_id) {
                pair.rules.push(input.clone());
            }
        }
        let mut paired = run_routes(&pair, &routes, "companion", prefer)?;
        if let Some(path) = &mut paired.path {
            path.witness.key = companion.id.to_string();
        }
        Ok(paired)
    }

    /// What the announced offers of another product were over the evaluated period, or `None` when
    /// no announced rule ever reaches it. Read once per batch.
    fn trace(&mut self, id: Uuid) -> Result<Option<Rc<Trace>>, GelyanError> {
        let Some(memo) = self.memo.as_deref_mut() else {
            return Ok(None);
        };
        if let Some(trace) = memo.traces.get(&id) {
            return Ok(trace.clone());
        }
        let trace = if announced_ever(self.env.history, id) {
            Some(Rc::new(Trace::of(self.env, id)?))
        } else {
            None
        };
        memo.traces.insert(id, trace.clone());
        Ok(trace)
    }

    /// Whether one unit could be ordered in the destination of `token` at this instant:
    /// `Some(false)` when the recorded settings leave no payment method or no carrier for it,
    /// `None` when a module cannot tell (review P14I-041).
    fn orderable(
        &mut self,
        moment: &Moment<'_>,
        product: &ProductFact,
        placed: &PlacedPrice,
        token: &str,
    ) -> Result<Option<bool>, GelyanError> {
        let (country, postcode) = sample_address(token);
        let delivered = needs_delivery(product);
        let weight = if delivered { product.weight } else { Some(0) };
        let Some(weight) = weight.filter(|w| !delivered || *w > 0) else {
            return Ok(Some(false));
        };
        let routes = self.scan_routes(
            moment,
            placed.stores(),
            Shipment {
                country: country.to_owned(),
                postcode,
                subtotal: quoted_subtotal(moment.context, &[placed.price]),
                weight,
                delivered,
                items: 1,
            },
        )?;
        Ok(if !routes.found.is_empty() {
            Some(true)
        } else if routes.unknown {
            None
        } else {
            Some(false)
        })
    }

    /// Delivery and payment routes of a basket in one of `stores`, under the recorded settings.
    fn routes(
        &mut self,
        moment: &Moment<'_>,
        stores: Vec<Uuid>,
        shipment: Shipment,
    ) -> Result<Vec<Route>, GelyanError> {
        Ok(self.scan_routes(moment, stores, shipment)?.found)
    }

    /// [`Self::routes`], with whether a module could not tell.
    fn scan_routes(
        &mut self,
        moment: &Moment<'_>,
        stores: Vec<Uuid>,
        shipment: Shipment,
    ) -> Result<Routes, GelyanError> {
        let cache_key = (moment.revision, stores, shipment);
        if let Some(routes) = self.routes.get(&cache_key) {
            return Ok(routes.clone());
        }
        let Shipment {
            country,
            postcode,
            subtotal,
            weight,
            delivered,
            items,
        } = cache_key.2.clone();
        let country = country.as_str();
        let env = self.env;
        let flags = moment.context.country(country);
        let currency = moment.context.currency()?;
        let mut routes = Vec::new();
        let mut unknown = false;
        let mut payable = false;
        for store in &cache_key.1 {
            let answers: Vec<Option<bool>> = env
                .payments
                .iter()
                .map(|provider| {
                    provider.is_enabled_in_record(&moment.settings.modules, env.channel_id, *store)
                })
                .collect();
            let provider = env
                .payments
                .iter()
                .zip(&answers)
                .find(|(_, answer)| **answer == Some(true))
                .map(|(provider, _)| provider);
            let Some(provider) = provider else {
                unknown |= answers.contains(&None);
                continue;
            };
            payable = true;
            if !delivered {
                routes.push(Route {
                    key: format!("virtual:{}", provider.code()),
                    method: None,
                    amount: Decimal::ZERO,
                });
                continue;
            }
            let request = ShippingRateRequest {
                channel_id: env.channel_id,
                store_id: *store,
                store_locale: "fr-FR".to_owned(),
                destination_country: country.to_owned(),
                // The sample postcode of the destination: carriers see the territory the cart
                // resolves for a real address there (review P14I-005).
                destination_postcode: (!postcode.is_empty()).then(|| postcode.to_owned()),
                destination_is_eu_member: flags.is_some_and(|c| c.eu_member),
                destination_is_eu_vat_territory: crate::tax::resolve_vat_territory(
                    country,
                    postcode,
                    true,
                    flags.is_some_and(|c| c.eu_vat),
                )
                .is_inside_eu_vat(),
                currency,
                currency_minor_units: moment.context.minor_units,
                subtotal_excl_tax: subtotal.excl,
                subtotal_incl_tax: subtotal.incl,
                total_weight_grams: weight,
                item_count: items,
                channel_tax_included: moment.context.tax_included,
            };
            for carrier in env.carriers {
                let Some(quotes) =
                    carrier.quote_rates_in_record(&moment.settings.modules, &request)
                else {
                    unknown = true;
                    continue;
                };
                routes.extend(quotes.into_iter().map(|quote| Route {
                    key: format!(
                        "{}:{}:{}",
                        quote.carrier_code,
                        quote.method_code,
                        provider.code()
                    ),
                    method: Some((quote.carrier_code, quote.method_code)),
                    amount: quote.amount.amount,
                }));
            }
        }
        routes.sort_by(|a, b| a.key.cmp(&b.key).then(b.amount.cmp(&a.amount)));
        routes.dedup_by(|a, b| a.key == b.key);
        let routes = Routes {
            found: routes,
            unknown,
            payable,
        };
        self.routes.insert(cache_key, routes.clone());
        Ok(routes)
    }

    /// Lowest public price of the 30 days before `moment`, if those days are proven (decision 9).
    fn proof(&self, moment: &Moment<'_>, market: &Market) -> Result<Proof, GelyanError> {
        let past: Vec<&Recorded> = self
            .recorded
            .iter()
            .filter(|r| market.history.contains(&r.market))
            .collect();
        prove(
            &past,
            moment.at,
            self.env.healthy.then_some(self.env.trusted_since),
            &moment.context.timezone,
        )
    }

    /// Close the paths that changed and open the new ones.
    fn apply_paths(&mut self, item: &mut Work, moment: &Moment<'_>, desired: Vec<DesiredPath>) {
        let key = self.key(item);
        let keeps = |open: &OpenPath| {
            desired.iter().any(|(_, _, amount, launches, witness)| {
                open.amount == *amount && open.launches == *launches && open.witness == *witness
            })
        };
        let wanted: BTreeSet<Uuid> = desired.iter().map(|d| d.1).collect();
        let stale: Vec<Uuid> = item
            .state
            .open
            .iter()
            .filter(|(path, open)| !wanted.contains(path) || !keeps(open))
            .map(|(path, _)| *path)
            .collect();
        for path in stale {
            let Some(open) = item.state.open.remove(&path) else {
                continue;
            };
            if let Some(recorded) = self.recorded.iter_mut().find(|r| r.id == open.id) {
                recorded.to = Some(moment.at);
            }
            match item.output.intervals.iter_mut().find(|i| i.id == open.id) {
                Some(fresh) => fresh.ends_at = Some(Stamp(moment.at)),
                None => item.output.closes.push(Close {
                    key,
                    interval_id: open.id,
                    ends_at: Stamp(moment.at),
                }),
            }
        }
        for (kind, path, amount, launches, witness) in desired {
            if item.state.open.contains_key(&path) {
                continue;
            }
            let id = stable_id(&[
                &"interval",
                &key.market_id,
                &key.product_id,
                &key.customer_group_id,
                &path,
                &moment.at,
            ]);
            self.recorded.push(Recorded {
                id,
                market: item.market,
                from: moment.at,
                to: None,
                amount,
                proven: witness.kind != UNCERTAIN,
            });
            item.output.intervals.push(NewInterval {
                key,
                id,
                path_id: path,
                path_kind: kind,
                starts_at: Stamp(moment.at),
                ends_at: None,
                unit_amount: amount,
                witness_kind: witness.kind.clone(),
                witness_key: witness.key.clone(),
                input_revision: moment.revision,
            });
            for (position, launch_id) in launches.iter().enumerate() {
                item.output.links.push(Link {
                    key,
                    interval_id: id,
                    position,
                    launch_id: *launch_id,
                });
            }
            item.state.open.insert(
                path,
                OpenPath {
                    id,
                    kind,
                    from: moment.at,
                    amount,
                    launches,
                    witness,
                },
            );
        }
    }
}

/// Lowest of the prices recorded in the 30 days before `at`, if those days are proven.
/// `trusted_since` is `None` while the history of the channel is blocked.
pub(super) fn prove(
    recorded: &[&Recorded],
    at: i64,
    trusted_since: Option<i64>,
    timezone: &str,
) -> Result<Proof, GelyanError> {
    let missing = |reason, retry: Option<i64>| Proof::Missing { reason, retry };
    let Some(trusted_since) = trusted_since else {
        return Ok(missing(OfferBlock::Coverage, None));
    };
    let covered = coverage_at(trusted_since, timezone)?;
    if at < covered {
        return Ok(missing(OfferBlock::Coverage, Some(covered)));
    }
    let start = window_start(at, timezone)?;
    let past: Vec<&Recorded> = recorded.iter().copied().filter(|r| r.from < at).collect();
    // Start of the current publication, ignoring interruptions shorter than the window.
    let mut since = at;
    loop {
        let reach = window_start(since, timezone)?;
        let earlier = past
            .iter()
            .filter(|r| r.from < since && r.to.is_none_or(|to| to > reach))
            .map(|r| r.from)
            .min();
        match earlier {
            Some(from) if from > start => since = from,
            Some(from) => {
                since = from;
                break;
            }
            None => break,
        }
    }
    if since > start {
        let retry = window_clears(since, timezone)?;
        return Ok(missing(OfferBlock::Coverage, Some(retry)));
    }
    let lowest = past
        .iter()
        .filter(|r| r.proven && r.to.is_none_or(|to| to > start))
        .min_by_key(|r| (r.amount, r.from, r.id));
    let Some(lowest) = lowest else {
        return Ok(missing(OfferBlock::Coverage, None));
    };
    // A lower price nobody could confirm as orderable leaves the minimum unknown (review
    // P14I-047): the reference waits until that price leaves the window, or for ever while it
    // lasts. A higher one changes nothing.
    let unproven = past
        .iter()
        .filter(|r| !r.proven && r.amount < lowest.amount && r.to.is_none_or(|to| to > start))
        .map(|r| r.to)
        .try_fold(None, |last: Option<i64>, to| {
            to.map(|to| Some(last.map_or(to, |last| last.max(to))))
        });
    match unproven {
        None => return Ok(missing(OfferBlock::Coverage, None)),
        Some(Some(until)) => {
            return Ok(missing(
                OfferBlock::Coverage,
                Some(window_clears(until, timezone)?),
            ));
        }
        Some(None) => {}
    }
    if lowest.amount <= Decimal::ZERO {
        // A free unit cannot be reduced again before it leaves the window.
        let free_until = past
            .iter()
            .filter(|r| r.amount <= Decimal::ZERO && r.to.is_none_or(|to| to > start))
            .map(|r| r.to)
            .try_fold(0_i64, |last, to| Some(last.max(to?)));
        let retry = match free_until {
            Some(until) => Some(window_clears(until, timezone)?),
            None => None,
        };
        return Ok(missing(OfferBlock::NotPayable, retry));
    }
    Ok(Proof::Found {
        window_start: start,
        reference: lowest.amount,
        source: lowest.id,
    })
}

/// The path that gives the lower price; the first one when they are equal.
fn lower_path(first: Option<Path>, second: Option<Path>) -> Option<Path> {
    match (first, second) {
        (Some(first), Some(second)) if second.amount < first.amount => Some(second),
        (first, second) => first.or(second),
    }
}

type DesiredPath = (PathKind, Uuid, Decimal, Vec<Uuid>, Witness);

fn automatic_path() -> Uuid {
    stable_id(&[&"path", &"automatic"])
}

fn launch_id(key: KeyRef, rule: Uuid, generation: i64, ordinal: i32) -> Uuid {
    stable_id(&[
        &"launch",
        &key.market_id,
        &key.product_id,
        &key.customer_group_id,
        &rule,
        &generation,
        &ordinal,
    ])
}

fn end_launch(campaign: &mut Campaign, reason: Option<OfferBlock>, retry: Option<i64>) {
    campaign.launch = None;
    campaign.suspended = false;
    campaign.low = None;
    campaign.high = None;
    campaign.offered = None;
    campaign.reason = reason;
    campaign.retry = retry;
}

fn rule_input(id: Uuid, rule: &RuleFact, at: i64) -> Result<PromotionRuleInput, GelyanError> {
    let created = instant(rule.created)?;
    Ok(PromotionRuleInput {
        rule_id: id,
        label: String::new(),
        priority: rule.priority,
        created_at: created,
        updated_at: created,
        stop_further_rules: rule.stop,
        announcement: Announcement::Public,
        is_announced: rule.is_announced(),
        generation: rule.generation,
        action: parse_rule_action(
            RuleActionType::parse(&rule.action)?,
            rule.value_at(at),
            rule.max_units,
            rule.ship,
            &rule.methods,
        )?,
        conditions: rule.conditions.clone(),
        coupon_id: None,
        coupon_code: None,
        uses_per_customer: None,
        uses_per_guest_email: None,
    })
}

/// What carriers are asked to quote for one unit of each product: the request the cart builds.
fn quoted_subtotal(context: &ContextFact, prices: &[ShelfPrice]) -> QuotedSubtotal {
    let mut subtotal = QuotedSubtotal::default();
    for price in prices {
        let (amount, included) = price.quoted;
        subtotal.add(round_currency(amount, context.minor_units), included);
    }
    subtotal.on_channel_basis(context.tax_included, context.minor_units)
}

/// Replay the basket where no route takes it: whatever applies announces nothing.
fn blocked_route(basket: &PromotionCalcInput) -> Result<PathTest, GelyanError> {
    let nowhere = Route {
        key: String::new(),
        method: None,
        amount: Decimal::ZERO,
    };
    let test = run_routes(basket, &[nowhere], "", None)?;
    Ok(PathTest {
        unpaid: test.unpaid.or(test.path.map(|path| path.amount)),
        unpayable: test
            .unpayable
            .into_iter()
            .chain(test.reached.into_keys())
            .collect(),
        ..PathTest::default()
    })
}

/// Replay the basket over the routes and keep the lowest price somebody can pay.
fn run_routes(
    basket: &PromotionCalcInput,
    routes: &[Route],
    witness_kind: &str,
    prefer: Option<&str>,
) -> Result<PathTest, GelyanError> {
    // Without a rule on the delivery method, only the delivery amount can matter.
    let by_method = basket
        .rules
        .iter()
        .any(|rule| matches!(rule.action, RuleAction::FreeShipping { .. }));
    let single: Vec<&Route> = if by_method {
        routes.iter().collect()
    } else {
        routes
            .iter()
            .find(|route| route.amount > Decimal::ZERO && Some(route.key.as_str()) == prefer)
            .or_else(|| {
                routes
                    .iter()
                    .max_by(|a, b| a.amount.cmp(&b.amount).then(b.key.cmp(&a.key)))
            })
            .into_iter()
            .collect()
    };
    let mut test = PathTest::default();
    let mut input = basket.clone();
    for route in single {
        input.selected_shipping = route.method.clone();
        input.raw_shipping_amount = route.amount;
        let out = evaluate_cart_promotions(&input)?;
        let first = input.lines[0].item_id;
        let applied: Vec<(Uuid, Decimal)> = out
            .applied_rules
            .iter()
            .filter_map(|rule| {
                let share = rule.line_shares.iter().find(|s| s.item_id == first)?;
                let reference = share.reference.as_ref()?;
                Some((rule.rule_id, reference.resulting_line_amount.amount))
            })
            .collect();
        let reductions: Decimal = out
            .applied_rules
            .iter()
            .flat_map(|rule| &rule.line_shares)
            .filter(|share| share.item_id == first && share.reference.is_some())
            .map(|share| share.amount.amount)
            .sum();
        let merchandise: Decimal = input
            .lines
            .iter()
            .zip(&out.line_discounts)
            .map(|(line, discount)| line.raw_line_total - *discount)
            .sum();
        if merchandise + route.amount - out.shipping_discount <= Decimal::ZERO {
            test.unpayable.extend(applied.iter().map(|(id, _)| *id));
            let amount = input.lines[0].raw_line_total - reductions;
            test.unpaid = Some(test.unpaid.map_or(amount, |low| low.min(amount)));
            continue;
        }
        for (id, amount) in &applied {
            test.reached.entry(*id).or_insert(*amount);
        }
        let amount = input.lines[0].raw_line_total - reductions;
        let better = test.path.as_ref().is_none_or(|path| {
            amount < path.amount || (amount == path.amount && Some(route.key.as_str()) == prefer)
        });
        if better {
            test.path = Some(Path {
                amount,
                applied,
                witness: Witness {
                    kind: witness_kind.to_owned(),
                    key: route.key.clone(),
                },
            });
        }
    }
    Ok(test)
}

#[cfg(test)]
mod tests {
    use time::OffsetDateTime;
    use time::macros::datetime;

    use super::super::facts::{coverage_at, micros, window_clears, window_start};
    use super::*;

    macro_rules! dec {
        ($($t:tt)+) => {
            stringify!($($t)+).parse::<Decimal>().unwrap()
        };
    }

    const PARIS: &str = "Europe/Paris";

    fn at(t: OffsetDateTime) -> i64 {
        micros(t)
    }

    fn recorded(from: OffsetDateTime, to: Option<OffsetDateTime>, amount: Decimal) -> Recorded {
        Recorded {
            id: Uuid::now_v7(),
            market: Uuid::nil(),
            from: at(from),
            to: to.map(at),
            amount,
            proven: true,
        }
    }

    fn reference(rows: &[Recorded], now: OffsetDateTime, since: OffsetDateTime) -> Option<Decimal> {
        let rows: Vec<&Recorded> = rows.iter().collect();
        match prove(&rows, at(now), Some(at(since)), PARIS).expect("proof") {
            Proof::Found { reference, .. } => Some(reference),
            Proof::Missing { .. } => None,
        }
    }

    /// P14I-047: a price nobody could confirm as orderable never proves a reference. Lower than the
    /// proven minimum, it leaves the minimum unknown until it leaves the window; higher, it changes
    /// nothing.
    /// P14I-061: first instant whose window leaves out an episode that ended at `end`: the one
    /// before still reaches it.
    fn clears(end: OffsetDateTime, expected: OffsetDateTime) {
        let found = window_clears(at(end), PARIS).unwrap();
        assert_eq!(instant(found).unwrap(), expected, "episode until {end}");
        assert!(window_start(found, PARIS).unwrap() >= at(end));
        assert!(window_start(found - 1, PARIS).unwrap() < at(end));
        // No earlier instant would do.
        for minutes in 1..=(26 * 60) {
            assert!(window_start(found - minutes * 60_000_000, PARIS).unwrap() < at(end));
        }
    }

    #[test]
    fn a_window_clears_at_the_first_real_instant() {
        clears(
            datetime!(2027-01-10 09:00 UTC),
            datetime!(2027-02-09 09:00 UTC),
        );
        // 26 February 02:40 in Paris: 28 March has no 02:40, the clocks go from 02:00 to 03:00.
        clears(
            datetime!(2027-02-26 01:40 UTC),
            datetime!(2027-03-28 01:00 UTC),
        );
        clears(
            datetime!(2027-02-26 01:00 UTC),
            datetime!(2027-03-28 01:00 UTC),
        );
        clears(
            datetime!(2027-02-26 00:59:59.999999 UTC),
            datetime!(2027-03-28 00:59:59.999999 UTC),
        );
        clears(
            datetime!(2027-02-26 02:00 UTC),
            datetime!(2027-03-28 01:00 UTC),
        );
        clears(
            datetime!(2027-02-26 02:01 UTC),
            datetime!(2027-03-28 01:01 UTC),
        );
        // 1 October 02:40 in Paris: 31 October has two of them, the first one is enough.
        clears(
            datetime!(2027-10-01 00:40 UTC),
            datetime!(2027-10-31 00:40 UTC),
        );
        clears(
            datetime!(2027-10-01 01:00 UTC),
            datetime!(2027-10-31 02:00 UTC),
        );
        // The episode itself ended in the repeated hour of 31 October, the first then the second.
        clears(
            datetime!(2027-10-31 00:40 UTC),
            datetime!(2027-11-30 01:40 UTC),
        );
        clears(
            datetime!(2027-10-31 01:40 UTC),
            datetime!(2027-11-30 02:00 UTC),
        );
        // Or right after the hour 28 March never had.
        clears(
            datetime!(2027-03-28 01:00 UTC),
            datetime!(2027-04-27 00:00 UTC),
        );
        clears(
            datetime!(2027-03-28 01:10 UTC),
            datetime!(2027-04-27 00:10 UTC),
        );
    }

    #[test]
    fn a7_an_unproven_price_never_proves_a_reference() {
        let since = datetime!(2026-01-01 00:00 UTC);
        let now = datetime!(2026-03-10 12:00 UTC);
        let unproven = |from, to, amount| Recorded {
            proven: false,
            ..recorded(from, to, amount)
        };
        let lower = vec![
            recorded(
                since,
                Some(datetime!(2026-02-20 00:00 UTC)),
                Decimal::from(100),
            ),
            unproven(
                datetime!(2026-02-20 00:00 UTC),
                Some(datetime!(2026-02-25 00:00 UTC)),
                Decimal::from(10),
            ),
            recorded(datetime!(2026-02-25 00:00 UTC), None, Decimal::from(100)),
        ];
        let rows: Vec<&Recorded> = lower.iter().collect();
        match prove(&rows, at(now), Some(at(since)), PARIS).expect("proof") {
            Proof::Missing { reason, retry } => {
                assert_eq!(reason, OfferBlock::Coverage);
                let retry = retry.expect("the dip leaves the window");
                assert!(
                    window_start(retry, PARIS).expect("window")
                        >= at(datetime!(2026-02-25 00:00 UTC))
                );
            }
            Proof::Found { reference, .. } => panic!("proved {reference}"),
        }
        assert_eq!(
            reference(&lower, datetime!(2026-03-28 12:00 UTC), since),
            Some(Decimal::from(100))
        );
        let higher = vec![
            recorded(since, None, Decimal::from(100)),
            unproven(datetime!(2026-02-20 00:00 UTC), None, Decimal::from(120)),
        ];
        assert_eq!(reference(&higher, now, since), Some(Decimal::from(100)));
        let open = vec![
            recorded(
                since,
                Some(datetime!(2026-03-01 00:00 UTC)),
                Decimal::from(100),
            ),
            unproven(datetime!(2026-03-01 00:00 UTC), None, Decimal::from(10)),
        ];
        assert_eq!(reference(&open, now, since), None);
        let alone = vec![unproven(since, None, Decimal::from(10))];
        assert_eq!(reference(&alone, now, since), None);
    }

    /// A23: the window keeps the local time across the spring and autumn clock changes.
    #[test]
    fn a23_window_keeps_local_time_across_clock_changes() {
        // 15 April 10:00 CEST → 16 March 10:00 CET: 30 days and one hour less in UTC.
        let spring = at(datetime!(2026-04-15 08:00 UTC));
        assert_eq!(
            window_start(spring, PARIS).expect("spring"),
            at(datetime!(2026-03-16 09:00 UTC))
        );
        // 15 November 10:00 CET → 16 October 10:00 CEST.
        let autumn = at(datetime!(2026-11-15 09:00 UTC));
        assert_eq!(
            window_start(autumn, PARIS).expect("autumn"),
            at(datetime!(2026-10-16 08:00 UTC))
        );
        for start in [spring, autumn, at(datetime!(2026-03-29 01:30 UTC))] {
            let clears = window_clears(start, PARIS).expect("clears");
            assert!(window_start(clears, PARIS).expect("window") >= start);
            assert!(window_start(clears - 900_000_000, PARIS).expect("window") < start);
        }
    }

    /// A23: coverage needs 30 complete local days, counted from the next local midnight.
    #[test]
    fn a23_coverage_counts_complete_local_days() {
        let midnight = at(datetime!(2026-03-01 23:00 UTC)); // 2 March 00:00 CET
        assert_eq!(
            coverage_at(midnight, PARIS).expect("midnight"),
            at(datetime!(2026-03-31 22:00 UTC)) // 1 April 00:00 CEST
        );
        let morning = at(datetime!(2026-03-02 07:00 UTC));
        assert_eq!(
            coverage_at(morning, PARIS).expect("morning"),
            at(datetime!(2026-04-01 22:00 UTC))
        );
    }

    /// A23: a price exactly at the window edge counts, one ending exactly there does not, and a
    /// short history is refused until it is covered.
    #[test]
    fn a23_exact_window_edges_and_short_history() {
        let now = datetime!(2026-06-30 10:00 UTC);
        let edge = datetime!(2026-05-31 10:00 UTC);
        let since = datetime!(2026-01-01 00:00 UTC);
        let ending_at_edge = [
            recorded(datetime!(2026-05-01 00:00 UTC), Some(edge), dec!(70)),
            recorded(edge, None, dec!(100)),
        ];
        assert_eq!(reference(&ending_at_edge, now, since), Some(dec!(100)));
        let starting_at_edge = [
            recorded(datetime!(2026-05-01 00:00 UTC), Some(edge), dec!(100)),
            recorded(edge, Some(datetime!(2026-06-01 00:00 UTC)), dec!(70)),
            recorded(datetime!(2026-06-01 00:00 UTC), None, dec!(100)),
        ];
        assert_eq!(reference(&starting_at_edge, now, since), Some(dec!(70)));

        let recent = datetime!(2026-06-20 00:00 UTC);
        let rows = [recorded(datetime!(2026-01-02 00:00 UTC), None, dec!(100))];
        let proof = prove(
            &rows.iter().collect::<Vec<_>>(),
            at(now),
            Some(at(recent)),
            PARIS,
        )
        .expect("short");
        assert!(matches!(
            proof,
            Proof::Missing {
                reason: OfferBlock::Coverage,
                retry: Some(_)
            }
        ));
        let proof = prove(&rows.iter().collect::<Vec<_>>(), at(now), None, PARIS).expect("none");
        assert!(matches!(
            proof,
            Proof::Missing {
                reason: OfferBlock::Coverage,
                retry: None
            }
        ));
    }

    /// A23: a product published again after more than 30 days off starts from its new history; an
    /// interruption shorter than the window keeps the older prices in the proof.
    #[test]
    fn a23_interrupted_publication() {
        let now = datetime!(2026-06-30 10:00 UTC);
        let since = datetime!(2026-01-01 00:00 UTC);
        let short_gap = [
            recorded(
                datetime!(2026-05-01 00:00 UTC),
                Some(datetime!(2026-06-10 00:00 UTC)),
                dec!(80),
            ),
            recorded(datetime!(2026-06-15 00:00 UTC), None, dec!(100)),
        ];
        assert_eq!(reference(&short_gap, now, since), Some(dec!(80)));
        let back = [recorded(datetime!(2026-06-15 00:00 UTC), None, dec!(100))];
        assert_eq!(
            reference(&back, now, since),
            None,
            "not published for 30 days yet"
        );
    }

    /// A18: a €0 in the window blocks any claim until it leaves the window.
    #[test]
    fn a18_free_unit_blocks_until_it_leaves_the_window() {
        let now = datetime!(2026-06-30 10:00 UTC);
        let since = datetime!(2026-01-01 00:00 UTC);
        let rows = [
            recorded(
                datetime!(2026-05-01 00:00 UTC),
                Some(datetime!(2026-06-20 00:00 UTC)),
                dec!(100),
            ),
            recorded(
                datetime!(2026-06-20 00:00 UTC),
                Some(datetime!(2026-06-21 00:00 UTC)),
                dec!(0),
            ),
            recorded(datetime!(2026-06-21 00:00 UTC), None, dec!(100)),
        ];
        let proof = prove(
            &rows.iter().collect::<Vec<_>>(),
            at(now),
            Some(at(since)),
            PARIS,
        )
        .expect("proof");
        let Proof::Missing {
            reason: OfferBlock::NotPayable,
            retry: Some(retry),
        } = proof
        else {
            panic!("a free unit must block the claim");
        };
        assert_eq!(
            retry,
            window_clears(at(datetime!(2026-06-21 00:00 UTC)), PARIS).expect("clears")
        );
    }

    fn key_in(market: Uuid) -> KeyOutput {
        KeyOutput {
            key: KeyRef {
                market_id: market,
                product_id: Uuid::nil(),
                customer_group_id: Uuid::now_v7(),
            },
            expected_revision: None,
            expected_through: None,
            applied_revision: 1,
            evaluated_through: Stamp(0),
            next_boundary: None,
            witness_ids: BTreeSet::new(),
            state: KeyState::default(),
            digest: String::new(),
        }
    }

    /// P14I-023: parts of at most `max_keys` keys, never splitting a market family; a family
    /// larger than the bound is alone in its part.
    #[test]
    fn a26_split_keeps_market_families_whole() {
        let (a, b, c) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        // `b` is in the history of `a`: one family of 3 keys; `c` alone with 2 keys.
        let family = |market: Uuid| if market == b { a } else { market };
        let mut output = Output::default();
        for market in [a, b, a, c, c] {
            output.keys.push(key_in(market));
        }
        let parts = output.split(3, family);
        assert_eq!(parts.len(), 2);
        let markets = |part: &Output| -> BTreeSet<Uuid> {
            part.keys.iter().map(|k| k.key.market_id).collect()
        };
        assert_eq!(markets(&parts[0]), BTreeSet::from([a, b]));
        assert_eq!(parts[0].key_count(), 3);
        assert_eq!(markets(&parts[1]), BTreeSet::from([c]));

        let mut big = Output::default();
        for market in [a, a, b, c] {
            big.keys.push(key_in(market));
        }
        let parts = big.split(2, family);
        assert_eq!(
            parts.iter().map(Output::key_count).collect::<Vec<_>>(),
            [3, 1]
        );

        let mut small = Output::default();
        small.keys.push(key_in(a));
        assert_eq!(small.split(2, family).len(), 1);
    }
}
