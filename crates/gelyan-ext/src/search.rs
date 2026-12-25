//! Search engine contract types (`docs/specs/storefront-search-and-facets.md` §3–§4).
//!
//! Everything here is typed: filters, facets, sorts and pagination. No search-engine filter
//! string is ever built in this crate or in `gelyan-core`; the engine adapter (for example
//! `gelyan-search-meilisearch`) is the only code that turns these types into its own syntax.

use std::collections::BTreeMap;
use std::fmt;

use serde::de::{MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

use crate::MediaImageVariant;

/// Prefix of the per-attribute filter fields of a [`SearchDocument`] (`f_<attribute code>`).
pub const FACET_FIELD_PREFIX: &str = "f_";

/// Largest number of results a listing can page through (`pagination.maxTotalHits`, spec §4).
pub const SEARCH_MAX_TOTAL_HITS: usize = 5_000;

/// Largest number of distinct values the engine reports per facet (`faceting.maxValuesPerFacet`),
/// most frequent first: an attribute filter shows at most its 1 000 most frequent options in
/// one listing, and the search page's category filter its 1 000 most frequent categories of
/// every depth, so a small top-level category can be cut from a larger tree (spec §9).
pub const SEARCH_MAX_VALUES_PER_FACET: usize = 1_000;

/// Validated attribute code usable as a facet field (`^[a-z][a-z0-9_]{0,63}$`).
///
/// This is the only way to name a per-attribute field: a code that does not match the format is
/// never turned into a field name, so a field name can never carry engine syntax.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FacetAttributeCode(String);

impl FacetAttributeCode {
    /// Parse an attribute code, refusing anything outside `^[a-z][a-z0-9_]{0,63}$`.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let bytes = raw.as_bytes();
        let valid = !bytes.is_empty()
            && bytes.len() <= 64
            && bytes[0].is_ascii_lowercase()
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_');
        valid.then(|| Self(raw.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Name of the document field holding this attribute's option codes (`f_<code>`).
    #[must_use]
    pub fn field_name(&self) -> String {
        format!("{FACET_FIELD_PREFIX}{}", self.0)
    }
}

impl Serialize for FacetAttributeCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for FacetAttributeCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw)
            .ok_or_else(|| serde::de::Error::custom("invalid attribute code for a facet field"))
    }
}

impl fmt::Display for FacetAttributeCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Value of one facet field: the option codes of a select (one), of a multi-select or of a
/// configurable parent (union of its active variants' options), or `"true"` / `"false"` for a
/// boolean attribute.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FacetFieldValue {
    One(String),
    Many(Vec<String>),
}

impl FacetFieldValue {
    /// Every code held by this value.
    #[must_use]
    pub fn codes(&self) -> Vec<&str> {
        match self {
            Self::One(code) => vec![code.as_str()],
            Self::Many(codes) => codes.iter().map(String::as_str).collect(),
        }
    }
}

/// The `f_<code>` fields of a [`SearchDocument`], serialized flat at the top level.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FacetFields(pub BTreeMap<FacetAttributeCode, FacetFieldValue>);

impl Serialize for FacetFields {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (code, value) in &self.0 {
            map.serialize_entry(&code.field_name(), value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for FacetFields {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FieldsVisitor;

        impl<'de> Visitor<'de> for FieldsVisitor {
            type Value = FacetFields;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map of f_<attribute code> fields")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                let mut fields = BTreeMap::new();
                while let Some(key) = access.next_key::<String>()? {
                    let code = key
                        .strip_prefix(FACET_FIELD_PREFIX)
                        .and_then(FacetAttributeCode::parse);
                    match code {
                        Some(code) => {
                            // A value of an unexpected shape is skipped, never fatal.
                            let value: serde_json::Value = access.next_value()?;
                            if let Ok(value) = serde_json::from_value::<FacetFieldValue>(value) {
                                fields.insert(code, value);
                            }
                        }
                        None => {
                            let _: serde::de::IgnoredAny = access.next_value()?;
                        }
                    }
                }
                Ok(FacetFields(fields))
            }
        }

        deserializer.deserialize_map(FieldsVisitor)
    }
}

fn default_search_product_type() -> String {
    "simple".to_owned()
}

const fn default_true() -> bool {
    true
}

/// One active, priced SKU. Keep the facet values together so separate variants cannot
/// jointly satisfy a selection. The parent stays the only searchable document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchOffer {
    pub id: Uuid,
    pub price_minor: i64,
    pub in_stock: bool,
    #[serde(default)]
    pub fields: FacetFields,
}

/// Indexed catalog document for store-scoped search engines (e.g. Meilisearch CE).
///
/// A `not_visible` product is never indexed. Labels are never stored in the facet fields: they
/// hold option codes and the API resolves labels in the store's locale.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SearchDocument {
    pub product_id: Uuid,
    pub sku: String,
    #[serde(default = "default_search_product_type")]
    pub product_type: String,
    pub name: String,
    pub slug: String,
    /// Canonical storefront path (e.g. `hoodie-essentiel-kopang-noir`).
    #[serde(default)]
    pub path: String,
    /// Short localized product teaser.
    #[serde(default)]
    pub short_description: Option<String>,
    /// Displayed price (channel tax mode, default group, active promotion) in minor units.
    pub price_minor: i64,
    /// Pre-formatted commercial price string produced by `Money::display()`.
    pub price_display: String,
    /// Price per litre, kilogram or metre of the offer that supplies `price_display`. `None` for
    /// products sold by the piece or the pair, and in documents older than schema 3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_price_display: Option<String>,
    /// `true` for configurable parents whose active priced variants span multiple effective prices.
    #[serde(default)]
    pub has_price_range: bool,
    /// ISO 4217 currency code.
    pub currency: String,
    /// Stock availability flag (never exposes exact warehouse quantity).
    #[serde(default)]
    pub in_stock: bool,
    /// Visibility `catalog_search` or `search`: listed by the search page and instant search.
    #[serde(default = "default_true")]
    pub visible_in_search: bool,
    /// Visibility `catalog_search` or `catalog`: listed on category pages.
    #[serde(default = "default_true")]
    pub visible_in_catalog: bool,
    /// Product creation time in Unix seconds (`newest` sort).
    #[serde(default)]
    pub created_at_ts: i64,
    /// Lower-cased, accent-folded name (`name_asc` sort).
    #[serde(default)]
    pub name_sort: String,
    /// Index-only projection, never needed in instant-search responses.
    #[serde(default, skip_deserializing, skip_serializing_if = "Vec::is_empty")]
    pub offers: Vec<SearchOffer>,
    /// Deduplicated sorted list of active variant SKUs for configurable parents.
    #[serde(default)]
    pub variant_skus: Vec<String>,
    /// Assigned category UUIDs.
    #[serde(default)]
    pub category_ids: Vec<Uuid>,
    /// Assigned categories and every one of their ancestors (a category page lists its subtree).
    #[serde(default)]
    pub category_path_ids: Vec<Uuid>,
    /// Localized category names for full-text search.
    #[serde(default)]
    pub category_names: Vec<String>,
    /// Optional primary image public path (e.g. `/media/products/.../main.webp`).
    #[serde(default)]
    pub image_url: Option<String>,
    /// Responsive WebP/AVIF candidates of the primary image (`m21`).
    #[serde(default)]
    pub image_variants: Vec<MediaImageVariant>,
    /// Optional compact card swatch strip for configurable parents (`StorefrontProductCardSwatches`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_swatches: Option<serde_json::Value>,
    /// Flattened searchable attributes (values and option labels, for full-text search only).
    pub attributes: serde_json::Value,
    /// One `f_<attribute code>` field per filterable attribute, holding option codes. Written
    /// flat at the top level; never read back (hits are rebuilt from SQL or only need display
    /// fields), which also keeps serde's float-buffering flatten deserializer out of the build.
    #[serde(flatten, skip_deserializing)]
    pub facet_fields: FacetFields,
}

/// Index-level settings of one store index.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SearchIndexSettings {
    pub searchable_attributes: Vec<String>,
    pub filterable_attributes: Vec<String>,
    pub sortable_attributes: Vec<String>,
    /// Engine synonyms: each term maps to the terms a search for it also matches.
    #[serde(default)]
    pub synonyms: BTreeMap<String, Vec<String>>,
    /// Words ignored in queries.
    #[serde(default)]
    pub stop_words: Vec<String>,
    /// Deepest result reachable by pagination ([`SEARCH_MAX_TOTAL_HITS`]).
    #[serde(default)]
    pub max_total_hits: usize,
    /// Distinct values reported per facet ([`SEARCH_MAX_VALUES_PER_FACET`]).
    #[serde(default)]
    pub max_values_per_facet: usize,
}

/// Result order of a listing (spec §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchSort {
    /// Engine ranking (search only).
    #[default]
    Relevance,
    /// `created_at_ts` descending.
    Newest,
    PriceAsc,
    PriceDesc,
    /// `name_sort` ascending.
    NameAsc,
}

impl SearchSort {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Relevance => "relevance",
            Self::Newest => "newest",
            Self::PriceAsc => "price_asc",
            Self::PriceDesc => "price_desc",
            Self::NameAsc => "name_asc",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "relevance" => Some(Self::Relevance),
            "newest" => Some(Self::Newest),
            "price_asc" => Some(Self::PriceAsc),
            "price_desc" => Some(Self::PriceDesc),
            "name_asc" => Some(Self::NameAsc),
            _ => None,
        }
    }
}

/// Which visibility a listing requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchScope {
    /// Search page and instant search: `visible_in_search = true`.
    Search,
    /// Category page: `visible_in_catalog = true`.
    Catalog,
}

/// Selected options of one attribute filter (OR inside the filter).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttributeFilter {
    pub attribute: FacetAttributeCode,
    /// Option codes (or `"true"` / `"false"` for a boolean attribute). Never empty.
    pub values: Vec<String>,
}

/// Inclusive price bounds in minor units; either side may be open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PriceRange {
    pub min_minor: Option<i64>,
    pub max_minor: Option<i64>,
}

impl PriceRange {
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.min_minor.is_none() && self.max_minor.is_none()
    }
}

/// Typed listing filters. Fixed conditions (scope, category page, forced stock) never take part
/// in disjunctive counts; the shopper's selections (`attributes`, `category`, `price`,
/// `in_stock_only`) each get their own count query.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SearchFilters {
    /// Required visibility (`None` = no condition, legacy instant search of old documents).
    pub scope: Option<SearchScope>,
    /// Fixed category of a category page (its whole subtree).
    pub category_page: Option<Uuid>,
    /// Store setting `show_out_of_stock_products = false`: always `in_stock = true`.
    pub require_in_stock: bool,
    /// Selected attribute filters (AND between filters, OR inside one).
    pub attributes: Vec<AttributeFilter>,
    /// Selected category (search page only).
    pub category: Option<Uuid>,
    /// Selected inclusive price range.
    pub price: Option<PriceRange>,
    /// The shopper's « En stock uniquement » switch.
    pub in_stock_only: bool,
}

/// Facets the listing asks for.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FacetRequest {
    /// Attribute facets (option counts).
    pub attributes: Vec<FacetAttributeCode>,
    /// Category counts over `category_path_ids` (search page).
    pub categories: bool,
    /// In-stock count.
    pub availability: bool,
    /// Minimum and maximum `price_minor`, computed without the price filter.
    pub price_stats: bool,
}

/// What each hit carries back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchHitPayload {
    /// Full documents in [`SearchResults::hits`] (instant search).
    #[default]
    Documents,
    /// Only product ids in [`SearchResults::hit_ids`]; the caller rebuilds the cards.
    Ids,
}

/// Page-number pagination (exact totals up to [`SEARCH_MAX_TOTAL_HITS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchPage {
    /// 1-based page number.
    pub page: u32,
    pub hits_per_page: u32,
}

/// Storefront search request parameters.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SearchQuery {
    pub store_code: String,
    pub query: String,
    /// Offset pagination (instant search). Ignored when [`Self::page`] is set.
    pub limit: usize,
    pub offset: usize,
    #[serde(default)]
    pub filters: SearchFilters,
    #[serde(default)]
    pub facets: FacetRequest,
    #[serde(default)]
    pub sort: SearchSort,
    /// The index has completed a rebuild with individual offer data.
    #[serde(default)]
    pub offer_facets: bool,
    /// Page-number pagination for listings.
    #[serde(default)]
    pub page: Option<SearchPage>,
    #[serde(default)]
    pub hit_payload: SearchHitPayload,
}

/// Minimum and maximum of `price_minor` over the matching documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceStats {
    pub min_minor: i64,
    pub max_minor: i64,
}

/// Facet counts. Each selected filter's counts come from its own query, without itself.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SearchFacetCounts {
    /// Attribute code → option code → number of matching products.
    pub attributes: BTreeMap<FacetAttributeCode, BTreeMap<String, u64>>,
    /// Category id → number of matching products in its subtree.
    pub categories: BTreeMap<Uuid, u64>,
    /// Number of matching in-stock products.
    pub in_stock: Option<u64>,
    /// Price bounds without the price filter (`None` when nothing matches).
    pub price: Option<PriceStats>,
}

/// Storefront search response payload.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SearchResults {
    /// Full documents ([`SearchHitPayload::Documents`]).
    pub hits: Vec<SearchDocument>,
    /// Product ids in result order ([`SearchHitPayload::Ids`]).
    #[serde(default)]
    pub hit_ids: Vec<Uuid>,
    /// Only the matching children may supply a filtered parent's price and stock.
    #[serde(default)]
    pub matching_variants: BTreeMap<Uuid, Vec<Uuid>>,
    pub estimated_total_hits: usize,
    /// Exact number of matches up to [`SEARCH_MAX_TOTAL_HITS`] (page-number pagination only).
    #[serde(default)]
    pub total_hits: Option<usize>,
    /// A configurable-parent projection hit its own result window before refinement: the
    /// final count may understate the catalogue even when it is below the global cap.
    #[serde(default)]
    pub projection_truncated: bool,
    #[serde(default)]
    pub facets: SearchFacetCounts,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facet_attribute_code_refuses_anything_outside_the_code_format() {
        assert!(FacetAttributeCode::parse("color").is_some());
        assert!(FacetAttributeCode::parse("a_1").is_some());
        for bad in [
            "",
            "Color",
            "1color",
            "_x",
            "co lor",
            "color\"",
            "color = 1 OR x",
            "col-or",
            "côlor",
            &"a".repeat(65),
        ] {
            assert!(FacetAttributeCode::parse(bad).is_none(), "{bad:?}");
        }
        assert_eq!(
            FacetAttributeCode::parse("size")
                .map(|code| code.field_name())
                .as_deref(),
            Some("f_size")
        );
    }

    #[test]
    fn facet_fields_round_trip_flat_and_ignore_foreign_keys() {
        let mut fields = BTreeMap::new();
        fields.insert(
            FacetAttributeCode::parse("color").unwrap(),
            FacetFieldValue::Many(vec!["noir".to_owned(), "sable".to_owned()]),
        );
        fields.insert(
            FacetAttributeCode::parse("season").unwrap(),
            FacetFieldValue::One("ete".to_owned()),
        );
        let value = serde_json::to_value(FacetFields(fields.clone())).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"f_color": ["noir", "sable"], "f_season": "ete"})
        );
        let mut with_noise = value.as_object().unwrap().clone();
        with_noise.insert("f_Bad Key".to_owned(), serde_json::json!("x"));
        with_noise.insert("f_odd".to_owned(), serde_json::json!({"x": 1}));
        with_noise.insert("name".to_owned(), serde_json::json!("ignored"));
        let back: FacetFields =
            serde_json::from_value(serde_json::Value::Object(with_noise)).unwrap();
        assert_eq!(back, FacetFields(fields));
    }

    #[test]
    fn a_document_indexed_without_unit_price_still_reads() {
        let mut document = SearchDocument {
            name: "Lessive".to_owned(),
            unit_price_display: Some("22,00\u{202F}€ / l".to_owned()),
            ..SearchDocument::default()
        };
        let mut json = serde_json::to_value(&document).unwrap();
        let back: SearchDocument = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(back, document);

        json.as_object_mut().unwrap().remove("unit_price_display");
        document.unit_price_display = None;
        assert_eq!(serde_json::to_value(&document).unwrap(), json);
        let old: SearchDocument = serde_json::from_value(json).unwrap();
        assert_eq!(old, document);
    }

    #[test]
    fn search_sort_codes_round_trip() {
        for sort in [
            SearchSort::Relevance,
            SearchSort::Newest,
            SearchSort::PriceAsc,
            SearchSort::PriceDesc,
            SearchSort::NameAsc,
        ] {
            assert_eq!(SearchSort::parse(sort.as_str()), Some(sort));
        }
        assert_eq!(SearchSort::parse("price"), None);
    }
}
