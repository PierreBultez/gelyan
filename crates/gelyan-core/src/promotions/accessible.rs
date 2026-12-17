//! Journal of the prices the cart rules actually made accessible (`sales_rule_accessible_prices`,
//! `docs/specs/cart-price-rules-and-coupons.md §4`, reviews P14E-047 to P14E-049).
//!
//! For each published product and customer group, the journal records the lowest price of one
//! unit that the **cart engine itself** gives with no code and with each public code of the
//! channel. Priorities, stops, usage limits and rounding are therefore those of the sale. A row is
//! appended only when the value changes. The 30-day reference of an announced reduction reads this
//! journal for earlier cart campaigns, so it never has to rebuild them.
//!
//! The worker refreshes a channel on its maintenance tick: every product when a rule changed or a
//! rule's validity started or ended since the last refresh, and only the touched products when a
//! catalogue price, promotion or publication changed. A change is therefore journaled within one
//! tick (60 s by default).

use std::collections::{BTreeMap, BTreeSet};

use gelyan_types::GelyanError;
use rust_decimal::Decimal;
use sqlx::{PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use super::service::simulate_cart_rules_pass;
use super::types::{SimulationInput, SimulationLineInput};

/// One journal row as read back: `[start, end)` with the price in the channel basis then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AccessiblePrice {
    pub start: OffsetDateTime,
    pub end: Option<OffsetDateTime>,
    pub price: Option<Decimal>,
    pub tax_included: bool,
}

/// Lowest price of the rows overlapping `[from, until)`, in the `tax_included` basis.
pub(crate) fn lowest_accessible(
    rows: &[AccessiblePrice],
    from: OffsetDateTime,
    until: OffsetDateTime,
    tax_included: bool,
    origin_tax_rate: Decimal,
    minor_units: u32,
) -> Option<Decimal> {
    rows.iter()
        .filter(|row| row.start < until && row.end.is_none_or(|end| end > from))
        .filter_map(|row| {
            row.price.map(|price| {
                if row.tax_included == tax_included {
                    price
                } else {
                    crate::pricing::convert_tax_basis(
                        price,
                        tax_included,
                        origin_tax_rate,
                        minor_units,
                    )
                }
            })
        })
        .min()
}

/// Journal rows of `products` for one channel and group that overlap `[from, until)`.
pub(crate) async fn load_accessible_prices_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
    customer_group_id: Uuid,
    products: &[Uuid],
    from: OffsetDateTime,
    until: OffsetDateTime,
) -> Result<BTreeMap<Uuid, Vec<AccessiblePrice>>, GelyanError> {
    type Row = (
        Uuid,
        OffsetDateTime,
        Option<OffsetDateTime>,
        Option<Decimal>,
        bool,
    );
    let rows: Vec<Row> = sqlx::query_as(
        r#"
        SELECT product_id, recorded_at, next_at, price, tax_included
        FROM (
            SELECT j.product_id, j.recorded_at, j.price, j.tax_included,
                   lead(j.recorded_at) OVER (
                       PARTITION BY j.product_id ORDER BY j.recorded_at, j.id
                   ) AS next_at
            FROM sales_rule_accessible_prices j
            WHERE j.channel_id = $1 AND j.customer_group_id = $2
              AND j.product_id = ANY($3) AND j.recorded_at < $5
        ) journal
        WHERE next_at IS NULL OR next_at > $4
        "#,
    )
    .bind(channel_id)
    .bind(customer_group_id)
    .bind(products)
    .bind(from)
    .bind(until)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;
    let mut out: BTreeMap<Uuid, Vec<AccessiblePrice>> = BTreeMap::new();
    for (product_id, start, end, price, tax_included) in rows {
        out.entry(product_id).or_default().push(AccessiblePrice {
            start,
            end,
            price,
            tax_included,
        });
    }
    Ok(out)
}

/// Price the cart engine gives for one unit of `product_id` to `customer_group_id` at `at`: the
/// lowest line total over "no code" and every public code, when a rule lowered it.
async fn engine_accessible_price(
    pool: &PgPool,
    channel_id: Uuid,
    product_id: Uuid,
    customer_group_id: Uuid,
    public_codes: &[String],
    at: OffsetDateTime,
) -> Result<Option<Decimal>, GelyanError> {
    let mut lowest: Option<Decimal> = None;
    let attempts = std::iter::once(None).chain(public_codes.iter().map(Some));
    for code in attempts {
        let input = SimulationInput {
            channel_id,
            customer_group_id: Some(customer_group_id),
            destination_country: None,
            shipping_carrier_code: None,
            shipping_method_code: None,
            shipping_amount: None,
            coupon_code: code.cloned(),
            items: vec![SimulationLineInput {
                product_id,
                qty: Decimal::ONE,
            }],
            draft_rule_id: None,
            draft_rule: None,
        };
        let result = match simulate_cart_rules_pass(pool, &input, &[], false, Some(at)).await {
            Ok((result, _)) => result,
            // Not sellable at `at` (no price, inactive product…): nothing is accessible.
            Err(GelyanError::Conflict { .. } | GelyanError::Validation { .. }) => return Ok(None),
            Err(other) => return Err(other),
        };
        let Some(line) = result.lines.first() else {
            continue;
        };
        if line.row_discount_amount.amount <= Decimal::ZERO {
            continue;
        }
        let total = if result.channel_tax_included {
            line.row_total_incl_tax.amount
        } else {
            line.row_total_excl_tax.amount
        };
        lowest = Some(lowest.map_or(total, |current| current.min(total)));
    }
    Ok(lowest)
}

/// Record, at `at`, the accessible price of `products` (or of every product published on the
/// channel, and every product whose last row still holds a price) for every customer group.
/// Appends a row only where the value changed. Returns the number of rows appended.
pub async fn record_accessible_prices(
    pool: &PgPool,
    channel_id: Uuid,
    products: Option<&[Uuid]>,
    at: OffsetDateTime,
) -> Result<usize, GelyanError> {
    let tax_included: bool =
        sqlx::query_scalar("SELECT default_tax_included FROM channels WHERE id = $1")
            .bind(channel_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| GelyanError::NotFound {
                resource: format!("channel {channel_id}"),
            })?;
    let groups: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM customer_groups ORDER BY id")
        .fetch_all(pool)
        .await
        .map_err(db_err)?;

    // Products published at `at`, plus those whose journal still shows a price (to close it).
    let product_ids: BTreeSet<Uuid> = match products {
        Some(list) => list.iter().copied().collect(),
        None => sqlx::query_scalar(
            r#"
            SELECT product_id FROM product_publications
            WHERE channel_id = $1 AND offered @> $2
            UNION
            SELECT product_id FROM sales_rule_accessible_prices
            WHERE channel_id = $1
            "#,
        )
        .bind(channel_id)
        .bind(at)
        .fetch_all(pool)
        .await
        .map_err(db_err)?
        .into_iter()
        .collect(),
    };
    if product_ids.is_empty() {
        return Ok(0);
    }
    let product_list: Vec<Uuid> = product_ids.iter().copied().collect();
    let published: BTreeSet<Uuid> = sqlx::query_scalar(
        "SELECT product_id FROM product_publications WHERE channel_id = $1 AND product_id = ANY($2) AND offered @> $3",
    )
    .bind(channel_id)
    .bind(&product_list)
    .bind(at)
    .fetch_all(pool)
    .await
    .map_err(db_err)?
    .into_iter()
    .collect();

    // Any rule at all at `at`? Without one, every accessible price is simply "none".
    let any_rule: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sales_rules WHERE channel_id = $1 AND is_active AND valid_period @> $2)",
    )
    .bind(channel_id)
    .bind(at)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;

    // One usable code per public code rule and group: the single code, or an available code of
    // a generated batch (each one gives the same rule).
    let code_rows: Vec<(Uuid, String)> = sqlx::query_as(
        r#"
        SELECT g.customer_group_id, c.code
        FROM sales_rules r
        JOIN sales_rule_customer_groups g ON g.rule_id = r.id
        JOIN LATERAL (
            SELECT code FROM sales_rule_coupons c
            WHERE c.rule_id = r.id AND (c.usage_limit IS NULL OR c.times_used < c.usage_limit)
            ORDER BY c.created_at, c.id
            LIMIT 1
        ) c ON TRUE
        WHERE r.channel_id = $1 AND r.is_active AND r.valid_period @> $2
          AND r.coupon_mode <> 'automatic' AND r.announcement = 'public'
        ORDER BY g.customer_group_id, r.priority, r.id
        "#,
    )
    .bind(channel_id)
    .bind(at)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut codes_by_group: BTreeMap<Uuid, Vec<String>> = BTreeMap::new();
    for (group, code) in code_rows {
        codes_by_group.entry(group).or_default().push(code);
    }

    let mut computed: Vec<(Uuid, Uuid, Option<Decimal>)> = Vec::new();
    for &product_id in &product_ids {
        for &group in &groups {
            let price = if any_rule && published.contains(&product_id) {
                let codes = codes_by_group.get(&group).map_or(&[][..], Vec::as_slice);
                engine_accessible_price(pool, channel_id, product_id, group, codes, at).await?
            } else {
                None
            };
            computed.push((product_id, group, price));
        }
    }

    // Append only the changes, one writer per channel at a time.
    let mut tx = pool.begin().await.map_err(db_err)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('gelyan:accessible-prices:' || $1::text, 0))")
        .bind(channel_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    let last: Vec<(Uuid, Uuid, Option<Decimal>, bool)> = sqlx::query_as(
        r#"
        SELECT DISTINCT ON (product_id, customer_group_id)
               product_id, customer_group_id, price, tax_included
        FROM sales_rule_accessible_prices
        WHERE channel_id = $1 AND product_id = ANY($2) AND recorded_at <= $3
        ORDER BY product_id, customer_group_id, recorded_at DESC, id DESC
        "#,
    )
    .bind(channel_id)
    .bind(&product_list)
    .bind(at)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    let last: BTreeMap<(Uuid, Uuid), (Option<Decimal>, bool)> = last
        .into_iter()
        .map(|(p, g, price, inc)| ((p, g), (price, inc)))
        .collect();
    let mut appended = 0;
    for (product_id, group, price) in computed {
        let unchanged = match last.get(&(product_id, group)) {
            Some((previous, previous_inc)) => {
                *previous == price && (price.is_none() || *previous_inc == tax_included)
            }
            None => price.is_none(),
        };
        if unchanged {
            continue;
        }
        sqlx::query(
            r#"
            INSERT INTO sales_rule_accessible_prices
                (channel_id, product_id, customer_group_id, tax_included, price, recorded_at)
            VALUES ($1, $2, $3, $4, $5, $6)
            "#,
        )
        .bind(channel_id)
        .bind(product_id)
        .bind(group)
        .bind(tax_included)
        .bind(price)
        .bind(at)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        appended += 1;
    }
    tx.commit().await.map_err(db_err)?;
    Ok(appended)
}

/// Worker entry point: bring every channel's journal up to `now`. Returns the rows appended.
pub async fn refresh_accessible_prices(
    pool: &PgPool,
    now: OffsetDateTime,
) -> Result<usize, GelyanError> {
    let channels: Vec<(Uuid, Option<OffsetDateTime>)> = sqlx::query_as(
        r#"
        SELECT ch.id, s.refreshed_until
        FROM channels ch
        LEFT JOIN sales_rule_price_refresh_state s ON s.channel_id = ch.id
        ORDER BY ch.id
        "#,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut appended = 0;
    for (channel_id, since) in channels {
        let full = match since {
            None => true,
            Some(since) => sqlx::query_scalar(
                r#"
                SELECT EXISTS (
                    SELECT 1 FROM sales_rule_revisions
                    WHERE channel_id = $1 AND recorded_at > $2 AND recorded_at <= $3
                ) OR EXISTS (
                    SELECT 1 FROM sales_rules
                    WHERE channel_id = $1
                      AND (lower(valid_period) > $2 AND lower(valid_period) <= $3
                           OR upper(valid_period) > $2 AND upper(valid_period) <= $3)
                ) OR EXISTS (
                    SELECT 1 FROM sales_rule_coupons
                    WHERE channel_id = $1 AND created_at > $2 AND created_at <= $3
                )
                "#,
            )
            .bind(channel_id)
            .bind(since)
            .bind(now)
            .fetch_one(pool)
            .await
            .map_err(db_err)?,
        };
        if full {
            appended += record_accessible_prices(pool, channel_id, None, now).await?;
        } else if let Some(since) = since {
            let touched: Vec<Uuid> = sqlx::query_scalar(
                r#"
                SELECT product_id FROM offered_history
                WHERE channel_id = $1 AND recorded_at > $2 AND recorded_at <= $3
                UNION
                SELECT product_id FROM product_prices
                WHERE channel_id = $1
                  AND (lower(valid_period) > $2 AND lower(valid_period) <= $3
                       OR upper(valid_period) > $2 AND upper(valid_period) <= $3
                       OR updated_at > $2)
                UNION
                SELECT product_id FROM product_promotions
                WHERE channel_id = $1
                  AND (lower(valid_period) > $2 AND lower(valid_period) <= $3
                       OR upper(valid_period) > $2 AND upper(valid_period) <= $3)
                UNION
                SELECT product_id FROM product_publications
                WHERE channel_id = $1
                  AND (lower(offered) > $2 AND lower(offered) <= $3
                       OR upper(offered) > $2 AND upper(offered) <= $3)
                "#,
            )
            .bind(channel_id)
            .bind(since)
            .bind(now)
            .fetch_all(pool)
            .await
            .map_err(db_err)?;
            if !touched.is_empty() {
                appended += record_accessible_prices(pool, channel_id, Some(&touched), now).await?;
            }
        }
        sqlx::query(
            r#"
            INSERT INTO sales_rule_price_refresh_state (channel_id, refreshed_until)
            VALUES ($1, $2)
            ON CONFLICT (channel_id) DO UPDATE
            SET refreshed_until = GREATEST(sales_rule_price_refresh_state.refreshed_until, EXCLUDED.refreshed_until)
            "#,
        )
        .bind(channel_id)
        .bind(now)
        .execute(pool)
        .await
        .map_err(db_err)?;
    }
    Ok(appended)
}

fn db_err(err: sqlx::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("promotions database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn d(value: &str) -> Decimal {
        value.parse().expect("decimal")
    }

    #[test]
    fn only_rows_overlapping_the_window_count() {
        let rows = [
            AccessiblePrice {
                start: datetime!(2026-01-01 00:00 UTC),
                end: Some(datetime!(2026-02-01 00:00 UTC)),
                price: Some(d("50")),
                tax_included: true,
            },
            AccessiblePrice {
                start: datetime!(2026-02-01 00:00 UTC),
                end: Some(datetime!(2026-03-01 00:00 UTC)),
                price: Some(d("64")),
                tax_included: true,
            },
            AccessiblePrice {
                start: datetime!(2026-03-01 00:00 UTC),
                end: None,
                price: None,
                tax_included: true,
            },
        ];
        let low = |from, until| lowest_accessible(&rows, from, until, true, d("20"), 2);
        assert_eq!(
            low(
                datetime!(2026-02-10 00:00 UTC),
                datetime!(2026-03-10 00:00 UTC)
            ),
            Some(d("64"))
        );
        assert_eq!(
            low(
                datetime!(2026-01-20 00:00 UTC),
                datetime!(2026-03-10 00:00 UTC)
            ),
            Some(d("50"))
        );
        assert_eq!(
            low(
                datetime!(2026-03-02 00:00 UTC),
                datetime!(2026-04-01 00:00 UTC)
            ),
            None
        );
    }
}
