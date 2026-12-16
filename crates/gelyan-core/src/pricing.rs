//! Product pricing (`product_prices`), dated promotions (`product_promotions`),
//! append-only audit ledger (`price_history` written ONLY once active),
//! unit pricing formatting, and direct **EU Omnibus 30-day lowest reference price** engine
//! (`docs/specs/vat-and-rounding.md §6`).

use std::collections::BTreeMap;

use gelyan_types::{
    CurrencyCode, DEFAULT_DISPLAY_LOCALE, GelyanError, Money,
    format_discount_percent_display_for_locale, round_currency, subtract_calendar_days_in_timezone,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::catalog::{ActiveStoreRow, parse_currency};
use crate::tax::{
    EuCrossBorderPricingPolicy, SellerTaxProfile, lookup_tax_rule_tx,
    resolve_tax_rate_with_short_circuits, resolve_vat_territory,
};

/// Async job type enqueued when a product's price or promotion changes so search index stays fresh.
pub const JOB_TYPE_SEARCH_UPSERT_PRODUCT: &str = "search.upsert_product";
/// Async job type enqueued when a product is archived or deleted.
pub const JOB_TYPE_SEARCH_DELETE_PRODUCT: &str = "search.delete_product";

/// Allowed French/EU unit-price measure codes (`docs/04-data-model.md`).
pub const ALLOWED_UNIT_MEASURES: &[&str] = &["kg", "g", "l", "ml", "m", "piece"];

/// Clock-skew tolerance for the start of a new price/promotion period on a published product.
///
/// A `valid_from` up to this far in the past is clamped to `now()`; anything older is rejected,
/// because inserting a period that "already started" would rewrite the Omnibus 30-day evidence
/// of prices customers actually saw (`docs/specs/vat-and-rounding.md §6`).
pub const PERIOD_START_CLOCK_SKEW_TOLERANCE: time::Duration = time::Duration::minutes(5);

/// Omnibus evidence guard for NEW dated periods (`product_prices` / `product_promotions`).
///
/// - `draft` products were never published: any dates are accepted (nothing was displayed yet).
/// - Published (`active` / `archived`) products: a period may not start in the past. A start
///   within [`PERIOD_START_CLOCK_SKEW_TOLERANCE`] is clamped to `now`; an older one is rejected
///   with `422 period_starts_in_past`.
///
/// Returns the (possibly clamped) `valid_from`.
pub fn guard_new_period_start(
    product_status: &str,
    valid_from: OffsetDateTime,
    valid_to: Option<OffsetDateTime>,
    now: OffsetDateTime,
) -> Result<OffsetDateTime, GelyanError> {
    if product_status == "draft" {
        return Ok(valid_from);
    }
    if valid_from < now - PERIOD_START_CLOCK_SKEW_TOLERANCE {
        let mut fields = BTreeMap::new();
        fields.insert(
            "valid_from".to_owned(),
            vec![
                "must not be in the past on a published product (Omnibus price evidence cannot be rewritten)"
                    .to_owned(),
            ],
        );
        return Err(GelyanError::Validation {
            code: "period_starts_in_past".to_owned(),
            message: "a new price or promotion period on a published product must start now or in the future".to_owned(),
            fields,
        });
    }
    let start = valid_from.max(now);
    if let Some(end) = valid_to
        && end <= start
    {
        let mut fields = BTreeMap::new();
        fields.insert(
            "valid_to".to_owned(),
            vec!["must be strictly greater than valid_from (and in the future)".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "the period would end before it starts".to_owned(),
            fields,
        });
    }
    Ok(start)
}

/// Base/tier price row returned in Admin APIs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductPriceView {
    pub id: Uuid,
    pub product_id: Uuid,
    pub channel_id: Uuid,
    pub customer_group_id: Option<Uuid>,
    pub min_qty: String,
    pub currency_code: CurrencyCode,
    pub tax_included: bool,
    pub price: Money,
    pub price_display: String,
    /// Server-formatted discount percentage vs active `min_qty = 1` base price (populated for tier rows with `min_qty > 1`, e.g. `"-5,6\u{202F}%"`).
    pub discount_display: Option<String>,
    pub valid_from: OffsetDateTime,
    pub valid_to: Option<OffsetDateTime>,
    pub updated_at: OffsetDateTime,
}

/// Dated promotion row returned in Admin APIs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductPromotionView {
    pub id: Uuid,
    pub product_id: Uuid,
    pub channel_id: Uuid,
    pub customer_group_id: Option<Uuid>,
    pub currency_code: CurrencyCode,
    pub tax_included: bool,
    pub promotional_price: Money,
    pub promotional_price_display: String,
    pub valid_from: OffsetDateTime,
    pub valid_to: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
}

/// Append-only `price_history` audit record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceHistoryView {
    pub id: Uuid,
    pub product_id: Uuid,
    pub channel_id: Uuid,
    pub currency_code: CurrencyCode,
    pub tax_included: bool,
    pub effective_price: Money,
    pub effective_price_display: String,
    pub recorded_at: OffsetDateTime,
}

/// Input to create a base/tier price row in `product_prices`.
#[derive(Debug, Clone)]
pub struct CreateProductPriceInput {
    pub channel_id: Uuid,
    pub customer_group_id: Option<Uuid>,
    pub min_qty: Decimal,
    pub currency_code: CurrencyCode,
    pub tax_included: bool,
    pub price: Decimal,
    pub valid_from: OffsetDateTime,
    /// Open upper bound (`None` → PostgreSQL `NULL`, never `'infinity'`).
    pub valid_to: Option<OffsetDateTime>,
    /// When `true` and an open-ended price (`upper_inf(valid_period)`) overlaps `valid_from`,
    /// closes that prior open-ended price at `valid_from` atomically before inserting the new row.
    pub close_overlapping_open: bool,
}

/// Input to create a dated promotion row in `product_promotions`.
#[derive(Debug, Clone)]
pub struct CreateProductPromotionInput {
    pub channel_id: Uuid,
    pub customer_group_id: Option<Uuid>,
    pub currency_code: CurrencyCode,
    pub tax_included: bool,
    pub promotional_price: Decimal,
    pub valid_from: OffsetDateTime,
    pub valid_to: Option<OffsetDateTime>,
}

/// Direct EU Omnibus 30-day lowest reference price evaluation outcome
/// (`docs/specs/vat-and-rounding.md §6.3–§6.5`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OmnibusReferenceView {
    /// Whether an active promotional price strictly lower than the base price exists at `eval_ts`.
    pub is_on_sale: bool,
    /// Current effective consumer price (`min(base, promo)`).
    pub current_price: Money,
    pub current_price_display: String,
    /// Lowest effective price applied during `[promo_chain_start - 30 days, promo_chain_start)`.
    /// `None` when the product is not currently on sale.
    pub reference_price: Option<Money>,
    pub reference_price_display: Option<String>,
    /// Anchor timestamp of the current uninterrupted progressive markdown chain.
    pub promo_chain_start: Option<OffsetDateTime>,
    /// Start of the 30-day calendar lookback window in `legal_entity.timezone`.
    pub window_start: Option<OffsetDateTime>,
    /// `true` strictly when `is_on_sale && current_price < reference_price`.
    /// When `false`, storefronts MUST suppress strikethrough and discount badges.
    pub show_discount_badge: bool,
    /// Floor-rounded integer percentage reduction (`floor((P_ref - P_curr) * 100 / P_ref)`).
    /// `None` when `show_discount_badge == false` or `0 < exact_pct < 1`.
    pub discount_percent: Option<u32>,
    /// Non-null compliance warning for Admin UI when an active promo is suppressed by Omnibus.
    pub compliance_warning: Option<String>,
}

/// Standardized unit price display (e.g., `29,80\u{202F}€ / l`, `18,00\u{202F}€ / pièce`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitPriceDisplay {
    pub unit_price: Money,
    pub unit_price_display: String,
    pub reference_unit: String,
}

/// Compute standardized French/EU unit price (`€/kg`, `€/l`, `€/m`, `€/pièce`) using exact
/// `Decimal` arithmetic and locale-aware server formatting (`docs/specs/vat-and-rounding.md §1.3`).
///
/// Sub-units `g` and `ml` are normalized to standard reference units `kg` (× 1000) and `l` (× 1000).
#[must_use]
pub fn compute_unit_price_for_locale(
    effective_price: Money,
    minor_units: u32,
    unit_measure: Option<&str>,
    unit_quantity: Option<Decimal>,
    locale: &str,
) -> Option<UnitPriceDisplay> {
    let measure = unit_measure?.trim();
    let qty = unit_quantity?;
    if qty <= Decimal::ZERO {
        return None;
    }

    let is_fr = locale
        .trim()
        .split(['-', '_'])
        .next()
        .is_some_and(|l| l.eq_ignore_ascii_case("fr"));

    let (multiplier, ref_unit) = match measure {
        "kg" => (Decimal::ONE, "kg"),
        "g" => (Decimal::from(1_000), "kg"),
        "l" => (Decimal::ONE, "l"),
        "ml" => (Decimal::from(1_000), "l"),
        "m" => (Decimal::ONE, "m"),
        "piece" => (Decimal::ONE, if is_fr { "pièce" } else { "piece" }),
        _ => return None,
    };

    let raw_unit_price = (effective_price.amount * multiplier) / qty;
    let rounded = round_currency(raw_unit_price, minor_units);
    let money = Money::new(rounded, effective_price.currency);
    let formatted = money.display_unit_price_for_locale(locale, minor_units, ref_unit);

    Some(UnitPriceDisplay {
        unit_price: money,
        unit_price_display: formatted,
        reference_unit: ref_unit.to_owned(),
    })
}

/// Compute standardized French/EU unit price using the default display locale (`fr-FR`).
#[must_use]
pub fn compute_unit_price(
    effective_price: Money,
    minor_units: u32,
    unit_measure: Option<&str>,
    unit_quantity: Option<Decimal>,
) -> Option<UnitPriceDisplay> {
    compute_unit_price_for_locale(
        effective_price,
        minor_units,
        unit_measure,
        unit_quantity,
        DEFAULT_DISPLAY_LOCALE,
    )
}

// ============================================================================
// Pure Direct Omnibus Timeline Engine (Vectors 9a–9e)
// ============================================================================

/// Half-open `[start, end)` price interval (`end == None` means open upper bound).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriceInterval {
    pub start: OffsetDateTime,
    pub end: Option<OffsetDateTime>,
    pub amount: Decimal,
}

impl PriceInterval {
    #[must_use]
    fn covers(&self, t: OffsetDateTime) -> bool {
        self.start <= t && self.end.is_none_or(|e| t < e)
    }
}

/// Point-in-time historical price sample from `price_history`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriceHistoryPoint {
    pub recorded_at: OffsetDateTime,
    pub amount: Decimal,
}

/// Pure deterministic Omnibus 30-day evaluation (`docs/specs/vat-and-rounding.md §6.2–§6.5`),
/// formatting customer display prices according to `locale`.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_omnibus_timeline_for_locale(
    base_prices: &[PriceInterval],
    promotions: &[PriceInterval],
    history: &[PriceHistoryPoint],
    currency: CurrencyCode,
    minor_units: u32,
    legal_entity_timezone: &str,
    eval_ts: OffsetDateTime,
    locale: &str,
) -> Result<Option<OmnibusReferenceView>, GelyanError> {
    let base_at = |t: OffsetDateTime| -> Option<Decimal> {
        base_prices
            .iter()
            .filter(|p| p.covers(t))
            .map(|p| p.amount)
            .min()
    };

    let Some(current_base_raw) = base_at(eval_ts) else {
        return Ok(None);
    };
    let current_base = round_currency(current_base_raw, minor_units);

    // Find active promotion covering `eval_ts` (if multiple ever existed, pick lowest price).
    let active_promo = promotions
        .iter()
        .filter(|p| p.covers(eval_ts))
        .min_by_key(|p| (p.amount, p.start));

    let Some(p0) = active_promo else {
        let curr = Money::new(current_base, currency);
        return Ok(Some(OmnibusReferenceView {
            is_on_sale: false,
            current_price_display: curr.display_for_locale_with_minor_units(locale, minor_units),
            current_price: curr,
            reference_price: None,
            reference_price_display: None,
            promo_chain_start: None,
            window_start: None,
            show_discount_badge: false,
            discount_percent: None,
            compliance_warning: None,
        }));
    };

    let current_promo = round_currency(p0.amount, minor_units);
    if current_promo >= current_base {
        let curr = Money::new(current_base, currency);
        return Ok(Some(OmnibusReferenceView {
            is_on_sale: false,
            current_price_display: curr.display_for_locale_with_minor_units(locale, minor_units),
            current_price: curr,
            reference_price: None,
            reference_price_display: None,
            promo_chain_start: None,
            window_start: None,
            show_discount_badge: false,
            discount_percent: None,
            compliance_warning: None,
        }));
    }

    // §6.3 Backward chain walk across contiguous progressive markdowns.
    let mut chain_start = p0.start;
    let mut chain_price = p0.amount;

    let mut prior_promos: Vec<&PriceInterval> = promotions
        .iter()
        .filter(|p| p.end.is_some_and(|e| e <= chain_start))
        .collect();
    prior_promos.sort_by(|a, b| b.end.cmp(&a.end).then_with(|| b.start.cmp(&a.start)));

    loop {
        let candidate = prior_promos.iter().copied().find(|prev| {
            // Contiguity: zero gap between prev.end and chain_start.
            prev.end == Some(chain_start)
                // Progressive reduction: previous promo price >= current chain_price (price only went down or held).
                && prev.amount >= chain_price
                // True markdown: previous promo was strictly lower than base price at prev.start.
                && base_at(prev.start).is_some_and(|b| prev.amount < b)
        });

        match candidate {
            Some(prev) => {
                if prev.start >= chain_start {
                    break;
                }
                chain_start = prev.start;
                chain_price = prev.amount;
            }
            None => break,
        }
    }

    // §6.4 DST-safe 30-day lookback window in legal_entity.timezone via `jiff`.
    let window_start = subtract_calendar_days_in_timezone(chain_start, 30, legal_entity_timezone)
        .map_err(|err| GelyanError::Internal {
        message: format!("failed to compute 30-day Omnibus window: {err}"),
    })?;

    let prior = prior_price(base_prices, promotions, history, window_start, chain_start);
    let Some(ref_amount_raw) = prior else {
        let current_price = Money::new(current_promo, currency);
        return Ok(Some(OmnibusReferenceView {
            is_on_sale: true,
            current_price_display: current_price
                .display_for_locale_with_minor_units(locale, minor_units),
            current_price,
            reference_price: None,
            reference_price_display: None,
            promo_chain_start: Some(chain_start),
            window_start: Some(window_start),
            show_discount_badge: false,
            discount_percent: None,
            compliance_warning: Some(
                "Prix de référence indisponible : aucun prix antérieur applicable sur la période."
                    .to_owned(),
            ),
        }));
    };
    let ref_rounded = round_currency(ref_amount_raw, minor_units);
    let ref_money = Money::new(ref_rounded, currency);
    let curr_money = Money::new(current_promo, currency);

    // §6.5 Valid discount vs suppressed fake discount + floor-rounded percentage.
    // A lower effective price within the campaign (including a temporary
    // change of base) invalidates the apparent uninterrupted markdown.
    let reversal = chain_start < eval_ts
        && prior_price(base_prices, promotions, history, chain_start, eval_ts)
            .is_some_and(|low| round_currency(low, minor_units) < current_promo);
    let show_discount_badge =
        !reversal && curr_money.amount < ref_money.amount && ref_money.amount > Decimal::ZERO;
    let discount_percent = if show_discount_badge {
        compute_floor_discount_percent(ref_money.amount, curr_money.amount)
    } else {
        None
    };

    let curr_display = curr_money.display_for_locale_with_minor_units(locale, minor_units);
    let ref_display = ref_money.display_for_locale_with_minor_units(locale, minor_units);

    let compliance_warning = if reversal {
        Some(
            "Réduction masquée : un prix inférieur a été proposé pendant cette campagne."
                .to_owned(),
        )
    } else if !show_discount_badge {
        Some(format!(
            "Badge promotionnel masqué (directive Omnibus / art. L112-1-1) : le prix promotionnel ({curr_display}) est supérieur ou égal au prix le plus bas des 30 derniers jours ({ref_display}).",
        ))
    } else {
        None
    };

    Ok(Some(OmnibusReferenceView {
        is_on_sale: true,
        current_price_display: curr_display,
        current_price: curr_money,
        reference_price_display: Some(ref_display),
        reference_price: Some(ref_money),
        promo_chain_start: Some(chain_start),
        window_start: Some(window_start),
        show_discount_badge,
        discount_percent,
        compliance_warning,
    }))
}

/// Compute the lowest effective price over the half-open window `[window_start, window_end)`
/// across `base_prices`, `promotions`, and `price_history`.
pub fn lowest_effective_price_in_window(
    base_prices: &[PriceInterval],
    promotions: &[PriceInterval],
    history: &[PriceHistoryPoint],
    window_start: OffsetDateTime,
    window_end: OffsetDateTime,
    fallback_amount: Decimal,
) -> Decimal {
    prior_price(base_prices, promotions, history, window_start, window_end)
        .unwrap_or(fallback_amount)
}

/// Sweep effective prices, including flash sales missed by the history worker.
/// No fallback to a base price that was first published with the reduction.
pub(crate) fn prior_price(
    base_prices: &[PriceInterval],
    promotions: &[PriceInterval],
    history: &[PriceHistoryPoint],
    window_start: OffsetDateTime,
    window_end: OffsetDateTime,
) -> Option<Decimal> {
    let base_at = |t: OffsetDateTime| -> Option<Decimal> {
        base_prices
            .iter()
            .filter(|b| b.covers(t))
            .map(|b| b.amount)
            .min()
    };

    let mut boundaries: Vec<OffsetDateTime> = vec![window_start, window_end];
    for interval in base_prices.iter().chain(promotions.iter()) {
        if interval.start > window_start && interval.start < window_end {
            boundaries.push(interval.start);
        }
        if let Some(end) = interval.end
            && end > window_start
            && end < window_end
        {
            boundaries.push(end);
        }
    }
    boundaries.sort();
    boundaries.dedup();

    let mut candidates: Vec<Decimal> = Vec::new();
    for pair in boundaries.windows(2) {
        let t_start = pair[0];
        let base_p = base_at(t_start);
        let promo_p = promotions
            .iter()
            .filter(|p| p.covers(t_start))
            .map(|p| p.amount)
            .min();
        match (base_p, promo_p) {
            (Some(b), Some(p)) => candidates.push(b.min(p)),
            (Some(b), None) => candidates.push(b),
            // Without a base, the catalogue could not offer the item.
            (None, _) => {}
        }
    }

    for h in history
        .iter()
        .filter(|h| h.recorded_at >= window_start && h.recorded_at < window_end)
    {
        candidates.push(h.amount);
    }

    let interval_covers_window_start =
        base_at(window_start).is_some() || promotions.iter().any(|p| p.covers(window_start));
    if !interval_covers_window_start
        && let Some(prior_hist) = history
            .iter()
            .filter(|h| h.recorded_at < window_start)
            .max_by_key(|h| h.recorded_at)
    {
        candidates.push(prior_hist.amount);
    }

    candidates.into_iter().min()
}

/// Compute the 30-day lowest effective price display string (even when not currently on sale)
/// for the Admin product detail pricing card (`docs/design/gelyan-admin/README.md §6.5 & §10.6`).
pub async fn compute_lowest_price_30d_display(
    pool: &PgPool,
    product_id: Uuid,
    channel_id: Uuid,
    currency_code: CurrencyCode,
    eval_ts: OffsetDateTime,
) -> Result<Option<String>, GelyanError> {
    let default_locale: Option<String> = sqlx::query_scalar!(
        r#"
        SELECT locale
        FROM stores
        WHERE channel_id = $1 AND is_active = TRUE
        ORDER BY is_default DESC, created_at ASC
        LIMIT 1
        "#,
        channel_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let locale = default_locale.as_deref().unwrap_or(DEFAULT_DISPLAY_LOCALE);

    let channel_meta = sqlx::query!(
        r#"
        SELECT ch.default_tax_included, cur.minor_units, le.timezone
        FROM channels ch
        JOIN currencies cur ON cur.code = $2
        JOIN legal_entities le ON le.id = ch.legal_entity_id
        WHERE ch.id = $1
        "#,
        channel_id,
        currency_code.as_str(),
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let Some(channel_meta) = channel_meta else {
        return Ok(None);
    };
    let minor_units = channel_meta.minor_units as u32;
    let target_tax_included = channel_meta.default_tax_included;

    let price_rows = sqlx::query!(
        r#"
        SELECT
            price AS "price!",
            tax_included AS "tax_included!",
            lower(valid_period) AS "valid_from!",
            CASE WHEN upper_inf(valid_period) THEN NULL ELSE upper(valid_period) END AS "valid_to?"
        FROM offered_prices
        WHERE product_id = $1
          AND channel_id = $2
          AND customer_group_id IS NULL
          AND currency_code = $3
          AND min_qty = 1
          AND lower(valid_period) <= $4
        ORDER BY lower(valid_period) ASC
        "#,
        product_id,
        channel_id,
        currency_code.as_str(),
        eval_ts,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    // `m18`: rows recorded on the opposite tax basis are CONVERTED into the channel's basis
    // (never silently dropped, which would hide a lower 30-day price after an HT/TTC switch).
    let promo_rows = sqlx::query!(
        r#"
        SELECT
            promotional_price AS "promotional_price!",
            tax_included AS "tax_included!",
            lower(valid_period) AS "valid_from!",
            CASE WHEN upper_inf(valid_period) THEN NULL ELSE upper(valid_period) END AS "valid_to?"
        FROM offered_promotions
        WHERE product_id = $1
          AND channel_id = $2
          AND customer_group_id IS NULL
          AND currency_code = $3
          AND lower(valid_period) <= $4
        ORDER BY lower(valid_period) ASC
        "#,
        product_id,
        channel_id,
        currency_code.as_str(),
        eval_ts,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let history_rows = sqlx::query!(
        r#"
        SELECT effective_price AS "effective_price!", tax_included AS "tax_included!", recorded_at AS "recorded_at!"
        FROM offered_history
        WHERE product_id = $1
          AND channel_id = $2
          AND currency_code = $3
          AND recorded_at <= $4
        ORDER BY recorded_at ASC
        "#,
        product_id,
        channel_id,
        currency_code.as_str(),
        eval_ts,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let needs_conversion = price_rows
        .iter()
        .map(|r| r.tax_included)
        .chain(promo_rows.iter().map(|r| r.tax_included))
        .chain(history_rows.iter().map(|r| r.tax_included))
        .any(|inc| inc != target_tax_included);
    let basis = TaxBasisNormalizer::resolve(
        pool,
        product_id,
        channel_id,
        target_tax_included,
        minor_units,
        needs_conversion,
    )
    .await?;

    let base_intervals: Vec<PriceInterval> = price_rows
        .into_iter()
        .map(|r| PriceInterval {
            start: r.valid_from,
            end: r.valid_to,
            amount: basis.normalize(r.price, r.tax_included),
        })
        .collect();

    let Some(current_base) = base_intervals
        .iter()
        .filter(|b| b.covers(eval_ts))
        .map(|b| b.amount)
        .min()
    else {
        return Ok(None);
    };

    let promo_intervals: Vec<PriceInterval> = promo_rows
        .into_iter()
        .map(|r| PriceInterval {
            start: r.valid_from,
            end: r.valid_to,
            amount: basis.normalize(r.promotional_price, r.tax_included),
        })
        .collect();

    let history_points: Vec<PriceHistoryPoint> = history_rows
        .into_iter()
        .map(|r| PriceHistoryPoint {
            recorded_at: r.recorded_at,
            amount: basis.normalize(r.effective_price, r.tax_included),
        })
        .collect();

    let window_start = subtract_calendar_days_in_timezone(eval_ts, 30, &channel_meta.timezone)
        .map_err(|err| GelyanError::Internal {
            message: format!("failed to compute 30-day lookback window: {err}"),
        })?;

    let lowest_raw = lowest_effective_price_in_window(
        &base_intervals,
        &promo_intervals,
        &history_points,
        window_start,
        eval_ts,
        current_base,
    );
    let lowest = Money::rounded(lowest_raw, currency_code, minor_units);
    Ok(Some(
        lowest.display_for_locale_with_minor_units(locale, minor_units),
    ))
}

/// Public, quantity-one catalogue price timeline of one product, normalised to one tax basis.
#[derive(Debug, Clone, Default)]
pub(crate) struct OfferedPriceTimeline {
    pub base: Vec<PriceInterval>,
    pub promotions: Vec<PriceInterval>,
    pub history: Vec<PriceHistoryPoint>,
}

impl OfferedPriceTimeline {
    /// Lowest price offered in `[start, end)` (`vat-and-rounding.md` §6 sweep).
    pub(crate) fn lowest_between(
        &self,
        start: OffsetDateTime,
        end: OffsetDateTime,
        minor_units: u32,
    ) -> Option<Decimal> {
        if end <= start {
            return None;
        }
        prior_price(&self.base, &self.promotions, &self.history, start, end)
            .map(|p| round_currency(p, minor_units))
    }
}

/// Load, in three queries, the public price timelines of `products` (product id → origin VAT
/// rate) up to `until`, in the `target_tax_included` basis.
///
/// Only prices offered to everyone (`customer_group_id IS NULL`, quantity one) are read: the cart
/// sells at those prices, so the 30-day reference of a cart reduction is taken from the same
/// prices (review P14E-032). History is read from `history_from` on, plus the last point before
/// it, which the sweep needs when no interval covers the window start (review P14E-014).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn load_offered_price_timelines_tx(
    tx: &mut Transaction<'_, Postgres>,
    products: &BTreeMap<Uuid, Decimal>,
    channel_id: Uuid,
    currency_code: CurrencyCode,
    target_tax_included: bool,
    minor_units: u32,
    history_from: OffsetDateTime,
    until: OffsetDateTime,
) -> Result<BTreeMap<Uuid, OfferedPriceTimeline>, GelyanError> {
    let mut timelines: BTreeMap<Uuid, OfferedPriceTimeline> = BTreeMap::new();
    if products.is_empty() {
        return Ok(timelines);
    }
    let ids: Vec<Uuid> = products.keys().copied().collect();
    let normalize = |product_id: Uuid, amount: Decimal, tax_included: bool| -> Decimal {
        if tax_included == target_tax_included {
            round_currency(amount, minor_units)
        } else {
            let rate = products.get(&product_id).copied().unwrap_or(Decimal::ZERO);
            convert_tax_basis(amount, target_tax_included, rate, minor_units)
        }
    };

    type IntervalRow = (Uuid, Decimal, bool, OffsetDateTime, Option<OffsetDateTime>);
    let price_rows: Vec<IntervalRow> = sqlx::query_as(
        r#"
        SELECT product_id, price, tax_included, lower(valid_period),
               CASE WHEN upper_inf(valid_period) THEN NULL ELSE upper(valid_period) END
        FROM offered_prices
        WHERE product_id = ANY($1) AND channel_id = $2 AND currency_code = $3
          AND customer_group_id IS NULL AND min_qty = 1
          AND lower(valid_period) <= $4
          AND (upper_inf(valid_period) OR upper(valid_period) > $5)
        "#,
    )
    .bind(&ids)
    .bind(channel_id)
    .bind(currency_code.as_str())
    .bind(until)
    .bind(history_from)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;
    for (product_id, price, tax_included, start, end) in price_rows {
        timelines
            .entry(product_id)
            .or_default()
            .base
            .push(PriceInterval {
                start,
                end,
                amount: normalize(product_id, price, tax_included),
            });
    }

    let promo_rows: Vec<IntervalRow> = sqlx::query_as(
        r#"
        SELECT product_id, promotional_price, tax_included, lower(valid_period),
               CASE WHEN upper_inf(valid_period) THEN NULL ELSE upper(valid_period) END
        FROM offered_promotions
        WHERE product_id = ANY($1) AND channel_id = $2 AND currency_code = $3
          AND customer_group_id IS NULL
          AND lower(valid_period) <= $4
          AND (upper_inf(valid_period) OR upper(valid_period) > $5)
        "#,
    )
    .bind(&ids)
    .bind(channel_id)
    .bind(currency_code.as_str())
    .bind(until)
    .bind(history_from)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;
    for (product_id, price, tax_included, start, end) in promo_rows {
        timelines
            .entry(product_id)
            .or_default()
            .promotions
            .push(PriceInterval {
                start,
                end,
                amount: normalize(product_id, price, tax_included),
            });
    }

    let history_rows: Vec<(Uuid, Decimal, bool, OffsetDateTime)> = sqlx::query_as(
        r#"
        (SELECT product_id, effective_price, tax_included, recorded_at
         FROM offered_history
         WHERE product_id = ANY($1) AND channel_id = $2 AND currency_code = $3
           AND recorded_at >= $4 AND recorded_at <= $5)
        UNION ALL
        (SELECT DISTINCT ON (product_id) product_id, effective_price, tax_included, recorded_at
         FROM offered_history
         WHERE product_id = ANY($1) AND channel_id = $2 AND currency_code = $3
           AND recorded_at < $4
         ORDER BY product_id, recorded_at DESC)
        "#,
    )
    .bind(&ids)
    .bind(channel_id)
    .bind(currency_code.as_str())
    .bind(history_from)
    .bind(until)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;
    for (product_id, price, tax_included, recorded_at) in history_rows {
        timelines
            .entry(product_id)
            .or_default()
            .history
            .push(PriceHistoryPoint {
                recorded_at,
                amount: normalize(product_id, price, tax_included),
            });
    }
    Ok(timelines)
}

/// Convert an amount recorded on the OPPOSITE tax basis into the `to_tax_included` basis (`m18`):
/// TTC → HT is `amount × 100 / (100 + rate)`, HT → TTC is `amount × (100 + rate) / 100`, both
/// rounded once with [`round_currency`] (`MidpointAwayFromZero`) to the currency minor units.
#[must_use]
pub fn convert_tax_basis(
    amount: Decimal,
    to_tax_included: bool,
    vat_rate_percent: Decimal,
    minor_units: u32,
) -> Decimal {
    let hundred = Decimal::ONE_HUNDRED;
    let factor = hundred + vat_rate_percent;
    if factor <= Decimal::ZERO {
        return round_currency(amount, minor_units);
    }
    let converted = if to_tax_included {
        amount * factor / hundred
    } else {
        amount * hundred / factor
    };
    round_currency(converted, minor_units)
}

/// Product VAT rate (percentage points) at the channel's default country for a retail consumer,
/// resolved through the VAT engine (`tax.rs`), so the Art. 293 B franchise yields `0` (`m18`).
pub(crate) async fn resolve_channel_default_vat_rate_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
    channel_id: Uuid,
) -> Result<Decimal, GelyanError> {
    let tax_class_id: Uuid = sqlx::query_scalar!(
        "SELECT tax_class_id FROM products WHERE id = $1",
        product_id
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("product {product_id} on channel {channel_id}"),
    })?;
    resolve_channel_default_vat_rate_for_class_tx(tx, tax_class_id, channel_id).await
}

/// [`resolve_channel_default_vat_rate_tx`] for a product tax class, before the product exists
/// (P1.4d import preview of the price as it will be displayed).
pub(crate) async fn resolve_channel_default_vat_rate_for_class_tx(
    tx: &mut Transaction<'_, Postgres>,
    tax_class_id: Uuid,
    channel_id: Uuid,
) -> Result<Decimal, GelyanError> {
    let row = sqlx::query!(
        r#"
        SELECT
            ch.default_country,
            le.is_vat_exempt,
            le.vat_exemption_mention,
            c.is_eu_vat_territory
        FROM channels ch
        JOIN legal_entities le ON le.id = ch.legal_entity_id
        JOIN countries c ON c.code = ch.default_country
        WHERE ch.id = $1
        "#,
        channel_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("channel {channel_id}"),
    })?;

    let country = row.default_country.trim().to_ascii_uppercase();
    let seller = SellerTaxProfile {
        origin_country: country.clone(),
        origin_is_eu_vat_territory: row.is_eu_vat_territory,
        is_vat_exempt: row.is_vat_exempt,
        vat_exemption_mention: row.vat_exemption_mention,
        cross_border_policy: EuCrossBorderPricingPolicy::default(),
    };
    let territory = resolve_vat_territory(&country, "", true, row.is_eu_vat_territory);
    let rule = if row.is_vat_exempt {
        None
    } else {
        lookup_tax_rule_tx(
            tx,
            tax_class_id,
            RETAIL_CUSTOMER_TAX_CLASS,
            &country,
            "",
            "",
        )
        .await?
    };
    Ok(resolve_tax_rate_with_short_circuits(&seller, &territory, false, rule)?.rate)
}

/// Customer tax class of the anonymous public (Omnibus) consumer scope.
const RETAIL_CUSTOMER_TAX_CLASS: &str = "customer_retail";

/// Normalizes Omnibus inputs onto the channel's `default_tax_included` basis (`m18`).
struct TaxBasisNormalizer {
    target_tax_included: bool,
    minor_units: u32,
    /// `None` when every row already uses the target basis (no VAT lookup needed).
    vat_rate_percent: Option<Decimal>,
}

impl TaxBasisNormalizer {
    async fn resolve(
        pool: &PgPool,
        product_id: Uuid,
        channel_id: Uuid,
        target_tax_included: bool,
        minor_units: u32,
        needs_conversion: bool,
    ) -> Result<Self, GelyanError> {
        let vat_rate_percent = if needs_conversion {
            let mut tx = pool.begin().await.map_err(db_err)?;
            let rate = resolve_channel_default_vat_rate_tx(&mut tx, product_id, channel_id).await?;
            tx.rollback().await.map_err(db_err)?;
            Some(rate)
        } else {
            None
        };
        Ok(Self {
            target_tax_included,
            minor_units,
            vat_rate_percent,
        })
    }

    fn normalize(&self, amount: Decimal, row_tax_included: bool) -> Decimal {
        match self.vat_rate_percent {
            Some(rate) if row_tax_included != self.target_tax_included => {
                convert_tax_basis(amount, self.target_tax_included, rate, self.minor_units)
            }
            _ => amount,
        }
    }
}

/// Pure deterministic Omnibus 30-day evaluation using the default display locale (`fr-FR`).
pub fn evaluate_omnibus_timeline(
    base_prices: &[PriceInterval],
    promotions: &[PriceInterval],
    history: &[PriceHistoryPoint],
    currency: CurrencyCode,
    minor_units: u32,
    legal_entity_timezone: &str,
    eval_ts: OffsetDateTime,
) -> Result<Option<OmnibusReferenceView>, GelyanError> {
    evaluate_omnibus_timeline_for_locale(
        base_prices,
        promotions,
        history,
        currency,
        minor_units,
        legal_entity_timezone,
        eval_ts,
        DEFAULT_DISPLAY_LOCALE,
    )
}

/// Floor-rounded integer discount percentage (`docs/specs/vat-and-rounding.md §6.5`).
///
/// Returns `None` when `0 < exact_pct < 1` (never `-0%` and never rounded up to `-1%`).
#[must_use]
pub fn compute_floor_discount_percent(ref_price: Decimal, current_price: Decimal) -> Option<u32> {
    if ref_price <= Decimal::ZERO || current_price >= ref_price {
        return None;
    }
    let exact_pct = ((ref_price - current_price) * Decimal::from(100)) / ref_price;
    let floored = exact_pct.trunc();
    if floored < Decimal::ONE {
        return None;
    }
    u32::try_from(floored.mantissa()).ok().filter(|&v| v > 0)
}

/// Load pricing inputs for all promoted rows on an Admin page in one query.
pub(crate) async fn compute_admin_omnibus_batch(
    tx: &mut Transaction<'_, Postgres>,
    product_ids: &[Uuid],
) -> Result<BTreeMap<Uuid, OmnibusReferenceView>, GelyanError> {
    if product_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = sqlx::query!(
        r#"
        WITH scopes AS MATERIALIZED (
            SELECT * FROM admin_catalog_public_price a WHERE product_id = ANY($1)
              AND NOT EXISTS (SELECT FROM omnibus_exclusions x WHERE x.product_id=a.product_id AND x.product_id=ANY($1))
        ),
        timeline AS (
            SELECT s.product_id, 'base' AS kind, lower(p.valid_period) AS starts_at,
                   upper(p.valid_period) AS ends_at, p.price AS amount, p.tax_included
            FROM scopes s JOIN offered_prices p ON p.product_id = s.product_id
                AND p.channel_id = s.channel_id AND p.currency_code = s.currency_code
                AND p.customer_group_id IS NULL
                AND p.min_qty = 1 AND lower(p.valid_period) <= now()
            UNION ALL
            SELECT s.product_id, 'promo', lower(p.valid_period), upper(p.valid_period),
                   p.promotional_price, p.tax_included
            FROM scopes s JOIN offered_promotions p ON p.product_id = s.product_id
                AND p.channel_id = s.channel_id AND p.currency_code = s.currency_code
                AND p.customer_group_id IS NULL
                AND lower(p.valid_period) <= now()
            UNION ALL
            SELECT s.product_id, 'history', p.recorded_at, NULL, p.effective_price, p.tax_included
            FROM scopes s JOIN offered_history p ON p.product_id = s.product_id
                AND p.channel_id = s.channel_id AND p.currency_code = s.currency_code
                AND p.recorded_at <= now()
        )
        SELECT t.product_id AS "product_id!", t.kind AS "kind!", t.starts_at AS "starts_at!",
               t.ends_at, t.amount AS "amount!: Decimal", t.tax_included AS "row_tax_included!",
               s.tax_included AS "target_tax_included!", s.channel_id AS "channel_id!",
               s.currency_code AS "currency_code!",
               s.minor_units AS "minor_units!", s.timezone AS "timezone!", now() AS "eval_at!"
        FROM timeline t JOIN scopes s ON s.product_id = t.product_id
        "#,
        product_ids
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    struct Timeline {
        currency: CurrencyCode,
        minor: u32,
        timezone: String,
        at: OffsetDateTime,
        base: Vec<PriceInterval>,
        promos: Vec<PriceInterval>,
        history: Vec<PriceHistoryPoint>,
    }
    let mut timelines = BTreeMap::new();
    // `m18`: per-product VAT rate, resolved lazily only when an opposite-basis row exists.
    let mut rates: BTreeMap<Uuid, Decimal> = BTreeMap::new();
    for row in rows {
        let amount = if row.row_tax_included == row.target_tax_included {
            row.amount
        } else {
            let rate = match rates.get(&row.product_id) {
                Some(rate) => *rate,
                None => {
                    let rate =
                        resolve_channel_default_vat_rate_tx(tx, row.product_id, row.channel_id)
                            .await?;
                    rates.insert(row.product_id, rate);
                    rate
                }
            };
            convert_tax_basis(
                row.amount,
                row.target_tax_included,
                rate,
                row.minor_units as u32,
            )
        };
        let timeline = match timelines.entry(row.product_id) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => entry.insert(Timeline {
                currency: parse_currency(&row.currency_code)?,
                minor: row.minor_units as u32,
                timezone: row.timezone,
                at: row.eval_at,
                base: Vec::new(),
                promos: Vec::new(),
                history: Vec::new(),
            }),
        };
        let interval = PriceInterval {
            start: row.starts_at,
            end: row.ends_at,
            amount,
        };
        match row.kind.as_str() {
            "base" => timeline.base.push(interval),
            "promo" => timeline.promos.push(interval),
            _ => timeline.history.push(PriceHistoryPoint {
                recorded_at: row.starts_at,
                amount,
            }),
        }
    }

    let mut references = BTreeMap::new();
    for (product_id, t) in timelines {
        if let Some(view) = evaluate_omnibus_timeline_for_locale(
            &t.base,
            &t.promos,
            &t.history,
            t.currency,
            t.minor,
            &t.timezone,
            t.at,
            DEFAULT_DISPLAY_LOCALE,
        )? {
            references.insert(product_id, view);
        }
    }
    Ok(references)
}

/// Load every configurable child timeline from the same catalogue snapshot.
pub(crate) async fn compute_storefront_omnibus_batch(
    conn: &mut sqlx::PgConnection,
    store: &ActiveStoreRow,
    currency: CurrencyCode,
    eval_ts: OffsetDateTime,
    tax_rates: &BTreeMap<Uuid, Option<Decimal>>,
) -> Result<BTreeMap<Uuid, OmnibusReferenceView>, GelyanError> {
    if tax_rates.is_empty() {
        return Ok(BTreeMap::new());
    }
    let ids: Vec<_> = tax_rates.keys().copied().collect();
    let rows = sqlx::query!(
        r#"
        WITH timeline AS (
            SELECT product_id, 'base' AS kind, lower(valid_period) AS starts_at,
                   upper(valid_period) AS ends_at, price AS amount, tax_included
            FROM offered_prices
            WHERE product_id = ANY($1) AND channel_id = $2 AND currency_code = $3
              AND customer_group_id IS NULL AND min_qty = 1 AND lower(valid_period) <= $4
            UNION ALL
            SELECT product_id, 'promo', lower(valid_period), upper(valid_period),
                   promotional_price, tax_included
            FROM offered_promotions
            WHERE product_id = ANY($1) AND channel_id = $2 AND currency_code = $3
              AND customer_group_id IS NULL AND lower(valid_period) <= $4
            UNION ALL
            SELECT product_id, 'history', recorded_at, NULL, effective_price, tax_included
            FROM offered_history
            WHERE product_id = ANY($1) AND channel_id = $2 AND currency_code = $3
              AND recorded_at <= $4
        )
        SELECT t.product_id AS "product_id!", t.kind AS "kind!", t.starts_at AS "starts_at!",
               t.ends_at, t.amount AS "amount!", t.tax_included AS "tax_included!", le.timezone
        FROM timeline t
        JOIN channels ch ON ch.id = $2
        JOIN legal_entities le ON le.id = ch.legal_entity_id
        WHERE NOT EXISTS (SELECT FROM omnibus_exclusions x WHERE x.product_id=t.product_id AND x.product_id=ANY($1))
        "#,
        &ids,
        store.channel_id,
        currency.as_str(),
        eval_ts,
    )
    .fetch_all(conn)
    .await
    .map_err(db_err)?;

    #[derive(Default)]
    struct Timeline {
        base: Vec<PriceInterval>,
        promos: Vec<PriceInterval>,
        history: Vec<PriceHistoryPoint>,
    }

    let Some(timezone) = rows.first().map(|row| row.timezone.clone()) else {
        return Ok(BTreeMap::new());
    };
    let minor_units = store.currency_minor_units as u32;
    let mut timelines = BTreeMap::<Uuid, Timeline>::new();
    for row in rows {
        let amount = if row.tax_included == store.default_tax_included {
            row.amount
        } else {
            let vat_rate = tax_rates
                .get(&row.product_id)
                .copied()
                .flatten()
                .ok_or_else(|| GelyanError::Internal {
                    message: format!(
                        "missing active tax rule for configurable variant {}",
                        row.product_id
                    ),
                })?;
            convert_tax_basis(
                row.amount,
                store.default_tax_included,
                vat_rate,
                minor_units,
            )
        };
        let timeline = timelines.entry(row.product_id).or_default();
        let interval = PriceInterval {
            start: row.starts_at,
            end: row.ends_at,
            amount,
        };
        match row.kind.as_str() {
            "base" => timeline.base.push(interval),
            "promo" => timeline.promos.push(interval),
            _ => timeline.history.push(PriceHistoryPoint {
                recorded_at: row.starts_at,
                amount,
            }),
        }
    }

    let mut references = BTreeMap::new();
    for (product_id, timeline) in timelines {
        if let Some(view) = evaluate_omnibus_timeline_for_locale(
            &timeline.base,
            &timeline.promos,
            &timeline.history,
            currency,
            minor_units,
            &timezone,
            eval_ts,
            &store.locale,
        )? {
            references.insert(product_id, view);
        }
    }
    Ok(references)
}

/// Compute the live Omnibus 30-day reference price directly from PostgreSQL
/// (`product_prices` + `product_promotions` + `price_history`) for a product on a channel/currency,
/// formatting customer display prices according to `locale`.
pub async fn compute_omnibus_reference_for_locale(
    pool: &PgPool,
    product_id: Uuid,
    channel_id: Uuid,
    currency_code: CurrencyCode,
    eval_ts: OffsetDateTime,
    locale: &str,
) -> Result<Option<OmnibusReferenceView>, GelyanError> {
    let channel_meta = sqlx::query!(
        r#"
        SELECT
            ch.default_tax_included,
            cur.minor_units,
            le.timezone,
            EXISTS(SELECT 1 FROM omnibus_exclusions WHERE product_id = $3) AS "excluded!"
        FROM channels ch
        JOIN currencies cur ON cur.code = $2
        JOIN legal_entities le ON le.id = ch.legal_entity_id
        WHERE ch.id = $1
        "#,
        channel_id,
        currency_code.as_str(),
        product_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("channel {channel_id}"),
    })?;

    if channel_meta.excluded {
        return Ok(None);
    }
    let minor_units = channel_meta.minor_units as u32;
    let target_tax_included = channel_meta.default_tax_included;

    let price_rows = sqlx::query!(
        r#"
        SELECT
            price AS "price!",
            tax_included AS "tax_included!",
            lower(valid_period) AS "valid_from!",
            CASE WHEN upper_inf(valid_period) THEN NULL ELSE upper(valid_period) END AS "valid_to?"
        FROM offered_prices
        WHERE product_id = $1
          AND channel_id = $2
          AND customer_group_id IS NULL
          AND currency_code = $3
          AND min_qty = 1
          AND lower(valid_period) <= $4
        ORDER BY lower(valid_period) ASC
        "#,
        product_id,
        channel_id,
        currency_code.as_str(),
        eval_ts,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let promo_rows = sqlx::query!(
        r#"
        SELECT
            promotional_price AS "promotional_price!",
            tax_included AS "tax_included!",
            lower(valid_period) AS "valid_from!",
            CASE WHEN upper_inf(valid_period) THEN NULL ELSE upper(valid_period) END AS "valid_to?"
        FROM offered_promotions
        WHERE product_id = $1
          AND channel_id = $2
          AND customer_group_id IS NULL
          AND currency_code = $3
          AND lower(valid_period) <= $4
        ORDER BY lower(valid_period) ASC
        "#,
        product_id,
        channel_id,
        currency_code.as_str(),
        eval_ts,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let history_rows = sqlx::query!(
        r#"
        SELECT effective_price AS "effective_price!", tax_included AS "tax_included!", recorded_at AS "recorded_at!"
        FROM offered_history
        WHERE product_id = $1
          AND channel_id = $2
          AND currency_code = $3
          AND recorded_at <= $4
        ORDER BY recorded_at ASC
        "#,
        product_id,
        channel_id,
        currency_code.as_str(),
        eval_ts,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    // `m18`: convert opposite-basis rows into the channel's tax basis instead of dropping them.
    let needs_conversion = price_rows
        .iter()
        .map(|r| r.tax_included)
        .chain(promo_rows.iter().map(|r| r.tax_included))
        .chain(history_rows.iter().map(|r| r.tax_included))
        .any(|inc| inc != target_tax_included);
    let basis = TaxBasisNormalizer::resolve(
        pool,
        product_id,
        channel_id,
        target_tax_included,
        minor_units,
        needs_conversion,
    )
    .await?;

    let base_intervals: Vec<PriceInterval> = price_rows
        .into_iter()
        .map(|r| PriceInterval {
            start: r.valid_from,
            end: r.valid_to,
            amount: basis.normalize(r.price, r.tax_included),
        })
        .collect();

    let promo_intervals: Vec<PriceInterval> = promo_rows
        .into_iter()
        .map(|r| PriceInterval {
            start: r.valid_from,
            end: r.valid_to,
            amount: basis.normalize(r.promotional_price, r.tax_included),
        })
        .collect();

    let history_points: Vec<PriceHistoryPoint> = history_rows
        .into_iter()
        .map(|r| PriceHistoryPoint {
            recorded_at: r.recorded_at,
            amount: basis.normalize(r.effective_price, r.tax_included),
        })
        .collect();

    evaluate_omnibus_timeline_for_locale(
        &base_intervals,
        &promo_intervals,
        &history_points,
        currency_code,
        minor_units,
        &channel_meta.timezone,
        eval_ts,
        locale,
    )
}

/// Compute the live Omnibus 30-day reference price using the channel's default store locale
/// (fallback `fr-FR`).
pub async fn compute_omnibus_reference(
    pool: &PgPool,
    product_id: Uuid,
    channel_id: Uuid,
    currency_code: CurrencyCode,
    eval_ts: OffsetDateTime,
) -> Result<Option<OmnibusReferenceView>, GelyanError> {
    let default_locale: Option<String> = sqlx::query_scalar!(
        r#"
        SELECT locale
        FROM stores
        WHERE channel_id = $1 AND is_active = TRUE
        ORDER BY is_default DESC, created_at ASC
        LIMIT 1
        "#,
        channel_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let locale = default_locale.as_deref().unwrap_or(DEFAULT_DISPLAY_LOCALE);
    compute_omnibus_reference_for_locale(
        pool,
        product_id,
        channel_id,
        currency_code,
        eval_ts,
        locale,
    )
    .await
}

// ============================================================================
// `price_history` Write Guard (ONLY Once Active)
// ============================================================================

/// Record current active effective prices into `price_history` for every channel/currency
/// where the product has a currently valid base price (`min_qty = 1`, `customer_group_id IS NULL`).
///
/// Called when a product transitions `draft -> active`.
pub(crate) async fn snapshot_active_prices_to_history_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
) -> Result<(), GelyanError> {
    snapshot_effective_prices_to_history_tx(tx, product_id, None).await
}

/// Record the effective price (lowest of the running base price and a lower running promotion
/// on the same tax basis) into `price_history`, optionally restricted to one channel/currency.
/// No-op unless the product is `'active'`.
pub(crate) async fn snapshot_effective_prices_to_history_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
    scope: Option<(Uuid, &str)>,
) -> Result<(), GelyanError> {
    let is_active: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM products WHERE id = $1 AND status = 'active') AS "exists!""#,
        product_id,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    if !is_active {
        return Ok(());
    }
    let (scope_channel, scope_currency) = match scope {
        Some((channel_id, currency)) => (Some(channel_id), Some(currency.to_owned())),
        None => (None, None),
    };
    let rows = sqlx::query!(
        r#"
        SELECT
            pp.channel_id,
            pp.currency_code,
            pp.tax_included,
            pp.price,
            promo.promotional_price AS "promo_price?",
            promo.tax_included AS "promo_tax_included?"
        FROM product_prices pp
        LEFT JOIN LATERAL (
            SELECT promotional_price, tax_included
            FROM product_promotions pr
            WHERE pr.product_id = pp.product_id
              AND pr.channel_id = pp.channel_id
              AND pr.customer_group_id IS NULL
              AND pr.currency_code = pp.currency_code
              AND pr.valid_period @> now()
            ORDER BY pr.promotional_price ASC
            LIMIT 1
        ) promo ON TRUE
        WHERE pp.product_id = $1
          AND pp.customer_group_id IS NULL
          AND pp.min_qty = 1
          AND pp.valid_period @> now()
          AND ($2::uuid IS NULL OR pp.channel_id = $2)
          AND ($3::text IS NULL OR pp.currency_code = $3)
        "#,
        product_id,
        scope_channel,
        scope_currency,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    for row in rows {
        let effective = match (row.promo_price, row.promo_tax_included) {
            (Some(p), Some(p_inc)) if p_inc == row.tax_included && p < row.price => p,
            _ => row.price,
        };
        sqlx::query!(
            r#"
            INSERT INTO price_history (
                product_id, channel_id, currency_code, tax_included, effective_price
            )
            VALUES ($1, $2, $3, $4, $5)
            "#,
            product_id,
            row.channel_id,
            row.currency_code.trim(),
            row.tax_included,
            effective,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }

    Ok(())
}

/// The current transaction's `now()` (constant for the whole transaction in PostgreSQL).
pub(crate) async fn transaction_now_tx(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<OffsetDateTime, GelyanError> {
    sqlx::query_scalar!(r#"SELECT now() AS "now!""#)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)
}

pub(crate) async fn enqueue_search_product_job_tx(
    tx: &mut Transaction<'_, Postgres>,
    job_type: &str,
    product_id: Uuid,
) -> Result<(), GelyanError> {
    enqueue_search_product_job_at_tx(tx, job_type, product_id, None).await
}

/// Enqueue a search job, optionally delayed until `run_at` (`async_jobs.run_at`).
///
/// When `product_id` is an attached variant (`parent_id IS NOT NULL`), also enqueues a
/// `search.upsert_product` job for its configurable parent at the same `run_at` so aggregated
/// parent pricing, stock, attributes, and swatches stay in sync (`docs/specs/configurable-products-and-swatches.md` §8.3).
pub(crate) async fn enqueue_search_product_job_at_tx(
    tx: &mut Transaction<'_, Postgres>,
    job_type: &str,
    product_id: Uuid,
    run_at: Option<OffsetDateTime>,
) -> Result<(), GelyanError> {
    let payload = if run_at.is_some() {
        json!({ "product_id": product_id, "refresh_current_parent": true })
    } else {
        json!({ "product_id": product_id })
    };
    sqlx::query!(
        r#"
        INSERT INTO async_jobs (queue, job_type, payload, max_attempts, run_at)
        VALUES ('default', $1, $2, 5, COALESCE($3, now()))
        "#,
        job_type,
        payload,
        run_at,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    let parent_id: Option<Uuid> =
        sqlx::query_scalar!("SELECT parent_id FROM products WHERE id = $1", product_id,)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_err)?
            .flatten();

    if let Some(pid) = parent_id {
        let parent_payload = json!({ "product_id": pid });
        sqlx::query!(
            r#"
            INSERT INTO async_jobs (queue, job_type, payload, max_attempts, run_at)
            VALUES ('default', $1, $2, 5, COALESCE($3, now()))
            "#,
            JOB_TYPE_SEARCH_UPSERT_PRODUCT,
            parent_payload,
            run_at,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }
    Ok(())
}

/// Keep the indexed parent in sync after each variant stock change. Index a concrete
/// product itself only when it is publicly searchable and its availability changes.
pub(crate) async fn enqueue_stock_search_update_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
    availability_changed: bool,
) -> Result<(), GelyanError> {
    sqlx::query!(
        r#"
        INSERT INTO async_jobs (queue, job_type, payload, max_attempts, run_at)
        SELECT 'default', $2, jsonb_build_object('product_id', target.id), 5, now()
        FROM products p
        CROSS JOIN LATERAL (
            SELECT p.parent_id AS id WHERE p.parent_id IS NOT NULL
            UNION ALL
            SELECT p.id WHERE $3 AND p.status = 'active' AND p.visibility IN ('catalog_search', 'search')
        ) target
        WHERE p.id = $1
        "#,
        product_id,
        JOB_TYPE_SEARCH_UPSERT_PRODUCT,
        availability_changed,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Schedule delayed search re-syncs at every future boundary of a dated price/promotion period,
/// so the indexed effective price flips exactly when a scheduled promotion starts or ends.
async fn schedule_search_boundary_jobs_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
    valid_from: OffsetDateTime,
    valid_to: Option<OffsetDateTime>,
    now: OffsetDateTime,
) -> Result<(), GelyanError> {
    for boundary in [Some(valid_from), valid_to].into_iter().flatten() {
        if boundary > now {
            enqueue_search_product_job_at_tx(
                tx,
                JOB_TYPE_SEARCH_UPSERT_PRODUCT,
                product_id,
                Some(boundary),
            )
            .await?;
        }
    }
    Ok(())
}

// ============================================================================
// Admin CRUD for `product_prices` & `product_promotions`
// ============================================================================

/// Use today's base for an active tier and its start date for scheduled or historical tiers.
fn tier_reference_at(
    now: OffsetDateTime,
    start: OffsetDateTime,
    end: Option<OffsetDateTime>,
) -> OffsetDateTime {
    if start <= now && end.is_none_or(|end| now < end) {
        now
    } else {
        start
    }
}

/// List all base/tier prices for a product.
pub async fn list_product_prices(
    pool: &PgPool,
    product_id: Uuid,
) -> Result<Vec<ProductPriceView>, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            pp.id,
            pp.product_id,
            pp.channel_id,
            pp.customer_group_id,
            pp.min_qty,
            pp.currency_code,
            pp.tax_included,
            pp.price,
            lower(pp.valid_period) AS "valid_from!",
            CASE WHEN upper_inf(pp.valid_period) THEN NULL ELSE upper(pp.valid_period) END AS "valid_to?",
            pp.updated_at,
            cur.minor_units
        FROM product_prices pp
        JOIN currencies cur ON cur.code = pp.currency_code
        WHERE pp.product_id = $1
        ORDER BY lower(pp.valid_period) DESC, pp.min_qty ASC
        "#,
        product_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let now = OffsetDateTime::now_utc();
    type PriceScope = (Uuid, Option<Uuid>, String, bool);
    let mut base_prices: BTreeMap<PriceScope, Vec<PriceInterval>> = BTreeMap::new();
    for row in rows.iter().filter(|row| row.min_qty == Decimal::ONE) {
        let key = (
            row.channel_id,
            row.customer_group_id,
            row.currency_code.trim().to_owned(),
            row.tax_included,
        );
        base_prices.entry(key).or_default().push(PriceInterval {
            start: row.valid_from,
            end: row.valid_to,
            amount: row.price,
        });
    }

    rows.into_iter()
        .map(|r| {
            let currency = parse_currency(&r.currency_code)?;
            let minor = r.minor_units as u32;
            let rounded = round_currency(r.price, minor);
            let money = Money::new(rounded, currency);
            let discount_display = if r.min_qty > Decimal::ONE {
                let key = (
                    r.channel_id,
                    r.customer_group_id,
                    r.currency_code.trim().to_owned(),
                    r.tax_included,
                );
                let at = tier_reference_at(now, r.valid_from, r.valid_to);
                base_prices
                    .get(&key)
                    .and_then(|prices| prices.iter().find(|price| price.covers(at)))
                    .and_then(|base| {
                        format_discount_percent_display_for_locale(
                            round_currency(base.amount, minor),
                            rounded,
                            DEFAULT_DISPLAY_LOCALE,
                        )
                    })
            } else {
                None
            };
            Ok(ProductPriceView {
                id: r.id,
                product_id: r.product_id,
                channel_id: r.channel_id,
                customer_group_id: r.customer_group_id,
                min_qty: r.min_qty.normalize().to_string(),
                currency_code: currency,
                tax_included: r.tax_included,
                price_display: money
                    .display_for_locale_with_minor_units(DEFAULT_DISPLAY_LOCALE, minor),
                discount_display,
                price: money,
                valid_from: r.valid_from,
                valid_to: r.valid_to,
                updated_at: r.updated_at,
            })
        })
        .collect()
}

/// Create a base/tier price row in `product_prices` (open `NULL` upper bound, never `'infinity'`).
///
/// Writes `price_history` ONLY if the product is `'active'` and the new price covers `now()`.
pub async fn create_product_price(
    pool: &PgPool,
    product_id: Uuid,
    input: &CreateProductPriceInput,
) -> Result<ProductPriceView, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let out = create_product_price_tx(&mut tx, product_id, input).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(out)
}

/// [`create_product_price`] inside the caller's transaction (P1.4d import batches).
pub(crate) async fn create_product_price_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
    input: &CreateProductPriceInput,
) -> Result<ProductPriceView, GelyanError> {
    let mut fields = BTreeMap::new();
    if input.price < Decimal::ZERO {
        fields.insert("price".to_owned(), vec!["must be >= 0".to_owned()]);
    }
    if input.min_qty <= Decimal::ZERO {
        fields.insert("min_qty".to_owned(), vec!["must be > 0".to_owned()]);
    }
    if let Some(valid_to) = input.valid_to
        && valid_to <= input.valid_from
    {
        fields.insert(
            "valid_to".to_owned(),
            vec!["must be strictly greater than valid_from".to_owned()],
        );
    }
    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid product price".to_owned(),
            fields,
        });
    }

    let product = sqlx::query!(
        "SELECT status, product_type FROM products WHERE id = $1 FOR NO KEY UPDATE",
        product_id
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("product {product_id}"),
    })?;
    if product.product_type == "configurable" {
        return Err(GelyanError::Validation {
            code: "configurable_managed_by_variants".to_owned(),
            message: "configurable products cannot have direct prices; manage prices on variants"
                .to_owned(),
            fields: BTreeMap::new(),
        });
    }
    let status = product.status;
    // Use the transaction's own `now()` so a clamped start is covered by `valid_period @> now()`
    // in the `price_history` snapshot below (the Rust clock is later than the tx start).
    let tx_now = transaction_now_tx(tx).await?;
    let valid_from = guard_new_period_start(&status, input.valid_from, input.valid_to, tx_now)?;

    let minor_units: i16 = sqlx::query_scalar!(
        "SELECT minor_units FROM currencies WHERE code = $1",
        input.currency_code.as_str(),
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| {
        let mut f = BTreeMap::new();
        f.insert(
            "currency_code".to_owned(),
            vec!["unknown currency".to_owned()],
        );
        GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "unknown currency code".to_owned(),
            fields: f,
        }
    })?;

    if input.close_overlapping_open {
        let group_scope_key = input.customer_group_id.unwrap_or_else(Uuid::nil);
        sqlx::query!(
            r#"
            UPDATE product_prices
            SET valid_period = tstzrange(lower(valid_period), $6, '[)'),
                updated_at = now()
            WHERE product_id = $1
              AND channel_id = $2
              AND group_scope_key = $3
              AND currency_code = $4
              AND min_qty = $5
              AND upper_inf(valid_period)
              AND lower(valid_period) < $6
            "#,
            product_id,
            input.channel_id,
            group_scope_key,
            input.currency_code.as_str(),
            input.min_qty,
            valid_from,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }

    let rounded_price = round_currency(input.price, minor_units as u32);
    let inserted = sqlx::query!(
        r#"
        INSERT INTO product_prices (
            product_id, channel_id, customer_group_id, min_qty,
            currency_code, tax_included, price, valid_period
        )
        VALUES (
            $1, $2, $3, $4,
            $5, $6, $7, tstzrange($8, $9, '[)')
        )
        RETURNING
            id,
            lower(valid_period) AS "valid_from!",
            CASE WHEN upper_inf(valid_period) THEN NULL ELSE upper(valid_period) END AS "valid_to?",
            updated_at
        "#,
        product_id,
        input.channel_id,
        input.customer_group_id,
        input.min_qty,
        input.currency_code.as_str(),
        input.tax_included,
        rounded_price,
        valid_from,
        input.valid_to,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(map_price_range_err)?;

    let now = tx_now;
    let covers_now = inserted.valid_from <= now && inserted.valid_to.is_none_or(|end| now < end);
    if status == "active"
        && covers_now
        && input.customer_group_id.is_none()
        && input.min_qty == Decimal::ONE
    {
        // Record the *effective* price now in force (a lower running promotion still wins).
        snapshot_effective_prices_to_history_tx(
            tx,
            product_id,
            Some((input.channel_id, input.currency_code.as_str())),
        )
        .await?;
        enqueue_search_product_job_tx(tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    }
    if input.customer_group_id.is_none() && input.min_qty == Decimal::ONE {
        schedule_search_boundary_jobs_tx(
            tx,
            product_id,
            inserted.valid_from,
            inserted.valid_to,
            now,
        )
        .await?;
    }

    let discount_display = if input.min_qty > Decimal::ONE {
        let base_price: Option<Decimal> = sqlx::query_scalar!(
            r#"
            SELECT price
            FROM product_prices
            WHERE product_id = $1
              AND channel_id = $2
              AND customer_group_id IS NOT DISTINCT FROM $3
              AND currency_code = $4
              AND tax_included = $5
              AND min_qty = 1
              AND valid_period @> $6::timestamptz
            ORDER BY lower(valid_period) DESC
            LIMIT 1
            "#,
            product_id,
            input.channel_id,
            input.customer_group_id,
            input.currency_code.as_str(),
            input.tax_included,
            tier_reference_at(tx_now, inserted.valid_from, inserted.valid_to),
        )
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?;
        base_price.and_then(|base| {
            format_discount_percent_display_for_locale(
                round_currency(base, minor_units as u32),
                rounded_price,
                DEFAULT_DISPLAY_LOCALE,
            )
        })
    } else {
        None
    };

    let money = Money::new(rounded_price, input.currency_code);
    Ok(ProductPriceView {
        id: inserted.id,
        product_id,
        channel_id: input.channel_id,
        customer_group_id: input.customer_group_id,
        min_qty: input.min_qty.normalize().to_string(),
        currency_code: input.currency_code,
        tax_included: input.tax_included,
        price_display: money
            .display_for_locale_with_minor_units(DEFAULT_DISPLAY_LOCALE, minor_units as u32),
        discount_display,
        price: money,
        valid_from: inserted.valid_from,
        valid_to: inserted.valid_to,
        updated_at: inserted.updated_at,
    })
}

/// Delete or end a base price row while preserving Omnibus evidence.
///
/// - `draft` products, or rows that have not started yet (`valid_from > now`): physically deleted.
/// - Rows currently in effect on a non-draft product: ended now (`valid_period` upper bound set to
///   `now()`) so the price that customers actually saw stays in the 30-day lookback.
/// - Rows fully in the past on a non-draft product: rejected with `409 price_period_locked`.
pub async fn delete_product_price(
    pool: &PgPool,
    product_id: Uuid,
    price_id: Uuid,
) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let status = lock_product_status_tx(&mut tx, product_id).await?;

    let row = sqlx::query!(
        r#"
        SELECT
            lower(valid_period) <= now() AS "started!",
            (upper_inf(valid_period) OR upper(valid_period) > now()) AS "running_or_future!",
            lower(valid_period) < now() AS "can_truncate!",
            (customer_group_id IS NULL AND min_qty = 1 AND valid_period @> now())
                AS "is_running_public_base!"
        FROM product_prices
        WHERE id = $1 AND product_id = $2
        FOR UPDATE
        "#,
        price_id,
        product_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("product price {price_id}"),
    })?;

    // The public base price currently charged on a live product is never "ended" on its own:
    // the product would silently lose its price (disappearing from catalog, search and cart).
    // It is replaced by creating a new price, which closes it automatically (and keeps it as
    // Omnibus evidence).
    if status == "active" && row.is_running_public_base {
        return Err(GelyanError::Conflict {
            code: "running_base_price_required".to_owned(),
            message: "the base price currently charged on a published product cannot be ended or deleted; create a new price instead — it replaces this one automatically".to_owned(),
        });
    }

    match removal_action(
        &status,
        row.started,
        row.running_or_future,
        row.can_truncate,
    ) {
        PeriodRemoval::Delete => {
            sqlx::query!(
                "DELETE FROM product_prices WHERE id = $1 AND product_id = $2",
                price_id,
                product_id,
            )
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }
        PeriodRemoval::EndNow => {
            sqlx::query!(
                r#"
                UPDATE product_prices
                SET valid_period = tstzrange(lower(valid_period), now(), '[)'),
                    updated_at = now()
                WHERE id = $1 AND product_id = $2
                "#,
                price_id,
                product_id,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_price_range_err)?;
        }
        PeriodRemoval::Locked => return Err(period_locked_err("price")),
    }

    if status == "active" {
        enqueue_search_product_job_tx(&mut tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    }

    tx.commit().await.map_err(db_err)?;
    Ok(())
}

/// Outcome of an admin "delete" request on a dated price/promotion period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PeriodRemoval {
    Delete,
    EndNow,
    Locked,
}

/// Omnibus evidence guard: only never-started periods (or any period of a never-activated
/// `draft` product) may be physically deleted.
fn removal_action(
    product_status: &str,
    started: bool,
    running_or_future: bool,
    can_truncate: bool,
) -> PeriodRemoval {
    if product_status == "draft" || !started {
        PeriodRemoval::Delete
    } else if running_or_future && can_truncate {
        PeriodRemoval::EndNow
    } else if running_or_future {
        // Started exactly at `now()`: nothing was ever displayed yet.
        PeriodRemoval::Delete
    } else {
        PeriodRemoval::Locked
    }
}

fn period_locked_err(kind: &str) -> GelyanError {
    GelyanError::Conflict {
        code: format!("{kind}_period_locked"),
        message: format!(
            "this {kind} period has already ended on a published product and is kept as Omnibus 30-day price evidence; it cannot be deleted"
        ),
    }
}

async fn lock_product_status_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
) -> Result<String, GelyanError> {
    sqlx::query_scalar!(
        "SELECT status FROM products WHERE id = $1 FOR NO KEY UPDATE",
        product_id
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("product {product_id}"),
    })
}

/// List all dated promotions for a product.
pub async fn list_product_promotions(
    pool: &PgPool,
    product_id: Uuid,
) -> Result<Vec<ProductPromotionView>, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            pr.id,
            pr.product_id,
            pr.channel_id,
            pr.customer_group_id,
            pr.currency_code,
            pr.tax_included,
            pr.promotional_price,
            lower(pr.valid_period) AS "valid_from!",
            CASE WHEN upper_inf(pr.valid_period) THEN NULL ELSE upper(pr.valid_period) END AS "valid_to?",
            pr.created_at,
            cur.minor_units
        FROM product_promotions pr
        JOIN currencies cur ON cur.code = pr.currency_code
        WHERE pr.product_id = $1
        ORDER BY lower(pr.valid_period) DESC
        "#,
        product_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    rows.into_iter()
        .map(|r| {
            let currency = parse_currency(&r.currency_code)?;
            let minor = r.minor_units as u32;
            let rounded = round_currency(r.promotional_price, minor);
            let money = Money::new(rounded, currency);
            Ok(ProductPromotionView {
                id: r.id,
                product_id: r.product_id,
                channel_id: r.channel_id,
                customer_group_id: r.customer_group_id,
                currency_code: currency,
                tax_included: r.tax_included,
                promotional_price_display: money
                    .display_for_locale_with_minor_units(DEFAULT_DISPLAY_LOCALE, minor),
                promotional_price: money,
                valid_from: r.valid_from,
                valid_to: r.valid_to,
                created_at: r.created_at,
            })
        })
        .collect()
}

/// Create a dated promotion row in `product_promotions` (PG 18 `WITHOUT OVERLAPS` enforced).
///
/// Writes `price_history` ONLY if the product is `'active'` and the promotion is currently active.
pub async fn create_product_promotion(
    pool: &PgPool,
    product_id: Uuid,
    input: &CreateProductPromotionInput,
) -> Result<ProductPromotionView, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let out = create_product_promotion_tx(&mut tx, product_id, input).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(out)
}

/// [`create_product_promotion`] inside the caller's transaction (P1.4d import batches).
pub(crate) async fn create_product_promotion_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
    input: &CreateProductPromotionInput,
) -> Result<ProductPromotionView, GelyanError> {
    let mut fields = BTreeMap::new();
    if input.promotional_price < Decimal::ZERO {
        fields.insert(
            "promotional_price".to_owned(),
            vec!["must be >= 0".to_owned()],
        );
    }
    if let Some(valid_to) = input.valid_to
        && valid_to <= input.valid_from
    {
        fields.insert(
            "valid_to".to_owned(),
            vec!["must be strictly greater than valid_from".to_owned()],
        );
    }
    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid product promotion".to_owned(),
            fields,
        });
    }

    let product = sqlx::query!(
        "SELECT status, product_type FROM products WHERE id = $1 FOR NO KEY UPDATE",
        product_id
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("product {product_id}"),
    })?;
    if product.product_type == "configurable" {
        return Err(GelyanError::Validation {
            code: "configurable_managed_by_variants".to_owned(),
            message: "configurable products cannot have direct prices; manage prices on variants"
                .to_owned(),
            fields: BTreeMap::new(),
        });
    }
    let status = product.status;
    // Use the transaction's own `now()` so a clamped start is covered by `valid_period @> now()`
    // in the `price_history` snapshot below (the Rust clock is later than the tx start).
    let tx_now = transaction_now_tx(tx).await?;
    let valid_from = guard_new_period_start(&status, input.valid_from, input.valid_to, tx_now)?;

    let minor_units: i16 = sqlx::query_scalar!(
        "SELECT minor_units FROM currencies WHERE code = $1",
        input.currency_code.as_str(),
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| {
        let mut f = BTreeMap::new();
        f.insert(
            "currency_code".to_owned(),
            vec!["unknown currency".to_owned()],
        );
        GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "unknown currency code".to_owned(),
            fields: f,
        }
    })?;

    let rounded_promo = round_currency(input.promotional_price, minor_units as u32);
    let inserted = sqlx::query!(
        r#"
        INSERT INTO product_promotions (
            product_id, channel_id, customer_group_id,
            currency_code, tax_included, promotional_price, valid_period
        )
        VALUES (
            $1, $2, $3,
            $4, $5, $6, tstzrange($7, $8, '[)')
        )
        RETURNING
            id,
            lower(valid_period) AS "valid_from!",
            CASE WHEN upper_inf(valid_period) THEN NULL ELSE upper(valid_period) END AS "valid_to?",
            created_at
        "#,
        product_id,
        input.channel_id,
        input.customer_group_id,
        input.currency_code.as_str(),
        input.tax_included,
        rounded_promo,
        valid_from,
        input.valid_to,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(map_promo_range_err)?;

    let now = tx_now;
    let covers_now = inserted.valid_from <= now && inserted.valid_to.is_none_or(|end| now < end);
    if status == "active" && covers_now && input.customer_group_id.is_none() {
        // Record the *effective* price now in force (a fake promo >= base records the base price).
        snapshot_effective_prices_to_history_tx(
            tx,
            product_id,
            Some((input.channel_id, input.currency_code.as_str())),
        )
        .await?;
        enqueue_search_product_job_tx(tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    }
    if input.customer_group_id.is_none() {
        schedule_search_boundary_jobs_tx(
            tx,
            product_id,
            inserted.valid_from,
            inserted.valid_to,
            now,
        )
        .await?;
    }

    let money = Money::new(rounded_promo, input.currency_code);
    Ok(ProductPromotionView {
        id: inserted.id,
        product_id,
        channel_id: input.channel_id,
        customer_group_id: input.customer_group_id,
        currency_code: input.currency_code,
        tax_included: input.tax_included,
        promotional_price_display: money
            .display_for_locale_with_minor_units(DEFAULT_DISPLAY_LOCALE, minor_units as u32),
        promotional_price: money,
        valid_from: inserted.valid_from,
        valid_to: inserted.valid_to,
        created_at: inserted.created_at,
    })
}

/// Delete or end a dated promotion while preserving Omnibus evidence (same rules as
/// [`delete_product_price`]): future/draft rows are deleted, running rows are ended now, and
/// past rows on a non-draft product are rejected with `409 promotion_period_locked`.
pub async fn delete_product_promotion(
    pool: &PgPool,
    product_id: Uuid,
    promotion_id: Uuid,
) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    delete_product_promotion_tx(&mut tx, product_id, promotion_id).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(())
}

/// [`delete_product_promotion`] inside the caller's transaction (P1.4d import batches).
pub(crate) async fn delete_product_promotion_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
    promotion_id: Uuid,
) -> Result<(), GelyanError> {
    let status = lock_product_status_tx(tx, product_id).await?;

    let row = sqlx::query!(
        r#"
        SELECT
            lower(valid_period) <= now() AS "started!",
            (upper_inf(valid_period) OR upper(valid_period) > now()) AS "running_or_future!",
            lower(valid_period) < now() AS "can_truncate!"
        FROM product_promotions
        WHERE id = $1 AND product_id = $2
        FOR UPDATE
        "#,
        promotion_id,
        product_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("product promotion {promotion_id}"),
    })?;

    match removal_action(
        &status,
        row.started,
        row.running_or_future,
        row.can_truncate,
    ) {
        PeriodRemoval::Delete => {
            sqlx::query!(
                "DELETE FROM product_promotions WHERE id = $1 AND product_id = $2",
                promotion_id,
                product_id,
            )
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
        }
        PeriodRemoval::EndNow => {
            sqlx::query!(
                r#"
                UPDATE product_promotions
                SET valid_period = tstzrange(lower(valid_period), now(), '[)')
                WHERE id = $1 AND product_id = $2
                "#,
                promotion_id,
                product_id,
            )
            .execute(&mut **tx)
            .await
            .map_err(map_promo_range_err)?;
        }
        PeriodRemoval::Locked => return Err(period_locked_err("promotion")),
    }

    if status == "active" {
        enqueue_search_product_job_tx(tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    }

    Ok(())
}

/// End a running or scheduled promotion at a future instant `until`, where the next offer
/// starts (P1.4d import). The evidence already displayed is kept: only the future part of the
/// period is shortened. When the period cannot be shortened that way (it starts at or after
/// `until`, or `until` is not in the future) it is removed as [`delete_product_promotion_tx`]
/// would.
pub(crate) async fn cap_product_promotion_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
    promotion_id: Uuid,
    until: OffsetDateTime,
) -> Result<(), GelyanError> {
    let status = lock_product_status_tx(tx, product_id).await?;
    let capped = sqlx::query!(
        r#"
        UPDATE product_promotions
        SET valid_period = tstzrange(lower(valid_period), $3, '[)')
        WHERE id = $1
          AND product_id = $2
          AND $3 > now()
          AND lower(valid_period) < $3
          AND (upper_inf(valid_period) OR upper(valid_period) > $3)
        "#,
        promotion_id,
        product_id,
        until,
    )
    .execute(&mut **tx)
    .await
    .map_err(map_promo_range_err)?
    .rows_affected();
    if capped == 0 {
        return delete_product_promotion_tx(tx, product_id, promotion_id).await;
    }
    if status == "active" {
        enqueue_search_product_job_tx(tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    }
    Ok(())
}

/// List recent `price_history` audit entries for a product.
pub async fn list_product_price_history(
    pool: &PgPool,
    product_id: Uuid,
) -> Result<Vec<PriceHistoryView>, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            ph.id,
            ph.product_id,
            ph.channel_id,
            ph.currency_code,
            ph.tax_included,
            ph.effective_price,
            ph.recorded_at,
            cur.minor_units
        FROM price_history ph
        JOIN currencies cur ON cur.code = ph.currency_code
        WHERE ph.product_id = $1
        ORDER BY ph.recorded_at DESC
        LIMIT 100
        "#,
        product_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    rows.into_iter()
        .map(|r| {
            let currency = parse_currency(&r.currency_code)?;
            let minor = r.minor_units as u32;
            let rounded = round_currency(r.effective_price, minor);
            let money = Money::new(rounded, currency);
            Ok(PriceHistoryView {
                id: r.id,
                product_id: r.product_id,
                channel_id: r.channel_id,
                currency_code: currency,
                tax_included: r.tax_included,
                effective_price_display: money
                    .display_for_locale_with_minor_units(DEFAULT_DISPLAY_LOCALE, minor),
                effective_price: money,
                recorded_at: r.recorded_at,
            })
        })
        .collect()
}

pub(crate) fn map_price_range_err(err: sqlx::Error) -> GelyanError {
    if let sqlx::Error::Database(ref db_info) = err {
        let code_owned = db_info.code();
        let code = code_owned.as_deref();
        if code == Some("23P01") || code == Some("23505") {
            return GelyanError::Conflict {
                code: "price_period_overlap".to_owned(),
                message: "another base price already overlaps this validity period".to_owned(),
            };
        }
        if code == Some("23514") {
            return GelyanError::Validation {
                code: "invalid_valid_period".to_owned(),
                message: "invalid price validity period or value".to_owned(),
                fields: BTreeMap::new(),
            };
        }
        if code == Some("23503") {
            return GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "invalid channel, customer group, or currency reference".to_owned(),
                fields: BTreeMap::new(),
            };
        }
    }
    db_err(err)
}

fn map_promo_range_err(err: sqlx::Error) -> GelyanError {
    if let sqlx::Error::Database(ref db_info) = err {
        let code_owned = db_info.code();
        let code = code_owned.as_deref();
        if code == Some("23P01") || code == Some("23505") {
            return GelyanError::Conflict {
                code: "promotion_overlap".to_owned(),
                message:
                    "another promotion already overlaps this validity period (WITHOUT OVERLAPS)"
                        .to_owned(),
            };
        }
        if code == Some("23514") {
            return GelyanError::Validation {
                code: "invalid_valid_period".to_owned(),
                message: "invalid promotion validity period or value".to_owned(),
                fields: BTreeMap::new(),
            };
        }
        if code == Some("23503") {
            return GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "invalid channel, customer group, or currency reference".to_owned(),
                fields: BTreeMap::new(),
            };
        }
    }
    db_err(err)
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "pricing database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use time::Duration;
    use time::macros::datetime;

    use super::*;

    fn eur() -> CurrencyCode {
        CurrencyCode::parse("EUR").unwrap()
    }

    fn day(n: i64) -> OffsetDateTime {
        datetime!(2026-06-01 00:00:00 UTC) + Duration::days(n)
    }

    proptest::proptest! {
        #[test]
        fn l1_reversal_inside_a_campaign_never_announces_a_cut(low in 1_i64..80) {
            let base = [
                PriceInterval {start:day(0),end:Some(day(15)),amount:Decimal::from(100)},
                PriceInterval {start:day(15),end:Some(day(16)),amount:Decimal::from(low)},
                PriceInterval {start:day(16),end:None,amount:Decimal::from(100)},
            ];
            let promos=[PriceInterval {start:day(10),end:None,amount:Decimal::from(80)}];
            let view=evaluate_omnibus_timeline(&base,&promos,&[],eur(),2,"Europe/Paris",day(17)).unwrap().unwrap();
            proptest::prop_assert!(!view.show_discount_badge);
            proptest::prop_assert!(view.discount_percent.is_none());
        }
    }

    #[test]
    fn l1_a_single_second_at_base_price_restarts_the_campaign() {
        let base = [PriceInterval {
            start: day(0),
            end: None,
            amount: Decimal::from(100),
        }];
        for gap in [0, 1] {
            let promos = [
                PriceInterval {
                    start: day(20),
                    end: Some(day(25) - Duration::seconds(gap)),
                    amount: Decimal::from(80),
                },
                PriceInterval {
                    start: day(25),
                    end: None,
                    amount: Decimal::from(75),
                },
            ];
            let result =
                evaluate_omnibus_timeline(&base, &promos, &[], eur(), 2, "Europe/Paris", day(26))
                    .unwrap()
                    .unwrap();
            let (start, reference) = if gap == 0 { (20, 100) } else { (25, 80) };
            assert_eq!(result.promo_chain_start, Some(day(start)));
            assert_eq!(
                result.reference_price.unwrap().amount,
                Decimal::from(reference)
            );
        }
    }

    #[test]
    fn omnibus_vector_9a_isolated_past_promo_without_worker_tick() {
        let base = vec![PriceInterval {
            start: day(0),
            end: None,
            amount: Decimal::from(100),
        }];
        let promos = vec![
            PriceInterval {
                start: day(10),
                end: Some(day(15)),
                amount: Decimal::from(80),
            },
            PriceInterval {
                start: day(25),
                end: Some(day(35)),
                amount: Decimal::from(75),
            },
        ];

        // Empty price_history simulates missed worker tick!
        let res = evaluate_omnibus_timeline(&base, &promos, &[], eur(), 2, "Europe/Paris", day(26))
            .unwrap()
            .unwrap();
        assert!(res.is_on_sale);
        assert!(res.show_discount_badge);
        assert_eq!(res.reference_price.unwrap().amount, Decimal::new(8000, 2));
        assert_eq!(res.current_price.amount, Decimal::new(7500, 2));
        assert_eq!(res.discount_percent, Some(6));
    }

    #[test]
    fn omnibus_vector_9b_suppressed_fake_promo() {
        let base = vec![PriceInterval {
            start: day(0),
            end: None,
            amount: Decimal::from(100),
        }];
        let promos = vec![
            PriceInterval {
                start: day(10),
                end: Some(day(15)),
                amount: Decimal::from(80),
            },
            PriceInterval {
                start: day(25),
                end: Some(day(35)),
                amount: Decimal::from(85),
            },
        ];

        let res = evaluate_omnibus_timeline(&base, &promos, &[], eur(), 2, "Europe/Paris", day(26))
            .unwrap()
            .unwrap();
        assert!(res.is_on_sale);
        assert!(!res.show_discount_badge);
        assert_eq!(res.reference_price.unwrap().amount, Decimal::new(8000, 2));
        assert_eq!(res.discount_percent, None);
        assert!(res.compliance_warning.is_some());
    }

    #[test]
    fn omnibus_vector_9c_uninterrupted_progressive_markdown_chain() {
        let base = vec![PriceInterval {
            start: day(0),
            end: None,
            amount: Decimal::from(100),
        }];
        let promos = vec![
            PriceInterval {
                start: day(35),
                end: Some(day(45)),
                amount: Decimal::from(80),
            },
            PriceInterval {
                start: day(45),
                end: Some(day(55)),
                amount: Decimal::from(70),
            },
        ];

        let res = evaluate_omnibus_timeline(&base, &promos, &[], eur(), 2, "Europe/Paris", day(46))
            .unwrap()
            .unwrap();
        assert!(res.is_on_sale);
        assert!(res.show_discount_badge);
        assert_eq!(res.promo_chain_start, Some(day(35)));
        assert_eq!(res.reference_price.unwrap().amount, Decimal::new(10000, 2));
        assert_eq!(res.discount_percent, Some(30));
    }

    #[test]
    fn omnibus_vector_9d_contiguous_price_increase_breaks_chain() {
        let base = vec![PriceInterval {
            start: day(0),
            end: None,
            amount: Decimal::from(100),
        }];
        let promos = vec![
            PriceInterval {
                start: day(35),
                end: Some(day(45)),
                amount: Decimal::from(70),
            },
            PriceInterval {
                start: day(45),
                end: Some(day(55)),
                amount: Decimal::from(80),
            },
        ];

        let res = evaluate_omnibus_timeline(&base, &promos, &[], eur(), 2, "Europe/Paris", day(46))
            .unwrap()
            .unwrap();
        assert!(res.is_on_sale);
        assert!(!res.show_discount_badge);
        assert_eq!(res.promo_chain_start, Some(day(45)));
        assert_eq!(res.reference_price.unwrap().amount, Decimal::new(7000, 2));
    }

    #[test]
    fn omnibus_stale_pre_window_history_does_not_leak_into_reference() {
        // Base 100 throughout; old promo 50 on days 0-10 was recorded in price_history at day 0.
        let base = vec![PriceInterval {
            start: day(-60),
            end: None,
            amount: Decimal::from(100),
        }];
        let promos = vec![
            PriceInterval {
                start: day(0),
                end: Some(day(10)),
                amount: Decimal::from(50),
            },
            PriceInterval {
                start: day(100),
                end: Some(day(110)),
                amount: Decimal::from(90),
            },
        ];
        let history = vec![
            PriceHistoryPoint {
                recorded_at: day(-60),
                amount: Decimal::from(100),
            },
            PriceHistoryPoint {
                recorded_at: day(0),
                amount: Decimal::from(50),
            },
        ];

        let res =
            evaluate_omnibus_timeline(&base, &promos, &history, eur(), 2, "Europe/Paris", day(101))
                .unwrap()
                .unwrap();
        assert!(res.show_discount_badge);
        assert_eq!(res.reference_price.unwrap().amount, Decimal::new(10000, 2));
        assert_eq!(res.discount_percent, Some(10));
    }

    #[test]
    fn omnibus_uses_last_history_point_when_no_interval_covers_window_start() {
        // Base price interval only starts inside the window; history knows the earlier price.
        let base = vec![PriceInterval {
            start: day(90),
            end: None,
            amount: Decimal::from(100),
        }];
        let promos = vec![PriceInterval {
            start: day(100),
            end: Some(day(110)),
            amount: Decimal::from(90),
        }];
        let history = vec![PriceHistoryPoint {
            recorded_at: day(40),
            amount: Decimal::from(85),
        }];

        let res =
            evaluate_omnibus_timeline(&base, &promos, &history, eur(), 2, "Europe/Paris", day(101))
                .unwrap()
                .unwrap();
        assert!(!res.show_discount_badge);
        assert_eq!(res.reference_price.unwrap().amount, Decimal::new(8500, 2));
    }

    #[test]
    fn m18_convert_tax_basis_rounds_once_midpoint_away_from_zero() {
        let d = |v: &str| Decimal::from_str_exact(v).unwrap();
        // TTC -> HT and HT -> TTC at 20%.
        assert_eq!(convert_tax_basis(d("89.90"), false, d("20"), 2), d("74.92"));
        assert_eq!(convert_tax_basis(d("50.00"), true, d("20"), 2), d("60.00"));
        assert_eq!(convert_tax_basis(d("70.00"), false, d("20"), 2), d("58.33"));
        // 10.0125 HT x 1.20 = 12.015 -> 12.02 (midpoint away from zero, never truncated).
        assert_eq!(
            convert_tax_basis(d("10.0125"), true, d("20"), 2),
            d("12.02")
        );
        // Reduced 5.5% rate and the Art. 293 B franchise (0%) keep the amount.
        assert_eq!(
            convert_tax_basis(d("15.00"), false, d("5.5"), 2),
            d("14.22")
        );
        assert_eq!(
            convert_tax_basis(d("15.00"), true, Decimal::ZERO, 2),
            d("15.00")
        );
        // Zero-decimal currency.
        assert_eq!(convert_tax_basis(d("1000"), false, d("10"), 0), d("909"));
    }

    #[test]
    fn omnibus_vector_9e_floor_rounds_discount_percentage() {
        assert_eq!(
            compute_floor_discount_percent(Decimal::new(10000, 2), Decimal::new(7050, 2)),
            Some(29)
        );
        // Sub-1% discount: display strikethrough only, never -0% or -1%.
        assert_eq!(
            compute_floor_discount_percent(Decimal::new(10000, 2), Decimal::new(9950, 2)),
            None
        );
    }

    #[test]
    fn unit_price_normalizes_grams_and_milliliters() {
        let soap = Money::new(Decimal::new(1450, 2), eur());
        let up = compute_unit_price(soap, 2, Some("ml"), Some(Decimal::from(500))).unwrap();
        assert_eq!(up.reference_unit, "l");
        assert_eq!(up.unit_price.amount, Decimal::new(2900, 2));
        assert_eq!(up.unit_price_display, "29,00\u{202F}€ / l");

        let up_en =
            compute_unit_price_for_locale(soap, 2, Some("ml"), Some(Decimal::from(500)), "en-GB")
                .unwrap();
        assert_eq!(up_en.unit_price_display, "€29.00 / l");
    }

    #[test]
    fn published_product_periods_cannot_start_in_the_past() {
        let now = day(40);
        // Draft: any date accepted (nothing was ever displayed).
        assert_eq!(
            guard_new_period_start("draft", day(0), None, now).unwrap(),
            day(0)
        );
        // Published: backdating beyond the clock-skew tolerance is rejected.
        for status in ["active", "archived"] {
            let err =
                guard_new_period_start(status, now - Duration::days(10), None, now).unwrap_err();
            assert!(
                matches!(err, GelyanError::Validation { ref code, .. } if code == "period_starts_in_past"),
                "{status}: {err:?}"
            );
        }
        // Within tolerance: clamped to now.
        assert_eq!(
            guard_new_period_start("active", now - Duration::minutes(2), None, now).unwrap(),
            now
        );
        // Future start kept as is.
        assert_eq!(
            guard_new_period_start("active", now + Duration::days(1), None, now).unwrap(),
            now + Duration::days(1)
        );
        // Clamping must not produce an empty/inverted period.
        let err = guard_new_period_start(
            "active",
            now - Duration::minutes(2),
            Some(now - Duration::minutes(1)),
            now,
        )
        .unwrap_err();
        assert!(matches!(err, GelyanError::Validation { .. }));
    }
}
