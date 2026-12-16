//! Configurable parents and their children (`product-csv-import.md` §3.9), validated the same
//! way by the dry-run check and by pass 2 of the apply job.

use std::collections::{BTreeMap, BTreeSet, HashMap};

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
    /// Variants already attached in Gelyan (counted against the 200-variant cap).
    pub existing_variants: u64,
    /// Id and attributes of the variants already attached, whose combinations are taken.
    pub existing_children: Vec<(Uuid, serde_json::Value)>,
    /// Axis labels of `configurable_variation_labels`, for messages only (P14D-066).
    pub axis_labels: BTreeMap<String, String>,
}

impl ParentInfo {
    /// How an axis is named in a message: the file's label when it gives one, with the code.
    fn axis_name(&self, code: &str) -> String {
        match self.axis_labels.get(code) {
            Some(label) => format!("{} ({code})", quote(label)),
            None => quote(code),
        }
    }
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
                        parent.axis_name(&code)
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

    // Combinations already taken by variants attached in Gelyan that the file does not list
    // again (P14D-039). A child the file lists again is checked as a file child.
    let mut combos: BTreeSet<Vec<String>> = BTreeSet::new();
    let replayed: BTreeSet<Uuid> = groups
        .iter()
        .filter_map(|g| children.get(&g.child_sku).and_then(|c| c.id))
        .collect();
    for (id, attrs) in &parent.existing_children {
        if replayed.contains(id) {
            continue;
        }
        let combo: Option<Vec<String>> = axes
            .iter()
            .map(|a| {
                attrs
                    .get(&a.code)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .collect();
        if let Some(combo) = combo {
            combos.insert(combo);
        }
    }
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
                        parent.axis_name(&attr.code)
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
                        parent.axis_name(&attr.code)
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
                        parent.axis_name(&attr.code),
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
    // The cap covers the variants already in Gelyan plus the new ones (P14D-032).
    let total = parent.existing_variants + out.attach.len() as u64;
    if total > MAX_VARIANTS_PER_PARENT as u64 {
        err(
            report,
            ReportCode::VariantLimitExceeded,
            format!(
                "Le produit configurable aurait {total} variantes avec celles déjà présentes dans Gelyan : il en accepte {MAX_VARIANTS_PER_PARENT} au plus par produit."
            ),
            &mut out,
        );
        out.attach.clear();
    }
    Some(out)
}

/// Record the children a parent's plan attaches, so a later parent of the same run sees them
/// as taken (one child, one parent: P14D-007). `parent_id` is the parent's id, or a stand-in
/// for a parent the dry run has not created.
pub fn reserve_children(
    plan: &LinkPlan,
    parent_id: Uuid,
    children: &mut HashMap<String, ChildInfo>,
) {
    for (sku, _) in &plan.attach {
        if let Some(c) = children.get_mut(sku) {
            c.parent_id = Some(parent_id);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::catalog_import::context::{AttributeRef, AttributeSetRef, OptionRef};

    fn setup() -> (ImportContext, Uuid, HashMap<String, ChildInfo>) {
        let color = Uuid::now_v7();
        let set = Uuid::now_v7();
        let mut ctx = ImportContext::default();
        ctx.attributes.insert(
            "color".to_owned(),
            AttributeRef {
                id: color,
                code: "color".to_owned(),
                data_type: "select".to_owned(),
                is_translatable: false,
                is_variant_axis: true,
                is_required: false,
                options: vec![OptionRef {
                    code: "noir".to_owned(),
                    labels: BTreeMap::from([("fr".to_owned(), "Noir".to_owned())]),
                }],
            },
        );
        ctx.attribute_sets.push(AttributeSetRef {
            id: set,
            code: "vetements".to_owned(),
            attribute_ids: BTreeSet::from([color]),
        });
        let children = HashMap::from([(
            "CH".to_owned(),
            ChildInfo {
                id: Some(Uuid::now_v7()),
                product_type: "simple".to_owned(),
                attribute_set_id: set,
                parent_id: None,
                attributes: serde_json::json!({ "color": "noir" }),
            },
        )]);
        (ctx, set, children)
    }

    fn parent(sku: &str, set: Uuid, existing: u64) -> ParentInfo {
        ParentInfo {
            sku: sku.to_owned(),
            line: 2,
            id: Some(Uuid::now_v7()),
            attribute_set_id: set,
            axis_attribute_ids: Vec::new(),
            existing_variants: existing,
            existing_children: Vec::new(),
            axis_labels: BTreeMap::new(),
        }
    }

    fn group() -> Vec<VariationGroup> {
        vec![VariationGroup {
            child_sku: "CH".to_owned(),
            axes: vec![("color".to_owned(), "Noir".to_owned())],
        }]
    }

    use std::collections::BTreeMap;

    #[test]
    fn the_variant_cap_counts_the_variants_already_in_gelyan() {
        // P14D-032: a parent with 200 variants cannot take one more.
        let (ctx, set, children) = setup();
        let mut report = ReportBuffer::default();
        let o = ImportOptions::default();
        let plan = plan_links(
            &parent("P", set, 199),
            &group(),
            &children,
            &ctx,
            &o,
            &mut report,
        )
        .unwrap();
        assert_eq!(plan.attach.len(), 1);
        assert_eq!(plan.errors, 0);
        let plan = plan_links(
            &parent("P", set, 200),
            &group(),
            &children,
            &ctx,
            &o,
            &mut report,
        )
        .unwrap();
        assert!(plan.attach.is_empty());
        assert_eq!(report.entries[0].code, ReportCode::VariantLimitExceeded);
    }

    #[test]
    fn axes_are_named_by_the_file_labels_in_messages() {
        // P14D-066: `configurable_variation_labels` names the axis; the code stays its identity.
        let (ctx, set, children) = setup();
        let mut report = ReportBuffer::default();
        let mut p = parent("P", set, 0);
        p.axis_labels = super::super::magento::parse_variation_labels("color=Couleur, size=Taille");
        let groups = vec![VariationGroup {
            child_sku: "CH".to_owned(),
            axes: vec![("color".to_owned(), "Rose".to_owned())],
        }];
        let _ = plan_links(
            &p,
            &groups,
            &children,
            &ctx,
            &ImportOptions::default(),
            &mut report,
        );
        let msg = &report.entries[0].message;
        assert!(msg.contains("« Couleur » (color)"), "{msg}");
    }

    #[test]
    fn combinations_of_attached_variants_are_taken() {
        // P14D-039: a variant already attached outside the file holds its combination.
        let (ctx, set, children) = setup();
        let mut report = ReportBuffer::default();
        let mut p = parent("P", set, 1);
        p.existing_children = vec![(Uuid::now_v7(), serde_json::json!({ "color": "noir" }))];
        let plan = plan_links(
            &p,
            &group(),
            &children,
            &ctx,
            &ImportOptions::default(),
            &mut report,
        )
        .unwrap();
        assert!(plan.attach.is_empty());
        assert_eq!(
            report.entries[0].code,
            ReportCode::VariantCombinationDuplicate
        );
    }

    #[test]
    fn a_child_reserved_by_one_parent_is_refused_to_the_next() {
        // P14D-007: two parents of the same file claim one child.
        let (ctx, set, mut children) = setup();
        let mut report = ReportBuffer::default();
        let o = ImportOptions::default();
        let first = parent("P1", set, 0);
        let plan = plan_links(&first, &group(), &children, &ctx, &o, &mut report).unwrap();
        assert_eq!(plan.attach.len(), 1);
        reserve_children(&plan, first.id.unwrap(), &mut children);
        let plan = plan_links(
            &parent("P2", set, 0),
            &group(),
            &children,
            &ctx,
            &o,
            &mut report,
        )
        .unwrap();
        assert!(plan.attach.is_empty());
        assert_eq!(report.entries[0].code, ReportCode::VariantAttachedElsewhere);
    }
}
