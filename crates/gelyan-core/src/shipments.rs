//! Shipments, stock deduction/restoration, tracking numbers, and automatic
//! `orders.fulfillment_status` synchronization (`docs/specs/invoicing-and-credit-memos.md §1, §4`).

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use gelyan_types::GelyanError;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use sqlx::{PgPool, Postgres, Row, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::invoicing::{allocate_annual_sequence_tx, load_channel_invoicing_settings_tx};
use gelyan_types::calendar_year_in_timezone;

/// Lifecycle status of a physical shipment (`shipments.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShipmentStatus {
    Created,
    Shipped,
    InTransit,
    Delivered,
    Returned,
    Canceled,
}

impl ShipmentStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Shipped => "shipped",
            Self::InTransit => "in_transit",
            Self::Delivered => "delivered",
            Self::Returned => "returned",
            Self::Canceled => "canceled",
        }
    }

    #[must_use]
    pub const fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (
                Self::Created,
                Self::Shipped | Self::Delivered | Self::Canceled
            ) | (
                Self::Shipped,
                Self::InTransit | Self::Delivered | Self::Returned
            ) | (Self::InTransit, Self::Delivered | Self::Returned)
                | (Self::Delivered, Self::Returned)
        )
    }
}

impl fmt::Display for ShipmentStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ShipmentStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "created" => Ok(Self::Created),
            "shipped" => Ok(Self::Shipped),
            "in_transit" => Ok(Self::InTransit),
            "delivered" => Ok(Self::Delivered),
            "returned" => Ok(Self::Returned),
            "canceled" => Ok(Self::Canceled),
            other => Err(format!("unknown shipment status '{other}'")),
        }
    }
}

/// Requested line item quantity for shipment creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipmentItemInput {
    pub order_item_id: Uuid,
    pub qty: Decimal,
}

/// Initial or added tracking number on a shipment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipmentTrackInput {
    pub carrier_code: String,
    pub tracking_number: String,
    pub tracking_url: Option<String>,
}

/// Input to create a full or partial shipment for an order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateShipmentInput {
    /// When `None`, ships all remaining shippable physical quantities on the order.
    pub items: Option<Vec<ShipmentItemInput>>,
    pub source_code: Option<String>,
    pub carrier_code: Option<String>,
    pub method_code: Option<String>,
    pub mark_as_shipped: bool,
    pub tracks: Vec<ShipmentTrackInput>,
    pub comment: Option<String>,
    pub actor_admin_id: Option<Uuid>,
    pub actor_name: Option<String>,
}

/// Input to transition a shipment's status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitionShipmentInput {
    pub status: ShipmentStatus,
    pub delivered_at: Option<OffsetDateTime>,
    pub comment: Option<String>,
    pub actor_admin_id: Option<Uuid>,
    pub actor_name: Option<String>,
}

/// Persisted shipment line item with order item context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipmentItemDetail {
    pub id: Uuid,
    pub shipment_id: Uuid,
    pub order_item_id: Uuid,
    pub sku: String,
    pub product_name: String,
    pub qty: Decimal,
}

/// Persisted shipment tracking number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipmentTrackDetail {
    pub id: Uuid,
    pub shipment_id: Uuid,
    pub carrier_code: String,
    pub tracking_number: String,
    pub tracking_url: Option<String>,
    /// Label that added this tracking row (P1.4h), `None` for a manually entered number. A
    /// label-generated row is only removed when the label is voided.
    pub source_label_id: Option<Uuid>,
    pub created_at: OffsetDateTime,
}

/// Complete shipment detail returned by Admin APIs and domain services.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipmentDetail {
    pub id: Uuid,
    pub shipment_number: String,
    pub legal_entity_id: Uuid,
    pub order_id: Uuid,
    pub source_code: String,
    pub carrier_code: String,
    pub method_code: String,
    pub pickup_point_snapshot: Option<JsonValue>,
    pub shipping_address_snapshot: JsonValue,
    pub status: ShipmentStatus,
    pub shipped_at: Option<OffsetDateTime>,
    pub delivered_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub items: Vec<ShipmentItemDetail>,
    pub tracks: Vec<ShipmentTrackDetail>,
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "shipments database error");
    GelyanError::Internal {
        message: "database operation failed".to_owned(),
    }
}

fn is_physical_product_type(product_type: &str) -> bool {
    !matches!(product_type, "virtual" | "downloadable")
}

/// Returns `true` if the order has zero remaining physical items (`qty_ordered - qty_canceled - qty_released_by_credit > 0`)
/// and transitions `orders.fulfillment_status` to `'delivered'` when so.
pub(crate) async fn auto_deliver_virtual_order_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
) -> Result<bool, GelyanError> {
    let physical_count: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM order_items
        WHERE order_id = $1
          AND product_type NOT IN ('virtual', 'downloadable')
          AND (qty_ordered - qty_canceled - qty_released_by_credit) > 0
        "#,
    )
    .bind(order_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;

    if physical_count == 0 {
        sqlx::query(
            r#"
            UPDATE orders
            SET fulfillment_status = 'delivered',
                updated_at = now()
            WHERE id = $1
              AND fulfillment_status <> 'delivered'
            "#,
        )
        .bind(order_id)
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
        return Ok(true);
    }
    Ok(false)
}

/// Recompute and persist `orders.fulfillment_status` strictly from physical `order_items`
/// and non-canceled `shipments` (`docs/specs/invoicing-and-credit-memos.md §1.3`).
pub(crate) async fn sync_order_fulfillment_status_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
) -> Result<String, GelyanError> {
    let rows = sqlx::query(
        r#"
        SELECT product_type, qty_ordered, qty_shipped, qty_canceled, qty_released_by_credit
        FROM order_items
        WHERE order_id = $1
        "#,
    )
    .bind(order_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut has_physical = false;
    let mut all_physical_shipped = true;
    let mut any_physical_shipped = false;

    for row in rows {
        let product_type: String = row.try_get("product_type").map_err(db_err)?;
        let qty_ordered: Decimal = row.try_get("qty_ordered").map_err(db_err)?;
        let qty_shipped: Decimal = row.try_get("qty_shipped").map_err(db_err)?;
        let qty_canceled: Decimal = row.try_get("qty_canceled").map_err(db_err)?;
        let released: Decimal = row.try_get("qty_released_by_credit").map_err(db_err)?;
        let active_qty = qty_ordered - qty_canceled - released;
        if is_physical_product_type(&product_type) && active_qty > Decimal::ZERO {
            has_physical = true;
            if qty_shipped > Decimal::ZERO {
                any_physical_shipped = true;
            }
            if qty_shipped < active_qty {
                all_physical_shipped = false;
            }
        }
    }

    let next_status = if !has_physical {
        "delivered".to_owned()
    } else if all_physical_shipped {
        let shipment_statuses: Vec<String> = sqlx::query_scalar(
            r#"
            SELECT status
            FROM shipments
            WHERE order_id = $1
              AND status <> 'canceled'
            "#,
        )
        .bind(order_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_err)?;

        if !shipment_statuses.is_empty() && shipment_statuses.iter().all(|s| s == "returned") {
            "returned".to_owned()
        } else if !shipment_statuses.is_empty()
            && shipment_statuses.iter().all(|s| s == "delivered")
        {
            "delivered".to_owned()
        } else {
            "shipped".to_owned()
        }
    } else if any_physical_shipped {
        "partially_shipped".to_owned()
    } else {
        "unfulfilled".to_owned()
    };

    sqlx::query(
        r#"
        UPDATE orders
        SET fulfillment_status = $2,
            updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(order_id)
    .bind(&next_status)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    Ok(next_status)
}

/// List all shipments (with items and tracks) for an order, ordered by `created_at ASC`.
pub async fn list_order_shipments(
    pool: &PgPool,
    order_id: Uuid,
) -> Result<Vec<ShipmentDetail>, GelyanError> {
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

    let shipment_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM shipments WHERE order_id = $1 ORDER BY created_at ASC, id ASC",
    )
    .bind(order_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut out = Vec::with_capacity(shipment_ids.len());
    for id in shipment_ids {
        out.push(get_shipment(pool, id).await?);
    }
    Ok(out)
}

/// Fetch a single shipment with its items and tracking numbers.
pub async fn get_shipment(pool: &PgPool, shipment_id: Uuid) -> Result<ShipmentDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let detail = get_shipment_tx(&mut tx, shipment_id).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(detail)
}

async fn get_shipment_tx(
    tx: &mut Transaction<'_, Postgres>,
    shipment_id: Uuid,
) -> Result<ShipmentDetail, GelyanError> {
    let row = sqlx::query(
        r#"
        SELECT
            id, shipment_number, legal_entity_id, order_id, source_code,
            carrier_code, method_code, pickup_point_snapshot, shipping_address_snapshot,
            status, shipped_at, delivered_at, created_at, updated_at
        FROM shipments
        WHERE id = $1
        "#,
    )
    .bind(shipment_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("shipment {shipment_id}"),
    })?;

    let status_raw: String = row.try_get("status").map_err(db_err)?;
    let status = ShipmentStatus::from_str(&status_raw)
        .map_err(|msg| GelyanError::Internal { message: msg })?;

    let item_rows = sqlx::query(
        r#"
        SELECT
            si.id, si.shipment_id, si.order_item_id, si.qty,
            oi.sku, oi.product_name
        FROM shipment_items si
        JOIN order_items oi ON oi.id = si.order_item_id
        WHERE si.shipment_id = $1
        ORDER BY oi.sku ASC, si.id ASC
        "#,
    )
    .bind(shipment_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut items = Vec::with_capacity(item_rows.len());
    for r in item_rows {
        items.push(ShipmentItemDetail {
            id: r.try_get("id").map_err(db_err)?,
            shipment_id: r.try_get("shipment_id").map_err(db_err)?,
            order_item_id: r.try_get("order_item_id").map_err(db_err)?,
            sku: r.try_get("sku").map_err(db_err)?,
            product_name: r.try_get("product_name").map_err(db_err)?,
            qty: r.try_get("qty").map_err(db_err)?,
        });
    }

    let track_rows = sqlx::query(
        r#"
        SELECT id, shipment_id, carrier_code, tracking_number, tracking_url, source_label_id,
               created_at
        FROM shipment_tracks
        WHERE shipment_id = $1
        ORDER BY created_at ASC, id ASC
        "#,
    )
    .bind(shipment_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut tracks = Vec::with_capacity(track_rows.len());
    for r in track_rows {
        tracks.push(ShipmentTrackDetail {
            id: r.try_get("id").map_err(db_err)?,
            shipment_id: r.try_get("shipment_id").map_err(db_err)?,
            carrier_code: r.try_get("carrier_code").map_err(db_err)?,
            tracking_number: r.try_get("tracking_number").map_err(db_err)?,
            tracking_url: r.try_get("tracking_url").map_err(db_err)?,
            source_label_id: r.try_get("source_label_id").map_err(db_err)?,
            created_at: r.try_get("created_at").map_err(db_err)?,
        });
    }

    Ok(ShipmentDetail {
        id: row.try_get("id").map_err(db_err)?,
        shipment_number: row.try_get("shipment_number").map_err(db_err)?,
        legal_entity_id: row.try_get("legal_entity_id").map_err(db_err)?,
        order_id: row.try_get("order_id").map_err(db_err)?,
        source_code: row.try_get("source_code").map_err(db_err)?,
        carrier_code: row.try_get("carrier_code").map_err(db_err)?,
        method_code: row.try_get("method_code").map_err(db_err)?,
        pickup_point_snapshot: row.try_get("pickup_point_snapshot").map_err(db_err)?,
        shipping_address_snapshot: row.try_get("shipping_address_snapshot").map_err(db_err)?,
        status,
        shipped_at: row.try_get("shipped_at").map_err(db_err)?,
        delivered_at: row.try_get("delivered_at").map_err(db_err)?,
        created_at: row.try_get("created_at").map_err(db_err)?,
        updated_at: row.try_get("updated_at").map_err(db_err)?,
        items,
        tracks,
    })
}

/// Create a full or partial shipment for an order, atomically deducting `inventory_items`
/// in ascending `(product_id ASC, source_code ASC)` order (`docs/specs/invoicing-and-credit-memos.md §4.1`).
pub async fn create_shipment(
    pool: &PgPool,
    order_id: Uuid,
    input: &CreateShipmentInput,
) -> Result<ShipmentDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_order_tx(&mut tx, crate::offers::OrderSource::Order(order_id)).await?;
    crate::privacy::begin_archive_work(
        &mut tx,
        order_id,
        "order",
        "open_delivery",
        input.actor_admin_id,
    )
    .await?;

    let order_row = sqlx::query(
        r#"
        SELECT
            o.id, o.order_number, o.legal_entity_id, o.channel_id, o.store_id,
            o.customer_email,
            o.order_status, o.payment_status, o.fulfillment_status,
            o.shipping_carrier_code, o.shipping_method_code,
            o.shipping_address_snapshot, o.billing_address_snapshot, o.pickup_point_snapshot,
            s.base_url AS store_base_url,
            le.timezone
        FROM orders o
        JOIN legal_entities le ON le.id = o.legal_entity_id
        JOIN stores s ON s.id = o.store_id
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

    let order_status: String = order_row.try_get("order_status").map_err(db_err)?;
    let payment_status: String = order_row.try_get("payment_status").map_err(db_err)?;
    let legal_entity_id: Uuid = order_row.try_get("legal_entity_id").map_err(db_err)?;
    let channel_id: Uuid = order_row.try_get("channel_id").map_err(db_err)?;
    let store_id: Uuid = order_row.try_get("store_id").map_err(db_err)?;
    let order_customer_email: String = order_row.try_get("customer_email").map_err(db_err)?;
    let store_base_url: String = order_row.try_get("store_base_url").map_err(db_err)?;
    let timezone: String = order_row.try_get("timezone").map_err(db_err)?;

    if !matches!(order_status.as_str(), "confirmed" | "completed")
        || !matches!(payment_status.as_str(), "paid" | "partially_refunded")
    {
        return Err(GelyanError::Conflict {
            code: "order_not_shippable".to_owned(),
            message: format!(
                "order cannot be shipped in state order_status={order_status}, payment_status={payment_status}"
            ),
        });
    }

    let order_item_rows = sqlx::query(
        r#"
        SELECT id, product_id, product_type, sku, qty_ordered, qty_shipped, qty_canceled, qty_released_by_credit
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

    struct LockedOrderItem {
        id: Uuid,
        product_id: Option<Uuid>,
        product_type: String,
        sku: String,
        remaining: Decimal,
    }

    let mut item_map: BTreeMap<Uuid, LockedOrderItem> = BTreeMap::new();
    for r in order_item_rows {
        let id: Uuid = r.try_get("id").map_err(db_err)?;
        let qty_ordered: Decimal = r.try_get("qty_ordered").map_err(db_err)?;
        let qty_shipped: Decimal = r.try_get("qty_shipped").map_err(db_err)?;
        let qty_canceled: Decimal = r.try_get("qty_canceled").map_err(db_err)?;
        item_map.insert(
            id,
            LockedOrderItem {
                id,
                product_id: r.try_get("product_id").map_err(db_err)?,
                product_type: r.try_get("product_type").map_err(db_err)?,
                sku: r.try_get("sku").map_err(db_err)?,
                remaining: qty_ordered
                    - qty_shipped
                    - qty_canceled
                    - r.try_get::<Decimal, _>("qty_released_by_credit")
                        .map_err(db_err)?,
            },
        );
    }

    // Resolve requested quantities per order_item_id.
    let mut requested: BTreeMap<Uuid, Decimal> = BTreeMap::new();
    match &input.items {
        Some(lines) => {
            if lines.is_empty() {
                let mut fields = BTreeMap::new();
                fields.insert(
                    "items".to_owned(),
                    vec!["at least one item must be specified".to_owned()],
                );
                return Err(GelyanError::Validation {
                    code: "validation_failed".to_owned(),
                    message: "shipment must include at least one item".to_owned(),
                    fields,
                });
            }
            for line in lines {
                if line.qty <= Decimal::ZERO {
                    let mut fields = BTreeMap::new();
                    fields.insert("items".to_owned(), vec!["qty must be > 0".to_owned()]);
                    return Err(GelyanError::Validation {
                        code: "validation_failed".to_owned(),
                        message: "shipment item quantity must be positive".to_owned(),
                        fields,
                    });
                }
                let entry = requested.entry(line.order_item_id).or_insert(Decimal::ZERO);
                *entry += line.qty;
            }
        }
        None => {
            for item in item_map.values() {
                if is_physical_product_type(&item.product_type) && item.remaining > Decimal::ZERO {
                    requested.insert(item.id, item.remaining);
                }
            }
            if requested.is_empty() {
                let has_any_physical = item_map
                    .values()
                    .any(|i| is_physical_product_type(&i.product_type));
                if !has_any_physical {
                    return Err(GelyanError::Validation {
                        code: "virtual_item_not_shippable".to_owned(),
                        message: "virtual orders do not require physical shipments".to_owned(),
                        fields: BTreeMap::new(),
                    });
                }
                return Err(GelyanError::Conflict {
                    code: "shipment_qty_exceeds_remaining".to_owned(),
                    message: "no remaining shippable quantities on this order".to_owned(),
                });
            }
        }
    }

    let preferred_source = input
        .source_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let reservations = crate::order_stock::order_stock_reservations(&mut tx, order_id).await?;
    // Validate all requested items and build deterministic (product_id ASC, source_code ASC) stock deductions.
    let mut stock_deductions: BTreeMap<Uuid, Decimal> = BTreeMap::new();
    for (&order_item_id, &qty) in &requested {
        let Some(oi) = item_map.get(&order_item_id) else {
            return Err(GelyanError::NotFound {
                resource: format!("order_item {order_item_id}"),
            });
        };
        if !is_physical_product_type(&oi.product_type) {
            let mut fields = BTreeMap::new();
            fields.insert(
                "items".to_owned(),
                vec![format!("virtual item {} cannot be shipped", oi.sku)],
            );
            return Err(GelyanError::Validation {
                code: "virtual_item_not_shippable".to_owned(),
                message: format!("virtual item {} is not shippable", oi.sku),
                fields,
            });
        }
        if qty > oi.remaining {
            return Err(GelyanError::Conflict {
                code: "shipment_qty_exceeds_remaining".to_owned(),
                message: format!(
                    "requested qty {qty} for item {} exceeds remaining shippable qty {}",
                    oi.sku, oi.remaining
                ),
            });
        }
        if let Some(pid) = oi.product_id {
            *stock_deductions.entry(pid).or_default() += qty;
        }
    }

    let source_covers_shipment = |source: &str| {
        stock_deductions.iter().all(|(product_id, qty)| {
            reservations
                .get(&(*product_id, source.to_owned()))
                .is_some_and(|available| available >= qty)
        })
    };
    let selected_source = if let Some(source) = preferred_source {
        source_covers_shipment(source).then_some(source)
    } else if source_covers_shipment("default") {
        Some("default")
    } else {
        reservations
            .keys()
            .map(|(_, source)| source.as_str())
            .find(|source| source_covers_shipment(source))
    };
    let source_code = selected_source
        .ok_or_else(|| GelyanError::Conflict {
            code: "insufficient_order_reservation".to_owned(),
            message: "requested shipment quantities are not reserved on a single matching source"
                .to_owned(),
        })?
        .to_owned();

    // Validate optional tracks before mutating DB.
    for track in &input.tracks {
        if track.carrier_code.trim().is_empty() || track.tracking_number.trim().is_empty() {
            let mut fields = BTreeMap::new();
            fields.insert(
                "tracks".to_owned(),
                vec!["carrier_code and tracking_number are required".to_owned()],
            );
            return Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "invalid shipment tracking entry".to_owned(),
                fields,
            });
        }
    }

    for (&product_id, &qty) in &stock_deductions {
        crate::order_stock::update_order_stock(&mut tx, product_id, &source_code, -qty, -qty)
            .await?;
        crate::order_stock::log_stock_movement(
            &mut tx,
            order_id,
            product_id,
            &source_code,
            -qty,
            "shipment_created",
            None,
        )
        .await?;
    }

    // Acquire annual shipment sequence number in legal_entities.timezone.
    let now_ts: OffsetDateTime = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
    let cal_year =
        calendar_year_in_timezone(now_ts, &timezone).map_err(|err| GelyanError::Internal {
            message: format!("failed to compute shipment calendar year: {err}"),
        })?;
    let invoicing_cfg = load_channel_invoicing_settings_tx(&mut tx, channel_id).await?;
    let shipment_number = allocate_annual_sequence_tx(
        &mut tx,
        legal_entity_id,
        "shipment",
        cal_year,
        &invoicing_cfg.shipment_prefix,
    )
    .await?;

    let order_carrier: Option<String> =
        order_row.try_get("shipping_carrier_code").map_err(db_err)?;
    let order_method: Option<String> = order_row.try_get("shipping_method_code").map_err(db_err)?;
    let carrier_code = input
        .carrier_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(order_carrier)
        .unwrap_or_else(|| "standard".to_owned());
    let method_code = input
        .method_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(order_method)
        .unwrap_or_else(|| "standard".to_owned());

    let shipping_address_snapshot: JsonValue = order_row
        .try_get::<Option<JsonValue>, _>("shipping_address_snapshot")
        .map_err(db_err)?
        .unwrap_or(
            order_row
                .try_get("billing_address_snapshot")
                .map_err(db_err)?,
        );
    // Copy the order's frozen pick-up snapshot only when the shipment stays on that same carrier
    // (manual operator re-routing onto another carrier must never hit chk_shipments_pickup_snapshot_carrier).
    let order_pickup_snapshot: Option<JsonValue> =
        order_row.try_get("pickup_point_snapshot").map_err(db_err)?;
    let pickup_point_snapshot: Option<JsonValue> = order_pickup_snapshot.filter(|snap| {
        snap.get("carrier_code").and_then(|v| v.as_str()) == Some(carrier_code.as_str())
    });

    let initial_status = if input.mark_as_shipped {
        "shipped"
    } else {
        "created"
    };
    let shipped_at = if input.mark_as_shipped {
        Some(now_ts)
    } else {
        None
    };

    let shipment_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO shipments (
            shipment_number, legal_entity_id, order_id, source_code,
            carrier_code, method_code, pickup_point_snapshot, shipping_address_snapshot,
            status, shipped_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
        RETURNING id
        "#,
    )
    .bind(&shipment_number)
    .bind(legal_entity_id)
    .bind(order_id)
    .bind(&source_code)
    .bind(&carrier_code)
    .bind(&method_code)
    .bind(&pickup_point_snapshot)
    .bind(&shipping_address_snapshot)
    .bind(initial_status)
    .bind(shipped_at)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    for (&order_item_id, &qty) in &requested {
        sqlx::query(
            r#"
            INSERT INTO shipment_items (shipment_id, order_item_id, qty)
            VALUES ($1, $2, $3)
            "#,
        )
        .bind(shipment_id)
        .bind(order_item_id)
        .bind(qty)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

        sqlx::query(
            r#"
            UPDATE order_items
            SET qty_shipped = qty_shipped + $2
            WHERE id = $1
            "#,
        )
        .bind(order_item_id)
        .bind(qty)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    for track in &input.tracks {
        sqlx::query(
            r#"
            INSERT INTO shipment_tracks (shipment_id, carrier_code, tracking_number, tracking_url)
            VALUES ($1, $2, $3, $4)
            "#,
        )
        .bind(shipment_id)
        .bind(track.carrier_code.trim())
        .bind(track.tracking_number.trim())
        .bind(
            track
                .tracking_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    let next_fulfillment = sync_order_fulfillment_status_tx(&mut tx, order_id).await?;

    let history_comment = input
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Shipment {shipment_number} created ({initial_status})"));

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

    // P1.3a: one dispatch notification per physical shipment actually sent (mark_as_shipped).
    // A draft shipment (status 'created') never notifies.
    if input.mark_as_shipped {
        crate::mail::enqueue_shipment_dispatch_tx(
            &mut tx,
            shipment_id,
            order_id,
            &crate::mail::outbox::MailEventScope {
                legal_entity_id,
                channel_id,
                store_id,
                recipient_email: order_customer_email.clone(),
                origin: store_base_url.clone(),
            },
        )
        .await?;
    }

    let detail = get_shipment_tx(&mut tx, shipment_id).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(detail)
}

/// Transition a shipment status (`created -> shipped | delivered | canceled`,
/// `shipped/in_transit -> delivered | returned`, `delivered -> returned`).
pub async fn transition_shipment(
    pool: &PgPool,
    shipment_id: Uuid,
    input: &TransitionShipmentInput,
) -> Result<ShipmentDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_order_tx(&mut tx, crate::offers::OrderSource::Shipment(shipment_id))
        .await?;
    crate::privacy::begin_archive_work(
        &mut tx,
        shipment_id,
        "shipment",
        "open_delivery",
        input.actor_admin_id,
    )
    .await?;

    let order_row = sqlx::query(
        r#"
        SELECT o.id, o.order_status, o.payment_status, o.created_at,
               o.legal_entity_id, o.channel_id, o.store_id, o.customer_email,
               s.base_url AS store_base_url
        FROM orders o
        JOIN stores s ON s.id = o.store_id
        WHERE o.id = (SELECT order_id FROM shipments WHERE id = $1)
        FOR UPDATE OF o
        "#,
    )
    .bind(shipment_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| shipment_not_found(shipment_id))?;

    let shipment_row = sqlx::query(
        r#"
        SELECT id, shipment_number, order_id, source_code, status, shipped_at, delivered_at
        FROM shipments
        WHERE id = $1
        FOR UPDATE
        "#,
    )
    .bind(shipment_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("shipment {shipment_id}"),
    })?;

    let shipment_number: String = shipment_row.try_get("shipment_number").map_err(db_err)?;
    let order_id: Uuid = shipment_row.try_get("order_id").map_err(db_err)?;
    let source_code: String = shipment_row.try_get("source_code").map_err(db_err)?;
    let current_raw: String = shipment_row.try_get("status").map_err(db_err)?;
    let current_status = ShipmentStatus::from_str(&current_raw)
        .map_err(|msg| GelyanError::Internal { message: msg })?;

    if !current_status.can_transition_to(input.status) {
        return Err(GelyanError::Conflict {
            code: "invalid_shipment_transition".to_owned(),
            message: format!(
                "shipment {shipment_number} cannot transition from {} to {}",
                current_status, input.status
            ),
        });
    }

    let mut order_status: String = order_row.try_get("order_status").map_err(db_err)?;
    let payment_status: String = order_row.try_get("payment_status").map_err(db_err)?;
    let order_created_at: OffsetDateTime = order_row.try_get("created_at").map_err(db_err)?;
    let order_legal_entity_id: Uuid = order_row.try_get("legal_entity_id").map_err(db_err)?;
    let order_channel_id: Uuid = order_row.try_get("channel_id").map_err(db_err)?;
    let order_store_id: Uuid = order_row.try_get("store_id").map_err(db_err)?;
    let order_customer_email: String = order_row.try_get("customer_email").map_err(db_err)?;
    let order_store_base_url: String = order_row.try_get("store_base_url").map_err(db_err)?;

    let now_ts: OffsetDateTime = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;

    let mut shipped_at: Option<OffsetDateTime> =
        shipment_row.try_get("shipped_at").map_err(db_err)?;
    let mut delivered_at: Option<OffsetDateTime> =
        shipment_row.try_get("delivered_at").map_err(db_err)?;
    // P1.3a: true when this transition sets `shipped_at` for the first time (the physical
    // shipment is actually dispatched: exactly one notification per shipment).
    let mut first_dispatch = false;

    match input.status {
        ShipmentStatus::Shipped => {
            if shipped_at.is_none() {
                first_dispatch = true;
            }
            shipped_at = Some(shipped_at.unwrap_or(now_ts));
        }
        ShipmentStatus::Delivered => {
            let effective_delivered = input.delivered_at.unwrap_or(now_ts);
            if effective_delivered > now_ts || effective_delivered < order_created_at {
                let mut fields = BTreeMap::new();
                fields.insert(
                    "delivered_at".to_owned(),
                    vec!["must be between order creation time and now".to_owned()],
                );
                return Err(GelyanError::Validation {
                    code: "validation_failed".to_owned(),
                    message: "invalid delivered_at timestamp".to_owned(),
                    fields,
                });
            }
            if shipped_at.is_none() {
                first_dispatch = true;
            }
            shipped_at = Some(shipped_at.unwrap_or(effective_delivered));
            delivered_at = Some(effective_delivered);
        }
        ShipmentStatus::Canceled => {
            // Restore stock in ascending (product_id ASC, source_code ASC) order and decrement qty_shipped.
            let lines = sqlx::query(
                r#"
                SELECT si.order_item_id, si.qty, oi.product_id
                FROM shipment_items si
                JOIN order_items oi ON oi.id = si.order_item_id
                WHERE si.shipment_id = $1
                ORDER BY oi.product_id ASC NULLS LAST, si.id ASC
                FOR UPDATE OF oi
                "#,
            )
            .bind(shipment_id)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_err)?;

            let mut stock_restorations: BTreeMap<(Uuid, String), Decimal> = BTreeMap::new();
            for line in &lines {
                let order_item_id: Uuid = line.try_get("order_item_id").map_err(db_err)?;
                let qty: Decimal = line.try_get("qty").map_err(db_err)?;
                let product_id: Option<Uuid> = line.try_get("product_id").map_err(db_err)?;

                sqlx::query("UPDATE order_items SET qty_shipped = qty_shipped - $2 WHERE id = $1")
                    .bind(order_item_id)
                    .bind(qty)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;

                if let Some(pid) = product_id {
                    let entry = stock_restorations
                        .entry((pid, source_code.clone()))
                        .or_insert(Decimal::ZERO);
                    *entry += qty;
                }
            }

            for ((product_id, src), qty) in stock_restorations {
                crate::order_stock::update_order_stock(&mut tx, product_id, &src, qty, qty).await?;
                crate::order_stock::log_stock_movement(
                    &mut tx,
                    order_id,
                    product_id,
                    &src,
                    qty,
                    "shipment_canceled",
                    None,
                )
                .await?;
            }
        }
        ShipmentStatus::InTransit | ShipmentStatus::Returned | ShipmentStatus::Created => {}
    }

    sqlx::query(
        r#"
        UPDATE shipments
        SET status = $2,
            shipped_at = $3,
            delivered_at = $4,
            updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(shipment_id)
    .bind(input.status.as_str())
    .bind(shipped_at)
    .bind(delivered_at)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    // P1.3a: dispatch notification in the SAME transaction as the shipped transition; the
    // unique key per shipment makes a worker replay or a repeated transition a no-op.
    if first_dispatch {
        crate::mail::enqueue_shipment_dispatch_tx(
            &mut tx,
            shipment_id,
            order_id,
            &crate::mail::outbox::MailEventScope {
                legal_entity_id: order_legal_entity_id,
                channel_id: order_channel_id,
                store_id: order_store_id,
                recipient_email: order_customer_email.clone(),
                origin: order_store_base_url.clone(),
            },
        )
        .await?;
    }

    let next_fulfillment = sync_order_fulfillment_status_tx(&mut tx, order_id).await?;

    // §1.3: when the final physical shipment of a fully-invoiced confirmed + paid order is
    // marked delivered, automatically transition order_status to 'completed'.
    let mut auto_completed = false;
    if input.status == ShipmentStatus::Delivered
        && next_fulfillment == "delivered"
        && order_status == "confirmed"
        && payment_status == "paid"
    {
        let uninvoiced: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)
            FROM order_items
            WHERE order_id = $1
              AND qty_invoiced < (qty_ordered - qty_canceled)
            "#,
        )
        .bind(order_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;

        if uninvoiced == 0 {
            sqlx::query(
                "UPDATE orders SET order_status = 'completed', updated_at = now() WHERE id = $1",
            )
            .bind(order_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
            order_status = "completed".to_owned();
            auto_completed = true;
        }
    }

    let history_comment = input
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if auto_completed {
                format!(
                    "Shipment {shipment_number} marked delivered; order automatically completed"
                )
            } else {
                format!(
                    "Shipment {shipment_number} transitioned from {current_status} to {}",
                    input.status
                )
            }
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
    .bind(&payment_status)
    .bind(&next_fulfillment)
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

    let detail = get_shipment_tx(&mut tx, shipment_id).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(detail)
}

/// Add a tracking number to an active (non-delivered, non-returned, non-canceled) shipment.
pub async fn add_shipment_track(
    pool: &PgPool,
    shipment_id: Uuid,
    input: &ShipmentTrackInput,
) -> Result<ShipmentTrackDetail, GelyanError> {
    if input.carrier_code.trim().is_empty() || input.tracking_number.trim().is_empty() {
        let mut fields = BTreeMap::new();
        fields.insert(
            "tracking_number".to_owned(),
            vec!["carrier_code and tracking_number are required".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "carrier_code and tracking_number are required".to_owned(),
            fields,
        });
    }

    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::privacy::begin_archive_work(&mut tx, shipment_id, "shipment", "open_delivery", None)
        .await?;
    let status_raw = lock_shipment_for_tracking(&mut tx, shipment_id).await?;
    if matches!(status_raw.as_str(), "delivered" | "returned" | "canceled") {
        return Err(GelyanError::Conflict {
            code: "invalid_shipment_transition".to_owned(),
            message: format!("cannot add tracking number when shipment status is {status_raw}"),
        });
    }

    let row = sqlx::query(
        r#"
        INSERT INTO shipment_tracks (shipment_id, carrier_code, tracking_number, tracking_url)
        VALUES ($1, $2, $3, $4)
        RETURNING id, shipment_id, carrier_code, tracking_number, tracking_url, source_label_id,
                  created_at
        "#,
    )
    .bind(shipment_id)
    .bind(input.carrier_code.trim())
    .bind(input.tracking_number.trim())
    .bind(
        input
            .tracking_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;

    Ok(ShipmentTrackDetail {
        id: row.try_get("id").map_err(db_err)?,
        shipment_id: row.try_get("shipment_id").map_err(db_err)?,
        carrier_code: row.try_get("carrier_code").map_err(db_err)?,
        tracking_number: row.try_get("tracking_number").map_err(db_err)?,
        tracking_url: row.try_get("tracking_url").map_err(db_err)?,
        source_label_id: row.try_get("source_label_id").map_err(db_err)?,
        created_at: row.try_get("created_at").map_err(db_err)?,
    })
}

/// Remove a manually entered tracking number while the shipment status is
/// `created`, `shipped` or `in_transit`.
///
/// A tracking row added by a shipping label (`source_label_id IS NOT NULL`) is refused with
/// `409 label_tracking_locked`: only voiding the label removes it, so the PDF, the parcel number
/// and the tracking link cannot drift apart (P14H-014).
pub async fn delete_shipment_track(
    pool: &PgPool,
    shipment_id: Uuid,
    track_id: Uuid,
) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::privacy::begin_archive_work(&mut tx, shipment_id, "shipment", "open_delivery", None)
        .await?;
    let status_raw = lock_shipment_for_tracking(&mut tx, shipment_id).await?;
    if !matches!(status_raw.as_str(), "created" | "shipped" | "in_transit") {
        return Err(GelyanError::Conflict {
            code: "invalid_shipment_transition".to_owned(),
            message: format!("cannot remove tracking number when shipment status is {status_raw}"),
        });
    }

    // Lock and inspect the row first: a label-generated tracking row must never be removed by
    // hand while its label is still active.
    let source_label_id: Option<Option<Uuid>> = sqlx::query_scalar::<_, Option<Uuid>>(
        "SELECT source_label_id FROM shipment_tracks WHERE id = $1 AND shipment_id = $2 FOR UPDATE",
    )
    .bind(track_id)
    .bind(shipment_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;
    let Some(source_label_id) = source_label_id else {
        return Err(GelyanError::NotFound {
            resource: format!("shipment_track {track_id}"),
        });
    };
    if source_label_id.is_some() {
        return Err(GelyanError::Conflict {
            code: "label_tracking_locked".to_owned(),
            message:
                "a tracking number added by a shipping label is removed only by voiding the label"
                    .to_owned(),
        });
    }

    let deleted: Option<Uuid> = sqlx::query_scalar(
        "DELETE FROM shipment_tracks
          WHERE id = $1 AND shipment_id = $2 AND source_label_id IS NULL
          RETURNING id",
    )
    .bind(track_id)
    .bind(shipment_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    if deleted.is_none() {
        return Err(GelyanError::NotFound {
            resource: format!("shipment_track {track_id}"),
        });
    }

    tx.commit().await.map_err(db_err)?;
    Ok(())
}

fn shipment_not_found(shipment_id: Uuid) -> GelyanError {
    GelyanError::NotFound {
        resource: format!("shipment {shipment_id}"),
    }
}

async fn lock_shipment_for_tracking(
    tx: &mut Transaction<'_, Postgres>,
    shipment_id: Uuid,
) -> Result<String, GelyanError> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM orders WHERE id = (SELECT order_id FROM shipments WHERE id = $1) FOR UPDATE",
    )
    .bind(shipment_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| shipment_not_found(shipment_id))?;
    sqlx::query_scalar("SELECT status FROM shipments WHERE id = $1 FOR UPDATE")
        .bind(shipment_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?
        .ok_or_else(|| shipment_not_found(shipment_id))
}
