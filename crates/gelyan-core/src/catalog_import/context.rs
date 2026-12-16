//! Reference data the import resolves file values against (`product-csv-import.md` §3–§4):
//! channels, stores, tax classes, attribute sets, attributes with their options, and the
//! category tree. Loaded once per job run; options and categories created by the import are
//! added to it as they are committed.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use gelyan_types::{CurrencyCode, GelyanError};
use sqlx::PgPool;
use uuid::Uuid;

use super::model::{ExportLanguage, ImportMappings, MappingKind, MappingNeeds};
use crate::invoicing::db_err;

#[derive(Debug, Clone)]
pub struct ChannelRef {
    pub id: Uuid,
    pub code: String,
    pub currency: CurrencyCode,
    pub minor_units: u32,
    pub default_tax_included: bool,
    pub timezone: String,
    /// Stores of the channel, default store first.
    pub store_ids: Vec<Uuid>,
}

#[derive(Debug, Clone)]
pub struct StoreRef {
    pub id: Uuid,
    pub code: String,
    pub channel_id: Uuid,
    pub locale: String,
    /// Language part of the locale (`fr` for `fr-FR`): key of `label_i18n` / `alt_i18n`.
    pub language: String,
    pub root_category_id: Option<Uuid>,
    pub is_default: bool,
}

#[derive(Debug, Clone)]
pub struct OptionRef {
    pub code: String,
    /// Language → label.
    pub labels: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct AttributeRef {
    pub id: Uuid,
    pub code: String,
    pub data_type: String,
    pub is_translatable: bool,
    pub is_variant_axis: bool,
    pub is_required: bool,
    pub options: Vec<OptionRef>,
}

impl AttributeRef {
    /// Option code for a label: label in the export language first, then the code (§3.8).
    #[must_use]
    pub fn find_option(&self, label: &str, language: ExportLanguage) -> Option<&str> {
        let wanted = label.trim();
        let lang = language.code();
        self.options
            .iter()
            .find(|o| {
                o.labels
                    .get(lang)
                    .is_some_and(|l| l.trim().eq_ignore_ascii_case(wanted) || l.trim() == wanted)
            })
            .or_else(|| self.options.iter().find(|o| o.code == wanted))
            .or_else(|| {
                // Lower-case comparison of non-ASCII labels (`Écru` / `écru`).
                let lower = wanted.to_lowercase();
                self.options.iter().find(|o| {
                    o.labels
                        .get(lang)
                        .is_some_and(|l| l.trim().to_lowercase() == lower)
                })
            })
            .map(|o| o.code.as_str())
    }

    #[must_use]
    pub fn has_option_code(&self, code: &str) -> bool {
        self.options.iter().any(|o| o.code == code)
    }
}

#[derive(Debug, Clone)]
pub struct AttributeSetRef {
    pub id: Uuid,
    pub code: String,
    pub attribute_ids: BTreeSet<Uuid>,
}

#[derive(Debug, Clone)]
pub struct TaxClassRef {
    pub id: Uuid,
    pub code: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct CategoryNode {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    /// Store → name.
    pub names: BTreeMap<Uuid, String>,
    pub slugs: BTreeMap<Uuid, String>,
}

/// Snapshot of the reference data.
#[derive(Debug, Clone, Default)]
pub struct ImportContext {
    pub channels: BTreeMap<Uuid, ChannelRef>,
    pub stores: BTreeMap<Uuid, StoreRef>,
    pub tax_classes: Vec<TaxClassRef>,
    pub attribute_sets: Vec<AttributeSetRef>,
    pub attributes: BTreeMap<String, AttributeRef>,
    pub categories: HashMap<Uuid, CategoryNode>,
    pub children: HashMap<Uuid, Vec<Uuid>>,
    /// Consumer VAT rate of each (product tax class, channel), through the VAT engine: used to
    /// compare amounts recorded on different tax bases (special price vs kept price).
    pub vat_rates: HashMap<(Uuid, Uuid), rust_decimal::Decimal>,
}

impl ImportContext {
    pub async fn load(pool: &PgPool) -> Result<Self, GelyanError> {
        let mut ctx = Self::default();

        let channels = sqlx::query!(
            r#"
            SELECT ch.id, ch.code, ch.base_currency, ch.default_tax_included,
                   le.timezone, c.minor_units
            FROM channels ch
            JOIN legal_entities le ON le.id = ch.legal_entity_id
            JOIN currencies c ON c.code = ch.base_currency
            ORDER BY ch.code
            "#
        )
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
        for ch in channels {
            let currency = CurrencyCode::parse(ch.base_currency.trim()).map_err(|_| {
                GelyanError::Internal {
                    message: "invalid channel currency".to_owned(),
                }
            })?;
            ctx.channels.insert(
                ch.id,
                ChannelRef {
                    id: ch.id,
                    code: ch.code,
                    currency,
                    minor_units: u32::try_from(ch.minor_units).unwrap_or(2),
                    default_tax_included: ch.default_tax_included,
                    timezone: ch.timezone,
                    store_ids: Vec::new(),
                },
            );
        }

        let stores = sqlx::query!(
            r#"
            SELECT id, code, channel_id, locale, root_category_id, is_default
            FROM stores
            ORDER BY is_default DESC, code
            "#
        )
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
        for st in stores {
            let language = st
                .locale
                .split(['-', '_'])
                .next()
                .unwrap_or("fr")
                .to_ascii_lowercase();
            if let Some(ch) = ctx.channels.get_mut(&st.channel_id) {
                ch.store_ids.push(st.id);
            }
            ctx.stores.insert(
                st.id,
                StoreRef {
                    id: st.id,
                    code: st.code,
                    channel_id: st.channel_id,
                    locale: st.locale,
                    language,
                    root_category_id: st.root_category_id,
                    is_default: st.is_default,
                },
            );
        }

        ctx.tax_classes = sqlx::query!(
            "SELECT id, code, name FROM tax_classes WHERE class_type = 'product' ORDER BY code"
        )
        .fetch_all(pool)
        .await
        .map_err(db_err)?
        .into_iter()
        .map(|r| TaxClassRef {
            id: r.id,
            code: r.code,
            name: r.name,
        })
        .collect();

        let sets = sqlx::query!("SELECT id, code FROM attribute_sets ORDER BY code")
            .fetch_all(pool)
            .await
            .map_err(db_err)?;
        let items = sqlx::query!("SELECT attribute_set_id, attribute_id FROM attribute_set_items")
            .fetch_all(pool)
            .await
            .map_err(db_err)?;
        let mut by_set: HashMap<Uuid, BTreeSet<Uuid>> = HashMap::new();
        for it in items {
            by_set
                .entry(it.attribute_set_id)
                .or_default()
                .insert(it.attribute_id);
        }
        ctx.attribute_sets = sets
            .into_iter()
            .map(|s| AttributeSetRef {
                attribute_ids: by_set.remove(&s.id).unwrap_or_default(),
                id: s.id,
                code: s.code,
            })
            .collect();

        let attrs = sqlx::query!(
            r#"
            SELECT id, code, data_type, is_translatable, is_variant_axis, is_required
            FROM attribute_definitions
            "#
        )
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
        let options = sqlx::query!(
            "SELECT attribute_id, code, label_i18n FROM attribute_options ORDER BY sort_order, code"
        )
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
        let mut opts_by_attr: HashMap<Uuid, Vec<OptionRef>> = HashMap::new();
        for o in options {
            opts_by_attr
                .entry(o.attribute_id)
                .or_default()
                .push(OptionRef {
                    code: o.code,
                    labels: labels_of(&o.label_i18n),
                });
        }
        for a in attrs {
            ctx.attributes.insert(
                a.code.clone(),
                AttributeRef {
                    options: opts_by_attr.remove(&a.id).unwrap_or_default(),
                    id: a.id,
                    code: a.code,
                    data_type: a.data_type,
                    is_translatable: a.is_translatable,
                    is_variant_axis: a.is_variant_axis,
                    is_required: a.is_required,
                },
            );
        }

        let cats = sqlx::query!("SELECT id, parent_id FROM categories ORDER BY position, id")
            .fetch_all(pool)
            .await
            .map_err(db_err)?;
        for c in cats {
            if let Some(parent) = c.parent_id {
                ctx.children.entry(parent).or_default().push(c.id);
            }
            ctx.categories.insert(
                c.id,
                CategoryNode {
                    id: c.id,
                    parent_id: c.parent_id,
                    names: BTreeMap::new(),
                    slugs: BTreeMap::new(),
                },
            );
        }
        let trs =
            sqlx::query!("SELECT category_id, store_id, name, slug FROM category_translations")
                .fetch_all(pool)
                .await
                .map_err(db_err)?;
        for t in trs {
            if let Some(node) = ctx.categories.get_mut(&t.category_id) {
                node.names.insert(t.store_id, t.name);
                node.slugs.insert(t.store_id, t.slug);
            }
        }
        let mut tx = pool.begin().await.map_err(db_err)?;
        for class in &ctx.tax_classes {
            for ch in ctx.channels.keys() {
                if let Ok(rate) = crate::pricing::resolve_channel_default_vat_rate_for_class_tx(
                    &mut tx, class.id, *ch,
                )
                .await
                {
                    ctx.vat_rates.insert((class.id, *ch), rate);
                }
            }
        }
        tx.rollback().await.map_err(db_err)?;
        Ok(ctx)
    }

    #[must_use]
    pub fn channel_by_code(&self, code: &str) -> Option<&ChannelRef> {
        self.channels.values().find(|c| c.code == code)
    }

    #[must_use]
    pub fn store_by_code(&self, code: &str) -> Option<&StoreRef> {
        self.stores.values().find(|s| s.code == code)
    }

    #[must_use]
    pub fn attribute_set(&self, id: Uuid) -> Option<&AttributeSetRef> {
        self.attribute_sets.iter().find(|s| s.id == id)
    }

    /// Distinct root categories used by the stores.
    #[must_use]
    pub fn store_roots(&self) -> BTreeSet<Uuid> {
        self.stores
            .values()
            .filter_map(|s| s.root_category_id)
            .collect()
    }

    /// Store whose names are matched for a root (§3.7 "the default store of that root").
    #[must_use]
    pub fn default_store_of_root(&self, root: Uuid) -> Option<&StoreRef> {
        let mut candidates: Vec<&StoreRef> = self
            .stores
            .values()
            .filter(|s| s.root_category_id == Some(root))
            .collect();
        candidates.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.code.cmp(&b.code)));
        candidates.first().copied()
    }

    /// All stores sharing a root category (the names of a created category go to each of them).
    #[must_use]
    pub fn stores_of_root(&self, root: Uuid) -> Vec<&StoreRef> {
        self.stores
            .values()
            .filter(|s| s.root_category_id == Some(root))
            .collect()
    }

    /// Children of `parent` whose name in `store` is `name` (trimmed, case-sensitive, §3.7).
    #[must_use]
    pub fn children_named(&self, parent: Uuid, store: Uuid, name: &str) -> Vec<Uuid> {
        self.children
            .get(&parent)
            .map(|kids| {
                kids.iter()
                    .copied()
                    .filter(|k| {
                        self.categories
                            .get(k)
                            .and_then(|n| n.names.get(&store))
                            .is_some_and(|n| n.trim() == name)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Record a category created by the import.
    pub fn add_category(&mut self, id: Uuid, parent: Uuid, names: BTreeMap<Uuid, String>) {
        self.children.entry(parent).or_default().push(id);
        self.categories.insert(
            id,
            CategoryNode {
                id,
                parent_id: Some(parent),
                names,
                slugs: BTreeMap::new(),
            },
        );
    }

    /// Record an option created by the import.
    pub fn add_option(
        &mut self,
        attribute_code: &str,
        code: String,
        labels: BTreeMap<String, String>,
    ) {
        if let Some(attr) = self.attributes.get_mut(attribute_code)
            && !attr.has_option_code(&code)
        {
            attr.options.push(OptionRef { code, labels });
        }
    }

    /// Prefill the mappings of the values found by the analysis (§4): remembered mapping
    /// first, then the unambiguous match.
    #[must_use]
    pub fn prefill_mappings(&self, needs: &MappingNeeds, saved: &[SavedMapping]) -> ImportMappings {
        let saved_for = |kind: MappingKind, value: &str| {
            saved
                .iter()
                .find(|m| m.kind == kind && m.value == value)
                .map(|m| m.target_id)
        };
        let mut out = ImportMappings::default();
        for value in needs.website.keys() {
            let target = saved_for(MappingKind::Website, value)
                .flatten()
                .filter(|id| self.channels.contains_key(id))
                .or_else(|| self.channel_by_code(value).map(|c| c.id))
                .or_else(|| {
                    (self.channels.len() == 1)
                        .then(|| self.channels.keys().next().copied())
                        .flatten()
                });
            if let Some(id) = target {
                out.website.insert(value.clone(), id);
            }
        }
        for value in needs.store_view.keys() {
            let target = match saved_for(MappingKind::StoreView, value) {
                Some(Some(id)) if self.stores.contains_key(&id) => Some(id),
                Some(None) => None,
                _ => self.store_by_code(value).map(|s| s.id),
            };
            out.store_view.insert(value.clone(), target);
        }
        let roots = self.store_roots();
        for value in needs.category_root.keys() {
            let target = saved_for(MappingKind::CategoryRoot, value)
                .flatten()
                .filter(|id| roots.contains(id))
                .or_else(|| {
                    (roots.len() == 1)
                        .then(|| roots.iter().next().copied())
                        .flatten()
                });
            if let Some(id) = target {
                out.category_root.insert(value.clone(), id);
            }
        }
        for value in needs.tax_class.keys() {
            let lower = value.trim().to_lowercase();
            let target = saved_for(MappingKind::TaxClass, value)
                .flatten()
                .filter(|id| self.tax_classes.iter().any(|t| t.id == *id))
                .or_else(|| {
                    self.tax_classes
                        .iter()
                        .find(|t| t.name.to_lowercase() == lower || t.code.to_lowercase() == lower)
                        .map(|t| t.id)
                })
                .or_else(|| {
                    self.tax_classes
                        .iter()
                        .find(|t| t.code == "product_standard")
                        .map(|t| t.id)
                });
            if let Some(id) = target {
                out.tax_class.insert(value.clone(), id);
            }
        }
        for value in needs.attribute_set.keys() {
            let lower = value.trim().to_lowercase();
            let target = saved_for(MappingKind::AttributeSet, value)
                .flatten()
                .filter(|id| self.attribute_sets.iter().any(|s| s.id == *id))
                .or_else(|| {
                    self.attribute_sets
                        .iter()
                        .find(|s| s.code.to_lowercase() == lower)
                        .map(|s| s.id)
                })
                .or_else(|| (self.attribute_sets.len() == 1).then(|| self.attribute_sets[0].id));
            if let Some(id) = target {
                out.attribute_set.insert(value.clone(), id);
            }
        }
        out
    }

    /// Mapping problems: a required value without a target, or a target that does not exist.
    #[must_use]
    pub fn missing_mappings(
        &self,
        needs: &MappingNeeds,
        mappings: &ImportMappings,
    ) -> Vec<(MappingKind, String)> {
        let mut missing = Vec::new();
        for value in needs.website.keys() {
            if !mappings
                .website
                .get(value)
                .is_some_and(|id| self.channels.contains_key(id))
            {
                missing.push((MappingKind::Website, value.clone()));
            }
        }
        for value in needs.store_view.keys() {
            match mappings.store_view.get(value) {
                Some(None) => {}
                Some(Some(id)) if self.stores.contains_key(id) => {}
                _ => missing.push((MappingKind::StoreView, value.clone())),
            }
        }
        let roots = self.store_roots();
        for value in needs.category_root.keys() {
            if !mappings
                .category_root
                .get(value)
                .is_some_and(|id| roots.contains(id))
            {
                missing.push((MappingKind::CategoryRoot, value.clone()));
            }
        }
        for value in needs.tax_class.keys() {
            if !mappings
                .tax_class
                .get(value)
                .is_some_and(|id| self.tax_classes.iter().any(|t| t.id == *id))
            {
                missing.push((MappingKind::TaxClass, value.clone()));
            }
        }
        for value in needs.attribute_set.keys() {
            if !mappings
                .attribute_set
                .get(value)
                .is_some_and(|id| self.attribute_sets.iter().any(|s| s.id == *id))
            {
                missing.push((MappingKind::AttributeSet, value.clone()));
            }
        }
        missing
    }
}

/// One remembered mapping (`catalog_import_mappings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedMapping {
    pub kind: MappingKind,
    pub value: String,
    pub target_id: Option<Uuid>,
}

pub async fn load_saved_mappings(pool: &PgPool) -> Result<Vec<SavedMapping>, GelyanError> {
    let rows =
        sqlx::query!("SELECT source_kind, source_value, target_id FROM catalog_import_mappings")
            .fetch_all(pool)
            .await
            .map_err(db_err)?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let kind = MappingKind::ALL
                .into_iter()
                .find(|k| k.as_str() == r.source_kind)?;
            Some(SavedMapping {
                kind,
                value: r.source_value,
                target_id: r.target_id,
            })
        })
        .collect())
}

/// Labels by locale key as stored (`fr-FR`), plus by primary language (`fr`) so the export
/// language finds them whichever form the Admin used.
fn labels_of(value: &serde_json::Value) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(o) = value.as_object() else {
        return out;
    };
    for (k, v) in o {
        let Some(label) = v.as_str() else { continue };
        out.insert(k.clone(), label.to_owned());
    }
    for (k, v) in o {
        let Some(label) = v.as_str() else { continue };
        let lang = k.split(['-', '_']).next().unwrap_or(k).to_ascii_lowercase();
        out.entry(lang).or_insert_with(|| label.to_owned());
    }
    out
}
