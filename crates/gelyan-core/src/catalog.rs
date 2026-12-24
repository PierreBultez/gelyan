//! Storefront catalog read services (`GET /api/store/v1/bootstrap` & `GET /api/store/v1/resolve`).
//!
//! All queries are strictly read-only and stateless (cookieless) so Angular v22 SSR
//! `HTTP_TRANSFER_CACHE_ORIGIN_MAP` reuses responses without duplicate client calls.

use std::collections::{BTreeMap, HashMap};

use gelyan_ext::MediaImageVariant;
use gelyan_types::{
    CurrencyCode, DEFAULT_DISPLAY_LOCALE, GelyanError, Money, format_rate, round_currency,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::photos::{ResolvedPhotos, card_image, resolve_product_photos};
use crate::pricing::{
    OmnibusReferenceView, UnitPriceDisplay, compute_omnibus_reference_for_locale,
    compute_storefront_omnibus_batch, compute_unit_price_for_locale, convert_tax_basis,
};
use crate::products::ProductMediaView;
use crate::swatches::{
    StoreSwatchSettings, StorefrontSwatchVisual, load_store_swatch_settings, resolve_swatch_visual,
};
use crate::variants::{PricedVariantCandidate, aggregate_configurable_price_pool};

/// Active shipping/billing country exposed in storefront bootstrap for checkout dropdowns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontCountry {
    pub code: String,
    pub name_fr: String,
    pub name_en: String,
    pub is_eu_vat_territory: bool,
}

/// Store-wide swatch configuration exposed in `GET /api/store/v1/bootstrap` (Spec §6.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontSwatchConfig {
    pub show_out_of_stock_variants: bool,
    pub show_swatches_in_product_list: bool,
    pub swatches_per_product: u32,
    pub show_swatch_tooltip: bool,
    pub gallery_switch_strategy: String,
}

impl From<StoreSwatchSettings> for StorefrontSwatchConfig {
    fn from(s: StoreSwatchSettings) -> Self {
        Self {
            show_out_of_stock_variants: s.show_out_of_stock_variants,
            show_swatches_in_product_list: s.show_swatches_in_product_list,
            swatches_per_product: s.swatches_per_product,
            show_swatch_tooltip: s.show_swatch_tooltip,
            gallery_switch_strategy: s.gallery_switch_strategy.as_str().to_owned(),
        }
    }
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
    pub swatch_config: StorefrontSwatchConfig,
    pub countries: Vec<StorefrontCountry>,
    pub featured_products: Vec<StorefrontProductSummary>,
}

/// Single swatch option surfaced on a product card (`StorefrontProductSummary.list_swatches`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontCardSwatchOption {
    pub code: String,
    pub label: String,
    pub visual: StorefrontSwatchVisual,
    pub in_stock: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_image_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preview_image_variants: Vec<MediaImageVariant>,
    pub target_query: String,
}

/// Primary swatch strip surfaced on home, category, and search product cards (Spec §6.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontProductCardSwatches {
    pub attribute_code: String,
    pub attribute_label: String,
    pub display_mode: String,
    pub options: Vec<StorefrontCardSwatchOption>,
    pub overflow_count: u32,
}

/// Compact product card surfaced on the home/bootstrap and category payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontProductSummary {
    pub id: Uuid,
    pub sku: String,
    pub product_type: String,
    pub name: String,
    pub slug: String,
    pub path: String,
    pub short_description: Option<String>,
    pub price: Money,
    pub price_display: String,
    pub has_price_range: bool,
    pub tax_included: bool,
    pub in_stock: bool,
    pub image_url: Option<String>,
    /// Responsive WebP/AVIF candidates of `image_url` (`m21`; empty for legacy media).
    pub image_variants: Vec<MediaImageVariant>,
    pub omnibus: Option<OmnibusReferenceView>,
    pub list_swatches: Option<StorefrontProductCardSwatches>,
    /// Axis query of the representative filtered variant, already URL-encoded.
    pub variant_query: Option<String>,
}

/// Option entry inside a configurable axis on the product detail page (Spec §6.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontVariantAxisOption {
    pub code: String,
    pub label: String,
    pub visual: StorefrontSwatchVisual,
    pub has_in_stock_variant: bool,
}

/// Ordered variant axis exposed on a configurable product detail page (Spec §6.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontVariantAxis {
    pub attribute_id: Uuid,
    pub code: String,
    pub label: String,
    pub display_mode: String,
    pub update_preview_image: bool,
    pub use_product_image_for_swatch: bool,
    pub options: Vec<StorefrontVariantAxisOption>,
}

/// Concrete purchasable variant payload embedded in `StorefrontConfigurableData` (Spec §6.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontProductVariant {
    pub id: Uuid,
    pub sku: String,
    pub product_type: String,
    pub option_values: BTreeMap<String, String>,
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
    pub omnibus: Option<OmnibusReferenceView>,
    pub tier_prices: Vec<StorefrontTierPrice>,
    pub media: Vec<ProductMediaView>,
}

/// Configurable product payload embedded on `StorefrontProductDetail` (Spec §6.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontConfigurableData {
    pub has_price_range: bool,
    pub axes: Vec<StorefrontVariantAxis>,
    pub variants: Vec<StorefrontProductVariant>,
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
    /// Present iff `product_type == "configurable"` (Spec §6.3).
    pub configurable: Option<StorefrontConfigurableData>,
    /// « À porter avec »: at most four cards, in the merchant's order.
    pub related_products: Vec<StorefrontProductSummary>,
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
    CmsPage {
        http_status: u16,
        canonical_path: String,
        page: Box<crate::cms::CmsRenderPage>,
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

/// Unit price of a simple product in listings, on the channel's display basis (`m18`, P1.4f):
/// the base price and the promotion are both converted to `channel_tax_included` with the
/// product's VAT rate, and the promotion wins when strictly lower — the comparison the cart
/// makes, and the one configurable variants use. Listing cards, search documents (price
/// filter, bounds and sort) and the SQL sort therefore compare amounts on one basis.
/// Without a rate (no active tax rule) amounts on different bases cannot be compared: the
/// price stays on its own basis, as [`resolve_effective_catalog_price`] gives it.
pub(crate) fn simple_price_on_channel_basis(
    base_price: Decimal,
    base_tax_included: bool,
    promo_price: Option<Decimal>,
    promo_tax_included: Option<bool>,
    channel_tax_included: bool,
    vat_rate_percent: Option<Decimal>,
    minor_units: u32,
) -> (Decimal, bool) {
    let to_channel = |amount: Decimal, tax_included: bool| {
        if tax_included == channel_tax_included {
            Some(amount)
        } else {
            vat_rate_percent
                .map(|rate| convert_tax_basis(amount, channel_tax_included, rate, minor_units))
        }
    };
    let Some(base) = to_channel(base_price, base_tax_included) else {
        return resolve_effective_catalog_price(
            base_price,
            base_tax_included,
            promo_price,
            promo_tax_included,
        );
    };
    let promo = promo_price
        .zip(promo_tax_included)
        .and_then(|(amount, tax_included)| to_channel(amount, tax_included));
    match promo {
        Some(promo) if promo < base => (promo, channel_tax_included),
        _ => (base, channel_tax_included),
    }
}

/// Which visibility a listing shows (`products.visibility`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardVisibility {
    /// Category pages and `/resolve`: `catalog_search` or `catalog`.
    Catalog,
    /// Search page: `catalog_search` or `search`.
    Search,
    /// Products reached by a link chosen by the merchant: any visible product.
    Linked,
}

impl CardVisibility {
    fn allowed(self) -> Vec<String> {
        match self {
            Self::Catalog => vec!["catalog_search".to_owned(), "catalog".to_owned()],
            Self::Search => vec!["catalog_search".to_owned(), "search".to_owned()],
            Self::Linked => vec![
                "catalog_search".to_owned(),
                "catalog".to_owned(),
                "search".to_owned(),
            ],
        }
    }
}

impl From<gelyan_ext::SearchScope> for CardVisibility {
    fn from(scope: gelyan_ext::SearchScope) -> Self {
        match scope {
            gelyan_ext::SearchScope::Catalog => Self::Catalog,
            gelyan_ext::SearchScope::Search => Self::Search,
        }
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

/// Active store id using the storefront's canonical default-store order. Shared by routes that
/// accept an optional store selector (catalog, contact) so an omitted selector always targets
/// the same merchant.
pub async fn resolve_active_store_id(
    pool: &PgPool,
    store_code: Option<&str>,
) -> Result<Uuid, GelyanError> {
    Ok(resolve_active_store(pool, store_code).await?.store_id)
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
    let swatch_settings =
        load_store_swatch_settings(pool, store.channel_id, store.store_id).await?;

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
            p.product_type,
            pt.name,
            pt.slug,
            pt.short_description,
            COALESCE(ra.path, pt.slug) AS "path!",
            pp.price AS "price?",
            pp.tax_included AS "tax_included?",
            tax.rate AS "tax_rate?",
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
        LEFT JOIN LATERAL (
            SELECT CASE WHEN $4::boolean THEN 0::numeric ELSE (
                SELECT tr.rate
                FROM tax_rules tr JOIN tax_classes tc ON tc.id = tr.customer_tax_class_id
                WHERE tr.product_tax_class_id = p.tax_class_id AND tc.code = 'customer_retail'
                  AND tr.country_code = $5 AND tr.region_code = '' AND tr.postcode_pattern = ''
                  AND tr.valid_period @> now()
                ORDER BY tr.priority DESC, tr.id
                LIMIT 1
            ) END AS rate
        ) tax ON TRUE
        LEFT JOIN LATERAL (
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
        ) pp ON p.product_type <> 'configurable'
        LEFT JOIN LATERAL (
            SELECT promotional_price, tax_included
            FROM product_promotions
            WHERE product_id = p.id
              AND channel_id = $1
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND valid_period @> now()
            ORDER BY catalog_amount_on_tax_basis(promotional_price, tax_included, $6, COALESCE(tax.rate, 0)), id
            LIMIT 1
        ) promo ON p.product_type <> 'configurable'
        LEFT JOIN route_aliases ra
          ON ra.store_id = $2
         AND ra.target_type = 'product'
         AND ra.target_id = p.id
         AND ra.http_status = 200
        LEFT JOIN inventory_items inv
          ON inv.product_id = p.id
         AND inv.source_code = 'default'
        WHERE p.status = 'active'
          AND p.visibility IN ('catalog_search', 'catalog')
          AND (
              (p.product_type <> 'configurable' AND pp.price IS NOT NULL)
              OR (
                  p.product_type = 'configurable'
                  AND EXISTS (
                      SELECT 1
                      FROM products ch
                      JOIN product_channels ch_pc
                        ON ch_pc.product_id = ch.id AND ch_pc.channel_id = $1 AND ch_pc.is_enabled = TRUE
                      JOIN product_prices ch_pp
                        ON ch_pp.product_id = ch.id AND ch_pp.channel_id = $1
                       AND ch_pp.customer_group_id IS NULL AND ch_pp.currency_code = $3
                       AND ch_pp.min_qty = 1 AND ch_pp.valid_period @> now()
                      WHERE ch.parent_id = p.id AND ch.status = 'active'
                  )
              )
          )
        ORDER BY p.created_at ASC, p.id ASC
        LIMIT 24
        "#,
        store.channel_id,
        store.store_id,
        store.currency_code.trim(),
        store.is_vat_exempt,
        store.default_country.trim(),
        store.default_tax_included,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let ids: Vec<Uuid> = product_rows.iter().map(|row| row.id).collect();
    let photos = load_photos(pool, &ids).await?;
    let eval_ts = OffsetDateTime::now_utc();
    let mut featured_products = Vec::with_capacity(product_rows.len());
    for row in product_rows {
        let (mut image_url, mut image_variants) = card_image(&photos, row.id);

        if row.product_type == "configurable" {
            let Some(cfg) = load_configurable_card_summary(
                pool,
                &store,
                currency,
                minor_units,
                row.id,
                &swatch_settings,
                eval_ts,
                None,
            )
            .await?
            else {
                continue;
            };
            if (image_url.is_none() || cfg.prefer_variant_image)
                && let Some((url, variants)) = cfg.variant_image
            {
                image_url = Some(url);
                image_variants = variants;
            }
            featured_products.push(StorefrontProductSummary {
                id: row.id,
                sku: row.sku,
                product_type: row.product_type,
                name: row.name,
                slug: row.slug,
                path: row.path,
                short_description: row.short_description,
                price: cfg.price,
                price_display: cfg.price_display,
                has_price_range: cfg.has_price_range,
                tax_included: cfg.tax_included,
                in_stock: cfg.in_stock,
                image_url,
                image_variants,
                omnibus: cfg.omnibus,
                list_swatches: cfg.list_swatches,
                variant_query: cfg.variant_query,
            });
            continue;
        }

        let (Some(base_price), Some(base_tax_included)) = (row.price, row.tax_included) else {
            continue;
        };
        let (effective_price, tax_included) = simple_price_on_channel_basis(
            base_price,
            base_tax_included,
            row.promo_price,
            row.promo_tax_included,
            store.default_tax_included,
            row.tax_rate,
            minor_units,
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
            .filter(|view| {
                view.current_price == money && tax_included == store.default_tax_included
            })
        } else {
            None
        };

        featured_products.push(StorefrontProductSummary {
            id: row.id,
            sku: row.sku,
            product_type: row.product_type,
            name: row.name,
            slug: row.slug,
            path: row.path,
            short_description: row.short_description,
            price: money,
            price_display,
            has_price_range: false,
            tax_included,
            in_stock,
            image_variants,
            image_url,
            omnibus,
            list_swatches: None,
            variant_query: None,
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
        swatch_config: StorefrontSwatchConfig::from(swatch_settings),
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
    let swatch_settings =
        load_store_swatch_settings(pool, store.channel_id, store.store_id).await?;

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

    if alias.target_type == "cms_page" {
        let page_id = alias.target_id.ok_or_else(|| GelyanError::NotFound {
            resource: format!("CMS page for route '{path}'"),
        })?;
        let page = crate::cms::resolve_cms_page(pool, store.store_id, page_id)
            .await?
            .ok_or_else(|| GelyanError::NotFound {
                resource: format!("CMS page for route '{path}'"),
            })?;
        return Ok(ResolvedStorefrontRoute::CmsPage {
            http_status: 200,
            canonical_path: path,
            page: Box::new(page),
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
            (p.is_withdrawal_excluded OR COALESCE(parent.is_withdrawal_excluded, FALSE)) AS "is_withdrawal_excluded!",
            CASE WHEN p.is_withdrawal_excluded THEN p.withdrawal_exclusion_reason
                 ELSE parent.withdrawal_exclusion_reason END AS withdrawal_exclusion_reason,
            COALESCE(p.gpsr_manufacturer, parent.gpsr_manufacturer) AS gpsr_manufacturer,
            COALESCE(p.gpsr_eu_responsible, parent.gpsr_eu_responsible) AS gpsr_eu_responsible,
            COALESCE(p.gpsr_safety_warnings_i18n, parent.gpsr_safety_warnings_i18n) AS gpsr_safety_warnings_i18n,
            p.attributes,
            pt.name,
            pt.slug,
            pt.short_description,
            pt.description,
            pt.meta_title,
            pt.meta_description,
            pt.attributes_i18n,
            pp.price AS "price?",
            pp.tax_included AS "tax_included?",
            promo.promotional_price AS "promo_price?",
            promo.tax_included AS "promo_tax_included?",
            inv.quantity AS "quantity?",
            inv.reserved_qty AS "reserved_qty?",
            inv.manage_stock AS "manage_stock?",
            inv.allow_backorder AS "allow_backorder?"
        FROM products p
        LEFT JOIN products parent ON parent.id = p.parent_id
        JOIN product_channels pc
          ON pc.product_id = p.id
         AND pc.channel_id = $1
         AND pc.is_enabled = TRUE
        JOIN product_translations pt
          ON pt.product_id = p.id
         AND pt.store_id = $2
        LEFT JOIN LATERAL (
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
        ) pp ON p.product_type <> 'configurable'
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
        ) promo ON p.product_type <> 'configurable'
        LEFT JOIN inventory_items inv
          ON inv.product_id = p.id
         AND inv.source_code = 'default'
        WHERE p.id = $4
          AND p.status = 'active'
          AND p.visibility <> 'not_visible'
          AND (p.product_type = 'configurable' OR pp.price IS NOT NULL)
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

    let eval_ts = OffsetDateTime::now_utc();
    let media = load_photos(pool, &[row.id])
        .await?
        .remove(&row.id)
        .map(|photos| photos.media)
        .unwrap_or_default();
    let breadcrumbs = load_product_trail(pool, store.store_id, row.id).await?;
    let related_products =
        crate::product_links::load_storefront_product_links(pool, &store, row.id).await?;

    if row.product_type == "configurable" {
        let Some(bundle) = load_configurable_detail_bundle(
            pool,
            &store,
            currency,
            minor_units,
            &ConfigurableParentMeta {
                id: row.id,
                is_withdrawal_excluded: row.is_withdrawal_excluded,
                withdrawal_exclusion_reason: row.withdrawal_exclusion_reason.clone(),
                gpsr_manufacturer: row.gpsr_manufacturer.clone(),
                gpsr_eu_responsible: row.gpsr_eu_responsible.clone(),
                gpsr_safety_warnings_i18n: row.gpsr_safety_warnings_i18n.clone(),
            },
            &swatch_settings,
            eval_ts,
        )
        .await?
        else {
            return Err(GelyanError::NotFound {
                resource: format!("product '{path}'"),
            });
        };

        return Ok(ResolvedStorefrontRoute::Product {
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
                price: bundle.price,
                price_display: bundle.price_display,
                tax_included: bundle.tax_included,
                tax_rate_percent: bundle.tax_rate_percent,
                in_stock: bundle.in_stock,
                manage_stock: false,
                allow_backorder: false,
                weight_grams: None,
                unit_measure: None,
                unit_quantity: None,
                unit_price: None,
                is_withdrawal_excluded: row.is_withdrawal_excluded,
                withdrawal_exclusion_reason: row.withdrawal_exclusion_reason,
                gpsr_manufacturer: row.gpsr_manufacturer,
                gpsr_eu_responsible: row.gpsr_eu_responsible,
                gpsr_safety_warnings_i18n: row.gpsr_safety_warnings_i18n,
                attributes: row.attributes,
                attributes_i18n: row.attributes_i18n,
                omnibus: bundle.omnibus,
                media,
                tier_prices: Vec::new(),
                configurable: Some(bundle.configurable),
                related_products,
            }),
        });
    }

    let (Some(base_price), Some(base_tax_included)) = (row.price, row.tax_included) else {
        return Err(GelyanError::NotFound {
            resource: format!("product '{path}'"),
        });
    };

    // Fail closed if tax_rules is missing for a non-exempt legal entity (`vat-and-rounding.md §2.3`).
    let tax_rate = resolve_storefront_tax_rate(pool, &store, row.tax_class_id, &row.sku).await?;

    // Same basis and promotion choice as the listing cards and the cart (P14F-022).
    let (effective_price, tax_included) = simple_price_on_channel_basis(
        base_price,
        base_tax_included,
        row.promo_price,
        row.promo_tax_included,
        store.default_tax_included,
        Some(tax_rate),
        minor_units,
    );
    let rounded_price = round_currency(effective_price, minor_units);
    let money = Money::new(rounded_price, currency);
    let price_display = money.display_for_locale_with_minor_units(&store.locale, minor_units);

    let omnibus = compute_omnibus_reference_for_locale(
        pool,
        row.id,
        store.channel_id,
        currency,
        eval_ts,
        &store.locale,
    )
    .await?
    .filter(|view| view.current_price == money && tax_included == store.default_tax_included);
    let unit_price = compute_unit_price_for_locale(
        money,
        minor_units,
        row.unit_measure.as_deref(),
        row.unit_quantity,
        &store.locale,
    );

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
    // Tiers are kept on the row's basis, then shown on the unit price's basis; a tier no
    // cheaper than that unit price (a promotion on the other basis may beat it) is left out.
    let tier_prices = effective_tier_prices(
        base_price,
        base_tax_included,
        row.promo_price,
        row.promo_tax_included,
        &tier_rows,
    )
    .into_iter()
    .map(|(min_qty, unit)| {
        let unit = if base_tax_included == tax_included {
            unit
        } else {
            convert_tax_basis(unit, tax_included, tax_rate, minor_units)
        };
        (min_qty, unit)
    })
    .filter(|(_, unit)| round_currency(*unit, minor_units) < rounded_price)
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
            configurable: None,
            related_products,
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

    let (ids, total_products) = category_listing_ids_sql(
        pool,
        store,
        Some(&cat.ltree_path),
        SqlListingSort::Position,
        false,
        i64::from(CATEGORY_PAGE_SIZE),
        i64::from(page - 1) * i64::from(CATEGORY_PAGE_SIZE),
    )
    .await?;

    if ids.is_empty() && page > 1 {
        return Err(GelyanError::NotFound {
            resource: format!("category '{canonical_path}' page {page}"),
        });
    }
    let breadcrumbs = load_category_trail(pool, store.store_id, &cat.ltree_path, false).await?;
    let products = load_storefront_cards(
        pool,
        store,
        currency,
        minor_units,
        &ids,
        CardVisibility::Catalog,
        None,
        false,
    )
    .await?;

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

/// Order of a SQL category listing (the `/resolve` page and the search-engine fallback).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlListingSort {
    /// Lowest merchandising `position` among the product's links to the subtree, then name.
    Position,
    /// `created_at` descending.
    Newest,
    /// First publication in the store's channel, newest first, then id (home page).
    FirstPublished,
    /// Displayed price on the channel's basis (simple product, or the configurable's starting
    /// price: cheapest variant in stock, else cheapest variant).
    PriceAsc,
    PriceDesc,
}

/// Ids (in display order) and total of the listable products of a category subtree (of the whole
/// store without a category): active,
/// visible in the catalogue, enabled in the store's channel, priced (or a configurable with an
/// active priced variant), and in stock when `require_in_stock`.
pub(crate) async fn category_listing_ids_sql(
    pool: &PgPool,
    store: &ActiveStoreRow,
    category_ltree_path: Option<&str>,
    sort: SqlListingSort,
    require_in_stock: bool,
    limit: i64,
    offset: i64,
) -> Result<(Vec<Uuid>, i64), GelyanError> {
    let sort_code = match sort {
        SqlListingSort::Position => "position",
        SqlListingSort::Newest => "newest",
        SqlListingSort::FirstPublished => "first_published",
        SqlListingSort::PriceAsc => "price_asc",
        SqlListingSort::PriceDesc => "price_desc",
    };
    let rows = sqlx::query!(
        r#"
        WITH listable AS (
            SELECT
                p.id,
                p.created_at,
                CASE WHEN $6 = 'first_published' THEN (
                    SELECT MIN(lower(pub.offered))
                    FROM product_publications pub
                    WHERE pub.product_id = p.id AND pub.channel_id = $1
                ) END AS first_published_at,
                pt.name,
                rank.link_position,
                CASE WHEN p.product_type = 'configurable' THEN cfg.min_price ELSE eff.price END AS sort_price,
                CASE WHEN p.product_type = 'configurable' THEN cfg.any_in_stock ELSE eff.in_stock END AS in_stock
            FROM products p
            -- One row per product: its display rank is the lowest merchandising `position`
            -- among its links to the category subtree.
            JOIN LATERAL (
                SELECT MIN(pc_link.position) AS link_position
                FROM product_categories pc_link
                JOIN categories desc_c ON desc_c.id = pc_link.category_id AND desc_c.is_active = TRUE
                WHERE pc_link.product_id = p.id
                  AND desc_c.path <@ text2ltree($4::text)
            ) rank ON rank.link_position IS NOT NULL OR $4::text IS NULL
            JOIN product_channels pc
              ON pc.product_id = p.id AND pc.channel_id = $1 AND pc.is_enabled = TRUE
            JOIN product_translations pt
              ON pt.product_id = p.id AND pt.store_id = $2
            -- Prices are compared on the channel's display basis (`m18`): a price recorded
            -- excluding VAT in a VAT-inclusive channel is converted with the product's rate,
            -- and a promotion wins when lower on that basis (`simple_price_on_channel_basis`).
            LEFT JOIN LATERAL (
                SELECT CASE WHEN $9::boolean THEN 0::numeric ELSE (
                    SELECT tr.rate
                    FROM tax_rules tr JOIN tax_classes tc ON tc.id = tr.customer_tax_class_id
                    WHERE tr.product_tax_class_id = p.tax_class_id AND tc.code = 'customer_retail'
                      AND tr.country_code = $10 AND tr.region_code = '' AND tr.postcode_pattern = ''
                      AND tr.valid_period @> now()
                    ORDER BY tr.priority DESC, tr.id
                    LIMIT 1
                ) END AS rate
            ) tax ON p.product_type <> 'configurable'
            LEFT JOIN LATERAL (
                SELECT
                    CASE WHEN promo.amount IS NOT NULL AND promo.amount < pp.amount
                         THEN promo.amount ELSE pp.amount END AS price,
                    COALESCE(inv.manage_stock = FALSE OR inv.allow_backorder
                             OR inv.quantity - inv.reserved_qty > 0, FALSE) AS in_stock
                FROM (
                    SELECT catalog_amount_on_tax_basis(price, tax_included, $11, COALESCE(tax.rate, 0)) AS amount
                    FROM product_prices
                    WHERE product_id = p.id AND channel_id = $1 AND customer_group_id IS NULL
                      AND currency_code = $3 AND min_qty = 1 AND valid_period @> now()
                    ORDER BY updated_at DESC LIMIT 1
                ) pp
                LEFT JOIN LATERAL (
                    SELECT catalog_amount_on_tax_basis(promotional_price, tax_included, $11, COALESCE(tax.rate, 0)) AS amount
                    FROM product_promotions
                    WHERE product_id = p.id AND channel_id = $1 AND customer_group_id IS NULL
                      AND currency_code = $3 AND valid_period @> now()
                    ORDER BY 1 ASC LIMIT 1
                ) promo ON TRUE
                LEFT JOIN inventory_items inv ON inv.product_id = p.id AND inv.source_code = 'default'
            ) eff ON p.product_type <> 'configurable'
            -- A configurable sorts by its displayed starting price: the cheapest variant in
            -- stock, or the cheapest of all when none is (`aggregate_configurable_price_pool`).
            LEFT JOIN LATERAL (
                SELECT
                    COALESCE(MIN(v.price) FILTER (WHERE v.in_stock), MIN(v.price)) AS min_price,
                    BOOL_OR(v.in_stock) AS any_in_stock
                FROM (
                    SELECT
                        CASE WHEN ch_promo.amount IS NOT NULL AND ch_promo.amount < ch_pp.amount
                             THEN ch_promo.amount ELSE ch_pp.amount END AS price,
                        COALESCE(ch_inv.manage_stock = FALSE OR ch_inv.allow_backorder
                                 OR ch_inv.quantity - ch_inv.reserved_qty > 0, FALSE) AS in_stock
                    FROM products ch
                    JOIN product_channels ch_pc
                      ON ch_pc.product_id = ch.id AND ch_pc.channel_id = $1 AND ch_pc.is_enabled = TRUE
                    LEFT JOIN LATERAL (
                        SELECT CASE WHEN $9::boolean THEN 0::numeric ELSE (
                            SELECT tr.rate
                            FROM tax_rules tr JOIN tax_classes tc ON tc.id = tr.customer_tax_class_id
                            WHERE tr.product_tax_class_id = ch.tax_class_id AND tc.code = 'customer_retail'
                              AND tr.country_code = $10 AND tr.region_code = '' AND tr.postcode_pattern = ''
                              AND tr.valid_period @> now()
                            ORDER BY tr.priority DESC, tr.id
                            LIMIT 1
                        ) END AS rate
                    ) ch_tax ON TRUE
                    JOIN LATERAL (
                        SELECT catalog_amount_on_tax_basis(price, tax_included, $11, COALESCE(ch_tax.rate, 0)) AS amount
                        FROM product_prices
                        WHERE product_id = ch.id AND channel_id = $1 AND customer_group_id IS NULL
                          AND currency_code = $3 AND min_qty = 1 AND valid_period @> now()
                        ORDER BY updated_at DESC LIMIT 1
                    ) ch_pp ON TRUE
                    LEFT JOIN LATERAL (
                        SELECT catalog_amount_on_tax_basis(promotional_price, tax_included, $11, COALESCE(ch_tax.rate, 0)) AS amount
                        FROM product_promotions
                        WHERE product_id = ch.id AND channel_id = $1 AND customer_group_id IS NULL
                          AND currency_code = $3 AND valid_period @> now()
                        ORDER BY 1 ASC LIMIT 1
                    ) ch_promo ON TRUE
                    LEFT JOIN inventory_items ch_inv ON ch_inv.product_id = ch.id AND ch_inv.source_code = 'default'
                    WHERE ch.parent_id = p.id AND ch.status = 'active'
                ) v
            ) cfg ON p.product_type = 'configurable'
            WHERE p.status = 'active'
              AND p.visibility IN ('catalog_search', 'catalog')
        )
        SELECT id AS "id!", COUNT(*) OVER () AS "total!"
        FROM listable
        WHERE sort_price IS NOT NULL
          AND (NOT $5::boolean OR in_stock)
        ORDER BY
            CASE WHEN $6 = 'position' THEN link_position END ASC,
            CASE WHEN $6 = 'newest' THEN created_at END DESC,
            first_published_at DESC NULLS LAST,
            CASE WHEN $6 = 'first_published' THEN id END ASC,
            CASE WHEN $6 = 'price_asc' THEN sort_price END ASC,
            CASE WHEN $6 = 'price_desc' THEN sort_price END DESC,
            name ASC, id ASC
        LIMIT $7 OFFSET $8
        "#,
        store.channel_id,
        store.store_id,
        store.currency_code.trim(),
        category_ltree_path,
        require_in_stock,
        sort_code,
        limit,
        offset,
        store.is_vat_exempt,
        store.default_country.trim(),
        store.default_tax_included,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let total = rows.first().map_or(0, |row| row.total);
    Ok((rows.into_iter().map(|row| row.id).collect(), total))
}

/// Variants of each configurable product kept by the engine's filters.
#[derive(Clone, Copy)]
pub(crate) struct CardMatches<'a> {
    pub variants: &'a BTreeMap<Uuid, Vec<Uuid>>,
    /// The shopper set a filter. When only the store narrows the variants, by hiding sold-out
    /// products, the card keeps the parent's photo.
    pub chosen_by_shopper: bool,
}

/// Storefront cards of `ids`, in the same order, built exactly like the category cards (price,
/// promotion and prior price, stock, image, swatches). Products that are no longer listable
/// (inactive, outside `visibility` — the index may lag behind a visibility change —, disabled
/// in the channel, unpriced) are skipped.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn load_storefront_cards(
    pool: &PgPool,
    store: &ActiveStoreRow,
    currency: CurrencyCode,
    minor_units: u32,
    ids: &[Uuid],
    visibility: CardVisibility,
    matches: Option<CardMatches<'_>>,
    in_stock_only: bool,
) -> Result<Vec<StorefrontProductSummary>, GelyanError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let swatch_settings =
        load_store_swatch_settings(pool, store.channel_id, store.store_id).await?;

    let product_rows = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.sku,
            p.product_type,
            pt.name,
            pt.slug,
            pt.short_description,
            COALESCE(ra.path, pt.slug) AS "path!",
            pp.price AS "price?",
            pp.tax_included AS "tax_included?",
            tax.rate AS "tax_rate?",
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
        LEFT JOIN LATERAL (
            SELECT CASE WHEN $5::boolean THEN 0::numeric ELSE (
                SELECT tr.rate
                FROM tax_rules tr JOIN tax_classes tc ON tc.id = tr.customer_tax_class_id
                WHERE tr.product_tax_class_id = p.tax_class_id AND tc.code = 'customer_retail'
                  AND tr.country_code = $6 AND tr.region_code = '' AND tr.postcode_pattern = ''
                  AND tr.valid_period @> now()
                ORDER BY tr.priority DESC, tr.id
                LIMIT 1
            ) END AS rate
        ) tax ON TRUE
        LEFT JOIN LATERAL (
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
        ) pp ON p.product_type <> 'configurable'
        LEFT JOIN LATERAL (
            SELECT promotional_price, tax_included
            FROM product_promotions
            WHERE product_id = p.id
              AND channel_id = $1
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND valid_period @> now()
            ORDER BY catalog_amount_on_tax_basis(promotional_price, tax_included, $7, COALESCE(tax.rate, 0)), id
            LIMIT 1
        ) promo ON p.product_type <> 'configurable'
        LEFT JOIN route_aliases ra
          ON ra.store_id = $2
         AND ra.target_type = 'product'
         AND ra.target_id = p.id
         AND ra.http_status = 200
        LEFT JOIN inventory_items inv
          ON inv.product_id = p.id
         AND inv.source_code = 'default'
        WHERE p.id = ANY($4::uuid[])
          AND p.status = 'active'
          AND p.visibility = ANY ($8::text[])
        "#,
        store.channel_id,
        store.store_id,
        store.currency_code.trim(),
        ids,
        store.is_vat_exempt,
        store.default_country.trim(),
        store.default_tax_included,
        &visibility.allowed()[..],
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let photos = load_photos(pool, ids).await?;
    let eval_ts = OffsetDateTime::now_utc();
    let mut by_id: HashMap<Uuid, StorefrontProductSummary> =
        HashMap::with_capacity(product_rows.len());
    for row in product_rows {
        let (mut image_url, mut image_variants) = card_image(&photos, row.id);

        if row.product_type == "configurable" {
            let Some(cfg) = load_configurable_card_summary(
                pool,
                store,
                currency,
                minor_units,
                row.id,
                &swatch_settings,
                eval_ts,
                matches
                    .and_then(|m| m.variants.get(&row.id))
                    .map(Vec::as_slice),
            )
            .await?
            else {
                continue;
            };
            if (image_url.is_none()
                || (cfg.prefer_variant_image && matches.is_some_and(|m| m.chosen_by_shopper)))
                && let Some((url, variants)) = cfg.variant_image
            {
                image_url = Some(url);
                image_variants = variants;
            }
            by_id.insert(
                row.id,
                StorefrontProductSummary {
                    id: row.id,
                    sku: row.sku,
                    product_type: row.product_type,
                    name: row.name,
                    slug: row.slug,
                    path: row.path,
                    short_description: row.short_description,
                    price: cfg.price,
                    price_display: cfg.price_display,
                    has_price_range: cfg.has_price_range,
                    tax_included: cfg.tax_included,
                    in_stock: cfg.in_stock,
                    image_url,
                    image_variants,
                    omnibus: cfg.omnibus,
                    list_swatches: cfg.list_swatches,
                    variant_query: cfg.variant_query,
                },
            );
            continue;
        }

        let (Some(base_price), Some(base_tax_included)) = (row.price, row.tax_included) else {
            continue;
        };
        let (effective_price, tax_included) = simple_price_on_channel_basis(
            base_price,
            base_tax_included,
            row.promo_price,
            row.promo_tax_included,
            store.default_tax_included,
            row.tax_rate,
            minor_units,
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
            .filter(|view| {
                view.current_price == money && tax_included == store.default_tax_included
            })
        } else {
            None
        };
        by_id.insert(
            row.id,
            StorefrontProductSummary {
                id: row.id,
                sku: row.sku,
                product_type: row.product_type,
                name: row.name,
                slug: row.slug,
                path: row.path,
                short_description: row.short_description,
                price: money,
                price_display,
                has_price_range: false,
                tax_included,
                in_stock,
                image_variants,
                image_url,
                omnibus,
                list_swatches: None,
                variant_query: None,
            },
        );
    }
    Ok(ids
        .iter()
        .filter_map(|id| by_id.remove(id))
        .filter(|card| !in_stock_only || card.in_stock)
        .collect())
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

pub(crate) struct ConfigurableParentMeta {
    pub id: Uuid,
    pub is_withdrawal_excluded: bool,
    pub withdrawal_exclusion_reason: Option<String>,
    pub gpsr_manufacturer: Option<serde_json::Value>,
    pub gpsr_eu_responsible: Option<serde_json::Value>,
    pub gpsr_safety_warnings_i18n: Option<serde_json::Value>,
}

pub(crate) struct ConfigurableCardSummary {
    pub price: Money,
    pub price_display: String,
    pub has_price_range: bool,
    pub tax_included: bool,
    pub in_stock: bool,
    pub omnibus: Option<OmnibusReferenceView>,
    pub list_swatches: Option<StorefrontProductCardSwatches>,
    /// Main photo of one variant's own option, for a parent without photo or a filtered card.
    pub variant_image: Option<(String, Vec<MediaImageVariant>)>,
    /// The card is narrowed to a variant with a photo: it wins over the parent's when the shopper
    /// set the filter.
    pub prefer_variant_image: bool,
    pub variant_skus: Vec<String>,
    pub variants: Vec<CardVariant>,
    /// Axis query selecting the variant that supplied the displayed price on a filtered card.
    pub variant_query: Option<String>,
}

pub(crate) struct CardVariant {
    pub id: Uuid,
    pub attributes: serde_json::Value,
    pub price: Money,
    pub in_stock: bool,
}

pub(crate) struct ConfigurableDetailBundle {
    pub price: Money,
    pub price_display: String,
    pub tax_included: bool,
    pub tax_rate_percent: String,
    pub in_stock: bool,
    pub omnibus: Option<OmnibusReferenceView>,
    pub configurable: StorefrontConfigurableData,
}

async fn resolve_storefront_tax_rate(
    pool: &PgPool,
    store: &ActiveStoreRow,
    tax_class_id: Uuid,
    sku: &str,
) -> Result<Decimal, GelyanError> {
    if store.is_vat_exempt {
        return Ok(Decimal::ZERO);
    }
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
        tax_class_id,
        store.default_country.trim(),
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::Internal {
        message: format!(
            "missing active tax_rules entry for product {sku} in default country {}",
            store.default_country.trim()
        ),
    })
}

pub(crate) fn localized_i18n_label(
    raw: &serde_json::Value,
    locale: &str,
    fallback: &str,
) -> String {
    if let Some(map) = raw.as_object() {
        if let Some(s) = map.get(locale).and_then(|v| v.as_str()) {
            return s.to_owned();
        }
        if let Some(prefix) = locale.split('-').next()
            && let Some(s) = map.get(prefix).and_then(|v| v.as_str())
        {
            return s.to_owned();
        }
        if let Some(s) = map.get(DEFAULT_DISPLAY_LOCALE).and_then(|v| v.as_str()) {
            return s.to_owned();
        }
        if let Some(s) = map.values().find_map(|v| v.as_str()) {
            return s.to_owned();
        }
    }
    fallback.to_owned()
}

struct LoadedConfigurableAxis {
    attribute_id: Uuid,
    code: String,
    label_i18n: serde_json::Value,
    display_mode: String,
    update_preview_image: bool,
    use_product_image_for_swatch: bool,
    show_in_product_list: bool,
    options: Vec<LoadedConfigurableAxisOption>,
}

struct LoadedConfigurableAxisOption {
    code: String,
    label_i18n: serde_json::Value,
    swatch_type: String,
    swatch_value: Option<String>,
    swatch_image_variants: Vec<MediaImageVariant>,
}

/// [`resolve_product_photos`] on a pooled connection.
pub(crate) async fn load_photos(
    pool: &PgPool,
    ids: &[Uuid],
) -> Result<BTreeMap<Uuid, ResolvedPhotos>, GelyanError> {
    let mut conn = pool.acquire().await.map_err(db_err)?;
    resolve_product_photos(&mut conn, ids).await
}

async fn load_configurable_axes(
    conn: &mut PgConnection,
    parent_id: Uuid,
) -> Result<Vec<LoadedConfigurableAxis>, GelyanError> {
    let axes_rows = sqlx::query!(
        r#"
        SELECT
            ad.id AS attribute_id,
            ad.code,
            ad.label_i18n,
            ad.display_mode,
            ad.update_preview_image,
            ad.use_product_image_for_swatch,
            ad.show_in_product_list
        FROM product_variant_axes pva
        JOIN attribute_definitions ad ON ad.id = pva.attribute_id
        WHERE pva.product_id = $1
        ORDER BY pva.position ASC, ad.sort_order ASC, ad.code ASC
        "#,
        parent_id,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;

    let attr_ids: Vec<Uuid> = axes_rows.iter().map(|r| r.attribute_id).collect();
    let opts_rows = if attr_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query!(
            r#"
            SELECT attribute_id, code, label_i18n, swatch_type, swatch_value, swatch_image_variants
            FROM attribute_options
            WHERE attribute_id = ANY($1)
            ORDER BY sort_order ASC, code ASC
            "#,
            &attr_ids,
        )
        .fetch_all(&mut *conn)
        .await
        .map_err(db_err)?
    };

    let mut opts_by_attr: BTreeMap<Uuid, Vec<LoadedConfigurableAxisOption>> = BTreeMap::new();
    for o in opts_rows {
        let variants = if o.swatch_type == "image" {
            o.swatch_value
                .as_deref()
                .map(|k| {
                    crate::media::media_image_variants(k, None, None, &o.swatch_image_variants)
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        opts_by_attr
            .entry(o.attribute_id)
            .or_default()
            .push(LoadedConfigurableAxisOption {
                code: o.code,
                label_i18n: o.label_i18n,
                swatch_type: o.swatch_type,
                swatch_value: o.swatch_value,
                swatch_image_variants: variants,
            });
    }

    Ok(axes_rows
        .into_iter()
        .map(|a| LoadedConfigurableAxis {
            options: opts_by_attr.remove(&a.attribute_id).unwrap_or_default(),
            attribute_id: a.attribute_id,
            code: a.code,
            label_i18n: a.label_i18n,
            display_mode: a.display_mode,
            update_preview_image: a.update_preview_image,
            use_product_image_for_swatch: a.use_product_image_for_swatch,
            show_in_product_list: a.show_in_product_list,
        })
        .collect())
}

struct ActivePricedChildRow {
    id: Uuid,
    sku: String,
    product_type: String,
    tax_rate: Option<Decimal>,
    weight_grams: Option<i32>,
    unit_measure: Option<String>,
    unit_quantity: Option<Decimal>,
    is_withdrawal_excluded: bool,
    withdrawal_exclusion_reason: Option<String>,
    gpsr_manufacturer: Option<serde_json::Value>,
    gpsr_eu_responsible: Option<serde_json::Value>,
    gpsr_safety_warnings_i18n: Option<serde_json::Value>,
    attributes: serde_json::Value,
    attributes_i18n: serde_json::Value,
    base_price: Decimal,
    base_tax_included: bool,
    promo_price: Option<Decimal>,
    promo_tax_included: Option<bool>,
    effective_price: Decimal,
    tax_included: bool,
    manage_stock: bool,
    allow_backorder: bool,
    in_stock: bool,
    photos: Option<ResolvedPhotos>,
}

impl ActivePricedChildRow {
    /// Main photo of this variant's own option (its media or a sibling's), never the parent's
    /// generic photo: a swatch must not show another colour.
    fn option_image(&self) -> Option<(&str, &[MediaImageVariant])> {
        self.photos
            .as_ref()
            .filter(|photos| photos.shows_own_option())
            .and_then(ResolvedPhotos::main)
            .map(|media| (media.url.as_str(), media.variants.as_slice()))
    }
}

async fn load_active_priced_children(
    conn: &mut PgConnection,
    store: &ActiveStoreRow,
    parent_id: Uuid,
    eval_ts: OffsetDateTime,
) -> Result<Vec<ActivePricedChildRow>, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            ch.id,
            ch.sku,
            ch.product_type,
            tax.rate AS "tax_rate?",
            ch.weight_grams,
            ch.unit_measure,
            ch.unit_quantity,
            ch.is_withdrawal_excluded,
            ch.withdrawal_exclusion_reason,
            ch.gpsr_manufacturer,
            ch.gpsr_eu_responsible,
            ch.gpsr_safety_warnings_i18n,
            ch.attributes,
            COALESCE(child_tr.attributes_i18n, '{}'::jsonb) AS "attributes_i18n!",
            pp.price,
            pp.tax_included,
            promo.promotional_price AS "promo_price?",
            promo.tax_included AS "promo_tax_included?",
            inv.quantity AS "quantity?",
            inv.reserved_qty AS "reserved_qty?",
            inv.manage_stock AS "manage_stock?",
            inv.allow_backorder AS "allow_backorder?"
        FROM products ch
        LEFT JOIN product_translations child_tr ON child_tr.product_id = ch.id AND child_tr.store_id = $4
        JOIN product_channels ch_pc
          ON ch_pc.product_id = ch.id
         AND ch_pc.channel_id = $2
         AND ch_pc.is_enabled = TRUE
        LEFT JOIN LATERAL (
            SELECT CASE WHEN $5::boolean THEN 0::numeric ELSE (
                SELECT tr.rate
                FROM tax_rules tr JOIN tax_classes tc ON tc.id = tr.customer_tax_class_id
                WHERE tr.product_tax_class_id = ch.tax_class_id AND tc.code = 'customer_retail'
                  AND tr.country_code = $6 AND tr.region_code = '' AND tr.postcode_pattern = ''
                  AND tr.valid_period @> $8::timestamptz
                ORDER BY tr.priority DESC, tr.id
                LIMIT 1
            ) END AS rate
        ) tax ON TRUE
        JOIN LATERAL (
            SELECT price, tax_included
            FROM product_prices
            WHERE product_id = ch.id
              AND channel_id = $2
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND min_qty = 1
              AND valid_period @> $8::timestamptz
            ORDER BY catalog_amount_on_tax_basis(price, tax_included, $7, COALESCE(tax.rate, 0)), updated_at DESC, id
            LIMIT 1
        ) pp ON TRUE
        LEFT JOIN LATERAL (
            SELECT promotional_price, tax_included
            FROM product_promotions
            WHERE product_id = ch.id
              AND channel_id = $2
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND valid_period @> $8::timestamptz
            ORDER BY catalog_amount_on_tax_basis(promotional_price, tax_included, $7, COALESCE(tax.rate, 0)), id
            LIMIT 1
        ) promo ON TRUE
        LEFT JOIN inventory_items inv
          ON inv.product_id = ch.id
         AND inv.source_code = 'default'
        WHERE ch.parent_id = $1
          AND ch.status = 'active'
        ORDER BY ch.sku ASC, ch.id ASC
        "#,
        parent_id,
        store.channel_id,
        store.currency_code.trim(),
        store.store_id,
        store.is_vat_exempt,
        store.default_country.trim(),
        store.default_tax_included,
        eval_ts,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;

    let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
    let mut photos = resolve_product_photos(conn, &ids).await?;
    rows.into_iter()
        .map(|r| {
            let tax_included = store.default_tax_included;
            let convert = |price, input_basis| {
                if input_basis == tax_included {
                    return Ok(price);
                }
                let rate = r.tax_rate.ok_or_else(|| GelyanError::Internal {
                    message: format!("missing active tax rule for configurable variant {}", r.sku),
                })?;
                Ok(convert_tax_basis(
                    price,
                    tax_included,
                    rate,
                    store.currency_minor_units as u32,
                ))
            };
            let base_price = convert(r.price, r.tax_included)?;
            let promo_price = r
                .promo_price
                .zip(r.promo_tax_included)
                .map(|(price, basis)| convert(price, basis))
                .transpose()?;
            let effective_price = promo_price.map_or(base_price, |promo| promo.min(base_price));
            let manage_stock = r.manage_stock.unwrap_or(true);
            let allow_backorder = r.allow_backorder.unwrap_or(false);
            let available = match (r.quantity, r.reserved_qty) {
                (Some(qty), Some(res)) => (qty - res).max(Decimal::ZERO),
                _ => Decimal::ZERO,
            };
            let in_stock = !manage_stock || allow_backorder || available > Decimal::ZERO;
            Ok(ActivePricedChildRow {
                id: r.id,
                sku: r.sku,
                product_type: r.product_type,
                tax_rate: r.tax_rate,
                weight_grams: r.weight_grams,
                unit_measure: r.unit_measure,
                unit_quantity: r.unit_quantity,
                is_withdrawal_excluded: r.is_withdrawal_excluded,
                withdrawal_exclusion_reason: r.withdrawal_exclusion_reason,
                gpsr_manufacturer: r.gpsr_manufacturer,
                gpsr_eu_responsible: r.gpsr_eu_responsible,
                gpsr_safety_warnings_i18n: r.gpsr_safety_warnings_i18n,
                attributes: r.attributes,
                attributes_i18n: r.attributes_i18n,
                base_price,
                base_tax_included: tax_included,
                promo_price,
                promo_tax_included: promo_price.map(|_| tax_included),
                effective_price,
                tax_included,
                manage_stock,
                allow_backorder,
                in_stock,
                photos: photos.remove(&r.id),
            })
        })
        .collect()
}

fn find_matching_variant_image<'a>(
    children: &'a [ActivePricedChildRow],
    axis_code: &str,
    option_code: &str,
) -> Option<(&'a str, &'a [MediaImageVariant])> {
    // Prefer in-stock variants with media, then lowest SKU (children are already sorted by SKU ASC).
    for want_in_stock in [true, false] {
        for ch in children {
            if ch.in_stock != want_in_stock {
                continue;
            }
            if ch.attributes.get(axis_code).and_then(|v| v.as_str()) == Some(option_code)
                && let Some(image) = ch.option_image()
            {
                return Some(image);
            }
        }
    }
    None
}

fn build_list_swatches(
    axes: &[LoadedConfigurableAxis],
    children: &[ActivePricedChildRow],
    locale: &str,
    settings: &StoreSwatchSettings,
) -> Option<StorefrontProductCardSwatches> {
    if !settings.show_swatches_in_product_list {
        return None;
    }
    let primary = axes.iter().find(|a| {
        a.show_in_product_list && matches!(a.display_mode.as_str(), "text_swatch" | "visual_swatch")
    })?;

    let mut all_opts: Vec<StorefrontCardSwatchOption> = Vec::new();
    for opt in &primary.options {
        let mut any_match = false;
        let mut any_in_stock = false;
        for ch in children {
            if ch.attributes.get(&primary.code).and_then(|v| v.as_str()) == Some(opt.code.as_str())
            {
                any_match = true;
                if ch.in_stock {
                    any_in_stock = true;
                }
            }
        }
        if !any_match || (!settings.show_out_of_stock_variants && !any_in_stock) {
            continue;
        }
        let label = localized_i18n_label(&opt.label_i18n, locale, &opt.code);
        let matching_img = find_matching_variant_image(children, &primary.code, &opt.code);
        let visual = resolve_swatch_visual(
            &primary.display_mode,
            primary.use_product_image_for_swatch,
            &opt.swatch_type,
            opt.swatch_value.as_deref(),
            &opt.swatch_image_variants,
            &label,
            matching_img,
        );
        let (preview_image_url, preview_image_variants) = if primary.update_preview_image {
            matching_img.map_or((None, Vec::new()), |(u, v)| {
                (Some(u.to_owned()), v.to_vec())
            })
        } else {
            (None, Vec::new())
        };
        all_opts.push(StorefrontCardSwatchOption {
            target_query: format!("{}={}", primary.code, opt.code),
            code: opt.code.clone(),
            label,
            visual,
            in_stock: any_in_stock,
            preview_image_url,
            preview_image_variants,
        });
    }

    if all_opts.is_empty() {
        return None;
    }
    let cap = usize::try_from(settings.swatches_per_product).unwrap_or(16);
    let overflow_count = u32::try_from(all_opts.len().saturating_sub(cap)).unwrap_or(u32::MAX);
    all_opts.truncate(cap);

    Some(StorefrontProductCardSwatches {
        attribute_code: primary.code.clone(),
        attribute_label: localized_i18n_label(&primary.label_i18n, locale, &primary.code),
        display_mode: primary.display_mode.clone(),
        options: all_opts,
        overflow_count,
    })
}

async fn begin_configurable_read(
    pool: &PgPool,
) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    Ok(tx)
}

async fn load_configurable_catalog(
    conn: &mut PgConnection,
    store: &ActiveStoreRow,
    parent_id: Uuid,
    eval_ts: OffsetDateTime,
) -> Result<(Vec<ActivePricedChildRow>, Vec<LoadedConfigurableAxis>), GelyanError> {
    let children = load_active_priced_children(conn, store, parent_id, eval_ts).await?;
    let axes = if children.is_empty() {
        Vec::new()
    } else {
        load_configurable_axes(conn, parent_id).await?
    };
    Ok((children, axes))
}

/// Compute aggregated summary for a configurable parent (used by home, category, and Meilisearch).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn load_configurable_card_summary(
    pool: &PgPool,
    store: &ActiveStoreRow,
    currency: CurrencyCode,
    minor_units: u32,
    parent_id: Uuid,
    swatch_settings: &StoreSwatchSettings,
    eval_ts: OffsetDateTime,
    matching_ids: Option<&[Uuid]>,
) -> Result<Option<ConfigurableCardSummary>, GelyanError> {
    let mut tx = begin_configurable_read(pool).await?;
    let (mut children, axes) =
        load_configurable_catalog(&mut tx, store, parent_id, eval_ts).await?;
    if let Some(ids) = matching_ids {
        children.retain(|child| ids.contains(&child.id));
    }
    let candidates: Vec<PricedVariantCandidate> = children
        .iter()
        .map(|c| PricedVariantCandidate {
            id: c.id,
            effective_price: c.effective_price,
            in_stock: c.in_stock,
        })
        .collect();
    let Some(agg) = aggregate_configurable_price_pool(&candidates) else {
        return Ok(None);
    };

    let min_child = children
        .iter()
        .find(|c| c.id == agg.min_variant_id)
        .unwrap_or(&children[0]);
    let rounded = round_currency(agg.min_effective_price, minor_units);
    let money = Money::new(rounded, currency);
    let price_display = money.display_for_locale_with_minor_units(&store.locale, minor_units);

    // A reference must belong to the exact SKU supplying the displayed starting price.
    let rates = BTreeMap::from([(min_child.id, min_child.tax_rate)]);
    let unique_minimum = !children.iter().any(|other| {
        other.id != min_child.id
            && (!agg.in_stock || other.in_stock)
            && round_currency(other.effective_price, minor_units) == money.amount
    });
    let omnibus = if unique_minimum && min_child.promo_price.is_some() {
        compute_storefront_omnibus_batch(&mut tx, store, currency, eval_ts, &rates)
            .await?
            .remove(&min_child.id)
            .filter(|view| view.show_discount_badge && view.current_price == money)
    } else {
        None
    };
    tx.commit().await.map_err(db_err)?;

    let list_swatches = build_list_swatches(&axes, &children, &store.locale, swatch_settings);

    // A filtered card opens on its representative variant: it shows that variant's colour. An
    // unfiltered card keeps the parent's photo, or the first variant's when the parent has none.
    let representative_image = matching_ids.and_then(|_| min_child.option_image());
    let prefer_variant_image = representative_image.is_some();
    let variant_image = representative_image
        .or_else(|| children.iter().find_map(ActivePricedChildRow::option_image))
        .map(|(url, variants)| (url.to_owned(), variants.to_vec()));

    let mut variant_skus: Vec<String> = children.iter().map(|c| c.sku.clone()).collect();
    variant_skus.sort();
    variant_skus.dedup();
    let variants = children
        .iter()
        .map(|child| {
            let mut merged = child.attributes.as_object().cloned().unwrap_or_default();
            if let Some(localized) = child.attributes_i18n.as_object() {
                merged.extend(localized.clone());
            }
            CardVariant {
                id: child.id,
                attributes: serde_json::Value::Object(merged),
                price: Money::new(round_currency(child.effective_price, minor_units), currency),
                in_stock: child.in_stock,
            }
        })
        .collect();
    // A card filtered on a combination must not open the product page on a different
    // variant: carry the representative offer's axes in the link. An unfiltered card keeps
    // its aggregate "from" presentation.
    let variant_query = matching_ids.and_then(|_| {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        for axis in &axes {
            let value = min_child
                .attributes
                .get(&axis.code)
                .and_then(serde_json::Value::as_str)
                .or_else(|| {
                    min_child
                        .attributes_i18n
                        .get(&axis.code)
                        .and_then(serde_json::Value::as_str)
                });
            if let Some(value) = value {
                query.append_pair(&axis.code, value);
            }
        }
        let query = query.finish();
        (!query.is_empty()).then_some(query)
    });

    Ok(Some(ConfigurableCardSummary {
        price: money,
        price_display,
        has_price_range: agg.has_price_range,
        tax_included: min_child.tax_included,
        in_stock: agg.in_stock,
        omnibus,
        list_swatches,
        variant_image,
        prefer_variant_image,
        variant_skus,
        variants,
        variant_query,
    }))
}

fn configurable_variant_tax_rate(child: &ActivePricedChildRow) -> Result<Decimal, GelyanError> {
    child.tax_rate.ok_or_else(|| GelyanError::Internal {
        message: format!(
            "missing active tax rule for configurable variant {}",
            child.sku
        ),
    })
}

async fn load_configurable_tier_prices(
    conn: &mut PgConnection,
    store: &ActiveStoreRow,
    ids: &[Uuid],
    eval_ts: OffsetDateTime,
) -> Result<BTreeMap<Uuid, Vec<TierPriceRow>>, GelyanError> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = sqlx::query!(
        r#"
        SELECT product_id, min_qty, price, tax_included
        FROM product_prices
        WHERE product_id = ANY($1)
          AND channel_id = $2
          AND customer_group_id IS NULL
          AND currency_code = $3
          AND min_qty > 1
          AND valid_period @> $4::timestamptz
        "#,
        ids,
        store.channel_id,
        store.currency_code.trim(),
        eval_ts,
    )
    .fetch_all(conn)
    .await
    .map_err(db_err)?;

    let mut tiers = BTreeMap::<Uuid, Vec<TierPriceRow>>::new();
    for row in rows {
        tiers.entry(row.product_id).or_default().push(TierPriceRow {
            min_qty: row.min_qty,
            price: row.price,
            tax_included: row.tax_included,
        });
    }
    Ok(tiers)
}

async fn load_configurable_detail_bundle(
    pool: &PgPool,
    store: &ActiveStoreRow,
    currency: CurrencyCode,
    minor_units: u32,
    parent: &ConfigurableParentMeta,
    swatch_settings: &StoreSwatchSettings,
    eval_ts: OffsetDateTime,
) -> Result<Option<ConfigurableDetailBundle>, GelyanError> {
    let mut tx = begin_configurable_read(pool).await?;
    let (all_children, loaded_axes) =
        load_configurable_catalog(&mut tx, store, parent.id, eval_ts).await?;
    let candidates: Vec<PricedVariantCandidate> = all_children
        .iter()
        .map(|c| PricedVariantCandidate {
            id: c.id,
            effective_price: c.effective_price,
            in_stock: c.in_stock,
        })
        .collect();
    let Some(agg) = aggregate_configurable_price_pool(&candidates) else {
        return Ok(None);
    };

    let min_child = all_children
        .iter()
        .find(|c| c.id == agg.min_variant_id)
        .unwrap_or(&all_children[0]);
    let parent_money = Money::new(
        round_currency(agg.min_effective_price, minor_units),
        currency,
    );
    let parent_price_display =
        parent_money.display_for_locale_with_minor_units(&store.locale, minor_units);
    let parent_tax_rate = configurable_variant_tax_rate(min_child)?;

    let visible_children: Vec<&ActivePricedChildRow> = all_children
        .iter()
        .filter(|c| swatch_settings.show_out_of_stock_variants || c.in_stock)
        .collect();

    let rates = visible_children
        .iter()
        .map(|ch| (ch.id, ch.tax_rate))
        .collect();
    let ids: Vec<_> = visible_children.iter().map(|ch| ch.id).collect();
    let mut references =
        compute_storefront_omnibus_batch(&mut tx, store, currency, eval_ts, &rates).await?;
    let mut tiers = load_configurable_tier_prices(&mut tx, store, &ids, eval_ts).await?;
    tx.commit().await.map_err(db_err)?;

    // Build axes with resolved visuals & `has_in_stock_variant`.
    let mut axes = Vec::with_capacity(loaded_axes.len());
    for ax in &loaded_axes {
        let mut axis_options = Vec::new();
        for opt in &ax.options {
            let mut any_match = false;
            let mut any_in_stock = false;
            for ch in &all_children {
                if ch.attributes.get(&ax.code).and_then(|v| v.as_str()) == Some(opt.code.as_str()) {
                    any_match = true;
                    if ch.in_stock {
                        any_in_stock = true;
                    }
                }
            }
            if !any_match || (!swatch_settings.show_out_of_stock_variants && !any_in_stock) {
                continue;
            }
            let label = localized_i18n_label(&opt.label_i18n, &store.locale, &opt.code);
            let matching_img = find_matching_variant_image(&all_children, &ax.code, &opt.code);
            let visual = resolve_swatch_visual(
                &ax.display_mode,
                ax.use_product_image_for_swatch,
                &opt.swatch_type,
                opt.swatch_value.as_deref(),
                &opt.swatch_image_variants,
                &label,
                matching_img,
            );
            axis_options.push(StorefrontVariantAxisOption {
                code: opt.code.clone(),
                label,
                visual,
                has_in_stock_variant: any_in_stock,
            });
        }
        axes.push(StorefrontVariantAxis {
            attribute_id: ax.attribute_id,
            code: ax.code.clone(),
            label: localized_i18n_label(&ax.label_i18n, &store.locale, &ax.code),
            display_mode: ax.display_mode.clone(),
            update_preview_image: ax.update_preview_image,
            use_product_image_for_swatch: ax.use_product_image_for_swatch,
            options: axis_options,
        });
    }

    // Build concrete variant views with per-variant Omnibus, tier_prices, unit_price, GPSR & L221-28 inheritance.
    let mut variants = Vec::with_capacity(visible_children.len());
    let mut parent_omnibus: Option<OmnibusReferenceView> = None;

    for ch in &visible_children {
        let mut option_values = BTreeMap::new();
        for ax in &loaded_axes {
            let code = ch
                .attributes
                .get(&ax.code)
                .and_then(|v| v.as_str())
                .filter(|code| ax.options.iter().any(|option| option.code == *code))
                .ok_or_else(|| GelyanError::Internal {
                    message: format!(
                        "variant {} is missing a valid value for axis {}",
                        ch.id, ax.code
                    ),
                })?;
            option_values.insert(ax.code.clone(), code.to_owned());
        }
        let v_tax_rate = configurable_variant_tax_rate(ch)?;
        let v_money = Money::new(round_currency(ch.effective_price, minor_units), currency);
        let v_price_display =
            v_money.display_for_locale_with_minor_units(&store.locale, minor_units);
        let v_omnibus = references
            .remove(&ch.id)
            .filter(|view| view.current_price == v_money);

        if parent_omnibus.is_none()
            && (!agg.in_stock || ch.in_stock)
            && ch.id == agg.min_variant_id
            && !all_children.iter().any(|other| {
                other.id != ch.id
                    && (!agg.in_stock || other.in_stock)
                    && round_currency(other.effective_price, minor_units) == v_money.amount
            })
            && v_omnibus.as_ref().is_some_and(|o| o.show_discount_badge)
        {
            parent_omnibus = v_omnibus.clone();
        }

        let v_unit_price = compute_unit_price_for_locale(
            v_money,
            minor_units,
            ch.unit_measure.as_deref(),
            ch.unit_quantity,
            &store.locale,
        );
        let v_media = ch
            .photos
            .as_ref()
            .map(|photos| photos.media.clone())
            .unwrap_or_default();
        let mut tier_rows = tiers.remove(&ch.id).unwrap_or_default();
        for row in &mut tier_rows {
            if row.tax_included != ch.tax_included {
                row.price = convert_tax_basis(row.price, ch.tax_included, v_tax_rate, minor_units);
                row.tax_included = ch.tax_included;
            }
        }
        let v_tier_prices = effective_tier_prices(
            ch.base_price,
            ch.base_tax_included,
            ch.promo_price,
            ch.promo_tax_included,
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
                    ch.unit_measure.as_deref(),
                    ch.unit_quantity,
                    &store.locale,
                )
                .map(|u| u.unit_price_display),
                unit_price: unit_money,
            }
        })
        .collect();

        let effective_is_withdrawal_excluded =
            ch.is_withdrawal_excluded || parent.is_withdrawal_excluded;
        let effective_withdrawal_exclusion_reason = if ch.is_withdrawal_excluded {
            ch.withdrawal_exclusion_reason.clone()
        } else {
            parent.withdrawal_exclusion_reason.clone()
        };

        variants.push(StorefrontProductVariant {
            id: ch.id,
            sku: ch.sku.clone(),
            product_type: ch.product_type.clone(),
            option_values,
            price: v_money,
            price_display: v_price_display,
            tax_included: ch.tax_included,
            tax_rate_percent: format_rate(v_tax_rate, 2),
            in_stock: ch.in_stock,
            manage_stock: ch.manage_stock,
            allow_backorder: ch.allow_backorder,
            weight_grams: ch.weight_grams,
            unit_measure: ch.unit_measure.clone(),
            unit_quantity: ch.unit_quantity.map(|q| q.normalize().to_string()),
            unit_price: v_unit_price,
            is_withdrawal_excluded: effective_is_withdrawal_excluded,
            withdrawal_exclusion_reason: effective_withdrawal_exclusion_reason,
            gpsr_manufacturer: ch
                .gpsr_manufacturer
                .clone()
                .or_else(|| parent.gpsr_manufacturer.clone()),
            gpsr_eu_responsible: ch
                .gpsr_eu_responsible
                .clone()
                .or_else(|| parent.gpsr_eu_responsible.clone()),
            gpsr_safety_warnings_i18n: ch
                .gpsr_safety_warnings_i18n
                .clone()
                .or_else(|| parent.gpsr_safety_warnings_i18n.clone()),
            omnibus: v_omnibus,
            tier_prices: v_tier_prices,
            media: v_media,
        });
    }

    Ok(Some(ConfigurableDetailBundle {
        price: parent_money,
        price_display: parent_price_display,
        tax_included: min_child.tax_included,
        tax_rate_percent: format_rate(parent_tax_rate, 2),
        in_stock: agg.in_stock,
        omnibus: parent_omnibus,
        configurable: StorefrontConfigurableData {
            has_price_range: agg.has_price_range,
            axes,
            variants,
        },
    }))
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
