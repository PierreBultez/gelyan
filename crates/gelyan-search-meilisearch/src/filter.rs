//! Typed Meilisearch filter builder: the only place where Gelyan writes Meilisearch filter syntax.
//!
//! A filter is a conjunction (AND) of clauses; a clause is a disjunction (OR) of conditions. It is
//! sent as Meilisearch's array form (`[["a = 1", "a = 2"], "b = 3"]`: the outer array is AND, an
//! inner array is OR), so clauses never need parentheses.
//!
//! Field names come from [`Field`], built only from fixed names or a validated
//! [`FacetAttributeCode`]; values are always double-quoted with `\` and `"` escaped (and control
//! characters removed), so a value can never close its string and change the filter's meaning.

use gelyan_ext::{AttributeFilter, FacetAttributeCode, PriceRange, SearchFilters, SearchScope};
use uuid::Uuid;

/// A filterable field of a store index.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field {
    PriceMinor,
    OfferPrice,
    ProductType,
    InStock,
    VisibleInSearch,
    VisibleInCatalog,
    CategoryPathIds,
    Attribute(FacetAttributeCode),
}

impl Field {
    /// Index field name (`f_<code>` for an attribute).
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::ProductType => "product_type".to_owned(),
            Self::OfferPrice => "offers.price_minor".to_owned(),
            Self::PriceMinor => "price_minor".to_owned(),
            Self::InStock => "in_stock".to_owned(),
            Self::VisibleInSearch => "visible_in_search".to_owned(),
            Self::VisibleInCatalog => "visible_in_catalog".to_owned(),
            Self::CategoryPathIds => "category_path_ids".to_owned(),
            Self::Attribute(code) => code.field_name(),
        }
    }
}

/// One condition on a field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Condition {
    /// `field = "value"` (string value, escaped).
    Equals(Field, String),
    /// `field = true|false`.
    IsBool(Field, bool),
    /// `NOT field = true|false`: also keeps documents without the field. (`field != value` is
    /// not used: on Meilisearch CE it matches nothing while no document carries the field.)
    IsNotBool(Field, bool),
    /// `field >= n` (inclusive bound).
    AtLeast(Field, i64),
    /// `field <= n` (inclusive bound).
    AtMost(Field, i64),
}

impl Condition {
    fn render(&self) -> String {
        match self {
            Self::Equals(field, value) => format!("{} = {}", field.name(), quote(value)),
            Self::IsBool(field, value) => format!("{} = {value}", field.name()),
            Self::IsNotBool(field, value) => format!("NOT {} = {value}", field.name()),
            Self::AtLeast(field, n) => format!("{} >= {n}", field.name()),
            Self::AtMost(field, n) => format!("{} <= {n}", field.name()),
        }
    }
}

/// Double-quote `raw` for Meilisearch: `\` → `\\`, `"` → `\"`, control characters dropped.
#[must_use]
pub fn quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A disjunction of conditions (`OR`). Empty clauses are dropped by [`Filter::push`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Clause(pub Vec<Condition>);

/// The groups of a listing that take part in disjunctive counts: each one's counts come from a
/// query that applies every filter except its own.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum FilterGroup {
    Attribute(FacetAttributeCode),
    Category,
    Availability,
    Price,
}

/// A conjunction (`AND`) of clauses, each optionally tagged with its [`FilterGroup`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Filter {
    clauses: Vec<(Option<FilterGroup>, Clause)>,
}

impl Filter {
    /// Add a clause; an empty clause is ignored (it would match nothing or be invalid syntax).
    pub fn push(&mut self, group: Option<FilterGroup>, clause: Clause) {
        if !clause.0.is_empty() {
            self.clauses.push((group, clause));
        }
    }

    /// Separate direct SKU counts from parents requiring per-variant refinement.
    pub(crate) fn for_products(&self, configurable: bool) -> Self {
        let kinds: &[&str] = if configurable {
            &["configurable"]
        } else {
            &["simple", "virtual"]
        };
        let mut filter = self.clone();
        filter.push(
            None,
            Clause(
                kinds
                    .iter()
                    .map(|kind| Condition::Equals(Field::ProductType, (*kind).to_owned()))
                    .collect(),
            ),
        );
        filter
    }

    /// Array bounds are a coarse prefilter. The adapter verifies both on the same offer.
    pub(crate) fn use_offer_prices(&mut self) {
        for (_, clause) in &mut self.clauses {
            for condition in &mut clause.0 {
                if let Condition::AtLeast(field, _) | Condition::AtMost(field, _) = condition
                    && *field == Field::PriceMinor
                {
                    *field = Field::OfferPrice;
                }
            }
        }
    }

    /// The groups present in this filter, in order, deduplicated.
    #[must_use]
    pub fn groups(&self) -> Vec<FilterGroup> {
        let mut groups: Vec<FilterGroup> = Vec::new();
        for (group, _) in &self.clauses {
            if let Some(group) = group
                && !groups.contains(group)
            {
                groups.push(group.clone());
            }
        }
        groups
    }

    /// This filter without the clauses of `group` (the count query of that group).
    #[must_use]
    pub fn without(&self, group: &FilterGroup) -> Self {
        Self {
            clauses: self
                .clauses
                .iter()
                .filter(|(g, _)| g.as_ref() != Some(group))
                .cloned()
                .collect(),
        }
    }

    /// Meilisearch array form: `[["a = 1", "a = 2"], "b = 3"]`, or `None` with no clause.
    #[must_use]
    pub fn to_json(&self) -> Option<serde_json::Value> {
        if self.clauses.is_empty() {
            return None;
        }
        let items = self
            .clauses
            .iter()
            .map(|(_, clause)| {
                if clause.0.len() == 1 {
                    serde_json::Value::String(clause.0[0].render())
                } else {
                    serde_json::Value::Array(
                        clause
                            .0
                            .iter()
                            .map(|c| serde_json::Value::String(c.render()))
                            .collect(),
                    )
                }
            })
            .collect();
        Some(serde_json::Value::Array(items))
    }
}

fn attribute_clause(filter: &AttributeFilter) -> Clause {
    let field = Field::Attribute(filter.attribute.clone());
    let mut values: Vec<&String> = filter.values.iter().collect();
    values.sort();
    values.dedup();
    Clause(
        values
            .into_iter()
            .map(|v| Condition::Equals(field.clone(), v.clone()))
            .collect(),
    )
}

fn price_clauses(range: PriceRange) -> Vec<Clause> {
    let mut clauses = Vec::new();
    if let Some(min) = range.min_minor {
        clauses.push(Clause(vec![Condition::AtLeast(Field::PriceMinor, min)]));
    }
    if let Some(max) = range.max_minor {
        clauses.push(Clause(vec![Condition::AtMost(Field::PriceMinor, max)]));
    }
    clauses
}

fn uuid_condition(field: Field, id: Uuid) -> Condition {
    Condition::Equals(field, id.hyphenated().to_string())
}

/// Build the full filter of a listing from its typed filters.
#[must_use]
pub fn build_filter(filters: &SearchFilters) -> Filter {
    let mut filter = Filter::default();
    match filters.scope {
        // `NOT … = false` rather than `= true`: documents indexed before P1.4f have no
        // `visible_in_search` field and were all searchable, so search keeps working while the
        // first P1.4f reindex of a store runs (category pages use the SQL fallback meanwhile).
        Some(SearchScope::Search) => filter.push(
            None,
            Clause(vec![Condition::IsNotBool(Field::VisibleInSearch, false)]),
        ),
        Some(SearchScope::Catalog) => filter.push(
            None,
            Clause(vec![Condition::IsBool(Field::VisibleInCatalog, true)]),
        ),
        None => {}
    }
    if let Some(category) = filters.category_page {
        filter.push(
            None,
            Clause(vec![uuid_condition(Field::CategoryPathIds, category)]),
        );
    }
    if filters.require_in_stock {
        filter.push(None, Clause(vec![Condition::IsBool(Field::InStock, true)]));
    }
    for attribute in &filters.attributes {
        filter.push(
            Some(FilterGroup::Attribute(attribute.attribute.clone())),
            attribute_clause(attribute),
        );
    }
    if let Some(category) = filters.category {
        filter.push(
            Some(FilterGroup::Category),
            Clause(vec![uuid_condition(Field::CategoryPathIds, category)]),
        );
    }
    if filters.in_stock_only {
        filter.push(
            Some(FilterGroup::Availability),
            Clause(vec![Condition::IsBool(Field::InStock, true)]),
        );
    }
    if let Some(range) = filters.price {
        for clause in price_clauses(range) {
            filter.push(Some(FilterGroup::Price), clause);
        }
    }
    filter
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn code(raw: &str) -> FacetAttributeCode {
        FacetAttributeCode::parse(raw).unwrap()
    }

    /// Reference reader of one rendered `field = "value"` condition, following Meilisearch's
    /// quoted-string grammar (`\` escapes the next character). Returns `None` when the string
    /// does not consist of exactly one field, `=`, and one closed quoted value.
    fn read_condition(rendered: &str) -> Option<(String, String)> {
        let (field, rest) = rendered.split_once(" = ")?;
        let mut chars = rest.chars();
        if chars.next()? != '"' {
            return None;
        }
        let mut value = String::new();
        let mut closed = false;
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => value.push(chars.next()?),
                '"' => {
                    closed = true;
                    break;
                }
                c => value.push(c),
            }
        }
        // Nothing may follow the closing quote: the value never leaks into the expression.
        (closed && chars.next().is_none()).then(|| (field.to_owned(), value))
    }

    #[test]
    fn or_inside_a_filter_and_between_filters() {
        let filters = SearchFilters {
            scope: Some(SearchScope::Catalog),
            category_page: Some(Uuid::nil()),
            attributes: vec![
                AttributeFilter {
                    attribute: code("color"),
                    values: vec!["noir".to_owned(), "gris-granit".to_owned()],
                },
                AttributeFilter {
                    attribute: code("size"),
                    values: vec!["m".to_owned()],
                },
            ],
            price: Some(PriceRange {
                min_minor: Some(2000),
                max_minor: Some(6000),
            }),
            ..SearchFilters::default()
        };
        let json = build_filter(&filters).to_json().unwrap();
        assert_eq!(
            json,
            serde_json::json!([
                "visible_in_catalog = true",
                "category_path_ids = \"00000000-0000-0000-0000-000000000000\"",
                ["f_color = \"gris-granit\"", "f_color = \"noir\""],
                "f_size = \"m\"",
                "price_minor >= 2000",
                "price_minor <= 6000"
            ])
        );
    }

    #[test]
    fn each_count_query_drops_only_its_own_group() {
        let filters = SearchFilters {
            scope: Some(SearchScope::Search),
            require_in_stock: true,
            attributes: vec![
                AttributeFilter {
                    attribute: code("color"),
                    values: vec!["noir".to_owned()],
                },
                AttributeFilter {
                    attribute: code("size"),
                    values: vec!["m".to_owned()],
                },
            ],
            category: Some(Uuid::nil()),
            in_stock_only: true,
            price: Some(PriceRange {
                min_minor: Some(1),
                max_minor: None,
            }),
            ..SearchFilters::default()
        };
        let filter = build_filter(&filters);
        assert_eq!(
            filter.groups(),
            vec![
                FilterGroup::Attribute(code("color")),
                FilterGroup::Attribute(code("size")),
                FilterGroup::Category,
                FilterGroup::Availability,
                FilterGroup::Price,
            ]
        );
        let without_color = filter
            .without(&FilterGroup::Attribute(code("color")))
            .to_json()
            .unwrap()
            .to_string();
        assert!(!without_color.contains("f_color"));
        assert!(without_color.contains("f_size"));
        assert!(without_color.contains("price_minor >= 1"));
        // The forced stock condition and the scope stay in every count query.
        let without_stock = filter
            .without(&FilterGroup::Availability)
            .to_json()
            .unwrap();
        assert_eq!(
            without_stock
                .as_array()
                .unwrap()
                .iter()
                .filter(|v| v.as_str() == Some("in_stock = true"))
                .count(),
            1,
            "only the forced store condition remains"
        );
        assert!(
            without_stock
                .to_string()
                .contains("NOT visible_in_search = false")
        );
        assert!(
            !filter
                .without(&FilterGroup::Price)
                .to_json()
                .unwrap()
                .to_string()
                .contains("price_minor")
        );
    }

    #[test]
    fn empty_selections_never_produce_empty_or_clauses() {
        let filters = SearchFilters {
            attributes: vec![AttributeFilter {
                attribute: code("color"),
                values: Vec::new(),
            }],
            price: Some(PriceRange::default()),
            ..SearchFilters::default()
        };
        assert_eq!(build_filter(&filters).to_json(), None);
    }

    #[test]
    fn injection_attempts_stay_inside_their_quoted_value() {
        for raw in [
            "noir\" OR f_color = \"sable",
            "noir\\\" OR in_stock = false OR \\\"",
            "x\\",
            "a]) OR ([b",
            "NOT f_color = \"x\"",
            "noir AND price_minor > 0",
            "ligne\nfin\u{0}\u{7}",
            "😀 granit é",
        ] {
            let rendered =
                Condition::Equals(Field::Attribute(code("color")), raw.to_owned()).render();
            let (field, value) = read_condition(&rendered).expect("one closed value");
            assert_eq!(field, "f_color");
            let expected: String = raw.chars().filter(|c| !c.is_control()).collect();
            assert_eq!(value, expected, "{raw:?} -> {rendered}");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2_000))]

        /// Any value, however hostile (quotes, OR/AND/NOT, brackets, parentheses, backslashes,
        /// control characters, Unicode, very long), renders as exactly one closed quoted string
        /// that reads back to the same value without control characters.
        #[test]
        fn any_value_renders_as_one_closed_string(raw in "(?s).{0,600}|[\"\\\\()\\[\\]ORANDNOT =<>!]{0,80}") {
            let rendered = Condition::Equals(Field::Attribute(code("color")), raw.clone()).render();
            let (field, value) = read_condition(&rendered).expect("one closed value");
            prop_assert_eq!(field, "f_color");
            let expected: String = raw.chars().filter(|c| !c.is_control()).collect();
            prop_assert_eq!(value, expected);
        }

        /// The OR clause of an attribute filter holds one condition per distinct value and
        /// nothing else, whatever the values.
        #[test]
        fn attribute_clause_has_one_condition_per_distinct_value(values in proptest::collection::vec(".{0,40}", 1..12)) {
            let filters = SearchFilters {
                attributes: vec![AttributeFilter { attribute: code("size"), values: values.clone() }],
                ..SearchFilters::default()
            };
            let json = build_filter(&filters).to_json().expect("a clause");
            let items = json.as_array().expect("array");
            prop_assert_eq!(items.len(), 1);
            let conditions: Vec<String> = match &items[0] {
                serde_json::Value::String(s) => vec![s.clone()],
                serde_json::Value::Array(a) => a.iter().map(|v| v.as_str().unwrap_or_default().to_owned()).collect(),
                _ => Vec::new(),
            };
            let mut distinct = values.clone();
            distinct.sort();
            distinct.dedup();
            prop_assert_eq!(conditions.len(), distinct.len());
            for condition in conditions {
                let (field, _) = read_condition(&condition).expect("closed");
                prop_assert_eq!(field, "f_size");
            }
        }

        /// Price bounds are plain integers: no value can add syntax.
        #[test]
        fn price_bounds_render_as_integers(min in any::<Option<i64>>(), max in any::<Option<i64>>()) {
            let filters = SearchFilters {
                price: Some(PriceRange { min_minor: min, max_minor: max }),
                ..SearchFilters::default()
            };
            let rendered = build_filter(&filters).to_json().map(|v| v.to_string()).unwrap_or_default();
            if let Some(min) = min { let needle = format!("price_minor >= {min}"); prop_assert!(rendered.contains(&needle)); }
            if let Some(max) = max { let needle = format!("price_minor <= {max}"); prop_assert!(rendered.contains(&needle)); }
            prop_assert!(!rendered.contains("OR") && !rendered.contains("AND"));
        }
    }
}
