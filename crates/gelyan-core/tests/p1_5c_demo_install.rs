//! Demo shop of Sprint P1.5c: cases D8 to D11 of `docs/specs/demo-storefront.md`.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gelyan_core::accounts::ThrottleKey;
use gelyan_core::offers::OfferEngine;
use gelyan_core::store_home::{get_storefront_home, load_store_showcase};
use gelyan_core::{
    DemoInstallReport, DemoPhotos, LocalMediaStorage, PhotoPackSource, ResolvedStorefrontRoute,
    StorefrontProductDetail, StorefrontProductVariant, add_cart_item,
    apply_cart_coupon_with_services, check_demo_photos, install_demo, pack_demo_photos,
    resolve_storefront_path, update_cart_destination_with_services,
};
use gelyan_ext::ShippingCarrier;
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_shipping_standard::StandardShippingCarrier;
use gelyan_types::GelyanError;
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

/// The six small photos shared with the Playwright suite.
fn fixture_photos() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../e2e/fixtures/demo-photos")
}

fn price(raw: &str) -> String {
    format!("{raw}\u{202F}€")
}

fn dec(raw: &str) -> Decimal {
    raw.parse().expect("decimal")
}

async fn install(pool: &PgPool, photos: DemoPhotos) -> (DemoInstallReport, TempDir) {
    let media = tempfile::tempdir().expect("media");
    let storage = LocalMediaStorage::new(media.path());
    let report = install_demo(pool, &storage, &photos, &engine(), |_, _| {})
        .await
        .expect("demo");
    (report, media)
}

/// Install, expect a refusal, and check that nothing was written, not even the base data.
async fn refused(pool: &PgPool, photos: DemoPhotos) -> GelyanError {
    let media = tempfile::tempdir().expect("media");
    let err = install_demo(
        pool,
        &LocalMediaStorage::new(media.path()),
        &photos,
        &engine(),
        |_, _| {},
    )
    .await
    .expect_err("refused");
    for table in ["products", "channels", "categories", "product_media"] {
        assert_eq!(count(pool, table).await, 0, "{table} after {err:?}");
    }
    let files = std::fs::read_dir(media.path()).map_or(0, Iterator::count);
    assert_eq!(files, 0, "no media");
    err
}

fn code_of(err: &GelyanError) -> &str {
    match err {
        GelyanError::Validation { code, .. } | GelyanError::Conflict { code, .. } => code,
        _ => "",
    }
}

fn carriers() -> Vec<Arc<dyn ShippingCarrier>> {
    vec![Arc::new(StandardShippingCarrier::with_defaults())]
}

fn engine() -> OfferEngine {
    OfferEngine::from_parts(carriers(), vec![Arc::new(BankTransferProvider::demo())])
}

/// What the worker of the server does after a change: compute the 30-day reference prices.
async fn project(pool: &PgPool) {
    let engine = engine();
    engine
        .record_runtime_defaults(pool)
        .await
        .expect("defaults");
    let report = engine.project_pending(pool).await.expect("projection");
    assert!(report.is_none_or(|r| r.complete));
}

async fn count(pool: &PgPool, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(pool)
        .await
        .expect("count")
}

/// The product page, as the shop asks for it.
async fn page(pool: &PgPool, sku: &str) -> StorefrontProductDetail {
    let path: String = sqlx::query_scalar(
        "SELECT ra.path FROM products p JOIN route_aliases ra
           ON ra.target_type = 'product' AND ra.target_id = p.id AND ra.http_status = 200
         WHERE p.sku = $1",
    )
    .bind(sku)
    .fetch_one(pool)
    .await
    .unwrap_or_else(|err| panic!("{sku}: {err}"));
    match resolve_storefront_path(pool, &path, None)
        .await
        .expect("route")
    {
        ResolvedStorefrontRoute::Product { product, .. } => *product,
        other => panic!("expected a product, got {other:?}"),
    }
}

fn variants(page: &StorefrontProductDetail) -> &[StorefrontProductVariant] {
    &page.configurable.as_ref().expect("configurable").variants
}

/// `(price, 30-day reference, badge)` of an announced promotion.
fn sale(omnibus: Option<&gelyan_core::OmnibusReferenceView>) -> (String, String, Option<u32>) {
    let view = omnibus.expect("price evidence");
    assert!(view.is_on_sale && view.show_discount_badge, "{view:?}");
    (
        view.current_price_display.clone(),
        view.reference_price_display.clone().expect("reference"),
        view.discount_percent,
    )
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d8_a_single_command_fills_the_shop(pool: PgPool) {
    let (report, _media) = install(&pool, DemoPhotos::None).await;
    assert_eq!(
        (
            report.products,
            report.configurable_products,
            report.variants
        ),
        (100, 80, 598)
    );
    assert_eq!(
        (report.photos_installed, report.missing_photos.len()),
        (0, 276)
    );

    let listed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM products
         WHERE parent_id IS NULL AND status = 'active' AND visibility = 'catalog_search'",
    )
    .fetch_one(&pool)
    .await
    .expect("listed");
    let sold: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM products
         WHERE parent_id IS NOT NULL AND status = 'active' AND visibility = 'not_visible'",
    )
    .fetch_one(&pool)
    .await
    .expect("variants");
    assert_eq!((listed, sold), (100, 598));

    // Every product page answers, with a price, a text, a VAT rate and its composition.
    let skus: Vec<String> =
        sqlx::query_scalar("SELECT sku FROM products WHERE parent_id IS NULL ORDER BY sku")
            .fetch_all(&pool)
            .await
            .expect("skus");
    for sku in &skus {
        let page = page(&pool, sku).await;
        assert!(page.price.amount > Decimal::ZERO, "{sku}");
        assert!(
            page.description.as_deref().is_some_and(|d| d.len() > 200),
            "{sku}"
        );
        assert!(page.media.is_empty(), "{sku}: an empty slot");
        assert!(
            page.gpsr_manufacturer.is_some() && page.gpsr_eu_responsible.is_some(),
            "{sku}"
        );
        if sku != "KPG-ATELIER" {
            assert!(
                page.attributes_i18n["composition"].is_string()
                    || page.attributes["composition"].is_string(),
                "{sku}: {:?} {:?}",
                page.attributes,
                page.attributes_i18n
            );
        }
        // Books, cleaning products and the workshop need no care.
        let care = page.attributes_i18n["care"].is_string() || page.attributes["care"].is_string();
        let category = &page.breadcrumbs.last().expect("category").path;
        assert_eq!(
            care,
            !["maison/entretien", "maison/editions"].contains(&category.as_str()),
            "{sku}: {category}"
        );
        assert!(page.related_products.len() <= 4);
        // Books and the online workshop are the only ones without a safety warning.
        let harmless = ["KPG-ATELIER", "KPG-NORD", "KPG-FIKSE"].contains(&sku.as_str());
        assert_eq!(page.gpsr_safety_warnings_i18n.is_none(), harmless, "{sku}");
    }
    let candle = page(&pool, "KPG-BOUGIE").await;
    assert!(
        candle.gpsr_safety_warnings_i18n.expect("warning")["fr"]
            .as_str()
            .is_some_and(|text| text.contains("bougie allumée"))
    );

    // « À porter avec », in the order of `products.csv`.
    let related: Vec<_> = page(&pool, "KPG-SKARV")
        .await
        .related_products
        .into_iter()
        .map(|p| p.sku)
        .collect();
    assert_eq!(related, ["KPG-VARDE", "KPG-MYR", "KPG-TORV"]);

    // The eight filters of §5.1, after category, price and availability.
    let filters: Vec<(String, Option<i32>)> = sqlx::query_as(
        "SELECT code, facet_position FROM attribute_definitions WHERE is_filterable ORDER BY facet_position",
    )
    .fetch_all(&pool)
    .await
    .expect("filters");
    assert_eq!(filters.len(), 8, "{filters:?}");
    assert_eq!(filters[0], ("color".to_owned(), Some(30)));
    assert!(!filters.iter().any(|(code, _)| code == "composition"));

    let seller: (String, Option<String>, Option<String>) =
        sqlx::query_as("SELECT legal_name, siren, vat_number FROM legal_entities")
            .fetch_one(&pool)
            .await
            .expect("seller");
    assert_eq!(
        seller,
        (
            "Kopang — Démonstration".to_owned(),
            Some("000000000".to_owned()),
            Some("FR12000000000".to_owned())
        )
    );

    // Eight new products come first on the home page, none on sale.
    let home = get_storefront_home(&pool, None).await.expect("home");
    assert!(!home.is_fallback);
    assert_eq!(
        home.new_products.as_ref().map(|s| s.products.len()),
        Some(8)
    );
    let cards = &home.new_products.as_ref().expect("new products").products;
    for card in cards {
        let days: i64 = sqlx::query_scalar(
            "SELECT round(extract(epoch FROM now() - min(lower(offered))) / 86400)::bigint
             FROM product_publications WHERE product_id = $1",
        )
        .bind(card.id)
        .fetch_one(&pool)
        .await
        .expect("age");
        assert_eq!(days, 7, "{}", card.sku);
        assert!(card.omnibus.as_ref().is_none_or(|o| !o.is_on_sale));
    }

    // One complete reindex, not one job per write: the first change of the merchant does not wait.
    let jobs: Vec<(String, i64)> = sqlx::query_as(
        "SELECT job_type, count(*) FROM async_jobs WHERE status = 'pending' AND job_type LIKE 'search.%' GROUP BY 1",
    )
    .fetch_all(&pool)
    .await
    .expect("jobs");
    assert_eq!(jobs, [("search.reindex_store".to_owned(), 1)]);

    // The pages are published, and the shop holds no customer, order, invoice or cart.
    // `aide/livraison-retours` answers without a text after `seed` too: its text is the proof.
    for (path, text) in [
        (
            "notre-histoire",
            include_str!("../data/demo/pages/notre-histoire.html"),
        ),
        (
            "guide-des-tailles",
            include_str!("../data/demo/pages/guide-des-tailles.html"),
        ),
        (
            "aide/livraison-retours",
            include_str!("../data/demo/pages/livraison-retours.html"),
        ),
    ] {
        let Ok(ResolvedStorefrontRoute::CmsPage { page, .. }) =
            resolve_storefront_path(&pool, path, None).await
        else {
            panic!("{path} is not a page");
        };
        let heading = text.split(['<', '>']).map(str::trim).find(|t| t.len() > 20);
        assert!(
            page.body_html
                .is_some_and(|body| body.contains(heading.expect("sentence"))),
            "{path}"
        );
    }
    for table in ["customers", "orders", "invoices", "carts"] {
        assert_eq!(count(&pool, table).await, 0, "{table}");
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d8_a_second_installation_is_refused_and_changes_nothing(pool: PgPool) {
    let (_, media) = install(&pool, DemoPhotos::None).await;
    let state = || async {
        let mut rows = Vec::new();
        for table in [
            "products",
            "product_prices",
            "price_history",
            "categories",
            "attribute_options",
            "sales_rules",
            "cms_page_versions",
            "async_jobs",
        ] {
            let row: (i64, Option<String>) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT count(*), md5(string_agg(t::text, '|' ORDER BY t::text)) FROM {table} t"
            )))
            .fetch_one(&pool)
            .await
            .expect("state");
            rows.push((table, row));
        }
        rows
    };
    let before = state().await;
    for photos in [DemoPhotos::None, DemoPhotos::Local(fixture_photos())] {
        let err = install_demo(
            &pool,
            &LocalMediaStorage::new(media.path()),
            &photos,
            &engine(),
            |_, _| {},
        )
        .await
        .expect_err("second run");
        assert_eq!(code_of(&err), "demo_requires_empty_database");
    }
    assert_eq!(state().await, before);
    assert_eq!(count(&pool, "product_media").await, 0);
}

/// Anything a merchant wrote refuses the demo, even without a single product.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d8_the_work_of_a_merchant_is_never_overwritten(pool: PgPool) {
    let media = tempfile::tempdir().expect("media");
    let written = [
        (
            "delivery page",
            "INSERT INTO cms_page_versions (page_id, version_number, title, body_html)
             SELECT id, 1, 'Mes délais', '<p>Mon texte</p>' FROM cms_pages
             WHERE page_key = 'delivery_returns'",
        ),
        (
            "home page",
            "INSERT INTO store_home_content (store_id, revision, layout_key, sections)
             SELECT id, 1, 'campaign', '{}' FROM stores",
        ),
        (
            "category",
            "INSERT INTO categories (parent_id, path) SELECT id, 'x' FROM categories",
        ),
        (
            "attribute",
            "INSERT INTO attribute_definitions (code, label_i18n, data_type)
             VALUES ('taille', '{\"fr\":\"Taille\"}', 'text')",
        ),
    ];
    let mut pool = pool;
    for (what, sql) in written {
        gelyan_core::seed_baseline(&pool).await.expect("seed");
        let added = sqlx::query(sql).execute(&pool).await;
        assert_eq!(added.expect(what).rows_affected(), 1, "{what}");
        let err = install_demo(
            &pool,
            &LocalMediaStorage::new(media.path()),
            &DemoPhotos::None,
            &engine(),
            |_, _| {},
        )
        .await
        .expect_err(what);
        assert_eq!(code_of(&err), "demo_requires_empty_database", "{what}");
        assert_eq!(count(&pool, "products").await, 0, "{what}");
        pool = emptied(&pool).await;
    }

    // The server records its terms when it starts: that is not the work of a merchant.
    gelyan_core::seed_baseline(&pool).await.expect("seed");
    sqlx::query(
        "INSERT INTO contract_documents (kind, version, content_text, content_sha256)
         VALUES ('terms', 'demo', 'Conditions', encode(sha256('Conditions'::bytea), 'hex'))",
    )
    .execute(&pool)
    .await
    .expect("terms");
    install(&pool, DemoPhotos::None).await;
}

/// A media folder that refuses files is known before the first row.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn an_unusable_media_folder_refuses_the_installation(pool: PgPool) {
    let work = tempfile::tempdir().expect("work");
    let file = work.path().join("file");
    std::fs::write(&file, b"not a folder").expect("file");
    let err = install_demo(
        &pool,
        &LocalMediaStorage::new(file.join("media")),
        &DemoPhotos::Local(fixture_photos()),
        &engine(),
        |_, _| {},
    )
    .await
    .expect_err("refused");
    assert_eq!(code_of(&err), "demo_media_not_writable");
    assert_eq!(count(&pool, "channels").await, 0);
}

/// Whatever fails after the catalogue, the message says what to do.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_late_failure_says_to_recreate_the_database(pool: PgPool) {
    sqlx::raw_sql(
        "CREATE FUNCTION refuse_rule() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'no coupon today'; END $$;
         CREATE TRIGGER refuse_rule BEFORE INSERT ON sales_rules
         FOR EACH ROW EXECUTE FUNCTION refuse_rule()",
    )
    .execute(&pool)
    .await
    .expect("trigger");
    let media = tempfile::tempdir().expect("media");
    let message = install_demo(
        &pool,
        &LocalMediaStorage::new(media.path()),
        &DemoPhotos::None,
        &engine(),
        |_, _| {},
    )
    .await
    .expect_err("no coupon")
    .to_string();
    assert!(message.contains("Recreate the database"), "{message}");
}

/// One assertion per row of §5.2: price, reference, stock and message.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d8_every_special_case_shows_its_price_reference_stock_and_message(pool: PgPool) {
    // No server and no worker yet: the prior prices are already there (P15D-020).
    install(&pool, DemoPhotos::None).await;

    // Four-digit price.
    let skarv = page(&pool, "KPG-SKARV").await;
    assert_eq!(skarv.price_display, price("1\u{202F}299,00"));
    assert_eq!(variants(&skarv).len(), 10);

    // Promotions with a reference older than 30 days.
    for (sku, now, reference, percent) in [
        ("KPG-FJELL", "159,00", "189,00", 15),
        ("KPG-TORV", "31,90", "39,90", 20),
        ("KPG-BRYGGE", "79,00", "100,00", 21),
        ("KPG-SIGNE", "103,00", "129,00", 20),
        ("KPG-NORDLYS", "289,00", "339,00", 14),
    ] {
        let page = page(&pool, sku).await;
        assert_eq!(page.price_display, price(now), "{sku}");
        for v in variants(&page) {
            assert_eq!(
                sale(v.omnibus.as_ref()),
                (price(now), price(reference), Some(percent)),
                "{}",
                v.sku
            );
        }
    }

    // Successive promotions: the reference is the earlier promotion, not the list price.
    let vask = page(&pool, "KPG-VASK").await;
    assert_eq!(
        sale(vask.omnibus.as_ref()),
        (price("11,00"), price("12,00"), Some(8))
    );
    let steps: Vec<(Decimal, i64)> = sqlx::query_as(
        "SELECT effective_price, round(extract(epoch FROM now() - recorded_at) / 86400)::bigint
         FROM price_history WHERE product_id = $1 ORDER BY recorded_at",
    )
    .bind(vask.id)
    .fetch_all(&pool)
    .await
    .expect("history");
    assert_eq!(
        steps,
        [
            (dec("14.50"), 60),
            (dec("12.00"), 20),
            (dec("14.50"), 15),
            (dec("11.00"), 5),
            (dec("11.00"), 0),
        ]
    );

    // Promotion on one colour only.
    let vinter = page(&pool, "KPG-VINTER").await;
    let (rust, others): (Vec<_>, Vec<_>) = variants(&vinter)
        .iter()
        .partition(|v| v.option_values["color"] == "rouille");
    assert!(!rust.is_empty() && !others.is_empty());
    for v in rust {
        let (now, reference, _) = sale(v.omnibus.as_ref());
        assert_eq!((now, reference), (price("79,00"), price("99,00")));
    }
    for v in others {
        assert_eq!(v.price_display, price("99,00"));
        assert!(v.omnibus.as_ref().is_none_or(|o| !o.is_on_sale));
    }

    // Quantity prices.
    let bjork = page(&pool, "KPG-BJORK").await;
    for v in variants(&bjork) {
        assert_eq!(v.price_display, price("89,90"));
        let tiers: Vec<_> = v
            .tier_prices
            .iter()
            .map(|t| (dec(&t.min_qty), t.unit_price_display.clone()))
            .filter(|(qty, _)| *qty > Decimal::ONE)
            .collect();
        assert_eq!(
            tiers,
            [(dec("3"), price("84,90")), (dec("6"), price("79,90"))]
        );
    }

    // One variant out of stock, and one with its own price.
    let hoodie = page(&pool, "KPG-HOODIE").await;
    for v in variants(&hoodie) {
        let sold_out = v.sku == "KPG-HOODIE-VERTFORET-XL";
        assert_eq!(v.in_stock, !sold_out, "{}", v.sku);
        let expected = if v.option_values["size"] == "xxl" {
            "94,90"
        } else {
            "89,90"
        };
        assert_eq!(v.price_display, price(expected), "{}", v.sku);
    }
    let raah = page(&pool, "KPG-RAAH").await;
    for v in variants(&raah) {
        assert_eq!(v.in_stock, v.option_values["size_eu"] != "48", "{}", v.sku);
    }

    // Whole product out of stock.
    let take = page(&pool, "KPG-TAKE").await;
    assert!(!take.in_stock && variants(&take).iter().all(|v| !v.in_stock));
    let voks = page(&pool, "KPG-VOKS").await;
    assert!(!voks.in_stock);

    // VAT at 5.5 %.
    for (sku, amount) in [("KPG-NORD", "18,00"), ("KPG-FIKSE", "26,00")] {
        let page = page(&pool, sku).await;
        assert_eq!(dec(&page.tax_rate_percent), dec("5.5"), "{sku}");
        assert_eq!(page.price_display, price(amount), "{sku}");
    }
    assert_eq!(dec(&voks.tax_rate_percent), dec("20"));

    // Price per litre, kilogram, piece and pair.
    for (sku, unit_price) in [
        ("KPG-VOKS", "129,00\u{202F}€ / l"),
        ("KPG-VASK", "22,00\u{202F}€ / l"),
        ("KPG-BOUGIE", "177,78\u{202F}€ / kg"),
        ("KPG-KJOK", "11,00\u{202F}€ / pièce"),
        ("KPG-SEDER", "4,30\u{202F}€ / pièce"),
    ] {
        let page = page(&pool, sku).await;
        assert_eq!(
            page.unit_price.map(|u| u.unit_price_display).as_deref(),
            Some(unit_price),
            "{sku}"
        );
    }
    let socks = page(&pool, "KPG-LYNGS").await;
    for v in variants(&socks) {
        assert_eq!(
            v.unit_price.as_ref().map(|u| u.unit_price_display.as_str()),
            Some("8,30\u{202F}€ / paire")
        );
    }

    // Withdrawal excluded, with its reason, on the product and on what the shopper buys.
    let engraved = page(&pool, "KPG-ASKG").await;
    assert!(engraved.is_withdrawal_excluded);
    assert!(
        engraved
            .description
            .as_deref()
            .is_some_and(|d| d.contains("trois lettres au plus") && d.contains("contact"))
    );
    for v in variants(&engraved) {
        assert!(v.is_withdrawal_excluded);
        assert!(
            v.withdrawal_exclusion_reason
                .as_deref()
                .is_some_and(|r| r.contains("L221-28, 3°"))
        );
    }
    assert!(!page(&pool, "KPG-ASK").await.is_withdrawal_excluded);

    // No shipping, and always available.
    let workshop = page(&pool, "KPG-ATELIER").await;
    assert_eq!(workshop.product_type, "virtual");
    assert!(workshop.in_stock && !workshop.manage_stock && workshop.weight_grams.is_none());
    let cart = add_cart_item(
        &pool,
        None,
        None,
        workshop.id,
        Decimal::ONE,
        serde_json::json!({}),
    )
    .await
    .expect("cart")
    .cart;
    assert!(!cart.requires_shipping);
}

/// The coupon is a real announced reduction: refused before 30 recorded days, then shown with the
/// prior price.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn the_coupon_waits_for_thirty_recorded_days_then_reduces_accessories(pool: PgPool) {
    let (report, _media) = install(&pool, DemoPhotos::None).await;
    let days = (report.coupon_starts_at - time::OffsetDateTime::now_utc()).whole_days();
    assert!((29..=31).contains(&days), "{days}");

    let socks = variants(&page(&pool, "KPG-LYNGS").await)[0].id;
    let coat = variants(&page(&pool, "KPG-SKARV").await)[0].id;
    let cart = add_cart_item(
        &pool,
        None,
        None,
        socks,
        Decimal::ONE,
        serde_json::json!({}),
    )
    .await
    .expect("socks");
    let token = cart.cart_token.expect("token");
    add_cart_item(
        &pool,
        Some(&token),
        None,
        coat,
        Decimal::ONE,
        serde_json::json!({}),
    )
    .await
    .expect("coat");
    let key = ThrottleKey::new([7; 32]);
    let carriers = carriers();
    let apply = || {
        apply_cart_coupon_with_services(
            &pool,
            &key,
            &token,
            "KOPANG10",
            IpAddr::V4(Ipv4Addr::new(198, 51, 100, 10)),
            None,
            &carriers,
            &[],
        )
    };
    let early = apply().await;
    assert!(
        early
            .as_ref()
            .map_or(true, |c| c.cart.discount_amount.amount.is_zero()),
        "{early:?}"
    );

    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION cart_offer_clock() RETURNS TIMESTAMPTZ
         LANGUAGE sql VOLATILE SET search_path = pg_catalog, pg_temp
         AS $$ SELECT clock_timestamp() + interval '32 days' $$",
    )
    .execute(&pool)
    .await
    .expect("clock");
    project(&pool).await;
    apply().await.expect("coupon");
    // The prior price differs between France and a delivery outside the European Union.
    let cart = update_cart_destination_with_services(
        &pool,
        Some(&token),
        None,
        "FR",
        Some("75004"),
        &carriers,
        &[],
    )
    .await
    .expect("destination")
    .cart;
    let line = |id: Uuid| {
        cart.items
            .iter()
            .find(|i| i.product_id == id)
            .expect("line")
    };
    let reductions = &line(socks).cart_reductions;
    assert_eq!(reductions.len(), 1, "{cart:?}");
    assert_eq!(reductions[0].discount_amount.amount, dec("2.49"));
    assert_eq!(reductions[0].reference_unit_price.amount, dec("24.90"));
    assert!(line(coat).cart_reductions.is_empty(), "accessories only");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn photos_follow_their_colour_and_the_rest_is_an_empty_slot(pool: PgPool) {
    let (report, media) = install(&pool, DemoPhotos::Local(fixture_photos())).await;
    assert_eq!(report.photos_installed, 6);
    assert_eq!(report.missing_photos.len(), 270);
    assert!(
        report
            .missing_photos
            .contains(&"kpg-skarv__vert-foret__packshot.jpg".to_owned())
    );
    let hoodie = page(&pool, "KPG-HOODIE").await;
    let first = |v: &StorefrontProductVariant| v.media.first().map(|m| m.url.clone());
    let mut by_colour: BTreeMap<&str, Vec<Option<String>>> = BTreeMap::new();
    for v in variants(&hoodie) {
        by_colour
            .entry(v.option_values["color"].as_str())
            .or_default()
            .push(first(v));
        let expected = match v.option_values["color"].as_str() {
            "noir" => 2,
            _ => 1,
        };
        assert_eq!(v.media.len(), expected, "{}", v.sku);
    }
    // One photo per colour serves every size. Without its own photo, a colour takes the parent's.
    for photos in by_colour.values() {
        assert!(photos.iter().all(|p| p.is_some() && *p == photos[0]));
    }
    assert_ne!(by_colour["noir"][0], by_colour["vert-foret"][0]);
    assert_eq!(hoodie.media.len(), 1);

    // Black is the photo of the black fixture: its first pixel is dark, not green.
    let pixel = |url: &str| {
        let path = media.path().join(url.trim_start_matches("/media/"));
        let image = image::open(path).expect("stored photo").to_rgb8();
        assert_eq!(image.dimensions(), (1600, 2000));
        image.get_pixel(800, 10).0
    };
    let [r, g, b] = pixel(by_colour["noir"][0].as_deref().expect("black"));
    assert!(r < 45 && g.abs_diff(r) < 8 && b.abs_diff(r) < 8);
    let [r, g, _] = pixel(by_colour["vert-foret"][0].as_deref().expect("green"));
    assert!(g > r + 30);

    let home = get_storefront_home(&pool, None).await.expect("home");
    assert!(home.campaign.is_some_and(|c| c.wide_image.is_some()));
    assert_eq!(page(&pool, "KPG-BOUGIE").await.media.len(), 1);
}

/// A folder holding copies of the fixtures under other names, dated by a fake signature.
fn signed_folder(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().expect("folder");
    for (name, source) in files {
        let mut bytes = std::fs::read(fixture_photos().join(source)).expect("fixture");
        bytes.extend_from_slice(&[
            0x06, 0x0b, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x01, 0x04, 0xa0,
            0x18, 0x0f,
        ]);
        bytes.extend_from_slice(b"20261224101500Z secret-metadata");
        std::fs::write(dir.path().join(name), bytes).expect("photo");
    }
    dir
}

const BLACK: &str = "kpg-hoodie__noir__packshot.jpg";
const GREEN: &str = "kpg-hoodie__vert-foret__packshot.jpg";
const SQUARE: &str = "site__rayon-homme.jpg";

#[tokio::test]
async fn d9_check_photos_lists_every_kind_of_problem() {
    let dir = signed_folder(&[
        (BLACK, BLACK),
        ("kpg-hodie__noir__packshot.jpg", BLACK),
        (GREEN, SQUARE),
    ]);
    image::RgbImage::new(800, 1000)
        .save(dir.path().join("kpg-torv__noir__packshot.jpg"))
        .expect("small photo");
    let whole = std::fs::read(fixture_photos().join("kpg-bougie__packshot.jpg")).expect("photo");
    std::fs::write(
        dir.path().join("kpg-bougie__packshot.jpg"),
        &whole[..whole.len() / 2],
    )
    .expect("cut photo");
    let before = listing(dir.path());

    let report = check_demo_photos(dir.path()).await.expect("report");
    assert_eq!(report.valid, 1);
    assert_eq!(report.unexpected, ["kpg-hodie__noir__packshot.jpg"]);
    // The square photo is 1600 pixels high: too small, before any question of proportions.
    assert_eq!(report.too_small, [GREEN, "kpg-torv__noir__packshot.jpg"]);
    assert_eq!(report.unreadable, ["kpg-bougie__packshot.jpg"]);
    assert_eq!(report.missing.len(), 276 - 4);
    // Every photo is accepted since 26 December 2026.
    assert!(report.not_accepted.is_empty() && report.to_generate.is_empty());
    assert!(!report.is_clean());

    // Large enough, but not 4:5: 1 % of tolerance.
    for (width, accepted) in [(1615, true), (1630, false)] {
        image::RgbImage::new(width, 2000)
            .save(dir.path().join(GREEN))
            .expect("photo");
        let report = check_demo_photos(dir.path()).await.expect("report");
        assert_eq!(report.wrong_ratio.is_empty(), accepted, "{width}");
    }
    std::fs::write(
        dir.path().join(GREEN),
        std::fs::read(fixture_photos().join(SQUARE)).expect("square"),
    )
    .expect("photo");
    assert_eq!(listing(dir.path()).len(), before.len(), "nothing written");
}

fn listing(dir: &Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .expect("folder")
        .map(|e| e.expect("entry").file_name())
        .collect();
    names.sort();
    names
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_present_but_invalid_photo_refuses_the_installation(pool: PgPool) {
    let dir = signed_folder(&[(BLACK, BLACK)]);
    std::fs::write(dir.path().join(GREEN), b"not a photo").expect("photo");
    let err = refused(&pool, DemoPhotos::Local(dir.path().to_owned())).await;
    assert_eq!(code_of(&err), "demo_photos_invalid");
    assert!(err.to_string().contains(GREEN), "{err}");
}

/// The sharing image is content of the demo merchant: stored with the home page, shown on none of
/// its sections.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn the_sharing_image_and_the_size_guide_reach_every_page(pool: PgPool) {
    let dir = tempfile::tempdir().expect("folder");
    image::RgbImage::new(2400, 1260)
        .save(dir.path().join("site__partage.jpg"))
        .expect("photo");
    let (report, _media) = install(&pool, DemoPhotos::Local(dir.path().to_owned())).await;
    assert_eq!(report.photos_installed, 1);
    let showcase = load_store_showcase(&pool, report.baseline.store_id).await;
    let image = showcase.sharing_image.expect("sharing image");
    assert_eq!((image.width, image.height), (2400, 1260));
    assert_eq!(
        showcase.size_guide_path.as_deref(),
        Some("/guide-des-tailles")
    );
    let home = get_storefront_home(&pool, None).await.expect("home");
    assert!(home.campaign.is_some_and(|c| c.wide_image.is_none()));
    assert!(home.editorial.is_some_and(|e| e.image.is_none()));
}

/// Entries of an archive: name, content, kind.
fn entries(pack: &Path) -> Vec<(String, Vec<u8>)> {
    let file = std::fs::File::open(pack).expect("pack");
    let mut archive = tar::Archive::new(zstd::Decoder::new(file).expect("zstd"));
    archive
        .entries()
        .expect("entries")
        .map(|entry| {
            let mut entry = entry.expect("entry");
            assert_eq!(
                (entry.header().uid().ok(), entry.header().mtime().ok()),
                (Some(0), Some(0))
            );
            let name = entry.path().expect("path").to_string_lossy().into_owned();
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes).expect("content");
            (name, bytes)
        })
        .collect()
}

/// Write an archive without any of the checks of the `tar` crate on names.
fn raw_archive(path: &Path, entries: &[(&str, &[u8], tar::EntryType)]) {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, bytes, kind) in entries {
        let mut header = tar::Header::new_ustar();
        header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
        header.set_entry_type(*kind);
        header.set_mode(0o644);
        if kind.is_symlink() || kind.is_hard_link() {
            header.set_link_name("/etc/passwd").expect("link");
            header.set_size(0);
        } else {
            header.set_size(bytes.len() as u64);
        }
        header.set_cksum();
        builder.append(&header, *bytes).expect("append");
    }
    let tar = builder.into_inner().expect("tar");
    std::fs::write(path, zstd::encode_all(tar.as_slice(), 1).expect("zstd")).expect("archive");
}

#[tokio::test]
async fn d10_the_pack_states_every_origin_and_carries_no_metadata() {
    let work = tempfile::tempdir().expect("work");
    let out = work.path().join("pack.tar.zst");

    // The fixtures carry no date, and only the candle has one in `photos.csv`.
    let err = pack_demo_photos(&fixture_photos(), &out, true)
        .await
        .expect_err("unknown origin");
    assert_eq!(code_of(&err), "demo_photo_origin_incomplete");
    let dir = signed_folder(&[(BLACK, BLACK)]);
    std::fs::copy(
        fixture_photos().join("kpg-bougie__packshot.jpg"),
        dir.path().join("kpg-bougie__packshot.jpg"),
    )
    .expect("candle");
    let err = pack_demo_photos(dir.path(), &out, false)
        .await
        .expect_err("missing photos");
    assert_eq!(code_of(&err), "demo_photos_missing");
    assert_eq!(listing(work.path()).len(), 0, "a refusal leaves no file");

    let report = pack_demo_photos(dir.path(), &out, true)
        .await
        .expect("pack");
    assert_eq!((report.photos, report.missing_photos.len()), (2, 274));
    assert_eq!(report.dated_by_documentation, ["kpg-bougie__packshot.jpg"]);
    let bytes = std::fs::read(&out).expect("pack");
    assert_eq!(report.size_bytes, bytes.len() as u64);
    assert_eq!(report.sha256, hex::encode(Sha256::digest(&bytes)));

    let files: BTreeMap<_, _> = entries(&out).into_iter().collect();
    let manifest: serde_json::Value =
        serde_json::from_slice(&files["manifest.json"]).expect("manifest");
    let mut described = 1;
    for photo in manifest["photos"].as_array().expect("photos") {
        assert_eq!(photo["origin"], "AI-generated");
        assert_eq!(photo["tool"], "Nano Banana 3");
        assert_eq!(photo["licence"], "CC0-1.0");
        let expected = if photo["file"] == BLACK {
            ("2026-12-24", "signature")
        } else {
            ("2026-12", "documentation")
        };
        assert_eq!(photo["date"], expected.0);
        assert_eq!(photo["date_source"], expected.1);
        for file in photo["files"].as_array().expect("files") {
            let content = &files[file["path"].as_str().expect("path")];
            assert_eq!(file["sha256"], hex::encode(Sha256::digest(content)));
            described += 1;
            for marker in [
                &b"secret-metadata"[..],
                b"Exif",
                b"EXIF",
                b"XMP ",
                b"http://ns.adobe",
                b"c2pa",
                b"jumb",
                b"ICCP",
            ] {
                assert!(
                    !content.windows(marker.len()).any(|w| w == marker),
                    "{} holds {}",
                    file["path"],
                    String::from_utf8_lossy(marker)
                );
            }
        }
    }
    assert_eq!(files.len(), described, "nothing outside the manifest");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d9_a_trapped_archive_is_refused_before_any_write(pool: PgPool) {
    let work = tempfile::tempdir().expect("work");
    let dir = signed_folder(&[(BLACK, BLACK)]);
    let good = work.path().join("good.tar.zst");
    pack_demo_photos(dir.path(), &good, true)
        .await
        .expect("pack");
    let genuine = entries(&good);
    let regular = |list: &'_ [(String, Vec<u8>)]| -> Vec<(String, Vec<u8>, tar::EntryType)> {
        list.iter()
            .map(|(n, b)| (n.clone(), b.clone(), tar::EntryType::Regular))
            .collect()
    };
    let bad = work.path().join("bad.tar.zst");
    let photo = genuine[1].0.clone();
    let evil = |name: &str, kind: tar::EntryType| {
        let mut list = regular(&genuine);
        list.push((name.to_owned(), b"evil".to_vec(), kind));
        list
    };
    let replace = |index: usize, name: Option<&str>, bytes: Option<Vec<u8>>, kind| {
        let mut list = regular(&genuine);
        if let Some(name) = name {
            list[index].0 = name.to_owned();
        }
        if let Some(bytes) = bytes {
            list[index].1 = bytes;
        }
        list[index].2 = kind;
        list
    };
    let with_manifest = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&genuine[0].1).expect("manifest");
        edit(&mut manifest);
        let bytes = serde_json::to_vec(&manifest).expect("json");
        replace(0, None, Some(bytes), tar::EntryType::Regular)
    };
    let mut flipped = genuine[1].1.clone();
    let last = flipped.len() - 1;
    flipped[last] ^= 1;
    let mut longer = genuine[1].1.clone();
    longer.push(0);
    let mut twice = regular(&genuine);
    twice.push(twice[1].clone());
    let mut incomplete = regular(&genuine);
    incomplete.pop();
    // A damaged image whose size and digest are right in the manifest.
    let damaged = |extension: &str, damage: &dyn Fn(&mut Vec<u8>)| {
        let index = genuine
            .iter()
            .position(|(name, _)| name.ends_with(extension))
            .expect("image");
        let mut bytes = genuine[index].1.clone();
        damage(&mut bytes);
        let mut list = with_manifest(&|m| {
            let files = m["photos"][0]["files"].as_array_mut().expect("files");
            let file = files
                .iter_mut()
                .find(|f| f["path"] == genuine[index].0.as_str())
                .expect("file");
            file["size"] = bytes.len().into();
            file["sha256"] = hex::encode(Sha256::digest(&bytes)).into();
        });
        list[index].1 = bytes;
        list
    };
    let half = |bytes: &mut Vec<u8>| bytes.truncate(bytes.len() / 2);
    let cases = [
        (
            "parent folder",
            "is not in the manifest",
            evil("../evil.webp", tar::EntryType::Regular),
        ),
        (
            "parent folder inside",
            "is not in the manifest",
            evil("photos/../../evil.webp", tar::EntryType::Regular),
        ),
        (
            "absolute path",
            "is not in the manifest",
            evil("/tmp/evil.webp", tar::EntryType::Regular),
        ),
        (
            "extra file",
            "is not in the manifest",
            evil("photos/extra.webp", tar::EntryType::Regular),
        ),
        (
            "folder",
            "is not a plain file",
            evil("photos/", tar::EntryType::Directory),
        ),
        (
            "symbolic link",
            "is not a plain file",
            evil("photos/link", tar::EntryType::Symlink),
        ),
        (
            "hard link",
            "is not a plain file",
            evil("photos/link", tar::EntryType::Link),
        ),
        (
            "link under a known name",
            "is not a plain file",
            replace(1, None, None, tar::EntryType::Symlink),
        ),
        (
            "wrong digest",
            "does not match its SHA-256",
            replace(1, None, Some(flipped), tar::EntryType::Regular),
        ),
        (
            "oversized entry",
            "has another size",
            replace(1, None, Some(longer), tar::EntryType::Regular),
        ),
        ("entry twice", "is repeated", twice),
        ("missing file", "is missing", incomplete),
        (
            "no manifest first",
            "must be the manifest",
            replace(0, Some("photos/a.webp"), None, tar::EntryType::Regular),
        ),
        (
            "manifest path with a parent folder",
            "unexpected list of files",
            with_manifest(&|m| m["photos"][0]["files"][0]["path"] = "../evil.webp".into()),
        ),
        (
            "manifest without a tool",
            "incomplete origin",
            with_manifest(&|m| m["photos"][0]["tool"] = "".into()),
        ),
        (
            "manifest without a licence",
            "licence",
            with_manifest(&|m| {
                m["photos"][0]
                    .as_object_mut()
                    .expect("photo")
                    .remove("licence");
            }),
        ),
        (
            "photo nobody expects",
            "unknown photo",
            with_manifest(&|m| m["photos"][0]["file"] = "kpg-inconnu.jpg".into()),
        ),
        (
            "announced as huge",
            "oversized",
            with_manifest(&|m| m["photos"][0]["files"][0]["size"] = 11_000_000_000_u64.into()),
        ),
        (
            "webp cut short",
            "is not the image it says",
            damaged(".webp", &half),
        ),
        (
            "avif cut short",
            "is not the image it says",
            damaged(".avif", &half),
        ),
        (
            "avif without its size",
            "is not the image it says",
            damaged(".avif", &|bytes| {
                let at = bytes.windows(4).position(|w| w == b"ispe").expect("ispe");
                bytes[at + 11] ^= 1;
            }),
        ),
    ];
    for (what, reason, list) in cases {
        let borrowed: Vec<_> = list
            .iter()
            .map(|(n, b, k)| (n.as_str(), b.as_slice(), *k))
            .collect();
        raw_archive(&bad, &borrowed);
        let err = refused(&pool, DemoPhotos::Local(bad.clone())).await;
        assert_eq!(code_of(&err), "demo_photo_pack_invalid", "{what}: {err}");
        assert!(err.to_string().contains(reason), "{what}: {err}");
    }
    // Not an archive, then an archive cut in the middle.
    let whole = std::fs::read(&good).expect("pack");
    for bytes in [&b"hello"[..], &whole[..whole.len() / 2]] {
        std::fs::write(&bad, bytes).expect("archive");
        let err = refused(&pool, DemoPhotos::Local(bad.clone())).await;
        assert_eq!(code_of(&err), "demo_photo_pack_invalid", "{err}");
    }
    assert!(!work.path().join("evil.webp").exists() && photo.starts_with("photos/"));

    // The untouched archive installs.
    let (report, _media) = install(&pool, DemoPhotos::Local(good)).await;
    assert_eq!(report.photos_installed, 1);
    assert_eq!(report.missing_photos.len(), 275);
}

/// What the local server does with a request.
#[derive(Clone, Copy, PartialEq)]
enum Serve {
    Whole,
    /// Closes the connection halfway.
    Cut,
    /// Same size, other bytes.
    Altered,
    /// Announces and sends more than expected.
    TooBig,
    /// Sends more than expected without announcing it.
    Endless,
    Missing,
    /// To another address of this machine that would serve the right file, without HTTPS.
    RedirectToHttp(&'static str),
}

/// A local file server that counts its connections.
async fn serve(content: Vec<u8>, how: Serve) -> (String, Arc<AtomicUsize>) {
    serve_on("127.0.0.1:0", content, how).await
}

async fn serve_on(address: &str, content: Vec<u8>, how: Serve) -> (String, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .expect("listener");
    let url = format!(
        "http://{}/pack.tar.zst",
        listener.local_addr().expect("address")
    );
    let connections = Arc::new(AtomicUsize::new(0));
    let counter = connections.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            counter.fetch_add(1, Ordering::SeqCst);
            let mut request = [0_u8; 2048];
            let _ = socket.read(&mut request).await;
            let mut body = content.clone();
            let length = body.len();
            let head = match how {
                Serve::Missing => "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n".to_owned(),
                Serve::RedirectToHttp(target) => {
                    format!("HTTP/1.1 302 Found\r\nlocation: {target}\r\ncontent-length: 0\r\n\r\n")
                }
                Serve::Endless => "HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n".to_owned(),
                Serve::TooBig => {
                    format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", length + 1)
                }
                _ => format!("HTTP/1.1 200 OK\r\ncontent-length: {length}\r\n\r\n"),
            };
            match how {
                Serve::Cut => body.truncate(length / 2),
                Serve::Altered => body[length / 2] ^= 1,
                Serve::TooBig | Serve::Endless => body.push(0),
                Serve::Missing | Serve::RedirectToHttp(_) => body.clear(),
                Serve::Whole => {}
            }
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(&body).await;
            let _ = socket.shutdown().await;
        }
    });
    (url, connections)
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d11_a_bad_download_leaves_the_database_empty_and_a_good_one_is_cached(pool: PgPool) {
    let work = tempfile::tempdir().expect("work");
    let dir = signed_folder(&[(BLACK, BLACK)]);
    let out = work.path().join("pack.tar.zst");
    let pack = pack_demo_photos(dir.path(), &out, true)
        .await
        .expect("pack");
    let bytes = std::fs::read(&out).expect("pack");
    let cache = work.path().join("cache");
    let sha256: &'static str = Box::leak(pack.sha256.clone().into_boxed_str());
    let source = |url: String| PhotoPackSource {
        url: Box::leak(url.into_boxed_str()),
        size: pack.size_bytes,
        sha256,
    };
    let download = |url: String| DemoPhotos::Download {
        source: source(url),
        cache_dir: cache.clone(),
    };

    // Neither HTTPS nor `127.0.0.1`: the right file is there, and must never be asked for.
    let (elsewhere, reached) = serve_on("127.0.0.2:0", bytes.clone(), Serve::Whole).await;
    for how in [
        Serve::Cut,
        Serve::Altered,
        Serve::TooBig,
        Serve::Endless,
        Serve::Missing,
        Serve::RedirectToHttp(Box::leak(elsewhere.into_boxed_str())),
    ] {
        let (url, connections) = serve(bytes.clone(), how).await;
        let message = refused(&pool, download(url)).await.to_string();
        assert!(
            message.contains("--without-photos") && message.contains("--photos"),
            "{message}"
        );
        assert_eq!(connections.load(Ordering::SeqCst), 1);
        assert_eq!(listing(&cache).len(), 0, "no partial file stays");
    }
    assert_eq!(reached.load(Ordering::SeqCst), 0, "redirection followed");
    // Only this machine may be reached without HTTPS.
    let err = refused(&pool, download("http://example.org/pack".to_owned())).await;
    assert!(err.to_string().contains("HTTPS"), "{err}");

    // A damaged cached file is downloaded again.
    let cached = cache.join(format!("{sha256}.tar.zst"));
    std::fs::write(&cached, b"damaged").expect("cache");
    let (url, connections) = serve(bytes.clone(), Serve::Whole).await;
    let (report, _media) = install(&pool, download(url.clone())).await;
    assert_eq!(report.photos_installed, 1);
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    assert_eq!(std::fs::read(&cached).expect("cache"), bytes);

    // The second installation reads the cache: no new connection.
    let pool = emptied(&pool).await;
    let (report, _media) = install(&pool, download(url)).await;
    assert_eq!(report.photos_installed, 1);
    assert_eq!(connections.load(Ordering::SeqCst), 1);
}

/// Give this disposable test database back its empty state.
async fn emptied(pool: &PgPool) -> PgPool {
    sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public")
        .execute(pool)
        .await
        .expect("empty");
    let options = (*pool.connect_options()).clone();
    pool.close().await;
    let pool = PgPool::connect_with(options).await.expect("connection");
    gelyan_core::MIGRATOR.run(&pool).await.expect("migrations");
    pool
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn the_application_role_cannot_install_the_demo(pool: PgPool) {
    let app = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("gelyan_app");
    let err = refused(&app, DemoPhotos::None).await;
    assert_eq!(code_of(&err), "demo_requires_migrator_role");
}
