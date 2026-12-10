//! Render contexts built from the database at dispatch time.
//!
//! Jobs carry identifiers only; all private content is re-read here (inside the dispatch
//! checks), money amounts are formatted by the backend into `*_display` strings rendered
//! verbatim by the templates, and dates are formatted in the legal entity's timezone and the
//! configured mail locale.

use gelyan_types::{GelyanError, Money};
use rust_decimal::Decimal;
use serde_json::{Value as JsonValue, json};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use super::outbox::{EmailOutboxRow, EmailTemplateId, Entitlement};
use super::settings::MailSettings;
use super::{CONTRACT_INFO_VERSION, WITHDRAWAL_FORM_VERSION};

/// French/English month and day names for deterministic localized date display.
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
const MONTHS_EN: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS_FR: [&str; 7] = [
    "dimanche", "lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi",
];
const DAYS_EN: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// Format `ts` in `timezone` as e.g. `19 octobre 2026 à 17:26 (UTC+02:00)` (fr-FR) or
/// `19 October 2026 at 17:26 (UTC+02:00)` (en-GB).
#[must_use]
pub fn format_datetime_display(ts: OffsetDateTime, timezone: &str, locale: &str) -> String {
    let fr = locale.starts_with("fr");
    let months = if fr { &MONTHS_FR } else { &MONTHS_EN };
    let days = if fr { &DAYS_FR } else { &DAYS_EN };
    let tz = jiff::tz::TimeZone::get(timezone).unwrap_or(jiff::tz::TimeZone::UTC);
    let timestamp = jiff::Timestamp::new(ts.unix_timestamp(), ts.nanosecond() as i32)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let zoned = jiff::ZonedDateTime::new(timestamp, tz);
    let offset = zoned.offset();
    let sign = if offset.seconds() >= 0 { '+' } else { '-' };
    let abs = offset.seconds().unsigned_abs();
    let offset_str = format!("UTC{}{:02}:{:02}", sign, abs / 3600, (abs % 3600) / 60);
    let day_name = days[(zoned.date().weekday().to_monday_zero_offset() as usize) % 7];
    let at = if fr { "à" } else { "at" };
    format!(
        "{} {} {} {} {} {:02}:{:02} ({})",
        day_name,
        zoned.day(),
        months[(zoned.month() as usize).saturating_sub(1)],
        zoned.year(),
        at,
        zoned.hour(),
        zoned.minute(),
        offset_str
    )
}

/// Localized payment-status label for the order confirmation (a pending bank transfer is
/// NEVER presented as paid).
#[must_use]
pub fn payment_status_label(
    payment_status: &str,
    provider_code: &str,
    locale: &str,
) -> &'static str {
    let fr = locale.starts_with("fr");
    match (payment_status, provider_code) {
        ("pending", "bank_transfer") => {
            if fr {
                "Virement bancaire en attente"
            } else {
                "Bank transfer pending"
            }
        }
        ("pending", _) => {
            if fr {
                "Paiement en attente"
            } else {
                "Payment pending"
            }
        }
        ("unpaid", _) => {
            if fr {
                "Non payé"
            } else {
                "Unpaid"
            }
        }
        ("authorized", _) => {
            if fr {
                "Paiement autorisé"
            } else {
                "Payment authorized"
            }
        }
        ("paid", _) => {
            if fr {
                "Payé"
            } else {
                "Paid"
            }
        }
        ("partially_refunded", _) => {
            if fr {
                "Remboursé en partie"
            } else {
                "Partially refunded"
            }
        }
        ("refunded", _) => {
            if fr {
                "Remboursé"
            } else {
                "Refunded"
            }
        }
        ("failed", _) => {
            if fr {
                "Échec du paiement"
            } else {
                "Payment failed"
            }
        }
        _ => {
            if fr {
                "État du paiement indisponible"
            } else {
                "Payment state unavailable"
            }
        }
    }
}

fn money_display(amount: Decimal, currency: &str, minor_units: u32, locale: &str) -> String {
    let code =
        gelyan_types::CurrencyCode::parse(currency).unwrap_or(gelyan_types::CurrencyCode::EUR);
    Money::new(amount, code).display_for_locale_with_minor_units(locale, minor_units)
}

/// Common context: shop identity + trusted origin + locale.
pub async fn common_ctx(
    pool: &PgPool,
    settings: &MailSettings,
    row: &EmailOutboxRow,
) -> Result<JsonValue, GelyanError> {
    let store = sqlx::query!(
        "SELECT name, base_url, locale FROM stores WHERE id = $1",
        row.store_id
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let (store_name, store_locale) = store
        .map(|s| (s.name, s.locale))
        .unwrap_or_else(|| ("Boutique".to_owned(), "fr-FR".to_owned()));
    let _ = store_locale;
    Ok(json!({
        "shop": {
            "name": store_name,
            "origin": settings.links_base_url,
            "sender_email": settings.sender_email,
        },
        "locale": settings.locale,
    }))
}

struct OrderMailRow {
    order_number: String,
    customer_email: String,
    customer_first_name: String,
    customer_last_name: String,
    payment_status: String,
    currency_code: String,
    subtotal_incl_tax: Decimal,
    shipping_incl_tax: Decimal,
    tax_amount: Decimal,
    discount_amount: Decimal,
    grand_total: Decimal,
    total_paid: Decimal,
    contract_snapshot: JsonValue,
    terms_version: String,
    terms_accepted_at: OffsetDateTime,
    created_at: OffsetDateTime,
    anonymized_at: Option<OffsetDateTime>,
    timezone: String,
}

async fn load_order_mail_row(
    pool: &PgPool,
    order_id: Uuid,
) -> Result<Option<OrderMailRow>, GelyanError> {
    sqlx::query_as!(
        OrderMailRow,
        r#"
        SELECT o.order_number, o.customer_email, o.customer_first_name, o.customer_last_name,
               o.payment_status, o.currency_code, o.subtotal_incl_tax, o.shipping_incl_tax,
               o.tax_amount, o.discount_amount, o.grand_total, o.total_paid,
               o.contract_snapshot, o.terms_version, o.terms_accepted_at, o.created_at,
               o.anonymized_at, le.timezone
        FROM orders o
        JOIN legal_entities le ON le.id = o.legal_entity_id
        WHERE o.id = $1
        "#,
        order_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)
}

async fn minor_units_of(pool: &PgPool, currency_code: &str) -> Result<u32, GelyanError> {
    let units: Option<i16> =
        sqlx::query_scalar("SELECT minor_units FROM currencies WHERE code = $1")
            .bind(currency_code.trim())
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
    Ok(u32::try_from(units.unwrap_or(2)).unwrap_or(2))
}

/// Build the full render context for a template, re-checking entitlement at dispatch time.
///
/// Returns `Err(Entitlement::Blocked)`-style error when the underlying record became
/// ineligible (anonymized/archived), `Pending` when rendering is temporarily impossible
/// (e.g. the invoice PDF is not sealed yet).
pub async fn build_context(
    pool: &PgPool,
    settings: &MailSettings,
    row: &EmailOutboxRow,
) -> Result<JsonValue, GelyanError> {
    let template =
        EmailTemplateId::parse(&row.template_id).ok_or_else(|| GelyanError::Internal {
            message: format!("unknown template '{}'", row.template_id),
        })?;

    let mut ctx = common_ctx(pool, settings, row).await?;

    match template {
        EmailTemplateId::OrderConfirmation => {
            let order_id: Uuid = row
                .payload
                .get("order_id")
                .and_then(|v| v.as_str())
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| GelyanError::Validation {
                    code: "invalid_email_payload".to_owned(),
                    message: "order_confirmation intent is missing order_id".to_owned(),
                    fields: Default::default(),
                })?;
            let order = load_order_mail_row(pool, order_id).await?.ok_or_else(|| {
                GelyanError::NotFound {
                    resource: format!("order {order_id}"),
                }
            })?;
            if order.anonymized_at.is_some() {
                return Err(entitlement_blocked());
            }
            let provider_code: String = sqlx::query_scalar(
                r#"SELECT provider_code FROM order_payments
                   WHERE order_id = $1 ORDER BY attempt_number DESC, id DESC LIMIT 1"#,
            )
            .bind(order_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?
            .unwrap_or_default();
            let locale = &settings.locale;
            let minor = minor_units_of(pool, &order.currency_code).await?;
            let currency = order.currency_code.trim().to_owned();

            let items: Vec<JsonValue> = sqlx::query!(
                r#"SELECT sku, product_name, qty_ordered, unit_price_incl_tax, row_total_incl_tax
                   FROM order_items WHERE order_id = $1 ORDER BY id ASC"#,
                order_id,
            )
            .fetch_all(pool)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(|item| {
                json!({
                    "sku": item.sku,
                    "name": item.product_name,
                    "qty": item.qty_ordered.normalize().to_string(),
                    "unit_price_display": money_display(item.unit_price_incl_tax, &currency, minor, locale),
                    "row_total_display": money_display(item.row_total_incl_tax, &currency, minor, locale),
                })
            })
            .collect();

            let snapshot = &order.contract_snapshot;
            let withdrawal_form_version = snapshot
                .get("withdrawal_form_version")
                .and_then(|v| v.as_str())
                .unwrap_or(WITHDRAWAL_FORM_VERSION)
                .to_owned();

            ctx["order"] = json!({
                "number": order.order_number,
                "created_at_display": format_datetime_display(order.created_at, &order.timezone, locale),
                "payment_status_code": order.payment_status,
                "payment_status_label": payment_status_label(&order.payment_status, &provider_code, locale),
                "provider_code": provider_code,
                "items": items,
                "subtotal_display": money_display(order.subtotal_incl_tax, &currency, minor, locale),
                "shipping_display": money_display(order.shipping_incl_tax, &currency, minor, locale),
                "tax_display": money_display(order.tax_amount, &currency, minor, locale),
                "discount_display": money_display(order.discount_amount, &currency, minor, locale),
                "grand_total_display": money_display(order.grand_total, &currency, minor, locale),
                "total_paid_display": money_display(order.total_paid, &currency, minor, locale),
                "amount_due_display": money_display(
                    order.grand_total - order.total_paid,
                    &currency, minor, locale,
                ),
            });
            ctx["buyer"] = json!({
                "first_name": order.customer_first_name,
                "last_name": order.customer_last_name,
                "email": order.customer_email,
            });
            ctx["contract"] = json!({
                "terms_version": order.terms_version,
                "terms_accepted_at_display": format_datetime_display(
                    order.terms_accepted_at, &order.timezone, locale),
                "withdrawal_form_version": withdrawal_form_version,
                "contract_info_version": CONTRACT_INFO_VERSION,
            });
            ctx["withdrawal"] = json!({
                "url": format!("{}/retractation", settings.links_base_url),
                "days": 14,
                "form_version": withdrawal_form_version,
            });
            Ok(ctx)
        }
        EmailTemplateId::Invoice => {
            let invoice_id: Uuid = row
                .payload
                .get("invoice_id")
                .and_then(|v| v.as_str())
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| GelyanError::Validation {
                    code: "invalid_email_payload".to_owned(),
                    message: "invoice intent is missing invoice_id".to_owned(),
                    fields: Default::default(),
                })?;
            let inv = sqlx::query!(
                r#"SELECT i.invoice_number, i.order_id, i.issued_at, i.grand_total, i.currency_code,
                          i.pdf_sha256, i.anonymized_at, o.customer_first_name, o.customer_last_name,
                          o.customer_email, o.order_number, o.anonymized_at AS order_anonymized_at,
                          le.timezone
                   FROM invoices i
                   JOIN orders o ON o.id = i.order_id
                   JOIN legal_entities le ON le.id = i.legal_entity_id
                   WHERE i.id = $1"#,
                invoice_id,
            )
            .fetch_optional(pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| GelyanError::NotFound {
                resource: format!("invoice {invoice_id}"),
            })?;
            if inv.anonymized_at.is_some() || inv.order_anonymized_at.is_some() {
                return Err(entitlement_blocked());
            }
            if inv.pdf_sha256.is_none() {
                // Rendering pending: retry later (transient).
                return Err(GelyanError::Conflict {
                    code: "pdf_not_ready".to_owned(),
                    message: "sealed Factur-X PDF is not ready yet".to_owned(),
                });
            }
            let locale = &settings.locale;
            let minor = minor_units_of(pool, inv.currency_code.trim()).await?;
            let currency = inv.currency_code.trim().to_owned();
            ctx["invoice"] = json!({
                "number": inv.invoice_number,
                "order_number": inv.order_number,
                "issued_at_display": format_datetime_display(inv.issued_at, &inv.timezone, locale),
                "grand_total_display": money_display(inv.grand_total, &currency, minor, locale),
                "pdf_filename": format!("{}.pdf", inv.invoice_number),
            });
            ctx["buyer"] = json!({
                "first_name": inv.customer_first_name,
                "last_name": inv.customer_last_name,
                "email": inv.customer_email,
            });
            Ok(ctx)
        }
        EmailTemplateId::ShipmentTracking => {
            let shipment_id: Uuid = row
                .payload
                .get("shipment_id")
                .and_then(|v| v.as_str())
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| GelyanError::Validation {
                    code: "invalid_email_payload".to_owned(),
                    message: "shipment_tracking intent is missing shipment_id".to_owned(),
                    fields: Default::default(),
                })?;
            let ship = sqlx::query!(
                r#"SELECT s.shipment_number, s.order_id, s.status, s.shipped_at, s.carrier_code,
                          s.method_code, o.order_number, o.customer_first_name, o.customer_last_name,
                          o.customer_email, o.anonymized_at AS order_anonymized_at, le.timezone
                   FROM shipments s
                   JOIN orders o ON o.id = s.order_id
                   JOIN legal_entities le ON le.id = s.legal_entity_id
                   WHERE s.id = $1"#,
                shipment_id,
            )
            .fetch_optional(pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| GelyanError::NotFound {
                resource: format!("shipment {shipment_id}"),
            })?;
            if ship.order_anonymized_at.is_some() {
                return Err(entitlement_blocked());
            }
            if ship.status != "shipped"
                && ship.status != "in_transit"
                && ship.status != "delivered"
                && ship.status != "returned"
            {
                // A draft (created/canceled) shipment must never notify.
                return Err(entitlement_blocked());
            }
            let locale = &settings.locale;
            let items: Vec<JsonValue> = sqlx::query!(
                r#"SELECT oi.product_name, oi.sku, si.qty
                   FROM shipment_items si JOIN order_items oi ON oi.id = si.order_item_id
                   WHERE si.shipment_id = $1 ORDER BY si.id ASC"#,
                shipment_id,
            )
            .fetch_all(pool)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(|item| {
                json!({
                    "name": item.product_name,
                    "sku": item.sku,
                    "qty": item.qty.normalize().to_string(),
                })
            })
            .collect();
            let tracks: Vec<JsonValue> = sqlx::query!(
                r#"SELECT carrier_code, tracking_number, tracking_url
                   FROM shipment_tracks WHERE shipment_id = $1 ORDER BY created_at ASC, id ASC"#,
                shipment_id,
            )
            .fetch_all(pool)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(|t| {
                json!({
                    "carrier_code": t.carrier_code,
                    "tracking_number": t.tracking_number,
                    "tracking_url": t.tracking_url,
                })
            })
            .collect();
            ctx["shipment"] = json!({
                "number": ship.shipment_number,
                "order_number": ship.order_number,
                "shipped_at_display": ship.shipped_at.map(|ts| format_datetime_display(ts, &ship.timezone, locale)),
                "carrier_code": ship.carrier_code,
                "method_code": ship.method_code,
                "items": items,
                "tracks": tracks,
            });
            ctx["buyer"] = json!({
                "first_name": ship.customer_first_name,
                "last_name": ship.customer_last_name,
                "email": ship.customer_email,
            });
            Ok(ctx)
        }
        // Contracts defined and tested in P1.3a, live triggers land with P1.3b / P1.4.
        EmailTemplateId::GuestTrackingLink
        | EmailTemplateId::PasswordReset
        | EmailTemplateId::WithdrawalAcknowledgment => Err(GelyanError::Conflict {
            code: "template_not_live".to_owned(),
            message: format!(
                "template '{}' has no live dispatch trigger yet (P1.3b/P1.4)",
                template.as_str()
            ),
        }),
    }
}

/// Synthetic contexts for the contracts without a live trigger (rendering + capture tests).
#[must_use]
pub fn synthetic_context(template: EmailTemplateId, settings: &MailSettings) -> JsonValue {
    let mut ctx = json!({
        "shop": {
            "name": "Kopang",
            "origin": settings.links_base_url,
            "sender_email": settings.sender_email,
        },
        "locale": settings.locale,
    });
    match template {
        EmailTemplateId::GuestTrackingLink => {
            ctx["order"] = json!({ "number": "ORD-2026-000042" });
            ctx["link"] = json!({
                "url": format!("{}/suivi-invite?token=synthetic", settings.links_base_url),
                "expires_at_display": "20 octobre 2026 à 18:00 (UTC+02:00)",
            });
        }
        EmailTemplateId::PasswordReset => {
            ctx["account"] = json!({ "display_name": "Léa Martin" });
            ctx["link"] = json!({
                "url": format!("{}/compte/reinitialiser?token=synthetic", settings.links_base_url),
                "expires_at_display": "19 octobre 2026 à 18:26 (UTC+02:00)",
            });
        }
        EmailTemplateId::WithdrawalAcknowledgment => {
            ctx["case"] = json!({
                "reference": "RET-2026-000007",
                "confirmed_at_display": "19 octobre 2026 à 17:26 (UTC+02:00)",
            });
            ctx["declaration"] = json!({
                "given_name": "Léa",
                "family_name": "Martin",
                "submitted_order_reference": "K-1048",
                "requested_items": [ { "description": "Pull bleu", "qty": "1" } ],
                "reason": null,
            });
        }
        _ => {}
    }
    ctx
}

fn entitlement_blocked() -> GelyanError {
    GelyanError::ForbiddenCode {
        code: "email_entitlement_revoked".to_owned(),
        message:
            "the underlying record is no longer eligible for email delivery (anonymized/archived)"
                .to_owned(),
    }
}

/// Map the entitlement re-check result to a dispatch decision.
#[must_use]
pub fn entitlement_of(result: &Result<JsonValue, GelyanError>) -> Entitlement {
    match result {
        Ok(_) => Entitlement::Allowed,
        Err(GelyanError::ForbiddenCode { code, .. }) if code == "email_entitlement_revoked" => {
            Entitlement::Blocked
        }
        Err(GelyanError::Conflict { code, .. }) if code == "pdf_not_ready" => Entitlement::Pending,
        Err(_) => Entitlement::Blocked,
    }
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "mail render database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_french_and_english_dates_with_offset() {
        // 2026-10-19 15:26 UTC = 17:26 in Europe/Paris (CEST, UTC+02:00)
        let ts = time::macros::datetime!(2026-10-19 15:26:00 UTC);
        let fr = format_datetime_display(ts, "Europe/Paris", "fr-FR");
        let en = format_datetime_display(ts, "Europe/Paris", "en-GB");
        assert!(fr.contains("octobre 2026"), "{fr}");
        assert!(fr.contains("17:26"), "{fr}");
        assert!(fr.contains("UTC+02:00"), "{fr}");
        assert!(en.contains("October 2026"), "{en}");
        assert!(en.contains("17:26"), "{en}");
        // February in Paris is UTC+01:00
        let winter = time::macros::datetime!(2026-02-15 10:00:00 UTC);
        let fr_winter = format_datetime_display(winter, "Europe/Paris", "fr-FR");
        assert!(fr_winter.contains("UTC+01:00"), "{fr_winter}");
    }

    #[test]
    fn pending_bank_transfer_is_never_labelled_paid() {
        assert_eq!(
            payment_status_label("pending", "bank_transfer", "fr-FR"),
            "Virement bancaire en attente"
        );
        assert_eq!(
            payment_status_label("paid", "bank_transfer", "fr-FR"),
            "Payé"
        );
        assert_eq!(
            payment_status_label("pending", "bank_transfer", "en-GB"),
            "Bank transfer pending"
        );
        assert_ne!(
            payment_status_label("pending", "bank_transfer", "fr-FR"),
            "Payé"
        );
    }
}
