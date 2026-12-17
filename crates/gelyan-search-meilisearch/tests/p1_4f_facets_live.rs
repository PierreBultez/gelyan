//! P1.4f live tests against a native **Meilisearch Community Edition** (MIT) daemon: typed
//! filters (OR inside a filter, AND between filters), disjunctive counts from one multi-search,
//! inclusive price bounds without the price filter, visibility scopes, category subtrees,
//! synonyms and stop words, sorts, and hostile filter values.
//!
//! Same contract as `meilisearch_ce_live.rs`: blocking under `CI`, skipped locally when no
//! daemon answers (`MEILISEARCH_URL`, `MEILISEARCH_API_KEY`).

use std::collections::BTreeMap;

use gelyan_ext::{
    AttributeFilter, FacetAttributeCode, FacetFieldValue, FacetFields, FacetRequest, PriceRange,
    SearchDocument, SearchEngine, SearchFilters, SearchHitPayload, SearchIndexSettings, SearchPage,
    SearchQuery, SearchScope, SearchSort,
};
use gelyan_search_meilisearch::{MeilisearchConfig, MeilisearchEngine};
use serde_json::json;
use uuid::Uuid;

fn running_in_ci() -> bool {
    std::env::var("CI").is_ok_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
}

async fn live_engine() -> Option<MeilisearchEngine> {
    let base_url =
        std::env::var("MEILISEARCH_URL").unwrap_or_else(|_| "http://127.0.0.1:7700".to_owned());
    let api_key = std::env::var("MEILISEARCH_API_KEY")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let engine = MeilisearchEngine::new(MeilisearchConfig {
        base_url: base_url.clone(),
        api_key,
    })
    .with_wait_for_tasks(true);
    if engine.is_healthy().await {
        return Some(engine);
    }
    assert!(
        !running_in_ci(),
        "CI=true: no reachable Meilisearch CE daemon at {base_url}"
    );
    eprintln!("SKIPPING P1.4f live Meilisearch test: no daemon at {base_url}");
    None
}

fn code(raw: &str) -> FacetAttributeCode {
    FacetAttributeCode::parse(raw).expect("valid code")
}

struct Doc {
    name: &'static str,
    price_minor: i64,
    in_stock: bool,
    search: bool,
    catalog: bool,
    created: i64,
    categories: Vec<Uuid>,
    colors: &'static [&'static str],
    size: &'static [&'static str],
}

fn document(doc: Doc) -> SearchDocument {
    let mut facets = BTreeMap::new();
    facets.insert(
        code("color"),
        FacetFieldValue::Many(doc.colors.iter().map(|c| (*c).to_owned()).collect()),
    );
    facets.insert(
        code("size"),
        FacetFieldValue::Many(doc.size.iter().map(|c| (*c).to_owned()).collect()),
    );
    SearchDocument {
        product_id: Uuid::now_v7(),
        sku: doc.name.to_uppercase().replace(' ', "-"),
        product_type: "simple".to_owned(),
        name: doc.name.to_owned(),
        slug: doc.name.to_lowercase().replace(' ', "-"),
        path: doc.name.to_lowercase().replace(' ', "-"),
        price_minor: doc.price_minor,
        price_display: format!("{} €", doc.price_minor / 100),
        currency: "EUR".to_owned(),
        in_stock: doc.in_stock,
        visible_in_search: doc.search,
        visible_in_catalog: doc.catalog,
        created_at_ts: doc.created,
        name_sort: doc.name.to_lowercase(),
        category_ids: doc.categories.clone(),
        category_path_ids: doc.categories,
        attributes: json!({}),
        facet_fields: FacetFields(facets),
        ..Default::default()
    }
}

fn settings() -> SearchIndexSettings {
    let mut synonyms = BTreeMap::new();
    // Group « pull ⇄ tricot » and one-way « maille → pull ».
    synonyms.insert("pull".to_owned(), vec!["tricot".to_owned()]);
    synonyms.insert("tricot".to_owned(), vec!["pull".to_owned()]);
    synonyms.insert("maille".to_owned(), vec!["pull".to_owned()]);
    SearchIndexSettings {
        searchable_attributes: vec!["name".to_owned(), "sku".to_owned()],
        filterable_attributes: vec![
            "price_minor".to_owned(),
            "in_stock".to_owned(),
            "visible_in_search".to_owned(),
            "visible_in_catalog".to_owned(),
            "category_path_ids".to_owned(),
            "f_color".to_owned(),
            "f_size".to_owned(),
        ],
        sortable_attributes: vec![
            "price_minor".to_owned(),
            "name_sort".to_owned(),
            "created_at_ts".to_owned(),
        ],
        synonyms,
        stop_words: vec!["le".to_owned(), "la".to_owned()],
        max_total_hits: 5000,
        max_values_per_facet: 500,
    }
}

fn listing(store: &str, query: &str, filters: SearchFilters) -> SearchQuery {
    SearchQuery {
        store_code: store.to_owned(),
        query: query.to_owned(),
        filters,
        facets: FacetRequest {
            attributes: vec![code("color"), code("size")],
            categories: true,
            availability: true,
            price_stats: true,
        },
        sort: SearchSort::Relevance,
        page: Some(SearchPage {
            page: 1,
            hits_per_page: 24,
        }),
        hit_payload: SearchHitPayload::Ids,
        ..Default::default()
    }
}

fn color_filter(values: &[&str]) -> AttributeFilter {
    AttributeFilter {
        attribute: code("color"),
        values: values.iter().map(|v| (*v).to_owned()).collect(),
    }
}

#[tokio::test]
async fn p1_4f_live_filters_counts_bounds_vocabulary_and_injection() {
    let Some(engine) = live_engine().await else {
        return;
    };
    let store = format!("test_p14f_{}", Uuid::now_v7().simple());
    engine
        .configure_index(&store, &settings())
        .await
        .expect("configure index");
    // Idempotent: a second identical configuration succeeds.
    engine
        .configure_index(&store, &settings())
        .await
        .expect("configure index twice");

    let clothes = Uuid::now_v7();
    let pulls = Uuid::now_v7();
    let docs = vec![
        // A configurable parent: ONE document holding the union of its variants' options.
        document(Doc {
            name: "Pull marin",
            price_minor: 6900,
            in_stock: true,
            search: true,
            catalog: true,
            created: 100,
            categories: vec![clothes, pulls],
            colors: &["noir", "gris-granit"],
            size: &["s", "m", "l"],
        }),
        document(Doc {
            name: "Pull col rond",
            price_minor: 5900,
            in_stock: true,
            search: true,
            catalog: true,
            created: 300,
            categories: vec![clothes, pulls],
            colors: &["gris-granit"],
            size: &["m"],
        }),
        document(Doc {
            name: "Pull leger",
            price_minor: 4900,
            in_stock: true,
            search: true,
            catalog: true,
            created: 200,
            categories: vec![clothes, pulls],
            colors: &["sable"],
            size: &["l"],
        }),
        document(Doc {
            name: "Pull epais",
            price_minor: 7900,
            in_stock: false,
            search: true,
            catalog: true,
            created: 400,
            categories: vec![clothes, pulls],
            colors: &["noir"],
            size: &["s"],
        }),
        // Catalogue only: never on the search page.
        document(Doc {
            name: "Pull du soir",
            price_minor: 9900,
            in_stock: true,
            search: false,
            catalog: true,
            created: 500,
            categories: vec![clothes, pulls],
            colors: &["bleu-nuit"],
            size: &["xl"],
        }),
        // Search only: never on a category page.
        document(Doc {
            name: "Echarpe tricot",
            price_minor: 2900,
            in_stock: true,
            search: true,
            catalog: false,
            created: 50,
            categories: vec![clothes],
            colors: &["noir"],
            size: &["m"],
        }),
    ];
    engine
        .upsert_documents(&store, &docs)
        .await
        .expect("upsert");

    // --- Category page, no filter: catalogue scope, subtree, counts, bounds.
    let base = SearchFilters {
        scope: Some(SearchScope::Catalog),
        category_page: Some(pulls),
        ..Default::default()
    };
    let res = engine
        .search(&listing(&store, "", base.clone()))
        .await
        .expect("search");
    assert_eq!(res.total_hits, Some(5));
    let colors = &res.facets.attributes[&code("color")];
    assert_eq!(colors.get("gris-granit"), Some(&2), "parent counted once");
    assert_eq!(colors.get("noir"), Some(&2));
    assert_eq!(res.facets.in_stock, Some(4));
    let price = res.facets.price.expect("price stats");
    assert_eq!((price.min_minor, price.max_minor), (4900, 9900));

    // --- OR inside one filter, counts of the selected filter ignore itself.
    let mut or = base.clone();
    or.attributes = vec![color_filter(&["gris-granit", "sable"])];
    let res = engine
        .search(&listing(&store, "", or.clone()))
        .await
        .expect("or");
    assert_eq!(res.total_hits, Some(3));
    let colors = &res.facets.attributes[&code("color")];
    assert_eq!(
        colors.get("noir"),
        Some(&2),
        "disjunctive: other colours keep counts"
    );
    let sizes = &res.facets.attributes[&code("size")];
    assert_eq!(sizes.get("m"), Some(&2));
    assert_eq!(sizes.get("xl"), None, "zero-count values are absent");

    // --- AND between filters.
    let mut and = or.clone();
    and.attributes.push(AttributeFilter {
        attribute: code("size"),
        values: vec!["m".to_owned()],
    });
    let res = engine.search(&listing(&store, "", and)).await.expect("and");
    assert_eq!(res.total_hits, Some(2));

    // --- Inclusive price bounds; stats computed without the price filter.
    let mut priced = base.clone();
    priced.price = Some(PriceRange {
        min_minor: Some(5900),
        max_minor: Some(6900),
    });
    let res = engine
        .search(&listing(&store, "", priced))
        .await
        .expect("price");
    assert_eq!(res.total_hits, Some(2), "both bounds inclusive");
    let price = res.facets.price.expect("price stats");
    assert_eq!((price.min_minor, price.max_minor), (4900, 9900));

    // --- In-stock switch.
    let mut stock = base.clone();
    stock.in_stock_only = true;
    let res = engine
        .search(&listing(&store, "", stock))
        .await
        .expect("stock");
    assert_eq!(res.total_hits, Some(4));
    assert_eq!(res.facets.in_stock, Some(4));

    // --- Search scope: catalogue-only excluded, search-only included.
    let search_scope = SearchFilters {
        scope: Some(SearchScope::Search),
        ..Default::default()
    };
    let res = engine
        .search(&listing(&store, "pull", search_scope.clone()))
        .await
        .expect("search scope");
    assert_eq!(
        res.total_hits,
        Some(5),
        "4 pulls + « Echarpe tricot » via pull⇄tricot"
    );
    assert_eq!(res.facets.categories.get(&pulls), Some(&4));
    assert_eq!(res.facets.categories.get(&clothes), Some(&5));

    // --- Synonyms: one-way « maille → pull », stop words ignored.
    let res = engine
        .search(&listing(&store, "la maille", search_scope.clone()))
        .await
        .expect("one-way synonym + stop word");
    assert!(res.total_hits.unwrap_or(0) >= 4, "maille finds the pulls");

    // --- Sorts.
    let mut sorted = listing(&store, "", base.clone());
    sorted.sort = SearchSort::PriceAsc;
    let res = engine.search(&sorted).await.expect("price asc");
    let first = res.hit_ids.first().copied();
    assert_eq!(first, Some(docs[2].product_id), "cheapest first");
    sorted.sort = SearchSort::Newest;
    let res = engine.search(&sorted).await.expect("newest");
    assert_eq!(res.hit_ids.first().copied(), Some(docs[4].product_id));
    sorted.sort = SearchSort::NameAsc;
    let res = engine.search(&sorted).await.expect("name asc");
    assert_eq!(res.hit_ids.first().copied(), Some(docs[1].product_id));

    // --- Hostile values are literal option codes: no match, never an error or a leak.
    for hostile in [
        "noir\" OR in_stock = false OR f_color = \"x",
        "noir\\",
        "\\\" OR 1 = 1",
        "noir' OR '1'='1",
        "x\u{0}\u{1b}",
    ] {
        let mut evil = base.clone();
        evil.attributes = vec![color_filter(&[hostile])];
        let res = engine
            .search(&listing(&store, "", evil))
            .await
            .expect("hostile value is a plain string");
        assert_eq!(res.total_hits, Some(0), "{hostile:?}");
    }

    delete_index(&store).await;
}

/// Delete the ephemeral `gelyan_products_<store>` index (best effort).
async fn delete_index(store: &str) {
    let base_url =
        std::env::var("MEILISEARCH_URL").unwrap_or_else(|_| "http://127.0.0.1:7700".to_owned());
    let url = format!(
        "{}/indexes/gelyan_products_{store}",
        base_url.trim_end_matches('/')
    );
    let mut req = reqwest::Client::new().delete(&url);
    if let Some(key) = std::env::var("MEILISEARCH_API_KEY")
        .ok()
        .filter(|k| !k.trim().is_empty())
    {
        req = req.bearer_auth(key.trim());
    }
    let _ = req.send().await;
}

/// S7 against the real filter parser: values made of quotes, backslashes, filter keywords,
/// brackets and Unicode are indexed as facet values, and a typed filter on each one matches
/// exactly that document — never more (no injected `OR`), never fewer (no broken quoting).
#[tokio::test]
async fn p1_4f_live_hostile_facet_values_round_trip_exactly() {
    let Some(engine) = live_engine().await else {
        return;
    };
    let store = format!("test_p14f_esc_{}", Uuid::now_v7().simple());
    engine
        .configure_index(&store, &settings())
        .await
        .expect("settings");
    const HOSTILE: [&str; 9] = [
        r#"noir" OR f_color = "sable"#,
        r#"back\slash"#,
        r#"ends with \"#,
        r#"\" OR 1=1"#,
        "noir OR sable",
        "[a, b] TO IN NOT EXISTS",
        "(gris) AND (bleu)",
        "été 🧶 «maille»",
        "sable",
    ];
    let docs: Vec<SearchDocument> = HOSTILE
        .iter()
        .enumerate()
        .map(|(i, value)| {
            let mut doc = document(Doc {
                name: "Pull",
                price_minor: 1000,
                in_stock: true,
                search: true,
                catalog: true,
                created: i64::try_from(i).expect("small"),
                categories: Vec::new(),
                colors: &[],
                size: &[],
            });
            doc.facet_fields.0.insert(
                code("color"),
                FacetFieldValue::Many(vec![(*value).to_owned()]),
            );
            doc
        })
        .collect();
    engine
        .upsert_documents(&store, &docs)
        .await
        .expect("documents");

    for (i, value) in HOSTILE.iter().enumerate() {
        let filters = SearchFilters {
            scope: Some(SearchScope::Search),
            attributes: vec![color_filter(&[value])],
            ..Default::default()
        };
        let mut query = listing(&store, "", filters);
        query.sort = SearchSort::Newest;
        let res = engine.search(&query).await.expect("typed filter");
        assert_eq!(res.total_hits, Some(1), "{value:?}");
        assert_eq!(res.hit_ids, vec![docs[i].product_id], "{value:?}");
    }

    let both = SearchFilters {
        scope: Some(SearchScope::Search),
        attributes: vec![color_filter(&[HOSTILE[0], HOSTILE[3]])],
        ..Default::default()
    };
    let res = engine
        .search(&listing(&store, "", both))
        .await
        .expect("two hostile values");
    assert_eq!(res.total_hits, Some(2), "OR of exactly those two values");

    delete_index(&store).await;
}
