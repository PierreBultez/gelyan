//! Meilisearch's array filters find candidate parents but do not correlate array elements.
//! Check each candidate's compact offers before counting parents or slicing a result page.

use std::collections::{BTreeSet, HashMap};

use gelyan_ext::{PriceStats, SearchOffer, SearchQuery, SearchResults, SearchSort};
use gelyan_types::GelyanError;
use serde::Deserialize;
use uuid::Uuid;

use super::filter::{Filter, FilterGroup};
use super::{MultiSearchResult, QueryRole};

#[derive(Deserialize)]
struct Candidate {
    product_id: Uuid,
    offers: Vec<SearchOffer>,
    #[serde(default)]
    category_path_ids: Vec<Uuid>,
}

pub(super) fn needed(query: &SearchQuery) -> bool {
    let filters = &query.filters;
    query.offer_facets
        && query.page.is_some()
        && (!filters.attributes.is_empty()
            || filters.price.is_some()
            || filters.in_stock_only
            || filters.require_in_stock)
}

/// Keep the engine's cross-type ranking, but count direct products natively. Otherwise
/// a large simple catalogue would lose facet counts beyond the 5,000-hit page window
/// and crowd every configurable out of the candidate set. All parts share one HTTP call.
pub(super) fn requests(
    queries: Vec<serde_json::Value>,
    roles: &[QueryRole],
    full: &Filter,
) -> Vec<serde_json::Value> {
    use serde_json::json;
    let mut parts = Vec::with_capacity(queries.len() * 2 + 1);
    for (mut direct, role) in queries.into_iter().zip(roles) {
        let filter = match role {
            QueryRole::Main => {
                direct["page"] = json!(1);
                direct["hitsPerPage"] = json!(gelyan_ext::SEARCH_MAX_TOTAL_HITS);
                let mut rank = direct.clone();
                if let Some(obj) = rank.as_object_mut() {
                    obj.remove("facets");
                }
                parts.push(rank);
                direct["attributesToRetrieve"] = json!(["product_id", "price_minor"]);
                full.clone()
            }
            QueryRole::Counts(group) => full.without(group),
        };
        direct["filter"] = json!(filter.for_products(false).to_json());
        let mut parents = direct.clone();
        if let Some(obj) = parents.as_object_mut() {
            obj.remove("facets");
            obj.remove("limit");
        }
        parents["filter"] = json!(filter.for_products(true).to_json());
        parents["page"] = json!(1);
        parents["hitsPerPage"] = json!(gelyan_ext::SEARCH_MAX_TOTAL_HITS);
        parents["attributesToRetrieve"] = json!(["product_id", "offers", "category_path_ids"]);
        parts.extend([direct, parents]);
    }
    parts
}

fn matches(offer: &SearchOffer, query: &SearchQuery, skip: Option<&FilterGroup>) -> bool {
    let filters = &query.filters;
    if !offer.in_stock
        && (filters.require_in_stock
            || (filters.in_stock_only && skip != Some(&FilterGroup::Availability)))
    {
        return false;
    }
    if skip != Some(&FilterGroup::Price)
        && let Some(range) = filters.price
        && (range.min_minor.is_some_and(|min| offer.price_minor < min)
            || range.max_minor.is_some_and(|max| offer.price_minor > max))
    {
        return false;
    }
    filters.attributes.iter().all(|selection| {
        matches!(skip, Some(FilterGroup::Attribute(code)) if code == &selection.attribute)
            || offer
                .fields
                .0
                .get(&selection.attribute)
                .is_some_and(|field| {
                    field
                        .codes()
                        .iter()
                        .any(|code| selection.values.iter().any(|v| v == code))
                })
    })
}

pub(super) fn refine(
    query: &SearchQuery,
    responses: Vec<MultiSearchResult>,
    roles: &[QueryRole],
) -> Result<SearchResults, GelyanError> {
    let mut results = SearchResults::default();
    let mut ranked = Vec::new();
    let invalid = || GelyanError::ServiceUnavailable {
        message: "incomplete offer data in search index".to_owned(),
    };
    let mut parts = responses.into_iter();
    let mut ranks = HashMap::new();
    for (i, hit) in parts
        .next()
        .ok_or_else(invalid)?
        .hits
        .into_iter()
        .enumerate()
    {
        let id = hit["product_id"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(invalid)?;
        ranks.insert(id, i);
    }
    for role in roles {
        let direct = parts.next().ok_or_else(invalid)?;
        let response = parts.next().ok_or_else(invalid)?;
        let skip = match role {
            QueryRole::Main => None,
            QueryRole::Counts(group) => Some(group),
        };
        // A selected group is counted by its own query. All others use the main query.
        let counts = |group: &FilterGroup| match skip {
            Some(target) => target == group,
            None => !roles
                .iter()
                .any(|r| matches!(r, QueryRole::Counts(g) if g == group)),
        };
        super::read_facets(&direct, query, &counts, &mut results.facets);
        for hit in direct.hits {
            let id = hit["product_id"]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())
                .ok_or_else(invalid)?;
            let price = hit["price_minor"].as_i64().ok_or_else(invalid)?;
            ranked.push((id, price));
        }
        for hit in response.hits {
            let parent: Candidate =
                serde_json::from_value(hit).map_err(|_| GelyanError::ServiceUnavailable {
                    message: "incomplete offer data in search index".to_owned(),
                })?;
            let offers: Vec<_> = parent
                .offers
                .iter()
                .filter(|o| matches(o, query, skip))
                .collect();
            // The same stock preference as the card, preserving engine order for ties.
            let Some(first) = offers.iter().min_by_key(|o| (!o.in_stock, o.price_minor)) else {
                continue;
            };
            if skip.is_none() {
                ranked.push((parent.product_id, first.price_minor));
                if first.id != parent.product_id {
                    results
                        .matching_variants
                        .insert(parent.product_id, offers.iter().map(|o| o.id).collect());
                }
            }
            if query.facets.categories && counts(&FilterGroup::Category) {
                for id in parent.category_path_ids {
                    *results.facets.categories.entry(id).or_default() += 1;
                }
            }
            if query.facets.availability && counts(&FilterGroup::Availability) && first.in_stock {
                *results.facets.in_stock.get_or_insert(0) += 1;
            }
            if query.facets.price_stats && counts(&FilterGroup::Price) {
                for offer in &offers {
                    let price = offer.price_minor;
                    let stats = results.facets.price.get_or_insert(PriceStats {
                        min_minor: price,
                        max_minor: price,
                    });
                    stats.min_minor = stats.min_minor.min(price);
                    stats.max_minor = stats.max_minor.max(price);
                }
            }
            for code in &query.facets.attributes {
                if !counts(&FilterGroup::Attribute(code.clone())) {
                    continue;
                }
                let values: BTreeSet<_> = offers
                    .iter()
                    .filter_map(|o| o.fields.0.get(code))
                    .flat_map(|v| v.codes())
                    .collect();
                let dist = results.facets.attributes.entry(code.clone()).or_default();
                for value in values {
                    *dist.entry(value.to_owned()).or_default() += 1;
                }
            }
        }
    }
    ranked.sort_by_cached_key(|(id, _)| ranks.get(id).copied().unwrap_or(usize::MAX));
    match query.sort {
        SearchSort::PriceAsc => ranked.sort_by_key(|(_, price)| *price),
        SearchSort::PriceDesc => ranked.sort_by_key(|(_, price)| std::cmp::Reverse(*price)),
        _ => {}
    }
    ranked.truncate(gelyan_ext::SEARCH_MAX_TOTAL_HITS);
    results.estimated_total_hits = ranked.len();
    results.total_hits = Some(ranked.len());
    if let Some(page) = query.page {
        let size = page.hits_per_page as usize;
        let offset = (page.page.saturating_sub(1) as usize).saturating_mul(size);
        results.hit_ids = ranked
            .into_iter()
            .skip(offset)
            .take(size)
            .map(|(id, _)| id)
            .collect();
        results
            .matching_variants
            .retain(|id, _| results.hit_ids.contains(id));
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gelyan_ext::{FacetAttributeCode, FacetRequest, SearchPage};
    use serde_json::json;

    #[test]
    fn native_counts_survive_the_hit_cap_and_matching_siblings_add_only_one() {
        let color = FacetAttributeCode::parse("color").unwrap();
        let query = SearchQuery {
            offer_facets: true,
            page: Some(SearchPage {
                page: 1,
                hits_per_page: 24,
            }),
            facets: FacetRequest {
                attributes: vec![color.clone()],
                ..Default::default()
            },
            ..Default::default()
        };
        let parent = Uuid::now_v7();
        let child = || {
            json!({
                "id": Uuid::now_v7(), "price_minor": 5900, "in_stock": true,
                "fields": {"f_color": "sable"}
            })
        };
        // Only a sample of the ranked hits is needed. The direct distribution is
        // independent of its hit window, even above pagination.maxTotalHits.
        let responses = [
            json!({"hits": [{"product_id":parent}]}),
            json!({"facetDistribution":{"f_color":{"sable":5105}}}),
            json!({"hits": [{"product_id":parent, "offers":[child(),child()]}]}),
        ]
        .into_iter()
        .map(|value| serde_json::from_value(value).unwrap())
        .collect();
        let result = refine(&query, responses, &[QueryRole::Main]).unwrap();
        assert_eq!(result.facets.attributes[&color]["sable"], 5106);
        assert_eq!(result.hit_ids, [parent]);
        assert_eq!(result.matching_variants[&parent].len(), 2);
    }
}
