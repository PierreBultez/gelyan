//! Reference prices over time: A1, A3, A7 to A13.

use gelyan_core::promotions::{
    Announcement, CouponMode, PersonalReason, ProgressiveStepInput, RuleActionType, RuleConditions,
};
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
