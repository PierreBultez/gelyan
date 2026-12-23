//! One tax resolution for the cart, the class of an offer and the price history (fifth review of
//! PR #76, P14I-076 and P14I-078 to P14I-083).
//!
//! The regional rates below only tell the branches of the calculation apart: they are not legal
//! rates.

use gelyan_core::promotions::{
    RuleActionType, UpsertSalesRuleInput, preview_sales_rule_publication,
};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{Shop, dec, merchandise};

/// A test rate for retail customers.
struct Rate {
    country: &'static str,
    postcode: &'static str,
    rate: &'static str,
    priority: i32,
    class: &'static str,
    /// Day of the shop it starts on, `None` for long ago.
    from_day: Option<i64>,
}

const FRENCH_ZONE: Rate = Rate {
    country: "FR",
    postcode: "",
    rate: "20",
    priority: 2,
    class: "product_standard",
    from_day: None,
};

async fn add_rate(shop: &Shop, name: &str, rate: &Rate) {
    let from = rate
        .from_day
        .map_or_else(|| "2020-01-01T00:00:00Z".to_owned(), |day| shop.day(day));
    shop.sql(&format!(
        "INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id, country_code,
             region_code, postcode_pattern, rate, name, priority, valid_period)
         SELECT ptc.id, ctc.id, '{}', '', '{}', {}, '{name}', {},
                tstzrange('{from}'::timestamptz, NULL, '[)')
         FROM tax_classes ptc, tax_classes ctc
         WHERE ptc.code = '{}' AND ctc.code = 'customer_retail'",
        rate.country, rate.postcode, rate.rate, rate.priority, rate.class,
    ))
    .await;
}

async fn remove_rate(shop: &Shop, name: &str) {
    shop.sql(&format!("DELETE FROM tax_rules WHERE name = '{name}'"))
        .await;
}

/// Free delivery, OSS option, and the price before tax or including tax kept abroad.
async fn shop_with_policy(owner: PgPool, policy: &str) -> Shop {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let channel = shop.channel;
    shop.sql(&format!(
        "INSERT INTO config_values (scope_type, scope_id, module_id, path, value_json)
         VALUES ('channel', '{channel}', 'core', 'tax.oss_opted_in', 'true'),
                ('channel', '{channel}', 'core', 'tax.eu_cross_border_pricing_policy',
                 '\"{policy}\"')"
    ))
    .await;
    shop
}

fn code(shop: &Shop, name: &str, percent: &str, countries: &[&str]) -> UpsertSalesRuleInput {
    let mut input = shop.draft(name, 10, Some(name), RuleActionType::Percent, percent);
    input.conditions.destination_countries = countries.iter().map(|c| (*c).to_owned()).collect();
    input
}

/// Total of an accepted order.
async fn order_total(
    shop: &Shop,
    lines: &[(Uuid, i64)],
    code: Option<&str>,
    country: &str,
    postcode: &str,
) -> Decimal {
    let basket = shop.basket_to(lines, code, country, postcode).await;
    let basket = shop.ship(&basket).await;
    let placed = shop.place(&shop.checkout(&basket)).await.expect("order");
    placed.grand_total.amount
}

/// P14I-076: PULL at 100 €, taxed at 8 % in `pattern` from day 12 to 17. Returns what one unit
/// costs with a -20 % code on day 32 at `postcode`, after a first order there on day 12 at
/// `first`. `late` leaves the whole history to a single pass on day 32.
async fn after_a_zone_rate(
    owner: PgPool,
    pattern: &'static str,
    postcode: &str,
    first: &str,
    late: bool,
) -> (Vec<Decimal>, Decimal) {
    let shop = shop_with_policy(owner, "fixed_net").await;
    let pull = shop.product("PULL", "100").await;
    if !late {
        shop.project().await;
    }
    shop.at_day(12).await;
    let zone = Rate {
        postcode: pattern,
        rate: "8",
        ..FRENCH_ZONE
    };
    add_rate(&shop, "Zone", &zone).await;
    if !late {
        shop.project().await;
    }
    assert_eq!(
        order_total(&shop, &[(pull, 1)], None, "FR", postcode).await,
        dec(first)
    );
    shop.at_day(17).await;
    remove_rate(&shop, "Zone").await;
    if !late {
        shop.project().await;
    }
    shop.at_day(32).await;
    shop.project().await;
    let rule = shop.create(&code(&shop, "HIVER20", "20", &["FR"])).await.id;
    shop.project().await;
    let total = order_total(&shop, &[(pull, 1)], Some("HIVER20"), "FR", postcode).await;
    (shop.references(rule, pull).await, total)
}

/// P14I-076: 90 € was paid in Paris: the next -20 % starts from 90 €. 72 €, never 80 €.
#[sqlx::test(migrations = "./migrations")]
async fn a17_a_price_of_a_postal_zone_stays_in_the_history(owner: PgPool) {
    assert_eq!(
        after_a_zone_rate(owner, "75*", "75011", "90", false).await,
        (vec![dec("90")], dec("72"))
    );
}

/// P14I-076: the same history replayed in one late pass.
#[sqlx::test(migrations = "./migrations")]
async fn a17_a_price_of_a_postal_zone_survives_a_late_replay(owner: PgPool) {
    assert_eq!(
        after_a_zone_rate(owner, "20*", "20000", "90", true).await,
        (vec![dec("90")], dec("72"))
    );
}

/// P14I-076: Lyon always paid 100 €, but shares the comparison market of the zone: the lowest price
/// of the zones that share one history counts for all of them.
#[sqlx::test(migrations = "./migrations")]
async fn a17_zones_that_share_a_history_share_its_minimum(owner: PgPool) {
    assert_eq!(
        after_a_zone_rate(owner, "75*", "69001", "100", false).await,
        (vec![dec("90")], dec("72"))
    );
}

/// P14I-076, control: a zone outside the VAT territory never got the rate, nobody paid 90 €.
#[sqlx::test(migrations = "./migrations")]
async fn a17_a_rate_nobody_can_get_is_no_price(owner: PgPool) {
    assert_eq!(
        after_a_zone_rate(owner, "97*", "75011", "100", false).await,
        (vec![dec("100")], dec("80"))
    );
}

/// P14I-078, P14I-079: PULL at 100 €, a low of 50 € on days 20 to 22, and `rates` in force until
/// day 34. Returns the class of a -20 % code from 104 € created on day 32 and the total of two
/// units on day 35.
async fn threshold_beside(owner: PgPool, rates: &[Rate]) -> (String, Decimal) {
    let shop = shop_with_policy(owner, "fixed_net").await;
    let pull = shop.product("PULL", "100").await;
    for (index, rate) in rates.iter().enumerate() {
        add_rate(&shop, &format!("Zone {index}"), rate).await;
    }
    shop.at_day(20).await;
    shop.price(pull, "50").await;
    shop.at_day(22).await;
    shop.price(pull, "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut draft = code(&shop, "SEUIL20", "20", &["FR"]);
    draft.conditions.min_subtotal = Some(dec("104"));
    let preview = preview_sales_rule_publication(&shop.app, None, &draft, &shop.carriers)
        .await
        .expect("preview");
    draft.publication_token = Some(preview.confirmation_token.clone());
    let saved = shop.create(&draft).await;
    assert_eq!(preview.classification, saved.classification);
    shop.at_day(34).await;
    for index in 0..rates.len() {
        remove_rate(&shop, &format!("Zone {index}")).await;
    }
    shop.at_day(35).await;
    shop.project().await;
    let total = order_total(&shop, &[(pull, 2)], Some("SEUIL20"), "FR", "75011").await;
    (saved.classification.as_str().to_owned(), total)
}

fn zone(postcode: &'static str, rate: &'static str, priority: i32) -> Rate {
    Rate {
        postcode,
        rate,
        priority,
        ..FRENCH_ZONE
    }
}

/// P14I-078: 26 % in 750* always loses to 20 % in 75*, whose priority is higher: no unit ever costs
/// 105 €. 160 €, never 80 €.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_rate_masked_by_a_wider_zone_never_counts(owner: PgPool) {
    assert_eq!(
        threshold_beside(owner, &[zone("750*", "26", 2), zone("75*", "20", 4)]).await,
        ("conditional".to_owned(), dec("160"))
    );
}

/// P14I-078, control: with the priorities reversed one unit costs 105 € in 750*.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_rate_that_wins_in_its_zone_counts(owner: PgPool) {
    let (class, _) = threshold_beside(owner, &[zone("750*", "26", 4), zone("75*", "20", 2)]).await;
    assert_eq!(class, "announced");
}

/// P14I-078: ten narrower zones cover every postcode of the wider one.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_rate_masked_by_several_zones_never_counts(owner: PgPool) {
    let mut rates = vec![zone("75*", "26", 2)];
    for postcode in [
        "750*", "751*", "752*", "753*", "754*", "755*", "756*", "757*", "758*", "759*",
    ] {
        rates.push(zone(postcode, "20", 2));
    }
    assert_eq!(
        threshold_beside(owner, &rates).await,
        ("conditional".to_owned(), dec("160"))
    );
}

/// P14I-079: every postcode in 97* is exported without tax: its rate never applies.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_rate_outside_the_vat_territory_never_counts(owner: PgPool) {
    assert_eq!(
        threshold_beside(owner, &[zone("97*", "26", 2)]).await,
        ("conditional".to_owned(), dec("160"))
    );
}

/// P14I-079: 98* is exported except 980*, taxed like France: there one unit costs 105 €.
#[sqlx::test(migrations = "./migrations")]
async fn a21_the_taxed_part_of_a_mixed_zone_counts(owner: PgPool) {
    let (class, _) = threshold_beside(owner, &[zone("98*", "26", 2)]).await;
    assert_eq!(class, "announced");
}

/// P14I-080: `belgian_from` is the day the Belgian rate exists from. A -50 % code limited to
/// Belgium runs on days 32 to 34 when `first`, a -10 % code from day 40. Returns the price of a
/// Belgian unit with the second code, in a cart on day 40 and in an accepted order on day 68.
async fn belgian_codes(
    owner: PgPool,
    belgian_from: Option<i64>,
    first: bool,
) -> (Decimal, Decimal) {
    let shop = shop_with_policy(owner, "fixed_gross").await;
    let pull = shop.product("PULL", "100").await;
    let belgian = Rate {
        country: "BE",
        rate: "21",
        ..FRENCH_ZONE
    };
    if belgian_from.is_none() {
        add_rate(&shop, "TVA belge", &belgian).await;
    }
    shop.at_day(32).await;
    shop.project().await;
    if first {
        let half = shop.create(&code(&shop, "MOITIE", "50", &["BE"])).await.id;
        shop.project().await;
        if belgian_from.is_none() {
            let total = order_total(&shop, &[(pull, 1)], Some("MOITIE"), "BE", "1000").await;
            assert_eq!(total, dec("50"));
        } else {
            let lines = shop.basket(&[(pull, 1)], None).await;
            let refused = gelyan_core::update_cart_destination_with_services(
                &shop.app,
                Some(&lines.token),
                None,
                "BE",
                Some("1000"),
                &shop.carriers,
                &[],
            )
            .await;
            assert!(refused.is_err(), "no Belgian cart without a Belgian rate");
        }
        shop.at_day(34).await;
        shop.deactivate(half).await;
        shop.project().await;
    }
    if let Some(day) = belgian_from {
        shop.at_day(day).await;
        add_rate(&shop, "TVA belge", &belgian).await;
        shop.project().await;
    }
    shop.at_day(40).await;
    shop.project().await;
    shop.create(&code(&shop, "DIX10", "10", &["BE"])).await;
    shop.project().await;
    let basket = shop
        .basket_to(&[(pull, 1)], Some("DIX10"), "BE", "1000")
        .await;
    let early = merchandise(&basket.cart);
    shop.at_day(68).await;
    shop.project().await;
    let total = order_total(&shop, &[(pull, 1)], Some("DIX10"), "BE", "1000").await;
    (early, total)
}

/// P14I-080: nobody could order the -50 % in Belgium, nor anything else before day 36. The next code
/// waits for 30 days of prices somebody could pay, then gives 90 €, never 45 €.
#[sqlx::test(migrations = "./migrations")]
async fn a17_a_code_no_cart_could_use_is_no_prior_price(owner: PgPool) {
    assert_eq!(
        belgian_codes(owner, Some(36), true).await,
        (dec("100"), dec("90"))
    );
}

/// P14I-080, control: the same without the first code.
#[sqlx::test(migrations = "./migrations")]
async fn a17_a_new_rate_opens_the_country_with_its_history(owner: PgPool) {
    assert_eq!(
        belgian_codes(owner, Some(36), false).await,
        (dec("100"), dec("90"))
    );
}

/// P14I-080, control: with the rate from the start, 50 € was a price: 45 €.
#[sqlx::test(migrations = "./migrations")]
async fn a17_a_code_a_cart_could_use_is_a_prior_price(owner: PgPool) {
    assert_eq!(
        belgian_codes(owner, None, true).await,
        (dec("45"), dec("45"))
    );
}

/// P14I-081, P14I-083: a -20 % code in France on day 32 beside `rate`. Returns the products the
/// preview verifies, the reference and what one unit costs in Paris.
async fn launch_beside(
    owner: PgPool,
    rate: &Rate,
    late: bool,
) -> (Option<i64>, Vec<Decimal>, Decimal) {
    let shop = shop_with_policy(owner, "fixed_net").await;
    let pull = shop.product("PULL", "100").await;
    if !late {
        shop.project().await;
    }
    add_rate(&shop, "Zone", rate).await;
    shop.at_day(32).await;
    shop.project().await;
    let mut draft = code(&shop, "HIVER20", "20", &["FR"]);
    draft.valid_to = Some(shop.day(40));
    let preview = preview_sales_rule_publication(&shop.app, None, &draft, &shop.carriers)
        .await
        .expect("preview");
    draft.publication_token = Some(preview.confirmation_token.clone());
    let rule = shop.create(&draft).await.id;
    shop.project().await;
    let basket = shop
        .basket_to(&[(pull, 1)], Some("HIVER20"), "FR", "75011")
        .await;
    assert_eq!(preview.scope.affected_count, 1);
    (
        preview.scope.verified_count,
        shop.references(rule, pull).await,
        merchandise(&basket.cart),
    )
}

/// P14I-081: a rate that starts after the campaign changes nothing today.
#[sqlx::test(migrations = "./migrations")]
async fn a23_a_rate_after_the_campaign_blocks_nothing(owner: PgPool) {
    let later = Rate {
        from_day: Some(90),
        ..zone("20*", "8", 2)
    };
    assert_eq!(
        launch_beside(owner, &later, false).await,
        (Some(1), vec![dec("100")], dec("80"))
    );
}

/// P14I-081: neither does a rate of another product class, in a late replay either.
#[sqlx::test(migrations = "./migrations")]
async fn a23_a_rate_of_another_class_blocks_nothing(owner: PgPool) {
    let other = Rate {
        class: "product_reduced_10",
        ..zone("20*", "8", 2)
    };
    assert_eq!(
        launch_beside(owner, &other, true).await,
        (Some(1), vec![dec("100")], dec("80"))
    );
}

/// P14I-081, P14I-083: a rate in force makes the price depend on the postcode: no single reference
/// can be announced, and the preview says so before the write.
#[sqlx::test(migrations = "./migrations")]
async fn a23_a_rate_in_force_blocks_and_the_preview_says_so(owner: PgPool) {
    assert_eq!(
        launch_beside(owner, &zone("20*", "8", 2), false).await,
        (Some(0), vec![], dec("100"))
    );
}

/// P14I-083: a rate added between the preview and the write asks for a new confirmation.
#[sqlx::test(migrations = "./migrations")]
async fn a28_a_rate_added_after_the_preview_needs_a_new_confirmation(owner: PgPool) {
    let shop = shop_with_policy(owner, "fixed_net").await;
    shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut draft = code(&shop, "HIVER20", "20", &["FR"]);
    let preview = preview_sales_rule_publication(&shop.app, None, &draft, &shop.carriers)
        .await
        .expect("preview");
    assert_eq!(preview.scope.verified_count, Some(1));
    draft.publication_token = Some(preview.confirmation_token);
    add_rate(&shop, "Zone", &zone("20*", "8", 2)).await;
    shop.project().await;
    let refused = gelyan_core::promotions::create_sales_rule(&shop.app, &draft, &shop.carriers)
        .await
        .expect_err("the references are no longer verified");
    assert!(
        matches!(&refused, gelyan_types::GelyanError::Conflict { code, .. }
            if code == "sales_rule_publication_changed"),
        "{refused:?}"
    );
}

/// P14I-081: the campaign that waits for a single price starts when the rate ends, on its own.
#[sqlx::test(migrations = "./migrations")]
async fn a23_the_offer_starts_when_the_rate_ends(owner: PgPool) {
    let shop = shop_with_policy(owner, "fixed_net").await;
    let pull = shop.product("PULL", "100").await;
    add_rate(&shop, "Zone", &zone("20*", "26", 2)).await;
    let end = shop.day(33);
    shop.sql(&format!(
        "UPDATE tax_rules SET valid_period = tstzrange(lower(valid_period), '{end}')
         WHERE name = 'Zone'"
    ))
    .await;
    shop.at_day(32).await;
    shop.project().await;
    let mut draft = code(&shop, "HIVER20", "20", &["FR"]);
    // The rate is only for retail customers: the others pay one price and start at once.
    draft.customer_group_ids = sqlx::query_scalar(
        "SELECT g.id FROM customer_groups g JOIN tax_classes t ON t.id = g.tax_class_id
         WHERE t.code = 'customer_retail'",
    )
    .fetch_all(&shop.owner)
    .await
    .expect("groups");
    let rule = shop.create(&draft).await.id;
    shop.project().await;
    assert!(shop.references(rule, pull).await.is_empty());
    shop.at_day(34).await;
    shop.project().await;
    assert_eq!(shop.references(rule, pull).await, vec![dec("100")]);
}

/// Addresses the comparison below orders to. With the patterns it uses, each zone has one.
const ADDRESSES: [(&str, &str, &str); 13] = [
    ("FR", "FR", "75011"),
    ("FR", "FR", "75100"),
    ("FR", "FR", "20000"),
    ("FR", "FR", "69001"),
    ("FR", "FR", "98000"),
    ("FR!", "FR", "97100"),
    ("FR!", "FR", "98800"),
    ("MC", "MC", "98000"),
    ("BE", "BE", "1000"),
    ("BE", "BE", "4000"),
    ("ES", "ES", "28001"),
    ("ES!", "ES", "35001"),
    ("CH", "CH", "1200"),
];

/// P14I-076 to P14I-081: on random rates and settings, the cart, the price history and the class of
/// a threshold agree at every address. The history records the lowest price a cart charges there,
/// and none where every cart is refused; it knows when the address decides; and one unit reaches
/// the highest price, never a cent more.
#[sqlx::test(migrations = "./migrations")]
async fn a21_the_cart_the_history_and_the_class_agree(owner: PgPool) {
    use std::collections::{BTreeMap, BTreeSet};
    let shop = shop_with_policy(owner, "fixed_net").await;
    let pull = shop.product("PULL", "100").await;
    shop.project().await;
    let cart = shop.basket(&[(pull, 1)], None).await;
    let mut state = 20_260_501_u64;
    let mut roll = |sides: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) % sides
    };
    let zones: [(&str, &str); 10] = [
        ("FR", "75*"),
        ("FR", "750*"),
        ("FR", "20*"),
        ("FR", "97*"),
        ("FR", "98*"),
        ("FR", "980*"),
        ("BE", ""),
        ("BE", "1*"),
        ("ES", ""),
        ("ES", "35*"),
    ];
    let mut compared = 0;
    for round in 0..40 {
        let policy = if roll(4) == 0 {
            "fixed_gross"
        } else {
            "fixed_net"
        };
        let oss = roll(3) > 0;
        let mut rates = String::new();
        for (country, pattern) in zones {
            if roll(2) == 0 {
                let class = if roll(5) == 0 {
                    "product_reduced_10"
                } else {
                    "product_standard"
                };
                rates.push_str(&format!(
                    "INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id,
                         country_code, region_code, postcode_pattern, rate, name, priority,
                         valid_period)
                     SELECT p.id, c.id, '{country}', '', '{pattern}', {}, 'Tirage', {},
                            tstzrange('2020-01-01T00:00:00Z'::timestamptz, NULL, '[)')
                     FROM tax_classes p, tax_classes c
                     WHERE p.code = '{class}' AND c.code = 'customer_retail';",
                    [8, 20, 21, 26][usize::try_from(roll(4)).expect("rate")],
                    roll(3),
                ));
            }
        }
        shop.sql(&format!(
            "BEGIN;
             SELECT cart_offer_take_guard(NULL);
             DELETE FROM tax_rules WHERE name = 'Tirage';
             UPDATE config_values SET value_json = '{oss}' WHERE path = 'tax.oss_opted_in';
             UPDATE config_values SET value_json = '\"{policy}\"'
             WHERE path = 'tax.eu_cross_border_pricing_policy';
             {rates}
             COMMIT;"
        ))
        .await;
        shop.project().await;

        let mut paid: BTreeMap<&str, BTreeSet<Decimal>> = BTreeMap::new();
        for (token, country, postcode) in ADDRESSES {
            let quoted = gelyan_core::update_cart_destination_with_services(
                &shop.app,
                Some(&cart.token),
                None,
                country,
                Some(postcode),
                &shop.carriers,
                &[],
            )
            .await;
            let prices = paid.entry(token).or_default();
            if let Ok(quoted) = quoted {
                prices.insert(merchandise(&quoted.cart));
            }
        }
        for (token, prices) in &paid {
            let what = format!("round {round}, {token}, {policy}, OSS {oss}, {prices:?}: {rates}");
            let (recorded, several): (Option<Decimal>, bool) = sqlx::query_as(
                "SELECT i.unit_amount, (p.state ->> 'several_prices')::boolean
                 FROM cart_offer_market_members m
                 JOIN cart_offer_progress p USING (market_id, customer_group_id)
                 LEFT JOIN cart_offer_intervals i ON i.market_id = m.market_id
                      AND i.customer_group_id = m.customer_group_id
                      AND i.product_id = p.product_id AND upper_inf(i.validity)
                 WHERE m.destination = $1 AND m.customer_group_id = $2 AND p.product_id = $3
                   AND upper_inf(m.valid_during)",
            )
            .bind(token)
            .bind(shop.guest)
            .bind(pull)
            .fetch_one(&shop.owner)
            .await
            .expect("history");
            // Without the OSS option the cart below the yearly threshold charges the origin rate;
            // the history also keeps the destination rate, charged above it.
            let abroad = matches!(*token, "BE" | "ES") && !oss;
            if !abroad {
                assert_eq!(recorded, prices.first().copied(), "{what}");
                assert_eq!(several, prices.len() > 1, "{what}");
            } else if let Some(lowest) = prices.first() {
                assert!(recorded.is_some_and(|price| price <= *lowest), "{what}");
            }
            // A country is one scope for a rule, with the zones a postcode tells apart.
            let country = token.trim_end_matches('!');
            let highest = paid
                .iter()
                .filter(|(other, _)| other.trim_end_matches('!') == country)
                .filter_map(|(_, prices)| prices.last())
                .max();
            for (cents, expected) in [(0, "announced"), (1, "conditional")] {
                let Some(highest) = highest else { continue };
                if abroad && expected == "conditional" || country == "ES" && !oss {
                    continue;
                }
                let mut draft = code(&shop, "SEUIL20", "20", &[country]);
                draft.conditions.min_subtotal = Some(*highest + Decimal::new(cents, 2));
                draft.is_active = false;
                let preview =
                    preview_sales_rule_publication(&shop.app, None, &draft, &shop.carriers)
                        .await
                        .expect("preview");
                assert_eq!(
                    preview.classification.as_str(),
                    expected,
                    "{highest}: {what}"
                );
                compared += 1;
            }
        }
    }
    assert!(compared > 300, "{compared}");
}

/// P14I-076: two stores of one channel with their own tax settings. Only the price of the store
/// that delivers counts.
#[sqlx::test(migrations = "./migrations")]
async fn a17_only_the_stores_that_deliver_have_a_price(owner: PgPool) {
    use crate::support::StoreCarrier;
    use std::sync::{Arc, RwLock};
    let stores = Arc::new(RwLock::new(Vec::new()));
    let shop =
        Shop::open_with_carriers(owner, vec![Arc::new(StoreCarrier(Arc::clone(&stores)))]).await;
    let first: Uuid = sqlx::query_scalar("SELECT id FROM stores WHERE channel_id = $1")
        .bind(shop.channel)
        .fetch_one(&shop.owner)
        .await
        .expect("store");
    let second = Uuid::now_v7();
    stores.write().expect("stores").push(first);
    let channel = shop.channel;
    shop.sql(&format!(
        "BEGIN;
         SELECT cart_offer_take_guard(NULL);
         INSERT INTO stores (id, channel_id, code, name, locale, base_url, is_active, is_default)
         SELECT '{second}', channel_id, 'second', 'Seconde boutique', locale, base_url, TRUE, FALSE
         FROM stores WHERE id = '{first}';
         INSERT INTO config_values (scope_type, scope_id, module_id, path, value_json)
         VALUES ('channel', '{channel}', 'core', 'tax.oss_opted_in', 'true'),
                ('store', '{second}', 'core', 'tax.eu_cross_border_pricing_policy',
                 '\"fixed_net\"');
         COMMIT;"
    ))
    .await;
    add_rate(
        &shop,
        "TVA belge",
        &Rate {
            country: "BE",
            rate: "8",
            ..FRENCH_ZONE
        },
    )
    .await;
    let pull = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let lowest = async || -> Decimal {
        sqlx::query_scalar(
            "SELECT i.unit_amount FROM cart_offer_intervals i
             JOIN cart_offer_market_members m USING (market_id, customer_group_id)
             WHERE i.product_id = $1 AND i.path_kind = 'catalogue' AND m.destination = 'BE'
               AND m.customer_group_id = $2
               AND upper_inf(i.validity) AND upper_inf(m.valid_during)",
        )
        .bind(pull)
        .bind(shop.guest)
        .fetch_one(&shop.owner)
        .await
        .expect("price")
    };
    assert_eq!(
        lowest().await,
        dec("100"),
        "the second store delivers nothing"
    );
    let rule = shop.create(&code(&shop, "DIX10", "10", &["BE"])).await.id;
    shop.project().await;
    assert_eq!(shop.references_in(rule, pull, "BE").await, vec![dec("100")]);

    // Once it does, its price before tax plus 8 % counts, and nobody can be told one prior price.
    stores.write().expect("stores").push(second);
    shop.at_day(33).await;
    shop.price(pull, "120").await;
    shop.project().await;
    assert_eq!(lowest().await, dec("108"));
    let mut other = code(&shop, "AUTRE", "10", &["BE"]);
    other.priority = 11;
    let rule = shop.create(&other).await.id;
    shop.project().await;
    assert!(shop.references_in(rule, pull, "BE").await.is_empty());
}

/// P14I-076: a -20 % campaign from 100 € runs since day 32 when a rate for 20* arrives. A higher
/// one leaves 80 € everywhere, reduced from the frozen reference. With a lower one the price there
/// falls to 72 €; the end of that rate raises it again, which closes the campaign.
#[sqlx::test(migrations = "./migrations")]
async fn a22_a_zone_rate_that_raises_a_price_closes_the_campaign(owner: PgPool) {
    let shop = shop_with_policy(owner, "fixed_net").await;
    let pull = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let rule = shop.create(&code(&shop, "HIVER20", "20", &["FR"])).await.id;
    shop.project().await;
    let state = async || -> (bool, Option<String>) {
        sqlx::query_as(
            "SELECT jsonb_typeof(p.state -> 'rules' -> $1 -> 'launch') = 'object',
                    p.state -> 'rules' -> $1 ->> 'reason'
             FROM cart_offer_progress p
             JOIN cart_offer_market_members m USING (market_id, customer_group_id)
             WHERE p.product_id = $2 AND m.destination = 'FR' AND m.customer_group_id = $3
               AND upper_inf(m.valid_during)",
        )
        .bind(rule.to_string())
        .bind(pull)
        .bind(shop.guest)
        .fetch_one(&shop.owner)
        .await
        .expect("state")
    };
    shop.at_day(33).await;
    for rate in ["26", "8"] {
        add_rate(&shop, "Zone", &zone("20*", rate, 2)).await;
        shop.project().await;
        assert_eq!(state().await, (true, None), "{rate} %");
        if rate == "26" {
            remove_rate(&shop, "Zone").await;
            shop.project().await;
            assert_eq!(state().await, (true, None));
        }
    }
    shop.at_day(34).await;
    remove_rate(&shop, "Zone").await;
    shop.project().await;
    assert_eq!(state().await, (false, Some("gap".to_owned())));
}
