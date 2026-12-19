//! Render contexts rebuilt from the database at dispatch time, with eligibility checks.
//!
//! Jobs carry identifiers only. Here the worker loads the SOURCE record (order, invoice,
//! shipment) and verifies, together, that it belongs to the intent's legal entity, channel
//! and store, that its contact address is the one recorded in the intent's private copy, and
//! that it is still eligible (not anonymized; invoice sealed). The same checks are repeated
//! in SQL right before the handoff starts ([`final_eligibility_tx`]).
//!
//! Money arrives as backend `*_display` strings rendered verbatim; dates are formatted in the
//! legal entity's timezone in French (`fr-FR`, the only complete template language).

use gelyan_types::{GelyanError, Money};
use rust_decimal::Decimal;
use serde_json::{Value as JsonValue, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use super::contract::{
    ContractDocument, ContractDocumentKind, ContractDocumentRef, load_contract_document,
};
use super::outbox::{EmailOutboxRow, EmailTemplateId};
use super::settings::{MailSettings, trusted_link};

const MONTHS_FR: [&str; 12] = [
    "janvier",
    "février",
    "mars",
    "avril",
    "mai",
    "juin",
    "juillet",
    "août",
    "septembre",
    "octobre",
    "novembre",
    "décembre",
];
/// Indexed by `Weekday::to_monday_zero_offset()` (Monday = 0).
const DAYS_FR: [&str; 7] = [
    "lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche",
];

/// Format `ts` in `timezone` as `lundi 19 octobre 2026 à 17:26 (UTC+02:00)`.
#[must_use]
pub fn format_datetime_display(ts: OffsetDateTime, timezone: &str) -> String {
    let tz = jiff::tz::TimeZone::get(timezone).unwrap_or(jiff::tz::TimeZone::UTC);
    let timestamp = jiff::Timestamp::from_nanosecond(ts.unix_timestamp_nanos())
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let zoned = tz.to_datetime(timestamp);
    let offset = tz.to_offset(timestamp).seconds();
    let sign = if offset >= 0 { '+' } else { '-' };
    let abs = offset.unsigned_abs();
    let day_name = DAYS_FR[usize::from(zoned.weekday().to_monday_zero_offset().unsigned_abs()) % 7];
    let month = MONTHS_FR[usize::from(zoned.month().unsigned_abs()).saturating_sub(1) % 12];
    format!(
        "{day_name} {} {month} {} à {:02}:{:02} (UTC{sign}{:02}:{:02})",
        zoned.day(),
        zoned.year(),
        zoned.hour(),
        zoned.minute(),
        abs / 3600,
        (abs % 3600) / 60
    )
}

/// French payment-status label for the order confirmation (a pending bank transfer is NEVER
/// presented as paid).
#[must_use]
pub fn payment_status_label(payment_status: &str, provider_code: &str) -> &'static str {
    match (payment_status, provider_code) {
        ("pending", "bank_transfer") => "Virement bancaire en attente",
        ("pending", _) => "Paiement en attente",
        ("unpaid", _) => "Non payé",
        ("authorized", _) => "Paiement autorisé",
        ("paid", _) => "Payé",
        ("partially_refunded", _) => "Remboursé en partie",
        ("refunded", _) => "Remboursé",
        ("failed", _) => "Échec du paiement",
        _ => "État du paiement indisponible",
    }
}

fn money_display(amount: Decimal, currency: &str, minor_units: u32) -> String {
    let code =
        gelyan_types::CurrencyCode::parse(currency).unwrap_or(gelyan_types::CurrencyCode::EUR);
    Money::new(amount, code).display_for_locale_with_minor_units("fr-FR", minor_units)
}

/// Where the confirmation sends a buyer who wants to withdraw (spec §5 rollout).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WithdrawalDestination {
    /// The server-validated `GELYAN_WITHDRAWAL_URL` (an operational external function).
    External(String),
    /// Native storefront filing with the durable receipt worker active.
    Native,
    /// No operational online function is announced (native form lands in P1.3b): the email
    /// tells the buyer to send the model form or an unambiguous statement to the seller.
    NotAnnounced,
}

/// Why a message cannot be prepared.
#[derive(Debug)]
pub enum PrepareError {
    /// The intent is no longer (or never was) entitled to delivery: final, never sent.
    Blocked(&'static str),
    /// Rendering is not possible YET (PDF not sealed): retry later.
    NotReady(&'static str),
    /// Final preparation failure (contract documents missing, digest mismatch, render error).
    Failed(&'static str),
    /// Infrastructure error (database): retry later.
    Internal(GelyanError),
}

impl From<GelyanError> for PrepareError {
    fn from(err: GelyanError) -> Self {
        Self::Internal(err)
    }
}

/// A prepared, eligible message body context.
#[derive(Debug, Clone)]
pub struct PreparedContext {
    pub template: EmailTemplateId,
    pub ctx: JsonValue,
    /// Recipient address taken from the SOURCE record (checked against the private copy).
    pub recipient: String,
    /// Frozen terms to attach (order confirmation).
    pub terms: Option<ContractDocument>,
    pub guarantee_pdf: Option<ContractDocument>,
    /// Invoice whose sealed PDF must be attached, with the digest checked at dispatch.
    pub invoice: Option<(Uuid, String)>,
    /// Optional message-specific Reply-To (contact form: the shopper's address).
    pub reply_to: Option<String>,
}

struct OrderSource {
    order_number: String,
    customer_email: String,
    customer_first_name: String,
    customer_last_name: String,
    store_id: Uuid,
    channel_id: Uuid,
    legal_entity_id: Uuid,
    anonymized_at: Option<OffsetDateTime>,
    timezone: String,
}

async fn load_order_source(
    pool: &PgPool,
    order_id: Uuid,
) -> Result<Option<OrderSource>, PrepareError> {
    let row = sqlx::query(
        r#"SELECT o.order_number, o.customer_email, o.customer_first_name, o.customer_last_name,
                  o.store_id, o.channel_id, o.legal_entity_id, o.anonymized_at, le.timezone
           FROM orders o JOIN legal_entities le ON le.id = o.legal_entity_id
           WHERE o.id = $1"#,
    )
    .bind(order_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let Some(r) = row else { return Ok(None) };
    Ok(Some(OrderSource {
        order_number: r.try_get("order_number").map_err(db_err)?,
        customer_email: r.try_get("customer_email").map_err(db_err)?,
        customer_first_name: r.try_get("customer_first_name").map_err(db_err)?,
        customer_last_name: r.try_get("customer_last_name").map_err(db_err)?,
        store_id: r.try_get("store_id").map_err(db_err)?,
        channel_id: r.try_get("channel_id").map_err(db_err)?,
        legal_entity_id: r.try_get("legal_entity_id").map_err(db_err)?,
        anonymized_at: r.try_get("anonymized_at").map_err(db_err)?,
        timezone: r.try_get("timezone").map_err(db_err)?,
    }))
}

fn same_address(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Check that the order belongs to the intent's scope, still has the recorded contact and is
/// eligible. Returns the contact address.
fn check_order(
    order: &OrderSource,
    row: &EmailOutboxRow,
    recipient_copy: Option<&str>,
) -> Result<String, PrepareError> {
    if order.store_id != row.store_id
        || order.channel_id != row.channel_id
        || order.legal_entity_id != row.legal_entity_id
    {
        return Err(PrepareError::Blocked("scope_mismatch"));
    }
    if order.anonymized_at.is_some() {
        return Err(PrepareError::Blocked("entitlement_revoked"));
    }
    let Some(copy) = recipient_copy else {
        return Err(PrepareError::Blocked("recipient_erased"));
    };
    if row.recipient_role != "order_contact" || !same_address(copy, &order.customer_email) {
        return Err(PrepareError::Blocked("recipient_mismatch"));
    }
    Ok(order.customer_email.trim().to_owned())
}

async fn minor_units_of(pool: &PgPool, currency_code: &str) -> Result<u32, PrepareError> {
    let units: Option<i16> =
        sqlx::query_scalar("SELECT minor_units FROM currencies WHERE code = $1")
            .bind(currency_code.trim())
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
    Ok(u32::try_from(units.unwrap_or(2)).unwrap_or(2))
}

pub(super) async fn common_ctx(
    pool: &PgPool,
    settings: &MailSettings,
    row: &EmailOutboxRow,
) -> Result<JsonValue, PrepareError> {
    let store_name: Option<String> = sqlx::query_scalar("SELECT name FROM stores WHERE id = $1")
        .bind(row.store_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;
    let seller = sqlx::query(
        "SELECT legal_name, contact_email, legal_address FROM legal_entities WHERE id = $1",
    )
    .bind(row.legal_entity_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let (legal_name, contact_email, legal_address) = match seller {
        Some(r) => (
            r.try_get::<String, _>("legal_name").map_err(db_err)?,
            r.try_get::<String, _>("contact_email").map_err(db_err)?,
            r.try_get::<JsonValue, _>("legal_address").map_err(db_err)?,
        ),
        None => (String::new(), String::new(), json!({})),
    };
    let address_line = address_line(&legal_address);
    Ok(json!({
        "shop": {
            "name": store_name.unwrap_or_else(|| "Boutique".to_owned()),
            "origin": settings.links_base_url,
            "contact_email": settings.reply_to.clone().unwrap_or_else(|| contact_email.clone()),
        },
        "seller": {
            "legal_name": legal_name,
            "contact_email": contact_email,
            "address": address_line,
        },
        "locale": settings.locale,
    }))
}

fn address_line(address: &JsonValue) -> String {
    [
        "street_line1",
        "street_line2",
        "postcode",
        "city",
        "country_code",
    ]
    .iter()
    .filter_map(|k| address.get(*k).and_then(|v| v.as_str()))
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(", ")
}

fn snapshot_ref(snapshot: &JsonValue, kind: ContractDocumentKind) -> Option<ContractDocumentRef> {
    snapshot
        .get("contract_documents")
        .and_then(|d| d.get(kind.as_str()))
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::from_value(v.clone()).ok())
}

async fn withdrawal_receipt<'e>(
    db: impl sqlx::PgExecutor<'e>,
    row: &EmailOutboxRow,
) -> Result<Option<(String, JsonValue)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT w.customer_email, w.durable_receipt_content FROM withdrawal_requests w
         JOIN stores s ON s.id = w.store_id JOIN channels c ON c.id = s.channel_id
         WHERE w.id = $1 AND w.store_id = $2 AND c.id = $3 AND c.legal_entity_id = $4",
    )
    .bind(row.payload_uuid("withdrawal_id"))
    .bind(row.store_id)
    .bind(row.channel_id)
    .bind(row.legal_entity_id)
    .fetch_optional(db)
    .await
}

async fn contact_message_context(
    pool: &PgPool,
    settings: &MailSettings,
    row: &EmailOutboxRow,
) -> Result<Option<(String, JsonValue, String)>, sqlx::Error> {
    let Some(message_id) = row.payload_uuid("contact_message_id") else {
        return Ok(None);
    };
    let Some(message) = sqlx::query(
        "SELECT m.name, m.email, m.subject, m.order_reference, m.message, m.created_at,
                le.contact_email, le.timezone
         FROM contact_messages m
         JOIN stores s ON s.id = m.store_id
         JOIN channels c ON c.id = s.channel_id
         JOIN legal_entities le ON le.id = c.legal_entity_id
         WHERE m.id = $1 AND m.store_id = $2 AND c.id = $3 AND c.legal_entity_id = $4",
    )
    .bind(message_id)
    .bind(row.store_id)
    .bind(row.channel_id)
    .bind(row.legal_entity_id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    let merchant_email: String = message.try_get("contact_email")?;
    if !super::settings::is_valid_email(&merchant_email) || row.recipient_role != "merchant_contact"
    {
        return Ok(None);
    }
    let copy: Option<String> = sqlx::query_scalar(
        "SELECT recipient_email FROM email_outbox_recipients WHERE email_id = $1",
    )
    .bind(row.id)
    .fetch_optional(pool)
    .await?
    .flatten();
    if copy.as_deref() != Some(merchant_email.as_str()) {
        return Ok(None);
    }
    let name: String = message.try_get("name")?;
    let email: String = message.try_get("email")?;
    let subject: String = message.try_get("subject")?;
    let order_reference: Option<String> = message.try_get("order_reference")?;
    let body: String = message.try_get("message")?;
    let created_at: OffsetDateTime = message.try_get("created_at")?;
    let timezone: String = message.try_get("timezone")?;
    if !super::settings::is_valid_email(&email) {
        return Ok(None);
    }
    let subject_label = crate::contact::ContactSubject::parse(&subject)
        .map(crate::contact::ContactSubject::label_fr)
        .unwrap_or("Autre");
    let mut ctx = common_ctx(pool, settings, row)
        .await
        .map_err(|_| sqlx::Error::RowNotFound)?;
    ctx["contact"] = json!({
        "name": name,
        "email": email,
        "subject_label": subject_label,
        "order_reference": order_reference.unwrap_or_else(|| "Non renseignée".to_owned()),
        "message": body,
        "created_at_display": format_datetime_display(created_at, &timezone),
    });
    Ok(Some((merchant_email, ctx, email)))
}

/// Build the eligible render context of an intent.
pub async fn prepare_context(
    pool: &PgPool,
    settings: &MailSettings,
    row: &EmailOutboxRow,
    recipient_copy: Option<&str>,
    withdrawal: &WithdrawalDestination,
) -> Result<PreparedContext, PrepareError> {
    let template =
        EmailTemplateId::parse(&row.template_id).ok_or(PrepareError::Failed("unknown_template"))?;
    if template == EmailTemplateId::ContactMessage {
        let (recipient, ctx, reply_to) = contact_message_context(pool, settings, row)
            .await
            .map_err(db_err)?
            .ok_or(PrepareError::Blocked("source_missing"))?;
        return Ok(PreparedContext {
            template,
            ctx,
            recipient,
            terms: None,
            guarantee_pdf: None,
            invoice: None,
            reply_to: Some(reply_to),
        });
    }
    if template == EmailTemplateId::WithdrawalAcknowledgment {
        let (recipient, ctx) = withdrawal_receipt(pool, row)
            .await
            .map_err(db_err)?
            .ok_or(PrepareError::Blocked("source_missing"))?;
        if row.recipient_role != "declared_guest" || recipient_copy != Some(recipient.as_str()) {
            return Err(PrepareError::Blocked("recipient_mismatch"));
        }
        return Ok(PreparedContext {
            template,
            ctx,
            recipient,
            terms: None,
            guarantee_pdf: None,
            invoice: None,
            reply_to: None,
        });
    }
    let order_id = row
        .payload_uuid("order_id")
        .ok_or(PrepareError::Blocked("invalid_payload"))?;
    let order = load_order_source(pool, order_id)
        .await?
        .ok_or(PrepareError::Blocked("source_missing"))?;
    let mut ctx = common_ctx(pool, settings, row).await?;

    match template {
        EmailTemplateId::OrderConfirmation => {
            let recipient = check_order(&order, row, recipient_copy)?;
            let r = sqlx::query(
                r#"SELECT payment_status, currency_code, subtotal_incl_tax, shipping_incl_tax,
                          tax_amount, discount_amount, grand_total, total_paid, contract_snapshot,
                          shipping_description, pickup_point_snapshot,
                          coupon_code, applied_rules_snapshot,
                          terms_version, terms_accepted_at, created_at
                   FROM orders WHERE id = $1"#,
            )
            .bind(order_id)
            .fetch_one(pool)
            .await
            .map_err(db_err)?;
            let payment_status: String = r.try_get("payment_status").map_err(db_err)?;
            let currency: String = r.try_get::<String, _>("currency_code").map_err(db_err)?;
            let currency = currency.trim().to_owned();
            let money = |col: &str| -> Result<Decimal, PrepareError> {
                r.try_get::<Decimal, _>(col).map_err(db_err)
            };
            let snapshot: JsonValue = r.try_get("contract_snapshot").map_err(db_err)?;
            let shipping_description: Option<String> =
                r.try_get("shipping_description").map_err(db_err)?;
            let pickup_point_snapshot: Option<JsonValue> =
                r.try_get("pickup_point_snapshot").map_err(db_err)?;
            let pickup_point_ctx = pickup_point_mail_ctx(
                pickup_point_snapshot.as_ref(),
                shipping_description.as_deref(),
            );
            let terms_version: String = r.try_get("terms_version").map_err(db_err)?;
            let terms_accepted_at: OffsetDateTime =
                r.try_get("terms_accepted_at").map_err(db_err)?;
            let created_at: OffsetDateTime = r.try_get("created_at").map_err(db_err)?;
            let provider_code: String = sqlx::query_scalar(
                r#"SELECT provider_code FROM order_payments
                   WHERE order_id = $1 ORDER BY attempt_number DESC, id DESC LIMIT 1"#,
            )
            .bind(order_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?
            .unwrap_or_default();
            let minor = minor_units_of(pool, &currency).await?;

            // Frozen sale-time documents, digest-verified against the order snapshot.
            let mut docs = Vec::with_capacity(3);
            for kind in [
                ContractDocumentKind::Terms,
                ContractDocumentKind::ContractInformation,
                ContractDocumentKind::WithdrawalForm,
            ] {
                let reference = snapshot_ref(&snapshot, kind)
                    .ok_or(PrepareError::Failed("contract_documents_missing"))?;
                let doc = load_contract_document(pool, kind, &reference)
                    .await?
                    .ok_or(PrepareError::Failed("contract_documents_missing"))?;
                docs.push(doc);
            }
            let terms = docs.remove(0);
            let info = docs.remove(0);
            let form = docs.remove(0);
            // Old sales and virtual-only orders have no artwork. Never substitute today's PDF.
            let guarantee_pdf = if !snapshot["contract_documents"]["guarantee_pdf"].is_null() {
                let kind = ContractDocumentKind::GuaranteePdf;
                let reference = snapshot_ref(&snapshot, kind)
                    .ok_or(PrepareError::Failed("contract_documents_missing"))?;
                Some(
                    load_contract_document(pool, kind, &reference)
                        .await?
                        .ok_or(PrepareError::Failed("contract_documents_missing"))?,
                )
            } else {
                None
            };

            let items: Vec<JsonValue> = sqlx::query(
                r#"SELECT sku, product_name, qty_ordered, unit_price_incl_tax, row_total_incl_tax
                   FROM order_items WHERE order_id = $1 ORDER BY id ASC"#,
            )
            .bind(order_id)
            .fetch_all(pool)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(|item| -> Result<JsonValue, PrepareError> {
                let qty: Decimal = item.try_get("qty_ordered").map_err(db_err)?;
                Ok(json!({
                    "sku": item.try_get::<String, _>("sku").map_err(db_err)?,
                    "name": item.try_get::<String, _>("product_name").map_err(db_err)?,
                    "qty": qty.normalize().to_string(),
                    "unit_price_display": money_display(item.try_get("unit_price_incl_tax").map_err(db_err)?, &currency, minor),
                    "row_total_display": money_display(item.try_get("row_total_incl_tax").map_err(db_err)?, &currency, minor),
                }))
            })
            .collect::<Result<_, _>>()?;
            let excluded: Vec<JsonValue> = snapshot
                .get("items")
                .and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter(|i| i.get("is_withdrawal_excluded").and_then(JsonValue::as_bool) == Some(true))
                        .map(|i| json!({
                            "name": i.get("product_name").cloned().unwrap_or(JsonValue::Null),
                            "reason": i.get("withdrawal_exclusion_reason").cloned().unwrap_or(JsonValue::Null),
                        }))
                        .collect()
                })
                .unwrap_or_default();
            let seller_snapshot = snapshot.get("seller").cloned().unwrap_or_else(|| json!({}));
            if let Some(seller) = ctx.get_mut("seller").and_then(JsonValue::as_object_mut) {
                for key in ["siren", "vat_number"] {
                    seller.insert(
                        key.to_owned(),
                        seller_snapshot.get(key).cloned().unwrap_or(JsonValue::Null),
                    );
                }
                if let Some(name) = seller_snapshot.get("legal_name").filter(|v| v.is_string()) {
                    seller.insert("legal_name".to_owned(), name.clone());
                }
            }
            let discount = money("discount_amount")?;
            let grand_total = money("grand_total")?;
            let total_paid = money("total_paid")?;
            let coupon_code: Option<String> = r.try_get("coupon_code").map_err(db_err)?;
            let applied_rules_raw: JsonValue =
                r.try_get("applied_rules_snapshot").map_err(db_err)?;
            let applied_rules: Vec<JsonValue> = serde_json::from_value::<
                Vec<crate::promotions::AppliedRuleSnapshot>,
            >(applied_rules_raw)
            .unwrap_or_default()
            .into_iter()
            .map(|rule| {
                json!({
                    "label": rule.label,
                    "coupon_code": rule.coupon_code,
                    "discount_display": rule.total_discount_amount_display,
                })
            })
            .collect();
            ctx["order"] = json!({
                "number": order.order_number,
                "created_at_display": format_datetime_display(created_at, &order.timezone),
                "payment_status_code": payment_status,
                "payment_status_label": payment_status_label(&payment_status, &provider_code),
                "provider_code": provider_code,
                "items": items,
                "withdrawal_excluded_items": excluded,
                "subtotal_display": money_display(money("subtotal_incl_tax")?, &currency, minor),
                "shipping_display": money_display(money("shipping_incl_tax")?, &currency, minor),
                "tax_display": money_display(money("tax_amount")?, &currency, minor),
                "has_discount": !discount.is_zero(),
                "discount_display": money_display(discount, &currency, minor),
                "coupon_code": coupon_code,
                "applied_rules": applied_rules,
                "grand_total_display": money_display(grand_total, &currency, minor),
                "total_paid_display": money_display(total_paid, &currency, minor),
                "amount_due_display": money_display(grand_total - total_paid, &currency, minor),
                "pickup_point": pickup_point_ctx,
            });
            ctx["buyer"] = json!({
                "first_name": order.customer_first_name,
                "last_name": order.customer_last_name,
            });
            ctx["contract"] = json!({
                "terms_version": terms_version,
                "terms_accepted_at_display": format_datetime_display(terms_accepted_at, &order.timezone),
                "terms_attachment": terms_filename(&terms),
                "terms_sha256": terms.sha256,
                "information_version": info.version,
                "information_text": info.content_text,
                "withdrawal_form_version": form.version,
                "withdrawal_form_text": form.content_text,
            });
            ctx["withdrawal"] = match withdrawal {
                WithdrawalDestination::External(url) => json!({ "days": 14, "url": url }),
                WithdrawalDestination::Native => json!({
                    "days": 14, "url": trusted_link(&settings.links_base_url, "/retractation")?,
                }),
                WithdrawalDestination::NotAnnounced => json!({ "days": 14, "url": null }),
            };
            Ok(PreparedContext {
                template,
                ctx,
                recipient,
                terms: Some(terms),
                guarantee_pdf,
                invoice: None,
                reply_to: None,
            })
        }
        EmailTemplateId::Invoice => {
            let recipient = check_order(&order, row, recipient_copy)?;
            let invoice_id = row
                .payload_uuid("invoice_id")
                .ok_or(PrepareError::Blocked("invalid_payload"))?;
            let inv = sqlx::query(
                r#"SELECT invoice_number, order_id, legal_entity_id, issued_at, grand_total,
                          currency_code, pdf_sha256, anonymized_at
                   FROM invoices WHERE id = $1"#,
            )
            .bind(invoice_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?
            .ok_or(PrepareError::Blocked("source_missing"))?;
            let inv_order: Uuid = inv.try_get("order_id").map_err(db_err)?;
            let inv_entity: Uuid = inv.try_get("legal_entity_id").map_err(db_err)?;
            if inv_order != order_id || inv_entity != row.legal_entity_id {
                return Err(PrepareError::Blocked("scope_mismatch"));
            }
            if inv
                .try_get::<Option<OffsetDateTime>, _>("anonymized_at")
                .map_err(db_err)?
                .is_some()
            {
                return Err(PrepareError::Blocked("entitlement_revoked"));
            }
            let Some(digest) = inv
                .try_get::<Option<String>, _>("pdf_sha256")
                .map_err(db_err)?
            else {
                return Err(PrepareError::NotReady("pdf_not_ready"));
            };
            let currency: String = inv.try_get::<String, _>("currency_code").map_err(db_err)?;
            let currency = currency.trim().to_owned();
            let minor = minor_units_of(pool, &currency).await?;
            let number: String = inv.try_get("invoice_number").map_err(db_err)?;
            ctx["invoice"] = json!({
                "number": number,
                "order_number": order.order_number,
                "issued_at_display": format_datetime_display(inv.try_get("issued_at").map_err(db_err)?, &order.timezone),
                "grand_total_display": money_display(inv.try_get("grand_total").map_err(db_err)?, &currency, minor),
            });
            ctx["buyer"] = json!({
                "first_name": order.customer_first_name,
                "last_name": order.customer_last_name,
            });
            Ok(PreparedContext {
                template,
                ctx,
                recipient,
                terms: None,
                guarantee_pdf: None,
                invoice: Some((invoice_id, digest)),
                reply_to: None,
            })
        }
        EmailTemplateId::ShipmentTracking => {
            let recipient = check_order(&order, row, recipient_copy)?;
            let shipment_id = row
                .payload_uuid("shipment_id")
                .ok_or(PrepareError::Blocked("invalid_payload"))?;
            let ship = sqlx::query(
                r#"SELECT s.shipment_number, s.order_id, s.legal_entity_id, s.status, s.shipped_at,
                          s.pickup_point_snapshot, o.shipping_description
                   FROM shipments s
                   JOIN orders o ON o.id = s.order_id
                   WHERE s.id = $1"#,
            )
            .bind(shipment_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?
            .ok_or(PrepareError::Blocked("source_missing"))?;
            let ship_pickup_snapshot: Option<JsonValue> =
                ship.try_get("pickup_point_snapshot").map_err(db_err)?;
            let ship_method_desc: Option<String> =
                ship.try_get("shipping_description").map_err(db_err)?;
            let ship_pickup_ctx =
                pickup_point_mail_ctx(ship_pickup_snapshot.as_ref(), ship_method_desc.as_deref());
            let ship_order: Uuid = ship.try_get("order_id").map_err(db_err)?;
            let ship_entity: Uuid = ship.try_get("legal_entity_id").map_err(db_err)?;
            if ship_order != order_id || ship_entity != row.legal_entity_id {
                return Err(PrepareError::Blocked("scope_mismatch"));
            }
            let status: String = ship.try_get("status").map_err(db_err)?;
            let shipped_at: Option<OffsetDateTime> = ship.try_get("shipped_at").map_err(db_err)?;
            if !matches!(
                status.as_str(),
                "shipped" | "in_transit" | "delivered" | "returned"
            ) || shipped_at.is_none()
            {
                // A draft (created/canceled) shipment never notifies.
                return Err(PrepareError::Blocked("shipment_not_dispatched"));
            }
            let items: Vec<JsonValue> = sqlx::query(
                r#"SELECT oi.product_name, si.qty
                   FROM shipment_items si JOIN order_items oi ON oi.id = si.order_item_id
                   WHERE si.shipment_id = $1 ORDER BY si.id ASC"#,
            )
            .bind(shipment_id)
            .fetch_all(pool)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(|item| -> Result<JsonValue, PrepareError> {
                let qty: Decimal = item.try_get("qty").map_err(db_err)?;
                Ok(json!({
                    "name": item.try_get::<String, _>("product_name").map_err(db_err)?,
                    "qty": qty.normalize().to_string(),
                }))
            })
            .collect::<Result<_, _>>()?;
            // Only the carrier and the tracking NUMBER are shown for a manually recorded track: a
            // freely typed URL is never turned into a link (no unapproved destination in the
            // message). A track created by a carrier label carries `source_label_id`: its URL was
            // built by the carrier crate from its fixed template and may be shown as a link.
            let tracks: Vec<JsonValue> = sqlx::query(
                r#"SELECT carrier_code, tracking_number, tracking_url, source_label_id
                   FROM shipment_tracks WHERE shipment_id = $1 ORDER BY created_at ASC, id ASC"#,
            )
            .bind(shipment_id)
            .fetch_all(pool)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(|t| -> Result<JsonValue, PrepareError> {
                let carrier: String = t.try_get("carrier_code").map_err(db_err)?;
                let source_label: Option<Uuid> = t.try_get("source_label_id").map_err(db_err)?;
                let tracking_url: Option<String> = if source_label.is_some() {
                    t.try_get::<Option<String>, _>("tracking_url")
                        .map_err(db_err)?
                        .filter(|url| url.starts_with("https://"))
                } else {
                    None
                };
                Ok(json!({
                    "carrier_label": carrier_label(&carrier),
                    "tracking_number": t.try_get::<String, _>("tracking_number").map_err(db_err)?,
                    "tracking_url": tracking_url,
                }))
            })
            .collect::<Result<_, _>>()?;
            ctx["shipment"] = json!({
                "number": ship.try_get::<String, _>("shipment_number").map_err(db_err)?,
                "order_number": order.order_number,
                "shipped_at_display": shipped_at.map(|ts| format_datetime_display(ts, &order.timezone)),
                "items": items,
                "tracks": tracks,
                "pickup_point": ship_pickup_ctx,
            });
            ctx["buyer"] = json!({
                "first_name": order.customer_first_name,
                "last_name": order.customer_last_name,
            });
            Ok(PreparedContext {
                template,
                ctx,
                recipient,
                terms: None,
                guarantee_pdf: None,
                invoice: None,
                reply_to: None,
            })
        }
        // Defined in P1.3a; its live trigger is the P1.3b withdrawal service.
        EmailTemplateId::WithdrawalAcknowledgment => {
            Err(PrepareError::Blocked("template_not_live"))
        }
        // Prepared by `privacy::prepare_privacy_context` / `account::prepare_account_context`
        // (they need the capability keys).
        EmailTemplateId::PrivacyVerification
        | EmailTemplateId::PrivacyExportReady
        | EmailTemplateId::PrivacyResponse
        | EmailTemplateId::GuestTrackingLink
        | EmailTemplateId::PasswordReset
        | EmailTemplateId::EmailVerification
        | EmailTemplateId::AccountExists
        | EmailTemplateId::EmailChangeVerification
        | EmailTemplateId::EmailChangeNotice
        | EmailTemplateId::PasswordChanged
        | EmailTemplateId::ContactMessage => Err(PrepareError::Blocked("template_not_live")),
    }
}

/// Human carrier label (codes are never shown raw).
#[must_use]
pub fn carrier_label(code: &str) -> String {
    match code {
        "colissimo" => "Colissimo".to_owned(),
        "chronopost" => "Chronopost".to_owned(),
        "mondial_relay" => "Mondial Relay".to_owned(),
        "dpd" => "DPD".to_owned(),
        "gls" => "GLS".to_owned(),
        "ups" => "UPS".to_owned(),
        "dhl" => "DHL".to_owned(),
        "fedex" => "FedEx".to_owned(),
        "standard" | "flat_rate" => "Transporteur de la boutique".to_owned(),
        _ => "Transporteur".to_owned(),
    }
}

/// Build the public pick-up point block for transactional email templates (never includes shopper PII).
pub(super) fn pickup_point_mail_ctx(
    snapshot: Option<&JsonValue>,
    shipping_description: Option<&str>,
) -> Option<JsonValue> {
    let snap = crate::pickup::PickupPointSnapshot::from_json_value(snapshot?).ok()?;
    let mut parts = snap.street_lines.clone();
    let city_line = format!("{} {}", snap.postcode.trim(), snap.city.trim())
        .trim()
        .to_owned();
    if !city_line.is_empty() {
        parts.push(city_line);
    }
    if !snap.country_code.trim().is_empty() {
        parts.push(snap.country_code.trim().to_ascii_uppercase());
    }
    let method_label = shipping_description
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| carrier_label(&snap.carrier_code));
    Some(json!({
        "method_label": method_label,
        "name": snap.name,
        "address": parts.join(", "),
    }))
}

/// File name of the attached frozen terms.
#[must_use]
pub fn terms_filename(terms: &ContractDocument) -> String {
    let version: String = terms
        .version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("conditions-generales-{version}.txt")
}

/// Last-moment eligibility re-check, inside the transaction that starts the handoff.
/// Returns the blocking code when the intent is no longer entitled.
pub async fn final_eligibility_tx(
    tx: &mut Transaction<'_, Postgres>,
    row: &EmailOutboxRow,
    recipient: &str,
    invoice_digest: Option<&str>,
) -> Result<Option<&'static str>, GelyanError> {
    if EmailTemplateId::parse(&row.template_id).is_some_and(EmailTemplateId::is_privacy) {
        return super::privacy::privacy_final_eligibility_tx(tx, row, recipient).await;
    }
    if EmailTemplateId::parse(&row.template_id).is_some_and(EmailTemplateId::is_account) {
        return super::account::account_final_eligibility_tx(tx, row, recipient).await;
    }
    if row.template_id == EmailTemplateId::ContactMessage.as_str() {
        let Some(message_id) = row.payload_uuid("contact_message_id") else {
            return Ok(Some("invalid_payload"));
        };
        let source: Option<(String, String)> = sqlx::query_as(
            "SELECT le.contact_email, m.email
             FROM contact_messages m
             JOIN stores s ON s.id = m.store_id
             JOIN channels c ON c.id = s.channel_id
             JOIN legal_entities le ON le.id = c.legal_entity_id
             WHERE m.id = $1 AND m.store_id = $2 AND c.id = $3 AND c.legal_entity_id = $4",
        )
        .bind(message_id)
        .bind(row.store_id)
        .bind(row.channel_id)
        .bind(row.legal_entity_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(gdb_err)?;
        let Some((merchant_email, _sender)) = source else {
            return Ok(Some("source_missing"));
        };
        let copy = super::outbox::recipient_of_tx(tx, row.id).await?;
        return Ok(match copy {
            None => Some("recipient_erased"),
            Some(copy) if copy != merchant_email || merchant_email != recipient => {
                Some("recipient_mismatch")
            }
            Some(_) => None,
        });
    }
    if row.template_id == EmailTemplateId::WithdrawalAcknowledgment.as_str() {
        let Some((source, _)) = withdrawal_receipt(&mut **tx, row).await.map_err(gdb_err)? else {
            return Ok(Some("source_missing"));
        };
        let copy = super::outbox::recipient_of_tx(tx, row.id).await?;
        return Ok(match copy {
            None => Some("recipient_erased"),
            Some(copy) if copy != source || source != recipient => Some("recipient_mismatch"),
            Some(_) => None,
        });
    }
    let Some(order_id) = row.payload_uuid("order_id") else {
        return Ok(Some("invalid_payload"));
    };
    // The handoff advisory lock serializes revocations. Row locks here would invert
    // the lock order with the revocation triggers.
    let order = sqlx::query(
        r#"SELECT store_id, channel_id, legal_entity_id, customer_email, anonymized_at
           FROM orders WHERE id = $1"#,
    )
    .bind(order_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(gdb_err)?;
    let Some(order) = order else {
        return Ok(Some("source_missing"));
    };
    let store_id: Uuid = order.try_get("store_id").map_err(gdb_err)?;
    let channel_id: Uuid = order.try_get("channel_id").map_err(gdb_err)?;
    let legal_entity_id: Uuid = order.try_get("legal_entity_id").map_err(gdb_err)?;
    let email: String = order.try_get("customer_email").map_err(gdb_err)?;
    let anonymized: Option<OffsetDateTime> = order.try_get("anonymized_at").map_err(gdb_err)?;
    if store_id != row.store_id
        || channel_id != row.channel_id
        || legal_entity_id != row.legal_entity_id
    {
        return Ok(Some("scope_mismatch"));
    }
    if anonymized.is_some() {
        return Ok(Some("entitlement_revoked"));
    }
    let copy = super::outbox::recipient_of_tx(tx, row.id).await?;
    match copy {
        None => return Ok(Some("recipient_erased")),
        Some(copy) if !same_address(&copy, &email) || !same_address(&copy, recipient) => {
            return Ok(Some("recipient_mismatch"));
        }
        Some(_) => {}
    }
    if let (Some(invoice_id), Some(expected)) = (row.payload_uuid("invoice_id"), invoice_digest) {
        let inv: Option<(Option<String>, Option<OffsetDateTime>)> =
            sqlx::query_as("SELECT pdf_sha256, anonymized_at FROM invoices WHERE id = $1")
                .bind(invoice_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(gdb_err)?;
        match inv {
            None => return Ok(Some("source_missing")),
            Some((_, Some(_))) => return Ok(Some("entitlement_revoked")),
            Some((digest, None)) if digest.as_deref() != Some(expected) => {
                return Ok(Some("attachment_integrity"));
            }
            Some(_) => {}
        }
    }
    Ok(None)
}

/// Synthetic, COMPLETE contexts for the contracts without a live trigger (rendering and
/// capture tests; no real data).
#[must_use]
pub fn synthetic_context(template: EmailTemplateId, settings: &MailSettings) -> JsonValue {
    let mut ctx = json!({
        "shop": {
            "name": "Kopang",
            "origin": settings.links_base_url,
            "contact_email": settings.sender_email,
        },
        "seller": {
            "legal_name": "Kopang SAS",
            "contact_email": "contact@kopang.example",
            "address": "1 rue de l'Exemple, 75001, Paris, FR",
        },
        "locale": settings.locale,
    });
    match template {
        t if t.is_account() => {
            let base = ctx.clone();
            return super::account::synthetic_account_context(t, &base, &settings.links_base_url);
        }
        EmailTemplateId::ContactMessage => {
            ctx["contact"] = json!({
                "name": "Léa Martin",
                "email": "lea@example.invalid",
                "subject_label": "Un produit",
                "order_reference": "Non renseignée",
                "message": "Bonjour, une question sur un produit.",
                "created_at_display": "lundi 19 octobre 2026 à 17:26 (UTC+02:00)",
            });
        }
        EmailTemplateId::WithdrawalAcknowledgment => {
            ctx["case"] = json!({
                "reference": "RET-2026-000007",
                "confirmed_at_display": "lundi 19 octobre 2026 à 17:26 (UTC+02:00)",
            });
            ctx["declaration"] = json!({
                "given_name": "Léa",
                "family_name": "Martin",
                "submitted_order_reference": "K-1048",
                "receipt_email": "lea@example.invalid",
                "requested_items": [ { "description": "Pull bleu", "qty": "1" } ],
                "reason": "Taille trop grande",
            });
        }
        EmailTemplateId::PrivacyVerification
        | EmailTemplateId::PrivacyExportReady
        | EmailTemplateId::PrivacyResponse => {
            let base = ctx.clone();
            return super::privacy::synthetic_privacy_context(
                template,
                &base,
                &settings.links_base_url,
            );
        }
        _ => {}
    }
    ctx
}

pub(super) fn db_err(err: sqlx::Error) -> PrepareError {
    PrepareError::Internal(gdb_err(err))
}

pub(super) fn gdb_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "mail render database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_the_full_french_date_with_the_right_weekday_and_offset() {
        // 2026-10-19 15:26 UTC is MONDAY 17:26 in Europe/Paris (CEST, UTC+02:00).
        let ts = time::macros::datetime!(2026-10-19 15:26:00 UTC);
        assert_eq!(
            format_datetime_display(ts, "Europe/Paris"),
            "lundi 19 octobre 2026 à 17:26 (UTC+02:00)"
        );
        // Sunday 15 February 2026, winter time (UTC+01:00).
        let winter = time::macros::datetime!(2026-02-15 10:00:00 UTC);
        assert_eq!(
            format_datetime_display(winter, "Europe/Paris"),
            "dimanche 15 février 2026 à 11:00 (UTC+01:00)"
        );
        // DST switch night: 25 October 2026 01:30 UTC is 02:30 CET (UTC+01:00), a Sunday.
        let dst = time::macros::datetime!(2026-10-25 01:30:00 UTC);
        assert_eq!(
            format_datetime_display(dst, "Europe/Paris"),
            "dimanche 25 octobre 2026 à 02:30 (UTC+01:00)"
        );
    }

    #[test]
    fn pending_bank_transfer_is_never_labelled_paid() {
        assert_eq!(
            payment_status_label("pending", "bank_transfer"),
            "Virement bancaire en attente"
        );
        assert_eq!(payment_status_label("paid", "bank_transfer"), "Payé");
        assert_ne!(payment_status_label("pending", "bank_transfer"), "Payé");
    }
}
