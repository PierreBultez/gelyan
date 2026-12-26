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
    get_admin_dashboard, install_test_catalog, reindex_store, run_listing,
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
    let report = install_test_catalog(migrator).await.expect("demo install");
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
    // Both consumers of `gelyan-server`: the default queue and the reindex queue.
    let workers = [
        AsyncWorker::new(pool.clone(), WorkerConfig::default(), &registry),
        AsyncWorker::new(pool.clone(), reindex_worker_config(), &registry),
    ];
    for _ in 0..500 {
        let mut idle = true;
        for worker in &workers {
            match worker.process_one().await.expect("worker step") {
                WorkerStepOutcome::Idle => {}
                WorkerStepOutcome::Completed { .. } => idle = false,
                other => panic!("unexpected worker outcome: {other:?}"),
            }
        }
        if idle {
            return;
        }
    }
    panic!("worker never went idle");
}

fn reindex_worker_config() -> WorkerConfig {
    WorkerConfig {
        queue: gelyan_core::SEARCH_REINDEX_QUEUE.to_owned(),
        ..WorkerConfig::default()
    }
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
    assert_eq!(
        db_refusal(text_filter),
        (
            "23514".to_owned(),
            "chk_attribute_definitions_filter_types".to_owned()
        ),
        "a text attribute cannot be filterable"
    );
    let text_search_filter = sqlx::query(
        "INSERT INTO attribute_definitions (code, label_i18n, data_type, is_filterable_in_search)
         VALUES ('note_y', '{\"fr\":\"Note\"}', 'text', TRUE)",
    )
    .execute(&app)
    .await;
    assert_eq!(
        db_refusal(text_search_filter),
        (
            "23514".to_owned(),
            "chk_attribute_definitions_filter_types".to_owned()
        )
    );
    let reserved = sqlx::query(
        "INSERT INTO attribute_definitions (code, label_i18n, data_type, is_filterable)
         VALUES ('tri', '{\"fr\":\"Tri\"}', 'select', TRUE)",
    )
    .execute(&app)
    .await;
    assert_eq!(
        db_refusal(reserved),
        (
            "23514".to_owned(),
            "chk_attribute_definitions_filter_reserved_codes".to_owned()
        ),
        "reserved URL parameter"
    );
    let position = sqlx::query(
        "INSERT INTO attribute_definitions (code, label_i18n, data_type, facet_position)
         VALUES ('pos_x', '{\"fr\":\"P\"}', 'select', 10001)",
    )
    .execute(&app)
    .await;
    assert_eq!(
        db_refusal(position),
        (
            "23514".to_owned(),
            "chk_attribute_definitions_facet_position".to_owned()
        )
    );

    for (terms, source, constraint) in [
        (vec!["pull"], None::<&str>, "chk_search_synonyms_group_size"),
        (
            vec!["Pull", "sweat"],
            None,
            "chk_search_synonyms_terms_valid",
        ),
        (
            vec![" pull", "sweat"],
            None,
            "chk_search_synonyms_terms_valid",
        ),
        (
            vec!["pull", "pull"],
            None,
            "chk_search_synonyms_terms_valid",
        ),
        (
            vec!["pull"],
            Some("pull"),
            "chk_search_synonyms_one_way_source",
        ),
        (
            vec!["pull"],
            Some("Maille"),
            "chk_search_synonyms_one_way_source",
        ),
        (
            vec!["pull"],
            Some("."),
            "chk_search_synonyms_one_way_source",
        ),
        (
            vec!["pull"],
            Some("ma\u{7}ille"),
            "chk_search_synonyms_one_way_source",
        ),
    ] {
        let insert = sqlx::query(
            "INSERT INTO search_synonyms (store_id, terms, one_way_source) VALUES ($1, $2, $3)",
        )
        .bind(shop.store_id)
        .bind(&terms)
        .bind(source)
        .execute(&app)
        .await;
        assert_eq!(
            db_refusal(insert),
            ("23514".to_owned(), constraint.to_owned()),
            "{terms:?} / {source:?}"
        );
    }
    let stop = sqlx::query("INSERT INTO search_stop_words (store_id, word) VALUES ($1, 'Le')")
        .bind(shop.store_id)
        .execute(&app)
        .await;
    assert_eq!(
        db_refusal(stop),
        ("23514".to_owned(), "chk_search_stop_words_word".to_owned()),
        "stop words are stored lower-case"
    );

    let truncate = sqlx::query("TRUNCATE search_synonyms").execute(&app).await;
    assert_eq!(
        db_refusal(truncate).0,
        "42501",
        "gelyan_app cannot TRUNCATE (insufficient privilege)"
    );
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
    assert!(
        all.items
            .iter()
            .find(|item| item.sku == "KP-PULL-MARIN")
            .and_then(|item| item.variant_query.as_deref())
            .is_none(),
        "an unfiltered card keeps its aggregate presentation"
    );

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
    let claimed = gelyan_core::claim_next_job(
        &app,
        gelyan_core::SEARCH_REINDEX_QUEUE,
        std::time::Duration::from_secs(300),
    )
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
    let worker = AsyncWorker::new(app.clone(), reindex_worker_config(), &registry);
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

/// C3 + P14F-027: a reindex reclaimed after its lease while its first run still holds the store
/// lock never counts as the rebuild: it schedules one delayed catch-up (deduplicated), so a
/// first run that then fails is always retried.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_reclaimed_copy_of_the_running_reindex_schedules_one_catch_up(migrator: PgPool) {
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

    // The first run of this very job holds the store lock.
    let mut holder = migrator.acquire().await.expect("lock connection");
    for key in [format!("search.reindex_store:{}", shop.store_id)] {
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
    let worker = AsyncWorker::new(app.clone(), reindex_worker_config(), &registry);
    let outcome = worker.process_one().await.expect("worker step");
    assert!(
        matches!(outcome, WorkerStepOutcome::Completed { .. }),
        "{outcome:?}"
    );
    let (pending, delayed, copy_status): (i64, bool, String) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE status = 'pending'),
                COALESCE(bool_and(run_at > now()) FILTER (WHERE status = 'pending'), FALSE),
                MAX(status) FILTER (WHERE id = $1)
           FROM async_jobs WHERE job_type = 'search.reindex_store'",
    )
    .bind(job_id)
    .fetch_one(&app)
    .await
    .expect("pending");
    assert_eq!(pending, 1, "one catch-up after the running reindex");
    assert!(delayed, "the catch-up waits for the running reindex");
    assert_eq!(copy_status, "completed");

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
    let claimed = claim_next_job(&app, gelyan_core::SEARCH_REINDEX_QUEUE, visibility)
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
        claim_next_job(&app, gelyan_core::SEARCH_REINDEX_QUEUE, visibility)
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
    let reclaimed = claim_next_job(&app, gelyan_core::SEARCH_REINDEX_QUEUE, visibility)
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

/// Send one request to the live engine and wait for its task to succeed (panics otherwise).
async fn meili_task(req: reqwest::RequestBuilder) {
    let config = meili_config();
    let auth = |req: reqwest::RequestBuilder| match &config.api_key {
        Some(key) => req.bearer_auth(key),
        None => req,
    };
    let task: serde_json::Value = auth(req)
        .send()
        .await
        .expect("engine request")
        .json()
        .await
        .expect("task json");
    let uid = task["taskUid"].as_u64().expect("task uid");
    for _ in 0..400 {
        let status: serde_json::Value = auth(reqwest::Client::new().get(format!(
            "{}/tasks/{uid}",
            config.base_url.trim_end_matches('/')
        )))
        .send()
        .await
        .expect("task")
        .json()
        .await
        .expect("task json");
        match status["status"].as_str() {
            Some("succeeded") => return,
            Some("failed" | "canceled") => panic!("engine task {uid} did not succeed: {status}"),
            _ => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    }
    panic!("engine task {uid} never finished");
}

/// GET a JSON document of the live engine.
async fn meili_get(path: &str) -> (reqwest::StatusCode, serde_json::Value) {
    let config = meili_config();
    let mut req =
        reqwest::Client::new().get(format!("{}{path}", config.base_url.trim_end_matches('/')));
    if let Some(key) = &config.api_key {
        req = req.bearer_auth(key);
    }
    let resp = req.send().await.expect("engine GET");
    let status = resp.status();
    (status, resp.json().await.unwrap_or(serde_json::Value::Null))
}

fn meili_request(method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
    let config = meili_config();
    reqwest::Client::new().request(
        method,
        format!("{}{path}", config.base_url.trim_end_matches('/')),
    )
}

/// R3 + P14F-001/002/003: an index that holds ONLY documents from before P1.4f (no document
/// carries `visible_in_search`, `visible_in_catalog` nor `category_path_ids`) never empties a
/// listing: neither while its settings are still those of Sprint 3 (no state row yet), nor once
/// the P1.4f settings are applied and the first full reindex has not run.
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
    let index = format!("/indexes/gelyan_products_{}", shop.store_code);

    // Rebuild the index from scratch with every document in its pre-P1.4f shape, and the
    // Sprint 3 settings (the new fields are not filterable yet).
    let (_, page) = meili_get(&format!("{index}/documents?limit=1000")).await;
    let mut docs: Vec<serde_json::Value> = page["results"].as_array().expect("docs").clone();
    assert!(docs.len() >= 5);
    for doc in &mut docs {
        let object = doc.as_object_mut().expect("object");
        object.retain(|key, _| !key.starts_with("f_"));
        for field in [
            "offers",
            "visible_in_search",
            "visible_in_catalog",
            "category_path_ids",
            "name_sort",
            "created_at_ts",
        ] {
            object.remove(field);
        }
    }
    delete_live_index(&shop.store_code).await;
    meili_task(
        meili_request(
            reqwest::Method::POST,
            &format!("{index}/documents?primaryKey=product_id"),
        )
        .json(&docs),
    )
    .await;
    meili_task(
        meili_request(reqwest::Method::PATCH, &format!("{index}/settings")).json(&json!({
            "filterableAttributes": ["price_minor", "in_stock", "category_ids", "product_type"],
            "searchableAttributes": ["name", "sku", "variant_skus", "short_description", "category_names"],
        })),
    )
    .await;
    let (_, sample) = meili_get(&format!("{index}/documents?limit=1000")).await;
    assert!(
        sample["results"]
            .as_array()
            .expect("docs")
            .iter()
            .all(|d| d.get("visible_in_search").is_none() && d.get("category_path_ids").is_none()),
        "the index really holds old documents only"
    );
    sqlx::query("DELETE FROM search_index_states WHERE store_id = $1")
        .bind(shop.store_id)
        .execute(&migrator)
        .await
        .expect("no applied state yet");

    let search_request = ListingRequest {
        store_code: Some(shop.store_code.clone()),
        query: Some("sable".to_owned()),
        ..Default::default()
    };
    let assert_found = |page: &ListingPage, when: &str| {
        assert!(
            page.items.iter().any(|i| i.sku == "KP-PULL-LEGER-SABLE"),
            "{when}: Sable found"
        );
    };
    // Settings still those of Sprint 3: the search never asks for the new fields.
    let search = run_listing(&app, Some(engine.as_ref()), &search_request)
        .await
        .expect("search before the P1.4f settings");
    assert_found(&search, "old settings");
    let instant = gelyan_core::search_storefront_products(
        &app,
        engine.as_ref(),
        Some(&shop.store_code),
        "sable",
        8,
        0,
    )
    .await
    .expect("instant search before the P1.4f settings");
    assert!(instant.hits.iter().any(|h| h.sku == "KP-PULL-LEGER-SABLE"));
    let category = run_listing(&app, Some(engine.as_ref()), &category_request(&shop, &[]))
        .await
        .expect("category");
    assert!(
        category.facets_unavailable,
        "SQL fallback, not an empty page"
    );
    assert_eq!(category.total, 5);

    // P1.4f settings applied, documents still old: `NOT visible_in_search = false` keeps them.
    gelyan_core::sync_search_settings_all_stores(&app, engine.as_ref())
        .await
        .expect("settings");
    let state = gelyan_core::load_search_index_state(&app, shop.store_id)
        .await
        .expect("state");
    assert!(state.can_filter("visible_in_search") && !state.documents_current());
    let search = run_listing(&app, Some(engine.as_ref()), &search_request)
        .await
        .expect("search after the P1.4f settings");
    assert_found(&search, "new settings");
    let instant = gelyan_core::search_storefront_products(
        &app,
        engine.as_ref(),
        Some(&shop.store_code),
        "sable",
        8,
        0,
    )
    .await
    .expect("instant search after the P1.4f settings");
    assert!(instant.hits.iter().any(|h| h.sku == "KP-PULL-LEGER-SABLE"));
    let category = run_listing(&app, Some(engine.as_ref()), &category_request(&shop, &[]))
        .await
        .expect("category");
    assert!(category.facets_unavailable);

    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("reindex");
    let category = run_listing(&app, Some(engine.as_ref()), &category_request(&shop, &[]))
        .await
        .expect("category");
    assert!(!category.facets_unavailable, "engine once rebuilt");
    delete_live_index(&shop.store_code).await;
}

// ============================================================================
// Review P14F regressions
// ============================================================================

/// SQLSTATE and constraint name of a refused statement.
#[track_caller]
fn db_refusal<T: std::fmt::Debug>(result: Result<T, sqlx::Error>) -> (String, String) {
    let err = result.expect_err("statement must be refused");
    let db = err.as_database_error().expect("database error");
    (
        db.code().map(|c| c.into_owned()).unwrap_or_default(),
        db.constraint().unwrap_or_default().to_owned(),
    )
}

/// P14F-009/011/016/026/042: SQL invariants added by the review, with their SQLSTATE.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn review_sql_invariants_refuse_clashes_and_reserved_codes(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;

    // P14F-009: two store codes that map to the same index uid are refused.
    let clash = format!("{}.X", shop.store_code);
    sqlx::query("UPDATE stores SET code = $2 WHERE id = $1")
        .bind(shop.store_id)
        .bind(&clash)
        .execute(&migrator)
        .await
        .expect("a lone store may use any code");
    let twin = sqlx::query(
        "INSERT INTO stores (channel_id, code, name, base_url) VALUES ($1, $2, 'Twin', 'https://twin.example.test')",
    )
    .bind(shop.channel_id)
    .bind(clash.to_lowercase().replace('.', "_"))
    .execute(&migrator)
    .await;
    assert_eq!(
        db_refusal(twin),
        (
            "23505".to_owned(),
            "uq_stores_search_index_suffix".to_owned()
        )
    );

    // P14F-011/042: built-in facet codes and campaign parameters are reserved.
    for code in [
        "price",
        "in_stock",
        "category",
        "tri",
        "gclid",
        "utm_source",
        "utm_custom",
    ] {
        let insert = sqlx::query(
            "INSERT INTO attribute_definitions (code, label_i18n, data_type, is_filterable)
             VALUES ($1, '{\"fr\":\"X\"}', 'select', TRUE)",
        )
        .bind(code)
        .execute(&app)
        .await;
        assert_eq!(
            db_refusal(insert),
            (
                "23514".to_owned(),
                "chk_attribute_definitions_filter_reserved_codes".to_owned()
            ),
            "{code}"
        );
    }
    sqlx::query(
        "INSERT INTO attribute_definitions (code, label_i18n, data_type, is_filterable)
         VALUES ('utmost', '{\"fr\":\"X\"}', 'select', TRUE)",
    )
    .execute(&app)
    .await
    .expect("only the utm_ prefix is reserved");

    // P14F-016 and control characters: refused by SQL and by the service.
    for terms in [
        vec![".", "pull"],
        vec!["..", "pull"],
        vec!["pu\u{7}ll", "pull"],
    ] {
        let insert = sqlx::query("INSERT INTO search_synonyms (store_id, terms) VALUES ($1, $2)")
            .bind(shop.store_id)
            .bind(&terms)
            .execute(&app)
            .await;
        assert_eq!(db_refusal(insert).0, "23514", "{terms:?}");
    }
    for word in [".", "..", "le\u{1f}"] {
        let insert = sqlx::query("INSERT INTO search_stop_words (store_id, word) VALUES ($1, $2)")
            .bind(shop.store_id)
            .bind(word)
            .execute(&app)
            .await;
        assert_eq!(
            db_refusal(insert),
            ("23514".to_owned(), "chk_search_stop_words_word".to_owned()),
            "{word:?}"
        );
    }
    let dot = create_search_synonym(
        &app,
        shop.store_id,
        &SearchSynonymInput {
            terms: vec![".".to_owned(), "pull".to_owned()],
            one_way_source: None,
        },
    )
    .await;
    assert!(
        matches!(dot, Err(GelyanError::Validation { .. })),
        "{dot:?}"
    );

    // P14F-026: a group of 20 terms of 64 characters fits the unique index, a twin does not.
    let big: Vec<String> = (0..20)
        .map(|i| format!("{i:02}{}", "a".repeat(62)))
        .collect();
    sqlx::query("INSERT INTO search_synonyms (store_id, terms) VALUES ($1, $2)")
        .bind(shop.store_id)
        .bind(&big)
        .execute(&app)
        .await
        .expect("the largest allowed group is indexable");
    let twin_group = sqlx::query("INSERT INTO search_synonyms (store_id, terms) VALUES ($1, $2)")
        .bind(shop.store_id)
        .bind(&big)
        .execute(&app)
        .await;
    assert_eq!(
        db_refusal(twin_group),
        (
            "23505".to_owned(),
            "uq_search_synonyms_group_terms".to_owned()
        )
    );
}

/// P14F-017: concurrent additions never exceed the stop-word quota.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn concurrent_stop_words_never_exceed_the_quota(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    let quota = gelyan_core::search_vocabulary::MAX_STOP_WORDS;
    sqlx::query(
        "INSERT INTO search_stop_words (store_id, word)
         SELECT $1, 'mot' || g FROM generate_series(1, $2) g",
    )
    .bind(shop.store_id)
    .bind(quota - 1)
    .execute(&migrator)
    .await
    .expect("fill up to one below the quota");

    let attempts = (0..6).map(|i| {
        let app = app.clone();
        let store_id = shop.store_id;
        tokio::spawn(
            async move { add_search_stop_word(&app, store_id, &format!("dernier{i}")).await },
        )
    });
    let mut accepted = 0;
    for handle in attempts {
        if handle.await.expect("task").is_ok() {
            accepted += 1;
        }
    }
    assert_eq!(accepted, 1, "only one slot was left");
    let total: i64 =
        sqlx::query_scalar("SELECT count(*) FROM search_stop_words WHERE store_id = $1")
            .bind(shop.store_id)
            .fetch_one(&app)
            .await
            .expect("count");
    assert_eq!(total, quota);
}

/// Sets the demo price of a product on the shop channel.
async fn set_channel_price(
    migrator: &PgPool,
    shop: &DemoShop,
    sku: &str,
    price: &str,
    tax_included: bool,
) {
    sqlx::query(
        "UPDATE product_prices SET price = $3::numeric, tax_included = $4
          WHERE channel_id = $2 AND product_id = (SELECT id FROM products WHERE sku = $1)",
    )
    .bind(sku)
    .bind(shop.channel_id)
    .bind(price)
    .bind(tax_included)
    .execute(migrator)
    .await
    .expect("price");
}

fn fallback_price_order(page: &ListingPage) -> Vec<(&str, String)> {
    page.items
        .iter()
        .map(|i| (i.sku.as_str(), i.price.amount.to_string()))
        .collect()
}

/// P14F-022/023: on a TTC channel, an HT price is shown and sorted on the TTC basis, and a
/// configurable sorts by its cheapest in-stock variant (the SQL fallback ordering).
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn sql_price_sort_uses_the_channel_basis_and_in_stock_variants(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    // 60.00 HT = 72.00 TTC: before the fix it sorted as 60 and showed 60.00.
    set_channel_price(&migrator, &shop, "KP-PULL-LEGER-SABLE", "60.00", false).await;
    // The black variants (69.00) are the cheapest but sold out once emptied.
    for sku in ["KP-PULL-MARIN-NOIR-S", "KP-PULL-MARIN-NOIR-M"] {
        set_channel_price(&migrator, &shop, sku, "50.00", true).await;
        sqlx::query(
            "UPDATE inventory_items SET quantity = 0, reserved_qty = 0
              WHERE product_id = (SELECT id FROM products WHERE sku = $1)",
        )
        .bind(sku)
        .execute(&migrator)
        .await
        .expect("sold out");
    }
    let stopped = stopped_engine();
    let page = run_listing(
        &app,
        Some(&stopped),
        &ListingRequest {
            sort: Some("price_asc".to_owned()),
            ..category_request(&shop, &[])
        },
    )
    .await
    .expect("SQL fallback");
    assert!(page.facets_unavailable);
    let order: Vec<&str> = page.items.iter().map(|i| i.sku.as_str()).collect();
    assert_eq!(
        order,
        [
            "KP-PULL-COL-ROND-GRIS",
            "KP-PULL-LEGER-SABLE",
            "KP-PULL-MARIN",
            "KP-PULL-EPAIS-NOIR",
            "KP-PULL-SOIR-BLEU",
        ],
        "{:?}",
        fallback_price_order(&page)
    );
    let sable = page
        .items
        .iter()
        .find(|i| i.sku == "KP-PULL-LEGER-SABLE")
        .expect("Sable");
    assert_eq!(sable.price.amount.to_string(), "72.00");
    assert!(sable.tax_included);
}

/// P14F-028/029: a dead job has a completion time, and a reindex job alone does not move the
/// dashboard's « last synced » time: indexed documents do.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn dashboard_last_sync_follows_indexed_documents_and_dead_jobs_complete(migrator: PgPool) {
    let _shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    sqlx::query("DELETE FROM async_jobs")
        .execute(&migrator)
        .await
        .expect("clean");

    let id = gelyan_core::enqueue_async_job(&app, "p14f_test", "p14f.noop", &json!({}), 1)
        .await
        .expect("enqueue");
    let claimed = claim_next_job(&app, "p14f_test", std::time::Duration::from_secs(60))
        .await
        .expect("claim")
        .expect("job");
    assert_eq!(claimed.id, id);
    let outcome = gelyan_core::fail_job(&app, &claimed, "boom", 1, 60)
        .await
        .expect("fail");
    assert!(matches!(outcome, WorkerStepOutcome::DeadLettered { .. }));
    let completed: bool =
        sqlx::query_scalar("SELECT completed_at IS NOT NULL FROM async_jobs WHERE id = $1")
            .bind(id)
            .fetch_one(&app)
            .await
            .expect("dead job");
    assert!(completed, "a dead job records when it stopped");

    sqlx::query("DELETE FROM async_jobs")
        .execute(&migrator)
        .await
        .expect("clean");
    sqlx::query("DELETE FROM search_index_states")
        .execute(&migrator)
        .await
        .expect("clean");
    sqlx::query(
        "INSERT INTO async_jobs (queue, job_type, payload, status, completed_at)
         VALUES ('search_reindex', 'search.reindex_store', '{}', 'completed', now())",
    )
    .execute(&migrator)
    .await
    .expect("a completed reindex job");
    let ctx = DashboardContext {
        demo_mode: true,
        search_engine: Some(Arc::new(gelyan_ext::NoopSearchEngine)),
        stripe_provider: None,
        worker_heartbeat: None,
    };
    let dashboard = get_admin_dashboard(&app, &ctx).await.expect("dashboard");
    assert_eq!(
        dashboard.services.search.last_synced_at, None,
        "a reindex job is not a sync until its documents are indexed"
    );
}

/// An engine that refuses the settings of one store and accepts every other call.
struct RefusingStoreEngine {
    refused: String,
}

#[async_trait::async_trait]
impl SearchEngine for RefusingStoreEngine {
    async fn configure_index(
        &self,
        store_code: &str,
        _settings: &gelyan_ext::SearchIndexSettings,
    ) -> Result<(), GelyanError> {
        if store_code == self.refused {
            return Err(GelyanError::ServiceUnavailable {
                message: "refused".to_owned(),
            });
        }
        Ok(())
    }
    async fn upsert_documents(
        &self,
        _store_code: &str,
        _documents: &[gelyan_ext::SearchDocument],
    ) -> Result<(), GelyanError> {
        Ok(())
    }
    async fn delete_documents(&self, _store_code: &str, _ids: &[Uuid]) -> Result<(), GelyanError> {
        Ok(())
    }
    async fn search(
        &self,
        _query: &gelyan_ext::SearchQuery,
    ) -> Result<gelyan_ext::SearchResults, GelyanError> {
        Ok(gelyan_ext::SearchResults::default())
    }
}

/// P14F-030: one store refusing its settings does not leave the others on stale ones.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn one_refused_store_does_not_block_the_settings_of_the_others(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO stores (channel_id, code, name, base_url, root_category_id)
         SELECT channel_id, 'aaa_first', 'First', 'https://first.example.test', root_category_id
         FROM stores WHERE id = $1 RETURNING id",
    )
    .bind(shop.store_id)
    .fetch_one(&migrator)
    .await
    .expect("second store");
    sqlx::query("DELETE FROM search_index_states")
        .execute(&migrator)
        .await
        .expect("clean");

    // Refuse the store that sorts first, so the other one is tried afterwards.
    let engine = RefusingStoreEngine {
        refused: "aaa_first".to_owned(),
    };
    let result = gelyan_core::sync_search_settings_all_stores(&app, &engine).await;
    assert!(
        result.is_err(),
        "the refusal is reported so the job is retried"
    );
    let recorded: Vec<Uuid> = sqlx::query_scalar("SELECT store_id FROM search_index_states")
        .fetch_all(&app)
        .await
        .expect("states");
    assert!(recorded.contains(&shop.store_id), "{recorded:?}");
    assert!(!recorded.contains(&other));
}

/// P14F-004/021/025: a price sort beats relevance, and search hits are checked against SQL
/// (a product moved to « catalogue only » disappears before its reindex job runs).
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn live_search_sorts_by_price_and_drops_hidden_hits(migrator: PgPool) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("reindex");

    let search = |sort: &str| ListingRequest {
        store_code: Some(shop.store_code.clone()),
        query: Some("pull".to_owned()),
        sort: Some(sort.to_owned()),
        ..Default::default()
    };
    for sort in ["price_asc", "price_desc"] {
        let page = run_listing(&app, Some(engine.as_ref()), &search(sort))
            .await
            .expect("search");
        assert!(page.items.len() >= 3, "{sort}: {:?}", skus(&page));
        let prices: Vec<_> = page.items.iter().map(|i| i.price.amount).collect();
        let mut sorted = prices.clone();
        sorted.sort_unstable();
        if sort == "price_desc" {
            sorted.reverse();
        }
        assert_eq!(prices, sorted, "{sort} must not be overridden by relevance");
    }

    sqlx::query("UPDATE products SET visibility = 'catalog' WHERE sku = 'KP-PULL-LEGER-SABLE'")
        .execute(&migrator)
        .await
        .expect("catalogue only");
    let instant = gelyan_core::search_storefront_products(
        &app,
        engine.as_ref(),
        Some(&shop.store_code),
        "pull",
        20,
        0,
    )
    .await
    .expect("instant search");
    assert!(
        instant.hits.iter().all(|h| h.sku != "KP-PULL-LEGER-SABLE"),
        "instant search drops a hit that is no longer searchable"
    );
    let page = run_listing(&app, Some(engine.as_ref()), &search("relevance"))
        .await
        .expect("search page");
    assert!(!skus(&page).contains(&"KP-PULL-LEGER-SABLE"));
    assert_eq!(
        page.total,
        page.items.len() as u64,
        "the count matches the cards once a hit is dropped"
    );
    delete_live_index(&shop.store_code).await;
}

/// R2-006: an out-of-stock product whose index job has not run is still removed by the
/// SQL stock check on listings and header suggestions when the store hides sold-out products.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn listings_and_suggestions_check_the_sql_stock_when_products_are_hidden(migrator: PgPool) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("reindex");
    sqlx::query(
        "UPDATE inventory_items SET quantity = 0, reserved_qty = 0
         WHERE source_code = 'default'
           AND product_id = (SELECT id FROM products WHERE sku = 'KP-PULL-LEGER-SABLE')",
    )
    .execute(&migrator)
    .await
    .expect("empty Sable");

    let listing = |in_stock_only: bool| ListingRequest {
        store_code: Some(shop.store_code.clone()),
        query: Some("pull".to_owned()),
        in_stock_only,
        ..Default::default()
    };
    let page = run_listing(&app, Some(engine.as_ref()), &listing(true))
        .await
        .expect("filtered listing");
    assert!(
        !skus(&page).contains(&"KP-PULL-LEGER-SABLE"),
        "the shopper stock switch removes the stale card"
    );
    assert_eq!(
        page.total,
        page.items.len() as u64,
        "the count matches the cards"
    );

    sqlx::query(
        "INSERT INTO config_values (scope_type, module_id, path, value_json)
         VALUES ('global', 'core_catalog_listing', 'show_out_of_stock_products', 'false')
         ON CONFLICT (scope_type, COALESCE(scope_id, '00000000-0000-0000-0000-000000000000'::uuid), module_id, path)
         DO UPDATE SET value_json = EXCLUDED.value_json",
    )
    .execute(&migrator)
    .await
    .expect("hide sold-out setting");
    let page = run_listing(&app, Some(engine.as_ref()), &listing(false))
        .await
        .expect("hidden sold-out listing");
    assert!(!skus(&page).contains(&"KP-PULL-LEGER-SABLE"));
    assert_eq!(
        page.total,
        page.items.len() as u64,
        "the count matches the cards"
    );

    let instant = gelyan_core::search_storefront_products(
        &app,
        engine.as_ref(),
        Some(&shop.store_code),
        "pull",
        20,
        0,
    )
    .await
    .expect("suggestions");
    assert!(
        instant
            .hits
            .iter()
            .all(|hit| hit.sku != "KP-PULL-LEGER-SABLE"),
        "suggestions read the current SQL stock, not the stale index field"
    );
    delete_live_index(&shop.store_code).await;
}

/// P14F-005: an index lost by the engine is reported as unavailable, its recorded state is
/// dropped and a rebuild is queued; listings fall back to SQL meanwhile.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_lost_index_is_unavailable_and_queues_its_rebuild(migrator: PgPool) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("reindex");
    sqlx::query("DELETE FROM async_jobs")
        .execute(&migrator)
        .await
        .expect("clean");
    delete_live_index(&shop.store_code).await;
    // Wait for the deletion task.
    for _ in 0..50 {
        if !engine.index_exists(&shop.store_code).await.expect("probe") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    let instant = gelyan_core::search_storefront_products(
        &app,
        engine.as_ref(),
        Some(&shop.store_code),
        "pull",
        20,
        0,
    )
    .await;
    assert!(
        matches!(instant, Err(GelyanError::ServiceUnavailable { .. })),
        "{instant:?}"
    );
    let filterable: Vec<String> = sqlx::query_scalar(
        "SELECT filterable_attributes FROM search_index_states WHERE store_id = $1",
    )
    .bind(shop.store_id)
    .fetch_one(&app)
    .await
    .map(|v: Vec<String>| v)
    .expect("state");
    assert!(filterable.is_empty(), "{filterable:?}");
    assert_eq!(pending_reindex_jobs(&app, shop.store_id).await, 1);

    // A settings push recreates the empty index. Until a full reindex completes, the search
    // page must stay typed-unavailable rather than present an empty catalogue.
    gelyan_core::sync_search_settings_all_stores(&app, engine.as_ref())
        .await
        .expect("settings");
    let search = run_listing(
        &app,
        Some(engine.as_ref()),
        &ListingRequest {
            store_code: Some(shop.store_code.clone()),
            query: Some("pull".to_owned()),
            category_page: None,
            attribute_filters: Vec::new(),
            price: None,
            in_stock_only: false,
            category: None,
            sort: None,
            page: None,
            page_size: None,
        },
    )
    .await;
    assert!(
        matches!(search, Err(ListingError::SearchUnavailable)),
        "{search:?}"
    );

    let page = run_listing(&app, Some(engine.as_ref()), &category_request(&shop, &[]))
        .await
        .expect("SQL fallback while the index is rebuilt");
    assert!(page.facets_unavailable);
    assert_eq!(page.total, 5);

    drain_worker(&app, engine.clone()).await;
    let page = run_listing(&app, Some(engine.as_ref()), &category_request(&shop, &[]))
        .await
        .expect("engine again");
    assert!(!page.facets_unavailable);
    let search = run_listing(
        &app,
        Some(engine.as_ref()),
        &ListingRequest {
            store_code: Some(shop.store_code.clone()),
            query: Some("pull".to_owned()),
            category_page: None,
            attribute_filters: Vec::new(),
            price: None,
            in_stock_only: false,
            category: None,
            sort: None,
            page: None,
            page_size: None,
        },
    )
    .await
    .expect("search again after the rebuild");
    assert!(
        !search.items.is_empty(),
        "search rebuilt after the lost index"
    );
    delete_live_index(&shop.store_code).await;
}

/// An engine that archives a product while a full reindex sends its documents, like a write
/// landing while the reindex runs.
struct ConcurrentWriteEngine {
    inner: Arc<MeilisearchEngine>,
    pool: PgPool,
    fired: std::sync::atomic::AtomicBool,
    /// The job was created days ago and fell due now (a promotion boundary job).
    created_ahead: bool,
    /// Reactivate this product after replay has read its archived state.
    reactivate: Option<Uuid>,
}

#[async_trait::async_trait]
impl SearchEngine for ConcurrentWriteEngine {
    async fn configure_index(
        &self,
        store_code: &str,
        settings: &gelyan_ext::SearchIndexSettings,
    ) -> Result<(), GelyanError> {
        self.inner.configure_index(store_code, settings).await
    }
    async fn upsert_documents(
        &self,
        store_code: &str,
        documents: &[gelyan_ext::SearchDocument],
    ) -> Result<(), GelyanError> {
        self.inner.upsert_documents(store_code, documents).await?;
        if !self.fired.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let id: Uuid = sqlx::query_scalar(
                "UPDATE products SET status = 'archived' WHERE sku = 'KP-PULL-LEGER-SABLE' RETURNING id",
            )
            .fetch_one(&self.pool)
            .await
            .expect("archive");
            gelyan_core::enqueue_async_job(
                &self.pool,
                "default",
                "search.delete_product",
                &json!({ "product_id": id }),
                5,
            )
            .await
            .expect("job");
            if self.created_ahead {
                sqlx::query(
                    "UPDATE async_jobs SET created_at = now() - interval '2 days', run_at = now()
                      WHERE job_type = 'search.delete_product'",
                )
                .execute(&self.pool)
                .await
                .expect("created ahead");
            }
        }
        Ok(())
    }
    async fn delete_documents(&self, store_code: &str, ids: &[Uuid]) -> Result<(), GelyanError> {
        if let Some(id) = self.reactivate.filter(|id| ids.contains(id)) {
            sqlx::query("UPDATE products SET status = 'active' WHERE id = $1")
                .bind(id)
                .execute(&self.pool)
                .await
                .expect("reactivate");
            // The archive job re-reads current state, so it tries to upsert the active product.
            let registry = GelyanBuilder::new()
                .with_search_engine(self.inner.clone())
                .build()
                .expect("registry");
            let worker = AsyncWorker::new(self.pool.clone(), WorkerConfig::default(), &registry);
            let outcome =
                tokio::time::timeout(std::time::Duration::from_secs(3), worker.process_one())
                    .await
                    .expect("the worker must not block behind replay")
                    .expect("worker");
            assert!(
                matches!(
                    outcome,
                    WorkerStepOutcome::Completed { .. } | WorkerStepOutcome::Retried { .. }
                ),
                "{outcome:?}"
            );
        }
        self.inner.delete_documents(store_code, ids).await
    }
    async fn search(
        &self,
        query: &gelyan_ext::SearchQuery,
    ) -> Result<gelyan_ext::SearchResults, GelyanError> {
        self.inner.search(query).await
    }
    async fn index_exists(&self, store_code: &str) -> Result<bool, GelyanError> {
        self.inner.index_exists(store_code).await
    }
    async fn list_document_ids(&self, store_code: &str) -> Result<Vec<Uuid>, GelyanError> {
        self.inner.list_document_ids(store_code).await
    }
    fn supports_document_listing(&self) -> bool {
        true
    }
}

/// P14F-006: a change landing while a full reindex runs is replayed at its end, even before
/// the change's own job is processed.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_change_during_a_full_reindex_is_replayed(migrator: PgPool) {
    change_during_a_full_reindex_is_replayed(migrator, false).await;
}

/// G2: the same when the change's job was created ahead of its `run_at` (price and promotion
/// boundary jobs) and fell due while the reindex ran.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_job_created_ahead_and_due_during_a_full_reindex_is_replayed(migrator: PgPool) {
    change_during_a_full_reindex_is_replayed(migrator, true).await;
}

async fn change_during_a_full_reindex_is_replayed(migrator: PgPool, created_ahead: bool) {
    let Some(live) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    let engine = ConcurrentWriteEngine {
        inner: live.clone(),
        pool: app.clone(),
        fired: std::sync::atomic::AtomicBool::new(false),
        created_ahead,
        reactivate: None,
    };
    reindex_store(&app, &engine, shop.store_id, &shop.store_code)
        .await
        .expect("reindex");
    let sable: Uuid =
        sqlx::query_scalar("SELECT id FROM products WHERE sku = 'KP-PULL-LEGER-SABLE'")
            .fetch_one(&app)
            .await
            .expect("Sable");
    let ids = live.list_document_ids(&shop.store_code).await.expect("ids");
    assert!(
        !ids.contains(&sable),
        "the archived product was replayed out"
    );
    delete_live_index(&shop.store_code).await;
}

/// A worker must not acknowledge an upsert that the final replay is about to erase.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_reactivation_during_replay_survives_the_pending_delete(migrator: PgPool) {
    let Some(live) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    sqlx::query("DELETE FROM async_jobs")
        .execute(&migrator)
        .await
        .expect("clean");
    let sable: Uuid =
        sqlx::query_scalar("SELECT id FROM products WHERE sku = 'KP-PULL-LEGER-SABLE'")
            .fetch_one(&app)
            .await
            .expect("Sable");
    let engine = ConcurrentWriteEngine {
        inner: live.clone(),
        pool: app.clone(),
        fired: std::sync::atomic::AtomicBool::new(false),
        created_ahead: false,
        reactivate: Some(sable),
    };
    reindex_store(&app, &engine, shop.store_id, &shop.store_code)
        .await
        .expect("reindex");
    // Make any retry due without sleeping through the backoff.
    let retries = sqlx::query(
        "UPDATE async_jobs SET run_at = now() WHERE status = 'pending' AND attempts = 1",
    )
    .execute(&migrator)
    .await
    .expect("make retry due")
    .rows_affected();
    drain_worker(&app, live.clone()).await;
    let ids = live.list_document_ids(&shop.store_code).await.expect("ids");
    delete_live_index(&shop.store_code).await;
    assert!(
        ids.contains(&sable),
        "replay erased the reactivated product"
    );
    assert_eq!(retries, 1);
}

/// G3: an incremental write never recreates a lost index with default settings: the state is
/// reset and a full reindex queued instead.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn an_incremental_write_never_recreates_a_lost_index(migrator: PgPool) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("reindex");
    sqlx::query("DELETE FROM async_jobs")
        .execute(&migrator)
        .await
        .expect("clean");
    delete_live_index(&shop.store_code).await;
    for _ in 0..50 {
        if !engine.index_exists(&shop.store_code).await.expect("probe") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let sable: Uuid =
        sqlx::query_scalar("SELECT id FROM products WHERE sku = 'KP-PULL-LEGER-SABLE'")
            .fetch_one(&app)
            .await
            .expect("Sable");
    gelyan_core::sync_product_in_search(&app, engine.as_ref(), sable)
        .await
        .expect("upsert job");
    gelyan_core::delete_product_from_search(&app, engine.as_ref(), sable)
        .await
        .expect("delete job");
    assert!(
        !engine.index_exists(&shop.store_code).await.expect("probe"),
        "a document write must not recreate the lost index"
    );
    let filterable: Vec<String> = sqlx::query_scalar(
        "SELECT filterable_attributes FROM search_index_states WHERE store_id = $1",
    )
    .bind(shop.store_id)
    .fetch_one(&app)
    .await
    .expect("state");
    assert!(filterable.is_empty(), "{filterable:?}");
    assert_eq!(pending_reindex_jobs(&app, shop.store_id).await, 1);
    delete_live_index(&shop.store_code).await;
}

/// G4: until the P1.4f settings are recorded, a sorted search keeps relevance instead of
/// failing on a field the engine cannot sort yet (Sprint 3 sortable fields only).
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_sorted_search_before_the_new_settings_keeps_relevance(migrator: PgPool) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("reindex");
    let uid = MeilisearchEngine::index_name(&shop.store_code);
    meili_task(
        meili_request(
            reqwest::Method::PUT,
            &format!("/indexes/{uid}/settings/sortable-attributes"),
        )
        .json(&json!(["price_minor", "name"])),
    )
    .await;
    // The state of an index whose P1.4f settings never reached the engine.
    sqlx::query("UPDATE search_index_states SET filterable_attributes = '{}' WHERE store_id = $1")
        .bind(shop.store_id)
        .execute(&migrator)
        .await
        .expect("state");
    for sort in ["name_asc", "newest", "price_asc"] {
        let page = run_listing(
            &app,
            Some(engine.as_ref()),
            &ListingRequest {
                store_code: Some(shop.store_code.clone()),
                query: Some("pull".to_owned()),
                sort: Some(sort.to_owned()),
                ..Default::default()
            },
        )
        .await
        .unwrap_or_else(|e| panic!("{sort}: {e:?}"));
        assert!(!page.items.is_empty(), "{sort}");
        // H3: no sort is offered that would be silently ignored.
        let offered: Vec<_> = page.sorts.iter().map(|o| o.code).collect();
        assert_eq!(offered, [gelyan_ext::SearchSort::Relevance], "{sort}");
    }
    delete_live_index(&shop.store_code).await;
}

/// G5: the product page prices an HT row on a TTC channel like the listing card (72.00, not
/// 60.00).
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn the_product_page_uses_the_channel_basis_like_the_card(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    set_channel_price(&migrator, &shop, "KP-PULL-LEGER-SABLE", "60.00", false).await;
    let path: String = sqlx::query_scalar(
        "SELECT ra.path FROM route_aliases ra JOIN products p ON p.id = ra.target_id
          WHERE p.sku = 'KP-PULL-LEGER-SABLE' AND ra.target_type = 'product'
            AND ra.redirect_to IS NULL AND ra.store_id = $1",
    )
    .bind(shop.store_id)
    .fetch_one(&app)
    .await
    .expect("product path");
    let resolved = gelyan_core::resolve_storefront_path(&app, &path, Some(&shop.store_code))
        .await
        .expect("product page");
    let gelyan_core::ResolvedStorefrontRoute::Product { product, .. } = resolved else {
        panic!("not a product page: {resolved:?}");
    };
    assert_eq!(product.price.amount.to_string(), "72.00");
    assert!(product.tax_included);
    let card = run_listing(&app, Some(&stopped_engine()), &category_request(&shop, &[]))
        .await
        .expect("SQL listing");
    let card = card
        .items
        .iter()
        .find(|i| i.sku == "KP-PULL-LEGER-SABLE")
        .expect("card");
    assert_eq!(card.price_display, product.price_display);
}

/// H2 + I1: while a store's settings are being applied (its settings lock held, the index
/// being recreated), a write that found no index waits, then writes to the recreated index:
/// the recorded settings are never wiped and no extra rebuild is queued.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_missing_index_under_configuration_is_not_reported_lost(migrator: PgPool) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("reindex");
    sqlx::query("DELETE FROM async_jobs")
        .execute(&migrator)
        .await
        .expect("clean");
    delete_live_index(&shop.store_code).await;
    for _ in 0..50 {
        if !engine.index_exists(&shop.store_code).await.expect("probe") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    // A reindex creating and configuring the index holds this lock.
    let mut holder = app.acquire().await.expect("connection");
    sqlx::query("SELECT pg_advisory_lock(hashtextextended($1, 0))")
        .bind(format!("search.settings:{}", shop.store_id))
        .execute(&mut *holder)
        .await
        .expect("lock");
    let sable: Uuid =
        sqlx::query_scalar("SELECT id FROM products WHERE sku = 'KP-PULL-LEGER-SABLE'")
            .fetch_one(&app)
            .await
            .expect("Sable");
    let job = tokio::spawn({
        let app = app.clone();
        let engine = engine.clone();
        async move { gelyan_core::sync_product_in_search(&app, engine.as_ref(), sable).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!job.is_finished(), "the job waits for the settings lock");
    // The reindex recreates the index, then releases its lock.
    let uid = MeilisearchEngine::index_name(&shop.store_code);
    meili_task(
        meili_request(reqwest::Method::POST, "/indexes").json(&json!({
            "uid": uid,
            "primaryKey": "product_id"
        })),
    )
    .await;
    sqlx::query("SELECT pg_advisory_unlock_all()")
        .execute(&mut *holder)
        .await
        .expect("unlock");
    drop(holder);
    job.await
        .expect("join")
        .expect("the job writes once the index is back");
    let mut landed = false;
    for _ in 0..50 {
        if engine
            .list_document_ids(&shop.store_code)
            .await
            .expect("ids")
            .contains(&sable)
        {
            landed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(landed, "the document landed in the recreated index");
    let filterable: Vec<String> = sqlx::query_scalar(
        "SELECT filterable_attributes FROM search_index_states WHERE store_id = $1",
    )
    .bind(shop.store_id)
    .fetch_one(&app)
    .await
    .expect("state");
    assert!(!filterable.is_empty(), "the recorded settings were kept");
    assert_eq!(pending_reindex_jobs(&app, shop.store_id).await, 0);
    delete_live_index(&shop.store_code).await;
}

/// An engine whose index vanished and that fails right after (the probe errors).
struct VanishedThenDownEngine {
    lost: std::sync::atomic::AtomicBool,
    documents: std::sync::Mutex<std::collections::BTreeSet<Uuid>>,
}

#[async_trait::async_trait]
impl SearchEngine for VanishedThenDownEngine {
    async fn configure_index(
        &self,
        _store_code: &str,
        _settings: &gelyan_ext::SearchIndexSettings,
    ) -> Result<(), GelyanError> {
        Ok(())
    }
    async fn upsert_documents(
        &self,
        _store_code: &str,
        documents: &[gelyan_ext::SearchDocument],
    ) -> Result<(), GelyanError> {
        let mut held = self.documents.lock().expect("documents lock");
        held.extend(documents.iter().map(|document| document.product_id));
        Ok(())
    }
    async fn delete_documents(&self, _store_code: &str, ids: &[Uuid]) -> Result<(), GelyanError> {
        let mut held = self.documents.lock().expect("documents lock");
        for id in ids {
            held.remove(id);
        }
        Ok(())
    }
    async fn search(
        &self,
        _query: &gelyan_ext::SearchQuery,
    ) -> Result<gelyan_ext::SearchResults, GelyanError> {
        if self.lost.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(GelyanError::NotFound {
                resource: "index".to_owned(),
            });
        }
        Ok(gelyan_ext::SearchResults::default())
    }
    async fn index_exists(&self, _store_code: &str) -> Result<bool, GelyanError> {
        if self.lost.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(GelyanError::ServiceUnavailable {
                message: "engine down".to_owned(),
            });
        }
        Ok(true)
    }
    async fn list_document_ids(&self, _store_code: &str) -> Result<Vec<Uuid>, GelyanError> {
        Ok(self
            .documents
            .lock()
            .expect("documents lock")
            .iter()
            .copied()
            .collect())
    }
    fn supports_document_listing(&self) -> bool {
        true
    }
}

/// Deletes the store index right after the first reindex upsert: without the existence
/// checks, Meilisearch would recreate it with default settings and the reindex would record
/// a schema it no longer has.
struct DeleteIndexAfterFirstUpsertEngine {
    inner: Arc<MeilisearchEngine>,
    fired: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl SearchEngine for DeleteIndexAfterFirstUpsertEngine {
    async fn configure_index(
        &self,
        store_code: &str,
        settings: &gelyan_ext::SearchIndexSettings,
    ) -> Result<(), GelyanError> {
        self.inner.configure_index(store_code, settings).await
    }
    async fn upsert_documents(
        &self,
        store_code: &str,
        documents: &[gelyan_ext::SearchDocument],
    ) -> Result<(), GelyanError> {
        self.inner.upsert_documents(store_code, documents).await?;
        if !self.fired.swap(true, std::sync::atomic::Ordering::SeqCst) {
            delete_live_index(store_code).await;
        }
        Ok(())
    }
    async fn delete_documents(&self, store_code: &str, ids: &[Uuid]) -> Result<(), GelyanError> {
        self.inner.delete_documents(store_code, ids).await
    }
    async fn search(
        &self,
        query: &gelyan_ext::SearchQuery,
    ) -> Result<gelyan_ext::SearchResults, GelyanError> {
        self.inner.search(query).await
    }
    async fn index_exists(&self, store_code: &str) -> Result<bool, GelyanError> {
        self.inner.index_exists(store_code).await
    }
    async fn list_document_ids(&self, store_code: &str) -> Result<Vec<Uuid>, GelyanError> {
        self.inner.list_document_ids(store_code).await
    }
    fn supports_document_listing(&self) -> bool {
        true
    }
}

/// R2-007: a reindex losing its index mid-scan must fail, mark the store unavailable and never
/// leave a schema-2 state; the retry rebuilds with settings and documents.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_reindex_never_records_schema_after_an_index_loss(migrator: PgPool) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    let lossy = DeleteIndexAfterFirstUpsertEngine {
        inner: engine.clone(),
        fired: std::sync::atomic::AtomicBool::new(false),
    };
    let failed = reindex_store(&app, &lossy, shop.store_id, &shop.store_code).await;
    assert!(
        failed.is_err(),
        "the reindex must fail after losing its index"
    );
    let (schema, rebuild): (i16, bool) = sqlx::query_as(
        "SELECT document_schema, rebuild_required FROM search_index_states WHERE store_id = $1",
    )
    .bind(shop.store_id)
    .fetch_one(&app)
    .await
    .expect("state");
    assert_eq!(schema, 0, "a lost reindex must not record schema 2");
    assert!(
        rebuild,
        "search stays unavailable until a successful rebuild"
    );

    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("retry");
    let (schema, rebuild): (i16, bool) = sqlx::query_as(
        "SELECT document_schema, rebuild_required FROM search_index_states WHERE store_id = $1",
    )
    .bind(shop.store_id)
    .fetch_one(&app)
    .await
    .expect("state");
    assert_eq!(schema, gelyan_core::SEARCH_DOCUMENT_SCHEMA);
    assert!(!rebuild);
    assert!(
        !engine
            .list_document_ids(&shop.store_code)
            .await
            .expect("ids")
            .is_empty(),
        "the retry restores the documents"
    );
    delete_live_index(&shop.store_code).await;
}

/// I2: a lost index whose report fails (engine down right after) still leaves the category
/// page its SQL fallback, never a server error.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_failed_lost_index_report_keeps_the_sql_fallback(migrator: PgPool) {
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    let engine = VanishedThenDownEngine {
        lost: std::sync::atomic::AtomicBool::new(false),
        documents: std::sync::Mutex::default(),
    };
    reindex_store(&app, &engine, shop.store_id, &shop.store_code)
        .await
        .expect("reindex");
    engine.lost.store(true, std::sync::atomic::Ordering::SeqCst);
    let page = run_listing(&app, Some(&engine), &category_request(&shop, &[]))
        .await
        .expect("SQL fallback despite the failed report");
    assert!(page.facets_unavailable);
    assert_eq!(page.total, 5);
    // Search keeps its typed « unavailable », never the report's error.
    let search = gelyan_core::search_storefront_products(
        &app,
        &engine,
        Some(&shop.store_code),
        "pull",
        20,
        0,
    )
    .await;
    assert!(
        matches!(&search, Err(GelyanError::ServiceUnavailable { message }) if message == "store search index missing"),
        "{search:?}"
    );
}

/// J1: a settings push holding the store's settings lock for long never stalls a search job:
/// past its bounded wait it fails (retried with backoff) without resetting anything.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_search_job_waits_for_the_settings_lock_only_so_long(migrator: PgPool) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("reindex");
    sqlx::query("DELETE FROM async_jobs")
        .execute(&migrator)
        .await
        .expect("clean");
    delete_live_index(&shop.store_code).await;
    for _ in 0..50 {
        if !engine.index_exists(&shop.store_code).await.expect("probe") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let mut holder = app.acquire().await.expect("connection");
    sqlx::query("SELECT pg_advisory_lock(hashtextextended($1, 0))")
        .bind(format!("search.settings:{}", shop.store_id))
        .execute(&mut *holder)
        .await
        .expect("lock");
    let sable: Uuid =
        sqlx::query_scalar("SELECT id FROM products WHERE sku = 'KP-PULL-LEGER-SABLE'")
            .fetch_one(&app)
            .await
            .expect("Sable");
    let started = std::time::Instant::now();
    // A wait that is not bounded would hang: it fails here instead.
    let outcome = tokio::time::timeout(
        gelyan_core::INDEX_REPORT_LOCK_WAIT * 3,
        gelyan_core::sync_product_in_search(&app, engine.as_ref(), sable),
    )
    .await
    .expect("the wait is bounded");
    let waited = started.elapsed();
    assert!(
        matches!(outcome, Err(GelyanError::ServiceUnavailable { .. })),
        "{outcome:?}"
    );
    assert!(
        waited >= gelyan_core::INDEX_REPORT_LOCK_WAIT
            && waited < gelyan_core::INDEX_REPORT_LOCK_WAIT * 2,
        "{waited:?}"
    );
    let filterable: Vec<String> = sqlx::query_scalar(
        "SELECT filterable_attributes FROM search_index_states WHERE store_id = $1",
    )
    .bind(shop.store_id)
    .fetch_one(&app)
    .await
    .expect("state");
    assert!(
        !filterable.is_empty(),
        "nothing reset while the lock was busy"
    );
    assert_eq!(pending_reindex_jobs(&app, shop.store_id).await, 0);
    sqlx::query("SELECT pg_advisory_unlock_all()")
        .execute(&mut *holder)
        .await
        .expect("unlock");
    drop(holder);
    delete_live_index(&shop.store_code).await;
}

/// Upgrade from document schema 2 (no unit price): the settings push of a server start queues the
/// reindex. Until it has run, suggestions have no unit price and the filters keep working.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn an_upgrade_adds_the_unit_price_without_losing_the_filters(migrator: PgPool) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("index");
    let soap: Uuid = sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
        .bind(gelyan_core::DEMO_SOAP_SKU)
        .fetch_one(&app)
        .await
        .expect("soap");
    let mut old = gelyan_core::build_search_document_for_store(&app, shop.store_id, soap)
        .await
        .expect("document")
        .expect("indexed soap");
    old.unit_price_display = None;
    engine
        .upsert_documents(&shop.store_code, &[old])
        .await
        .expect("schema 2 document");
    for statement in [
        "DELETE FROM async_jobs",
        "UPDATE search_index_states SET document_schema = 2",
    ] {
        sqlx::query(statement)
            .execute(&migrator)
            .await
            .expect("schema 2 state");
    }
    let suggested = async || {
        gelyan_core::search_storefront_products(
            &app,
            engine.as_ref(),
            Some(&shop.store_code),
            "lessive",
            8,
            0,
        )
        .await
        .expect("suggestions")
        .hits
        .into_iter()
        .find(|hit| hit.product_id == soap)
        .expect("soap suggested")
    };

    gelyan_core::sync_search_settings_all_stores(&app, engine.as_ref())
        .await
        .expect("start-up settings push");
    assert_eq!(pending_reindex_jobs(&app, shop.store_id).await, 1);
    assert_eq!(suggested().await.unit_price_display, None);
    let page = run_listing(&app, Some(engine.as_ref()), &category_request(&shop, &[]))
        .await
        .expect("category");
    assert!(!page.facets_unavailable);
    assert!(page.facets.iter().any(|facet| facet.code == "color"));

    drain_worker(&app, engine.clone()).await;
    assert_eq!(
        suggested().await.unit_price_display.as_deref(),
        Some("22,00\u{202F}€ / l")
    );
    // Up to date: the next start queues nothing.
    gelyan_core::sync_search_settings_all_stores(&app, engine.as_ref())
        .await
        .expect("next start");
    assert_eq!(pending_reindex_jobs(&app, shop.store_id).await, 0);
    delete_live_index(&shop.store_code).await;
}

/// P14F-024: combinations, stock, price and disjunctive counts all refer to the same SKU.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_single_active_variant_must_match_every_filter(migrator: PgPool) {
    let Some(engine) = live_engine().await else {
        return;
    };
    let shop = demo_shop(&migrator).await;
    let app = connect_as_gelyan_app(&migrator).await;
    reindex_store(&app, engine.as_ref(), shop.store_id, &shop.store_code)
        .await
        .expect("index");
    // A settings-only upgrade of the old union index must not expose mixed documents.
    sqlx::query("DELETE FROM async_jobs")
        .execute(&migrator)
        .await
        .unwrap();
    sqlx::query("UPDATE search_index_states SET document_schema = 1")
        .execute(&migrator)
        .await
        .unwrap();
    gelyan_core::sync_search_settings_all_stores(&app, engine.as_ref())
        .await
        .unwrap();
    let state = gelyan_core::load_search_index_state(&app, shop.store_id)
        .await
        .unwrap();
    assert!(!state.can_filter("f_color"));
    assert_eq!(pending_reindex_jobs(&app, shop.store_id).await, 1);
    drain_worker(&app, engine.clone()).await;
    assert!(
        gelyan_core::load_search_index_state(&app, shop.store_id)
            .await
            .unwrap()
            .documents_current()
    );
    let grey = |size| category_request(&shop, &[("color", &["gris-granit"]), ("size", &[size])]);
    let list = async |request: ListingRequest| {
        run_listing(&app, Some(engine.as_ref()), &request)
            .await
            .expect("listing")
    };
    let impossible = list(grey("s")).await;
    assert_eq!(impossible.total, 0);
    assert_eq!(count(&impossible, "color", "gris-granit"), Some(0));
    assert_eq!(count(&impossible, "color", "noir"), Some(2));
    assert_eq!(count(&impossible, "size", "s"), Some(0));
    assert_eq!(count(&impossible, "size", "m"), Some(2));
    assert_eq!(count(&impossible, "size", "l"), Some(1));
    let search = list(ListingRequest {
        category_page: None,
        query: Some("pull".into()),
        ..grey("s")
    })
    .await;
    assert_eq!(search.total, 0);
    // The grey photo sits on size L, the parent has its own: the card filtered on grey, size M,
    // shows the grey one.
    for (sku, key) in [
        ("KP-PULL-MARIN", "products/marin.webp"),
        ("KP-PULL-MARIN-GRISGRANIT-L", "products/marin-gris.webp"),
    ] {
        sqlx::query(
            "INSERT INTO product_media (product_id, storage_key, mime_type, role)
             SELECT id, $2, 'image/webp', 'main' FROM products WHERE sku = $1",
        )
        .bind(sku)
        .bind(key)
        .execute(&app)
        .await
        .expect("photo");
    }
    let valid = list(grey("m")).await;
    assert_eq!(valid.total, 2);
    let marin = valid
        .items
        .iter()
        .find(|p| p.sku == "KP-PULL-MARIN")
        .expect("Marin");
    assert_eq!(marin.price_display, "74,00\u{202F}€");
    assert_eq!(
        marin.image_url.as_deref(),
        Some("/media/products/marin-gris.webp")
    );
    // Hiding sold-out products narrows the variants too, but the shopper chose nothing: the card
    // keeps the parent's photo in a category and in the search. A filter still wins.
    let photo = |page: &ListingPage| {
        page.items
            .iter()
            .find(|p| p.sku == "KP-PULL-MARIN")
            .expect("Marin")
            .image_url
            .clone()
            .expect("photo")
    };
    // The cheapest variant in stock has a photo of its own.
    sqlx::query(
        "INSERT INTO product_media (product_id, storage_key, mime_type, role)
         SELECT id, 'products/marin-noir.webp', 'image/webp', 'main'
         FROM products WHERE sku = 'KP-PULL-MARIN-NOIR-S'",
    )
    .execute(&app)
    .await
    .expect("black photo");
    for shows_sold_out in [true, false] {
        sqlx::query(
            "INSERT INTO config_values (scope_type, module_id, path, value_json)
             VALUES ('global', 'core_catalog_listing', 'show_out_of_stock_products', $1)
             ON CONFLICT (scope_type, COALESCE(scope_id, '00000000-0000-0000-0000-000000000000'::uuid), module_id, path)
             DO UPDATE SET value_json = EXCLUDED.value_json",
        )
        .bind(serde_json::json!(shows_sold_out))
        .execute(&migrator)
        .await
        .expect("sold-out setting");
        let category = list(category_request(&shop, &[])).await;
        assert_eq!(photo(&category), "/media/products/marin.webp");
        let search = list(ListingRequest {
            category_page: None,
            query: Some("pull".into()),
            ..category_request(&shop, &[])
        })
        .await;
        assert_eq!(photo(&search), "/media/products/marin.webp");
        assert_eq!(
            photo(&list(grey("m")).await),
            "/media/products/marin-gris.webp"
        );
        let black = list(category_request(&shop, &[("color", &["noir"])])).await;
        assert_eq!(photo(&black), "/media/products/marin-noir.webp");
    }
    sqlx::query("DELETE FROM config_values WHERE path = 'show_out_of_stock_products'")
        .execute(&migrator)
        .await
        .expect("default setting");
    // A filtered colour without a photo shows the parent's, never another colour's.
    sqlx::query("DELETE FROM product_media WHERE storage_key = 'products/marin-gris.webp'")
        .execute(&migrator)
        .await
        .expect("no grey photo");
    assert_eq!(photo(&list(grey("m")).await), "/media/products/marin.webp");
    let target = marin
        .variant_query
        .as_deref()
        .expect("the filtered card carries its representative variant");
    assert!(target.contains("color=gris-granit"), "{target}");
    assert!(target.contains("size=m"), "{target}");
    let unavailable = list(grey("l")).await;
    assert_eq!(unavailable.total, 1);
    assert!(!unavailable.items[0].in_stock);
    let available = list(ListingRequest {
        in_stock_only: true,
        ..grey("l")
    })
    .await;
    assert_eq!(available.total, 0);
    let price = |value| {
        Some(PriceRange {
            min_minor: Some(value),
            max_minor: Some(value),
        })
    };
    let too_low = list(ListingRequest {
        price: price(6900),
        ..grey("m")
    })
    .await;
    assert_eq!(too_low.total, 0, "black M cannot supply the grey M price");
    let exact = list(ListingRequest {
        price: price(7400),
        ..grey("m")
    })
    .await;
    assert_eq!(skus(&exact), ["KP-PULL-MARIN"]);
    let archived = list(category_request(
        &shop,
        &[("color", &["bleu-nuit"]), ("size", &["m"])],
    ))
    .await;
    assert_eq!(archived.total, 0);
    delete_live_index(&shop.store_code).await;
}
