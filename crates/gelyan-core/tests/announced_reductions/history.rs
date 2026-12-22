//! Reference prices over time: A1, A3, A7 to A13.

use gelyan_core::promotions::{
    Announcement, CouponMode, PersonalReason, ProgressiveStepInput, RuleActionType, RuleConditions,
};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{Shop, dec, merchandise};

/// A1: 100 € today, 80 € in the previous 30 days.
#[sqlx::test(migrations = "./migrations")]
async fn a1_public_reduction_starts_from_the_lowest_price(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(10).await;
    shop.price(product, "80").await;
    shop.at_day(15).await;
    shop.price(product, "100").await;
    shop.at_day(32).await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    let report = shop.project().await;
    assert!(report.complete, "{report:?}");
    assert_eq!(shop.references(rule, product).await, [dec("80.00")]);

    let basket = shop.basket(&[(product, 1)], Some("NOEL20")).await;
    assert_eq!(
        merchandise(&basket.cart),
        dec("64.00"),
        "{:#?}",
        basket.cart.coupon_status
    );
    let line = &basket.cart.items[0];
    assert_eq!(line.cart_reductions.len(), 1);
    let shown = &line.cart_reductions[0];
    assert_eq!(shown.reference_unit_price.amount, dec("80"));
    assert_eq!(shown.discount_amount.amount, dec("36"));
    assert_eq!(shown.resulting_line_amount.amount, dec("64"));
}

/// The mission's example: 100 → 80 → 100, then −20 % = 64 €, then a new −10 % = 57,60 €.
#[sqlx::test(migrations = "./migrations")]
async fn a7_next_campaign_starts_from_the_previous_result(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(10).await;
    shop.price(product, "80").await;
    shop.at_day(15).await;
    shop.price(product, "100").await;
    shop.at_day(32).await;
    let first = shop.percent(10, Some("NOEL20"), "20").await;
    shop.at_day(39).await;
    shop.deactivate(first).await;
    shop.at_day(45).await;
    let second = shop.percent(10, Some("HIVER10"), "10").await;
    shop.project().await;
    assert_eq!(shop.references(first, product).await, [dec("80")]);
    assert_eq!(shop.references(second, product).await, [dec("64")]);
    let basket = shop.basket(&[(product, 1)], Some("HIVER10")).await;
    assert_eq!(merchandise(&basket.cart), dec("57.60"));
}

/// −20 % from three items, on 100 € with a prior price of 80 €: each unit costs 80 €.
#[sqlx::test(migrations = "./migrations")]
async fn a1_conditional_offer_uses_the_current_price(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "80").await;
    shop.at_day(15).await;
    shop.price(product, "100").await;
    shop.at_day(32).await;
    let mut draft = shop.draft("Trois articles", 10, None, RuleActionType::Percent, "20");
    draft.conditions = RuleConditions {
        min_qty: Some(3),
        ..RuleConditions::default()
    };
    shop.create(&draft).await;
    shop.project().await;
    let three = shop.basket(&[(product, 3)], None).await;
    assert_eq!(merchandise(&three.cart), dec("240"));
    assert!(three.cart.items[0].cart_reductions.is_empty());
    let one = shop.basket(&[(product, 1)], None).await;
    assert_eq!(merchandise(&one.cart), dec("100"));
}

/// 100 € all along, except `low` from day 10 to day 15.
async fn shop_with_past_low(owner: PgPool, low: &str) -> (Shop, Uuid) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(10).await;
    shop.price(product, low).await;
    shop.at_day(15).await;
    shop.price(product, "100").await;
    (shop, product)
}

/// A1: an announced code also starts from a running catalogue price, and a basket discount never
/// shows a unit reference.
#[sqlx::test(migrations = "./migrations")]
async fn a1_other_offers_of_the_table(owner: PgPool) {
    let (shop, product) = shop_with_past_low(owner, "80").await;
    shop.at_day(32).await;

    let mut personal = shop.draft("Anniversaire", 30, None, RuleActionType::Percent, "20");
    personal.coupon_mode = CouponMode::Generated;
    personal.announcement = Some(Announcement::Personal);
    personal.personal_reason = Some(PersonalReason::Birthday);
    personal.individual_distribution_confirmed = true;
    let personal = shop.create(&personal).await.id;
    shop.sql(&format!(
        "INSERT INTO sales_rule_coupons (rule_id, channel_id, code, code_normalized, usage_limit)
         VALUES ('{personal}', '{}', 'JOYEUX', 'JOYEUX', 1)",
        shop.channel
    ))
    .await;
    let basket = shop.draft(
        "Panier",
        40,
        Some("PANIER10"),
        RuleActionType::FixedCart,
        "10",
    );
    shop.create(&basket).await;
    let mut minimum = shop.draft("UN", 50, Some("UN20"), RuleActionType::Percent, "20");
    minimum.conditions.min_qty = Some(1);
    shop.create(&minimum).await;
    shop.project().await;

    assert_eq!(shop.pays(product, Some("JOYEUX")).await, dec("80"));
    let reduced = shop.basket(&[(product, 1)], Some("PANIER10")).await;
    assert_eq!(merchandise(&reduced.cart), dec("90"));
    assert!(reduced.cart.items[0].cart_reductions.is_empty());
    assert_eq!(shop.pays(product, Some("UN20")).await, dec("64"));

    // A current catalogue price equal to the reference changes nothing: still 64 €.
    shop.price(product, "80").await;
    shop.project().await;
    assert_eq!(shop.pays(product, Some("UN20")).await, dec("64"));
}

/// A2: the reference is frozen at the launch, even when the low leaves the sliding window.
#[sqlx::test(migrations = "./migrations")]
async fn a2_reference_is_frozen_for_the_whole_campaign(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(11).await;
    shop.price(product, "80").await;
    shop.at_day(12).await;
    shop.price(product, "100").await;
    shop.at_day(40).await;
    let mut first = shop.draft("NOEL20", 10, Some("NOEL20"), RuleActionType::Percent, "20");
    first.valid_to = Some(shop.day(50));
    let first = shop.create(&first).await.id;
    shop.project().await;
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("64"));
    shop.at_day(44).await;
    shop.project().await;
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("64"));
    // A second campaign gets its own reference: the price the first one made public.
    let second = shop.percent(20, Some("BIS20"), "20").await;
    shop.project().await;
    assert_eq!(shop.references(first, product).await, [dec("80")]);
    assert_eq!(shop.references(second, product).await, [dec("64")]);
    assert_eq!(shop.pays(product, Some("BIS20")).await, dec("51.20"));
}

/// A3: a past public code counts, a past personal offer does not.
#[sqlx::test(migrations = "./migrations")]
async fn a3_past_public_code_counts_without_any_use(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let first = shop.percent(10, Some("SEMAINE20"), "20").await;
    shop.at_day(39).await;
    shop.deactivate(first).await;
    shop.at_day(49).await;
    let next = shop.percent(10, None, "10").await;
    shop.project().await;
    assert_eq!(shop.references(next, product).await, [dec("80")]);
    assert_eq!(shop.pays(product, None).await, dec("72"));
}

#[sqlx::test(migrations = "./migrations")]
async fn a3_past_personal_offer_is_not_a_public_price(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let mut personal = shop.draft("Fidélité", 10, None, RuleActionType::Percent, "20");
    personal.coupon_mode = CouponMode::Generated;
    personal.announcement = Some(Announcement::Personal);
    personal.personal_reason = Some(PersonalReason::AfterPurchase);
    personal.individual_distribution_confirmed = true;
    let personal = shop.create(&personal).await.id;
    shop.sql(&format!(
        "INSERT INTO sales_rule_coupons (rule_id, channel_id, code, code_normalized, usage_limit)
         VALUES ('{personal}', '{}', 'MERCI', 'MERCI', 1)",
        shop.channel
    ))
    .await;
    shop.at_day(39).await;
    shop.deactivate(personal).await;
    shop.at_day(45).await;
    shop.percent(10, None, "10").await;
    shop.project().await;
    assert_eq!(shop.pays(product, None).await, dec("90"));
}

/// A6: a group price nobody is served never becomes a reference.
#[sqlx::test(migrations = "./migrations")]
async fn a6_unserved_group_price_is_ignored(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "70").await;
    shop.sql(&format!(
        "INSERT INTO product_prices (product_id, channel_id, customer_group_id, currency_code,
                                     price, tax_included)
         VALUES ('{product}', '{}', '{}', 'EUR', 40, TRUE)",
        shop.channel, shop.guest
    ))
    .await;
    shop.at_day(20).await;
    shop.sql(&format!(
        "UPDATE product_prices SET price = 89.90
         WHERE product_id = '{product}' AND customer_group_id IS NULL"
    ))
    .await;
    shop.at_day(32).await;
    shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    assert_eq!(shop.pays(product, None).await, dec("89.90"));
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("56"));
}

/// A6: an offer reserved to one group lowers the reference of every open group, but not across a
/// group whose closed access is proven.
#[sqlx::test(migrations = "./migrations")]
async fn a6_closed_group_is_a_separate_audience(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let pros: Uuid = sqlx::query_scalar(
        "INSERT INTO customer_groups (code, name, tax_class_id, price_access)
         SELECT 'club', 'Club', tax_class_id, 'closed' FROM customer_groups WHERE code = 'general'
         RETURNING id",
    )
    .fetch_one(&shop.owner)
    .await
    .expect("closed group");
    let general: Uuid = sqlx::query_scalar("SELECT id FROM customer_groups WHERE code = 'general'")
        .fetch_one(&shop.owner)
        .await
        .expect("general");
    let product = shop.product("PULL", "100").await;
    let other = shop.product("GANTS", "100").await;
    shop.at_day(32).await;
    let only = |name: &str, group: Uuid, sku: &str, priority| {
        let mut draft = shop.draft(name, priority, Some(name), RuleActionType::Percent, "50");
        draft.customer_group_ids = vec![group];
        draft.conditions.include_skus = vec![sku.to_owned()];
        draft
    };
    let club = shop.create(&only("CLUB50", pros, "PULL", 10)).await.id;
    let open = shop
        .create(&only("OUVERT50", general, "GANTS", 20))
        .await
        .id;
    shop.at_day(35).await;
    shop.deactivate(club).await;
    shop.deactivate(open).await;
    shop.at_day(38).await;
    let next = shop.percent(10, None, "10").await;
    shop.project().await;
    assert_eq!(
        shop.references(next, product).await,
        [dec("100")],
        "closed group"
    );
    assert_eq!(
        shop.references(next, other).await,
        [dec("50")],
        "open group"
    );
}

/// A8: a deleted campaign leaves its prices, a campaign that never existed leaves none.
#[sqlx::test(migrations = "./migrations")]
async fn a8_deletion_keeps_the_price_and_nothing_more(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    let untouched = shop.product("GANTS", "100").await;
    shop.at_day(32).await;
    let mut draft = shop.draft("NOEL20", 10, Some("NOEL20"), RuleActionType::Percent, "20");
    draft.conditions.include_skus = vec!["PULL".to_owned()];
    let rule = shop.create(&draft).await.id;
    shop.at_day(33).await;
    shop.delete(rule).await;
    shop.sql(&format!(
        "BEGIN; SELECT cart_offer_take_guard(NULL);
         INSERT INTO sales_rules (id, channel_id, name, label_i18n, is_active, valid_period,
             coupon_mode, announcement, priority, action_type, action_value, conditions)
         VALUES ('{id}', '{channel}', 'Jamais vue', '{{\"fr-FR\": \"Jamais\"}}', TRUE, tstzrange('2020-01-01', NULL),
             'automatic', 'public', 77, 'percent', 90, '{{}}');
         INSERT INTO sales_rule_customer_groups (rule_id, customer_group_id)
         SELECT '{id}', id FROM customer_groups;
         DELETE FROM sales_rules WHERE id = '{id}'; COMMIT;",
        id = Uuid::now_v7(),
        channel = shop.channel,
    ))
    .await;
    shop.at_day(36).await;
    let before = shop.percent(10, None, "10").await;
    shop.project().await;
    assert_eq!(shop.references(before, product).await, [dec("80")]);
    assert_eq!(shop.references(before, untouched).await, [dec("100")]);
    shop.deactivate(before).await;
    shop.price(product, "50").await;
    shop.at_day(40).await;
    let next = shop.percent(10, None, "10").await;
    shop.project().await;
    assert_eq!(shop.references(next, product).await, [dec("50")]);
    assert_eq!(shop.pays(product, None).await, dec("45"));
}

/// A9: a product joining a campaign is launched when it joins.
#[sqlx::test(migrations = "./migrations")]
async fn a9_scope_changes_launch_product_by_product(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let first = shop.product("PULL", "100").await;
    let late = shop.product("GANTS", "100").await;
    shop.at_day(32).await;
    let mut draft = shop.draft("Laine", 10, None, RuleActionType::Percent, "20");
    draft.conditions.include_skus = vec!["PULL".to_owned()];
    let rule = shop.create(&draft).await.id;
    shop.at_day(34).await;
    shop.price(late, "50").await;
    shop.at_day(36).await;
    shop.price(late, "100").await;
    shop.at_day(40).await;
    draft.conditions.include_skus.push("GANTS".to_owned());
    shop.update(rule, &draft).await;
    shop.project().await;
    assert_eq!(shop.pays(late, None).await, dec("40"));
    assert_eq!(shop.pays(first, None).await, dec("80"));

    // Renaming keeps the launches.
    draft.name = "Laine et cuir".to_owned();
    shop.at_day(41).await;
    shop.update(rule, &draft).await;
    shop.project().await;
    assert_eq!(shop.references(rule, first).await, [dec("100")]);
    assert_eq!(shop.references(rule, late).await, [dec("50")]);

    // Leaving and coming back is another launch, from the price the campaign itself had set.
    draft.conditions.include_skus = vec!["PULL".to_owned()];
    shop.at_day(42).await;
    shop.update(rule, &draft).await;
    draft.conditions.include_skus.push("GANTS".to_owned());
    shop.at_day(43).await;
    shop.update(rule, &draft).await;
    shop.project().await;
    assert_eq!(shop.references(rule, late).await, [dec("50"), dec("40")]);
    assert_eq!(shop.references(rule, first).await, [dec("100")]);
}

/// A10: a campaign another rule keeps out never lowers a reference.
#[sqlx::test(migrations = "./migrations")]
async fn a10_blocked_campaign_never_lowers_the_reference(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let mut stop = shop.draft("Dix", 1410, None, RuleActionType::Percent, "10");
    stop.stop_further_rules = true;
    let stopper = shop.create(&stop).await.id;
    let blocked = shop.percent(1430, Some("BLOCK50"), "50").await;
    shop.project().await;
    assert_eq!(shop.pays(product, None).await, dec("90"));
    assert_eq!(shop.pays(product, Some("BLOCK50")).await, dec("90"));
    assert!(shop.references(blocked, product).await.is_empty());
    shop.at_day(35).await;
    shop.delete(blocked).await;
    shop.delete(stopper).await;
    shop.at_day(38).await;
    let next = shop.percent(10, Some("VINGT"), "20").await;
    shop.project().await;
    assert_eq!(shop.references(next, product).await, [dec("90")]);
    assert_eq!(shop.pays(product, Some("VINGT")).await, dec("72"));
}

#[sqlx::test(migrations = "./migrations")]
async fn a10_removing_the_stop_opens_the_path_from_then_on(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let mut stop = shop.draft("Dix", 1410, None, RuleActionType::Percent, "10");
    stop.stop_further_rules = true;
    let stopper = shop.create(&stop).await.id;
    let code = shop.percent(1430, Some("BLOCK50"), "50").await;
    shop.at_day(34).await;
    stop.stop_further_rules = false;
    shop.update(stopper, &stop).await;
    shop.project().await;
    assert_eq!(shop.references(code, product).await, [dec("90")]);
    let (launched, ahead): (bool, String) = sqlx::query_as(
        "SELECT min(launched_at) - clock_timestamp()
                    BETWEEN interval '33.9 days' AND interval '34.1 days',
                (min(launched_at) - clock_timestamp())::text
         FROM cart_offer_launches WHERE rule_id = $1",
    )
    .bind(code)
    .fetch_one(&shop.owner)
    .await
    .expect("launch date");
    assert!(launched, "launched {ahead} ahead");
    assert_eq!(shop.pays(product, Some("BLOCK50")).await, dec("45"));
}

/// A11: a campaign longer than a year keeps its reference, and so does the one that follows.
#[sqlx::test(migrations = "./migrations")]
async fn a11_campaign_longer_than_a_year(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(40).await;
    shop.price(product, "80").await;
    shop.at_day(41).await;
    shop.price(product, "100").await;
    shop.at_day(55).await;
    let long = shop.percent(10, Some("LONG20"), "20").await;
    shop.project().await;
    shop.at_day(440).await;
    shop.percent(900, None, "0.01").await;
    shop.project().await;
    assert_eq!(shop.references(long, product).await, [dec("80")]);
    assert_eq!(shop.pays(product, Some("LONG20")).await, dec("63.99"));
    shop.at_day(442).await;
    shop.deactivate(long).await;
    shop.at_day(455).await;
    let next = shop.percent(10, Some("APRES10"), "10").await;
    shop.project().await;
    // The last public price of the long campaign, with the €0.01 rule stacked on it.
    assert_eq!(shop.references(next, product).await, [dec("63.99")]);
    // 63.99 − 10 % = 57.59, then the still active 0.01 % automatic rule: 57.58, never €72.
    assert_eq!(shop.pays(product, Some("APRES10")).await, dec("57.58"));
}

/// A12: line amounts are rounded once, and the next reference is the amount really paid.
#[sqlx::test(migrations = "./migrations")]
async fn a12_rounding_of_successive_campaigns(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100.05").await;
    shop.at_day(32).await;
    let first = shop.percent(10, Some("DIX10"), "10").await;
    shop.project().await;
    assert_eq!(shop.pays(product, Some("DIX10")).await, dec("90.04"));
    shop.at_day(35).await;
    shop.delete(first).await;
    shop.at_day(38).await;
    shop.percent(10, Some("VINGT"), "20").await;
    shop.project().await;
    assert_eq!(shop.pays(product, Some("VINGT")).await, dec("72.03"));
}

/// A13: an offer that lived between two passes of the worker is counted.
#[sqlx::test(migrations = "./migrations")]
async fn a13_short_offer_between_two_passes(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.project().await;
    shop.at_hour(32 * 24).await;
    let short = shop.percent(10, Some("ECLAIR"), "20").await;
    shop.at_hour(32 * 24 + 1).await;
    shop.delete(short).await;
    shop.at_hour(32 * 24 + 2).await;
    let next = shop.percent(10, None, "10").await;
    for _ in 0..2 {
        shop.project().await;
        assert_eq!(shop.pays(product, None).await, dec("72"));
    }
    assert_eq!(shop.references(short, product).await, [dec("100")]);
    assert_eq!(shop.references(next, product).await, [dec("80")]);
}

#[sqlx::test(migrations = "./migrations")]
async fn a13_scheduled_edges_between_two_passes(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(1).await;
    let mut flash = shop.draft("FLASH", 10, Some("FLASH"), RuleActionType::Percent, "20");
    flash.valid_from = shop.day(40);
    flash.valid_to = Some(shop.day(41));
    let flash = shop.create(&flash).await.id;
    shop.sale(product, "70", 50, 51).await;
    shop.project().await;
    // Nobody visits and no worker runs until both periods are over.
    shop.at_day(45).await;
    let first = shop.percent(20, None, "10").await;
    shop.project().await;
    assert_eq!(shop.references(flash, product).await, [dec("100")]);
    assert_eq!(shop.references(first, product).await, [dec("80")]);
    shop.deactivate(first).await;
    shop.at_day(60).await;
    let second = shop.percent(20, None, "10").await;
    shop.project().await;
    assert_eq!(shop.references(second, product).await, [dec("70")]);
}

/// A23: declared progressive steps keep the first anchor; the same increase made as an edit, or a
/// new campaign after a gap, starts from the price the first step made public.
#[sqlx::test(migrations = "./migrations")]
async fn a23_progressive_steps_keep_their_anchor(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(31).await;
    let mut sale = shop.draft("Soldes", 10, None, RuleActionType::Percent, "20");
    sale.valid_from = shop.day(32);
    sale.valid_to = Some(shop.day(50));
    sale.progressive_steps = vec![
        ProgressiveStepInput {
            starts_at: shop.day(32),
            ends_at: shop.day(40),
            action_value: dec("20"),
        },
        ProgressiveStepInput {
            starts_at: shop.day(40),
            ends_at: shop.day(50),
            action_value: dec("30"),
        },
    ];
    let sale = shop.create(&sale).await;
    assert_eq!(sale.progressive_steps.len(), 2);
    shop.at_day(33).await;
    shop.project().await;
    assert_eq!(shop.references(sale.id, product).await, [dec("100")]);
    shop.at_day(41).await;
    shop.project().await;
    assert_eq!(
        shop.references(sale.id, product).await,
        [dec("100")],
        "€100 → €80 → €70 keeps the €100 anchor"
    );
    let offered: Vec<Option<rust_decimal::Decimal>> =
        gelyan_core::offers::list_rule_references(&shop.app, sale.id, Some("PULL"), 1, 100)
            .await
            .expect("evidence")
            .items
            .iter()
            .filter(|r| r.destinations.iter().any(|d| d == "FR") && r.customer_group_name != "B2B")
            .map(|r| r.offered.map(|m| m.amount))
            .collect();
    assert!(!offered.is_empty());
    assert!(offered.iter().all(|o| *o == Some(dec("70"))), "{offered:?}");
    // The Admin search matches the product name as well as the SKU, and counts only what matches.
    let by_name =
        gelyan_core::offers::list_rule_references(&shop.app, sale.id, Some("produit pu"), 1, 100)
            .await
            .expect("by name");
    assert_eq!(
        by_name.total,
        i64::try_from(by_name.items.len()).expect("len")
    );
    assert!(by_name.total > 0 && by_name.items.iter().all(|r| r.sku == "PULL"));
    let none =
        gelyan_core::offers::list_rule_references(&shop.app, sale.id, Some("absent"), 1, 100)
            .await
            .expect("no match");
    assert_eq!((none.total, none.items.len()), (0, 0));
}

/// A23: without declared steps, raising the value is a new campaign that starts from €80.
#[sqlx::test(migrations = "./migrations")]
async fn a23_undeclared_increase_is_a_new_campaign(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let input = shop.draft("Soldes", 10, None, RuleActionType::Percent, "20");
    let sale = shop.create(&input).await;
    shop.project().await;
    shop.at_day(40).await;
    let mut deeper = input.clone();
    deeper.action_value = dec("30");
    deeper.expected_updated_at = Some(sale.updated_at);
    shop.update(sale.id, &deeper).await;
    shop.project().await;
    assert_eq!(
        shop.references(sale.id, product).await,
        [dec("100"), dec("80")]
    );
    assert_eq!(shop.pays(product, None).await, dec("56"));
}

/// A23: a gap between two campaigns does not erase the price the first one made public.
#[sqlx::test(migrations = "./migrations")]
async fn a23_gap_before_a_new_campaign(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let first = shop.percent(10, None, "20").await;
    shop.project().await;
    shop.at_day(40).await;
    shop.deactivate(first).await;
    shop.at_day(45).await;
    let second = shop.percent(20, None, "30").await;
    shop.project().await;
    assert_eq!(shop.references(second, product).await, [dec("80")]);
    assert_eq!(shop.pays(product, None).await, dec("56"));
}

/// Decision 24: until the projector has caught up, the publication reads as being prepared, never
/// as ready on the products projected so far.
#[sqlx::test(migrations = "./migrations")]
async fn a24_publication_is_prepared_until_the_projector_catches_up(owner: PgPool) {
    use gelyan_core::offers::{PublicationStatus, rule_publications};
    let shop = Shop::open(owner).await;
    shop.product("PULL", "100").await;
    shop.product("VESTE", "80").await;
    shop.at_day(32).await;
    let sale = shop
        .create(&shop.draft("Soldes", 10, None, RuleActionType::Percent, "20"))
        .await;
    let before = rule_publications(&shop.app, &[sale.id])
        .await
        .expect("before");
    assert_eq!(
        before[&sale.id].status,
        PublicationStatus::Warming,
        "{before:?}"
    );
    shop.project().await;
    let after = rule_publications(&shop.app, &[sale.id])
        .await
        .expect("after");
    let publication = &after[&sale.id];
    assert!(publication.ready_count > 0, "{publication:?}");
    assert!(
        matches!(
            publication.status,
            PublicationStatus::Ready | PublicationStatus::PartiallyReady
        ),
        "{publication:?}"
    );
    assert_eq!(
        publication.status == PublicationStatus::Ready,
        publication.ready_count == publication.affected_count,
        "{publication:?}"
    );
    // A later write puts the channel behind again: the counts are provisional until projected.
    shop.product("BONNET", "20").await;
    let behind = rule_publications(&shop.app, &[sale.id])
        .await
        .expect("behind");
    assert_eq!(
        behind[&sale.id].status,
        PublicationStatus::Warming,
        "{behind:?}"
    );
}

async fn channel_health(shop: &Shop) -> String {
    sqlx::query_scalar("SELECT health FROM cart_offer_channels WHERE channel_id = $1")
        .bind(shop.channel)
        .fetch_one(&shop.owner)
        .await
        .expect("health")
}

/// P14I-029: a restart after a gap opens a new epoch. Older launches stop at once and stay as
/// evidence; nothing can start before 30 new local days; then the running campaign starts again
/// from the new history only.
#[sqlx::test(migrations = "./migrations")]
async fn a23_restart_after_a_gap_opens_a_new_epoch(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("80"));

    // Nothing is written from day 32 to day 70, then the history is found incomplete.
    shop.at_day(70).await;
    shop.sql(&format!(
        "SELECT cart_offer_block_channel('{}', 'capture stopped')",
        shop.channel
    ))
    .await;
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("100"));
    shop.sql(&format!(
        "BEGIN; SELECT cart_offer_restart_coverage('{}'); COMMIT;",
        shop.channel
    ))
    .await;
    let restarted: bool = sqlx::query_scalar(
        "SELECT ch.trusted_since = ch.last_effective_at AND ch.trusted_since > now() + interval '69 days'
         FROM cart_offer_channels ch WHERE ch.channel_id = $1",
    )
    .bind(shop.channel)
    .fetch_one(&shop.owner)
    .await
    .expect("epoch");
    assert!(restarted, "the epoch is the change set of the restart");
    assert_eq!(channel_health(&shop).await, "warming");

    // Right after the restart, before and after projection: never the old 80 €.
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("100"));
    shop.project().await;
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("100"));
    assert_eq!(
        shop.references(rule, product).await,
        [dec("100")],
        "evidence kept"
    );
    let mut draft = shop.draft("Hiver", 20, Some("HIVER10"), RuleActionType::Percent, "10");
    draft.valid_from = shop.day(70);
    let refused = gelyan_core::promotions::create_sales_rule(&shop.app, &draft, &shop.carriers)
        .await
        .expect_err("a new announcement before the new coverage");
    assert!(
        format!("{refused:?}").contains("Historique incomplet"),
        "{refused:?}"
    );

    shop.at_day(99).await;
    shop.project().await;
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("100"));

    // 30 complete local days after the restart, the campaign starts again from the new epoch.
    shop.at_day(102).await;
    shop.project().await;
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("80"));
    assert_eq!(
        shop.references(rule, product).await,
        [dec("100"), dec("100")]
    );
    let after_restart: bool = sqlx::query_scalar(
        "SELECT bool_and(l.window_start >= ch.trusted_since) FILTER (WHERE l.ordinal > 1)
         FROM cart_offer_launches l JOIN cart_offer_channels ch ON ch.channel_id = l.channel_id
         WHERE l.rule_id = $1",
    )
    .bind(rule)
    .fetch_one(&shop.owner)
    .await
    .expect("new launches");
    assert!(after_restart);
}

/// P14I-029: a block decided as a precaution is lifted without a new epoch only when every recorded
/// input still matches the database. A write that bypassed capture forces a restart.
#[sqlx::test(migrations = "./migrations")]
async fn a23_verified_resume_needs_a_matching_history(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    shop.at_day(40).await;
    let resume = format!("SELECT cart_offer_resume_verified('{}')", shop.channel);
    let block = format!(
        "SELECT cart_offer_block_channel('{}', 'check')",
        shop.channel
    );

    shop.sql(&block).await;
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("100"));
    let resumed: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(resume.clone()))
        .fetch_one(&shop.owner)
        .await
        .expect("resume");
    assert!(resumed);
    shop.project().await;
    assert_ne!(channel_health(&shop).await, "blocked");
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("80"));

    shop.sql(&block).await;
    shop.sql(&format!(
        "BEGIN;
         SELECT cart_offer_take_guard(NULL);
         ALTER TABLE product_prices DISABLE TRIGGER USER;
         UPDATE product_prices SET price = 70 WHERE product_id = '{product}';
         ALTER TABLE product_prices ENABLE TRIGGER USER;
         COMMIT;"
    ))
    .await;
    let resumed: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(resume))
        .fetch_one(&shop.owner)
        .await
        .expect("resume");
    assert!(!resumed, "a missed capture is detected");
    assert_eq!(channel_health(&shop).await, "blocked");
}

/// Open intervals of the code path of `product` for a French guest: an offer someone can pay.
async fn open_code_paths(shop: &Shop, product: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM cart_offer_intervals i
         JOIN cart_offer_market_members m ON m.market_id = i.market_id AND upper_inf(m.valid_during)
              AND m.customer_group_id = i.customer_group_id AND m.destination = 'FR'
         WHERE i.product_id = $1 AND i.customer_group_id = $2 AND i.path_kind = 'code'
           AND upper_inf(i.validity)",
    )
    .bind(product)
    .bind(shop.guest)
    .fetch_one(&shop.owner)
    .await
    .expect("code paths")
}

/// P14I-004: switching bank transfer, the only payment method, on and off for the channel is part
/// of the history, and so are its startup defaults: an offer is only launched while somebody can
/// pay it.
#[sqlx::test(migrations = "./migrations")]
async fn a13_bank_transfer_settings_and_defaults_are_recorded(owner: PgPool) {
    use gelyan_core::offers::OfferEngine;
    use gelyan_payment_bank_transfer::{BankTransferConfig, BankTransferProvider};
    use std::sync::Arc;

    let shop = Shop::open(owner).await;
    let engine = |enabled: bool| {
        let config = BankTransferConfig {
            enabled,
            ..BankTransferConfig::demo_defaults()
        };
        let provider = BankTransferProvider::new_with_demo_mode(config, true).expect("provider");
        OfferEngine::from_parts(shop.carriers.clone(), vec![Arc::new(provider)])
    };
    let (off, on) = (engine(false), engine(true));
    assert_eq!(
        off.record_runtime_defaults(&shop.app)
            .await
            .expect("defaults"),
        1
    );
    assert_eq!(
        off.record_runtime_defaults(&shop.app).await.expect("same"),
        0
    );
    let product = shop.product("PULL", "100").await;
    let project = |engine: &OfferEngine| {
        let engine = engine.clone();
        let app = shop.app.clone();
        async move { engine.project_pending(&app).await.expect("projection") }
    };
    // Switched on for the channel until day 31: the shelf price can be paid (P14I-041).
    let switch_on = format!(
        "INSERT INTO config_values (scope_type, scope_id, module_id, path, value_json)
         VALUES ('channel', '{}', 'bank_transfer', 'enabled', 'true')",
        shop.channel
    );
    shop.sql(&switch_on).await;
    project(&off).await;
    shop.at_day(31).await;
    shop.sql("DELETE FROM config_values WHERE module_id = 'bank_transfer'")
        .await;
    shop.at_day(32).await;
    project(&off).await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    project(&off).await;
    assert!(
        shop.references(rule, product).await.is_empty(),
        "nobody can pay"
    );

    // Switched on for the channel: the offer can be paid and starts.
    shop.at_day(33).await;
    shop.sql(&switch_on).await;
    project(&off).await;
    assert_eq!(shop.references(rule, product).await, [dec("100")]);
    assert!(open_code_paths(&shop, product).await > 0);

    // The override removed, the startup default applies again: nobody can pay.
    shop.at_day(34).await;
    shop.sql("DELETE FROM config_values WHERE module_id = 'bank_transfer'")
        .await;
    project(&off).await;
    assert_eq!(open_code_paths(&shop, product).await, 0);

    // The server restarts with bank transfer on by default: a dated change of the history.
    shop.at_day(35).await;
    assert_eq!(
        on.record_runtime_defaults(&shop.app)
            .await
            .expect("defaults"),
        1
    );
    project(&on).await;
    assert!(open_code_paths(&shop, product).await > 0);
    // The price paid with the code between day 33 and 34 is the lowest of the 30 days (A7).
    assert_eq!(
        shop.references(rule, product).await,
        [dec("100"), dec("80")]
    );
    let versions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM cart_offer_facts
         WHERE channel_id = $1 AND kind = 'config' AND entity_key = 'bank_transfer'",
    )
    .bind(shop.channel)
    .fetch_one(&shop.owner)
    .await
    .expect("versions");
    assert_eq!(
        versions, 7,
        "the defaults of the shop, two other defaults and four override changes, each dated"
    );
}

/// One restart scenario of P14I-038: bank transfer alone, switched on for the channel until day
/// 31, then left to its startup value: `start_enabled`, and the opposite after a restart on day
/// 34, when the channel switches it on again. A first code runs from day 32 to 33; `early`
/// projects it before the restart, otherwise its revisions wait. Returns the references of the
/// next code and the price paid with it.
async fn restart_scenario(
    owner: PgPool,
    start_enabled: bool,
    early: bool,
) -> (Vec<Decimal>, Decimal) {
    use gelyan_core::offers::OfferEngine;
    use gelyan_payment_bank_transfer::{BankTransferConfig, BankTransferProvider};
    use std::sync::Arc;

    let shop = Shop::open(owner).await;
    let engine = |enabled: bool| {
        let config = BankTransferConfig {
            enabled,
            ..BankTransferConfig::demo_defaults()
        };
        let provider = BankTransferProvider::new_with_demo_mode(config, true).expect("provider");
        OfferEngine::from_parts(shop.carriers.clone(), vec![Arc::new(provider)])
    };
    let project = |engine: &OfferEngine| {
        let engine = engine.clone();
        let app = shop.app.clone();
        async move { engine.project_pending(&app).await.expect("projection") }
    };
    let before = engine(start_enabled);
    before
        .record_runtime_defaults(&shop.app)
        .await
        .expect("startup defaults");
    let switch_on = format!(
        "INSERT INTO config_values (scope_type, scope_id, module_id, path, value_json)
         VALUES ('channel', '{}', 'bank_transfer', 'enabled', 'true')",
        shop.channel
    );
    shop.sql(&switch_on).await;
    let product = shop.product("PULL", "100").await;
    project(&before).await;
    shop.at_day(31).await;
    shop.sql("DELETE FROM config_values WHERE module_id = 'bank_transfer'")
        .await;
    shop.at_day(32).await;
    project(&before).await;
    let first = shop.percent(10, Some("PREMIER"), "20").await;
    shop.at_day(33).await;
    shop.deactivate(first).await;
    if early {
        project(&before).await;
    }
    // The server restarts with the opposite default, then the channel switches bank transfer on.
    shop.at_day(34).await;
    let after = engine(!start_enabled);
    assert_eq!(
        after
            .record_runtime_defaults(&shop.app)
            .await
            .expect("startup defaults"),
        1
    );
    shop.sql(&switch_on).await;
    project(&after).await;
    shop.at_day(35).await;
    let second = shop.percent(10, Some("SECOND"), "10").await;
    project(&after).await;
    (
        shop.references(second, product).await,
        shop.pays(product, Some("SECOND")).await,
    )
}

/// P14I-038: a code nobody could pay at startup stays unpayable when its revisions are replayed
/// after a restart that switched bank transfer on by default.
#[sqlx::test(migrations = "./migrations")]
async fn a13_restart_never_makes_a_past_code_payable(owner: PgPool) {
    assert_eq!(
        restart_scenario(owner, false, false).await,
        (vec![dec("100")], dec("90"))
    );
}

/// P14I-038: the same history projected before the restart gives the same prices.
#[sqlx::test(migrations = "./migrations")]
async fn a13_restart_projected_before_gives_the_same_prices(owner: PgPool) {
    assert_eq!(
        restart_scenario(owner, false, true).await,
        (vec![dec("100")], dec("90"))
    );
}

/// P14I-038: a code that could be paid at startup keeps its price when its revisions are replayed
/// after a restart that switched bank transfer off by default.
#[sqlx::test(migrations = "./migrations")]
async fn a13_restart_never_hides_a_past_payable_code(owner: PgPool) {
    assert_eq!(
        restart_scenario(owner, true, false).await,
        (vec![dec("80")], dec("72"))
    );
}

/// P14I-038: the same history projected before that restart gives the same prices.
#[sqlx::test(migrations = "./migrations")]
async fn a13_restart_off_projected_before_gives_the_same_prices(owner: PgPool) {
    assert_eq!(
        restart_scenario(owner, true, true).await,
        (vec![dec("80")], dec("72"))
    );
}

/// How often recording the startup defaults fails before it succeeds.
const ALWAYS: i64 = i64::MAX;

/// Make the first `failures` calls of `cart_offer_record_defaults` fail like a serialization
/// conflict. A sequence counts them, since a refused transaction keeps nothing else.
/// It only advances on a refusal: after a checkpoint `nextval` gives the transaction an id, and the
/// real function could no longer take the guard.
async fn refuse_defaults(shop: &Shop, failures: i64) {
    shop.sql(&format!(
        "ALTER FUNCTION cart_offer_record_defaults(JSONB, TIMESTAMPTZ) RENAME TO real_record_defaults;
         CREATE SEQUENCE refused_defaults;
         CREATE FUNCTION cart_offer_record_defaults(p_defaults JSONB, p_uncertain_since TIMESTAMPTZ)
         RETURNS INTEGER LANGUAGE plpgsql SECURITY DEFINER
         SET search_path = pg_catalog, public, pg_temp AS $$
         BEGIN
             IF (SELECT CASE WHEN is_called THEN last_value ELSE 0 END
                 FROM refused_defaults) < {failures} THEN
                 PERFORM nextval('refused_defaults');
                 RAISE EXCEPTION 'test: serialization conflict' USING ERRCODE = '40001';
             END IF;
             RETURN real_record_defaults(p_defaults, p_uncertain_since);
         END $$;
         GRANT EXECUTE ON FUNCTION cart_offer_record_defaults(JSONB, TIMESTAMPTZ) TO gelyan_app;"
    ))
    .await;
}

/// The failing recording of [`refuse_defaults`] works again.
async fn accept_defaults(shop: &Shop) {
    shop.sql(
        "DROP FUNCTION cart_offer_record_defaults(JSONB, TIMESTAMPTZ);
         DROP SEQUENCE refused_defaults;
         ALTER FUNCTION real_record_defaults(JSONB, TIMESTAMPTZ) RENAME TO cart_offer_record_defaults;",
    )
    .await;
}

/// A shop whose only payment method is bank transfer, `enabled` at startup.
fn bank_transfer_engine(shop: &Shop, enabled: bool) -> gelyan_core::offers::OfferEngine {
    use gelyan_payment_bank_transfer::{BankTransferConfig, BankTransferProvider};
    let config = BankTransferConfig {
        enabled,
        ..BankTransferConfig::demo_defaults()
    };
    let provider = BankTransferProvider::new_with_demo_mode(config, true).expect("provider");
    gelyan_core::offers::OfferEngine::from_parts(
        shop.carriers.clone(),
        vec![std::sync::Arc::new(provider)],
    )
}

/// Wait until the running projector has nothing left.
async fn drained(shop: &Shop) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while !gelyan_core::offers::pending_channels(&shop.app)
        .await
        .expect("pending")
        .is_empty()
    {
        assert!(tokio::time::Instant::now() < deadline, "projector is late");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// P14I-055: PULL at 100 €, bank transfer only, `!enabled` at startup and `enabled` after a restart
/// on day 32, whose first recording of the defaults is refused once. PREMIER, -20 %, runs from one
/// hour later to day 33. On day 34 the channel switches bank transfer on; SECOND, -10 %, starts on
/// day 35. The projector runs all along. Returns the references of SECOND and the price with it.
async fn restart_refused_once(owner: PgPool, enabled: bool) -> (Vec<Decimal>, Decimal) {
    use gelyan_core::offers::ProjectionWorker;
    let shop = Shop::open(owner).await;
    let before = bank_transfer_engine(&shop, !enabled);
    let switch_on = format!(
        "INSERT INTO config_values (scope_type, scope_id, module_id, path, value_json)
         VALUES ('channel', '{}', 'bank_transfer', 'enabled', 'true')",
        shop.channel
    );
    shop.sql(&switch_on).await;
    before
        .record_runtime_defaults(&shop.app)
        .await
        .expect("startup defaults");
    let product = shop.product("PULL", "100").await;
    before.project_pending(&shop.app).await.expect("projection");
    shop.at_day(31).await;
    shop.sql("DELETE FROM config_values WHERE module_id = 'bank_transfer'")
        .await;
    before.project_pending(&shop.app).await.expect("projection");

    shop.at_day(32).await;
    refuse_defaults(&shop, 1).await;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let worker = ProjectionWorker::new(shop.app.clone(), bank_transfer_engine(&shop, enabled));
    let task = tokio::spawn(worker.run(stopped));
    let recorded = || async {
        sqlx::query_scalar::<_, bool>(
            "SELECT (startup ->> 'enabled')::boolean FROM cart_offer_runtime_defaults
             WHERE module_id = 'bank_transfer'",
        )
        .fetch_one(&shop.owner)
        .await
        .expect("defaults")
    };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while recorded().await != enabled {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the refused defaults were never recorded again"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    drained(&shop).await;
    shop.at_hour(32 * 24 + 1).await;
    let first = shop.percent(10, Some("PREMIER"), "20").await;
    drained(&shop).await;
    shop.at_day(33).await;
    shop.deactivate(first).await;
    drained(&shop).await;
    shop.at_day(34).await;
    shop.sql(&switch_on).await;
    drained(&shop).await;
    shop.at_day(35).await;
    let second = shop.percent(10, Some("SECOND"), "10").await;
    drained(&shop).await;
    stop.send(true).expect("stop");
    task.await.expect("worker");
    (
        shop.references(second, product).await,
        shop.pays(product, Some("SECOND")).await,
    )
}

/// P14I-055: transfer switched off by the restart: nobody could use PREMIER.
#[sqlx::test(migrations = "./migrations")]
async fn a13_defaults_refused_once_are_recorded_before_projecting(owner: PgPool) {
    assert_eq!(
        restart_refused_once(owner, false).await,
        (vec![dec("100")], dec("90"))
    );
}

/// P14I-055: transfer switched on by the restart: PREMIER was a practised price.
#[sqlx::test(migrations = "./migrations")]
async fn a13_defaults_switched_on_after_a_refusal_count(owner: PgPool) {
    assert_eq!(
        restart_refused_once(owner, true).await,
        (vec![dec("80")], dec("72"))
    );
}

/// P14I-055: while the defaults of the process cannot be recorded, neither the projector nor the
/// catch-up of a cart publishes anything. Once they are, the period in between was served with
/// values nobody recorded: a code ran in it, so the coverage starts again.
#[sqlx::test(migrations = "./migrations")]
async fn a13_nothing_is_published_before_the_defaults_are_recorded(owner: PgPool) {
    use gelyan_core::offers::{ProjectionWorker, projection_lag};
    use std::time::Duration;
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.project().await;
    shop.at_day(32).await;
    shop.project().await;
    refuse_defaults(&shop, ALWAYS).await;
    let after = bank_transfer_engine(&shop, false);
    assert!(
        after.record_startup_defaults(&shop.app, 2).await.is_err(),
        "the server does not start"
    );
    assert!(
        after
            .project_pending(&shop.app)
            .await
            .expect("idle")
            .is_none()
    );

    let (stop, stopped) = tokio::sync::watch::channel(false);
    let worker = ProjectionWorker::new(shop.app.clone(), after.clone());
    let task = tokio::spawn(worker.run(stopped));
    shop.at_hour(32 * 24 + 1).await;
    let evidence = || async {
        sqlx::query_as::<_, (i64, i64, i64)>(
            "SELECT (SELECT count(*) FROM cart_offer_intervals),
                    (SELECT count(*) FROM cart_offer_launches),
                    (SELECT max(applied_revision) FROM cart_offer_progress)",
        )
        .fetch_one(&shop.owner)
        .await
        .expect("evidence")
    };
    let refusals = || async {
        sqlx::query_scalar::<_, i64>("SELECT last_value FROM refused_defaults")
            .fetch_one(&shop.owner)
            .await
            .expect("refusals")
    };
    let untouched = evidence().await;
    let first = shop.percent(10, Some("PREMIER"), "20").await;
    let basket = shop.basket(&[(product, 1)], Some("PREMIER")).await;
    let seen = refusals().await;
    after
        .catch_up_cart(&shop.app, Some(&basket.token), None, Duration::from_secs(5))
        .await;
    assert!(
        after.project_pending(&shop.app).await.is_err(),
        "a direct pass is refused too"
    );
    // The projector keeps trying: more refusals than the two calls above explain.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while refusals().await < seen + 4 {
        assert!(tokio::time::Instant::now() < deadline, "no retry");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(evidence().await, untouched, "nothing was published");
    assert_eq!(shop.pays(product, Some("PREMIER")).await, dec("100"));
    let lag = projection_lag(&shop.app).await.expect("lag");
    assert!(lag.iter().any(|l| l.pending_revisions > 0), "{lag:?}");

    shop.at_day(33).await;
    shop.deactivate(first).await;
    accept_defaults(&shop).await;
    // Waiting for the backoff of the projector is not needed: the barrier is shared.
    after.project_pending(&shop.app).await.expect("recovered");
    drained(&shop).await;
    assert_eq!(channel_health(&shop).await, "warming", "a new coverage");
    shop.at_day(34).await;
    shop.sql(&format!(
        "INSERT INTO config_values (scope_type, scope_id, module_id, path, value_json)
         VALUES ('channel', '{}', 'bank_transfer', 'enabled', 'true')",
        shop.channel
    ))
    .await;
    after.project_pending(&shop.app).await.expect("projection");
    shop.at_day(35).await;
    let second = shop.draft("SECOND", 10, Some("SECOND"), RuleActionType::Percent, "10");
    let refused = gelyan_core::promotions::create_sales_rule(&shop.app, &second, &shop.carriers)
        .await
        .expect_err("30 more days are needed before anything is announced");
    assert!(
        matches!(&refused, gelyan_types::GelyanError::Validation { fields, .. }
            if fields.contains_key("valid_from")),
        "{refused:?}"
    );
    stop.send(true).expect("stop");
    task.await.expect("worker");
}

/// P14I-055: the new coverage never lifts a block an operator has to look at.
#[sqlx::test(migrations = "./migrations")]
async fn a13_an_uncertain_period_keeps_a_block(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.project().await;
    shop.at_day(32).await;
    shop.project().await;
    sqlx::query("SELECT cart_offer_block_channel($1, 'test')")
        .bind(shop.channel)
        .execute(&shop.app)
        .await
        .expect("block");
    refuse_defaults(&shop, 1).await;
    let after = bank_transfer_engine(&shop, false);
    after
        .project_channel(&shop.app, shop.channel)
        .await
        .expect_err("refused once");
    shop.at_day(33).await;
    shop.price(product, "90").await;
    after
        .project_channel(&shop.app, shop.channel)
        .await
        .expect("recorded");
    assert_eq!(channel_health(&shop).await, "blocked");
    let restarted: bool = sqlx::query_scalar(
        "SELECT trusted_since > cart_offer_clock() - interval '1 hour'
         FROM cart_offer_channels WHERE channel_id = $1",
    )
    .bind(shop.channel)
    .fetch_one(&shop.owner)
    .await
    .expect("epoch");
    assert!(restarted);
}

/// P14I-055: a refusal during which nothing changed leaves the history as it is.
#[sqlx::test(migrations = "./migrations")]
async fn a13_a_quiet_refusal_keeps_the_coverage(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.project().await;
    shop.at_day(32).await;
    shop.project().await;
    refuse_defaults(&shop, 1).await;
    let after = bank_transfer_engine(&shop, false);
    after
        .catch_up_products(&shop.app, shop.channel, &[product])
        .await
        .expect_err("refused once");
    after
        .catch_up_products(&shop.app, shop.channel, &[product])
        .await
        .expect("recorded");
    after.project_pending(&shop.app).await.expect("projection");
    assert_eq!(channel_health(&shop).await, "ready");
}

/// P14I-014: a store that changes channel takes its saved delivery settings from one history to
/// the other.
#[sqlx::test(migrations = "./migrations")]
async fn a27_store_move_recaptures_its_local_settings(owner: PgPool) {
    let shop = Shop::open(owner).await;
    shop.product("PULL", "100").await;
    let other: Uuid = sqlx::query_scalar(
        "WITH g AS (SELECT cart_offer_take_guard(NULL))
         INSERT INTO channels (legal_entity_id, code, name, base_currency, default_country,
                               default_tax_included)
         SELECT legal_entity_id, 'pro', 'Pro', base_currency, default_country, TRUE
         FROM channels, g WHERE id = $1 RETURNING id",
    )
    .bind(shop.channel)
    .fetch_one(&shop.owner)
    .await
    .expect("second channel");
    let store: Uuid = sqlx::query_scalar(
        "WITH g AS (SELECT cart_offer_take_guard(NULL))
         INSERT INTO stores (channel_id, code, name, base_url, is_default)
         SELECT $1, 'annexe', 'Annexe', 'http://localhost:4299', FALSE FROM g RETURNING id",
    )
    .bind(shop.channel)
    .fetch_one(&shop.owner)
    .await
    .expect("store");
    shop.sql(&format!(
        "INSERT INTO config_values (scope_type, scope_id, module_id, path, value_json)
         VALUES ('store', '{store}', 'shipping_standard', 'enabled', 'false')"
    ))
    .await;
    shop.sql(&format!(
        "UPDATE stores SET channel_id = '{other}' WHERE id = '{store}'"
    ))
    .await;

    let holds = |channel: Uuid| {
        let owner = shop.owner.clone();
        async move {
            sqlx::query_scalar::<_, bool>(
                "SELECT COALESCE(bool_or(e ->> 'scope_id' = $2::text), FALSE)
                 FROM cart_offer_facts f, jsonb_array_elements(f.payload) e
                 WHERE f.channel_id = $1 AND f.kind = 'config'
                   AND f.entity_key = 'shipping_standard' AND f.to_revision IS NULL",
            )
            .bind(channel)
            .bind(store)
            .fetch_one(&owner)
            .await
            .expect("config facts")
        }
    };
    assert!(holds(other).await, "the setting joined the new channel");
    assert!(!holds(shop.channel).await, "and left the old one");
}

/// P14I-072: preparing an output in two steps is refused like any other publication while the
/// startup defaults cannot be recorded. PULL at 100 €; the shop restarts on day 32 with bank
/// transfer, its only payment method, switched off. A -20 % code never freezes a price nobody can
/// pay, before the defaults are recorded or after.
#[sqlx::test(migrations = "./migrations")]
async fn a13_a_prepared_output_waits_for_the_defaults(owner: PgPool) {
    let shop = Shop::open(owner).await;
    bank_transfer_engine(&shop, true)
        .record_runtime_defaults(&shop.app)
        .await
        .expect("startup defaults");
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    bank_transfer_engine(&shop, true)
        .project_pending(&shop.app)
        .await
        .expect("projection");
    refuse_defaults(&shop, 3).await;
    let engine = bank_transfer_engine(&shop, false);
    assert!(engine.record_startup_defaults(&shop.app, 1).await.is_err());
    let code = shop.percent(10, Some("NOEL20"), "20").await;
    let mut conn = shop.app.acquire().await.expect("connection");
    let refused = engine
        .prepare_products(&mut conn, shop.channel, &[product])
        .await;
    assert!(refused.is_err(), "nothing is prepared before the defaults");
    let refused = engine
        .prepare_parts(&mut conn, shop.channel, &[product], 100)
        .await;
    assert!(refused.is_err(), "nor in parts");
    assert_eq!(shop.references(code, product).await, Vec::<Decimal>::new());

    // The fourth attempt is recorded, and dates the new values: the output follows them from then on.
    let prepared = engine
        .prepare_products(&mut conn, shop.channel, &[product])
        .await
        .expect("prepared")
        .expect("something to publish");
    prepared.publish(&mut conn).await.expect("published");
    drop(conn);
    engine.project_pending(&shop.app).await.expect("projection");
    let running: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM cart_offer_interval_launches il
         JOIN cart_offer_intervals i ON i.id = il.interval_id
         WHERE i.product_id = $1 AND upper_inf(i.validity)",
    )
    .bind(product)
    .fetch_one(&shop.owner)
    .await
    .expect("launches");
    assert_eq!(running, 0, "nobody can pay the reduction");
}

/// P14I-082: PULL20 ended on day 34. Starting it again on day 36 is another launch, from 80 €: the
/// merchant confirms it, and nothing is written with the token of an earlier preview.
#[sqlx::test(migrations = "./migrations")]
async fn a28_a_relaunch_after_the_end_needs_a_confirmation(owner: PgPool) {
    use gelyan_core::promotions::preview_sales_rule_publication;
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut draft = shop.draft("PULL20", 10, Some("PULL20"), RuleActionType::Percent, "20");
    draft.valid_from = shop.day(32);
    draft.valid_to = Some(shop.day(34));
    let rule = shop.create(&draft).await.id;
    shop.project().await;
    let preview = async |draft: &gelyan_core::promotions::UpsertSalesRuleInput| {
        preview_sales_rule_publication(&shop.app, Some(rule), draft, &shop.carriers)
            .await
            .expect("preview")
    };
    // Control: a longer period while it runs, or another name, is the same campaign.
    shop.at_day(33).await;
    let mut longer = draft.clone();
    longer.valid_to = Some(shop.day(35));
    let early = preview(&longer).await;
    assert!(!early.needs_confirmation);

    shop.at_day(36).await;
    shop.project().await;
    // Another name alone publishes nothing: the campaign stays over.
    let mut renamed = draft.clone();
    renamed.name = "Pull d’hiver".to_owned();
    assert!(!preview(&renamed).await.needs_confirmation);

    draft.valid_from = shop.day(36);
    draft.valid_to = Some(shop.day(48));
    let relaunch = preview(&draft).await;
    assert!(relaunch.needs_confirmation);
    assert_eq!(relaunch.new_count, 1);
    draft.publication_token = Some(early.confirmation_token);
    let current = gelyan_core::promotions::get_sales_rule(&shop.app, rule)
        .await
        .expect("rule");
    draft.expected_updated_at = Some(current.updated_at);
    let refused =
        gelyan_core::promotions::update_sales_rule(&shop.app, rule, &draft, &shop.carriers)
            .await
            .expect_err("not confirmed");
    assert!(
        matches!(&refused, gelyan_types::GelyanError::Conflict { code, .. }
            if code == "sales_rule_publication_changed"),
        "{refused:?}"
    );
    shop.project().await;
    assert_eq!(shop.references(rule, product).await, vec![dec("100")]);

    draft.publication_token = Some(relaunch.confirmation_token);
    shop.update(rule, &draft).await;
    shop.project().await;
    assert_eq!(
        shop.references(rule, product).await,
        vec![dec("100"), dec("80")]
    );
    assert_eq!(shop.pays(product, Some("PULL20")).await, dec("64"));
}

/// P14I-086: transfer is switched off by a restart whose defaults are refused once; AVANT20 is
/// created an hour later. The defaults are then recorded by an explicit call or by the next pass.
/// Returns the health of the channel and the number of prices at 80 €.
async fn defaults_recorded_after_a_refusal(owner: PgPool, explicit: bool) -> (String, i64) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.project().await;
    shop.at_day(32).await;
    shop.project().await;
    refuse_defaults(&shop, 1).await;
    let after = bank_transfer_engine(&shop, false);
    let mut conn = shop.app.acquire().await.expect("connection");
    after
        .prepare_products(&mut conn, shop.channel, &[product])
        .await
        .expect_err("refused once");
    drop(conn);
    shop.at_hour(32 * 24 + 1).await;
    shop.percent(10, Some("AVANT20"), "20").await;
    shop.at_day(33).await;
    if explicit {
        let recorded = after.record_runtime_defaults(&shop.app).await;
        assert!(recorded.expect("recorded") > 0);
    }
    after
        .project_channel(&shop.app, shop.channel)
        .await
        .expect("projection");
    let reduced =
        sqlx::query_scalar("SELECT count(*) FROM cart_offer_intervals WHERE unit_amount = 80")
            .fetch_one(&shop.owner)
            .await
            .expect("intervals");
    let restarted: bool = sqlx::query_scalar(
        "SELECT trusted_since > cart_offer_clock() - interval '1 hour'
         FROM cart_offer_channels WHERE channel_id = $1",
    )
    .bind(shop.channel)
    .fetch_one(&shop.owner)
    .await
    .expect("epoch");
    assert!(restarted, "the coverage starts again");
    (channel_health(&shop).await, reduced)
}

/// P14I-086: both ways to recover give the same history.
#[sqlx::test(migrations = "./migrations")]
async fn a13_an_explicit_recovery_keeps_the_uncertain_period(owner: PgPool) {
    assert_eq!(
        defaults_recorded_after_a_refusal(owner, true).await,
        ("warming".to_owned(), 0)
    );
}

/// P14I-086, control: the next pass records them.
#[sqlx::test(migrations = "./migrations")]
async fn a13_an_implicit_recovery_keeps_the_uncertain_period(owner: PgPool) {
    assert_eq!(
        defaults_recorded_after_a_refusal(owner, false).await,
        ("warming".to_owned(), 0)
    );
}

/// P14I-087: a restart switches transfer off. Preparing products right after the defaults were
/// recorded gives an output that can be published, twice without a second effect.
async fn prepared_after_a_start(owner: PgPool, recorded_first: bool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.project().await;
    shop.at_day(32).await;
    shop.project().await;
    shop.at_hour(32 * 24 + 1).await;
    shop.percent(10, Some("AVANT20"), "20").await;
    shop.at_day(33).await;
    let after = bank_transfer_engine(&shop, false);
    if recorded_first {
        let recorded = after.record_startup_defaults(&shop.app, 1).await;
        assert!(recorded.expect("recorded") > 0);
    }
    let mut conn = shop.app.acquire().await.expect("connection");
    let output = after
        .prepare_products(&mut conn, shop.channel, &[product])
        .await
        .expect("prepared")
        .expect("something to publish");
    let (published, skipped) = output.publish(&mut conn).await.expect("published");
    assert!(published > 0 && skipped == 0);
    let again = output.publish(&mut conn).await.expect("again");
    assert_eq!(again, (0, published), "idempotent");
}

/// P14I-087: the defaults were recorded by the start of the server.
#[sqlx::test(migrations = "./migrations")]
async fn a14_a_preparation_after_a_start_can_be_published(owner: PgPool) {
    prepared_after_a_start(owner, true).await;
}

/// P14I-087, control: the preparation records them itself.
#[sqlx::test(migrations = "./migrations")]
async fn a14_a_preparation_that_records_the_defaults_can_be_published(owner: PgPool) {
    prepared_after_a_start(owner, false).await;
}
