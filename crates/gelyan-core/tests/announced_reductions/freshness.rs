//! Every reader waits for a history brought up to now (review of PR #76, lot 4).

use gelyan_core::compute_omnibus_reference_for_locale;
use gelyan_core::offers::{PublicationStatus, list_rule_references, rule_publications};
use gelyan_core::promotions::{
    ProgressiveStepInput, RuleActionType, SimulationInput, SimulationLineInput, simulate_cart_rules,
};
use gelyan_types::CurrencyCode;
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::support::{Shop, dec, merchandise};

async fn simulate(shop: &Shop, product: Uuid) -> gelyan_core::promotions::SimulationResult {
    let draft = shop.draft("Brouillon", 20, None, RuleActionType::Percent, "10");
    simulate_cart_rules(
        &shop.app,
        &SimulationInput {
            channel_id: shop.channel,
            customer_group_id: Some(shop.guest),
            // Monaco: French VAT and no postcode zones, so one destination.
            destination_country: Some("MC".to_owned()),
            shipping_carrier_code: None,
            shipping_method_code: None,
            shipping_amount: None,
            coupon_code: None,
            items: vec![SimulationLineInput {
                product_id: product,
                qty: dec("1"),
            }],
            draft_rule_id: None,
            draft_rule: Some(draft),
        },
        &shop.carriers,
    )
    .await
    .expect("simulation")
}

/// P14I-007: a simulation on a history that is behind waits, writes nothing, and quotes the
/// lowest price once the projector caught up.
#[sqlx::test(migrations = "./migrations")]
async fn a24_simulation_waits_for_a_late_history(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    shop.at_day(34).await;
    shop.deactivate(rule).await;
    shop.at_day(35).await;
    let launches = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM cart_offer_launches")
            .fetch_one(&shop.owner)
            .await
            .expect("launches")
    };
    let written = launches().await;
    let late = simulate(&shop, product).await;
    let offer = late.offer.expect("offer");
    assert_eq!(offer.status, PublicationStatus::Warming, "{offer:?}");
    assert_eq!(late.lines[0].row_total_incl_tax.amount, dec("100"));
    assert_eq!(launches().await, written, "a simulation writes nothing");

    shop.project().await;
    let caught_up = simulate(&shop, product).await;
    assert_eq!(
        caught_up.offer.expect("offer").status,
        PublicationStatus::Ready
    );
    assert_eq!(caught_up.lines[0].row_total_incl_tax.amount, dec("72"));
}

async fn simulated(shop: &Shop, product: Uuid) -> Option<PublicationStatus> {
    simulate(shop, product)
        .await
        .offer
        .map(|offer| offer.status)
}

/// An automatic −20 % from day 35, then −30 % from day 40.
async fn stepped_sale(shop: &Shop) -> Uuid {
    let mut sale = shop.draft("Soldes", 10, None, RuleActionType::Percent, "20");
    sale.valid_from = shop.day(35);
    sale.valid_to = Some(shop.day(50));
    sale.progressive_steps = vec![
        ProgressiveStepInput {
            starts_at: shop.day(35),
            ends_at: shop.day(40),
            action_value: dec("20"),
        },
        ProgressiveStepInput {
            starts_at: shop.day(40),
            ends_at: shop.day(50),
            action_value: dec("30"),
        },
    ];
    shop.create(&sale).await.id
}

/// P14I-010, P14I-011: once a step passes unprojected, the publication is being prepared again,
/// and the shopper can still order at the ordinary price the cart shows; the reduction comes back
/// with the projector, under a new quote.
#[sqlx::test(migrations = "./migrations")]
async fn a24_a_passed_step_waits_without_blocking_ordinary_orders(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(35).await;
    let sale = stepped_sale(&shop).await;
    shop.project().await;
    let status = |shop: &Shop| {
        let app = shop.app.clone();
        async move { rule_publications(&app, &[sale]).await.expect("publication")[&sale].status }
    };
    assert_eq!(status(&shop).await, PublicationStatus::Ready);
    let early = shop.ship(&shop.basket(&[(product, 1)], None).await).await;
    assert_eq!(merchandise(&early.cart), dec("80"));

    shop.at_day(41).await;
    assert_eq!(status(&shop).await, PublicationStatus::Warming);
    let refused = shop.place(&shop.checkout(&early)).await;
    assert!(refused.is_err(), "the old quote is refused");
    let paused = shop.ship(&shop.basket(&[(product, 1)], None).await).await;
    assert_eq!(merchandise(&paused.cart), dec("100"));
    let placed = shop
        .place(&shop.checkout(&paused))
        .await
        .expect("an ordinary order is never held");
    assert_eq!(placed.grand_total.amount, dec("105"));

    shop.project().await;
    assert_eq!(status(&shop).await, PublicationStatus::Ready);
    assert_eq!(shop.pays(product, None).await, dec("70"));
}

/// P14I-044: the header, the references page, the simulation and the cart agree before a step,
/// once it passed unprojected, after the catch-up, and on a blocked key. The launch stays as
/// evidence while its price waits.
#[sqlx::test(migrations = "./migrations")]
async fn a26_every_reader_waits_for_a_passed_step(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(35).await;
    let sale = stepped_sale(&shop).await;
    shop.project().await;
    let read = |shop: &Shop| {
        let app = shop.app.clone();
        async move {
            let header = rule_publications(&app, &[sale]).await.expect("publication")[&sale].status;
            let page = list_rule_references(&app, sale, None, 1, 25)
                .await
                .expect("references");
            let current: Vec<_> = page
                .items
                .iter()
                .filter(|row| row.status != PublicationStatus::Ended)
                .map(|row| {
                    (
                        row.status,
                        row.offered_display.clone(),
                        row.reference_display.clone(),
                    )
                })
                .collect();
            (header, current)
        }
    };
    let (header, rows) = read(&shop).await;
    assert_eq!(header, PublicationStatus::Ready);
    assert!(!rows.is_empty());
    for (status, offered, _) in &rows {
        assert_eq!(*status, PublicationStatus::Ready);
        assert!(offered.is_some());
    }
    // Every group and destination is listed; the public price including tax is one of them.
    let public = |rows: &[(PublicationStatus, Option<String>, Option<String>)], offered: &str| {
        rows.iter().any(|(_, o, r)| {
            o.as_deref() == Some(offered) && r.as_deref() == Some("100,00\u{202f}€")
        })
    };
    assert!(public(&rows, "80,00\u{202f}€"), "{rows:?}");
    assert_eq!(
        simulated(&shop, product).await,
        Some(PublicationStatus::Ready)
    );
    assert_eq!(shop.pays(product, None).await, dec("80"));

    shop.at_day(41).await;
    let (header, rows) = read(&shop).await;
    assert_eq!(header, PublicationStatus::Warming);
    for (status, offered, reference) in &rows {
        assert_eq!(*status, PublicationStatus::Warming, "never ready at 80 €");
        assert_eq!(*offered, None, "no price offered while the key waits");
        assert!(reference.is_some(), "the launch stays");
    }
    assert_eq!(
        simulated(&shop, product).await,
        Some(PublicationStatus::Warming)
    );
    assert_eq!(shop.pays(product, None).await, dec("100"));

    shop.project().await;
    let (header, rows) = read(&shop).await;
    assert_eq!(header, PublicationStatus::Ready);
    for (status, offered, _) in &rows {
        assert_eq!(*status, PublicationStatus::Ready);
        assert!(offered.is_some());
    }
    assert!(public(&rows, "70,00\u{202f}€"), "{rows:?}");
    assert_eq!(
        simulated(&shop, product).await,
        Some(PublicationStatus::Ready)
    );
    assert_eq!(shop.pays(product, None).await, dec("70"));

    shop.sql(&format!(
        "UPDATE cart_offer_progress SET blocked = TRUE
         WHERE product_id = '{product}' AND customer_group_id = '{}'",
        shop.guest
    ))
    .await;
    let (header, rows) = read(&shop).await;
    assert_eq!(header, PublicationStatus::Blocked);
    let guests: Vec<_> = list_rule_references(&shop.app, sale, None, 1, 25)
        .await
        .expect("references")
        .items
        .into_iter()
        .filter(|row| row.status != PublicationStatus::Ended)
        .collect();
    assert!(
        rows.iter()
            .any(|(status, _, _)| *status == PublicationStatus::Blocked)
    );
    for row in guests
        .iter()
        .filter(|row| row.status == PublicationStatus::Blocked)
    {
        assert_eq!(row.offered_display, None, "{row:?}");
    }
    assert_eq!(shop.pays(product, None).await, dec("100"));
}

/// P14I-013: a key blocked after a divergence hides the catalogue comparison until it is
/// reconciled.
#[sqlx::test(migrations = "./migrations")]
async fn a26_a_blocked_key_hides_the_catalogue_comparison(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    shop.at_day(39).await;
    shop.deactivate(rule).await;
    shop.at_day(45).await;
    shop.sale(product, "70", 45, 60).await;
    shop.project().await;
    let comparison = || async {
        let now: OffsetDateTime = sqlx::query_scalar("SELECT cart_offer_clock()")
            .fetch_one(&shop.owner)
            .await
            .expect("clock");
        compute_omnibus_reference_for_locale(
            &shop.app,
            product,
            shop.channel,
            "EUR".parse::<CurrencyCode>().expect("currency"),
            now,
            "fr-FR",
        )
        .await
        .expect("reference")
        .expect("priced")
    };
    assert_eq!(
        comparison().await.reference_price.map(|m| m.amount),
        Some(dec("80"))
    );
    shop.sql(&format!(
        "UPDATE cart_offer_progress SET blocked = TRUE
         WHERE product_id = '{product}' AND customer_group_id = '{}'",
        shop.guest
    ))
    .await;
    let blocked = comparison().await;
    assert!(blocked.reference_price.is_none(), "{blocked:?}");
    assert!(!blocked.show_discount_badge, "{blocked:?}");
    shop.sql(&format!(
        "UPDATE cart_offer_progress SET blocked = FALSE WHERE product_id = '{product}'"
    ))
    .await;
    assert_eq!(
        comparison().await.reference_price.map(|m| m.amount),
        Some(dec("80"))
    );
}

/// P14I-032: a pass bounded in time stops after a published batch and the next one resumes
/// after it, never evaluating a product twice, until the channel is up to date.
#[sqlx::test(migrations = "./migrations")]
async fn a26_a_sliced_pass_resumes_after_its_last_batch(owner: PgPool) {
    let shop = Shop::open(owner).await;
    for i in 0..30 {
        shop.product(&format!("TRANCHE-{i:02}"), "100").await;
    }
    shop.at_day(32).await;
    shop.project().await;
    shop.percent(10, None, "20").await;

    let mut left = Vec::new();
    let mut published = 0;
    loop {
        // A deadline already past: one batch, then the turn goes to the next channel.
        let report = shop
            .engine
            .project_channel_until(&shop.app, shop.channel, Some(std::time::Instant::now()))
            .await
            .expect("slice");
        left.push(report.products);
        published += report.published_keys;
        if !report.yielded {
            assert!(report.complete, "{report:?}");
            break;
        }
        assert_eq!(report.batches, 1, "{report:?}");
        assert!(left.len() < 40, "the slices never finish: {left:?}");
    }
    assert!(left.len() > 1, "the pass was sliced: {left:?}");
    assert!(
        left.windows(2).all(|pair| pair[1] < pair[0]),
        "each slice resumes after the last: {left:?}"
    );
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM cart_offer_progress")
        .fetch_one(&shop.owner)
        .await
        .expect("keys");
    assert_eq!(
        published,
        usize::try_from(total).expect("count"),
        "each key once"
    );
    assert_eq!(shop.project().await.products, 0, "nothing left");
}

/// P14I-023: one product sold to 59 groups in two markets has 118 keys. It is published in
/// batches of at most 100 keys, both when it is first recorded and after a price change, and
/// every key ends up current and consistent.
#[sqlx::test(migrations = "./migrations")]
async fn a26_a_product_with_many_keys_is_published_in_bounded_batches(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.sql(
        "BEGIN;
         SELECT cart_offer_take_guard(NULL);
         INSERT INTO customer_groups (code, name, tax_class_id, price_access)
         SELECT 'ferme-' || n, 'Groupe fermé ' || n,
                (SELECT tax_class_id FROM customer_groups ORDER BY code LIMIT 1), 'closed'
         FROM generate_series(1, 55) AS n;
         COMMIT;",
    )
    .await;
    let keys = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM cart_offer_progress p
             JOIN cart_offer_channels ch ON ch.channel_id = p.channel_id
             WHERE p.product_id = $1 AND p.applied_revision = ch.head_revision
               AND NOT p.blocked",
        )
        .bind(product)
        .fetch_one(&shop.owner)
        .await
        .expect("keys")
    };
    shop.at_day(32).await;
    let first = shop.project().await;
    assert!(first.complete && first.stale_keys == 0, "{first:?}");
    let recorded = keys().await;
    assert!(recorded > 100, "{recorded} keys");
    assert!(first.largest_batch_keys <= 100, "{first:?}");
    assert_eq!(first.oversized_batches, 0, "{first:?}");
    assert!(first.batches >= 2, "{first:?}");

    let sale = shop.percent(10, None, "20").await;
    shop.at_day(33).await;
    shop.price(product, "90").await;
    let changed = shop.project().await;
    assert!(changed.complete && changed.stale_keys == 0, "{changed:?}");
    assert_eq!(keys().await, recorded, "every key is current");
    assert!(changed.largest_batch_keys <= 100, "{changed:?}");
    assert!(changed.batches >= 2, "{changed:?}");
    assert_eq!(shop.pays(product, None).await, dec("72"));
    assert_eq!(shop.references(sale, product).await, [dec("100")]);
}

/// P14I-023: with 110 closed groups beside the 4 open ones, each of the two zones is one market
/// family of 114 keys, above the bound of 100: the closed markets of a zone follow the history of
/// its open market. Each family is published whole, alone in its transaction, and counted; no key
/// is published apart from the other groups of its zone, and every key ends up current.
#[sqlx::test(migrations = "./migrations")]
async fn a26_a_family_above_the_bound_is_published_whole(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.sql(
        "BEGIN;
         SELECT cart_offer_take_guard(NULL);
         INSERT INTO customer_groups (code, name, tax_class_id, price_access)
         SELECT 'ferme-' || n, 'Groupe fermé ' || n,
                (SELECT tax_class_id FROM customer_groups ORDER BY code LIMIT 1), 'closed'
         FROM generate_series(1, 110) AS n;
         COMMIT;",
    )
    .await;
    // Current keys of the product, and those left at an older revision.
    let keys = || async {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT count(*) FILTER (WHERE p.applied_revision = ch.head_revision AND NOT p.blocked),
                    count(*) FILTER (WHERE p.applied_revision <> ch.head_revision)
             FROM cart_offer_progress p
             JOIN cart_offer_channels ch ON ch.channel_id = p.channel_id
             WHERE p.product_id = $1",
        )
        .bind(product)
        .fetch_one(&shop.owner)
        .await
        .expect("keys")
    };
    shop.at_day(32).await;
    let first = shop.project().await;
    assert!(first.complete && first.stale_keys == 0, "{first:?}");
    assert_eq!(keys().await, (228, 0), "two zones of 114 keys");
    assert_eq!(first.largest_batch_keys, 114, "{first:?}");
    assert_eq!(first.oversized_batches, 2, "{first:?}");
    assert_eq!(first.batches, 2, "one transaction per family: {first:?}");

    let sale = shop.percent(10, None, "20").await;
    shop.at_day(33).await;
    shop.price(product, "90").await;
    let changed = shop.project().await;
    assert!(changed.complete && changed.stale_keys == 0, "{changed:?}");
    assert_eq!(keys().await, (228, 0), "every key is current");
    assert_eq!(changed.oversized_batches, 2, "{changed:?}");
    assert_eq!(changed.largest_batch_keys, 114, "{changed:?}");
    assert_eq!(shop.pays(product, None).await, dec("72"));
    assert_eq!(shop.references(sale, product).await, [dec("100")]);
}
