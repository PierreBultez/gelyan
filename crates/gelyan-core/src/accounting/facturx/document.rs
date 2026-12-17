use std::collections::BTreeMap;

use gelyan_ext::AccountingDocumentKind;
use gelyan_types::{GelyanError, round_currency};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use rust_decimal::Decimal;
use serde_json::Value;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::invoicing::{
    ChannelInvoicingSettings, db_err, get_credit_memo_conn, get_invoice_conn, legacy_shipping_vat,
    snapshot_amount,
};
use crate::promotions::AppliedRuleSnapshot;

use super::{
    AllowanceCharge, AppliedRuleNote, Document, Line, LineAllowance, Party, PaymentMeans,
    PostalAddress, Vat, VatBreakdown, VatCategory, is_invoice, render_error,
};

struct DocumentContext {
    timezone: String,
    issued_at: OffsetDateTime,
    referenced_at: Option<OffsetDateTime>,
    invoice_timezone: Option<String>,
    shipping_vat_group: Option<Value>,
    shipping_address: Option<sqlx::types::Json<PostalAddress>>,
    pickup_point_snapshot: Option<Value>,
    applied_rules_snapshot: Value,
    channel_tax_included: bool,
    delivered_at: Option<OffsetDateTime>,
    provider_code: Option<String>,
}

async fn document_context(
    conn: &mut PgConnection,
    kind: AccountingDocumentKind,
    id: Uuid,
) -> Result<DocumentContext, GelyanError> {
    sqlx::query_as!(
        DocumentContext,
        r#"
        WITH document AS (
            SELECT id, order_id, legal_entity_id, issued_at, shipping_vat_group, seller_snapshot,
                   id AS invoice_id
            FROM invoices WHERE id = $1 AND $2
            UNION ALL
            SELECT id, order_id, legal_entity_id, issued_at, shipping_vat_group, seller_snapshot,
                   invoice_id
            FROM credit_memos WHERE id = $1 AND NOT $2
        )
        SELECT COALESCE(d.seller_snapshot->>'timezone', le.timezone) AS "timezone!",
               d.issued_at AS "issued_at!",
               CASE WHEN $2 THEN NULL ELSE i.issued_at END AS "referenced_at?",
               i.seller_snapshot->>'timezone' AS "invoice_timezone?",
               d.shipping_vat_group AS "shipping_vat_group?",
               o.shipping_address_snapshot AS "shipping_address?: sqlx::types::Json<PostalAddress>",
               o.pickup_point_snapshot AS "pickup_point_snapshot?",
               o.applied_rules_snapshot AS "applied_rules_snapshot!",
               ch.default_tax_included AS "channel_tax_included!",
               (SELECT max(s.delivered_at) FROM shipments s
                WHERE s.order_id = d.order_id AND s.delivered_at <= d.issued_at) AS "delivered_at?",
               COALESCE(
                   (SELECT r.provider_code FROM payment_refunds r WHERE r.credit_memo_id = d.id AND NOT $2),
                   (SELECT p.provider_code FROM order_payments p
                    WHERE p.order_id = d.order_id AND p.amount_captured > 0
                      AND NOT EXISTS (SELECT 1 FROM payment_refunds anomaly
                                      WHERE anomaly.order_payment_id = p.id AND anomaly.credit_memo_id IS NULL)
                    ORDER BY p.attempt_number, p.id LIMIT 1)
               ) AS "provider_code?"
        FROM document d
        JOIN orders o ON o.id = d.order_id
        JOIN channels ch ON ch.id = o.channel_id
        JOIN legal_entities le ON le.id = d.legal_entity_id
        JOIN invoices i ON i.id = d.invoice_id
        "#,
        id,
        is_invoice(kind),
    )
    .fetch_one(conn)
    .await
    .map_err(db_err)
}

pub(super) async fn load_document(
    conn: &mut PgConnection,
    kind: AccountingDocumentKind,
    id: Uuid,
) -> Result<(Document, Uuid), GelyanError> {
    let ctx = document_context(conn, kind, id).await?;
    let mut order_applied_rules: Vec<AppliedRuleSnapshot> =
        serde_json::from_value(ctx.applied_rules_snapshot.clone()).unwrap_or_default();
    // Labels frozen before the label validation existed may still hold control characters that
    // XML 1.0 refuses; render them as spaces instead of failing the invoice (review P14E-002).
    for rule in &mut order_applied_rules {
        rule.label = printable_label(&rule.label);
    }
    // The discount amounts' VAT basis as frozen with the order; the channel's current setting is
    // only the fallback for orders placed before the snapshot recorded it (review P14E-036).
    let discounts_tax_included = order_applied_rules
        .iter()
        .find_map(|rule| rule.amounts_tax_included)
        .unwrap_or(ctx.channel_tax_included);
    let line_allowance_label = {
        let line_labels: Vec<&str> = order_applied_rules
            .iter()
            .filter(|rule| rule.discount_amount.amount > Decimal::ZERO)
            .map(|rule| rule.label.trim())
            .filter(|label| !label.is_empty())
            .collect();
        if !line_labels.is_empty() {
            line_labels.join(" + ")
        } else {
            let all_labels: Vec<&str> = order_applied_rules
                .iter()
                .map(|rule| rule.label.trim())
                .filter(|label| !label.is_empty())
                .collect();
            if all_labels.is_empty() {
                "Remise".to_owned()
            } else {
                all_labels.join(" + ")
            }
        }
    };
    // Rule shares per order item (frozen by PlaceOrder), so each BG-27 allowance carries the label
    // of the rule that actually discounted that line (review CR-05).
    let mut rule_shares_by_item: std::collections::BTreeMap<Uuid, Vec<(String, Decimal)>> =
        std::collections::BTreeMap::new();
    for rule in &order_applied_rules {
        // A blank label keeps its share under a neutral "Remise" rather than handing the whole
        // allowance to the other rule of the line (counter-review CC-09).
        let label = match rule.label.trim() {
            "" => "Remise",
            label => label,
        };
        for share in &rule.line_shares {
            if share.amount.amount > Decimal::ZERO {
                rule_shares_by_item
                    .entry(share.item_id)
                    .or_default()
                    .push((label.to_owned(), share.amount.amount));
            }
        }
    }
    let applied_rules = if is_invoice(kind) {
        order_applied_rules
            .iter()
            .map(|rule| AppliedRuleNote {
                label: rule.label.clone(),
                coupon_code: rule.coupon_code.clone(),
                discount_amount_display: (rule.discount_amount.amount > Decimal::ZERO)
                    .then(|| rule.discount_amount_display.clone()),
                shipping_discount_display: (rule.shipping_discount_amount.amount > Decimal::ZERO)
                    .then(|| rule.shipping_discount_amount_display.clone()),
            })
            .collect()
    } else {
        Vec::new()
    };
    let (
        number,
        entity,
        order,
        currency,
        minor_units,
        seller,
        buyer,
        tax_snapshot,
        subtotal,
        discount,
        shipping,
        shipping_tax,
        tax,
        rounding,
        grand,
        notes,
        reference,
        adjustment,
        mut lines,
    ) = if is_invoice(kind) {
        let row = get_invoice_conn(conn, id).await?;
        let minor_units = row.currency_minor_units;
        let lines = row
            .items
            .into_iter()
            .map(|line| {
                make_line(
                    line.sku,
                    line.product_name,
                    line.qty,
                    line.unit_price_excl_tax,
                    line.row_total_excl_tax,
                    line.row_discount_amount,
                    AllowanceHistory::default(),
                    rule_shares_by_item
                        .get(&line.order_item_id)
                        .map_or(&[][..], Vec::as_slice),
                    &line_allowance_label,
                    minor_units,
                    &line.vat_category_code,
                    line.tax_rate,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        (
            row.invoice_number,
            row.legal_entity_id,
            row.order_number,
            row.currency_code,
            minor_units,
            row.seller_snapshot,
            row.buyer_snapshot,
            row.tax_breakdown_snapshot,
            row.subtotal_excl_tax,
            row.discount_amount,
            row.shipping_excl_tax,
            row.shipping_tax_amount,
            row.tax_amount,
            row.rounding_amount,
            row.grand_total,
            row.notes,
            None,
            None,
            lines,
        )
    } else {
        let row = get_credit_memo_conn(conn, id).await?;
        let minor_units = row.currency_minor_units;
        let histories = allowance_histories(conn, id, minor_units).await?;
        let lines = row
            .items
            .into_iter()
            .map(|line| {
                make_line(
                    line.sku,
                    line.product_name,
                    line.qty,
                    line.unit_price_excl_tax,
                    line.row_total_excl_tax,
                    line.row_discount_amount,
                    histories
                        .get(&line.order_item_id)
                        .cloned()
                        .unwrap_or_default(),
                    rule_shares_by_item
                        .get(&line.order_item_id)
                        .map_or(&[][..], Vec::as_slice),
                    &line_allowance_label,
                    minor_units,
                    &line.vat_category_code,
                    line.tax_rate,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let reference = Some((
            row.invoice_number,
            local_date(
                ctx.referenced_at
                    .ok_or_else(|| render_error("missing parent invoice date"))?,
                ctx.invoice_timezone.as_deref().unwrap_or(&ctx.timezone),
            )?,
        ));
        let adjustment = if row.adjustment_amount.is_zero() {
            None
        } else {
            Some(AllowanceCharge {
                label: row
                    .adjustment_label
                    .ok_or_else(|| render_error("missing adjustment label"))?,
                reason_code: None,
                amount: row.adjustment_amount.abs(),
                charge: row.adjustment_amount.is_sign_positive(),
                vat: vat(&row.adjustment_vat_category_code, row.adjustment_tax_rate)?,
            })
        };
        (
            row.credit_memo_number,
            row.legal_entity_id,
            row.order_number,
            row.currency_code,
            row.currency_minor_units,
            row.seller_snapshot,
            row.buyer_snapshot,
            row.tax_breakdown_snapshot,
            row.subtotal_excl_tax,
            row.discount_amount,
            row.shipping_excl_tax,
            row.shipping_tax_amount,
            row.tax_amount,
            Decimal::ZERO,
            row.grand_total,
            row.reason,
            reference,
            adjustment,
            lines,
        )
    };
    let issue_date = local_date(ctx.issued_at, &ctx.timezone)?;
    let exemption = string(&seller, "vat_exemption_mention");
    let mut charges: Vec<_> = adjustment.into_iter().collect();
    if !shipping.is_zero() {
        let shipping_vat = match ctx.shipping_vat_group {
            Some(group) => snapshot_vat(&group)?,
            None => {
                let legacy = legacy_shipping_vat(
                    &tax_snapshot,
                    shipping,
                    shipping_tax,
                    minor_units,
                    exemption.as_deref(),
                )?;
                vat(legacy.vat_category_code.as_str(), legacy.rate)?
            }
        };
        charges.push(AllowanceCharge {
            label: if is_invoice(kind) {
                "Frais de port"
            } else {
                "Remboursement des frais de port"
            }
            .to_owned(),
            reason_code: Some("FC"),
            amount: shipping,
            charge: true,
            vat: shipping_vat,
        });
    }
    let mut vat_groups = BTreeMap::new();
    let groups = tax_snapshot
        .as_array()
        .ok_or_else(|| render_error("invalid VAT breakdown snapshot"))?;
    for entry in groups {
        let vat = snapshot_vat(entry)?;
        vat_groups.insert(
            vat,
            VatBreakdown {
                vat,
                net: snapshot_amount(entry, "taxable_amount")
                    .ok_or_else(|| render_error("missing taxable amount"))?,
                tax: snapshot_amount(entry, "vat_amount")
                    .ok_or_else(|| render_error("missing VAT amount"))?,
                exemption_code: string(entry, "exemption_reason_code"),
                exemption_text: string(entry, "exemption_mention"),
            },
        );
    }
    if lines.is_empty() {
        // CII requires a line even for a shipping-only credit (BR-16). Keep the
        // actual refund and its VAT in their document-level charge group.
        let vat = charges
            .first()
            .ok_or_else(|| render_error("empty accounting document"))?
            .vat;
        lines.push(Line {
            sku: String::new(),
            name: "Régularisation sans retour d’article".to_owned(),
            quantity: Decimal::ONE,
            unit_price: Decimal::ZERO,
            net: Decimal::ZERO,
            vat,
            allowances: Vec::new(),
        });
    }
    for line in &lines {
        // Fully discounted lines are omitted from Gelyan's zero-value tax snapshot.
        let (code, text) = match line.vat.category {
            VatCategory::E => (
                Some(crate::tax::VATEX_FR_FRANCHISE.to_owned()),
                exemption.clone(),
            ),
            VatCategory::G => (
                Some("VATEX-EU-G".to_owned()),
                Some("Exportation exonérée de TVA".to_owned()),
            ),
            VatCategory::K => (
                Some("VATEX-EU-IC".to_owned()),
                Some("Livraison intracommunautaire exonérée de TVA".to_owned()),
            ),
            VatCategory::AE => (
                Some("VATEX-EU-AE".to_owned()),
                Some("Autoliquidation de la TVA".to_owned()),
            ),
            VatCategory::O => (
                Some("VATEX-EU-O".to_owned()),
                Some("Hors champ de la TVA".to_owned()),
            ),
            VatCategory::S | VatCategory::Z => (None, None),
        };
        vat_groups.entry(line.vat).or_insert(VatBreakdown {
            vat: line.vat,
            net: Decimal::ZERO,
            tax: Decimal::ZERO,
            exemption_code: code,
            exemption_text: text,
        });
    }
    let vat_breakdown: Vec<_> = vat_groups.into_values().collect();
    if !discount.is_zero() {
        let residuals = discount_residuals(&lines, &charges, &vat_breakdown, discount)?;
        charges.extend(residuals);
    }

    let default_payment_terms = ChannelInvoicingSettings::default().invoice_payment_terms_text;
    let payment_terms = if is_invoice(kind) {
        string(&seller, "invoice_payment_terms_text").unwrap_or(default_payment_terms)
    } else {
        "Avoir à rembourser selon les conditions de la commande.".to_owned()
    };
    let payment = match ctx.provider_code.as_deref() {
        Some("stripe") => Some(PaymentMeans::Card),
        Some("bank_transfer") => Some(PaymentMeans::BankTransfer),
        _ => None,
    };
    let legal_footer = string(&seller, "invoice_footer_legal_notice");
    let notes = notes
        .filter(|note| note != &payment_terms)
        .into_iter()
        .collect();
    let outside_scope = outside_vat_scope(&vat_breakdown);
    let seller_vat_number = if outside_scope || seller["is_vat_exempt"].as_bool() == Some(true) {
        None
    } else {
        string(&seller, "vat_number")
    };
    let buyer_name = string(&buyer, "buyer_company_name").unwrap_or_else(|| {
        format!(
            "{} {}",
            buyer["customer_first_name"].as_str().unwrap_or_default(),
            buyer["customer_last_name"].as_str().unwrap_or_default()
        )
        .trim()
        .to_owned()
    });
    let doc = Document {
        kind,
        number,
        order_number: order,
        issue_date,
        issued_at: ctx.issued_at,
        referenced_invoice: reference,
        seller: Party {
            name: string(&seller, "legal_name")
                .ok_or_else(|| render_error("missing legal entity name"))?,
            address: address(&seller, "legal_address")?,
            siren: string(&seller, "siren"),
            siret: string(&seller, "siret"),
            vat_number: seller_vat_number,
        },
        buyer: Party {
            name: buyer_name,
            address: address(&buyer, "billing_address_snapshot")?,
            siren: string(&buyer, "buyer_siren"),
            siret: None,
            vat_number: (!outside_scope)
                .then(|| string(&buyer, "buyer_vat_number"))
                .flatten(),
        },
        delivery_name: ctx
            .pickup_point_snapshot
            .as_ref()
            .and_then(|snap| snap.get("name"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        is_pickup_delivery: ctx.pickup_point_snapshot.is_some(),
        delivery_address: ctx.shipping_address.map(|address| address.0),
        delivery_date: ctx
            .delivered_at
            .map(|timestamp| local_date(timestamp, &ctx.timezone))
            .transpose()?,
        currency,
        minor_units,
        channel_tax_included: discounts_tax_included,
        lines,
        allowances_charges: charges,
        applied_rules,
        vat_breakdown,
        line_total: subtotal,
        tax_total: tax,
        rounding,
        grand_total: grand,
        payment,
        payment_terms,
        notes,
        legal_footer,
    };
    Ok((doc, entity))
}

/// A document is outside VAT scope only when every VAT group is `O`. A mixed O+S document
/// keeps the seller VAT number (BT-31) that `validate_document` requires for its S/Z/G groups.
pub(super) fn outside_vat_scope(vat_breakdown: &[VatBreakdown]) -> bool {
    !vat_breakdown.is_empty()
        && vat_breakdown
            .iter()
            .all(|entry| entry.vat.category == VatCategory::O)
}

/// Residual document discount per VAT group, emitted with its true sign (allowance when the
/// snapshot taxable base is below the lines, charge when above). The signed total must equal
/// `discount_amount`; anything else means the document cannot reconcile and fails the render.
pub(super) fn discount_residuals(
    lines: &[Line],
    charges: &[AllowanceCharge],
    vat_breakdown: &[VatBreakdown],
    discount: Decimal,
) -> Result<Vec<AllowanceCharge>, GelyanError> {
    let mut residuals = Vec::new();
    for entry in vat_breakdown {
        let line_base: Decimal = lines
            .iter()
            .filter(|line| line.vat == entry.vat)
            .map(|line| line.net)
            .sum();
        let adjustment: Decimal = charges
            .iter()
            .filter(|charge| charge.vat == entry.vat)
            .map(|charge| {
                if charge.charge {
                    charge.amount
                } else {
                    -charge.amount
                }
            })
            .sum();
        let amount = line_base + adjustment - entry.net;
        if !amount.is_zero() {
            residuals.push(AllowanceCharge {
                label: "Remise".to_owned(),
                reason_code: None,
                amount: amount.abs(),
                charge: amount.is_sign_negative(),
                vat: entry.vat,
            });
        }
    }
    let allocated: Decimal = residuals
        .iter()
        .map(|entry| {
            if entry.charge {
                -entry.amount
            } else {
                entry.amount
            }
        })
        .sum();
    if allocated != discount {
        return Err(render_error(
            "document discount does not reconcile with VAT",
        ));
    }
    Ok(residuals)
}

fn local_date(timestamp: OffsetDateTime, timezone: &str) -> Result<Date, GelyanError> {
    let ts = Timestamp::from_nanosecond(timestamp.unix_timestamp_nanos()).map_err(render_error)?;
    let tz = TimeZone::get(timezone).map_err(render_error)?;
    Ok(tz.to_datetime(ts).date())
}

fn string(snapshot: &Value, key: &str) -> Option<String> {
    snapshot[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn address(snapshot: &Value, key: &str) -> Result<PostalAddress, GelyanError> {
    serde_json::from_value(snapshot[key].clone()).map_err(render_error)
}

fn snapshot_vat(entry: &Value) -> Result<Vat, GelyanError> {
    let category = entry["vat_category_code"]
        .as_str()
        .ok_or_else(|| render_error("missing VAT category"))?;
    let rate = snapshot_amount(entry, "rate").or_else(|| snapshot_amount(entry, "tax_rate"));
    let rate = if category == "O" {
        Decimal::ZERO
    } else {
        rate.ok_or_else(|| render_error("missing VAT rate"))?
    };
    vat(category, rate)
}

fn vat(category: &str, rate: Decimal) -> Result<Vat, GelyanError> {
    let category =
        serde_json::from_value(Value::String(category.to_owned())).map_err(render_error)?;
    Ok(Vat { category, rate })
}

/// What a line allowance was before this document, per order item: the invoice's HT allowance
/// and, in issue order, the HT allowance of every earlier credit memo of that invoice.
#[derive(Debug, Clone, Default)]
struct AllowanceHistory {
    /// The invoice line's HT allowance (`None` for the invoice itself, or if the line is missing).
    invoice: Option<Decimal>,
    /// HT allowances of the earlier credit memos, oldest first.
    earlier: Vec<Decimal>,
}

/// HT line allowances of the invoice and of the credit memos issued before `credit_memo_id` (same
/// formula as [`make_line`]), so the per-rule split of every memo can be replayed (P14E-042).
async fn allowance_histories(
    conn: &mut PgConnection,
    credit_memo_id: Uuid,
    minor_units: u32,
) -> Result<BTreeMap<Uuid, AllowanceHistory>, GelyanError> {
    type ItemRow = (Uuid, Decimal, Decimal, Decimal, Decimal);
    let allowance = |(_, qty, unit_price, net, row_discount): &ItemRow| {
        if *row_discount <= Decimal::ZERO {
            return Decimal::ZERO;
        }
        (round_currency(*unit_price * *qty, minor_units) - *net).max(Decimal::ZERO)
    };
    let invoice_rows: Vec<ItemRow> = sqlx::query_as(
        r#"
        SELECT item.order_item_id, item.qty, item.unit_price_excl_tax, item.row_total_excl_tax,
               item.row_discount_amount
        FROM credit_memos current
        JOIN invoice_items item ON item.invoice_id = current.invoice_id
        WHERE current.id = $1
        "#,
    )
    .bind(credit_memo_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let memo_rows: Vec<ItemRow> = sqlx::query_as(
        r#"
        SELECT item.order_item_id, item.qty, item.unit_price_excl_tax, item.row_total_excl_tax,
               item.row_discount_amount
        FROM credit_memos current
        JOIN credit_memos earlier
          ON earlier.invoice_id = current.invoice_id
         AND (earlier.issued_at, earlier.id) < (current.issued_at, current.id)
        JOIN credit_memo_items item ON item.credit_memo_id = earlier.id
        WHERE current.id = $1
        ORDER BY earlier.issued_at, earlier.id, item.id
        "#,
    )
    .bind(credit_memo_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let mut histories: BTreeMap<Uuid, AllowanceHistory> = BTreeMap::new();
    for row in &invoice_rows {
        *histories
            .entry(row.0)
            .or_default()
            .invoice
            .get_or_insert(Decimal::ZERO) += allowance(row);
    }
    for row in &memo_rows {
        let amount = allowance(row);
        if amount > Decimal::ZERO {
            histories.entry(row.0).or_default().earlier.push(amount);
        }
    }
    Ok(histories)
}

/// Replace every control character by a space and collapse the runs, so a frozen rule label is
/// always valid XML character data and still readable.
fn printable_label(label: &str) -> String {
    label
        .split(|ch: char| ch.is_control() || !super::is_xml_char(ch))
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

#[allow(clippy::too_many_arguments)]
fn make_line(
    sku: String,
    name: String,
    quantity: Decimal,
    unit_price: Decimal,
    net: Decimal,
    row_discount_amount: Decimal,
    history: AllowanceHistory,
    rule_shares: &[(String, Decimal)],
    allowance_label: &str,
    minor_units: u32,
    category: &str,
    rate: Decimal,
) -> Result<Line, GelyanError> {
    if quantity <= Decimal::ZERO || unit_price < Decimal::ZERO || net < Decimal::ZERO {
        return Err(render_error(
            "a line has non-positive quantity or negative prices",
        ));
    }
    let mut allowances = Vec::new();
    if row_discount_amount > Decimal::ZERO {
        let pre_discount_ht = round_currency(unit_price * quantity, minor_units);
        let ht_allowance = pre_discount_ht - net;
        if ht_allowance > Decimal::ZERO {
            allowances = split_line_allowance(
                ht_allowance,
                &history,
                rule_shares,
                allowance_label,
                minor_units,
            )?;
        }
    }
    Ok(Line {
        sku,
        name,
        quantity,
        unit_price,
        net,
        vat: vat(category, rate)?,
        allowances,
    })
}

/// Split a line's HT allowance into one BG-27 entry per rule share (BT-139 = that rule's label).
/// Shares are proportional to the frozen per-rule amounts and allocated by the largest remainder,
/// so the entries always add up to the line's allowance to the cent. Without frozen shares (orders
/// placed before line shares existed) a single entry with the combined label is kept.
///
/// A credit memo never re-splits on its own: each rule's rounded share on the invoice is its
/// budget, the earlier memos of the invoice are replayed in issue order, and this memo is split on
/// the budgets still open. The memo that credits the rest gets exactly the remainder of every
/// rule, so the memos add up per rule to what the invoice carried (reviews P14E-003, P14E-042).
fn split_line_allowance(
    ht_allowance: Decimal,
    history: &AllowanceHistory,
    rule_shares: &[(String, Decimal)],
    fallback_label: &str,
    minor_units: u32,
) -> Result<Vec<LineAllowance>, GelyanError> {
    let total_share: Decimal = rule_shares.iter().map(|(_, amount)| *amount).sum();
    if rule_shares.len() < 2 || total_share <= Decimal::ZERO {
        let label = rule_shares
            .first()
            .map_or(fallback_label, |(label, _)| label.as_str());
        return Ok(vec![LineAllowance {
            amount: ht_allowance,
            reason_code: "95",
            label: label.to_owned(),
        }]);
    }
    let weights: Vec<Decimal> = rule_shares.iter().map(|(_, share)| *share).collect();
    let invoice_allowance = history
        .invoice
        .unwrap_or_else(|| history.earlier.iter().copied().sum::<Decimal>() + ht_allowance);
    let budgets = allocate_by_weight(invoice_allowance, &weights, minor_units)?;
    let mut credited = vec![Decimal::ZERO; budgets.len()];
    let mut amounts = Vec::new();
    for (step, amount) in history
        .earlier
        .iter()
        .copied()
        .chain(std::iter::once(ht_allowance))
        .enumerate()
    {
        let open: Vec<Decimal> = budgets
            .iter()
            .zip(&credited)
            .map(|(budget, done)| (*budget - *done).max(Decimal::ZERO))
            .collect();
        // Budgets exhausted (a memo larger than the invoice line): fall back to the frozen shares.
        let parts = if open.iter().any(|o| *o > Decimal::ZERO) {
            allocate_by_weight(amount, &open, minor_units)?
        } else {
            allocate_by_weight(amount, &weights, minor_units)?
        };
        for (done, part) in credited.iter_mut().zip(&parts) {
            *done += *part;
        }
        if step == history.earlier.len() {
            amounts = parts;
        }
    }
    Ok(rule_shares
        .iter()
        .zip(amounts)
        .filter(|(_, amount)| *amount > Decimal::ZERO)
        .map(|((label, _), amount)| LineAllowance {
            amount,
            reason_code: "95",
            label: label.clone(),
        })
        .collect())
}

/// Largest-remainder split of `amount` proportional to `weights` (all `>= 0`, sum `> 0`). With
/// `amount <= sum(weights)` in whole minor units, no part exceeds its weight.
fn allocate_by_weight(
    amount: Decimal,
    weights: &[Decimal],
    minor_units: u32,
) -> Result<Vec<Decimal>, GelyanError> {
    let total: Decimal = weights.iter().copied().sum();
    if amount <= Decimal::ZERO || total <= Decimal::ZERO {
        return Ok(vec![Decimal::ZERO; weights.len()]);
    }
    let entries: Vec<crate::tax::AllocationEntry> = weights
        .iter()
        .enumerate()
        .map(|(index, weight)| crate::tax::AllocationEntry {
            entry_kind_rank: 0,
            line_index: index,
            item_id: Uuid::nil(),
            exact_share: amount * *weight / total,
        })
        .collect();
    crate::tax::allocate_largest_remainder(amount, &entries, minor_units)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(value: &str) -> Decimal {
        value.parse().expect("decimal")
    }

    fn shares() -> Vec<(String, Decimal)> {
        vec![("A".to_owned(), d("0.01")), ("B".to_owned(), d("0.01"))]
    }

    fn by_label(allowances: &[LineAllowance]) -> Vec<(String, Decimal)> {
        allowances
            .iter()
            .map(|a| (a.label.clone(), a.amount))
            .collect()
    }

    fn memo_history(invoice: &str, earlier: &[&str]) -> AllowanceHistory {
        AllowanceHistory {
            invoice: Some(d(invoice)),
            earlier: earlier.iter().map(|e| d(e)).collect(),
        }
    }

    /// Per-rule totals of the invoice and of `parts` credited one memo after the other.
    fn invoice_and_memos(
        weights: &[(String, Decimal)],
        invoice: &str,
        parts: &[&str],
    ) -> (BTreeMap<String, Decimal>, BTreeMap<String, Decimal>) {
        let on_invoice: BTreeMap<String, Decimal> = split_line_allowance(
            d(invoice),
            &AllowanceHistory::default(),
            weights,
            "Remise",
            2,
        )
        .expect("invoice")
        .into_iter()
        .map(|a| (a.label, a.amount))
        .collect();
        let mut credited: BTreeMap<String, Decimal> = BTreeMap::new();
        for (index, part) in parts.iter().enumerate() {
            let memo = split_line_allowance(
                d(part),
                &memo_history(invoice, &parts[..index]),
                weights,
                "Remise",
                2,
            )
            .expect("memo");
            for a in memo {
                assert!(a.amount > Decimal::ZERO);
                let total = credited.entry(a.label.clone()).or_default();
                *total += a.amount;
                assert!(
                    *total <= on_invoice.get(&a.label).copied().unwrap_or_default(),
                    "rule {} over-credited after memo {index}",
                    a.label
                );
            }
        }
        (on_invoice, credited)
    }

    /// P14E-003: two credit memos of one cent each on a line the invoice split A + B must credit A
    /// then B, never A twice.
    #[test]
    fn successive_credit_memos_add_up_per_rule() {
        let invoice = split_line_allowance(
            d("0.02"),
            &AllowanceHistory::default(),
            &shares(),
            "Remise",
            2,
        )
        .expect("invoice");
        assert_eq!(
            by_label(&invoice),
            vec![("A".to_owned(), d("0.01")), ("B".to_owned(), d("0.01"))]
        );
        let first = split_line_allowance(
            d("0.01"),
            &memo_history("0.02", &[]),
            &shares(),
            "Remise",
            2,
        )
        .expect("first memo");
        let second = split_line_allowance(
            d("0.01"),
            &memo_history("0.02", &["0.01"]),
            &shares(),
            "Remise",
            2,
        )
        .expect("second memo");
        assert_eq!(by_label(&first), vec![("A".to_owned(), d("0.01"))]);
        assert_eq!(by_label(&second), vec![("B".to_owned(), d("0.01"))]);
    }

    #[test]
    fn cumulative_split_matches_the_invoice_for_uneven_parts() {
        let weights = vec![("A".to_owned(), d("3")), ("B".to_owned(), d("7"))];
        let (invoice, credited) = invoice_and_memos(&weights, "9.99", &["3.33", "3.33", "3.33"]);
        assert_eq!(invoice, credited);
    }

    /// P14E-042: invoice A/B/C = 1/3/3 cents, credit memos of 3, 1 then 3 cents. The memos must
    /// add up to 1/3/3, not 2/3/2.
    #[test]
    fn three_rules_and_three_memos_add_up_to_the_invoice() {
        let weights = vec![
            ("A".to_owned(), d("1")),
            ("B".to_owned(), d("3")),
            ("C".to_owned(), d("3")),
        ];
        let (invoice, credited) = invoice_and_memos(&weights, "0.07", &["0.03", "0.01", "0.03"]);
        assert_eq!(
            invoice.values().copied().collect::<Vec<_>>(),
            vec![d("0.01"), d("0.03"), d("0.03")]
        );
        assert_eq!(invoice, credited);
    }

    /// Every partition of a line into 1 to 7 memos, with 3 to 5 rules, adds up per rule to the
    /// invoice and never exceeds a rule's invoice share after any memo.
    #[test]
    fn every_partition_adds_up_per_rule() {
        let rule_sets: [&[&str]; 3] = [
            &["1", "3", "3"],
            &["2", "5", "1", "7"],
            &["1", "1", "1", "1", "3"],
        ];
        for raw in rule_sets {
            let weights: Vec<(String, Decimal)> = raw
                .iter()
                .enumerate()
                .map(|(i, w)| (format!("R{i}"), d(w)))
                .collect();
            for cents in [7_i64, 11, 13] {
                // All compositions of `cents` into parts, enumerated by bit masks (cut points).
                for mask in 0_u32..(1 << (cents - 1)) {
                    if mask.count_ones() > 6 {
                        continue;
                    }
                    let mut parts: Vec<String> = Vec::new();
                    let mut run = 1_i64;
                    for bit in 0..(cents - 1) {
                        if mask & (1 << bit) != 0 {
                            parts.push(Decimal::new(run, 2).to_string());
                            run = 1;
                        } else {
                            run += 1;
                        }
                    }
                    parts.push(Decimal::new(run, 2).to_string());
                    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
                    let total = Decimal::new(cents, 2).to_string();
                    let (invoice, credited) = invoice_and_memos(&weights, &total, &refs);
                    assert_eq!(invoice, credited, "{raw:?} {parts:?}");
                }
            }
        }
    }

    /// P14E-002: a frozen label with control characters still renders as readable XML text.
    #[test]
    fn frozen_labels_lose_their_control_characters() {
        assert_eq!(printable_label("Offre\u{B}de\tNoël  "), "Offre de Noël");
        assert_eq!(printable_label("Soldes <été> & co"), "Soldes <été> & co");
        assert!(printable_label("\u{0}\u{1}").is_empty());
    }
}
