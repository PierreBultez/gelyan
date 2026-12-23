//! The cart, the order and the catalogue read the same frozen references: A16 to A18, A21 and
//! decision 5.

use std::time::Duration;

use gelyan_core::compute_omnibus_reference_for_locale;
use gelyan_core::offers::{ProjectionWorker, projection_lag};
use gelyan_core::promotions::{CouponNotApplicableReason, RuleActionType, RuleConditions};
use gelyan_types::{CurrencyCode, GelyanError};
use sqlx::PgPool;
use time::OffsetDateTime;

use crate::support::{Shop, dec, merchandise};

/// The shop's history with a stable prior price of 100 € since day 0.
async fn shop_at_day_32(owner: PgPool) -> (Shop, uuid::Uuid) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    (shop, product)
}

/// A17: a reduction reserved to France waits for the country, then costs 80 € + 5 €.
#[sqlx::test(migrations = "./migrations")]
async fn a17_destination_reduction_waits_for_the_country(owner: PgPool) {
    let (shop, product) = shop_at_day_32(owner).await;
    let mut draft = shop.draft(
        "FRANCE20",
        10,
        Some("FRANCE20"),
        RuleActionType::Percent,
        "20",
    );
    draft.conditions = RuleConditions {
        destination_countries: vec!["FR".to_owned()],
        ..RuleConditions::default()
    };
    let rule = shop.create(&draft).await.id;
    shop.project().await;

    let waiting = shop.basket_without_address(&[(product, 1)]).await;
    let waiting = shop
        .apply(&waiting.token, "FRANCE20")
        .await
        .expect("code kept");
    let status = waiting.cart.coupon_status.clone().expect("coupon status");
    assert_eq!(status.status, "not_applicable");
    assert_eq!(
        status.reason,
        Some(CouponNotApplicableReason::PendingDestination)
    );
    assert_eq!(merchandise(&waiting.cart), dec("100"));

    let paris = shop.send_to(&waiting.into(), "FR", "75004").await;
    let paris = shop.ship(&paris).await;
    assert_eq!(merchandise(&paris.cart), dec("80"));
    assert_eq!(paris.cart.grand_total.amount, dec("85"));
    assert_eq!(shop.references(rule, product).await, [dec("100")]);
}

/// A18: a cart −10 % with 5 € shipping costs 95 €, never 5 €.
#[sqlx::test(migrations = "./migrations")]
async fn a18_next_cart_reduction_keeps_shipping_apart(owner: PgPool) {
    let (shop, product) = shop_at_day_32(owner).await;
    shop.percent(10, Some("HIVER10"), "10").await;
    shop.project().await;
    let basket = shop.basket(&[(product, 1)], Some("HIVER10")).await;
    let basket = shop.ship(&basket).await;
    assert_eq!(merchandise(&basket.cart), dec("90"));
    assert_eq!(basket.cart.grand_total.amount, dec("95"));
}

/// A19, A28: the order freezes what the cart showed, and an old quote cannot be confirmed silently.
#[sqlx::test(migrations = "./migrations")]
async fn a28_order_freezes_the_quoted_reduction(owner: PgPool) {
    let (shop, product) = shop_at_day_32(owner).await;
    shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    let basket = shop.basket(&[(product, 1)], Some("NOEL20")).await;
    let basket = shop.ship(&basket).await;

    let mut stale = shop.checkout(&basket);
    stale.pricing_revision = Some("0".repeat(64));
    let refused = shop.place(&stale).await.expect_err("stale quote");
    assert!(
        matches!(&refused, GelyanError::Conflict { code, .. } if code == "cart_changed"),
        "{refused:?}"
    );
    let mut missing = shop.checkout(&basket);
    missing.pricing_revision = None;
    let refused = shop.place(&missing).await.expect_err("old client");
    assert!(
        matches!(&refused, GelyanError::Conflict { code, .. } if code == "cart_changed")
            || matches!(&refused, GelyanError::Validation { .. }),
        "{refused:?}"
    );

    let placed = shop.place(&shop.checkout(&basket)).await.expect("order");
    assert_eq!(placed.grand_total.amount, dec("85"));
    let frozen: serde_json::Value =
        sqlx::query_scalar("SELECT applied_rules_snapshot FROM orders WHERE id = $1")
            .bind(placed.order_id)
            .fetch_one(&shop.owner)
            .await
            .expect("snapshot");
    let reference = &frozen[0]["line_shares"][0]["reference"];
    assert_eq!(reference["unit_amount"]["amount"], "100.00", "{frozen}");
    assert_eq!(
        reference["resulting_line_amount"]["amount"], "80.00",
        "{frozen}"
    );
    assert!(reference["launch_id"].is_string(), "{frozen}");
}

/// Decision 18: a shopper's cart is brought up to date without waiting for the projector.
#[sqlx::test(migrations = "./migrations")]
async fn a16_cart_catches_up_before_pricing(owner: PgPool) {
    let (shop, product) = shop_at_day_32(owner).await;
    shop.percent(10, None, "20").await;
    let before = shop.basket(&[(product, 1)], None).await;
    assert_eq!(
        merchandise(&before.cart),
        dec("100"),
        "reference not proven yet"
    );

    shop.engine
        .catch_up_cart(
            &shop.app,
            Some(&before.token),
            None,
            Duration::from_secs(10),
        )
        .await;
    let after = shop.refresh(&before).await;
    assert_eq!(merchandise(&after.cart), dec("80"));
    assert_eq!(after.cart.items[0].cart_reductions.len(), 1);
}

/// Decision 26: the dedicated task publishes every pending change and stops on request.
#[sqlx::test(migrations = "./migrations")]
async fn a19_projection_worker_drains_the_stream(owner: PgPool) {
    let (shop, product) = shop_at_day_32(owner).await;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let worker = ProjectionWorker::new(shop.app.clone(), shop.engine.clone());
    let task = tokio::spawn(worker.run(stopped));
    shop.percent(10, None, "20").await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let lag = projection_lag(&shop.app).await.expect("lag");
        if lag
            .iter()
            .all(|l| l.pending_revisions == 0 && l.overdue_boundaries == 0)
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "worker did not catch up: {lag:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(shop.pays(product, None).await, dec("80"));
    stop.send(true).expect("stop");
    tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("worker stops")
        .expect("worker task");
}

/// Decision 5: a catalogue promotion compares with the cart prices of the 30 previous days.
#[sqlx::test(migrations = "./migrations")]
async fn a5_catalogue_comparison_counts_cart_prices(owner: PgPool) {
    let (shop, product) = shop_at_day_32(owner).await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    shop.at_day(39).await;
    shop.deactivate(rule).await;
    shop.project().await;
    shop.at_day(45).await;
    shop.sale(product, "90", 45, 60).await;
    shop.project().await;

    let now: OffsetDateTime = sqlx::query_scalar("SELECT cart_offer_clock()")
        .fetch_one(&shop.owner)
        .await
        .expect("clock");
    let view = compute_omnibus_reference_for_locale(
        &shop.app,
        product,
        shop.channel,
        "EUR".parse::<CurrencyCode>().expect("currency"),
        now,
        "fr-FR",
    )
    .await
    .expect("reference")
    .expect("priced");
    assert!(view.is_on_sale);
    assert_eq!(view.reference_price.map(|m| m.amount), Some(dec("80")));
    assert!(!view.show_discount_badge, "90 € is no reduction from 80 €");
}

/// A24: the Art. 59c threshold is decided on the net after the announced reduction, and the line
/// still shows its 30-day reference.
#[sqlx::test(migrations = "./migrations")]
async fn a24_oss_threshold_after_an_announced_reduction(owner: PgPool) {
    let shop = Shop::open(owner).await;
    shop.sql(
        "INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id, country_code,
             region_code, postcode_pattern, rate, name, priority, valid_period)
         SELECT ptc.id, ctc.id, 'BE', '', '', 21, 'BE TVA 21% (test)', 0,
                tstzrange('2020-01-01T00:00:00Z'::timestamptz, NULL, '[)')
         FROM tax_classes ptc, tax_classes ctc
         WHERE ptc.class_type = 'product' AND ctc.code = 'customer_retail'",
    )
    .await;
    let parka = shop.product("PARKA", "89.90").await;
    shop.at_day(32).await;
    shop.percent(10, Some("LOT20"), "20").await;
    shop.project().await;

    let full = shop.basket_to(&[(parka, 150)], None, "BE", "1000").await;
    assert_eq!(merchandise(&full.cart), dec("13485.00"));
    assert_eq!(
        full.cart.tax_amount.amount,
        dec("2340.37"),
        "this cart alone crosses"
    );

    let lot = shop
        .basket_to(&[(parka, 150)], Some("LOT20"), "BE", "1000")
        .await;
    assert_eq!(merchandise(&lot.cart), dec("10788.00"));
    assert_eq!(lot.cart.tax_amount.amount, dec("1798.00"), "never 1 872,30");
    let shown = &lot.cart.items[0].cart_reductions;
    assert_eq!(shown.len(), 1, "{:#?}", lot.cart.coupon_status);
    assert_eq!(shown[0].reference_unit_price.amount, dec("89.90"));
    assert_eq!(shown[0].resulting_line_amount.amount, dec("10788.00"));
}

/// A26, decision 18: while the history lags behind a change, the catalogue shows no comparison
/// it cannot prove; once the projector catches up, the comparison counts the cart prices again.
#[sqlx::test(migrations = "./migrations")]
async fn a26_lagging_history_suppresses_the_catalogue_comparison(owner: PgPool) {
    let (shop, product) = shop_at_day_32(owner).await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    shop.at_day(39).await;
    shop.deactivate(rule).await;
    shop.project().await;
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
    let view = comparison().await;
    assert_eq!(view.reference_price.map(|m| m.amount), Some(dec("80")));
    assert!(view.show_discount_badge);

    // A change of this product waits for the projector.
    shop.sql(&format!(
        "UPDATE products SET weight_grams = 600 WHERE id = '{product}'"
    ))
    .await;
    let lagging = comparison().await;
    assert!(!lagging.show_discount_badge, "{lagging:?}");
    assert!(lagging.reference_price.is_none(), "{lagging:?}");
    assert!(lagging.compliance_warning.is_some(), "{lagging:?}");

    shop.project().await;
    let view = comparison().await;
    assert_eq!(view.reference_price.map(|m| m.amount), Some(dec("80")));
    assert!(view.show_discount_badge);
}

/// A5: one targeted SKU among 1 then 50 lines costs the warm cart at most three extra batched
/// proof reads, never one read per line. The baseline is the same cart under an ordinary rule with
/// the same product condition, so only the reads an announced reduction adds are counted.
#[sqlx::test(migrations = "./migrations")]
async fn a5_proof_reads_are_batched(owner: PgPool) {
    let shop = crate::support::Shop::open(owner).await;
    let mut products = Vec::new();
    for i in 0..50 {
        products.push(shop.product(&format!("LIGNE-{i:02}"), "100").await);
    }
    shop.at_day(32).await;
    shop.project().await;
    let statements = crate::support::Statements::default();
    let _logging = statements.install();

    let mut extra = Vec::new();
    for lines in [1_usize, 50] {
        let wanted: Vec<(uuid::Uuid, i64)> = products[..lines].iter().map(|p| (*p, 1)).collect();
        let basket = shop.basket(&wanted, None).await;
        let priority = 10 + 2 * i32::try_from(lines).expect("lines");
        let mut counts = Vec::new();
        for (offset, min_qty) in [(0, Some(2)), (1, None)] {
            let mut input = shop.draft(
                &format!("Ciblée {lines} {offset}"),
                priority + offset,
                None,
                RuleActionType::Percent,
                "20",
            );
            input.conditions = RuleConditions {
                include_skus: vec!["LIGNE-00".to_owned()],
                min_qty,
                ..RuleConditions::default()
            };
            let rule = shop.create(&input).await.id;
            shop.project().await;
            shop.refresh(&basket).await;
            statements.take();
            let warm = shop.refresh(&basket).await;
            counts.push(statements.take());
            let reductions = warm.cart.items[0].cart_reductions.len();
            assert_eq!(reductions, usize::from(min_qty.is_none()), "{lines} lines");
            shop.deactivate(rule).await;
            shop.project().await;
        }
        extra.push(counts[1].saturating_sub(counts[0]));
    }
    assert!(
        extra.iter().all(|e| *e <= 3),
        "extra statements per warm cart: {extra:?}"
    );
    assert_eq!(extra[0], extra[1], "proof reads do not grow with the lines");
}

/// P14I-021: with every line on a catalogue promotion, the comparison reads of the cart's
/// finishing pass stay batched: the same few extra statements for 1 and 50 lines.
#[sqlx::test(migrations = "./migrations")]
async fn a5_catalogue_comparison_reads_are_batched(owner: PgPool) {
    let shop = crate::support::Shop::open(owner).await;
    let mut products = Vec::new();
    for i in 0..50 {
        products.push(shop.product(&format!("LIGNE-{i:02}"), "100").await);
    }
    for product in &products {
        // On sale now, by the real clock the finishing pass reads.
        shop.sale(*product, "90", 0, 60).await;
    }
    shop.at_day(32).await;
    shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    let statements = crate::support::Statements::default();
    let _logging = statements.install();
    let announced_since: Option<OffsetDateTime> =
        sqlx::query_scalar("SELECT announced_since FROM cart_offer_channels")
            .fetch_one(&shop.owner)
            .await
            .expect("announced since");
    assert!(announced_since.is_some());
    let mut extra = Vec::new();
    for lines in [1_usize, 50] {
        let wanted: Vec<(uuid::Uuid, i64)> = products[..lines].iter().map(|p| (*p, 1)).collect();
        let basket = shop.basket(&wanted, None).await;
        assert!(basket.cart.items.iter().all(|item| item.omnibus.is_some()));
        shop.refresh(&basket).await;
        statements.take();
        shop.refresh(&basket).await;
        let compared = statements.take();
        // Without any announced reduction, the comparison reads stop at the channel.
        shop.sql("UPDATE cart_offer_channels SET announced_since = NULL")
            .await;
        shop.refresh(&basket).await;
        statements.take();
        shop.refresh(&basket).await;
        let plain = statements.take();
        shop.sql(&format!(
            "UPDATE cart_offer_channels SET announced_since = '{}'",
            announced_since.expect("set")
        ))
        .await;
        extra.push(compared.saturating_sub(plain));
    }
    assert!(extra.iter().all(|e| *e <= 3), "extra statements: {extra:?}");
    assert_eq!(
        extra[0], extra[1],
        "comparison reads do not grow with the lines"
    );
}

/// P14I-022: the comparison reads only the cart prices that can reach its window. A catalogue
/// run of more than 365 days still sees a cart price from the 30 days before it started; a run
/// that started later does not, whatever the years of cart prices before.
#[sqlx::test(migrations = "./migrations")]
async fn a5_catalogue_window_bounds_the_cart_prices(owner: PgPool) {
    let (shop, product) = shop_at_day_32(owner).await;
    let other = shop.product("AUTRE", "100").await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    shop.at_day(39).await;
    shop.deactivate(rule).await;
    shop.project().await;
    // A long run of the first product starts 6 days after the cart price ended; the other
    // product's run starts 61 days after it.
    shop.sale(product, "90", 45, 500).await;
    shop.sale(other, "90", 100, 500).await;
    shop.at_day(450).await;
    shop.project().await;

    let now: OffsetDateTime = sqlx::query_scalar("SELECT cart_offer_clock()")
        .fetch_one(&shop.owner)
        .await
        .expect("clock");
    let reference = |product| {
        let shop = &shop;
        async move {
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
        }
    };
    let long = reference(product).await;
    assert!(long.is_on_sale);
    assert_eq!(
        long.reference_price.map(|m| m.amount),
        Some(dec("80")),
        "405 days into the run, the cart price before it still counts"
    );
    let later = reference(other).await;
    assert_eq!(
        later.reference_price.map(|m| m.amount),
        Some(dec("100")),
        "a cart price ended 61 days before the run is outside its window"
    );
    assert!(later.show_discount_badge);
}
