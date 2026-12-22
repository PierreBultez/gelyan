//! Comparison markets: who sees the same prices, delivered where (decision 8).
//!
//! A market joins an audience and a zone. Open consumer groups share one audience, a closed group
//! has its own. A zone is a set of destinations whose taxes, delivery rates and campaign scopes are
//! the same. Zones split when their conditions diverge and never merge back, so no low is lost.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use gelyan_ext::ShippingCarrier;
use gelyan_types::GelyanError;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

use super::db_err;
use super::facts::{
    ContextFact, History, Regime, SettingsFact, TaxFact, destinations, internal, sample_address,
};

const OPEN_AUDIENCE: &str = "open";

/// Deterministic identifier: two projectors computing the same output agree on every key.
pub(super) fn stable_id(parts: &[&dyn std::fmt::Display]) -> Uuid {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.to_string());
        hasher.update([0]);
    }
    let digest = hasher.finalize();
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

#[derive(Debug, Clone)]
pub(super) struct Member {
    pub group: Uuid,
    pub destination: String,
    pub from: i64,
    pub to: Option<i64>,
}

impl Member {
    fn covers(&self, at: i64) -> bool {
        self.from <= at && self.to.is_none_or(|to| at < to)
    }
}

#[derive(Debug, Clone)]
pub(super) struct Market {
    pub id: Uuid,
    pub audience: String,
    pub currency: String,
    pub opened_revision: i64,
    pub from: i64,
    pub to: Option<i64>,
    pub predecessors: Vec<Uuid>,
    pub history: Vec<Uuid>,
    pub members: Vec<Member>,
}

impl Market {
    pub fn is_active(&self) -> bool {
        self.to.is_none()
    }

    /// Destination used to price the market: they all give the same result.
    pub fn sample(&self, group: Uuid, at: i64) -> Option<&str> {
        self.members
            .iter()
            .filter(|m| m.group == group && m.covers(at))
            .map(|m| m.destination.as_str())
            .min()
    }

    pub fn groups(&self) -> BTreeSet<Uuid> {
        self.members.iter().map(|m| m.group).collect()
    }

    fn open_destinations(&self) -> BTreeSet<String> {
        let open = self.members.iter().filter(|m| m.to.is_none());
        open.map(|m| m.destination.clone()).collect()
    }

    fn open_groups(&self) -> BTreeSet<Uuid> {
        let open = self.members.iter().filter(|m| m.to.is_none());
        open.map(|m| m.group).collect()
    }
}

#[derive(sqlx::FromRow)]
struct MarketRow {
    id: Uuid,
    audience: String,
    currency: String,
    partition_version: i64,
    opened: i64,
    closed: Option<i64>,
    predecessor_ids: Vec<Uuid>,
    history_market_ids: Vec<Uuid>,
}

#[derive(sqlx::FromRow)]
struct MemberRow {
    market_id: Uuid,
    customer_group_id: Uuid,
    destination: String,
    opened: i64,
    closed: Option<i64>,
}

pub(super) async fn load_markets(
    conn: &mut PgConnection,
    channel_id: Uuid,
) -> Result<BTreeMap<Uuid, Market>, GelyanError> {
    let rows: Vec<MarketRow> = sqlx::query_as(
        "SELECT id, audience, btrim(currency_code) AS currency, partition_version,
                cart_offer_us(lower(valid_during)) AS opened,
                cart_offer_us(upper(valid_during)) AS closed, predecessor_ids, history_market_ids
         FROM cart_offer_markets WHERE channel_id = $1",
    )
    .bind(channel_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let members: Vec<MemberRow> = sqlx::query_as(
        "SELECT market_id, customer_group_id, destination,
                cart_offer_us(lower(valid_during)) AS opened,
                cart_offer_us(upper(valid_during)) AS closed
         FROM cart_offer_market_members WHERE channel_id = $1",
    )
    .bind(channel_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let mut markets: BTreeMap<Uuid, Market> = rows
        .into_iter()
        .map(|row| {
            let market = Market {
                id: row.id,
                audience: row.audience,
                currency: row.currency,
                opened_revision: row.partition_version,
                from: row.opened,
                to: row.closed,
                predecessors: row.predecessor_ids,
                history: row.history_market_ids,
                members: Vec::new(),
            };
            (row.id, market)
        })
        .collect();
    for row in members {
        if let Some(market) = markets.get_mut(&row.market_id) {
            market.members.push(Member {
                group: row.customer_group_id,
                destination: row.destination,
                from: row.opened,
                to: row.closed,
            });
        }
    }
    Ok(markets)
}

#[derive(Debug, Serialize)]
struct OpenedMarket {
    id: Uuid,
    audience: String,
    zone_key: String,
    destinations: Vec<String>,
    predecessor_ids: Vec<Uuid>,
    history_market_ids: Vec<Uuid>,
}

#[derive(Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
struct MemberChange {
    market_id: Uuid,
    customer_group_id: Uuid,
    destination: String,
}

/// Input of `cart_offer_publish_markets`.
#[derive(Debug, Default, Serialize)]
pub(super) struct PartitionChange {
    close: Vec<Uuid>,
    members_close: Vec<MemberChange>,
    open: Vec<OpenedMarket>,
    members_open: Vec<MemberChange>,
}

/// What makes two destinations different for a public price from `from` on.
#[expect(
    clippy::too_many_arguments,
    reason = "one private call site, the arguments are the recorded conditions of a revision"
)]
fn conditions_key(
    context: &ContextFact,
    tax: &[TaxFact],
    settings: &SettingsFact,
    rules: &BTreeMap<Uuid, &[String]>,
    carriers: &[Arc<dyn ShippingCarrier>],
    channel_id: Uuid,
    token: &str,
    from: i64,
) -> String {
    let (country, postcode) = sample_address(token);
    let eu_vat = crate::tax::resolve_vat_territory(
        country,
        postcode,
        true,
        context.country(country).is_some_and(|c| c.eu_vat),
    )
    .is_inside_eu_vat();
    let mut key = Regime::resolve(context, settings, channel_id, token).key(context, tax, from);
    for store in &context.stores {
        for carrier in carriers {
            key.push('|');
            key.push_str(&carrier.destination_key_in_record(
                &settings.modules,
                channel_id,
                *store,
                country,
                eu_vat,
            ));
        }
    }
    for (rule, countries) in rules {
        if countries.iter().any(|c| c.eq_ignore_ascii_case(country)) {
            key.push('|');
            key.push_str(&rule.to_string());
        }
    }
    key
}

/// Compute the markets of `revision` from the ones in force before it.
pub(super) fn plan(
    history: &History,
    markets: &BTreeMap<Uuid, Market>,
    carriers: &[Arc<dyn ShippingCarrier>],
    channel_id: Uuid,
    revision: i64,
) -> Result<PartitionChange, GelyanError> {
    let mut change = PartitionChange::default();
    let context = history
        .context
        .at(revision)
        .ok_or_else(|| internal("price history without channel context"))?;
    // Rates that ended before this revision make no difference any more.
    let from = history
        .revisions
        .get(&revision)
        .copied()
        .unwrap_or(i64::MIN);
    let no_tax = Vec::new();
    let no_settings = SettingsFact::default();
    let tax = history.tax.at(revision).unwrap_or(&no_tax);
    let settings = history.settings.at(revision).unwrap_or(&no_settings);
    let rules: BTreeMap<Uuid, &[String]> = history
        .rules
        .iter()
        .filter_map(|(id, versions)| Some((*id, versions.at(revision)?)))
        .filter(|(_, rule)| !rule.conditions.destination_countries.is_empty())
        .map(|(id, rule)| (id, rule.conditions.destination_countries.as_slice()))
        .collect();

    // Announced reductions are limited to tax-included consumer channels for now (decision 9).
    let wanted: BTreeSet<String> = if context.tax_included {
        destinations(context)
    } else {
        BTreeSet::new()
    };
    let active: Vec<&Market> = markets.values().filter(|m| m.is_active()).collect();

    // Current zones, split along the new conditions.
    let mut zones: BTreeSet<BTreeSet<String>> =
        active.iter().map(|m| m.open_destinations()).collect();
    let known: BTreeSet<String> = zones.iter().flatten().cloned().collect();
    zones.insert(wanted.difference(&known).cloned().collect());
    let mut next_zones: Vec<BTreeSet<String>> = Vec::new();
    for zone in zones {
        let mut parts: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for token in zone.intersection(&wanted) {
            let key = conditions_key(
                context, tax, settings, &rules, carriers, channel_id, token, from,
            );
            parts.entry(key).or_default().insert(token.clone());
        }
        next_zones.extend(parts.into_values());
    }

    let mut audiences: BTreeMap<String, BTreeSet<Uuid>> = BTreeMap::new();
    for group in &context.groups {
        let audience = if group.access == OPEN_AUDIENCE {
            OPEN_AUDIENCE.to_owned()
        } else {
            format!("closed:{}", group.id)
        };
        audiences.entry(audience).or_default().insert(group.id);
    }
    let mut kept: BTreeSet<Uuid> = BTreeSet::new();
    for zone in &next_zones {
        // Closed markets follow the history of the open one, so it is placed first.
        let open_market = audiences.get(OPEN_AUDIENCE).map(|groups| {
            place_market(
                &mut change,
                &mut kept,
                markets,
                context,
                (channel_id, revision),
                OPEN_AUDIENCE,
                groups,
                &wanted,
                zone,
                None,
            )
        });
        for (audience, groups) in audiences.iter().filter(|(a, _)| *a != OPEN_AUDIENCE) {
            place_market(
                &mut change,
                &mut kept,
                markets,
                context,
                (channel_id, revision),
                audience,
                groups,
                &wanted,
                zone,
                open_market.as_ref(),
            );
        }
    }
    change.close = active
        .iter()
        .map(|m| m.id)
        .filter(|id| !kept.contains(id))
        .collect();
    change.members_close.sort();
    change.members_open.sort();
    Ok(change)
}

/// Identity and history of the open market of a zone.
struct Placed {
    id: Uuid,
    history: Vec<Uuid>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "one private call site, the arguments are the inputs of one market"
)]
fn place_market(
    change: &mut PartitionChange,
    kept: &mut BTreeSet<Uuid>,
    markets: &BTreeMap<Uuid, Market>,
    context: &ContextFact,
    (channel_id, revision): (Uuid, i64),
    audience: &str,
    groups: &BTreeSet<Uuid>,
    wanted: &BTreeSet<String>,
    zone: &BTreeSet<String>,
    open_market: Option<&Placed>,
) -> Placed {
    let comparable = |m: &&Market| m.currency == context.currency;
    let in_zone = |m: &&Market| m.open_destinations().iter().any(|d| zone.contains(d));
    let current = markets
        .values()
        .filter(|m| m.is_active() && m.audience == audience)
        .filter(comparable)
        .find(in_zone);
    // A group arriving from another market brings the prices it was offered there.
    let previous: BTreeSet<Uuid> = markets
        .values()
        .filter(|m| m.is_active())
        .filter(comparable)
        .filter(in_zone)
        .filter(|m| m.audience == audience || !m.open_groups().is_disjoint(groups))
        .map(|m| m.id)
        .collect();

    if let Some(current) = current
        && current
            .open_destinations()
            .intersection(wanted)
            .eq(zone.iter())
        && previous.iter().all(|id| *id == current.id)
        && open_market.is_none_or(|open| current.history.contains(&open.id))
    {
        kept.insert(current.id);
        for member in current.members.iter().filter(|m| m.to.is_none()) {
            if !groups.contains(&member.group) || !zone.contains(&member.destination) {
                change.members_close.push(MemberChange {
                    market_id: current.id,
                    customer_group_id: member.group,
                    destination: member.destination.clone(),
                });
            }
        }
        for group in groups.difference(&current.open_groups()) {
            for destination in zone {
                change.members_open.push(MemberChange {
                    market_id: current.id,
                    customer_group_id: *group,
                    destination: destination.clone(),
                });
            }
        }
        return Placed {
            id: current.id,
            history: current.history.clone(),
        };
    }

    let id = stable_id(&[
        &"market",
        &channel_id,
        &revision,
        &audience,
        &zone.first().map_or("", String::as_str),
    ]);
    let mut lineage: BTreeSet<Uuid> = previous
        .iter()
        .filter_map(|id| markets.get(id))
        .flat_map(|m| m.history.iter().copied())
        .collect();
    // A destination that closed earlier finds its former prices again.
    lineage.extend(
        markets
            .values()
            .filter(comparable)
            .filter(|m| m.audience == audience || m.audience == OPEN_AUDIENCE)
            .filter(|m| {
                (m.is_active() && m.audience == OPEN_AUDIENCE && in_zone(m))
                    || m.members
                        .iter()
                        .any(|member| member.to.is_some() && zone.contains(&member.destination))
            })
            .flat_map(|m| m.history.iter().copied()),
    );
    if let Some(open) = open_market {
        lineage.insert(open.id);
        lineage.extend(open.history.iter().copied());
    }
    lineage.insert(id);
    let history: Vec<Uuid> = lineage.into_iter().collect();
    for group in groups {
        for destination in zone {
            change.members_open.push(MemberChange {
                market_id: id,
                customer_group_id: *group,
                destination: destination.clone(),
            });
        }
    }
    change.open.push(OpenedMarket {
        id,
        audience: audience.to_owned(),
        zone_key: stable_id(&[&zone.iter().cloned().collect::<Vec<_>>().join(",")]).to_string(),
        destinations: zone.iter().cloned().collect(),
        predecessor_ids: previous.into_iter().collect(),
        history_market_ids: history.clone(),
    });
    Placed { id, history }
}
