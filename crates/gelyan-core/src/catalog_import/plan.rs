//! Turns the rows of one SKU into a [`ProductPlan`]: what the file asks for, in Gelyan terms
//! (`product-csv-import.md` §3). Pure: no database access. Everything that depends on the
//! current state (create or update, unchanged values, slug conflicts, categories and images)
//! is decided later by the resolver, from this plan and the existing product.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use gelyan_types::weight_to_grams;
use rust_decimal::Decimal;
use time::Date;
use uuid::Uuid;

use super::context::{AttributeRef, ImportContext, OptionRef};
use super::existing::ExistingProduct;
use super::magento::{self, Cell, ColumnIndex, SourceProductType, SourceRow, VariationGroup, col};
use super::model::{ExportLanguage, ImportMappings, ImportOptions, ReportCode, Severity};
use super::report::{ReportBuffer, ReportEntry, quote};
use crate::rich_text::{rich_text_to_plain, sanitize_rich_text};
use crate::routing::is_valid_slug;

/// A value from the file: keep the current one, clear it (empty-value marker), or set it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Patch<T> {
    #[default]
    Keep,
    Clear,
    Set(T),
}

impl<T> Patch<T> {
    #[must_use]
    pub fn is_keep(&self) -> bool {
        matches!(self, Patch::Keep)
    }

    /// Apply the patch to an optional current value.
    #[must_use]
    pub fn apply(&self, current: Option<T>) -> Option<T>
    where
        T: Clone,
    {
        match self {
            Patch::Keep => current,
            Patch::Clear => None,
            Patch::Set(v) => Some(v.clone()),
        }
    }

    /// Override `self` with `other` unless `other` is `Keep` (store row over global row).
    #[must_use]
    pub fn or(&self, base: &Patch<T>) -> Patch<T>
    where
        T: Clone,
    {
        if self.is_keep() {
            base.clone()
        } else {
            self.clone()
        }
    }
}

/// Texts of one store (global row: every store of the product).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextPatch {
    pub name: Patch<String>,
    pub slug: Patch<String>,
    pub description: Patch<String>,
    pub short_description: Patch<String>,
    pub meta_title: Patch<String>,
    pub meta_description: Patch<String>,
}

impl TextPatch {
    /// Store patch over the global patch.
    #[must_use]
    pub fn over(&self, global: &TextPatch) -> TextPatch {
        TextPatch {
            name: self.name.or(&global.name),
            slug: self.slug.or(&global.slug),
            description: self.description.or(&global.description),
            short_description: self.short_description.or(&global.short_description),
            meta_title: self.meta_title.or(&global.meta_title),
            meta_description: self.meta_description.or(&global.meta_description),
        }
    }
}

/// Attribute value from `additional_attributes`, already in Gelyan's JSON shape.
pub type AttrPatch = Patch<serde_json::Value>;

/// An attribute option the import will create (option *create* on).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionToCreate {
    pub attribute_code: String,
    pub code: String,
    pub label: String,
}

/// One category path of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryRequest {
    pub root_id: Uuid,
    pub levels: Vec<String>,
    /// Same path with its last level re-joined to a following fragment read as another path
    /// (a category name containing `,`, §3.7).
    pub comma_alternative: Option<Vec<String>>,
    /// Path text for the report.
    pub text: String,
}

/// One image wanted by the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRequest {
    pub path: String,
    pub role: &'static str,
    pub column: &'static str,
    /// Language → alt text.
    pub alt: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecialPrice {
    pub price: Decimal,
    pub from: Option<Date>,
    pub to: Option<Date>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InventoryPatch {
    pub quantity: Option<Decimal>,
    /// `Some(None)`: Gelyan's default (`use_config_* = 1`).
    pub manage_stock: Option<Option<bool>>,
    pub allow_backorder: Option<Option<bool>>,
    pub low_stock_threshold: Option<Option<Decimal>>,
    pub declared_out_of_stock: bool,
}

/// What the file asks for one SKU.
#[derive(Debug, Clone)]
pub struct ProductPlan {
    pub sku: String,
    pub line: u64,
    pub kind: SourceProductType,
    pub attribute_set_id: Option<Uuid>,
    pub tax_class_id: Option<Uuid>,
    pub visibility: Option<&'static str>,
    pub weight_grams: Patch<i32>,
    /// `None`: keep the current channels.
    pub channel_ids: Option<Vec<Uuid>>,
    pub online_global: Option<bool>,
    pub online_by_store: BTreeMap<Uuid, bool>,
    pub global_text: TextPatch,
    pub store_text: BTreeMap<Uuid, TextPatch>,
    /// Non-translatable attributes (`products.attributes`).
    pub attributes: BTreeMap<String, AttrPatch>,
    /// Translatable attributes of the global row (every store).
    pub i18n_attributes: BTreeMap<String, AttrPatch>,
    pub i18n_attributes_by_store: BTreeMap<Uuid, BTreeMap<String, AttrPatch>>,
    pub options_to_create: Vec<OptionToCreate>,
    pub price: Option<Decimal>,
    pub special: Patch<SpecialPrice>,
    pub inventory: Option<InventoryPatch>,
    /// `None`: keep the current categories.
    pub categories: Option<Vec<CategoryRequest>>,
    /// Single-level fragments that did not start a path (§3.7, reported by the resolver).
    pub category_fragments: Vec<String>,
    pub images: Vec<ImageRequest>,
    pub variations: Option<Vec<VariationGroup>>,
    /// The plan carries a row error: the SKU is not written.
    pub has_errors: bool,
}

/// Option codes chosen for labels not yet in the database, shared by all SKUs of a run so
/// the same label always gets the same code.
#[derive(Debug, Clone, Default)]
pub struct OptionRegistry {
    codes: HashMap<(String, String), String>,
    taken: HashMap<String, BTreeSet<String>>,
}

impl OptionRegistry {
    /// Code of the option to create for `label`, and whether this run planned it just now.
    fn code_for(&mut self, attr: &AttributeRef, label: &str) -> (String, bool) {
        let key = (attr.code.clone(), label.trim().to_lowercase());
        if let Some(code) = self.codes.get(&key) {
            return (code.clone(), false);
        }
        let taken = self.taken.entry(attr.code.clone()).or_default();
        let mut base = magento::option_code(label);
        if base.is_empty() {
            base = "option".to_owned();
        }
        let mut code = base.clone();
        let mut n = 2;
        while attr.has_option_code(&code) || taken.contains(&code) {
            let suffix = format!("-{n}");
            let keep = 64usize.saturating_sub(suffix.len());
            code = format!("{}{suffix}", base.chars().take(keep).collect::<String>());
            n += 1;
        }
        taken.insert(code.clone());
        self.codes.insert(key, code.clone());
        (code, true)
    }

    /// Distinct options planned so far (for the check counters).
    #[must_use]
    pub fn planned(&self) -> usize {
        self.codes.len()
    }

    /// Adds the planned options to a copy of the reference data, so the dry run validates the
    /// variations of pass 2 as the apply job will see them once pass 1 has created the options.
    pub fn extend_context(&self, ctx: &mut ImportContext, language: ExportLanguage) {
        for ((attr_code, label), code) in &self.codes {
            if let Some(attr) = ctx.attributes.get_mut(attr_code)
                && !attr.has_option_code(code)
            {
                attr.options.push(OptionRef {
                    code: code.clone(),
                    labels: BTreeMap::from([(language.code().to_owned(), label.clone())]),
                });
            }
        }
    }
}

/// Inputs shared by every SKU of a run.
pub struct Planner<'a> {
    pub ctx: &'a ImportContext,
    pub options: &'a ImportOptions,
    pub mappings: &'a ImportMappings,
    pub columns: &'a ColumnIndex,
}

struct RowCtx<'r> {
    sku: &'r str,
    report: &'r mut ReportBuffer,
    has_errors: bool,
}

impl RowCtx<'_> {
    fn error(&mut self, code: ReportCode, line: u64, column: Option<&str>, msg: impl Into<String>) {
        self.has_errors = true;
        self.report.push(ReportEntry::new(
            Severity::Error,
            code,
            Some(line),
            Some(self.sku),
            column,
            msg,
        ));
    }

    fn warn(&mut self, code: ReportCode, line: u64, column: Option<&str>, msg: impl Into<String>) {
        self.report.push(ReportEntry::new(
            Severity::Warning,
            code,
            Some(line),
            Some(self.sku),
            column,
            msg,
        ));
    }

    fn info(&mut self, code: ReportCode, line: u64, column: Option<&str>, msg: impl Into<String>) {
        self.report.push(ReportEntry::new(
            Severity::Info,
            code,
            Some(line),
            Some(self.sku),
            column,
            msg,
        ));
    }

    /// Warning shown once per code/column/message for the whole file.
    fn grouped(
        &mut self,
        sev: Severity,
        code: ReportCode,
        line: u64,
        column: Option<&str>,
        msg: String,
    ) {
        self.report
            .push_grouped(ReportEntry::new(sev, code, Some(line), None, column, msg));
    }
}

/// Stock quantities are `NUMERIC(16, 4)`: a value PostgreSQL would round or refuse is a row
/// error, so a re-import of the same file stays unchanged (I2).
fn fits_stock_column(d: Decimal) -> bool {
    let n = d.normalize();
    n.scale() <= 4 && n.abs() < Decimal::from(1_000_000_000_000_i64)
}

impl Planner<'_> {
    /// Build the plan of one SKU. `rows` are the rows of the SKU, global row first.
    pub fn plan(
        &self,
        sku: &str,
        rows: &[SourceRow],
        existing: Option<&ExistingProduct>,
        registry: &mut OptionRegistry,
        report: &mut ReportBuffer,
    ) -> ProductPlan {
        let mut rc = RowCtx {
            sku,
            report,
            has_errors: false,
        };
        let global = rows.iter().find(|r| r.store_view(self.columns).is_none());
        let line = global.or(rows.first()).map_or(0, |r| r.line);
        let mut plan = ProductPlan {
            sku: sku.to_owned(),
            line,
            kind: SourceProductType::Simple,
            attribute_set_id: existing.map(|e| e.attribute_set_id),
            tax_class_id: None,
            visibility: None,
            weight_grams: Patch::Keep,
            channel_ids: None,
            online_global: None,
            online_by_store: BTreeMap::new(),
            global_text: TextPatch::default(),
            store_text: BTreeMap::new(),
            attributes: BTreeMap::new(),
            i18n_attributes: BTreeMap::new(),
            i18n_attributes_by_store: BTreeMap::new(),
            options_to_create: Vec::new(),
            price: None,
            special: Patch::Keep,
            inventory: None,
            categories: None,
            category_fragments: Vec::new(),
            images: Vec::new(),
            variations: None,
            has_errors: false,
        };

        if let Some(e) = existing
            && e.status == "archived"
        {
            rc.warn(
                ReportCode::ProductArchived,
                line,
                None,
                "Ce produit est archivé dans Gelyan : l'import ne le modifie pas.",
            );
            plan.has_errors = true;
            return plan;
        }

        // One row per scope: a second global row, or a second row of the same store view,
        // would otherwise be dropped silently (its price or stock never applied).
        let mut seen_scopes: BTreeSet<Option<&str>> = BTreeSet::new();
        let mut duplicate_scope = false;
        for row in rows {
            let scope = row.store_view(self.columns);
            if !seen_scopes.insert(scope) {
                duplicate_scope = true;
                rc.error(
                    ReportCode::ScopeDuplicate,
                    row.line,
                    Some(col::STORE_VIEW),
                    match scope {
                        None => "Ce produit a plusieurs lignes globales (sans « store_view_code ») : gardez-en une seule.".to_owned(),
                        Some(code) => format!(
                            "Ce produit a plusieurs lignes pour la vue magasin {} : gardez-en une seule.",
                            quote(code)
                        ),
                    },
                );
            }
        }
        if duplicate_scope {
            plan.has_errors = true;
            return plan;
        }

        match global {
            Some(g) => self.plan_global(g, existing, &mut plan, registry, &mut rc),
            None if existing.is_none() => {
                rc.error(
                    ReportCode::GlobalRowMissing,
                    line,
                    Some(col::STORE_VIEW),
                    "Un nouveau produit doit avoir une ligne sans « store_view_code » avant ses lignes par vue magasin.",
                );
            }
            None => {
                plan.kind = existing
                    .and_then(|e| SourceProductType::parse(&e.product_type))
                    .unwrap_or(SourceProductType::Simple);
            }
        }
        if let Some(g) = global
            && rows.first().is_some_and(|r| r.line != g.line)
        {
            rc.warn(
                ReportCode::GlobalRowMissing,
                g.line,
                Some(col::STORE_VIEW),
                "La ligne globale devrait précéder les lignes par vue magasin ; elle a été lue en premier.",
            );
        }

        for row in rows {
            let Some(code) = row.store_view(self.columns) else {
                continue;
            };
            if global.is_some_and(|g| g.line == row.line) {
                continue;
            }
            match self.mappings.store_view.get(code) {
                Some(Some(store_id)) if self.ctx.stores.contains_key(store_id) => {
                    self.plan_store_row(row, *store_id, global, &mut plan, registry, &mut rc);
                }
                Some(None) => {
                    rc.grouped(
                        Severity::Warning,
                        ReportCode::StoreViewIgnored,
                        row.line,
                        Some(col::STORE_VIEW),
                        format!(
                            "Les lignes de la vue magasin {} sont ignorées (correspondance « Ignorer »).",
                            quote(code)
                        ),
                    );
                }
                _ => rc.error(
                    ReportCode::MappingMissing,
                    row.line,
                    Some(col::STORE_VIEW),
                    format!("La vue magasin {} n'a pas de correspondance.", quote(code)),
                ),
            }
        }

        plan.has_errors = plan.has_errors || rc.has_errors;
        plan
    }

    #[allow(clippy::too_many_lines)]
    fn plan_global(
        &self,
        row: &SourceRow,
        existing: Option<&ExistingProduct>,
        plan: &mut ProductPlan,
        registry: &mut OptionRegistry,
        rc: &mut RowCtx<'_>,
    ) {
        let c = self.columns;
        let line = row.line;

        // The empty-value marker cannot clear what every product must have (P14D-060).
        for column in [col::PRODUCT_TYPE, col::ATTRIBUTE_SET] {
            if matches!(row.cell(c, column), Cell::Clear) {
                rc.error(
                    ReportCode::ValueInvalid,
                    line,
                    Some(column),
                    format!(
                        "La colonne {} est obligatoire : le marqueur « __EMPTY__VALUE__ » ne peut pas la vider.",
                        quote(column)
                    ),
                );
                return;
            }
        }

        // Type
        let existing_kind = existing.and_then(|e| SourceProductType::parse(&e.product_type));
        match row.cell(c, col::PRODUCT_TYPE).trimmed() {
            Some(raw) => match SourceProductType::parse(raw) {
                Some(SourceProductType::NotSupported) => {
                    rc.error(
                        ReportCode::TypeNotSupported,
                        line,
                        Some(col::PRODUCT_TYPE),
                        format!("Le type {} n'est pas pris en charge avant P2.", quote(raw)),
                    );
                    return;
                }
                Some(kind) => {
                    if let Some(prev) = existing_kind
                        && prev != kind
                    {
                        rc.error(
                            ReportCode::TypeChangeRefused,
                            line,
                            Some(col::PRODUCT_TYPE),
                            format!(
                                "Le produit existe déjà avec le type {} : l'import ne change pas le type d'un produit.",
                                quote(existing.map_or("", |e| e.product_type.as_str()))
                            ),
                        );
                        return;
                    }
                    plan.kind = kind;
                }
                None => {
                    rc.error(
                        ReportCode::ValueInvalid,
                        line,
                        Some(col::PRODUCT_TYPE),
                        format!("Type de produit inconnu : {}.", quote(raw)),
                    );
                    return;
                }
            },
            None => match existing_kind {
                Some(kind) => plan.kind = kind,
                None => {
                    rc.error(
                        ReportCode::ValueInvalid,
                        line,
                        Some(col::PRODUCT_TYPE),
                        "Le type de produit est obligatoire pour un nouveau produit.",
                    );
                    return;
                }
            },
        }

        // Attribute set
        match row.cell(c, col::ATTRIBUTE_SET).trimmed() {
            Some(code) => match self.mappings.attribute_set.get(code) {
                Some(id) => plan.attribute_set_id = Some(*id),
                None => rc.error(
                    ReportCode::MappingMissing,
                    line,
                    Some(col::ATTRIBUTE_SET),
                    format!(
                        "Le jeu d'attributs {} n'a pas de correspondance.",
                        quote(code)
                    ),
                ),
            },
            None if existing.is_none() => rc.error(
                ReportCode::ValueInvalid,
                line,
                Some(col::ATTRIBUTE_SET),
                "Le jeu d'attributs est obligatoire pour un nouveau produit.",
            ),
            None => {}
        }

        // Tax class
        match row.cell(c, col::TAX_CLASS) {
            Cell::Value(v) => match self.mappings.tax_class.get(v.trim()) {
                Some(id) => plan.tax_class_id = Some(*id),
                None => rc.error(
                    ReportCode::MappingMissing,
                    line,
                    Some(col::TAX_CLASS),
                    format!("La classe de taxe {} n'a pas de correspondance.", quote(v)),
                ),
            },
            Cell::Clear => rc.error(
                ReportCode::ValueInvalid,
                line,
                Some(col::TAX_CLASS),
                "La classe de taxe est obligatoire : elle ne peut pas être vidée.",
            ),
            Cell::Empty if existing.is_none() => rc.error(
                ReportCode::ValueInvalid,
                line,
                Some(col::TAX_CLASS),
                "La classe de taxe est obligatoire pour un nouveau produit.",
            ),
            Cell::Empty => {}
        }

        // Visibility
        match row.cell(c, col::VISIBILITY) {
            Cell::Value(v) => match magento::parse_visibility(v, self.options.export_language) {
                Some(vis) => plan.visibility = Some(vis),
                None => rc.error(
                    ReportCode::LabelUnknown,
                    line,
                    Some(col::VISIBILITY),
                    format!(
                        "Visibilité inconnue : {}. Vérifiez la langue de l'export dans les options.",
                        quote(v)
                    ),
                ),
            },
            Cell::Clear => rc.error(
                ReportCode::ValueInvalid,
                line,
                Some(col::VISIBILITY),
                "La visibilité ne peut pas être vidée.",
            ),
            Cell::Empty => {}
        }

        // Websites → channels
        match row.cell(c, col::WEBSITES) {
            Cell::Value(v) => {
                let mut ids = Vec::new();
                for code in magento::split_list(v) {
                    match self.mappings.website.get(&code) {
                        Some(id) if !ids.contains(id) => ids.push(*id),
                        Some(_) => {}
                        None => rc.error(
                            ReportCode::MappingMissing,
                            line,
                            Some(col::WEBSITES),
                            format!("Le site {} n'a pas de correspondance.", quote(&code)),
                        ),
                    }
                }
                plan.channel_ids = Some(ids);
            }
            Cell::Clear => plan.channel_ids = Some(Vec::new()),
            Cell::Empty => {}
        }

        // Status
        match row.cell(c, col::ONLINE) {
            Cell::Value(v) => match magento::parse_online(v) {
                Some(on) => plan.online_global = Some(on),
                None => rc.error(
                    ReportCode::ValueInvalid,
                    line,
                    Some(col::ONLINE),
                    format!("Statut inconnu : {} (attendu 1 ou 2).", quote(v)),
                ),
            },
            Cell::Clear | Cell::Empty => {}
        }

        // Weight
        if plan.kind == SourceProductType::Simple {
            match row.cell(c, col::WEIGHT) {
                Cell::Value(v) => match magento::parse_decimal(v)
                    .and_then(|d| weight_to_grams(d, self.options.weight_unit))
                {
                    Some(0) => plan.weight_grams = Patch::Clear,
                    Some(g) => plan.weight_grams = Patch::Set(g),
                    None => rc.error(
                        ReportCode::ValueInvalid,
                        line,
                        Some(col::WEIGHT),
                        format!("Poids invalide : {}.", quote(v)),
                    ),
                },
                Cell::Clear => plan.weight_grams = Patch::Clear,
                Cell::Empty => {}
            }
        }

        // Texts of every store
        plan.global_text = self.text_patch(row, rc, true, existing.is_none());

        if !row.cell(c, col::META_KEYWORDS).is_empty() {
            rc.grouped(
                Severity::Warning,
                ReportCode::ColumnIgnored,
                line,
                Some(col::META_KEYWORDS),
                "La colonne « meta_keywords » est ignorée : les moteurs de recherche ne l'utilisent plus.".to_owned(),
            );
        }
        if !row.cell(c, col::SWATCH_IMAGE).is_empty() {
            rc.grouped(
                Severity::Warning,
                ReportCode::ColumnIgnored,
                line,
                Some(col::SWATCH_IMAGE),
                "La colonne « swatch_image » est ignorée : les pastilles Gelyan viennent des options d'attribut.".to_owned(),
            );
        }

        // Prices (ignored on configurable parents, as in P1.1)
        if plan.kind != SourceProductType::Configurable {
            match row.cell(c, col::PRICE) {
                Cell::Value(v) => match magento::parse_decimal(v) {
                    Some(d) if !d.is_sign_negative() => plan.price = Some(d),
                    _ => rc.error(
                        ReportCode::ValueInvalid,
                        line,
                        Some(col::PRICE),
                        format!("Prix invalide : {}.", quote(v)),
                    ),
                },
                Cell::Clear => rc.error(
                    ReportCode::ValueInvalid,
                    line,
                    Some(col::PRICE),
                    "Le prix ne peut pas être vidé.",
                ),
                Cell::Empty => {}
            }
            plan.special = self.special_price(row, rc);
            plan.inventory = self.inventory(row, rc);
        }

        // Categories
        match row.cell(c, col::CATEGORIES) {
            Cell::Value(v) => {
                let (requests, fragments) = self.category_requests(v, line, rc);
                plan.categories = Some(requests);
                plan.category_fragments = fragments;
            }
            Cell::Clear => plan.categories = Some(Vec::new()),
            Cell::Empty => {}
        }

        // Attributes
        if let Some(raw) = row.cell(c, col::ADDITIONAL_ATTRIBUTES).value() {
            let set_id = plan.attribute_set_id;
            let (globals, i18n) =
                self.attribute_patches(raw, line, set_id, registry, plan, rc, true);
            plan.attributes = globals;
            plan.i18n_attributes = i18n;
        }

        // Images
        plan.images = self.images(row, rc);

        // Variations
        if plan.kind == SourceProductType::Configurable
            && let Some(raw) = row.cell(c, col::VARIATIONS).value()
        {
            let mut groups = Vec::new();
            for parsed in magento::parse_variations(raw) {
                match parsed {
                    Ok(g) => groups.push(g),
                    Err(i) => rc.error(
                        ReportCode::ValueInvalid,
                        line,
                        Some(col::VARIATIONS),
                        format!("La variation n° {} n'a pas de « sku= ».", i + 1),
                    ),
                }
            }
            plan.variations = Some(groups);
        }
    }

    fn plan_store_row(
        &self,
        row: &SourceRow,
        store_id: Uuid,
        global: Option<&SourceRow>,
        plan: &mut ProductPlan,
        registry: &mut OptionRegistry,
        rc: &mut RowCtx<'_>,
    ) {
        let c = self.columns;
        let line = row.line;
        // Global-only columns: a value that differs from the global row is reported once.
        for column in col::GLOBAL_ONLY {
            if let Some(v) = row.cell(c, column).value() {
                let global_value = global.and_then(|g| g.cell(c, column).value());
                if global_value.map(str::trim) != Some(v.trim()) {
                    rc.grouped(
                        Severity::Warning,
                        ReportCode::StoreOverrideIgnored,
                        line,
                        Some(column),
                        format!(
                            "La colonne {} ne peut pas varier par vue magasin dans Gelyan : la valeur de la ligne globale est gardée.",
                            quote(column)
                        ),
                    );
                }
            }
        }
        if let Some(v) = row.cell(c, col::ONLINE).value() {
            match magento::parse_online(v) {
                Some(on) => {
                    plan.online_by_store.insert(store_id, on);
                }
                None => rc.error(
                    ReportCode::ValueInvalid,
                    line,
                    Some(col::ONLINE),
                    format!("Statut inconnu : {} (attendu 1 ou 2).", quote(v)),
                ),
            }
        }
        let text = self.text_patch(row, rc, false, false);
        plan.store_text.insert(store_id, text);
        if let Some(raw) = row.cell(c, col::ADDITIONAL_ATTRIBUTES).value() {
            let set_id = plan.attribute_set_id;
            let (_, i18n) = self.attribute_patches(raw, line, set_id, registry, plan, rc, false);
            if !i18n.is_empty() {
                plan.i18n_attributes_by_store.insert(store_id, i18n);
            }
        }
        // Image labels of the store row: alt text in the store language.
        if let Some(store) = self.ctx.stores.get(&store_id) {
            let lang = store.language.clone();
            for (label_col, image_col) in [
                (col::BASE_IMAGE_LABEL, col::BASE_IMAGE),
                (col::SMALL_IMAGE_LABEL, col::SMALL_IMAGE),
                (col::THUMBNAIL_IMAGE_LABEL, col::THUMBNAIL_IMAGE),
            ] {
                if let Some(label) = row.cell(c, label_col).trimmed()
                    && let Some(path) = global.and_then(|g| image_path(g.cell(c, image_col)))
                {
                    for img in plan.images.iter_mut().filter(|i| i.path == path) {
                        img.alt.insert(lang.clone(), label.to_owned());
                    }
                }
            }
            // Gallery labels follow the positions of the global `additional_images` list,
            // hidden pictures included, as the export aligns them (P14D-023).
            if let Some(labels) = row.cell(c, col::ADDITIONAL_IMAGE_LABELS).value()
                && let Some(paths) = global.and_then(|g| g.cell(c, col::ADDITIONAL_IMAGES).value())
            {
                let labels = magento::split_aligned(labels);
                for (i, p) in magento::split_aligned(paths).into_iter().enumerate() {
                    let path = magento::normalize_image_path(&p);
                    let Some(label) = labels.get(i).map(|l| l.trim()).filter(|l| !l.is_empty())
                    else {
                        continue;
                    };
                    for img in plan
                        .images
                        .iter_mut()
                        .filter(|img| img.path == path && img.role == "gallery")
                    {
                        img.alt.insert(lang.clone(), label.to_owned());
                    }
                }
            }
        }
    }

    fn text_patch(
        &self,
        row: &SourceRow,
        rc: &mut RowCtx<'_>,
        global: bool,
        is_new: bool,
    ) -> TextPatch {
        let c = self.columns;
        let line = row.line;
        let mut t = TextPatch::default();
        match row.cell(c, col::NAME) {
            Cell::Value(v) => t.name = Patch::Set(single_line(v)),
            Cell::Clear => rc.error(
                ReportCode::ValueInvalid,
                line,
                Some(col::NAME),
                "Le nom est obligatoire : il ne peut pas être vidé.",
            ),
            Cell::Empty if global && is_new => rc.error(
                ReportCode::ValueInvalid,
                line,
                Some(col::NAME),
                "Le nom est obligatoire pour un nouveau produit.",
            ),
            Cell::Empty => {}
        }
        match row.cell(c, col::URL_KEY) {
            Cell::Value(v) => {
                let v = v.trim();
                if is_valid_slug(v) {
                    t.slug = Patch::Set(v.to_owned());
                } else {
                    let slug = magento::slugify(v);
                    if slug.is_empty() {
                        rc.error(
                            ReportCode::ValueInvalid,
                            line,
                            Some(col::URL_KEY),
                            format!("Clé d'URL invalide : {}.", quote(v)),
                        );
                    } else {
                        rc.warn(
                            ReportCode::ValueInvalid,
                            line,
                            Some(col::URL_KEY),
                            format!("Clé d'URL {} convertie en « {slug} ».", quote(v)),
                        );
                        t.slug = Patch::Set(slug);
                    }
                }
            }
            Cell::Clear => rc.error(
                ReportCode::ValueInvalid,
                line,
                Some(col::URL_KEY),
                "La clé d'URL ne peut pas être vidée.",
            ),
            Cell::Empty => {}
        }
        // The short description is plain text everywhere in Gelyan (Admin editor, storefront,
        // search, meta description): markup from the old shop is reduced to its text.
        match row.cell(c, col::SHORT_DESCRIPTION) {
            Cell::Value(v) => {
                let plain = rich_text_to_plain(v);
                if plain != v.trim() {
                    rc.info(
                        ReportCode::DescriptionSanitized,
                        line,
                        Some(col::SHORT_DESCRIPTION),
                        "La description courte est importée en texte simple : sa mise en forme HTML a été retirée.",
                    );
                }
                t.short_description = if plain.is_empty() {
                    Patch::Clear
                } else {
                    Patch::Set(plain)
                };
            }
            Cell::Clear => t.short_description = Patch::Clear,
            Cell::Empty => {}
        }
        match row.cell(c, col::DESCRIPTION) {
            Cell::Value(v) => {
                let clean = sanitize_rich_text(v);
                if clean.changed {
                    rc.info(
                        ReportCode::DescriptionSanitized,
                        line,
                        Some(col::DESCRIPTION),
                        "Des balises ou attributs HTML non autorisés ont été retirés (styles, scripts, images…).",
                    );
                }
                t.description = if clean.html.trim().is_empty() {
                    Patch::Clear
                } else {
                    Patch::Set(clean.html)
                };
            }
            Cell::Clear => t.description = Patch::Clear,
            Cell::Empty => {}
        }
        for (column, target) in [
            (col::META_TITLE, &mut t.meta_title),
            (col::META_DESCRIPTION, &mut t.meta_description),
        ] {
            match row.cell(c, column) {
                Cell::Value(v) => *target = Patch::Set(single_line(v)),
                Cell::Clear => *target = Patch::Clear,
                Cell::Empty => {}
            }
        }
        t
    }

    fn parse_date_cell(
        &self,
        row: &SourceRow,
        column: &str,
        rc: &mut RowCtx<'_>,
    ) -> Result<Option<Date>, ()> {
        match row.cell(self.columns, column) {
            Cell::Value(v) => match magento::parse_date(v, self.options.date_format) {
                Some(d) => Ok(Some(d)),
                None if magento::other_date_format_fits(v, self.options.date_format) => {
                    rc.error(
                        ReportCode::DateFormatSuspect,
                        row.line,
                        Some(column),
                        format!(
                            "La date {} ne correspond pas au format choisi mais correspond à l'autre ordre jour/mois : vérifiez le format des dates dans les options.",
                            quote(v)
                        ),
                    );
                    Err(())
                }
                None => {
                    rc.error(
                        ReportCode::DateInvalid,
                        row.line,
                        Some(column),
                        format!("Date invalide : {}.", quote(v)),
                    );
                    Err(())
                }
            },
            Cell::Clear | Cell::Empty => Ok(None),
        }
    }

    fn special_price(&self, row: &SourceRow, rc: &mut RowCtx<'_>) -> Patch<SpecialPrice> {
        let from = self.parse_date_cell(row, col::SPECIAL_FROM, rc);
        let to = self.parse_date_cell(row, col::SPECIAL_TO, rc);
        match row.cell(self.columns, col::SPECIAL_PRICE) {
            Cell::Value(v) => {
                let Some(price) = magento::parse_decimal(v).filter(|d| !d.is_sign_negative())
                else {
                    rc.error(
                        ReportCode::ValueInvalid,
                        row.line,
                        Some(col::SPECIAL_PRICE),
                        format!("Prix spécial invalide : {}.", quote(v)),
                    );
                    return Patch::Keep;
                };
                let (Ok(from), Ok(to)) = (from, to) else {
                    return Patch::Keep;
                };
                if let (Some(f), Some(t)) = (from, to)
                    && t < f
                {
                    rc.error(
                        ReportCode::DateInvalid,
                        row.line,
                        Some(col::SPECIAL_TO),
                        "La date de fin du prix spécial précède sa date de début.",
                    );
                    return Patch::Keep;
                }
                Patch::Set(SpecialPrice { price, from, to })
            }
            Cell::Clear => Patch::Clear,
            Cell::Empty => Patch::Keep,
        }
    }

    fn inventory(&self, row: &SourceRow, rc: &mut RowCtx<'_>) -> Option<InventoryPatch> {
        let c = self.columns;
        let line = row.line;
        let mut inv = InventoryPatch::default();
        let mut any = false;
        let flag = |column: &str, rc: &mut RowCtx<'_>| -> Option<bool> {
            let v = row.cell(c, column).trimmed()?;
            match magento::parse_flag(v) {
                Some(b) => Some(b),
                // Magento backorders: 0 none, 1 allowed, 2 allowed with notice.
                None if column == col::ALLOW_BACKORDERS && v == "2" => Some(true),
                None => {
                    rc.error(
                        ReportCode::ValueInvalid,
                        line,
                        Some(column),
                        format!("Valeur invalide : {} (attendu 0 ou 1).", quote(v)),
                    );
                    None
                }
            }
        };
        if let Some(v) = row.cell(c, col::QTY).trimmed() {
            any = true;
            match magento::parse_decimal(v) {
                Some(q) if fits_stock_column(q) => inv.quantity = Some(q.normalize()),
                Some(_) => rc.error(
                    ReportCode::ValueInvalid,
                    line,
                    Some(col::QTY),
                    format!(
                        "Quantité non enregistrable : {} (4 décimales et 12 chiffres avant la virgule au plus).",
                        quote(v)
                    ),
                ),
                None => rc.error(
                    ReportCode::ValueInvalid,
                    line,
                    Some(col::QTY),
                    format!("Quantité invalide : {}.", quote(v)),
                ),
            }
        }
        let use_cfg_manage = flag(col::USE_CONFIG_MANAGE_STOCK, rc);
        let manage = flag(col::MANAGE_STOCK, rc);
        if use_cfg_manage == Some(true) {
            inv.manage_stock = Some(None);
            any = true;
        } else if let Some(m) = manage {
            inv.manage_stock = Some(Some(m));
            any = true;
        }
        let use_cfg_back = flag(col::USE_CONFIG_BACKORDERS, rc);
        let back = flag(col::ALLOW_BACKORDERS, rc);
        if use_cfg_back == Some(true) {
            inv.allow_backorder = Some(None);
            any = true;
        } else if let Some(b) = back {
            inv.allow_backorder = Some(Some(b));
            any = true;
        }
        let use_cfg_notify = flag(col::USE_CONFIG_NOTIFY, rc);
        if use_cfg_notify == Some(true) {
            inv.low_stock_threshold = Some(None);
            any = true;
        } else if let Some(v) = row.cell(c, col::NOTIFY_BELOW).trimmed() {
            any = true;
            match magento::parse_decimal(v) {
                Some(d) if !d.is_sign_negative() && fits_stock_column(d) => {
                    inv.low_stock_threshold = Some(Some(d.normalize()));
                }
                _ => rc.error(
                    ReportCode::ValueInvalid,
                    line,
                    Some(col::NOTIFY_BELOW),
                    format!("Seuil d'alerte invalide : {}.", quote(v)),
                ),
            }
        }
        if flag(col::IS_IN_STOCK, rc) == Some(false) {
            inv.declared_out_of_stock = true;
            if inv.quantity.is_some_and(|q| q > Decimal::ZERO) {
                rc.warn(
                    ReportCode::StockStatusIgnored,
                    line,
                    Some(col::IS_IN_STOCK),
                    "Le produit est marqué « en rupture » avec une quantité positive : Gelyan déduit la disponibilité de la quantité.",
                );
            }
        }
        any.then_some(inv)
    }

    fn category_requests(
        &self,
        raw: &str,
        line: u64,
        rc: &mut RowCtx<'_>,
    ) -> (Vec<CategoryRequest>, Vec<String>) {
        let mut out: Vec<CategoryRequest> = Vec::new();
        let mut fragments = Vec::new();
        for levels in magento::parse_category_paths(raw) {
            if levels.len() == 1
                && !out.is_empty()
                && !self.mappings.category_root.contains_key(&levels[0])
            {
                // `Pulls, gilets` split by the format: offer the re-joined name.
                if let Some(prev) = out.last_mut()
                    && let Some(last) = prev.levels.last()
                {
                    let mut alt = prev.levels.clone();
                    alt.pop();
                    alt.push(format!("{last}, {}", levels[0]));
                    prev.comma_alternative = Some(alt);
                }
                fragments.push(levels[0].clone());
                continue;
            }
            let root_value = &levels[0];
            let text = levels.join("/");
            match self.mappings.category_root.get(root_value) {
                Some(root_id) => out.push(CategoryRequest {
                    root_id: *root_id,
                    levels: levels[1..]
                        .iter()
                        .filter(|l| !l.is_empty())
                        .cloned()
                        .collect(),
                    comma_alternative: None,
                    text,
                }),
                None => rc.error(
                    ReportCode::MappingMissing,
                    line,
                    Some(col::CATEGORIES),
                    format!(
                        "La catégorie racine {} n'a pas de correspondance.",
                        quote(root_value)
                    ),
                ),
            }
        }
        (out, fragments)
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn attribute_patches(
        &self,
        raw: &str,
        line: u64,
        set_id: Option<Uuid>,
        registry: &mut OptionRegistry,
        plan: &mut ProductPlan,
        rc: &mut RowCtx<'_>,
        global_row: bool,
    ) -> (BTreeMap<String, AttrPatch>, BTreeMap<String, AttrPatch>) {
        let mut globals = BTreeMap::new();
        let mut i18n = BTreeMap::new();
        let (pairs, orphan) = magento::parse_additional_attributes(raw);
        if orphan {
            rc.warn(
                ReportCode::ValueFragmentAttached,
                line,
                Some(col::ADDITIONAL_ATTRIBUTES),
                "Le début de la cellule n'a pas la forme « code=valeur » : il est ignoré.",
            );
        }
        let set = set_id.and_then(|id| self.ctx.attribute_set(id));
        let lang = self.options.export_language;
        for pair in pairs {
            let Some(attr) = self.ctx.attributes.get(&pair.code) else {
                rc.grouped(
                    Severity::Warning,
                    ReportCode::AttributeUnknown,
                    line,
                    Some(col::ADDITIONAL_ATTRIBUTES),
                    format!(
                        "L'attribut {} n'existe pas dans Gelyan : ses valeurs sont ignorées. Créez-le puis importez à nouveau le fichier.",
                        quote(&pair.code)
                    ),
                );
                continue;
            };
            if pair.fragment_attached {
                rc.warn(
                    ReportCode::ValueFragmentAttached,
                    line,
                    Some(col::ADDITIONAL_ATTRIBUTES),
                    format!(
                        "La valeur de {} contient une virgule : le texte qui la suit a été rattaché à cette valeur. Vérifiez-la après l'import.",
                        quote(&pair.code)
                    ),
                );
            }
            if set.is_some_and(|s| !s.attribute_ids.contains(&attr.id)) {
                rc.grouped(
                    Severity::Warning,
                    ReportCode::AttributeNotInSet,
                    line,
                    Some(col::ADDITIONAL_ATTRIBUTES),
                    format!(
                        "L'attribut {} ne fait pas partie du jeu d'attributs du produit : ses valeurs sont ignorées.",
                        quote(&pair.code)
                    ),
                );
                continue;
            }
            if !global_row && !attr.is_translatable {
                // A per-store value of a global attribute cannot be kept.
                continue;
            }
            let value = pair.value.trim();
            let patch = if value == magento::EMPTY_VALUE_MARKER {
                if attr.is_required {
                    rc.error(
                        ReportCode::ValueInvalid,
                        line,
                        Some(col::ADDITIONAL_ATTRIBUTES),
                        format!(
                            "L'attribut {} est obligatoire : il ne peut pas être vidé.",
                            quote(&attr.code)
                        ),
                    );
                    continue;
                }
                Patch::Clear
            } else if value.is_empty() {
                continue;
            } else {
                match self.attribute_value(attr, value, lang, registry, plan, line, rc) {
                    Some(v) => Patch::Set(v),
                    None => continue,
                }
            };
            if attr.is_translatable {
                i18n.insert(attr.code.clone(), patch);
            } else {
                globals.insert(attr.code.clone(), patch);
            }
        }
        (globals, i18n)
    }

    #[allow(clippy::too_many_arguments)]
    fn attribute_value(
        &self,
        attr: &AttributeRef,
        value: &str,
        lang: super::model::ExportLanguage,
        registry: &mut OptionRegistry,
        plan: &mut ProductPlan,
        line: u64,
        rc: &mut RowCtx<'_>,
    ) -> Option<serde_json::Value> {
        let invalid = |rc: &mut RowCtx<'_>, what: &str| {
            rc.error(
                ReportCode::ValueInvalid,
                line,
                Some(col::ADDITIONAL_ATTRIBUTES),
                format!(
                    "Valeur {} invalide pour l'attribut {} ({what}).",
                    quote(value),
                    quote(&attr.code)
                ),
            );
        };
        match attr.data_type.as_str() {
            "text" => Some(serde_json::Value::String(value.to_owned())),
            "integer" => match value.parse::<i64>() {
                Ok(n) => Some(serde_json::Value::from(n)),
                Err(_) => {
                    // `12.0000` from a decimal export of an integer attribute.
                    match magento::parse_decimal(value) {
                        Some(d) if d.fract().is_zero() => d
                            .trunc()
                            .to_string()
                            .parse::<i64>()
                            .ok()
                            .map(serde_json::Value::from),
                        _ => {
                            invalid(rc, "nombre entier attendu");
                            None
                        }
                    }
                }
            },
            "decimal" => match magento::parse_decimal(value) {
                Some(d) => Some(serde_json::Value::String(d.normalize().to_string())),
                None => {
                    invalid(rc, "nombre décimal attendu");
                    None
                }
            },
            "boolean" => match magento::parse_boolean_label(value) {
                Some(b) => Some(serde_json::Value::Bool(b)),
                None => {
                    invalid(rc, "oui ou non attendu");
                    None
                }
            },
            "date" => match magento::parse_date(value, self.options.date_format) {
                Some(d) => Some(serde_json::Value::String(iso_date(d))),
                None => {
                    rc.error(
                        ReportCode::DateInvalid,
                        line,
                        Some(col::ADDITIONAL_ATTRIBUTES),
                        format!(
                            "Date {} invalide pour l'attribut {}.",
                            quote(value),
                            quote(&attr.code)
                        ),
                    );
                    None
                }
            },
            "select" => self
                .option_code(attr, value, lang, registry, plan, line, rc)
                .map(serde_json::Value::String),
            "multiselect" => {
                let mut codes = Vec::new();
                for label in magento::split_multiselect(value) {
                    let code = self.option_code(attr, &label, lang, registry, plan, line, rc)?;
                    if !codes.contains(&code) {
                        codes.push(code);
                    }
                }
                Some(serde_json::Value::Array(
                    codes.into_iter().map(serde_json::Value::String).collect(),
                ))
            }
            other => {
                invalid(rc, &format!("type {other} non géré"));
                None
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn option_code(
        &self,
        attr: &AttributeRef,
        label: &str,
        lang: super::model::ExportLanguage,
        registry: &mut OptionRegistry,
        plan: &mut ProductPlan,
        line: u64,
        rc: &mut RowCtx<'_>,
    ) -> Option<String> {
        if let Some(code) = attr.find_option(label, lang) {
            return Some(code.to_owned());
        }
        if !self.options.create_options {
            rc.error(
                ReportCode::OptionMissing,
                line,
                Some(col::ADDITIONAL_ATTRIBUTES),
                format!(
                    "L'option {} n'existe pas pour l'attribut {} (création des options désactivée).",
                    quote(label),
                    quote(&attr.code)
                ),
            );
            return None;
        }
        let (code, first) = registry.code_for(attr, label);
        if first {
            rc.info(
                ReportCode::OptionCreated,
                line,
                Some(col::ADDITIONAL_ATTRIBUTES),
                format!(
                    "Nouvelle option {} pour l'attribut {}.",
                    quote(label.trim()),
                    quote(&attr.code)
                ),
            );
        }
        if !plan
            .options_to_create
            .iter()
            .any(|o| o.attribute_code == attr.code && o.code == code)
        {
            plan.options_to_create.push(OptionToCreate {
                attribute_code: attr.code.clone(),
                code: code.clone(),
                label: label.trim().to_owned(),
            });
        }
        Some(code)
    }

    fn images(&self, row: &SourceRow, rc: &mut RowCtx<'_>) -> Vec<ImageRequest> {
        let c = self.columns;
        let lang = self.options.export_language.code().to_owned();
        let mut out: Vec<ImageRequest> = Vec::new();
        let hidden: BTreeSet<String> = row
            .cell(c, col::HIDE_FROM_PRODUCT_PAGE)
            .value()
            .map(|v| {
                magento::split_list(v)
                    .iter()
                    .map(|p| magento::normalize_image_path(p))
                    .collect()
            })
            .unwrap_or_default();
        let label = |column: &str| row.cell(c, column).trimmed().map(str::to_owned);
        let push = |path: String,
                    role: &'static str,
                    column: &'static str,
                    alt: Option<String>,
                    out: &mut Vec<ImageRequest>| {
            if path.is_empty() || out.iter().any(|i| i.path == path) {
                return;
            }
            let mut alt_map = BTreeMap::new();
            if let Some(a) = alt {
                alt_map.insert(lang.clone(), a);
            }
            out.push(ImageRequest {
                path,
                role,
                column,
                alt: alt_map,
            });
        };
        let base = image_path(row.cell(c, col::BASE_IMAGE));
        match base {
            Some(p) => push(
                p,
                "main",
                col::BASE_IMAGE,
                label(col::BASE_IMAGE_LABEL),
                &mut out,
            ),
            None => {
                if let Some(p) = image_path(row.cell(c, col::SMALL_IMAGE)) {
                    push(
                        p,
                        "main",
                        col::SMALL_IMAGE,
                        label(col::SMALL_IMAGE_LABEL),
                        &mut out,
                    );
                }
            }
        }
        if let Some(raw) = row.cell(c, col::ADDITIONAL_IMAGES).value() {
            let labels = row
                .cell(c, col::ADDITIONAL_IMAGE_LABELS)
                .value()
                .map(magento::split_aligned)
                .unwrap_or_default();
            for (i, p) in magento::split_aligned(raw).into_iter().enumerate() {
                let path = magento::normalize_image_path(&p);
                if path.is_empty() || path == "no_selection" || hidden.contains(&path) {
                    continue;
                }
                let alt = labels.get(i).filter(|l| !l.is_empty()).cloned();
                push(path, "gallery", col::ADDITIONAL_IMAGES, alt, &mut out);
            }
        }
        if let Some(p) = image_path(row.cell(c, col::THUMBNAIL_IMAGE)) {
            push(
                p,
                "thumbnail",
                col::THUMBNAIL_IMAGE,
                label(col::THUMBNAIL_IMAGE_LABEL),
                &mut out,
            );
        }
        let _ = rc;
        out
    }
}

fn image_path(cell: Cell<'_>) -> Option<String> {
    let path = magento::normalize_image_path(cell.trimmed()?);
    (!path.is_empty() && path != "no_selection").then_some(path)
}

/// Names and meta texts are single-line plain text.
fn single_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[must_use]
pub fn iso_date(d: Date) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
}
