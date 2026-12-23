//! Free offers and nominal thresholds (A18, A21).

use gelyan_core::promotions::{
    Announcement, CouponMode, PersonalReason, RuleActionType, RuleConditions,
};
use gelyan_types::GelyanError;
use sqlx::PgPool;

use crate::support::{Shop, dec, merchandise};

fn field_error(err: &GelyanError, field: &str) -> bool {
    matches!(err, GelyanError::Validation { fields, .. } if fields.contains_key(field))
}

async fn shop_at_day_32(owner: PgPool) -> (Shop, uuid::Uuid, uuid::Uuid) {
    let shop = Shop::open_with_shipping(owner, dec("5")).await;
    let hoodie = shop.product("HOODIE", "100").await;
    let book = shop.product("LIVRE", "20").await;
    shop.at_day(32).await;
    shop.project().await;
    (shop, hoodie, book)
}

/// A18: a 100 % rule with shipping that reaches every product is refused, automatic or coded.
#[sqlx::test(migrations = "./migrations")]
async fn a18_universal_free_rule_is_refused(owner: PgPool) {
    let (shop, _, _) = shop_at_day_32(owner).await;
    for code in [None, Some("TOUTGRATUIT")] {
        let mut input = shop.draft("Tout gratuit", 10, code, RuleActionType::Percent, "100");
        input.applies_to_shipping = true;
        let err = gelyan_core::promotions::create_sales_rule(&shop.app, &input, &shop.carriers)
            .await
            .expect_err("universal free");
        assert!(field_error(&err, "action_value"), "{err:?}");
    }
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM cart_offer_intervals WHERE unit_amount = 0")
            .fetch_one(&shop.owner)
            .await
            .expect("intervals");
    assert_eq!(count, 0);
}

/// A18: a free hoodie with its shipping is a universal free offer while the hoodie is the only
/// product; once a paid book can sit beside it, the offer is admissible, orders still need
/// something to pay, and the €0 it records blocks the next claim.
#[sqlx::test(migrations = "./migrations")]
async fn a18_free_scope_is_universal_until_a_companion_exists(owner: PgPool) {
    let shop = Shop::open_with_shipping(owner, dec("5")).await;
    let hoodie = shop.product("HOODIE", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut input = shop.draft(
        "Hoodie offert",
        10,
        Some("HOODIEOFFERT"),
        RuleActionType::Percent,
        "100",
    );
    input.applies_to_shipping = true;
    input.conditions = RuleConditions {
        include_skus: vec!["HOODIE".to_owned()],
        ..RuleConditions::default()
    };
    let err = gelyan_core::promotions::create_sales_rule(&shop.app, &input, &shop.carriers)
        .await
        .expect_err("every product would be free");
    assert!(field_error(&err, "action_value"), "{err:?}");

    let book = shop.product("LIVRE", "20").await;
    let free = shop.create(&input).await.id;
    shop.project().await;
    let alone = shop
        .ship(&shop.basket(&[(hoodie, 1)], Some("HOODIEOFFERT")).await)
        .await;
    assert_eq!(alone.cart.grand_total.amount, dec("0"));
    let refused = shop
        .place(&shop.checkout(&alone))
        .await
        .expect_err("nothing to pay");
    assert!(
        matches!(&refused, GelyanError::Conflict { code, .. } if code == "order_total_zero"),
        "{refused:?}"
    );
    let pair = shop
        .ship(
            &shop
                .basket(&[(hoodie, 1), (book, 1)], Some("HOODIEOFFERT"))
                .await,
        )
        .await;
    assert_eq!(pair.cart.grand_total.amount, dec("20"));
    let placed = shop
        .place(&shop.checkout(&pair))
        .await
        .expect("paid companion");
    assert_eq!(placed.grand_total.amount, dec("20"));

    shop.deactivate(free).await;
    shop.at_day(33).await;
    let next = shop.percent(20, Some("HIVER10"), "10").await;
    shop.project().await;
    assert!(
        shop.references(next, hoodie).await.is_empty(),
        "a €0 prior price is never reduced"
    );
    let basket = shop
        .ship(&shop.basket(&[(hoodie, 1)], Some("HIVER10")).await)
        .await;
    assert_eq!(
        basket.cart.grand_total.amount,
        dec("105"),
        "never €5, never a new free offer"
    );
}

/// A18: with a paid companion the free hoodie is a real €0 price, and no later claim starts
/// from €100 while it stays in the 30-day window.
#[sqlx::test(migrations = "./migrations")]
async fn a18_free_line_with_paid_companion_blocks_the_next_claim(owner: PgPool) {
    let (shop, hoodie, book) = shop_at_day_32(owner).await;
    let mut input = shop.draft(
        "Hoodie offert",
        10,
        Some("HOODIEOFFERT"),
        RuleActionType::Percent,
        "100",
    );
    input.conditions = RuleConditions {
        include_skus: vec!["HOODIE".to_owned()],
        ..RuleConditions::default()
    };
    let free = shop.create(&input).await.id;
    shop.project().await;
    let pair = shop
        .basket(&[(hoodie, 1), (book, 1)], Some("HOODIEOFFERT"))
        .await;
    let pair = shop.ship(&pair).await;
    assert_eq!(pair.cart.grand_total.amount, dec("25"));
    shop.deactivate(free).await;
    shop.at_day(33).await;
    shop.project().await;

    let next = shop.percent(20, Some("HIVER10"), "10").await;
    shop.project().await;
    assert!(shop.references(next, hoodie).await.is_empty());
    let evidence =
        gelyan_core::offers::list_rule_references(&shop.app, next, Some("HOODIE"), 1, 100)
            .await
            .expect("evidence");
    let french = evidence
        .items
        .iter()
        .find(|r| r.destinations.iter().any(|d| d == "FR") && r.customer_group_name != "B2B")
        .expect("French guests");
    assert_eq!(
        french.reason,
        Some(gelyan_core::offers::OfferBlock::NotPayable)
    );
    assert!(
        french.next_check_at.is_some(),
        "the block lifts when the €0 leaves the window"
    );
    assert_eq!(
        shop.pays(hoodie, Some("HIVER10")).await,
        dec("100"),
        "no claim below €0"
    );
}

/// A21: a €0.01 minimum stays announced; a minimum more precise than the currency is refused; a
/// €150 minimum on €100 units is a basket condition without any reference.
#[sqlx::test(migrations = "./migrations")]
async fn a21_nominal_thresholds(owner: PgPool) {
    let (shop, hoodie, _) = shop_at_day_32(owner).await;
    let with_minimum = |name: &str, code: &str, minimum: &str| {
        let mut input = shop.draft(name, 10, Some(code), RuleActionType::Percent, "20");
        input.conditions = RuleConditions {
            min_subtotal: Some(dec(minimum)),
            ..RuleConditions::default()
        };
        input
    };
    let cent = shop
        .create(&with_minimum("Un centime", "CENTIME", "0.01"))
        .await;
    assert_eq!(cent.classification.as_str(), "announced");

    let err = gelyan_core::promotions::create_sales_rule(
        &shop.app,
        &with_minimum("Millième", "MILLIEME", "0.001"),
        &shop.carriers,
    )
    .await
    .expect_err("too precise");
    assert!(field_error(&err, "conditions.min_subtotal"), "{err:?}");

    let two_cents = shop
        .create(&{
            let mut input = with_minimum("Deux centimes", "DEUXCENTS", "0.02");
            input.priority = 20;
            input
        })
        .await;
    assert_eq!(
        two_cents.classification.as_str(),
        "announced",
        "one unit reaches it"
    );

    let basket = shop
        .create(&{
            let mut input = with_minimum("Panier 150", "PANIER150", "150");
            input.priority = 30;
            input
        })
        .await;
    assert_eq!(basket.classification.as_str(), "conditional");
    shop.project().await;
    assert!(shop.references(basket.id, hoodie).await.is_empty());
    assert_eq!(shop.pays(hoodie, Some("PANIER150")).await, dec("100"));
    let two = shop.basket(&[(hoodie, 2)], Some("PANIER150")).await;
    assert_eq!(
        merchandise(&two.cart),
        dec("160"),
        "−20 % of the current €200"
    );
}

/// A21: personal is refused for automatic and shared codes; generated codes need a reason and the
/// attestation of an individual distribution.
#[sqlx::test(migrations = "./migrations")]
async fn a21_personal_needs_individual_codes(owner: PgPool) {
    let (shop, _, _) = shop_at_day_32(owner).await;
    for code in [None, Some("PERSO20")] {
        let mut input = shop.draft("Perso", 10, code, RuleActionType::Percent, "20");
        input.announcement = Some(Announcement::Personal);
        input.personal_reason = Some(PersonalReason::Birthday);
        input.individual_distribution_confirmed = true;
        let err = gelyan_core::promotions::create_sales_rule(&shop.app, &input, &shop.carriers)
            .await
            .expect_err("personal shared");
        assert!(field_error(&err, "announcement"), "{err:?}");
    }
    let mut input = shop.draft("Anniversaire", 10, None, RuleActionType::Percent, "20");
    input.coupon_mode = CouponMode::Generated;
    input.announcement = Some(Announcement::Personal);
    let err = gelyan_core::promotions::create_sales_rule(&shop.app, &input, &shop.carriers)
        .await
        .expect_err("no reason");
    assert!(field_error(&err, "personal_reason"), "{err:?}");
    input.personal_reason = Some(PersonalReason::Birthday);
    let err = gelyan_core::promotions::create_sales_rule(&shop.app, &input, &shop.carriers)
        .await
        .expect_err("no attestation");
    assert!(
        field_error(&err, "individual_distribution_confirmed"),
        "{err:?}"
    );
    input.individual_distribution_confirmed = true;
    let created = shop.create(&input).await;
    assert_eq!(created.classification.as_str(), "personal");
}

async fn rule_state(shop: &Shop, rule: uuid::Uuid) -> (bool, String, Option<String>) {
    sqlx::query_as("SELECT is_active, offer_class, review_reason FROM sales_rules WHERE id = $1")
        .bind(rule)
        .fetch_one(&shop.owner)
        .await
        .expect("rule")
}

fn threshold_code(
    shop: &Shop,
    minimum: &str,
    from_day: i64,
    to_day: i64,
) -> gelyan_core::promotions::UpsertSalesRuleInput {
    let mut input = shop.draft("Seuil", 10, Some("SEUIL20"), RuleActionType::Percent, "20");
    input.valid_from = shop.day(from_day);
    input.valid_to = Some(shop.day(to_day));
    input.conditions = RuleConditions {
        min_subtotal: Some(dec(minimum)),
        ..RuleConditions::default()
    };
    input
}

/// P14I-019: the threshold is read on the effective unit price, catalogue promotion included, for
/// the whole campaign: an offer no single unit can reach stays conditional and keeps the current
/// price as its base.
#[sqlx::test(migrations = "./migrations")]
async fn a21_threshold_uses_the_effective_unit_price(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(20).await;
    shop.price(product, "50").await;
    shop.at_day(22).await;
    shop.price(product, "100").await;
    shop.sale(product, "80", 32, 50).await;
    shop.at_day(33).await;
    let rule = shop.create(&threshold_code(&shop, "90", 33, 48)).await.id;
    assert_eq!(
        rule_state(&shop, rule).await,
        (true, "conditional".to_owned(), None)
    );
    shop.at_day(34).await;
    shop.project().await;
    let two = shop.basket(&[(product, 2)], Some("SEUIL20")).await;
    assert_eq!(
        merchandise(&two.cart),
        dec("128"),
        "−20 % on 160 €, never on 50 €"
    );
    assert!(two.cart.items[0].cart_reductions.is_empty());

    // A promotion that ends before the code lets one unit reach 90 € afterwards: announced.
    let other = shop.product("GILET", "100").await;
    let mut late = threshold_code(&shop, "90", 34, 48);
    late.name = "Seuil gilet".to_owned();
    late.single_coupon_code = Some("GILET20".to_owned());
    late.priority = 11;
    late.conditions.include_skus = vec!["GILET".to_owned()];
    shop.sale(other, "80", 32, 40).await;
    let announced = shop.create(&late).await.id;
    assert_eq!(
        rule_state(&shop, announced).await,
        (true, "announced".to_owned(), None)
    );

    // Removing the promotion early would turn the first offer into an announced reduction: it is
    // suspended for review instead.
    shop.sql(&format!(
        "DELETE FROM product_promotions WHERE product_id = '{product}'"
    ))
    .await;
    assert_eq!(
        rule_state(&shop, rule).await,
        (
            false,
            "announced".to_owned(),
            Some("ambiguous_threshold".to_owned())
        )
    );
}

/// 100 € before tax at 20 %: 120 € including tax, below a 121 € threshold.
async fn net_priced_threshold(owner: PgPool) -> (Shop, uuid::Uuid, uuid::Uuid) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.sql(&format!(
        "UPDATE product_prices SET tax_included = FALSE WHERE product_id = '{product}'"
    ))
    .await;
    shop.at_day(32).await;
    shop.project().await;
    let mut input = threshold_code(&shop, "121", 0, 90);
    input.valid_from = "2020-01-01T00:00:00Z".to_owned();
    let rule = shop.create(&input).await.id;
    assert_eq!(
        rule_state(&shop, rule).await,
        (true, "conditional".to_owned(), None)
    );
    shop.project().await;
    assert_eq!(shop.pays(product, Some("SEUIL20")).await, dec("120"));
    (shop, product, rule)
}

/// P14I-028: a tax rate change that lets one unit reach the threshold suspends the offer.
#[sqlx::test(migrations = "./migrations")]
async fn a21_tax_change_reaching_the_threshold_suspends_the_offer(owner: PgPool) {
    let (shop, product, rule) = net_priced_threshold(owner).await;
    shop.sql(
        "UPDATE tax_rules SET rate = 22 WHERE country_code = 'FR' AND rate = 20
           AND product_tax_class_id = (SELECT id FROM tax_classes WHERE code = 'product_standard')",
    )
    .await;
    assert_eq!(
        rule_state(&shop, rule).await,
        (
            false,
            "announced".to_owned(),
            Some("ambiguous_threshold".to_owned())
        )
    );
    shop.project().await;
    let basket = shop.basket(&[(product, 1)], None).await;
    assert_eq!(merchandise(&basket.cart), dec("122"));
    let refused = shop.apply(&basket.token, "SEUIL20").await;
    assert!(refused.is_err(), "never 97,60 €: {refused:?}");
}

/// P14I-028: a scheduled rate counts as soon as it is saved.
#[sqlx::test(migrations = "./migrations")]
async fn a21_scheduled_tax_change_suspends_the_offer(owner: PgPool) {
    let (shop, _, rule) = net_priced_threshold(owner).await;
    let from = shop.day(60);
    shop.sql(&format!(
        "BEGIN;
         SELECT cart_offer_take_guard(NULL);
         UPDATE tax_rules SET valid_period = tstzrange(lower(valid_period), '{from}', '[)')
         WHERE country_code = 'FR' AND rate = 20 AND upper_inf(valid_period)
           AND product_tax_class_id = (SELECT id FROM tax_classes WHERE code = 'product_standard');
         INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id, country_code, rate, name,
                                valid_period)
         SELECT product_tax_class_id, customer_tax_class_id, 'FR', 22, 'TVA future',
                tstzrange('{from}', NULL, '[)')
         FROM tax_rules WHERE country_code = 'FR' AND rate = 20
           AND product_tax_class_id = (SELECT id FROM tax_classes WHERE code = 'product_standard');
         COMMIT;"
    ))
    .await;
    assert_eq!(
        rule_state(&shop, rule).await,
        (
            false,
            "announced".to_owned(),
            Some("ambiguous_threshold".to_owned())
        )
    );
}

/// P14I-009: a progressive step at 100 % with shipping is checked like the first value, by the
/// service and by the database, and a scope change that makes it universal suspends the rule.
#[sqlx::test(migrations = "./migrations")]
async fn a18_free_step_is_checked_like_the_first_value(owner: PgPool) {
    use gelyan_core::promotions::ProgressiveStepInput;
    let (shop, _, book) = shop_at_day_32(owner).await;
    let steps = |shop: &Shop| {
        vec![
            ProgressiveStepInput {
                starts_at: shop.day(33),
                ends_at: shop.day(40),
                action_value: dec("20"),
            },
            ProgressiveStepInput {
                starts_at: shop.day(40),
                ends_at: shop.day(50),
                action_value: dec("100"),
            },
        ]
    };
    shop.at_day(33).await;
    for code in [None, Some("PALIERS")] {
        let mut input = shop.draft("Paliers", 10, code, RuleActionType::Percent, "20");
        input.applies_to_shipping = true;
        input.valid_from = shop.day(33);
        input.valid_to = Some(shop.day(50));
        input.progressive_steps = steps(&shop);
        let err = gelyan_core::promotions::create_sales_rule(&shop.app, &input, &shop.carriers)
            .await
            .expect_err("free at the second step");
        assert!(field_error(&err, "progressive_steps"), "{err:?}");
    }
    // Filters that leave no product out: only the database can tell.
    let mut input = shop.draft(
        "Paliers",
        10,
        Some("PALIERS"),
        RuleActionType::Percent,
        "20",
    );
    input.applies_to_shipping = true;
    input.valid_from = shop.day(33);
    input.valid_to = Some(shop.day(50));
    input.progressive_steps = steps(&shop);
    input.conditions = RuleConditions {
        include_skus: vec!["HOODIE".to_owned(), "LIVRE".to_owned()],
        ..RuleConditions::default()
    };
    let err = gelyan_core::promotions::create_sales_rule(&shop.app, &input, &shop.carriers)
        .await
        .expect_err("every product is reached");
    assert!(field_error(&err, "progressive_steps"), "{err:?}");

    // The hoodie alone is admissible while the book can be paid beside it.
    input.conditions.include_skus = vec!["HOODIE".to_owned()];
    let rule = shop.create(&input).await.id;
    assert!(rule_state(&shop, rule).await.0);
    shop.sql(&format!(
        "DELETE FROM product_channels WHERE product_id = '{book}'"
    ))
    .await;
    let (active, _, reason) = rule_state(&shop, rule).await;
    assert!(!active);
    assert_eq!(reason.as_deref(), Some("universal_free"));
    let free: i64 =
        sqlx::query_scalar("SELECT count(*) FROM cart_offer_intervals WHERE unit_amount = 0")
            .fetch_one(&shop.owner)
            .await
            .expect("intervals");
    assert_eq!(free, 0, "no free price was ever recorded");
}

/// P14I-008, P14I-015: the server tells, before any write, what saving a draft publishes and
/// whether its scope must be confirmed.
#[sqlx::test(migrations = "./migrations")]
async fn a24_publication_preview_decides_the_confirmation(owner: PgPool) {
    use gelyan_core::promotions::{OfferClass, preview_sales_rule_publication};
    let (shop, _, _) = shop_at_day_32(owner).await;
    shop.product("GILET", "100").await;
    shop.project().await;
    let preview = |rule: Option<uuid::Uuid>,
                   input: gelyan_core::promotions::UpsertSalesRuleInput| {
        let app = shop.app.clone();
        let carriers = shop.carriers.clone();
        async move {
            preview_sales_rule_publication(&app, rule, &input, &carriers)
                .await
                .expect("preview")
        }
    };
    let mut tiny = shop.draft("Seuil", 10, Some("SEUIL"), RuleActionType::Percent, "20");
    tiny.conditions = RuleConditions {
        min_subtotal: Some(dec("0.02")),
        ..RuleConditions::default()
    };
    let announced = preview(None, tiny.clone()).await;
    assert_eq!(announced.classification, OfferClass::Announced);
    assert!(announced.needs_confirmation);
    assert!(announced.scope.affected_count > 0, "{announced:?}");
    let mut high = tiny.clone();
    high.conditions.min_subtotal = Some(dec("150"));
    let conditional = preview(None, high).await;
    assert_eq!(conditional.classification, OfferClass::Conditional);
    assert!(!conditional.needs_confirmation);

    let mut hoodie = shop.draft(
        "Hoodie",
        10,
        Some("HOODIE20"),
        RuleActionType::Percent,
        "20",
    );
    hoodie.conditions = RuleConditions {
        include_skus: vec!["HOODIE".to_owned()],
        ..RuleConditions::default()
    };
    let saved = shop.create(&hoodie).await.id;
    let mut renamed = hoodie.clone();
    renamed.name = "Hoodie d’hiver".to_owned();
    let editorial = preview(Some(saved), renamed).await;
    assert!(!editorial.needs_confirmation, "{editorial:?}");
    assert_eq!(editorial.new_count, 0);
    let mut wider = hoodie.clone();
    wider.conditions.include_skus.push("GILET".to_owned());
    let extended = preview(Some(saved), wider).await;
    assert!(extended.needs_confirmation);
    assert_eq!(extended.new_count, 1);
    let mut deeper = hoodie.clone();
    deeper.action_value = dec("30");
    assert!(
        preview(Some(saved), deeper).await.needs_confirmation,
        "new terms"
    );

    // P14I-042: a wider audience is confirmed like a wider scope, and told apart from it.
    let mut guests = hoodie.clone();
    guests.single_coupon_code = Some("INVITES20".to_owned());
    guests.priority = 11;
    guests.customer_group_ids = vec![shop.guest];
    guests.conditions.destination_countries = vec!["FR".to_owned()];
    let guests_saved = shop.create(&guests).await.id;
    let mut others = guests.clone();
    others.customer_group_ids.clone_from(&shop.groups);
    let groups = preview(Some(guests_saved), others).await;
    assert!(groups.needs_confirmation, "{groups:?}");
    assert_eq!(groups.new_count, 0);
    let mut added: Vec<uuid::Uuid> = shop
        .groups
        .iter()
        .copied()
        .filter(|group| *group != shop.guest)
        .collect();
    added.sort_unstable();
    assert!(!added.is_empty());
    assert_eq!(groups.added_group_ids, added);
    assert!(groups.added_countries.is_empty() && !groups.opens_all_countries);
    let mut belgium = guests.clone();
    belgium
        .conditions
        .destination_countries
        .push("BE".to_owned());
    let country = preview(Some(guests_saved), belgium).await;
    assert!(country.needs_confirmation, "{country:?}");
    assert_eq!(country.added_countries, ["BE"]);
    assert!(country.added_group_ids.is_empty() && !country.opens_all_countries);
    let mut anywhere = guests.clone();
    anywhere.conditions.destination_countries.clear();
    let lifted = preview(Some(guests_saved), anywhere).await;
    assert!(lifted.needs_confirmation, "{lifted:?}");
    assert!(lifted.opens_all_countries);
    assert!(lifted.added_countries.is_empty());
    // Reaching fewer people, or renaming, needs no confirmation.
    let mut narrower = hoodie.clone();
    narrower.customer_group_ids = vec![shop.guest];
    let fewer = preview(Some(saved), narrower).await;
    assert!(!fewer.needs_confirmation, "{fewer:?}");
    assert!(fewer.added_group_ids.is_empty());
    let mut renamed = guests.clone();
    renamed.name = "Invités".to_owned();
    let same = preview(Some(guests_saved), renamed).await;
    assert!(!same.needs_confirmation, "{same:?}");

    let writes: i64 = sqlx::query_scalar("SELECT count(*) FROM sales_rules")
        .fetch_one(&shop.owner)
        .await
        .expect("rules");
    assert_eq!(writes, 2, "a preview writes nothing");
    let audiences: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sales_rule_customer_groups WHERE rule_id = $1")
            .bind(guests_saved)
            .fetch_one(&shop.owner)
            .await
            .expect("groups");
    assert_eq!(audiences, 1, "a preview never widens the saved audience");
}

/// P14I-040: 100 € before tax, 120 € at 20 %, with a low of 50 € before tax on days 20 to 22. A
/// 22 % rate applies from `from` to `to` (open when `None`), 20 % elsewhere. A -20 % code with a
/// 121 € minimum runs from day 33 to 48. Returns its class and what two units cost with it on
/// day 34.
async fn threshold_under_a_rate_period(
    owner: PgPool,
    from: i64,
    to: Option<i64>,
) -> (String, rust_decimal::Decimal) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.sql(&format!(
        "UPDATE product_prices SET tax_included = FALSE WHERE product_id = '{product}'"
    ))
    .await;
    let standard = "country_code = 'FR' AND product_tax_class_id =
                    (SELECT id FROM tax_classes WHERE code = 'product_standard')";
    let (start, end) = (shop.day(from), to.map(|day| shop.day(day)));
    let after = match &end {
        Some(end) => format!(
            "INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id, country_code, rate,
                                    name, valid_period)
             SELECT product_tax_class_id, customer_tax_class_id, 'FR', 20, 'TVA reprise',
                    tstzrange('{end}', NULL, '[)')
             FROM tax_rules WHERE {standard} AND rate = 22;"
        ),
        None => String::new(),
    };
    let end_sql = end
        .as_ref()
        .map_or("NULL".to_owned(), |end| format!("'{end}'"));
    shop.sql(&format!(
        "BEGIN;
         SELECT cart_offer_take_guard(NULL);
         UPDATE tax_rules SET valid_period = tstzrange(lower(valid_period), '{start}', '[)')
         WHERE {standard} AND rate = 20 AND upper_inf(valid_period);
         INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id, country_code, rate, name,
                                valid_period)
         SELECT product_tax_class_id, customer_tax_class_id, 'FR', 22, 'TVA de test',
                tstzrange('{start}', {end_sql}, '[)')
         FROM tax_rules WHERE {standard} AND rate = 20;
         {after}
         COMMIT;"
    ))
    .await;
    shop.at_day(20).await;
    shop.price(product, "50").await;
    shop.at_day(22).await;
    shop.price(product, "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let rule = shop.create(&threshold_code(&shop, "121", 33, 48)).await.id;
    let (_, class, _) = rule_state(&shop, rule).await;
    shop.at_day(34).await;
    shop.project().await;
    let pair = shop.basket(&[(product, 2)], Some("SEUIL20")).await;
    (class, merchandise(&pair.cart))
}

/// P14I-040: a higher rate that starts after the campaign never makes the offer announced.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_rate_after_the_campaign_keeps_it_conditional(owner: PgPool) {
    assert_eq!(
        threshold_under_a_rate_period(owner, 60, None).await,
        ("conditional".to_owned(), dec("192"))
    );
}

/// P14I-040: a higher rate that ended before the campaign neither.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_rate_before_the_campaign_keeps_it_conditional(owner: PgPool) {
    assert_eq!(
        threshold_under_a_rate_period(owner, 10, Some(33)).await,
        ("conditional".to_owned(), dec("192"))
    );
}

/// P14I-040: a rate that starts exactly when the campaign ends never meets it.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_rate_from_the_campaign_end_keeps_it_conditional(owner: PgPool) {
    assert_eq!(
        threshold_under_a_rate_period(owner, 48, None).await,
        ("conditional".to_owned(), dec("192"))
    );
}

/// P14I-040: a higher rate during the campaign lets one unit reach the minimum: announced.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_rate_during_the_campaign_makes_it_announced(owner: PgPool) {
    let (class, _) = threshold_under_a_rate_period(owner, 40, Some(45)).await;
    assert_eq!(class, "announced");
}

/// P14I-046: 100 € before tax, 120 € at 20 % for guests, with a low of 50 € before tax on days 20
/// to 22. A customer tax class taxes the product at 22 %, and belongs to a group only when
/// `grouped`. A -20 % code with a 121 € minimum runs from day 33 to 48 for guests, and for that
/// group when `reached`. Returns the class of the preview, the class saved and what two units cost
/// a guest with the code on day 34.
async fn threshold_beside_another_class(
    owner: PgPool,
    grouped: bool,
    reached: bool,
) -> (
    gelyan_core::promotions::OfferClass,
    String,
    rust_decimal::Decimal,
) {
    use gelyan_core::promotions::preview_sales_rule_publication;
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.sql(&format!(
        "UPDATE product_prices SET tax_included = FALSE WHERE product_id = '{product}'"
    ))
    .await;
    let group = if grouped {
        "INSERT INTO customer_groups (code, name, tax_class_id)
         SELECT 'test', 'Groupe de test', id FROM tax_classes WHERE code = 'customer_test';"
    } else {
        ""
    };
    shop.sql(&format!(
        "BEGIN;
         SELECT cart_offer_take_guard(NULL);
         INSERT INTO tax_classes (code, name, class_type)
         VALUES ('customer_test', 'Classe de test', 'customer');
         INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id, country_code, rate, name,
                                valid_period)
         SELECT tr.product_tax_class_id, (SELECT id FROM tax_classes WHERE code = 'customer_test'),
                'FR', 22, 'TVA de test', tr.valid_period
         FROM tax_rules tr JOIN customer_groups g ON g.tax_class_id = tr.customer_tax_class_id
         WHERE g.code = 'guest' AND tr.country_code = 'FR' AND tr.rate = 20
           AND tr.product_tax_class_id = (SELECT id FROM tax_classes WHERE code = 'product_standard');
         {group}
         COMMIT;"
    ))
    .await;
    shop.at_day(20).await;
    shop.price(product, "50").await;
    shop.at_day(22).await;
    shop.price(product, "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut input = threshold_code(&shop, "121", 33, 48);
    input.customer_group_ids = vec![shop.guest];
    if reached {
        let test: uuid::Uuid =
            sqlx::query_scalar("SELECT id FROM customer_groups WHERE code = 'test'")
                .fetch_one(&shop.owner)
                .await
                .expect("test group");
        input.customer_group_ids.push(test);
    }
    let preview = preview_sales_rule_publication(&shop.app, None, &input, &shop.carriers)
        .await
        .expect("preview");
    let rule = shop.create(&input).await.id;
    let (_, class, _) = rule_state(&shop, rule).await;
    shop.at_day(34).await;
    shop.project().await;
    let pair = shop.basket(&[(product, 2)], Some("SEUIL20")).await;
    (preview.classification, class, merchandise(&pair.cart))
}

/// P14I-046: a class no customer belongs to never makes the offer announced: 192 €, never 96 €.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_class_without_group_keeps_it_conditional(owner: PgPool) {
    use gelyan_core::promotions::OfferClass;
    assert_eq!(
        threshold_beside_another_class(owner, false, false).await,
        (
            OfferClass::Conditional,
            "conditional".to_owned(),
            dec("192")
        )
    );
}

/// P14I-046: a group the offer leaves out never makes it announced either.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_group_left_out_keeps_it_conditional(owner: PgPool) {
    use gelyan_core::promotions::OfferClass;
    assert_eq!(
        threshold_beside_another_class(owner, true, false).await,
        (
            OfferClass::Conditional,
            "conditional".to_owned(),
            dec("192")
        )
    );
}

/// P14I-046: a group the offer reaches, whose rate lets one unit reach the minimum, makes it
/// announced: in the preview, in the saved rule and in the cart.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_group_reached_makes_it_announced(owner: PgPool) {
    use gelyan_core::promotions::OfferClass;
    let (preview, saved, _) = threshold_beside_another_class(owner, true, true).await;
    assert_eq!(
        (preview, saved),
        (OfferClass::Announced, "announced".to_owned())
    );
}

/// P14I-046: the class is decided for the recorded groups. A group added apart from the service to
/// an active conditional offer, which would make it announced, is refused at commit.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_group_added_apart_from_the_service_is_refused(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.sql(&format!(
        "UPDATE product_prices SET tax_included = FALSE WHERE product_id = '{product}'"
    ))
    .await;
    shop.at_day(32).await;
    shop.project().await;
    let mut input = threshold_code(&shop, "150", 0, 48);
    input.valid_from = "2020-01-01T00:00:00Z".to_owned();
    input.customer_group_ids = vec![shop.guest];
    let rule = shop.create(&input).await.id;
    assert_eq!(rule_state(&shop, rule).await.1, "conditional");
    shop.sql(
        "BEGIN;
         SELECT cart_offer_take_guard(NULL);
         INSERT INTO tax_classes (code, name, class_type)
         VALUES ('customer_test', 'Classe de test', 'customer');
         INSERT INTO customer_groups (code, name, tax_class_id)
         SELECT 'test', 'Groupe de test', id FROM tax_classes WHERE code = 'customer_test';
         INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id, country_code, rate, name,
                                valid_period)
         SELECT tr.product_tax_class_id, (SELECT id FROM tax_classes WHERE code = 'customer_test'),
                'FR', 200, 'TVA de test', tr.valid_period
         FROM tax_rules tr JOIN customer_groups g ON g.tax_class_id = tr.customer_tax_class_id
         WHERE g.code = 'guest' AND tr.country_code = 'FR' AND tr.rate = 20
           AND tr.product_tax_class_id = (SELECT id FROM tax_classes WHERE code = 'product_standard');
         COMMIT;"
    )
    .await;
    assert_eq!(
        rule_state(&shop, rule).await.1,
        "conditional",
        "a class nobody of the audience has changes nothing"
    );
    let refused = sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "BEGIN;
         SELECT cart_offer_take_guard(NULL);
         INSERT INTO sales_rule_customer_groups (rule_id, customer_group_id)
         SELECT '{rule}', id FROM customer_groups WHERE code = 'test';
         COMMIT;"
    )))
    .execute(&shop.app)
    .await;
    let message = format!("{refused:?}");
    assert!(
        message.contains("chk_sales_rules_offer_audience"),
        "{message}"
    );
    assert_eq!(
        rule_state(&shop, rule).await,
        (true, "conditional".to_owned(), None)
    );
}

/// Why the 300 € GANTS cannot use the code of [`threshold_beside_an_ineligible_product`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum LeftOut {
    /// On promotion at 200 € for days 31 to 50, and the code excludes products on sale.
    OnSale,
    /// Archived on day 32.
    Archived,
}

/// P14I-054: PULL at 100 €, with a low of 50 € on days 20 to 22, beside GANTS at 300 €, which the
/// code cannot reach. A -20 % code from 150 € runs from day 33 to 48: no single unit it reduces
/// ever costs 150 €, so it stays a basket condition in the preview, in the saved rule, in the cart
/// and in the order.
async fn threshold_beside_an_ineligible_product(
    owner: PgPool,
    left_out: LeftOut,
) -> (Shop, uuid::Uuid, uuid::Uuid) {
    use gelyan_core::promotions::{OfferClass, preview_sales_rule_publication};
    let shop = Shop::open_with_shipping(owner, dec("5")).await;
    let jumper = shop.product("PULL", "100").await;
    let gloves = shop.product("GANTS", "300").await;
    shop.at_day(20).await;
    shop.price(jumper, "50").await;
    shop.at_day(22).await;
    shop.price(jumper, "100").await;
    if left_out == LeftOut::OnSale {
        shop.sale(gloves, "200", 31, 50).await;
    }
    shop.at_day(32).await;
    if left_out == LeftOut::Archived {
        shop.sql(&format!(
            "UPDATE products SET status = 'archived' WHERE id = '{gloves}'"
        ))
        .await;
    }
    shop.project().await;
    shop.at_day(33).await;
    let mut input = threshold_code(&shop, "150", 33, 48);
    input.conditions.exclude_on_sale = left_out == LeftOut::OnSale;
    let preview = preview_sales_rule_publication(&shop.app, None, &input, &shop.carriers)
        .await
        .expect("preview");
    assert_eq!(preview.classification, OfferClass::Conditional);
    let rule = shop.create(&input).await.id;
    assert_eq!(
        rule_state(&shop, rule).await,
        (true, "conditional".to_owned(), None)
    );
    shop.project().await;
    let pair = shop.basket(&[(jumper, 2)], Some("SEUIL20")).await;
    let pair = shop.ship(&pair).await;
    assert_eq!(merchandise(&pair.cart), dec("160"), "never 80 €");
    let placed = shop.place(&shop.checkout(&pair)).await.expect("order");
    assert_eq!(placed.grand_total.amount, dec("165"), "never 85 €");
    (shop, gloves, rule)
}

/// P14I-054: the promotion that keeps GANTS out of the code ends before the code does. One unit
/// then reaches the minimum: the offer is suspended for review, and reactivating it announces a
/// reduction the merchant confirms.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_product_the_code_excludes_on_sale_keeps_it_conditional(owner: PgPool) {
    let (shop, gloves, rule) = threshold_beside_an_ineligible_product(owner, LeftOut::OnSale).await;
    let early = shop.day(40);
    let suspended = (
        false,
        "announced".to_owned(),
        Some("ambiguous_threshold".to_owned()),
    );
    shop.sql(&format!(
        "UPDATE product_promotions SET valid_period = tstzrange(lower(valid_period), '{early}', '[)')
         WHERE product_id = '{gloves}'"
    ))
    .await;
    assert_eq!(rule_state(&shop, rule).await, suspended);
    let mut again = threshold_code(&shop, "150", 33, 48);
    again.conditions.exclude_on_sale = true;
    let reactivated = shop.update(rule, &again).await;
    assert_eq!(reactivated.classification.as_str(), "announced");

    // A promotion that is no reduction leaves the product eligible.
    let mut other = threshold_code(&shop, "150", 33, 39);
    other.name = "Seuil avant la fin".to_owned();
    other.single_coupon_code = Some("AVANT20".to_owned());
    other.priority = 11;
    other.conditions.exclude_on_sale = true;
    let before = shop.create(&other).await;
    assert_eq!(before.classification.as_str(), "conditional");
    shop.sql(&format!(
        "UPDATE product_prices SET price = 200 WHERE product_id = '{gloves}'"
    ))
    .await;
    assert_eq!(rule_state(&shop, before.id).await, suspended);
}

/// P14I-054: an archived product reaches no threshold. Publishing it again does.
#[sqlx::test(migrations = "./migrations")]
async fn a21_an_archived_product_keeps_it_conditional(owner: PgPool) {
    let (shop, gloves, rule) =
        threshold_beside_an_ineligible_product(owner, LeftOut::Archived).await;
    shop.sql(&format!(
        "UPDATE products SET status = 'active' WHERE id = '{gloves}'"
    ))
    .await;
    assert_eq!(
        rule_state(&shop, rule).await,
        (
            false,
            "announced".to_owned(),
            Some("ambiguous_threshold".to_owned())
        )
    );
    let reactivated = shop
        .update(rule, &threshold_code(&shop, "150", 33, 48))
        .await;
    assert_eq!(reactivated.classification.as_str(), "announced");
}

async fn rule_count(shop: &Shop) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sales_rules")
        .fetch_one(&shop.owner)
        .await
        .expect("rules")
}

fn publication_changed(err: &GelyanError) -> bool {
    matches!(err, GelyanError::Conflict { code, .. } if code == "sales_rule_publication_changed")
}

/// P14I-050: the merchant previews a -20 % code from 150 € on a 100 € product: conditional, nothing
/// to confirm. Another transaction raises the price to 160 € before the write. The write recomputes
/// the preview under the channel guard: the code would now be announced, which the merchant never
/// confirmed, so nothing is published until a new preview is confirmed.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_catalogue_change_after_the_preview_needs_a_new_confirmation(owner: PgPool) {
    use gelyan_core::promotions::{OfferClass, create_sales_rule, preview_sales_rule_publication};
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut input = threshold_code(&shop, "150", 0, 48);
    input.valid_from = "2020-01-01T00:00:00Z".to_owned();
    let seen = preview_sales_rule_publication(&shop.app, None, &input, &shop.carriers)
        .await
        .expect("preview");
    assert_eq!(seen.classification, OfferClass::Conditional);
    assert!(!seen.needs_confirmation);
    shop.price(product, "160").await;
    input.publication_token = Some(seen.confirmation_token.clone());
    let before = rule_count(&shop).await;
    let refused = create_sales_rule(&shop.app, &input, &shop.carriers).await;
    assert!(
        refused.as_ref().is_err_and(publication_changed),
        "{refused:?}"
    );
    assert_eq!(rule_count(&shop).await, before, "nothing published");

    let again = preview_sales_rule_publication(&shop.app, None, &input, &shop.carriers)
        .await
        .expect("preview again");
    assert_eq!(again.classification, OfferClass::Announced);
    assert!(again.needs_confirmation);
    input.publication_token = Some(again.confirmation_token);
    let rule = shop.create(&input).await.id;
    assert_eq!(
        rule_state(&shop, rule).await,
        (true, "announced".to_owned(), None)
    );
}

/// P14I-050, control: a catalogue revision that changes nothing the merchant confirms keeps the
/// confirmation valid.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_revision_outside_the_confirmed_scope_keeps_the_confirmation(owner: PgPool) {
    use gelyan_core::promotions::preview_sales_rule_publication;
    let shop = Shop::open(owner).await;
    shop.product("PULL", "100").await;
    let other = shop.product("GANTS", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut input = shop.draft(
        "Pull -20",
        10,
        Some("PULL20"),
        RuleActionType::Percent,
        "20",
    );
    input.conditions = RuleConditions {
        include_skus: vec!["PULL".to_owned()],
        ..RuleConditions::default()
    };
    let seen = preview_sales_rule_publication(&shop.app, None, &input, &shop.carriers)
        .await
        .expect("preview");
    assert!(seen.needs_confirmation);
    shop.price(other, "90").await;
    input.publication_token = Some(seen.confirmation_token);
    let rule = shop.create(&input).await.id;
    assert_eq!(
        rule_state(&shop, rule).await,
        (true, "announced".to_owned(), None)
    );
}

/// P14I-050: an announced campaign on PULL is widened to GANTS; the merchant confirms the preview.
/// Before the write a third product joins the category the draft targets: the scope differs from
/// the one confirmed, so the update is refused and the saved campaign is unchanged.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_wider_scope_after_the_confirmation_is_refused(owner: PgPool) {
    use gelyan_core::promotions::{
        get_sales_rule, preview_sales_rule_publication, update_sales_rule,
    };
    let shop = Shop::open(owner).await;
    shop.product("PULL", "100").await;
    shop.product("GANTS", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut input = shop.draft("Hiver", 10, Some("HIVER20"), RuleActionType::Percent, "20");
    input.conditions = RuleConditions {
        include_skus: vec!["PULL".to_owned()],
        ..RuleConditions::default()
    };
    let rule = shop.create(&input).await.id;
    let mut wider = input.clone();
    wider.conditions.include_skus = vec!["PULL".to_owned(), "GANTS".to_owned(), "GILET".to_owned()];
    wider.expected_updated_at = Some(
        get_sales_rule(&shop.app, rule)
            .await
            .expect("rule")
            .updated_at,
    );
    let seen = preview_sales_rule_publication(&shop.app, Some(rule), &wider, &shop.carriers)
        .await
        .expect("preview");
    assert!(seen.needs_confirmation);
    assert_eq!(seen.new_count, 1, "{seen:?}");
    shop.product("GILET", "100").await;
    shop.project().await;
    wider.publication_token = Some(seen.confirmation_token);
    let refused = update_sales_rule(&shop.app, rule, &wider, &shop.carriers).await;
    assert!(
        refused.as_ref().is_err_and(publication_changed),
        "{refused:?}"
    );
    let saved = get_sales_rule(&shop.app, rule).await.expect("rule");
    assert_eq!(saved.conditions.include_skus, vec!["PULL".to_owned()]);
}

/// Tax settings of a shop that sells to Belgium at 21 %: the price before tax is kept abroad, and
/// the destination rate applies when `oss`.
async fn sell_to_belgium(shop: &Shop, oss: bool) {
    let channel = shop.channel;
    shop.sql(&format!(
        "BEGIN;
         SELECT cart_offer_take_guard(NULL);
         INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id, country_code,
             region_code, postcode_pattern, rate, name, priority, valid_period)
         SELECT ptc.id, ctc.id, 'BE', '', '', 21, 'BE TVA 21% (test)', 0,
                tstzrange('2020-01-01T00:00:00Z'::timestamptz, NULL, '[)')
         FROM tax_classes ptc, tax_classes ctc
         WHERE ptc.code = 'product_standard' AND ctc.code = 'customer_retail';
         INSERT INTO config_values (scope_type, scope_id, module_id, path, value_json)
         VALUES ('channel', '{channel}', 'core', 'tax.oss_opted_in', '{oss}'),
                ('channel', '{channel}', 'core', 'tax.eu_cross_border_pricing_policy',
                 '\"fixed_net\"');
         COMMIT;"
    ))
    .await;
}

/// PULL at 100 € including 20 % of tax, with a low of 50 € on days 20 to 22, on day 32.
async fn shop_with_a_past_low(owner: PgPool, oss: bool) -> (Shop, uuid::Uuid) {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    sell_to_belgium(&shop, oss).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(20).await;
    shop.price(product, "50").await;
    shop.at_day(22).await;
    shop.price(product, "100").await;
    shop.at_day(32).await;
    shop.project().await;
    (shop, product)
}

fn code_from(
    shop: &Shop,
    minimum: &str,
    countries: &[&str],
) -> gelyan_core::promotions::UpsertSalesRuleInput {
    let mut input = threshold_code(shop, minimum, 0, 48);
    input.valid_from = "2020-01-01T00:00:00Z".to_owned();
    input.conditions.destination_countries = countries.iter().map(|c| (*c).to_owned()).collect();
    input
}

/// Class of the preview and of the saved code; both must agree.
async fn class_of(
    shop: &Shop,
    input: &gelyan_core::promotions::UpsertSalesRuleInput,
) -> (uuid::Uuid, String) {
    use gelyan_core::promotions::preview_sales_rule_publication;
    let preview = preview_sales_rule_publication(&shop.app, None, input, &shop.carriers)
        .await
        .expect("preview");
    let mut input = input.clone();
    input.publication_token = Some(preview.confirmation_token.clone());
    let rule = shop.create(&input).await.id;
    let (_, saved, _) = rule_state(shop, rule).await;
    assert_eq!(preview.classification.as_str(), saved);
    (rule, saved)
}

/// P14I-066: -20 % in Belgium from `minimum`, where one PULL costs 100,83 €. Returns the class, the
/// references there and the total of an accepted order of one unit.
async fn belgian_code(
    owner: PgPool,
    minimum: &str,
) -> (String, Vec<rust_decimal::Decimal>, rust_decimal::Decimal) {
    let (shop, product) = shop_with_a_past_low(owner, true).await;
    let (rule, class) = class_of(&shop, &code_from(&shop, minimum, &["BE"])).await;
    shop.project().await;
    let basket = shop
        .basket_to(&[(product, 1)], Some("SEUIL20"), "BE", "1000")
        .await;
    let basket = shop.ship(&basket).await;
    let mut order = shop.checkout(&basket);
    order.billing_address.city = "Bruxelles".to_owned();
    order.shipping_address = Some(order.billing_address.clone());
    let placed = shop.place(&order).await.expect("order");
    (
        class,
        shop.references_in(rule, product, "BE").await,
        placed.grand_total.amount,
    )
}

/// P14I-066: 100,01 € is above the French price and below the Belgian one: one unit reaches it
/// where the code applies, so the reduction is announced. 40,34 €, never 80,66 €.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_price_abroad_reaching_the_threshold_makes_it_announced(owner: PgPool) {
    assert_eq!(
        belgian_code(owner, "100.01").await,
        ("announced".to_owned(), vec![dec("50.42")], dec("40.34"))
    );
}

/// P14I-066: the exact Belgian price is still reached by one unit.
#[sqlx::test(migrations = "./migrations")]
async fn a21_the_exact_price_abroad_makes_it_announced(owner: PgPool) {
    assert_eq!(
        belgian_code(owner, "100.83").await,
        ("announced".to_owned(), vec![dec("50.42")], dec("40.34"))
    );
}

/// P14I-066: only the prices of the destinations the code reaches count, in both directions.
#[sqlx::test(migrations = "./migrations")]
async fn a21_only_reachable_destinations_count(owner: PgPool) {
    let (shop, _) = shop_with_a_past_low(owner, true).await;
    for (minimum, countries, expected) in [
        ("100.01", &["FR"][..], "conditional"),
        ("100.00", &["FR"][..], "announced"),
        ("100.84", &["BE"][..], "conditional"),
        ("100.01", &["FR", "BE"][..], "announced"),
        ("100.01", &[][..], "announced"),
        // Tax is removed outside the EU: 83,33 €, whatever the French price.
        ("83.34", &["CH"][..], "conditional"),
        ("83.33", &["CH"][..], "announced"),
        // Guadeloupe is outside the VAT territory, and so is a French address with its postcode.
        ("83.33", &["GP"][..], "announced"),
        ("90.00", &["GP"][..], "conditional"),
        // Monaco is taxed like France.
        ("100.00", &["MC"][..], "announced"),
        // No Dutch rate is recorded: no Dutch cart has a price. Neither has a German one, except
        // in Büsingen, outside the VAT territory.
        ("50.00", &["NL"][..], "conditional"),
        ("83.33", &["DE"][..], "announced"),
        ("83.34", &["DE"][..], "conditional"),
    ] {
        let (rule, class) = class_of(&shop, &code_from(&shop, minimum, countries)).await;
        assert_eq!(class, expected, "{minimum} {countries:?}");
        shop.delete(rule).await;
    }
}

/// P14I-066: without the option, the origin rate applies until the yearly threshold is crossed:
/// either rate may be charged, so a threshold one of them reaches is no real condition.
#[sqlx::test(migrations = "./migrations")]
async fn a21_an_uncertain_rate_never_proves_a_condition(owner: PgPool) {
    let (shop, _) = shop_with_a_past_low(owner, false).await;
    for (minimum, expected) in [("100.01", "announced"), ("100.84", "conditional")] {
        let (rule, class) = class_of(&shop, &code_from(&shop, minimum, &["BE"])).await;
        assert_eq!(class, expected, "{minimum}");
        shop.delete(rule).await;
    }
}

/// P14I-066: a rate for some French postcodes changes the price there, unless a rate of a higher
/// priority always wins.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_rate_for_some_postcodes_counts(owner: PgPool) {
    let (shop, _) = shop_with_a_past_low(owner, true).await;
    shop.sql(
        "INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id, country_code,
             region_code, postcode_pattern, rate, name, priority, valid_period)
         SELECT ptc.id, ctc.id, 'FR', '', '20*', 26, 'Zone de test', 0,
                tstzrange('2020-01-01T00:00:00Z'::timestamptz, NULL, '[)')
         FROM tax_classes ptc, tax_classes ctc
         WHERE ptc.code = 'product_standard' AND ctc.code = 'customer_retail'",
    )
    .await;
    let code = code_from(&shop, "104", &["FR"]);
    let (rule, class) = class_of(&shop, &code).await;
    assert_eq!(class, "announced", "105 € in the zone");
    shop.delete(rule).await;
    shop.sql("UPDATE tax_rules SET priority = -1 WHERE name = 'Zone de test'")
        .await;
    assert_eq!(class_of(&shop, &code).await.1, "conditional");
}

/// P14I-066: keeping the price before tax abroad makes a running conditional offer reachable with
/// one unit: it is suspended for review, like any other tax change.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_new_tax_policy_reaching_the_threshold_suspends_the_offer(owner: PgPool) {
    let (shop, _) = shop_with_a_past_low(owner, true).await;
    let policy = "UPDATE config_values SET value_json = '\"POLICY\"'
                  WHERE path = 'tax.eu_cross_border_pricing_policy'";
    shop.sql(&policy.replace("POLICY", "fixed_gross")).await;
    let (rule, class) = class_of(&shop, &code_from(&shop, "100.01", &["BE"])).await;
    assert_eq!(class, "conditional");
    shop.sql(&policy.replace("POLICY", "fixed_net")).await;
    assert_eq!(
        rule_state(&shop, rule).await,
        (
            false,
            "announced".to_owned(),
            Some("ambiguous_threshold".to_owned())
        )
    );
}

/// P14I-067: PULL at 100 €, with a low of 50 € on days 20 to 22, beside GANTS at 300 €, on
/// promotion at 200 € on days 31 to `sale_end`. On day 33.
async fn threshold_beside_a_running_sale(owner: PgPool, sale_end: i64) -> (Shop, uuid::Uuid) {
    let shop = Shop::open(owner).await;
    let jumper = shop.product("PULL", "100").await;
    let gloves = shop.product("GANTS", "300").await;
    shop.at_day(20).await;
    shop.price(jumper, "50").await;
    shop.at_day(22).await;
    shop.price(jumper, "100").await;
    shop.sale(gloves, "200", 31, sale_end).await;
    shop.at_day(33).await;
    shop.project().await;
    (shop, jumper)
}

/// -20 % from 150 €, products on sale left out, from `from_day` to day 48.
fn code_without_sales(shop: &Shop, from_day: i64) -> gelyan_core::promotions::UpsertSalesRuleInput {
    let mut input = threshold_code(shop, "150", from_day, 48);
    input.conditions.exclude_on_sale = true;
    input
}

/// Total of an accepted order of two jumpers with the code.
async fn two_jumpers(shop: &Shop, jumper: uuid::Uuid) -> rust_decimal::Decimal {
    shop.at_day(34).await;
    shop.project().await;
    let pair = shop.basket(&[(jumper, 2)], Some("SEUIL20")).await;
    let pair = shop.ship(&pair).await;
    let placed = shop.place(&shop.checkout(&pair)).await.expect("order");
    placed.grand_total.amount
}

/// P14I-067: a code created on day 33 but dated from day 30: GANTS was at full price on day 30,
/// before the code existed, and is left out as long as the code can be used. 165 €, never 85 €.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_start_in_the_past_never_reaches_back(owner: PgPool) {
    let (shop, jumper) = threshold_beside_a_running_sale(owner, 50).await;
    let (_, class) = class_of(&shop, &code_without_sales(&shop, 30)).await;
    assert_eq!(class, "conditional");
    assert_eq!(two_jumpers(&shop, jumper).await, dec("165"));
}

/// P14I-067, control: the same code dated from its creation.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_start_at_the_creation_gives_the_same_price(owner: PgPool) {
    let (shop, jumper) = threshold_beside_a_running_sale(owner, 50).await;
    let (_, class) = class_of(&shop, &code_without_sales(&shop, 33)).await;
    assert_eq!(class, "conditional");
    assert_eq!(two_jumpers(&shop, jumper).await, dec("165"));
}

/// P14I-067, control: a sale that ends before the code makes GANTS eligible.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_sale_ending_during_the_code_makes_it_announced(owner: PgPool) {
    let (shop, _) = threshold_beside_a_running_sale(owner, 40).await;
    let (_, class) = class_of(&shop, &code_without_sales(&shop, 30)).await;
    assert_eq!(class, "announced");
}

/// P14I-067: a draft saved while GANTS was at full price and activated during its sale is judged
/// from its activation.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_draft_is_judged_from_its_activation(owner: PgPool) {
    let (shop, jumper) = threshold_beside_a_running_sale(owner, 50).await;
    shop.at_day(30).await;
    let mut draft = code_without_sales(&shop, 30);
    draft.is_active = false;
    let rule = shop.create(&draft).await.id;
    assert_eq!(
        rule_state(&shop, rule).await.1,
        "announced",
        "seen on day 30"
    );
    shop.at_day(33).await;
    draft.is_active = true;
    shop.update(rule, &draft).await;
    assert_eq!(rule_state(&shop, rule).await.1, "conditional");
    assert_eq!(two_jumpers(&shop, jumper).await, dec("165"));
}

/// P14I-067: a campaign announced since GANTS was eligible keeps its class and its frozen price
/// when it is only renamed during the sale. New conditions are judged from now on.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_running_campaign_keeps_its_class_when_renamed(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let jumper = shop.product("PULL", "100").await;
    let gloves = shop.product("GANTS", "300").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut code = code_without_sales(&shop, 32);
    let rule = shop.create(&code).await.id;
    shop.project().await;
    assert_eq!(rule_state(&shop, rule).await.1, "announced");
    shop.sale(gloves, "200", 34, 50).await;
    shop.at_day(35).await;
    shop.project().await;
    code.name = "Seuil renommé".to_owned();
    shop.update(rule, &code).await;
    shop.project().await;
    assert_eq!(rule_state(&shop, rule).await.1, "announced");
    assert_eq!(shop.references(rule, jumper).await, vec![dec("100")]);
    code.conditions.min_subtotal = Some(dec("160"));
    shop.update(rule, &code).await;
    assert_eq!(rule_state(&shop, rule).await.1, "conditional");
}

/// P14I-077: PULL20 (-20 % from 150 €) ran on days 32 to 34 while GANTS cost 300 €. GANTS is on
/// sale at 200 € on days 33 to 50, so no single unit reaches the minimum from day 36 on. Returns
/// the class of the relaunch on day 36 and the total of two jumpers on day 37.
async fn relaunch(owner: PgPool, same_rule: bool) -> (String, rust_decimal::Decimal) {
    use gelyan_core::promotions::preview_sales_rule_publication;
    let shop = Shop::open(owner).await;
    let jumper = shop.product("PULL", "100").await;
    let gloves = shop.product("GANTS", "300").await;
    shop.at_day(20).await;
    shop.price(jumper, "50").await;
    shop.at_day(22).await;
    shop.price(jumper, "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut code = code_without_sales(&shop, 32);
    code.valid_to = Some(shop.day(34));
    let first = shop.create(&code).await.id;
    assert_eq!(rule_state(&shop, first).await.1, "announced");
    shop.project().await;
    shop.sale(gloves, "200", 33, 50).await;
    shop.at_day(36).await;
    shop.project().await;
    code.valid_from = shop.day(36);
    code.valid_to = Some(shop.day(48));
    let saved = same_rule.then_some(first);
    if !same_rule {
        shop.delete(first).await;
    }
    let preview = preview_sales_rule_publication(&shop.app, saved, &code, &shop.carriers)
        .await
        .expect("preview");
    code.publication_token = Some(preview.confirmation_token);
    let rule = match saved {
        Some(rule) => shop.update(rule, &code).await.id,
        None => shop.create(&code).await.id,
    };
    let class = rule_state(&shop, rule).await.1;
    assert_eq!(preview.classification.as_str(), class);
    shop.at_day(37).await;
    shop.project().await;
    let pair = shop.basket(&[(jumper, 2)], Some("SEUIL20")).await;
    let pair = shop.ship(&pair).await;
    let placed = shop.place(&shop.checkout(&pair)).await.expect("order");
    (class, placed.grand_total.amount)
}

/// P14I-077: an expired campaign started again is judged like a new one. 165 €, never 85 €.
#[sqlx::test(migrations = "./migrations")]
async fn a21_an_expired_campaign_is_judged_again(owner: PgPool) {
    assert_eq!(
        relaunch(owner, true).await,
        ("conditional".to_owned(), dec("165"))
    );
}

/// P14I-077, control: the same campaign created again.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_campaign_created_again_gives_the_same_price(owner: PgPool) {
    assert_eq!(
        relaunch(owner, false).await,
        ("conditional".to_owned(), dec("165"))
    );
}

/// P14I-077, P14I-082: a campaign ending on day 40, saved again 1 minute before its end, at its
/// exact end, and later. Only the first is the same campaign.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_campaign_is_continuous_until_its_end(owner: PgPool) {
    use gelyan_core::promotions::preview_sales_rule_publication;
    let shop = Shop::open(owner).await;
    shop.product("PULL", "100").await;
    let gloves = shop.product("GANTS", "300").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut code = code_without_sales(&shop, 32);
    code.valid_to = Some(shop.day(40));
    let rule = shop.create(&code).await.id;
    shop.project().await;
    shop.sale(gloves, "200", 34, 60).await;
    code.valid_to = Some(shop.day(50));
    for (minutes, class, confirm) in [
        (-1, "announced", false),
        (0, "conditional", false),
        (60, "conditional", false),
    ] {
        // A frozen clock: the exact end is an instant like another.
        shop.sql(&format!(
            "CREATE OR REPLACE FUNCTION cart_offer_clock() RETURNS TIMESTAMPTZ
             LANGUAGE sql VOLATILE SET search_path = pg_catalog, pg_temp
             AS $$ SELECT '{}'::timestamptz + interval '{minutes} minutes' $$",
            shop.day(40)
        ))
        .await;
        let preview = preview_sales_rule_publication(&shop.app, Some(rule), &code, &shop.carriers)
            .await
            .expect("preview");
        assert_eq!(
            (preview.classification.as_str(), preview.needs_confirmation),
            (class, confirm),
            "{minutes} minutes"
        );
    }
}
