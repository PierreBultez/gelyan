//! Configurable parents and their children (`product-csv-import.md` §3.9), validated the same
//! way by the dry-run check and by pass 2 of the apply job.

use std::collections::{BTreeSet, HashMap};

use uuid::Uuid;

use super::context::ImportContext;
use super::magento::{VariationGroup, col, variation_axis_codes};
use super::model::{ImportOptions, MAX_VARIANTS_PER_PARENT, ReportCode, Severity};
use super::report::{ReportBuffer, ReportEntry, quote};

/// What the link step needs to know about a child.
#[derive(Debug, Clone)]
pub struct ChildInfo {
    pub id: Option<Uuid>,
    pub product_type: String,
    pub attribute_set_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub attributes: serde_json::Value,
}

/// What the parent needs.
#[derive(Debug, Clone)]
pub struct ParentInfo {
    pub sku: String,
    pub line: u64,
    pub id: Option<Uuid>,
    pub attribute_set_id: Uuid,
    pub axis_attribute_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Default)]
pub struct LinkPlan {
    /// Axes to set on the parent (empty when it already has them).
    pub set_axes: Vec<Uuid>,
    /// Children to attach (SKU, known id).
    pub attach: Vec<(String, Option<Uuid>)>,
    /// Children already attached to this parent.
    pub already_attached: u64,
    pub errors: u64,
}

/// Validate the variations of one parent.
#[allow(clippy::too_many_lines)]
pub fn plan_links(
    parent: &ParentInfo,
    groups: &[VariationGroup],
    children: &HashMap<String, ChildInfo>,
    ctx: &ImportContext,
    options: &ImportOptions,
    report: &mut ReportBuffer,
) -> Option<LinkPlan> {
    let line = parent.line;
    let mut out = LinkPlan::default();
    let err = |report: &mut ReportBuffer, code: ReportCode, msg: String, out: &mut LinkPlan| {
        out.errors += 1;
        report.push(ReportEntry::new(
            Severity::Error,
            code,
            Some(line),
            Some(&parent.sku),
            Some(col::VARIATIONS),
            msg,
        ));
    };
    if groups.is_empty() {
        return None;
    }
    if groups.len() > MAX_VARIANTS_PER_PARENT {
        err(
            report,
            ReportCode::VariantLimitExceeded,
            format!(
                "Le produit configurable a {} variantes : Gelyan en accepte {MAX_VARIANTS_PER_PARENT} au plus par produit.",
                groups.len()
            ),
            &mut out,
        );
        return None;
    }
    let set = ctx.attribute_set(parent.attribute_set_id);
    let mut axes = Vec::new();
    for code in variation_axis_codes(groups) {
        match ctx.attributes.get(&code) {
            Some(a)
                if a.data_type == "select"
                    && !a.is_translatable
                    && a.is_variant_axis
                    && set.is_some_and(|s| s.attribute_ids.contains(&a.id)) =>
            {
                axes.push(a);
            }
            _ => {
                err(
                    report,
                    ReportCode::AxisInvalid,
                    format!(
                        "L'attribut {} ne peut pas servir d'axe de variante : il doit exister, être une liste à choix unique non traduite marquée « axe de variante », et faire partie du jeu d'attributs du produit.",
                        quote(&code)
                    ),
                    &mut out,
                );
                return Some(out);
            }
        }
    }
    let axis_ids: Vec<Uuid> = axes.iter().map(|a| a.id).collect();
    if parent.axis_attribute_ids.is_empty() {
        out.set_axes.clone_from(&axis_ids);
    } else if parent.axis_attribute_ids.iter().collect::<BTreeSet<_>>()
        != axis_ids.iter().collect::<BTreeSet<_>>()
    {
        err(
            report,
            ReportCode::AxisInvalid,
            "Le produit configurable a déjà d'autres axes de variante dans Gelyan.".to_owned(),
            &mut out,
        );
        return Some(out);
    }

    let mut combos: BTreeSet<Vec<String>> = BTreeSet::new();
    for group in groups {
        let sku = &group.child_sku;
        let Some(child) = children.get(sku) else {
            err(
                report,
                ReportCode::VariantMissing,
                format!(
                    "La variante {} n'existe ni dans le fichier ni dans Gelyan.",
                    quote(sku)
                ),
                &mut out,
            );
            continue;
        };
        if !matches!(child.product_type.as_str(), "simple" | "virtual") {
            err(
                report,
                ReportCode::VariantMissing,
                format!(
                    "La variante {} n'est pas un produit simple ou virtuel.",
                    quote(sku)
                ),
                &mut out,
            );
            continue;
        }
        if child.attribute_set_id != parent.attribute_set_id {
            err(
                report,
                ReportCode::VariantAxisMismatch,
                format!(
                    "La variante {} n'a pas le même jeu d'attributs que le produit configurable.",
                    quote(sku)
                ),
                &mut out,
            );
            continue;
        }
        let attached_here = parent.id.is_some() && child.parent_id == parent.id;
        if let Some(other) = child.parent_id
            && !attached_here
        {
            let _ = other;
            err(
                report,
                ReportCode::VariantAttachedElsewhere,
                format!(
                    "La variante {} est déjà rattachée à un autre produit configurable.",
                    quote(sku)
                ),
                &mut out,
            );
            continue;
        }
        let mut combo = Vec::new();
        let mut ok = true;
        for attr in &axes {
            let label = group
                .axes
                .iter()
                .find(|(c, _)| *c == attr.code)
                .map(|(_, l)| l.as_str());
            let Some(label) = label else {
                err(
                    report,
                    ReportCode::VariantAxisMismatch,
                    format!(
                        "La variante {} n'a pas de valeur pour l'axe {}.",
                        quote(sku),
                        quote(&attr.code)
                    ),
                    &mut out,
                );
                ok = false;
                break;
            };
            let Some(code) = attr.find_option(label, options.export_language) else {
                err(
                    report,
                    ReportCode::OptionMissing,
                    format!(
                        "L'option {} de l'axe {} n'existe pas.",
                        quote(label),
                        quote(&attr.code)
                    ),
                    &mut out,
                );
                ok = false;
                break;
            };
            let child_value = child
                .attributes
                .get(&attr.code)
                .and_then(serde_json::Value::as_str);
            if child_value != Some(code) {
                err(
                    report,
                    ReportCode::VariantAxisMismatch,
                    format!(
                        "La valeur {} de l'axe {} ne correspond pas aux attributs de la variante {}.",
                        quote(label),
                        quote(&attr.code),
                        quote(sku)
                    ),
                    &mut out,
                );
                ok = false;
                break;
            }
            combo.push(code.to_owned());
        }
        if !ok {
            continue;
        }
        if !combos.insert(combo) {
            err(
                report,
                ReportCode::VariantCombinationDuplicate,
                format!(
                    "La variante {} a la même combinaison d'axes qu'une autre variante du produit.",
                    quote(sku)
                ),
                &mut out,
            );
            continue;
        }
        if attached_here {
            out.already_attached += 1;
        } else {
            out.attach.push((sku.clone(), child.id));
        }
    }
    Some(out)
}
