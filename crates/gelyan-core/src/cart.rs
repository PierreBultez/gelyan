//! Guest Cart domain service with SHA-256 `custom_options_hash` deduplication
//! and full EN 16931 recalculation on every mutation.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use gelyan_ext::{
    CarrierErrorCategory, CartHook, CartHookContext, ShippingCarrier, ShippingRateQuote,
    ShippingRateRequest, classify_carrier_error,
};
use gelyan_types::{CurrencyCode, GelyanError, Money, format_rate, round_currency};
use rand::RngCore;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::accounts::ThrottleKey;
use crate::catalog::{parse_currency, resolve_active_store};
use crate::pickup::{PickupPointSnapshot, is_closed_for_next_7_days, today_in_paris};
use crate::pricing::{OmnibusReferenceView, compute_omnibus_reference_with_carts};
use crate::promotions::{
    AppliedRuleSnapshot, AppliedRuleUsageTarget, CartCouponStatus, CartReduction,
    PromotionsLineMeta, evaluate_cart_promotions_in_tx, line_reductions,
    validate_and_resolve_storefront_coupon,
};
use crate::swatches::{CartThumbnailSource, load_store_swatch_settings_tx};
use crate::tax::{
    CalculationLineInput, CalculationShippingInput, CartCalculationInput, CartCalculationOutput,
    ResolvedTaxRate, SellerTaxProfile, TaxBreakdownEntry,
    calculate_cart_totals_with_line_discounts, compute_oss_totals_tx, effective_unit_price,
    load_channel_tax_settings_tx, lookup_tax_rule_at_tx, resolve_tax_rate_with_short_circuits,
    resolve_vat_territory,
};

const DEFAULT_CART_TTL_DAYS: i64 = 14;

/// Single selected variant axis option persisted on cart lines & order snapshots (Spec §§7.1, 7.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectedVariantOption {
    pub attribute_code: String,
    pub attribute_label: String,
    pub option_code: String,
    pub option_label: String,
    pub swatch_type: String,
    pub swatch_value: Option<String>,
}

/// Single recalculated cart line returned by every cart read/mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartItemView {
    pub id: Uuid,
    pub product_id: Uuid,
    pub parent_product_id: Option<Uuid>,
    pub parent_name: Option<String>,
    pub parent_path: Option<String>,
    pub selected_options: Vec<SelectedVariantOption>,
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
    /// Art. L221-28 Code de la consommation: no withdrawal right for this item (any ground of the
    /// article: personalised, perishable, sealed hygiene goods…). The ground is in `withdrawal_exclusion_reason`.
    pub is_withdrawal_excluded: bool,
    pub withdrawal_exclusion_reason: Option<String>,
    /// `false` for `virtual` / `downloadable` products (no shipping method needed for them).
    pub requires_shipping: bool,
    /// Public URL of the main product image (`/media/...`), if any.
    pub image_url: Option<String>,
    /// EU Omnibus 30-day reference of the product (same evaluation as the product page), filled for
    /// available lines by the `*_with_services` entry points; `None` otherwise.
    pub omnibus: Option<OmnibusReferenceView>,
    /// Announced reductions applied to this line, with their reference price (P1.4i).
    pub cart_reductions: Vec<CartReduction>,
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
    pub shipping_carrier_code: Option<String>,
    pub shipping_method_code: Option<String>,
    /// Selected pick-up point snapshot when a relay shipping method is chosen (`schema: 1`, no shopper PII).
    pub pickup_point_snapshot: Option<PickupPointSnapshot>,
    /// Stored coupon code currently on the cart (kept when `not_applicable`, cleared only if invalid/expired/exhausted).
    pub coupon_code: Option<String>,
    /// Current coupon application state (`applied` or `not_applicable` with typed reason).
    pub coupon_status: Option<CartCouponStatus>,
    /// Ordered list of applied cart price rules with display strings (`applied_rules_snapshot`).
    pub applied_rules: Vec<AppliedRuleSnapshot>,
    pub is_vat_exempt: bool,
    pub vat_exemption_mention: Option<String>,
    pub has_unavailable_items: bool,
    /// `true` when a shipping method must be selected before `place-order` — exactly the
    /// `PlaceOrder` rule (`422 shipping_method_required`): at least one available line is a physical
    /// good AND at least one shipping carrier is enabled for the cart scope.
    pub requires_shipping: bool,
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
    /// Opaque mark of the prices and reductions quoted here. `PlaceOrder` requires it back when the
    /// cart holds an announced reduction (P1.4i, decision 25).
    pub pricing_revision: String,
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

/// Selectable shipping rate option with server-side locale-formatted display amount.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShippingRateOptionView {
    pub carrier_code: String,
    pub method_code: String,
    pub carrier_title: String,
    pub method_title: String,
    pub description: Option<String>,
    pub amount: Money,
    pub amount_display: String,
    pub price_tax_included: bool,
    pub estimated_days_min: Option<u16>,
    pub estimated_days_max: Option<u16>,
    /// `true` when this method requires selecting a carrier pick-up point (`docs/specs/pickup-point-carriers.md`).
    pub is_pickup_point: bool,
    /// For pick-up methods: ISO-2 countries where a point may be searched for this cart.
    pub pickup_countries: Vec<String>,
}

/// Shipping quote resolution passed into `recalculate_cart_tx` (always resolved OUTSIDE any SQL TX).
#[derive(Debug, Clone)]
pub(crate) enum ShippingResolution {
    /// Caller did not evaluate shipping carriers (preserve existing cart shipping columns as-is).
    Unchanged,
    /// Apply this freshly quoted shipping rate and persist its carrier/method codes on `carts`.
    Selected(ShippingRateQuote),
    /// Apply this freshly quoted pickup rate AND persist a newly verified `schema: 1` snapshot.
    SelectedWithPickup(ShippingRateQuote, Box<PickupPointSnapshot>),
    /// Carriers were evaluated and no method is selected (or the previous selection became ineligible).
    Cleared,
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
    get_guest_cart_with_services(pool, cart_token, store_code, &[], cart_hooks).await
}

/// Fetch an existing active guest cart, re-quoting selected shipping rates outside any SQL TX
/// and running registered [`CartHook`]s.
pub async fn get_guest_cart_with_services(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    get_guest_cart_for_customer(
        pool,
        cart_token,
        store_code,
        None,
        shipping_carriers,
        cart_hooks,
    )
    .await
}

/// Fetch an existing active storefront cart evaluated under an optional signed-in session customer.
pub async fn get_guest_cart_for_customer(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
    session_customer_id: Option<Uuid>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    let out = get_guest_cart_inner(
        pool,
        cart_token,
        store_code,
        session_customer_id,
        shipping_carriers,
        cart_hooks,
    )
    .await?;
    finalize_cart_for_storefront(pool, out).await
}

async fn get_guest_cart_inner(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
    session_customer_id: Option<Uuid>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    if let Some(token) = cart_token.map(str::trim).filter(|s| !s.is_empty()) {
        let token_hash = hash_opaque_token(token);
        let (mut tx, shipping_res) = begin_with_fresh_quote(pool, &token_hash, || {
            resolve_selected_shipping_outside_tx(pool, token, None, None, None, shipping_carriers)
        })
        .await?;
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
            let (cart, _) = recalculate_cart_tx_for_customer(
                &mut tx,
                cart_id,
                None,
                None,
                None,
                false,
                false,
                &shipping_res,
                cart_hooks,
                session_customer_id,
            )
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
            shipping_carrier_code: None,
            shipping_method_code: None,
            pickup_point_snapshot: None,
            coupon_code: None,
            coupon_status: None,
            applied_rules: Vec::new(),
            is_vat_exempt: meta.is_vat_exempt,
            vat_exemption_mention: meta.vat_exemption_mention,
            has_unavailable_items: false,
            requires_shipping: false,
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
            pricing_revision: pricing_revision(&[], &[]),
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
    crate::offers::share_channel(&mut tx, store.channel_id).await?;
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

    let (cart, _) = recalculate_cart_tx(
        &mut tx,
        cart_id,
        None,
        None,
        None,
        false,
        false,
        &ShippingResolution::Unchanged,
        &[],
    )
    .await?;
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
    update_cart_destination_inner(
        pool,
        cart_token,
        store_code,
        country_code,
        postcode,
        None,
        &[],
        cart_hooks,
    )
    .await
}

/// Persist the customer's chosen shipping destination and refresh any selected shipping rate
/// strictly outside SQL transactions before committing in ONE atomic transaction (`m10`).
pub async fn update_cart_destination_with_services(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
    country_code: &str,
    postcode: Option<&str>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    update_cart_destination_for_customer(
        pool,
        cart_token,
        store_code,
        country_code,
        postcode,
        None,
        shipping_carriers,
        cart_hooks,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn update_cart_destination_for_customer(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
    country_code: &str,
    postcode: Option<&str>,
    session_customer_id: Option<Uuid>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    let out = update_cart_destination_inner(
        pool,
        cart_token,
        store_code,
        country_code,
        postcode,
        session_customer_id,
        shipping_carriers,
        cart_hooks,
    )
    .await?;
    finalize_cart_for_storefront(pool, out).await
}

#[allow(clippy::too_many_arguments)]
async fn update_cart_destination_inner(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
    country_code: &str,
    postcode: Option<&str>,
    session_customer_id: Option<Uuid>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    let (token, cart_id) = resolve_or_create_active_cart(pool, cart_token, store_code).await?;

    // Resolve updated shipping quote strictly OUTSIDE the mutation TX so we never commit
    // an intermediate `shipping = 0` state between two transactions.
    let (mut tx, shipping_res) = begin_with_fresh_quote(pool, &hash_opaque_token(&token), || {
        resolve_selected_shipping_projected_outside_tx(
            pool,
            &token,
            CartShippingProjection::Destination {
                country_code,
                postcode,
            },
            None,
            shipping_carriers,
        )
    })
    .await?;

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

    let (cart, _) = recalculate_cart_tx_for_customer(
        &mut tx,
        cart_id,
        Some(normalized_country.as_str()),
        None,
        normalized_postcode.as_deref(),
        false,
        false,
        &shipping_res,
        cart_hooks,
        session_customer_id,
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
    add_cart_item_inner(
        pool,
        cart_token,
        store_code,
        product_id,
        qty,
        custom_options,
        None,
        &[],
        cart_hooks,
    )
    .await
}

/// Add a product line and refresh any previously selected shipping rate strictly outside SQL
/// transactions before committing in ONE atomic transaction (`m10`).
#[allow(clippy::too_many_arguments)]
pub async fn add_cart_item_with_services(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
    product_id: Uuid,
    qty: Decimal,
    custom_options: serde_json::Value,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    add_cart_item_for_customer(
        pool,
        cart_token,
        store_code,
        product_id,
        qty,
        custom_options,
        None,
        shipping_carriers,
        cart_hooks,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn add_cart_item_for_customer(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
    product_id: Uuid,
    qty: Decimal,
    custom_options: serde_json::Value,
    session_customer_id: Option<Uuid>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    let out = add_cart_item_inner(
        pool,
        cart_token,
        store_code,
        product_id,
        qty,
        custom_options,
        session_customer_id,
        shipping_carriers,
        cart_hooks,
    )
    .await?;
    finalize_cart_for_storefront(pool, out).await
}

#[allow(clippy::too_many_arguments)]
async fn add_cart_item_inner(
    pool: &PgPool,
    cart_token: Option<&str>,
    store_code: Option<&str>,
    product_id: Uuid,
    qty: Decimal,
    custom_options: serde_json::Value,
    session_customer_id: Option<Uuid>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    validate_positive_qty(qty)?;
    let custom_options = validate_p0_custom_options(custom_options)?;

    // Verify product is not a configurable parent before mutating or creating a cart (Spec §7.1.1).
    let product_type_opt: Option<String> = sqlx::query_scalar!(
        "SELECT product_type FROM products WHERE id = $1",
        product_id
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    if product_type_opt.as_deref() == Some("configurable") {
        let mut fields = BTreeMap::new();
        fields.insert(
            "product_id".to_owned(),
            vec!["configurable products cannot be added directly to the cart; select a concrete variant".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "configurable_requires_variant".to_owned(),
            message: "configurable products cannot be added directly to the cart; select a concrete variant".to_owned(),
            fields,
        });
    }

    let (token, cart_id) = resolve_or_create_active_cart(pool, cart_token, store_code).await?;

    let (mut tx, shipping_res) = begin_with_fresh_quote(pool, &hash_opaque_token(&token), || {
        resolve_selected_shipping_projected_outside_tx(
            pool,
            &token,
            CartShippingProjection::AddItem {
                product_id,
                qty,
                custom_options: &custom_options,
            },
            None,
            shipping_carriers,
        )
    })
    .await?;

    // Serialize concurrent mutations on the same cart.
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

    // Verify product exists, is active, and is enabled on the cart's channel.
    let product_enabled: bool = sqlx::query_scalar!(
        r#"
        SELECT EXISTS(
            SELECT 1
            FROM carts c
            WHERE c.id = $2
              AND storefront_product_is_available($1, c.channel_id, c.store_id)
        ) AS "exists!"
        "#,
        product_id,
        cart_row.id,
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
    let upserted = sqlx::query_scalar!(
        r#"
        INSERT INTO cart_items (cart_id, product_id, qty, custom_options, custom_options_hash)
        VALUES ($1, $2, $3, $4, $5)
        ON CONFLICT (cart_id, product_id, custom_options_hash)
        DO UPDATE SET
            qty = cart_items.qty + EXCLUDED.qty,
            updated_at = now()
        -- `m6`: the MERGED line quantity can never exceed `MAX_CART_ITEM_QTY`. The guard is part
        -- of the atomic upsert itself, so it holds even under concurrent double-clicks.
        WHERE cart_items.qty + EXCLUDED.qty <= $6
        RETURNING id
        "#,
        cart_id,
        product_id,
        qty,
        custom_options,
        empty_hash,
        Decimal::from(MAX_CART_ITEM_QTY),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    if upserted.is_none() {
        // `ON CONFLICT ... DO UPDATE ... WHERE` skipped the merge: the cumulative quantity would
        // exceed the per-line cap. The transaction is dropped (rolled back) on return.
        return Err(cart_line_qty_cap_err());
    }

    let (cart, _) = recalculate_cart_tx_for_customer(
        &mut tx,
        cart_id,
        None,
        None,
        None,
        false,
        false,
        &shipping_res,
        cart_hooks,
        session_customer_id,
    )
    .await?;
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
    update_cart_item_inner(pool, cart_token, item_id, qty, None, &[], cart_hooks).await
}

/// Update cart line quantity and refresh any selected shipping rate strictly outside SQL
/// transactions before committing in ONE atomic transaction (`m10`).
pub async fn update_cart_item_with_services(
    pool: &PgPool,
    cart_token: &str,
    item_id: Uuid,
    qty: Decimal,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    update_cart_item_for_customer(
        pool,
        cart_token,
        item_id,
        qty,
        None,
        shipping_carriers,
        cart_hooks,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn update_cart_item_for_customer(
    pool: &PgPool,
    cart_token: &str,
    item_id: Uuid,
    qty: Decimal,
    session_customer_id: Option<Uuid>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    let out = update_cart_item_inner(
        pool,
        cart_token,
        item_id,
        qty,
        session_customer_id,
        shipping_carriers,
        cart_hooks,
    )
    .await?;
    finalize_cart_for_storefront(pool, out).await
}

#[allow(clippy::too_many_arguments)]
async fn update_cart_item_inner(
    pool: &PgPool,
    cart_token: &str,
    item_id: Uuid,
    qty: Decimal,
    session_customer_id: Option<Uuid>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    validate_positive_qty(qty)?;
    let token_hash = hash_opaque_token(cart_token.trim());
    let (mut tx, shipping_res) = begin_with_fresh_quote(pool, &token_hash, || {
        resolve_selected_shipping_projected_outside_tx(
            pool,
            cart_token,
            CartShippingProjection::UpdateItem { item_id, qty },
            None,
            shipping_carriers,
        )
    })
    .await?;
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

    let (cart, _) = recalculate_cart_tx_for_customer(
        &mut tx,
        cart_id,
        None,
        None,
        None,
        false,
        false,
        &shipping_res,
        cart_hooks,
        session_customer_id,
    )
    .await?;
    tx.commit().await.map_err(db_err)?;

    finalize_cart_for_storefront(
        pool,
        CartWithToken {
            cart_token: Some(cart_token.trim().to_owned()),
            cart,
        },
    )
    .await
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
    remove_cart_item_inner(pool, cart_token, item_id, None, &[], cart_hooks).await
}

/// Remove a cart item and refresh any selected shipping rate strictly outside SQL
/// transactions before committing in ONE atomic transaction (`m10`).
pub async fn remove_cart_item_with_services(
    pool: &PgPool,
    cart_token: &str,
    item_id: Uuid,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    remove_cart_item_for_customer(
        pool,
        cart_token,
        item_id,
        None,
        shipping_carriers,
        cart_hooks,
    )
    .await
}

pub async fn remove_cart_item_for_customer(
    pool: &PgPool,
    cart_token: &str,
    item_id: Uuid,
    session_customer_id: Option<Uuid>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    let out = remove_cart_item_inner(
        pool,
        cart_token,
        item_id,
        session_customer_id,
        shipping_carriers,
        cart_hooks,
    )
    .await?;
    finalize_cart_for_storefront(pool, out).await
}

async fn remove_cart_item_inner(
    pool: &PgPool,
    cart_token: &str,
    item_id: Uuid,
    session_customer_id: Option<Uuid>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    let token_hash = hash_opaque_token(cart_token.trim());
    let (mut tx, shipping_res) = begin_with_fresh_quote(pool, &token_hash, || {
        resolve_selected_shipping_projected_outside_tx(
            pool,
            cart_token,
            CartShippingProjection::RemoveItem { item_id },
            None,
            shipping_carriers,
        )
    })
    .await?;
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

    let (cart, _) = recalculate_cart_tx_for_customer(
        &mut tx,
        cart_id,
        None,
        None,
        None,
        false,
        false,
        &shipping_res,
        cart_hooks,
        session_customer_id,
    )
    .await?;
    tx.commit().await.map_err(db_err)?;

    Ok(CartWithToken {
        cart_token: Some(cart_token.trim().to_owned()),
        cart,
    })
}

/// Apply or replace a coupon code on the active storefront cart (`POST /api/store/v1/cart/coupon`,
/// `docs/specs/cart-price-rules-and-coupons.md §5 & §10`), enforcing hourly brute-force throttling
/// (`10/cart/h`, `30/IP/h`).
#[allow(clippy::too_many_arguments)]
pub async fn apply_cart_coupon_with_services(
    pool: &PgPool,
    throttle_key: &ThrottleKey,
    cart_token: &str,
    raw_code: &str,
    client_ip: std::net::IpAddr,
    session_customer_id: Option<Uuid>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    let trimmed_token = cart_token.trim();
    let token_hash = hash_opaque_token(trimmed_token);

    // Read cart identity & scope outside any long transaction so failed attempts commit their throttle count.
    let scope: Option<(Uuid, Uuid, Option<Uuid>)> = sqlx::query_as(
        r#"
        SELECT id, channel_id, customer_id
        FROM carts
        WHERE guest_token_hash = $1
          AND status = 'active'
          AND expires_at > now()
        "#,
    )
    .bind(&token_hash)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let Some((cart_id, channel_id, cart_customer_id)) = scope else {
        return Err(GelyanError::NotFound {
            resource: "cart".to_owned(),
        });
    };
    let effective_customer_id = cart_customer_id.or(session_customer_id);

    let stored_code = validate_and_resolve_storefront_coupon(
        pool,
        throttle_key,
        cart_id,
        channel_id,
        effective_customer_id,
        client_ip,
        raw_code,
        None,
    )
    .await?;

    let (mut tx, shipping_res) = begin_with_fresh_quote(pool, &token_hash, || {
        resolve_selected_shipping_outside_tx(
            pool,
            trimmed_token,
            None,
            None,
            None,
            shipping_carriers,
        )
    })
    .await?;
    let locked_cart_id = lock_active_cart_by_token(&mut tx, &token_hash).await?;
    sqlx::query("UPDATE carts SET coupon_code = $2, updated_at = now() WHERE id = $1")
        .bind(locked_cart_id)
        .bind(&stored_code)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

    let (cart, ctx) = recalculate_cart_tx_for_customer(
        &mut tx,
        locked_cart_id,
        None,
        None,
        None,
        false,
        false,
        &shipping_res,
        cart_hooks,
        effective_customer_id,
    )
    .await?;
    // The code may have been used up or disabled between its validation and this recalculation:
    // the replacement is then undone (the previous code stays) and the real reason is returned,
    // never a success without a code (review P14E-021).
    if ctx.coupon_auto_removed || ctx.coupon_code.is_none() {
        tx.rollback().await.map_err(db_err)?;
        return Err(if ctx.coupon_exhausted {
            crate::promotions::service::coupon_exhausted_apply_err()
        } else {
            crate::promotions::service::coupon_invalid_err()
        });
    }
    tx.commit().await.map_err(db_err)?;

    finalize_cart_for_storefront(
        pool,
        CartWithToken {
            cart_token: Some(trimmed_token.to_owned()),
            cart,
        },
    )
    .await
}

/// Remove the active coupon code from the cart (`DELETE /api/store/v1/cart/coupon`) and return
/// the freshly recalculated cart.
pub async fn remove_cart_coupon_with_services(
    pool: &PgPool,
    cart_token: &str,
    session_customer_id: Option<Uuid>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    let trimmed_token = cart_token.trim();
    let token_hash = hash_opaque_token(trimmed_token);
    let (mut tx, shipping_res) = begin_with_fresh_quote(pool, &token_hash, || {
        resolve_selected_shipping_outside_tx(
            pool,
            trimmed_token,
            None,
            None,
            None,
            shipping_carriers,
        )
    })
    .await?;
    let locked_cart_id = lock_active_cart_by_token(&mut tx, &token_hash).await?;
    sqlx::query("UPDATE carts SET coupon_code = NULL, updated_at = now() WHERE id = $1")
        .bind(locked_cart_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

    let (cart, _) = recalculate_cart_tx_for_customer(
        &mut tx,
        locked_cart_id,
        None,
        None,
        None,
        false,
        false,
        &shipping_res,
        cart_hooks,
        session_customer_id,
    )
    .await?;
    tx.commit().await.map_err(db_err)?;

    finalize_cart_for_storefront(
        pool,
        CartWithToken {
            cart_token: Some(trimmed_token.to_owned()),
            cart,
        },
    )
    .await
}

/// Quote all eligible shipping methods across registered [`ShippingCarrier`]s for an active cart.
///
/// Always queries cart metadata with a read-only `SELECT` and executes carrier rate quoting
/// strictly OUTSIDE any SQL transaction (`AGENTS.md` §3.4).
pub async fn quote_cart_shipping_rates(
    pool: &PgPool,
    cart_token: &str,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
) -> Result<Vec<ShippingRateOptionView>, GelyanError> {
    let (locale, minor_units, quotes) =
        quote_raw_shipping_rates_outside_tx(pool, cart_token, None, None, shipping_carriers)
            .await?;

    Ok(quotes
        .into_iter()
        .map(|q| {
            let amount_display = q
                .amount
                .display_for_locale_with_minor_units(&locale, minor_units);
            ShippingRateOptionView {
                carrier_code: q.carrier_code,
                method_code: q.method_code,
                carrier_title: q.carrier_title,
                method_title: q.method_title,
                description: q.description,
                amount: q.amount,
                amount_display,
                price_tax_included: q.price_tax_included,
                estimated_days_min: q.estimated_days_min,
                estimated_days_max: q.estimated_days_max,
                is_pickup_point: q.is_pickup_point,
                pickup_countries: q.pickup_countries,
            }
        })
        .collect())
}

/// Server-authoritative cart context read outside any SQL transaction for pick-up point search.
///
/// The parcel weight is ALWAYS computed from PostgreSQL cart lines and NEVER trusted from client
/// query parameters (`docs/specs/pickup-point-carriers.md §4`).
#[derive(Debug, Clone)]
pub struct CartPickupSearchContext {
    pub cart_id: Uuid,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    pub total_weight_grams: i64,
    pub has_physical_items: bool,
    pub destination_country: String,
    pub shipping_carrier_code: Option<String>,
    pub shipping_method_code: Option<String>,
    pub pickup_point_snapshot: Option<serde_json::Value>,
}

/// Load server-authoritative cart weight and scope strictly outside any SQL transaction.
pub async fn read_cart_pickup_search_context(
    pool: &PgPool,
    cart_token: &str,
) -> Result<CartPickupSearchContext, GelyanError> {
    let token_hash = hash_opaque_token(cart_token.trim());
    let header = sqlx::query!(
        r#"
        SELECT
            ca.id,
            ca.channel_id,
            ca.store_id,
            ca.status,
            ca.expires_at,
            ca.shipping_address,
            ca.shipping_carrier_code,
            ca.shipping_method_code,
            ca.pickup_point_snapshot,
            ch.default_country
        FROM carts ca
        JOIN channels ch ON ch.id = ca.channel_id
        WHERE ca.guest_token_hash = $1
        "#,
        token_hash,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: "cart".to_owned(),
    })?;

    if header.status == "converted" {
        return Err(GelyanError::Conflict {
            code: "cart_already_converted".to_owned(),
            message: "cart has already been converted into an order".to_owned(),
        });
    }
    if header.status != "active" || header.expires_at <= OffsetDateTime::now_utc() {
        return Err(GelyanError::Conflict {
            code: "cart_expired".to_owned(),
            message: "cart is expired or inactive".to_owned(),
        });
    }

    let lines = sqlx::query!(
        r#"
        SELECT ci.product_id, ci.qty, p.product_type, p.weight_grams
        FROM cart_items ci
        JOIN products p ON p.id = ci.product_id
        WHERE ci.cart_id = $1
          AND storefront_product_is_available(p.id, $2, $3)
        "#,
        header.id,
        header.channel_id,
        header.store_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut total_weight_grams: i64 = 0;
    let mut has_physical_items = false;
    for line in lines {
        let unit_weight =
            shipping_weight_grams(line.product_id, &line.product_type, line.weight_grams)?;
        if unit_weight > 0 {
            has_physical_items = true;
            let lw = round_currency(Decimal::from(unit_weight) * line.qty, 0);
            total_weight_grams =
                total_weight_grams.saturating_add(i64::try_from(lw).unwrap_or(i64::MAX));
        }
    }

    let picked = DestinationFields::pick(None, None, None, header.shipping_address.as_ref());
    let destination_country = picked
        .country
        .unwrap_or(header.default_country.trim())
        .to_ascii_uppercase();

    Ok(CartPickupSearchContext {
        cart_id: header.id,
        channel_id: header.channel_id,
        store_id: header.store_id,
        total_weight_grams,
        has_physical_items,
        destination_country,
        shipping_carrier_code: header.shipping_carrier_code,
        shipping_method_code: header.shipping_method_code,
        pickup_point_snapshot: header.pickup_point_snapshot,
    })
}

/// Select a shipping carrier + method on an active guest cart, persist it on `carts`,
/// and return the full EN 16931 recalculated cart (including shipping VAT).
pub async fn select_cart_shipping_method(
    pool: &PgPool,
    cart_token: &str,
    carrier_code: &str,
    method_code: &str,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    select_cart_shipping_method_with_pickup(
        pool,
        cart_token,
        carrier_code,
        method_code,
        None,
        None,
        None,
        shipping_carriers,
        cart_hooks,
    )
    .await
}

/// Select a shipping carrier + method, optionally binding a carrier pick-up point (`schema: 1`).
///
/// - Calling with `pickup_point_id` on a non-pickup method returns `422 pickup_point_not_expected`.
/// - Calling with `pickup_point_id` on a pickup method fetches the point via
///   [`ShippingCarrier::get_pickup_point`] strictly OUTSIDE any SQL transaction, verifies weight
///   and 7-day `Europe/Paris` closures, updates the cart destination country/postcode to the
///   point's address so destination VAT recalculates immediately, and stores the `schema: 1`
///   snapshot on `carts.pickup_point_snapshot`.
#[allow(clippy::too_many_arguments)]
pub async fn select_cart_shipping_method_with_pickup(
    pool: &PgPool,
    cart_token: &str,
    carrier_code: &str,
    method_code: &str,
    pickup_point_id: Option<&str>,
    pickup_country_code: Option<&str>,
    clock_override: Option<OffsetDateTime>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    select_cart_shipping_method_with_pickup_for_customer(
        pool,
        cart_token,
        carrier_code,
        method_code,
        pickup_point_id,
        pickup_country_code,
        clock_override,
        None,
        shipping_carriers,
        cart_hooks,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn select_cart_shipping_method_with_pickup_for_customer(
    pool: &PgPool,
    cart_token: &str,
    carrier_code: &str,
    method_code: &str,
    pickup_point_id: Option<&str>,
    pickup_country_code: Option<&str>,
    clock_override: Option<OffsetDateTime>,
    session_customer_id: Option<Uuid>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<CartWithToken, GelyanError> {
    let carrier_norm = carrier_code.trim();
    let method_norm = method_code.trim();
    if carrier_norm.is_empty() || method_norm.is_empty() {
        let mut fields = BTreeMap::new();
        if carrier_norm.is_empty() {
            fields.insert(
                "carrier_code".to_owned(),
                vec!["must not be empty".to_owned()],
            );
        }
        if method_norm.is_empty() {
            fields.insert(
                "method_code".to_owned(),
                vec!["must not be empty".to_owned()],
            );
        }
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "shipping carrier_code and method_code are required".to_owned(),
            fields,
        });
    }

    let trimmed_point_id = pickup_point_id.map(str::trim).filter(|s| !s.is_empty());
    let matched_carrier = shipping_carriers.iter().find(|c| c.code() == carrier_norm);
    let method_is_pickup =
        matched_carrier.is_some_and(|c| c.method_supports_pickup_points(method_norm));

    if trimmed_point_id.is_some() && !method_is_pickup {
        let mut fields = BTreeMap::new();
        fields.insert(
            "pickup_point_id".to_owned(),
            vec!["pick-up point is not supported for this shipping method".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "pickup_point_not_expected".to_owned(),
            message: "pickup_point_id is only allowed for pick-up point shipping methods"
                .to_owned(),
            fields,
        });
    }

    let token_hash = hash_opaque_token(cart_token.trim());
    let (mut tx, (shipping_res, relay_dest_patch)) =
        begin_with_fresh_quote(pool, &token_hash, move || async move {
            let quoted: (ShippingResolution, Option<(String, String)>) =
                if let Some(point_id) = trimmed_point_id {
                    let carrier = matched_carrier.ok_or_else(|| GelyanError::Validation {
                        code: "invalid_shipping_method".to_owned(),
                        message: format!(
                            "shipping method '{carrier_norm}/{method_norm}' is not available for this cart"
                        ),
                        fields: BTreeMap::new(),
                    })?;
                    let search_ctx = read_cart_pickup_search_context(pool, cart_token).await?;
                    if !search_ctx.has_physical_items {
                        return Err(GelyanError::Validation {
                            code: "pickup_point_not_expected".to_owned(),
                            message: "virtual carts do not require a pick-up point".to_owned(),
                            fields: BTreeMap::new(),
                        });
                    }
                    let lookup_country = pickup_country_code
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_ascii_uppercase)
                        .unwrap_or_else(|| search_ctx.destination_country.clone());

                    // The settings the proof below is obtained under, read first: a change during the call
                    // leaves an older version, which then never earns the outage tolerance (P14C-001).
                    let contract_version = crate::pickup::pickup_contract_version(
                        pool,
                        carrier.pickup_config_module_id(),
                        search_ctx.channel_id,
                        search_ctx.store_id,
                    )
                    .await?;
                    // Fetch point from carrier strictly OUTSIDE any SQL transaction.
                    let point_opt = match carrier
                        .get_pickup_point(
                            search_ctx.channel_id,
                            search_ctx.store_id,
                            method_norm,
                            &lookup_country,
                            point_id,
                            search_ctx.total_weight_grams,
                        )
                        .await
                    {
                        Ok(p) => p,
                        Err(err) => {
                            return match classify_carrier_error(&err) {
                                Some(CarrierErrorCategory::Rejected) => Err(GelyanError::Validation {
                                    code: "pickup_point_unavailable".to_owned(),
                                    message: "the requested pick-up point is not available".to_owned(),
                                    fields: BTreeMap::from([(
                                        "pickup_point_id".to_owned(),
                                        vec!["ce point relais n'est pas disponible".to_owned()],
                                    )]),
                                }),
                                Some(
                                    CarrierErrorCategory::Unavailable | CarrierErrorCategory::Misconfigured,
                                )
                                | None => Err(GelyanError::ServiceUnavailableCode {
                                    code: "pickup_search_unavailable".to_owned(),
                                    message: "pick-up point service is temporarily unavailable".to_owned(),
                                }),
                            };
                        }
                    };

                    let now = clock_override.unwrap_or_else(OffsetDateTime::now_utc);
                    let today_paris = today_in_paris(now);

                    let Some(point) = point_opt else {
                        return Err(GelyanError::Validation {
                            code: "pickup_point_unavailable".to_owned(),
                            message: "the requested pick-up point was not found or is inactive".to_owned(),
                            fields: BTreeMap::from([(
                                "pickup_point_id".to_owned(),
                                vec!["ce point relais n'est plus disponible".to_owned()],
                            )]),
                        });
                    };

                    if point.country_code != lookup_country
                        || point
                            .max_weight_grams
                            .is_some_and(|max_w| search_ctx.total_weight_grams > max_w)
                        || is_closed_for_next_7_days(&point.closures, today_paris)
                    {
                        return Err(GelyanError::Validation {
                            code: "pickup_point_unavailable".to_owned(),
                            message: "the selected pick-up point cannot accept this parcel right now"
                                .to_owned(),
                            fields: BTreeMap::from([(
                                "pickup_point_id".to_owned(),
                                vec![
                                    "ce point relais ne peut pas recevoir ce colis actuellement".to_owned(),
                                ],
                            )]),
                        });
                    }

                    let snapshot = PickupPointSnapshot::from_pickup_point(&point, now, Some(now))
                        .with_checked_weight(search_ctx.total_weight_grams)
                        .with_contract_version(contract_version);
                    let base_res = resolve_selected_shipping_outside_tx(
                        pool,
                        cart_token,
                        Some(&point.country_code),
                        Some(&point.postcode),
                        Some((carrier_norm, method_norm)),
                        shipping_carriers,
                    )
                    .await?;

                    match base_res {
                        ShippingResolution::Selected(quote) => (
                            ShippingResolution::SelectedWithPickup(quote, Box::new(snapshot)),
                            Some((point.country_code, point.postcode)),
                        ),
                        _ => {
                            return Err(GelyanError::Validation {
                                code: "pickup_point_unavailable".to_owned(),
                                message: "shipping method is not eligible for the selected pick-up point"
                                    .to_owned(),
                                fields: BTreeMap::new(),
                            });
                        }
                    }
                } else {
                    let res = resolve_selected_shipping_outside_tx(
                        pool,
                        cart_token,
                        None,
                        None,
                        Some((carrier_norm, method_norm)),
                        shipping_carriers,
                    )
                    .await?;
                    (res, None)
                };
            Ok(quoted)
        })
        .await?;
    let cart_id = lock_active_cart_by_token(&mut tx, &token_hash).await?;

    if let Some((ref country, ref postcode)) = relay_dest_patch {
        let (norm_country, _) =
            validate_active_country_tx(&mut tx, country, "pickup_point.country_code").await?;
        let dest_patch = json!({
            "country_code": norm_country,
            "postcode": postcode,
        });
        sqlx::query!(
            r#"
            UPDATE carts
            SET shipping_address = (COALESCE(shipping_address, '{}'::jsonb) - 'region') || $2,
                updated_at = now()
            WHERE id = $1
            "#,
            cart_id,
            dest_patch,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    let (cart, _) = recalculate_cart_tx_for_customer(
        &mut tx,
        cart_id,
        relay_dest_patch.as_ref().map(|(c, _)| c.as_str()),
        None,
        relay_dest_patch.as_ref().map(|(_, p)| p.as_str()),
        false,
        false,
        &shipping_res,
        cart_hooks,
        session_customer_id,
    )
    .await?;
    tx.commit().await.map_err(db_err)?;

    Ok(CartWithToken {
        cart_token: Some(cart_token.trim().to_owned()),
        cart,
    })
}

#[derive(Debug, Clone)]
enum CartShippingProjection<'a> {
    Current {
        dest_country_override: Option<&'a str>,
        dest_postcode_override: Option<&'a str>,
    },
    Destination {
        country_code: &'a str,
        postcode: Option<&'a str>,
    },
    AddItem {
        product_id: Uuid,
        qty: Decimal,
        custom_options: &'a serde_json::Value,
    },
    UpdateItem {
        item_id: Uuid,
        qty: Decimal,
    },
    RemoveItem {
        item_id: Uuid,
    },
}

async fn quote_raw_shipping_rates_outside_tx(
    pool: &PgPool,
    cart_token: &str,
    dest_country_override: Option<&str>,
    dest_postcode_override: Option<&str>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
) -> Result<(String, u32, Vec<ShippingRateQuote>), GelyanError> {
    quote_raw_shipping_rates_projected_outside_tx(
        pool,
        cart_token,
        CartShippingProjection::Current {
            dest_country_override,
            dest_postcode_override,
        },
        shipping_carriers,
    )
    .await
    .map(|(locale, minor_units, quotes, _)| (locale, minor_units, quotes))
}

async fn quote_raw_shipping_rates_projected_outside_tx(
    pool: &PgPool,
    cart_token: &str,
    projection: CartShippingProjection<'_>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
) -> Result<(String, u32, Vec<ShippingRateQuote>, i64), GelyanError> {
    let token_hash = hash_opaque_token(cart_token.trim());
    let header = sqlx::query!(
        r#"
        SELECT
            ca.id,
            ca.channel_id,
            ca.store_id,
            ca.status,
            ca.expires_at,
            ca.currency_code,
            ca.shipping_address,
            s.locale AS store_locale,
            ch.default_country,
            ch.default_tax_included,
            cur.minor_units
        FROM carts ca
        JOIN stores s ON s.id = ca.store_id
        JOIN channels ch ON ch.id = ca.channel_id
        JOIN currencies cur ON cur.code = ca.currency_code
        WHERE ca.guest_token_hash = $1
        "#,
        token_hash,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: "cart".to_owned(),
    })?;

    if header.status != "active" || header.expires_at <= OffsetDateTime::now_utc() {
        return Err(GelyanError::Conflict {
            code: "cart_expired".to_owned(),
            message: "cart is expired or inactive".to_owned(),
        });
    }

    let (dest_country_override, dest_postcode_override) = match &projection {
        CartShippingProjection::Current {
            dest_country_override,
            dest_postcode_override,
        } => (*dest_country_override, *dest_postcode_override),
        CartShippingProjection::Destination {
            country_code,
            postcode,
        } => (Some(*country_code), *postcode),
        CartShippingProjection::AddItem { .. }
        | CartShippingProjection::UpdateItem { .. }
        | CartShippingProjection::RemoveItem { .. } => (None, None),
    };

    // `m7`: country and postcode always come from ONE address (explicit override OR saved cart
    // destination), never one field from each.
    let picked = DestinationFields::pick(
        dest_country_override,
        None,
        dest_postcode_override,
        header.shipping_address.as_ref(),
    );
    let dest_country = picked
        .country
        .unwrap_or(header.default_country.trim())
        .to_ascii_uppercase();
    let dest_postcode = picked.postcode.map(str::to_owned);

    let country_flags = sqlx::query!(
        "SELECT eu_member, is_eu_vat_territory FROM countries WHERE code = $1 AND is_active = TRUE",
        dest_country.as_str(),
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let (dest_eu_member, dest_is_eu_vat_territory) = match country_flags {
        Some(row) => {
            let territory = resolve_vat_territory(
                &dest_country,
                dest_postcode.as_deref().unwrap_or(""),
                true,
                row.is_eu_vat_territory,
            );
            (row.eu_member, territory.is_inside_eu_vat())
        }
        None => (false, false),
    };

    let currency = parse_currency(&header.currency_code)?;
    let minor_units = header.minor_units as u32;

    if shipping_carriers.is_empty() {
        return Ok((header.store_locale, minor_units, Vec::new(), 0));
    }

    // Load active cart lines read-only so we always compute FRESH merchandise subtotals from
    // live `product_prices` + active `product_promotions` (never stale `carts.subtotal_*`, `m9`).
    let existing_lines = sqlx::query!(
        r#"
        SELECT
            ci.id,
            ci.product_id,
            ci.qty,
            ci.custom_options,
            p.product_type,
            p.weight_grams
        FROM cart_items ci
        JOIN products p ON p.id = ci.product_id
        WHERE ci.cart_id = $1
          AND storefront_product_is_available(p.id, $2, $3)
        "#,
        header.id,
        header.channel_id,
        header.store_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    struct ProjectedLine {
        product_id: Uuid,
        qty: Decimal,
        weight_grams: i32,
    }

    let existing_lines = existing_lines
        .into_iter()
        .map(|row| {
            let weight =
                shipping_weight_grams(row.product_id, &row.product_type, row.weight_grams)?;
            Ok((row.id, row.product_id, row.qty, row.custom_options, weight))
        })
        .collect::<Result<Vec<_>, GelyanError>>()?;

    let mut projected_lines: Vec<ProjectedLine> = Vec::with_capacity(existing_lines.len() + 1);
    match &projection {
        CartShippingProjection::Current { .. } | CartShippingProjection::Destination { .. } => {
            for (_, product_id, qty, _, weight_grams) in existing_lines {
                projected_lines.push(ProjectedLine {
                    product_id,
                    qty,
                    weight_grams,
                });
            }
        }
        CartShippingProjection::UpdateItem { item_id, qty } => {
            for (id, product_id, row_qty, _, weight_grams) in existing_lines {
                projected_lines.push(ProjectedLine {
                    product_id,
                    qty: if id == *item_id { *qty } else { row_qty },
                    weight_grams,
                });
            }
        }
        CartShippingProjection::RemoveItem { item_id } => {
            for (id, product_id, qty, _, weight_grams) in existing_lines {
                if id != *item_id {
                    projected_lines.push(ProjectedLine {
                        product_id,
                        qty,
                        weight_grams,
                    });
                }
            }
        }
        CartShippingProjection::AddItem {
            product_id: added_product_id,
            qty: added_qty,
            custom_options,
        } => {
            let mut merged = false;
            for (_, product_id, qty, row_options, weight_grams) in existing_lines {
                if !merged && product_id == *added_product_id && row_options == **custom_options {
                    merged = true;
                    projected_lines.push(ProjectedLine {
                        product_id,
                        qty: qty + *added_qty,
                        weight_grams,
                    });
                } else {
                    projected_lines.push(ProjectedLine {
                        product_id,
                        qty,
                        weight_grams,
                    });
                }
            }
            if !merged {
                let added = sqlx::query!(
                    r#"
                    SELECT p.product_type, p.weight_grams
                    FROM products p
                    WHERE p.id = $1
                      AND storefront_product_is_available(p.id, $2, $3)
                    "#,
                    *added_product_id,
                    header.channel_id,
                    header.store_id,
                )
                .fetch_optional(pool)
                .await
                .map_err(db_err)?;

                if let Some(row) = added {
                    projected_lines.push(ProjectedLine {
                        product_id: *added_product_id,
                        qty: *added_qty,
                        weight_grams: shipping_weight_grams(
                            *added_product_id,
                            &row.product_type,
                            row.weight_grams,
                        )?,
                    });
                }
            }
        }
    }

    if !projected_lines.iter().any(|line| line.weight_grams > 0) {
        return Ok((header.store_locale, minor_units, Vec::new(), 0));
    }

    let mut total_weight_grams: i64 = 0;
    let mut subtotal = QuotedSubtotal::default();

    for line in &projected_lines {
        let line_weight = round_currency(Decimal::from(line.weight_grams) * line.qty, 0);
        let line_weight_i64 = i64::try_from(line_weight).unwrap_or(i64::MAX);
        total_weight_grams = total_weight_grams.saturating_add(line_weight_i64);

        let base_price = sqlx::query!(
            r#"
            SELECT price, tax_included
            FROM product_prices
            WHERE product_id = $1
              AND channel_id = $2
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND min_qty <= $4
              AND valid_period @> cart_offer_clock()
            ORDER BY price ASC, min_qty DESC, updated_at DESC
            LIMIT 1
            "#,
            line.product_id,
            header.channel_id,
            header.currency_code.trim(),
            line.qty,
        )
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;

        let Some(base) = base_price else {
            continue;
        };

        let promo_price = sqlx::query!(
            r#"
            SELECT promotional_price, tax_included
            FROM product_promotions
            WHERE product_id = $1
              AND channel_id = $2
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND valid_period @> cart_offer_clock()
            ORDER BY promotional_price ASC
            LIMIT 1
            "#,
            line.product_id,
            header.channel_id,
            header.currency_code.trim(),
        )
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;

        let (unit_price, price_tax_included) = quoted_unit_price(
            (base.price, base.tax_included),
            promo_price.map(|promo| (promo.promotional_price, promo.tax_included)),
        );
        subtotal.add(
            round_currency(unit_price * line.qty, minor_units),
            price_tax_included,
        );
    }
    let subtotal = subtotal.on_channel_basis(header.default_tax_included, minor_units);

    let req = ShippingRateRequest {
        channel_id: header.channel_id,
        store_id: header.store_id,
        store_locale: header.store_locale.clone(),
        destination_country: dest_country,
        destination_postcode: dest_postcode,
        destination_is_eu_member: dest_eu_member,
        destination_is_eu_vat_territory: dest_is_eu_vat_territory,
        currency,
        currency_minor_units: minor_units,
        subtotal_excl_tax: subtotal.excl,
        subtotal_incl_tax: subtotal.incl,
        total_weight_grams,
        item_count: projected_lines.len(),
        channel_tax_included: header.default_tax_included,
    };

    let mut quotes = Vec::new();
    for carrier in shipping_carriers {
        if carrier
            .is_enabled_for_scope(header.channel_id, header.store_id)
            .await?
        {
            quotes.extend(carrier.quote_rates(&req).await?);
        }
    }

    Ok((header.store_locale, minor_units, quotes, total_weight_grams))
}

/// Price of one unit in the subtotal carriers are asked to quote, with whether it includes tax. A
/// catalogue promotion only replaces a base price recorded on the same tax basis. The cart and the
/// price history share it: a price ordered with a delivery is a price the history can prove
/// (review P14I-068).
pub(crate) fn quoted_unit_price(
    base: (Decimal, bool),
    promotion: Option<(Decimal, bool)>,
) -> (Decimal, bool) {
    match promotion {
        Some((amount, included)) if included == base.1 && amount < base.0 => (amount, included),
        _ => base,
    }
}

/// Subtotals carriers are asked to quote, each line on the tax basis of its recorded price.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) struct QuotedSubtotal {
    pub excl: Decimal,
    pub incl: Decimal,
}

impl QuotedSubtotal {
    pub fn add(&mut self, line_total: Decimal, tax_included: bool) {
        if tax_included {
            self.incl += line_total;
        } else {
            self.excl += line_total;
        }
    }

    /// The subtotal on the basis of the channel is never empty: when every price of the cart is
    /// recorded on the other basis, it takes that one.
    #[must_use]
    pub fn on_channel_basis(mut self, channel_tax_included: bool, minor_units: u32) -> Self {
        if channel_tax_included && self.incl == Decimal::ZERO {
            self.incl = self.excl;
        } else if !channel_tax_included && self.excl == Decimal::ZERO {
            self.excl = self.incl;
        }
        Self {
            excl: round_currency(self.excl, minor_units),
            incl: round_currency(self.incl, minor_units),
        }
    }
}

/// Resolve the selected shipping quote strictly OUTSIDE any SQL transaction.
///
/// - When `explicit_selection` is `Some((carrier, method))`, rejects with `422` if not offered.
/// - When `explicit_selection` is `None`, reads the cart's saved `(shipping_carrier_code, shipping_method_code)`;
///   returns `ShippingResolution::Cleared` if no longer offered (e.g. cart dropped below free-shipping threshold).
pub(crate) async fn resolve_selected_shipping_outside_tx(
    pool: &PgPool,
    cart_token: &str,
    dest_country_override: Option<&str>,
    dest_postcode_override: Option<&str>,
    explicit_selection: Option<(&str, &str)>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
) -> Result<ShippingResolution, GelyanError> {
    resolve_selected_shipping_projected_outside_tx(
        pool,
        cart_token,
        CartShippingProjection::Current {
            dest_country_override,
            dest_postcode_override,
        },
        explicit_selection,
        shipping_carriers,
    )
    .await
}

/// Same as [`resolve_selected_shipping_outside_tx`], also returning the cart weight (grams) the
/// returned quote was computed for, so PlaceOrder Phase 1 can refuse a quote whose weight band no
/// longer matches the locked cart (P14B-005). `None` when no quote was computed.
pub(crate) async fn resolve_selected_shipping_with_basis_outside_tx(
    pool: &PgPool,
    cart_token: &str,
    dest_country_override: Option<&str>,
    dest_postcode_override: Option<&str>,
    explicit_selection: Option<(&str, &str)>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
) -> Result<(ShippingResolution, Option<i64>), GelyanError> {
    resolve_selected_shipping_projected_with_basis_outside_tx(
        pool,
        cart_token,
        CartShippingProjection::Current {
            dest_country_override,
            dest_postcode_override,
        },
        explicit_selection,
        shipping_carriers,
    )
    .await
}

async fn resolve_selected_shipping_projected_outside_tx(
    pool: &PgPool,
    cart_token: &str,
    projection: CartShippingProjection<'_>,
    explicit_selection: Option<(&str, &str)>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
) -> Result<ShippingResolution, GelyanError> {
    resolve_selected_shipping_projected_with_basis_outside_tx(
        pool,
        cart_token,
        projection,
        explicit_selection,
        shipping_carriers,
    )
    .await
    .map(|(res, _)| res)
}

async fn resolve_selected_shipping_projected_with_basis_outside_tx(
    pool: &PgPool,
    cart_token: &str,
    projection: CartShippingProjection<'_>,
    explicit_selection: Option<(&str, &str)>,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
) -> Result<(ShippingResolution, Option<i64>), GelyanError> {
    if shipping_carriers.is_empty() {
        if explicit_selection.is_some() {
            return Err(GelyanError::Validation {
                code: "invalid_shipping_method".to_owned(),
                message: "no shipping carriers are configured".to_owned(),
                fields: BTreeMap::from([(
                    "shipping_carrier_code".to_owned(),
                    vec!["no shipping carriers available".to_owned()],
                )]),
            });
        }
        return Ok((ShippingResolution::Unchanged, None));
    }

    let token_hash = hash_opaque_token(cart_token.trim());
    let saved = sqlx::query!(
        r#"
        SELECT shipping_carrier_code, shipping_method_code
        FROM carts
        WHERE guest_token_hash = $1
          AND status = 'active'
          AND expires_at > now()
        "#,
        token_hash,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let (target_carrier, target_method, is_explicit) = match explicit_selection {
        Some((c, m)) => (c.trim().to_owned(), m.trim().to_owned(), true),
        None => match saved {
            Some(row) => match (row.shipping_carrier_code, row.shipping_method_code) {
                (Some(c), Some(m)) if !c.trim().is_empty() && !m.trim().is_empty() => {
                    (c.trim().to_owned(), m.trim().to_owned(), false)
                }
                _ => return Ok((ShippingResolution::Cleared, None)),
            },
            None => return Ok((ShippingResolution::Unchanged, None)),
        },
    };

    let (_, _, quotes, quoted_weight) = quote_raw_shipping_rates_projected_outside_tx(
        pool,
        cart_token,
        projection,
        shipping_carriers,
    )
    .await?;

    if let Some(found) = quotes
        .into_iter()
        .find(|q| q.carrier_code == target_carrier && q.method_code == target_method)
    {
        Ok((ShippingResolution::Selected(found), Some(quoted_weight)))
    } else if is_explicit {
        Err(GelyanError::Validation {
            code: "invalid_shipping_method".to_owned(),
            message: format!(
                "shipping method '{target_carrier}/{target_method}' is not available for this cart"
            ),
            fields: BTreeMap::from([(
                "shipping_method_code".to_owned(),
                vec![
                    "selected shipping method is not eligible for current cart/destination"
                        .to_owned(),
                ],
            )]),
        })
    } else {
        Ok((ShippingResolution::Cleared, Some(quoted_weight)))
    }
}

/// Quotes of one cart before its writer gives up and asks the shopper to refresh.
const QUOTE_ATTEMPTS: usize = 3;

/// Quotes the cart's shipping outside any transaction (carriers may call their API), then opens
/// the transaction that writes the cart and locks it. A writer that committed on the cart in
/// between (a method chosen, a line added, a new destination) makes the quote stale: every
/// committed cart writer rewrites the `carts` row, so its `xmin` tells. The quote is then taken
/// again, at most [`QUOTE_ATTEMPTS`] times, before a `cart_changed` conflict.
async fn begin_with_fresh_quote<'p, T, F, Fut>(
    pool: &'p PgPool,
    token_hash: &[u8],
    mut quote: F,
) -> Result<(Transaction<'p, Postgres>, T), GelyanError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, GelyanError>>,
{
    const VERSION: &str = "SELECT xmin::text FROM carts WHERE guest_token_hash = $1";
    const LOCKED_VERSION: &str =
        "SELECT xmin::text FROM carts WHERE guest_token_hash = $1 FOR UPDATE";
    for _ in 0..QUOTE_ATTEMPTS {
        let seen: Option<String> = sqlx::query_scalar(VERSION)
            .bind(token_hash)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
        let quoted = quote().await?;
        let mut tx = pool.begin().await.map_err(db_err)?;
        // The price history comes before the cart, as in every writer (P1.4i, decision 16).
        crate::offers::share_cart_channel(&mut tx, token_hash).await?;
        let locked: Option<String> = sqlx::query_scalar(LOCKED_VERSION)
            .bind(token_hash)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
        if locked == seen {
            return Ok((tx, quoted));
        }
        tx.rollback().await.map_err(db_err)?;
    }
    Err(GelyanError::Conflict {
        code: "cart_changed".to_owned(),
        message: "the cart kept changing while its shipping was quoted; refresh it".to_owned(),
    })
}

pub(crate) async fn lock_active_cart_by_token(
    tx: &mut Transaction<'_, Postgres>,
    token_hash: &[u8],
) -> Result<Uuid, GelyanError> {
    // The price history comes before the cart, as in every writer (P1.4i, decision 16).
    crate::offers::share_cart_channel(tx, token_hash).await?;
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
    pub store_base_url: String,
    pub currency_code: CurrencyCode,
    pub base_currency_code: CurrencyCode,
    pub currency_minor_units: u32,
    pub shipping_carrier_code: Option<String>,
    pub shipping_method_code: Option<String>,
    pub shipping_description: Option<String>,
    pub total_weight_grams: i64,
    pub extension_data: serde_json::Value,
    pub items_meta: Vec<CartItemMeta>,
    pub shipping_vat_group: Option<ResolvedTaxRate>,
    pub sale_tax_context: serde_json::Value,
    pub calculation: CartCalculationOutput,
    /// Effective EU VAT country of the destination (`MC` -> `FR`, `GB BT*` -> `XI`), or `None`
    /// outside the EU VAT territory (DOM, COM, Åland, excluded postal zones, non-EU). Persisted on
    /// `orders.vat_destination_country` so the OSS counter never re-derives territories in SQL
    /// (review Lot C, `S1`).
    pub vat_destination_country: Option<String>,
    /// Final coupon code retained on the cart after recalculation (`None` if none or auto-removed).
    pub coupon_code: Option<String>,
    /// Whether a previously stored coupon code was automatically cleared during recalculation.
    pub coupon_auto_removed: bool,
    /// Whether the coupon was cleared specifically because its usage limit was reached.
    pub coupon_exhausted: bool,
    /// Frozen list of applied cart price rules for `orders.applied_rules_snapshot`.
    pub applied_rules: Vec<AppliedRuleSnapshot>,
    /// Usage targets for `PlaceOrder` Phase 1 counter/coupon locking.
    pub usage_targets: Vec<AppliedRuleUsageTarget>,
    /// Instant the promotions were evaluated at, read after the locks.
    pub evaluated_at: OffsetDateTime,
    /// An offer the shopper asked for, or an automatic one, has no proven reference price yet.
    pub unresolved_announcement: bool,
    /// First scheduled price change of the products under an announced reduction.
    pub references_valid_until: Option<OffsetDateTime>,
}

/// Shipping weight of one unit (`m17`): `virtual` / `downloadable` products weigh 0 g; an active
/// physical product MUST carry `weight_grams > 0` (enforced on Admin create / update). Legacy rows
/// without a weight fail closed instead of silently weighing 0 g and landing in the cheapest
/// weight band.
fn shipping_weight_grams(
    product_id: Uuid,
    product_type: &str,
    weight_grams: Option<i32>,
) -> Result<i32, GelyanError> {
    if !product_requires_shipping(product_type) {
        return Ok(0);
    }
    match weight_grams {
        Some(w) if w > 0 => Ok(w),
        _ => {
            tracing::warn!(
                %product_id,
                "active physical product has no positive weight_grams; shipping cannot be quoted"
            );
            Err(GelyanError::Conflict {
                code: "product_weight_missing".to_owned(),
                message: format!(
                    "product {product_id} has no shipping weight; the merchant must set weight_grams"
                ),
            })
        }
    }
}

/// Physical goods need a shipping method; `virtual` / `downloadable` products do not.
pub(crate) fn product_requires_shipping(product_type: &str) -> bool {
    !matches!(product_type, "virtual" | "downloadable" | "configurable")
}

/// Opaque mark of the quoted prices: it changes with any line price, quantity, rule, code, label,
/// share or frozen reference, even when the total stays the same.
fn pricing_revision(items: &[CartItemView], rules: &[AppliedRuleSnapshot]) -> String {
    let mut hasher = Sha256::new();
    for item in items.iter().filter(|item| item.is_available) {
        for part in [
            item.id.to_string(),
            item.product_id.to_string(),
            item.qty.clone(),
            item.unit_price_incl_tax_display.clone(),
        ] {
            hasher.update(part.as_bytes());
            hasher.update([0]);
        }
    }
    for rule in rules {
        hasher.update(rule.rule_id.as_bytes());
        hasher.update(rule.coupon_code.as_deref().unwrap_or_default().as_bytes());
        hasher.update([0]);
        hasher.update(rule.label.as_bytes());
        hasher.update([0]);
        hasher.update(rule.discount_amount_display.as_bytes());
        hasher.update([0]);
        for share in &rule.line_shares {
            hasher.update(share.item_id.as_bytes());
            hasher.update(share.amount.amount.normalize().serialize());
            if let Some(reference) = &share.reference {
                hasher.update(reference.launch_id.as_bytes());
            }
        }
    }
    URL_SAFE_NO_PAD.encode(hasher.finalize())
}

/// Storefront-facing finishing pass, run OUTSIDE any SQL transaction by every `*_with_services`
/// entry point:
/// - each available line gets the product's EU Omnibus reference (same evaluation as the product page).
async fn finalize_cart_for_storefront(
    pool: &PgPool,
    mut out: CartWithToken,
) -> Result<CartWithToken, GelyanError> {
    let cart = &mut out.cart;
    if cart.items.iter().any(|item| item.is_available) {
        let locale = sqlx::query_scalar!("SELECT locale FROM stores WHERE id = $1", cart.store_id)
            .fetch_one(pool)
            .await
            .map_err(db_err)?;
        let eval_ts = OffsetDateTime::now_utc();
        // The cart prices of the price history for every line at once: a fixed number of reads,
        // whatever the number of lines on sale (review P14I-021).
        let mut products: Vec<Uuid> = cart
            .items
            .iter()
            .filter(|item| item.is_available)
            .map(|item| item.product_id)
            .collect();
        products.sort_unstable();
        products.dedup();
        let mut conn = pool.acquire().await.map_err(db_err)?;
        // Only the lines on a catalogue promotion compare against the cart prices.
        let on_sale: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT product_id FROM offered_promotions
             WHERE product_id = ANY($1) AND channel_id = $2 AND currency_code = $3
               AND customer_group_id IS NULL AND valid_period @> $4::timestamptz",
        )
        .bind(&products)
        .bind(cart.channel_id)
        .bind(cart.currency_code.as_str())
        .bind(eval_ts)
        .fetch_all(&mut *conn)
        .await
        .map_err(db_err)?;
        let carts = if on_sale.is_empty() {
            BTreeMap::new()
        } else {
            crate::offers::catalogue_cart_prices(
                &mut conn,
                cart.channel_id,
                cart.currency_code.as_str(),
                &on_sale,
                eval_ts,
            )
            .await?
        };
        drop(conn);
        for item in cart.items.iter_mut().filter(|item| item.is_available) {
            item.omnibus = compute_omnibus_reference_with_carts(
                pool,
                item.product_id,
                cart.channel_id,
                cart.currency_code,
                eval_ts,
                &locale,
                Some(&carts),
            )
            .await?
            .filter(|view| view.current_price == item.unit_price_incl_tax);
        }
    }
    Ok(out)
}

pub(crate) struct CartItemMeta {
    pub cart_item_id: Uuid,
    pub product_id: Uuid,
    pub parent_product_id: Option<Uuid>,
    pub parent_name: Option<String>,
    pub parent_path: Option<String>,
    pub selected_options: Vec<SelectedVariantOption>,
    pub variant_snapshot: Option<VariantOrderSnapshot>,
    pub product_type: String,
    pub sku: String,
    pub product_name: String,
    pub slug: String,
    pub qty: Decimal,
    pub is_available: bool,
    pub custom_options: serde_json::Value,
    pub is_withdrawal_excluded: bool,
    pub withdrawal_exclusion_reason: Option<String>,
    pub image_key: Option<String>,
}

#[derive(Debug)]
pub(crate) struct VariantOrderSnapshot {
    pub parent_sku: String,
    pub effective_gpsr: serde_json::Value,
}

#[derive(Deserialize)]
struct StoredVariantOption {
    attribute_code: String,
    attribute_label_i18n: serde_json::Value,
    option_code: String,
    option_label_i18n: serde_json::Value,
    swatch_type: String,
    swatch_value: Option<String>,
}

impl StoredVariantOption {
    fn localized(self, locale: &str) -> SelectedVariantOption {
        SelectedVariantOption {
            attribute_label: pick_i18n_label(
                &self.attribute_label_i18n,
                locale,
                &self.attribute_code,
            ),
            option_label: pick_i18n_label(&self.option_label_i18n, locale, &self.option_code),
            attribute_code: self.attribute_code,
            option_code: self.option_code,
            swatch_type: self.swatch_type,
            swatch_value: self.swatch_value,
        }
    }
}

fn pick_i18n_label(raw: &serde_json::Value, locale: &str, fallback: &str) -> String {
    if let Some(map) = raw.as_object() {
        if let Some(s) = map.get(locale).and_then(|v| v.as_str()) {
            return s.to_owned();
        }
        if let Some(prefix) = locale.split('-').next()
            && let Some(s) = map.get(prefix).and_then(|v| v.as_str())
        {
            return s.to_owned();
        }
        if let Some(s) = map
            .get(gelyan_types::DEFAULT_DISPLAY_LOCALE)
            .and_then(|v| v.as_str())
        {
            return s.to_owned();
        }
        if let Some(s) = map.values().find_map(|v| v.as_str()) {
            return s.to_owned();
        }
    }
    fallback.to_owned()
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
    shipping_resolution: &ShippingResolution,
    cart_hooks: &[Arc<dyn CartHook>],
) -> Result<(CartView, RecalculatedCartContext), GelyanError> {
    recalculate_cart_tx_for_customer(
        tx,
        cart_id,
        dest_country_override,
        dest_region_override,
        dest_postcode_override,
        buyer_vat_validated,
        strict_availability,
        shipping_resolution,
        cart_hooks,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn recalculate_cart_tx_for_customer(
    tx: &mut Transaction<'_, Postgres>,
    cart_id: Uuid,
    dest_country_override: Option<&str>,
    dest_region_override: Option<&str>,
    dest_postcode_override: Option<&str>,
    buyer_vat_validated: bool,
    strict_availability: bool,
    shipping_resolution: &ShippingResolution,
    cart_hooks: &[Arc<dyn CartHook>],
    customer_id_override: Option<Uuid>,
) -> Result<(CartView, RecalculatedCartContext), GelyanError> {
    recalculate_cart_tx_for_customer_with_clock(
        tx,
        cart_id,
        dest_country_override,
        dest_region_override,
        dest_postcode_override,
        buyer_vat_validated,
        strict_availability,
        shipping_resolution,
        cart_hooks,
        customer_id_override,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn recalculate_cart_tx_for_customer_with_clock(
    tx: &mut Transaction<'_, Postgres>,
    cart_id: Uuid,
    dest_country_override: Option<&str>,
    dest_region_override: Option<&str>,
    dest_postcode_override: Option<&str>,
    buyer_vat_validated: bool,
    strict_availability: bool,
    shipping_resolution: &ShippingResolution,
    cart_hooks: &[Arc<dyn CartHook>],
    customer_id_override: Option<Uuid>,
    clock_override: Option<OffsetDateTime>,
) -> Result<(CartView, RecalculatedCartContext), GelyanError> {
    let header = sqlx::query!(
        r#"
        SELECT
            ca.id,
            ca.channel_id,
            ca.store_id,
            ca.customer_id,
            ca.coupon_code,
            s.locale AS store_locale,
            s.base_url AS store_base_url,
            ca.status,
            ca.currency_code,
            ca.shipping_address,
            ca.shipping_carrier_code,
            ca.shipping_method_code,
            ca.pickup_point_snapshot,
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
            cart_offer_clock() AS "eval_now!"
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

    // `m7`: the VAT destination `(country, region, postcode)` is read from ONE address — the
    // explicit checkout destination when given, otherwise the saved cart destination — so a
    // region / postcode of one address is never paired with the country of another.
    let picked = DestinationFields::pick(
        dest_country_override,
        dest_region_override,
        dest_postcode_override,
        header.shipping_address.as_ref(),
    );
    let has_explicit_destination = picked.country.is_some();
    let raw_dest_country = picked.country.unwrap_or(origin_country.as_str());
    let (dest_country, dest_is_eu_vat) =
        validate_active_country_tx(tx, raw_dest_country, "shipping_address.country_code").await?;

    let dest_region = picked.region.unwrap_or("");
    let dest_postcode_opt = picked.postcode.map(str::to_owned);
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

    let swatch_settings =
        load_store_swatch_settings_tx(tx, header.channel_id, header.store_id).await?;

    // Load cart items deterministically ordered by (created_at, id), checking product availability.
    let item_rows = sqlx::query!(
        r#"
        SELECT
            ci.id,
            ci.product_id,
            ci.qty,
            ci.custom_options,
            p.product_type,
            p.weight_grams,
            p.parent_id,
            storefront_product_is_available(p.id, $3, $2) AS "is_available!",
            p.sku,
            p.tax_class_id,
            p.is_withdrawal_excluded,
            p.withdrawal_exclusion_reason,
            COALESCE(pt.name, par_pt.name, p.sku) AS "product_name!",
            COALESCE(pt.slug, par_pt.slug, '') AS "slug!",
            media.storage_key AS "image_key?",
            COALESCE(par_pt.name, par.sku) AS "parent_name?",
            par_ra.path AS "parent_path?",
            par.sku AS "parent_sku?",
            jsonb_build_object(
                'manufacturer', COALESCE(p.gpsr_manufacturer, par.gpsr_manufacturer),
                'eu_responsible', COALESCE(p.gpsr_eu_responsible, par.gpsr_eu_responsible),
                'safety_warnings_i18n', COALESCE(p.gpsr_safety_warnings_i18n, par.gpsr_safety_warnings_i18n)
            ) AS "effective_gpsr!",
            COALESCE(axis_options.values, '[]'::jsonb) AS "selected_options!",
            par.is_withdrawal_excluded AS "parent_is_withdrawal_excluded?",
            par.withdrawal_exclusion_reason AS "parent_withdrawal_exclusion_reason?",
            par_media.storage_key AS "parent_image_key?"
        FROM cart_items ci
        JOIN products p ON p.id = ci.product_id
        LEFT JOIN product_translations pt
          ON pt.product_id = p.id
         AND pt.store_id = $2
        LEFT JOIN LATERAL (
            SELECT storage_key
            FROM product_media
            WHERE product_id = p.id
            ORDER BY CASE WHEN role = 'main' THEN 0 ELSE 1 END ASC, position ASC, created_at ASC
            LIMIT 1
        ) media ON TRUE
        LEFT JOIN products par ON par.id = p.parent_id
        LEFT JOIN product_translations par_pt
          ON par_pt.product_id = par.id
         AND par_pt.store_id = $2
        LEFT JOIN route_aliases par_ra
          ON par_ra.store_id = $2
         AND par_ra.target_type = 'product'
         AND par_ra.target_id = par.id
         AND par_ra.http_status = 200
        LEFT JOIN LATERAL (
            SELECT storage_key
            FROM product_media
            WHERE product_id = par.id
            ORDER BY CASE WHEN role = 'main' THEN 0 ELSE 1 END ASC, position ASC, created_at ASC
            LIMIT 1
        ) par_media ON par.id IS NOT NULL
        LEFT JOIN LATERAL (
            SELECT jsonb_agg(jsonb_build_object(
                'attribute_code', ad.code,
                'attribute_label_i18n', ad.label_i18n,
                'option_code', p.attributes->>ad.code,
                'option_label_i18n', COALESCE(ao.label_i18n, '{}'::jsonb),
                'swatch_type', COALESCE(ao.swatch_type, 'text'),
                'swatch_value', ao.swatch_value
            ) ORDER BY pva.position, ad.sort_order, ad.code) AS values
            FROM product_variant_axes pva
            JOIN attribute_definitions ad ON ad.id = pva.attribute_id
            LEFT JOIN attribute_options ao ON ao.attribute_id = ad.id AND ao.code = p.attributes->>ad.code
            WHERE pva.product_id = par.id AND jsonb_typeof(p.attributes->ad.code) = 'string'
        ) axis_options ON par.id IS NOT NULL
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
        product_id: Uuid,
        parent_product_id: Option<Uuid>,
        sku: String,
        tax_class_id: Uuid,
        qty: Decimal,
        unit_price: Decimal,
        price_tax_included: bool,
        origin_tax_rate: Decimal,
        is_on_sale: bool,
    }

    let mut pending_lines = Vec::with_capacity(item_rows.len());
    let mut items_meta = Vec::with_capacity(item_rows.len());
    let mut unavailable_item_ids = Vec::new();
    let mut has_unavailable_items = false;
    let mut cart_net_eur = Decimal::ZERO;
    let mut total_weight_grams: i64 = 0;

    for row in item_rows {
        let effective_is_withdrawal_excluded =
            row.is_withdrawal_excluded || row.parent_is_withdrawal_excluded.unwrap_or(false);
        let effective_withdrawal_exclusion_reason = if row.is_withdrawal_excluded {
            row.withdrawal_exclusion_reason
        } else {
            row.parent_withdrawal_exclusion_reason
        };
        let resolved_image_key = match swatch_settings.cart_thumbnail_source {
            CartThumbnailSource::Variant => row.image_key.or(row.parent_image_key),
            CartThumbnailSource::Parent => row.parent_image_key.or(row.image_key),
        };
        let selected_options =
            serde_json::from_value::<Vec<StoredVariantOption>>(row.selected_options)
                .map_err(|error| GelyanError::Internal {
                    message: format!("invalid cart option projection: {error}"),
                })?
                .into_iter()
                .map(|option| option.localized(&header.store_locale))
                .collect();
        let variant_snapshot = row.parent_sku.map(|parent_sku| VariantOrderSnapshot {
            parent_sku,
            effective_gpsr: row.effective_gpsr,
        });

        let is_available = row.is_available;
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
                parent_product_id: row.parent_id,
                parent_name: row.parent_name,
                parent_path: row.parent_path,
                selected_options,
                variant_snapshot,
                product_type: row.product_type,
                sku: row.sku,
                product_name: row.product_name,
                slug: row.slug,
                qty: row.qty,
                is_available: false,
                custom_options: row.custom_options,
                is_withdrawal_excluded: effective_is_withdrawal_excluded,
                withdrawal_exclusion_reason: effective_withdrawal_exclusion_reason,
                image_key: resolved_image_key,
            });
            continue;
        }

        // Resolve active base price & optional active dated promotion.
        let origin_tax_rate = if header.is_vat_exempt {
            Decimal::ZERO
        } else {
            let origin_rule = lookup_tax_rule_at_tx(
                tx,
                row.tax_class_id,
                customer_tax_class_code,
                origin_country.as_str(),
                "",
                "",
                Some(header.eval_now),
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

        let base_price = sqlx::query!(
            r#"
            SELECT price, tax_included,
                   catalog_amount_on_tax_basis(price, tax_included, $5, $6) AS "comparison_price!"
            FROM product_prices
            WHERE product_id = $1
              AND channel_id = $2
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND min_qty <= $4
              AND valid_period @> $7::timestamptz
            -- Degressive pricing: among every reached break (incl. the base `min_qty = 1` row)
            -- the LOWEST unit price wins, so buying more never costs more per unit even if a
            -- higher break was entered above a lower one. Mirrored by the storefront
            -- `tier_prices` (`catalog::effective_tier_prices`).
            ORDER BY catalog_amount_on_tax_basis(price, tax_included, $5, $6), min_qty DESC, updated_at DESC, id
            LIMIT 1
            "#,
            row.product_id,
            header.channel_id,
            header.currency_code.trim(),
            row.qty,
            header.default_tax_included,
            origin_tax_rate,
            header.eval_now,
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
            SELECT promotional_price, tax_included,
                   catalog_amount_on_tax_basis(promotional_price, tax_included, $4, $5) AS "comparison_price!"
            FROM product_promotions
            WHERE product_id = $1
              AND channel_id = $2
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND valid_period @> $6::timestamptz
            ORDER BY "comparison_price!", id
            LIMIT 1
            "#,
            row.product_id,
            header.channel_id,
            header.currency_code.trim(),
            header.default_tax_included,
            origin_tax_rate,
            header.eval_now,
        )
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?;

        let (unit_price, price_tax_included, is_on_sale) = match promo_price {
            Some(promo) if promo.comparison_price < base_price.comparison_price => {
                (promo.promotional_price, promo.tax_included, true)
            }
            _ => (base_price.price, base_price.tax_included, false),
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
            product_id: row.product_id,
            parent_product_id: row.parent_id,
            sku: row.sku.clone(),
            tax_class_id: row.tax_class_id,
            qty: row.qty,
            unit_price,
            price_tax_included,
            origin_tax_rate,
            is_on_sale,
        });

        if product_requires_shipping(&row.product_type)
            && let Some(w) = row.weight_grams.filter(|&w| w > 0)
        {
            let lw = round_currency(Decimal::from(w) * row.qty, 0);
            total_weight_grams =
                total_weight_grams.saturating_add(i64::try_from(lw).unwrap_or(i64::MAX));
        }

        items_meta.push(CartItemMeta {
            cart_item_id: row.id,
            product_id: row.product_id,
            parent_product_id: row.parent_id,
            parent_name: row.parent_name,
            parent_path: row.parent_path,
            selected_options,
            variant_snapshot,
            product_type: row.product_type,
            sku: row.sku,
            product_name: row.product_name,
            slug: row.slug,
            qty: row.qty,
            is_available: true,
            custom_options: row.custom_options,
            is_withdrawal_excluded: effective_is_withdrawal_excluded,
            withdrawal_exclusion_reason: effective_withdrawal_exclusion_reason,
            image_key: resolved_image_key,
        });
    }

    // Resolve shipping origin tax rate & include shipping net in `cart_net_eur` for OSS Art. 59c(4).
    let requires_shipping = items_meta
        .iter()
        .any(|meta| meta.is_available && product_requires_shipping(&meta.product_type));
    // A pick-up method whose stored point can no longer take this cart (weight above the point's
    // capacity, destination moved away) is deselected together with its point — and its rate is
    // not charged — so the shopper sees the method reset instead of a silent
    // `pickup_point_required` at PlaceOrder (P14B-009).
    let stored_pickup_snapshot = header
        .pickup_point_snapshot
        .as_ref()
        .and_then(|v| PickupPointSnapshot::from_json_value(v).ok());
    let stored_pickup_is_stale = |carrier: Option<&str>, method: Option<&str>| {
        stored_pickup_snapshot.as_ref().is_some_and(|snap| {
            carrier == Some(snap.carrier_code.as_str())
                && method == Some(snap.method_code.as_str())
                && (!snap.country_code.eq_ignore_ascii_case(&dest_country)
                    || snap
                        .max_weight_grams
                        .is_some_and(|max_w| total_weight_grams > max_w))
        })
    };
    let stale_pickup_selection = requires_shipping
        && match shipping_resolution {
            ShippingResolution::Selected(quote) if quote.is_pickup_point => stored_pickup_is_stale(
                Some(quote.carrier_code.as_str()),
                Some(quote.method_code.as_str()),
            ),
            ShippingResolution::Unchanged => stored_pickup_is_stale(
                header.shipping_carrier_code.as_deref(),
                header.shipping_method_code.as_deref(),
            ),
            _ => false,
        };
    let active_shipping_quote: Option<&ShippingRateQuote> = match shipping_resolution {
        _ if stale_pickup_selection => None,
        ShippingResolution::Selected(quote) | ShippingResolution::SelectedWithPickup(quote, _)
            if requires_shipping =>
        {
            Some(quote)
        }
        _ => None,
    };

    let (shipping_tax_class_id, shipping_origin_tax_rate) = if let Some(quote) =
        active_shipping_quote
    {
        let std_class_id: Uuid =
            sqlx::query_scalar!("SELECT id FROM tax_classes WHERE code = 'product_standard'")
                .fetch_one(&mut **tx)
                .await
                .map_err(db_err)?;
        let orig_rate = if header.is_vat_exempt {
            Decimal::ZERO
        } else {
            let origin_rule = lookup_tax_rule_at_tx(
                tx,
                std_class_id,
                customer_tax_class_code,
                origin_country.as_str(),
                "",
                "",
                Some(header.eval_now),
            )
            .await?;
            origin_rule
                .as_ref()
                .map(|r| r.rate)
                .ok_or_else(|| GelyanError::Internal {
                    message: format!("missing origin tax rule for shipping in {origin_country}"),
                })?
        };
        let ship_net =
            if quote.price_tax_included && !header.is_vat_exempt && orig_rate > Decimal::ZERO {
                round_currency(
                    quote.amount.amount / (Decimal::ONE + orig_rate / Decimal::from(100)),
                    2,
                )
            } else {
                round_currency(quote.amount.amount, 2)
            };
        cart_net_eur += ship_net;
        (Some(std_class_id), orig_rate)
    } else {
        (None, Decimal::ZERO)
    };

    // Determine effective tax jurisdiction per `docs/specs/vat-and-rounding.md §2.3 & §5.2`:
    // - Short-circuits (Art. 293 B, Export G, Intra-EU B2B K) skip `tax_rules` lookup.
    //   Note (`m15`): P0 guest checkout passes `buyer_vat_validated = false` until live VIES
    //   validation lands in P1; the Category `K` short-circuit is implemented and tested.
    // - Domestic / Monaco (`MC` -> `FR`) uses origin jurisdiction.
    // - Intra-EU B2C uses destination country if OSS applies (voluntary opt-in OR S_prev > 10k OR
    //   S_curr > 10k OR S_curr + cart_net_eur > 10k), otherwise origin country.
    let short_circuited = header.is_vat_exempt
        || (header.origin_is_eu_vat_territory && !dest_territory.is_inside_eu_vat())
        || (header.origin_is_eu_vat_territory
            && dest_territory.is_inside_eu_vat()
            && buyer_vat_validated
            && dest_territory
                .effective_country()
                .is_some_and(|dest| !dest.eq_ignore_ascii_case(&origin_country)));

    // Art. 59c threshold: when only this cart could take the year's distance sales over
    // EUR 10,000, the cart is first priced at origin and the decision is taken on its net after
    // discounts and shipping; it is priced again at destination only if that net still crosses
    // the threshold (review P14E-030). Nothing is written before the final pass.
    let mut force_destination = false;
    let (
        promo_eval,
        calc_output,
        persisted_carrier,
        persisted_method,
        shipping_description,
        shipping_vat_group,
        sale_tax_context,
    ) = loop {
        let mut pending_threshold: Option<Decimal> = None;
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
                    if tax_settings.oss_opted_in {
                        effective_country.clone()
                    } else {
                        // P0 OSS guard (`M9`): do not sum non-EUR cart amounts 1:1 against the EUR 10,000
                        // EU VAT Directive Art. 59c threshold until multi-currency ECB FX rates land in P1.
                        if currency != CurrencyCode::EUR {
                            return Err(GelyanError::Internal {
                                message: format!(
                                    "cannot evaluate EU OSS EUR 10,000 threshold for non-EUR cart currency '{currency}' without voluntary OSS opt-in (FX conversion arrives in P1)"
                                ),
                            });
                        }
                        if force_destination {
                            effective_country.clone()
                        } else {
                            let oss_totals = compute_oss_totals_tx(
                                tx,
                                header.legal_entity_id,
                                &origin_country,
                                &header.timezone,
                                header.eval_now,
                            )
                            .await?;
                            if oss_totals.should_apply_destination_vat(false, Decimal::ZERO) {
                                effective_country.clone()
                            } else {
                                if oss_totals.should_apply_destination_vat(false, cart_net_eur) {
                                    // Only this cart could cross the threshold: price it at origin,
                                    // then decide on its net after discounts (review P14E-030).
                                    pending_threshold = Some(oss_totals.current_year_total_eur);
                                }
                                origin_country.clone()
                            }
                        }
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
        let mut promo_line_metas = Vec::with_capacity(pending_lines.len());
        for line in &pending_lines {
            let rule_candidate = if short_circuited {
                None
            } else {
                lookup_tax_rule_at_tx(
                    tx,
                    line.tax_class_id,
                    customer_tax_class_code,
                    &effective_tax_country,
                    effective_region,
                    effective_postcode,
                    Some(header.eval_now),
                )
                .await?
            };

            let resolved_tax: ResolvedTaxRate = resolve_tax_rate_with_short_circuits(
                &seller,
                &dest_territory,
                buyer_vat_validated,
                rule_candidate,
            )?;

            promo_line_metas.push(PromotionsLineMeta {
                item_id: line.item_id,
                product_id: line.product_id,
                parent_product_id: line.parent_product_id,
                sku: line.sku.clone(),
                qty: line.qty,
                raw_unit_price: line.unit_price,
                price_tax_included: line.price_tax_included,
                origin_tax_rate: line.origin_tax_rate,
                dest_tax: resolved_tax.clone(),
                is_on_sale: line.is_on_sale,
            });
            calc_lines.push(CalculationLineInput {
                item_id: line.item_id,
                qty: line.qty,
                unit_price: line.unit_price,
                price_tax_included: line.price_tax_included,
                origin_tax_rate: line.origin_tax_rate,
                tax: resolved_tax,
            });
        }

        let mut calc_shipping = match (active_shipping_quote, shipping_tax_class_id) {
            (Some(quote), Some(ship_tax_class_id)) => {
                let ship_candidate = if short_circuited {
                    None
                } else {
                    lookup_tax_rule_at_tx(
                        tx,
                        ship_tax_class_id,
                        customer_tax_class_code,
                        &effective_tax_country,
                        effective_region,
                        effective_postcode,
                        Some(header.eval_now),
                    )
                    .await?
                };
                let ship_tax = resolve_tax_rate_with_short_circuits(
                    &seller,
                    &dest_territory,
                    buyer_vat_validated,
                    ship_candidate,
                )?;
                Some(CalculationShippingInput {
                    price: quote.amount.amount,
                    price_tax_included: quote.price_tax_included,
                    discount: Decimal::ZERO,
                    origin_tax_rate: shipping_origin_tax_rate,
                    tax: ship_tax,
                })
            }
            _ => None,
        };

        let (persisted_carrier, persisted_method, shipping_description) = match shipping_resolution
        {
            ShippingResolution::Selected(quote)
            | ShippingResolution::SelectedWithPickup(quote, _)
                if active_shipping_quote.is_some() =>
            {
                let desc = if quote
                    .method_title
                    .to_lowercase()
                    .contains(&quote.carrier_title.to_lowercase())
                {
                    quote.method_title.clone()
                } else {
                    format!("{} — {}", quote.carrier_title, quote.method_title)
                };
                (
                    Some(quote.carrier_code.clone()),
                    Some(quote.method_code.clone()),
                    Some(desc),
                )
            }
            ShippingResolution::Selected(_)
            | ShippingResolution::SelectedWithPickup(_, _)
            | ShippingResolution::Cleared => (None, None, None),
            ShippingResolution::Unchanged if !requires_shipping || stale_pickup_selection => {
                (None, None, None)
            }
            ShippingResolution::Unchanged => (
                header.shipping_carrier_code.clone(),
                header.shipping_method_code.clone(),
                None,
            ),
        };

        // Evaluate cart price rules & coupons BEFORE VAT rate grouping (`vat-and-rounding.md §7.1`,
        // `cart-price-rules-and-coupons.md §3`).
        let raw_shipping_amount = calc_shipping.as_ref().map_or(Decimal::ZERO, |ship| {
            round_currency(
                effective_unit_price(
                    ship.price,
                    ship.price_tax_included,
                    header.default_tax_included,
                    ship.origin_tax_rate,
                    &ship.tax,
                    &seller,
                    minor_units,
                ),
                minor_units,
            )
        });
        let selected_shipping_pair = persisted_carrier
            .as_deref()
            .zip(persisted_method.as_deref());
        let promo_eval = evaluate_cart_promotions_in_tx(
            tx,
            header.channel_id,
            &header.store_locale,
            currency,
            minor_units,
            header.default_tax_included,
            &seller,
            header.customer_id.or(customer_id_override),
            None,
            clock_override.unwrap_or(header.eval_now),
            header.coupon_code.as_deref(),
            requires_shipping,
            has_explicit_destination,
            &dest_country,
            dest_postcode,
            selected_shipping_pair,
            raw_shipping_amount,
            &promo_line_metas,
        )
        .await?;

        if let Some(ref mut ship) = calc_shipping {
            ship.discount = promo_eval.calc.shipping_discount;
        }

        let shipping_vat_group = calc_shipping.as_ref().map(|shipping| shipping.tax.clone());
        let sale_tax_context = json!({
            "tax_country": effective_tax_country,
            "customer_tax_class_code": customer_tax_class_code,
            "use_destination_address": effective_tax_country.eq_ignore_ascii_case(&dest_country),
        });
        let calc_output = calculate_cart_totals_with_line_discounts(
            &CartCalculationInput {
                currency,
                minor_units,
                channel_tax_included: header.default_tax_included,
                seller: seller.clone(),
                lines: calc_lines,
                shipping: calc_shipping,
                cart_discount_amount: Decimal::ZERO,
            },
            Some(&promo_eval.calc.line_discounts),
        )?;
        if let Some(current_year_total) = pending_threshold
            && current_year_total + (calc_output.grand_total - calc_output.tax_amount)
                > crate::tax::EU_OSS_THRESHOLD_EUR
        {
            force_destination = true;
            continue;
        }
        break (
            promo_eval,
            calc_output,
            persisted_carrier,
            persisted_method,
            shipping_description,
            shipping_vat_group,
            sale_tax_context,
        );
    };

    // Keep or clear `carts.pickup_point_snapshot` so it always matches the active
    // `(shipping_carrier_code, shipping_method_code)`, destination country, and parcel weight.
    let candidate_snapshot: Option<PickupPointSnapshot> = match shipping_resolution {
        ShippingResolution::SelectedWithPickup(_, snap) if active_shipping_quote.is_some() => {
            Some((**snap).clone())
        }
        ShippingResolution::Selected(quote) if !quote.is_pickup_point => None,
        ShippingResolution::Cleared => None,
        _ => header
            .pickup_point_snapshot
            .as_ref()
            .and_then(|v| PickupPointSnapshot::from_json_value(v).ok()),
    };

    let persisted_pickup_snapshot: Option<PickupPointSnapshot> = match (
        candidate_snapshot,
        persisted_carrier.as_deref(),
        persisted_method.as_deref(),
    ) {
        (Some(snap), Some(c), Some(m))
            if requires_shipping
                && snap.carrier_code == c
                && snap.method_code == m
                && snap.country_code.eq_ignore_ascii_case(&dest_country)
                && snap
                    .max_weight_grams
                    .is_none_or(|max_w| total_weight_grams <= max_w) =>
        {
            Some(snap)
        }
        _ => None,
    };
    let persisted_pickup_snapshot_json = persisted_pickup_snapshot
        .as_ref()
        .map(PickupPointSnapshot::to_json_value)
        .transpose()?;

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

    // Persist recalculated totals, shipping selection, pickup snapshot, coupon/applied rules, and hook extension_data onto `carts`.
    let applied_rules_json =
        serde_json::to_value(&promo_eval.calc.applied_rules).map_err(|err| {
            GelyanError::Internal {
                message: format!("failed to serialize applied_rules_snapshot: {err}"),
            }
        })?;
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
            shipping_carrier_code = $8,
            shipping_method_code = $9,
            pickup_point_snapshot = $10,
            extension_data = $11,
            coupon_code = $12,
            applied_rules_snapshot = $13,
            updated_at = now()
        WHERE id = $14
        "#,
        calc_output.subtotal_excl_tax,
        calc_output.subtotal_incl_tax,
        calc_output.discount_amount,
        calc_output.shipping_excl_tax,
        calc_output.shipping_incl_tax,
        calc_output.tax_amount,
        calc_output.grand_total,
        persisted_carrier.as_deref(),
        persisted_method.as_deref(),
        persisted_pickup_snapshot_json,
        extension_data,
        promo_eval.persisted_coupon_code.as_deref(),
        applied_rules_json,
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
                    parent_product_id: meta.parent_product_id,
                    parent_name: meta.parent_name.clone(),
                    parent_path: meta.parent_path.clone(),
                    selected_options: meta.selected_options.clone(),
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
                    is_withdrawal_excluded: meta.is_withdrawal_excluded,
                    withdrawal_exclusion_reason: meta.withdrawal_exclusion_reason.clone(),
                    requires_shipping: product_requires_shipping(&meta.product_type),
                    image_url: meta.image_key.as_ref().map(|k| format!("/media/{k}")),
                    omnibus: None,
                    cart_reductions: line_reductions(
                        &promo_eval.calc.applied_rules,
                        meta.cart_item_id,
                        locale,
                        minor_units,
                    ),
                }
            }
            None => CartItemView {
                id: meta.cart_item_id,
                product_id: meta.product_id,
                parent_product_id: meta.parent_product_id,
                parent_name: meta.parent_name.clone(),
                parent_path: meta.parent_path.clone(),
                selected_options: meta.selected_options.clone(),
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
                is_withdrawal_excluded: meta.is_withdrawal_excluded,
                withdrawal_exclusion_reason: meta.withdrawal_exclusion_reason.clone(),
                requires_shipping: product_requires_shipping(&meta.product_type),
                image_url: meta.image_key.as_ref().map(|k| format!("/media/{k}")),
                omnibus: None,
                cart_reductions: Vec::new(),
            },
        })
        .collect();

    let subtotal_excl_tax = Money::rounded(calc_output.subtotal_excl_tax, currency, minor_units);
    let subtotal_incl_tax = Money::rounded(calc_output.subtotal_incl_tax, currency, minor_units);
    let discount_amount = Money::rounded(calc_output.discount_amount, currency, minor_units);
    let shipping_excl_tax = Money::rounded(calc_output.shipping_excl_tax, currency, minor_units);
    let shipping_incl_tax = Money::rounded(calc_output.shipping_incl_tax, currency, minor_units);
    let tax_amount = Money::rounded(calc_output.tax_amount, currency, minor_units);

    let unresolved_announcement = promo_eval.has_unresolved_announcement();
    let pricing_revision = pricing_revision(&items_view, &promo_eval.calc.applied_rules);
    let view = CartView {
        pricing_revision,
        id: header.id,
        channel_id: header.channel_id,
        store_id: header.store_id,
        status: header.status,
        currency_code: currency,
        currency_minor_units: minor_units,
        destination_country: dest_country,
        destination_postcode: dest_postcode_opt,
        shipping_carrier_code: persisted_carrier.clone(),
        shipping_method_code: persisted_method.clone(),
        pickup_point_snapshot: persisted_pickup_snapshot.clone(),
        coupon_code: promo_eval.persisted_coupon_code.clone(),
        coupon_status: promo_eval.calc.coupon_status,
        applied_rules: promo_eval.calc.applied_rules.clone(),
        is_vat_exempt: header.is_vat_exempt,
        vat_exemption_mention: header.vat_exemption_mention.clone(),
        has_unavailable_items,
        requires_shipping,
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
        store_base_url: header.store_base_url,
        currency_code: currency,
        base_currency_code: base_currency,
        currency_minor_units: minor_units,
        shipping_carrier_code: persisted_carrier,
        shipping_method_code: persisted_method,
        shipping_description,
        total_weight_grams,
        extension_data,
        items_meta,
        calculation: calc_output,
        shipping_vat_group,
        sale_tax_context,
        vat_destination_country: dest_territory.effective_country().map(str::to_owned),
        coupon_code: promo_eval.persisted_coupon_code,
        coupon_auto_removed: promo_eval.coupon_auto_removed,
        coupon_exhausted: promo_eval.coupon_exhausted,
        applied_rules: promo_eval.calc.applied_rules,
        usage_targets: promo_eval.calc.usage_targets,
        evaluated_at: clock_override.unwrap_or(header.eval_now),
        unresolved_announcement,
        references_valid_until: promo_eval.references_valid_until,
    };

    Ok((view, ctx))
}

/// VAT / shipping destination fields taken from a SINGLE address (`m7`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DestinationFields<'a> {
    pub(crate) country: Option<&'a str>,
    pub(crate) region: Option<&'a str>,
    pub(crate) postcode: Option<&'a str>,
}

impl<'a> DestinationFields<'a> {
    /// Use the explicit destination as a whole whenever any of its fields is set; otherwise use
    /// the saved cart `shipping_address` as a whole. Fields are never mixed across addresses
    /// (e.g. an `ES` checkout destination without region never inherits a French saved region).
    pub(crate) fn pick(
        country_override: Option<&'a str>,
        region_override: Option<&'a str>,
        postcode_override: Option<&'a str>,
        saved_address: Option<&'a serde_json::Value>,
    ) -> Self {
        fn non_empty(v: Option<&str>) -> Option<&str> {
            v.map(str::trim).filter(|s| !s.is_empty())
        }
        let explicit = Self {
            country: non_empty(country_override),
            region: non_empty(region_override),
            postcode: non_empty(postcode_override),
        };
        if explicit.country.is_some() || explicit.region.is_some() || explicit.postcode.is_some() {
            return explicit;
        }
        let saved = |key: &str| non_empty(saved_address.and_then(|v| v.get(key)?.as_str()));
        Self {
            country: saved("country_code"),
            region: saved("region"),
            postcode: saved("postcode"),
        }
    }
}

/// Maximum quantity of a single cart line, both per request and cumulatively after an
/// `ON CONFLICT` merge of identical lines (`m6`).
pub const MAX_CART_ITEM_QTY: i64 = 10_000;

/// P0 carts accept no custom options (`m6`): an anonymous visitor must not be able to persist an
/// arbitrary JSON document (copied verbatim into `order_items`). Only `{}` (or `null`, normalized to
/// `{}`) is accepted until a declarative product-options schema exists.
fn validate_p0_custom_options(
    custom_options: serde_json::Value,
) -> Result<serde_json::Value, GelyanError> {
    match custom_options {
        serde_json::Value::Null => Ok(serde_json::Value::Object(serde_json::Map::new())),
        serde_json::Value::Object(map) if map.is_empty() => Ok(serde_json::Value::Object(map)),
        _ => Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "custom_options are not supported yet; send an empty object".to_owned(),
            fields: BTreeMap::from([(
                "custom_options".to_owned(),
                vec!["must be an empty JSON object".to_owned()],
            )]),
        }),
    }
}

fn cart_line_qty_cap_err() -> GelyanError {
    GelyanError::Validation {
        code: "validation_failed".to_owned(),
        message: format!("a cart line cannot exceed {MAX_CART_ITEM_QTY} units"),
        fields: BTreeMap::from([(
            "qty".to_owned(),
            vec![format!(
                "cumulative quantity for this line must be at most {MAX_CART_ITEM_QTY}"
            )],
        )]),
    }
}

fn validate_positive_qty(qty: Decimal) -> Result<(), GelyanError> {
    if qty <= Decimal::ZERO || qty > Decimal::from(MAX_CART_ITEM_QTY) {
        let mut fields = BTreeMap::new();
        fields.insert(
            "qty".to_owned(),
            vec![format!(
                "must be strictly positive and at most {MAX_CART_ITEM_QTY}"
            )],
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn m7_destination_fields_come_from_a_single_address() {
        let saved = json!({"country_code": "FR", "region": "IDF", "postcode": "75009"});

        // Explicit `ES` destination without region never inherits the saved French region/postcode.
        let picked = DestinationFields::pick(Some("ES"), None, None, Some(&saved));
        assert_eq!(
            picked,
            DestinationFields {
                country: Some("ES"),
                region: None,
                postcode: None
            }
        );

        // No explicit destination: the saved address is used as a whole.
        let picked = DestinationFields::pick(None, Some("  "), None, Some(&saved));
        assert_eq!(
            picked,
            DestinationFields {
                country: Some("FR"),
                region: Some("IDF"),
                postcode: Some("75009")
            }
        );

        // Nothing at all: callers fall back to the channel origin country.
        assert_eq!(
            DestinationFields::pick(None, None, None, None),
            DestinationFields {
                country: None,
                region: None,
                postcode: None
            }
        );
    }

    #[test]
    fn m6_only_empty_custom_options_are_accepted_in_p0() {
        assert_eq!(validate_p0_custom_options(json!({})).unwrap(), json!({}));
        assert_eq!(
            validate_p0_custom_options(serde_json::Value::Null).unwrap(),
            json!({})
        );
        for rejected in [json!({"gift": "hi"}), json!([]), json!("x"), json!(1)] {
            assert!(matches!(
                validate_p0_custom_options(rejected),
                Err(GelyanError::Validation { ref fields, .. }) if fields.contains_key("custom_options")
            ));
        }
    }
}
