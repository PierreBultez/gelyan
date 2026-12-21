//! Offers only count when the cart they describe can really be ordered (review of PR #76, lot 3).

use std::sync::Arc;

use gelyan_core::promotions::{
    CouponNotApplicableReason, ProgressiveStepInput, RuleActionType, RuleConditions,
};
use gelyan_ext::ShippingCarrier;
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{EuOnlyCarrier, FlatCarrier, Shop, SmallOrderCarrier, dec, merchandise};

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
/// zero enters the history of PULL; once both offers end, the next campaign starts from 100 €.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_free_companion_never_proves_a_payment(owner: PgPool) {
    let (shop, pull, gants) = two_products(owner).await;
    // Both offers start at the same instant: no paid companion ever exists. Each instant is
    // judged with the rules in force then (P14I-039).
    let mut automatic = shop.draft("Gants offerts", 11, None, RuleActionType::Percent, "100");
    automatic.conditions = only(&["GANTS"]);
    automatic.valid_from = shop.day(33);
    let automatic = shop.create(&automatic).await.id;
    let mut code = shop.draft(
        "Pull offert",
        10,
        Some("NOEL20"),
        RuleActionType::Percent,
        "100",
    );
    code.conditions = only(&["PULL"]);
    code.valid_from = shop.day(33);
    let code = shop.create(&code).await.id;
    shop.at_day(33).await;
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
    // The automatic path of GANTS holds no code: PULL is paid there, so GANTS at zero is a price
    // somebody can really pay (decision 20, review P14I-049).
    assert!(free_intervals(&shop, gants).await > 0);

    shop.deactivate(code).await;
    shop.deactivate(automatic).await;
    shop.at_day(34).await;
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

/// A second payment method that takes every order, for P14I-041.
struct AlwaysPays;

#[async_trait::async_trait]
impl gelyan_ext::PaymentProvider for AlwaysPays {
    fn code(&self) -> &'static str {
        "always_test"
    }

    fn title(&self) -> &str {
        "Carte"
    }

    fn order_expiration_seconds(&self) -> i64 {
        86_400
    }

    fn is_enabled_in_record(
        &self,
        _settings: &gelyan_ext::RecordedSettings,
        _channel_id: Uuid,
        _store_id: Uuid,
    ) -> Option<bool> {
        Some(true)
    }

    async fn initiate_payment(
        &self,
        _ctx: &gelyan_ext::PaymentInitiationContext,
    ) -> Result<gelyan_ext::PaymentInitiationResult, gelyan_types::GelyanError> {
        Err(gelyan_types::GelyanError::Validation {
            code: "not_supported".to_owned(),
            message: "test provider".to_owned(),
            fields: std::collections::BTreeMap::new(),
        })
    }
}

/// P14I-041: the price falls to 10 while the merchant switched off bank transfer for the channel.
/// With no other payment method nobody could buy at 10, so it is no reference; with another one,
/// it is. Returns the references of the next code and the price paid with it.
async fn dip_without_bank_transfer(owner: PgPool, other_method: bool) -> (Vec<Decimal>, Decimal) {
    use gelyan_core::offers::OfferEngine;
    use gelyan_payment_bank_transfer::BankTransferProvider;

    let shop = Shop::open(owner).await;
    let engine = if other_method {
        let payments: Vec<Arc<dyn gelyan_ext::PaymentProvider>> =
            vec![Arc::new(BankTransferProvider::demo()), Arc::new(AlwaysPays)];
        OfferEngine::from_parts(shop.carriers.clone(), payments)
    } else {
        shop.engine.clone()
    };
    let project = || {
        let engine = engine.clone();
        let app = shop.app.clone();
        async move { engine.project_pending(&app).await.expect("projection") }
    };
    let product = shop.product("PULL", "100").await;
    shop.at_day(10).await;
    shop.sql(&format!(
        "INSERT INTO config_values (scope_type, scope_id, module_id, path, value_json)
         VALUES ('channel', '{}', 'bank_transfer', 'enabled', 'false')",
        shop.channel
    ))
    .await;
    shop.price(product, "10").await;
    project().await;
    shop.at_day(15).await;
    shop.price(product, "100").await;
    shop.sql("DELETE FROM config_values WHERE module_id = 'bank_transfer'")
        .await;
    project().await;
    shop.at_day(32).await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    project().await;
    (
        shop.references(rule, product).await,
        shop.pays(product, Some("NOEL20")).await,
    )
}

/// P14I-041: a catalogue price nobody could pay is no reference.
#[sqlx::test(migrations = "./migrations")]
async fn a7_a_price_nobody_could_pay_is_no_reference(owner: PgPool) {
    assert_eq!(
        dip_without_bank_transfer(owner, false).await,
        (vec![dec("100")], dec("80"))
    );
}

/// P14I-041: another payment method open during the dip makes it a practised price.
#[sqlx::test(migrations = "./migrations")]
async fn a7_another_payment_method_keeps_the_dip(owner: PgPool) {
    assert_eq!(
        dip_without_bank_transfer(owner, true).await,
        (vec![dec("10")], dec("8"))
    );
}

/// P14I-012: 21 products priced only from day 50 are no companion on day 32, whether they come
/// before or after the payable one in key order. Returns what the pair costs with the free code.
async fn companion_behind_future_prices(owner: PgPool, companion_first: bool) -> Decimal {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let pull = shop.product("PULL", "100").await;
    let mut gants = None;
    if companion_first {
        gants = Some(shop.product("GANTS", "100").await);
    }
    for n in 0..21 {
        let later = shop.product(&format!("FUTUR{n}"), "100").await;
        shop.sql(&format!(
            "UPDATE product_prices SET valid_period = tstzrange('{}', NULL)
             WHERE product_id = '{later}'",
            shop.day(50)
        ))
        .await;
    }
    let gants = match gants {
        Some(gants) => gants,
        None => shop.product("GANTS", "100").await,
    };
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
    merchandise(&pair.cart)
}

/// P14I-012: the companion comes after 21 products without a price at that instant.
#[sqlx::test(migrations = "./migrations")]
async fn a18_products_priced_later_never_hide_the_companion(owner: PgPool) {
    assert_eq!(
        companion_behind_future_prices(owner, false).await,
        dec("100")
    );
}

/// P14I-012: the same with the companion first in key order.
#[sqlx::test(migrations = "./migrations")]
async fn a18_companion_first_in_key_order(owner: PgPool) {
    assert_eq!(
        companion_behind_future_prices(owner, true).await,
        dec("100")
    );
}

/// P14I-039: PULL was free on day 32 with GANTS paid; a 1 EUR code on GANTS recorded on day 34
/// never erases that. `early` projects day 32 before anything else. Returns the references of a
/// -10 % code created on day 35 and what PULL costs with it.
async fn free_unit_before_a_later_code(owner: PgPool, early: bool) -> (Vec<Decimal>, Decimal) {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let pull = shop.product("PULL", "100").await;
    shop.product("GANTS", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut free = shop.draft(
        "Pull offert",
        10,
        Some("OFFERT"),
        RuleActionType::Percent,
        "100",
    );
    free.conditions = only(&["PULL"]);
    let free = shop.create(&free).await.id;
    if early {
        shop.project().await;
    }
    shop.at_day(33).await;
    shop.deactivate(free).await;
    shop.at_day(34).await;
    let mut euro = shop.draft(
        "Un euro",
        20,
        Some("UNEURO"),
        RuleActionType::FixedPerItem,
        "1",
    );
    euro.conditions = only(&["GANTS"]);
    shop.create(&euro).await;
    shop.at_day(35).await;
    shop.project().await;
    let mut next = shop.draft(
        "Pull -10",
        30,
        Some("PULL10"),
        RuleActionType::Percent,
        "10",
    );
    next.conditions = only(&["PULL"]);
    let next = shop.create(&next).await.id;
    shop.project().await;
    (
        shop.references(next, pull).await,
        shop.pays(pull, Some("PULL10")).await,
    )
}

/// P14I-039: the free unit of day 32 blocks the next announcement whatever the passes.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_later_code_never_erases_a_free_unit(owner: PgPool) {
    assert_eq!(
        free_unit_before_a_later_code(owner, false).await,
        (Vec::new(), dec("100"))
    );
}

/// P14I-039: the same history with a pass on day 32.
#[sqlx::test(migrations = "./migrations")]
async fn a18_free_unit_projected_on_its_day(owner: PgPool) {
    assert_eq!(
        free_unit_before_a_later_code(owner, true).await,
        (Vec::new(), dec("100"))
    );
}

/// P14I-047: PULL falls to 10 € on days 10 to 15, where the only carrier delivers from 20 €. Below
/// that it cannot tell from the record when `unknown`, and certainly delivers nothing otherwise;
/// `flat` adds a carrier that delivers every order. A -20 % code starts on day 32. Returns its
/// references and the price of PULL with it on day 32, then on day 47, once the dip has left the
/// 30 days.
async fn dip_below_a_carrier_minimum(
    owner: PgPool,
    unknown: bool,
    flat: bool,
) -> [(Vec<Decimal>, Decimal); 2] {
    let mut carriers: Vec<Arc<dyn ShippingCarrier>> = vec![Arc::new(SmallOrderCarrier { unknown })];
    if flat {
        carriers.push(Arc::new(FlatCarrier(dec("5"))));
    }
    let shop = Shop::open_with_carriers(owner, carriers).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(10).await;
    shop.price(product, "10").await;
    shop.project().await;
    shop.at_day(15).await;
    shop.price(product, "100").await;
    shop.project().await;
    shop.at_day(32).await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    let first = (
        shop.references(rule, product).await,
        shop.pays(product, Some("NOEL20")).await,
    );
    shop.at_day(47).await;
    shop.project().await;
    let second = (
        shop.references(rule, product).await,
        shop.pays(product, Some("NOEL20")).await,
    );
    [first, second]
}

/// P14I-047: a dip nobody could confirm as orderable leaves the minimum unknown: no reduction is
/// announced while it lies in the 30 days, never 8 €; once it has left them, 100 € and 80 €.
#[sqlx::test(migrations = "./migrations")]
async fn a7_an_unconfirmed_dip_suspends_the_reference(owner: PgPool) {
    assert_eq!(
        dip_below_a_carrier_minimum(owner, true, false).await,
        [(Vec::new(), dec("100")), (vec![dec("100")], dec("80"))]
    );
}

/// P14I-047: a carrier that certainly delivers during the dip proves it, whatever the other says.
#[sqlx::test(migrations = "./migrations")]
async fn a7_a_confirmed_route_proves_the_dip(owner: PgPool) {
    assert_eq!(
        dip_below_a_carrier_minimum(owner, true, true).await,
        [(vec![dec("10")], dec("8")), (vec![dec("10")], dec("8"))]
    );
}

/// P14I-047: a carrier that certainly delivers nothing during the dip leaves it out.
#[sqlx::test(migrations = "./migrations")]
async fn a7_a_certain_refusal_leaves_the_dip_out(owner: PgPool) {
    assert_eq!(
        dip_below_a_carrier_minimum(owner, false, false).await,
        [(vec![dec("100")], dec("80")), (vec![dec("100")], dec("80"))]
    );
}

async fn launch_days(shop: &Shop, rule: Uuid, product: Uuid) -> Vec<i64> {
    let started: time::OffsetDateTime = shop.started;
    let launched: Vec<time::OffsetDateTime> = sqlx::query_scalar(
        "SELECT DISTINCT launched_at FROM cart_offer_launches
         WHERE rule_id = $1 AND product_id = $2 AND inherited_from IS NULL ORDER BY 1",
    )
    .bind(rule)
    .bind(product)
    .fetch_all(&shop.owner)
    .await
    .expect("launches");
    launched
        .into_iter()
        .map(|at| (at - started).whole_days())
        .collect()
}

/// P14I-048: GANTS is free by an automatic rule until day 33, PULL by a code until day 36. Once the
/// GANTS rule ends, GANTS proves that the free PULL can be paid: the offer starts on day 33 without
/// any write or pass in between, and blocks the next announcement of PULL.
#[sqlx::test(migrations = "./migrations")]
async fn a18_the_end_of_a_companion_rule_wakes_the_free_line(owner: PgPool) {
    let (shop, pull, gants) = two_products(owner).await;
    let mut automatic = shop.draft("Gants offerts", 11, None, RuleActionType::Percent, "100");
    automatic.conditions = only(&["GANTS"]);
    automatic.valid_to = Some(shop.day(33));
    shop.create(&automatic).await;
    let mut code = shop.draft(
        "Pull offert",
        10,
        Some("OFFERT"),
        RuleActionType::Percent,
        "100",
    );
    code.conditions = only(&["PULL"]);
    code.valid_to = Some(shop.day(36));
    let code = shop.create(&code).await.id;
    shop.project().await;
    assert_eq!(launch_days(&shop, code, pull).await, Vec::<i64>::new());
    shop.at_day(34).await;
    shop.project().await;
    assert_eq!(launch_days(&shop, code, pull).await, vec![33]);
    let pair = shop.basket(&[(pull, 1), (gants, 1)], Some("OFFERT")).await;
    assert_eq!(merchandise(&pair.cart), dec("100"));
    shop.at_day(38).await;
    let mut next = shop.draft(
        "Pull -10",
        30,
        Some("PULL10"),
        RuleActionType::Percent,
        "10",
    );
    next.conditions = only(&["PULL"]);
    let next = shop.create(&next).await.id;
    shop.project().await;
    assert_eq!(shop.references(next, pull).await, Vec::<Decimal>::new());
    assert_eq!(shop.pays(pull, Some("PULL10")).await, dec("100"));
}

/// P14I-048: the reverse. PULL is free by a code from day 32 with GANTS paid; an automatic rule
/// makes GANTS free from day 34. From then on no paid companion exists: the free price of PULL ends
/// on day 34, without any write or pass in between.
#[sqlx::test(migrations = "./migrations")]
async fn a18_the_start_of_a_companion_rule_ends_the_free_line(owner: PgPool) {
    let (shop, pull, _) = two_products(owner).await;
    let mut code = shop.draft(
        "Pull offert",
        10,
        Some("OFFERT"),
        RuleActionType::Percent,
        "100",
    );
    code.conditions = only(&["PULL"]);
    shop.create(&code).await;
    let mut automatic = shop.draft("Gants offerts", 11, None, RuleActionType::Percent, "100");
    automatic.conditions = only(&["GANTS"]);
    automatic.valid_from = shop.day(34);
    shop.create(&automatic).await;
    shop.project().await;
    assert!(free_intervals(&shop, pull).await > 0);
    shop.at_day(35).await;
    shop.project().await;
    let ends: Vec<Option<time::OffsetDateTime>> = sqlx::query_scalar(
        "SELECT upper(validity) FROM cart_offer_intervals WHERE product_id = $1 AND unit_amount = 0",
    )
    .bind(pull)
    .fetch_all(&shop.owner)
    .await
    .expect("free intervals");
    let days: Vec<Option<i64>> = ends
        .into_iter()
        .map(|end| end.map(|end| (end - shop.started).whole_days()))
        .collect();
    assert!(!days.is_empty());
    assert!(days.iter().all(|day| *day == Some(34)), "{days:?}");
}

/// P14I-049: a code AUTRE takes 1 € off GANTS, NOEL20 makes PULL free, over the same days. A path
/// holds one code: with NOEL20 alone GANTS stays at 100 € and proves the basket, 100 €.
#[sqlx::test(migrations = "./migrations")]
async fn a18_another_code_never_hides_the_companion(owner: PgPool) {
    let (shop, pull, gants) = two_products(owner).await;
    let mut other = shop.draft(
        "Autre",
        20,
        Some("AUTRE"),
        RuleActionType::FixedPerItem,
        "1",
    );
    other.conditions = only(&["GANTS"]);
    shop.create(&other).await;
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
    let pair = shop.basket(&[(pull, 1), (gants, 1)], Some("NOEL20")).await;
    assert_eq!(merchandise(&pair.cart), dec("100"));
    shop.at_day(34).await;
    shop.project().await;
    let pair = shop.basket(&[(pull, 1), (gants, 1)], Some("NOEL20")).await;
    assert_eq!(merchandise(&pair.cart), dec("100"));
    assert_eq!(launch_days(&shop, code, pull).await, vec![32]);
}

/// P14I-049: an automatic rule at 100 % on GANTS applies in every path: GANTS never proves a
/// payment, and no zero enters the history of PULL.
#[sqlx::test(migrations = "./migrations")]
async fn a18_an_automatic_free_companion_still_proves_nothing(owner: PgPool) {
    let (shop, pull, _) = two_products(owner).await;
    let mut automatic = shop.draft("Gants offerts", 20, None, RuleActionType::Percent, "100");
    automatic.conditions = only(&["GANTS"]);
    shop.create(&automatic).await;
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
    shop.at_day(34).await;
    shop.project().await;
    assert_eq!(free_intervals(&shop, pull).await, 0);
}
