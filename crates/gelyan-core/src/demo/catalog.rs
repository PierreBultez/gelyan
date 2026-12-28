//! Writes the demo catalogue in one transaction, through the Admin catalogue services.

use std::collections::BTreeMap;

use gelyan_types::{CurrencyCode, GelyanError};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::{Postgres, Transaction};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::data::{
    COLOURS, DEPARTMENTS, MATERIALS, Product, SEASONS, SIZE_ATTRIBUTES, Sellable, size_code,
};
use crate::attributes::{
    AttributeSetItemInput, CreateAttributeDefinitionInput, CreateAttributeOptionInput,
    UpdateAttributeSetInput, create_attribute_definition_tx, create_attribute_option_tx,
    update_attribute_set_tx,
};
use crate::categories::{CreateCategoryInput, create_category_tx};
use crate::pricing::{
    CreateProductPriceInput, CreateProductPromotionInput, create_product_price_tx,
    create_product_promotion_tx, transaction_now_tx,
};
use crate::product_links::set_product_links_tx;
use crate::products::{
    CreateAdminProductInput, ProductChannelInput, ProductInventoryInput, ProductTranslationInput,
    UpdateAdminProductInput, create_admin_product_tx, update_admin_product_tx,
};
use crate::seed::SeedSummary;
use crate::variants::{VariantAxisInput, attach_product_variants_tx, set_product_variant_axes_tx};

const WITHDRAWAL_EXCLUSION_REASON: &str = "Article confectionné selon vos indications et nettement personnalisé (art. L221-28, 3° du Code de la consommation).";

/// Identifiers the next steps need.
#[derive(Default)]
pub(super) struct WrittenCatalog {
    pub attributes: usize,
    pub categories: usize,
    pub departments: BTreeMap<&'static str, Uuid>,
    /// By product SKU: the product, then its variants with their colour, sizes in order.
    pub products: BTreeMap<String, WrittenProduct>,
}

pub(super) struct WrittenProduct {
    pub id: Uuid,
    pub variants: Vec<(Option<String>, Uuid)>,
}

pub(super) fn db_err(err: sqlx::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("demo installation: {err}"),
    }
}

pub(super) async fn write_catalog_tx(
    tx: &mut Transaction<'_, Postgres>,
    baseline: &SeedSummary,
    products: &[Product],
) -> Result<WrittenCatalog, GelyanError> {
    let mut written = WrittenCatalog::default();
    let attributes = write_attributes_tx(tx, baseline).await?;
    written.attributes = attributes.len();
    let categories = write_categories_tx(tx, baseline, &mut written).await?;

    let writer = Writer {
        baseline,
        categories,
        tax_standard: tax_class_tx(tx, "product_standard").await?,
        tax_reduced: tax_class_tx(tx, "product_reduced_5_5").await?,
        now: transaction_now_tx(tx).await?,
        attributes,
    };
    for product in products {
        let entry = writer.product_tx(tx, product).await?;
        written.products.insert(product.sku.clone(), entry);
    }
    for product in products.iter().filter(|p| !p.related.is_empty()) {
        let id_of = |sku: &String| {
            written
                .products
                .get(sku)
                .map(|p| p.id)
                .ok_or_else(|| GelyanError::Internal {
                    message: format!("demo product {sku} was not written"),
                })
        };
        let linked = product
            .related
            .iter()
            .map(id_of)
            .collect::<Result<Vec<_>, _>>()?;
        set_product_links_tx(tx, id_of(&product.sku)?, &linked).await?;
    }
    writer.back_date_tx(tx, products, &written).await?;
    Ok(written)
}

async fn tax_class_tx(tx: &mut Transaction<'_, Postgres>, code: &str) -> Result<Uuid, GelyanError> {
    sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = $1")
        .bind(code)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)
}

/// After the category (0), price (10) and availability (20) filters of the shop.
const FIRST_FACET_POSITION: i32 = 30;

/// The eight filterable attributes of §5.1, then the composition and the care advice shown as text.
async fn write_attributes_tx(
    tx: &mut Transaction<'_, Postgres>,
    baseline: &SeedSummary,
) -> Result<BTreeMap<String, Uuid>, GelyanError> {
    struct Definition<'a> {
        code: &'a str,
        label: &'a str,
        axis: bool,
        display_mode: &'a str,
        /// `(code, label, swatch colour)`.
        options: Vec<(String, &'a str, Option<&'a str>)>,
    }
    let plain = |options: &[(&'static str, &'static str)]| {
        options
            .iter()
            .map(|(code, label)| ((*code).to_owned(), *label, None))
            .collect::<Vec<_>>()
    };
    let mut definitions = vec![Definition {
        code: "color",
        label: "Couleur",
        axis: true,
        display_mode: "visual_swatch",
        options: COLOURS
            .iter()
            .map(|(code, label, hex)| ((*code).to_owned(), *label, Some(*hex)))
            .collect(),
    }];
    definitions.extend(SIZE_ATTRIBUTES.iter().map(|(code, label, sizes)| {
        Definition {
            code,
            label,
            axis: true,
            display_mode: "text_swatch",
            options: sizes
                .iter()
                .map(|size| (size_code(size), *size, None))
                .collect(),
        }
    }));
    definitions.push(Definition {
        code: "material",
        label: "Matière",
        axis: false,
        display_mode: "dropdown",
        options: plain(MATERIALS),
    });
    definitions.push(Definition {
        code: "season",
        label: "Saison",
        axis: false,
        display_mode: "dropdown",
        options: plain(SEASONS),
    });
    for (code, label) in [("composition", "Composition"), ("care", "Entretien")] {
        definitions.push(Definition {
            code,
            label,
            axis: false,
            display_mode: "dropdown",
            options: Vec::new(),
        });
    }

    let mut ids = BTreeMap::new();
    let mut items = Vec::new();
    for (position, definition) in (0_i32..).zip(definitions) {
        let has_options = !definition.options.is_empty();
        let is_colour = definition.code == "color";
        let id = create_attribute_definition_tx(
            tx,
            &CreateAttributeDefinitionInput {
                code: definition.code.to_owned(),
                label_i18n: json!({ "fr": definition.label }),
                data_type: if has_options { "select" } else { "text" }.to_owned(),
                is_translatable: !has_options,
                is_filterable: has_options,
                is_filterable_in_search: None,
                facet_position: has_options.then_some(FIRST_FACET_POSITION + position * 10),
                // Nobody looks for « cire » to find what must be waxed.
                is_searchable: definition.code != "care",
                is_variant_axis: definition.axis,
                is_required: false,
                display_mode: Some(definition.display_mode.to_owned()),
                update_preview_image: is_colour,
                use_product_image_for_swatch: false,
                show_in_product_list: is_colour,
                sort_order: position * 10,
            },
        )
        .await?
        .id;
        for (sort_order, (code, label, hex)) in (0_i32..).zip(definition.options) {
            create_attribute_option_tx(
                tx,
                id,
                &CreateAttributeOptionInput {
                    code,
                    label_i18n: json!({ "fr": label }),
                    swatch_type: if hex.is_some() { "color" } else { "text" }.to_owned(),
                    swatch_value: hex.map(str::to_owned),
                    sort_order,
                },
            )
            .await?;
        }
        items.push(AttributeSetItemInput {
            attribute_id: id,
            group_name: "Caractéristiques".to_owned(),
            sort_order: position,
        });
        ids.insert(definition.code.to_owned(), id);
    }
    update_attribute_set_tx(
        tx,
        baseline.default_attribute_set_id,
        &UpdateAttributeSetInput {
            name: None,
            items: Some(items),
        },
    )
    .await?;
    Ok(ids)
}

/// The four departments and their sub-categories, by `department/sub-category`.
async fn write_categories_tx(
    tx: &mut Transaction<'_, Postgres>,
    baseline: &SeedSummary,
    written: &mut WrittenCatalog,
) -> Result<BTreeMap<String, Uuid>, GelyanError> {
    let mut ids = BTreeMap::new();
    let input = |parent: Uuid, position: i32, name: &str, slug: &str, text: Option<&str>| {
        CreateCategoryInput {
            store_id: baseline.store_id,
            parent_id: Some(parent),
            position: Some(position),
            is_active: true,
            include_in_menu: true,
            name: name.to_owned(),
            slug: slug.to_owned(),
            description: text.map(str::to_owned),
            meta_title: None,
            meta_description: text.map(str::to_owned),
        }
    };
    for (position, department) in (0_i32..).zip(DEPARTMENTS) {
        let parent = create_category_tx(
            tx,
            &input(
                baseline.root_category_id,
                position,
                department.name,
                department.slug,
                Some(department.description),
            ),
        )
        .await?
        .id;
        written.departments.insert(department.slug, parent);
        written.categories += 1;
        for (position, (slug, name)) in (0_i32..).zip(department.children) {
            let id = create_category_tx(tx, &input(parent, position, name, slug, None))
                .await?
                .id;
            ids.insert(format!("{}/{slug}", department.slug), id);
            written.categories += 1;
        }
    }
    Ok(ids)
}

struct Writer<'a> {
    baseline: &'a SeedSummary,
    attributes: BTreeMap<String, Uuid>,
    categories: BTreeMap<String, Uuid>,
    tax_standard: Uuid,
    tax_reduced: Uuid,
    now: OffsetDateTime,
}

impl Writer<'_> {
    fn days_ago(&self, days: i64) -> OffsetDateTime {
        self.now - Duration::days(days)
    }

    /// Created as a draft, priced, then activated: only a draft accepts a past price period.
    async fn product_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        product: &Product,
    ) -> Result<WrittenProduct, GelyanError> {
        if !product.is_configurable() {
            let sellable = product
                .sellables
                .first()
                .ok_or_else(|| GelyanError::Internal {
                    message: format!("demo product {} has nothing to sell", product.sku),
                })?;
            let id = create_admin_product_tx(tx, None, &self.input(product, Some(sellable), false))
                .await?;
            self.price_and_activate_tx(tx, id, product, sellable)
                .await?;
            return Ok(WrittenProduct {
                id,
                variants: Vec::new(),
            });
        }

        let parent = create_admin_product_tx(tx, None, &self.input(product, None, false)).await?;
        let axes = (0_i32..)
            .zip(&product.axes)
            .map(|(position, code)| {
                self.attributes
                    .get(code)
                    .map(|id| VariantAxisInput {
                        attribute_id: *id,
                        position,
                    })
                    .ok_or_else(|| GelyanError::Internal {
                        message: format!("unknown demo axis {code}"),
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        set_product_variant_axes_tx(tx, parent, &axes).await?;
        let mut variants = Vec::with_capacity(product.sellables.len());
        for sellable in &product.sellables {
            let id = create_admin_product_tx(tx, None, &self.input(product, Some(sellable), true))
                .await?;
            variants.push((sellable.colour.clone(), id));
        }
        let ids: Vec<Uuid> = variants.iter().map(|(_, id)| *id).collect();
        attach_product_variants_tx(tx, parent, &ids).await?;
        for (id, sellable) in ids.iter().zip(&product.sellables) {
            self.price_and_activate_tx(tx, *id, product, sellable)
                .await?;
        }
        activate_tx(tx, parent).await?;
        Ok(WrittenProduct {
            id: parent,
            variants,
        })
    }

    /// `sellable` is absent for the parent of a configurable product.
    fn input(
        &self,
        product: &Product,
        sellable: Option<&Sellable>,
        is_variant: bool,
    ) -> CreateAdminProductInput {
        let mut attributes = serde_json::Map::new();
        attributes.insert("season".to_owned(), json!(product.season));
        if let Some(material) = &product.material {
            attributes.insert("material".to_owned(), json!(material));
        }
        let mut options = Vec::new();
        if let Some(sellable) = sellable {
            if let Some(colour) = &sellable.colour {
                attributes.insert("color".to_owned(), json!(colour));
                let label = COLOURS
                    .iter()
                    .find(|(code, _, _)| code == colour)
                    .map_or(colour.as_str(), |(_, label, _)| label);
                options.push((colour.clone(), label.to_owned()));
            }
            if let (Some(axis), Some(size)) = (product.size_axis(), &sellable.size) {
                attributes.insert(axis.to_owned(), json!(size_code(size)));
                options.push((size_code(size), size.clone()));
            }
        }
        let (name, slug) = if is_variant {
            let labels: Vec<_> = options.iter().map(|(_, label)| label.as_str()).collect();
            let codes: Vec<_> = options.iter().map(|(code, _)| code.as_str()).collect();
            (
                format!("{} — {}", product.name, labels.join(" / ")),
                format!("{}-{}", product.slug, codes.join("-")),
            )
        } else {
            (product.name.clone(), product.slug.clone())
        };
        let listed_text = |text: &str| (!is_variant).then(|| text.to_owned());
        let mut attributes_i18n = serde_json::Map::new();
        for (code, text) in [
            ("composition", &product.composition),
            ("care", &product.care),
        ] {
            if !text.is_empty() {
                attributes_i18n.insert(code.to_owned(), json!(text));
            }
        }
        let is_virtual = product.product_type == "virtual";
        let engraved = product.sku == "KPG-ASKG";
        // A variant takes the safety information of its parent.
        let warnings = (!is_variant)
            .then(|| safety_warning(product))
            .flatten()
            .map(|text| json!({ "fr": text }));
        CreateAdminProductInput {
            sku: sellable.map_or_else(|| product.sku.clone(), |s| s.sku.clone()),
            product_type: Some(if is_variant {
                "simple".to_owned()
            } else {
                product.product_type.clone()
            }),
            attribute_set_id: self.baseline.default_attribute_set_id,
            tax_class_id: if product.reduced_vat {
                self.tax_reduced
            } else {
                self.tax_standard
            },
            status: "draft".to_owned(),
            visibility: if is_variant {
                "not_visible"
            } else {
                "catalog_search"
            }
            .to_owned(),
            weight_grams: product.weight_grams.filter(|_| sellable.is_some()),
            unit_measure: product.unit.as_ref().map(|(measure, _)| measure.clone()),
            unit_quantity: product.unit.as_ref().map(|(_, quantity)| *quantity),
            rapidly_perishable: false,
            is_withdrawal_excluded: engraved,
            withdrawal_exclusion_reason: engraved.then(|| WITHDRAWAL_EXCLUSION_REASON.to_owned()),
            gpsr_manufacturer: (!is_variant).then(|| {
                json!({
                    "name": "Atelier Kopang Demo SAS",
                    "address": "12 rue de la République, 69002 Lyon, France",
                    "email": "gpsr@kopang-demo.invalid",
                    "url": "https://kopang-demo.invalid/gpsr"
                })
            }),
            gpsr_eu_responsible: (!is_variant).then(|| {
                json!({
                    "name": "Atelier Kopang Demo SAS (UE)",
                    "address": "12 rue de la République, 69002 Lyon, France",
                    "email": "compliance@kopang-demo.invalid"
                })
            }),
            gpsr_safety_warnings_i18n: warnings,
            attributes: serde_json::Value::Object(attributes),
            channels: vec![ProductChannelInput {
                channel_id: self.baseline.channel_id,
                is_enabled: true,
            }],
            translations: vec![ProductTranslationInput {
                store_id: self.baseline.store_id,
                name,
                slug,
                short_description: listed_text(&product.short_description),
                description: listed_text(&format!("<p>{}</p>", product.description)),
                meta_title: None,
                meta_description: listed_text(&product.short_description),
                attributes_i18n: serde_json::Value::Object(attributes_i18n),
            }],
            category_ids: self
                .categories
                .get(&product.category)
                .filter(|_| !is_variant)
                .copied()
                .into_iter()
                .collect(),
            inventory: sellable.map(|sellable| ProductInventoryInput {
                quantity: sellable.stock,
                manage_stock: !is_virtual,
                allow_backorder: false,
                low_stock_threshold: None,
            }),
            initial_price: None,
        }
    }

    async fn price_and_activate_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
        product: &Product,
        sellable: &Sellable,
    ) -> Result<(), GelyanError> {
        let prices =
            std::iter::once((Decimal::ONE, sellable.price)).chain(sellable.tiers.iter().copied());
        for (min_qty, price) in prices {
            create_product_price_tx(
                tx,
                id,
                &CreateProductPriceInput {
                    channel_id: self.baseline.channel_id,
                    customer_group_id: None,
                    min_qty,
                    currency_code: CurrencyCode::EUR,
                    tax_included: true,
                    price,
                    valid_from: self.days_ago(product.published_days_ago),
                    valid_to: None,
                    close_overlapping_open: false,
                },
            )
            .await?;
        }
        for promotion in &sellable.promotions {
            create_product_promotion_tx(
                tx,
                id,
                &CreateProductPromotionInput {
                    channel_id: self.baseline.channel_id,
                    customer_group_id: None,
                    currency_code: CurrencyCode::EUR,
                    tax_included: true,
                    promotional_price: promotion.price,
                    valid_from: self.days_ago(promotion.from_days_ago),
                    valid_to: promotion.to_days_ago.map(|days| self.days_ago(days)),
                },
            )
            .await?;
        }
        activate_tx(tx, id).await
    }

    /// The services date every publication and recorded price at the installation. A demo shop
    /// needs a past: the price actually charged since each product appeared, and that date.
    async fn back_date_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        products: &[Product],
        written: &WrittenCatalog,
    ) -> Result<(), GelyanError> {
        let (mut published_ids, mut published_at) = (Vec::new(), Vec::new());
        let (mut ids, mut prices, mut recorded_at) = (Vec::new(), Vec::new(), Vec::new());
        for product in products {
            let Some(entry) = written.products.get(&product.sku) else {
                continue;
            };
            let published = self.days_ago(product.published_days_ago);
            published_ids.push(entry.id);
            published_at.push(published);
            let sold: Vec<Uuid> = if product.is_configurable() {
                entry.variants.iter().map(|(_, id)| *id).collect()
            } else {
                vec![entry.id]
            };
            for (id, sellable) in sold.into_iter().zip(&product.sellables) {
                if product.is_configurable() {
                    published_ids.push(id);
                    published_at.push(published);
                }
                let mut record = |price: Decimal, at: OffsetDateTime| {
                    ids.push(id);
                    prices.push(price);
                    recorded_at.push(at);
                };
                record(sellable.price, published);
                for promotion in &sellable.promotions {
                    record(promotion.price, self.days_ago(promotion.from_days_ago));
                    if let Some(end) = promotion.to_days_ago {
                        record(sellable.price, self.days_ago(end));
                    }
                }
            }
        }
        sqlx::query(
            "INSERT INTO price_history
                 (product_id, channel_id, currency_code, tax_included, effective_price, recorded_at)
             SELECT t.product_id, $4, 'EUR', TRUE, t.price, t.recorded_at
             FROM UNNEST($1::uuid[], $2::numeric[], $3::timestamptz[])
                  AS t(product_id, price, recorded_at)
             ORDER BY t.recorded_at",
        )
        .bind(&ids)
        .bind(&prices)
        .bind(&recorded_at)
        .bind(self.baseline.channel_id)
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
        sqlx::query(
            "UPDATE product_publications p SET offered = tstzrange(t.published_at, NULL, '[)')
             FROM UNNEST($1::uuid[], $2::timestamptz[]) AS t(product_id, published_at)
             WHERE p.product_id = t.product_id AND p.channel_id = $3",
        )
        .bind(&published_ids)
        .bind(&published_at)
        .bind(self.baseline.channel_id)
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
        Ok(())
    }
}

async fn activate_tx(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<(), GelyanError> {
    update_admin_product_tx(
        tx,
        id,
        &UpdateAdminProductInput {
            status: Some("active".to_owned()),
            ..UpdateAdminProductInput::default()
        },
    )
    .await
}

/// Safety warning of the product family (GPSR). Books and the online workshop have none.
fn safety_warning(product: &Product) -> Option<&'static str> {
    let category = product.category.as_str();
    Some(match product.sku.as_str() {
        "KPG-BOUGIE" => {
            "Ne laissez jamais une bougie allumée sans surveillance. Tenez-la hors de portée des enfants et des animaux, à plus de 30 cm de tout objet inflammable. Le pot chauffe : attendez qu’il refroidisse avant de le déplacer."
        }
        "KPG-VOKS" => {
            "Tenez hors de portée des enfants. Ne pas avaler. Un chiffon imprégné d’huile de lin peut s’enflammer seul : faites-le sécher à plat, dehors, avant de le jeter."
        }
        "KPG-VASK" => {
            "Tenez hors de portée des enfants. Ne pas avaler. En cas de contact avec les yeux, rincez abondamment à l’eau."
        }
        "KPG-STEINP" | "KPG-SEDER" => {
            "Ce n’est pas un jouet. Tenez hors de portée des enfants de moins de 3 ans. Évitez de respirer la poussière au ponçage."
        }
        "KPG-LEIRE" => {
            "Un grès ébréché peut couper : ne l’utilisez plus. Le contenu et l’anse peuvent être brûlants."
        }
        _ if category == "maison/editions" => return None,
        _ if category.ends_with("/chaussures") => {
            "La semelle peut glisser sur un sol mouillé, verglacé ou gras. Tenez le cuir et la toile éloignés d’une source de chaleur."
        }
        _ if product.composition.contains("ciré") => {
            "La toile cirée est inflammable : tenez-la éloignée des flammes et des sources de chaleur. La cire peut marquer un tissu clair."
        }
        _ if product.material.as_deref() == Some("cuir") => {
            "Le cuir teint peut déteindre sur un tissu clair ou humide. Tenez-le éloigné d’une source de chaleur."
        }
        _ if category.starts_with("maison/") => {
            "Tenez éloigné des flammes et des plaques de cuisson."
        }
        _ => {
            "Tenez éloigné des flammes et des sources de chaleur. Suivez les conseils d’entretien de la description."
        }
    })
}
