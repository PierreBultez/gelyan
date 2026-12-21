//! P1.4d — product CSV import (`docs/specs/product-csv-import.md` §10, I1–I5).
//!
//! The fixtures in `tests/fixtures/catalog-import/` are original (Kopang « Granite » goods);
//! hostile archives are generated in code.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gelyan_core::catalog_import::files::{self, ImportFileStore};
use gelyan_core::catalog_import::report::{ReportEntry, ReportFilter};
use gelyan_core::catalog_import::runner::CatalogImportRuntime;
use gelyan_core::catalog_import::service;
use gelyan_core::catalog_import::{
    CatalogImportView, DateFormat, ErrorHandling, ImportMappings, ImportOptions, ImportStatus,
};
use gelyan_core::{
    AttributeSetItemInput, CreateAttributeDefinitionInput, CreateAttributeOptionInput,
    CreateAttributeSetInput, LocalMediaStorage, create_attribute_definition,
    create_attribute_option, create_attribute_set, seed_baseline,
};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/catalog-import");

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

/// The test shop: one channel and store from the baseline seed, the attributes and sets the
/// fixture uses.
struct Shop {
    channel_id: Uuid,
    store_id: Uuid,
    root_category_id: Uuid,
    tax_class_id: Uuid,
    linen_set: Uuid,
    apparel_set: Uuid,
}

async fn attribute(pool: &PgPool, code: &str, label: &str, data_type: &str, axis: bool) -> Uuid {
    create_attribute_definition(
        pool,
        &CreateAttributeDefinitionInput {
            code: code.to_owned(),
            label_i18n: json!({ "fr-FR": label }),
            data_type: data_type.to_owned(),
            is_translatable: false,
            is_filterable: axis,
            is_filterable_in_search: None,
            facet_position: None,
            is_searchable: false,
            is_variant_axis: axis,
            is_required: false,
            display_mode: if axis {
                Some("text_swatch".to_owned())
            } else {
                None
            },
            update_preview_image: false,
            use_product_image_for_swatch: false,
            show_in_product_list: false,
            sort_order: 1,
        },
    )
    .await
    .expect("create attribute")
    .id
}

async fn option(pool: &PgPool, attribute_id: Uuid, code: &str, label: &str, swatch: bool) {
    create_attribute_option(
        pool,
        attribute_id,
        &CreateAttributeOptionInput {
            code: code.to_owned(),
            label_i18n: json!({ "fr-FR": label }),
            swatch_type: "text".to_owned(),
            swatch_value: swatch.then(|| label.to_owned()),
            sort_order: 1,
        },
    )
    .await
    .expect("create option");
}

async fn setup_shop(pool: &PgPool) -> Shop {
    let seed = seed_baseline(pool).await.expect("seed");
    let tax_class_id: Uuid =
        sqlx::query_scalar!("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(pool)
            .await
            .unwrap();
    let color = attribute(pool, "color", "Couleur", "select", true).await;
    option(pool, color, "noir", "Noir", true).await;
    option(pool, color, "gris-granit", "Gris granit", true).await;
    let size = attribute(pool, "size", "Taille", "select", true).await;
    for s in ["S", "M", "L", "XXL"] {
        option(pool, size, &s.to_lowercase(), s, true).await;
    }
    let matiere = attribute(pool, "matiere", "Matière", "multiselect", false).await;
    option(pool, matiere, "laine", "Laine", false).await;
    let entretien = attribute(pool, "entretien", "Entretien", "text", false).await;
    let item = |id: Uuid, n: i32| AttributeSetItemInput {
        attribute_id: id,
        group_name: "general".to_owned(),
        sort_order: n,
    };
    let linen_set = create_attribute_set(
        pool,
        &CreateAttributeSetInput {
            code: "linge".to_owned(),
            name: "Linge de maison".to_owned(),
            items: vec![item(matiere, 1), item(entretien, 2)],
        },
    )
    .await
    .unwrap()
    .id;
    let apparel_set = create_attribute_set(
        pool,
        &CreateAttributeSetInput {
            code: "vetements".to_owned(),
            name: "Vêtements".to_owned(),
            items: vec![item(color, 1), item(size, 2)],
        },
    )
    .await
    .unwrap()
    .id;
    Shop {
        channel_id: seed.channel_id,
        store_id: seed.store_id,
        root_category_id: seed.root_category_id,
        tax_class_id,
        linen_set,
        apparel_set,
    }
}

fn mappings(shop: &Shop) -> ImportMappings {
    let mut m = ImportMappings::default();
    m.website.insert("base".to_owned(), shop.channel_id);
    m.store_view.insert("fr".to_owned(), Some(shop.store_id));
    m.store_view.insert("en".to_owned(), None);
    m.category_root
        .insert("Catalogue par défaut".to_owned(), shop.root_category_id);
    m.tax_class
        .insert("Biens taxables".to_owned(), shop.tax_class_id);
    m.tax_class.insert("Aucun".to_owned(), shop.tax_class_id);
    m.attribute_set.insert("Linge".to_owned(), shop.linen_set);
    m.attribute_set
        .insert("Vêtements".to_owned(), shop.apparel_set);
    m
}

struct Harness {
    pool: PgPool,
    runtime: Arc<CatalogImportRuntime>,
    root: PathBuf,
}

impl Harness {
    fn new(app_pool: PgPool) -> Self {
        let root = std::env::temp_dir().join(format!("gelyan-import-test-{}", Uuid::now_v7()));
        let media = Arc::new(LocalMediaStorage::new(root.join("media")));
        let runtime = CatalogImportRuntime::new(
            app_pool.clone(),
            ImportFileStore::new(root.join("imports")),
            media,
        );
        Self {
            pool: app_pool,
            runtime: Arc::new(runtime),
            root,
        }
    }

    fn with_runtime(mut self, f: impl FnOnce(&mut CatalogImportRuntime)) -> Self {
        let mut rt = (*self.runtime).clone();
        f(&mut rt);
        self.runtime = Arc::new(rt);
        self
    }

    /// Store the files as the upload route does and run the analysis.
    async fn upload(&self, csv: &[u8], zip: Option<&[u8]>) -> CatalogImportView {
        let id = Uuid::now_v7();
        let store = &self.runtime.files;
        store.create_import_dir(id).await.unwrap();
        std::fs::write(store.file(id, files::CSV_FILE), csv).unwrap();
        if let Some(z) = zip {
            std::fs::write(store.file(id, files::ZIP_FILE), z).unwrap();
        }
        service::register_import(
            &self.pool,
            id,
            None,
            csv.len() as u64,
            zip.map(|z| z.len() as u64),
        )
        .await
        .unwrap();
        self.runtime.run_analyse_check(id).await.unwrap();
        service::get_import(&self.pool, id).await.unwrap()
    }

    async fn check(&self, id: Uuid, m: &ImportMappings, o: &ImportOptions) -> CatalogImportView {
        service::update_mappings(&self.pool, id, m, o)
            .await
            .unwrap();
        self.runtime.run_analyse_check(id).await.unwrap();
        service::get_import(&self.pool, id).await.unwrap()
    }

    /// Apply, running every time slice the job would re-enqueue.
    async fn apply(&self, id: Uuid) -> CatalogImportView {
        service::apply_import(&self.pool, id).await.unwrap();
        self.drain(id).await
    }

    async fn drain(&self, id: Uuid) -> CatalogImportView {
        for _ in 0..200 {
            let view = service::get_import(&self.pool, id).await.unwrap();
            if view.status != ImportStatus::Importing {
                return view;
            }
            self.runtime.run_apply(id).await.unwrap();
        }
        panic!("import did not finish");
    }

    async fn report(&self, id: Uuid) -> Vec<ReportEntry> {
        service::report_entries(
            &self.pool,
            &self.runtime.files,
            id,
            ReportFilter {
                severity: None,
                offset: 0,
                limit: 500,
            },
        )
        .await
        .unwrap()
        .entries
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(Path::new(FIXTURES).join(name)).expect("fixture")
}

fn options() -> ImportOptions {
    ImportOptions {
        date_format: DateFormat::DayMonthYear,
        error_handling: ErrorHandling::SkipErrors,
        ..ImportOptions::default()
    }
}

fn codes(report: &[ReportEntry]) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for e in report {
        *out.entry(e.code.as_str().to_owned()).or_insert(0) += e.count;
    }
    out
}

fn dump(report: &[ReportEntry]) -> String {
    report
        .iter()
        .map(|e| {
            format!(
                "{:?} {} line={:?} sku={:?} col={:?} x{}: {}",
                e.severity,
                e.code.as_str(),
                e.line,
                e.sku,
                e.column,
                e.count,
                e.message
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Spec §5 "Roles": an image listed in `hide_from_product_page` is not added to the product.
#[sqlx::test(migrations = "./migrations")]
async fn hidden_images_are_not_imported(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let csv = csv_of(&[simple(
        "KP-HIDE",
        &[
            ("base_image", "/k/p/kp-bougie.jpg"),
            (
                "additional_images",
                "/k/p/kp-cabas.jpg,/k/p/kp-carte-cadeau.jpg",
            ),
            ("hide_from_product_page", "/k/p/kp-carte-cadeau.jpg"),
        ],
    )]);
    let up = h.upload(&csv, Some(&fixture("images_kopang.zip"))).await;
    let checked = h.check(up.id, &mappings(&shop), &options()).await;
    let report = h.report(checked.id).await;
    assert_eq!(checked.counts.images_added, 2, "{}", dump(&report));
    let done = h.apply(checked.id).await;
    assert_eq!(done.counts.images_added, 2);
    let roles: Vec<String> = sqlx::query_scalar!(
        "SELECT m.role FROM product_media m JOIN products p ON p.id = m.product_id
         WHERE p.sku = 'KP-HIDE' ORDER BY m.position",
    )
    .fetch_all(&migrator_pool)
    .await
    .unwrap();
    assert_eq!(roles, vec!["main", "gallery"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn i1_i2_fixture_imports_then_reimports_unchanged(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let csv = fixture("catalog_product_kopang.csv");
    let zip = fixture("images_kopang.zip");

    let analysed = h.upload(&csv, Some(&zip)).await;
    assert_eq!(
        analysed.status,
        ImportStatus::AwaitingMapping,
        "{analysed:?}"
    );
    assert_eq!(analysed.counts.rows, 14);
    assert_eq!(analysed.counts.skus, 12);
    assert_eq!(analysed.counts.configurable_parents, 1);
    assert_eq!(analysed.options.date_format, DateFormat::DayMonthYear);
    assert!(analysed.mapping_needs.store_view.contains_key("en"));
    assert!(
        analysed
            .mapping_needs
            .category_root
            .contains_key("Catalogue par défaut")
    );

    let checked = h.check(analysed.id, &mappings(&shop), &options()).await;
    let report = h.report(checked.id).await;
    assert_eq!(checked.status, ImportStatus::Checked, "{}", dump(&report));
    assert_eq!(checked.counts.created, 12, "{}", dump(&report));
    assert_eq!(checked.counts.errors, 0, "{}", dump(&report));
    assert!(checked.counts.can_apply);
    assert!(!checked.preview.is_empty());

    let done = h.apply(checked.id).await;
    let report = h.report(done.id).await;
    assert_eq!(done.status, ImportStatus::Completed, "{}", dump(&report));
    assert_eq!(done.counts.created, 12);
    assert_eq!(done.counts.variants_linked, 8);
    assert_eq!(done.counts.images_added, 14);
    assert_eq!(done.counts.categories_created, 5);
    assert_eq!(done.counts.options_created, 1);
    let found = codes(&report);
    assert_eq!(
        found.get("imported_as_draft"),
        Some(&1),
        "{}",
        dump(&report)
    );
    assert_eq!(found.get("description_sanitized"), Some(&1));
    assert_eq!(found.get("store_view_ignored"), Some(&1));
    assert_eq!(found.get("value_fragment_attached"), Some(&1));
    assert!(report.iter().all(|e| e.code.as_str() != "image_not_found"));

    assert_fixture_catalogue(&migrator_pool, &shop).await;
    let before = fingerprint(&migrator_pool).await;

    // I2: the same files a second time change nothing.
    let again = h.upload(&csv, Some(&zip)).await;
    let again = h.check(again.id, &mappings(&shop), &options()).await;
    assert_eq!(
        again.counts.created,
        0,
        "{}",
        dump(&h.report(again.id).await)
    );
    assert_eq!(
        again.counts.updated,
        0,
        "{}",
        dump(&h.report(again.id).await)
    );
    assert_eq!(again.counts.unchanged, 12);
    assert_eq!(again.counts.images_added, 0);
    assert_eq!(again.counts.categories_created, 0);
    assert_eq!(again.counts.options_created, 0);
    let again = h.apply(again.id).await;
    assert_eq!(
        again.status,
        ImportStatus::Completed,
        "{}",
        dump(&h.report(again.id).await)
    );
    assert_eq!(
        (
            again.counts.created,
            again.counts.updated,
            again.counts.unchanged
        ),
        (0, 0, 12)
    );
    assert_eq!(again.counts.images_added, 0);
    assert_eq!(again.counts.variants_linked, 0);
    assert_eq!(fingerprint(&migrator_pool).await, before);
}

/// Every table the import writes, summarised: equal fingerprints mean no row changed.
async fn fingerprint(pool: &PgPool) -> String {
    sqlx::query_scalar!(
        r#"
        SELECT concat_ws(' | ',
            (SELECT string_agg(sku || ':' || status || ':' || updated_at::text, ',' ORDER BY sku) FROM products),
            (SELECT count(*)::text FROM product_translations),
            (SELECT string_agg(id::text || valid_period::text, ',' ORDER BY id) FROM product_prices),
            (SELECT string_agg(id::text || valid_period::text, ',' ORDER BY id) FROM product_promotions),
            (SELECT string_agg(product_id::text || quantity::text || updated_at::text, ',' ORDER BY product_id) FROM inventory_items),
            (SELECT count(*)::text FROM product_media),
            (SELECT count(*)::text FROM categories),
            (SELECT count(*)::text FROM attribute_options),
            (SELECT count(*)::text FROM product_categories)
        ) AS "f!"
        "#
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn assert_fixture_catalogue(pool: &PgPool, shop: &Shop) {
    // The simple product with its store-view rows, prices, promotion, stock and attributes.
    let plaid = sqlx::query!(
        r#"
        SELECT p.id, p.status, p.product_type, p.weight_grams, p.visibility, p.attributes,
               p.tax_class_id, p.attribute_set_id,
               t.name, t.slug, t.short_description, t.description, t.meta_description,
               pc.is_enabled
        FROM products p
        JOIN product_translations t ON t.product_id = p.id AND t.store_id = $2
        JOIN product_channels pc ON pc.product_id = p.id AND pc.channel_id = $3
        WHERE p.sku = $1
        "#,
        "KP-PLAID-GRANIT",
        shop.store_id,
        shop.channel_id,
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(plaid.status, "active");
    assert_eq!(plaid.product_type, "simple");
    assert_eq!(plaid.weight_grams, Some(1200));
    assert_eq!(plaid.visibility, "catalog_search");
    assert_eq!(plaid.tax_class_id, shop.tax_class_id);
    assert_eq!(plaid.attribute_set_id, shop.linen_set);
    assert!(plaid.is_enabled);
    assert_eq!(plaid.name, "Plaid Granit");
    assert_eq!(plaid.slug, "plaid-granit");
    // The `fr` store-view row overrides the meta description; the `en` row is ignored.
    assert_eq!(
        plaid.meta_description.as_deref(),
        Some("Plaid en laine tissé dans les Vosges.")
    );
    let description = plaid.description.unwrap();
    assert!(description.starts_with("<p>Plaid tissé en laine des Vosges.</p>"));
    assert!(description.contains("<li>130 × 170 cm</li>"));
    assert!(!description.contains("script") && !description.contains("onclick"));
    assert_eq!(
        plaid.attributes,
        json!({ "matiere": ["laine", "coton"], "entretien": "Lavage à la main, à froid" })
    );
    let price = sqlx::query!(
        r#"SELECT price, tax_included, currency_code FROM product_prices WHERE product_id = $1"#,
        plaid.id
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(price.price.to_string(), "89.0000");
    assert!(price.tax_included);
    assert_eq!(price.currency_code, "EUR");
    // Promotion from 1 to 28 February 2027 inclusive, in the Europe/Paris time zone.
    let promo = sqlx::query!(
        r#"SELECT promotional_price, tax_included, lower(valid_period) AS "start!", upper(valid_period) AS "end!"
           FROM product_promotions WHERE product_id = $1"#,
        plaid.id
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(promo.promotional_price.to_string(), "79.0000");
    assert!(promo.tax_included);
    assert_eq!(promo.start.to_string(), "2027-01-31 23:00:00.0 +00:00:00");
    assert_eq!(promo.end.to_string(), "2027-02-28 23:00:00.0 +00:00:00");
    let stock = sqlx::query!(
        "SELECT quantity, manage_stock, allow_backorder FROM inventory_items WHERE product_id = $1",
        plaid.id
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(stock.quantity.to_string(), "14.0000");
    assert!(stock.manage_stock);
    assert!(!stock.allow_backorder);
    let categories: Vec<String> = sqlx::query_scalar!(
        r#"SELECT ct.name FROM product_categories pc
           JOIN category_translations ct ON ct.category_id = pc.category_id AND ct.store_id = $2
           WHERE pc.product_id = $1 ORDER BY ct.name"#,
        plaid.id,
        shop.store_id,
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(categories, vec!["Nouveautés", "Plaids"]);
    let media = sqlx::query!(
        r#"SELECT role, alt_i18n, source_sha256 IS NOT NULL AS "has_sha!" FROM product_media
           WHERE product_id = $1 ORDER BY position"#,
        plaid.id
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(media.len(), 3, "main photo, then the two gallery photos");
    assert_eq!(media[0].role, "main");
    assert_eq!(media[0].alt_i18n["fr"], "Plaid Granit déplié à plat");
    assert_eq!(media[2].alt_i18n["fr"], "Plaid posé sur un fauteuil");
    assert!(media.iter().all(|m| m.has_sha));

    // The configurable parent and its eight variants, two out of stock.
    let parent = sqlx::query!(r#"SELECT id, status FROM products WHERE sku = 'KP-CABAS'"#)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(parent.status, "active");
    let children = sqlx::query!(
        r#"SELECT p.sku, p.visibility, p.attributes, i.quantity
           FROM products p JOIN inventory_items i ON i.product_id = p.id
           WHERE p.parent_id = $1 ORDER BY p.sku"#,
        parent.id
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(children.len(), 8);
    assert!(children.iter().all(|c| c.visibility == "not_visible"));
    let empty: Vec<&str> = children
        .iter()
        .filter(|c| c.quantity.is_zero())
        .map(|c| c.sku.as_str())
        .collect();
    assert_eq!(empty, vec!["KP-CABAS-GRANIT-S", "KP-CABAS-NOIR-XXL"]);
    let axes: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM product_variant_axes WHERE product_id = $1"#,
        parent.id
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(axes, 2);

    // The virtual product has no weight; the disabled one is a draft, off its channel.
    let virtual_product = sqlx::query!(
        "SELECT status, product_type, weight_grams FROM products WHERE sku = 'KP-CARTE-CADEAU'"
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        (
            virtual_product.status.as_str(),
            virtual_product.product_type.as_str()
        ),
        ("active", "virtual")
    );
    assert_eq!(virtual_product.weight_grams, None);
    let disabled = sqlx::query!(
        r#"SELECT p.status, pc.is_enabled FROM products p
           JOIN product_channels pc ON pc.product_id = p.id WHERE p.sku = 'KP-BOUGIE-ANCIENNE'"#
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(disabled.status, "draft");
    assert!(!disabled.is_enabled);
}

// ---------------------------------------------------------------------------------------------
// Files built in code
// ---------------------------------------------------------------------------------------------

const HEADER: &[&str] = &[
    "sku",
    "store_view_code",
    "attribute_set_code",
    "product_type",
    "categories",
    "product_websites",
    "name",
    "weight",
    "product_online",
    "tax_class_name",
    "visibility",
    "price",
    "url_key",
    "base_image",
    "additional_attributes",
    "qty",
    "is_in_stock",
    "manage_stock",
    "use_config_manage_stock",
    "configurable_variations",
    "additional_images",
    "hide_from_product_page",
];

/// A simple product row; `extra` overrides cells by column name.
fn simple(sku: &str, extra: &[(&str, &str)]) -> Vec<String> {
    let slug = sku.to_lowercase();
    let base: Vec<(&str, String)> = vec![
        ("sku", sku.to_owned()),
        ("attribute_set_code", "Linge".to_owned()),
        ("product_type", "simple".to_owned()),
        ("categories", "Catalogue par défaut/Maison".to_owned()),
        ("product_websites", "base".to_owned()),
        ("name", format!("Produit {sku}")),
        ("weight", "0.5".to_owned()),
        ("product_online", "1".to_owned()),
        ("tax_class_name", "Biens taxables".to_owned()),
        ("visibility", "Catalogue, Recherche".to_owned()),
        ("price", "10.000000".to_owned()),
        ("url_key", slug),
        ("qty", "5.0000".to_owned()),
        ("is_in_stock", "1".to_owned()),
        ("manage_stock", "1".to_owned()),
        ("use_config_manage_stock", "1".to_owned()),
    ];
    HEADER
        .iter()
        .map(|h| {
            extra
                .iter()
                .find(|(k, _)| k == h)
                .map(|(_, v)| (*v).to_owned())
                .or_else(|| base.iter().find(|(k, _)| k == h).map(|(_, v)| v.clone()))
                .unwrap_or_default()
        })
        .collect()
}

fn csv_of(rows: &[Vec<String>]) -> Vec<u8> {
    let mut w = csv::WriterBuilder::new()
        .flexible(true)
        .terminator(csv::Terminator::Any(b'\n'))
        .from_writer(Vec::new());
    w.write_record(HEADER).unwrap();
    for r in rows {
        w.write_record(r).unwrap();
    }
    w.into_inner().unwrap()
}

fn jpeg() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(32, 24, image::Rgb([90, 90, 90]))
        .write_to(&mut out, image::ImageFormat::Jpeg)
        .unwrap();
    out.into_inner()
}

fn report_line(report: &[ReportEntry], code: &str) -> Option<u64> {
    report
        .iter()
        .find(|e| e.code.as_str() == code)
        .and_then(|e| e.line)
}

fn shop_mappings_with_axes(shop: &Shop) -> ImportMappings {
    mappings(shop)
}

#[sqlx::test(migrations = "./migrations")]
async fn i3_every_rule_has_a_failing_case_with_code_and_line(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);

    // Wrong encoding: Latin-1 bytes stop the analysis with the line of the first bad byte.
    let mut latin1 = csv_of(&[simple("KP-A", &[])]);
    latin1.extend_from_slice(b"KP-B,,Linge,simple,,base,Plaid \xe9cru,0.5,1,Biens taxables,Catalogue,10,kp-b,,,5,1,1,1,\n");
    let failed = h.upload(&latin1, None).await;
    assert_eq!(failed.status, ImportStatus::Failed);
    assert_eq!(failed.failure_code.as_deref(), Some("encoding_invalid"));
    let report = h.report(failed.id).await;
    assert_eq!(
        report_line(&report, "encoding_invalid"),
        Some(3),
        "{}",
        dump(&report)
    );
    service::cancel_import(&h.pool, failed.id).await.ok();

    // An existing product with reservations, for « quantity below reservations ».
    let seeded = h.upload(&csv_of(&[simple("KP-RESA", &[])]), None).await;
    let seeded = h.check(seeded.id, &mappings(&shop), &options()).await;
    assert_eq!(h.apply(seeded.id).await.status, ImportStatus::Completed);
    sqlx::query!(
        "UPDATE inventory_items SET reserved_qty = 4 WHERE product_id = (SELECT id FROM products WHERE sku = 'KP-RESA')"
    )
    .execute(&migrator_pool)
    .await
    .unwrap();

    let mut ragged = simple("KP-RAGGED", &[]);
    ragged.pop();
    let rows = vec![
        simple("KP-OK", &[]),                             // line 2
        ragged,                                           // line 3
        simple("KP-LABEL", &[("visibility", "Partout")]), // line 4
        simple(
            "KP-ATTR",
            &[("additional_attributes", "couleur_inconnue=Bleu")],
        ), // line 5
        simple("KP-DECIMALS", &[("price", "10.12345")]),  // line 6
        simple("KP-RESA", &[("qty", "2.0000")]),          // line 7
        simple("KP-IMG", &[("base_image", "/x/y/photo.jpg")]), // line 8
        simple(
            "KP-V-1",
            &[
                ("attribute_set_code", "Vêtements"),
                ("visibility", "Non visible individuellement"),
                ("additional_attributes", "color=Noir,size=S"),
            ],
        ), // line 9
        simple(
            "KP-V-2",
            &[
                ("attribute_set_code", "Vêtements"),
                ("visibility", "Non visible individuellement"),
                ("additional_attributes", "color=Noir,size=S"),
            ],
        ), // line 10
        simple(
            "KP-PARENT-DUP",
            &[
                ("attribute_set_code", "Vêtements"),
                ("product_type", "configurable"),
                (
                    "configurable_variations",
                    "sku=KP-V-1,color=Noir,size=S|sku=KP-V-2,color=Noir,size=S",
                ),
            ],
        ), // line 11
        simple(
            "KP-PARENT-MISSING",
            &[
                ("attribute_set_code", "Vêtements"),
                ("product_type", "configurable"),
                ("configurable_variations", "sku=KP-ABSENT,color=Noir,size=M"),
            ],
        ), // line 12
    ];
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for name in [
        "catalog/product/a/b/photo.jpg",
        "catalog/product/c/d/photo.jpg",
        "catalog/product/cache/9f/k/p/plaid.jpg",
        "catalog/product/k/p/plaid.jpg",
    ] {
        zip.start_file(name, opts).unwrap();
        zip.write_all(&jpeg()).unwrap();
    }
    let zip = zip.finish().unwrap().into_inner();
    let mut rows = rows;
    rows[0] = simple("KP-OK", &[("base_image", "/k/p/plaid.jpg")]);

    let up = h.upload(&csv_of(&rows), Some(&zip)).await;
    assert_eq!(up.status, ImportStatus::AwaitingMapping);
    let checked = h
        .check(up.id, &shop_mappings_with_axes(&shop), &options())
        .await;
    let report = h.report(checked.id).await;
    let expect = [
        ("field_count_mismatch", 3),
        ("label_unknown", 4),
        ("attribute_unknown", 5),
        ("price_not_exact", 6),
        ("stock_below_reservations", 7),
        ("image_ambiguous", 8),
        ("variant_combination_duplicate", 11),
        ("variant_missing", 12),
    ];
    for (code, line) in expect {
        assert_eq!(
            report_line(&report, code),
            Some(line),
            "{code}\n{}",
            dump(&report)
        );
    }
    // The `cache/` copy of `plaid.jpg` never makes the name ambiguous.
    assert_eq!(checked.counts.images_added, 1, "{}", dump(&report));

    let done = h.apply(checked.id).await;
    let report = h.report(done.id).await;
    assert_eq!(
        done.status,
        ImportStatus::CompletedWithErrors,
        "{}",
        dump(&report)
    );
    for (code, line) in expect {
        assert_eq!(
            report_line(&report, code),
            Some(line),
            "{code}\n{}",
            dump(&report)
        );
    }
    let resa = sqlx::query!(
        "SELECT quantity, reserved_qty FROM inventory_items WHERE product_id = (SELECT id FROM products WHERE sku = 'KP-RESA')"
    )
    .fetch_one(&migrator_pool)
    .await
    .unwrap();
    assert_eq!(
        resa.quantity.to_string(),
        "5.0000",
        "the refused quantity is not written"
    );
    assert_eq!(resa.reserved_qty.to_string(), "4.0000");
    // Both parents exist as drafts so the merchant can fix them in the Admin.
    let parents: Vec<String> = sqlx::query_scalar!(
        "SELECT status FROM products WHERE sku IN ('KP-PARENT-DUP', 'KP-PARENT-MISSING') ORDER BY sku"
    )
    .fetch_all(&migrator_pool)
    .await
    .unwrap();
    assert_eq!(parents, vec!["draft", "draft"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn i4_crash_after_batch_three_resumes_without_duplicates(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await)
        .with_runtime(|rt| rt.fail_after_batches = Some(3));
    let rows: Vec<Vec<String>> = (0..450)
        .map(|i| simple(&format!("KP-LOT-{i:03}"), &[]))
        .collect();
    let up = h.upload(&csv_of(&rows), None).await;
    let checked = h.check(up.id, &mappings(&shop), &options()).await;
    assert_eq!(checked.counts.created, 450);

    service::apply_import(&h.pool, checked.id).await.unwrap();
    let crashed = h.drain(checked.id).await;
    assert_eq!(crashed.status, ImportStatus::Failed);
    assert_eq!(crashed.failure_code.as_deref(), Some("import_interrupted"));
    assert!(crashed.can_resume);
    let committed: i64 = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM products"#)
        .fetch_one(&migrator_pool)
        .await
        .unwrap();
    assert_eq!(committed, 300, "batches 1–3 are committed");
    // Committed batches were queued for reindexing in their own transaction.
    let reindex: i64 = sqlx::query_scalar!(
        r#"SELECT count(DISTINCT payload->>'product_id') AS "n!" FROM async_jobs WHERE job_type = 'search.upsert_product'"#
    )
    .fetch_one(&migrator_pool)
    .await
    .unwrap();
    assert_eq!(reindex, 300);

    let h = h.with_runtime(|rt| rt.fail_after_batches = None);
    service::resume_import(&h.pool, checked.id).await.unwrap();
    let done = h.drain(checked.id).await;
    assert_eq!(
        done.status,
        ImportStatus::Completed,
        "{}",
        dump(&h.report(done.id).await)
    );
    assert_eq!(done.counts.created, 450);
    let total: i64 = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM products"#)
        .fetch_one(&migrator_pool)
        .await
        .unwrap();
    assert_eq!(total, 450);
    let media_or_dupes: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM (SELECT product_id FROM product_prices GROUP BY product_id HAVING count(*) > 1) d"#
    )
    .fetch_one(&migrator_pool)
    .await
    .unwrap();
    assert_eq!(media_or_dupes, 0, "no duplicate price after the resume");
}

#[sqlx::test(migrations = "./migrations")]
async fn i5_hostile_archives_are_refused_without_escaping_the_job_folder(migrator_pool: PgPool) {
    use zip::unstable::write::FileOptionsExt;
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);

    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    zip.start_file("../../evil.jpg", opts).unwrap();
    zip.write_all(&jpeg()).unwrap();
    zip.add_symlink("k/p/link.jpg", "/etc/passwd", opts)
        .unwrap();
    zip.start_file(
        "k/p/secret.jpg",
        opts.with_deprecated_encryption(b"kopang").unwrap(),
    )
    .unwrap();
    zip.write_all(&jpeg()).unwrap();
    zip.start_file(
        "k/p/bomb.jpg",
        opts.compression_method(zip::CompressionMethod::Deflated)
            .large_file(true),
    )
    .unwrap();
    let zeros = vec![0_u8; 1024 * 1024];
    for _ in 0..1024 {
        zip.write_all(&zeros).unwrap();
    }
    zip.start_file("k/p/script.jpg", opts).unwrap();
    zip.write_all(b"#!/bin/sh\necho owned > /tmp/owned\n")
        .unwrap();
    zip.start_file("k/p/fine.jpg", opts).unwrap();
    zip.write_all(&jpeg()).unwrap();
    let zip = zip.finish().unwrap().into_inner();

    let rows = vec![
        simple("KP-EVIL", &[("base_image", "/../../evil.jpg")]), // line 2
        simple("KP-LINK", &[("base_image", "/k/p/link.jpg")]),   // line 3
        simple("KP-SECRET", &[("base_image", "/k/p/secret.jpg")]), // line 4
        simple("KP-BOMB", &[("base_image", "/k/p/bomb.jpg")]),   // line 5
        simple("KP-SCRIPT", &[("base_image", "/k/p/script.jpg")]), // line 6
        simple(
            "=HYPERLINK(\"https://example.invalid\")",
            &[("visibility", "@SUM(1)")],
        ), // line 7
        simple("KP-FINE", &[("base_image", "/k/p/fine.jpg")]),   // line 8
    ];
    let up = h.upload(&csv_of(&rows), Some(&zip)).await;
    assert_eq!(
        up.status,
        ImportStatus::AwaitingMapping,
        "{}",
        dump(&h.report(up.id).await)
    );
    let checked = h.check(up.id, &mappings(&shop), &options()).await;
    let done = h.apply(checked.id).await;
    let report = h.report(done.id).await;
    let line_of = |sku: &str| {
        report
            .iter()
            .filter(|e| e.sku.as_deref() == Some(sku) && e.code.as_str().starts_with("image"))
            .map(|e| (e.code.as_str(), e.line))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        line_of("KP-EVIL"),
        vec![("image_not_found", Some(2))],
        "{}",
        dump(&report)
    );
    assert_eq!(line_of("KP-LINK"), vec![("image_entry_unsafe", Some(3))]);
    assert_eq!(line_of("KP-SECRET"), vec![("image_entry_unsafe", Some(4))]);
    assert_eq!(line_of("KP-BOMB"), vec![("image_entry_unsafe", Some(5))]);
    assert_eq!(line_of("KP-SCRIPT"), vec![("image_invalid", Some(6))]);
    assert_eq!(
        done.counts.images_added, 1,
        "only the real image is imported"
    );

    // Nothing was written outside the import's own folder.
    assert!(!h.root.join("evil.jpg").exists());
    assert!(!h.root.join("imports").join("evil.jpg").exists());
    let stray: Vec<_> = walk(&h.root)
        .into_iter()
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n == "evil.jpg" || n == "bomb.jpg")
        })
        .collect();
    assert!(stray.is_empty(), "{stray:?}");

    // Formula-like cells are escaped in the downloadable report.
    let download = service::report_csv_file(&h.pool, &h.runtime.files, done.id)
        .await
        .unwrap();
    let text = std::fs::read_to_string(&download.path).unwrap();
    assert!(text.contains("'=HYPERLINK("), "{text}");
    assert!(!text.contains(";=HYPERLINK("));
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .from_reader(text.trim_start_matches('\u{feff}').as_bytes());
    for record in reader.records() {
        for cell in record.unwrap().iter() {
            assert!(
                !cell.starts_with(['=', '+', '-', '@', '\t', '\r']),
                "unescaped formula cell {cell:?}"
            );
        }
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Database invariants and engine guarantees
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn database_enforces_one_open_import_and_legal_transitions(migrator_pool: PgPool) {
    let _shop = setup_shop(&migrator_pool).await;
    let app = connect_as_gelyan_app(&migrator_pool).await;
    let h = Harness::new(app.clone());
    let first = h.upload(&csv_of(&[simple("KP-A", &[])]), None).await;
    assert_eq!(first.status, ImportStatus::AwaitingMapping);

    // A second open import is refused by the partial unique index, also through the service.
    let failure = service::register_import(&app, Uuid::now_v7(), None, 10, None)
        .await
        .unwrap_err();
    // Refused before the COMMIT: the upload route may delete the files (P14D-064).
    assert!(failure.certainly_unregistered);
    let err = failure.error;
    assert!(
        matches!(&err, gelyan_types::GelyanError::Conflict { code, .. } if code == "import_already_running"),
        "{err:?}"
    );
    assert!(service::ensure_no_open_import(&app).await.is_err());

    // Illegal transitions and identity changes are refused by the trigger, even as the app.
    for sql in [
        "UPDATE catalog_imports SET status = 'completed', finished_at = now() WHERE id = $1",
        "UPDATE catalog_imports SET status = 'importing' WHERE id = $1",
        "UPDATE catalog_imports SET csv_storage_key = '00000000-0000-0000-0000-000000000000/x.csv' WHERE id = $1",
    ] {
        let res = sqlx::query(sql).bind(first.id).execute(&app).await;
        assert!(res.is_err(), "{sql} must be refused");
    }
    // Review R13: a key must name a fixed file in the import's own folder.
    for key in [
        format!("{}/report.csv", uuid::Uuid::now_v7()),
        format!("{}/../report.csv", first.id),
        format!("{}/report.jsonl", first.id),
    ] {
        let res = sqlx::query("UPDATE catalog_imports SET report_storage_key = $2 WHERE id = $1")
            .bind(first.id)
            .bind(&key)
            .execute(&migrator_pool)
            .await;
        assert!(res.is_err(), "{key} must be refused");
    }
    // A failed import without checkpoint cannot be resumed.
    let resumed = service::resume_import(&app, first.id).await.unwrap_err();
    assert!(
        matches!(&resumed, gelyan_types::GelyanError::Conflict { code, .. } if code == "import_state_conflict")
    );
    // The application role cannot delete imports.
    assert!(
        sqlx::query("DELETE FROM catalog_imports")
            .execute(&app)
            .await
            .is_err()
    );

    // Apply is refused before the check.
    let early = service::apply_import(&app, first.id).await.unwrap_err();
    assert!(
        matches!(&early, gelyan_types::GelyanError::Conflict { code, .. } if code == "import_state_conflict")
    );

    // Cancel frees the slot; a finished import cannot be cancelled again.
    let canceled = service::cancel_import(&app, first.id).await.unwrap();
    assert_eq!(canceled.status, ImportStatus::Canceled);
    assert!(canceled.finished_at.is_some());
    assert!(service::cancel_import(&app, first.id).await.is_err());
    service::ensure_no_open_import(&app).await.unwrap();
}

#[sqlx::test(migrations = "./migrations")]
async fn jobs_run_on_the_dedicated_queue_and_mappings_are_remembered(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let csv = fixture("catalog_product_kopang.csv");
    let up = h.upload(&csv, None).await;
    let queues: Vec<(String, String)> = sqlx::query!(
        "SELECT queue, job_type FROM async_jobs WHERE job_type LIKE 'catalog_import.%'"
    )
    .fetch_all(&migrator_pool)
    .await
    .unwrap()
    .into_iter()
    .map(|r| (r.queue, r.job_type))
    .collect();
    assert_eq!(
        queues,
        vec![(
            "catalog_import".to_owned(),
            "catalog_import.analyse_check".to_owned()
        )]
    );

    // A value without mapping is a 422 that names it.
    let mut partial = mappings(&shop);
    partial.tax_class.remove("Aucun");
    let err = service::update_mappings(&h.pool, up.id, &partial, &options())
        .await
        .unwrap_err();
    match err {
        gelyan_types::GelyanError::Validation { code, fields, .. } => {
            assert_eq!(code, "mapping_missing");
            assert_eq!(fields["mappings.tax_class"], vec!["Aucun".to_owned()]);
        }
        other => panic!("{other:?}"),
    }
    let checked = h.check(up.id, &mappings(&shop), &options()).await;
    assert_eq!(checked.status, ImportStatus::Checked);
    service::apply_import(&h.pool, checked.id).await.unwrap();
    let apply_jobs: Vec<String> =
        sqlx::query_scalar!("SELECT queue FROM async_jobs WHERE job_type = 'catalog_import.apply'")
            .fetch_all(&migrator_pool)
            .await
            .unwrap();
    assert_eq!(apply_jobs, vec!["catalog_import".to_owned()]);
    h.drain(checked.id).await;

    // The next import starts with the remembered mappings.
    let next = h.upload(&csv, None).await;
    assert_eq!(next.mappings, mappings(&shop));
    // Prices are prefilled from the channel's display mode (TTC for the seed channel).
    assert!(next.options.prices_include_tax);
}

#[sqlx::test(migrations = "./migrations")]
async fn lease_lets_only_one_worker_apply_and_cancel_stops_between_batches(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await)
        .with_runtime(|rt| rt.slice = std::time::Duration::ZERO);
    let rows: Vec<Vec<String>> = (0..250)
        .map(|i| simple(&format!("KP-L-{i:03}"), &[]))
        .collect();
    let up = h.upload(&csv_of(&rows), None).await;
    let checked = h.check(up.id, &mappings(&shop), &options()).await;
    service::apply_import(&h.pool, checked.id).await.unwrap();

    // A lease held by another worker: this run does nothing.
    sqlx::query!(
        "UPDATE catalog_imports SET lease_owner = gen_random_uuid(), lease_expires_at = now() + interval '10 minutes' WHERE id = $1",
        checked.id
    )
    .execute(&migrator_pool)
    .await
    .unwrap();
    h.runtime.run_apply(checked.id).await.unwrap();
    let products: i64 = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM products"#)
        .fetch_one(&migrator_pool)
        .await
        .unwrap();
    assert_eq!(products, 0);

    // An expired lease is taken over. With a zero time slice, one batch runs per job.
    sqlx::query!(
        "UPDATE catalog_imports SET lease_expires_at = now() - interval '1 second' WHERE id = $1",
        checked.id
    )
    .execute(&migrator_pool)
    .await
    .unwrap();
    h.runtime.run_apply(checked.id).await.unwrap();
    let after_one: i64 = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM products"#)
        .fetch_one(&migrator_pool)
        .await
        .unwrap();
    assert_eq!(after_one, 100);
    let next_jobs: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM async_jobs WHERE job_type = 'catalog_import.apply' AND status = 'pending'"#
    )
    .fetch_one(&migrator_pool)
    .await
    .unwrap();
    assert!(next_jobs >= 1, "the slice re-enqueued itself");

    // Cancel between two batches: the next slice writes nothing more.
    service::cancel_import(&h.pool, checked.id).await.unwrap();
    h.runtime.run_apply(checked.id).await.unwrap();
    let after_cancel: i64 = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM products"#)
        .fetch_one(&migrator_pool)
        .await
        .unwrap();
    assert_eq!(after_cancel, 100);
}

#[sqlx::test(migrations = "./migrations")]
async fn stop_on_error_stops_before_the_batch_that_exceeds_the_limit(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let mut rows: Vec<Vec<String>> = (0..100)
        .map(|i| simple(&format!("KP-S-{i:03}"), &[]))
        .collect();
    for i in 0..3 {
        rows.push(simple(&format!("KP-BAD-{i}"), &[("visibility", "Partout")]));
    }
    let up = h.upload(&csv_of(&rows), None).await;
    let strict = ImportOptions {
        error_handling: ErrorHandling::StopOnError,
        allowed_errors: 2,
        ..options()
    };
    let checked = h.check(up.id, &mappings(&shop), &strict).await;
    assert_eq!(checked.counts.errors, 3);
    assert!(!checked.counts.can_apply, "more errors than allowed");
    assert!(service::apply_import(&h.pool, checked.id).await.is_err());

    // Allowing them lets the import run; the stop rule is re-evaluated per batch.
    let lenient = ImportOptions {
        allowed_errors: 3,
        ..strict
    };
    let checked = h.check(up.id, &mappings(&shop), &lenient).await;
    assert!(checked.counts.can_apply);
    let done = h.apply(checked.id).await;
    assert_eq!(done.status, ImportStatus::CompletedWithErrors);
    assert_eq!(done.counts.created, 100);
    assert_eq!(done.counts.failed, 3);
    assert!(!done.counts.stopped_early);

    // A catalogue change between check and apply that adds errors stops the run.
    let up = h.upload(&csv_of(&rows), None).await;
    let checked = h.check(up.id, &mappings(&shop), &lenient).await;
    sqlx::query!("UPDATE catalog_imports SET options = jsonb_set(options, '{allowed_errors}', '0') WHERE id = $1", checked.id)
        .execute(&migrator_pool)
        .await
        .unwrap();
    let stopped = h.apply(checked.id).await;
    let report = h.report(stopped.id).await;
    assert_eq!(
        stopped.status,
        ImportStatus::CompletedWithErrors,
        "{}",
        dump(&report)
    );
    assert!(stopped.counts.stopped_early);
    assert!(report.iter().any(|e| e.code.as_str() == "import_stopped"));
}

#[sqlx::test(migrations = "./migrations")]
async fn files_are_purged_after_thirty_days(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let up = h.upload(&csv_of(&[simple("KP-P", &[])]), None).await;
    let checked = h.check(up.id, &mappings(&shop), &options()).await;
    let done = h.apply(checked.id).await;
    assert!(done.has_report);
    let dir = h.runtime.files.import_dir(done.id);
    assert!(dir.exists());

    assert_eq!(
        service::purge_expired_import_files(&h.pool, &h.runtime.files)
            .await
            .unwrap(),
        0,
        "a fresh import keeps its files"
    );
    sqlx::query!("ALTER TABLE catalog_imports DISABLE TRIGGER trg_catalog_imports_transition")
        .execute(&migrator_pool)
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE catalog_imports SET finished_at = now() - interval '31 days' WHERE id = $1",
        done.id
    )
    .execute(&migrator_pool)
    .await
    .unwrap();
    sqlx::query!("ALTER TABLE catalog_imports ENABLE TRIGGER trg_catalog_imports_transition")
        .execute(&migrator_pool)
        .await
        .unwrap();
    assert_eq!(
        service::purge_expired_import_files(&h.pool, &h.runtime.files)
            .await
            .unwrap(),
        1
    );
    assert!(!dir.exists());
    let purged = service::get_import(&h.pool, done.id).await.unwrap();
    assert!(purged.files_deleted_at.is_some());

    // Review R4: an upload folder that never got a row is removed once a day old; a recent
    // one (an upload still running) and the folder of a known import are kept.
    let orphan = h.runtime.files.import_dir(uuid::Uuid::now_v7());
    let recent = h.runtime.files.import_dir(uuid::Uuid::now_v7());
    let other = h.upload(&csv_of(&[simple("KP-Q", &[])]), None).await;
    let known = h.runtime.files.import_dir(other.id);
    std::fs::create_dir_all(&orphan).unwrap();
    std::fs::create_dir_all(&recent).unwrap();
    std::fs::write(orphan.join("source.csv.part"), b"sku\n").unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600);
    for d in [&orphan, &known] {
        std::fs::File::open(d).unwrap().set_modified(old).unwrap();
    }
    assert_eq!(
        service::purge_expired_import_files(&h.pool, &h.runtime.files)
            .await
            .unwrap(),
        1
    );
    assert!(!orphan.exists());
    assert!(recent.exists());
    assert!(known.exists());
    assert!(!purged.has_report);
    assert!(
        service::report_entries(
            &h.pool,
            &h.runtime.files,
            done.id,
            ReportFilter {
                severity: None,
                offset: 0,
                limit: 10
            }
        )
        .await
        .is_err()
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn file_level_problems_fail_the_analysis_with_a_report(migrator_pool: PgPool) {
    let _shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await)
        .with_runtime(|rt| rt.limits.max_csv_rows = 3);
    let rows: Vec<Vec<String>> = (0..5).map(|i| simple(&format!("KP-R-{i}"), &[])).collect();
    let too_many = h.upload(&csv_of(&rows), None).await;
    assert_eq!(too_many.status, ImportStatus::Failed);
    assert_eq!(too_many.failure_code.as_deref(), Some("file_too_large"));

    let no_sku = h.upload(b"name,price\nPlaid,10\n", None).await;
    assert_eq!(no_sku.failure_code.as_deref(), Some("header_missing_sku"));

    let not_contiguous = h
        .upload(
            &csv_of(&[
                simple("KP-X", &[]),
                simple("KP-Y", &[]),
                simple("KP-X", &[]),
            ]),
            None,
        )
        .await;
    assert_eq!(not_contiguous.status, ImportStatus::AwaitingMapping);
    service::cancel_import(&h.pool, not_contiguous.id)
        .await
        .unwrap();

    let bad_zip = h
        .upload(
            &csv_of(&[simple("KP-Z", &[])]),
            Some(b"PK\x03\x04 not a zip"),
        )
        .await;
    assert_eq!(bad_zip.status, ImportStatus::Failed);
    assert_eq!(bad_zip.failure_code.as_deref(), Some("archive_invalid"));
}

#[sqlx::test(migrations = "./migrations")]
async fn i4_concurrent_checkout_and_import_keep_the_stock_invariant(migrator_pool: PgPool) {
    use gelyan_core::{PlaceOrderInput, add_cart_item, place_order};
    let shop = setup_shop(&migrator_pool).await;
    let app = connect_as_gelyan_app(&migrator_pool).await;
    let h = Harness::new(app.clone());
    let up = h.upload(&csv_of(&[simple("KP-STOCK", &[])]), None).await;
    let checked = h.check(up.id, &mappings(&shop), &options()).await;
    assert_eq!(h.apply(checked.id).await.status, ImportStatus::Completed);
    let product_id: Uuid = sqlx::query_scalar!("SELECT id FROM products WHERE sku = 'KP-STOCK'")
        .fetch_one(&migrator_pool)
        .await
        .unwrap();

    for round in 0..4 {
        // Stock back to 5, then a 3-unit checkout races an import that sets the stock to 2.
        sqlx::query!(
            "UPDATE inventory_items SET quantity = 5, reserved_qty = 0 WHERE product_id = $1",
            product_id
        )
        .execute(&migrator_pool)
        .await
        .unwrap();
        let cart = add_cart_item(
            &app,
            None,
            None,
            product_id,
            rust_decimal::Decimal::from(3),
            json!({}),
        )
        .await
        .unwrap();
        let up = h
            .upload(&csv_of(&[simple("KP-STOCK", &[("qty", "2.0000")])]), None)
            .await;
        let checked = h.check(up.id, &mappings(&shop), &options()).await;
        service::apply_import(&app, checked.id).await.unwrap();
        let address = gelyan_types::Address {
            first_name: "Jeanne".to_owned(),
            last_name: "Martin".to_owned(),
            company: None,
            street_line1: "4 rue des Granits".to_owned(),
            street_line2: None,
            city: "Rennes".to_owned(),
            region: None,
            postcode: "35000".to_owned(),
            country_code: "FR".to_owned(),
            phone: None,
        };
        let bank = gelyan_payment_bank_transfer::BankTransferProvider::demo();
        let input = PlaceOrderInput {
            pricing_revision: None,
            cart_token: cart.cart_token.clone().unwrap(),
            customer_email: format!("client{round}@example.fr"),
            customer_first_name: "Jeanne".to_owned(),
            customer_last_name: "Martin".to_owned(),
            billing_address: address.clone(),
            shipping_address: Some(address),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            expected_grand_total: cart.cart.grand_total,
            terms_accepted: true,
            terms_version: "2026-v1".to_owned(),
        };
        let (order, import) = tokio::join!(place_order(&app, &input, &bank), h.drain(checked.id));
        let stock = sqlx::query!(
            "SELECT quantity, reserved_qty FROM inventory_items WHERE product_id = $1",
            product_id
        )
        .fetch_one(&migrator_pool)
        .await
        .unwrap();
        assert!(
            stock.quantity >= stock.reserved_qty,
            "round {round}: {} < {}",
            stock.quantity,
            stock.reserved_qty
        );
        // Exactly one of the two wins: the order reserved 3 (the import then refuses 2), or the
        // import set 2 (the order then fails for lack of stock).
        let import_wrote = stock.quantity.to_string() == "2.0000";
        assert_eq!(
            import_wrote,
            order.is_err(),
            "round {round}: {order:?} {import:?}"
        );
        if !import_wrote {
            assert_eq!(import.counts.failed, 1);
        }
    }
}

/// The dry run must validate configurable variations against the axis options that pass 1
/// will create, exactly as the apply job sees them (regression found on the demo catalogue).
#[sqlx::test(migrations = "./migrations")]
async fn check_counts_axis_options_it_will_create(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    sqlx::query(
        "DELETE FROM attribute_options WHERE code = 'gris-granit' \
         AND attribute_id = (SELECT id FROM attribute_definitions WHERE code = 'color')",
    )
    .execute(&migrator_pool)
    .await
    .unwrap();
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let analysed = h
        .upload(
            &fixture("catalog_product_kopang.csv"),
            Some(&fixture("images_kopang.zip")),
        )
        .await;
    let checked = h.check(analysed.id, &mappings(&shop), &options()).await;
    let report = h.report(checked.id).await;
    assert_eq!(checked.counts.errors, 0, "{}", dump(&report));
    assert_eq!(checked.counts.variants_linked, 8, "{}", dump(&report));
    assert!(checked.counts.options_created >= 1);
    let done = h.apply(checked.id).await;
    assert_eq!(done.counts.errors, 0);
    assert_eq!(done.counts.variants_linked, 8);
}

// ---------------------------------------------------------------------------------------------
// Second review (P14D-xxx): status, scopes, channels, categories and parents.
// ---------------------------------------------------------------------------------------------

/// Upload, check and (when the check allows it) apply one file.
async fn run_file(
    h: &Harness,
    shop: &Shop,
    csv: &[u8],
    o: &ImportOptions,
) -> (CatalogImportView, CatalogImportView, Vec<ReportEntry>) {
    let analysed = h.upload(csv, None).await;
    let checked = h.check(analysed.id, &mappings(shop), o).await;
    let done = if checked.counts.can_apply {
        h.apply(checked.id).await
    } else {
        service::cancel_import(&h.pool, checked.id).await.unwrap();
        checked.clone()
    };
    let report = h.report(done.id).await;
    (checked, done, report)
}

async fn product_status(pool: &PgPool, sku: &str) -> String {
    sqlx::query_scalar("SELECT status FROM products WHERE sku = $1")
        .bind(sku)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn channel_enabled(pool: &PgPool, sku: &str, channel: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT pc.is_enabled FROM product_channels pc JOIN products p ON p.id = pc.product_id \
         WHERE p.sku = $1 AND pc.channel_id = $2",
    )
    .bind(sku)
    .bind(channel)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// P14D-012, P14D-008, P14D-005, P14D-040, P14D-006.
#[sqlx::test(migrations = "./migrations")]
async fn review_existing_products_change_only_what_the_file_says(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let o = options();

    // A complete draft: imported without weight, the weight is then set in the Admin.
    let (_, done, report) =
        run_file(&h, &shop, &csv_of(&[simple("KP-A", &[("weight", "")])]), &o).await;
    assert_eq!(done.counts.created, 1, "{}", dump(&report));
    assert_eq!(product_status(&migrator_pool, "KP-A").await, "draft");
    sqlx::query("UPDATE products SET weight_grams = 500 WHERE sku = 'KP-A'")
        .execute(&migrator_pool)
        .await
        .unwrap();

    // P14D-012: a file with the SKU alone does not publish it.
    let (checked, done, report) = run_file(&h, &shop, b"sku\nKP-A\n", &o).await;
    assert_eq!(checked.counts.unchanged, 1, "{}", dump(&report));
    assert_eq!(done.counts.unchanged, 1, "{}", dump(&report));
    assert_eq!(product_status(&migrator_pool, "KP-A").await, "draft");
    // An explicit product_online=1 does.
    let (_, _, report) = run_file(&h, &shop, b"sku,product_online\nKP-A,1\n", &o).await;
    assert_eq!(
        product_status(&migrator_pool, "KP-A").await,
        "active",
        "{}",
        dump(&report)
    );

    // P14D-008: weight 0 on an active product is refused by the check, on its column.
    let (checked, _, report) = run_file(&h, &shop, b"sku,weight\nKP-A,0\n", &o).await;
    assert_eq!(checked.counts.errors, 1, "{}", dump(&report));
    let e = report
        .iter()
        .find(|e| e.code.as_str() == "value_invalid")
        .unwrap();
    assert_eq!(e.column.as_deref(), Some("weight"));
    assert_eq!(product_status(&migrator_pool, "KP-A").await, "active");

    // P14D-040: an unknown category, creation disabled, keeps the current links.
    let before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM product_categories pc JOIN products p ON p.id = pc.product_id WHERE p.sku = 'KP-A'",
    )
    .fetch_one(&migrator_pool)
    .await
    .unwrap();
    assert_eq!(before, 1);
    let no_create = ImportOptions {
        create_categories: false,
        ..options()
    };
    let (_, _, report) = run_file(
        &h,
        &shop,
        "sku,categories\nKP-A,Catalogue par défaut/Inconnue\n".as_bytes(),
        &no_create,
    )
    .await;
    assert!(
        report
            .iter()
            .any(|e| e.code.as_str() == "category_not_found"),
        "{}",
        dump(&report)
    );
    let after: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM product_categories pc JOIN products p ON p.id = pc.product_id WHERE p.sku = 'KP-A'",
    )
    .fetch_one(&migrator_pool)
    .await
    .unwrap();
    assert_eq!(after, 1, "{}", dump(&report));

    // P14D-005: clearing the websites takes the product off its channel.
    assert!(channel_enabled(&migrator_pool, "KP-A", shop.channel_id).await);
    let (checked, done, report) = run_file(
        &h,
        &shop,
        b"sku,product_websites\nKP-A,__EMPTY__VALUE__\n",
        &o,
    )
    .await;
    assert_eq!(checked.counts.updated, 1, "{}", dump(&report));
    assert_eq!(done.counts.updated, 1, "{}", dump(&report));
    assert!(!channel_enabled(&migrator_pool, "KP-A", shop.channel_id).await);

    // P14D-006: two global rows for one SKU are a row error, nothing is written.
    let rows = [
        simple("KP-B", &[("price", "10")]),
        simple("KP-B", &[("price", "15")]),
    ];
    let (checked, _, report) = run_file(&h, &shop, &csv_of(&rows), &o).await;
    assert_eq!(checked.counts.created, 0, "{}", dump(&report));
    assert_eq!(
        report_line(&report, "scope_duplicate"),
        Some(3),
        "{}",
        dump(&report)
    );
}

/// P14D-061: a channel's status follows its mapped store views only.
#[sqlx::test(migrations = "./migrations")]
async fn review_unmapped_store_does_not_reenable_a_channel(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    sqlx::query(
        "INSERT INTO stores (channel_id, code, name, locale, base_url) \
         VALUES ($1, 'b2', 'Boutique B', 'fr-FR', 'https://b.example.test')",
    )
    .bind(shop.channel_id)
    .execute(&migrator_pool)
    .await
    .unwrap();
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let mut rows = vec![simple("KP-S", &[])];
    let mut fr = vec![String::new(); HEADER.len()];
    fr[0] = "KP-S".to_owned();
    fr[1] = "fr".to_owned();
    fr[HEADER.iter().position(|c| *c == "product_online").unwrap()] = "2".to_owned();
    rows.push(fr);
    let (_, done, report) = run_file(&h, &shop, &csv_of(&rows), &options()).await;
    assert_eq!(done.counts.created, 1, "{}", dump(&report));
    assert!(
        !channel_enabled(&migrator_pool, "KP-S", shop.channel_id).await,
        "{}",
        dump(&report)
    );
}

/// P14D-001: a configurable parent rejected in pass 1 is neither linked nor published.
#[sqlx::test(migrations = "./migrations")]
async fn review_rejected_parent_is_not_linked_nor_published(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let parent = |vis: &str, vars: &str| {
        simple(
            "KP-PAR",
            &[
                ("attribute_set_code", "Vêtements"),
                ("product_type", "configurable"),
                ("visibility", vis),
                ("configurable_variations", vars),
            ],
        )
    };
    let (_, done, report) = run_file(
        &h,
        &shop,
        &csv_of(&[parent(
            "Catalogue, Recherche",
            "sku=KP-ABSENT,color=Noir,size=S",
        )]),
        &options(),
    )
    .await;
    assert_eq!(done.counts.created, 1, "{}", dump(&report));
    assert_eq!(product_status(&migrator_pool, "KP-PAR").await, "draft");

    let child = simple(
        "KP-CH",
        &[
            ("attribute_set_code", "Vêtements"),
            ("visibility", "Non visible individuellement"),
            ("additional_attributes", "color=Noir,size=S"),
        ],
    );
    let rows = [child, parent("Bidule", "sku=KP-CH,color=Noir,size=S")];
    let (checked, done, report) = run_file(&h, &shop, &csv_of(&rows), &options()).await;
    assert_eq!(checked.counts.variants_linked, 0, "{}", dump(&report));
    assert_eq!(done.counts.variants_linked, 0, "{}", dump(&report));
    assert_eq!(product_status(&migrator_pool, "KP-PAR").await, "draft");
    let parent_id: Option<Uuid> =
        sqlx::query_scalar("SELECT parent_id FROM products WHERE sku = 'KP-CH'")
            .fetch_one(&migrator_pool)
            .await
            .unwrap();
    assert_eq!(parent_id, None);
}

/// P14D-012 (pass 2): attaching variants never publishes a draft configurable the file does
/// not ask to publish, in the check and the import alike.
#[sqlx::test(migrations = "./migrations")]
async fn review_linking_variants_keeps_a_draft_parent_a_draft(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let parent = |online: &str, vars: &str| {
        simple(
            "KP-PAR",
            &[
                ("attribute_set_code", "Vêtements"),
                ("product_type", "configurable"),
                ("product_online", online),
                ("configurable_variations", vars),
            ],
        )
    };
    // A draft parent enabled on its channel: its only variant is missing.
    let (_, done, report) = run_file(
        &h,
        &shop,
        &csv_of(&[parent("1", "sku=KP-ABSENT,color=Noir,size=S")]),
        &options(),
    )
    .await;
    assert_eq!(done.counts.created, 1, "{}", dump(&report));
    assert_eq!(product_status(&migrator_pool, "KP-PAR").await, "draft");
    assert!(channel_enabled(&migrator_pool, "KP-PAR", shop.channel_id).await);

    // The variant comes, the parent row says nothing about its status: linked, still a draft.
    let child = simple(
        "KP-CH",
        &[
            ("attribute_set_code", "Vêtements"),
            ("visibility", "Non visible individuellement"),
            ("additional_attributes", "color=Noir,size=S"),
        ],
    );
    let rows = [child.clone(), parent("", "sku=KP-CH,color=Noir,size=S")];
    let (checked, done, report) = run_file(&h, &shop, &csv_of(&rows), &options()).await;
    assert_eq!(checked.counts.variants_linked, 1, "{}", dump(&report));
    assert_eq!(done.counts.variants_linked, 1, "{}", dump(&report));
    assert_eq!(
        product_status(&migrator_pool, "KP-PAR").await,
        "draft",
        "{}",
        dump(&report)
    );
    let linked: Option<Uuid> =
        sqlx::query_scalar("SELECT parent_id FROM products WHERE sku = 'KP-CH'")
            .fetch_one(&migrator_pool)
            .await
            .unwrap();
    assert!(linked.is_some());

    // A file that enables it publishes it: the check counts the change, the import makes it.
    let rows = [child, parent("1", "sku=KP-CH,color=Noir,size=S")];
    let (checked, _, report) = run_file(&h, &shop, &csv_of(&rows), &options()).await;
    assert_eq!(checked.counts.errors, 0, "{}", dump(&report));
    assert_eq!(
        product_status(&migrator_pool, "KP-PAR").await,
        "active",
        "{}",
        dump(&report)
    );
}

/// (price, start, end) of every promotion of a SKU, oldest start first.
async fn promotions_of(
    pool: &PgPool,
    sku: &str,
) -> Vec<(
    rust_decimal::Decimal,
    time::OffsetDateTime,
    Option<time::OffsetDateTime>,
)> {
    sqlx::query_as(
        "SELECT pp.promotional_price, lower(pp.valid_period), upper(pp.valid_period) \
         FROM product_promotions pp JOIN products p ON p.id = pp.product_id \
         WHERE p.sku = $1 ORDER BY lower(pp.valid_period)",
    )
    .bind(sku)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// P14D-003, P14D-004, P14D-011, P14D-026, P14D-013, P14D-024.
#[sqlx::test(migrations = "./migrations")]
async fn review_promotions_tax_basis_and_stock_precision(migrator_pool: PgPool) {
    use rust_decimal::Decimal;
    use time::macros::datetime;
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let o = options();
    let rows = [simple("KP-P", &[]), simple("KP-Q", &[])];
    let (_, done, report) = run_file(&h, &shop, &csv_of(&rows), &o).await;
    assert_eq!(done.counts.created, 2, "{}", dump(&report));
    assert_eq!(product_status(&migrator_pool, "KP-P").await, "active");

    // P14D-003: moving a future start is a change; the same file again is unchanged.
    let file = |from: &str| format!("sku,special_price,special_price_from_date\nKP-P,8,{from}\n");
    run_file(&h, &shop, file("01/01/2035").as_bytes(), &o).await;
    let (checked, _, report) = run_file(&h, &shop, file("01/02/2035").as_bytes(), &o).await;
    assert_eq!(checked.counts.updated, 1, "{}", dump(&report));
    let promos = promotions_of(&migrator_pool, "KP-P").await;
    assert_eq!(promos.len(), 1, "{promos:?}");
    assert_eq!(promos[0].1, datetime!(2035-01-31 23:00 UTC));
    let (checked, _, report) = run_file(&h, &shop, file("01/02/2035").as_bytes(), &o).await;
    assert_eq!(checked.counts.unchanged, 1, "{}", dump(&report));

    // P14D-004: a future offer caps the running one where it starts, no gap at full price.
    run_file(&h, &shop, b"sku,special_price\nKP-Q,8\n", &o).await;
    let (_, done, report) = run_file(
        &h,
        &shop,
        b"sku,special_price,special_price_from_date\nKP-Q,7,01/02/2035\n",
        &o,
    )
    .await;
    assert_eq!(done.counts.updated, 1, "{}", dump(&report));
    let promos = promotions_of(&migrator_pool, "KP-Q").await;
    assert_eq!(promos.len(), 2, "{promos:?}");
    assert_eq!(promos[0].0, Decimal::from(8));
    assert_eq!(promos[0].2, Some(datetime!(2035-01-31 23:00 UTC)));
    assert_eq!(promos[1].0, Decimal::from(7));
    assert_eq!(promos[1].1, datetime!(2035-01-31 23:00 UTC));

    // P14D-011: the largest end date is a row error, not a panic.
    let (checked, _, report) = run_file(
        &h,
        &shop,
        b"sku,special_price,special_price_to_date\nKP-P,5,31/12/9999\n",
        &o,
    )
    .await;
    assert_eq!(checked.counts.errors, 1, "{}", dump(&report));
    assert_eq!(
        report_line(&report, "date_invalid"),
        Some(2),
        "{}",
        dump(&report)
    );

    // P14D-026: a special price is compared on the kept price's tax basis (100 HT = 120 TTC).
    let ht = ImportOptions {
        prices_include_tax: false,
        ..options()
    };
    run_file(
        &h,
        &shop,
        &csv_of(&[simple("KP-R", &[("price", "100")])]),
        &ht,
    )
    .await;
    let (_, done, report) = run_file(&h, &shop, b"sku,special_price\nKP-R,110\n", &o).await;
    assert!(
        report
            .iter()
            .all(|e| e.code.as_str() != "special_price_not_lower"),
        "{}",
        dump(&report)
    );
    assert_eq!(done.counts.updated, 1, "{}", dump(&report));
    assert_eq!(promotions_of(&migrator_pool, "KP-R").await.len(), 1);

    // P14D-013: a virtual product without stock settings is not stock-managed.
    let virt = simple(
        "KP-VIRT",
        &[
            ("product_type", "virtual"),
            ("weight", ""),
            ("qty", ""),
            ("is_in_stock", ""),
            ("manage_stock", ""),
            ("use_config_manage_stock", ""),
        ],
    );
    run_file(&h, &shop, &csv_of(&[virt]), &o).await;
    let managed: bool = sqlx::query_scalar(
        "SELECT i.manage_stock FROM inventory_items i JOIN products p ON p.id = i.product_id \
         WHERE p.sku = 'KP-VIRT'",
    )
    .fetch_one(&migrator_pool)
    .await
    .unwrap();
    assert!(!managed);

    // P14D-024: five decimals are refused; four decimals re-import unchanged.
    let (checked, _, report) = run_file(&h, &shop, b"sku,qty\nKP-P,2.55555\n", &o).await;
    assert_eq!(checked.counts.errors, 1, "{}", dump(&report));
    assert_eq!(report_line(&report, "value_invalid"), Some(2));
    run_file(&h, &shop, b"sku,qty\nKP-P,2.5555\n", &o).await;
    let (checked, _, report) = run_file(&h, &shop, b"sku,qty\nKP-P,2.5555\n", &o).await;
    assert_eq!(checked.counts.unchanged, 1, "{}", dump(&report));
}

/// P14D-007, P14D-031, P14D-063, P14D-025: the check refuses what the import cannot write.
#[sqlx::test(migrations = "./migrations")]
async fn review_check_refuses_plans_the_import_cannot_apply(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let o = options();
    let child = |sku: &str, color: &str| {
        simple(
            sku,
            &[
                ("attribute_set_code", "Vêtements"),
                ("visibility", "Non visible individuellement"),
                ("additional_attributes", color),
            ],
        )
    };
    let parent = |sku: &str, vars: &str| {
        simple(
            sku,
            &[
                ("attribute_set_code", "Vêtements"),
                ("product_type", "configurable"),
                ("configurable_variations", vars),
            ],
        )
    };

    // P14D-007: two parents claim one child; the check predicts the single link made.
    let rows = [
        child("KP-N", "color=Noir,size=S"),
        parent("KP-P1", "sku=KP-N,color=Noir,size=S"),
        parent("KP-P2", "sku=KP-N,color=Noir,size=S"),
    ];
    let (checked, done, report) = run_file(&h, &shop, &csv_of(&rows), &o).await;
    assert_eq!(checked.counts.variants_linked, 1, "{}", dump(&report));
    assert_eq!(done.counts.variants_linked, 1, "{}", dump(&report));
    assert_eq!(
        report_line(&report, "variant_attached_elsewhere"),
        Some(4),
        "{}",
        dump(&report)
    );

    // P14D-031: a parent update with only its variations still links the new child.
    run_file(
        &h,
        &shop,
        &csv_of(&[child("KP-G", "color=Gris granit,size=S")]),
        &o,
    )
    .await;
    let (checked, done, report) = run_file(
        &h,
        &shop,
        b"sku,configurable_variations\nKP-P1,\"sku=KP-N,color=Noir,size=S|sku=KP-G,color=Gris granit,size=S\"\n",
        &o,
    )
    .await;
    assert_eq!(checked.counts.variants_linked, 1, "{}", dump(&report));
    assert_eq!(done.counts.variants_linked, 1, "{}", dump(&report));

    // P14D-063: a SKU the product service refuses is a check error on the sku column.
    let (checked, _, report) = run_file(
        &h,
        &shop,
        &csv_of(&[simple("AB/C", &[("url_key", "ab-c")])]),
        &o,
    )
    .await;
    assert_eq!(checked.counts.created, 0, "{}", dump(&report));
    let e = report
        .iter()
        .find(|e| e.code.as_str() == "value_invalid")
        .unwrap();
    assert_eq!(e.column.as_deref(), Some("sku"));

    // P14D-025: an unclosed quote fails the analysis at the line where it opens.
    let analysed = h
        .upload(b"sku,name,price\nDUP,\"Test,14\nOTHER,Next,17\n", None)
        .await;
    assert_eq!(analysed.status, ImportStatus::Failed);
    let report = h.report(analysed.id).await;
    assert_eq!(
        report_line(&report, "quote_unclosed"),
        Some(2),
        "{}",
        dump(&report)
    );
}

/// P14D-002: a write failure that crosses the error limit stops the run before its batch
/// commits, and the batch's diagnostics are kept.
#[sqlx::test(migrations = "./migrations")]
async fn review_write_failures_count_against_the_limit_before_commit(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let strict = ImportOptions {
        error_handling: ErrorHandling::StopOnError,
        allowed_errors: 0,
        ..options()
    };
    let rows = [simple("KP-OK", &[]), simple("KP-BAD", &[])];
    let up = h.upload(&csv_of(&rows), None).await;
    let checked = h.check(up.id, &mappings(&shop), &strict).await;
    assert!(checked.counts.can_apply);
    // A failure only the write can meet, injected after the check.
    sqlx::query(
        "CREATE FUNCTION test_refuse_bad() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN IF NEW.sku = 'KP-BAD' THEN RAISE EXCEPTION 'refused'; END IF; RETURN NEW; END $$",
    )
    .execute(&migrator_pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER test_refuse_bad BEFORE INSERT ON products \
         FOR EACH ROW EXECUTE FUNCTION test_refuse_bad()",
    )
    .execute(&migrator_pool)
    .await
    .unwrap();
    let done = h.apply(checked.id).await;
    let report = h.report(done.id).await;
    assert!(done.counts.stopped_early, "{}", dump(&report));
    assert_eq!(done.counts.created, 0, "{}", dump(&report));
    let products: i64 = sqlx::query_scalar("SELECT count(*) FROM products")
        .fetch_one(&migrator_pool)
        .await
        .unwrap();
    assert_eq!(products, 0, "the batch that crossed the limit is not kept");
    assert!(
        report.iter().any(|e| e.code.as_str() == "write_failed"),
        "{}",
        dump(&report)
    );
    assert!(
        report.iter().any(|e| e.code.as_str() == "import_stopped"),
        "{}",
        dump(&report)
    );
}

/// P14D-014, P14D-043, P14D-017: job and state robustness.
#[sqlx::test(migrations = "./migrations")]
async fn review_held_lease_reschedules_and_bad_state_stops(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let up = h.upload(&csv_of(&[simple("KP-J", &[])]), None).await;
    let checked = h.check(up.id, &mappings(&shop), &options()).await;
    service::apply_import(&h.pool, checked.id).await.unwrap();
    sqlx::query("DELETE FROM async_jobs WHERE job_type = 'catalog_import.apply'")
        .execute(&migrator_pool)
        .await
        .unwrap();

    // P14D-014: a held lease schedules one retry at its expiry, never more than one.
    sqlx::query(
        "UPDATE catalog_imports SET lease_owner = gen_random_uuid(), \
         lease_expires_at = now() + interval '10 minutes' WHERE id = $1",
    )
    .bind(checked.id)
    .execute(&migrator_pool)
    .await
    .unwrap();
    h.runtime.run_apply(checked.id).await.unwrap();
    h.runtime.run_apply(checked.id).await.unwrap();
    let pending: Vec<bool> = sqlx::query_scalar(
        "SELECT j.run_at > ci.lease_expires_at FROM async_jobs j, catalog_imports ci \
         WHERE ci.id = $1 AND j.job_type = 'catalog_import.apply' AND j.status = 'pending'",
    )
    .bind(checked.id)
    .fetch_all(&migrator_pool)
    .await
    .unwrap();
    assert_eq!(pending, vec![true]);

    // P14D-043: an unreadable checkpoint stops the job before it writes anything.
    sqlx::query(
        "UPDATE catalog_imports SET lease_owner = NULL, lease_expires_at = NULL, \
         checkpoint = '{\"pass\": \"two\"}' WHERE id = $1",
    )
    .bind(checked.id)
    .execute(&migrator_pool)
    .await
    .unwrap();
    assert!(h.runtime.run_apply(checked.id).await.is_err());
    let products: i64 = sqlx::query_scalar("SELECT count(*) FROM products")
        .fetch_one(&migrator_pool)
        .await
        .unwrap();
    assert_eq!(products, 0);

    // P14D-017: once purged, a failed import with a checkpoint cannot be resumed.
    sqlx::query("ALTER TABLE catalog_imports DISABLE TRIGGER trg_catalog_imports_transition")
        .execute(&migrator_pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE catalog_imports SET status = 'failed', failure_code = 'import_interrupted', \
         checkpoint = '{\"pass\": 1, \"next_group\": 0, \"report_offset\": 0, \"batches_committed\": 0}', \
         finished_at = now() - interval '31 days' WHERE id = $1",
    )
    .bind(checked.id)
    .execute(&migrator_pool)
    .await
    .unwrap();
    sqlx::query("ALTER TABLE catalog_imports ENABLE TRIGGER trg_catalog_imports_transition")
        .execute(&migrator_pool)
        .await
        .unwrap();
    assert_eq!(
        service::purge_expired_import_files(&h.pool, &h.runtime.files)
            .await
            .unwrap(),
        1
    );
    assert!(service::resume_import(&h.pool, checked.id).await.is_err());
    assert!(!h.runtime.files.import_dir(checked.id).exists());
}

/// A file with the gallery-label column on top of [`HEADER`].
fn csv_with_labels(rows: &[(Vec<String>, &str)]) -> Vec<u8> {
    let mut w = csv::WriterBuilder::new()
        .flexible(true)
        .terminator(csv::Terminator::Any(b'\n'))
        .from_writer(Vec::new());
    let mut header: Vec<&str> = HEADER.to_vec();
    header.push("additional_image_labels");
    w.write_record(&header).unwrap();
    for (r, label) in rows {
        let mut r = r.clone();
        r.push((*label).to_owned());
        w.write_record(&r).unwrap();
    }
    w.into_inner().unwrap()
}

/// A store-view row that only carries `sku` and `store_view_code`.
fn store_row(sku: &str, store: &str) -> Vec<String> {
    HEADER
        .iter()
        .map(|h| match *h {
            "sku" => sku.to_owned(),
            "store_view_code" => store.to_owned(),
            _ => String::new(),
        })
        .collect()
}

/// P14D-022, P14D-023, P14D-035, P14D-036, P14D-019.
#[sqlx::test(migrations = "./migrations")]
async fn review_images_follow_the_file(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let zip = fixture("images_kopang.zip");

    // 023: the store-view row labels the gallery picture in its own language.
    let first = csv_with_labels(&[
        (
            simple(
                "KP-IMG",
                &[
                    ("base_image", "/k/p/kp-bougie.jpg"),
                    ("additional_images", "/k/p/kp-cabas.jpg"),
                ],
            ),
            "Cabas global",
        ),
        (store_row("KP-IMG", "fr"), "Cabas boutique"),
    ]);
    let up = h.upload(&first, Some(&zip)).await;
    let checked = h.check(up.id, &mappings(&shop), &options()).await;
    let done = h.apply(checked.id).await;
    let report = h.report(done.id).await;
    assert_eq!(done.status, ImportStatus::Completed, "{}", dump(&report));
    assert_eq!(done.counts.images_added, 2, "{}", dump(&report));
    let media = |pool: PgPool| async move {
        sqlx::query_as::<_, (String, serde_json::Value)>(
            "SELECT m.role, m.alt_i18n FROM product_media m JOIN products p ON p.id = m.product_id
             WHERE p.sku = 'KP-IMG' ORDER BY m.position",
        )
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let before = media(migrator_pool.clone()).await;
    assert_eq!(before.len(), 2);
    assert_eq!(before[1].0, "gallery");
    assert_eq!(before[1].1["fr"], "Cabas boutique", "{before:?}");
    assert_eq!(product_status(&migrator_pool, "KP-IMG").await, "active");

    // 022 + 036: the same files with swapped roles change the roles, add nothing, and
    // reindex the published product.
    let jobs = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM async_jobs j JOIN products p ON p.id::text = j.payload->>'product_id'
             WHERE p.sku = 'KP-IMG' AND j.job_type = 'search.upsert_product'",
        )
        .fetch_one(&migrator_pool)
        .await
        .unwrap()
    };
    let jobs_before = jobs().await;
    let second = csv_with_labels(&[(
        simple(
            "KP-IMG",
            &[
                ("base_image", "/k/p/kp-cabas.jpg"),
                ("additional_images", "/k/p/kp-bougie.jpg"),
            ],
        ),
        "Bougie",
    )]);
    let up = h.upload(&second, Some(&zip)).await;
    let checked = h.check(up.id, &mappings(&shop), &options()).await;
    let done = h.apply(checked.id).await;
    let report = h.report(done.id).await;
    assert_eq!(done.status, ImportStatus::Completed, "{}", dump(&report));
    assert_eq!(done.counts.images_added, 0, "{}", dump(&report));
    let after = media(migrator_pool.clone()).await;
    assert_eq!(after.len(), 2, "{after:?}");
    let roles: Vec<&str> = after.iter().map(|(r, _)| r.as_str()).collect();
    assert_eq!(roles, vec!["gallery", "main"], "{after:?}");
    assert_eq!(after[0].1["fr"], "Bougie", "{after:?}");
    assert!(jobs().await > jobs_before);

    // 035: a truncated picture is announced at the check, not discovered at the apply.
    let mut broken = jpeg();
    broken.truncate(broken.len() / 2);
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    z.start_file(
        "catalog/product/t/r/truncated.jpg",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    z.write_all(&broken).unwrap();
    let z = z.finish().unwrap().into_inner();
    let csv = csv_of(&[simple("KP-TRUNC", &[("base_image", "/t/r/truncated.jpg")])]);
    let up = h.upload(&csv, Some(&z)).await;
    let checked = h.check(up.id, &mappings(&shop), &options()).await;
    let report = h.report(checked.id).await;
    assert_eq!(checked.counts.images_added, 0, "{}", dump(&report));
    assert!(
        codes(&report).contains_key("image_invalid"),
        "{}",
        dump(&report)
    );
    let done = h.apply(checked.id).await;
    assert_eq!(done.counts.images_added, 0);
}

fn files_under(dir: &std::path::Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| {
            let p = e.path();
            if p.is_dir() { files_under(&p) } else { 1 }
        })
        .sum()
}

/// P14D-010: a batch whose COMMIT fails without proof that it was rolled back keeps its
/// staged images and queues a delayed cleanup; the resumed import then completes.
#[sqlx::test(migrations = "./migrations")]
async fn review_failed_commit_keeps_staged_images_for_the_deferred_cleanup(migrator_pool: PgPool) {
    let shop = setup_shop(&migrator_pool).await;
    let h = Harness::new(connect_as_gelyan_app(&migrator_pool).await);
    let csv = csv_of(&[simple("KP-IMG", &[("base_image", "/k/p/kp-bougie.jpg")])]);
    let up = h.upload(&csv, Some(&fixture("images_kopang.zip"))).await;
    let checked = h.check(up.id, &mappings(&shop), &options()).await;
    assert!(checked.counts.can_apply);

    // A deferred trigger makes the first batch's COMMIT fail after the checkpoint update: the
    // worker cannot tell this apart from a COMMIT lost with its connection.
    sqlx::raw_sql(
        r"
        CREATE FUNCTION test_fail_commit() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'commit lost'; END $$;
        CREATE CONSTRAINT TRIGGER test_fail_commit AFTER UPDATE ON catalog_imports
        DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
        WHEN ((NEW.checkpoint->>'batches_committed')::bigint >= 1)
        EXECUTE FUNCTION test_fail_commit();
        ",
    )
    .execute(&migrator_pool)
    .await
    .unwrap();
    service::apply_import(&h.pool, up.id).await.unwrap();
    h.runtime.run_apply(up.id).await.unwrap();
    let failed = service::get_import(&h.pool, up.id).await.unwrap();
    assert_eq!(failed.status, ImportStatus::Failed);
    assert_eq!(failed.failure_code.as_deref(), Some("import_interrupted"));

    let products: i64 = sqlx::query_scalar("SELECT count(*) FROM products WHERE sku = 'KP-IMG'")
        .fetch_one(&migrator_pool)
        .await
        .unwrap();
    assert_eq!(products, 0);
    // The staged files stay; one delayed cleanup per staged image is queued.
    let media_dir = h.root.join("media").join("products");
    let staged = files_under(&media_dir);
    assert!(staged > 0);
    let cleanups: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT payload FROM async_jobs WHERE job_type = 'media.cleanup' \
         AND run_at > now() + interval '50 minutes'",
    )
    .fetch_all(&migrator_pool)
    .await
    .unwrap();
    assert_eq!(cleanups.len(), 1, "{cleanups:?}");
    let keys = cleanups[0]["keys"].as_array().unwrap();
    assert_eq!(keys.len(), staged);
    for k in keys {
        assert!(h.root.join("media").join(k.as_str().unwrap()).exists());
    }

    // No batch committed: the import cannot be resumed, the same file imports anew. The
    // first run's files are left to the delayed cleanup (no row references them).
    sqlx::raw_sql(
        "DROP TRIGGER test_fail_commit ON catalog_imports; DROP FUNCTION test_fail_commit();",
    )
    .execute(&migrator_pool)
    .await
    .unwrap();
    assert!(service::resume_import(&h.pool, up.id).await.is_err());
    let again = h.upload(&csv, Some(&fixture("images_kopang.zip"))).await;
    let checked = h.check(again.id, &mappings(&shop), &options()).await;
    let done = h.apply(checked.id).await;
    let report = h.report(done.id).await;
    assert_eq!(done.status, ImportStatus::Completed, "{}", dump(&report));
    assert_eq!(done.counts.created, 1, "{}", dump(&report));
    assert_eq!(done.counts.images_added, 1, "{}", dump(&report));
    let referenced: i64 =
        sqlx::query_scalar("SELECT count(*) FROM product_media WHERE storage_key = $1")
            .bind(cleanups[0]["primary"].as_str().unwrap())
            .fetch_one(&migrator_pool)
            .await
            .unwrap();
    assert_eq!(
        referenced, 0,
        "the first run's image is an orphan for the cleanup"
    );
}
