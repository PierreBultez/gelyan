use std::io::Cursor;

use gelyan_ext::MediaStorage;
use gelyan_types::GelyanError;
use image::{ImageFormat, Rgb, RgbImage};
use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::attributes::upload_attribute_option_swatch_image;
use crate::media::upload_product_media;
use crate::seed::{SeedSummary, seed_baseline};
use crate::variants::compute_variant_combination_key;

/// Canonical demo product SKU seeded in Sprint 1 (preserved for vertical-slice compatibility).
pub const DEMO_PRODUCT_SKU: &str = "KPG-HOODIE-001";
/// Canonical demo product route path resolved via cookieless `GET /api/store/v1/resolve`.
pub const DEMO_PRODUCT_SLUG: &str = "hoodie-essentiel-kopang-noir";

/// Sprint 3 demo shoe SKU (20% VAT, active promo with > 30 days base price history, French search test).
pub const DEMO_SHOE_SKU: &str = "KPG-SHOE-002";
pub const DEMO_SHOE_SLUG: &str = "chaussure-toile-ete-ecru";

/// Sprint 3 demo lookbook SKU (5.5% reduced French VAT book).
pub const DEMO_LOOKBOOK_SKU: &str = "KPG-BOOK-003";
pub const DEMO_LOOKBOOK_SLUG: &str = "lookbook-printemps-ete-edition-imprimee";

/// Sprint 3 demo liquid detergent SKU (20% VAT, 500 ml unit pricing, Art. L221-28 hygiene exclusion,
/// isolated past promo demonstrating direct Omnibus 30-day lowest price).
pub const DEMO_SOAP_SKU: &str = "KPG-CARE-004";
pub const DEMO_SOAP_SLUG: &str = "lessive-delicate-bio-500ml";

/// Sprint P1.1 demo configurable parent SKU (Color × Size, OOS variant, Omnibus promo, distinct prices).
pub const DEMO_CONFIGURABLE_SKU: &str = "KPG-HOODIE-CFG";
pub const DEMO_CONFIGURABLE_SLUG: &str = "hoodie-essentiel-kopang";

/// Sprint P1.1 demo virtual product SKU (no shipping required, billing-only VAT destination).
pub const DEMO_VIRTUAL_SKU: &str = "KPG-WORKSHOP-005";
pub const DEMO_VIRTUAL_SLUG: &str = "atelier-entretien-laine-cuir";

/// Report returned by `gelyan-cli demo install` (P1.1 enriched catalog fixture).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DemoInstallReport {
    pub baseline: SeedSummary,
    pub demo_stage: &'static str,
    pub demo_product_id: Uuid,
    pub demo_product_sku: &'static str,
    pub demo_product_path: &'static str,
    pub attributes_created: usize,
    pub categories_created: usize,
    pub products_created: usize,
    pub variants_created: usize,
}

/// Strictly refuses any database that already contains catalog, customer, cart, or order records.
///
/// This protects immutable accounting tables and real document sequences from accidental demo installation.
pub async fn ensure_database_empty_for_demo(pool: &PgPool) -> Result<(), GelyanError> {
    let existing_rows: i64 = sqlx::query_scalar!(
        r#"
        SELECT (
            (SELECT COUNT(*) FROM products)
            + (SELECT COUNT(*) FROM orders)
            + (SELECT COUNT(*) FROM customers)
            + (SELECT COUNT(*) FROM carts)
            + (SELECT COUNT(*) FROM sequences)
        ) AS "total!"
        "#
    )
    .fetch_one(pool)
    .await
    .map_err(|err| GelyanError::Internal {
        message: format!("failed to verify empty database before demo install: {err}"),
    })?;

    if existing_rows > 0 {
        return Err(GelyanError::Conflict {
            code: "demo_requires_empty_database".to_owned(),
            message: format!(
                "refusing to run `demo install` on a non-empty database ({existing_rows} existing catalog/order/customer/cart/sequence records found)"
            ),
        });
    }

    Ok(())
}

/// Install the Kopang demo store (Gelyan reference storefront) baseline + P1.1 enriched catalog fixture
/// without writing media blobs (for SQL-only tests).
pub async fn install_demo_data(pool: &PgPool) -> Result<DemoInstallReport, GelyanError> {
    install_demo_data_with_media(pool, None).await
}

/// Install the Kopang demo store baseline + P1.1 enriched catalog fixture, optionally encoding and
/// storing procedural swatch texture & variant product images into `media_storage`.
///
/// Note: procedural media uploads run after the SQL transaction commits (each upload writes
/// immutable blobs and registers its own `product_media` / swatch row). If media encoding fails
/// mid-way, the empty-database guard refuses a second run — recreate the disposable database
/// (`npm run dev -- --fresh`) before retrying.
#[allow(clippy::too_many_lines)]
pub async fn install_demo_data_with_media(
    pool: &PgPool,
    media_storage: Option<&dyn MediaStorage>,
) -> Result<DemoInstallReport, GelyanError> {
    ensure_database_empty_for_demo(pool).await?;
    let baseline = seed_baseline(pool).await?;

    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;

    // The disposable demo has its own clearly marked seller for its accounting documents.
    sqlx::query!(
        r#"UPDATE legal_entities
           SET legal_name = 'Kopang — Démonstration', siren = '000000000',
               siret = '00000000000000', vat_number = 'FR12000000000',
               legal_form='SAS fictive', share_capital_display='10 000 €', registration='RCS Paris 000 000 000',
               public_phone='01 99 00 00 01', publication_director='Léa Exemple',
               hosting_provider='Hébergement fictif', hosting_address='2 rue de la Démonstration, 75001 Paris, France',
               hosting_phone='01 99 00 00 02', privacy_recipients='Équipe de démonstration, paiement et messagerie simulés, moteur de recherche local.',
               privacy_transfers='Aucun transfert hors Espace économique européen dans cette simulation.',
               legal_address = '{"street_line1":"1 rue de la Démonstration","city":"Paris","postcode":"75001","country_code":"FR"}'::jsonb
           WHERE id = $1 AND legal_name = 'Default Legal Entity'
               AND siren IS NULL AND siret IS NULL AND vat_number IS NULL"#,
        baseline.legal_entity_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let std_tax_class_id: Uuid =
        sqlx::query_scalar!("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;

    let reduced_5_5_tax_class_id: Uuid =
        sqlx::query_scalar!("SELECT id FROM tax_classes WHERE code = 'product_reduced_5_5'")
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;

    // ------------------------------------------------------------------------
    // 1. Typed Attributes & Options attached to `default` attribute set
    // ------------------------------------------------------------------------
    let attr_composition_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO attribute_definitions (
            code, label_i18n, data_type, is_translatable,
            is_filterable, is_searchable, is_variant_axis, is_required, sort_order
        )
        VALUES (
            'composition', '{"fr": "Composition", "en": "Composition"}'::jsonb, 'text', FALSE,
            FALSE, TRUE, FALSE, FALSE, 10
        )
        ON CONFLICT (code) DO UPDATE SET label_i18n = EXCLUDED.label_i18n
        RETURNING id
        "#
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let attr_color_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO attribute_definitions (
            code, label_i18n, data_type, is_translatable,
            is_filterable, is_searchable, is_variant_axis, is_required, sort_order,
            display_mode, update_preview_image, use_product_image_for_swatch, show_in_product_list
        )
        VALUES (
            'color', '{"fr": "Couleur", "en": "Color"}'::jsonb, 'select', FALSE,
            TRUE, TRUE, TRUE, FALSE, 20,
            'visual_swatch', TRUE, TRUE, TRUE
        )
        ON CONFLICT (code) DO UPDATE SET
            label_i18n = EXCLUDED.label_i18n,
            display_mode = EXCLUDED.display_mode,
            update_preview_image = EXCLUDED.update_preview_image,
            use_product_image_for_swatch = EXCLUDED.use_product_image_for_swatch,
            show_in_product_list = EXCLUDED.show_in_product_list
        RETURNING id
        "#
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let color_options = [
        ("noir", "Noir profond", "Deep Black", "#171717", 10),
        ("vert-foret", "Vert forêt", "Forest Green", "#1f4d3a", 20),
        (
            "laine-granit",
            "Laine granit",
            "Granite Wool",
            "#7c7c78",
            30,
        ),
        ("sable", "Sable", "Sand", "#c8b48a", 40),
        ("ecru", "Écru naturel", "Natural Ecru", "#f3ece1", 50),
        ("bleu-nuit", "Bleu nuit", "Midnight Blue", "#1e3a5f", 60),
    ];
    let mut granite_option_id: Option<Uuid> = None;
    for (code, fr, en, hex, order) in color_options {
        let label = json!({ "fr": fr, "en": en });
        let opt_id: Uuid = sqlx::query_scalar!(
            r#"
            INSERT INTO attribute_options (attribute_id, code, label_i18n, swatch_type, swatch_value, sort_order)
            VALUES ($1, $2, $3, 'color', $4, $5)
            ON CONFLICT (attribute_id, code) DO UPDATE SET sort_order = EXCLUDED.sort_order
            RETURNING id
            "#,
            attr_color_id,
            code,
            label,
            hex,
            order,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
        if code == "laine-granit" {
            granite_option_id = Some(opt_id);
        }
    }

    let attr_size_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO attribute_definitions (
            code, label_i18n, data_type, is_translatable,
            is_filterable, is_searchable, is_variant_axis, is_required, sort_order,
            display_mode, update_preview_image, use_product_image_for_swatch, show_in_product_list
        )
        VALUES (
            'size', '{"fr": "Taille", "en": "Size"}'::jsonb, 'select', FALSE,
            TRUE, TRUE, TRUE, FALSE, 25,
            'text_swatch', FALSE, FALSE, FALSE
        )
        ON CONFLICT (code) DO UPDATE SET
            label_i18n = EXCLUDED.label_i18n,
            display_mode = EXCLUDED.display_mode
        RETURNING id
        "#
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let size_options = [
        ("s", "S", 10),
        ("m", "M", 20),
        ("l", "L", 30),
        ("xl", "XL", 40),
    ];
    for (code, text, order) in size_options {
        let label = json!({ "fr": text, "en": text });
        sqlx::query!(
            r#"
            INSERT INTO attribute_options (attribute_id, code, label_i18n, swatch_type, swatch_value, sort_order)
            VALUES ($1, $2, $3, 'text', $4, $5)
            ON CONFLICT (attribute_id, code) DO NOTHING
            "#,
            attr_size_id,
            code,
            label,
            text,
            order,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    let attr_season_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO attribute_definitions (
            code, label_i18n, data_type, is_translatable,
            is_filterable, is_searchable, is_variant_axis, is_required, sort_order
        )
        VALUES (
            'season', '{"fr": "Saison", "en": "Season"}'::jsonb, 'select', FALSE,
            TRUE, TRUE, FALSE, FALSE, 30
        )
        ON CONFLICT (code) DO UPDATE SET label_i18n = EXCLUDED.label_i18n
        RETURNING id
        "#
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let season_options = [
        ("ete", "Été", "Summer", 10),
        ("hiver", "Hiver", "Winter", 20),
        ("toute-saison", "Toute saison", "All Season", 30),
    ];
    for (code, fr, en, order) in season_options {
        let label = json!({ "fr": fr, "en": en });
        sqlx::query!(
            r#"
            INSERT INTO attribute_options (attribute_id, code, label_i18n, swatch_type, swatch_value, sort_order)
            VALUES ($1, $2, $3, 'text', NULL, $4)
            ON CONFLICT (attribute_id, code) DO NOTHING
            "#,
            attr_season_id,
            code,
            label,
            order,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    let attr_care_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO attribute_definitions (
            code, label_i18n, data_type, is_translatable,
            is_filterable, is_searchable, is_variant_axis, is_required, sort_order
        )
        VALUES (
            'care_instructions', '{"fr": "Conseils d''entretien", "en": "Care Instructions"}'::jsonb, 'text', TRUE,
            FALSE, TRUE, FALSE, FALSE, 40
        )
        ON CONFLICT (code) DO UPDATE SET label_i18n = EXCLUDED.label_i18n
        RETURNING id
        "#
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let set_links = [
        (attr_composition_id, "general", 10),
        (attr_color_id, "general", 20),
        (attr_size_id, "general", 25),
        (attr_season_id, "general", 30),
        (attr_care_id, "details", 40),
    ];
    for (attr_id, group_name, sort_order) in set_links {
        sqlx::query!(
            r#"
            INSERT INTO attribute_set_items (attribute_set_id, attribute_id, group_name, sort_order)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (attribute_set_id, attribute_id) DO NOTHING
            "#,
            baseline.default_attribute_set_id,
            attr_id,
            group_name,
            sort_order,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    // ------------------------------------------------------------------------
    // 2. Hierarchical `ltree` Categories under store root + `route_aliases`
    // ------------------------------------------------------------------------
    let cat_vetements_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO categories (parent_id, path, position, is_active, include_in_menu)
        VALUES ($1, 'c_placeholder'::ltree, 0, TRUE, TRUE)
        RETURNING id
        "#,
        baseline.root_category_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let cat_hoodies_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO categories (parent_id, path, position, is_active, include_in_menu)
        VALUES ($1, 'c_placeholder'::ltree, 0, TRUE, TRUE)
        RETURNING id
        "#,
        cat_vetements_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let cat_chaussures_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO categories (parent_id, path, position, is_active, include_in_menu)
        VALUES ($1, 'c_placeholder'::ltree, 1, TRUE, TRUE)
        RETURNING id
        "#,
        cat_vetements_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let cat_editions_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO categories (parent_id, path, position, is_active, include_in_menu)
        VALUES ($1, 'c_placeholder'::ltree, 1, TRUE, TRUE)
        RETURNING id
        "#,
        baseline.root_category_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let cat_entretien_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO categories (parent_id, path, position, is_active, include_in_menu)
        VALUES ($1, 'c_placeholder'::ltree, 2, TRUE, TRUE)
        RETURNING id
        "#,
        baseline.root_category_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let demo_categories = [
        (
            cat_vetements_id,
            "Vêtements",
            "vetements",
            "vetements",
            "Essentiels textiles conçus en Europe.",
        ),
        (
            cat_hoodies_id,
            "Hauts & Hoodies",
            "hauts-hoodies",
            "vetements/hauts-hoodies",
            "Molletons lourds en coton biologique.",
        ),
        (
            cat_chaussures_id,
            "Chaussures",
            "chaussures",
            "vetements/chaussures",
            "Chaussures légères en toile et semelle caoutchouc naturel.",
        ),
        (
            cat_editions_id,
            "Éditions & Livres",
            "editions-livres",
            "editions-livres",
            "Lookbooks imprimés et éditions papier (TVA réduite 5,5 %).",
        ),
        (
            cat_entretien_id,
            "Entretien textile",
            "entretien",
            "entretien",
            "Produits d'entretien doux pour fibres naturelles.",
        ),
    ];

    for (cat_id, name, slug, canonical_path, desc) in demo_categories {
        sqlx::query!(
            r#"
            INSERT INTO category_translations (category_id, store_id, name, slug, description)
            VALUES ($1, $2, $3, $4, $5)
            "#,
            cat_id,
            baseline.store_id,
            name,
            slug,
            desc,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

        sqlx::query!(
            r#"
            INSERT INTO route_aliases (store_id, path, target_type, target_id, http_status, is_system_managed)
            VALUES ($1, $2, 'category', $3, 200, TRUE)
            "#,
            baseline.store_id,
            canonical_path,
            cat_id,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    // Shared GPSR demo metadata
    let gpsr_manufacturer = json!({
        "name": "Atelier Kopang Demo SAS",
        "address": "12 rue de la République, 69002 Lyon, France",
        "email": "gpsr@kopang-demo.invalid",
        "url": "https://kopang-demo.invalid/gpsr"
    });
    let gpsr_eu_responsible = json!({
        "name": "Atelier Kopang Demo SAS (UE)",
        "address": "12 rue de la République, 69002 Lyon, France",
        "email": "compliance@kopang-demo.invalid"
    });
    let gpsr_warnings_textile = json!({
        "fr": "Laver sur l'envers à 30 °C. Ne pas sécher en tambour.",
        "en": "Wash inside out at 30 °C. Do not tumble dry."
    });

    // ------------------------------------------------------------------------
    // 3. Product 1 (Sprint 1 canonical): Hoodie Essentiel — Noir (20% VAT, 89.90 €)
    // ------------------------------------------------------------------------
    let demo_product_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO products (
            sku, product_type, attribute_set_id, tax_class_id,
            status, visibility, weight_grams,
            unit_measure, unit_quantity,
            is_withdrawal_excluded,
            gpsr_manufacturer, gpsr_eu_responsible, gpsr_safety_warnings_i18n,
            attributes
        )
        VALUES (
            $1, 'simple', $2, $3,
            'active', 'catalog_search', 580,
            'piece', $4,
            FALSE,
            $5, $6, $7,
            '{"composition": "100% coton biologique 420 g/m²", "color": "noir", "season": "toute-saison"}'::jsonb
        )
        RETURNING id
        "#,
        DEMO_PRODUCT_SKU,
        baseline.default_attribute_set_id,
        std_tax_class_id,
        Decimal::ONE,
        gpsr_manufacturer,
        gpsr_eu_responsible,
        gpsr_warnings_textile,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO product_channels (product_id, channel_id, is_enabled) VALUES ($1, $2, TRUE)",
        demo_product_id,
        baseline.channel_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        r#"
        INSERT INTO product_translations (
            product_id, store_id, name, slug,
            short_description, description, meta_title, meta_description, attributes_i18n
        )
        VALUES (
            $1, $2,
            'Hoodie Essentiel Kopang — Noir',
            $3,
            'Coton biologique épais 420 g/m², coupe droite structurée, fabriqué au Portugal.',
            'Conçu pour durer, le Hoodie Essentiel Kopang associe un molleton 100 % coton biologique non brossé (420 g/m²) à des finitions bords-côtes renforcées. Garantie légale de conformité 2 ans et droit de rétractation légal de 14 jours.',
            'Hoodie Essentiel Kopang — Noir | Boutique Démo Kopang',
            'Hoodie en coton biologique 420 g/m², prix TTC EUR avec calcul TVA EN 16931.',
            '{"care_instructions": "Lavage délicat 30 °C sur l''envers"}'::jsonb
        )
        "#,
        demo_product_id,
        baseline.store_id,
        DEMO_PRODUCT_SLUG,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO product_categories (product_id, category_id, position) VALUES ($1, $2, 0)",
        demo_product_id,
        cat_hoodies_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let hoodie_price = Decimal::new(8990, 2);
    sqlx::query!(
        r#"
        INSERT INTO product_prices (
            product_id, channel_id, customer_group_id, min_qty,
            currency_code, tax_included, price, valid_period
        )
        VALUES ($1, $2, NULL, 1, 'EUR', TRUE, $3, tstzrange(now() - interval '45 days', NULL, '[)'))
        "#,
        demo_product_id,
        baseline.channel_id,
        hoodie_price,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        r#"
        INSERT INTO price_history (product_id, channel_id, currency_code, tax_included, effective_price, recorded_at)
        VALUES ($1, $2, 'EUR', TRUE, $3, now() - interval '45 days')
        "#,
        demo_product_id,
        baseline.channel_id,
        hoodie_price,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO inventory_items (product_id, source_code, quantity, reserved_qty, manage_stock, allow_backorder) VALUES ($1, 'default', $2, 0, TRUE, FALSE)",
        demo_product_id,
        Decimal::from(25),
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO route_aliases (store_id, path, target_type, target_id, http_status, is_system_managed) VALUES ($1, $2, 'product', $3, 200, TRUE)",
        baseline.store_id,
        DEMO_PRODUCT_SLUG,
        demo_product_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    // ------------------------------------------------------------------------
    // 4. Product 2: Chaussure Toile d'Été — Écru (20% VAT, > 30d history 100 €, active promo 79 €)
    // ------------------------------------------------------------------------
    let shoe_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO products (
            sku, product_type, attribute_set_id, tax_class_id,
            status, visibility, weight_grams,
            unit_measure, unit_quantity,
            is_withdrawal_excluded,
            gpsr_manufacturer, gpsr_eu_responsible, gpsr_safety_warnings_i18n,
            attributes
        )
        VALUES (
            $1, 'simple', $2, $3,
            'active', 'catalog_search', 640,
            'piece', $4,
            FALSE,
            $5, $6, $7,
            '{"composition": "Toile coton recyclé et semelle caoutchouc naturel", "color": "ecru", "season": "ete"}'::jsonb
        )
        RETURNING id
        "#,
        DEMO_SHOE_SKU,
        baseline.default_attribute_set_id,
        std_tax_class_id,
        Decimal::ONE,
        gpsr_manufacturer,
        gpsr_eu_responsible,
        json!({ "fr": "Nettoyer avec une brosse douce humide.", "en": "Clean with a soft damp brush." }),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO product_channels (product_id, channel_id, is_enabled) VALUES ($1, $2, TRUE)",
        shoe_id,
        baseline.channel_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        r#"
        INSERT INTO product_translations (
            product_id, store_id, name, slug,
            short_description, description, meta_title, meta_description, attributes_i18n
        )
        VALUES (
            $1, $2,
            'Chaussure Toile d''Été — Écru',
            $3,
            'Toile respirante en coton recyclé, idéale pour l''été, semelle vulcanisée.',
            'Chaussure basse légère pensée pour les beaux jours. Historique de prix > 30 jours à 100,00 € TTC permettant une annonce de réduction conforme à la directive Omnibus.',
            'Chaussure Toile d''Été — Écru | Boutique Démo Kopang',
            'Chaussure en toile écru pour l''été, promotion conforme Omnibus 30 jours.',
            '{"care_instructions": "Brossage à sec ou savon de Marseille"}'::jsonb
        )
        "#,
        shoe_id,
        baseline.store_id,
        DEMO_SHOE_SLUG,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO product_categories (product_id, category_id, position) VALUES ($1, $2, 0)",
        shoe_id,
        cat_chaussures_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let shoe_base = Decimal::new(10000, 2); // 100.00 EUR
    let shoe_promo = Decimal::new(7900, 2); // 79.00 EUR (-21% vs 100.00 EUR Omnibus)
    sqlx::query!(
        r#"
        INSERT INTO product_prices (
            product_id, channel_id, customer_group_id, min_qty,
            currency_code, tax_included, price, valid_period
        )
        VALUES ($1, $2, NULL, 1, 'EUR', TRUE, $3, tstzrange(now() - interval '60 days', NULL, '[)'))
        "#,
        shoe_id,
        baseline.channel_id,
        shoe_base,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        r#"
        INSERT INTO product_promotions (
            product_id, channel_id, customer_group_id,
            currency_code, tax_included, promotional_price, valid_period
        )
        VALUES ($1, $2, NULL, 'EUR', TRUE, $3, tstzrange(now() - interval '2 days', now() + interval '14 days', '[)'))
        "#,
        shoe_id,
        baseline.channel_id,
        shoe_promo,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        r#"
        INSERT INTO price_history (product_id, channel_id, currency_code, tax_included, effective_price, recorded_at)
        VALUES
            ($1, $2, 'EUR', TRUE, $3, now() - interval '45 days'),
            ($1, $2, 'EUR', TRUE, $4, now() - interval '2 days')
        "#,
        shoe_id,
        baseline.channel_id,
        shoe_base,
        shoe_promo,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO inventory_items (product_id, source_code, quantity, reserved_qty, manage_stock, allow_backorder) VALUES ($1, 'default', $2, 0, TRUE, FALSE)",
        shoe_id,
        Decimal::from(18),
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO route_aliases (store_id, path, target_type, target_id, http_status, is_system_managed) VALUES ($1, $2, 'product', $3, 200, TRUE)",
        baseline.store_id,
        DEMO_SHOE_SLUG,
        shoe_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    // ------------------------------------------------------------------------
    // 5. Product 3: Lookbook Printemps-Été (5.5% reduced VAT book, 18.00 €)
    // ------------------------------------------------------------------------
    let book_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO products (
            sku, product_type, attribute_set_id, tax_class_id,
            status, visibility, weight_grams,
            unit_measure, unit_quantity,
            is_withdrawal_excluded,
            gpsr_manufacturer, gpsr_eu_responsible,
            attributes
        )
        VALUES (
            $1, 'simple', $2, $3,
            'active', 'catalog_search', 420,
            'piece', $4,
            FALSE,
            $5, $6,
            '{"composition": "Papier FSC 170 g/m², 96 pages", "season": "ete"}'::jsonb
        )
        RETURNING id
        "#,
        DEMO_LOOKBOOK_SKU,
        baseline.default_attribute_set_id,
        reduced_5_5_tax_class_id,
        Decimal::ONE,
        gpsr_manufacturer,
        gpsr_eu_responsible,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO product_channels (product_id, channel_id, is_enabled) VALUES ($1, $2, TRUE)",
        book_id,
        baseline.channel_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        r#"
        INSERT INTO product_translations (
            product_id, store_id, name, slug,
            short_description, description, meta_title, meta_description, attributes_i18n
        )
        VALUES (
            $1, $2,
            'Lookbook Printemps-Été — Édition Imprimée',
            $3,
            'Livre photographique relié 96 pages (TVA réduite 5,5 % livre).',
            'Édition imprimée en France sur papier FSC, soumise au taux réduit de TVA 5,5 % applicable au livre pour valider les paniers multi-taux EN 16931.',
            'Lookbook Printemps-Été — Édition Imprimée | Boutique Démo Kopang',
            'Livre photo 96 pages à TVA réduite 5,5 %.',
            '{"care_instructions": "Conserver à l''abri de l''humidité"}'::jsonb
        )
        "#,
        book_id,
        baseline.store_id,
        DEMO_LOOKBOOK_SLUG,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO product_categories (product_id, category_id, position) VALUES ($1, $2, 0)",
        book_id,
        cat_editions_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let book_price = Decimal::new(1800, 2);
    sqlx::query!(
        r#"
        INSERT INTO product_prices (
            product_id, channel_id, customer_group_id, min_qty,
            currency_code, tax_included, price, valid_period
        )
        VALUES ($1, $2, NULL, 1, 'EUR', TRUE, $3, tstzrange(now() - interval '40 days', NULL, '[)'))
        "#,
        book_id,
        baseline.channel_id,
        book_price,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        r#"
        INSERT INTO price_history (product_id, channel_id, currency_code, tax_included, effective_price, recorded_at)
        VALUES ($1, $2, 'EUR', TRUE, $3, now() - interval '40 days')
        "#,
        book_id,
        baseline.channel_id,
        book_price,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO inventory_items (product_id, source_code, quantity, reserved_qty, manage_stock, allow_backorder) VALUES ($1, 'default', $2, 0, TRUE, FALSE)",
        book_id,
        Decimal::from(40),
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO route_aliases (store_id, path, target_type, target_id, http_status, is_system_managed) VALUES ($1, $2, 'product', $3, 200, TRUE)",
        baseline.store_id,
        DEMO_LOOKBOOK_SLUG,
        book_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    // ------------------------------------------------------------------------
    // 6. Product 4: Lessive Délicate Bio 500 ml (unit pricing €/l, Art. L221-28 exclusion,
    //    isolated past promo 12.00 € inside last 30 days + active promo 11.00 € -> Omnibus P_ref = 12.00 €)
    // ------------------------------------------------------------------------
    let soap_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO products (
            sku, product_type, attribute_set_id, tax_class_id,
            status, visibility, weight_grams,
            unit_measure, unit_quantity,
            is_withdrawal_excluded, withdrawal_exclusion_reason,
            gpsr_manufacturer, gpsr_eu_responsible, gpsr_safety_warnings_i18n,
            attributes
        )
        VALUES (
            $1, 'simple', $2, $3,
            'active', 'catalog_search', 540,
            'ml', $4,
            TRUE, 'Bien scellé ne pouvant être renvoyé pour des raisons d''hygiène une fois descellé (art. L221-28 5° du Code de la consommation).',
            $5, $6, $7,
            '{"composition": "Tensioactifs végétaux doux sans parfum de synthèse", "season": "toute-saison"}'::jsonb
        )
        RETURNING id
        "#,
        DEMO_SOAP_SKU,
        baseline.default_attribute_set_id,
        std_tax_class_id,
        Decimal::from(500),
        gpsr_manufacturer,
        gpsr_eu_responsible,
        json!({ "fr": "Tenir hors de portée des enfants. En cas de contact avec les yeux, rincer abondamment." }),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO product_channels (product_id, channel_id, is_enabled) VALUES ($1, $2, TRUE)",
        soap_id,
        baseline.channel_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        r#"
        INSERT INTO product_translations (
            product_id, store_id, name, slug,
            short_description, description, meta_title, meta_description, attributes_i18n
        )
        VALUES (
            $1, $2,
            'Lessive Délicate Bio 500 ml',
            $3,
            'Flacon 500 ml (prix unitaire au litre affiché), formule biodégradable.',
            'Lessive concentrée pour coton biologique et fibres délicates. Démontre le prix à l''unité (€/l), la mention d''exclusion de rétractation art. L221-28 et le calcul Omnibus direct sur une promotion antérieure.',
            'Lessive Délicate Bio 500 ml | Boutique Démo Kopang',
            'Lessive bio 500 ml avec affichage prix au litre et conformité Omnibus.',
            '{"care_instructions": "30 ml par lavage en machine à 30 °C"}'::jsonb
        )
        "#,
        soap_id,
        baseline.store_id,
        DEMO_SOAP_SLUG,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO product_categories (product_id, category_id, position) VALUES ($1, $2, 0)",
        soap_id,
        cat_entretien_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let soap_base = Decimal::new(1450, 2); // 14.50 EUR
    let soap_past_promo = Decimal::new(1200, 2); // 12.00 EUR (20 to 15 days ago)
    let soap_active_promo = Decimal::new(1100, 2); // 11.00 EUR (-8% vs 12.00 EUR Omnibus, NOT vs 14.50 EUR)
    sqlx::query!(
        r#"
        INSERT INTO product_prices (
            product_id, channel_id, customer_group_id, min_qty,
            currency_code, tax_included, price, valid_period
        )
        VALUES ($1, $2, NULL, 1, 'EUR', TRUE, $3, tstzrange(now() - interval '60 days', NULL, '[)'))
        "#,
        soap_id,
        baseline.channel_id,
        soap_base,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        r#"
        INSERT INTO product_promotions (
            product_id, channel_id, customer_group_id,
            currency_code, tax_included, promotional_price, valid_period
        )
        VALUES
            ($1, $2, NULL, 'EUR', TRUE, $3, tstzrange(now() - interval '20 days', now() - interval '15 days', '[)')),
            ($1, $2, NULL, 'EUR', TRUE, $4, tstzrange(now() - interval '1 day', now() + interval '7 days', '[)'))
        "#,
        soap_id,
        baseline.channel_id,
        soap_past_promo,
        soap_active_promo,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    // Deliberately omit `soap_past_promo` from `price_history` to demonstrate direct Omnibus
    // evaluation over `product_prices` + `product_promotions` even without worker ticks!
    sqlx::query!(
        r#"
        INSERT INTO price_history (product_id, channel_id, currency_code, tax_included, effective_price, recorded_at)
        VALUES
            ($1, $2, 'EUR', TRUE, $3, now() - interval '50 days'),
            ($1, $2, 'EUR', TRUE, $4, now() - interval '1 day')
        "#,
        soap_id,
        baseline.channel_id,
        soap_base,
        soap_active_promo,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO inventory_items (product_id, source_code, quantity, reserved_qty, manage_stock, allow_backorder) VALUES ($1, 'default', $2, 0, TRUE, FALSE)",
        soap_id,
        Decimal::from(30),
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO route_aliases (store_id, path, target_type, target_id, http_status, is_system_managed) VALUES ($1, $2, 'product', $3, 200, TRUE)",
        baseline.store_id,
        DEMO_SOAP_SLUG,
        soap_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    // ------------------------------------------------------------------------
    // 7. Product 5 (P1.1 Configurable): Hoodie Essentiel Kopang (6 Colors × 4 Sizes)
    //    - Noir / M: active promo 69.90 € vs 79.90 € (> 30d history -> Omnibus -12%)
    //    - Noir / XL: out of stock (qty 0) -> tests cross-filtering & OOS alternative alert
    //    - Sable / *: all sizes out of stock -> tests OOS swatch on cards & PDP
    //    - Laine granit / *: 84.90 € (distinct price tier + texture image swatch)
    //    - Variants inherit GPSR from parent (NULL on child rows)
    // ------------------------------------------------------------------------
    let configurable_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO products (
            sku, product_type, attribute_set_id, tax_class_id,
            status, visibility, weight_grams,
            unit_measure, unit_quantity,
            is_withdrawal_excluded,
            gpsr_manufacturer, gpsr_eu_responsible, gpsr_safety_warnings_i18n,
            attributes
        )
        VALUES (
            $1, 'configurable', $2, $3,
            'active', 'catalog_search', NULL,
            'piece', $4,
            FALSE,
            $5, $6, $7,
            '{"composition": "100% coton biologique 420 g/m²", "season": "toute-saison"}'::jsonb
        )
        RETURNING id
        "#,
        DEMO_CONFIGURABLE_SKU,
        baseline.default_attribute_set_id,
        std_tax_class_id,
        Decimal::ONE,
        gpsr_manufacturer,
        gpsr_eu_responsible,
        gpsr_warnings_textile,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO product_channels (product_id, channel_id, is_enabled) VALUES ($1, $2, TRUE)",
        configurable_id,
        baseline.channel_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        r#"
        INSERT INTO product_translations (
            product_id, store_id, name, slug,
            short_description, description, meta_title, meta_description, attributes_i18n
        )
        VALUES (
            $1, $2,
            'Hoodie Essentiel Kopang',
            $3,
            'Molleton épais 420 g/m² décliné en 6 coloris et 4 tailles.',
            'Pièce maîtresse de la collection Kopang, tricotée en coton biologique 420 g/m². Disponible en plusieurs coloris (dont Laine granit texturée) et tailles S à XL.',
            'Hoodie Essentiel Kopang | Boutique Démo Kopang',
            'Hoodie configurable en coton biologique 420 g/m², 6 coloris et 4 tailles.',
            '{"care_instructions": "Lavage à 30 °C sur l''envers, séchage à plat"}'::jsonb
        )
        "#,
        configurable_id,
        baseline.store_id,
        DEMO_CONFIGURABLE_SLUG,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO product_categories (product_id, category_id, position) VALUES ($1, $2, 1)",
        configurable_id,
        cat_hoodies_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO route_aliases (store_id, path, target_type, target_id, http_status, is_system_managed) VALUES ($1, $2, 'product', $3, 200, TRUE)",
        baseline.store_id,
        DEMO_CONFIGURABLE_SLUG,
        configurable_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    for (axis_attr_id, pos) in [(attr_color_id, 0_i32), (attr_size_id, 1_i32)] {
        sqlx::query!(
            r#"
            INSERT INTO product_variant_axes (product_id, attribute_id, position, attribute_set_id)
            VALUES ($1, $2, $3, $4)
            "#,
            configurable_id,
            axis_attr_id,
            pos,
            baseline.default_attribute_set_id,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    let mut variants_created: usize = 0;
    let mut noir_variant_ids: Vec<(String, Uuid)> = Vec::new();
    let mut vert_variant_ids: Vec<(String, Uuid)> = Vec::new();

    for (color_code, color_fr, _en, _hex, _order) in color_options {
        for (size_code, size_label, _s_order) in size_options {
            let combination_key = compute_variant_combination_key(&[
                (attr_color_id, color_code),
                (attr_size_id, size_code),
            ]);
            let color_sku_part = color_code.to_ascii_uppercase().replace('-', "");
            let size_sku_part = size_code.to_ascii_uppercase();
            let variant_sku = format!("{DEMO_CONFIGURABLE_SKU}-{color_sku_part}-{size_sku_part}");
            let variant_slug = format!("{DEMO_CONFIGURABLE_SLUG}-{color_code}-{size_code}");
            let variant_name = format!("Hoodie Essentiel Kopang — {color_fr} / {size_label}");
            let attrs_json = json!({
                "composition": "100% coton biologique 420 g/m²",
                "color": color_code,
                "size": size_code,
                "season": "toute-saison"
            });

            let variant_id: Uuid = sqlx::query_scalar!(
                r#"
                INSERT INTO products (
                    sku, product_type, parent_id, variant_combination_key,
                    attribute_set_id, tax_class_id,
                    status, visibility, weight_grams,
                    unit_measure, unit_quantity,
                    is_withdrawal_excluded,
                    attributes
                )
                VALUES (
                    $1, 'simple', $2, $3,
                    $4, $5,
                    'active', 'not_visible', 580,
                    'piece', $6,
                    FALSE,
                    $7
                )
                RETURNING id
                "#,
                variant_sku,
                configurable_id,
                combination_key,
                baseline.default_attribute_set_id,
                std_tax_class_id,
                Decimal::ONE,
                attrs_json,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;

            sqlx::query!(
                "INSERT INTO product_channels (product_id, channel_id, is_enabled) VALUES ($1, $2, TRUE)",
                variant_id,
                baseline.channel_id,
            )
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;

            sqlx::query!(
                r#"
                INSERT INTO product_translations (
                    product_id, store_id, name, slug,
                    short_description, description, attributes_i18n
                )
                VALUES (
                    $1, $2, $3, $4,
                    'Molleton épais 420 g/m² en coton biologique.',
                    'Variante du Hoodie Essentiel Kopang.',
                    '{"care_instructions": "Lavage à 30 °C sur l''envers"}'::jsonb
                )
                "#,
                variant_id,
                baseline.store_id,
                variant_name,
                variant_slug,
            )
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;

            let base_price = if color_code == "laine-granit" {
                Decimal::new(8490, 2) // 84.90 EUR
            } else {
                Decimal::new(7990, 2) // 79.90 EUR
            };

            sqlx::query!(
                r#"
                INSERT INTO product_prices (
                    product_id, channel_id, customer_group_id, min_qty,
                    currency_code, tax_included, price, valid_period
                )
                VALUES ($1, $2, NULL, 1, 'EUR', TRUE, $3, tstzrange(now() - interval '45 days', NULL, '[)'))
                "#,
                variant_id,
                baseline.channel_id,
                base_price,
            )
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;

            sqlx::query!(
                r#"
                INSERT INTO price_history (product_id, channel_id, currency_code, tax_included, effective_price, recorded_at)
                VALUES ($1, $2, 'EUR', TRUE, $3, now() - interval '45 days')
                "#,
                variant_id,
                baseline.channel_id,
                base_price,
            )
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;

            // Noir / M has a valid Omnibus 30-day promo (69.90 € vs 79.90 € = -12%).
            if color_code == "noir" && size_code == "m" {
                let promo_price = Decimal::new(6990, 2);
                sqlx::query!(
                    r#"
                    INSERT INTO product_promotions (
                        product_id, channel_id, customer_group_id,
                        currency_code, tax_included, promotional_price, valid_period
                    )
                    VALUES ($1, $2, NULL, 'EUR', TRUE, $3, tstzrange(now() - interval '2 days', now() + interval '14 days', '[)'))
                    "#,
                    variant_id,
                    baseline.channel_id,
                    promo_price,
                )
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;

                sqlx::query!(
                    r#"
                    INSERT INTO price_history (product_id, channel_id, currency_code, tax_included, effective_price, recorded_at)
                    VALUES ($1, $2, 'EUR', TRUE, $3, now() - interval '2 days')
                    "#,
                    variant_id,
                    baseline.channel_id,
                    promo_price,
                )
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
            }

            let qty = if color_code == "sable" || (color_code == "noir" && size_code == "xl") {
                Decimal::ZERO
            } else if color_code == "laine-granit" {
                Decimal::from(8)
            } else {
                Decimal::from(10)
            };

            sqlx::query!(
                "INSERT INTO inventory_items (product_id, source_code, quantity, reserved_qty, manage_stock, allow_backorder) VALUES ($1, 'default', $2, 0, TRUE, FALSE)",
                variant_id,
                qty,
            )
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;

            if color_code == "noir" {
                noir_variant_ids.push((size_code.to_owned(), variant_id));
            } else if color_code == "vert-foret" {
                vert_variant_ids.push((size_code.to_owned(), variant_id));
            }
            variants_created += 1;
        }
    }

    // ------------------------------------------------------------------------
    // 8. Product 6 (P1.1 Virtual): Atelier entretien laine & cuir Kopang (35.00 €)
    // ------------------------------------------------------------------------
    let virtual_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO products (
            sku, product_type, attribute_set_id, tax_class_id,
            status, visibility, weight_grams,
            unit_measure, unit_quantity,
            is_withdrawal_excluded,
            gpsr_manufacturer, gpsr_eu_responsible,
            attributes
        )
        VALUES (
            $1, 'virtual', $2, $3,
            'active', 'catalog_search', NULL,
            'piece', $4,
            FALSE,
            $5, $6,
            '{"composition": "Session atelier de 2 heures en visioconférence + guide PDF", "season": "toute-saison"}'::jsonb
        )
        RETURNING id
        "#,
        DEMO_VIRTUAL_SKU,
        baseline.default_attribute_set_id,
        std_tax_class_id,
        Decimal::ONE,
        gpsr_manufacturer,
        gpsr_eu_responsible,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO product_channels (product_id, channel_id, is_enabled) VALUES ($1, $2, TRUE)",
        virtual_id,
        baseline.channel_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        r#"
        INSERT INTO product_translations (
            product_id, store_id, name, slug,
            short_description, description, meta_title, meta_description, attributes_i18n
        )
        VALUES (
            $1, $2,
            'Atelier entretien laine & cuir Kopang',
            $3,
            'Accès numérique à notre atelier d''entretien textile (aucune livraison requise).',
            'Session pratique de 2 heures animée par nos artisans pour apprendre à entretenir, réparer et imperméabiliser la laine épaisse et le cuir pleine fleur. Produit immatériel sans expédition physique.',
            'Atelier entretien laine & cuir Kopang | Boutique Démo Kopang',
            'Atelier numérique d''entretien laine et cuir Kopang, sans livraison physique.',
            '{"care_instructions": "Modalités d''accès communiquées par la boutique après validation de la commande"}'::jsonb
        )
        "#,
        virtual_id,
        baseline.store_id,
        DEMO_VIRTUAL_SLUG,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO product_categories (product_id, category_id, position) VALUES ($1, $2, 1)",
        virtual_id,
        cat_entretien_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let virtual_price = Decimal::new(3500, 2); // 35.00 EUR
    sqlx::query!(
        r#"
        INSERT INTO product_prices (
            product_id, channel_id, customer_group_id, min_qty,
            currency_code, tax_included, price, valid_period
        )
        VALUES ($1, $2, NULL, 1, 'EUR', TRUE, $3, tstzrange(now() - interval '40 days', NULL, '[)'))
        "#,
        virtual_id,
        baseline.channel_id,
        virtual_price,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        r#"
        INSERT INTO price_history (product_id, channel_id, currency_code, tax_included, effective_price, recorded_at)
        VALUES ($1, $2, 'EUR', TRUE, $3, now() - interval '40 days')
        "#,
        virtual_id,
        baseline.channel_id,
        virtual_price,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO inventory_items (product_id, source_code, quantity, reserved_qty, manage_stock, allow_backorder) VALUES ($1, 'default', 0, 0, FALSE, FALSE)",
        virtual_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        "INSERT INTO route_aliases (store_id, path, target_type, target_id, http_status, is_system_managed) VALUES ($1, $2, 'product', $3, 200, TRUE)",
        baseline.store_id,
        DEMO_VIRTUAL_SLUG,
        virtual_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    // Only the fixture owner may align synthetic publication dates with
    // the dated history inserted above. Runtime installations start today.
    // P1.4f filter panel of the demo: the filterable attributes are also search filters, after
    // the category (0), price (10) and availability (20) facets.
    sqlx::query(
        "UPDATE attribute_definitions
            SET is_filterable_in_search = is_filterable,
                facet_position = CASE code WHEN 'color' THEN 30 WHEN 'size' THEN 40
                                           WHEN 'season' THEN 50 ELSE facet_position END
          WHERE code IN ('color', 'size', 'season') AND is_filterable",
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    // ------------------------------------------------------------------------
    // 8b. P1.4f « Pulls » category: filter and count demo (spec S1)
    // ------------------------------------------------------------------------
    let pulls = install_demo_pulls(
        &mut tx,
        &baseline,
        DemoPullIds {
            color: attr_color_id,
            size: attr_size_id,
            parent_category: cat_vetements_id,
            tax_class: std_tax_class_id,
        },
    )
    .await?;
    variants_created += pulls.variants;

    if sqlx::query_scalar::<_, bool>("SELECT has_table_privilege('product_publications','UPDATE')")
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?
    {
        sqlx::query("UPDATE product_publications x SET offered=tstzrange(h.first_seen,NULL,'[)')
            FROM (SELECT product_id,channel_id,min(recorded_at) AS first_seen FROM price_history GROUP BY 1,2) h
            WHERE x.product_id=h.product_id AND x.channel_id=h.channel_id AND lower(x.offered)=now()")
            .execute(&mut *tx).await.map_err(db_err)?;
    }
    tx.commit().await.map_err(db_err)?;

    // ------------------------------------------------------------------------
    // 9. Optional procedural demo media (swatch texture + configurable/variant images)
    // ------------------------------------------------------------------------
    if let Some(storage) = media_storage {
        if let Some(opt_id) = granite_option_id {
            let granite_png = build_granite_texture_png(128, 128)?;
            upload_attribute_option_swatch_image(pool, storage, attr_color_id, opt_id, granite_png)
                .await?;
        }

        // Parent configurable image (granite neutral, also serves as fallback for Écru variants).
        let parent_png = build_garment_card_png(400, 500, [214, 214, 208], [90, 90, 86])?;
        upload_product_media(
            pool,
            storage,
            configurable_id,
            parent_png,
            "main",
            json!({ "fr": "Hoodie Essentiel Kopang — vue d'ensemble", "en": "Kopang Essential Hoodie — overview" }),
        )
        .await?;

        // Noir variants: 2 images on M (validates gallery thumbnail switch), 1 main on S/L/XL.
        let noir_main_png = build_garment_card_png(400, 500, [23, 23, 23], [247, 247, 245])?;
        let noir_detail_png = build_garment_card_png(400, 500, [42, 42, 40], [210, 210, 204])?;
        for (size_code, variant_id) in &noir_variant_ids {
            upload_product_media(
                pool,
                storage,
                *variant_id,
                noir_main_png.clone(),
                "main",
                json!({ "fr": "Hoodie Essentiel Kopang — Noir profond, vue face", "en": "Kopang Essential Hoodie — Deep Black, front view" }),
            )
            .await?;
            if size_code == "m" {
                upload_product_media(
                    pool,
                    storage,
                    *variant_id,
                    noir_detail_png.clone(),
                    "gallery",
                    json!({ "fr": "Hoodie Essentiel Kopang — Noir profond, détail capuche", "en": "Kopang Essential Hoodie — Deep Black, hood detail" }),
                )
                .await?;
            }
        }

        // Vert forêt variants: 1 distinct forest-green image (validates color switch on cards & PDP).
        let vert_main_png = build_garment_card_png(400, 500, [31, 77, 58], [243, 236, 225])?;
        for (_size_code, variant_id) in &vert_variant_ids {
            upload_product_media(
                pool,
                storage,
                *variant_id,
                vert_main_png.clone(),
                "main",
                json!({ "fr": "Hoodie Essentiel Kopang — Vert forêt", "en": "Kopang Essential Hoodie — Forest Green" }),
            )
            .await?;
        }
    }

    Ok(DemoInstallReport {
        baseline,
        demo_stage: "p1_1_configurables_virtual",
        demo_product_id,
        demo_product_sku: DEMO_PRODUCT_SKU,
        demo_product_path: DEMO_PRODUCT_SLUG,
        attributes_created: 5,
        categories_created: 6,
        products_created: 6 + pulls.products,
        variants_created,
    })
}

/// Attribute, category and tax ids the « Pulls » demo needs.
struct DemoPullIds {
    color: Uuid,
    size: Uuid,
    parent_category: Uuid,
    tax_class: Uuid,
}

struct DemoPullsReport {
    products: usize,
    variants: usize,
}

/// One « Pulls » demo product: `(sku, slug, name, color, size, price cents, stock, visibility,
/// age rank)`. The pulls are created a few seconds after the rest of the demo (the new products of the
/// home page keep their order), the lower the rank the newer.
type DemoPull = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    i64,
    i64,
    &'static str,
    i32,
);

/// Demo category « Pulls » (`vetements/pulls`) for the P1.4f filters (spec S1): a configurable
/// pull (Noir S/M, Gris granit M/L active, Bleu nuit M archived so it never counts), simple
/// pulls in Gris granit, Sable and Noir (out of stock), and a catalogue-only Bleu nuit pull.
async fn install_demo_pulls(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    baseline: &SeedSummary,
    ids: DemoPullIds,
) -> Result<DemoPullsReport, GelyanError> {
    sqlx::query!(
        r#"
        INSERT INTO attribute_options (attribute_id, code, label_i18n, swatch_type, swatch_value, sort_order)
        VALUES ($1, 'gris-granit', '{"fr": "Gris granit", "en": "Granite Grey"}'::jsonb, 'color', '#8a8a85', 35)
        ON CONFLICT (attribute_id, code) DO NOTHING
        "#,
        ids.color,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    let pulls_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO categories (parent_id, path, position, is_active, include_in_menu)
        VALUES ($1, 'c_placeholder'::ltree, 2, TRUE, TRUE)
        RETURNING id
        "#,
        ids.parent_category,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    sqlx::query!(
        r#"
        INSERT INTO category_translations (category_id, store_id, name, slug, description)
        VALUES ($1, $2, 'Pulls', 'pulls', 'Mailles chaudes en laine et coton, du marin au col rond.')
        "#,
        pulls_id,
        baseline.store_id,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    sqlx::query!(
        r#"
        INSERT INTO route_aliases (store_id, path, target_type, target_id, http_status, is_system_managed)
        VALUES ($1, 'vetements/pulls', 'category', $2, 200, TRUE)
        "#,
        baseline.store_id,
        pulls_id,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    let simple_pulls: [DemoPull; 4] = [
        (
            "KP-PULL-COL-ROND-GRIS",
            "pull-col-rond-gris-granit",
            "Pull col rond — Gris granit",
            "gris-granit",
            "m",
            5900,
            12,
            "catalog_search",
            20,
        ),
        (
            "KP-PULL-LEGER-SABLE",
            "pull-leger-sable",
            "Pull léger — Sable",
            "sable",
            "l",
            4900,
            8,
            "catalog_search",
            15,
        ),
        (
            "KP-PULL-EPAIS-NOIR",
            "pull-epais-noir",
            "Pull épais — Noir",
            "noir",
            "s",
            7900,
            0,
            "catalog_search",
            10,
        ),
        (
            "KP-PULL-SOIR-BLEU",
            "pull-du-soir-bleu-nuit",
            "Pull du soir — Bleu nuit",
            "bleu-nuit",
            "xl",
            9900,
            5,
            "catalog",
            5,
        ),
    ];
    for (sku, slug, name, color, size, cents, stock, visibility, age) in simple_pulls {
        let attrs = json!({ "composition": "Laine et coton", "color": color, "size": size, "season": "hiver" });
        let id = insert_demo_pull_product(
            tx,
            baseline,
            ids.tax_class,
            sku,
            None,
            visibility,
            age,
            &attrs,
        )
        .await?;
        insert_demo_pull_listing(tx, baseline, id, slug, name, Some(pulls_id)).await?;
        insert_demo_pull_offer(tx, baseline, id, cents, stock).await?;
    }

    // Configurable « Pull marin Kopang »: union of its active variants' colours and sizes.
    let parent_attrs = json!({ "composition": "Laine mérinos", "season": "hiver" });
    let parent_id = insert_demo_pull_product(
        tx,
        baseline,
        ids.tax_class,
        "KP-PULL-MARIN",
        None,
        "configurable",
        25,
        &parent_attrs,
    )
    .await?;
    insert_demo_pull_listing(
        tx,
        baseline,
        parent_id,
        "pull-marin-kopang",
        "Pull marin Kopang",
        Some(pulls_id),
    )
    .await?;
    for (attribute_id, position) in [(ids.color, 0_i32), (ids.size, 1_i32)] {
        sqlx::query!(
            r#"
            INSERT INTO product_variant_axes (product_id, attribute_id, position, attribute_set_id)
            VALUES ($1, $2, $3, $4)
            "#,
            parent_id,
            attribute_id,
            position,
            baseline.default_attribute_set_id,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }
    let variants = [
        ("noir", "s", "active", 6900, 4),
        ("noir", "m", "active", 6900, 6),
        ("gris-granit", "m", "active", 7400, 3),
        ("gris-granit", "l", "active", 7400, 0),
        ("bleu-nuit", "m", "archived", 6900, 9),
    ];
    let mut variants_created = 0;
    for (color, size, status, cents, stock) in variants {
        let key = compute_variant_combination_key(&[(ids.color, color), (ids.size, size)]);
        let sku = format!(
            "KP-PULL-MARIN-{}-{}",
            color.to_ascii_uppercase().replace('-', ""),
            size.to_ascii_uppercase()
        );
        let attrs = json!({ "composition": "Laine mérinos", "color": color, "size": size, "season": "hiver" });
        let id = insert_demo_pull_product(
            tx,
            baseline,
            ids.tax_class,
            &sku,
            Some((parent_id, key)),
            "not_visible",
            25,
            &attrs,
        )
        .await?;
        if status != "active" {
            sqlx::query!("UPDATE products SET status = $2 WHERE id = $1", id, status)
                .execute(&mut **tx)
                .await
                .map_err(db_err)?;
        }
        let name = format!(
            "Pull marin Kopang — {color} / {}",
            size.to_ascii_uppercase()
        );
        insert_demo_pull_listing(
            tx,
            baseline,
            id,
            &format!("pull-marin-kopang-{color}-{size}"),
            &name,
            None,
        )
        .await?;
        insert_demo_pull_offer(tx, baseline, id, cents, stock).await?;
        variants_created += 1;
    }
    Ok(DemoPullsReport {
        products: simple_pulls.len() + 1,
        variants: variants_created,
    })
}

#[allow(clippy::too_many_arguments)]
async fn insert_demo_pull_product(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    baseline: &SeedSummary,
    tax_class: Uuid,
    sku: &str,
    variant_of: Option<(Uuid, String)>,
    visibility: &str,
    age_days: i32,
    attributes: &serde_json::Value,
) -> Result<Uuid, GelyanError> {
    let (parent_id, combination_key) = variant_of.map_or((None, None), |(p, k)| (Some(p), Some(k)));
    // `"configurable"` creates a configurable parent visible in the catalogue and search.
    let (product_type, visibility) = if visibility == "configurable" {
        ("configurable", "catalog_search")
    } else {
        ("simple", visibility)
    };
    sqlx::query_scalar!(
        r#"
        INSERT INTO products (
            sku, product_type, parent_id, variant_combination_key, attribute_set_id, tax_class_id,
            status, visibility, weight_grams, unit_measure, unit_quantity,
            is_withdrawal_excluded, attributes, created_at
        )
        VALUES (
            $1, $9, $2, $3, $4, $5,
            'active', $6, CASE WHEN $9 = 'configurable' THEN NULL ELSE 450 END, 'piece', 1,
            FALSE, $7, now() + make_interval(secs => 60 - $8)
        )
        RETURNING id
        "#,
        sku,
        parent_id,
        combination_key,
        baseline.default_attribute_set_id,
        tax_class,
        visibility,
        attributes,
        age_days,
        product_type,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)
}

async fn insert_demo_pull_listing(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    baseline: &SeedSummary,
    product_id: Uuid,
    slug: &str,
    name: &str,
    category: Option<Uuid>,
) -> Result<(), GelyanError> {
    sqlx::query!(
        "INSERT INTO product_channels (product_id, channel_id, is_enabled) VALUES ($1, $2, TRUE)",
        product_id,
        baseline.channel_id,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    sqlx::query!(
        r#"
        INSERT INTO product_translations (product_id, store_id, name, slug, short_description, description)
        VALUES ($1, $2, $3, $4, 'Maille chaude tricotée en Europe.', 'Pull de démonstration du rayon Pulls (filtres P1.4f).')
        "#,
        product_id,
        baseline.store_id,
        name,
        slug,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    if let Some(category) = category {
        sqlx::query!(
            "INSERT INTO product_categories (product_id, category_id, position) VALUES ($1, $2, 0)",
            product_id,
            category,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
        sqlx::query!(
            "INSERT INTO route_aliases (store_id, path, target_type, target_id, http_status, is_system_managed) VALUES ($1, $2, 'product', $3, 200, TRUE)",
            baseline.store_id,
            slug,
            product_id,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }
    Ok(())
}

async fn insert_demo_pull_offer(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    baseline: &SeedSummary,
    product_id: Uuid,
    cents: i64,
    stock: i64,
) -> Result<(), GelyanError> {
    let price = Decimal::new(cents, 2);
    sqlx::query!(
        r#"
        INSERT INTO product_prices (
            product_id, channel_id, customer_group_id, min_qty,
            currency_code, tax_included, price, valid_period
        )
        VALUES ($1, $2, NULL, 1, 'EUR', TRUE, $3, tstzrange(now() - interval '45 days', NULL, '[)'))
        "#,
        product_id,
        baseline.channel_id,
        price,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    sqlx::query!(
        r#"
        INSERT INTO price_history (product_id, channel_id, currency_code, tax_included, effective_price, recorded_at)
        VALUES ($1, $2, 'EUR', TRUE, $3, now() - interval '45 days')
        "#,
        product_id,
        baseline.channel_id,
        price,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    sqlx::query!(
        "INSERT INTO inventory_items (product_id, source_code, quantity, reserved_qty, manage_stock, allow_backorder) VALUES ($1, 'default', $2, 0, TRUE, FALSE)",
        product_id,
        Decimal::from(stock),
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Procedural 1:1 granite-speckled wool texture PNG (original code-generated asset, zero third-party file).
fn build_granite_texture_png(width: u32, height: u32) -> Result<Vec<u8>, GelyanError> {
    let mut img = RgbImage::new(width, height);
    for (x, y, pixel) in img.enumerate_pixels_mut() {
        let hash = x
            .wrapping_mul(374_761_393)
            .wrapping_add(y.wrapping_mul(668_265_263))
            ^ (x.wrapping_add(y)).wrapping_mul(144_269_504);
        let tone = match hash % 11 {
            0 | 1 => Rgb([201, 201, 195]), // light granite fleck
            2 | 3 => Rgb([58, 58, 55]),    // dark granite fleck
            4 => Rgb([226, 226, 220]),     // bright speckle
            _ => Rgb([124, 124, 120]),     // base wool grey
        };
        *pixel = tone;
    }
    encode_png(&img)
}

/// Procedural 4:5 minimalist geometric garment swatch card PNG (original code-generated asset).
fn build_garment_card_png(
    width: u32,
    height: u32,
    bg: [u8; 3],
    accent: [u8; 3],
) -> Result<Vec<u8>, GelyanError> {
    let mut img = RgbImage::from_pixel(width, height, Rgb(bg));
    // Structural 2 px inner frame and horizontal rule inspired by Kopang Granite.
    let margin = 24_u32;
    for y in margin..height.saturating_sub(margin) {
        for x in margin..width.saturating_sub(margin) {
            let on_border = x < margin + 3
                || x >= width.saturating_sub(margin + 3)
                || y < margin + 3
                || y >= height.saturating_sub(margin + 3);
            let on_mid_band = y >= height / 2 - 2 && y <= height / 2 + 2;
            if on_border || on_mid_band {
                img.put_pixel(x, y, Rgb(accent));
            }
        }
    }
    encode_png(&img)
}

fn encode_png(img: &RgbImage) -> Result<Vec<u8>, GelyanError> {
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png)
        .map_err(|err| GelyanError::Internal {
            message: format!("failed to encode procedural demo PNG: {err}"),
        })?;
    Ok(buf.into_inner())
}

fn db_err(err: sqlx::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("database error during demo install: {err}"),
    }
}
