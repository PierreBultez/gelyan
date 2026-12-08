//! Storefront catalog read services (`GET /api/store/v1/bootstrap` & `GET /api/store/v1/resolve`).
//!
//! All queries are strictly read-only and stateless (cookieless) so Angular v22 SSR
//! `HTTP_TRANSFER_CACHE_ORIGIN_MAP` reuses responses without duplicate client calls.

use gelyan_types::{CurrencyCode, GelyanError, Money, format_rate, round_currency};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::pricing::{
    OmnibusReferenceView, UnitPriceDisplay, compute_omnibus_reference_for_locale,
    compute_unit_price_for_locale,
};
use crate::products::{ProductMediaView, list_product_media_rows};

/// Active shipping/billing country exposed in storefront bootstrap for checkout dropdowns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontCountry {
    pub code: String,
    pub name_fr: String,
    pub name_en: String,
    pub is_eu_vat_territory: bool,
}

/// Public store & channel metadata returned by `GET /api/store/v1/bootstrap`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontBootstrap {
    pub store_id: Uuid,
    pub store_code: String,
    pub store_name: String,
    pub locale: String,
    /// Public origin of the storefront (`stores.base_url`, no trailing slash): absolute URLs in
    /// SSR output (canonical link, JSON-LD) never depend on the request host or the proxy scheme.
    pub base_url: String,
    pub channel_id: Uuid,
    pub channel_code: String,
    pub currency_code: CurrencyCode,
    pub currency_symbol: String,
    pub currency_minor_units: u32,
    pub default_country: String,
    pub default_tax_included: bool,
    pub legal_entity_name: String,
    pub is_vat_exempt: bool,
    pub vat_exemption_mention: Option<String>,
    pub countries: Vec<StorefrontCountry>,
    pub featured_products: Vec<StorefrontProductSummary>,
}

/// Compact product card surfaced on the home/bootstrap and category payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontProductSummary {
    pub id: Uuid,
    pub sku: String,
    pub name: String,
    pub slug: String,
    pub path: String,
    pub short_description: Option<String>,
    pub price: Money,
    pub price_display: String,
    pub tax_included: bool,
    pub in_stock: bool,
    pub image_url: Option<String>,
    /// Responsive WebP/AVIF candidates of `image_url` (`m21`; empty for legacy media).
    pub image_variants: Vec<gelyan_ext::MediaImageVariant>,
    pub omnibus: Option<OmnibusReferenceView>,
}

/// Full product details returned when `/resolve?path=...` hits an active product.
///
/// Deliberately exposes only `in_stock` (boolean) rather than exact warehouse inventory counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontProductDetail {
    pub id: Uuid,
    pub sku: String,
    pub product_type: String,
    pub name: String,
    pub slug: String,
    pub path: String,
    /// Category trail of the product's primary category (lowest merchandising position), root
    /// first, the primary category included. Empty when the product is in no active category.
    pub breadcrumbs: Vec<StorefrontBreadcrumb>,
    pub short_description: Option<String>,
    pub description: Option<String>,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
    pub price: Money,
    pub price_display: String,
    pub tax_included: bool,
    pub tax_rate_percent: String,
    pub in_stock: bool,
    pub manage_stock: bool,
    pub allow_backorder: bool,
    pub weight_grams: Option<i32>,
    pub unit_measure: Option<String>,
    pub unit_quantity: Option<String>,
    pub unit_price: Option<UnitPriceDisplay>,
    pub is_withdrawal_excluded: bool,
    pub withdrawal_exclusion_reason: Option<String>,
    pub gpsr_manufacturer: Option<serde_json::Value>,
    pub gpsr_eu_responsible: Option<serde_json::Value>,
    pub gpsr_safety_warnings_i18n: Option<serde_json::Value>,
    pub attributes: serde_json::Value,
    pub attributes_i18n: serde_json::Value,
    pub omnibus: Option<OmnibusReferenceView>,
    pub media: Vec<ProductMediaView>,
    /// Quantity price breaks (`product_prices.min_qty > 1`) with the unit price the cart really
    /// charges from that quantity (a lower running promotion still wins), ascending `min_qty`.
    pub tier_prices: Vec<StorefrontTierPrice>,
}

/// One quantity price break ("from `min_qty` units: `unit_price` each").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontTierPrice {
    /// Minimum quantity (normalized decimal string, e.g. `"5"`).
    pub min_qty: String,
    /// Unit price charged from `min_qty` (same rule as the cart).
    pub unit_price: Money,
    pub unit_price_display: String,
    /// Price per unit of measure at this tier (e.g. `25.00 EUR / l`), when unit pricing applies.
    pub unit_measure_price_display: Option<String>,
}

/// Raw quantity price break row (`product_prices`, `min_qty > 1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierPriceRow {
    pub min_qty: Decimal,
    pub price: Decimal,
    pub tax_included: bool,
}

/// Effective unit price per quantity break, mirroring the cart rule (`cart.rs`): among every
/// reached break (`min_qty <= qty`, base row included) the lowest price wins, then a strictly
/// lower running promotion on the same tax basis wins over it. Breaks that would not lower the
/// price already reached are therefore never charged and are not advertised; rows on another tax
/// basis than the base price are ignored.
#[must_use]
pub fn effective_tier_prices(
    base_unit_price: Decimal,
    base_tax_included: bool,
    promo_price: Option<Decimal>,
    promo_tax_included: Option<bool>,
    tiers: &[TierPriceRow],
) -> Vec<(Decimal, Decimal)> {
    let (single_unit, _) = resolve_effective_catalog_price(
        base_unit_price,
        base_tax_included,
        promo_price,
        promo_tax_included,
    );
    let mut sorted: Vec<&TierPriceRow> = tiers
        .iter()
        .filter(|t| t.min_qty > Decimal::ONE && t.tax_included == base_tax_included)
        .collect();
    sorted.sort_by_key(|t| t.min_qty);
    let mut out: Vec<(Decimal, Decimal)> = Vec::new();
    for tier in sorted {
        let (effective, _) = resolve_effective_catalog_price(
            tier.price,
            tier.tax_included,
            promo_price,
            promo_tax_included,
        );
        let previous = out.last().map_or(single_unit, |(_, p)| *p);
        if effective < previous {
            out.push((tier.min_qty.normalize(), effective));
        }
    }
    out
}

/// One ancestor category of a storefront page (breadcrumb trail, `BreadcrumbList`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontBreadcrumb {
    pub name: String,
    /// Canonical category path (without the `/c/` page prefix).
    pub path: String,
}

/// Products per category page (`/resolve?path=...&page=N`).
pub const CATEGORY_PAGE_SIZE: u32 = 48;

/// Storefront category page detail returned when `/resolve?path=...` hits an active category.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontCategoryDetail {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub canonical_path: String,
    pub description: Option<String>,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
    /// Active ancestor categories, root first (the category itself is not included).
    pub breadcrumbs: Vec<StorefrontBreadcrumb>,
    /// Products of this page (at most [`CATEGORY_PAGE_SIZE`]).
    pub products: Vec<StorefrontProductSummary>,
    /// Number of visible products in the whole category subtree (every page).
    pub total_products: i64,
    /// 1-based page number of `products`.
    pub page: u32,
    pub page_size: u32,
}

/// Outcome of resolving a normalized storefront path via `route_aliases`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResolvedStorefrontRoute {
    Product {
        http_status: u16,
        canonical_path: String,
        product: Box<StorefrontProductDetail>,
    },
    Category {
        http_status: u16,
        canonical_path: String,
        category: Box<StorefrontCategoryDetail>,
    },
    Redirect {
        http_status: u16,
        redirect_to: String,
        /// Entity type the redirect leads to (`product`, `category`, …) so storefronts build the
        /// right URL prefix (e.g. `/p/` vs `/c/`) instead of reusing the requesting page's prefix.
        target_type: String,
    },
}

/// Normalize a storefront path by trimming whitespace and leading/trailing slashes.
#[must_use]
pub fn normalize_route_path(raw: &str) -> String {
    raw.trim().trim_matches('/').to_owned()
}

/// Resolve effective catalog price taking active dated `product_promotions` into account
/// (`docs/specs/vat-and-rounding.md §6.2`), matching `cart.rs` so displayed == billed price.
fn resolve_effective_catalog_price(
    base_price: Decimal,
    base_tax_included: bool,
    promo_price: Option<Decimal>,
    promo_tax_included: Option<bool>,
) -> (Decimal, bool) {
    match (promo_price, promo_tax_included) {
        (Some(p), Some(p_inc)) if p_inc == base_tax_included && p < base_price => (p, p_inc),
        _ => (base_price, base_tax_included),
    }
}

/// Resolve an active store by optional code (falling back to the default active store).
pub(crate) async fn resolve_active_store(
    pool: &PgPool,
    store_code: Option<&str>,
) -> Result<ActiveStoreRow, GelyanError> {
    let row = if let Some(code) = store_code.map(str::trim).filter(|s| !s.is_empty()) {
        sqlx::query_as!(
            ActiveStoreRow,
            r#"
            SELECT
                s.id AS store_id,
                s.code AS store_code,
                s.name AS store_name,
                s.locale AS locale,
                s.base_url AS base_url,
                c.id AS channel_id,
                c.code AS channel_code,
                c.base_currency AS currency_code,
                cur.symbol AS currency_symbol,
                cur.minor_units AS currency_minor_units,
                c.default_country AS default_country,
                c.default_tax_included AS default_tax_included,
                le.legal_name AS legal_entity_name,
                le.is_vat_exempt AS is_vat_exempt,
                le.vat_exemption_mention AS vat_exemption_mention
            FROM stores s
            JOIN channels c ON c.id = s.channel_id
            JOIN currencies cur ON cur.code = c.base_currency
            JOIN legal_entities le ON le.id = c.legal_entity_id
            WHERE s.code = $1 AND s.is_active = TRUE AND c.is_active = TRUE
            "#,
            code,
        )
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
    } else {
        sqlx::query_as!(
            ActiveStoreRow,
            r#"
            SELECT
                s.id AS store_id,
                s.code AS store_code,
                s.name AS store_name,
                s.locale AS locale,
                s.base_url AS base_url,
                c.id AS channel_id,
                c.code AS channel_code,
                c.base_currency AS currency_code,
                cur.symbol AS currency_symbol,
                cur.minor_units AS currency_minor_units,
                c.default_country AS default_country,
                c.default_tax_included AS default_tax_included,
                le.legal_name AS legal_entity_name,
                le.is_vat_exempt AS is_vat_exempt,
                le.vat_exemption_mention AS vat_exemption_mention
            FROM stores s
            JOIN channels c ON c.id = s.channel_id
            JOIN currencies cur ON cur.code = c.base_currency
            JOIN legal_entities le ON le.id = c.legal_entity_id
            WHERE s.is_active = TRUE AND c.is_active = TRUE
            ORDER BY s.is_default DESC, s.created_at ASC
            LIMIT 1
            "#,
        )
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
    };

    row.ok_or_else(|| GelyanError::NotFound {
        resource: "store".to_owned(),
    })
}

pub(crate) struct ActiveStoreRow {
    pub store_id: Uuid,
    pub store_code: String,
    pub store_name: String,
    pub locale: String,
    pub base_url: String,
    pub channel_id: Uuid,
    pub channel_code: String,
    pub currency_code: String,
    pub currency_symbol: String,
    pub currency_minor_units: i16,
    pub default_country: String,
    pub default_tax_included: bool,
    pub legal_entity_name: String,
    pub is_vat_exempt: bool,
    pub vat_exemption_mention: Option<String>,
}

/// Fetch storefront bootstrap metadata, active countries, and active featured products (strictly cookieless).
pub async fn get_storefront_bootstrap(
    pool: &PgPool,
    store_code: Option<&str>,
) -> Result<StorefrontBootstrap, GelyanError> {
    let store = resolve_active_store(pool, store_code).await?;
    let currency = parse_currency(&store.currency_code)?;
    let minor_units = store.currency_minor_units as u32;

    let country_rows = sqlx::query!(
        r#"
        SELECT code, name_i18n, is_eu_vat_territory
        FROM countries
        WHERE is_active = TRUE
        ORDER BY code ASC
        "#
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let countries: Vec<StorefrontCountry> = country_rows
        .into_iter()
        .map(|row| {
            let code = row.code.trim().to_owned();
            let name_fr = row
                .name_i18n
                .get("fr")
                .and_then(|v| v.as_str())
                .unwrap_or(code.as_str())
                .to_owned();
            let name_en = row
                .name_i18n
                .get("en")
                .and_then(|v| v.as_str())
                .unwrap_or(code.as_str())
                .to_owned();
            StorefrontCountry {
                code,
                name_fr,
                name_en,
                is_eu_vat_territory: row.is_eu_vat_territory,
            }
        })
        .collect();

    let product_rows = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.sku,
            pt.name,
            pt.slug,
            pt.short_description,
            COALESCE(ra.path, pt.slug) AS "path!",
            pp.price,
            pp.tax_included,
            promo.promotional_price AS "promo_price?",
            promo.tax_included AS "promo_tax_included?",
            inv.quantity AS "quantity?",
            inv.reserved_qty AS "reserved_qty?",
            inv.manage_stock AS "manage_stock?",
            inv.allow_backorder AS "allow_backorder?",
            media.storage_key AS "image_key?",
            media.width AS "image_width?",
            media.height AS "image_height?",
            media.variants AS "image_variants?"
        FROM products p
        JOIN product_channels pc
          ON pc.product_id = p.id
         AND pc.channel_id = $1
         AND pc.is_enabled = TRUE
        JOIN product_translations pt
          ON pt.product_id = p.id
         AND pt.store_id = $2
        JOIN LATERAL (
            SELECT price, tax_included
            FROM product_prices
            WHERE product_id = p.id
              AND channel_id = $1
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND min_qty = 1
              AND valid_period @> now()
            ORDER BY updated_at DESC
            LIMIT 1
        ) pp ON TRUE
        LEFT JOIN LATERAL (
            SELECT promotional_price, tax_included
            FROM product_promotions
            WHERE product_id = p.id
              AND channel_id = $1
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND valid_period @> now()
            ORDER BY promotional_price ASC
            LIMIT 1
        ) promo ON TRUE
        LEFT JOIN route_aliases ra
          ON ra.store_id = $2
         AND ra.target_type = 'product'
         AND ra.target_id = p.id
         AND ra.http_status = 200
        LEFT JOIN inventory_items inv
          ON inv.product_id = p.id
         AND inv.source_code = 'default'
        LEFT JOIN LATERAL (
            SELECT storage_key, width, height, variants
            FROM product_media
            WHERE product_id = p.id
            ORDER BY CASE WHEN role = 'main' THEN 0 ELSE 1 END ASC, position ASC, created_at ASC
            LIMIT 1
        ) media ON TRUE
        WHERE p.status = 'active'
          AND p.visibility IN ('catalog_search', 'catalog')
        ORDER BY p.created_at ASC
        LIMIT 24
        "#,
        store.channel_id,
        store.store_id,
        store.currency_code.trim(),
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let eval_ts = OffsetDateTime::now_utc();
    let mut featured_products = Vec::with_capacity(product_rows.len());
    for row in product_rows {
        let (effective_price, tax_included) = resolve_effective_catalog_price(
            row.price,
            row.tax_included,
            row.promo_price,
            row.promo_tax_included,
        );
        let rounded_price = round_currency(effective_price, minor_units);
        let money = Money::new(rounded_price, currency);
        let price_display = money.display_for_locale_with_minor_units(&store.locale, minor_units);
        let in_stock = match (
            row.manage_stock,
            row.allow_backorder,
            row.quantity,
            row.reserved_qty,
        ) {
            (Some(false), _, _, _) | (_, Some(true), _, _) => true,
            (Some(true), Some(false), Some(qty), Some(res)) => (qty - res) > Decimal::ZERO,
            _ => false,
        };
        let omnibus = if row.promo_price.is_some() {
            compute_omnibus_reference_for_locale(
                pool,
                row.id,
                store.channel_id,
                currency,
                eval_ts,
                &store.locale,
            )
            .await?
        } else {
            None
        };

        featured_products.push(StorefrontProductSummary {
            id: row.id,
            sku: row.sku,
            name: row.name,
            slug: row.slug,
            path: row.path,
            short_description: row.short_description,
            price: money,
            price_display,
            tax_included,
            in_stock,
            image_variants: row.image_key.as_deref().map_or_else(Vec::new, |k| {
                crate::media::media_image_variants(
                    k,
                    row.image_width,
                    row.image_height,
                    row.image_variants
                        .as_ref()
                        .unwrap_or(&serde_json::Value::Null),
                )
            }),
            image_url: row.image_key.map(|k| format!("/media/{k}")),
            omnibus,
        });
    }

    Ok(StorefrontBootstrap {
        store_id: store.store_id,
        store_code: store.store_code,
        store_name: store.store_name,
        locale: store.locale,
        base_url: store.base_url.trim().trim_end_matches('/').to_owned(),
        channel_id: store.channel_id,
        channel_code: store.channel_code,
        currency_code: currency,
        currency_symbol: store.currency_symbol,
        currency_minor_units: minor_units,
        default_country: store.default_country.trim().to_owned(),
        default_tax_included: store.default_tax_included,
        legal_entity_name: store.legal_entity_name,
        is_vat_exempt: store.is_vat_exempt,
        vat_exemption_mention: store.vat_exemption_mention,
        countries,
        featured_products,
    })
}

/// Resolve a storefront path via `route_aliases` (strictly cookieless for Angular SSR Transfer Cache).
pub async fn resolve_storefront_path(
    pool: &PgPool,
    raw_path: &str,
    store_code: Option<&str>,
) -> Result<ResolvedStorefrontRoute, GelyanError> {
    resolve_storefront_path_page(pool, raw_path, store_code, 1).await
}

/// [`resolve_storefront_path`] for page `page` (1-based) of a category listing; ignored for
/// products and redirects. A category page past the last one is a `404` (no soft empty page).
pub async fn resolve_storefront_path_page(
    pool: &PgPool,
    raw_path: &str,
    store_code: Option<&str>,
    page: u32,
) -> Result<ResolvedStorefrontRoute, GelyanError> {
    let page = page.max(1);
    let path = normalize_route_path(raw_path);
    if path.is_empty() {
        return Err(GelyanError::NotFound {
            resource: "route".to_owned(),
        });
    }

    let store = resolve_active_store(pool, store_code).await?;
    let currency = parse_currency(&store.currency_code)?;
    let minor_units = store.currency_minor_units as u32;

    let alias = sqlx::query!(
        r#"
        SELECT target_type, target_id, redirect_to, http_status
        FROM route_aliases
        WHERE store_id = $1 AND path = $2
        "#,
        store.store_id,
        path,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("route '{path}'"),
    })?;

    if alias.http_status == 301 || alias.http_status == 302 {
        let redirect_to = alias.redirect_to.ok_or_else(|| GelyanError::Internal {
            message: format!("redirect route_alias '{path}' missing redirect_to"),
        })?;
        return Ok(ResolvedStorefrontRoute::Redirect {
            http_status: alias.http_status as u16,
            redirect_to,
            target_type: alias.target_type,
        });
    }

    if alias.target_type == "category" {
        let category_id = alias.target_id.ok_or_else(|| GelyanError::NotFound {
            resource: format!("category for route '{path}'"),
        })?;
        return resolve_storefront_category(
            pool,
            &store,
            currency,
            minor_units,
            category_id,
            path,
            page,
        )
        .await;
    }

    if alias.target_type != "product" {
        return Err(GelyanError::NotFound {
            resource: format!("route '{path}'"),
        });
    }

    let product_id = alias.target_id.ok_or_else(|| GelyanError::NotFound {
        resource: format!("product for route '{path}'"),
    })?;

    let row = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.sku,
            p.product_type,
            p.tax_class_id,
            p.weight_grams,
            p.unit_measure,
            p.unit_quantity,
            p.is_withdrawal_excluded,
            p.withdrawal_exclusion_reason,
            p.gpsr_manufacturer,
            p.gpsr_eu_responsible,
            p.gpsr_safety_warnings_i18n,
            p.attributes,
            pt.name,
            pt.slug,
            pt.short_description,
            pt.description,
            pt.meta_title,
            pt.meta_description,
            pt.attributes_i18n,
            pp.price,
            pp.tax_included,
            promo.promotional_price AS "promo_price?",
            promo.tax_included AS "promo_tax_included?",
            inv.quantity AS "quantity?",
            inv.reserved_qty AS "reserved_qty?",
            inv.manage_stock AS "manage_stock?",
            inv.allow_backorder AS "allow_backorder?"
        FROM products p
        JOIN product_channels pc
          ON pc.product_id = p.id
         AND pc.channel_id = $1
         AND pc.is_enabled = TRUE
        JOIN product_translations pt
          ON pt.product_id = p.id
         AND pt.store_id = $2
        JOIN LATERAL (
            SELECT price, tax_included
            FROM product_prices
            WHERE product_id = p.id
              AND channel_id = $1
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND min_qty = 1
              AND valid_period @> now()
            ORDER BY updated_at DESC
            LIMIT 1
        ) pp ON TRUE
        LEFT JOIN LATERAL (
            SELECT promotional_price, tax_included
            FROM product_promotions
            WHERE product_id = p.id
              AND channel_id = $1
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND valid_period @> now()
            ORDER BY promotional_price ASC
            LIMIT 1
        ) promo ON TRUE
        LEFT JOIN inventory_items inv
          ON inv.product_id = p.id
         AND inv.source_code = 'default'
        WHERE p.id = $4
          AND p.status = 'active'
        "#,
        store.channel_id,
        store.store_id,
        store.currency_code.trim(),
        product_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("product '{path}'"),
    })?;

    // Fail closed if tax_rules is missing for a non-exempt legal entity (`vat-and-rounding.md §2.3`).
    let tax_rate = if store.is_vat_exempt {
        Decimal::ZERO
    } else {
        sqlx::query_scalar!(
            r#"
            SELECT tr.rate
            FROM tax_rules tr
            JOIN tax_classes ctc ON ctc.id = tr.customer_tax_class_id
            WHERE tr.product_tax_class_id = $1
              AND ctc.code = 'customer_retail'
              AND tr.country_code = $2
              AND tr.region_code = ''
              AND tr.postcode_pattern = ''
              AND tr.valid_period @> now()
            ORDER BY tr.priority DESC, tr.id ASC
            LIMIT 1
            "#,
            row.tax_class_id,
            store.default_country.trim(),
        )
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
        .ok_or_else(|| GelyanError::Internal {
            message: format!(
                "missing active tax_rules entry for product {} in default country {}",
                row.sku,
                store.default_country.trim()
            ),
        })?
    };

    let (effective_price, tax_included) = resolve_effective_catalog_price(
        row.price,
        row.tax_included,
        row.promo_price,
        row.promo_tax_included,
    );
    let rounded_price = round_currency(effective_price, minor_units);
    let money = Money::new(rounded_price, currency);
    let price_display = money.display_for_locale_with_minor_units(&store.locale, minor_units);

    let eval_ts = OffsetDateTime::now_utc();
    let omnibus = compute_omnibus_reference_for_locale(
        pool,
        row.id,
        store.channel_id,
        currency,
        eval_ts,
        &store.locale,
    )
    .await?;
    let unit_price = compute_unit_price_for_locale(
        money,
        minor_units,
        row.unit_measure.as_deref(),
        row.unit_quantity,
        &store.locale,
    );
    let media = list_product_media_rows(pool, row.id).await?;

    let tier_rows: Vec<TierPriceRow> = sqlx::query!(
        r#"
        SELECT min_qty, price, tax_included
        FROM product_prices
        WHERE product_id = $1
          AND channel_id = $2
          AND customer_group_id IS NULL
          AND currency_code = $3
          AND min_qty > 1
          AND valid_period @> now()
        "#,
        row.id,
        store.channel_id,
        store.currency_code.trim(),
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?
    .into_iter()
    .map(|r| TierPriceRow {
        min_qty: r.min_qty,
        price: r.price,
        tax_included: r.tax_included,
    })
    .collect();
    let tier_prices = effective_tier_prices(
        row.price,
        row.tax_included,
        row.promo_price,
        row.promo_tax_included,
        &tier_rows,
    )
    .into_iter()
    .map(|(min_qty, unit)| {
        let unit_money = Money::new(round_currency(unit, minor_units), currency);
        StorefrontTierPrice {
            min_qty: min_qty.to_string(),
            unit_price_display: unit_money
                .display_for_locale_with_minor_units(&store.locale, minor_units),
            unit_measure_price_display: compute_unit_price_for_locale(
                unit_money,
                minor_units,
                row.unit_measure.as_deref(),
                row.unit_quantity,
                &store.locale,
            )
            .map(|u| u.unit_price_display),
            unit_price: unit_money,
        }
    })
    .collect();

    let manage_stock = row.manage_stock.unwrap_or(true);
    let allow_backorder = row.allow_backorder.unwrap_or(false);
    let available = match (row.quantity, row.reserved_qty) {
        (Some(qty), Some(res)) => (qty - res).max(Decimal::ZERO),
        _ => Decimal::ZERO,
    };
    let in_stock = !manage_stock || allow_backorder || available > Decimal::ZERO;

    let breadcrumbs = load_product_trail(pool, store.store_id, row.id).await?;

    Ok(ResolvedStorefrontRoute::Product {
        http_status: 200,
        canonical_path: path.clone(),
        product: Box::new(StorefrontProductDetail {
            breadcrumbs,
            id: row.id,
            sku: row.sku,
            product_type: row.product_type,
            name: row.name,
            slug: row.slug,
            path,
            short_description: row.short_description,
            description: row.description,
            meta_title: row.meta_title,
            meta_description: row.meta_description,
            price: money,
            price_display,
            tax_included,
            tax_rate_percent: format_rate(tax_rate, 2),
            in_stock,
            manage_stock,
            allow_backorder,
            weight_grams: row.weight_grams,
            unit_measure: row.unit_measure,
            unit_quantity: row.unit_quantity.map(|q| q.normalize().to_string()),
            unit_price,
            is_withdrawal_excluded: row.is_withdrawal_excluded,
            withdrawal_exclusion_reason: row.withdrawal_exclusion_reason,
            gpsr_manufacturer: row.gpsr_manufacturer,
            gpsr_eu_responsible: row.gpsr_eu_responsible,
            gpsr_safety_warnings_i18n: row.gpsr_safety_warnings_i18n,
            attributes: row.attributes,
            attributes_i18n: row.attributes_i18n,
            omnibus,
            media,
            tier_prices,
        }),
    })
}

async fn resolve_storefront_category(
    pool: &PgPool,
    store: &ActiveStoreRow,
    currency: CurrencyCode,
    minor_units: u32,
    category_id: Uuid,
    canonical_path: String,
    page: u32,
) -> Result<ResolvedStorefrontRoute, GelyanError> {
    let cat = sqlx::query!(
        r#"
        SELECT c.id, c.path::text AS "ltree_path!", ct.name, ct.slug, ct.description, ct.meta_title, ct.meta_description
        FROM categories c
        JOIN category_translations ct ON ct.category_id = c.id AND ct.store_id = $2
        WHERE c.id = $1 AND c.is_active = TRUE
        "#,
        category_id,
        store.store_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("category '{canonical_path}'"),
    })?;

    let product_rows = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.sku,
            pt.name,
            pt.slug,
            pt.short_description,
            COALESCE(ra.path, pt.slug) AS "path!",
            pp.price,
            pp.tax_included,
            promo.promotional_price AS "promo_price?",
            promo.tax_included AS "promo_tax_included?",
            inv.quantity AS "quantity?",
            inv.reserved_qty AS "reserved_qty?",
            inv.manage_stock AS "manage_stock?",
            inv.allow_backorder AS "allow_backorder?",
            media.storage_key AS "image_key?",
            media.width AS "image_width?",
            media.height AS "image_height?",
            media.variants AS "image_variants?",
            COUNT(*) OVER () AS "total_products!"
        FROM products p
        -- One row per product (no DISTINCT ON, which forced an ORDER BY p.id): its display rank is
        -- the lowest merchandising `position` among its links to the category subtree.
        JOIN LATERAL (
            SELECT MIN(pc_link.position) AS link_position
            FROM product_categories pc_link
            JOIN categories desc_c ON desc_c.id = pc_link.category_id AND desc_c.is_active = TRUE
            WHERE pc_link.product_id = p.id
              AND desc_c.path <@ text2ltree($4)
        ) rank ON rank.link_position IS NOT NULL
        JOIN product_channels pc
          ON pc.product_id = p.id
         AND pc.channel_id = $1
         AND pc.is_enabled = TRUE
        JOIN product_translations pt
          ON pt.product_id = p.id
         AND pt.store_id = $2
        JOIN LATERAL (
            SELECT price, tax_included
            FROM product_prices
            WHERE product_id = p.id
              AND channel_id = $1
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND min_qty = 1
              AND valid_period @> now()
            ORDER BY updated_at DESC
            LIMIT 1
        ) pp ON TRUE
        LEFT JOIN LATERAL (
            SELECT promotional_price, tax_included
            FROM product_promotions
            WHERE product_id = p.id
              AND channel_id = $1
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND valid_period @> now()
            ORDER BY promotional_price ASC
            LIMIT 1
        ) promo ON TRUE
        LEFT JOIN route_aliases ra
          ON ra.store_id = $2
         AND ra.target_type = 'product'
         AND ra.target_id = p.id
         AND ra.http_status = 200
        LEFT JOIN inventory_items inv
          ON inv.product_id = p.id
         AND inv.source_code = 'default'
        LEFT JOIN LATERAL (
            SELECT storage_key, width, height, variants
            FROM product_media
            WHERE product_id = p.id
            ORDER BY CASE WHEN role = 'main' THEN 0 ELSE 1 END ASC, position ASC, created_at ASC
            LIMIT 1
        ) media ON TRUE
        WHERE p.status = 'active'
          AND p.visibility IN ('catalog_search', 'catalog')
        ORDER BY rank.link_position ASC, pt.name ASC, p.id ASC
        LIMIT $5 OFFSET $6
        "#,
        store.channel_id,
        store.store_id,
        store.currency_code.trim(),
        cat.ltree_path,
        i64::from(CATEGORY_PAGE_SIZE),
        i64::from(page - 1) * i64::from(CATEGORY_PAGE_SIZE),
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    if product_rows.is_empty() && page > 1 {
        return Err(GelyanError::NotFound {
            resource: format!("category '{canonical_path}' page {page}"),
        });
    }
    let total_products = product_rows.first().map_or(0, |row| row.total_products);
    let breadcrumbs = load_category_trail(pool, store.store_id, &cat.ltree_path, false).await?;

    let eval_ts = OffsetDateTime::now_utc();
    let mut products = Vec::with_capacity(product_rows.len());
    for row in product_rows {
        let (effective_price, tax_included) = resolve_effective_catalog_price(
            row.price,
            row.tax_included,
            row.promo_price,
            row.promo_tax_included,
        );
        let rounded_price = round_currency(effective_price, minor_units);
        let money = Money::new(rounded_price, currency);
        let price_display = money.display_for_locale_with_minor_units(&store.locale, minor_units);
        let in_stock = match (
            row.manage_stock,
            row.allow_backorder,
            row.quantity,
            row.reserved_qty,
        ) {
            (Some(false), _, _, _) | (_, Some(true), _, _) => true,
            (Some(true), Some(false), Some(qty), Some(res)) => (qty - res) > Decimal::ZERO,
            _ => false,
        };
        let omnibus = if row.promo_price.is_some() {
            compute_omnibus_reference_for_locale(
                pool,
                row.id,
                store.channel_id,
                currency,
                eval_ts,
                &store.locale,
            )
            .await?
        } else {
            None
        };
        products.push(StorefrontProductSummary {
            id: row.id,
            sku: row.sku,
            name: row.name,
            slug: row.slug,
            path: row.path,
            short_description: row.short_description,
            price: money,
            price_display,
            tax_included,
            in_stock,
            image_variants: row.image_key.as_deref().map_or_else(Vec::new, |k| {
                crate::media::media_image_variants(
                    k,
                    row.image_width,
                    row.image_height,
                    row.image_variants
                        .as_ref()
                        .unwrap_or(&serde_json::Value::Null),
                )
            }),
            image_url: row.image_key.map(|k| format!("/media/{k}")),
            omnibus,
        });
    }

    Ok(ResolvedStorefrontRoute::Category {
        http_status: 200,
        canonical_path: canonical_path.clone(),
        category: Box::new(StorefrontCategoryDetail {
            id: cat.id,
            name: cat.name,
            slug: cat.slug,
            canonical_path,
            description: cat.description,
            meta_title: cat.meta_title,
            meta_description: cat.meta_description,
            breadcrumbs,
            products,
            total_products,
            page,
            page_size: CATEGORY_PAGE_SIZE,
        }),
    })
}

/// Active categories on the ltree path of `ltree_path` that own a canonical route, root first.
/// `include_self` keeps the category at `ltree_path` itself (product pages).
async fn load_category_trail(
    pool: &PgPool,
    store_id: Uuid,
    ltree_path: &str,
    include_self: bool,
) -> Result<Vec<StorefrontBreadcrumb>, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT DISTINCT ON (nlevel(c.path), c.id) ct.name, ra.path
        FROM categories c
        JOIN category_translations ct ON ct.category_id = c.id AND ct.store_id = $1
        JOIN route_aliases ra
          ON ra.store_id = $1
         AND ra.target_type = 'category'
         AND ra.target_id = c.id
         AND ra.http_status = 200
        WHERE c.is_active = TRUE
          AND c.path @> text2ltree($2)
          AND ($3 OR c.path <> text2ltree($2))
        ORDER BY nlevel(c.path) ASC, c.id ASC, ra.created_at DESC
        "#,
        store_id,
        ltree_path,
        include_self,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    // `DISTINCT ON`: one row per category (its newest canonical alias), root first.
    Ok(rows
        .into_iter()
        .map(|row| StorefrontBreadcrumb {
            name: row.name,
            path: row.path,
        })
        .collect())
}

/// Trail of the product's primary category: its lowest-position active category link.
async fn load_product_trail(
    pool: &PgPool,
    store_id: Uuid,
    product_id: Uuid,
) -> Result<Vec<StorefrontBreadcrumb>, GelyanError> {
    let primary = sqlx::query_scalar!(
        r#"
        SELECT c.path::text AS "ltree_path!"
        FROM product_categories pcat
        JOIN categories c ON c.id = pcat.category_id AND c.is_active = TRUE
        WHERE pcat.product_id = $1
        ORDER BY pcat.position ASC, nlevel(c.path) DESC, c.id ASC
        LIMIT 1
        "#,
        product_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    match primary {
        Some(ltree_path) => load_category_trail(pool, store_id, &ltree_path, true).await,
        None => Ok(Vec::new()),
    }
}

pub(crate) fn parse_currency(raw: &str) -> Result<CurrencyCode, GelyanError> {
    CurrencyCode::parse(raw.trim()).map_err(|err| GelyanError::Internal {
        message: format!("invalid currency code in database: {err}"),
    })
}

fn db_err(err: sqlx::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("catalog database error: {err}"),
    }
}

#[cfg(test)]
mod tier_price_tests {
    use super::*;

    fn tier(min_qty: i64, price: i64) -> TierPriceRow {
        TierPriceRow {
            min_qty: Decimal::from(min_qty),
            price: Decimal::from(price),
            tax_included: true,
        }
    }

    #[test]
    fn tiers_mirror_the_cart_rule_and_skip_useless_breaks() {
        // Base 100, tiers 5 -> 90, 10 -> 80, 20 -> 95 (useless: not lower than 80).
        let out = effective_tier_prices(
            Decimal::from(100),
            true,
            None,
            None,
            &[tier(10, 80), tier(5, 90), tier(20, 95), tier(1, 70)],
        );
        assert_eq!(
            out,
            vec![
                (Decimal::from(5), Decimal::from(90)),
                (Decimal::from(10), Decimal::from(80))
            ]
        );
    }

    #[test]
    fn a_lower_running_promotion_wins_like_in_the_cart() {
        // Promo 85 beats the 5+ tier (90): that break brings nothing and is not advertised;
        // the 10+ tier (80) is still cheaper than the promo.
        let out = effective_tier_prices(
            Decimal::from(100),
            true,
            Some(Decimal::from(85)),
            Some(true),
            &[tier(5, 90), tier(10, 80)],
        );
        assert_eq!(out, vec![(Decimal::from(10), Decimal::from(80))]);
    }

    #[test]
    fn tiers_on_another_tax_basis_are_ignored() {
        let mut ht = tier(5, 50);
        ht.tax_included = false;
        assert!(effective_tier_prices(Decimal::from(100), true, None, None, &[ht]).is_empty());
    }
}
