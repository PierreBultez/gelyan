use gelyan_types::GelyanError;
use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

/// Summary returned after an idempotent baseline seed run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SeedSummary {
    pub legal_entity_id: Uuid,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    pub root_category_id: Uuid,
    pub default_attribute_set_id: Uuid,
    pub countries_seeded: usize,
    pub currencies_seeded: usize,
    pub tax_rules_seeded: usize,
    pub customer_groups_seeded: usize,
}

struct CountrySeed {
    code: &'static str,
    name_en: &'static str,
    name_fr: &'static str,
    eu_member: bool,
    is_eu_vat_territory: bool,
}

const COUNTRIES: &[CountrySeed] = &[
    // European Union (27 Member States — EU VAT Directive territory)
    CountrySeed {
        code: "AT",
        name_en: "Austria",
        name_fr: "Autriche",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "BE",
        name_en: "Belgium",
        name_fr: "Belgique",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "BG",
        name_en: "Bulgaria",
        name_fr: "Bulgarie",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "HR",
        name_en: "Croatia",
        name_fr: "Croatie",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "CY",
        name_en: "Cyprus",
        name_fr: "Chypre",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "CZ",
        name_en: "Czechia",
        name_fr: "Tchéquie",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "DK",
        name_en: "Denmark",
        name_fr: "Danemark",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "EE",
        name_en: "Estonia",
        name_fr: "Estonie",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "FI",
        name_en: "Finland",
        name_fr: "Finlande",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "FR",
        name_en: "France",
        name_fr: "France",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "DE",
        name_en: "Germany",
        name_fr: "Allemagne",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "GR",
        name_en: "Greece",
        name_fr: "Grèce",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "HU",
        name_en: "Hungary",
        name_fr: "Hongrie",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "IE",
        name_en: "Ireland",
        name_fr: "Irlande",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "IT",
        name_en: "Italy",
        name_fr: "Italie",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "LV",
        name_en: "Latvia",
        name_fr: "Lettonie",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "LT",
        name_en: "Lithuania",
        name_fr: "Lituanie",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "LU",
        name_en: "Luxembourg",
        name_fr: "Luxembourg",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "MT",
        name_en: "Malta",
        name_fr: "Malte",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "NL",
        name_en: "Netherlands",
        name_fr: "Pays-Bas",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "PL",
        name_en: "Poland",
        name_fr: "Pologne",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "PT",
        name_en: "Portugal",
        name_fr: "Portugal",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "RO",
        name_en: "Romania",
        name_fr: "Roumanie",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "SK",
        name_en: "Slovakia",
        name_fr: "Slovaquie",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "SI",
        name_en: "Slovenia",
        name_fr: "Slovénie",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "ES",
        name_en: "Spain",
        name_fr: "Espagne",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    CountrySeed {
        code: "SE",
        name_en: "Sweden",
        name_fr: "Suède",
        eu_member: true,
        is_eu_vat_territory: true,
    },
    // Principality of Monaco — assimilated to Metropolitan France VAT territory (Art. 7(2) EU VAT Directive)
    CountrySeed {
        code: "MC",
        name_en: "Monaco",
        name_fr: "Monaco",
        eu_member: false,
        is_eu_vat_territory: true,
    },
    // Northern Ireland — EU VAT territory for physical goods (Windsor Framework / NI Protocol)
    CountrySeed {
        code: "XI",
        name_en: "Northern Ireland",
        name_fr: "Irlande du Nord",
        eu_member: false,
        is_eu_vat_territory: true,
    },
    // French Overseas Departments (DOM) — EU political territories EXCLUDED from EU VAT Directive territory
    CountrySeed {
        code: "GP",
        name_en: "Guadeloupe",
        name_fr: "Guadeloupe",
        eu_member: true,
        is_eu_vat_territory: false,
    },
    CountrySeed {
        code: "MQ",
        name_en: "Martinique",
        name_fr: "Martinique",
        eu_member: true,
        is_eu_vat_territory: false,
    },
    CountrySeed {
        code: "GF",
        name_en: "French Guiana",
        name_fr: "Guyane française",
        eu_member: true,
        is_eu_vat_territory: false,
    },
    CountrySeed {
        code: "RE",
        name_en: "Réunion",
        name_fr: "La Réunion",
        eu_member: true,
        is_eu_vat_territory: false,
    },
    CountrySeed {
        code: "YT",
        name_en: "Mayotte",
        name_fr: "Mayotte",
        eu_member: true,
        is_eu_vat_territory: false,
    },
    // French Overseas Collectivities (COM) & Special EU Territories excluded from EU VAT territory
    CountrySeed {
        code: "MF",
        name_en: "Saint Martin",
        name_fr: "Saint-Martin",
        eu_member: true,
        is_eu_vat_territory: false,
    },
    CountrySeed {
        code: "BL",
        name_en: "Saint Barthélemy",
        name_fr: "Saint-Barthélemy",
        eu_member: false,
        is_eu_vat_territory: false,
    },
    CountrySeed {
        code: "PM",
        name_en: "Saint Pierre and Miquelon",
        name_fr: "Saint-Pierre-et-Miquelon",
        eu_member: false,
        is_eu_vat_territory: false,
    },
    CountrySeed {
        code: "PF",
        name_en: "French Polynesia",
        name_fr: "Polynésie française",
        eu_member: false,
        is_eu_vat_territory: false,
    },
    CountrySeed {
        code: "NC",
        name_en: "New Caledonia",
        name_fr: "Nouvelle-Calédonie",
        eu_member: false,
        is_eu_vat_territory: false,
    },
    CountrySeed {
        code: "WF",
        name_en: "Wallis and Futuna",
        name_fr: "Wallis-et-Futuna",
        eu_member: false,
        is_eu_vat_territory: false,
    },
    CountrySeed {
        code: "AX",
        name_en: "Åland Islands",
        name_fr: "Îles Åland",
        eu_member: true,
        is_eu_vat_territory: false,
    },
    // Common non-EU trading partners
    CountrySeed {
        code: "CH",
        name_en: "Switzerland",
        name_fr: "Suisse",
        eu_member: false,
        is_eu_vat_territory: false,
    },
    CountrySeed {
        code: "GB",
        name_en: "United Kingdom",
        name_fr: "Royaume-Uni",
        eu_member: false,
        is_eu_vat_territory: false,
    },
    CountrySeed {
        code: "US",
        name_en: "United States",
        name_fr: "États-Unis",
        eu_member: false,
        is_eu_vat_territory: false,
    },
];

struct CurrencySeed {
    code: &'static str,
    name: &'static str,
    symbol: &'static str,
    minor_units: i16,
}

const CURRENCIES: &[CurrencySeed] = &[
    CurrencySeed {
        code: "EUR",
        name: "Euro",
        symbol: "€",
        minor_units: 2,
    },
    CurrencySeed {
        code: "USD",
        name: "US Dollar",
        symbol: "$",
        minor_units: 2,
    },
    CurrencySeed {
        code: "GBP",
        name: "British Pound",
        symbol: "£",
        minor_units: 2,
    },
    CurrencySeed {
        code: "CHF",
        name: "Swiss Franc",
        symbol: "CHF",
        minor_units: 2,
    },
];

struct TaxClassSeed {
    code: &'static str,
    name: &'static str,
    class_type: &'static str,
    vat_category_code: Option<&'static str>,
    exemption_mention: Option<&'static str>,
    exemption_reason_code: Option<&'static str>,
}

const TAX_CLASSES: &[TaxClassSeed] = &[
    TaxClassSeed {
        code: "product_standard",
        name: "Standard Rate Goods",
        class_type: "product",
        vat_category_code: Some("S"),
        exemption_mention: None,
        exemption_reason_code: None,
    },
    TaxClassSeed {
        code: "product_reduced_10",
        name: "Intermediate Rate (10%)",
        class_type: "product",
        vat_category_code: Some("S"),
        exemption_mention: None,
        exemption_reason_code: None,
    },
    TaxClassSeed {
        code: "product_reduced_5_5",
        name: "Reduced Rate (5.5%)",
        class_type: "product",
        vat_category_code: Some("S"),
        exemption_mention: None,
        exemption_reason_code: None,
    },
    TaxClassSeed {
        code: "product_super_reduced_2_1",
        name: "Super-Reduced Rate (2.1%)",
        class_type: "product",
        vat_category_code: Some("S"),
        exemption_mention: None,
        exemption_reason_code: None,
    },
    TaxClassSeed {
        code: "product_exempt",
        name: "VAT Exempt",
        class_type: "product",
        vat_category_code: Some("E"),
        exemption_mention: Some("Exonération de TVA, art. 261 du CGI"),
        exemption_reason_code: Some("VATEX-EU-132"),
    },
    TaxClassSeed {
        code: "customer_retail",
        name: "Retail Consumer (B2C)",
        class_type: "customer",
        vat_category_code: None,
        exemption_mention: None,
        exemption_reason_code: None,
    },
    TaxClassSeed {
        code: "customer_b2b",
        name: "Business Customer (B2B)",
        class_type: "customer",
        vat_category_code: None,
        exemption_mention: None,
        exemption_reason_code: None,
    },
];

struct FrTaxRuleSeed {
    product_class_code: &'static str,
    rate_hundredths: i64,
    name: &'static str,
}

const FR_TAX_RULES: &[FrTaxRuleSeed] = &[
    FrTaxRuleSeed {
        product_class_code: "product_standard",
        rate_hundredths: 2000,
        name: "FR TVA Standard 20%",
    },
    FrTaxRuleSeed {
        product_class_code: "product_reduced_10",
        rate_hundredths: 1000,
        name: "FR TVA Intermédiaire 10%",
    },
    FrTaxRuleSeed {
        product_class_code: "product_reduced_5_5",
        rate_hundredths: 550,
        name: "FR TVA Réduite 5.5%",
    },
    FrTaxRuleSeed {
        product_class_code: "product_super_reduced_2_1",
        rate_hundredths: 210,
        name: "FR TVA Particulière 2.1%",
    },
    FrTaxRuleSeed {
        product_class_code: "product_exempt",
        rate_hundredths: 0,
        name: "FR TVA Exonérée 0%",
    },
];

/// Idempotently seed minimal baseline reference data required to operate a clean Gelyan instance.
///
/// Safe to invoke repeatedly: uses `ON CONFLICT` upserts and deterministic checks so re-running
/// never creates duplicates or breaks existing records.
pub async fn seed_baseline(pool: &PgPool) -> Result<SeedSummary, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;

    // 1. Countries (FR + EU + DOM excluded from EU VAT territory + key non-EU partners)
    for c in COUNTRIES {
        let name_i18n = json!({ "en": c.name_en, "fr": c.name_fr });
        sqlx::query!(
            r#"
            INSERT INTO countries (code, name_i18n, eu_member, is_eu_vat_territory, is_active)
            VALUES ($1, $2, $3, $4, TRUE)
            ON CONFLICT (code) DO UPDATE
            SET name_i18n = EXCLUDED.name_i18n,
                eu_member = EXCLUDED.eu_member,
                is_eu_vat_territory = EXCLUDED.is_eu_vat_territory
            "#,
            c.code,
            name_i18n,
            c.eu_member,
            c.is_eu_vat_territory,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    // 2. Currencies
    for cur in CURRENCIES {
        sqlx::query!(
            r#"
            INSERT INTO currencies (code, name, symbol, minor_units, is_active)
            VALUES ($1, $2, $3, $4, TRUE)
            ON CONFLICT (code) DO UPDATE
            SET name = EXCLUDED.name,
                symbol = EXCLUDED.symbol,
                minor_units = EXCLUDED.minor_units
            "#,
            cur.code,
            cur.name,
            cur.symbol,
            cur.minor_units,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    // 3. Default Legal Entity (Europe/Paris, fiscal year-end Dec 31)
    let legal_entity_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO legal_entities (
            code, legal_name, timezone, fiscal_year_end_month, fiscal_year_end_day,
            is_vat_exempt, legal_address, contact_email
        )
        VALUES (
            'default', 'Default Legal Entity', 'Europe/Paris', 12, 31,
            FALSE, '{"country_code": "FR"}'::jsonb, 'contact@example.invalid'
        )
        ON CONFLICT (code) DO UPDATE
        SET updated_at = legal_entities.updated_at
        RETURNING id
        "#
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    // 4. Default Channel
    let channel_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO channels (
            legal_entity_id, code, name, base_currency, default_country, default_tax_included, is_active
        )
        VALUES ($1, 'default', 'Default Channel', 'EUR', 'FR', TRUE, TRUE)
        ON CONFLICT (code) DO UPDATE
        SET updated_at = channels.updated_at
        RETURNING id
        "#,
        legal_entity_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    // 5. Default Store (initially without root_category_id if newly created)
    let store_row = sqlx::query!(
        r#"
        INSERT INTO stores (
            channel_id, code, name, locale, base_url, is_default, is_active
        )
        VALUES ($1, 'default_fr', 'Boutique France', 'fr-FR', 'http://localhost:4200', TRUE, TRUE)
        ON CONFLICT (code) DO UPDATE
        SET updated_at = stores.updated_at
        RETURNING id, root_category_id
        "#,
        channel_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let store_id = store_row.id;

    // 6. Root Category for the Default Store
    let root_category_id = if let Some(existing_root) = store_row.root_category_id {
        existing_root
    } else {
        // Trigger `trg_categories_compute_path` computes `path` from NEW.id; pass placeholder `c_root`.
        let new_root: Uuid = sqlx::query_scalar!(
            r#"
            INSERT INTO categories (parent_id, path, position, is_active, include_in_menu)
            VALUES (NULL, 'c_root'::ltree, 0, TRUE, FALSE)
            RETURNING id
            "#
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;

        sqlx::query!(
            r#"
            UPDATE stores
            SET root_category_id = $1, updated_at = now()
            WHERE id = $2
            "#,
            new_root,
            store_id,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

        new_root
    };

    sqlx::query!(
        r#"
        INSERT INTO category_translations (category_id, store_id, name, slug)
        VALUES ($1, $2, 'Catalogue', 'root')
        ON CONFLICT (category_id, store_id) DO NOTHING
        "#,
        root_category_id,
        store_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    // 7. Standard Tax Classes (with EN 16931 vat_category_code & exemption metadata per §2.3.1)
    for tc in TAX_CLASSES {
        sqlx::query!(
            r#"
            INSERT INTO tax_classes (
                code, name, class_type, vat_category_code, exemption_mention, exemption_reason_code
            )
            VALUES ($1, $2, $3, $4, $5, $6)
            ON CONFLICT (code) DO UPDATE
            SET name = EXCLUDED.name,
                vat_category_code = COALESCE(tax_classes.vat_category_code, EXCLUDED.vat_category_code),
                exemption_mention = COALESCE(tax_classes.exemption_mention, EXCLUDED.exemption_mention),
                exemption_reason_code = COALESCE(tax_classes.exemption_reason_code, EXCLUDED.exemption_reason_code)
            "#,
            tc.code,
            tc.name,
            tc.class_type,
            tc.vat_category_code,
            tc.exemption_mention,
            tc.exemption_reason_code,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    let retail_customer_tax_class_id: Uuid =
        sqlx::query_scalar!("SELECT id FROM tax_classes WHERE code = 'customer_retail'")
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;

    let b2b_customer_tax_class_id: Uuid =
        sqlx::query_scalar!("SELECT id FROM tax_classes WHERE code = 'customer_b2b'")
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;

    // 8. Standard French VAT Tax Rules for BOTH customer_retail AND customer_b2b
    // (domestic FR B2B buyers still pay French VAT; intra-EU B2B reverse charge only applies cross-border).
    let customer_tax_classes = [
        ("B2C", retail_customer_tax_class_id),
        ("B2B", b2b_customer_tax_class_id),
    ];
    let mut tax_rules_seeded = 0_usize;
    for (customer_label, customer_tax_class_id) in customer_tax_classes {
        for rule in FR_TAX_RULES {
            let product_tax_class_id: Uuid = sqlx::query_scalar!(
                "SELECT id FROM tax_classes WHERE code = $1",
                rule.product_class_code,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;

            let exists: bool = sqlx::query_scalar!(
                r#"
                SELECT EXISTS(
                    SELECT 1 FROM tax_rules
                    WHERE product_tax_class_id = $1
                      AND customer_tax_class_id = $2
                      AND country_code = 'FR'
                      AND region_code = ''
                      AND postcode_pattern = ''
                ) AS "exists!"
                "#,
                product_tax_class_id,
                customer_tax_class_id,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;

            if !exists {
                let rate = Decimal::new(rule.rate_hundredths, 2);
                let rule_name = format!("{} ({customer_label})", rule.name);
                sqlx::query!(
                    r#"
                    INSERT INTO tax_rules (
                        product_tax_class_id, customer_tax_class_id, country_code,
                        region_code, postcode_pattern, rate, name, priority, valid_period
                    )
                    VALUES (
                        $1, $2, 'FR', '', '', $3, $4, 0,
                        tstzrange('2020-01-01T00:00:00Z'::timestamptz, NULL, '[)')
                    )
                    "#,
                    product_tax_class_id,
                    customer_tax_class_id,
                    rate,
                    rule_name,
                )
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
            }
            tax_rules_seeded += 1;
        }
    }

    // 9. Default Attribute Set
    let default_attribute_set_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO attribute_sets (code, name)
        VALUES ('default', 'Default')
        ON CONFLICT (code) DO UPDATE
        SET name = EXCLUDED.name
        RETURNING id
        "#
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    // 10. Standard Customer Groups
    let groups = [
        ("guest", "Guest", retail_customer_tax_class_id),
        ("general", "General", retail_customer_tax_class_id),
        ("vip", "VIP", retail_customer_tax_class_id),
        ("b2b", "B2B", b2b_customer_tax_class_id),
    ];
    for (code, name, tax_class_id) in groups {
        sqlx::query!(
            r#"
            INSERT INTO customer_groups (code, name, tax_class_id)
            VALUES ($1, $2, $3)
            ON CONFLICT (code) DO UPDATE
            SET name = EXCLUDED.name,
                tax_class_id = EXCLUDED.tax_class_id
            "#,
            code,
            name,
            tax_class_id,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    tx.commit().await.map_err(db_err)?;

    Ok(SeedSummary {
        legal_entity_id,
        channel_id,
        store_id,
        root_category_id,
        default_attribute_set_id,
        countries_seeded: COUNTRIES.len(),
        currencies_seeded: CURRENCIES.len(),
        tax_rules_seeded,
        customer_groups_seeded: groups.len(),
    })
}

fn db_err(err: sqlx::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("database error during seed: {err}"),
    }
}
