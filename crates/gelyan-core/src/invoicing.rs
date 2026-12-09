//! Immutable Factur-X accounting documents (Invoices & Credit Memos), declarative
//! `core_sales_invoicing` configuration, gapless annual sequences, EN 16931 proration,
//! pre-invoice partial line cancellation, and online/offline refund execution
//! (`docs/specs/invoicing-and-credit-memos.md §3, §5, §6`).

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use async_trait::async_trait;
use gelyan_ext::{GelyanRegistry, PaymentRefundContext};
use gelyan_types::{
    ConfigFieldSchemaWithMetadata, ConfigFieldType, ConfigI18nText, ConfigSectionCategory,
    ConfigSectionSchema, ConfigSectionSchemaWithMetadata, CurrencyCode, GelyanError, Money,
    ScopeLevel, round_currency,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use sqlx::{PgPool, Postgres, QueryBuilder, Row, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::payments::JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY;
use crate::worker::{AsyncJobHandler, ClaimedAsyncJob};
use gelyan_types::calendar_year_in_timezone;

/// Module identifier for channel-scoped invoicing & sequence settings in `config_values`.
pub const INVOICING_MODULE_ID: &str = "core_sales_invoicing";

pub const CONFIG_AUTO_INVOICE_ON_PAYMENT: &str = "auto_invoice_on_payment";
pub const CONFIG_INVOICE_PREFIX: &str = "invoice_prefix";
pub const CONFIG_CREDIT_MEMO_PREFIX: &str = "credit_memo_prefix";
pub const CONFIG_SHIPMENT_PREFIX: &str = "shipment_prefix";
pub const CONFIG_INVOICE_PAYMENT_TERMS_TEXT: &str = "invoice_payment_terms_text";
pub const CONFIG_INVOICE_FOOTER_LEGAL_NOTICE: &str = "invoice_footer_legal_notice";

/// Async job type enqueued when an invoice or credit memo is issued (rendered in P1.2b).
pub const JOB_TYPE_ACCOUNTING_RENDER_FACTURX_PDF: &str = "accounting.render_facturx_pdf";

/// Async job type enqueued when a credit memo requests an online PSP refund.
pub const JOB_TYPE_PAYMENT_EXECUTE_REFUND: &str = "payment.execute_refund";

/// Effective channel-scoped invoicing settings resolved from `config_values`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelInvoicingSettings {
    pub auto_invoice_on_payment: bool,
    pub invoice_prefix: String,
    pub credit_memo_prefix: String,
    pub shipment_prefix: String,
    pub invoice_payment_terms_text: String,
    pub invoice_footer_legal_notice: String,
}

impl Default for ChannelInvoicingSettings {
    fn default() -> Self {
        Self {
            auto_invoice_on_payment: true,
            invoice_prefix: "INV-".to_owned(),
            credit_memo_prefix: "CM-".to_owned(),
            shipment_prefix: "SHP-".to_owned(),
            invoice_payment_terms_text: "Paiement comptant à la commande.".to_owned(),
            invoice_footer_legal_notice: String::new(),
        }
    }
}

/// Declarative configuration schema for `core_sales_invoicing`.
#[must_use]
pub fn core_sales_invoicing_config_section() -> ConfigSectionSchema {
    core_sales_invoicing_config_section_with_metadata().into()
}

/// Declarative configuration schema with full `fr-FR` localization metadata.
#[must_use]
pub fn core_sales_invoicing_config_section_with_metadata() -> ConfigSectionSchemaWithMetadata {
    let fr = |label: &str, desc: Option<&str>| {
        BTreeMap::from([("fr-FR".to_owned(), ConfigI18nText::new(label, desc))])
    };
    ConfigSectionSchemaWithMetadata {
        module_id: INVOICING_MODULE_ID.to_owned(),
        section_id: "invoicing".to_owned(),
        label: "Invoicing, Credit Memos & Shipments".to_owned(),
        description: Some(
            "Automatic invoicing on payment, annual sequence prefixes, payment terms, and legal footer notice."
                .to_owned(),
        ),
        scope_level: ScopeLevel::Channel,
        category: ConfigSectionCategory::Sales,
        order: 10,
        i18n: fr(
            "Facturation, avoirs et expéditions",
            Some(
                "Facturation automatique au paiement, préfixes de numérotation annuelle, conditions de règlement et mentions légales de pied de facture.",
            ),
        ),
        fields: vec![
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_AUTO_INVOICE_ON_PAYMENT.to_owned(),
                label: "Auto-invoice on payment confirmation".to_owned(),
                description: Some(
                    "Automatically issue a full invoice when payment is confirmed (Stripe capture or Bank Transfer confirmation)."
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
                    "Facturation automatique à la confirmation du paiement",
                    Some(
                        "Émet automatiquement une facture complète dès la confirmation du paiement (Stripe ou virement bancaire).",
                    ),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_INVOICE_PREFIX.to_owned(),
                label: "Invoice number prefix".to_owned(),
                description: Some(
                    "Prefix for annual invoice sequence numbers (e.g. INV-2026-000001).".to_owned(),
                ),
                field_type: ConfigFieldType::Text,
                required: false,
                default_value: Some(json!("INV-")),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Préfixe des numéros de facture",
                    Some("Préfixe utilisé pour la numérotation annuelle sans trou (ex. INV-2026-000001)."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_CREDIT_MEMO_PREFIX.to_owned(),
                label: "Credit memo number prefix".to_owned(),
                description: Some(
                    "Prefix for annual credit memo sequence numbers (e.g. CM-2026-000001)."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Text,
                required: false,
                default_value: Some(json!("CM-")),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Préfixe des numéros d'avoir",
                    Some("Préfixe utilisé pour la numérotation annuelle sans trou des avoirs (ex. CM-2026-000001)."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_SHIPMENT_PREFIX.to_owned(),
                label: "Shipment number prefix".to_owned(),
                description: Some(
                    "Prefix for annual shipment sequence numbers (e.g. SHP-2026-000001)."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Text,
                required: false,
                default_value: Some(json!("SHP-")),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Préfixe des numéros d'expédition",
                    Some("Préfixe utilisé pour la numérotation annuelle des expéditions (ex. SHP-2026-000001)."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_INVOICE_PAYMENT_TERMS_TEXT.to_owned(),
                label: "Payment terms notice".to_owned(),
                description: Some(
                    "Frozen payment terms text printed on invoices and mapped to EN 16931 BT-20 / BT-22."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Textarea,
                required: false,
                default_value: Some(json!("Paiement comptant à la commande.")),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Conditions de règlement",
                    Some("Mention figurant sur les factures (EN 16931 BT-20 / BT-22)."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_INVOICE_FOOTER_LEGAL_NOTICE.to_owned(),
                label: "Legal footer notice".to_owned(),
                description: Some(
                    "Optional legal footer printed on invoices (RCS, share capital, B2B late-payment penalties, 40 EUR recovery fee)."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Textarea,
                required: false,
                default_value: Some(json!("")),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Mentions légales de pied de facture",
                    Some(
                        "RCS, capital social, pénalités de retard B2B et indemnité forfaitaire de recouvrement de 40 €.",
                    ),
                ),
            },
        ],
    }
}

/// Resolve `core_sales_invoicing` settings for `channel_id` inside an active transaction
/// (`Channel -> Global -> Default`).
pub(crate) async fn load_channel_invoicing_settings_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
) -> Result<ChannelInvoicingSettings, GelyanError> {
    let rows = sqlx::query(
        r#"
        SELECT scope_type, path, value_json
        FROM config_values
        WHERE module_id = $1
          AND (
              (scope_type = 'global' AND scope_id IS NULL)
              OR (scope_type = 'channel' AND scope_id = $2)
          )
        "#,
    )
    .bind(INVOICING_MODULE_ID)
    .bind(channel_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut effective: BTreeMap<String, JsonValue> = BTreeMap::new();
    for scope_rank in ["global", "channel"] {
        for r in &rows {
            let st: String = r.try_get("scope_type").map_err(db_err)?;
            if st == scope_rank {
                let path: String = r.try_get("path").map_err(db_err)?;
                let val: Option<JsonValue> = r.try_get("value_json").map_err(db_err)?;
                if let Some(v) = val {
                    effective.insert(path, v);
                }
            }
        }
    }

    let mut cfg = ChannelInvoicingSettings::default();
    if let Some(v) = effective
        .get(CONFIG_AUTO_INVOICE_ON_PAYMENT)
        .and_then(JsonValue::as_bool)
    {
        cfg.auto_invoice_on_payment = v;
    }
    if let Some(v) = effective
        .get(CONFIG_INVOICE_PREFIX)
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cfg.invoice_prefix = v.to_owned();
    }
    if let Some(v) = effective
        .get(CONFIG_CREDIT_MEMO_PREFIX)
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cfg.credit_memo_prefix = v.to_owned();
    }
    if let Some(v) = effective
        .get(CONFIG_SHIPMENT_PREFIX)
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cfg.shipment_prefix = v.to_owned();
    }
    if let Some(v) = effective
        .get(CONFIG_INVOICE_PAYMENT_TERMS_TEXT)
        .and_then(JsonValue::as_str)
    {
        cfg.invoice_payment_terms_text = v.trim().to_owned();
    }
    if let Some(v) = effective
        .get(CONFIG_INVOICE_FOOTER_LEGAL_NOTICE)
        .and_then(JsonValue::as_str)
    {
        cfg.invoice_footer_legal_notice = v.trim().to_owned();
    }
    Ok(cfg)
}

/// Atomically allocate the next annual sequence number for `(legal_entity_id, entity_type, calendar_year)`.
///
/// Must execute inside the same SQL transaction as document insertion so any rollback leaves zero gaps.
pub(crate) async fn allocate_annual_sequence_tx(
    tx: &mut Transaction<'_, Postgres>,
    legal_entity_id: Uuid,
    entity_type: &str,
    calendar_year: i16,
    default_prefix: &str,
) -> Result<String, GelyanError> {
    let row = sqlx::query(
        r#"
        INSERT INTO sequences (legal_entity_id, entity_type, calendar_year, prefix, current_value)
        VALUES ($1, $2, $3, $4, 1)
        ON CONFLICT (legal_entity_id, entity_type, calendar_year)
        DO UPDATE SET current_value = sequences.current_value + 1
        RETURNING prefix, suffix, pad_length, current_value
        "#,
    )
    .bind(legal_entity_id)
    .bind(entity_type)
    .bind(calendar_year)
    .bind(default_prefix)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;

    let prefix: String = row.try_get("prefix").map_err(db_err)?;
    let suffix: String = row.try_get("suffix").map_err(db_err)?;
    let pad_length: i32 = row.try_get("pad_length").map_err(db_err)?;
    let current_value: i64 = row.try_get("current_value").map_err(db_err)?;
    let width = usize::try_from(pad_length).unwrap_or(6);
    Ok(format!(
        "{prefix}{calendar_year}-{current_value:0width$}{suffix}"
    ))
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "invoicing database error");
    GelyanError::Internal {
        message: "database operation failed".to_owned(),
    }
}

fn parse_currency(raw: &str) -> Result<CurrencyCode, GelyanError> {
    CurrencyCode::parse(raw.trim()).map_err(|err| GelyanError::Internal {
        message: format!("invalid currency code '{raw}': {err}"),
    })
}

// ============================================================================
// Pure EN 16931 Proration & Tax Breakdown Helpers (verified by proptest T6)
// ============================================================================

/// Exact prorated monetary amounts for a single invoice or credit memo line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProratedLineAmounts {
    pub row_discount_amount: Decimal,
    pub row_total_excl_tax: Decimal,
    pub row_tax_amount: Decimal,
    pub row_total_incl_tax: Decimal,
}

/// Deterministic residual-safe proration for partial invoices & partial credit memos.
///
/// When `prior_qty + req_qty == total_qty`, the final chunk absorbs the exact residual
/// (`total_* - prior_*`) so the sum of partial documents ALWAYS equals the exact parent line
/// with zero rounding drift.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn prorate_line_amounts(
    total_qty: Decimal,
    total_discount: Decimal,
    total_excl_tax: Decimal,
    total_tax: Decimal,
    total_incl_tax: Decimal,
    prior_qty: Decimal,
    prior_discount: Decimal,
    prior_excl_tax: Decimal,
    prior_tax: Decimal,
    prior_incl_tax: Decimal,
    req_qty: Decimal,
    minor_units: u32,
) -> ProratedLineAmounts {
    if prior_qty + req_qty >= total_qty {
        let row_discount_amount = total_discount - prior_discount;
        let row_total_excl_tax = total_excl_tax - prior_excl_tax;
        let row_tax_amount = total_tax - prior_tax;
        let row_total_incl_tax = total_incl_tax - prior_incl_tax;
        return ProratedLineAmounts {
            row_discount_amount,
            row_total_excl_tax,
            row_tax_amount,
            row_total_incl_tax,
        };
    }

    let row_discount_amount = round_currency(total_discount * req_qty / total_qty, minor_units);
    let row_total_excl_tax = round_currency(total_excl_tax * req_qty / total_qty, minor_units);
    let row_tax_amount = round_currency(total_tax * req_qty / total_qty, minor_units);
    let row_total_incl_tax = row_total_excl_tax + row_tax_amount;
    ProratedLineAmounts {
        row_discount_amount,
        row_total_excl_tax,
        row_tax_amount,
        row_total_incl_tax,
    }
}

/// Entry feeding canonical EN 16931 `tax_breakdown_snapshot` aggregation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaxBreakdownInputEntry {
    pub vat_category_code: String,
    pub tax_rate: Decimal,
    pub exemption_reason_code: Option<String>,
    pub exemption_mention: Option<String>,
    pub taxable_amount: Decimal,
    pub tax_amount: Decimal,
}

/// Canonical EN 16931 VAT breakdown group (`docs/specs/vat-and-rounding.md §2.9`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxBreakdownEntry {
    pub vat_category_code: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_rate: Decimal,
    pub exemption_reason_code: Option<String>,
    pub exemption_mention: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub taxable_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_incl_tax: Decimal,
}

/// Group and canonically sort VAT entries by `(vat_category_code ASC, tax_rate DESC, exemption_reason_code ASC)`.
#[must_use]
pub fn build_tax_breakdown(
    entries: &[TaxBreakdownInputEntry],
    minor_units: u32,
) -> Vec<TaxBreakdownEntry> {
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    struct GroupKey {
        cat: String,
        neg_rate: Decimal,
        reason_code: Option<String>,
    }

    let mut groups: BTreeMap<GroupKey, (Decimal, Decimal, Decimal, Option<String>)> =
        BTreeMap::new();
    for e in entries {
        if e.taxable_amount.is_zero() && e.tax_amount.is_zero() {
            continue;
        }
        let key = GroupKey {
            cat: e.vat_category_code.clone(),
            neg_rate: -e.tax_rate,
            reason_code: e.exemption_reason_code.clone(),
        };
        let slot = groups.entry(key).or_insert((
            e.tax_rate,
            Decimal::ZERO,
            Decimal::ZERO,
            e.exemption_mention.clone(),
        ));
        slot.1 += e.taxable_amount;
        slot.2 += e.tax_amount;
        if slot.3.is_none() && e.exemption_mention.is_some() {
            slot.3 = e.exemption_mention.clone();
        }
    }

    groups
        .into_iter()
        .map(|(k, (rate, base, tax, mention))| {
            let taxable_amount = round_currency(base, minor_units);
            let tax_amount = round_currency(tax, minor_units);
            let total_incl_tax = taxable_amount + tax_amount;
            TaxBreakdownEntry {
                vat_category_code: k.cat,
                tax_rate: rate,
                exemption_reason_code: k.reason_code,
                exemption_mention: mention,
                taxable_amount,
                tax_amount,
                total_incl_tax,
            }
        })
        .collect()
}

/// Derive a line's EN 16931 `vat_category_code`, `exemption_reason_code`, and `exemption_mention`
/// from the order's frozen `tax_breakdown_snapshot` and seller exemption status.
fn infer_vat_meta_from_order(
    tax_rate: Decimal,
    order_tax_breakdown: &JsonValue,
    seller_is_vat_exempt: bool,
    seller_exemption_mention: Option<&str>,
) -> (String, Option<String>, Option<String>) {
    if let Some(arr) = order_tax_breakdown.as_array() {
        for entry in arr {
            let entry_rate = entry
                .get("tax_rate")
                .and_then(|v| {
                    v.as_str()
                        .and_then(|s| Decimal::from_str(s).ok())
                        .or_else(|| v.as_i64().map(Decimal::from))
                })
                .unwrap_or(Decimal::ZERO);
            if entry_rate == tax_rate {
                let cat = entry
                    .get("vat_category_code")
                    .and_then(JsonValue::as_str)
                    .unwrap_or(if tax_rate > Decimal::ZERO { "S" } else { "E" })
                    .to_owned();
                let reason_code = entry
                    .get("exemption_reason_code")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned);
                let mention = entry
                    .get("exemption_mention")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned);
                return (cat, reason_code, mention);
            }
        }
    }

    if seller_is_vat_exempt {
        return (
            "E".to_owned(),
            Some("VATEX-FR-FRANCHISE".to_owned()),
            seller_exemption_mention.map(str::to_owned),
        );
    }
    if tax_rate > Decimal::ZERO {
        ("S".to_owned(), None, None)
    } else {
        ("Z".to_owned(), None, None)
    }
}

// ============================================================================
// Invoices — DTOs & Service
// ============================================================================

/// Requested item quantity for manual/partial invoice issuance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceItemInput {
    pub order_item_id: Uuid,
    pub qty: Decimal,
}

/// Input to issue a full or partial invoice for an order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IssueInvoiceInput {
    /// When `None`, invoices all remaining uninvoiced quantities on the order.
    pub items: Option<Vec<InvoiceItemInput>>,
    /// Whether to include shipping on this invoice (`None` = include if not yet invoiced).
    pub include_shipping: Option<bool>,
    /// Optional frozen legal/payment-terms note (`BT-22`).
    pub notes: Option<String>,
    pub actor_admin_id: Option<Uuid>,
    pub actor_name: Option<String>,
}

/// Filter for paginated global invoice listing (`GET /api/admin/v1/invoices`).
#[derive(Debug, Clone, Default)]
pub struct AdminInvoiceListFilter {
    pub q: Option<String>,
    pub legal_entity_id: Option<Uuid>,
    pub issued_from: Option<OffsetDateTime>,
    pub issued_to: Option<OffsetDateTime>,
    pub pdf_ready: Option<bool>,
    pub page: i64,
    pub per_page: i64,
}

/// Compact invoice summary row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceSummary {
    pub id: Uuid,
    pub invoice_number: String,
    pub legal_entity_id: Uuid,
    pub order_id: Uuid,
    pub order_number: String,
    pub customer_name: String,
    pub customer_email: String,
    pub currency_code: CurrencyCode,
    pub currency_minor_units: u32,
    pub grand_total: Decimal,
    pub pdf_ready: bool,
    pub e_invoice_status: String,
    pub issued_at: OffsetDateTime,
}

/// Paginated list of invoices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaginatedInvoices {
    pub items: Vec<InvoiceSummary>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

/// Persisted invoice line item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceItemDetail {
    pub id: Uuid,
    pub invoice_id: Uuid,
    pub order_item_id: Uuid,
    pub sku: String,
    pub product_name: String,
    pub qty: Decimal,
    pub unit_price_excl_tax: Decimal,
    pub tax_rate: Decimal,
    pub vat_category_code: String,
    pub row_tax_amount: Decimal,
    pub row_discount_amount: Decimal,
    pub row_total_excl_tax: Decimal,
    pub row_total_incl_tax: Decimal,
}

/// Complete immutable invoice detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceDetail {
    pub id: Uuid,
    pub invoice_number: String,
    pub legal_entity_id: Uuid,
    pub order_id: Uuid,
    pub order_number: String,
    pub currency_code: CurrencyCode,
    pub currency_minor_units: u32,
    pub seller_snapshot: JsonValue,
    pub buyer_snapshot: JsonValue,
    pub tax_breakdown_snapshot: JsonValue,
    pub subtotal_excl_tax: Decimal,
    pub discount_amount: Decimal,
    pub shipping_excl_tax: Decimal,
    pub shipping_tax_amount: Decimal,
    pub tax_amount: Decimal,
    pub rounding_amount: Decimal,
    pub grand_total: Decimal,
    pub notes: Option<String>,
    pub pdf_ready: bool,
    pub pdf_sha256: Option<String>,
    pub e_invoice_status: String,
    pub e_invoice_external_id: Option<String>,
    pub retention_until: OffsetDateTime,
    pub issued_at: OffsetDateTime,
    pub items: Vec<InvoiceItemDetail>,
}

/// Issue an invoice inside an existing caller-controlled SQL transaction (used both by
/// automatic payment-settlement invoicing and by the manual Admin API).
pub async fn issue_invoice_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    input: &IssueInvoiceInput,
) -> Result<InvoiceDetail, GelyanError> {
    let order_row = sqlx::query(
        r#"
        SELECT
            o.id, o.order_number, o.legal_entity_id, o.channel_id,
            o.order_status, o.payment_status, o.fulfillment_status,
            o.currency_code, o.customer_email, o.customer_first_name, o.customer_last_name,
            o.buyer_company_name, o.buyer_siren, o.buyer_vat_number,
            o.billing_address_snapshot, o.tax_breakdown_snapshot,
            o.subtotal_excl_tax, o.discount_amount,
            o.shipping_excl_tax, o.shipping_incl_tax,
            o.tax_amount, o.grand_total,
            cur.minor_units,
            le.legal_name, le.siren, le.siret, le.vat_number, le.legal_address,
            le.contact_email, le.timezone, le.is_vat_exempt, le.vat_exemption_mention
        FROM orders o
        JOIN currencies cur ON cur.code = o.currency_code
        JOIN legal_entities le ON le.id = o.legal_entity_id
        WHERE o.id = $1
        FOR UPDATE OF o
        "#,
    )
    .bind(order_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("order {order_id}"),
    })?;

    let order_number: String = order_row.try_get("order_number").map_err(db_err)?;
    let legal_entity_id: Uuid = order_row.try_get("legal_entity_id").map_err(db_err)?;
    let channel_id: Uuid = order_row.try_get("channel_id").map_err(db_err)?;
    let order_status: String = order_row.try_get("order_status").map_err(db_err)?;
    let payment_status: String = order_row.try_get("payment_status").map_err(db_err)?;
    let fulfillment_status: String = order_row.try_get("fulfillment_status").map_err(db_err)?;
    let currency_raw: String = order_row.try_get("currency_code").map_err(db_err)?;
    let currency = parse_currency(&currency_raw)?;
    let minor_units = order_row.try_get::<i16, _>("minor_units").map_err(db_err)? as u32;
    let timezone: String = order_row.try_get("timezone").map_err(db_err)?;
    let order_tax_breakdown: JsonValue = order_row
        .try_get("tax_breakdown_snapshot")
        .map_err(db_err)?;
    let seller_is_vat_exempt: bool = order_row.try_get("is_vat_exempt").map_err(db_err)?;
    let seller_exemption_mention: Option<String> =
        order_row.try_get("vat_exemption_mention").map_err(db_err)?;

    if !matches!(order_status.as_str(), "confirmed" | "on_hold" | "completed")
        || !matches!(payment_status.as_str(), "paid" | "partially_refunded")
    {
        return Err(GelyanError::Conflict {
            code: "order_not_invoiceable".to_owned(),
            message: format!(
                "order {order_number} cannot be invoiced in state order_status={order_status}, payment_status={payment_status}"
            ),
        });
    }

    let order_item_rows = sqlx::query(
        r#"
        SELECT
            id, sku, product_name, qty_ordered, qty_invoiced, qty_canceled,
            unit_price_excl_tax, tax_rate, row_tax_amount, row_discount_amount,
            row_total_excl_tax, row_total_incl_tax
        FROM order_items
        WHERE order_id = $1
        ORDER BY id ASC
        FOR UPDATE
        "#,
    )
    .bind(order_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    // Load cumulative already-invoiced amounts per order_item_id for exact residual proration.
    let prior_item_rows = sqlx::query(
        r#"
        SELECT
            ii.order_item_id,
            COALESCE(SUM(ii.qty), 0::numeric) AS prior_qty,
            COALESCE(SUM(ii.row_discount_amount), 0::numeric) AS prior_discount,
            COALESCE(SUM(ii.row_total_excl_tax), 0::numeric) AS prior_excl_tax,
            COALESCE(SUM(ii.row_tax_amount), 0::numeric) AS prior_tax,
            COALESCE(SUM(ii.row_total_incl_tax), 0::numeric) AS prior_incl_tax
        FROM invoice_items ii
        JOIN invoices i ON i.id = ii.invoice_id
        WHERE i.order_id = $1
        GROUP BY ii.order_item_id
        "#,
    )
    .bind(order_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut prior_by_item: BTreeMap<Uuid, (Decimal, Decimal, Decimal, Decimal, Decimal)> =
        BTreeMap::new();
    for r in prior_item_rows {
        let oi_id: Uuid = r.try_get("order_item_id").map_err(db_err)?;
        prior_by_item.insert(
            oi_id,
            (
                r.try_get("prior_qty").map_err(db_err)?,
                r.try_get("prior_discount").map_err(db_err)?,
                r.try_get("prior_excl_tax").map_err(db_err)?,
                r.try_get("prior_tax").map_err(db_err)?,
                r.try_get("prior_incl_tax").map_err(db_err)?,
            ),
        );
    }

    let prior_shipping_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM invoices WHERE order_id = $1 AND (shipping_excl_tax > 0 OR shipping_tax_amount > 0)",
    )
    .bind(order_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    let shipping_already_invoiced = prior_shipping_count > 0;

    struct OrderItemSnap {
        id: Uuid,
        sku: String,
        product_name: String,
        qty_ordered: Decimal,
        qty_invoiced: Decimal,
        qty_canceled: Decimal,
        unit_price_excl_tax: Decimal,
        tax_rate: Decimal,
        row_tax_amount: Decimal,
        row_discount_amount: Decimal,
        row_total_excl_tax: Decimal,
        row_total_incl_tax: Decimal,
    }

    let mut item_map: BTreeMap<Uuid, OrderItemSnap> = BTreeMap::new();
    for r in order_item_rows {
        let id: Uuid = r.try_get("id").map_err(db_err)?;
        item_map.insert(
            id,
            OrderItemSnap {
                id,
                sku: r.try_get("sku").map_err(db_err)?,
                product_name: r.try_get("product_name").map_err(db_err)?,
                qty_ordered: r.try_get("qty_ordered").map_err(db_err)?,
                qty_invoiced: r.try_get("qty_invoiced").map_err(db_err)?,
                qty_canceled: r.try_get("qty_canceled").map_err(db_err)?,
                unit_price_excl_tax: r.try_get("unit_price_excl_tax").map_err(db_err)?,
                tax_rate: r.try_get("tax_rate").map_err(db_err)?,
                row_tax_amount: r.try_get("row_tax_amount").map_err(db_err)?,
                row_discount_amount: r.try_get("row_discount_amount").map_err(db_err)?,
                row_total_excl_tax: r.try_get("row_total_excl_tax").map_err(db_err)?,
                row_total_incl_tax: r.try_get("row_total_incl_tax").map_err(db_err)?,
            },
        );
    }

    let mut requested: BTreeMap<Uuid, Decimal> = BTreeMap::new();
    match &input.items {
        Some(lines) => {
            if lines.is_empty() {
                return Err(GelyanError::Conflict {
                    code: "order_not_invoiceable".to_owned(),
                    message: "invoice must contain at least one line item".to_owned(),
                });
            }
            for line in lines {
                if line.qty <= Decimal::ZERO {
                    let mut fields = BTreeMap::new();
                    fields.insert("items".to_owned(), vec!["qty must be > 0".to_owned()]);
                    return Err(GelyanError::Validation {
                        code: "validation_failed".to_owned(),
                        message: "invoice line qty must be positive".to_owned(),
                        fields,
                    });
                }
                let entry = requested.entry(line.order_item_id).or_insert(Decimal::ZERO);
                *entry += line.qty;
            }
        }
        None => {
            for item in item_map.values() {
                let remaining = item.qty_ordered - item.qty_invoiced - item.qty_canceled;
                if remaining > Decimal::ZERO {
                    requested.insert(item.id, remaining);
                }
            }
            if requested.is_empty() {
                return Err(GelyanError::Conflict {
                    code: "order_not_invoiceable".to_owned(),
                    message: format!("order {order_number} has no remaining uninvoiced quantities"),
                });
            }
        }
    }

    // Validate requested quantities.
    for (&oi_id, &qty) in &requested {
        let Some(oi) = item_map.get(&oi_id) else {
            return Err(GelyanError::NotFound {
                resource: format!("order_item {oi_id}"),
            });
        };
        let remaining = oi.qty_ordered - oi.qty_invoiced - oi.qty_canceled;
        if qty > remaining {
            return Err(GelyanError::Conflict {
                code: "invoice_qty_exceeds_remaining".to_owned(),
                message: format!(
                    "requested invoice qty {qty} for item {} exceeds remaining uninvoiced qty {remaining}",
                    oi.sku
                ),
            });
        }
    }

    let order_shipping_excl: Decimal = order_row.try_get("shipping_excl_tax").map_err(db_err)?;
    let order_shipping_incl: Decimal = order_row.try_get("shipping_incl_tax").map_err(db_err)?;
    let order_shipping_tax = order_shipping_incl - order_shipping_excl;
    let has_order_shipping =
        order_shipping_excl > Decimal::ZERO || order_shipping_tax > Decimal::ZERO;

    let include_shipping = match input.include_shipping {
        Some(true) => {
            if shipping_already_invoiced && has_order_shipping {
                return Err(GelyanError::Conflict {
                    code: "shipping_already_invoiced".to_owned(),
                    message: format!(
                        "shipping has already been invoiced on a prior invoice for order {order_number}"
                    ),
                });
            }
            has_order_shipping
        }
        Some(false) => false,
        None => has_order_shipping && !shipping_already_invoiced,
    };

    let shipping_excl_tax = if include_shipping {
        order_shipping_excl
    } else {
        Decimal::ZERO
    };
    let shipping_tax_amount = if include_shipping {
        order_shipping_tax
    } else {
        Decimal::ZERO
    };

    // Determine whether this is a full single invoice (99% case) copying exact order figures.
    let is_full_single_invoice = prior_by_item.is_empty()
        && include_shipping == has_order_shipping
        && item_map.values().all(|oi| {
            let active = oi.qty_ordered - oi.qty_canceled;
            active == oi.qty_ordered
                && requested.get(&oi.id).copied().unwrap_or(Decimal::ZERO) == active
        });

    struct ComputedInvoiceLine {
        order_item_id: Uuid,
        sku: String,
        product_name: String,
        qty: Decimal,
        unit_price_excl_tax: Decimal,
        tax_rate: Decimal,
        vat_category_code: String,
        row_tax_amount: Decimal,
        row_discount_amount: Decimal,
        row_total_excl_tax: Decimal,
        row_total_incl_tax: Decimal,
    }

    let mut computed_lines: Vec<ComputedInvoiceLine> = Vec::with_capacity(requested.len());
    let mut tb_inputs: Vec<TaxBreakdownInputEntry> = Vec::with_capacity(requested.len() + 1);

    let mut subtotal_excl_tax = Decimal::ZERO;
    let mut sum_line_tax = Decimal::ZERO;

    for (&oi_id, &qty) in &requested {
        let Some(oi) = item_map.get(&oi_id) else {
            return Err(GelyanError::Internal {
                message: "validated order item missing from map".to_owned(),
            });
        };
        let (vat_cat, reason_code, mention) = infer_vat_meta_from_order(
            oi.tax_rate,
            &order_tax_breakdown,
            seller_is_vat_exempt,
            seller_exemption_mention.as_deref(),
        );

        let prorated = if is_full_single_invoice {
            ProratedLineAmounts {
                row_discount_amount: oi.row_discount_amount,
                row_total_excl_tax: oi.row_total_excl_tax,
                row_tax_amount: oi.row_tax_amount,
                row_total_incl_tax: oi.row_total_incl_tax,
            }
        } else {
            let (pq, pd, pe, pt, pi) = prior_by_item.get(&oi_id).copied().unwrap_or((
                Decimal::ZERO,
                Decimal::ZERO,
                Decimal::ZERO,
                Decimal::ZERO,
                Decimal::ZERO,
            ));
            let active_total_qty = oi.qty_ordered - oi.qty_canceled;
            // Scale total line amounts proportionally if units were canceled pre-invoice.
            let (eff_disc, eff_excl, eff_tax, eff_incl) = if oi.qty_canceled > Decimal::ZERO {
                let p = prorate_line_amounts(
                    oi.qty_ordered,
                    oi.row_discount_amount,
                    oi.row_total_excl_tax,
                    oi.row_tax_amount,
                    oi.row_total_incl_tax,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    active_total_qty,
                    minor_units,
                );
                (
                    p.row_discount_amount,
                    p.row_total_excl_tax,
                    p.row_tax_amount,
                    p.row_total_incl_tax,
                )
            } else {
                (
                    oi.row_discount_amount,
                    oi.row_total_excl_tax,
                    oi.row_tax_amount,
                    oi.row_total_incl_tax,
                )
            };
            prorate_line_amounts(
                active_total_qty,
                eff_disc,
                eff_excl,
                eff_tax,
                eff_incl,
                pq,
                pd,
                pe,
                pt,
                pi,
                qty,
                minor_units,
            )
        };

        subtotal_excl_tax += prorated.row_total_excl_tax;
        sum_line_tax += prorated.row_tax_amount;
        tb_inputs.push(TaxBreakdownInputEntry {
            vat_category_code: vat_cat.clone(),
            tax_rate: oi.tax_rate,
            exemption_reason_code: reason_code,
            exemption_mention: mention,
            taxable_amount: prorated.row_total_excl_tax,
            tax_amount: prorated.row_tax_amount,
        });

        computed_lines.push(ComputedInvoiceLine {
            order_item_id: oi.id,
            sku: oi.sku.clone(),
            product_name: oi.product_name.clone(),
            qty,
            unit_price_excl_tax: oi.unit_price_excl_tax,
            tax_rate: oi.tax_rate,
            vat_category_code: vat_cat,
            row_tax_amount: prorated.row_tax_amount,
            row_discount_amount: prorated.row_discount_amount,
            row_total_excl_tax: prorated.row_total_excl_tax,
            row_total_incl_tax: prorated.row_total_incl_tax,
        });
    }

    if include_shipping && shipping_excl_tax > Decimal::ZERO {
        let ship_rate = if shipping_excl_tax > Decimal::ZERO && shipping_tax_amount > Decimal::ZERO
        {
            round_currency(
                shipping_tax_amount * Decimal::from(100) / shipping_excl_tax,
                2,
            )
        } else {
            Decimal::ZERO
        };
        // Match nearest rate in order_tax_breakdown (e.g. 20.0000) to avoid 19.99/20.01 drift on small shipping.
        let matched_ship_rate = order_tax_breakdown
            .as_array()
            .and_then(|arr| {
                arr.iter()
                    .filter_map(|e| {
                        e.get("tax_rate")
                            .and_then(JsonValue::as_str)
                            .and_then(|s| Decimal::from_str(s).ok())
                    })
                    .min_by_key(|r| (*r - ship_rate).abs())
            })
            .filter(|r| (*r - ship_rate).abs() <= Decimal::new(100, 2))
            .unwrap_or(ship_rate);

        let (ship_cat, ship_reason, ship_mention) = infer_vat_meta_from_order(
            matched_ship_rate,
            &order_tax_breakdown,
            seller_is_vat_exempt,
            seller_exemption_mention.as_deref(),
        );
        tb_inputs.push(TaxBreakdownInputEntry {
            vat_category_code: ship_cat,
            tax_rate: matched_ship_rate,
            exemption_reason_code: ship_reason,
            exemption_mention: ship_mention,
            taxable_amount: shipping_excl_tax,
            tax_amount: shipping_tax_amount,
        });
    }

    let tax_amount = sum_line_tax + shipping_tax_amount;
    // Line discounts are already deducted inside `row_total_excl_tax` (EN 16931 BT-131), so header
    // document-level `discount_amount` is 0 on invoices (matching verify_invoice_lines_and_totals).
    let discount_amount = Decimal::ZERO;
    let rounding_amount = Decimal::ZERO;
    let grand_total =
        subtotal_excl_tax - discount_amount + shipping_excl_tax + tax_amount + rounding_amount;

    let tax_breakdown_snapshot = if is_full_single_invoice {
        order_tax_breakdown.clone()
    } else {
        serde_json::to_value(build_tax_breakdown(&tb_inputs, minor_units)).map_err(|err| {
            GelyanError::Internal {
                message: format!("failed to serialize invoice tax breakdown: {err}"),
            }
        })?
    };

    let invoicing_cfg = load_channel_invoicing_settings_tx(tx, channel_id).await?;
    let seller_snapshot = json!({
        "legal_name": order_row.try_get::<String, _>("legal_name").map_err(db_err)?,
        "siren": order_row.try_get::<Option<String>, _>("siren").map_err(db_err)?,
        "siret": order_row.try_get::<Option<String>, _>("siret").map_err(db_err)?,
        "vat_number": order_row.try_get::<Option<String>, _>("vat_number").map_err(db_err)?,
        "legal_address": order_row.try_get::<JsonValue, _>("legal_address").map_err(db_err)?,
        "contact_email": order_row.try_get::<String, _>("contact_email").map_err(db_err)?,
        "is_vat_exempt": seller_is_vat_exempt,
        "vat_exemption_mention": seller_exemption_mention,
        "invoice_footer_legal_notice": invoicing_cfg.invoice_footer_legal_notice,
    });
    let buyer_snapshot = json!({
        "customer_email": order_row.try_get::<String, _>("customer_email").map_err(db_err)?,
        "customer_first_name": order_row.try_get::<String, _>("customer_first_name").map_err(db_err)?,
        "customer_last_name": order_row.try_get::<String, _>("customer_last_name").map_err(db_err)?,
        "billing_address_snapshot": order_row.try_get::<JsonValue, _>("billing_address_snapshot").map_err(db_err)?,
        "buyer_company_name": order_row.try_get::<Option<String>, _>("buyer_company_name").map_err(db_err)?,
        "buyer_siren": order_row.try_get::<Option<String>, _>("buyer_siren").map_err(db_err)?,
        "buyer_vat_number": order_row.try_get::<Option<String>, _>("buyer_vat_number").map_err(db_err)?,
    });

    let effective_notes = input
        .notes
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            let t = invoicing_cfg.invoice_payment_terms_text.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_owned())
            }
        });

    // Allocate gapless annual invoice sequence number ONLY after all validations pass.
    let now_ts: OffsetDateTime = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)?;
    let cal_year =
        calendar_year_in_timezone(now_ts, &timezone).map_err(|err| GelyanError::Internal {
            message: format!("failed to compute invoice calendar year: {err}"),
        })?;
    let invoice_number = allocate_annual_sequence_tx(
        tx,
        legal_entity_id,
        "invoice",
        cal_year,
        &invoicing_cfg.invoice_prefix,
    )
    .await?;

    // BEFORE INSERT trigger stamps created_xid, issued_at = now(), and statutory retention_until.
    let inv_row = sqlx::query(
        r#"
        INSERT INTO invoices (
            invoice_number, legal_entity_id, order_id, currency_code,
            seller_snapshot, buyer_snapshot, tax_breakdown_snapshot,
            subtotal_excl_tax, discount_amount, shipping_excl_tax, shipping_tax_amount,
            tax_amount, rounding_amount, grand_total, notes, retention_until
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, now() + interval '10 years')
        RETURNING id, retention_until, issued_at
        "#,
    )
    .bind(&invoice_number)
    .bind(legal_entity_id)
    .bind(order_id)
    .bind(currency.as_str())
    .bind(&seller_snapshot)
    .bind(&buyer_snapshot)
    .bind(&tax_breakdown_snapshot)
    .bind(subtotal_excl_tax)
    .bind(discount_amount)
    .bind(shipping_excl_tax)
    .bind(shipping_tax_amount)
    .bind(tax_amount)
    .bind(rounding_amount)
    .bind(grand_total)
    .bind(effective_notes.as_deref())
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;

    let invoice_id: Uuid = inv_row.try_get("id").map_err(db_err)?;
    let retention_until: OffsetDateTime = inv_row.try_get("retention_until").map_err(db_err)?;
    let issued_at: OffsetDateTime = inv_row.try_get("issued_at").map_err(db_err)?;

    let mut item_details = Vec::with_capacity(computed_lines.len());
    for line in &computed_lines {
        let item_id: Uuid = sqlx::query_scalar(
            r#"
            INSERT INTO invoice_items (
                invoice_id, order_item_id, sku, product_name, qty,
                unit_price_excl_tax, tax_rate, vat_category_code,
                row_tax_amount, row_discount_amount, row_total_excl_tax, row_total_incl_tax
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            RETURNING id
            "#,
        )
        .bind(invoice_id)
        .bind(line.order_item_id)
        .bind(&line.sku)
        .bind(&line.product_name)
        .bind(line.qty)
        .bind(line.unit_price_excl_tax)
        .bind(line.tax_rate)
        .bind(&line.vat_category_code)
        .bind(line.row_tax_amount)
        .bind(line.row_discount_amount)
        .bind(line.row_total_excl_tax)
        .bind(line.row_total_incl_tax)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)?;

        sqlx::query("UPDATE order_items SET qty_invoiced = qty_invoiced + $2 WHERE id = $1")
            .bind(line.order_item_id)
            .bind(line.qty)
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;

        item_details.push(InvoiceItemDetail {
            id: item_id,
            invoice_id,
            order_item_id: line.order_item_id,
            sku: line.sku.clone(),
            product_name: line.product_name.clone(),
            qty: line.qty,
            unit_price_excl_tax: line.unit_price_excl_tax,
            tax_rate: line.tax_rate,
            vat_category_code: line.vat_category_code.clone(),
            row_tax_amount: line.row_tax_amount,
            row_discount_amount: line.row_discount_amount,
            row_total_excl_tax: line.row_total_excl_tax,
            row_total_incl_tax: line.row_total_incl_tax,
        });
    }

    // Enqueue async Factur-X PDF/A-3 rendering job (rendered in P1.2b).
    let pdf_job_payload = json!({
        "document_type": "invoice",
        "document_id": invoice_id,
        "invoice_number": invoice_number,
        "legal_entity_id": legal_entity_id,
    });
    sqlx::query(
        "INSERT INTO async_jobs (queue, job_type, payload, max_attempts) VALUES ('default', $1, $2, 5)",
    )
    .bind(JOB_TYPE_ACCOUNTING_RENDER_FACTURX_PDF)
    .bind(pdf_job_payload)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    let history_comment = format!(
        "Invoice {invoice_number} issued ({})",
        Money::rounded(grand_total, currency, minor_units).display_with_minor_units(minor_units)
    );
    sqlx::query(
        r#"
        INSERT INTO order_status_history (
            order_id, order_status, payment_status, fulfillment_status,
            comment, actor_origin, actor_name, created_by_admin_id
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        "#,
    )
    .bind(order_id)
    .bind(&order_status)
    .bind(&payment_status)
    .bind(&fulfillment_status)
    .bind(&history_comment)
    .bind(if input.actor_admin_id.is_some() {
        "admin"
    } else {
        "system"
    })
    .bind(input.actor_name.as_deref())
    .bind(input.actor_admin_id)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    Ok(InvoiceDetail {
        id: invoice_id,
        invoice_number,
        legal_entity_id,
        order_id,
        order_number,
        currency_code: currency,
        currency_minor_units: minor_units,
        seller_snapshot,
        buyer_snapshot,
        tax_breakdown_snapshot,
        subtotal_excl_tax,
        discount_amount,
        shipping_excl_tax,
        shipping_tax_amount,
        tax_amount,
        rounding_amount,
        grand_total,
        notes: effective_notes,
        pdf_ready: false,
        pdf_sha256: None,
        e_invoice_status: "not_submitted".to_owned(),
        e_invoice_external_id: None,
        retention_until,
        issued_at,
        items: item_details,
    })
}

/// Issue a full or partial invoice for an order in a single ACID transaction.
pub async fn issue_invoice(
    pool: &PgPool,
    order_id: Uuid,
    input: &IssueInvoiceInput,
) -> Result<InvoiceDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let detail = issue_invoice_in_tx(&mut tx, order_id, input).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(detail)
}

/// Conditionally issue a full invoice inside the payment-confirmation transaction when
/// `core_sales_invoicing.auto_invoice_on_payment = true`.
pub(crate) async fn maybe_auto_invoice_on_payment_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    channel_id: Uuid,
    actor_admin_id: Option<Uuid>,
    actor_name: Option<String>,
) -> Result<Option<InvoiceDetail>, GelyanError> {
    let cfg = load_channel_invoicing_settings_tx(tx, channel_id).await?;
    if !cfg.auto_invoice_on_payment {
        return Ok(None);
    }
    let uninvoiced: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM order_items WHERE order_id = $1 AND qty_invoiced < (qty_ordered - qty_canceled)",
    )
    .bind(order_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    if uninvoiced == 0 {
        return Ok(None);
    }
    let inv = issue_invoice_in_tx(
        tx,
        order_id,
        &IssueInvoiceInput {
            items: None,
            include_shipping: None,
            notes: None,
            actor_admin_id,
            actor_name,
        },
    )
    .await?;
    Ok(Some(inv))
}

/// Pre-invoice partial line cancellation (`docs/specs/invoicing-and-credit-memos.md §5.3`).
///
/// Only permitted when targeted units are uninvoiced (`qty_invoiced == 0`) and unshipped
/// (`qty_shipped == 0`), releasing stock in ascending `(product_id ASC, source_code ASC)` order.
pub async fn cancel_order_items_pre_invoice(
    pool: &PgPool,
    order_id: Uuid,
    items: &[InvoiceItemInput],
    comment: Option<&str>,
    actor_admin_id: Option<Uuid>,
    actor_name: Option<&str>,
) -> Result<(), GelyanError> {
    if items.is_empty() {
        let mut fields = BTreeMap::new();
        fields.insert(
            "items".to_owned(),
            vec!["at least one item must be specified".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "at least one order item must be specified".to_owned(),
            fields,
        });
    }

    let mut tx = pool.begin().await.map_err(db_err)?;
    let order_row = sqlx::query(
        "SELECT order_status, payment_status, fulfillment_status FROM orders WHERE id = $1 FOR UPDATE",
    )
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("order {order_id}"),
    })?;

    let order_status: String = order_row.try_get("order_status").map_err(db_err)?;
    let payment_status: String = order_row.try_get("payment_status").map_err(db_err)?;
    if !matches!(order_status.as_str(), "confirmed" | "on_hold") {
        return Err(GelyanError::Conflict {
            code: "invalid_order_state".to_owned(),
            message: format!(
                "pre-invoice partial cancellation is not allowed when order_status={order_status}"
            ),
        });
    }

    let mut req: BTreeMap<Uuid, Decimal> = BTreeMap::new();
    for line in items {
        if line.qty <= Decimal::ZERO {
            return Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "canceled qty must be > 0".to_owned(),
                fields: BTreeMap::new(),
            });
        }
        *req.entry(line.order_item_id).or_insert(Decimal::ZERO) += line.qty;
    }

    let mut stock_releases: BTreeMap<(Uuid, String), Decimal> = BTreeMap::new();
    for (&oi_id, &qty) in &req {
        let row = sqlx::query(
            r#"
            SELECT id, product_id, product_type, sku, qty_ordered, qty_invoiced, qty_shipped, qty_canceled
            FROM order_items
            WHERE id = $1 AND order_id = $2
            FOR UPDATE
            "#,
        )
        .bind(oi_id)
        .bind(order_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?
        .ok_or_else(|| GelyanError::NotFound {
            resource: format!("order_item {oi_id}"),
        })?;

        let qty_ordered: Decimal = row.try_get("qty_ordered").map_err(db_err)?;
        let qty_invoiced: Decimal = row.try_get("qty_invoiced").map_err(db_err)?;
        let qty_shipped: Decimal = row.try_get("qty_shipped").map_err(db_err)?;
        let qty_canceled: Decimal = row.try_get("qty_canceled").map_err(db_err)?;
        let sku: String = row.try_get("sku").map_err(db_err)?;
        let product_id: Option<Uuid> = row.try_get("product_id").map_err(db_err)?;

        if qty_invoiced > Decimal::ZERO || qty_shipped > Decimal::ZERO {
            return Err(GelyanError::Conflict {
                code: "invalid_order_state".to_owned(),
                message: format!(
                    "item {sku} already has invoiced or shipped units; use a credit memo instead"
                ),
            });
        }
        let cancelable = qty_ordered - qty_canceled;
        if qty > cancelable {
            return Err(GelyanError::Conflict {
                code: "invoice_qty_exceeds_remaining".to_owned(),
                message: format!(
                    "cancel qty {qty} for item {sku} exceeds remaining uninvoiced/unshipped qty {cancelable}"
                ),
            });
        }

        sqlx::query("UPDATE order_items SET qty_canceled = qty_canceled + $2 WHERE id = $1")
            .bind(oi_id)
            .bind(qty)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;

        if let Some(pid) = product_id {
            *stock_releases
                .entry((pid, "default".to_owned()))
                .or_insert(Decimal::ZERO) += qty;
        }
    }

    for ((product_id, source_code), qty) in &stock_releases {
        sqlx::query(
            r#"
            UPDATE inventory_items
            SET reserved_qty = GREATEST(0, reserved_qty - $1),
                updated_at = now()
            WHERE product_id = $2 AND source_code = $3
            "#,
        )
        .bind(qty)
        .bind(product_id)
        .bind(source_code)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

        sqlx::query(
            r#"
            INSERT INTO inventory_reservations (product_id, source_code, order_id, qty_delta, reason)
            VALUES ($1, $2, $3, $4, 'order_item_canceled')
            "#,
        )
        .bind(product_id)
        .bind(source_code)
        .bind(order_id)
        .bind(-*qty)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    let next_fulfillment =
        crate::shipments::sync_order_fulfillment_status_tx(&mut tx, order_id).await?;
    let history_comment = comment
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Pre-invoice order item quantities canceled");
    sqlx::query(
        r#"
        INSERT INTO order_status_history (
            order_id, order_status, payment_status, fulfillment_status,
            comment, actor_origin, actor_name, created_by_admin_id
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        "#,
    )
    .bind(order_id)
    .bind(&order_status)
    .bind(&payment_status)
    .bind(&next_fulfillment)
    .bind(history_comment)
    .bind(if actor_admin_id.is_some() {
        "admin"
    } else {
        "system"
    })
    .bind(actor_name)
    .bind(actor_admin_id)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;
    Ok(())
}

/// Fetch a single immutable invoice with all line items.
pub async fn get_invoice(pool: &PgPool, invoice_id: Uuid) -> Result<InvoiceDetail, GelyanError> {
    let row = sqlx::query(
        r#"
        SELECT
            i.id, i.invoice_number, i.legal_entity_id, i.order_id, o.order_number,
            i.currency_code, cur.minor_units,
            i.seller_snapshot, i.buyer_snapshot, i.tax_breakdown_snapshot,
            i.subtotal_excl_tax, i.discount_amount, i.shipping_excl_tax, i.shipping_tax_amount,
            i.tax_amount, i.rounding_amount, i.grand_total, i.notes,
            i.pdf_storage_key, i.pdf_sha256,
            i.e_invoice_status, i.e_invoice_external_id,
            i.retention_until, i.issued_at
        FROM invoices i
        JOIN orders o ON o.id = i.order_id
        JOIN currencies cur ON cur.code = i.currency_code
        WHERE i.id = $1
        "#,
    )
    .bind(invoice_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("invoice {invoice_id}"),
    })?;

    let item_rows = sqlx::query(
        r#"
        SELECT
            id, invoice_id, order_item_id, sku, product_name, qty,
            unit_price_excl_tax, tax_rate, vat_category_code,
            row_tax_amount, row_discount_amount, row_total_excl_tax, row_total_incl_tax
        FROM invoice_items
        WHERE invoice_id = $1
        ORDER BY id ASC
        "#,
    )
    .bind(invoice_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut items = Vec::with_capacity(item_rows.len());
    for r in item_rows {
        items.push(InvoiceItemDetail {
            id: r.try_get("id").map_err(db_err)?,
            invoice_id: r.try_get("invoice_id").map_err(db_err)?,
            order_item_id: r.try_get("order_item_id").map_err(db_err)?,
            sku: r.try_get("sku").map_err(db_err)?,
            product_name: r.try_get("product_name").map_err(db_err)?,
            qty: r.try_get("qty").map_err(db_err)?,
            unit_price_excl_tax: r.try_get("unit_price_excl_tax").map_err(db_err)?,
            tax_rate: r.try_get("tax_rate").map_err(db_err)?,
            vat_category_code: r.try_get("vat_category_code").map_err(db_err)?,
            row_tax_amount: r.try_get("row_tax_amount").map_err(db_err)?,
            row_discount_amount: r.try_get("row_discount_amount").map_err(db_err)?,
            row_total_excl_tax: r.try_get("row_total_excl_tax").map_err(db_err)?,
            row_total_incl_tax: r.try_get("row_total_incl_tax").map_err(db_err)?,
        });
    }

    let currency_raw: String = row.try_get("currency_code").map_err(db_err)?;
    let pdf_storage_key: Option<String> = row.try_get("pdf_storage_key").map_err(db_err)?;
    Ok(InvoiceDetail {
        id: row.try_get("id").map_err(db_err)?,
        invoice_number: row.try_get("invoice_number").map_err(db_err)?,
        legal_entity_id: row.try_get("legal_entity_id").map_err(db_err)?,
        order_id: row.try_get("order_id").map_err(db_err)?,
        order_number: row.try_get("order_number").map_err(db_err)?,
        currency_code: parse_currency(&currency_raw)?,
        currency_minor_units: row.try_get::<i16, _>("minor_units").map_err(db_err)? as u32,
        seller_snapshot: row.try_get("seller_snapshot").map_err(db_err)?,
        buyer_snapshot: row.try_get("buyer_snapshot").map_err(db_err)?,
        tax_breakdown_snapshot: row.try_get("tax_breakdown_snapshot").map_err(db_err)?,
        subtotal_excl_tax: row.try_get("subtotal_excl_tax").map_err(db_err)?,
        discount_amount: row.try_get("discount_amount").map_err(db_err)?,
        shipping_excl_tax: row.try_get("shipping_excl_tax").map_err(db_err)?,
        shipping_tax_amount: row.try_get("shipping_tax_amount").map_err(db_err)?,
        tax_amount: row.try_get("tax_amount").map_err(db_err)?,
        rounding_amount: row.try_get("rounding_amount").map_err(db_err)?,
        grand_total: row.try_get("grand_total").map_err(db_err)?,
        notes: row.try_get("notes").map_err(db_err)?,
        pdf_ready: pdf_storage_key.is_some(),
        pdf_sha256: row.try_get("pdf_sha256").map_err(db_err)?,
        e_invoice_status: row.try_get("e_invoice_status").map_err(db_err)?,
        e_invoice_external_id: row.try_get("e_invoice_external_id").map_err(db_err)?,
        retention_until: row.try_get("retention_until").map_err(db_err)?,
        issued_at: row.try_get("issued_at").map_err(db_err)?,
        items,
    })
}

/// List all invoices for an order, ordered by `issued_at ASC`.
pub async fn list_order_invoices(
    pool: &PgPool,
    order_id: Uuid,
) -> Result<Vec<InvoiceDetail>, GelyanError> {
    let exists: Option<Uuid> = sqlx::query_scalar("SELECT id FROM orders WHERE id = $1")
        .bind(order_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;
    if exists.is_none() {
        return Err(GelyanError::NotFound {
            resource: format!("order {order_id}"),
        });
    }

    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM invoices WHERE order_id = $1 ORDER BY issued_at ASC, id ASC",
    )
    .bind(order_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        out.push(get_invoice(pool, id).await?);
    }
    Ok(out)
}

/// Paginated global list of invoices (`GET /api/admin/v1/invoices`).
pub async fn list_invoices(
    pool: &PgPool,
    filter: &AdminInvoiceListFilter,
) -> Result<PaginatedInvoices, GelyanError> {
    let page = filter.page.max(1);
    let per_page = filter.per_page.clamp(1, 100);
    let offset = (page - 1) * per_page;

    let mut count_qb: QueryBuilder<Postgres> = QueryBuilder::new(
        "SELECT COUNT(*) FROM invoices i JOIN orders o ON o.id = i.order_id WHERE 1=1",
    );
    apply_invoice_filters(&mut count_qb, filter);
    let total: i64 = count_qb
        .build_query_scalar()
        .fetch_one(pool)
        .await
        .map_err(db_err)?;

    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
        r#"
        SELECT
            i.id, i.invoice_number, i.legal_entity_id, i.order_id, o.order_number,
            o.customer_first_name, o.customer_last_name, o.customer_email,
            i.currency_code, cur.minor_units, i.grand_total,
            (i.pdf_storage_key IS NOT NULL) AS pdf_ready,
            i.e_invoice_status, i.issued_at
        FROM invoices i
        JOIN orders o ON o.id = i.order_id
        JOIN currencies cur ON cur.code = i.currency_code
        WHERE 1=1
        "#,
    );
    apply_invoice_filters(&mut qb, filter);
    qb.push(" ORDER BY i.issued_at DESC, i.id DESC LIMIT ")
        .push_bind(per_page)
        .push(" OFFSET ")
        .push_bind(offset);

    let rows = qb.build().fetch_all(pool).await.map_err(db_err)?;
    let mut items = Vec::with_capacity(rows.len());
    for r in rows {
        let first: String = r.try_get("customer_first_name").map_err(db_err)?;
        let last: String = r.try_get("customer_last_name").map_err(db_err)?;
        let currency_raw: String = r.try_get("currency_code").map_err(db_err)?;
        items.push(InvoiceSummary {
            id: r.try_get("id").map_err(db_err)?,
            invoice_number: r.try_get("invoice_number").map_err(db_err)?,
            legal_entity_id: r.try_get("legal_entity_id").map_err(db_err)?,
            order_id: r.try_get("order_id").map_err(db_err)?,
            order_number: r.try_get("order_number").map_err(db_err)?,
            customer_name: format!("{first} {last}").trim().to_owned(),
            customer_email: r.try_get("customer_email").map_err(db_err)?,
            currency_code: parse_currency(&currency_raw)?,
            currency_minor_units: r.try_get::<i16, _>("minor_units").map_err(db_err)? as u32,
            grand_total: r.try_get("grand_total").map_err(db_err)?,
            pdf_ready: r.try_get("pdf_ready").map_err(db_err)?,
            e_invoice_status: r.try_get("e_invoice_status").map_err(db_err)?,
            issued_at: r.try_get("issued_at").map_err(db_err)?,
        });
    }

    Ok(PaginatedInvoices {
        items,
        total,
        page,
        per_page,
    })
}

fn apply_invoice_filters(qb: &mut QueryBuilder<Postgres>, filter: &AdminInvoiceListFilter) {
    if let Some(le_id) = filter.legal_entity_id {
        qb.push(" AND i.legal_entity_id = ").push_bind(le_id);
    }
    if let Some(from) = filter.issued_from {
        qb.push(" AND i.issued_at >= ").push_bind(from);
    }
    if let Some(to) = filter.issued_to {
        qb.push(" AND i.issued_at <= ").push_bind(to);
    }
    if let Some(pdf_ready) = filter.pdf_ready {
        if pdf_ready {
            qb.push(" AND i.pdf_storage_key IS NOT NULL");
        } else {
            qb.push(" AND i.pdf_storage_key IS NULL");
        }
    }
    if let Some(q) = filter.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let escaped = format!("%{}%", crate::orders::escape_ilike_pattern(q));
        qb.push(" AND (i.invoice_number ILIKE ")
            .push_bind(escaped.clone())
            .push(" ESCAPE '\\' OR o.order_number ILIKE ")
            .push_bind(escaped.clone())
            .push(" ESCAPE '\\' OR o.customer_email ILIKE ")
            .push_bind(escaped.clone())
            .push(" ESCAPE '\\' OR (o.customer_first_name || ' ' || o.customer_last_name) ILIKE ")
            .push_bind(escaped)
            .push(" ESCAPE '\\')");
    }
}

// ============================================================================
// Credit Memos & Refunds — DTOs & Service
// ============================================================================

/// Refund execution mode for a credit memo (`online` via PSP or `offline` manual wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefundMode {
    Online,
    Offline,
}

impl RefundMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Offline => "offline",
        }
    }
}

impl fmt::Display for RefundMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Requested credit memo line item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditMemoItemInput {
    pub order_item_id: Uuid,
    pub qty: Decimal,
    #[serde(default)]
    pub return_to_stock: bool,
}

/// Optional positive (goodwill) or negative (retained fee) credit memo adjustment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditMemoAdjustmentInput {
    pub amount_excl_tax: Decimal,
    pub label: String,
    pub tax_class_id: Option<Uuid>,
}

/// Input to create a full or partial immutable credit memo attached to an invoice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateCreditMemoInput {
    pub invoice_id: Uuid,
    pub items: Vec<CreditMemoItemInput>,
    pub shipping_refund_excl_tax: Decimal,
    pub adjustment: Option<CreditMemoAdjustmentInput>,
    pub refund_mode: RefundMode,
    pub mark_offline_settled: bool,
    pub bank_reference: Option<String>,
    pub reason: Option<String>,
    pub actor_admin_id: Option<Uuid>,
    pub actor_name: Option<String>,
}

/// Input to confirm an offline (or failed-online fallback) `payment_refunds` row.
#[derive(Debug, Clone, Default)]
pub struct ConfirmPaymentRefundInput {
    pub bank_reference: Option<String>,
    pub comment: Option<String>,
    pub actor_admin_id: Option<Uuid>,
    pub actor_name: Option<String>,
}

/// Filter for paginated global credit memo listing (`GET /api/admin/v1/credit-memos`).
#[derive(Debug, Clone, Default)]
pub struct AdminCreditMemoListFilter {
    pub q: Option<String>,
    pub legal_entity_id: Option<Uuid>,
    pub issued_from: Option<OffsetDateTime>,
    pub issued_to: Option<OffsetDateTime>,
    pub page: i64,
    pub per_page: i64,
}

/// Linked payment refund summary attached to a credit memo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditMemoRefundSummary {
    pub id: Uuid,
    pub order_payment_id: Uuid,
    pub provider_code: String,
    pub provider_refund_id: Option<String>,
    pub refund_mode: String,
    pub status: String,
    pub amount: Decimal,
    pub currency_code: CurrencyCode,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// Persisted credit memo line item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditMemoItemDetail {
    pub id: Uuid,
    pub credit_memo_id: Uuid,
    pub order_item_id: Uuid,
    pub sku: String,
    pub product_name: String,
    pub qty: Decimal,
    pub unit_price_excl_tax: Decimal,
    pub tax_rate: Decimal,
    pub vat_category_code: String,
    pub row_tax_amount: Decimal,
    pub row_discount_amount: Decimal,
    pub row_total_excl_tax: Decimal,
    pub row_total_incl_tax: Decimal,
    pub returned_to_stock: bool,
}

/// Compact credit memo summary row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditMemoSummary {
    pub id: Uuid,
    pub credit_memo_number: String,
    pub legal_entity_id: Uuid,
    pub order_id: Uuid,
    pub order_number: String,
    pub invoice_id: Uuid,
    pub invoice_number: String,
    pub customer_name: String,
    pub customer_email: String,
    pub currency_code: CurrencyCode,
    pub currency_minor_units: u32,
    pub grand_total: Decimal,
    pub pdf_ready: bool,
    pub refund_status: Option<String>,
    pub issued_at: OffsetDateTime,
}

/// Paginated list of credit memos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaginatedCreditMemos {
    pub items: Vec<CreditMemoSummary>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

/// Complete immutable credit memo detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditMemoDetail {
    pub id: Uuid,
    pub credit_memo_number: String,
    pub legal_entity_id: Uuid,
    pub order_id: Uuid,
    pub order_number: String,
    pub invoice_id: Uuid,
    pub invoice_number: String,
    pub currency_code: CurrencyCode,
    pub currency_minor_units: u32,
    pub seller_snapshot: JsonValue,
    pub buyer_snapshot: JsonValue,
    pub tax_breakdown_snapshot: JsonValue,
    pub subtotal_excl_tax: Decimal,
    pub discount_amount: Decimal,
    pub shipping_excl_tax: Decimal,
    pub shipping_tax_amount: Decimal,
    pub adjustment_amount: Decimal,
    pub adjustment_tax_amount: Decimal,
    pub adjustment_tax_rate: Decimal,
    pub adjustment_vat_category_code: String,
    pub adjustment_label: Option<String>,
    pub reason: Option<String>,
    pub tax_amount: Decimal,
    pub grand_total: Decimal,
    pub pdf_ready: bool,
    pub pdf_sha256: Option<String>,
    pub e_invoice_status: String,
    pub e_invoice_external_id: Option<String>,
    pub retention_until: OffsetDateTime,
    pub issued_at: OffsetDateTime,
    pub items: Vec<CreditMemoItemDetail>,
    pub refund: Option<CreditMemoRefundSummary>,
}

/// Issue a full or partial immutable credit memo tied to `input.invoice_id`, optionally restocking
/// physical goods in ascending `(product_id ASC, source_code ASC)` order, and creating a linked
/// `payment_refunds` row (`online` via async `payment.execute_refund` job or `offline`).
pub async fn create_credit_memo(
    pool: &PgPool,
    registry: &GelyanRegistry,
    order_id: Uuid,
    input: &CreateCreditMemoInput,
) -> Result<CreditMemoDetail, GelyanError> {
    if input.shipping_refund_excl_tax < Decimal::ZERO {
        let mut fields = BTreeMap::new();
        fields.insert(
            "shipping_refund_excl_tax".to_owned(),
            vec!["must be >= 0".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "shipping_refund_excl_tax must be non-negative".to_owned(),
            fields,
        });
    }

    if let Some(adj) = &input.adjustment
        && !adj.amount_excl_tax.is_zero()
        && adj.label.trim().is_empty()
    {
        let mut fields = BTreeMap::new();
        fields.insert(
            "adjustment.label".to_owned(),
            vec!["label is required when adjustment amount is non-zero".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "adjustment_label_required".to_owned(),
            message: "adjustment_label is required when adjustment_amount is non-zero".to_owned(),
            fields,
        });
    }

    let mut tx = pool.begin().await.map_err(db_err)?;

    let order_row = sqlx::query(
        r#"
        SELECT
            o.id, o.order_number, o.legal_entity_id, o.channel_id, o.store_id,
            o.order_status, o.payment_status, o.fulfillment_status,
            o.currency_code, o.total_paid, o.total_refunded,
            cur.minor_units,
            le.timezone
        FROM orders o
        JOIN currencies cur ON cur.code = o.currency_code
        JOIN legal_entities le ON le.id = o.legal_entity_id
        WHERE o.id = $1
        FOR UPDATE OF o
        "#,
    )
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("order {order_id}"),
    })?;

    let order_number: String = order_row.try_get("order_number").map_err(db_err)?;
    let legal_entity_id: Uuid = order_row.try_get("legal_entity_id").map_err(db_err)?;
    let channel_id: Uuid = order_row.try_get("channel_id").map_err(db_err)?;
    let order_status: String = order_row.try_get("order_status").map_err(db_err)?;
    let payment_status: String = order_row.try_get("payment_status").map_err(db_err)?;
    let fulfillment_status: String = order_row.try_get("fulfillment_status").map_err(db_err)?;
    let currency_raw: String = order_row.try_get("currency_code").map_err(db_err)?;
    let currency = parse_currency(&currency_raw)?;
    let minor_units = order_row.try_get::<i16, _>("minor_units").map_err(db_err)? as u32;
    let total_paid: Decimal = order_row.try_get("total_paid").map_err(db_err)?;
    let total_refunded: Decimal = order_row.try_get("total_refunded").map_err(db_err)?;
    let timezone: String = order_row.try_get("timezone").map_err(db_err)?;

    // Lock parent invoice and verify it belongs to order_id.
    let inv_row = sqlx::query(
        r#"
        SELECT
            id, invoice_number, order_id, seller_snapshot, buyer_snapshot,
            tax_breakdown_snapshot, shipping_excl_tax, shipping_tax_amount, grand_total
        FROM invoices
        WHERE id = $1 AND order_id = $2
        FOR UPDATE
        "#,
    )
    .bind(input.invoice_id)
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("invoice {} for order {order_id}", input.invoice_id),
    })?;

    let invoice_number: String = inv_row.try_get("invoice_number").map_err(db_err)?;
    let seller_snapshot: JsonValue = inv_row.try_get("seller_snapshot").map_err(db_err)?;
    let buyer_snapshot: JsonValue = inv_row.try_get("buyer_snapshot").map_err(db_err)?;
    let invoice_tax_breakdown: JsonValue =
        inv_row.try_get("tax_breakdown_snapshot").map_err(db_err)?;
    let inv_shipping_excl: Decimal = inv_row.try_get("shipping_excl_tax").map_err(db_err)?;
    let inv_shipping_tax: Decimal = inv_row.try_get("shipping_tax_amount").map_err(db_err)?;
    let inv_grand_total: Decimal = inv_row.try_get("grand_total").map_err(db_err)?;
    let seller_is_vat_exempt = seller_snapshot
        .get("is_vat_exempt")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    let seller_exemption_mention = seller_snapshot
        .get("vat_exemption_mention")
        .and_then(JsonValue::as_str)
        .map(str::to_owned);

    // Lock captured payment for this order.
    let payment_row = sqlx::query(
        r#"
        SELECT id, provider_code, status, amount_captured, amount_refunded
        FROM order_payments
        WHERE order_id = $1
          AND status IN ('captured', 'partially_refunded', 'refunded')
        ORDER BY attempt_number DESC
        LIMIT 1
        FOR UPDATE
        "#,
    )
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::Conflict {
        code: "refund_exceeds_paid_amount".to_owned(),
        message: format!("order {order_number} has no captured payment to refund"),
    })?;

    let order_payment_id: Uuid = payment_row.try_get("id").map_err(db_err)?;
    let provider_code: String = payment_row.try_get("provider_code").map_err(db_err)?;
    let payment_amount_captured: Decimal =
        payment_row.try_get("amount_captured").map_err(db_err)?;
    let payment_amount_refunded: Decimal =
        payment_row.try_get("amount_refunded").map_err(db_err)?;

    // Check online refund support via PaymentProvider trait.
    if input.refund_mode == RefundMode::Online {
        let supports = registry
            .payment_provider(&provider_code)
            .map(|p| p.supports_online_refund())
            .unwrap_or(false);
        if !supports {
            return Err(GelyanError::Validation {
                code: "online_refund_not_supported".to_owned(),
                message: format!(
                    "payment provider '{provider_code}' does not support online refunds; use refund_mode='offline'"
                ),
                fields: BTreeMap::new(),
            });
        }
    }

    // Load locked order_items.
    let oi_rows = sqlx::query(
        r#"
        SELECT id, product_id, product_type, sku, qty_invoiced, qty_refunded
        FROM order_items
        WHERE order_id = $1
        ORDER BY id ASC
        FOR UPDATE
        "#,
    )
    .bind(order_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    struct LockedOi {
        product_id: Option<Uuid>,
        product_type: String,
        sku: String,
        qty_invoiced: Decimal,
        qty_refunded: Decimal,
    }
    let mut oi_map: BTreeMap<Uuid, LockedOi> = BTreeMap::new();
    for r in oi_rows {
        let id: Uuid = r.try_get("id").map_err(db_err)?;
        oi_map.insert(
            id,
            LockedOi {
                product_id: r.try_get("product_id").map_err(db_err)?,
                product_type: r.try_get("product_type").map_err(db_err)?,
                sku: r.try_get("sku").map_err(db_err)?,
                qty_invoiced: r.try_get("qty_invoiced").map_err(db_err)?,
                qty_refunded: r.try_get("qty_refunded").map_err(db_err)?,
            },
        );
    }

    // Load invoice_items on this invoice.
    let ii_rows = sqlx::query(
        r#"
        SELECT
            order_item_id, sku, product_name, qty, unit_price_excl_tax,
            tax_rate, vat_category_code, row_tax_amount, row_discount_amount,
            row_total_excl_tax, row_total_incl_tax
        FROM invoice_items
        WHERE invoice_id = $1
        "#,
    )
    .bind(input.invoice_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    struct InvLineSnap {
        sku: String,
        product_name: String,
        qty: Decimal,
        unit_price_excl_tax: Decimal,
        tax_rate: Decimal,
        vat_category_code: String,
        row_tax_amount: Decimal,
        row_discount_amount: Decimal,
        row_total_excl_tax: Decimal,
        row_total_incl_tax: Decimal,
    }
    let mut inv_line_map: BTreeMap<Uuid, InvLineSnap> = BTreeMap::new();
    for r in ii_rows {
        let oi_id: Uuid = r.try_get("order_item_id").map_err(db_err)?;
        inv_line_map.insert(
            oi_id,
            InvLineSnap {
                sku: r.try_get("sku").map_err(db_err)?,
                product_name: r.try_get("product_name").map_err(db_err)?,
                qty: r.try_get("qty").map_err(db_err)?,
                unit_price_excl_tax: r.try_get("unit_price_excl_tax").map_err(db_err)?,
                tax_rate: r.try_get("tax_rate").map_err(db_err)?,
                vat_category_code: r.try_get("vat_category_code").map_err(db_err)?,
                row_tax_amount: r.try_get("row_tax_amount").map_err(db_err)?,
                row_discount_amount: r.try_get("row_discount_amount").map_err(db_err)?,
                row_total_excl_tax: r.try_get("row_total_excl_tax").map_err(db_err)?,
                row_total_incl_tax: r.try_get("row_total_incl_tax").map_err(db_err)?,
            },
        );
    }

    // Load cumulative already-credited quantities/amounts on this invoice.
    let prior_cm_item_rows = sqlx::query(
        r#"
        SELECT
            cmi.order_item_id,
            COALESCE(SUM(cmi.qty), 0::numeric) AS prior_qty,
            COALESCE(SUM(cmi.row_discount_amount), 0::numeric) AS prior_discount,
            COALESCE(SUM(cmi.row_total_excl_tax), 0::numeric) AS prior_excl_tax,
            COALESCE(SUM(cmi.row_tax_amount), 0::numeric) AS prior_tax,
            COALESCE(SUM(cmi.row_total_incl_tax), 0::numeric) AS prior_incl_tax
        FROM credit_memo_items cmi
        JOIN credit_memos cm ON cm.id = cmi.credit_memo_id
        WHERE cm.invoice_id = $1
        GROUP BY cmi.order_item_id
        "#,
    )
    .bind(input.invoice_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    let mut prior_cm_by_item: BTreeMap<Uuid, (Decimal, Decimal, Decimal, Decimal, Decimal)> =
        BTreeMap::new();
    for r in prior_cm_item_rows {
        let oi_id: Uuid = r.try_get("order_item_id").map_err(db_err)?;
        prior_cm_by_item.insert(
            oi_id,
            (
                r.try_get("prior_qty").map_err(db_err)?,
                r.try_get("prior_discount").map_err(db_err)?,
                r.try_get("prior_excl_tax").map_err(db_err)?,
                r.try_get("prior_tax").map_err(db_err)?,
                r.try_get("prior_incl_tax").map_err(db_err)?,
            ),
        );
    }

    let prior_cm_totals = sqlx::query(
        r#"
        SELECT
            COALESCE(SUM(shipping_excl_tax), 0::numeric) AS prior_ship_excl,
            COALESCE(SUM(shipping_tax_amount), 0::numeric) AS prior_ship_tax,
            COALESCE(SUM(grand_total), 0::numeric) AS prior_grand
        FROM credit_memos
        WHERE invoice_id = $1
        "#,
    )
    .bind(input.invoice_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    let prior_ship_excl: Decimal = prior_cm_totals.try_get("prior_ship_excl").map_err(db_err)?;
    let prior_ship_tax: Decimal = prior_cm_totals.try_get("prior_ship_tax").map_err(db_err)?;
    let prior_inv_grand_credited: Decimal =
        prior_cm_totals.try_get("prior_grand").map_err(db_err)?;

    // Also include pending/succeeded payment_refunds on this order so concurrent credit memos
    // cannot over-refund beyond total_paid.
    let pending_refunds_total: Decimal = sqlx::query_scalar(
        r#"
        SELECT COALESCE(SUM(pr.amount), 0::numeric)
        FROM payment_refunds pr
        JOIN order_payments op ON op.id = pr.order_payment_id
        WHERE op.order_id = $1
          AND pr.status = 'pending'
        "#,
    )
    .bind(order_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    // Validate requested credit memo items.
    struct ComputedCmLine {
        order_item_id: Uuid,
        sku: String,
        product_name: String,
        qty: Decimal,
        unit_price_excl_tax: Decimal,
        tax_rate: Decimal,
        vat_category_code: String,
        row_tax_amount: Decimal,
        row_discount_amount: Decimal,
        row_total_excl_tax: Decimal,
        row_total_incl_tax: Decimal,
        returned_to_stock: bool,
    }

    let mut req_map: BTreeMap<Uuid, (Decimal, bool)> = BTreeMap::new();
    for line in &input.items {
        if line.qty <= Decimal::ZERO {
            return Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "credit memo item qty must be > 0".to_owned(),
                fields: BTreeMap::new(),
            });
        }
        let entry = req_map
            .entry(line.order_item_id)
            .or_insert((Decimal::ZERO, false));
        entry.0 += line.qty;
        entry.1 = entry.1 || line.return_to_stock;
    }

    let mut computed_lines: Vec<ComputedCmLine> = Vec::with_capacity(req_map.len());
    let mut tb_inputs: Vec<TaxBreakdownInputEntry> = Vec::with_capacity(req_map.len() + 2);
    let mut restock_map: BTreeMap<(Uuid, String), Decimal> = BTreeMap::new();

    let mut subtotal_excl_tax = Decimal::ZERO;
    let mut sum_line_tax = Decimal::ZERO;

    for (&oi_id, &(qty, return_to_stock)) in &req_map {
        let Some(inv_line) = inv_line_map.get(&oi_id) else {
            return Err(GelyanError::Conflict {
                code: "credit_memo_qty_exceeds_invoiced".to_owned(),
                message: format!("order_item {oi_id} is not present on invoice {invoice_number}"),
            });
        };
        let Some(oi) = oi_map.get(&oi_id) else {
            return Err(GelyanError::NotFound {
                resource: format!("order_item {oi_id}"),
            });
        };

        if return_to_stock && matches!(oi.product_type.as_str(), "virtual" | "downloadable") {
            let mut fields = BTreeMap::new();
            fields.insert(
                "items".to_owned(),
                vec![format!(
                    "virtual item {} cannot be returned to stock",
                    oi.sku
                )],
            );
            return Err(GelyanError::Validation {
                code: "virtual_item_not_shippable".to_owned(),
                message: format!("virtual item {} cannot be restocked", oi.sku),
                fields,
            });
        }

        let (pq, pd, pe, pt, pi) = prior_cm_by_item.get(&oi_id).copied().unwrap_or((
            Decimal::ZERO,
            Decimal::ZERO,
            Decimal::ZERO,
            Decimal::ZERO,
            Decimal::ZERO,
        ));
        let remaining_on_invoice = inv_line.qty - pq;
        let remaining_on_order = oi.qty_invoiced - oi.qty_refunded;
        if qty > remaining_on_invoice || qty > remaining_on_order {
            return Err(GelyanError::Conflict {
                code: "credit_memo_qty_exceeds_invoiced".to_owned(),
                message: format!(
                    "requested credit qty {qty} for item {} exceeds remaining invoiced qty",
                    oi.sku
                ),
            });
        }

        let prorated = prorate_line_amounts(
            inv_line.qty,
            inv_line.row_discount_amount,
            inv_line.row_total_excl_tax,
            inv_line.row_tax_amount,
            inv_line.row_total_incl_tax,
            pq,
            pd,
            pe,
            pt,
            pi,
            qty,
            minor_units,
        );

        let (_, reason_code, mention) = infer_vat_meta_from_order(
            inv_line.tax_rate,
            &invoice_tax_breakdown,
            seller_is_vat_exempt,
            seller_exemption_mention.as_deref(),
        );
        subtotal_excl_tax += prorated.row_total_excl_tax;
        sum_line_tax += prorated.row_tax_amount;
        tb_inputs.push(TaxBreakdownInputEntry {
            vat_category_code: inv_line.vat_category_code.clone(),
            tax_rate: inv_line.tax_rate,
            exemption_reason_code: reason_code,
            exemption_mention: mention,
            taxable_amount: prorated.row_total_excl_tax,
            tax_amount: prorated.row_tax_amount,
        });

        if return_to_stock && let Some(pid) = oi.product_id {
            *restock_map
                .entry((pid, "default".to_owned()))
                .or_insert(Decimal::ZERO) += qty;
        }

        computed_lines.push(ComputedCmLine {
            order_item_id: oi_id,
            sku: inv_line.sku.clone(),
            product_name: inv_line.product_name.clone(),
            qty,
            unit_price_excl_tax: inv_line.unit_price_excl_tax,
            tax_rate: inv_line.tax_rate,
            vat_category_code: inv_line.vat_category_code.clone(),
            row_tax_amount: prorated.row_tax_amount,
            row_discount_amount: prorated.row_discount_amount,
            row_total_excl_tax: prorated.row_total_excl_tax,
            row_total_incl_tax: prorated.row_total_incl_tax,
            returned_to_stock: return_to_stock,
        });
    }

    // Shipping refund validation & tax proration.
    let remaining_ship_excl = inv_shipping_excl - prior_ship_excl;
    let remaining_ship_tax = inv_shipping_tax - prior_ship_tax;
    let shipping_excl_tax = round_currency(input.shipping_refund_excl_tax, minor_units);
    if shipping_excl_tax > remaining_ship_excl {
        return Err(GelyanError::Conflict {
            code: "refund_exceeds_paid_amount".to_owned(),
            message: format!(
                "requested shipping refund {shipping_excl_tax} exceeds remaining unrefunded shipping {remaining_ship_excl}"
            ),
        });
    }
    let shipping_tax_amount = if shipping_excl_tax.is_zero() {
        Decimal::ZERO
    } else if shipping_excl_tax == remaining_ship_excl {
        remaining_ship_tax
    } else if inv_shipping_excl > Decimal::ZERO {
        round_currency(
            inv_shipping_tax * shipping_excl_tax / inv_shipping_excl,
            minor_units,
        )
    } else {
        Decimal::ZERO
    };

    if shipping_excl_tax > Decimal::ZERO {
        let ship_rate = if shipping_tax_amount > Decimal::ZERO {
            round_currency(
                shipping_tax_amount * Decimal::from(100) / shipping_excl_tax,
                2,
            )
        } else {
            Decimal::ZERO
        };
        let matched_rate = invoice_tax_breakdown
            .as_array()
            .and_then(|arr| {
                arr.iter()
                    .filter_map(|e| {
                        e.get("tax_rate")
                            .and_then(JsonValue::as_str)
                            .and_then(|s| Decimal::from_str(s).ok())
                    })
                    .min_by_key(|r| (*r - ship_rate).abs())
            })
            .filter(|r| (*r - ship_rate).abs() <= Decimal::new(100, 2))
            .unwrap_or(ship_rate);
        let (cat, reason_code, mention) = infer_vat_meta_from_order(
            matched_rate,
            &invoice_tax_breakdown,
            seller_is_vat_exempt,
            seller_exemption_mention.as_deref(),
        );
        tb_inputs.push(TaxBreakdownInputEntry {
            vat_category_code: cat,
            tax_rate: matched_rate,
            exemption_reason_code: reason_code,
            exemption_mention: mention,
            taxable_amount: shipping_excl_tax,
            tax_amount: shipping_tax_amount,
        });
    }

    // Adjustment calculation with explicit VAT rate/category.
    let (
        adjustment_amount,
        adjustment_tax_rate,
        adjustment_vat_category_code,
        adjustment_tax_amount,
        adjustment_label,
        adj_reason_code,
        adj_mention,
    ) = if let Some(adj) = &input.adjustment
        && !adj.amount_excl_tax.is_zero()
    {
        let amt = round_currency(adj.amount_excl_tax, minor_units);
        let (rate, cat, r_code, mention) = if seller_is_vat_exempt {
            (
                Decimal::ZERO,
                "E".to_owned(),
                Some("VATEX-FR-FRANCHISE".to_owned()),
                seller_exemption_mention.clone(),
            )
        } else if let Some(tc_id) = adj.tax_class_id {
            // Look up active rate for this product tax class (fallback to majority rate on invoice).
            let tc_row = sqlx::query(
                r#"
                SELECT tc.vat_category_code, tc.exemption_reason_code, tc.exemption_mention,
                       (
                           SELECT tr.rate
                           FROM tax_rules tr
                           WHERE tr.product_tax_class_id = tc.id
                             AND tr.valid_period @> now()
                           ORDER BY tr.priority DESC, tr.id ASC
                           LIMIT 1
                       ) AS rate
                FROM tax_classes tc
                WHERE tc.id = $1 AND tc.class_type = 'product'
                "#,
            )
            .bind(tc_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?
            .ok_or_else(|| GelyanError::NotFound {
                resource: format!("tax_class {tc_id}"),
            })?;
            let rate = tc_row
                .try_get::<Option<Decimal>, _>("rate")
                .map_err(db_err)?
                .unwrap_or(Decimal::ZERO);
            let cat = tc_row
                .try_get::<Option<String>, _>("vat_category_code")
                .map_err(db_err)?
                .unwrap_or_else(|| if rate > Decimal::ZERO { "S" } else { "Z" }.to_owned());
            let r_code: Option<String> = tc_row.try_get("exemption_reason_code").map_err(db_err)?;
            let mention: Option<String> = tc_row.try_get("exemption_mention").map_err(db_err)?;
            (rate, cat, r_code, mention)
        } else {
            // Default to the invoice's majority VAT group (largest taxable_amount).
            let mut best = (Decimal::ZERO, "S".to_owned(), None, None, Decimal::MIN);
            if let Some(arr) = invoice_tax_breakdown.as_array() {
                for entry in arr {
                    let base = entry
                        .get("taxable_amount")
                        .and_then(JsonValue::as_str)
                        .and_then(|s| Decimal::from_str(s).ok())
                        .unwrap_or(Decimal::ZERO);
                    if base >= best.4 {
                        let rate = entry
                            .get("tax_rate")
                            .and_then(JsonValue::as_str)
                            .and_then(|s| Decimal::from_str(s).ok())
                            .unwrap_or(Decimal::ZERO);
                        let cat = entry
                            .get("vat_category_code")
                            .and_then(JsonValue::as_str)
                            .unwrap_or(if rate > Decimal::ZERO { "S" } else { "E" })
                            .to_owned();
                        let rc = entry
                            .get("exemption_reason_code")
                            .and_then(JsonValue::as_str)
                            .map(str::to_owned);
                        let m = entry
                            .get("exemption_mention")
                            .and_then(JsonValue::as_str)
                            .map(str::to_owned);
                        best = (rate, cat, rc, m, base);
                    }
                }
            }
            (best.0, best.1, best.2, best.3)
        };
        let adj_tax = round_currency(amt * rate / Decimal::from(100), minor_units);
        (
            amt,
            rate,
            cat,
            adj_tax,
            Some(adj.label.trim().to_owned()),
            r_code,
            mention,
        )
    } else {
        (
            Decimal::ZERO,
            Decimal::ZERO,
            if seller_is_vat_exempt { "E" } else { "S" }.to_owned(),
            Decimal::ZERO,
            None,
            None,
            None,
        )
    };

    if !adjustment_amount.is_zero() {
        tb_inputs.push(TaxBreakdownInputEntry {
            vat_category_code: adjustment_vat_category_code.clone(),
            tax_rate: adjustment_tax_rate,
            exemption_reason_code: adj_reason_code,
            exemption_mention: adj_mention,
            taxable_amount: adjustment_amount,
            tax_amount: adjustment_tax_amount,
        });
    }

    let discount_amount = Decimal::ZERO;
    let tax_amount = sum_line_tax + shipping_tax_amount + adjustment_tax_amount;
    let grand_total =
        subtotal_excl_tax - discount_amount + shipping_excl_tax + adjustment_amount + tax_amount;

    if (computed_lines.is_empty()
        && shipping_excl_tax <= Decimal::ZERO
        && adjustment_amount.is_zero())
        || grand_total <= Decimal::ZERO
    {
        return Err(GelyanError::Validation {
            code: "credit_memo_empty_or_non_positive".to_owned(),
            message: "credit memo must include items, shipping, or adjustment with grand_total > 0"
                .to_owned(),
            fields: BTreeMap::new(),
        });
    }

    let remaining_invoice_balance = inv_grand_total - prior_inv_grand_credited;
    let remaining_order_refundable = total_paid - total_refunded - pending_refunds_total;
    if grand_total > remaining_invoice_balance || grand_total > remaining_order_refundable {
        return Err(GelyanError::Conflict {
            code: "refund_exceeds_paid_amount".to_owned(),
            message: format!(
                "credit memo grand_total ({grand_total}) exceeds remaining refundable balance"
            ),
        });
    }

    let tax_breakdown_snapshot = serde_json::to_value(build_tax_breakdown(&tb_inputs, minor_units))
        .map_err(|err| GelyanError::Internal {
            message: format!("failed to serialize credit memo tax breakdown: {err}"),
        })?;

    // Allocate gapless annual credit memo sequence number.
    let now_ts: OffsetDateTime = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
    let cal_year =
        calendar_year_in_timezone(now_ts, &timezone).map_err(|err| GelyanError::Internal {
            message: format!("failed to compute credit memo calendar year: {err}"),
        })?;
    let invoicing_cfg = load_channel_invoicing_settings_tx(&mut tx, channel_id).await?;
    let credit_memo_number = allocate_annual_sequence_tx(
        &mut tx,
        legal_entity_id,
        "credit_memo",
        cal_year,
        &invoicing_cfg.credit_memo_prefix,
    )
    .await?;

    let reason_norm = input
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let cm_row = sqlx::query(
        r#"
        INSERT INTO credit_memos (
            credit_memo_number, legal_entity_id, order_id, invoice_id, currency_code,
            seller_snapshot, buyer_snapshot, tax_breakdown_snapshot,
            subtotal_excl_tax, discount_amount, shipping_excl_tax, shipping_tax_amount,
            adjustment_amount, adjustment_tax_amount, adjustment_tax_rate,
            adjustment_vat_category_code, adjustment_label, reason,
            tax_amount, grand_total, retention_until
        )
        VALUES (
            $1, $2, $3, $4, $5,
            $6, $7, $8,
            $9, $10, $11, $12,
            $13, $14, $15,
            $16, $17, $18,
            $19, $20, now() + interval '10 years'
        )
        RETURNING id, retention_until, issued_at
        "#,
    )
    .bind(&credit_memo_number)
    .bind(legal_entity_id)
    .bind(order_id)
    .bind(input.invoice_id)
    .bind(currency.as_str())
    .bind(&seller_snapshot)
    .bind(&buyer_snapshot)
    .bind(&tax_breakdown_snapshot)
    .bind(subtotal_excl_tax)
    .bind(discount_amount)
    .bind(shipping_excl_tax)
    .bind(shipping_tax_amount)
    .bind(adjustment_amount)
    .bind(adjustment_tax_amount)
    .bind(adjustment_tax_rate)
    .bind(&adjustment_vat_category_code)
    .bind(adjustment_label.as_deref())
    .bind(reason_norm.as_deref())
    .bind(tax_amount)
    .bind(grand_total)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let credit_memo_id: Uuid = cm_row.try_get("id").map_err(db_err)?;
    let retention_until: OffsetDateTime = cm_row.try_get("retention_until").map_err(db_err)?;
    let issued_at: OffsetDateTime = cm_row.try_get("issued_at").map_err(db_err)?;

    let mut item_details = Vec::with_capacity(computed_lines.len());
    for line in &computed_lines {
        let item_id: Uuid = sqlx::query_scalar(
            r#"
            INSERT INTO credit_memo_items (
                credit_memo_id, order_item_id, sku, product_name, qty,
                unit_price_excl_tax, tax_rate, vat_category_code,
                row_tax_amount, row_discount_amount, row_total_excl_tax, row_total_incl_tax,
                returned_to_stock
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
            RETURNING id
            "#,
        )
        .bind(credit_memo_id)
        .bind(line.order_item_id)
        .bind(&line.sku)
        .bind(&line.product_name)
        .bind(line.qty)
        .bind(line.unit_price_excl_tax)
        .bind(line.tax_rate)
        .bind(&line.vat_category_code)
        .bind(line.row_tax_amount)
        .bind(line.row_discount_amount)
        .bind(line.row_total_excl_tax)
        .bind(line.row_total_incl_tax)
        .bind(line.returned_to_stock)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;

        sqlx::query("UPDATE order_items SET qty_refunded = qty_refunded + $2 WHERE id = $1")
            .bind(line.order_item_id)
            .bind(line.qty)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;

        item_details.push(CreditMemoItemDetail {
            id: item_id,
            credit_memo_id,
            order_item_id: line.order_item_id,
            sku: line.sku.clone(),
            product_name: line.product_name.clone(),
            qty: line.qty,
            unit_price_excl_tax: line.unit_price_excl_tax,
            tax_rate: line.tax_rate,
            vat_category_code: line.vat_category_code.clone(),
            row_tax_amount: line.row_tax_amount,
            row_discount_amount: line.row_discount_amount,
            row_total_excl_tax: line.row_total_excl_tax,
            row_total_incl_tax: line.row_total_incl_tax,
            returned_to_stock: line.returned_to_stock,
        });
    }

    // Restock physical items in strictly ascending (product_id ASC, source_code ASC) order.
    for ((product_id, source_code), qty) in &restock_map {
        sqlx::query(
            r#"
            UPDATE inventory_items
            SET quantity = quantity + $1,
                updated_at = now()
            WHERE product_id = $2 AND source_code = $3
            "#,
        )
        .bind(qty)
        .bind(product_id)
        .bind(source_code)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

        sqlx::query(
            r#"
            INSERT INTO inventory_reservations (product_id, source_code, order_id, qty_delta, reason)
            VALUES ($1, $2, $3, $4, 'credit_memo_restock')
            "#,
        )
        .bind(product_id)
        .bind(source_code)
        .bind(order_id)
        .bind(*qty)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    // Create linked payment_refunds row.
    let bank_ref = input
        .bank_reference
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let refund_initial_status =
        if input.refund_mode == RefundMode::Offline && input.mark_offline_settled {
            "succeeded"
        } else {
            "pending"
        };
    let refund_metadata = json!({
        "refund_mode": input.refund_mode.as_str(),
        "credit_memo_number": credit_memo_number,
        "bank_reference": bank_ref,
        "reason": reason_norm,
    });

    let refund_row = sqlx::query(
        r#"
        INSERT INTO payment_refunds (
            order_payment_id, credit_memo_id, provider_code,
            currency_code, amount, status, metadata
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id, created_at, updated_at
        "#,
    )
    .bind(order_payment_id)
    .bind(credit_memo_id)
    .bind(&provider_code)
    .bind(currency.as_str())
    .bind(grand_total)
    .bind(refund_initial_status)
    .bind(&refund_metadata)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let refund_id: Uuid = refund_row.try_get("id").map_err(db_err)?;
    let refund_created_at: OffsetDateTime = refund_row.try_get("created_at").map_err(db_err)?;
    let refund_updated_at: OffsetDateTime = refund_row.try_get("updated_at").map_err(db_err)?;

    let mut next_payment_status = payment_status.clone();
    if refund_initial_status == "succeeded" {
        let new_payment_refunded = payment_amount_refunded + grand_total;
        let next_op_status = if new_payment_refunded >= payment_amount_captured {
            "refunded"
        } else {
            "partially_refunded"
        };
        sqlx::query(
            r#"
            UPDATE order_payments
            SET amount_refunded = $2,
                status = $3,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(order_payment_id)
        .bind(new_payment_refunded)
        .bind(next_op_status)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

        let new_order_refunded = total_refunded + grand_total;
        next_payment_status = if new_order_refunded >= total_paid {
            "refunded".to_owned()
        } else {
            "partially_refunded".to_owned()
        };
        sqlx::query(
            r#"
            UPDATE orders
            SET total_refunded = $2,
                payment_status = $3,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(order_id)
        .bind(new_order_refunded)
        .bind(&next_payment_status)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    } else if input.refund_mode == RefundMode::Online {
        let exec_payload = json!({
            "payment_refund_id": refund_id,
            "order_id": order_id,
            "credit_memo_id": credit_memo_id,
        });
        sqlx::query(
            "INSERT INTO async_jobs (queue, job_type, payload, max_attempts) VALUES ('default', $1, $2, 5)",
        )
        .bind(JOB_TYPE_PAYMENT_EXECUTE_REFUND)
        .bind(exec_payload)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    // Enqueue async Factur-X PDF/A-3 rendering job for credit memo (rendered in P1.2b).
    let pdf_job_payload = json!({
        "document_type": "credit_memo",
        "document_id": credit_memo_id,
        "credit_memo_number": credit_memo_number,
        "legal_entity_id": legal_entity_id,
    });
    sqlx::query(
        "INSERT INTO async_jobs (queue, job_type, payload, max_attempts) VALUES ('default', $1, $2, 5)",
    )
    .bind(JOB_TYPE_ACCOUNTING_RENDER_FACTURX_PDF)
    .bind(pdf_job_payload)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let history_comment = format!(
        "Credit memo {credit_memo_number} issued ({}, refund: {} / {refund_initial_status})",
        Money::rounded(grand_total, currency, minor_units).display_with_minor_units(minor_units),
        input.refund_mode
    );
    sqlx::query(
        r#"
        INSERT INTO order_status_history (
            order_id, order_status, payment_status, fulfillment_status,
            comment, actor_origin, actor_name, created_by_admin_id
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        "#,
    )
    .bind(order_id)
    .bind(&order_status)
    .bind(&next_payment_status)
    .bind(&fulfillment_status)
    .bind(&history_comment)
    .bind(if input.actor_admin_id.is_some() {
        "admin"
    } else {
        "system"
    })
    .bind(input.actor_name.as_deref())
    .bind(input.actor_admin_id)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;

    Ok(CreditMemoDetail {
        id: credit_memo_id,
        credit_memo_number,
        legal_entity_id,
        order_id,
        order_number,
        invoice_id: input.invoice_id,
        invoice_number,
        currency_code: currency,
        currency_minor_units: minor_units,
        seller_snapshot,
        buyer_snapshot,
        tax_breakdown_snapshot,
        subtotal_excl_tax,
        discount_amount,
        shipping_excl_tax,
        shipping_tax_amount,
        adjustment_amount,
        adjustment_tax_amount,
        adjustment_tax_rate,
        adjustment_vat_category_code,
        adjustment_label,
        reason: reason_norm,
        tax_amount,
        grand_total,
        pdf_ready: false,
        pdf_sha256: None,
        e_invoice_status: "not_submitted".to_owned(),
        e_invoice_external_id: None,
        retention_until,
        issued_at,
        items: item_details,
        refund: Some(CreditMemoRefundSummary {
            id: refund_id,
            order_payment_id,
            provider_code,
            provider_refund_id: None,
            refund_mode: input.refund_mode.as_str().to_owned(),
            status: refund_initial_status.to_owned(),
            amount: grand_total,
            currency_code: currency,
            created_at: refund_created_at,
            updated_at: refund_updated_at,
        }),
    })
}

/// Fetch a single immutable credit memo with its items and linked refund summary.
pub async fn get_credit_memo(
    pool: &PgPool,
    credit_memo_id: Uuid,
) -> Result<CreditMemoDetail, GelyanError> {
    let row = sqlx::query(
        r#"
        SELECT
            cm.id, cm.credit_memo_number, cm.legal_entity_id, cm.order_id, o.order_number,
            cm.invoice_id, i.invoice_number, cm.currency_code, cur.minor_units,
            cm.seller_snapshot, cm.buyer_snapshot, cm.tax_breakdown_snapshot,
            cm.subtotal_excl_tax, cm.discount_amount, cm.shipping_excl_tax, cm.shipping_tax_amount,
            cm.adjustment_amount, cm.adjustment_tax_amount, cm.adjustment_tax_rate,
            cm.adjustment_vat_category_code, cm.adjustment_label, cm.reason,
            cm.tax_amount, cm.grand_total, cm.pdf_storage_key, cm.pdf_sha256,
            cm.e_invoice_status, cm.e_invoice_external_id,
            cm.retention_until, cm.issued_at
        FROM credit_memos cm
        JOIN orders o ON o.id = cm.order_id
        JOIN invoices i ON i.id = cm.invoice_id
        JOIN currencies cur ON cur.code = cm.currency_code
        WHERE cm.id = $1
        "#,
    )
    .bind(credit_memo_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("credit_memo {credit_memo_id}"),
    })?;

    let item_rows = sqlx::query(
        r#"
        SELECT
            id, credit_memo_id, order_item_id, sku, product_name, qty,
            unit_price_excl_tax, tax_rate, vat_category_code,
            row_tax_amount, row_discount_amount, row_total_excl_tax, row_total_incl_tax,
            returned_to_stock
        FROM credit_memo_items
        WHERE credit_memo_id = $1
        ORDER BY id ASC
        "#,
    )
    .bind(credit_memo_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut items = Vec::with_capacity(item_rows.len());
    for r in item_rows {
        items.push(CreditMemoItemDetail {
            id: r.try_get("id").map_err(db_err)?,
            credit_memo_id: r.try_get("credit_memo_id").map_err(db_err)?,
            order_item_id: r.try_get("order_item_id").map_err(db_err)?,
            sku: r.try_get("sku").map_err(db_err)?,
            product_name: r.try_get("product_name").map_err(db_err)?,
            qty: r.try_get("qty").map_err(db_err)?,
            unit_price_excl_tax: r.try_get("unit_price_excl_tax").map_err(db_err)?,
            tax_rate: r.try_get("tax_rate").map_err(db_err)?,
            vat_category_code: r.try_get("vat_category_code").map_err(db_err)?,
            row_tax_amount: r.try_get("row_tax_amount").map_err(db_err)?,
            row_discount_amount: r.try_get("row_discount_amount").map_err(db_err)?,
            row_total_excl_tax: r.try_get("row_total_excl_tax").map_err(db_err)?,
            row_total_incl_tax: r.try_get("row_total_incl_tax").map_err(db_err)?,
            returned_to_stock: r.try_get("returned_to_stock").map_err(db_err)?,
        });
    }

    let refund_row = sqlx::query(
        r#"
        SELECT id, order_payment_id, provider_code, provider_refund_id, currency_code,
               amount, status, metadata, created_at, updated_at
        FROM payment_refunds
        WHERE credit_memo_id = $1
        ORDER BY created_at DESC
        LIMIT 1
        "#,
    )
    .bind(credit_memo_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let refund = match refund_row {
        Some(r) => {
            let meta: JsonValue = r.try_get("metadata").map_err(db_err)?;
            let mode = meta
                .get("refund_mode")
                .and_then(JsonValue::as_str)
                .unwrap_or("offline")
                .to_owned();
            let cur_raw: String = r.try_get("currency_code").map_err(db_err)?;
            Some(CreditMemoRefundSummary {
                id: r.try_get("id").map_err(db_err)?,
                order_payment_id: r.try_get("order_payment_id").map_err(db_err)?,
                provider_code: r.try_get("provider_code").map_err(db_err)?,
                provider_refund_id: r.try_get("provider_refund_id").map_err(db_err)?,
                refund_mode: mode,
                status: r.try_get("status").map_err(db_err)?,
                amount: r.try_get("amount").map_err(db_err)?,
                currency_code: parse_currency(&cur_raw)?,
                created_at: r.try_get("created_at").map_err(db_err)?,
                updated_at: r.try_get("updated_at").map_err(db_err)?,
            })
        }
        None => None,
    };

    let currency_raw: String = row.try_get("currency_code").map_err(db_err)?;
    let pdf_storage_key: Option<String> = row.try_get("pdf_storage_key").map_err(db_err)?;
    Ok(CreditMemoDetail {
        id: row.try_get("id").map_err(db_err)?,
        credit_memo_number: row.try_get("credit_memo_number").map_err(db_err)?,
        legal_entity_id: row.try_get("legal_entity_id").map_err(db_err)?,
        order_id: row.try_get("order_id").map_err(db_err)?,
        order_number: row.try_get("order_number").map_err(db_err)?,
        invoice_id: row.try_get("invoice_id").map_err(db_err)?,
        invoice_number: row.try_get("invoice_number").map_err(db_err)?,
        currency_code: parse_currency(&currency_raw)?,
        currency_minor_units: row.try_get::<i16, _>("minor_units").map_err(db_err)? as u32,
        seller_snapshot: row.try_get("seller_snapshot").map_err(db_err)?,
        buyer_snapshot: row.try_get("buyer_snapshot").map_err(db_err)?,
        tax_breakdown_snapshot: row.try_get("tax_breakdown_snapshot").map_err(db_err)?,
        subtotal_excl_tax: row.try_get("subtotal_excl_tax").map_err(db_err)?,
        discount_amount: row.try_get("discount_amount").map_err(db_err)?,
        shipping_excl_tax: row.try_get("shipping_excl_tax").map_err(db_err)?,
        shipping_tax_amount: row.try_get("shipping_tax_amount").map_err(db_err)?,
        adjustment_amount: row.try_get("adjustment_amount").map_err(db_err)?,
        adjustment_tax_amount: row.try_get("adjustment_tax_amount").map_err(db_err)?,
        adjustment_tax_rate: row.try_get("adjustment_tax_rate").map_err(db_err)?,
        adjustment_vat_category_code: row
            .try_get("adjustment_vat_category_code")
            .map_err(db_err)?,
        adjustment_label: row.try_get("adjustment_label").map_err(db_err)?,
        reason: row.try_get("reason").map_err(db_err)?,
        tax_amount: row.try_get("tax_amount").map_err(db_err)?,
        grand_total: row.try_get("grand_total").map_err(db_err)?,
        pdf_ready: pdf_storage_key.is_some(),
        pdf_sha256: row.try_get("pdf_sha256").map_err(db_err)?,
        e_invoice_status: row.try_get("e_invoice_status").map_err(db_err)?,
        e_invoice_external_id: row.try_get("e_invoice_external_id").map_err(db_err)?,
        retention_until: row.try_get("retention_until").map_err(db_err)?,
        issued_at: row.try_get("issued_at").map_err(db_err)?,
        items,
        refund,
    })
}

/// List all credit memos for an order, ordered by `issued_at ASC`.
pub async fn list_order_credit_memos(
    pool: &PgPool,
    order_id: Uuid,
) -> Result<Vec<CreditMemoDetail>, GelyanError> {
    let exists: Option<Uuid> = sqlx::query_scalar("SELECT id FROM orders WHERE id = $1")
        .bind(order_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;
    if exists.is_none() {
        return Err(GelyanError::NotFound {
            resource: format!("order {order_id}"),
        });
    }

    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM credit_memos WHERE order_id = $1 ORDER BY issued_at ASC, id ASC",
    )
    .bind(order_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        out.push(get_credit_memo(pool, id).await?);
    }
    Ok(out)
}

/// Paginated global list of credit memos (`GET /api/admin/v1/credit-memos`).
pub async fn list_credit_memos(
    pool: &PgPool,
    filter: &AdminCreditMemoListFilter,
) -> Result<PaginatedCreditMemos, GelyanError> {
    let page = filter.page.max(1);
    let per_page = filter.per_page.clamp(1, 100);
    let offset = (page - 1) * per_page;

    let mut count_qb: QueryBuilder<Postgres> = QueryBuilder::new(
        "SELECT COUNT(*) FROM credit_memos cm JOIN orders o ON o.id = cm.order_id JOIN invoices i ON i.id = cm.invoice_id WHERE 1=1",
    );
    apply_credit_memo_filters(&mut count_qb, filter);
    let total: i64 = count_qb
        .build_query_scalar()
        .fetch_one(pool)
        .await
        .map_err(db_err)?;

    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
        r#"
        SELECT
            cm.id, cm.credit_memo_number, cm.legal_entity_id, cm.order_id, o.order_number,
            cm.invoice_id, i.invoice_number,
            o.customer_first_name, o.customer_last_name, o.customer_email,
            cm.currency_code, cur.minor_units, cm.grand_total,
            (cm.pdf_storage_key IS NOT NULL) AS pdf_ready,
            (
                SELECT pr.status
                FROM payment_refunds pr
                WHERE pr.credit_memo_id = cm.id
                ORDER BY pr.created_at DESC
                LIMIT 1
            ) AS refund_status,
            cm.issued_at
        FROM credit_memos cm
        JOIN orders o ON o.id = cm.order_id
        JOIN invoices i ON i.id = cm.invoice_id
        JOIN currencies cur ON cur.code = cm.currency_code
        WHERE 1=1
        "#,
    );
    apply_credit_memo_filters(&mut qb, filter);
    qb.push(" ORDER BY cm.issued_at DESC, cm.id DESC LIMIT ")
        .push_bind(per_page)
        .push(" OFFSET ")
        .push_bind(offset);

    let rows = qb.build().fetch_all(pool).await.map_err(db_err)?;
    let mut items = Vec::with_capacity(rows.len());
    for r in rows {
        let first: String = r.try_get("customer_first_name").map_err(db_err)?;
        let last: String = r.try_get("customer_last_name").map_err(db_err)?;
        let currency_raw: String = r.try_get("currency_code").map_err(db_err)?;
        items.push(CreditMemoSummary {
            id: r.try_get("id").map_err(db_err)?,
            credit_memo_number: r.try_get("credit_memo_number").map_err(db_err)?,
            legal_entity_id: r.try_get("legal_entity_id").map_err(db_err)?,
            order_id: r.try_get("order_id").map_err(db_err)?,
            order_number: r.try_get("order_number").map_err(db_err)?,
            invoice_id: r.try_get("invoice_id").map_err(db_err)?,
            invoice_number: r.try_get("invoice_number").map_err(db_err)?,
            customer_name: format!("{first} {last}").trim().to_owned(),
            customer_email: r.try_get("customer_email").map_err(db_err)?,
            currency_code: parse_currency(&currency_raw)?,
            currency_minor_units: r.try_get::<i16, _>("minor_units").map_err(db_err)? as u32,
            grand_total: r.try_get("grand_total").map_err(db_err)?,
            pdf_ready: r.try_get("pdf_ready").map_err(db_err)?,
            refund_status: r.try_get("refund_status").map_err(db_err)?,
            issued_at: r.try_get("issued_at").map_err(db_err)?,
        });
    }

    Ok(PaginatedCreditMemos {
        items,
        total,
        page,
        per_page,
    })
}

fn apply_credit_memo_filters(qb: &mut QueryBuilder<Postgres>, filter: &AdminCreditMemoListFilter) {
    if let Some(le_id) = filter.legal_entity_id {
        qb.push(" AND cm.legal_entity_id = ").push_bind(le_id);
    }
    if let Some(from) = filter.issued_from {
        qb.push(" AND cm.issued_at >= ").push_bind(from);
    }
    if let Some(to) = filter.issued_to {
        qb.push(" AND cm.issued_at <= ").push_bind(to);
    }
    if let Some(q) = filter.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let escaped = format!("%{}%", crate::orders::escape_ilike_pattern(q));
        qb.push(" AND (cm.credit_memo_number ILIKE ")
            .push_bind(escaped.clone())
            .push(" ESCAPE '\\' OR i.invoice_number ILIKE ")
            .push_bind(escaped.clone())
            .push(" ESCAPE '\\' OR o.order_number ILIKE ")
            .push_bind(escaped.clone())
            .push(" ESCAPE '\\' OR o.customer_email ILIKE ")
            .push_bind(escaped)
            .push(" ESCAPE '\\')");
    }
}

/// Mark an offline (or failed-online fallback) `payment_refunds` row as `succeeded`,
/// updating `order_payments.amount_refunded`, `orders.total_refunded`, and `orders.payment_status`.
pub async fn confirm_payment_refund(
    pool: &PgPool,
    payment_refund_id: Uuid,
    input: &ConfirmPaymentRefundInput,
) -> Result<CreditMemoRefundSummary, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;

    let refund_row = sqlx::query(
        r#"
        SELECT
            pr.id, pr.order_payment_id, pr.credit_memo_id, pr.provider_code,
            pr.provider_refund_id, pr.currency_code, pr.amount, pr.status, pr.metadata,
            pr.created_at
        FROM payment_refunds pr
        WHERE pr.id = $1
        FOR UPDATE
        "#,
    )
    .bind(payment_refund_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("payment_refund {payment_refund_id}"),
    })?;

    let status: String = refund_row.try_get("status").map_err(db_err)?;
    if status == "succeeded" {
        return Err(GelyanError::Conflict {
            code: "refund_not_confirmable".to_owned(),
            message: format!("payment refund {payment_refund_id} is already succeeded"),
        });
    }

    let order_payment_id: Uuid = refund_row.try_get("order_payment_id").map_err(db_err)?;
    let amount: Decimal = refund_row.try_get("amount").map_err(db_err)?;
    let provider_code: String = refund_row.try_get("provider_code").map_err(db_err)?;
    let provider_refund_id: Option<String> =
        refund_row.try_get("provider_refund_id").map_err(db_err)?;
    let cur_raw: String = refund_row.try_get("currency_code").map_err(db_err)?;
    let currency = parse_currency(&cur_raw)?;
    let meta: JsonValue = refund_row.try_get("metadata").map_err(db_err)?;
    let created_at: OffsetDateTime = refund_row.try_get("created_at").map_err(db_err)?;

    let op_row = sqlx::query(
        r#"
        SELECT op.order_id, op.amount_captured, op.amount_refunded,
               o.order_status, o.fulfillment_status, o.total_paid, o.total_refunded
        FROM order_payments op
        JOIN orders o ON o.id = op.order_id
        WHERE op.id = $1
        FOR UPDATE OF op, o
        "#,
    )
    .bind(order_payment_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let order_id: Uuid = op_row.try_get("order_id").map_err(db_err)?;
    let amount_captured: Decimal = op_row.try_get("amount_captured").map_err(db_err)?;
    let amount_refunded: Decimal = op_row.try_get("amount_refunded").map_err(db_err)?;
    let order_status: String = op_row.try_get("order_status").map_err(db_err)?;
    let fulfillment_status: String = op_row.try_get("fulfillment_status").map_err(db_err)?;
    let total_paid: Decimal = op_row.try_get("total_paid").map_err(db_err)?;
    let total_refunded: Decimal = op_row.try_get("total_refunded").map_err(db_err)?;

    let bank_ref = input
        .bank_reference
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let patch_meta = json!({
        "confirmed_offline": true,
        "bank_reference": bank_ref,
        "confirm_comment": input.comment.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    });

    let updated_at: OffsetDateTime = sqlx::query_scalar(
        r#"
        UPDATE payment_refunds
        SET status = 'succeeded',
            metadata = metadata || $2,
            updated_at = now()
        WHERE id = $1
        RETURNING updated_at
        "#,
    )
    .bind(payment_refund_id)
    .bind(&patch_meta)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    // Only project onto order_payments & orders when the payment was actually captured
    // (excludes late-webhook refunds on already-canceled orders).
    let mut next_order_payment_status = "refunded".to_owned();
    if amount_captured > Decimal::ZERO && total_paid > Decimal::ZERO {
        let new_op_refunded = amount_refunded + amount;
        let next_op_status = if new_op_refunded >= amount_captured {
            "refunded"
        } else {
            "partially_refunded"
        };
        sqlx::query(
            r#"
            UPDATE order_payments
            SET amount_refunded = $2,
                status = $3,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(order_payment_id)
        .bind(new_op_refunded)
        .bind(next_op_status)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

        let new_order_refunded = total_refunded + amount;
        next_order_payment_status = if new_order_refunded >= total_paid {
            "refunded".to_owned()
        } else {
            "partially_refunded".to_owned()
        };
        sqlx::query(
            r#"
            UPDATE orders
            SET total_refunded = $2,
                payment_status = $3,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(order_id)
        .bind(new_order_refunded)
        .bind(&next_order_payment_status)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    let comment = input
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| match bank_ref {
            Some(r) => format!("Refund confirmed offline (ref: {r})"),
            None => "Refund confirmed offline by Admin".to_owned(),
        });
    sqlx::query(
        r#"
        INSERT INTO order_status_history (
            order_id, order_status, payment_status, fulfillment_status,
            comment, actor_origin, actor_name, created_by_admin_id
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        "#,
    )
    .bind(order_id)
    .bind(&order_status)
    .bind(&next_order_payment_status)
    .bind(&fulfillment_status)
    .bind(&comment)
    .bind(if input.actor_admin_id.is_some() {
        "admin"
    } else {
        "system"
    })
    .bind(input.actor_name.as_deref())
    .bind(input.actor_admin_id)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;

    let refund_mode = meta
        .get("refund_mode")
        .and_then(JsonValue::as_str)
        .unwrap_or("offline")
        .to_owned();
    Ok(CreditMemoRefundSummary {
        id: payment_refund_id,
        order_payment_id,
        provider_code,
        provider_refund_id,
        refund_mode,
        status: "succeeded".to_owned(),
        amount,
        currency_code: currency,
        created_at,
        updated_at,
    })
}

/// Re-enqueue a failed online `payment_refunds` row for async PSP execution.
pub async fn retry_payment_refund(
    pool: &PgPool,
    registry: &GelyanRegistry,
    payment_refund_id: Uuid,
) -> Result<CreditMemoRefundSummary, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;

    let row = sqlx::query(
        r#"
        SELECT
            pr.id, pr.order_payment_id, pr.credit_memo_id, pr.provider_code,
            pr.provider_refund_id, pr.currency_code, pr.amount, pr.status, pr.metadata,
            pr.created_at, pr.updated_at, op.order_id
        FROM payment_refunds pr
        JOIN order_payments op ON op.id = pr.order_payment_id
        WHERE pr.id = $1
        FOR UPDATE OF pr
        "#,
    )
    .bind(payment_refund_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("payment_refund {payment_refund_id}"),
    })?;

    let status: String = row.try_get("status").map_err(db_err)?;
    if status != "failed" {
        return Err(GelyanError::Conflict {
            code: "refund_not_confirmable".to_owned(),
            message: format!("only failed refunds can be retried (current status: {status})"),
        });
    }

    let provider_code: String = row.try_get("provider_code").map_err(db_err)?;
    let supports = registry
        .payment_provider(&provider_code)
        .map(|p| p.supports_online_refund())
        .unwrap_or(false);
    if !supports {
        return Err(GelyanError::Validation {
            code: "online_refund_not_supported".to_owned(),
            message: format!("payment provider '{provider_code}' does not support online refunds"),
            fields: BTreeMap::new(),
        });
    }

    let order_id: Uuid = row.try_get("order_id").map_err(db_err)?;
    let credit_memo_id: Option<Uuid> = row.try_get("credit_memo_id").map_err(db_err)?;
    let payload = json!({
        "payment_refund_id": payment_refund_id,
        "order_id": order_id,
        "credit_memo_id": credit_memo_id,
    });
    sqlx::query(
        "INSERT INTO async_jobs (queue, job_type, payload, max_attempts) VALUES ('default', $1, $2, 5)",
    )
    .bind(JOB_TYPE_PAYMENT_EXECUTE_REFUND)
    .bind(payload)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let updated_at: OffsetDateTime = sqlx::query_scalar(
        "UPDATE payment_refunds SET metadata = metadata || jsonb_build_object('retry_enqueued_at', now()), updated_at = now() WHERE id = $1 RETURNING updated_at",
    )
    .bind(payment_refund_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;

    let cur_raw: String = row.try_get("currency_code").map_err(db_err)?;
    let meta: JsonValue = row.try_get("metadata").map_err(db_err)?;
    Ok(CreditMemoRefundSummary {
        id: payment_refund_id,
        order_payment_id: row.try_get("order_payment_id").map_err(db_err)?,
        provider_code,
        provider_refund_id: row.try_get("provider_refund_id").map_err(db_err)?,
        refund_mode: meta
            .get("refund_mode")
            .and_then(JsonValue::as_str)
            .unwrap_or("online")
            .to_owned(),
        status,
        amount: row.try_get("amount").map_err(db_err)?,
        currency_code: parse_currency(&cur_raw)?,
        created_at: row.try_get("created_at").map_err(db_err)?,
        updated_at,
    })
}

// ============================================================================
// Worker Handlers (`payment.execute_refund` & P1.2a placeholder PDF handler)
// ============================================================================

/// Worker handler executing `payment.execute_refund` jobs strictly outside any SQL transaction
/// (`docs/specs/invoicing-and-credit-memos.md §6.2`).
pub struct PaymentExecuteRefundHandler {
    pool: PgPool,
    registry: Arc<GelyanRegistry>,
}

impl PaymentExecuteRefundHandler {
    #[must_use]
    pub fn new(pool: PgPool, registry: Arc<GelyanRegistry>) -> Self {
        Self { pool, registry }
    }
}

#[async_trait]
impl AsyncJobHandler for PaymentExecuteRefundHandler {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        let refund_id = job
            .payload
            .get("payment_refund_id")
            .and_then(JsonValue::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| GelyanError::Internal {
                message: "payment.execute_refund payload missing payment_refund_id".to_owned(),
            })?;

        // Phase 1: short read outside any long-lived transaction.
        let row = sqlx::query(
            r#"
            SELECT
                pr.id, pr.order_payment_id, pr.credit_memo_id, pr.provider_code,
                pr.currency_code, pr.amount, pr.status, pr.metadata,
                op.provider_transaction_id, op.metadata AS payment_metadata,
                op.order_id, o.channel_id, o.store_id,
                cur.minor_units
            FROM payment_refunds pr
            JOIN order_payments op ON op.id = pr.order_payment_id
            JOIN orders o ON o.id = op.order_id
            JOIN currencies cur ON cur.code = pr.currency_code
            WHERE pr.id = $1
            "#,
        )
        .bind(refund_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;

        let Some(row) = row else {
            return Ok(());
        };

        let status: String = row.try_get("status").map_err(db_err)?;
        if status == "succeeded" {
            return Ok(());
        }

        let provider_code: String = row.try_get("provider_code").map_err(db_err)?;
        let order_payment_id: Uuid = row.try_get("order_payment_id").map_err(db_err)?;
        let order_id: Uuid = row.try_get("order_id").map_err(db_err)?;
        let channel_id: Uuid = row.try_get("channel_id").map_err(db_err)?;
        let store_id: Uuid = row.try_get("store_id").map_err(db_err)?;
        let amount: Decimal = row.try_get("amount").map_err(db_err)?;
        let cur_raw: String = row.try_get("currency_code").map_err(db_err)?;
        let currency = parse_currency(&cur_raw)?;
        let minor_units = row.try_get::<i16, _>("minor_units").map_err(db_err)? as u32;
        let provider_transaction_id: Option<String> =
            row.try_get("provider_transaction_id").map_err(db_err)?;
        let payment_metadata: JsonValue = row.try_get("payment_metadata").map_err(db_err)?;
        let payment_intent_id = payment_metadata
            .get("payment_intent_id")
            .and_then(JsonValue::as_str)
            .map(str::to_owned);
        let charge_id = payment_metadata
            .get("charge_id")
            .and_then(JsonValue::as_str)
            .map(str::to_owned);
        let refund_metadata: JsonValue = row.try_get("metadata").map_err(db_err)?;
        let reason = refund_metadata
            .get("reason")
            .and_then(JsonValue::as_str)
            .unwrap_or("credit_memo_refund")
            .to_owned();

        let provider = self
            .registry
            .payment_provider(&provider_code)
            .ok_or_else(|| GelyanError::Internal {
                message: format!("unknown payment provider '{provider_code}'"),
            })?;

        let ctx = PaymentRefundContext {
            payment_refund_id: refund_id,
            order_id,
            channel_id,
            store_id,
            amount: Money::rounded(amount, currency, minor_units),
            currency_minor_units: minor_units,
            provider_transaction_id,
            payment_intent_id,
            charge_id,
            reason,
            idempotency_key: format!("refund:{refund_id}"),
        };

        // Phase 2: external PSP HTTP call strictly outside any SQL transaction!
        match provider.execute_refund(&ctx).await {
            Ok(result) => {
                // Phase 3: short ACID SQL transaction to record refund & project order totals.
                let mut tx = self.pool.begin().await.map_err(db_err)?;
                let current_status: String = sqlx::query_scalar(
                    "SELECT status FROM payment_refunds WHERE id = $1 FOR UPDATE",
                )
                .bind(refund_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_err)?;
                if current_status == "succeeded" {
                    tx.commit().await.map_err(db_err)?;
                    return Ok(());
                }

                let settled_now = result
                    .status
                    .as_deref()
                    .map(|s| s.eq_ignore_ascii_case("succeeded"))
                    .unwrap_or(true);

                if settled_now {
                    sqlx::query(
                        r#"
                        UPDATE payment_refunds
                        SET status = 'succeeded',
                            provider_refund_id = COALESCE(provider_refund_id, $2),
                            metadata = metadata || $3,
                            updated_at = now()
                        WHERE id = $1
                        "#,
                    )
                    .bind(refund_id)
                    .bind(&result.provider_refund_id)
                    .bind(&result.metadata)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;

                    let op_row = sqlx::query(
                        r#"
                        SELECT op.amount_captured, op.amount_refunded,
                               o.order_status, o.fulfillment_status, o.total_paid, o.total_refunded
                        FROM order_payments op
                        JOIN orders o ON o.id = op.order_id
                        WHERE op.id = $1
                        FOR UPDATE OF op, o
                        "#,
                    )
                    .bind(order_payment_id)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db_err)?;

                    let amount_captured: Decimal =
                        op_row.try_get("amount_captured").map_err(db_err)?;
                    let amount_refunded: Decimal =
                        op_row.try_get("amount_refunded").map_err(db_err)?;
                    let order_status: String = op_row.try_get("order_status").map_err(db_err)?;
                    let fulfillment_status: String =
                        op_row.try_get("fulfillment_status").map_err(db_err)?;
                    let total_paid: Decimal = op_row.try_get("total_paid").map_err(db_err)?;
                    let total_refunded: Decimal =
                        op_row.try_get("total_refunded").map_err(db_err)?;

                    let new_op_refunded = amount_refunded + amount;
                    let next_op_status = if new_op_refunded >= amount_captured {
                        "refunded"
                    } else {
                        "partially_refunded"
                    };
                    sqlx::query(
                        "UPDATE order_payments SET amount_refunded = $2, status = $3, updated_at = now() WHERE id = $1",
                    )
                    .bind(order_payment_id)
                    .bind(new_op_refunded)
                    .bind(next_op_status)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;

                    let new_order_refunded = total_refunded + amount;
                    let next_order_payment_status = if new_order_refunded >= total_paid {
                        "refunded"
                    } else {
                        "partially_refunded"
                    };
                    sqlx::query(
                        "UPDATE orders SET total_refunded = $2, payment_status = $3, updated_at = now() WHERE id = $1",
                    )
                    .bind(order_id)
                    .bind(new_order_refunded)
                    .bind(next_order_payment_status)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;

                    let comment = format!(
                        "Online refund succeeded via {provider_code} (ref: {})",
                        result.provider_refund_id
                    );
                    sqlx::query(
                        r#"
                        INSERT INTO order_status_history (
                            order_id, order_status, payment_status, fulfillment_status, comment
                        )
                        VALUES ($1, $2, $3, $4, $5)
                        "#,
                    )
                    .bind(order_id)
                    .bind(&order_status)
                    .bind(next_order_payment_status)
                    .bind(&fulfillment_status)
                    .bind(&comment)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                } else {
                    sqlx::query(
                        r#"
                        UPDATE payment_refunds
                        SET provider_refund_id = COALESCE(provider_refund_id, $2),
                            metadata = metadata || $3,
                            updated_at = now()
                        WHERE id = $1
                        "#,
                    )
                    .bind(refund_id)
                    .bind(&result.provider_refund_id)
                    .bind(&result.metadata)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                }

                tx.commit().await.map_err(db_err)?;
                Ok(())
            }
            Err(err) => {
                if job.attempts >= job.max_attempts {
                    let mut tx = self.pool.begin().await.map_err(db_err)?;
                    let err_meta = json!({ "last_error": err.to_string() });
                    sqlx::query(
                        r#"
                        UPDATE payment_refunds
                        SET status = CASE WHEN status = 'pending' THEN 'failed' ELSE status END,
                            metadata = metadata || $2,
                            updated_at = now()
                        WHERE id = $1
                        "#,
                    )
                    .bind(refund_id)
                    .bind(&err_meta)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;

                    let alert_payload = json!({
                        "reason": "credit_memo_refund_failed",
                        "order_id": order_id,
                        "payment_refund_id": refund_id,
                        "provider_code": provider_code,
                        "error": err.to_string(),
                    });
                    sqlx::query(
                        "INSERT INTO async_jobs (queue, job_type, payload, max_attempts) VALUES ('default', $1, $2, 3)",
                    )
                    .bind(JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY)
                    .bind(alert_payload)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;

                    tx.commit().await.map_err(db_err)?;
                }
                Err(err)
            }
        }
    }
}

/// P1.2a placeholder handler for `accounting.render_facturx_pdf` so workers never enter a dead-letter
/// retry loop before the full Factur-X PDF/A-3b + XMP renderer lands in Sprint P1.2b.
pub struct DeferredFacturxRenderHandler;

#[async_trait]
impl AsyncJobHandler for DeferredFacturxRenderHandler {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        tracing::info!(
            job_id = %job.id,
            payload = %job.payload,
            "accounting.render_facturx_pdf acknowledged (PDF/A-3b renderer arrives in Sprint P1.2b)"
        );
        Ok(())
    }
}
