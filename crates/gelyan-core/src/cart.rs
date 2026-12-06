//! Guest Cart domain service with SHA-256 `custom_options_hash` deduplication
//! and full EN 16931 recalculation on every mutation.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use gelyan_ext::{CartHook, CartHookContext};
use gelyan_types::{CurrencyCode, GelyanError, Money, format_rate, round_currency};
use rand::RngCore;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::catalog::{parse_currency, resolve_active_store};
use crate::tax::{
    CalculationLineInput, CartCalculationInput, CartCalculationOutput, ResolvedTaxRate,
    SellerTaxProfile, TaxBreakdownEntry, calculate_cart_totals, compute_oss_totals_tx,
    load_channel_tax_settings_tx, lookup_tax_rule_tx, resolve_tax_rate_with_short_circuits,
    resolve_vat_territory,
};

const DEFAULT_CART_TTL_DAYS: i64 = 14;

/// Single recalculated cart line returned by every cart read/mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartItemView {
    pub id: Uuid,
    pub product_id: Uuid,
    pub sku: String,
    pub product_name: String,
    pub slug: String,
    pub qty: String,
    pub is_available: bool,
    pub custom_options: serde_json::Value,
    pub unit_price_excl_tax: Money,
    pub unit_price_excl_tax_display: String,
    pub unit_price_incl_tax: Money,
    pub unit_price_incl_tax_display: String,
    pub tax_rate_percent: String,
    pub row_discount_amount: Money,
    pub row_discount_amount_display: String,
    pub row_tax_amount: Money,
    pub row_tax_amount_display: String,
    pub row_total_excl_tax: Money,
    pub row_total_excl_tax_display: String,
    pub row_total_incl_tax: Money,
    pub row_total_incl_tax_display: String,
}

/// Complete recalculated cart returned on every cart read and mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartView {
    pub id: Uuid,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    pub status: String,
    pub currency_code: CurrencyCode,
    pub currency_minor_units: u32,
    pub destination_country: String,
    pub destination_postcode: Option<String>,
    pub is_vat_exempt: bool,
    pub vat_exemption_mention: Option<String>,
    pub has_unavailable_items: bool,
    pub items: Vec<CartItemView>,
    pub subtotal_excl_tax: Money,
    pub subtotal_excl_tax_display: String,
    pub subtotal_incl_tax: Money,
    pub subtotal_incl_tax_display: String,
    pub discount_amount: Money,
    pub discount_amount_display: String,
    pub shipping_excl_tax: Money,
    pub shipping_excl_tax_display: String,
    pub shipping_incl_tax: Money,
    pub shipping_incl_tax_display: String,
    pub tax_amount: Money,
    pub tax_amount_display: String,
    pub grand_total: Money,
    pub grand_total_display: String,
    pub tax_breakdown: Vec<TaxBreakdownEntry>,
    pub extension_data: serde_json::Value,
    pub expires_at: OffsetDateTime,
}

/// Cart response including the opaque `cart_token` when a guest cart exists in PostgreSQL.
///
/// When `GET /cart` is called without an active token, `cart_token` is `None` and zero rows
/// are inserted into `carts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartWithToken {
    pub cart_token: Option<String>,
    pub cart: CartView,
}

/// Generate a fresh 32-byte CSPRNG opaque token (URL-safe base64) and its SHA-256 hash.
#[must_use]
pub fn generate_opaque_token() -> (String, Vec<u8>) {
    let mut raw = [0_u8; 32];
    rand::rng().fill_bytes(&mut raw);
    let token = URL_SAFE_NO_PAD.encode(raw);
    let hash = hash_opaque_token(&token);
    (token, hash)
}

/// Compute SHA-256 digest of an opaque token string.
#[must_use]
pub fn hash_opaque_token(token: &str) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    hasher.finalize().to_vec()
}

/// Fetch an existing active guest cart, or return an ephemeral empty cart without writing to DB
/// when `cart_token` is absent, unknown, expired, or already converted.
pub async fn get_guest_cart(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
) -> Result<CartWithToken, GelyanError> {
    get_guest_cart_with_hooks(pool, cart_token, store_code, &[]).await
}

/// Fetch an existing active guest cart, running registered [`CartHook`]s on recalculation.
pub async fn get_guest_cart_with_hooks(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    if let Some(token) = cart_token.map(str::trim).filter(|s| !s.is_empty()) {
        let token_hash = hash_opaque_token(token);
        let mut tx = pool.begin().await.map_err(db_err)?;
        let existing = sqlx::query_scalar!(
            r#"
            SELECT id
            FROM carts
            WHERE guest_token_hash = $1
              AND status = 'active'
              AND expires_at > now()
            FOR UPDATE
            "#,
            token_hash,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;

        if let Some(cart_id) = existing {
            let (cart, _) =
                recalculate_cart_tx(&mut tx, cart_id, None, None, None, false, false, cart_hooks)
                    .await?;
            tx.commit().await.map_err(db_err)?;
            return Ok(CartWithToken {
                cart_token: Some(token.to_owned()),
                cart,
            });
        }
        tx.rollback().await.map_err(db_err)?;
    }

    ephemeral_empty_cart(pool, store_code).await
}

/// Build a read-only ephemeral empty cart from store defaults with zero database writes.
async fn ephemeral_empty_cart(
    pool: &PgPool,
    store_code: Option<&str>,
) -> Result<CartWithToken, GelyanError> {
    let store = resolve_active_store(pool, store_code).await?;
    let meta = sqlx::query!(
        r#"
        SELECT
            ch.default_country,
            cur.minor_units,
            le.is_vat_exempt,
            le.vat_exemption_mention
        FROM channels ch
        JOIN currencies cur ON cur.code = $2
        JOIN legal_entities le ON le.id = ch.legal_entity_id
        WHERE ch.id = $1
        "#,
        store.channel_id,
        store.currency_code.trim(),
    )
    .fetch_one(pool)
    .await
    .map_err(db_err)?;

    let currency = parse_currency(&store.currency_code)?;
    let minor_units = meta.minor_units as u32;
    let zero = Money::rounded(Decimal::ZERO, currency, minor_units);
    let zero_display = zero.display_for_locale_with_minor_units(&store.locale, minor_units);

    Ok(CartWithToken {
        cart_token: None,
        cart: CartView {
            id: Uuid::nil(),
            channel_id: store.channel_id,
            store_id: store.store_id,
            status: "active".to_owned(),
            currency_code: currency,
            currency_minor_units: minor_units,
            destination_country: meta.default_country.trim().to_ascii_uppercase(),
            destination_postcode: None,
            is_vat_exempt: meta.is_vat_exempt,
            vat_exemption_mention: meta.vat_exemption_mention,
            has_unavailable_items: false,
            items: Vec::new(),
            subtotal_excl_tax: zero,
            subtotal_excl_tax_display: zero_display.clone(),
            subtotal_incl_tax: zero,
            subtotal_incl_tax_display: zero_display.clone(),
            discount_amount: zero,
            discount_amount_display: zero_display.clone(),
            shipping_excl_tax: zero,
            shipping_excl_tax_display: zero_display.clone(),
            shipping_incl_tax: zero,
            shipping_incl_tax_display: zero_display.clone(),
            tax_amount: zero,
            tax_amount_display: zero_display.clone(),
            grand_total: zero,
            grand_total_display: zero_display,
            tax_breakdown: Vec::new(),
            extension_data: json!({}),
            expires_at: OffsetDateTime::now_utc() + Duration::days(DEFAULT_CART_TTL_DAYS),
        },
    })
}

/// Create a brand-new active guest cart for the target (or default) store.
pub async fn create_guest_cart(
    pool: &PgPool,
    store_code: Option<&str>,
) -> Result<CartWithToken, GelyanError> {
    let (token, cart) = create_guest_cart_inner(pool, store_code).await?;
    Ok(CartWithToken {
        cart_token: Some(token),
        cart,
    })
}

async fn create_guest_cart_inner(
    pool: &PgPool,
    store_code: Option<&str>,
) -> Result<(String, CartView), GelyanError> {
    let store = resolve_active_store(pool, store_code).await?;
    let (token, token_hash) = generate_opaque_token();
    let expires_at = OffsetDateTime::now_utc() + Duration::days(DEFAULT_CART_TTL_DAYS);

    let mut tx = pool.begin().await.map_err(db_err)?;
    let cart_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO carts (
            channel_id, store_id, guest_token_hash, currency_code, status, expires_at
        )
        VALUES ($1, $2, $3, $4, 'active', $5)
        RETURNING id
        "#,
        store.channel_id,
        store.store_id,
        token_hash,
        store.currency_code.trim(),
        expires_at,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let (cart, _) =
        recalculate_cart_tx(&mut tx, cart_id, None, None, None, false, false, &[]).await?;
    tx.commit().await.map_err(db_err)?;

    Ok((token, cart))
}

/// Validate a destination ISO-2 country code against active rows in `countries`.
pub(crate) async fn validate_active_country_tx(
    tx: &mut Transaction<'_, Postgres>,
    country_code: &str,
    field_name: &str,
) -> Result<(String, bool), GelyanError> {
    let normalized = country_code.trim().to_ascii_uppercase();
    if normalized.len() != 2 || !normalized.bytes().all(|b| b.is_ascii_alphabetic()) {
        let mut fields = BTreeMap::new();
        fields.insert(
            field_name.to_owned(),
            vec!["must be a 2-letter ISO 3166-1 country code".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "invalid_country".to_owned(),
            message: format!("country code '{country_code}' is invalid"),
            fields,
        });
    }

    let is_eu_vat: Option<bool> = sqlx::query_scalar!(
        "SELECT is_eu_vat_territory FROM countries WHERE code = $1 AND is_active = TRUE",
        normalized.as_str(),
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;

    match is_eu_vat {
        Some(flag) => Ok((normalized, flag)),
        None => {
            let mut fields = BTreeMap::new();
            fields.insert(
                field_name.to_owned(),
                vec![format!(
                    "country code '{normalized}' is not a supported active country"
                )],
            );
            Err(GelyanError::Validation {
                code: "invalid_country".to_owned(),
                message: format!("unsupported or inactive country code '{normalized}'"),
                fields,
            })
        }
    }
}

/// Persist the customer's chosen shipping destination on the guest cart and return recalculated
/// VAT/export totals immediately (eliminating DOM / non-EU `409 price_changed` loops).
pub async fn update_cart_destination(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
    country_code: &str,
    postcode: Option<&str>,
) -> Result<CartWithToken, GelyanError> {
    update_cart_destination_with_hooks(pool, cart_token, store_code, country_code, postcode, &[])
        .await
}

/// Persist the customer's chosen shipping destination on the guest cart and run [`CartHook`]s.
pub async fn update_cart_destination_with_hooks(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
    country_code: &str,
    postcode: Option<&str>,
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    let (token, cart_id) = resolve_or_create_active_cart(pool, cart_token, store_code).await?;

    let mut tx = pool.begin().await.map_err(db_err)?;

    let cart_row = sqlx::query!(
        r#"
        SELECT id, status, expires_at
        FROM carts
        WHERE id = $1
        FOR UPDATE
        "#,
        cart_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: "cart".to_owned(),
    })?;

    if cart_row.status != "active" || cart_row.expires_at <= OffsetDateTime::now_utc() {
        return Err(GelyanError::Conflict {
            code: "cart_expired".to_owned(),
            message: "cart is no longer active".to_owned(),
        });
    }

    let (normalized_country, _) =
        validate_active_country_tx(&mut tx, country_code, "country_code").await?;
    let normalized_postcode = postcode
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let dest_patch = json!({
        "country_code": normalized_country,
        "postcode": normalized_postcode,
    });

    sqlx::query!(
        r#"
        UPDATE carts
        SET shipping_address = COALESCE(shipping_address, '{}'::jsonb) || $2,
            updated_at = now()
        WHERE id = $1
        "#,
        cart_id,
        dest_patch,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let (cart, _) = recalculate_cart_tx(
        &mut tx,
        cart_id,
        Some(normalized_country.as_str()),
        None,
        normalized_postcode.as_deref(),
        false,
        false,
        cart_hooks,
    )
    .await?;
    tx.commit().await.map_err(db_err)?;

    Ok(CartWithToken {
        cart_token: Some(token),
        cart,
    })
}

async fn resolve_or_create_active_cart(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
) -> Result<(String, Uuid), GelyanError> {
    match cart_token.map(str::trim).filter(|s| !s.is_empty()) {
        Some(existing_token) => {
            let hash = hash_opaque_token(existing_token);
            let found = sqlx::query_scalar!(
                r#"
                SELECT id FROM carts
                WHERE guest_token_hash = $1 AND status = 'active' AND expires_at > now()
                "#,
                hash,
            )
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
            match found {
                Some(id) => Ok((existing_token.to_owned(), id)),
                None => {
                    let (token, cart) = create_guest_cart_inner(pool, store_code).await?;
                    Ok((token, cart.id))
                }
            }
        }
        None => {
            let (token, cart) = create_guest_cart_inner(pool, store_code).await?;
            Ok((token, cart.id))
        }
    }
}

/// Add a product to a guest cart (creating the cart automatically if `cart_token` is omitted).
///
/// Uses PostgreSQL's `UNIQUE (cart_id, product_id, custom_options_hash)` + SHA-256 trigger so
/// concurrent double-clicks with identical `custom_options` (even > 4 KB) atomically merge
/// into a single `cart_items` row.
pub async fn add_cart_item(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
    product_id: Uuid,
    qty: Decimal,
    custom_options: serde_json::Value,
) -> Result<CartWithToken, GelyanError> {
    add_cart_item_with_hooks(
        pool,
        cart_token,
        store_code,
        product_id,
        qty,
        custom_options,
        &[],
    )
    .await
}

/// Add a product to a guest cart and run registered [`CartHook`]s during recalculation.
pub async fn add_cart_item_with_hooks(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
    product_id: Uuid,
    qty: Decimal,
    custom_options: serde_json::Value,
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    validate_positive_qty(qty)?;
    if !custom_options.is_object() {
        let mut fields = BTreeMap::new();
        fields.insert(
            "custom_options".to_owned(),
            vec!["must be a JSON object".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "custom_options must be a JSON object".to_owned(),
            fields,
        });
    }

    let (token, cart_id) = resolve_or_create_active_cart(pool, cart_token, store_code).await?;

    let mut tx = pool.begin().await.map_err(db_err)?;

    // Serialize concurrent mutations on the same cart.
    let cart_row = sqlx::query!(
        r#"
        SELECT id, channel_id, status, expires_at
        FROM carts
        WHERE id = $1
        FOR UPDATE
        "#,
        cart_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: "cart".to_owned(),
    })?;

    if cart_row.status != "active" || cart_row.expires_at <= OffsetDateTime::now_utc() {
        return Err(GelyanError::Conflict {
            code: "cart_expired".to_owned(),
            message: "cart is no longer active".to_owned(),
        });
    }

    // Verify product exists, is active, and is enabled on the cart's channel.
    let product_enabled: bool = sqlx::query_scalar!(
        r#"
        SELECT EXISTS(
            SELECT 1
            FROM products p
            JOIN product_channels pc ON pc.product_id = p.id
            WHERE p.id = $1
              AND p.status = 'active'
              AND pc.channel_id = $2
              AND pc.is_enabled = TRUE
        ) AS "exists!"
        "#,
        product_id,
        cart_row.channel_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    if !product_enabled {
        return Err(GelyanError::NotFound {
            resource: format!("product {product_id}"),
        });
    }

    // Trigger `trg_cart_items_hash_options` computes SHA-256 of canonical `custom_options::text`
    // BEFORE PostgreSQL checks `UNIQUE (cart_id, product_id, custom_options_hash)`.
    let empty_hash: Vec<u8> = Vec::new();
    sqlx::query!(
        r#"
        INSERT INTO cart_items (cart_id, product_id, qty, custom_options, custom_options_hash)
        VALUES ($1, $2, $3, $4, $5)
        ON CONFLICT (cart_id, product_id, custom_options_hash)
        DO UPDATE SET
            qty = cart_items.qty + EXCLUDED.qty,
            updated_at = now()
        "#,
        cart_id,
        product_id,
        qty,
        custom_options,
        empty_hash,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let (cart, _) =
        recalculate_cart_tx(&mut tx, cart_id, None, None, None, false, false, cart_hooks).await?;
    tx.commit().await.map_err(db_err)?;

    Ok(CartWithToken {
        cart_token: Some(token),
        cart,
    })
}

/// Update the quantity of an existing cart line and return the full recalculated cart.
pub async fn update_cart_item(
    pool: &PgPool,
    cart_token: &str,
    item_id: Uuid,
    qty: Decimal,
) -> Result<CartWithToken, GelyanError> {
    update_cart_item_with_hooks(pool, cart_token, item_id, qty, &[]).await
}

/// Update the quantity of an existing cart line and run registered [`CartHook`]s.
pub async fn update_cart_item_with_hooks(
    pool: &PgPool,
    cart_token: &str,
    item_id: Uuid,
    qty: Decimal,
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    validate_positive_qty(qty)?;
    let token_hash = hash_opaque_token(cart_token.trim());

    let mut tx = pool.begin().await.map_err(db_err)?;
    let cart_id = lock_active_cart_by_token(&mut tx, &token_hash).await?;

    let updated = sqlx::query_scalar!(
        r#"
        UPDATE cart_items
        SET qty = $1, updated_at = now()
        WHERE id = $2 AND cart_id = $3
        RETURNING id
        "#,
        qty,
        item_id,
        cart_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    if updated.is_none() {
        return Err(GelyanError::NotFound {
            resource: format!("cart item {item_id}"),
        });
    }

    let (cart, _) =
        recalculate_cart_tx(&mut tx, cart_id, None, None, None, false, false, cart_hooks).await?;
    tx.commit().await.map_err(db_err)?;

    Ok(CartWithToken {
        cart_token: Some(cart_token.trim().to_owned()),
        cart,
    })
}

/// Remove a line from a guest cart and return the full recalculated cart.
pub async fn remove_cart_item(
    pool: &PgPool,
    cart_token: &str,
    item_id: Uuid,
) -> Result<CartWithToken, GelyanError> {
    remove_cart_item_with_hooks(pool, cart_token, item_id, &[]).await
}

/// Remove a line from a guest cart and run registered [`CartHook`]s.
pub async fn remove_cart_item_with_hooks(
    pool: &PgPool,
    cart_token: &str,
    item_id: Uuid,
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    let token_hash = hash_opaque_token(cart_token.trim());

    let mut tx = pool.begin().await.map_err(db_err)?;
    let cart_id = lock_active_cart_by_token(&mut tx, &token_hash).await?;

    let deleted = sqlx::query_scalar!(
        r#"
        DELETE FROM cart_items
        WHERE id = $1 AND cart_id = $2
        RETURNING id
        "#,
        item_id,
        cart_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    if deleted.is_none() {
        return Err(GelyanError::NotFound {
            resource: format!("cart item {item_id}"),
        });
    }

    let (cart, _) =
        recalculate_cart_tx(&mut tx, cart_id, None, None, None, false, false, cart_hooks).await?;
    tx.commit().await.map_err(db_err)?;

    Ok(CartWithToken {
        cart_token: Some(cart_token.trim().to_owned()),
        cart,
    })
}

pub(crate) async fn lock_active_cart_by_token(
    tx: &mut Transaction<'_, Postgres>,
    token_hash: &[u8],
) -> Result<Uuid, GelyanError> {
    let row = sqlx::query!(
        r#"
        SELECT id, status, expires_at
        FROM carts
        WHERE guest_token_hash = $1
        FOR UPDATE
        "#,
        token_hash,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: "cart".to_owned(),
    })?;

    if row.status == "converted" {
        return Err(GelyanError::Conflict {
            code: "cart_already_converted".to_owned(),
            message: "cart has already been converted into an order".to_owned(),
        });
    }
    if row.status != "active" || row.expires_at <= OffsetDateTime::now_utc() {
        return Err(GelyanError::Conflict {
            code: "cart_expired".to_owned(),
            message: "cart is expired or inactive".to_owned(),
        });
    }

    Ok(row.id)
}

/// Snapshot metadata computed alongside cart totals, reused directly by `PlaceOrder` Phase 1.
pub(crate) struct RecalculatedCartContext {
    pub legal_entity_id: Uuid,
    pub legal_entity_name: String,
    pub legal_entity_timezone: String,
    pub legal_entity_siren: Option<String>,
    pub legal_entity_siret: Option<String>,
    pub legal_entity_vat_number: Option<String>,
    pub is_vat_exempt: bool,
    pub vat_exemption_mention: Option<String>,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    pub store_locale: String,
    pub currency_code: CurrencyCode,
    pub base_currency_code: CurrencyCode,
    pub currency_minor_units: u32,
    pub extension_data: serde_json::Value,
    pub items_meta: Vec<CartItemMeta>,
    pub calculation: CartCalculationOutput,
}

pub(crate) struct CartItemMeta {
    pub cart_item_id: Uuid,
    pub product_id: Uuid,
    pub product_type: String,
    pub sku: String,
    pub product_name: String,
    pub slug: String,
    pub qty: Decimal,
    pub is_available: bool,
    pub custom_options: serde_json::Value,
    pub is_withdrawal_excluded: bool,
    pub withdrawal_exclusion_reason: Option<String>,
}

/// Recalculate a locked cart inside an open transaction using the EN 16931 VAT engine,
/// persisting refreshed line and header totals on `cart_items` and `carts`.
///
/// When `strict_availability` is `true` (used by `place_order`), any disabled or archived product
/// aborts with `409 urn:gelyan:error:product_unavailable`. When `false` (used by cart reads and
/// mutations), unavailable lines are returned with `is_available = false` and excluded from totals
/// so shoppers can inspect and delete them cleanly.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn recalculate_cart_tx(
    tx: &mut Transaction<'_, Postgres>,
    cart_id: Uuid,
    dest_country_override: Option<&str>,
    dest_region_override: Option<&str>,
    dest_postcode_override: Option<&str>,
    buyer_vat_validated: bool,
    strict_availability: bool,
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<(CartView, RecalculatedCartContext), GelyanError> {
    let header = sqlx::query!(
        r#"
        SELECT
            ca.id,
            ca.channel_id,
            ca.store_id,
            s.locale AS store_locale,
            ca.status,
            ca.currency_code,
            ca.shipping_address,
            ca.extension_data,
            ca.expires_at,
            ch.legal_entity_id,
            ch.base_currency,
            ch.default_country,
            ch.default_tax_included,
            cur.minor_units,
            le.legal_name,
            le.siren,
            le.siret,
            le.vat_number,
            le.timezone,
            le.is_vat_exempt,
            le.vat_exemption_mention,
            origin_c.is_eu_vat_territory AS origin_is_eu_vat_territory,
            COALESCE(ctc.code, 'customer_retail') AS "customer_tax_class_code!",
            now() AS "eval_now!"
        FROM carts ca
        JOIN stores s ON s.id = ca.store_id
        JOIN channels ch ON ch.id = ca.channel_id
        JOIN currencies cur ON cur.code = ca.currency_code
        JOIN legal_entities le ON le.id = ch.legal_entity_id
        JOIN countries origin_c ON origin_c.code = ch.default_country
        LEFT JOIN customers cu ON cu.id = ca.customer_id
        LEFT JOIN customer_groups cg ON cg.id = cu.group_id
        LEFT JOIN tax_classes ctc ON ctc.id = cg.tax_class_id
        WHERE ca.id = $1
        "#,
        cart_id,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;

    let currency = parse_currency(&header.currency_code)?;
    let base_currency = parse_currency(&header.base_currency)?;
    let minor_units = header.minor_units as u32;
    let origin_country = header.default_country.trim().to_ascii_uppercase();
    let customer_tax_class_code = header.customer_tax_class_code.as_str();

    let saved_dest_country = header
        .shipping_address
        .as_ref()
        .and_then(|v| v.get("country_code"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let saved_dest_region = header
        .shipping_address
        .as_ref()
        .and_then(|v| v.get("region"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let saved_dest_postcode = header
        .shipping_address
        .as_ref()
        .and_then(|v| v.get("postcode"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let raw_dest_country = dest_country_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(saved_dest_country)
        .unwrap_or(origin_country.as_str());
    let (dest_country, dest_is_eu_vat) =
        validate_active_country_tx(tx, raw_dest_country, "shipping_address.country_code").await?;

    let dest_region = dest_region_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(saved_dest_region)
        .unwrap_or("");

    let dest_postcode_opt = dest_postcode_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(saved_dest_postcode)
        .map(str::to_owned);
    let dest_postcode = dest_postcode_opt.as_deref().unwrap_or("");

    let dest_territory = resolve_vat_territory(&dest_country, dest_postcode, true, dest_is_eu_vat);
    let tax_settings =
        load_channel_tax_settings_tx(tx, header.channel_id, Some(header.store_id)).await?;

    let seller = SellerTaxProfile {
        origin_country: origin_country.clone(),
        origin_is_eu_vat_territory: header.origin_is_eu_vat_territory,
        is_vat_exempt: header.is_vat_exempt,
        vat_exemption_mention: header.vat_exemption_mention.clone(),
        cross_border_policy: tax_settings.cross_border_policy,
    };

    // Load cart items deterministically ordered by (created_at, id), checking product availability.
    let item_rows = sqlx::query!(
        r#"
        SELECT
            ci.id,
            ci.product_id,
            ci.qty,
            ci.custom_options,
            p.product_type,
            p.status AS product_status,
            p.sku,
            p.tax_class_id,
            p.is_withdrawal_excluded,
            p.withdrawal_exclusion_reason,
            pc.is_enabled AS "channel_is_enabled?",
            pt.name AS product_name,
            pt.slug AS slug
        FROM cart_items ci
        JOIN products p ON p.id = ci.product_id
        LEFT JOIN product_channels pc
          ON pc.product_id = p.id
         AND pc.channel_id = $3
        JOIN product_translations pt
          ON pt.product_id = p.id
         AND pt.store_id = $2
        WHERE ci.cart_id = $1
        ORDER BY ci.created_at ASC, ci.id ASC
        "#,
        cart_id,
        header.store_id,
        header.channel_id,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    struct PendingCalcLine {
        item_id: Uuid,
        tax_class_id: Uuid,
        qty: Decimal,
        unit_price: Decimal,
        price_tax_included: bool,
        origin_tax_rate: Decimal,
    }

    let mut pending_lines = Vec::with_capacity(item_rows.len());
    let mut items_meta = Vec::with_capacity(item_rows.len());
    let mut unavailable_item_ids = Vec::new();
    let mut has_unavailable_items = false;
    let mut cart_net_eur = Decimal::ZERO;

    for row in item_rows {
        let is_available = row.product_status == "active" && row.channel_is_enabled == Some(true);
        if !is_available {
            if strict_availability {
                let mut extensions = BTreeMap::new();
                extensions.insert("product_id".to_owned(), json!(row.product_id.to_string()));
                extensions.insert("sku".to_owned(), json!(row.sku));
                return Err(GelyanError::ConflictDetail {
                    code: "product_unavailable".to_owned(),
                    message: format!(
                        "product {} is no longer active or enabled on this channel",
                        row.sku
                    ),
                    extensions,
                });
            }
            has_unavailable_items = true;
            unavailable_item_ids.push(row.id);
            items_meta.push(CartItemMeta {
                cart_item_id: row.id,
                product_id: row.product_id,
                product_type: row.product_type,
                sku: row.sku,
                product_name: row.product_name,
                slug: row.slug,
                qty: row.qty,
                is_available: false,
                custom_options: row.custom_options,
                is_withdrawal_excluded: row.is_withdrawal_excluded,
                withdrawal_exclusion_reason: row.withdrawal_exclusion_reason,
            });
            continue;
        }

        // Resolve active base price & optional active dated promotion.
        let base_price = sqlx::query!(
            r#"
            SELECT price, tax_included
            FROM product_prices
            WHERE product_id = $1
              AND channel_id = $2
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND min_qty <= $4
              AND valid_period @> now()
            -- Degressive pricing: among every reached break (incl. the base `min_qty = 1` row)
            -- the LOWEST unit price wins, so buying more never costs more per unit even if a
            -- higher break was entered above a lower one. Mirrored by the storefront
            -- `tier_prices` (`catalog::effective_tier_prices`).
            ORDER BY price ASC, min_qty DESC, updated_at DESC
            LIMIT 1
            "#,
            row.product_id,
            header.channel_id,
            header.currency_code.trim(),
            row.qty,
        )
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?
        .ok_or_else(|| GelyanError::Conflict {
            code: "product_price_missing".to_owned(),
            message: format!("no active price found for product {}", row.sku),
        })?;

        let promo_price = sqlx::query!(
            r#"
            SELECT promotional_price, tax_included
            FROM product_promotions
            WHERE product_id = $1
              AND channel_id = $2
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND valid_period @> now()
            ORDER BY promotional_price ASC
            LIMIT 1
            "#,
            row.product_id,
            header.channel_id,
            header.currency_code.trim(),
        )
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?;

        let (unit_price, price_tax_included) = match promo_price {
            Some(promo)
                if promo.tax_included == base_price.tax_included
                    && promo.promotional_price < base_price.price =>
            {
                (promo.promotional_price, promo.tax_included)
            }
            _ => (base_price.price, base_price.tax_included),
        };

        let origin_tax_rate = if header.is_vat_exempt {
            Decimal::ZERO
        } else {
            let origin_rule = lookup_tax_rule_tx(
                tx,
                row.tax_class_id,
                customer_tax_class_code,
                origin_country.as_str(),
                "",
                "",
            )
            .await?;
            origin_rule
                .as_ref()
                .map(|r| r.rate)
                .ok_or_else(|| GelyanError::Internal {
                    message: format!(
                        "missing origin tax rule for product {} in country {}",
                        row.sku, origin_country
                    ),
                })?
        };

        // Estimate this line's VAT-exclusive amount in EUR for the Art. 59c(4) OSS threshold check.
        let line_gross_or_net = unit_price * row.qty;
        let line_net =
            if price_tax_included && !header.is_vat_exempt && origin_tax_rate > Decimal::ZERO {
                let divisor = Decimal::ONE + (origin_tax_rate / Decimal::from(100));
                round_currency(line_gross_or_net / divisor, 2)
            } else {
                round_currency(line_gross_or_net, 2)
            };
        cart_net_eur += line_net;

        pending_lines.push(PendingCalcLine {
            item_id: row.id,
            tax_class_id: row.tax_class_id,
            qty: row.qty,
            unit_price,
            price_tax_included,
            origin_tax_rate,
        });

        items_meta.push(CartItemMeta {
            cart_item_id: row.id,
            product_id: row.product_id,
            product_type: row.product_type,
            sku: row.sku,
            product_name: row.product_name,
            slug: row.slug,
            qty: row.qty,
            is_available: true,
            custom_options: row.custom_options,
            is_withdrawal_excluded: row.is_withdrawal_excluded,
            withdrawal_exclusion_reason: row.withdrawal_exclusion_reason,
        });
    }

    // Determine effective tax jurisdiction per `docs/specs/vat-and-rounding.md §2.3 & §5.2`:
    // - Short-circuits (Art. 293 B, Export G, Intra-EU B2B K) skip `tax_rules` lookup.
    // - Domestic / Monaco (`MC` -> `FR`) uses origin jurisdiction.
    // - Intra-EU B2C uses destination country if OSS applies (opt-in OR S_prev > 10k OR
    //   S_curr > 10k OR S_curr + cart_net_eur > 10k), otherwise origin country.
    let short_circuited = header.is_vat_exempt
        || (header.origin_is_eu_vat_territory && !dest_territory.is_inside_eu_vat())
        || (header.origin_is_eu_vat_territory
            && dest_territory.is_inside_eu_vat()
            && buyer_vat_validated
            && dest_territory
                .effective_country()
                .is_some_and(|dest| !dest.eq_ignore_ascii_case(&origin_country)));

    let effective_tax_country: String = if short_circuited {
        origin_country.clone()
    } else {
        match &dest_territory {
            crate::tax::VatTerritory::EuVatDomesticEquivalent { effective_country } => {
                effective_country.clone()
            }
            crate::tax::VatTerritory::EuVatTerritory { effective_country }
                if effective_country.eq_ignore_ascii_case(&origin_country) =>
            {
                origin_country.clone()
            }
            crate::tax::VatTerritory::EuVatTerritory { effective_country } => {
                let oss_totals = compute_oss_totals_tx(
                    tx,
                    header.legal_entity_id,
                    &origin_country,
                    &header.timezone,
                    header.eval_now,
                )
                .await?;
                if oss_totals.should_apply_destination_vat(tax_settings.oss_opted_in, cart_net_eur)
                {
                    effective_country.clone()
                } else {
                    origin_country.clone()
                }
            }
            crate::tax::VatTerritory::OutsideEuVat => origin_country.clone(),
        }
    };

    let effective_region = if effective_tax_country.eq_ignore_ascii_case(&dest_country) {
        dest_region
    } else {
        ""
    };
    let effective_postcode = if effective_tax_country.eq_ignore_ascii_case(&dest_country) {
        dest_postcode
    } else {
        ""
    };

    let mut calc_lines = Vec::with_capacity(pending_lines.len());
    for line in pending_lines {
        let rule_candidate = if short_circuited {
            None
        } else {
            lookup_tax_rule_tx(
                tx,
                line.tax_class_id,
                customer_tax_class_code,
                &effective_tax_country,
                effective_region,
                effective_postcode,
            )
            .await?
        };

        let resolved_tax: ResolvedTaxRate = resolve_tax_rate_with_short_circuits(
            &seller,
            &dest_territory,
            buyer_vat_validated,
            rule_candidate,
        )?;

        calc_lines.push(CalculationLineInput {
            item_id: line.item_id,
            qty: line.qty,
            unit_price: line.unit_price,
            price_tax_included: line.price_tax_included,
            origin_tax_rate: line.origin_tax_rate,
            tax: resolved_tax,
        });
    }

    let calc_output = calculate_cart_totals(&CartCalculationInput {
        currency,
        minor_units,
        channel_tax_included: header.default_tax_included,
        seller,
        lines: calc_lines,
        shipping: None,
        cart_discount_amount: Decimal::ZERO,
    })?;

    // Persist recalculated line totals back onto `cart_items`.
    for line in &calc_output.lines {
        sqlx::query!(
            r#"
            UPDATE cart_items
            SET unit_price_excl_tax = $1,
                unit_price_incl_tax = $2,
                tax_rate = $3,
                row_tax_amount = $4,
                row_discount_amount = $5,
                row_total_excl_tax = $6,
                row_total_incl_tax = $7,
                updated_at = now()
            WHERE id = $8
            "#,
            line.unit_price_excl_tax,
            line.unit_price_incl_tax,
            line.tax_rate,
            line.row_tax_amount,
            line.row_discount_amount,
            line.row_total_excl_tax,
            line.row_total_incl_tax,
            line.item_id,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }

    // Zero persisted amounts on unavailable lines excluded from totals.
    for unavailable_id in &unavailable_item_ids {
        sqlx::query!(
            r#"
            UPDATE cart_items
            SET unit_price_excl_tax = 0,
                unit_price_incl_tax = 0,
                tax_rate = 0,
                row_tax_amount = 0,
                row_discount_amount = 0,
                row_total_excl_tax = 0,
                row_total_incl_tax = 0,
                updated_at = now()
            WHERE id = $1
            "#,
            *unavailable_id,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }

    // Execute registered `CartHook`s so modules can validate cart state or enrich `extension_data`.
    let grand_total_money = Money::rounded(calc_output.grand_total, currency, minor_units);
    let mut extension_data = header.extension_data;
    if !cart_hooks.is_empty() {
        let mut hook_ctx = CartHookContext {
            cart_id: header.id,
            channel_id: header.channel_id,
            store_id: header.store_id,
            destination_country: dest_country.clone(),
            item_count: items_meta.len(),
            grand_total: grand_total_money,
            extension_data,
        };
        for hook in cart_hooks {
            let before = hook_ctx.extension_data.clone();
            crate::hooks::run_hook(hook.id(), hook.after_recalculate(&mut hook_ctx)).await?;
            crate::hooks::ensure_namespaced(hook.id(), &before, &hook_ctx.extension_data)?;
        }
        extension_data = hook_ctx.extension_data;
    }

    // Persist recalculated totals and hook extension_data onto `carts`.
    sqlx::query!(
        r#"
        UPDATE carts
        SET subtotal_excl_tax = $1,
            subtotal_incl_tax = $2,
            discount_amount = $3,
            shipping_excl_tax = $4,
            shipping_incl_tax = $5,
            tax_amount = $6,
            grand_total = $7,
            extension_data = $8,
            updated_at = now()
        WHERE id = $9
        "#,
        calc_output.subtotal_excl_tax,
        calc_output.subtotal_incl_tax,
        calc_output.discount_amount,
        calc_output.shipping_excl_tax,
        calc_output.shipping_incl_tax,
        calc_output.tax_amount,
        calc_output.grand_total,
        extension_data,
        cart_id,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    let calc_by_item_id: HashMap<Uuid, &crate::tax::CalculatedLine> = calc_output
        .lines
        .iter()
        .map(|line| (line.item_id, line))
        .collect();
    let zero_money = Money::rounded(Decimal::ZERO, currency, minor_units);
    let locale = header.store_locale.as_str();
    let fmt = |m: Money| m.display_for_locale_with_minor_units(locale, minor_units);
    let zero_display = fmt(zero_money);

    let items_view: Vec<CartItemView> = items_meta
        .iter()
        .map(|meta| match calc_by_item_id.get(&meta.cart_item_id) {
            Some(line) => {
                let unit_excl = Money::rounded(line.unit_price_excl_tax, currency, minor_units);
                let unit_incl = Money::rounded(line.unit_price_incl_tax, currency, minor_units);
                let row_disc = Money::rounded(line.row_discount_amount, currency, minor_units);
                let row_tax = Money::rounded(line.row_tax_amount, currency, minor_units);
                let row_excl = Money::rounded(line.row_total_excl_tax, currency, minor_units);
                let row_incl = Money::rounded(line.row_total_incl_tax, currency, minor_units);
                CartItemView {
                    id: meta.cart_item_id,
                    product_id: meta.product_id,
                    sku: meta.sku.clone(),
                    product_name: meta.product_name.clone(),
                    slug: meta.slug.clone(),
                    qty: meta.qty.normalize().to_string(),
                    is_available: meta.is_available,
                    custom_options: meta.custom_options.clone(),
                    unit_price_excl_tax: unit_excl,
                    unit_price_excl_tax_display: fmt(unit_excl),
                    unit_price_incl_tax: unit_incl,
                    unit_price_incl_tax_display: fmt(unit_incl),
                    tax_rate_percent: format_rate(line.tax_rate, 2),
                    row_discount_amount: row_disc,
                    row_discount_amount_display: fmt(row_disc),
                    row_tax_amount: row_tax,
                    row_tax_amount_display: fmt(row_tax),
                    row_total_excl_tax: row_excl,
                    row_total_excl_tax_display: fmt(row_excl),
                    row_total_incl_tax: row_incl,
                    row_total_incl_tax_display: fmt(row_incl),
                }
            }
            None => CartItemView {
                id: meta.cart_item_id,
                product_id: meta.product_id,
                sku: meta.sku.clone(),
                product_name: meta.product_name.clone(),
                slug: meta.slug.clone(),
                qty: meta.qty.normalize().to_string(),
                is_available: false,
                custom_options: meta.custom_options.clone(),
                unit_price_excl_tax: zero_money,
                unit_price_excl_tax_display: zero_display.clone(),
                unit_price_incl_tax: zero_money,
                unit_price_incl_tax_display: zero_display.clone(),
                tax_rate_percent: format_rate(Decimal::ZERO, 2),
                row_discount_amount: zero_money,
                row_discount_amount_display: zero_display.clone(),
                row_tax_amount: zero_money,
                row_tax_amount_display: zero_display.clone(),
                row_total_excl_tax: zero_money,
                row_total_excl_tax_display: zero_display.clone(),
                row_total_incl_tax: zero_money,
                row_total_incl_tax_display: zero_display.clone(),
            },
        })
        .collect();

    let subtotal_excl_tax = Money::rounded(calc_output.subtotal_excl_tax, currency, minor_units);
    let subtotal_incl_tax = Money::rounded(calc_output.subtotal_incl_tax, currency, minor_units);
    let discount_amount = Money::rounded(calc_output.discount_amount, currency, minor_units);
    let shipping_excl_tax = Money::rounded(calc_output.shipping_excl_tax, currency, minor_units);
    let shipping_incl_tax = Money::rounded(calc_output.shipping_incl_tax, currency, minor_units);
    let tax_amount = Money::rounded(calc_output.tax_amount, currency, minor_units);

    let view = CartView {
        id: header.id,
        channel_id: header.channel_id,
        store_id: header.store_id,
        status: header.status,
        currency_code: currency,
        currency_minor_units: minor_units,
        destination_country: dest_country,
        destination_postcode: dest_postcode_opt,
        is_vat_exempt: header.is_vat_exempt,
        vat_exemption_mention: header.vat_exemption_mention.clone(),
        has_unavailable_items,
        items: items_view,
        subtotal_excl_tax,
        subtotal_excl_tax_display: fmt(subtotal_excl_tax),
        subtotal_incl_tax,
        subtotal_incl_tax_display: fmt(subtotal_incl_tax),
        discount_amount,
        discount_amount_display: fmt(discount_amount),
        shipping_excl_tax,
        shipping_excl_tax_display: fmt(shipping_excl_tax),
        shipping_incl_tax,
        shipping_incl_tax_display: fmt(shipping_incl_tax),
        tax_amount,
        tax_amount_display: fmt(tax_amount),
        grand_total: grand_total_money,
        grand_total_display: fmt(grand_total_money),
        tax_breakdown: calc_output.tax_breakdown.clone(),
        extension_data: extension_data.clone(),
        expires_at: header.expires_at,
    };

    let ctx = RecalculatedCartContext {
        legal_entity_id: header.legal_entity_id,
        legal_entity_name: header.legal_name,
        legal_entity_timezone: header.timezone,
        legal_entity_siren: header.siren,
        legal_entity_siret: header.siret,
        legal_entity_vat_number: header.vat_number,
        is_vat_exempt: header.is_vat_exempt,
        vat_exemption_mention: header.vat_exemption_mention,
        channel_id: header.channel_id,
        store_id: header.store_id,
        store_locale: header.store_locale,
        currency_code: currency,
        base_currency_code: base_currency,
        currency_minor_units: minor_units,
        extension_data,
        items_meta,
        calculation: calc_output,
    };

    Ok((view, ctx))
}

fn validate_positive_qty(qty: Decimal) -> Result<(), GelyanError> {
    if qty <= Decimal::ZERO || qty > Decimal::from(10_000) {
        let mut fields = BTreeMap::new();
        fields.insert(
            "qty".to_owned(),
            vec!["must be strictly positive and at most 10000".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid item quantity".to_owned(),
            fields,
        });
    }
    // Enforce whole integer quantities in Sprint 1 physical goods vertical slice.
    if round_currency(qty, 0) != qty {
        let mut fields = BTreeMap::new();
        fields.insert("qty".to_owned(), vec!["must be a whole integer".to_owned()]);
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "quantity must be a whole integer".to_owned(),
            fields,
        });
    }
    Ok(())
}

fn db_err(err: sqlx::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("cart database error: {err}"),
    }
}
