//! Live integration test against native **Meilisearch Community Edition** (MIT).
//!
//! Verifies real French typo-tolerant search (`chaussure` / `chausure`, `ete` -> `Été`, SKU
//! lookup, `price_minor` integer + `price_display` string) against a running daemon.
//!
//! - **CI** (`CI=true` or `CI=1`): the test is blocking. An unreachable daemon or a rejected
//!   index configuration is a hard failure, never a silent green.
//! - **Local** (no `CI`): the test skips with an explicit message when no daemon answers, so
//!   `cargo test` keeps working for contributors who have not started Meilisearch CE.

use gelyan_ext::{SearchDocument, SearchEngine, SearchIndexSettings, SearchQuery};
use gelyan_search_meilisearch::{MeilisearchConfig, MeilisearchEngine};
use serde_json::json;
use uuid::Uuid;

/// `true` when running under a CI runner (GitHub Actions sets `CI=true`).
fn running_in_ci() -> bool {
    std::env::var("CI").is_ok_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
}

#[tokio::test]
async fn meilisearch_ce_live_indexing_and_french_typo_tolerant_search() {
    let base_url =
        std::env::var("MEILISEARCH_URL").unwrap_or_else(|_| "http://127.0.0.1:7700".to_owned());
    let api_key = std::env::var("MEILISEARCH_API_KEY")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let engine = MeilisearchEngine::new(MeilisearchConfig {
        base_url: base_url.clone(),
        api_key: api_key.clone(),
    })
    .with_wait_for_tasks(true);

    let in_ci = running_in_ci();

    if !engine.is_healthy().await {
        assert!(
            !in_ci,
            "CI=true: no reachable Meilisearch CE daemon at {base_url}; the CI workflow must start Meilisearch before `cargo test` (set MEILISEARCH_URL / MEILISEARCH_API_KEY)"
        );
        eprintln!(
            "SKIPPING live Meilisearch CE integration test: no reachable Meilisearch daemon at {base_url} (start Meilisearch CE locally or set MEILISEARCH_URL / MEILISEARCH_API_KEY)"
        );
        return;
    }

    // Use a unique ephemeral store_code so we never touch the dev store index.
    let store_code = format!("test_{}", Uuid::now_v7().simple());

    let settings = SearchIndexSettings {
        searchable_attributes: vec![
            "name".to_owned(),
            "sku".to_owned(),
            "short_description".to_owned(),
            "category_names".to_owned(),
            "attributes.season".to_owned(),
            "attributes.season_labels".to_owned(),
        ],
        filterable_attributes: vec![
            "price_minor".to_owned(),
            "in_stock".to_owned(),
            "attributes.season".to_owned(),
        ],
        sortable_attributes: vec!["price_minor".to_owned()],
        ..Default::default()
    };

    if let Err(err) = engine.configure_index(&store_code, &settings).await {
        assert!(
            !in_ci,
            "CI=true: Meilisearch CE at {base_url} rejected auth/config ({err}); check MEILISEARCH_API_KEY"
        );
        eprintln!(
            "SKIPPING live Meilisearch CE test: Meilisearch at {base_url} rejected auth/config ({err}); set MEILISEARCH_API_KEY if a master key is enabled"
        );
        return;
    }

    let shoe_id = Uuid::now_v7();
    let book_id = Uuid::now_v7();
    let docs = vec![
        SearchDocument {
            product_id: shoe_id,
            sku: "KPG-SHOE-002".to_owned(),
            product_type: "simple".to_owned(),
            name: "Chaussure Toile d'Été — Écru".to_owned(),
            slug: "chaussure-toile-ete-ecru".to_owned(),
            path: "chaussure-toile-ete-ecru".to_owned(),
            short_description: Some("Toile respirante idéale pour l'été".to_owned()),
            price_minor: 7900,
            price_display: "79,00\u{202F}€".to_owned(),
            unit_price_display: Some("158,00\u{202F}€ / kg".to_owned()),
            has_price_range: false,
            currency: "EUR".to_owned(),
            in_stock: true,
            variant_skus: vec![],
            category_ids: vec![],
            category_names: vec!["Chaussures".to_owned()],
            image_url: None,
            image_variants: Vec::new(),
            list_swatches: None,
            attributes: json!({
                "season": "ete",
                "season_labels": "Été",
                "color": "ecru"
            }),
            ..Default::default()
        },
        SearchDocument {
            product_id: book_id,
            sku: "KPG-BOOK-003".to_owned(),
            product_type: "simple".to_owned(),
            name: "Lookbook Printemps — Édition Imprimée".to_owned(),
            slug: "lookbook-printemps".to_owned(),
            path: "lookbook-printemps".to_owned(),
            short_description: Some("Livre relié 96 pages".to_owned()),
            price_minor: 1800,
            price_display: "18,00\u{202F}€".to_owned(),
            has_price_range: false,
            currency: "EUR".to_owned(),
            in_stock: true,
            variant_skus: vec![],
            category_ids: vec![],
            category_names: vec!["Éditions & Livres".to_owned()],
            image_url: None,
            image_variants: Vec::new(),
            list_swatches: None,
            attributes: json!({
                "season": "toute-saison",
                "season_labels": "Toute saison"
            }),
            ..Default::default()
        },
    ];

    engine
        .upsert_documents(&store_code, &docs)
        .await
        .expect("upsert docs");

    // 1. Typo-tolerant French query: `chausure` -> matches `Chaussure Toile d'Été — Écru`
    let typo_res = engine
        .search(&SearchQuery {
            store_code: store_code.clone(),
            query: "chausure".to_owned(),
            limit: 10,
            offset: 0,
            ..Default::default()
        })
        .await
        .expect("typo search");
    assert_eq!(typo_res.hits.len(), 1);
    assert_eq!(typo_res.hits[0].product_id, shoe_id);
    assert_eq!(typo_res.hits[0].price_minor, 7900);
    assert_eq!(typo_res.hits[0].price_display, "79,00\u{202F}€");
    assert_eq!(
        typo_res.hits[0].unit_price_display.as_deref(),
        Some("158,00\u{202F}€ / kg")
    );

    // 2. Accent-insensitive French query: `ete` -> matches `Été`
    let accent_res = engine
        .search(&SearchQuery {
            store_code: store_code.clone(),
            query: "ete".to_owned(),
            limit: 10,
            offset: 0,
            ..Default::default()
        })
        .await
        .expect("accent search");
    assert!(
        accent_res.hits.iter().any(|h| h.product_id == shoe_id),
        "query 'ete' must match 'Chaussure Toile d'Été'"
    );

    // 3. SKU search: `KPG-BOOK-003`
    let sku_res = engine
        .search(&SearchQuery {
            store_code: store_code.clone(),
            query: "KPG-BOOK-003".to_owned(),
            limit: 10,
            offset: 0,
            ..Default::default()
        })
        .await
        .expect("sku search");
    assert!(!sku_res.hits.is_empty());
    assert_eq!(sku_res.hits[0].product_id, book_id);
    assert_eq!(sku_res.hits[0].sku, "KPG-BOOK-003");

    // Cleanup: clear the documents through the engine API, then drop the whole ephemeral index
    // so repeated runs never leave `gelyan_products_test_*` indexes behind.
    engine
        .clear_index(&store_code)
        .await
        .expect("clear ephemeral test index");
    drop_ephemeral_index(&base_url, api_key.as_deref(), &store_code).await;
}

/// Delete the ephemeral index (`DELETE /indexes/{uid}`) and wait until Meilisearch reports it gone.
async fn drop_ephemeral_index(base_url: &str, api_key: Option<&str>, store_code: &str) {
    let http = reqwest::Client::new();
    let url = format!(
        "{}/indexes/{}",
        base_url.trim_end_matches('/'),
        MeilisearchEngine::index_name(store_code)
    );
    let with_auth = |req: reqwest::RequestBuilder| match api_key {
        Some(key) => req.bearer_auth(key),
        None => req,
    };
    let resp = with_auth(http.delete(&url))
        .send()
        .await
        .expect("delete ephemeral index");
    assert!(
        resp.status().is_success(),
        "DELETE {url} returned HTTP {}",
        resp.status()
    );
    for _ in 0..50 {
        let status = with_auth(http.get(&url))
            .send()
            .await
            .expect("get ephemeral index")
            .status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("ephemeral index {url} still exists 5 s after DELETE");
}
