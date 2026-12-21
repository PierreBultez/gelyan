//! Offers only count when the cart they describe can really be ordered (review of PR #76, lot 3).

use std::sync::Arc;

use gelyan_core::promotions::{
    CouponNotApplicableReason, ProgressiveStepInput, RuleActionType, RuleConditions,
};
use gelyan_ext::ShippingCarrier;
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{EuOnlyCarrier, Shop, dec, merchandise};

fn only(skus: &[&str]) -> RuleConditions {
    RuleConditions {
        include_skus: skus.iter().map(|sku| (*sku).to_owned()).collect(),
        ..RuleConditions::default()
    }
}

async fn free_intervals(shop: &Shop, product: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM cart_offer_intervals WHERE product_id = $1 AND unit_amount = 0",
    )
    .bind(product)
    .fetch_one(&shop.owner)
    .await
    .expect("intervals")
}

/// Free delivery, PULL and GANTS at 100 €, history covered from day 32.
async fn two_products(owner: PgPool) -> (Shop, Uuid, Uuid) {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let pull = shop.product("PULL", "100").await;
    let gants = shop.product("GANTS", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    (shop, pull, gants)
}

/// P14I-001: a companion that is itself free never proves that a free line can be paid, and no
/// zero enters the history; once both offers end, the next campaign starts from 100 €.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_free_companion_never_proves_a_payment(owner: PgPool) {
    let (shop, pull, gants) = two_products(owner).await;
    let mut code = shop.draft(
        "Pull offert",
        10,
        Some("NOEL20"),
        RuleActionType::Percent,
        "100",
    );
    code.conditions = only(&["PULL"]);
    let code = shop.create(&code).await.id;
    let mut automatic = shop.draft("Gants offerts", 11, None, RuleActionType::Percent, "100");
    automatic.conditions = only(&["GANTS"]);
    let automatic = shop.create(&automatic).await.id;
    shop.project().await;

    let pair = shop
        .ship(&shop.basket(&[(pull, 1), (gants, 1)], Some("NOEL20")).await)
        .await;
    assert!(
        pair.cart.grand_total.amount > dec("0"),
        "{:?}",
        pair.cart.grand_total
    );
    assert_eq!(free_intervals(&shop, pull).await, 0);
    assert_eq!(free_intervals(&shop, gants).await, 0);

    shop.deactivate(code).await;
    shop.deactivate(automatic).await;
    shop.at_day(33).await;
    let mut next = shop.draft("Hiver", 12, Some("HIVER10"), RuleActionType::Percent, "10");
    next.conditions = only(&["PULL"]);
    let next = shop.create(&next).await.id;
    shop.project().await;
    assert_eq!(shop.pays(pull, Some("HIVER10")).await, dec("90"));
    assert_eq!(shop.references(next, pull).await, [dec("100")]);
}

/// P14I-001, control: a companion that stays payable proves the free line, and the €0 is real.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_payable_companion_proves_the_free_line(owner: PgPool) {
    let (shop, pull, gants) = two_products(owner).await;
    let mut code = shop.draft(
        "Pull offert",
        10,
        Some("NOEL20"),
        RuleActionType::Percent,
        "100",
    );
    code.conditions = only(&["PULL"]);
    let code = shop.create(&code).await.id;
    shop.project().await;
    let pair = shop
        .ship(&shop.basket(&[(pull, 1), (gants, 1)], Some("NOEL20")).await)
        .await;
    assert_eq!(merchandise(&pair.cart), dec("100"));
    assert_eq!(shop.references(code, pull).await, [dec("100")]);
    assert!(free_intervals(&shop, pull).await > 0);
}

/// P14I-030: a step at 100 % looks for a paid companion like a first value at 100 %.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_free_step_finds_a_paid_companion(owner: PgPool) {
    let (shop, pull, gants) = two_products(owner).await;
    shop.at_day(33).await;
    let mut code = shop.draft("Paliers", 10, Some("NOEL20"), RuleActionType::Percent, "20");
    code.conditions = only(&["PULL"]);
    code.valid_from = shop.day(33);
    code.valid_to = Some(shop.day(50));
    code.progressive_steps = vec![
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
    ];
    shop.create(&code).await;
    shop.at_day(35).await;
    shop.project().await;
    let pair = shop.basket(&[(pull, 1), (gants, 1)], Some("NOEL20")).await;
    assert_eq!(merchandise(&pair.cart), dec("180"));
    shop.at_day(41).await;
    shop.project().await;
    let pair = shop.basket(&[(pull, 1), (gants, 1)], Some("NOEL20")).await;
    assert_eq!(merchandise(&pair.cart), dec("100"));
    assert_eq!(pair.cart.coupon_status.expect("status").status, "applied");
}

/// P14I-012: products nobody can buy never hide the payable companion.
#[sqlx::test(migrations = "./migrations")]
async fn a18_unpublished_products_never_hide_the_companion(owner: PgPool) {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let pull = shop.product("PULL", "100").await;
    for n in 0..21 {
        let archived = shop.product(&format!("ARCHIVE{n}"), "100").await;
        shop.sql(&format!(
            "UPDATE products SET status = 'archived' WHERE id = '{archived}'"
        ))
        .await;
    }
    let gants = shop.product("GANTS", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut code = shop.draft(
        "Pull offert",
        10,
        Some("NOEL20"),
        RuleActionType::Percent,
        "100",
    );
    code.conditions = only(&["PULL"]);
    shop.create(&code).await;
    shop.project().await;
    let pair = shop.basket(&[(pull, 1), (gants, 1)], Some("NOEL20")).await;
    assert_eq!(merchandise(&pair.cart), dec("100"));
    // The order of the lines does not matter.
    let pair = shop.basket(&[(gants, 1), (pull, 1)], Some("NOEL20")).await;
    assert_eq!(merchandise(&pair.cart), dec("100"));
}

async fn set_stock(shop: &Shop, product: Uuid, quantity: i64, backorder: bool) {
    shop.sql(&format!(
        "UPDATE inventory_items SET quantity = {quantity}, allow_backorder = {backorder}
         WHERE product_id = '{product}'"
    ))
    .await;
}

/// P14I-003: a price set while nothing can be bought is never practised, so it never becomes the
/// reference; once the SKU can be bought at that price, it is.
#[sqlx::test(migrations = "./migrations")]
async fn a7_a_price_nobody_could_buy_is_no_reference(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let hidden = shop.product("PULL", "100").await;
    let reached = shop.product("GILET", "100").await;
    let backorder = shop.product("BONNET", "100").await;
    shop.at_day(10).await;
    set_stock(&shop, hidden, 0, false).await;
    set_stock(&shop, reached, 0, false).await;
    set_stock(&shop, backorder, 0, true).await;
    for product in [hidden, reached, backorder] {
        shop.price(product, "10").await;
    }
    shop.project().await;
    shop.at_day(12).await;
    set_stock(&shop, reached, 50, false).await;
    shop.project().await;
    shop.at_day(15).await;
    for product in [hidden, reached, backorder] {
        shop.price(product, "100").await;
    }
    shop.project().await;
    shop.at_day(20).await;
    set_stock(&shop, hidden, 50, false).await;
    shop.at_day(32).await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    assert_eq!(shop.references(rule, hidden).await, [dec("100")]);
    assert_eq!(shop.pays(hidden, Some("NOEL20")).await, dec("80"));
    assert_eq!(shop.references(rule, reached).await, [dec("10")]);
    assert_eq!(shop.pays(reached, Some("NOEL20")).await, dec("8"));
    assert_eq!(shop.references(rule, backorder).await, [dec("10")]);
}

/// P14I-005: an overseas destination is quoted with its own territory: a carrier limited to the
/// EU VAT territory cannot deliver it, so no public price is proven there.
#[sqlx::test(migrations = "./migrations")]
async fn a13_overseas_routes_use_their_own_territory(owner: PgPool) {
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![Arc::new(EuOnlyCarrier(dec("5")))];
    let shop = Shop::open_with_carriers(owner, carriers).await;
    // France alone: its overseas zone is a market of its own, sampled with an overseas postcode.
    shop.sql("UPDATE countries SET is_active = FALSE WHERE code <> 'FR'")
        .await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    let launches = |destination: &'static str| {
        let owner = shop.owner.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(DISTINCT l.id) FROM cart_offer_launches l
                 JOIN cart_offer_market_members m ON m.market_id = l.market_id
                      AND m.customer_group_id = l.customer_group_id
                 WHERE l.product_id = $1 AND l.rule_id = $2 AND m.destination = $3",
            )
            .bind(product)
            .bind(rule)
            .bind(destination)
            .fetch_one(&owner)
            .await
            .expect("launches")
        }
    };
    assert!(launches("FR").await > 0);
    assert_eq!(launches("FR!").await, 0);
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("80"));
}

/// P14I-020: France without a postcode is each of its VAT zones: a reduction whose price differs
/// between them waits for the postcode.
#[sqlx::test(migrations = "./migrations")]
async fn a17_a_country_without_postcode_waits_when_zones_differ(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    let waiting = shop
        .basket_to(&[(product, 1)], Some("NOEL20"), "FR", "")
        .await;
    let status = waiting.cart.coupon_status.clone().expect("coupon status");
    assert_eq!(status.status, "not_applicable");
    assert_eq!(
        status.reason,
        Some(CouponNotApplicableReason::PendingDestination)
    );
    assert_eq!(merchandise(&waiting.cart), dec("100"));
    let paris = shop.send_to(&waiting, "FR", "75004").await;
    assert_eq!(merchandise(&paris.cart), dec("80"));
}

/// P14I-008: the scope preview says why a product is left out; one nobody can order now is
/// unavailable, not short of history.
#[sqlx::test(migrations = "./migrations")]
async fn a24_preview_names_an_unorderable_product(owner: PgPool) {
    use gelyan_core::promotions::preview_sales_rule_publication;
    let shop = Shop::open(owner).await;
    let open = shop.product("PULL", "100").await;
    let empty = shop.product("GILET", "100").await;
    set_stock(&shop, empty, 0, false).await;
    shop.at_day(32).await;
    shop.project().await;
    let draft = shop.draft("Noël", 10, Some("NOEL20"), RuleActionType::Percent, "20");
    let preview = preview_sales_rule_publication(&shop.app, None, &draft, &shop.carriers)
        .await
        .expect("preview");
    let reasons: Vec<(String, String)> = preview
        .scope
        .excluded
        .iter()
        .map(|product| (product.sku.clone(), product.reason.clone()))
        .collect();
    assert!(
        reasons.contains(&("GILET".to_owned(), "unavailable".to_owned())),
        "{reasons:?}"
    );
    assert!(!reasons.iter().any(|(sku, _)| sku == "PULL"), "{reasons:?}");
    let _ = open;
}
