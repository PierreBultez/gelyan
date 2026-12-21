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
