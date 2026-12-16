//! From a [`ProductPlan`] and the current product to the **desired state** and the list of
//! writes it needs (`product-csv-import.md` §3.3–§3.4, §5). Used identically by the dry-run
//! check and by the apply job, so the check predicts what the import does. A desired state
//! with no write is *unchanged* (§1.3, I2).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use gelyan_types::{CurrencyCode, GelyanError, parse_local_date_midnight_utc, round_currency};
use rust_decimal::Decimal;
use time::OffsetDateTime;
use uuid::Uuid;

use super::context::ImportContext;
use super::existing::{ExistingProduct, ExistingTranslation};
use super::images::{Sha256Digest, SharedImageStore};
use super::magento::{SourceProductType, col, slugify};
use super::model::{ImportOptions, ReportCode, Severity};
use super::plan::{CategoryRequest, OptionToCreate, Patch, ProductPlan, TextPatch, iso_date};
use super::report::{ReportBuffer, ReportEntry, quote};
use super::zip_images::ImageMatch;
use crate::pricing::convert_tax_basis;
use crate::products::ProductInventoryInput;

/// Run-wide inputs.
pub struct ResolveEnv<'a> {
    pub ctx: &'a ImportContext,
    pub options: &'a ImportOptions,
    pub now: OffsetDateTime,
    /// Stores that a source store view is mapped to. Only they carry a per-store status
    /// (§3.4); the other stores of a channel are not described by the file.
    pub mapped_stores: &'a BTreeSet<Uuid>,
}

/// Run-wide state: slugs claimed by earlier SKUs and categories planned for creation.
#[derive(Debug, Default)]
pub struct ResolveState {
    pub slugs: HashMap<(Uuid, String), String>,
    pub planned_categories: BTreeSet<(Uuid, String)>,
    pub archive_missing_reported: bool,
}

/// A category to link: an existing node and the names still to create below it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryResolution {
    pub root: Uuid,
    pub anchor: Uuid,
    pub create: Vec<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesiredTranslation {
    pub store_id: Uuid,
    pub name: String,
    pub slug: String,
    pub short_description: Option<String>,
    pub description: Option<String>,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
    pub attributes_i18n: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesiredPrice {
    pub channel_id: Uuid,
    pub currency: CurrencyCode,
    pub amount: Decimal,
    pub tax_included: bool,
}

/// Regular price of the first channel and the promotion customers will see at check time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewPrice {
    pub channel_id: Uuid,
    pub amount: Decimal,
    pub tax_included: bool,
    /// Promotional price running now (amount, tax basis), new or kept (P14D-027).
    pub promotion: Option<(Decimal, bool)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesiredPromotion {
    pub channel_id: Uuid,
    pub currency: CurrencyCode,
    pub price: Decimal,
    pub tax_included: bool,
    pub valid_from: OffsetDateTime,
    pub valid_to: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesiredImage {
    pub sha: Sha256Digest,
    pub entry_pos: usize,
    pub role: &'static str,
    pub alt: serde_json::Value,
}

/// New role and alt texts of an image the product already holds (same source file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaUpdate {
    pub media_id: Uuid,
    pub role: &'static str,
    pub alt: serde_json::Value,
}

/// Desired state of one product and the writes it needs.
#[derive(Debug, Clone)]
pub struct Desired {
    pub sku: String,
    pub line: u64,
    pub kind: SourceProductType,
    pub existing_id: Option<Uuid>,
    pub existing_status: Option<String>,
    /// Configurable parent the product is already attached to.
    pub parent_id: Option<Uuid>,
    pub attribute_set_id: Uuid,
    pub tax_class_id: Uuid,
    pub visibility: String,
    pub weight_grams: Option<i32>,
    pub attributes: serde_json::Value,
    pub product_changed: bool,
    pub attributes_changed: bool,
    pub channels: Vec<(Uuid, bool)>,
    pub channels_changed: bool,
    pub translations: Vec<DesiredTranslation>,
    pub translations_changed: bool,
    pub categories: Option<Vec<CategoryResolution>>,
    pub categories_changed: bool,
    pub options_to_create: Vec<OptionToCreate>,
    pub prices: Vec<DesiredPrice>,
    pub end_promotions: Vec<Uuid>,
    /// Running promotions that end where a future one starts: (promotion, new end).
    pub cap_promotions: Vec<(Uuid, OffsetDateTime)>,
    pub media_updates: Vec<MediaUpdate>,
    pub promotions: Vec<DesiredPromotion>,
    pub inventory: Option<ProductInventoryInput>,
    pub images: Vec<DesiredImage>,
    /// Try `draft → active` after the writes.
    pub activate: bool,
    /// The file asks to publish the product: it is new, or `product_online` enables it on
    /// at least one scope. Pass 2 publishes a draft configurable only with it (P14D-012).
    pub publish_intent: bool,
    /// Why the product stays a draft (French, for `imported_as_draft`).
    pub blockers: Vec<String>,
    /// Price shown in the check preview (first channel).
    /// First channel price, for the preview.
    pub preview_price: Option<PreviewPrice>,
}

impl Desired {
    #[must_use]
    pub fn is_new(&self) -> bool {
        self.existing_id.is_none()
    }

    #[must_use]
    pub fn has_changes(&self) -> bool {
        self.is_new()
            || self.product_changed
            || self.attributes_changed
            || self.channels_changed
            || self.translations_changed
            || self.categories_changed
            || !self.options_to_create.is_empty()
            || !self.prices.is_empty()
            || !self.end_promotions.is_empty()
            || !self.cap_promotions.is_empty()
            || !self.media_updates.is_empty()
            || !self.promotions.is_empty()
            || self.inventory.is_some()
            || !self.images.is_empty()
            || self.activate
    }
}

struct Rc<'r> {
    sku: &'r str,
    report: &'r mut ReportBuffer,
    errors: bool,
}

impl Rc<'_> {
    fn push(
        &mut self,
        sev: Severity,
        code: ReportCode,
        line: u64,
        column: Option<&str>,
        msg: String,
    ) {
        if sev == Severity::Error {
            self.errors = true;
        }
        self.report.push(ReportEntry::new(
            sev,
            code,
            Some(line),
            Some(self.sku),
            column,
            msg,
        ));
    }
}

/// Resolve a plan. Returns `None` when a row error prevents writing the SKU.
#[allow(clippy::too_many_lines)]
pub fn resolve(
    plan: &ProductPlan,
    existing: Option<&ExistingProduct>,
    env: &ResolveEnv<'_>,
    state: &mut ResolveState,
    images: Option<&SharedImageStore>,
    slugs_in_db: &HashMap<(Uuid, String), String>,
    report: &mut ReportBuffer,
) -> Result<Option<Desired>, GelyanError> {
    if plan.has_errors {
        return Ok(None);
    }
    let ctx = env.ctx;
    let line = plan.line;
    let mut rc = Rc {
        sku: &plan.sku,
        report,
        errors: false,
    };

    let Some(attribute_set_id) = plan
        .attribute_set_id
        .or(existing.map(|e| e.attribute_set_id))
    else {
        return Ok(None);
    };
    let Some(tax_class_id) = plan.tax_class_id.or(existing.map(|e| e.tax_class_id)) else {
        return Ok(None);
    };
    let visibility = plan
        .visibility
        .map(str::to_owned)
        .or_else(|| existing.map(|e| e.visibility.clone()))
        .unwrap_or_else(|| "catalog_search".to_owned());
    let weight_grams = if plan.kind == SourceProductType::Simple {
        plan.weight_grams
            .apply(existing.and_then(|e| e.weight_grams))
    } else {
        None
    };

    // Attribute set change on an existing variant or configurable is refused by the service;
    // the attributes are merged into the current values.
    let mut attributes = existing
        .map(|e| e.attributes.clone())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    if let Some(obj) = attributes.as_object_mut() {
        for (code, patch) in &plan.attributes {
            match patch {
                Patch::Keep => {}
                Patch::Clear => {
                    obj.remove(code);
                }
                Patch::Set(v) => {
                    obj.insert(code.clone(), v.clone());
                }
            }
        }
    }
    let attributes_changed = existing.is_some_and(|e| e.attributes != attributes);
    let product_changed = existing.is_some_and(|e| {
        e.attribute_set_id != attribute_set_id
            || e.tax_class_id != tax_class_id
            || e.visibility != visibility
            || e.weight_grams != weight_grams
    });

    // Channels and their enablement (§3.4)
    let channel_ids: Vec<Uuid> = match &plan.channel_ids {
        Some(ids) => ids.clone(),
        None => existing
            .map(|e| e.channels.keys().copied().collect())
            .unwrap_or_default(),
    };
    let mut channels = Vec::new();
    for ch_id in &channel_ids {
        let Some(ch) = ctx.channels.get(ch_id) else {
            continue;
        };
        let current = existing.and_then(|e| e.channels.get(ch_id).copied());
        let overrides: Vec<bool> = ch
            .store_ids
            .iter()
            .filter_map(|s| plan.online_by_store.get(s).copied())
            .collect();
        let enabled = if plan.online_global.is_none() && overrides.is_empty() {
            current.unwrap_or(true)
        } else {
            let global = plan.online_global.or(current).unwrap_or(true);
            let effective: Vec<bool> = ch
                .store_ids
                .iter()
                .filter(|s| env.mapped_stores.contains(*s))
                .map(|s| plan.online_by_store.get(s).copied().unwrap_or(global))
                .collect();
            if effective.is_empty() {
                global
            } else {
                if effective.iter().any(|b| *b) && effective.iter().any(|b| !*b) {
                    rc.push(
                        Severity::Warning,
                        ReportCode::StoreStatusConflict,
                        line,
                        Some(col::ONLINE),
                        format!(
                            "Les vues magasin du canal {} n'ont pas le même statut : le produit est activé sur ce canal (Gelyan n'a pas de statut par boutique).",
                            quote(&ch.code)
                        ),
                    );
                }
                effective.iter().any(|b| *b)
            }
        };
        channels.push((*ch_id, enabled));
    }
    // An explicit `product_websites` replaces the list: channels it no longer names are
    // disabled (the rows stay, so prices and history are kept).
    let mut dropped_channels = Vec::new();
    if let (Some(listed), Some(e)) = (&plan.channel_ids, existing) {
        for (ch_id, enabled) in &e.channels {
            if !listed.contains(ch_id) && *enabled {
                dropped_channels.push((*ch_id, false));
            }
        }
    }
    let channels_changed = !dropped_channels.is_empty()
        || existing.is_some_and(|e| {
            channels
                .iter()
                .any(|(id, en)| e.channels.get(id) != Some(en))
        });
    if existing.is_none() && channels.is_empty() {
        rc.push(
            Severity::Warning,
            ReportCode::ValueInvalid,
            line,
            Some(col::WEBSITES),
            "Le produit n'est rattaché à aucun canal : il est importé en brouillon, sans prix."
                .to_owned(),
        );
    }

    // Translations of every store of the product's channels
    let mut store_ids: Vec<Uuid> = Vec::new();
    for (ch_id, _) in &channels {
        if let Some(ch) = ctx.channels.get(ch_id) {
            store_ids.extend(ch.store_ids.iter().copied());
        }
    }
    let fallback_name =
        existing.and_then(|e| e.translations.values().next().map(|t| t.name.clone()));
    let mut translations = Vec::new();
    let mut translations_changed = false;
    for store_id in &store_ids {
        let current = existing.and_then(|e| e.translations.get(store_id));
        let patch = plan
            .store_text
            .get(store_id)
            .map_or_else(|| plan.global_text.clone(), |p| p.over(&plan.global_text));
        let Some(tr) =
            desired_translation(*store_id, &patch, current, fallback_name.as_deref(), plan)
        else {
            rc.push(
                Severity::Error,
                ReportCode::ValueInvalid,
                line,
                Some(col::NAME),
                "Le produit n'a pas de nom pour l'une de ses boutiques.".to_owned(),
            );
            continue;
        };
        // Slug conflicts (§3.3 url_key_conflict)
        let key = (*store_id, tr.slug.clone());
        let taken_in_db = slugs_in_db.get(&key).filter(|sku| **sku != plan.sku);
        let taken_in_file = state.slugs.get(&key).filter(|sku| **sku != plan.sku);
        if let Some(other) = taken_in_db.or(taken_in_file) {
            rc.push(
                Severity::Error,
                ReportCode::UrlKeyConflict,
                line,
                Some(col::URL_KEY),
                format!(
                    "La clé d'URL « {} » est déjà utilisée par le produit {} dans la même boutique.",
                    tr.slug,
                    quote(other)
                ),
            );
            continue;
        }
        if current.is_none_or(|c| !same_translation(c, &tr)) {
            translations_changed = true;
        }
        translations.push(tr);
    }

    // Categories (§3.7)
    let mut categories = None;
    let mut categories_changed = false;
    if let Some(requests) = &plan.categories {
        let mut out = Vec::new();
        let mut skipped = false;
        for req in requests {
            if let Some(res) = resolve_category(req, env, state, line, &mut rc) {
                out.push(res);
            } else {
                skipped = true;
            }
        }
        for fragment in &plan.category_fragments {
            if !requests.iter().any(|r| r.comma_alternative.is_some()) {
                rc.push(
                    Severity::Warning,
                    ReportCode::CategoryAmbiguous,
                    line,
                    Some(col::CATEGORIES),
                    format!(
                        "Le chemin {} ne commence pas par une catégorie racine : un nom de catégorie contient probablement une virgule. Renommez-la dans Magento avant d'exporter à nouveau.",
                        quote(fragment)
                    ),
                );
            }
        }
        let desired_ids: BTreeSet<Uuid> = out
            .iter()
            .filter(|r| r.create.is_empty())
            .map(|r| r.anchor)
            .collect();
        categories_changed = out.iter().any(|r| !r.create.is_empty())
            || existing.is_none_or(|e| e.category_ids != desired_ids);
        if existing.is_none() && out.is_empty() {
            categories_changed = false;
        }
        if skipped && existing.is_some() {
            // The list is a replacement: applying it without the skipped paths would
            // silently unlink the product from categories the merchant still wants.
            rc.push(
                Severity::Warning,
                ReportCode::CategoryNotFound,
                line,
                Some(col::CATEGORIES),
                "Une catégorie du fichier est introuvable : les catégories actuelles du produit sont conservées telles quelles.".to_owned(),
            );
            categories_changed = false;
        } else {
            categories = Some(out);
        }
    }

    // Options still missing from the catalogue
    let options_to_create: Vec<OptionToCreate> = plan
        .options_to_create
        .iter()
        .filter(|o| {
            ctx.attributes
                .get(&o.attribute_code)
                .is_some_and(|a| !a.has_option_code(&o.code))
        })
        .cloned()
        .collect();

    // Prices (§3.3)
    let mut prices = Vec::new();
    // Amount and tax basis of the regular price each channel will have.
    let mut effective_price: BTreeMap<Uuid, (Decimal, bool)> = BTreeMap::new();
    if plan.kind != SourceProductType::Configurable {
        for (ch_id, _) in &channels {
            let Some(ch) = ctx.channels.get(ch_id) else {
                continue;
            };
            let current = existing.and_then(|e| e.prices.get(ch_id));
            if let Some(raw) = plan.price {
                let rounded = round_currency(raw, ch.minor_units);
                let amount = if rounded == raw {
                    raw
                } else if env.options.allow_price_rounding {
                    rc.push(
                        Severity::Warning,
                        ReportCode::PriceRounded,
                        line,
                        Some(col::PRICE),
                        format!("Le prix {raw} a été arrondi à {rounded}."),
                    );
                    rounded
                } else {
                    rc.push(
                        Severity::Error,
                        ReportCode::PriceNotExact,
                        line,
                        Some(col::PRICE),
                        format!(
                            "Le prix {raw} a plus de {} décimales. Autorisez l'arrondi des prix dans les options ou corrigez le fichier.",
                            ch.minor_units
                        ),
                    );
                    continue;
                };
                effective_price.insert(*ch_id, (amount, env.options.prices_include_tax));
                let same = current.is_some_and(|c| {
                    c.price == amount
                        && c.tax_included == env.options.prices_include_tax
                        && c.currency == ch.currency.as_str()
                });
                if !same {
                    prices.push(DesiredPrice {
                        channel_id: *ch_id,
                        currency: ch.currency,
                        amount,
                        tax_included: env.options.prices_include_tax,
                    });
                }
            } else if let Some(c) = current {
                effective_price.insert(*ch_id, (c.price, c.tax_included));
            }
        }
    }

    // Special price → promotions (§3.3)
    let mut promotions = Vec::new();
    let mut end_promotions = Vec::new();
    let mut cap_promotions = Vec::new();
    let status_now = existing.map_or("draft", |e| e.status.as_str());
    match &plan.special {
        Patch::Keep => {}
        Patch::Clear => {
            if let Some(e) = existing {
                end_promotions.extend(
                    e.promotions
                        .iter()
                        .filter(|p| channels.iter().any(|(c, _)| *c == p.channel_id))
                        .map(|p| p.id),
                );
            }
        }
        Patch::Set(sp) if plan.kind != SourceProductType::Configurable => {
            for (ch_id, _) in &channels {
                let Some(ch) = ctx.channels.get(ch_id) else {
                    continue;
                };
                let Some((base_amount, base_tax_included)) = effective_price.get(ch_id) else {
                    continue;
                };
                // Compare on the file's tax basis: a kept price may be recorded on the other.
                let file_basis = env.options.prices_include_tax;
                let base = if *base_tax_included == file_basis {
                    Some(*base_amount)
                } else {
                    ctx.vat_rates.get(&(tax_class_id, *ch_id)).map(|rate| {
                        convert_tax_basis(*base_amount, file_basis, *rate, ch.minor_units)
                    })
                };
                let Some(base) = base else {
                    rc.push(
                        Severity::Error,
                        ReportCode::ValueInvalid,
                        line,
                        Some(col::SPECIAL_PRICE),
                        "Le prix actuel est enregistré sur l'autre base fiscale (HT/TTC) et son taux de TVA est introuvable : ajoutez la colonne « price » au fichier.".to_owned(),
                    );
                    continue;
                };
                if sp.price >= base {
                    rc.push(
                        Severity::Warning,
                        ReportCode::SpecialPriceNotLower,
                        line,
                        Some(col::SPECIAL_PRICE),
                        format!(
                            "Le prix spécial {} n'est pas inférieur au prix {} : il n'est pas importé.",
                            sp.price, base
                        ),
                    );
                    continue;
                }
                if round_currency(sp.price, ch.minor_units) != sp.price {
                    rc.push(
                        Severity::Error,
                        ReportCode::PriceNotExact,
                        line,
                        Some(col::SPECIAL_PRICE),
                        format!("Le prix spécial {} a trop de décimales.", sp.price),
                    );
                    continue;
                }
                let start = match sp.from {
                    Some(d) => local_midnight(d, &ch.timezone)?,
                    None => env.now,
                };
                let end = match sp.to {
                    // The period ends at the start of the day after the last one.
                    Some(d) => match d.next_day() {
                        Some(next) => Some(local_midnight(next, &ch.timezone)?),
                        None => {
                            rc.push(
                                Severity::Error,
                                ReportCode::DateInvalid,
                                line,
                                Some(col::SPECIAL_TO),
                                format!("Date de fin hors limites : {d}."),
                            );
                            continue;
                        }
                    },
                    None => None,
                };
                if end.is_some_and(|e| e <= env.now) {
                    rc.push(
                        Severity::Info,
                        ReportCode::SpecialPriceExpired,
                        line,
                        Some(col::SPECIAL_TO),
                        "Le prix spécial est terminé : il n'est pas importé.".to_owned(),
                    );
                    continue;
                }
                let current: Vec<_> = existing
                    .map(|e| {
                        e.promotions
                            .iter()
                            .filter(|p| p.channel_id == *ch_id)
                            .collect()
                    })
                    .unwrap_or_default();
                // A future start is part of the period: moving it is a change. A start that is
                // already past (or implicit) matches any period that has already begun.
                let same = current.iter().any(|p| {
                    p.price == sp.price
                        && p.valid_to == end
                        && p.tax_included == env.options.prices_include_tax
                        && if start > env.now {
                            p.valid_from == start
                        } else {
                            p.valid_from <= env.now
                        }
                });
                if same {
                    continue;
                }
                // Published products cannot start a period in the past (Omnibus evidence):
                // the promotion starts now.
                let valid_from = if status_now == "draft" {
                    start
                } else {
                    start.max(env.now)
                };
                for p in current.iter().filter(|p| {
                    p.valid_to.is_none_or(|t| t > valid_from)
                        && end.is_none_or(|e| p.valid_from < e)
                }) {
                    if valid_from > env.now && p.valid_from <= env.now {
                        // A future offer follows the running one: the running one ends where
                        // the new one starts, so customers never fall back to the full price.
                        // An offer that has not started yet is replaced instead.
                        cap_promotions.push((p.id, valid_from));
                    } else {
                        end_promotions.push(p.id);
                    }
                }
                promotions.push(DesiredPromotion {
                    channel_id: *ch_id,
                    currency: ch.currency,
                    price: sp.price,
                    tax_included: env.options.prices_include_tax,
                    valid_from,
                    valid_to: end,
                });
            }
        }
        Patch::Set(_) => {}
    }

    // Stock (§3.3)
    let mut inventory = None;
    if plan.kind != SourceProductType::Configurable {
        let current = existing.and_then(|e| e.inventory);
        let patch = plan.inventory.clone().unwrap_or_default();
        if current.is_none() || plan.inventory.is_some() {
            let quantity = patch
                .quantity
                .or(current.map(|c| c.quantity))
                .unwrap_or(Decimal::ZERO);
            // Default stock management by type, as the product service creates it: tracked for
            // physical goods, not for virtual ones.
            let default_manage = plan.kind != SourceProductType::Virtual;
            let manage_stock = match patch.manage_stock {
                Some(v) => v.unwrap_or(default_manage),
                None => current.map_or(default_manage, |c| c.manage_stock),
            };
            let allow_backorder = match patch.allow_backorder {
                Some(v) => v.unwrap_or(false),
                None => current.is_some_and(|c| c.allow_backorder),
            };
            let low_stock_threshold = match patch.low_stock_threshold {
                Some(v) => v,
                None => current.and_then(|c| c.low_stock_threshold),
            };
            let reserved = current.map_or(Decimal::ZERO, |c| c.reserved_qty);
            if manage_stock && !allow_backorder && quantity < reserved {
                rc.push(
                    Severity::Error,
                    ReportCode::StockBelowReservations,
                    line,
                    Some(col::QTY),
                    format!(
                        "La quantité {quantity} est inférieure aux {reserved} unités déjà réservées par des commandes en cours."
                    ),
                );
            } else if quantity.is_sign_negative() {
                rc.push(
                    Severity::Error,
                    ReportCode::ValueInvalid,
                    line,
                    Some(col::QTY),
                    "La quantité ne peut pas être négative.".to_owned(),
                );
            } else {
                let changed = current.is_none_or(|c| {
                    c.quantity != quantity
                        || c.manage_stock != manage_stock
                        || c.allow_backorder != allow_backorder
                        || c.low_stock_threshold != low_stock_threshold
                });
                if changed {
                    inventory = Some(ProductInventoryInput {
                        quantity,
                        manage_stock,
                        allow_backorder,
                        low_stock_threshold,
                    });
                }
            }
        }
    }

    // Images (§5)
    let mut desired_images = Vec::new();
    let mut media_updates = Vec::new();
    if !plan.images.is_empty() {
        match images {
            Some(store) if lock_has_archive(store) => {
                let languages: BTreeSet<String> = store_ids
                    .iter()
                    .filter_map(|s| ctx.stores.get(s).map(|st| st.language.clone()))
                    .collect();
                let guard = store.lock().map_err(|_| GelyanError::Internal {
                    message: "image store lock poisoned".to_owned(),
                })?;
                let mut seen: BTreeSet<Sha256Digest> = BTreeSet::new();
                for img in &plan.images {
                    match guard.resolve(&img.path) {
                        ImageMatch::NotFound => rc.push(
                            Severity::Warning,
                            ReportCode::ImageNotFound,
                            line,
                            Some(img.column),
                            format!(
                                "L'image {} est absente du ZIP : le produit est importé sans elle.",
                                quote(&img.path)
                            ),
                        ),
                        ImageMatch::Ambiguous(n) => rc.push(
                            Severity::Error,
                            ReportCode::ImageAmbiguous,
                            line,
                            Some(img.column),
                            format!(
                                "{n} fichiers du ZIP portent le nom de l'image {} : gardez l'arborescence complète du dossier d'images.",
                                quote(&img.path)
                            ),
                        ),
                        ImageMatch::Found(pos) => match guard.cached_digest(pos) {
                            Some(Ok(sha)) => {
                                if !seen.insert(sha) {
                                    continue;
                                }
                                let mut alt = serde_json::Map::new();
                                let fallback = img.alt.get(env.options.export_language.code());
                                for lang in &languages {
                                    if let Some(text) = img.alt.get(lang).or(fallback) {
                                        alt.insert(lang.clone(), serde_json::Value::String(text.clone()));
                                    }
                                }
                                // Same file already on the product: the binary is kept, its
                                // role and the labels the file gives follow it (P14D-022).
                                if let Some((media_id, role, current_alt)) =
                                    existing.and_then(|e| e.media_by_sha.get(sha.as_slice()))
                                {
                                    let mut merged = current_alt
                                        .as_object()
                                        .cloned()
                                        .unwrap_or_default();
                                    merged.extend(alt);
                                    let merged = serde_json::Value::Object(merged);
                                    if role != img.role || merged != *current_alt {
                                        media_updates.push(MediaUpdate {
                                            media_id: *media_id,
                                            role: img.role,
                                            alt: merged,
                                        });
                                    }
                                    continue;
                                }
                                desired_images.push(DesiredImage {
                                    sha,
                                    entry_pos: pos,
                                    role: img.role,
                                    alt: serde_json::Value::Object(alt),
                                });
                            }
                            Some(Err(problem)) => rc.push(
                                Severity::Warning,
                                if problem.is_unsafe() {
                                    ReportCode::ImageEntryUnsafe
                                } else {
                                    ReportCode::ImageInvalid
                                },
                                line,
                                Some(img.column),
                                format!(
                                    "L'image {} n'est pas importée : {}.",
                                    quote(&img.path),
                                    problem.message_fr()
                                ),
                            ),
                            None => {}
                        },
                    }
                }
            }
            _ => {
                if !state.archive_missing_reported {
                    state.archive_missing_reported = true;
                    rc.report.push_grouped(ReportEntry::new(
                        Severity::Warning,
                        ReportCode::ImagesArchiveMissing,
                        Some(line),
                        None,
                        Some(col::BASE_IMAGE),
                        "Le fichier cite des images mais aucun ZIP d'images n'a été envoyé : les produits sont importés sans images.",
                    ));
                }
            }
        }
    }

    if rc.errors {
        return Ok(None);
    }

    channels.extend(dropped_channels);

    // An active simple product must keep a positive weight: the product service refuses
    // the update otherwise, so the check reports it instead of a late write failure.
    if status_now == "active"
        && plan.kind == SourceProductType::Simple
        && weight_grams.is_none_or(|w| w <= 0)
    {
        rc.push(
            Severity::Error,
            ReportCode::ValueInvalid,
            line,
            Some(col::WEIGHT),
            "Ce produit est en vente : son poids doit rester supérieur à zéro.".to_owned(),
        );
        return Ok(None);
    }

    // Activation (§3.4). An existing draft is published only when the file says so
    // (`product_online` enabled): a file without status must not publish a product the
    // merchant keeps in preparation (§3.2, only the columns present change).
    let any_enabled = channels.iter().any(|(_, en)| *en);
    let publish_intent = existing.is_none()
        || plan.online_global == Some(true)
        || plan.online_by_store.values().any(|on| *on);
    let mut activate = false;
    let mut blockers = Vec::new();
    if status_now == "draft" && !any_enabled && plan.kind != SourceProductType::Configurable {
        blockers.push("le produit est désactivé sur tous les canaux".to_owned());
    }
    if status_now == "draft" && any_enabled && plan.kind != SourceProductType::Configurable {
        if plan.kind == SourceProductType::Simple && weight_grams.is_none_or(|w| w <= 0) {
            blockers.push("poids manquant".to_owned());
        }
        for (ch_id, en) in &channels {
            if *en && !effective_price.contains_key(ch_id) {
                let code = ctx.channels.get(ch_id).map_or("?", |c| c.code.as_str());
                blockers.push(format!("prix manquant sur le canal « {code} »"));
            }
        }
        blockers.extend(missing_required(
            env,
            attribute_set_id,
            &attributes,
            &translations,
        ));
        activate = blockers.is_empty() && publish_intent;
    }
    // A configurable parent with no variant in the file nor in Gelyan stays a draft: pass 2
    // never sees it, so the reason is given here, in the check and the import alike (P14D-030).
    if status_now == "draft"
        && any_enabled
        && plan.kind == SourceProductType::Configurable
        && plan.variations.as_ref().is_none_or(Vec::is_empty)
        && existing.is_none_or(|e| e.variant_children.is_empty())
    {
        blockers.push("aucune variante rattachée".to_owned());
    }

    for tr in &translations {
        state
            .slugs
            .insert((tr.store_id, tr.slug.clone()), plan.sku.clone());
    }

    let running = |from: OffsetDateTime, to: Option<OffsetDateTime>| {
        from <= env.now && to.is_none_or(|t| t > env.now)
    };
    let preview_price = channels.first().and_then(|(ch, _)| {
        let (amount, tax_included) = effective_price.get(ch)?;
        let new_promo = promotions
            .iter()
            .find(|p| p.channel_id == *ch && running(p.valid_from, p.valid_to))
            .map(|p| (p.price, p.tax_included));
        let kept_promo = existing.and_then(|e| {
            e.promotions
                .iter()
                .find(|p| {
                    p.channel_id == *ch
                        && !end_promotions.contains(&p.id)
                        && running(p.valid_from, p.valid_to)
                })
                .map(|p| (p.price, p.tax_included))
        });
        Some(PreviewPrice {
            channel_id: *ch,
            amount: *amount,
            tax_included: *tax_included,
            promotion: new_promo.or(kept_promo),
        })
    });

    Ok(Some(Desired {
        sku: plan.sku.clone(),
        line,
        kind: plan.kind,
        existing_id: existing.map(|e| e.id),
        existing_status: existing.map(|e| e.status.clone()),
        parent_id: existing.and_then(|e| e.parent_id),
        attribute_set_id,
        tax_class_id,
        visibility,
        weight_grams,
        attributes,
        product_changed,
        attributes_changed,
        channels,
        channels_changed,
        translations,
        translations_changed,
        categories,
        categories_changed,
        options_to_create,
        prices,
        end_promotions,
        cap_promotions,
        media_updates,
        promotions,
        inventory,
        images: desired_images,
        activate,
        publish_intent,
        blockers,
        preview_price,
    }))
}

fn lock_has_archive(store: &SharedImageStore) -> bool {
    store.lock().is_ok_and(|s| s.has_archive())
}

fn desired_translation(
    store_id: Uuid,
    patch: &TextPatch,
    current: Option<&ExistingTranslation>,
    fallback_name: Option<&str>,
    plan: &ProductPlan,
) -> Option<DesiredTranslation> {
    let name = patch
        .name
        .apply(current.map(|c| c.name.clone()))
        .or_else(|| fallback_name.map(str::to_owned))?;
    let slug = patch
        .slug
        .apply(current.map(|c| c.slug.clone()))
        .unwrap_or_else(|| slugify(&name));
    if slug.is_empty() {
        return None;
    }
    let mut attrs = current
        .map(|c| c.attributes_i18n.clone())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    if let Some(obj) = attrs.as_object_mut() {
        let store_attrs = plan.i18n_attributes_by_store.get(&store_id);
        let codes: BTreeSet<&String> = plan
            .i18n_attributes
            .keys()
            .chain(store_attrs.into_iter().flat_map(|m| m.keys()))
            .collect();
        for code in codes {
            let patch = store_attrs
                .and_then(|m| m.get(code))
                .filter(|p| !p.is_keep())
                .or_else(|| plan.i18n_attributes.get(code));
            match patch {
                Some(Patch::Set(v)) => {
                    obj.insert(code.clone(), v.clone());
                }
                Some(Patch::Clear) => {
                    obj.remove(code);
                }
                _ => {}
            }
        }
    }
    Some(DesiredTranslation {
        store_id,
        name,
        slug,
        short_description: patch
            .short_description
            .apply(current.and_then(|c| c.short_description.clone())),
        description: patch
            .description
            .apply(current.and_then(|c| c.description.clone())),
        meta_title: patch
            .meta_title
            .apply(current.and_then(|c| c.meta_title.clone())),
        meta_description: patch
            .meta_description
            .apply(current.and_then(|c| c.meta_description.clone())),
        attributes_i18n: attrs,
    })
}

fn same_translation(c: &ExistingTranslation, d: &DesiredTranslation) -> bool {
    let t = |o: &Option<String>| o.as_deref().map(str::trim).map(str::to_owned);
    c.name.trim() == d.name.trim()
        && c.slug == d.slug
        && t(&c.short_description) == t(&d.short_description)
        && t(&c.description) == t(&d.description)
        && t(&c.meta_title) == t(&d.meta_title)
        && t(&c.meta_description) == t(&d.meta_description)
        && c.attributes_i18n == d.attributes_i18n
}

fn missing_required(
    env: &ResolveEnv<'_>,
    set_id: Uuid,
    attributes: &serde_json::Value,
    translations: &[DesiredTranslation],
) -> Vec<String> {
    let Some(set) = env.ctx.attribute_set(set_id) else {
        return Vec::new();
    };
    let present = |v: Option<&serde_json::Value>| match v {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::String(s)) => !s.trim().is_empty(),
        Some(serde_json::Value::Array(a)) => !a.is_empty(),
        Some(_) => true,
    };
    let mut out = Vec::new();
    for attr in env.ctx.attributes.values() {
        if !attr.is_required || !set.attribute_ids.contains(&attr.id) {
            continue;
        }
        let ok = if attr.is_translatable {
            translations
                .iter()
                .all(|t| present(t.attributes_i18n.get(&attr.code)))
        } else {
            present(attributes.get(&attr.code))
        };
        if !ok {
            out.push(format!("attribut obligatoire « {} » manquant", attr.code));
        }
    }
    out
}

/// Match a path level by level in the default store of its root (§3.7).
fn resolve_category(
    req: &CategoryRequest,
    env: &ResolveEnv<'_>,
    state: &mut ResolveState,
    line: u64,
    rc: &mut Rc<'_>,
) -> Option<CategoryResolution> {
    let ctx = env.ctx;
    let Some(store) = ctx.default_store_of_root(req.root_id) else {
        rc.push(
            Severity::Error,
            ReportCode::MappingMissing,
            line,
            Some(col::CATEGORIES),
            format!(
                "La catégorie racine du chemin {} n'est liée à aucune boutique.",
                quote(&req.text)
            ),
        );
        return None;
    };
    let walk = |levels: &[String]| -> Result<(Uuid, usize), usize> {
        let mut node = req.root_id;
        for (i, name) in levels.iter().enumerate() {
            let found = ctx.children_named(node, store.id, name);
            match found.len() {
                0 => return Ok((node, i)),
                1 => node = found[0],
                _ => return Err(i),
            }
        }
        Ok((node, levels.len()))
    };
    if let Some(alt) = &req.comma_alternative
        && let Ok((node, depth)) = walk(alt)
        && depth == alt.len()
    {
        rc.push(
            Severity::Warning,
            ReportCode::CategoryAmbiguous,
            line,
            Some(col::CATEGORIES),
            format!(
                "Le nom de catégorie « {} » contient une virgule : il a été reconnu, mais renommez-le dans Magento pour éviter toute ambiguïté.",
                alt.last().map_or("", String::as_str)
            ),
        );
        return Some(CategoryResolution {
            root: req.root_id,
            anchor: node,
            create: Vec::new(),
            text: alt.join("/"),
        });
    }
    match walk(&req.levels) {
        Err(i) => {
            rc.push(
                Severity::Error,
                ReportCode::CategoryAmbiguous,
                line,
                Some(col::CATEGORIES),
                format!(
                    "Plusieurs catégories s'appellent {} au même niveau : le lien ne peut pas être choisi.",
                    quote(&req.levels[i])
                ),
            );
            None
        }
        Ok((node, depth)) if depth == req.levels.len() => Some(CategoryResolution {
            root: req.root_id,
            anchor: node,
            create: Vec::new(),
            text: req.text.clone(),
        }),
        Ok((node, depth)) => {
            let rest: Vec<String> = req.levels[depth..].to_vec();
            // A name containing `/` was split by the format.
            if depth + 1 < req.levels.len() {
                let joined = format!("{}/{}", req.levels[depth], req.levels[depth + 1]);
                if !ctx.children_named(node, store.id, &joined).is_empty() {
                    rc.push(
                        Severity::Warning,
                        ReportCode::CategoryAmbiguous,
                        line,
                        Some(col::CATEGORIES),
                        format!(
                            "La catégorie {} contient « / » : le chemin ne peut pas être lu sans ambiguïté. Renommez-la dans Magento avant d'exporter à nouveau.",
                            quote(&joined)
                        ),
                    );
                    return None;
                }
            }
            if !env.options.create_categories {
                rc.push(
                    Severity::Warning,
                    ReportCode::CategoryNotFound,
                    line,
                    Some(col::CATEGORIES),
                    format!(
                        "La catégorie {} n'existe pas (création des catégories désactivée) : le lien est ignoré.",
                        quote(&req.text)
                    ),
                );
                return None;
            }
            let mut prefix = req.levels[..depth].join("/");
            for name in &rest {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(name);
                if state
                    .planned_categories
                    .insert((req.root_id, prefix.clone()))
                {
                    rc.push(
                        Severity::Info,
                        ReportCode::CategoryCreated,
                        line,
                        Some(col::CATEGORIES),
                        format!("Nouvelle catégorie {}.", quote(&prefix)),
                    );
                }
            }
            Some(CategoryResolution {
                root: req.root_id,
                anchor: node,
                create: rest,
                text: req.text.clone(),
            })
        }
    }
}

fn local_midnight(date: time::Date, tz: &str) -> Result<OffsetDateTime, GelyanError> {
    parse_local_date_midnight_utc(&iso_date(date), tz).map_err(|e| GelyanError::Internal {
        message: format!("store time zone conversion failed: {e}"),
    })
}
