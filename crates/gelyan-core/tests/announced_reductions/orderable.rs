//! Offers only count when the cart they describe can really be ordered (review of PR #76, lot 3).

use std::sync::Arc;

use gelyan_core::promotions::{
    CouponNotApplicableReason, ProgressiveStepInput, RuleActionType, RuleConditions,
};
use gelyan_ext::ShippingCarrier;
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{
    EuOnlyCarrier, FlatCarrier, Shop, SmallOrderCarrier, StoreCarrier, dec, merchandise,
};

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

/// Lowest price recorded for a French guest on a path of the given kind, if any.
async fn lowest_in(shop: &Shop, product: Uuid, kind: &str, country: &str) -> Option<Decimal> {
    sqlx::query_scalar(
        "SELECT min(i.unit_amount) FROM cart_offer_intervals i
         JOIN cart_offer_market_members m ON m.market_id = i.market_id AND upper_inf(m.valid_during)
              AND m.customer_group_id = i.customer_group_id AND m.destination = $4
         WHERE i.product_id = $1 AND i.customer_group_id = $2 AND i.path_kind = $3",
    )
    .bind(product)
    .bind(shop.guest)
    .bind(kind)
    .bind(country)
    .fetch_one(&shop.owner)
    .await
    .expect("intervals")
}

/// Rule on one SKU, from `from_day`, limited to `countries` when some are given.
async fn rule_on(
    shop: &Shop,
    priority: i32,
    code: Option<&str>,
    (action, value): (RuleActionType, &str),
    sku: &str,
    from_day: i64,
    countries: &[&str],
) -> Uuid {
    let name = format!("{sku} {priority}");
    let mut input = shop.draft(&name, priority, code, action, value);
    input.conditions = only(&[sku]);
    input.conditions.destination_countries = countries.iter().map(|c| (*c).to_owned()).collect();
    input.valid_from = shop.day(from_day);
    shop.create(&input).await.id
}

/// P14I-056: PULL at 100 € and GANTS at one cent, one of each in stock, free delivery. From day 33
/// a code makes PULL free and an automatic -60 % takes GANTS to zero, once rounded: the pair costs
/// nothing and nobody can order it. PULL was never sold at zero, whatever the pass that evaluates
/// it and the order of the products, and the next code takes 10 % off 100 €.
async fn rounded_free_companion(owner: PgPool, companion_first: bool, late: bool) {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let (pull, gants) = if companion_first {
        let gants = shop.product("GANTS", "0.01").await;
        (shop.product("PULL", "100").await, gants)
    } else {
        let pull = shop.product("PULL", "100").await;
        (pull, shop.product("GANTS", "0.01").await)
    };
    for product in [pull, gants] {
        set_stock(&shop, product, 1, false).await;
    }
    shop.at_day(32).await;
    shop.project().await;
    let percent = |value: &'static str| (RuleActionType::Percent, value);
    let free = rule_on(&shop, 10, Some("OFFERT"), percent("100"), "PULL", 33, &[]).await;
    let sixty = rule_on(&shop, 11, None, percent("60"), "GANTS", 33, &[]).await;
    shop.at_day(33).await;
    if !late {
        shop.project().await;
        let pair = shop.basket(&[(pull, 1), (gants, 1)], Some("OFFERT")).await;
        assert_eq!(merchandise(&pair.cart), dec("100"), "PULL stays at 100 €");
        let pair = shop
            .ship(&shop.basket(&[(pull, 1), (gants, 1)], None).await)
            .await;
        shop.place(&shop.checkout(&pair)).await.expect("payable");
        // The order holds the last units: give them back.
        for product in [pull, gants] {
            set_stock(&shop, product, 2, false).await;
        }
    }
    shop.at_day(34).await;
    shop.deactivate(free).await;
    shop.deactivate(sixty).await;
    shop.at_day(35).await;
    let next = rule_on(&shop, 12, Some("HIVER10"), percent("10"), "PULL", 35, &[]).await;
    shop.project().await;
    assert_eq!(free_intervals(&shop, pull).await, 0);
    assert!(
        free_intervals(&shop, gants).await > 0,
        "without the code PULL pays for the basket"
    );
    assert_eq!(shop.references(next, pull).await, [dec("100")]);
    assert_eq!(shop.pays(pull, Some("HIVER10")).await, dec("90"));
}

#[sqlx::test(migrations = "./migrations")]
async fn a18_a_companion_rounded_to_zero_proves_nothing(owner: PgPool) {
    rounded_free_companion(owner, false, false).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn a18_a_companion_rounded_to_zero_first_in_key_order(owner: PgPool) {
    rounded_free_companion(owner, true, false).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn a18_a_companion_rounded_to_zero_projected_late(owner: PgPool) {
    rounded_free_companion(owner, false, true).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn a18_a_companion_rounded_to_zero_first_and_late(owner: PgPool) {
    rounded_free_companion(owner, true, true).await;
}

/// P14I-056: each product is only free if the other one pays, and the same code or automatic
/// path takes both to zero: neither is a price anybody paid.
#[sqlx::test(migrations = "./migrations")]
async fn a18_two_free_products_never_prove_each_other(owner: PgPool) {
    let (shop, pull, gants) = two_products(owner).await;
    let mut both = shop.draft("Tout", 10, None, RuleActionType::Percent, "100");
    both.conditions = only(&["PULL"]);
    both.valid_from = shop.day(33);
    shop.create(&both).await;
    both.name = "Tout aussi".to_owned();
    both.priority = 11;
    both.conditions = only(&["GANTS"]);
    shop.create(&both).await;
    for day in [33, 34] {
        shop.at_day(day).await;
        shop.project().await;
        assert_eq!(free_intervals(&shop, pull).await, 0);
        assert_eq!(free_intervals(&shop, gants).await, 0);
        assert_eq!(shop.pays(pull, None).await, dec("100"));
    }
    // A third product, sold at a reduction that leaves something to pay, proves both.
    shop.at_day(35).await;
    let livre = shop.product("LIVRE", "20").await;
    shop.project().await;
    assert!(free_intervals(&shop, pull).await > 0);
    assert!(free_intervals(&shop, gants).await > 0);
    let basket = shop.basket(&[(pull, 1), (livre, 1)], None).await;
    assert_eq!(merchandise(&basket.cart), dec("20"));
}

/// P14I-056: the companion's own reduction waits for its coverage. Until then it is paid in full
/// and proves the free line; from its launch on it is free too, and the free price of PULL ends,
/// without any write.
#[sqlx::test(migrations = "./migrations")]
async fn a18_the_launch_of_a_companion_offer_ends_the_free_line(owner: PgPool) {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let pull = shop.product("PULL", "100").await;
    shop.at_day(10).await;
    let gants = shop.product("GANTS", "0.01").await;
    shop.project().await;
    shop.at_day(32).await;
    shop.project().await;
    let percent = |value: &'static str| (RuleActionType::Percent, value);
    rule_on(&shop, 11, None, percent("60"), "GANTS", 32, &[]).await;
    let code = rule_on(&shop, 10, Some("OFFERT"), percent("100"), "PULL", 32, &[]).await;
    shop.project().await;
    assert_eq!(launch_days(&shop, code, pull).await, vec![32]);
    let pair = shop.basket(&[(pull, 1), (gants, 1)], Some("OFFERT")).await;
    assert_eq!(merchandise(&pair.cart), dec("0.01"));
    shop.at_day(45).await;
    shop.project().await;
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM cart_offer_intervals
         WHERE product_id = $1 AND unit_amount = 0 AND upper_inf(validity)",
    )
    .bind(pull)
    .fetch_one(&shop.owner)
    .await
    .expect("open");
    assert_eq!(open, 0, "nothing left to pay once GANTS is free");
    let ended: Vec<time::OffsetDateTime> = sqlx::query_scalar(
        "SELECT DISTINCT upper(validity) FROM cart_offer_intervals
         WHERE product_id = $1 AND unit_amount = 0",
    )
    .bind(pull)
    .fetch_all(&shop.owner)
    .await
    .expect("ends");
    let launched: Vec<time::OffsetDateTime> = sqlx::query_scalar(
        "SELECT DISTINCT launched_at FROM cart_offer_launches WHERE product_id = $1",
    )
    .bind(gants)
    .fetch_all(&shop.owner)
    .await
    .expect("launches");
    assert_eq!(ended, launched, "at the very instant GANTS becomes free");
}

/// P14I-057: GANTS is free by an automatic rule for `free_in` only, PULL by a code for France.
/// Returns the price of the pair for Paris and the references of the code there.
async fn free_companion_elsewhere(
    owner: PgPool,
    free_in: &[&str],
) -> (Shop, Uuid, Decimal, Vec<Decimal>) {
    let (shop, pull, gants) = two_products(owner).await;
    let free = (RuleActionType::Percent, "100");
    rule_on(&shop, 11, None, free, "GANTS", 32, free_in).await;
    let code = rule_on(&shop, 10, Some("OFFERT"), free, "PULL", 32, &["FR"]).await;
    shop.project().await;
    let pair = shop
        .ship(&shop.basket(&[(pull, 1), (gants, 1)], Some("OFFERT")).await)
        .await;
    let references = shop.references_in(code, pull, "FR").await;
    if pair.cart.grand_total.amount == dec("100") && !references.is_empty() {
        let placed = shop.place(&shop.checkout(&pair)).await.expect("order");
        assert_eq!(placed.grand_total.amount, dec("100"));
    }
    (shop, pull, merchandise(&pair.cart), references)
}

/// P14I-057: a rule for Belgium never touches a basket delivered in France.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_rule_for_another_country_never_hides_the_companion(owner: PgPool) {
    let (shop, pull, pair, references) = free_companion_elsewhere(owner, &["BE"]).await;
    assert_eq!((pair, references), (dec("100"), vec![dec("100")]));
    assert_eq!(lowest_in(&shop, pull, "code", "FR").await, Some(dec("0")));
    assert_eq!(lowest_in(&shop, pull, "code", "BE").await, None);
    // Opened to France, the rule leaves nothing to pay there: the free price ends.
    let rule: Uuid = sqlx::query_scalar("SELECT id FROM sales_rules WHERE name = 'GANTS 11'")
        .fetch_one(&shop.owner)
        .await
        .expect("automatic rule");
    shop.at_day(33).await;
    let mut wider = shop.draft("GANTS 11", 11, None, RuleActionType::Percent, "100");
    wider.conditions = only(&["GANTS"]);
    wider.conditions.destination_countries = vec!["BE".to_owned(), "FR".to_owned()];
    wider.valid_from = shop.day(32);
    shop.update(rule, &wider).await;
    shop.project().await;
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM cart_offer_intervals
         WHERE product_id = $1 AND unit_amount = 0 AND upper_inf(validity)",
    )
    .bind(pull)
    .fetch_one(&shop.owner)
    .await
    .expect("open");
    assert_eq!(open, 0);
}

/// P14I-057, control: the same rule for France leaves nothing to pay.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_rule_for_the_same_country_leaves_nothing_to_pay(owner: PgPool) {
    let (shop, pull, pair, references) = free_companion_elsewhere(owner, &["BE", "FR"]).await;
    assert_eq!(
        (pair, references),
        (dec("100"), Vec::new()),
        "PULL stays paid"
    );
    assert_eq!(free_intervals(&shop, pull).await, 0);
}

/// P14I-058: GANTS at one cent, -60 %: zero once rounded, paid with PULL. The search for a
/// companion follows from that amount, never from an unrelated rule. Returns the references of the
/// code and the price of the pair.
async fn cent_companion(owner: PgPool, unrelated: bool, steps: bool) -> (Vec<Decimal>, Decimal) {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let pull = shop.product("PULL", "100").await;
    let gants = shop.product("GANTS", "0.01").await;
    shop.at_day(32).await;
    shop.project().await;
    if unrelated {
        let twelve = (RuleActionType::FixedPerItem, "12");
        rule_on(&shop, 20, Some("JAMAIS"), twelve, "PULL", 32, &[]).await;
    }
    let mut input = shop.draft("Cent", 10, Some("CENT60"), RuleActionType::Percent, "60");
    input.conditions = only(&["GANTS"]);
    input.valid_from = shop.day(32);
    if steps {
        input.action_value = dec("40");
        input.valid_to = Some(shop.day(40));
        input.progressive_steps = [(32, 34, "40"), (34, 40, "60")]
            .map(|(from, to, value)| ProgressiveStepInput {
                starts_at: shop.day(from),
                ends_at: shop.day(to),
                action_value: dec(value),
            })
            .to_vec();
    }
    let code = shop.create(&input).await.id;
    shop.project().await;
    if steps {
        shop.at_day(35).await;
        shop.project().await;
    }
    let pair = shop
        .ship(&shop.basket(&[(pull, 1), (gants, 1)], Some("CENT60")).await)
        .await;
    let total = pair.cart.grand_total.amount;
    let placed = shop.place(&shop.checkout(&pair)).await.expect("order");
    assert_eq!(placed.grand_total.amount, total);
    assert_eq!(
        lowest_in(&shop, gants, "code", "FR").await,
        Some(dec("0")),
        "recorded as practised"
    );
    (shop.references(code, gants).await, total)
}

#[sqlx::test(migrations = "./migrations")]
async fn a18_a_rounded_zero_finds_its_companion(owner: PgPool) {
    assert_eq!(
        cent_companion(owner, false, false).await,
        (vec![dec("0.01")], dec("100"))
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn a18_an_unrelated_code_changes_nothing(owner: PgPool) {
    assert_eq!(
        cent_companion(owner, true, false).await,
        (vec![dec("0.01")], dec("100"))
    );
}

/// P14I-058: 40 % of a cent rounds back to a cent, 60 % to zero: the step finds its companion.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_step_rounded_to_zero_finds_its_companion(owner: PgPool) {
    assert_eq!(
        cent_companion(owner, false, true).await,
        (vec![dec("0.01")], dec("100"))
    );
}

/// P14I-065: GANTS at 100 €, sold at `low` on days 20 to 22, with an automatic reduction from day
/// 32 and a code that makes PULL free. Returns the references of the code, the price of the pair
/// and whether PULL was ever recorded at zero.
async fn reduced_companion(
    owner: PgPool,
    action: (RuleActionType, &str),
    low: Option<&str>,
    late: bool,
) -> (Vec<Decimal>, Decimal, bool) {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let pull = shop.product("PULL", "100").await;
    let gants = shop.product("GANTS", "100").await;
    if !late {
        shop.project().await;
    }
    if let Some(low) = low {
        shop.at_day(20).await;
        shop.price(gants, low).await;
        shop.at_day(22).await;
        shop.price(gants, "100").await;
    }
    shop.at_day(32).await;
    if !late {
        shop.project().await;
    }
    rule_on(&shop, 11, None, action, "GANTS", 32, &[]).await;
    let free = (RuleActionType::Percent, "100");
    let code = rule_on(&shop, 10, Some("OFFERT"), free, "PULL", 32, &[]).await;
    shop.project().await;
    let pair = shop
        .ship(&shop.basket(&[(pull, 1), (gants, 1)], Some("OFFERT")).await)
        .await;
    let references = shop.references(code, pull).await;
    if !references.is_empty() {
        let placed = shop.place(&shop.checkout(&pair)).await.expect("order");
        assert_eq!(placed.grand_total.amount, pair.cart.grand_total.amount);
    }
    (
        references,
        merchandise(&pair.cart),
        free_intervals(&shop, pull).await > 0,
    )
}

/// P14I-065: one euro and one percent off 100 € leave the same 99 € to pay.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_fixed_reduction_leaves_a_paid_companion(owner: PgPool) {
    let one_euro = (RuleActionType::FixedPerItem, "1");
    assert_eq!(
        reduced_companion(owner, one_euro, None, false).await,
        (vec![dec("100")], dec("99"), true)
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn a18_a_percent_reduction_leaves_a_paid_companion(owner: PgPool) {
    let one_percent = (RuleActionType::Percent, "1");
    assert_eq!(
        reduced_companion(owner, one_percent, None, false).await,
        (vec![dec("100")], dec("99"), true)
    );
}

/// P14I-065: with a prior price of 1 €, one euro off frees GANTS. PULL then has nobody to pay
/// for it, and stays at 100 €.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_fixed_reduction_of_a_low_reference_frees_the_companion(owner: PgPool) {
    let one_euro = (RuleActionType::FixedPerItem, "1");
    assert_eq!(
        reduced_companion(owner, one_euro, Some("1"), false).await,
        (Vec::new(), dec("100"), false)
    );
}

/// P14I-065: the same history evaluated in one late pass gives the same prices.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_low_reference_read_late_frees_the_companion_too(owner: PgPool) {
    let one_euro = (RuleActionType::FixedPerItem, "1");
    assert_eq!(
        reduced_companion(owner, one_euro, Some("1"), true).await,
        (Vec::new(), dec("100"), false)
    );
}

/// Publish one product alone, as an earlier batch of the projector would.
async fn publish_alone(shop: &Shop, product: Uuid) {
    let mut conn = shop.app.acquire().await.expect("connection");
    let prepared = shop
        .engine
        .prepare_products(&mut conn, shop.channel, &[product])
        .await
        .expect("prepare")
        .expect("something to publish");
    prepared.publish(&mut conn).await.expect("publish");
}

/// P14I-056: GANTS, published first and further than PULL, is read as it was at each instant of the
/// free offer: at zero from day 33 to 35 once its price of one cent is reduced, at 99 € when it
/// costs 100 €. Neither offer runs any more when PULL is evaluated.
async fn companion_published_ahead(owner: PgPool, price: &str) -> (i64, Vec<i64>) {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let pull = shop.product("PULL", "100").await;
    let gants = shop.product("GANTS", price).await;
    shop.at_day(32).await;
    shop.project().await;
    let mut codes = Vec::new();
    for (sku, code, value) in [("GANTS", None, "60"), ("PULL", Some("OFFERT"), "100")] {
        let mut input = shop.draft(sku, 10, code, RuleActionType::Percent, value);
        input.conditions = only(&[sku]);
        input.valid_from = shop.day(33);
        input.valid_to = Some(shop.day(35));
        input.priority = if code.is_some() { 10 } else { 11 };
        codes.push(shop.create(&input).await.id);
    }
    shop.at_day(36).await;
    publish_alone(&shop, gants).await;
    shop.project().await;
    (
        free_intervals(&shop, pull).await,
        launch_days(&shop, codes[1], pull).await,
    )
}

#[sqlx::test(migrations = "./migrations")]
async fn a18_a_free_companion_published_ahead_proves_nothing(owner: PgPool) {
    assert_eq!(
        companion_published_ahead(owner, "0.01").await,
        (0, Vec::new())
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn a18_a_paid_companion_published_ahead_proves_the_line(owner: PgPool) {
    let (free, days) = companion_published_ahead(owner, "100").await;
    assert!(free > 0);
    assert_eq!(days, [33]);
}

/// P14I-056, P14I-012: twenty-five products an automatic offer makes free never hide the one that
/// is only reduced, wherever it comes in key order.
#[sqlx::test(migrations = "./migrations")]
async fn a18_free_companions_never_hide_a_reduced_one(owner: PgPool) {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let pull = shop.product("PULL", "100").await;
    let skus: Vec<String> = (0..25).map(|n| format!("OFFERT{n}")).collect();
    for sku in &skus {
        shop.product(sku, "10").await;
    }
    let livre = shop.product("LIVRE", "20").await;
    shop.at_day(32).await;
    shop.project().await;
    let percent = |value: &'static str| (RuleActionType::Percent, value);
    let mut free = shop.draft("Offerts", 11, None, RuleActionType::Percent, "100");
    free.conditions.include_skus = skus;
    free.valid_from = shop.day(33);
    shop.create(&free).await;
    rule_on(&shop, 12, None, percent("10"), "LIVRE", 33, &[]).await;
    let code = rule_on(&shop, 10, Some("OFFERT"), percent("100"), "PULL", 33, &[]).await;
    shop.at_day(34).await;
    shop.project().await;
    assert_eq!(launch_days(&shop, code, pull).await, [33]);
    let pair = shop.basket(&[(pull, 1), (livre, 1)], Some("OFFERT")).await;
    assert_eq!(merchandise(&pair.cart), dec("18"));
}

/// P14I-059: a code runs from day 32; from day 35 to 39 the price falls to `dip`, that no carrier
/// can confirm. Nothing is written afterwards. The offer starts again when the dip has left the 30
/// days, on day 69, whether the end of the dip is projected at once or on day 71.
async fn dip_during_the_campaign(owner: PgPool, dip: &str, late: bool) {
    let shop =
        Shop::open_with_carriers(owner, vec![Arc::new(SmallOrderCarrier { unknown: true })]).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("80"));
    shop.at_day(35).await;
    shop.price(product, dip).await;
    shop.project().await;
    shop.at_day(39).await;
    shop.price(product, "100").await;
    if !late {
        shop.project().await;
        let undated: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM cart_offer_progress
             WHERE product_id = $1 AND next_boundary IS NULL",
        )
        .bind(product)
        .fetch_one(&shop.owner)
        .await
        .expect("boundaries");
        assert_eq!(
            undated, 0,
            "every group knows its next check as soon as the dip ends"
        );
        shop.at_day(68).await;
        shop.project().await;
        assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("100"));
    }
    shop.at_day(71).await;
    shop.project().await;
    assert_eq!(launch_days(&shop, rule, product).await, [32, 69]);
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("80"));
}

#[sqlx::test(migrations = "./migrations")]
async fn a7_the_end_of_an_unconfirmed_dip_wakes_the_code(owner: PgPool) {
    dip_during_the_campaign(owner, "10", false).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn a7_the_end_of_an_unconfirmed_dip_projected_late(owner: PgPool) {
    dip_during_the_campaign(owner, "10", true).await;
}

/// P14I-062: the preview of an immediate activation tells a verified reference from one an
/// unconfirmed dip leaves unknown, with the date it can be verified. What it says is what the cart
/// then does, and the token given while the reference was unknown no longer serves once it is known.
#[sqlx::test(migrations = "./migrations")]
async fn a21_the_preview_tells_an_uncertain_minimum(owner: PgPool) {
    use gelyan_core::promotions::{create_sales_rule, preview_sales_rule_publication};
    let shop =
        Shop::open_with_carriers(owner, vec![Arc::new(SmallOrderCarrier { unknown: true })]).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(10).await;
    shop.price(product, "10").await;
    shop.project().await;
    shop.at_day(15).await;
    shop.price(product, "100").await;
    shop.project().await;
    shop.at_day(32).await;
    shop.project().await;
    let mut input = shop.draft("Noël", 10, Some("NOEL10"), RuleActionType::Percent, "10");
    let seen = preview_sales_rule_publication(&shop.app, None, &input, &shop.carriers)
        .await
        .expect("preview");
    assert_eq!(seen.scope.affected_count, 1);
    assert_eq!(seen.scope.verified_count, Some(0), "{seen:?}");
    assert_eq!(seen.scope.unverified.len(), 1, "{seen:?}");
    let waiting = &seen.scope.unverified[0];
    assert_eq!((waiting.sku.as_str(), waiting.partial), ("PULL", false));
    let days = (waiting.next_check_at.expect("date") - shop.started).whole_hours();
    assert!((44 * 24..=46 * 24).contains(&days), "{days} hours");

    // Same draft, scheduled: nothing is said of references only its launch can verify.
    let mut later = input.clone();
    later.valid_from = "2099-01-01T00:00:00Z".to_owned();
    let scheduled = preview_sales_rule_publication(&shop.app, None, &later, &shop.carriers)
        .await
        .expect("preview");
    assert_eq!(scheduled.scope.verified_count, None);
    assert!(scheduled.scope.unverified.is_empty());

    shop.at_day(47).await;
    shop.project().await;
    input.publication_token = Some(seen.confirmation_token);
    let refused = create_sales_rule(&shop.app, &input, &shop.carriers).await;
    assert!(
        matches!(&refused, Err(gelyan_types::GelyanError::Conflict { code, .. })
            if code == "sales_rule_publication_changed"),
        "{refused:?}"
    );
    let again = preview_sales_rule_publication(&shop.app, None, &input, &shop.carriers)
        .await
        .expect("preview");
    assert_eq!(again.scope.verified_count, Some(1), "{again:?}");
    assert!(again.scope.unverified.is_empty());
    input.publication_token = Some(again.confirmation_token);
    let rule = shop.create(&input).await.id;
    shop.project().await;
    assert_eq!(shop.references(rule, product).await, [dec("100")]);
    assert_eq!(shop.pays(product, Some("NOEL10")).await, dec("90"));

    // Another dip changes nothing for a running campaign that keeps its terms and its reference.
    let kept = preview_sales_rule_publication(&shop.app, Some(rule), &input, &shop.carriers)
        .await
        .expect("preview");
    assert_eq!(kept.scope.verified_count, Some(1), "{kept:?}");
}

/// P14I-062: a token given while the reference is unknown is enough to publish at that moment, and
/// the cart then does what the preview said: no reference, the current price.
#[sqlx::test(migrations = "./migrations")]
async fn a21_an_uncertain_minimum_can_be_published_knowingly(owner: PgPool) {
    use gelyan_core::promotions::preview_sales_rule_publication;
    let shop =
        Shop::open_with_carriers(owner, vec![Arc::new(SmallOrderCarrier { unknown: true })]).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(10).await;
    shop.price(product, "10").await;
    shop.project().await;
    shop.at_day(15).await;
    shop.price(product, "100").await;
    shop.at_day(32).await;
    // The end of the dip is not projected yet: the reference is unknown, without a date.
    let mut input = shop.draft("Noël", 10, Some("NOEL10"), RuleActionType::Percent, "10");
    let late = preview_sales_rule_publication(&shop.app, None, &input, &shop.carriers)
        .await
        .expect("preview");
    assert_eq!(late.scope.verified_count, Some(0));
    assert_eq!(late.scope.unverified[0].next_check_at, None);
    shop.project().await;
    let seen = preview_sales_rule_publication(&shop.app, None, &input, &shop.carriers)
        .await
        .expect("preview");
    input.publication_token = Some(seen.confirmation_token);
    let rule = shop.create(&input).await.id;
    shop.project().await;
    assert!(shop.references(rule, product).await.is_empty());
    assert_eq!(shop.pays(product, Some("NOEL10")).await, dec("100"));
}

/// P14I-062: the dip is confirmed in the EU VAT territory only. A draft for Belgium alone has a
/// verified reference; the same draft for every country has one for a part of its customers.
#[sqlx::test(migrations = "./migrations")]
async fn a21_the_preview_tells_a_partly_verified_product(owner: PgPool) {
    use gelyan_core::promotions::preview_sales_rule_publication;
    let shop = Shop::open_with_carriers(
        owner,
        vec![
            Arc::new(SmallOrderCarrier { unknown: true }),
            Arc::new(EuOnlyCarrier(dec("5"))),
        ],
    )
    .await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(10).await;
    shop.price(product, "10").await;
    shop.project().await;
    shop.at_day(15).await;
    shop.price(product, "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let everywhere = shop.draft("Noël", 10, Some("NOEL10"), RuleActionType::Percent, "10");
    let seen = preview_sales_rule_publication(&shop.app, None, &everywhere, &shop.carriers)
        .await
        .expect("preview");
    assert_eq!(seen.scope.affected_count, 1);
    assert_eq!(seen.scope.verified_count, Some(0), "{seen:?}");
    assert!(seen.scope.unverified[0].partial, "{seen:?}");
    let mut belgium = everywhere;
    belgium.conditions.destination_countries = vec!["BE".to_owned()];
    let seen = preview_sales_rule_publication(&shop.app, None, &belgium, &shop.carriers)
        .await
        .expect("preview");
    assert_eq!(seen.scope.verified_count, Some(1), "{seen:?}");
}

/// P14I-063: the confirmation names the products left out: renaming one of them asks for a new
/// confirmation, renaming a product outside the scope does not.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_renamed_excluded_product_needs_a_new_confirmation(owner: PgPool) {
    use gelyan_core::promotions::preview_sales_rule_publication;
    let shop = Shop::open(owner).await;
    shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.product("GANT", "100").await;
    shop.product("AUTRE", "100").await;
    shop.project().await;
    let mut input = shop.draft("Noël", 10, Some("NOEL10"), RuleActionType::Percent, "10");
    input.conditions.exclude_skus = vec!["AUTRE".to_owned(), "DIVERS".to_owned()];
    let token = || async {
        preview_sales_rule_publication(&shop.app, None, &input, &shop.carriers)
            .await
            .expect("preview")
            .confirmation_token
    };
    let first = token().await;
    shop.sql("UPDATE products SET sku = 'DIVERS' WHERE sku = 'AUTRE'")
        .await;
    shop.project().await;
    assert_eq!(token().await, first, "outside the scope");
    shop.sql("UPDATE products SET sku = 'BONNET' WHERE sku = 'GANT'")
        .await;
    shop.project().await;
    assert_ne!(token().await, first, "the dialog named GANT");
}

/// How PULL gets free in [`blocked_companion`], and what blocks it beside GANTS.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Blocker {
    /// 10 € off the basket on GANTS, automatic, that stops the rules after it.
    Basket,
    /// -10 % on GANTS, automatic and announced, that stops the rules after it, beside another
    /// -10 % on BONNET that does not.
    Announced,
}

/// P14I-069: PULL, `blocked` products the first rule reaches and BONNET, all at 100 €, delivered
/// for free. On day 32 OFFERT takes 100 % off PULL, behind an automatic rule that stops it in any
/// basket holding a blocked product. BONNET is created last, or first when `bonnet_first`. Returns
/// the references of OFFERT on PULL and the total of an accepted order of PULL and BONNET.
async fn blocked_companion(
    owner: PgPool,
    blocker: Blocker,
    blocked: usize,
    bonnet_first: bool,
) -> (Vec<Decimal>, Decimal) {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let pull = shop.product("PULL", "100").await;
    let mut bonnet = Uuid::nil();
    if bonnet_first {
        bonnet = shop.product("BONNET", "100").await;
    }
    let skus: Vec<String> = (0..blocked).map(|n| format!("GANTS{n}")).collect();
    for sku in &skus {
        shop.product(sku, "100").await;
    }
    if !bonnet_first {
        bonnet = shop.product("BONNET", "100").await;
    }
    shop.at_day(32).await;
    shop.project().await;
    let (action, name) = match blocker {
        Blocker::Basket => (RuleActionType::FixedCart, "Dix euros"),
        Blocker::Announced => (RuleActionType::Percent, "Gants -10"),
    };
    let mut first = shop.draft(name, 5, None, action, "10");
    first.stop_further_rules = true;
    first.conditions.include_skus.clone_from(&skus);
    shop.create(&first).await;
    if blocker == Blocker::Announced {
        let mut second = shop.draft("Bonnet -10", 6, None, RuleActionType::Percent, "10");
        second.conditions = only(&["BONNET"]);
        shop.create(&second).await;
    }
    let free = rule_on(
        &shop,
        10,
        Some("OFFERT"),
        (RuleActionType::Percent, "100"),
        "PULL",
        0,
        &[],
    )
    .await;
    shop.project().await;
    let basket = shop.basket(&[(pull, 1), (bonnet, 1)], Some("OFFERT")).await;
    let basket = shop.ship(&basket).await;
    let placed = shop.place(&shop.checkout(&basket)).await.expect("order");
    (shop.references(free, pull).await, placed.grand_total.amount)
}

/// P14I-069: a companion whose own rule stops the code never hides the next one.
#[sqlx::test(migrations = "./migrations")]
async fn a10_a_companion_that_stops_the_code_never_hides_another(owner: PgPool) {
    assert_eq!(
        blocked_companion(owner, Blocker::Basket, 1, false).await,
        (vec![dec("100")], dec("100"))
    );
}

/// P14I-069: the same with the valid companion first in key order.
#[sqlx::test(migrations = "./migrations")]
async fn a10_a_companion_that_keeps_the_code_first_in_key_order(owner: PgPool) {
    assert_eq!(
        blocked_companion(owner, Blocker::Basket, 1, true).await,
        (vec![dec("100")], dec("100"))
    );
}

/// P14I-069: the same when both companions have announced offers of their own, whose prior prices
/// are traced: every state of the companion must keep the tested reduction.
#[sqlx::test(migrations = "./migrations")]
async fn a10_an_announced_companion_that_stops_the_code_never_hides_another(owner: PgPool) {
    assert_eq!(
        blocked_companion(owner, Blocker::Announced, 1, false).await,
        (vec![dec("100")], dec("90"))
    );
}

/// P14I-069: the announced variant with the valid companion first in key order.
#[sqlx::test(migrations = "./migrations")]
async fn a10_an_announced_companion_first_in_key_order(owner: PgPool) {
    assert_eq!(
        blocked_companion(owner, Blocker::Announced, 1, true).await,
        (vec![dec("100")], dec("90"))
    );
}

/// P14I-069: the only valid companion comes after the first candidates read.
#[sqlx::test(migrations = "./migrations")]
async fn a10_blocked_companions_never_hide_one_beyond_the_first_read(owner: PgPool) {
    assert_eq!(
        blocked_companion(owner, Blocker::Basket, 25, false).await,
        (vec![dec("100")], dec("100"))
    );
}

/// P14I-071: PULL falls from 100 € to `price` and a code makes it free. The only carrier delivers
/// from 20 €, for 5 €. GANTS cost `companion`. Returns the shop, the references of the code on
/// PULL and the basket of both with the code.
async fn free_line_under_a_carrier_minimum(
    owner: PgPool,
    price: &str,
    companion: &str,
    unknown: bool,
) -> (Shop, Vec<Decimal>, crate::support::Basket) {
    let shop = Shop::open_with_carriers(owner, vec![Arc::new(SmallOrderCarrier { unknown })]).await;
    let pull = shop.product("PULL", "100").await;
    let gants = shop.product("GANTS", companion).await;
    shop.at_day(32).await;
    shop.price(pull, price).await;
    shop.project().await;
    shop.at_day(33).await;
    let free = rule_on(
        &shop,
        10,
        Some("OFFERT"),
        (RuleActionType::Percent, "100"),
        "PULL",
        0,
        &[],
    )
    .await;
    shop.project().await;
    let references = shop.references(free, pull).await;
    let basket = shop.basket(&[(pull, 1), (gants, 1)], Some("OFFERT")).await;
    (shop, references, basket)
}

/// P14I-071: nothing delivers PULL alone at 10 €, but the carrier delivers it with GANTS: the free
/// line is proved in the basket somebody can order, as it is at 20 €.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_line_too_small_to_ship_alone_is_free_in_a_pair(owner: PgPool) {
    let (shop, references, basket) =
        free_line_under_a_carrier_minimum(owner, "10", "100", false).await;
    assert_eq!(references, vec![dec("100")]);
    let basket = shop.ship(&basket).await;
    let placed = shop.place(&shop.checkout(&basket)).await.expect("order");
    assert_eq!(placed.grand_total.amount, dec("105"));
}

/// P14I-071, control: PULL at 20 € ships alone.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_line_that_ships_alone_is_free_in_a_pair(owner: PgPool) {
    let (shop, references, basket) =
        free_line_under_a_carrier_minimum(owner, "20", "100", false).await;
    assert_eq!(references, vec![dec("20")]);
    let basket = shop.ship(&basket).await;
    let placed = shop.place(&shop.checkout(&basket)).await.expect("order");
    assert_eq!(placed.grand_total.amount, dec("105"));
}

/// P14I-071, control: a pair under the minimum, or one the carrier cannot tell about, proves
/// nothing.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_pair_nobody_delivers_proves_nothing(owner: PgPool) {
    let (_, references, _) = free_line_under_a_carrier_minimum(owner, "10", "5", false).await;
    assert_eq!(references, Vec::<Decimal>::new());
}

/// P14I-071, control: the same when the carrier cannot tell.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_pair_with_an_unknown_route_proves_nothing(owner: PgPool) {
    let (_, references, _) = free_line_under_a_carrier_minimum(owner, "10", "5", true).await;
    assert_eq!(references, Vec::<Decimal>::new());
}

/// Prices of PULL in [`promotion_on_another_tax_basis`]: amount and whether it includes tax.
struct MixedPrices {
    base: (&'static str, bool),
    promotion: (&'static str, bool),
}

/// P14I-068: a catalogue promotion on days 10 to 15, recorded on another tax basis than the price.
/// The only carrier delivers from 20 €, for 5 €. PULL is ordered on day 12 when somebody can; a
/// -20 % code follows on day 32. The history is projected on day 12, or only on day 32 when `late`.
/// Returns the total of the first order, the references of the code and the total with it.
async fn promotion_on_another_tax_basis(
    owner: PgPool,
    prices: MixedPrices,
    late: bool,
) -> (Option<Decimal>, Vec<Decimal>, Decimal) {
    let shop =
        Shop::open_with_carriers(owner, vec![Arc::new(SmallOrderCarrier { unknown: false })]).await;
    let pull = shop.product("PULL", prices.base.0).await;
    let (from, to) = (shop.day(10), shop.day(15));
    shop.sql(&format!(
        "BEGIN;
         SELECT cart_offer_take_guard(NULL);
         UPDATE product_prices SET tax_included = {} WHERE product_id = '{pull}';
         INSERT INTO product_promotions (product_id, channel_id, currency_code, promotional_price,
                                         tax_included, valid_period)
         VALUES ('{pull}', '{}', 'EUR', {}, {}, tstzrange('{from}', '{to}', '[)'));
         COMMIT;",
        prices.base.1, shop.channel, prices.promotion.0, prices.promotion.1
    ))
    .await;
    shop.at_day(12).await;
    if !late {
        shop.project().await;
    }
    let basket = shop.basket(&[(pull, 1)], None).await;
    let first = match shop.try_ship(&basket).await {
        Ok(basket) => {
            let placed = shop.place(&shop.checkout(&basket)).await.expect("order");
            Some(placed.grand_total.amount)
        }
        Err(_) => None,
    };
    shop.at_day(32).await;
    let code = shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    let basket = shop.basket(&[(pull, 1)], Some("NOEL20")).await;
    let basket = shop.ship(&basket).await;
    let placed = shop.place(&shop.checkout(&basket)).await.expect("order");
    (
        first,
        shop.references(code, pull).await,
        placed.grand_total.amount,
    )
}

/// P14I-068: 100 € including tax, promotion at 10 € before tax: 12 € + 5 € were accepted, so the
/// next code starts from 12 €: 9,60 € + 5 €, never 80 €.
#[sqlx::test(migrations = "./migrations")]
async fn a23_a_promotion_before_tax_proves_the_price_ordered(owner: PgPool) {
    let prices = MixedPrices {
        base: ("100", true),
        promotion: ("10", false),
    };
    assert_eq!(
        promotion_on_another_tax_basis(owner, prices, false).await,
        (Some(dec("17")), vec![dec("12")], dec("14.60"))
    );
}

/// P14I-068: the same, projected only on day 32.
#[sqlx::test(migrations = "./migrations")]
async fn a23_a_promotion_before_tax_read_late_proves_it_too(owner: PgPool) {
    let prices = MixedPrices {
        base: ("100", true),
        promotion: ("10", false),
    };
    assert_eq!(
        promotion_on_another_tax_basis(owner, prices, true).await,
        (Some(dec("17")), vec![dec("12")], dec("14.60"))
    );
}

/// P14I-068: the opposite bases, 100 € before tax and a promotion at 12 € including tax.
#[sqlx::test(migrations = "./migrations")]
async fn a23_a_promotion_including_tax_proves_the_price_ordered(owner: PgPool) {
    let prices = MixedPrices {
        base: ("100", false),
        promotion: ("12", true),
    };
    assert_eq!(
        promotion_on_another_tax_basis(owner, prices, false).await,
        (Some(dec("17")), vec![dec("12")], dec("14.60"))
    );
}

/// P14I-068, control: on one tax basis the carrier really refuses 12 €: that price proves nothing.
#[sqlx::test(migrations = "./migrations")]
async fn a23_a_promotion_nobody_could_have_delivered_proves_nothing(owner: PgPool) {
    let prices = MixedPrices {
        base: ("100", true),
        promotion: ("12", true),
    };
    assert_eq!(
        promotion_on_another_tax_basis(owner, prices, false).await,
        (None, vec![dec("100")], dec("85"))
    );
}

/// Next change to summer time (`month` 3) or winter time (10) in the EU, at 01:00 UTC on the last
/// Sunday of the month, at least 40 days after `after`.
fn next_clock_change(after: time::OffsetDateTime, month: time::Month) -> time::OffsetDateTime {
    let earliest = after + time::Duration::days(40);
    (earliest.year()..)
        .filter_map(|year| {
            let last = time::Date::from_calendar_date(year, month, 31).ok()?;
            let back = i64::from(last.weekday().number_days_from_sunday());
            let sunday = last - time::Duration::days(back);
            Some(sunday.with_hms(1, 0, 0).ok()?.assume_utc())
        })
        .find(|change| *change >= earliest)
        .expect("a clock change")
}

/// P14I-070: PULL published at 100 € `published` minutes after the instant 30 days (of 24 hours)
/// before a clock change; a -20 % code previewed and published ten minutes after the change.
/// Returns what the preview says it reaches, verifies and leaves out, for a session in UTC and one
/// in Paris time, then the references of the code and the price with it.
async fn code_at_a_clock_change(
    owner: PgPool,
    month: time::Month,
    published: i64,
) -> ([(i64, Option<i64>, i64); 2], Vec<Decimal>, Decimal) {
    use gelyan_core::promotions::preview_sales_rule_publication;
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    shop.project().await;
    let change = next_clock_change(shop.started, month);
    let minutes = |at: time::OffsetDateTime| (at - shop.started).whole_minutes();
    let start = change - time::Duration::days(30);
    shop.at_minute(minutes(start) + published).await;
    let pull = shop.product("PULL", "100").await;
    shop.project().await;
    shop.at_minute(minutes(change) + 10).await;
    shop.project().await;
    let mut input = shop.draft("Code", 10, Some("NOEL20"), RuleActionType::Percent, "20");
    let options = (*shop.app.connect_options()).clone();
    let mut seen = Vec::new();
    for zone in ["UTC", "Europe/Paris"] {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone().options([("timezone", zone)]))
            .await
            .expect("session");
        sqlx::query(sqlx::AssertSqlSafe(format!("SET TIME ZONE '{zone}'")))
            .execute(&pool)
            .await
            .expect("time zone");
        let preview = preview_sales_rule_publication(&pool, None, &input, &shop.carriers)
            .await
            .expect("preview");
        seen.push((
            preview.scope.affected_count,
            preview.scope.verified_count,
            preview.scope.excluded_count,
        ));
        input.publication_token = Some(preview.confirmation_token);
        pool.close().await;
    }
    let rule = shop.create(&input).await.id;
    shop.project().await;
    (
        [seen[0], seen[1]],
        shop.references(rule, pull).await,
        shop.pays(pull, Some("NOEL20")).await,
    )
}

/// P14I-070: after the change to summer time the 30 local days start one hour later than 30 times
/// 24 hours: PULL, published in between, is reached, verified and reduced at once.
#[sqlx::test(migrations = "./migrations")]
async fn a23_the_preview_counts_local_days_in_spring(owner: PgPool) {
    assert_eq!(
        code_at_a_clock_change(owner, time::Month::March, 40).await,
        ([(1, Some(1), 0); 2], vec![dec("100")], dec("80"))
    );
}

/// P14I-070: after the change to winter time they start one hour earlier: PULL lacks half an hour
/// and is left out, as the launch does.
#[sqlx::test(migrations = "./migrations")]
async fn a23_the_preview_counts_local_days_in_autumn(owner: PgPool) {
    assert_eq!(
        code_at_a_clock_change(owner, time::Month::October, -20).await,
        ([(0, Some(0), 1); 2], Vec::new(), dec("100"))
    );
}

/// P14I-070, controls: one minute after the first local instant covered, then one before.
#[sqlx::test(migrations = "./migrations")]
async fn a23_the_preview_turns_at_the_local_edge_in_spring(owner: PgPool) {
    assert_eq!(
        code_at_a_clock_change(owner, time::Month::March, 72).await,
        ([(0, Some(0), 1); 2], Vec::new(), dec("100"))
    );
}

/// P14I-084: stores A and B share a channel. PULL is sold in both, GANTS only in B, the store its
/// parent is translated in. Delivery is free in A, and in B when `served`. OFFERT gives PULL for
/// free on days 32 to 34. `gants_first` gives GANTS the lower key. Returns the free prices recorded
/// and what an order of PULL costs with a -10 % code from day 40.
async fn free_line_across_stores(
    owner: PgPool,
    served: bool,
    gants_first: bool,
) -> (i64, Result<Decimal, String>) {
    let stores = Arc::new(std::sync::RwLock::new(Vec::new()));
    let carrier = StoreCarrier(Arc::clone(&stores));
    let shop = Shop::open_with_carriers(owner, vec![Arc::new(carrier)]).await;
    let first: Uuid = sqlx::query_scalar("SELECT id FROM stores WHERE channel_id = $1")
        .bind(shop.channel)
        .fetch_one(&shop.owner)
        .await
        .expect("store");
    let second = Uuid::now_v7();
    let mut products = Vec::new();
    let mut skus = ["PULL", "GANTS"];
    if gants_first {
        skus.reverse();
    }
    for sku in skus {
        products.push(shop.product(sku, "100").await);
    }
    if gants_first {
        products.reverse();
    }
    let (pull, gants) = (products[0], products[1]);
    let parent = Uuid::now_v7();
    shop.sql(&format!(
        "BEGIN;
         SELECT cart_offer_take_guard(NULL);
         INSERT INTO stores (id, channel_id, code, name, locale, base_url, is_active, is_default)
         SELECT '{second}', channel_id, 'second', 'Seconde boutique', locale, base_url, TRUE,
                FALSE
         FROM stores WHERE id = '{first}';
         INSERT INTO products (id, sku, product_type, attribute_set_id, status, tax_class_id,
                               attributes)
         SELECT '{parent}', 'GANTS-PARENT', 'configurable', attribute_set_id, 'active',
                tax_class_id, '{{}}'
         FROM products WHERE id = '{gants}';
         INSERT INTO product_translations (product_id, store_id, name, slug, short_description)
         VALUES ('{parent}', '{second}', 'Gants', 'gants-parent', '');
         INSERT INTO product_channels (product_id, channel_id)
         VALUES ('{parent}', '{channel}');
         UPDATE products SET parent_id = '{parent}', visibility = 'not_visible',
                             variant_combination_key = 'taille=m'
         WHERE id = '{gants}';
         COMMIT;",
        channel = shop.channel,
    ))
    .await;
    stores.write().expect("stores").push(first);
    if served {
        stores.write().expect("stores").push(second);
    }
    let sold: Vec<bool> = sqlx::query_scalar(
        "SELECT storefront_product_is_available($1, $2, s) FROM unnest($3::uuid[]) s",
    )
    .bind(gants)
    .bind(shop.channel)
    .bind(vec![first, second])
    .fetch_all(&shop.owner)
    .await
    .expect("availability");
    assert_eq!(sold, vec![false, true]);

    shop.at_day(32).await;
    shop.project().await;
    let mut free = shop.draft("Offert", 10, Some("OFFERT"), RuleActionType::Percent, "100");
    free.conditions = only(&["PULL"]);
    let free = shop.create(&free).await.id;
    shop.project().await;
    shop.at_day(34).await;
    shop.deactivate(free).await;
    shop.project().await;
    let zeros = free_intervals(&shop, pull).await;
    shop.at_day(40).await;
    shop.project().await;
    shop.percent(10, Some("DIX10"), "10").await;
    shop.project().await;
    let basket = shop.basket(&[(pull, 1)], Some("DIX10")).await;
    let basket = shop.ship(&basket).await;
    let placed = match shop.place(&shop.checkout(&basket)).await {
        Ok(placed) => Ok(placed.grand_total.amount),
        Err(gelyan_types::GelyanError::Conflict { code, .. }) => Err(code),
        Err(err) => panic!("{err:?}"),
    };
    (zeros, placed)
}

/// P14I-084: nobody could put GANTS beside the free PULL in the store that delivers. 90 €.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_pair_needs_one_store_that_sells_both(owner: PgPool) {
    assert_eq!(
        free_line_across_stores(owner, false, false).await,
        (0, Ok(dec("90")))
    );
}

/// P14I-084: the same with GANTS first in key order.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_pair_needs_one_store_whatever_the_order(owner: PgPool) {
    assert_eq!(
        free_line_across_stores(owner, false, true).await,
        (0, Ok(dec("90")))
    );
}

/// P14I-084, control: once B delivers, the pair can be ordered there: 0 € was a price.
#[sqlx::test(migrations = "./migrations")]
async fn a18_a_pair_one_store_delivers_is_a_proof(owner: PgPool) {
    let (zeros, order) = free_line_across_stores(owner, true, false).await;
    assert!(zeros > 0);
    assert_eq!(order, Err("cart_changed".to_owned()));
}
