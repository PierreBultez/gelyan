//! Store-wide swatch configuration (`core_catalog_swatches`), swatch value normalization,
//! and server-side swatch visual resolution (`docs/specs/configurable-products-and-swatches.md` §3).

use std::collections::{BTreeMap, HashMap};

use gelyan_ext::MediaImageVariant;
use gelyan_types::{
    ConfigFieldSchemaWithMetadata, ConfigFieldType, ConfigI18nText, ConfigSectionCategory,
    ConfigSectionSchema, ConfigSectionSchemaWithMetadata, ConfigSelectOptionWithMetadata,
    GelyanError, ScopeLevel,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::media::validate_storage_key;

/// Module identifier for store-wide swatch display settings in `config_values`.
pub const SWATCHES_MODULE_ID: &str = "core_catalog_swatches";

pub const CONFIG_SWATCH_SHOW_OOS: &str = "show_out_of_stock_variants";
pub const CONFIG_SWATCH_SHOW_IN_LIST: &str = "show_swatches_in_product_list";
pub const CONFIG_SWATCH_PER_PRODUCT: &str = "swatches_per_product";
pub const CONFIG_SWATCH_SHOW_TOOLTIP: &str = "show_swatch_tooltip";
pub const CONFIG_SWATCH_GALLERY_STRATEGY: &str = "gallery_switch_strategy";
pub const CONFIG_SWATCH_CART_THUMBNAIL_SOURCE: &str = "cart_thumbnail_source";

/// Gallery update behavior when a shopper selects a variant on a product page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GallerySwitchStrategy {
    #[default]
    Replace,
    Prepend,
}

impl GallerySwitchStrategy {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Replace => "replace",
            Self::Prepend => "prepend",
        }
    }
}

/// Thumbnail source for variant lines in the cart and checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CartThumbnailSource {
    #[default]
    Variant,
    Parent,
}

impl CartThumbnailSource {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Variant => "variant",
            Self::Parent => "parent",
        }
    }
}

/// Effective store-wide swatch settings resolved from `config_values`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreSwatchSettings {
    pub show_out_of_stock_variants: bool,
    pub show_swatches_in_product_list: bool,
    pub swatches_per_product: u32,
    pub show_swatch_tooltip: bool,
    pub gallery_switch_strategy: GallerySwitchStrategy,
    pub cart_thumbnail_source: CartThumbnailSource,
}

impl Default for StoreSwatchSettings {
    fn default() -> Self {
        Self {
            show_out_of_stock_variants: true,
            show_swatches_in_product_list: true,
            swatches_per_product: 16,
            show_swatch_tooltip: true,
            gallery_switch_strategy: GallerySwitchStrategy::Replace,
            cart_thumbnail_source: CartThumbnailSource::Variant,
        }
    }
}

/// Declarative configuration schema for `core_catalog_swatches`.
#[must_use]
pub fn core_catalog_swatches_config_section() -> ConfigSectionSchema {
    core_catalog_swatches_config_section_with_metadata().into()
}

/// Declarative configuration schema with full `fr-FR` localization metadata.
#[must_use]
pub fn core_catalog_swatches_config_section_with_metadata() -> ConfigSectionSchemaWithMetadata {
    let fr = |label: &str, desc: Option<&str>| {
        BTreeMap::from([("fr-FR".to_owned(), ConfigI18nText::new(label, desc))])
    };
    ConfigSectionSchemaWithMetadata {
        module_id: SWATCHES_MODULE_ID.to_owned(),
        section_id: "swatches".to_owned(),
        label: "Variant Swatches & Gallery".to_owned(),
        description: Some(
            "Store-wide behavior for variant swatches on product cards, product pages, and cart thumbnails."
                .to_owned(),
        ),
        scope_level: ScopeLevel::Store,
        category: ConfigSectionCategory::Store,
        order: 30,
        i18n: fr(
            "Nuanciers et variantes",
            Some("Affichage des pastilles de variantes sur les cartes produits, fiches produits et paniers."),
        ),
        fields: vec![
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_SWATCH_SHOW_OOS.to_owned(),
                label: "Show out-of-stock variant options".to_owned(),
                description: Some(
                    "When enabled, out-of-stock options remain visible and are shown crossed out; when disabled, options with no in-stock variants are hidden."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Boolean,
                required: false,
                default_value: Some(json!(true)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Afficher les variantes en rupture de stock",
                    Some("Si activé, les options épuisées restent visibles et barrées ; sinon, elles sont masquées."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_SWATCH_SHOW_IN_LIST.to_owned(),
                label: "Show swatches on product cards".to_owned(),
                description: Some(
                    "Master switch controlling swatch chips on home, category, and search product cards."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Boolean,
                required: false,
                default_value: Some(json!(true)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Afficher les pastilles sur les cartes produits",
                    Some("Active l'affichage des pastilles de variantes dans les listes, catégories et résultats de recherche."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_SWATCH_PER_PRODUCT.to_owned(),
                label: "Maximum swatches per product card".to_owned(),
                description: Some(
                    "Maximum number of swatch chips displayed on a product card before showing a +N overflow indicator."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Integer,
                required: false,
                default_value: Some(json!(16)),
                options: Vec::new(),
                min: Some(1),
                max: Some(32),
                advanced: false,
                unit: None,
                i18n: fr(
                    "Nombre maximal de pastilles par carte produit",
                    Some("Au-delà de ce seuil (1 à 32), un indicateur « +N » est affiché."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_SWATCH_SHOW_TOOLTIP.to_owned(),
                label: "Show swatch hover/focus preview tooltip".to_owned(),
                description: Some(
                    "Display an enlarged label and texture/color preview tooltip when hovering or focusing visual swatches."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Boolean,
                required: false,
                default_value: Some(json!(true)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Afficher l'infobulle d'aperçu au survol",
                    Some("Affiche le libellé et un aperçu agrandi de la couleur ou texture au survol et au focus clavier."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_SWATCH_GALLERY_STRATEGY.to_owned(),
                label: "Gallery switch strategy".to_owned(),
                description: Some(
                    "Controls whether selecting a variant replaces the product page gallery or prepends variant images before parent images."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Select,
                required: true,
                default_value: Some(json!("replace")),
                options: vec![
                    ConfigSelectOptionWithMetadata {
                        value: "replace".to_owned(),
                        label: "Replace parent gallery".to_owned(),
                        i18n: fr(
                            "Remplacer la galerie du produit parent",
                            Some("Affiche uniquement les visuels de la variante sélectionnée (repli sur le parent si vide)."),
                        ),
                    },
                    ConfigSelectOptionWithMetadata {
                        value: "prepend".to_owned(),
                        label: "Prepend before parent gallery".to_owned(),
                        i18n: fr(
                            "Placer avant la galerie du produit parent",
                            Some("Affiche les visuels de la variante suivis de ceux du produit parent."),
                        ),
                    },
                ],
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Stratégie de mise à jour de la galerie",
                    Some("Détermine comment les photos de la variante remplacent ou complètent celles du produit parent."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_SWATCH_CART_THUMBNAIL_SOURCE.to_owned(),
                label: "Cart and checkout thumbnail source".to_owned(),
                description: Some(
                    "Select whether variant lines in the cart and checkout show the variant's main image or the parent product's main image (with automatic fallback)."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Select,
                required: true,
                default_value: Some(json!("variant")),
                options: vec![
                    ConfigSelectOptionWithMetadata {
                        value: "variant".to_owned(),
                        label: "Variant image (fallback to parent)".to_owned(),
                        i18n: fr(
                            "Image de la variante (repli sur le parent)",
                            Some("Affiche la photo de la variante sélectionnée, ou celle du parent si elle est absente."),
                        ),
                    },
                    ConfigSelectOptionWithMetadata {
                        value: "parent".to_owned(),
                        label: "Parent image (fallback to variant)".to_owned(),
                        i18n: fr(
                            "Image du produit parent (repli sur la variante)",
                            Some("Affiche toujours la photo du produit parent, ou celle de la variante si le parent n'en a pas."),
                        ),
                    },
                ],
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Source de la miniature dans le panier",
                    Some("Choisissez la photo affichée pour les lignes de variantes dans le panier et le tunnel de commande."),
                ),
            },
        ],
    }
}

/// Resolve `core_catalog_swatches` for `(channel_id, store_id)` using a connection pool.
pub async fn load_store_swatch_settings(
    pool: &PgPool,
    channel_id: Uuid,
    store_id: Uuid,
) -> Result<StoreSwatchSettings, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT scope_type, path, value_json
        FROM config_values
        WHERE module_id = 'core_catalog_swatches'
          AND (
              (scope_type = 'global' AND scope_id IS NULL)
              OR (scope_type = 'channel' AND scope_id = $1)
              OR (scope_type = 'store' AND scope_id = $2)
          )
        "#,
        channel_id,
        store_id,
    )
    .fetch_all(pool)
    .await
    .map_err(|err| GelyanError::Internal {
        message: format!("failed to load swatch configuration: {err}"),
    })?;

    Ok(resolve_swatch_settings_from_rows(
        rows.into_iter()
            .map(|r| (r.scope_type, r.path, r.value_json)),
    ))
}

/// Resolve `core_catalog_swatches` inside an active transaction.
pub async fn load_store_swatch_settings_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
    store_id: Uuid,
) -> Result<StoreSwatchSettings, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT scope_type, path, value_json
        FROM config_values
        WHERE module_id = 'core_catalog_swatches'
          AND (
              (scope_type = 'global' AND scope_id IS NULL)
              OR (scope_type = 'channel' AND scope_id = $1)
              OR (scope_type = 'store' AND scope_id = $2)
          )
        "#,
        channel_id,
        store_id,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| GelyanError::Internal {
        message: format!("failed to load swatch configuration: {err}"),
    })?;

    Ok(resolve_swatch_settings_from_rows(
        rows.into_iter()
            .map(|r| (r.scope_type, r.path, r.value_json)),
    ))
}

fn resolve_swatch_settings_from_rows(
    rows: impl IntoIterator<Item = (String, String, Option<serde_json::Value>)>,
) -> StoreSwatchSettings {
    let mut by_scope: HashMap<(String, String), serde_json::Value> = HashMap::new();
    for (scope_type, path, value_json) in rows {
        if let Some(val) = value_json {
            by_scope.insert((scope_type, path), val);
        }
    }

    let lookup = |path: &str| -> Option<&serde_json::Value> {
        by_scope
            .get(&("store".to_owned(), path.to_owned()))
            .or_else(|| by_scope.get(&("channel".to_owned(), path.to_owned())))
            .or_else(|| by_scope.get(&("global".to_owned(), path.to_owned())))
    };

    let defaults = StoreSwatchSettings::default();

    let show_out_of_stock_variants = lookup(CONFIG_SWATCH_SHOW_OOS)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(defaults.show_out_of_stock_variants);

    let show_swatches_in_product_list = lookup(CONFIG_SWATCH_SHOW_IN_LIST)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(defaults.show_swatches_in_product_list);

    let swatches_per_product = lookup(CONFIG_SWATCH_PER_PRODUCT)
        .and_then(serde_json::Value::as_i64)
        .and_then(|v| u32::try_from(v).ok())
        .map(|v| v.clamp(1, 32))
        .unwrap_or(defaults.swatches_per_product);

    let show_swatch_tooltip = lookup(CONFIG_SWATCH_SHOW_TOOLTIP)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(defaults.show_swatch_tooltip);

    let gallery_switch_strategy =
        match lookup(CONFIG_SWATCH_GALLERY_STRATEGY).and_then(serde_json::Value::as_str) {
            Some("prepend") => GallerySwitchStrategy::Prepend,
            _ => GallerySwitchStrategy::Replace,
        };

    let cart_thumbnail_source =
        match lookup(CONFIG_SWATCH_CART_THUMBNAIL_SOURCE).and_then(serde_json::Value::as_str) {
            Some("parent") => CartThumbnailSource::Parent,
            _ => CartThumbnailSource::Variant,
        };

    StoreSwatchSettings {
        show_out_of_stock_variants,
        show_swatches_in_product_list,
        swatches_per_product,
        show_swatch_tooltip,
        gallery_switch_strategy,
        cart_thumbnail_source,
    }
}

/// Server-resolved swatch visual representation (`docs/specs/configurable-products-and-swatches.md` §3.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontSwatchVisual {
    /// `"dropdown" | "text" | "color" | "image" | "product_image"`
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hex: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub image_variants: Vec<MediaImageVariant>,
}

/// Deterministic server-side swatch visual resolution priority (§3.2).
#[must_use]
pub fn resolve_swatch_visual(
    display_mode: &str,
    use_product_image_for_swatch: bool,
    swatch_type: &str,
    swatch_value: Option<&str>,
    swatch_image_variants: &[MediaImageVariant],
    localized_label: &str,
    fallback_product_image: Option<(&str, &[MediaImageVariant])>,
) -> StorefrontSwatchVisual {
    if display_mode == "dropdown" {
        return StorefrontSwatchVisual {
            kind: "dropdown".to_owned(),
            text: Some(localized_label.to_owned()),
            hex: None,
            image_url: None,
            image_variants: Vec::new(),
        };
    }

    if display_mode == "text_swatch" {
        let text = swatch_value
            .filter(|_| swatch_type == "text")
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or(localized_label);
        return StorefrontSwatchVisual {
            kind: "text".to_owned(),
            text: Some(text.to_owned()),
            hex: None,
            image_url: None,
            image_variants: Vec::new(),
        };
    }

    // display_mode == "visual_swatch"
    if swatch_type == "image"
        && let Some(key) = swatch_value.map(str::trim).filter(|v| !v.is_empty())
    {
        return StorefrontSwatchVisual {
            kind: "image".to_owned(),
            text: None,
            hex: None,
            image_url: Some(format!("/media/{key}")),
            image_variants: swatch_image_variants.to_vec(),
        };
    }

    if swatch_type == "color"
        && let Some(hex) = swatch_value.map(str::trim).filter(|v| !v.is_empty())
    {
        return StorefrontSwatchVisual {
            kind: "color".to_owned(),
            text: None,
            hex: Some(hex.to_owned()),
            image_url: None,
            image_variants: Vec::new(),
        };
    }

    if use_product_image_for_swatch && let Some((url, variants)) = fallback_product_image {
        return StorefrontSwatchVisual {
            kind: "product_image".to_owned(),
            text: None,
            hex: None,
            image_url: Some(url.to_owned()),
            image_variants: variants.to_vec(),
        };
    }

    StorefrontSwatchVisual {
        kind: "text".to_owned(),
        text: Some(localized_label.to_owned()),
        hex: None,
        image_url: None,
        image_variants: Vec::new(),
    }
}

/// Normalize `#RGB` or `#RRGGBB` into lowercase 6-digit `#rrggbb`.
pub fn normalize_swatch_hex_color(raw: &str) -> Result<String, GelyanError> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').ok_or_else(|| {
        validation_err(
            "swatch_value",
            "color swatch value must start with '#' (#RGB or #RRGGBB)",
        )
    })?;

    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(validation_err(
            "swatch_value",
            "color swatch value must contain only hexadecimal digits",
        ));
    }

    match hex.len() {
        3 => {
            let mut out = String::with_capacity(7);
            out.push('#');
            for ch in hex.chars() {
                let lower = ch.to_ascii_lowercase();
                out.push(lower);
                out.push(lower);
            }
            Ok(out)
        }
        6 => Ok(format!("#{}", hex.to_ascii_lowercase())),
        _ => Err(validation_err(
            "swatch_value",
            "color swatch value must be #RGB or #RRGGBB",
        )),
    }
}

/// Validate and normalize `swatch_value` according to `swatch_type` (§2.2).
pub fn normalize_swatch_option_value(
    swatch_type: &str,
    swatch_value: Option<&str>,
) -> Result<Option<String>, GelyanError> {
    let trimmed = swatch_value.map(str::trim).filter(|s| !s.is_empty());
    let Some(val) = trimmed else {
        return Ok(None);
    };

    match swatch_type {
        "color" => normalize_swatch_hex_color(val).map(Some),
        "image" => {
            validate_storage_key(val)?;
            if !val.starts_with("swatches/") || !val.ends_with(".webp") {
                return Err(validation_err(
                    "swatch_value",
                    "image swatch value must be a valid swatches/{attribute_id}/{option_id}.webp storage key",
                ));
            }
            Ok(Some(val.to_owned()))
        }
        "text" => {
            let char_count = val.chars().count();
            if !(1..=16).contains(&char_count) {
                return Err(validation_err(
                    "swatch_value",
                    "text swatch value must be between 1 and 16 characters",
                ));
            }
            Ok(Some(val.to_owned()))
        }
        _ => Err(validation_err(
            "swatch_type",
            "swatch_type must be one of: text, color, image",
        )),
    }
}

fn validation_err(field: &str, msg: &str) -> GelyanError {
    let mut fields = BTreeMap::new();
    fields.insert(field.to_owned(), vec![msg.to_owned()]);
    GelyanError::Validation {
        code: "invalid_swatch_value".to_owned(),
        message: msg.to_owned(),
        fields,
    }
}
