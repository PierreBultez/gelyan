//! Customer area and the shared order view of guest tracking (spec §5–§6).
//!
//! Only orders of the session's customer that are neither restricted nor anonymised are visible;
//! anything else is `NotFound` (never `Forbidden`). Statuses travel as codes: the storefront
//! turns them into French labels through its shared status map. Money travels as `*_display`
//! strings rendered by the server.

use gelyan_types::{CurrencyCode, Money};
use rust_decimal::Decimal;
use serde::Serialize;
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use super::{AccountError, AccountsService};
use crate::accounting::facturx::{PrivatePdf, download_pdf};
use gelyan_ext::AccountingDocumentKind;
use gelyan_ext::MediaStorage;

/// Orders per page of the customer area.
pub const ORDERS_PAGE_SIZE: i64 = 20;

/// One row of « Mes commandes ».
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CustomerOrderSummary {
    pub id: Uuid,
    pub order_number: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub order_status: String,
    pub payment_status: String,
    pub fulfillment_status: String,
    pub grand_total_display: String,
}

/// One order line with its frozen variant options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CustomerOrderLine {
    pub product_name: String,
    pub sku: String,
    pub qty: String,
    pub options: Vec<LineOption>,
    pub unit_price_incl_tax_display: String,
    pub row_total_incl_tax_display: String,
    /// Announced reductions frozen with the order, in the order they applied (P1.4i).
    pub cart_reductions: Vec<crate::promotions::CartReduction>,
    /// Photo frozen with the line; `None` once the merchant deleted it.
    pub image_url: Option<String>,
}

/// A frozen variant option (`Couleur : Bleu`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LineOption {
    pub label: String,
    pub value: String,
}

/// A shipment with its carrier tracking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CustomerShipment {
    pub shipment_number: String,
    pub status: String,
    pub carrier_code: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub shipped_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub delivered_at: Option<OffsetDateTime>,
    pub tracks: Vec<CustomerTrack>,
}

/// One tracking number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CustomerTrack {
    pub carrier_code: String,
    pub tracking_number: String,
    /// Carrier page, only when the tracking row was created by a carrier label and its URL is
    /// `https`: a manually typed URL is never turned into a link.
    pub tracking_url: Option<String>,
}

/// A sealed accounting document of the order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CustomerDocument {
    pub id: Uuid,
    /// `invoice` or `credit_memo`.
    pub kind: String,
    pub number: String,
    #[serde(with = "time::serde::rfc3339")]
    pub issued_at: OffsetDateTime,
    pub grand_total_display: String,
    /// The PDF is sealed and can be downloaded.
    pub is_ready: bool,
}

/// Postal address of the order (frozen snapshot).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CustomerOrderAddress {
    pub lines: Vec<String>,
}

/// Frozen pick-up point summary displayed in the customer area and guest order tracking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CustomerPickupPoint {
    pub name: String,
    pub street_lines: Vec<String>,
    pub postcode: String,
    pub city: String,
    pub country_code: String,
}

/// Order detail shared by the customer area and guest tracking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CustomerOrderDetail {
    pub id: Uuid,
    pub order_number: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub order_status: String,
    pub payment_status: String,
    pub fulfillment_status: String,
    pub payment_provider_code: Option<String>,
    pub shipping_description: Option<String>,
    pub shipping_address: Option<CustomerOrderAddress>,
    pub pickup_point: Option<CustomerPickupPoint>,
    pub billing_address: CustomerOrderAddress,
    pub items: Vec<CustomerOrderLine>,
    pub subtotal_incl_tax_display: String,
    pub shipping_incl_tax_display: String,
    pub discount_amount_display: String,
    pub coupon_code: Option<String>,
    pub applied_rules: Vec<crate::promotions::AppliedRuleSnapshot>,
    pub tax_amount_display: String,
    pub grand_total_display: String,
    pub shipments: Vec<CustomerShipment>,
    pub documents: Vec<CustomerDocument>,
}

fn money(amount: Decimal, currency: &str, minor_units: i32, locale: &str) -> String {
    let code = CurrencyCode::parse(currency).unwrap_or(CurrencyCode::EUR);
    Money::new(amount, code)
        .display_for_locale_with_minor_units(locale, u32::try_from(minor_units).unwrap_or(2))
}

fn address_lines(snapshot: &serde_json::Value) -> CustomerOrderAddress {
    let get = |k: &str| {
        snapshot
            .get(k)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let name = [get("first_name"), get("last_name")]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    let city = [get("postcode"), get("city")]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    let lines = [
        Some(name),
        get("company"),
        get("street_line1"),
        get("street_line2"),
        Some(city),
        get("region"),
        get("country_code"),
    ]
    .into_iter()
    .flatten()
    .filter(|l| !l.is_empty())
    .collect();
    CustomerOrderAddress { lines }
}

fn options_of(snapshot: &serde_json::Value) -> Vec<LineOption> {
    snapshot
        .get("selected_options")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|o| {
                    Some(LineOption {
                        label: o.get("attribute_label")?.as_str()?.to_owned(),
                        value: o.get("option_label")?.as_str()?.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn https_only(url: Option<String>) -> Option<String> {
    url.filter(|u| u.starts_with("https://") && !u.chars().any(char::is_whitespace))
}

/// Visible order header row.
#[derive(sqlx::FromRow)]
struct Header {
    id: Uuid,
    order_number: String,
    created_at: OffsetDateTime,
    order_status: String,
    payment_status: String,
    fulfillment_status: String,
    currency: String,
    minor_units: i32,
    locale: String,
    shipping_description: Option<String>,
    shipping_address_snapshot: Option<serde_json::Value>,
    pickup_point_snapshot: Option<serde_json::Value>,
    coupon_code: Option<String>,
    applied_rules_snapshot: serde_json::Value,
    billing_address_snapshot: serde_json::Value,
    subtotal_incl_tax: Decimal,
    shipping_incl_tax: Decimal,
    discount_amount: Decimal,
    tax_amount: Decimal,
    grand_total: Decimal,
}

/// Load the shared order view (no ownership check: callers check first).
pub(crate) async fn load_order_detail(
    pool: &PgPool,
    order_id: Uuid,
) -> Result<Option<CustomerOrderDetail>, AccountError> {
    let header: Option<Header> = sqlx::query_as(
        "SELECT o.id, o.order_number, o.created_at, o.order_status, o.payment_status,
                o.fulfillment_status, o.currency_code::text AS currency,
                cur.minor_units::int AS minor_units, s.locale,
                o.shipping_description, o.shipping_address_snapshot, o.pickup_point_snapshot,
                o.coupon_code, o.applied_rules_snapshot,
                o.billing_address_snapshot,
                o.subtotal_incl_tax, o.shipping_incl_tax, o.discount_amount, o.tax_amount,
                o.grand_total
           FROM orders o
           JOIN currencies cur ON cur.code = o.currency_code
           JOIN stores s ON s.id = o.store_id
          WHERE o.id = $1 AND o.restricted_at IS NULL AND o.anonymized_at IS NULL",
    )
    .bind(order_id)
    .fetch_optional(pool)
    .await?;
    let Some(h) = header else {
        return Ok(None);
    };
    let Header {
        id,
        order_number,
        created_at,
        order_status,
        payment_status,
        fulfillment_status,
        currency,
        minor_units: minor,
        locale,
        shipping_description,
        shipping_address_snapshot: shipping_snapshot,
        pickup_point_snapshot,
        coupon_code,
        applied_rules_snapshot,
        billing_address_snapshot: billing_snapshot,
        subtotal_incl_tax: subtotal,
        shipping_incl_tax: shipping,
        discount_amount: discount,
        tax_amount: tax,
        grand_total,
    } = h;
    let m = |v: Decimal| money(v, &currency, minor, &locale);

    let provider: Option<String> = sqlx::query_scalar(
        "SELECT provider_code FROM order_payments WHERE order_id = $1
          ORDER BY attempt_number DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;

    let applied_rules: Vec<crate::promotions::AppliedRuleSnapshot> =
        serde_json::from_value(applied_rules_snapshot).unwrap_or_default();
    let items = sqlx::query!(
        r#"
        SELECT id, product_name, sku, qty_ordered, attributes_snapshot, unit_price_incl_tax,
               row_total_incl_tax,
               (SELECT m.storage_key FROM product_media m
                 WHERE m.storage_key = attributes_snapshot ->> 'image_key' LIMIT 1) AS "image_key?"
        FROM order_items
        WHERE order_id = $1 AND parent_item_id IS NULL
        ORDER BY id
        "#,
        id,
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|line| CustomerOrderLine {
        image_url: line.image_key.map(|key| format!("/media/{key}")),
        product_name: line.product_name,
        sku: line.sku,
        qty: line.qty_ordered.normalize().to_string(),
        options: options_of(&line.attributes_snapshot),
        unit_price_incl_tax_display: m(line.unit_price_incl_tax),
        row_total_incl_tax_display: m(line.row_total_incl_tax),
        cart_reductions: crate::promotions::line_reductions(
            &applied_rules,
            line.id,
            &locale,
            u32::try_from(minor).unwrap_or(2),
        ),
    })
    .collect();

    #[allow(clippy::type_complexity)]
    let shipment_rows: Vec<(
        Uuid,
        String,
        String,
        String,
        Option<OffsetDateTime>,
        Option<OffsetDateTime>,
    )> = sqlx::query_as(
        "SELECT id, shipment_number, status, carrier_code, shipped_at, delivered_at
           FROM shipments WHERE order_id = $1 ORDER BY created_at, id",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    let mut shipments = Vec::with_capacity(shipment_rows.len());
    for (sid, shipment_number, status, carrier_code, shipped_at, delivered_at) in shipment_rows {
        let tracks: Vec<(String, String, Option<String>, Option<Uuid>)> = sqlx::query_as(
            "SELECT carrier_code, tracking_number, tracking_url, source_label_id
               FROM shipment_tracks
              WHERE shipment_id = $1 ORDER BY created_at, id",
        )
        .bind(sid)
        .fetch_all(pool)
        .await?;
        shipments.push(CustomerShipment {
            shipment_number,
            status,
            carrier_code,
            shipped_at,
            delivered_at,
            tracks: tracks
                .into_iter()
                .map(
                    |(carrier_code, tracking_number, url, source_label_id)| CustomerTrack {
                        carrier_code,
                        tracking_number,
                        tracking_url: if source_label_id.is_some() {
                            https_only(url)
                        } else {
                            None
                        },
                    },
                )
                .collect(),
        });
    }

    let docs: Vec<(Uuid, String, String, OffsetDateTime, Decimal, bool)> = sqlx::query_as(
        "SELECT id, 'invoice', invoice_number, issued_at, grand_total, pdf_sha256 IS NOT NULL
           FROM invoices WHERE order_id = $1 AND anonymized_at IS NULL
         UNION ALL
         SELECT id, 'credit_memo', credit_memo_number, issued_at, grand_total,
                pdf_sha256 IS NOT NULL
           FROM credit_memos WHERE order_id = $1 AND anonymized_at IS NULL
         ORDER BY 4, 1",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    let documents = docs
        .into_iter()
        .map(
            |(id, kind, number, issued_at, total, is_ready)| CustomerDocument {
                id,
                kind,
                number,
                issued_at,
                grand_total_display: m(total),
                is_ready,
            },
        )
        .collect();

    let pickup_point = pickup_point_snapshot
        .as_ref()
        .and_then(|v| crate::pickup::PickupPointSnapshot::from_json_value(v).ok())
        .map(|snap| CustomerPickupPoint {
            name: snap.name,
            street_lines: snap.street_lines,
            postcode: snap.postcode,
            city: snap.city,
            country_code: snap.country_code,
        });

    Ok(Some(CustomerOrderDetail {
        id,
        order_number,
        created_at,
        order_status,
        payment_status,
        fulfillment_status,
        payment_provider_code: provider,
        shipping_description,
        shipping_address: shipping_snapshot.as_ref().map(address_lines),
        pickup_point,
        billing_address: address_lines(&billing_snapshot),
        items,
        subtotal_incl_tax_display: m(subtotal),
        shipping_incl_tax_display: m(shipping),
        discount_amount_display: m(discount),
        coupon_code,
        applied_rules,
        tax_amount_display: m(tax),
        grand_total_display: m(grand_total),
        shipments,
        documents,
    }))
}

/// Order that owns a sealed document, if the document is not anonymised.
async fn document_order(
    pool: &PgPool,
    kind: AccountingDocumentKind,
    document_id: Uuid,
) -> Result<Option<Uuid>, AccountError> {
    let sql = match kind {
        AccountingDocumentKind::Invoice => {
            "SELECT order_id FROM invoices WHERE id = $1 AND anonymized_at IS NULL"
        }
        AccountingDocumentKind::CreditMemo => {
            "SELECT order_id FROM credit_memos WHERE id = $1 AND anonymized_at IS NULL"
        }
    };
    Ok(sqlx::query_scalar(sql)
        .bind(document_id)
        .fetch_optional(pool)
        .await?)
}

/// Stream a sealed document of a visible order (`pdf_not_ready` while it is being sealed; the
/// SHA-256 seal is checked by `download_pdf`).
pub(crate) async fn document_of_order(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    order_id: Uuid,
    kind: AccountingDocumentKind,
    document_id: Uuid,
) -> Result<PrivatePdf, AccountError> {
    if document_order(pool, kind, document_id).await? != Some(order_id) {
        return Err(AccountError::NotFound);
    }
    let visible: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM orders WHERE id = $1 AND restricted_at IS NULL
                          AND anonymized_at IS NULL)",
    )
    .bind(order_id)
    .fetch_one(pool)
    .await?;
    if !visible {
        return Err(AccountError::NotFound);
    }
    download_pdf(pool, storage, kind, document_id)
        .await
        .map_err(|err| match err {
            gelyan_types::GelyanError::Conflict { code, .. } if code == "pdf_not_ready" => {
                AccountError::PdfNotReady
            }
            gelyan_types::GelyanError::NotFound { .. } => AccountError::NotFound,
            other => AccountError::Internal(other),
        })
}

impl AccountsService {
    /// « Mes commandes », newest first, `page` from 1.
    pub async fn list_orders(
        &self,
        customer_id: Uuid,
        page: i64,
    ) -> Result<(Vec<CustomerOrderSummary>, i64), AccountError> {
        let page = page.max(1);
        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM orders WHERE customer_id = $1
                AND restricted_at IS NULL AND anonymized_at IS NULL",
        )
        .bind(customer_id)
        .fetch_one(&self.pool)
        .await?;
        #[allow(clippy::type_complexity)]
        let rows: Vec<(
            Uuid,
            String,
            OffsetDateTime,
            String,
            String,
            String,
            Decimal,
            String,
            i32,
            String,
        )> = sqlx::query_as(
            "SELECT o.id, o.order_number, o.created_at, o.order_status, o.payment_status,
                        o.fulfillment_status, o.grand_total, o.currency_code::text,
                        cur.minor_units::int, s.locale
                   FROM orders o
                   JOIN currencies cur ON cur.code = o.currency_code
                   JOIN stores s ON s.id = o.store_id
                  WHERE o.customer_id = $1 AND o.restricted_at IS NULL AND o.anonymized_at IS NULL
                  ORDER BY o.created_at DESC, o.id DESC
                  LIMIT $2 OFFSET $3",
        )
        .bind(customer_id)
        .bind(ORDERS_PAGE_SIZE)
        .bind((page - 1).saturating_mul(ORDERS_PAGE_SIZE))
        .fetch_all(&self.pool)
        .await?;
        let orders = rows
            .into_iter()
            .map(
                |(id, order_number, created_at, os, ps, fs, total, currency, minor, locale)| {
                    CustomerOrderSummary {
                        id,
                        order_number,
                        created_at,
                        order_status: os,
                        payment_status: ps,
                        fulfillment_status: fs,
                        grand_total_display: money(total, &currency, minor, &locale),
                    }
                },
            )
            .collect();
        Ok((orders, total))
    }

    async fn owns_order(&self, customer_id: Uuid, order_id: Uuid) -> Result<bool, AccountError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM orders WHERE id = $1 AND customer_id = $2
                              AND restricted_at IS NULL AND anonymized_at IS NULL)",
        )
        .bind(order_id)
        .bind(customer_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// One order of the customer.
    pub async fn order_detail(
        &self,
        customer_id: Uuid,
        order_id: Uuid,
    ) -> Result<CustomerOrderDetail, AccountError> {
        if !self.owns_order(customer_id, order_id).await? {
            return Err(AccountError::NotFound);
        }
        load_order_detail(&self.pool, order_id)
            .await?
            .ok_or(AccountError::NotFound)
    }

    /// A sealed document of one of the customer's orders.
    pub async fn customer_document(
        &self,
        storage: &dyn MediaStorage,
        customer_id: Uuid,
        kind: AccountingDocumentKind,
        document_id: Uuid,
    ) -> Result<PrivatePdf, AccountError> {
        let order = document_order(&self.pool, kind, document_id)
            .await?
            .ok_or(AccountError::NotFound)?;
        if !self.owns_order(customer_id, order).await? {
            return Err(AccountError::NotFound);
        }
        document_of_order(&self.pool, storage, order, kind, document_id).await
    }

    /// The three latest orders (dashboard).
    pub async fn latest_orders(
        &self,
        customer_id: Uuid,
    ) -> Result<Vec<CustomerOrderSummary>, AccountError> {
        let (mut orders, _) = self.list_orders(customer_id, 1).await?;
        orders.truncate(3);
        Ok(orders)
    }
}
