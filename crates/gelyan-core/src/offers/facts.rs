//! Recorded price inputs of one channel, read back as they were at each revision.

use std::collections::{BTreeMap, BTreeSet};

use gelyan_ext::{RecordedSetting, RecordedSettings};
use gelyan_types::{
    CurrencyCode, GelyanError, Scope, VatCategoryCode, round_currency,
    subtract_calendar_days_in_timezone,
};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use super::db_err;
use crate::cart::quoted_unit_price;
use crate::promotions::RuleConditions;
use crate::tax::{
    CONFIG_TAX_EU_CROSS_BORDER_POLICY, CONFIG_TAX_OSS_OPTED_IN, CORE_MODULE_ID, ChannelTaxSettings,
    EuCrossBorderPricingPolicy, ResolvedTaxRate, SellerTaxProfile, effective_unit_price,
    resolve_vat_territory, tax_rule_order,
};

/// Days of history behind an announced reduction (Art. L112-1-1).
const LOOKBACK_DAYS: i64 = 30;

pub(super) fn internal(message: impl Into<String>) -> GelyanError {
    GelyanError::Internal {
        message: message.into(),
    }
}

/// Microseconds since the epoch, the resolution of PostgreSQL.
pub(super) fn micros(at: OffsetDateTime) -> i64 {
    at.unix_timestamp() * 1_000_000 + i64::from(at.microsecond())
}

pub(super) fn instant(at: i64) -> Result<OffsetDateTime, GelyanError> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(at) * 1_000)
        .map_err(|err| internal(format!("price history instant out of range: {err}")))
}

/// Start of the comparison window of a reduction announced at `at`: same local time, 30 days before.
pub(super) fn window_start(at: i64, timezone: &str) -> Result<i64, GelyanError> {
    subtract_calendar_days_in_timezone(instant(at)?, LOOKBACK_DAYS, timezone)
        .map(micros)
        .map_err(|err| internal(err.to_string()))
}

/// First instant whose comparison window starts at or after `at`, by the conventions of
/// [`window_start`] on days when the clocks change (review P14I-061).
///
/// Between two breaks, the window moves exactly with the clock. A break is a clock change at the
/// instant itself, or an instant whose window starts at the edge of a missing or repeated hour. The
/// first solution is thus a break, or lies in the stretch after one.
pub(super) fn window_clears(at: i64, timezone: &str) -> Result<i64, GelyanError> {
    let day = jiff::SignedDuration::from_hours(24);
    let out_of_range = |err: jiff::Error| internal(err.to_string());
    let tz = jiff::tz::TimeZone::get(timezone).map_err(out_of_range)?;
    let end = jiff::Timestamp::from_microsecond(at).map_err(out_of_range)?;
    // Far enough on both sides for any clock change.
    let first = end + day * 28;
    let last = end + day * 32;
    let mut breaks = vec![first.as_microsecond()];
    breaks.extend(
        tz.following(first)
            .map(|change| change.timestamp())
            .take_while(|change| *change <= last)
            .map(jiff::Timestamp::as_microsecond),
    );
    for change in tz
        .following(end - day * 3)
        .map(|change| change.timestamp())
        .take_while(|change| *change <= end + day * 3)
    {
        let before = change - jiff::SignedDuration::from_nanos(1);
        for offset in [tz.to_offset(before), tz.to_offset(change)] {
            let local = offset
                .to_datetime(change)
                .checked_add(jiff::Span::new().days(LOOKBACK_DAYS))
                .map_err(out_of_range)?;
            let ambiguous = tz.to_ambiguous_timestamp(local);
            for instant in [ambiguous.earlier(), ambiguous.later()] {
                breaks.push(instant.map_err(out_of_range)?.as_microsecond());
            }
        }
    }
    breaks.retain(|instant| *instant >= first.as_microsecond());
    breaks.sort_unstable();
    for (index, start) in breaks.iter().enumerate() {
        let missing = at - window_start(*start, timezone)?;
        let candidate = start + missing.max(0);
        let next = breaks.get(index + 1).copied().unwrap_or(i64::MAX);
        if candidate < next && window_start(candidate, timezone)? >= at {
            return Ok(candidate);
        }
    }
    Err(internal("no comparison window starts after this instant"))
}

/// First instant preceded by 30 complete local days of recording (`cart_offer_coverage_at`).
pub(super) fn coverage_at(since: i64, timezone: &str) -> Result<i64, GelyanError> {
    let tz = jiff::tz::TimeZone::get(timezone).map_err(|err| internal(err.to_string()))?;
    let recorded =
        jiff::Timestamp::from_microsecond(since).map_err(|err| internal(err.to_string()))?;
    let local = tz.to_datetime(recorded);
    let midnight = local.date().at(0, 0, 0, 0);
    let extra = i64::from(midnight != local);
    let covered = midnight
        .checked_add(jiff::Span::new().days(LOOKBACK_DAYS + extra))
        .map_err(|err| internal(err.to_string()))?;
    tz.to_ambiguous_timestamp(covered)
        .compatible()
        .map(|at| at.as_microsecond())
        .map_err(|err| internal(err.to_string()))
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct GroupFact {
    pub id: Uuid,
    pub access: String,
    pub tax_class: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct CountryFact {
    pub code: String,
    pub eu_vat: bool,
    pub eu_member: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct ContextFact {
    pub active: bool,
    pub currency: String,
    pub minor_units: u32,
    pub tax_included: bool,
    pub country: String,
    pub timezone: String,
    pub vat_exempt: bool,
    pub stores: Vec<Uuid>,
    pub groups: Vec<GroupFact>,
    pub countries: Vec<CountryFact>,
}

impl ContextFact {
    pub fn currency(&self) -> Result<CurrencyCode, GelyanError> {
        crate::invoicing::parse_currency(&self.currency)
    }

    pub fn country(&self, code: &str) -> Option<&CountryFact> {
        self.countries.iter().find(|c| c.code == code)
    }
}

/// Half-open validity in microseconds. A missing bound is infinite.
///
/// Facts carry `from` and `to` as their own fields rather than a flattened `Period`: serde buffers
/// flattened fields through a type that holds floats, which Gelyan forbids.
#[derive(Debug, Clone, Copy)]
pub(super) struct Period {
    pub from: Option<i64>,
    pub to: Option<i64>,
}

impl Period {
    pub fn contains(self, at: i64) -> bool {
        self.from.is_none_or(|from| from <= at) && self.to.is_none_or(|to| at < to)
    }

    pub fn edges(self) -> impl Iterator<Item = i64> {
        self.from.into_iter().chain(self.to)
    }
}

macro_rules! validity {
    ($($fact:ty),+) => {
        $(impl $fact {
            pub fn period(&self) -> Period {
                Period { from: self.from, to: self.to }
            }
        })+
    };
}

validity!(TaxFact, PriceFact, StepFact, RuleFact);

#[derive(Debug, Clone, Deserialize)]
pub(super) struct TaxFact {
    pub id: Uuid,
    pub product: Uuid,
    pub customer: String,
    pub country: String,
    pub region: String,
    pub postcode: String,
    pub rate: Decimal,
    pub priority: i32,
    pub category: Option<String>,
    /// Start of the validity in microseconds, `None` for no start.
    pub from: Option<i64>,
    /// End of the validity in microseconds, excluded, `None` for no end.
    pub to: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct PriceFact {
    /// Start of the validity in microseconds, `None` for no start.
    pub from: Option<i64>,
    /// End of the validity in microseconds, excluded, `None` for no end.
    pub to: Option<i64>,
    pub amount: Decimal,
    pub incl: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Availability {
    Available,
    /// Held by an unpaid or unshipped order: it can come back.
    Reserved,
    Exhausted,
    /// No code was ever generated.
    None,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct ProductFact {
    pub sku: String,
    #[serde(rename = "type")]
    pub product_type: String,
    pub tax_class: Uuid,
    pub weight: Option<i64>,
    pub perishable: bool,
    /// Stores where the SKU can be bought, `None` for every store of the channel.
    pub stores: Option<Vec<Uuid>>,
    pub stock: Availability,
    pub categories: BTreeSet<Uuid>,
    pub options: BTreeMap<String, Vec<String>>,
    pub prices: Vec<PriceFact>,
    pub promotions: Vec<PriceFact>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct StepFact {
    /// Start of the validity in microseconds, `None` for no start.
    pub from: Option<i64>,
    /// End of the validity in microseconds, excluded, `None` for no end.
    pub to: Option<i64>,
    pub value: Decimal,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct RuleFact {
    /// Start of the validity in microseconds, `None` for no start.
    pub from: Option<i64>,
    /// End of the validity in microseconds, excluded, `None` for no end.
    pub to: Option<i64>,
    pub mode: String,
    pub class: String,
    pub priority: i32,
    pub created: i64,
    pub stop: bool,
    pub action: String,
    pub value: Decimal,
    pub max_units: Option<i32>,
    pub ship: bool,
    pub methods: Value,
    pub conditions: RuleConditions,
    pub generation: i64,
    pub groups: BTreeSet<Uuid>,
    pub availability: Availability,
    pub steps: Vec<StepFact>,
}

impl RuleFact {
    pub fn is_automatic(&self) -> bool {
        self.mode == "automatic"
    }

    pub fn is_announced(&self) -> bool {
        self.class == "announced"
    }

    pub fn value_at(&self, at: i64) -> Decimal {
        self.steps
            .iter()
            .find(|step| step.period().contains(at))
            .map_or(self.value, |step| step.value)
    }

    pub fn edges(&self) -> impl Iterator<Item = i64> + '_ {
        self.period()
            .edges()
            .chain(self.steps.iter().flat_map(|step| step.period().edges()))
    }

    pub fn targets(&self, country: &str) -> bool {
        let countries = &self.conditions.destination_countries;
        countries.is_empty() || countries.iter().any(|c| c.eq_ignore_ascii_case(country))
    }
}

/// Delivery, payment and tax settings at one revision.
#[derive(Debug, Clone, Default)]
pub(super) struct SettingsFact {
    pub modules: RecordedSettings,
}

impl SettingsFact {
    pub fn tax(&self, channel_id: Uuid, store_id: Uuid) -> ChannelTaxSettings {
        let values = self
            .modules
            .values(CORE_MODULE_ID, channel_id, Some(store_id));
        ChannelTaxSettings {
            oss_opted_in: values
                .get(CONFIG_TAX_OSS_OPTED_IN)
                .and_then(Value::as_bool)
                .unwrap_or(false),
            cross_border_policy: match values
                .get(CONFIG_TAX_EU_CROSS_BORDER_POLICY)
                .and_then(Value::as_str)
            {
                Some("fixed_net") => EuCrossBorderPricingPolicy::FixedNet,
                _ => EuCrossBorderPricingPolicy::FixedGross,
            },
        }
    }
}

/// Successive versions of one entity. `None` marks the revision that removed it.
#[derive(Debug, Clone)]
pub(super) struct Versions<T>(Vec<(i64, Option<T>)>);

impl<T> Default for Versions<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Versions<T> {
    pub fn at(&self, revision: i64) -> Option<&T> {
        let end = self.0.partition_point(|(from, _)| *from <= revision);
        self.0[..end].last().and_then(|(_, value)| value.as_ref())
    }

    /// Every version read.
    pub fn all(&self) -> impl Iterator<Item = &T> {
        self.0.iter().filter_map(|(_, value)| value.as_ref())
    }

    /// Revision of the first version that exists.
    pub fn first(&self) -> Option<i64> {
        self.0
            .iter()
            .find(|(_, value)| value.is_some())
            .map(|(from, _)| *from)
    }

    fn push(&mut self, from: i64, to: Option<i64>, value: T) {
        if self
            .0
            .last()
            .is_some_and(|(last, gap)| *last == from && gap.is_none())
        {
            self.0.pop();
        }
        self.0.push((from, Some(value)));
        if let Some(to) = to {
            self.0.push((to, None));
        }
    }
}

/// Everything the evaluator reads about a channel, from `floor` to `head`.
#[derive(Debug, Default)]
pub(super) struct History {
    /// Instant of every loaded revision.
    pub revisions: BTreeMap<i64, i64>,
    /// Products each loaded revision can affect. The nil UUID stands for all of them.
    pub scopes: BTreeMap<i64, BTreeSet<Uuid>>,
    pub context: Versions<ContextFact>,
    pub tax: Versions<Vec<TaxFact>>,
    pub settings: Versions<SettingsFact>,
    pub rules: BTreeMap<Uuid, Versions<RuleFact>>,
    pub products: BTreeMap<Uuid, Versions<ProductFact>>,
}

#[derive(sqlx::FromRow)]
struct FactRow {
    kind: String,
    entity_key: String,
    from_revision: i64,
    to_revision: Option<i64>,
    payload: Value,
}

/// Saved settings of one module at one revision, with the startup values it recorded.
type ModuleRecord = (Vec<RecordedSetting>, Option<Value>);

#[derive(Deserialize)]
struct SettingRow {
    scope: String,
    scope_id: Option<Uuid>,
    path: String,
    value: Option<Value>,
    set: bool,
}

fn decode<T: DeserializeOwned>(row: &FactRow) -> Result<T, GelyanError> {
    serde_json::from_value(row.payload.clone()).map_err(|err| {
        internal(format!(
            "unreadable price history fact {} {}: {err}",
            row.kind, row.entity_key
        ))
    })
}

fn key_uuid(row: &FactRow) -> Result<Uuid, GelyanError> {
    Uuid::parse_str(&row.entity_key).map_err(|err| internal(err.to_string()))
}

impl History {
    /// Load the versions in force from `floor` on, for the given products only.
    pub async fn load(
        conn: &mut PgConnection,
        channel_id: Uuid,
        floor: i64,
        head: i64,
        products: &[Uuid],
    ) -> Result<Self, GelyanError> {
        let mut history = Self::default();
        let revisions: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT revision, cart_offer_us(effective_at) FROM cart_offer_changes
             WHERE channel_id = $1 AND revision BETWEEN $2 AND $3 ORDER BY revision",
        )
        .bind(channel_id)
        .bind(floor)
        .bind(head)
        .fetch_all(&mut *conn)
        .await
        .map_err(db_err)?;
        history.revisions = revisions.into_iter().collect();

        let scopes: Vec<(i64, Uuid)> = sqlx::query_as(
            "SELECT revision, product_id FROM cart_offer_change_scopes
             WHERE channel_id = $1 AND revision BETWEEN $2 AND $3 AND product_id = ANY ($4)",
        )
        .bind(channel_id)
        .bind(floor)
        .bind(head)
        .bind(
            products
                .iter()
                .copied()
                .chain([Uuid::nil()])
                .collect::<Vec<_>>(),
        )
        .fetch_all(&mut *conn)
        .await
        .map_err(db_err)?;
        for (revision, product) in scopes {
            history.scopes.entry(revision).or_default().insert(product);
        }

        // The two arms keep to the open and closed indexes: closed versions older than the floor
        // are never read, however long the history is.
        let rows: Vec<FactRow> = sqlx::query_as(
            "SELECT kind, entity_key, from_revision, to_revision, payload FROM (
                 SELECT * FROM cart_offer_facts
                 WHERE channel_id = $1 AND to_revision IS NULL
                   AND (kind <> 'product' OR entity_key = ANY ($4))
                 UNION ALL
                 SELECT * FROM cart_offer_facts
                 WHERE channel_id = $1 AND to_revision > $2
                   AND kind IN ('context', 'tax', 'config', 'rule')
                 UNION ALL
                 SELECT * FROM cart_offer_facts
                 WHERE channel_id = $1 AND kind = 'product' AND entity_key = ANY ($4)
                   AND to_revision > $2) f
             WHERE from_revision <= $3 ORDER BY kind, entity_key, from_revision",
        )
        .bind(channel_id)
        .bind(floor)
        .bind(head)
        .bind(products.iter().map(Uuid::to_string).collect::<Vec<_>>())
        .fetch_all(&mut *conn)
        .await
        .map_err(db_err)?;

        let mut modules: BTreeMap<String, Versions<ModuleRecord>> = BTreeMap::new();
        for row in &rows {
            let (from, to) = (row.from_revision, row.to_revision);
            match row.kind.as_str() {
                "context" => history.context.push(from, to, decode(row)?),
                "tax" => history.tax.push(from, to, decode(row)?),
                "rule" => {
                    let rule = decode(row)?;
                    let versions = history.rules.entry(key_uuid(row)?).or_default();
                    versions.push(from, to, rule);
                }
                "product" => {
                    let product = decode(row)?;
                    let versions = history.products.entry(key_uuid(row)?).or_default();
                    versions.push(from, to, product);
                }
                _ => {
                    let rows = decode::<Vec<SettingRow>>(row)?;
                    // The startup values the module recorded at that revision (review P14I-038).
                    let startup = rows
                        .iter()
                        .find(|setting| setting.scope == "runtime" && setting.path == "defaults")
                        .and_then(|setting| setting.value.clone())
                        .filter(Value::is_object);
                    let settings = rows
                        .into_iter()
                        .filter_map(|setting| {
                            Some(RecordedSetting {
                                module_id: row.entity_key.clone(),
                                scope: match (setting.scope.as_str(), setting.scope_id) {
                                    ("channel", Some(id)) => Scope::Channel(id),
                                    ("store", Some(id)) => Scope::Store(id),
                                    ("global", _) => Scope::Global,
                                    _ => return None,
                                },
                                path: setting.path,
                                value: setting.value,
                                is_set: setting.set,
                            })
                        })
                        .collect();
                    modules.entry(row.entity_key.clone()).or_default().push(
                        from,
                        to,
                        (settings, startup),
                    );
                }
            }
        }

        let mut cuts: BTreeSet<i64> = modules
            .values()
            .flat_map(|versions| versions.0.iter().map(|(from, _)| *from))
            .collect();
        cuts.insert(0);
        for cut in cuts {
            let mut settings = Vec::new();
            let mut startup = BTreeMap::new();
            for (module, versions) in &modules {
                if let Some((rows, values)) = versions.at(cut) {
                    settings.extend(rows.iter().cloned());
                    if let Some(values) = values {
                        startup.insert(module.clone(), values.clone());
                    }
                }
            }
            history.settings.push(
                cut,
                None,
                SettingsFact {
                    modules: RecordedSettings::with_startup(settings, startup),
                },
            );
        }
        Ok(history)
    }
}

/// A delivery destination told apart by the price history: a country, or `CC!` for the part of a
/// country that follows other VAT rules. The postcode is only an example of that part.
pub(super) fn sample_address(token: &str) -> (&str, &'static str) {
    let Some(country) = token.strip_suffix('!') else {
        return (token, "");
    };
    let postcode = match country {
        "FR" => "97100",
        "ES" => "35001",
        "IT" => "23041",
        "DE" => "27498",
        "GR" => "63086",
        "FI" => "22100",
        "GB" => "BT11AA",
        _ => "",
    };
    (country, postcode)
}

/// Destination of an address. The address itself is never stored.
pub(super) fn destination_token(country: &str, postcode: &str) -> String {
    let country = country.trim().to_ascii_uppercase();
    let special = match country.as_str() {
        "FR" | "ES" | "IT" | "DE" | "GR" | "FI" | "GB" => {
            // The country flag does not matter here: only the postal exceptions do.
            let plain = resolve_vat_territory(&country, "", true, true);
            resolve_vat_territory(&country, postcode, true, true) != plain
        }
        _ => false,
    };
    if special {
        format!("{country}!")
    } else {
        country
    }
}

/// Destinations an address can be, `None` for every destination. A country given without a
/// postcode, where a postcode can change the VAT territory, is each of its zones: the cart
/// compares them as it does for an unknown country (review P14I-020).
pub(super) fn destination_tokens(destination: Option<(&str, &str)>) -> Option<Vec<String>> {
    let (country, postcode) = destination?;
    let token = destination_token(country, postcode);
    if postcode.trim().is_empty() && !token.ends_with('!') {
        let special = format!("{token}!");
        if !sample_address(&special).1.is_empty() {
            return Some(vec![token, special]);
        }
    }
    Some(vec![token])
}

pub(super) fn destinations(context: &ContextFact) -> BTreeSet<String> {
    context
        .countries
        .iter()
        .flat_map(|country| {
            let special = !sample_address(&format!("{}!", country.code)).1.is_empty();
            std::iter::once(country.code.clone())
                .chain(special.then(|| format!("{}!", country.code)))
        })
        .collect()
}

/// VAT treatment of a destination, for a consumer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Regime {
    /// The shelf price is the price paid.
    Shelf,
    /// Origin VAT is removed.
    Export,
    /// The net price is kept and the rate of this country applies.
    Destination(String),
    /// The price depends on the basket or on the exact address: no single public price.
    Uncertain(String),
}

impl Regime {
    pub fn resolve(
        context: &ContextFact,
        tax: &[TaxFact],
        settings: &SettingsFact,
        channel_id: Uuid,
        token: &str,
    ) -> Self {
        if context.vat_exempt {
            return Self::Shelf;
        }
        let (country, postcode) = sample_address(token);
        let eu_vat = context.country(country).is_some_and(|c| c.eu_vat);
        let territory = resolve_vat_territory(country, postcode, true, eu_vat);
        let origin_eu = context.country(&context.country).is_some_and(|c| c.eu_vat);
        let Some(effective) = territory.effective_country() else {
            return if origin_eu {
                Self::Export
            } else {
                Self::Uncertain(country.to_owned())
            };
        };
        let mut stores = context
            .stores
            .iter()
            .map(|store| settings.tax(channel_id, *store));
        let Some(first) = stores.next() else {
            return Self::Shelf;
        };
        if stores.any(|other| other != first) {
            return Self::Uncertain(effective.to_owned());
        }
        if first.cross_border_policy == EuCrossBorderPricingPolicy::FixedGross {
            return Self::Shelf;
        }
        // A fixed net price follows the rate of the address.
        if tax.iter().any(|rule| {
            rule.country.eq_ignore_ascii_case(effective)
                && !(rule.region.trim().is_empty() && rule.postcode.trim().is_empty())
        }) {
            return Self::Uncertain(effective.to_owned());
        }
        if effective.eq_ignore_ascii_case(&context.country) {
            Self::Shelf
        } else if first.oss_opted_in {
            Self::Destination(effective.to_owned())
        } else {
            // Origin or destination rate, depending on the yearly threshold and the basket.
            Self::Uncertain(effective.to_owned())
        }
    }
}

fn tax_rate(
    tax: &[TaxFact],
    product_class: Uuid,
    customer_class: &str,
    country: &str,
    at: i64,
) -> Option<(Decimal, VatCategoryCode)> {
    tax.iter()
        .filter(|rule| {
            rule.product == product_class
                && rule.customer == customer_class
                && rule.country.eq_ignore_ascii_case(country)
                && rule.period().contains(at)
        })
        .filter_map(|rule| {
            let order =
                tax_rule_order(rule.priority, &rule.region, &rule.postcode, rule.id, "", "")?;
            Some((order, rule))
        })
        .min_by_key(|(order, _)| *order)
        .map(|(_, rule)| {
            let category = match rule.category.as_deref().map(str::trim) {
                _ if rule.rate > Decimal::ZERO => VatCategoryCode::S,
                Some("E") => VatCategoryCode::E,
                _ => VatCategoryCode::Z,
            };
            (rule.rate, category)
        })
}

/// Public catalogue price of one unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ShelfPrice {
    pub amount: Decimal,
    pub on_sale: bool,
    /// Recorded amount the cart asks carriers to quote, and whether it includes tax.
    pub quoted: (Decimal, bool),
}

/// Recorded price the cart asks carriers to quote for one unit at `at`.
fn quoted_price(
    prices: &[PriceFact],
    promotions: &[PriceFact],
    at: i64,
) -> Option<(Decimal, bool)> {
    let lowest = |prices: &[PriceFact]| {
        prices
            .iter()
            .filter(|price| price.period().contains(at))
            .map(|price| (price.amount, price.incl))
            .min_by_key(|(amount, _)| *amount)
    };
    Some(quoted_unit_price(lowest(prices)?, lowest(promotions)))
}

/// Price of one unit for a consumer group and a destination, with the arithmetic of the cart.
/// `None` when the product has no price or a VAT rate is missing.
pub(super) fn shelf_price(
    context: &ContextFact,
    tax: &[TaxFact],
    product: &ProductFact,
    customer_class: &str,
    regime: &Regime,
    at: i64,
) -> Option<ShelfPrice> {
    let units = context.minor_units;
    let origin_rate = if context.vat_exempt {
        Decimal::ZERO
    } else {
        tax_rate(tax, product.tax_class, customer_class, &context.country, at)?.0
    };
    let comparable = |price: &PriceFact| {
        if price.incl == context.tax_included {
            price.amount
        } else if context.tax_included {
            price.amount * (Decimal::ONE_HUNDRED + origin_rate) / Decimal::ONE_HUNDRED
        } else {
            price.amount * Decimal::ONE_HUNDRED / (Decimal::ONE_HUNDRED + origin_rate)
        }
    };
    let lowest = |prices: &[PriceFact]| {
        prices
            .iter()
            .filter(|price| price.period().contains(at))
            .map(|price| (comparable(price), price.amount, price.incl))
            .min_by_key(|(comparison, _, _)| *comparison)
    };
    let base = lowest(&product.prices)?;
    let promotion = lowest(&product.promotions).filter(|promotion| promotion.0 < base.0);
    let (_, shown, incl) = promotion.unwrap_or(base);

    let seller = |policy| SellerTaxProfile {
        origin_country: context.country.clone(),
        origin_is_eu_vat_territory: true,
        is_vat_exempt: context.vat_exempt,
        vat_exemption_mention: None,
        cross_border_policy: policy,
    };
    let price_with = |rate: Decimal, category, policy| {
        let dest_tax = ResolvedTaxRate {
            vat_category_code: category,
            rate,
            name: String::new(),
            exemption_reason_code: None,
            exemption_mention: None,
        };
        round_currency(
            effective_unit_price(
                shown,
                incl,
                context.tax_included,
                origin_rate,
                &dest_tax,
                &seller(policy),
                units,
            ),
            units,
        )
    };
    let shelf = || {
        price_with(
            origin_rate,
            VatCategoryCode::S,
            EuCrossBorderPricingPolicy::FixedGross,
        )
    };
    let at_destination = |country: &str| {
        let (rate, category) = tax_rate(tax, product.tax_class, customer_class, country, at)?;
        Some(price_with(
            rate,
            category,
            EuCrossBorderPricingPolicy::FixedNet,
        ))
    };
    let amount = match regime {
        Regime::Shelf => shelf(),
        Regime::Export => price_with(
            Decimal::ZERO,
            VatCategoryCode::G,
            EuCrossBorderPricingPolicy::FixedGross,
        ),
        Regime::Destination(country) => at_destination(country)?,
        // Either price may be charged: the history keeps the lower one.
        Regime::Uncertain(country) => {
            at_destination(country).map_or_else(shelf, |other| shelf().min(other))
        }
    };
    Some(ShelfPrice {
        amount,
        on_sale: promotion.is_some(),
        quoted: quoted_price(&product.prices, &product.promotions, at)?,
    })
}
