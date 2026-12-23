//! Carts after sign-in (spec §4).
//!
//! At sign-in the browser's active guest cart (same store) and the account's active cart become
//! one cart, in one transaction:
//! - identical lines (same product, same `custom_options_hash`) add their quantities, capped at
//!   [`MAX_CART_ITEM_QTY`];
//! - the guest cart becomes `abandoned`, loses its personal data and its browser token;
//! - the result is fully recalculated and every change is reported as a typed
//!   [`CartAdjustment`].
//!
//! The browser token of the resulting cart is always rotated, so a token known before sign-in
//! (shared device, logs of a proxy that should not have kept it) never reaches the account's
//! cart. At logout the browser's guest cart, if any, is first merged into the account's cart, then
//! the token is cleared (see `sessions::logout`). A cart never reserves stock: the
//! availability read here takes no lock; only `PlaceOrder` reserves, in ascending `product_id`
//! order.

use std::collections::HashMap;
use std::sync::Arc;

use gelyan_ext::CartHook;
use gelyan_types::GelyanError;
use rust_decimal::Decimal;
use serde::Serialize;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::cart::{
    CartView, MAX_CART_ITEM_QTY, ShippingResolution, generate_opaque_token, hash_opaque_token,
    recalculate_cart_tx,
};

/// One change made to the cart by the sign-in merge (announced in a polite live region).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CartAdjustment {
    pub kind: CartAdjustmentKind,
    pub product_id: Option<Uuid>,
    /// Product name (store translation, else SKU), for the announcement.
    pub product_name: Option<String>,
    /// Quantities as decimal strings (`quantity_reduced`).
    pub previous_qty: Option<String>,
    pub new_qty: Option<String>,
}

/// Typed adjustment kinds (spec §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CartAdjustmentKind {
    /// The quantity was capped (line limit or available stock).
    QuantityReduced,
    /// The product can no longer be sold, or is out of stock.
    ItemRemovedUnavailable,
    /// The unit price differs from the one the line showed before sign-in.
    PriceChanged,
    /// The coupon no longer applies. Coupons arrive with P1.4e, which plugs its eligibility
    /// check into this merge; until then no cart can hold one.
    CouponRemoved,
    /// The delivery method must be chosen again.
    ShippingMethodReset,
}

/// Result of a sign-in merge.
#[derive(Debug, Clone)]
pub struct MergeOutcome {
    /// New browser token of the account's cart, if the account now has one in this store.
    pub cart_token: Option<String>,
    /// The recalculated cart. `None` when there is no cart, or when the lines were merged and
    /// kept with the account but the recalculation failed (the next read or sign-in
    /// recalculates it).
    pub cart: Option<CartView>,
    pub adjustments: Vec<CartAdjustment>,
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "cart merge database error");
    GelyanError::Internal {
        message: "cart merge database error".to_owned(),
    }
}

fn adj(kind: CartAdjustmentKind, product_id: Uuid, name: &str) -> CartAdjustment {
    CartAdjustment {
        kind,
        product_id: Some(product_id),
        product_name: Some(name.to_owned()),
        previous_qty: None,
        new_qty: None,
    }
}

struct Line {
    id: Uuid,
    product_id: Uuid,
    qty: Decimal,
    unit_price: Decimal,
    name: String,
    sellable: bool,
    /// `None` when the stock is not limited (not managed, backorders, no inventory row).
    available: Option<Decimal>,
}

async fn lines_tx(
    tx: &mut Transaction<'_, Postgres>,
    cart_id: Uuid,
) -> Result<Vec<Line>, GelyanError> {
    // Availability is read without locking (no reservation happens here).
    #[allow(clippy::type_complexity)]
    let rows: Vec<(Uuid, Uuid, Decimal, Decimal, String, bool, Option<Decimal>)> = sqlx::query_as(
        "SELECT ci.id, ci.product_id, ci.qty, ci.unit_price_incl_tax,
                COALESCE(pt.name, par_pt.name, p.sku),
                storefront_product_is_available(p.id, c.channel_id, c.store_id),
                (SELECT CASE WHEN COUNT(*) = 0 OR bool_or(NOT ii.manage_stock OR ii.allow_backorder)
                             THEN NULL
                             ELSE SUM(ii.quantity - ii.reserved_qty) END
                   FROM inventory_items ii WHERE ii.product_id = p.id)
           FROM cart_items ci
           JOIN carts c ON c.id = ci.cart_id
           JOIN products p ON p.id = ci.product_id
           LEFT JOIN product_translations pt ON pt.product_id = p.id AND pt.store_id = c.store_id
           LEFT JOIN product_translations par_pt ON par_pt.product_id = p.parent_id
                AND par_pt.store_id = c.store_id
          WHERE ci.cart_id = $1
          ORDER BY ci.created_at, ci.id",
    )
    .bind(cart_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(rows
        .into_iter()
        .map(
            |(id, product_id, qty, unit_price, name, sellable, available)| Line {
                id,
                product_id,
                qty,
                unit_price,
                name,
                sellable,
                available,
            },
        )
        .collect())
}

/// Locked active cart of the account in this store. An `active` cart past its `expires_at`
/// (kept until housekeeping) is abandoned first: it still holds the one-active-cart index, so
/// attaching the guest cart would otherwise fail.
async fn customer_cart_tx(
    tx: &mut Transaction<'_, Postgres>,
    customer_id: Uuid,
    store_id: Uuid,
) -> Result<Option<(Uuid, bool)>, GelyanError> {
    sqlx::query(
        "UPDATE carts SET status = 'abandoned', guest_token_hash = NULL,
                customer_email = NULL, billing_address = NULL, shipping_address = NULL,
                pickup_point_snapshot = NULL, extension_data = '{}'::jsonb, updated_at = now()
          WHERE customer_id = $1 AND store_id = $2 AND status = 'active' AND expires_at <= now()",
    )
    .bind(customer_id)
    .bind(store_id)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    sqlx::query_as(
        "SELECT id, shipping_method_code IS NOT NULL FROM carts
          WHERE customer_id = $1 AND store_id = $2 AND status = 'active' AND expires_at > now()
          FOR UPDATE",
    )
    .bind(customer_id)
    .bind(store_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)
}

/// Merge the browser's guest cart into the account's cart (spec §4). Call after the session
/// is open. `guest_token` is the browser's `X-Cart-Token`, if any.
pub async fn merge_at_sign_in(
    pool: &PgPool,
    customer_id: Uuid,
    store_id: Uuid,
    guest_token: Option<&str>,
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<MergeOutcome, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::share_store_channel(&mut tx, store_id).await?;
    // Serialise merges of one account in one store (concurrent sign-ins).
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 42))")
        .bind(format!("cart-merge:{customer_id}:{store_id}"))
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

    let guest: Option<(Uuid, bool)> = match guest_token.map(str::trim).filter(|t| !t.is_empty()) {
        Some(token) if token.len() <= 128 => sqlx::query_as(
            "SELECT id, shipping_method_code IS NOT NULL FROM carts
              WHERE guest_token_hash = $1 AND store_id = $2 AND status = 'active'
                AND customer_id IS NULL AND expires_at > now()
              FOR UPDATE",
        )
        .bind(hash_opaque_token(token))
        .bind(store_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?,
        _ => None,
    };
    let own = customer_cart_tx(&mut tx, customer_id, store_id).await?;

    let mut adjustments = Vec::new();
    // Every unit price a line showed before sign-in: a line common to both carts showed one in
    // each, and a change from either is announced (once).
    let mut prices_before: HashMap<Uuid, Vec<Decimal>> = HashMap::new();
    let mut reset_shipping = false;
    // Whether the resulting cart had a delivery method before the merge.
    let had_shipping: bool;

    let target = match (own, guest) {
        (None, None) => {
            tx.commit().await.map_err(db_err)?;
            return Ok(MergeOutcome {
                cart_token: None,
                cart: None,
                adjustments,
            });
        }
        (Some((own_id, own_ship)), None) => {
            for l in lines_tx(&mut tx, own_id).await? {
                prices_before.entry(l.id).or_default().push(l.unit_price);
            }
            had_shipping = own_ship;
            own_id
        }
        (None, Some((guest_id, guest_ship))) => {
            for l in lines_tx(&mut tx, guest_id).await? {
                prices_before.entry(l.id).or_default().push(l.unit_price);
            }
            had_shipping = guest_ship;
            sqlx::query("UPDATE carts SET customer_id = $2, updated_at = now() WHERE id = $1")
                .bind(guest_id)
                .bind(customer_id)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
            guest_id
        }
        (Some((own_id, own_ship)), Some((guest_id, guest_ship))) => {
            let own_lines = lines_tx(&mut tx, own_id).await?;
            for l in &own_lines {
                prices_before.entry(l.id).or_default().push(l.unit_price);
            }
            let guest_lines: Vec<(Uuid, Uuid, Decimal, Decimal, Vec<u8>)> = sqlx::query_as(
                "SELECT id, product_id, qty, unit_price_incl_tax, custom_options_hash
                   FROM cart_items WHERE cart_id = $1 ORDER BY created_at, id",
            )
            .bind(guest_id)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_err)?;
            let cap = Decimal::from(MAX_CART_ITEM_QTY);
            for (item_id, _product_id, qty, unit_price, hash) in guest_lines {
                let same: Option<(Uuid, Decimal)> = sqlx::query_as(
                    "SELECT ci.id, ci.qty FROM cart_items ci
                      WHERE ci.cart_id = $1 AND ci.custom_options_hash = $2
                        AND ci.product_id = (SELECT product_id FROM cart_items WHERE id = $3)
                      FOR UPDATE",
                )
                .bind(own_id)
                .bind(&hash)
                .bind(item_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_err)?;
                match same {
                    Some((own_item, own_qty)) => {
                        let total = own_qty + qty;
                        let merged = total.min(cap);
                        sqlx::query(
                            "UPDATE cart_items SET qty = $2, updated_at = now() WHERE id = $1",
                        )
                        .bind(own_item)
                        .bind(merged)
                        .execute(&mut *tx)
                        .await
                        .map_err(db_err)?;
                        // The guest line goes, but the price the shopper saw on it counts.
                        prices_before.entry(own_item).or_default().push(unit_price);
                        if merged < total
                            && let Some(line) = own_lines.iter().find(|l| l.id == own_item)
                        {
                            let mut a = adj(
                                CartAdjustmentKind::QuantityReduced,
                                line.product_id,
                                &line.name,
                            );
                            a.previous_qty = Some(total.normalize().to_string());
                            a.new_qty = Some(merged.normalize().to_string());
                            adjustments.push(a);
                        }
                    }
                    None => {
                        sqlx::query(
                            "UPDATE cart_items SET cart_id = $2, updated_at = now() WHERE id = $1",
                        )
                        .bind(item_id)
                        .bind(own_id)
                        .execute(&mut *tx)
                        .await
                        .map_err(db_err)?;
                        prices_before.entry(item_id).or_default().push(unit_price);
                    }
                }
            }
            // Preserve guest coupon when the account cart did not hold one (P1.4e).
            let guest_coupon: Option<String> =
                sqlx::query_scalar("SELECT coupon_code FROM carts WHERE id = $1")
                    .bind(guest_id)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db_err)?;
            if let Some(code) = guest_coupon {
                sqlx::query(
                    "UPDATE carts SET coupon_code = COALESCE(coupon_code, $2), updated_at = now() WHERE id = $1",
                )
                .bind(own_id)
                .bind(&code)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
            }
            // The guest cart is closed and keeps no personal data (same rule as housekeeping).
            sqlx::query("DELETE FROM cart_items WHERE cart_id = $1")
                .bind(guest_id)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
            sqlx::query(
                "UPDATE carts SET status = 'abandoned', guest_token_hash = NULL,
                        customer_email = NULL, billing_address = NULL, shipping_address = NULL,
                        pickup_point_snapshot = NULL, coupon_code = NULL,
                        applied_rules_snapshot = '[]'::jsonb, extension_data = '{}'::jsonb,
                        updated_at = now()
                  WHERE id = $1",
            )
            .bind(guest_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
            reset_shipping = own_ship || guest_ship;
            had_shipping = reset_shipping;
            own_id
        }
    };

    // Availability and stock of every line of the resulting cart.
    for line in lines_tx(&mut tx, target).await? {
        let removed = !line.sellable || line.available.is_some_and(|a| a <= Decimal::ZERO);
        if removed {
            sqlx::query("DELETE FROM cart_items WHERE id = $1")
                .bind(line.id)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
            prices_before.remove(&line.id);
            adjustments.push(adj(
                CartAdjustmentKind::ItemRemovedUnavailable,
                line.product_id,
                &line.name,
            ));
            continue;
        }
        if let Some(available) = line.available
            && line.qty > available
        {
            let new_qty = available.floor().max(Decimal::ONE);
            sqlx::query("UPDATE cart_items SET qty = $2, updated_at = now() WHERE id = $1")
                .bind(line.id)
                .bind(new_qty)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
            let mut a = adj(
                CartAdjustmentKind::QuantityReduced,
                line.product_id,
                &line.name,
            );
            a.previous_qty = Some(line.qty.normalize().to_string());
            a.new_qty = Some(new_qty.normalize().to_string());
            adjustments.push(a);
        }
    }

    let had_pickup_snapshot: bool =
        sqlx::query_scalar("SELECT pickup_point_snapshot IS NOT NULL FROM carts WHERE id = $1")
            .bind(target)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;

    if reset_shipping {
        sqlx::query(
            "UPDATE carts SET shipping_carrier_code = NULL, shipping_method_code = NULL,
                    pickup_point_snapshot = NULL, updated_at = now() WHERE id = $1",
        )
        .bind(target)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        adjustments.push(CartAdjustment {
            kind: CartAdjustmentKind::ShippingMethodReset,
            product_id: None,
            product_name: None,
            previous_qty: None,
            new_qty: None,
        });
    }

    // Fresh browser token for the account's cart.
    let (token, token_hash) = generate_opaque_token();
    sqlx::query("UPDATE carts SET guest_token_hash = $2, updated_at = now() WHERE id = $1")
        .bind(target)
        .bind(token_hash)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

    let coupon_before: Option<String> =
        sqlx::query_scalar("SELECT coupon_code FROM carts WHERE id = $1")
            .bind(target)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;

    let resolution = if reset_shipping {
        ShippingResolution::Cleared
    } else {
        ShippingResolution::Unchanged
    };
    // The merged lines and the attachment to the account are durable even when the
    // recalculation fails: it runs in a savepoint, and on failure the cart is kept as merged
    // (the next read or sign-in recalculates it) instead of losing the shopper's cart.
    let mut savepoint = sqlx::Connection::begin(&mut *tx).await.map_err(db_err)?;
    let recalculated = recalculate_cart_tx(
        &mut savepoint,
        target,
        None,
        None,
        None,
        false,
        false,
        &resolution,
        cart_hooks,
    )
    .await;
    let mut coupon_auto_removed = false;
    let cart = match recalculated {
        Ok((cart, ctx)) => {
            coupon_auto_removed = ctx.coupon_auto_removed;
            savepoint.commit().await.map_err(db_err)?;
            Some(cart)
        }
        Err(err) => {
            tracing::warn!(error = %err, "cart recalculation after a merge failed; the merged cart is kept");
            savepoint.rollback().await.map_err(db_err)?;
            None
        }
    };

    if coupon_before.is_some() && coupon_auto_removed {
        adjustments.push(CartAdjustment {
            kind: CartAdjustmentKind::CouponRemoved,
            product_id: None,
            product_name: coupon_before,
            previous_qty: None,
            new_qty: None,
        });
    }

    if let Some(cart) = &cart {
        // The recalculation may drop the delivery method or pick-up point snapshot on its own
        // (e.g. last physical line removed or merged weight exceeds relay point limit): announce
        // it once, like a reset made by the merge.
        let shipping_or_pickup_dropped = (had_shipping && cart.shipping_method_code.is_none())
            || (had_pickup_snapshot && cart.pickup_point_snapshot.is_none());
        if !reset_shipping && shipping_or_pickup_dropped {
            adjustments.push(CartAdjustment {
                kind: CartAdjustmentKind::ShippingMethodReset,
                product_id: None,
                product_name: None,
                previous_qty: None,
                new_qty: None,
            });
        }
        for item in &cart.items {
            let now = item.unit_price_incl_tax.amount;
            if prices_before.get(&item.id).is_some_and(|before| {
                before
                    .iter()
                    .any(|price| *price != Decimal::ZERO && *price != now)
            }) {
                adjustments.push(adj(
                    CartAdjustmentKind::PriceChanged,
                    item.product_id,
                    &item.product_name,
                ));
            }
        }
    }
    tx.commit().await.map_err(db_err)?;
    Ok(MergeOutcome {
        cart_token: Some(token),
        cart,
        adjustments,
    })
}

/// Store of the browser's live guest cart, when that store belongs to `channel_id`. Used at
/// logout: a cart filled while signed in stays with the account (spec §4).
pub async fn guest_cart_store(
    pool: &PgPool,
    token: &str,
    channel_id: Uuid,
) -> Result<Option<Uuid>, GelyanError> {
    let token = token.trim();
    if token.is_empty() || token.len() > 128 {
        return Ok(None);
    }
    sqlx::query_scalar(
        "SELECT c.store_id FROM carts c JOIN stores s ON s.id = c.store_id
          WHERE c.guest_token_hash = $1 AND c.customer_id IS NULL AND c.status = 'active'
            AND c.expires_at > now() AND s.channel_id = $2",
    )
    .bind(hash_opaque_token(token))
    .bind(channel_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)
}

/// Channel of the store a cart token belongs to (any status).
pub async fn cart_channel(pool: &PgPool, token: &str) -> Result<Option<Uuid>, GelyanError> {
    let token = token.trim();
    if token.is_empty() || token.len() > 128 {
        return Ok(None);
    }
    sqlx::query_scalar(
        "SELECT s.channel_id FROM carts c JOIN stores s ON s.id = c.store_id
          WHERE c.guest_token_hash = $1",
    )
    .bind(hash_opaque_token(token))
    .fetch_optional(pool)
    .await
    .map_err(db_err)
}

/// Store that owns the cart designated by an opaque cart token, if it exists. Used by checkout
/// to read the terms version of the store the shopper is actually buying from.
pub async fn cart_store_id(pool: &PgPool, token: &str) -> Result<Option<Uuid>, GelyanError> {
    let token = token.trim();
    if token.is_empty() || token.len() > 128 {
        return Ok(None);
    }
    sqlx::query_scalar("SELECT store_id FROM carts WHERE guest_token_hash = $1")
        .bind(hash_opaque_token(token))
        .fetch_optional(pool)
        .await
        .map_err(db_err)
}

/// Whether a cart token designates an account's cart, and which account.
pub async fn cart_owner(pool: &PgPool, token: &str) -> Result<Option<Uuid>, GelyanError> {
    let token = token.trim();
    if token.is_empty() || token.len() > 128 {
        return Ok(None);
    }
    sqlx::query_scalar(
        "SELECT customer_id FROM carts WHERE guest_token_hash = $1 AND customer_id IS NOT NULL",
    )
    .bind(hash_opaque_token(token))
    .fetch_optional(pool)
    .await
    .map_err(db_err)
    .map(Option::flatten)
}
