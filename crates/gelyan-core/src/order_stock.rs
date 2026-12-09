//! Allocate stock movements to an order's actual reservation and shipment sources.

use std::collections::BTreeMap;

use gelyan_types::GelyanError;
use rust_decimal::Decimal;
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::invoicing::db_err;

pub(crate) type StockQuantities = BTreeMap<(Uuid, String), Decimal>;

pub(crate) async fn order_stock_reservations(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
) -> Result<StockQuantities, GelyanError> {
    let rows = sqlx::query(
        "SELECT product_id, source_code, SUM(qty_delta) AS reserved
         FROM inventory_reservations
         WHERE order_id = $1 AND reason NOT IN ('credit_memo_restock', 'credit_memo_shipment_return')
         GROUP BY product_id, source_code HAVING SUM(qty_delta) > 0",
    )
    .bind(order_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;
    rows.iter()
        .map(|row| {
            Ok((
                (
                    row.try_get("product_id").map_err(db_err)?,
                    row.try_get("source_code").map_err(db_err)?,
                ),
                row.try_get("reserved").map_err(db_err)?,
            ))
        })
        .collect()
}

pub(crate) fn allocate_stock_release(
    reserved: &mut StockQuantities,
    releases: &mut StockQuantities,
    product_id: Uuid,
    mut qty: Decimal,
) -> Result<(), GelyanError> {
    for (key, available) in reserved.iter_mut() {
        if key.0 != product_id || qty.is_zero() {
            continue;
        }
        let take = qty.min(*available);
        if take > Decimal::ZERO {
            *releases.entry(key.clone()).or_default() += take;
            *available -= take;
            qty -= take;
        }
    }
    if qty.is_zero() {
        Ok(())
    } else {
        Err(GelyanError::Conflict {
            code: "insufficient_order_reservation".to_owned(),
            message: format!("not enough reserved stock on this order for product {product_id}"),
        })
    }
}

pub(crate) async fn update_order_stock(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
    source_code: &str,
    reservation_delta: Decimal,
    quantity_delta: Decimal,
) -> Result<(), GelyanError> {
    let availability_changed: Option<bool> = sqlx::query_scalar(
        "UPDATE inventory_items
         SET reserved_qty = reserved_qty + $3, quantity = quantity + $4, updated_at = now()
         WHERE product_id = $1 AND source_code = $2 AND reserved_qty + $3 >= 0
         RETURNING new.manage_stock AND NOT new.allow_backorder
            AND (old.quantity > old.reserved_qty) <> (new.quantity > new.reserved_qty)",
    )
    .bind(product_id)
    .bind(source_code)
    .bind(reservation_delta)
    .bind(quantity_delta)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;
    let Some(availability_changed) = availability_changed else {
        return Err(GelyanError::Conflict {
            code: "insufficient_order_reservation".to_owned(),
            message: format!("cannot update stock of product {product_id} at {source_code}"),
        });
    };
    crate::pricing::enqueue_stock_search_update_tx(tx, product_id, availability_changed).await
}

pub(crate) async fn log_stock_movement(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    product_id: Uuid,
    source: &str,
    qty_delta: Decimal,
    reason: &str,
    shipment_item_id: Option<Uuid>,
) -> Result<(), GelyanError> {
    sqlx::query(
        "INSERT INTO inventory_reservations (product_id, source_code, order_id, qty_delta, reason, shipment_item_id)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(product_id)
    .bind(source)
    .bind(order_id)
    .bind(qty_delta)
    .bind(reason)
    .bind(shipment_item_id)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}
