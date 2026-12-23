//! Channel guard of the commercial price history (P1.4i, decision 16).
//!
//! Every transaction that changes a price input takes it first, before any row lock. The database
//! refuses the write otherwise, so a forgotten call fails loudly instead of losing history.

use gelyan_types::GelyanError;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::db_err;

/// Guard every channel and the product, category and destination topology.
pub(crate) async fn guard_all_tx(tx: &mut Transaction<'_, Postgres>) -> Result<(), GelyanError> {
    sqlx::query("SELECT cart_offer_take_guard(NULL)")
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// Guard one channel.
pub(crate) async fn guard_channel_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
) -> Result<(), GelyanError> {
    sqlx::query("SELECT cart_offer_take_guard(ARRAY[$1]::uuid[])")
        .bind(channel_id)
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// Guard the channel of a sales rule. A rule never changes channel.
pub(crate) async fn guard_rule_tx(
    tx: &mut Transaction<'_, Postgres>,
    rule_id: Uuid,
) -> Result<(), GelyanError> {
    sqlx::query(
        "SELECT cart_offer_take_guard(ARRAY(SELECT channel_id FROM sales_rules WHERE id = $1))",
    )
    .bind(rule_id)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Record that leads to an order.
#[derive(Debug, Clone, Copy)]
pub(crate) enum OrderSource {
    Order(Uuid),
    Shipment(Uuid),
    Withdrawal(Uuid),
}

/// Guard the channel of an order and every channel selling one of its products: its stock and its
/// coupon uses are price inputs of all of them.
pub(crate) async fn guard_order_tx(
    tx: &mut Transaction<'_, Postgres>,
    source: OrderSource,
) -> Result<(), GelyanError> {
    let (kind, id) = match source {
        OrderSource::Order(id) => ("order", id),
        OrderSource::Shipment(id) => ("shipment", id),
        OrderSource::Withdrawal(id) => ("withdrawal", id),
    };
    sqlx::query("SELECT cart_offer_guard_order($1, $2)")
        .bind(kind)
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// Guard for checkout, read from the cart before it is locked. Returns the guarded products:
/// the caller compares them with the locked cart and restarts when they differ.
pub(crate) async fn guard_cart_tx(
    tx: &mut Transaction<'_, Postgres>,
    token_hash: &[u8],
) -> Result<Vec<Uuid>, GelyanError> {
    let (channel_id, products): (Option<Uuid>, Vec<Uuid>) = sqlx::query_as(
        "SELECT (SELECT channel_id FROM carts WHERE guest_token_hash = $1),
                ARRAY(SELECT DISTINCT ci.product_id FROM carts c JOIN cart_items ci ON ci.cart_id = c.id
                      WHERE c.guest_token_hash = $1 ORDER BY ci.product_id)",
    )
    .bind(token_hash)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    if let Some(channel_id) = channel_id {
        sqlx::query("SELECT cart_offer_guard_products($1, ARRAY[$2]::uuid[])")
            .bind(&products)
            .bind(channel_id)
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
    }
    Ok(products)
}

/// Reader side: the price inputs of the channel stay put until the transaction ends. Taken before
/// the cart lock, like the writers take theirs.
pub(crate) async fn share_channel(
    conn: &mut PgConnection,
    channel_id: Uuid,
) -> Result<(), GelyanError> {
    sqlx::query("SELECT cart_offer_share_channel($1)")
        .bind(channel_id)
        .execute(conn)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// Same as [`share_channel`], for the channel of a cart. A cart never changes channel.
pub(crate) async fn share_cart_channel(
    conn: &mut PgConnection,
    token_hash: &[u8],
) -> Result<(), GelyanError> {
    sqlx::query(
        "SELECT cart_offer_share_channel(channel_id) FROM carts WHERE guest_token_hash = $1",
    )
    .bind(token_hash)
    .execute(conn)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Same as [`share_channel`], for the channel of a store.
pub(crate) async fn share_store_channel(
    conn: &mut PgConnection,
    store_id: Uuid,
) -> Result<(), GelyanError> {
    sqlx::query("SELECT cart_offer_share_channel(channel_id) FROM stores WHERE id = $1")
        .bind(store_id)
        .execute(conn)
        .await
        .map_err(db_err)?;
    Ok(())
}
