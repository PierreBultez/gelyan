//! P1.4f storefront search and faceted navigation (`docs/specs/storefront-search-and-facets.md`).
//!
//! `#[sqlx::test]` on native PostgreSQL 18+ under `gelyan_app`, plus live scenarios against a
//! native Meilisearch Community Edition daemon (`MEILISEARCH_URL`, `MEILISEARCH_API_KEY`):
//! blocking under `CI`, skipped locally when no daemon answers.
//!
//! Acceptance criteria covered here: S1 (`s1_*`), S2 (`s2_*`), S4 (`s4_*`), S5 (`s5_*`),
//! S7 (`s7_*`). S3 and S6 are proven by the HTTP and Playwright suites.

use std::sync::Arc;

use gelyan_core::search_vocabulary::{
    SearchReindexState, SearchSynonymInput, add_search_stop_word, create_search_synonym,
    delete_search_stop_word, delete_search_synonym, get_store_reindex_status,
    get_store_search_vocabulary, request_store_reindex, update_search_synonym,
};
use gelyan_core::{
    AsyncWorker, CreateAttributeDefinitionInput, DashboardContext, ListingError, ListingFacet,
    ListingKind, ListingPage, ListingRequest, SearchServiceStatus, UpdateAttributeDefinitionInput,
    WorkerConfig, WorkerStepOutcome, claim_next_job, create_attribute_definition, extend_job_lease,
    get_admin_dashboard, install_demo_data, reindex_store, run_listing,
    update_attribute_definition,
};
use gelyan_ext::{GelyanBuilder, PriceRange, SearchEngine, SearchSort};
use gelyan_search_meilisearch::{MeilisearchConfig, MeilisearchEngine};
use gelyan_types::GelyanError;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(connect_options)
        .await
        .expect("failed to build gelyan_app pool")
}

fn running_in_ci() -> bool {
    std::env::var("CI").is_ok_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
}

fn meili_config() -> MeilisearchConfig {
    MeilisearchConfig {
        base_url: std::env::var("MEILISEARCH_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:7700".to_owned()),
        api_key: std::env::var("MEILISEARCH_API_KEY")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
    }
}

/// A live Meilisearch CE engine, or `None` (local run without daemon: the test is skipped).
async fn live_engine() -> Option<Arc<MeilisearchEngine>> {
    let engine = MeilisearchEngine::new(meili_config()).with_wait_for_tasks(true);
    if engine.is_healthy().await {
        return Some(Arc::new(engine));
    }
    assert!(
        !running_in_ci(),
        "CI=true: no reachable Meilisearch CE daemon for the P1.4f live scenarios"
    );
    eprintln!("SKIPPING P1.4f live scenario: no reachable Meilisearch CE daemon");
    None
}

/// An engine pointed at a closed port: every call fails like a stopped daemon.
fn stopped_engine() -> MeilisearchEngine {
    MeilisearchEngine::new(MeilisearchConfig {
        base_url: "http://127.0.0.1:9".to_owned(),
        api_key: None,
    })
}

async fn delete_live_index(store_code: &str) {
    let config = meili_config();
    let url = format!(
        "{}/indexes/gelyan_products_{store_code}",
        config.base_url.trim_end_matches('/')
    );
    let mut req = reqwest::Client::new().delete(&url);
    if let Some(key) = config.api_key {
        req = req.bearer_auth(key);
    }
    let _ = req.send().await;
}

/// Demo shop with a unique store code, so parallel tests never share a live index.
struct DemoShop {
    store_id: Uuid,
    channel_id: Uuid,
    store_code: String,
    pulls_id: Uuid,
}

async fn demo_shop(migrator: &PgPool) -> DemoShop {
    let report = install_demo_data(migrator).await.expect("demo install");
    let store_code = format!("p14f_{}", Uuid::now_v7().simple());
    sqlx::query("UPDATE stores SET code = $2 WHERE id = $1")
        .bind(report.baseline.store_id)
        .bind(&store_code)
        .execute(migrator)
        .await
        .expect("unique store code");
    let pulls_id: Uuid = sqlx::query_scalar(
        "SELECT target_id FROM route_aliases WHERE path = 'vetements/pulls' AND target_type = 'category'",
    )
    .fetch_one(migrator)
    .await
    .expect("Pulls category");
    DemoShop {
        store_id: report.baseline.store_id,
        channel_id: report.baseline.channel_id,
        store_code,
        pulls_id,
    }
}

fn category_request(shop: &DemoShop, filters: &[(&str, &[&str])]) -> ListingRequest {
    ListingRequest {
        store_code: Some(shop.store_code.clone()),
        category_page: Some(shop.pulls_id),
        attribute_filters: filters
            .iter()
            .map(|(code, values)| {
                (
                    (*code).to_owned(),
                    values.iter().map(|v| (*v).to_owned()).collect(),
                )
            })
            .collect(),
        ..Default::default()
    }
}

fn facet<'a>(page: &'a ListingPage, code: &str) -> &'a ListingFacet {
    page.facets
        .iter()
        .find(|f| f.code == code)
        .unwrap_or_else(|| panic!("facet {code} missing: {:?}", page.facets))
}

fn count(page: &ListingPage, facet_code: &str, option: &str) -> Option<u64> {
    facet(page, facet_code)
        .options
        .iter()
        .find(|o| o.code == option)
        .map(|o| o.count)
}

fn skus(page: &ListingPage) -> Vec<&str> {
    let mut skus: Vec<&str> = page.items.iter().map(|i| i.sku.as_str()).collect();
    skus.sort_unstable();
    skus
}

async fn drain_worker(pool: &PgPool, engine: Arc<dyn SearchEngine>) {
    let registry = GelyanBuilder::new()
        .with_search_engine(engine)
        .build()
        .expect("registry");
    let worker = AsyncWorker::new(pool.clone(), WorkerConfig::default(), &registry);
    for _ in 0..500 {
        match worker.process_one().await.expect("worker step") {
            WorkerStepOutcome::Idle => return,
            WorkerStepOutcome::Completed { .. } => {}
            other => panic!("unexpected worker outcome: {other:?}"),
        }
    }
    panic!("worker never went idle");
}

async fn pending_reindex_jobs(pool: &PgPool, store_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM async_jobs WHERE job_type = 'search.reindex_store'
           AND status = 'pending' AND payload->>'store_id' = $1::text",
    )
    .bind(store_id)
    .fetch_one(pool)
    .await
    .expect("count jobs")
}

// ============================================================================
// Migration and SQL invariants
// ============================================================================

#[sqlx::test(migrations = false)]
async fn migration_clears_invalid_filter_flags_and_copies_search_flags(pool: PgPool) {
    use sqlx::migrate::Migrate;

    gelyan_core::MIGRATOR
        .run_to(20260101000033, &pool)
        .await
        .expect("migrations up to P1.4e");
    for (code, data_type, filterable, sort_order) in [
        ("material_note", "text", true, 3),
        ("finish", "select", true, 20_000),
        ("eco", "boolean", true, 7),
        ("tags", "multiselect", false, 1),
        ("prix", "select", true, 2),
    ] {
        sqlx::query(
            "INSERT INTO attribute_definitions (code, label_i18n, data_type, is_filterable, sort_order)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(code)
        .bind(json!({"fr": code}))
        .bind(data_type)
        .bind(filterable)
        .bind(sort_order)
        .execute(&pool)
        .await
        .expect("legacy attribute");
    }

    let mut conn = pool.acquire().await.expect("connection");
    gelyan_core::MIGRATOR
        .run(&mut *conn)
        .await
        .expect("P1.4f migration on a populated catalogue");
    conn.unlock().await.ok();
    drop(conn);

    let rows: Vec<(String, bool, bool, i32)> = sqlx::query_as(
        "SELECT code, is_filterable, is_filterable_in_search, facet_position
         FROM attribute_definitions WHERE code IN ('material_note','finish','eco','tags','prix')
         ORDER BY code",
    )
    .fetch_all(&pool)
    .await
    .expect("attributes");
    assert_eq!(
        rows,
        vec![
            ("eco".to_owned(), true, true, 7),
            ("finish".to_owned(), true, true, 10_000),
            ("material_note".to_owned(), false, false, 3),
            ("prix".to_owned(), false, false, 2),
            ("tags".to_owned(), false, false, 1),
        ],
        "text and reserved codes lose the flag; search flag copied; position clamped"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn sql_checks_refuse_invalid_filters_and_vocabulary(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;

    let text_filter = sqlx::query(
        "INSERT INTO attribute_definitions (code, label_i18n, data_type, is_filterable)
         VALUES ('note_x', '{\"fr\":\"Note\"}', 'text', TRUE)",
    )
    .execute(&app)
    .await;
    assert!(
        text_filter.is_err(),
        "a text attribute cannot be filterable"
    );
    let text_search_filter = sqlx::query(
        "INSERT INTO attribute_definitions (code, label_i18n, data_type, is_filterable_in_search)
         VALUES ('note_y', '{\"fr\":\"Note\"}', 'text', TRUE)",
    )
    .execute(&app)
    .await;
    assert!(text_search_filter.is_err());
    let reserved = sqlx::query(
        "INSERT INTO attribute_definitions (code, label_i18n, data_type, is_filterable)
         VALUES ('tri', '{\"fr\":\"Tri\"}', 'select', TRUE)",
    )
    .execute(&app)
    .await;
    assert!(reserved.is_err(), "reserved URL parameter");
    let position = sqlx::query(
        "INSERT INTO attribute_definitions (code, label_i18n, data_type, facet_position)
         VALUES ('pos_x', '{\"fr\":\"P\"}', 'select', 10001)",
    )
    .execute(&app)
    .await;
    assert!(position.is_err());

    for (terms, source) in [
        (vec!["pull"], None::<&str>),
        (vec!["Pull", "sweat"], None),
        (vec![" pull", "sweat"], None),
        (vec!["pull", "pull"], None),
        (vec!["pull"], Some("pull")),
        (vec!["pull"], Some("Maille")),
    ] {
        let insert = sqlx::query(
            "INSERT INTO search_synonyms (store_id, terms, one_way_source) VALUES ($1, $2, $3)",
        )
        .bind(shop.store_id)
        .bind(&terms)
        .bind(source)
        .execute(&app)
        .await;
        assert!(insert.is_err(), "{terms:?} / {source:?}");
    }
    let stop = sqlx::query("INSERT INTO search_stop_words (store_id, word) VALUES ($1, 'Le')")
        .bind(shop.store_id)
        .execute(&app)
        .await;
    assert!(stop.is_err(), "stop words are stored lower-case");

    let truncate = sqlx::query("TRUNCATE search_synonyms").execute(&app).await;
    assert!(truncate.is_err(), "gelyan_app cannot TRUNCATE");
}

// ============================================================================
// Admin writes enqueue one deduplicated reindex
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn vocabulary_crud_validates_and_enqueues_one_deduplicated_reindex(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    sqlx::query("DELETE FROM async_jobs WHERE job_type = 'search.reindex_store'")
        .execute(&migrator)
        .await
        .expect("clean jobs");

    let group = create_search_synonym(
        &app,
        shop.store_id,
        &SearchSynonymInput {
            terms: vec!["  Pull ".to_owned(), "SWEAT".to_owned(), "pull".to_owned()],
            one_way_source: None,
        },
    )
    .await
    .expect("group");
    assert_eq!(group.terms, vec!["pull".to_owned(), "sweat".to_owned()]);
    let duplicate = create_search_synonym(
        &app,
        shop.store_id,
        &SearchSynonymInput {
            terms: vec!["sweat".to_owned(), "pull".to_owned()],
            one_way_source: None,
        },
    )
    .await;
    assert!(matches!(duplicate, Err(GelyanError::Conflict { .. })));
    let single = create_search_synonym(
        &app,
        shop.store_id,
        &SearchSynonymInput {
            terms: vec!["pull".to_owned()],
            one_way_source: None,
        },
    )
    .await;
    assert!(matches!(single, Err(GelyanError::Validation { .. })));
    let one_way = create_search_synonym(
        &app,
        shop.store_id,
        &SearchSynonymInput {
            terms: vec!["pull".to_owned()],
            one_way_source: Some("Maille".to_owned()),
        },
    )
    .await
    .expect("one-way");
    assert_eq!(one_way.one_way_source.as_deref(), Some("maille"));
    let updated = update_search_synonym(
        &app,
        shop.store_id,
        one_way.id,
        &SearchSynonymInput {
            terms: vec!["pull".to_owned(), "gilet".to_owned()],
            one_way_source: Some("maille".to_owned()),
        },
    )
    .await
    .expect("update");
    assert_eq!(updated.terms, vec!["gilet".to_owned(), "pull".to_owned()]);

    assert_eq!(
        add_search_stop_word(&app, shop.store_id, "  LE ")
            .await
            .expect("stop word"),
        "le"
    );
    assert!(matches!(
        add_search_stop_word(&app, shop.store_id, "le").await,
        Err(GelyanError::Conflict { .. })
    ));
    assert!(matches!(
        add_search_stop_word(&app, shop.store_id, &"x".repeat(65)).await,
        Err(GelyanError::Validation { .. })
    ));

    let vocabulary = get_store_search_vocabulary(&app, shop.store_id)
        .await
        .expect("vocabulary");
    assert_eq!(vocabulary.synonyms.len(), 2);
    assert_eq!(vocabulary.stop_words, vec!["le".to_owned()]);
    assert_eq!(vocabulary.reindex.state, SearchReindexState::Pending);
    assert_eq!(
        pending_reindex_jobs(&app, shop.store_id).await,
        1,
        "five writes, one pending job"
    );

    delete_search_synonym(&app, shop.store_id, group.id)
        .await
        .expect("delete synonym");
    delete_search_stop_word(&app, shop.store_id, "LE")
        .await
        .expect("delete stop word");
    assert!(matches!(
        delete_search_synonym(&app, shop.store_id, group.id).await,
        Err(GelyanError::NotFound { .. })
    ));
    request_store_reindex(&app, shop.store_id)
        .await
        .expect("manual reindex");
    assert_eq!(pending_reindex_jobs(&app, shop.store_id).await, 1);
    assert!(matches!(
        get_store_search_vocabulary(&app, Uuid::now_v7()).await,
        Err(GelyanError::NotFound { .. })
    ));
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn attribute_filter_changes_enqueue_store_reindex_and_validate_types(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    sqlx::query("DELETE FROM async_jobs WHERE job_type = 'search.reindex_store'")
        .execute(&migrator)
        .await
        .expect("clean jobs");

    let text = create_attribute_definition(
        &app,
        &CreateAttributeDefinitionInput {
            code: "fit_note".to_owned(),
            label_i18n: json!({"fr": "Note de coupe"}),
            data_type: "text".to_owned(),
            is_filterable: true,
            ..Default::default()
        },
    )
    .await;
    assert!(matches!(text, Err(GelyanError::Validation { .. })));
    let reserved = create_attribute_definition(
        &app,
        &CreateAttributeDefinitionInput {
            code: "stock".to_owned(),
            label_i18n: json!({"fr": "Stock"}),
            data_type: "select".to_owned(),
            is_filterable: true,
            ..Default::default()
        },
    )
    .await;
    assert!(matches!(reserved, Err(GelyanError::Validation { .. })));
    assert_eq!(pending_reindex_jobs(&app, shop.store_id).await, 0);

    let fabric = create_attribute_definition(
        &app,
        &CreateAttributeDefinitionInput {
            code: "fabric".to_owned(),
            label_i18n: json!({"fr": "Matière"}),
            data_type: "select".to_owned(),
            is_filterable: true,
            ..Default::default()
        },
    )
    .await
    .expect("filterable select");
    assert!(
        fabric.is_filterable_in_search,
        "search flag defaults to the category flag"
    );
    assert_eq!(pending_reindex_jobs(&app, shop.store_id).await, 1);

    let updated = update_attribute_definition(
        &app,
        fabric.id,
        &UpdateAttributeDefinitionInput {
            is_filterable_in_search: Some(false),
            facet_position: Some(5),
            ..Default::default()
        },
    )
    .await
    .expect("update flags");
    assert!(!updated.is_filterable_in_search);
    assert_eq!(updated.facet_position, 5);
    assert_eq!(
        pending_reindex_jobs(&app, shop.store_id).await,
        1,
        "deduplicated with the pending job"
    );
    let out_of_range = update_attribute_definition(
        &app,
        fabric.id,
        &UpdateAttributeDefinitionInput {
            facet_position: Some(-1),
            ..Default::default()
        },
    )
    .await;
    assert!(matches!(out_of_range, Err(GelyanError::Validation { .. })));
}

// ============================================================================
// Listing validation (no engine needed)
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn listing_rejects_unknown_filters_and_sorts_and_ignores_unknown_options(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    let stopped = stopped_engine();

    for request in [
        category_request(&shop, &[("unknown_attr", &["x"])]),
        category_request(&shop, &[("composition", &["x"])]),
        ListingRequest {
            sort: Some("relevance".to_owned()),
            ..category_request(&shop, &[])
        },
        ListingRequest {
            page_size: Some(30),
            ..category_request(&shop, &[])
        },
        ListingRequest {
            price: Some(PriceRange {
                min_minor: Some(9000),
                max_minor: Some(1000),
            }),
            ..category_request(&shop, &[])
        },
    ] {
        let result = run_listing(&app, Some(&stopped), &request).await;
        assert!(
            matches!(result, Err(ListingError::Invalid { .. })),
            "{request:?}: {result:?}"
        );
    }
    let unknown_option = run_listing(
        &app,
        Some(&stopped),
        &category_request(&shop, &[("color", &["does-not-exist"])]),
    )
    .await
    .expect("unknown option codes are ignored");
    assert!(unknown_option.applied.is_empty());
    let unknown_category = run_listing(
        &app,
        Some(&stopped),
        &ListingRequest {
            category_page: Some(Uuid::now_v7()),
            ..category_request(&shop, &[])
        },
    )
    .await;
    assert!(matches!(unknown_category, Err(ListingError::NotFound(_))));
}

// ============================================================================
// S5: search engine stopped
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn s5_engine_down_category_falls_back_to_sql_and_search_is_unavailable(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    let stopped = stopped_engine();

    let page = run_listing(
        &app,
        Some(&stopped),
        &ListingRequest {
            sort: Some("price_asc".to_owned()),
            ..category_request(&shop, &[("color", &["noir"])])
        },
    )
    .await
    .expect("SQL fallback");
    assert!(page.facets_unavailable);
    assert!(page.facets.is_empty());
    assert!(
        page.applied.is_empty(),
        "filters are dropped in the fallback"
    );
    assert_eq!(page.total, 5, "every Pulls product listed");
    assert_eq!(page.sort, SearchSort::PriceAsc);
    assert_eq!(page.items[0].sku, "KP-PULL-LEGER-SABLE");
    assert!(
        page.sorts.iter().all(|s| matches!(
            s.code,
            SearchSort::Newest | SearchSort::PriceAsc | SearchSort::PriceDesc
        )),
        "fallback sorts only"
    );

    let fallback_name_sort = run_listing(
        &app,
        Some(&stopped),
        &ListingRequest {
            sort: Some("name_asc".to_owned()),
            ..category_request(&shop, &[])
        },
    )
    .await
    .expect("unsupported sort falls back to newest");
    assert_eq!(fallback_name_sort.sort, SearchSort::Newest);

    let search = run_listing(
        &app,
        Some(&stopped),
        &ListingRequest {
            store_code: Some(shop.store_code.clone()),
            query: Some("pull".to_owned()),
            ..Default::default()
        },
    )
    .await;
    assert!(matches!(search, Err(ListingError::SearchUnavailable)));
}

// ============================================================================
// Live scenarios (native Meilisearch CE)
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn s1_pulls_colour_or_size_and_disjunctive_counts_with_configurable_once(migrator: PgPool) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    let summary = reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("reindex");
    assert_eq!(summary.documents_indexed, 11);

    let all = run_listing(&app, Some(engine.as_ref()), &category_request(&shop, &[]))
        .await
        .expect("Pulls");
    assert_eq!(all.kind, ListingKind::Category);
    assert_eq!(
        all.total, 5,
        "configurable parent listed once, catalogue-only included"
    );
    assert_eq!(all.sort, SearchSort::Newest);
    assert_eq!(count(&all, "color", "noir"), Some(2));
    assert_eq!(count(&all, "color", "gris-granit"), Some(2));
    assert_eq!(
        count(&all, "color", "bleu-nuit"),
        Some(1),
        "the archived Bleu nuit variant of the configurable is not counted"
    );
    assert_eq!(count(&all, "in_stock", "true"), Some(4));
    assert!(
        all.facets.iter().all(|f| f.code != "category"),
        "no category filter on a category page"
    );
    let positions: Vec<i32> = all.facets.iter().map(|f| f.position).collect();
    let mut sorted = positions.clone();
    sorted.sort_unstable();
    assert_eq!(positions, sorted, "facets in panel order");

    let either = run_listing(
        &app,
        Some(engine.as_ref()),
        &category_request(&shop, &[("color", &["noir", "gris-granit"])]),
    )
    .await
    .expect("noir OR gris-granit");
    assert_eq!(
        skus(&either),
        vec![
            "KP-PULL-COL-ROND-GRIS",
            "KP-PULL-EPAIS-NOIR",
            "KP-PULL-MARIN"
        ]
    );
    assert_eq!(
        count(&either, "color", "sable"),
        Some(1),
        "other colours keep their counts"
    );
    assert_eq!(count(&either, "color", "bleu-nuit"), Some(1));
    assert_eq!(either.applied.len(), 2);
    assert!(either.applied.iter().any(|a| a.label == "Gris granit"));

    let narrowed = run_listing(
        &app,
        Some(engine.as_ref()),
        &category_request(
            &shop,
            &[("color", &["noir", "gris-granit"]), ("size", &["m"])],
        ),
    )
    .await
    .expect("+ size M");
    assert_eq!(
        skus(&narrowed),
        vec!["KP-PULL-COL-ROND-GRIS", "KP-PULL-MARIN"]
    );
    assert_eq!(count(&narrowed, "color", "noir"), Some(1));
    assert_eq!(count(&narrowed, "color", "gris-granit"), Some(2));
    assert_eq!(
        count(&narrowed, "color", "sable"),
        None,
        "zero counts hidden"
    );
    assert_eq!(count(&narrowed, "size", "s"), Some(2));
    assert_eq!(count(&narrowed, "size", "m"), Some(2));
    assert_eq!(count(&narrowed, "size", "l"), Some(1));

    // In-stock switch and name sort.
    let in_stock = run_listing(
        &app,
        Some(engine.as_ref()),
        &ListingRequest {
            in_stock_only: true,
            sort: Some("name_asc".to_owned()),
            ..category_request(&shop, &[])
        },
    )
    .await
    .expect("in stock");
    assert_eq!(in_stock.total, 4);
    assert_eq!(in_stock.items[0].sku, "KP-PULL-COL-ROND-GRIS");

    // Search page: catalogue-only excluded, category facet present, relevance default.
    let search = run_listing(
        &app,
        Some(engine.as_ref()),
        &ListingRequest {
            store_code: Some(shop.store_code.clone()),
            query: Some("pull".to_owned()),
            ..Default::default()
        },
    )
    .await
    .expect("search");
    assert_eq!(search.sort, SearchSort::Relevance);
    assert!(search.items.iter().all(|i| i.sku != "KP-PULL-SOIR-BLEU"));
    assert!(search.items.iter().any(|i| i.sku == "KP-PULL-MARIN"));
    assert!(search.facets.iter().any(|f| f.code == "category"));
    let in_pulls = run_listing(
        &app,
        Some(engine.as_ref()),
        &ListingRequest {
            store_code: Some(shop.store_code.clone()),
            query: Some("pull".to_owned()),
            category: Some(shop.pulls_id),
            ..Default::default()
        },
    )
    .await
    .expect("search in Pulls");
    assert_eq!(in_pulls.total, 4);
    assert_eq!(
        in_pulls
            .applied
            .iter()
            .find(|a| a.facet == "category")
            .map(|a| a.label.as_str()),
        Some("Pulls"),
        "a sub-category keeps its own name on the chip"
    );
    let foreign = run_listing(
        &app,
        Some(engine.as_ref()),
        &ListingRequest {
            store_code: Some(shop.store_code.clone()),
            query: Some("pull".to_owned()),
            category: Some(Uuid::now_v7()),
            ..Default::default()
        },
    )
    .await;
    assert!(
        matches!(foreign, Err(ListingError::Invalid { .. })),
        "a category outside the store tree is refused"
    );

    // Page past the end.
    let past = run_listing(
        &app,
        Some(engine.as_ref()),
        &ListingRequest {
            page: Some(2),
            ..category_request(&shop, &[])
        },
    )
    .await;
    assert!(matches!(past, Err(ListingError::NotFound(_))));

    delete_live_index(&shop.store_code).await;
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn s2_price_bounds_match_displayed_prices_ttc_b2c_and_ht_b2b_inclusive(migrator: PgPool) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("reindex");

    let all = run_listing(&app, Some(engine.as_ref()), &category_request(&shop, &[]))
        .await
        .expect("Pulls");
    let price = facet(&all, "price").price.clone().expect("price facet");
    assert_eq!((price.min_minor, price.max_minor), (4900, 9900));
    assert_eq!(price.min_display, "49,00\u{202F}€");
    assert_eq!(price.max_display, "99,00\u{202F}€");
    assert_eq!(
        (price.min_whole, price.max_whole, price.minor_per_unit),
        (49, 99, 100)
    );
    let displayed: Vec<&str> = all.items.iter().map(|i| i.price_display.as_str()).collect();
    assert!(displayed.contains(&price.min_display.as_str()));
    assert!(displayed.contains(&price.max_display.as_str()));

    let bounded = run_listing(
        &app,
        Some(engine.as_ref()),
        &ListingRequest {
            price: Some(PriceRange {
                min_minor: Some(5900),
                max_minor: Some(6900),
            }),
            ..category_request(&shop, &[])
        },
    )
    .await
    .expect("bounded");
    assert_eq!(
        skus(&bounded),
        vec!["KP-PULL-COL-ROND-GRIS", "KP-PULL-MARIN"],
        "products at exactly each bound are kept"
    );
    let bounded_price = facet(&bounded, "price").price.clone().expect("price");
    assert_eq!(
        (bounded_price.min_minor, bounded_price.max_minor),
        (4900, 9900),
        "bounds ignore the price filter"
    );
    assert_eq!(bounded_price.selected_min_minor, Some(5900));
    assert!(bounded.applied.iter().any(|a| a.facet == "price"));

    // B2B channel: prices stored and displayed HT.
    let b2b_channel: Uuid = sqlx::query_scalar(
        "INSERT INTO channels (legal_entity_id, code, name, base_currency, default_country, default_tax_included)
         SELECT legal_entity_id, 'pro', 'Pro', base_currency, default_country, FALSE
         FROM channels WHERE id = $1 RETURNING id",
    )
    .bind(shop.channel_id)
    .fetch_one(&migrator)
    .await
    .expect("B2B channel");
    let b2b_code = format!("p14f_pro_{}", Uuid::now_v7().simple());
    let b2b_store: Uuid = sqlx::query_scalar(
        "INSERT INTO stores (channel_id, code, name, locale, base_url, is_default, is_active, root_category_id)
         SELECT $1, $2, 'Boutique Pro', 'fr-FR', 'https://pro.example.test', FALSE, TRUE, root_category_id
         FROM stores WHERE id = $3 RETURNING id",
    )
    .bind(b2b_channel)
    .bind(&b2b_code)
    .bind(shop.store_id)
    .fetch_one(&migrator)
    .await
    .expect("B2B store");
    // The simple pulls: HT price = TTC / 1.2.
    for (sku, ht) in [
        ("KP-PULL-COL-ROND-GRIS", "49.17"),
        ("KP-PULL-LEGER-SABLE", "40.83"),
        ("KP-PULL-EPAIS-NOIR", "65.83"),
    ] {
        sqlx::query(
            "WITH p AS (SELECT id FROM products WHERE sku = $1)
             , ch AS (INSERT INTO product_channels (product_id, channel_id, is_enabled)
                      SELECT id, $2, TRUE FROM p RETURNING product_id)
             , pr AS (INSERT INTO product_prices (product_id, channel_id, customer_group_id, min_qty,
                        currency_code, tax_included, price, valid_period)
                      SELECT id, $2, NULL, 1, 'EUR', FALSE, $3::numeric,
                             tstzrange(now() - interval '1 day', NULL, '[)') FROM p RETURNING product_id)
             INSERT INTO product_translations (product_id, store_id, name, slug)
             SELECT t.product_id, $4, t.name, t.slug FROM product_translations t, p
             WHERE t.product_id = p.id AND t.store_id = $5",
        )
        .bind(sku)
        .bind(b2b_channel)
        .bind(ht)
        .bind(b2b_store)
        .bind(shop.store_id)
        .execute(&migrator)
        .await
        .expect("B2B offer");
    }
    reindex_store(&app, engine.as_ref(), b2b_store, &b2b_code)
        .await
        .expect("reindex B2B");
    let b2b = run_listing(
        &app,
        Some(engine.as_ref()),
        &ListingRequest {
            store_code: Some(b2b_code.clone()),
            query: Some("pull".to_owned()),
            ..Default::default()
        },
    )
    .await
    .expect("B2B search");
    assert_eq!(b2b.total, 3);
    let b2b_price = facet(&b2b, "price").price.clone().expect("B2B price");
    assert_eq!((b2b_price.min_minor, b2b_price.max_minor), (4083, 6583));
    assert_eq!(b2b_price.min_display, "40,83\u{202F}€");
    assert_eq!((b2b_price.min_whole, b2b_price.max_whole), (40, 66));
    assert!(
        b2b.items.iter().all(|i| !i.tax_included),
        "HT on the B2B channel"
    );
    let b2b_bounded = run_listing(
        &app,
        Some(engine.as_ref()),
        &ListingRequest {
            store_code: Some(b2b_code.clone()),
            query: Some("pull".to_owned()),
            price: Some(PriceRange {
                min_minor: Some(4083),
                max_minor: Some(4917),
            }),
            ..Default::default()
        },
    )
    .await
    .expect("B2B bounded");
    assert_eq!(b2b_bounded.total, 2, "both HT bounds inclusive");

    delete_live_index(&shop.store_code).await;
    delete_live_index(&b2b_code).await;
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn s4_admin_synonym_and_stop_word_change_results_after_the_settings_job(migrator: PgPool) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    drain_worker(&app, engine.clone()).await;
    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("reindex");
    let search = |q: &str| ListingRequest {
        store_code: Some(shop.store_code.clone()),
        query: Some(q.to_owned()),
        ..Default::default()
    };

    let before = run_listing(&app, Some(engine.as_ref()), &search("sweat"))
        .await
        .expect("before");
    assert!(
        before.items.iter().all(|i| !i.sku.starts_with("KP-PULL")),
        "no pull matches « sweat » before the synonym"
    );
    let marin_before = run_listing(&app, Some(engine.as_ref()), &search("marin"))
        .await
        .expect("marin before");
    assert_eq!(marin_before.total, 1);

    create_search_synonym(
        &app,
        shop.store_id,
        &SearchSynonymInput {
            terms: vec!["pull".to_owned(), "sweat".to_owned()],
            one_way_source: None,
        },
    )
    .await
    .expect("synonym");
    add_search_stop_word(&app, shop.store_id, "marin")
        .await
        .expect("stop word");
    assert_eq!(
        get_store_reindex_status(&app, shop.store_id)
            .await
            .expect("status")
            .state,
        SearchReindexState::Pending
    );
    drain_worker(&app, engine.clone()).await;
    assert_eq!(
        get_store_reindex_status(&app, shop.store_id)
            .await
            .expect("status")
            .state,
        SearchReindexState::Completed
    );

    let after = run_listing(&app, Some(engine.as_ref()), &search("sweat"))
        .await
        .expect("after");
    assert!(
        after.items.iter().any(|i| i.sku == "KP-PULL-MARIN"),
        "« sweat » finds the pulls after the settings job"
    );
    let marin_after = run_listing(&app, Some(engine.as_ref()), &search("pull marin"))
        .await
        .expect("marin after");
    let pull_only = run_listing(&app, Some(engine.as_ref()), &search("pull"))
        .await
        .expect("pull");
    assert_eq!(
        marin_after.total, pull_only.total,
        "the stop word « marin » is ignored in queries"
    );

    delete_live_index(&shop.store_code).await;
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn s7_hostile_filter_values_never_change_the_filter_meaning(migrator: PgPool) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("reindex");

    let long = "a".repeat(10_000);
    for hostile in [
        "noir\" OR in_stock = false OR f_color = \"x",
        "noir) OR (price_minor > 0",
        "[\"noir\",\"sable\"]",
        "noir\\",
        long.as_str(),
    ] {
        let result = run_listing(
            &app,
            Some(engine.as_ref()),
            &category_request(&shop, &[("color", &[hostile])]),
        )
        .await;
        match result {
            // Unknown option code: ignored, the list is the unfiltered category.
            Ok(page) => {
                assert_eq!(page.total, 5, "{hostile:.40}");
                assert!(page.applied.is_empty());
            }
            Err(ListingError::Invalid { .. }) => {}
            Err(other) => panic!("{hostile:.40}: {other:?}"),
        }
    }
    let hostile_query = run_listing(
        &app,
        Some(engine.as_ref()),
        &ListingRequest {
            store_code: Some(shop.store_code.clone()),
            query: Some("pull\" OR visible_in_search = false".to_owned()),
            ..Default::default()
        },
    )
    .await
    .expect("terms are text, never a filter");
    assert!(
        hostile_query
            .items
            .iter()
            .all(|i| i.sku != "KP-PULL-SOIR-BLEU")
    );

    delete_live_index(&shop.store_code).await;
}

// ============================================================================
// Review fixes: reindex robustness and index state (R1, R2, R3, R7)
// ============================================================================

/// R1: a reindex that fails while another reindex of the same store is already pending is
/// closed as superseded instead of breaking the pending-job unique index.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn failed_reindex_retry_is_superseded_by_a_pending_twin(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    sqlx::query("DELETE FROM async_jobs WHERE job_type = 'search.reindex_store'")
        .execute(&migrator)
        .await
        .expect("clean jobs");

    request_store_reindex(&app, shop.store_id)
        .await
        .expect("first reindex");
    let claimed = gelyan_core::claim_next_job(&app, "default", std::time::Duration::from_secs(300))
        .await
        .expect("claim")
        .expect("a job to claim");
    assert_eq!(claimed.job_type, "search.reindex_store");
    // A synonym change while the first reindex runs enqueues its pending twin.
    request_store_reindex(&app, shop.store_id)
        .await
        .expect("second reindex");
    assert_eq!(pending_reindex_jobs(&app, shop.store_id).await, 1);

    let outcome = gelyan_core::fail_job(&app, &claimed, "engine down", 1, 60)
        .await
        .expect("failure recorded, not a unique violation");
    assert!(
        matches!(outcome, WorkerStepOutcome::Superseded { job_id, .. } if job_id == claimed.id),
        "{outcome:?}"
    );
    assert_eq!(pending_reindex_jobs(&app, shop.store_id).await, 1);
    let (status, error): (String, Option<String>) =
        sqlx::query_as("SELECT status, last_error FROM async_jobs WHERE id = $1")
            .bind(claimed.id)
            .fetch_one(&app)
            .await
            .expect("failed job");
    assert_eq!(status, "dead");
    assert!(error.unwrap_or_default().starts_with("superseded"));
    assert_eq!(
        get_store_reindex_status(&app, shop.store_id)
            .await
            .expect("status")
            .state,
        SearchReindexState::Pending,
        "the Admin shows the pending twin, not a failure"
    );

    // C1: once the twin is done, the dashboard does not count the superseded job as a failure.
    sqlx::query(
        "UPDATE async_jobs SET status = 'completed', completed_at = now()
          WHERE job_type = 'search.reindex_store' AND status = 'pending'",
    )
    .execute(&migrator)
    .await
    .expect("twin done");
    let ctx = DashboardContext {
        demo_mode: true,
        search_engine: Some(Arc::new(gelyan_ext::NoopSearchEngine)),
        stripe_provider: None,
        worker_heartbeat: None,
    };
    let dashboard = get_admin_dashboard(&app, &ctx).await.expect("dashboard");
    assert_eq!(
        dashboard.services.search.status,
        SearchServiceStatus::Ok,
        "{:?}",
        dashboard.services.search
    );
}

/// R7: two reindexes of one store never run at the same time, even when a job outlives its
/// lease and is reclaimed under the same id: the second one re-enqueues itself.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_store_reindex_waits_while_another_holds_the_store_lock(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    sqlx::query("DELETE FROM async_jobs WHERE job_type = 'search.reindex_store'")
        .execute(&migrator)
        .await
        .expect("clean jobs");
    request_store_reindex(&app, shop.store_id)
        .await
        .expect("reindex");

    let mut holder = migrator.acquire().await.expect("lock connection");
    let locked: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_lock(hashtextextended('search.reindex_store:' || $1::text, 0))",
    )
    .bind(shop.store_id)
    .fetch_one(&mut *holder)
    .await
    .expect("take the store lock");
    assert!(locked);

    // A stopped engine: had the reindex run, the job would fail and be retried.
    let registry = GelyanBuilder::new()
        .with_search_engine(Arc::new(stopped_engine()))
        .build()
        .expect("registry");
    let worker = AsyncWorker::new(app.clone(), WorkerConfig::default(), &registry);
    let outcome = worker.process_one().await.expect("worker step");
    assert!(
        matches!(outcome, WorkerStepOutcome::Completed { .. }),
        "{outcome:?}"
    );
    let delayed: bool = sqlx::query_scalar(
        "SELECT run_at > now() FROM async_jobs WHERE job_type = 'search.reindex_store'
           AND status = 'pending' AND payload->>'store_id' = $1::text",
    )
    .bind(shop.store_id)
    .fetch_one(&app)
    .await
    .expect("re-enqueued job");
    assert!(delayed, "runs again once the other reindex is done");

    let _: bool = sqlx::query_scalar(
        "SELECT pg_advisory_unlock(hashtextextended('search.reindex_store:' || $1::text, 0))",
    )
    .bind(shop.store_id)
    .fetch_one(&mut *holder)
    .await
    .expect("release");
}

/// C3: a reindex reclaimed after its lease while its first run still holds the store lock is a
/// duplicate: it completes without queueing a twin (no re-enqueue loop during a long run).
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_reclaimed_copy_of_the_running_reindex_does_not_requeue(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    sqlx::query("DELETE FROM async_jobs WHERE job_type = 'search.reindex_store'")
        .execute(&migrator)
        .await
        .expect("clean jobs");
    request_store_reindex(&app, shop.store_id)
        .await
        .expect("reindex");
    let job_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM async_jobs WHERE job_type = 'search.reindex_store' AND status = 'pending'",
    )
    .fetch_one(&app)
    .await
    .expect("job");

    // The first run of this very job holds both locks (store and job id).
    let mut holder = migrator.acquire().await.expect("lock connection");
    for key in [
        format!("search.reindex_store:{}", shop.store_id),
        format!("search.reindex_job:{job_id}"),
    ] {
        let locked: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1, 0))")
                .bind(&key)
                .fetch_one(&mut *holder)
                .await
                .expect("take lock");
        assert!(locked, "{key}");
    }

    let registry = GelyanBuilder::new()
        .with_search_engine(Arc::new(stopped_engine()))
        .build()
        .expect("registry");
    let worker = AsyncWorker::new(app.clone(), WorkerConfig::default(), &registry);
    let outcome = worker.process_one().await.expect("worker step");
    assert!(
        matches!(outcome, WorkerStepOutcome::Completed { .. }),
        "{outcome:?}"
    );
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM async_jobs WHERE job_type = 'search.reindex_store' AND status = 'pending'",
    )
    .fetch_one(&app)
    .await
    .expect("pending");
    assert_eq!(
        pending, 0,
        "no twin queued by a duplicate of the running job"
    );

    let _: bool = sqlx::query_scalar("SELECT pg_advisory_unlock_all() IS NULL")
        .fetch_one(&mut *holder)
        .await
        .expect("release");
}

/// D1 + D3: a direct reindex (CLI) waits for the store lock, and a caller cancelled while
/// waiting never leaves the lock behind on a pooled session (D1's cancelled-wait case).
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_cancelled_reindex_wait_never_leaks_the_store_lock(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    let key = format!("search.reindex_store:{}", shop.store_id);
    let mut holder = migrator.acquire().await.expect("lock connection");
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1, 0))")
        .bind(&key)
        .fetch_one(&mut *holder)
        .await
        .expect("take the store lock");
    assert!(locked);

    // Another reindex of the store is running: the direct call waits (and is cancelled).
    let engine = stopped_engine();
    let waited = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        reindex_store(&app, &engine, shop.store_id, &shop.store_code),
    )
    .await;
    assert!(
        waited.is_err(),
        "the direct reindex waits for the running one"
    );

    let _: bool = sqlx::query_scalar("SELECT pg_advisory_unlock(hashtextextended($1, 0))")
        .bind(&key)
        .fetch_one(&mut *holder)
        .await
        .expect("release");
    // The cancelled waiter's session was closed, not pooled: nobody holds the lock afterwards.
    // Probed from another pool: advisory locks are re-entrant per session, so a probe on the
    // leaked `app` session itself would wrongly see the lock as free.
    drop(holder);
    let mut free = false;
    for _ in 0..20 {
        let mut probe = migrator.acquire().await.expect("probe connection");
        free = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1, 0))")
            .bind(&key)
            .fetch_one(&mut *probe)
            .await
            .expect("probe");
        if free {
            let _: bool = sqlx::query_scalar("SELECT pg_advisory_unlock(hashtextextended($1, 0))")
                .bind(&key)
                .fetch_one(&mut *probe)
                .await
                .expect("probe release");
            break;
        }
        drop(probe);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(free, "no pooled session kept the store lock");
}

/// D2: a reindex that extends its lease is not reclaimed after the visibility timeout.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn an_extended_lease_keeps_a_long_reindex_claimed(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    sqlx::query("DELETE FROM async_jobs")
        .execute(&migrator)
        .await
        .expect("clean jobs");
    request_store_reindex(&app, shop.store_id)
        .await
        .expect("reindex");
    let visibility = std::time::Duration::from_secs(1);
    let claimed = claim_next_job(&app, "default", visibility)
        .await
        .expect("claim")
        .expect("a job");
    assert!(
        extend_job_lease(&app, &claimed, std::time::Duration::from_secs(600))
            .await
            .expect("extend")
    );
    // Long past the visibility timeout.
    sqlx::query("UPDATE async_jobs SET locked_at = locked_at - interval '1 hour' WHERE id = $1")
        .bind(claimed.id)
        .execute(&migrator)
        .await
        .expect("age the claim");
    assert!(
        claim_next_job(&app, "default", visibility)
            .await
            .expect("claim")
            .is_none(),
        "the extended claim is kept"
    );
    // Once the extension lapses (the worker died), the job is reclaimed as before.
    sqlx::query(
        "UPDATE async_jobs SET lease_extended_until = now() - interval '1 second' WHERE id = $1",
    )
    .bind(claimed.id)
    .execute(&migrator)
    .await
    .expect("lapse");
    let reclaimed = claim_next_job(&app, "default", visibility)
        .await
        .expect("claim")
        .expect("reclaimed");
    assert_eq!(reclaimed.id, claimed.id);
}

/// R2: a filter the merchant just enabled is not asked from the engine before its settings
/// reached it (an unknown facet would fail the whole multi-search and degrade every listing).
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_filter_enabled_before_its_settings_reach_the_engine_never_degrades_listings(
    migrator: PgPool,
) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("reindex");

    create_attribute_definition(
        &app,
        &CreateAttributeDefinitionInput {
            code: "fabric".to_owned(),
            label_i18n: json!({"fr": "Matière"}),
            data_type: "select".to_owned(),
            is_filterable: true,
            ..Default::default()
        },
    )
    .await
    .expect("new filter, reindex only enqueued");

    let page = run_listing(
        &app,
        Some(engine.as_ref()),
        &category_request(&shop, &[("fabric", &["lin"]), ("color", &["noir"])]),
    )
    .await
    .expect("category still served by the engine");
    assert!(!page.facets_unavailable, "no fallback");
    assert_eq!(count(&page, "color", "noir"), Some(2));
    assert!(page.facets.iter().all(|f| f.code != "fabric"));
    assert!(page.applied.iter().all(|a| a.facet != "fabric"));
    let search = run_listing(
        &app,
        Some(engine.as_ref()),
        &ListingRequest {
            store_code: Some(shop.store_code.clone()),
            query: Some("pull".to_owned()),
            ..Default::default()
        },
    )
    .await
    .expect("search still served");
    assert!(search.total > 0);

    drain_worker(&app, engine.clone()).await;
    let state = gelyan_core::load_search_index_state(&app, shop.store_id)
        .await
        .expect("state");
    assert!(state.can_filter("f_fabric"), "applied by the reindex job");
    delete_live_index(&shop.store_code).await;
}

/// R3: while a store index still holds documents from before P1.4f, category pages use the SQL
/// fallback instead of an empty engine answer, and search keeps finding the old documents.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn old_documents_never_empty_listings_before_the_first_current_reindex(migrator: PgPool) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("reindex");
    let state = gelyan_core::load_search_index_state(&app, shop.store_id)
        .await
        .expect("state");
    assert!(state.documents_current());

    // Rewrite one document in its pre-P1.4f shape and mark the index as not rebuilt yet.
    let sable: Uuid =
        sqlx::query_scalar("SELECT id FROM products WHERE sku = 'KP-PULL-LEGER-SABLE'")
            .fetch_one(&app)
            .await
            .expect("Sable");
    let config = meili_config();
    let base = format!(
        "{}/indexes/gelyan_products_{}",
        config.base_url.trim_end_matches('/'),
        shop.store_code
    );
    let client = reqwest::Client::new();
    let auth = |req: reqwest::RequestBuilder| match &config.api_key {
        Some(key) => req.bearer_auth(key),
        None => req,
    };
    let mut doc: serde_json::Value = auth(client.get(format!("{base}/documents/{sable}")))
        .send()
        .await
        .expect("get document")
        .json()
        .await
        .expect("document json");
    for field in [
        "visible_in_search",
        "visible_in_catalog",
        "category_path_ids",
    ] {
        doc.as_object_mut().expect("object").remove(field);
    }
    let task: serde_json::Value = auth(client.put(format!("{base}/documents")))
        .json(&json!([doc]))
        .send()
        .await
        .expect("replace document")
        .json()
        .await
        .expect("task");
    let uid = task["taskUid"].as_u64().expect("task uid");
    for _ in 0..200 {
        let status: serde_json::Value = auth(client.get(format!(
            "{}/tasks/{uid}",
            config.base_url.trim_end_matches('/')
        )))
        .send()
        .await
        .expect("task")
        .json()
        .await
        .expect("task json");
        if status["status"] == "succeeded" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    sqlx::query("UPDATE search_index_states SET document_schema = 0 WHERE store_id = $1")
        .bind(shop.store_id)
        .execute(&migrator)
        .await
        .expect("old schema");

    let category = run_listing(&app, Some(engine.as_ref()), &category_request(&shop, &[]))
        .await
        .expect("category");
    assert!(
        category.facets_unavailable,
        "SQL fallback, not an empty page"
    );
    assert_eq!(category.total, 5);

    let search = run_listing(
        &app,
        Some(engine.as_ref()),
        &ListingRequest {
            store_code: Some(shop.store_code.clone()),
            query: Some("sable".to_owned()),
            ..Default::default()
        },
    )
    .await
    .expect("search");
    assert!(
        search.items.iter().any(|i| i.sku == "KP-PULL-LEGER-SABLE"),
        "a document without visible_in_search is still searchable"
    );

    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("reindex");
    let category = run_listing(&app, Some(engine.as_ref()), &category_request(&shop, &[]))
        .await
        .expect("category");
    assert!(!category.facets_unavailable, "engine once rebuilt");
    delete_live_index(&shop.store_code).await;
}
