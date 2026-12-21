//! A20 and A26 measurements on native PostgreSQL. They are ignored by default and run on demand:
//!
//! ```text
//! cargo test --release -p gelyan-core --test announced_reductions bench:: -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Each test prints one `BENCH …` line per measure, copied into
//! `docs/specs/cart-announced-reductions-implementation.md` with the hardware it ran on.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use gelyan_core::offers::{ProjectionReport, projection_lag};
use gelyan_core::promotions::{RuleActionType, RuleConditions, UpsertSalesRuleInput};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{Shop, Statements, dec, merchandise};

/// Budget of the storefront catch-up (`gelyan-api`).
const CATCH_UP: Duration = Duration::from_millis(50);

struct Summary {
    p50: Duration,
    p95: Duration,
    max: Duration,
}

fn summary(samples: &[Duration]) -> Summary {
    let mut sorted = samples.to_vec();
    sorted.sort();
    let at = |q: usize| sorted[(sorted.len() * q).div_ceil(100).saturating_sub(1)];
    Summary {
        p50: at(50),
        p95: at(95),
        max: sorted.last().copied().unwrap_or_default(),
    }
}

fn ms(d: Duration) -> String {
    format!("{:.1}", d.as_secs_f64() * 1_000.0)
}

/// `count` published products `B-0001`… at €100 in one guarded transaction.
async fn bulk_products(shop: &Shop, count: u32) {
    shop.sql(&format!(
        "BEGIN;
         SELECT cart_offer_take_guard(NULL);
         CREATE TEMP TABLE bench_products ON COMMIT DROP AS
             SELECT uuidv7() AS id, 'B-' || lpad(g::text, 4, '0') AS sku
             FROM generate_series(1, {count}) AS g;
         INSERT INTO products (id, sku, product_type, attribute_set_id, status, tax_class_id,
                               weight_grams, attributes)
         SELECT id, sku, 'simple', (SELECT id FROM attribute_sets LIMIT 1), 'active',
                (SELECT id FROM tax_classes WHERE code = 'product_standard'), 500, '{{}}'
         FROM bench_products;
         INSERT INTO product_translations (product_id, store_id, name, slug, short_description)
         SELECT b.id, s.id, 'Produit ' || b.sku, lower(b.sku), ''
         FROM bench_products b JOIN stores s ON s.channel_id = '{channel}';
         INSERT INTO product_channels (product_id, channel_id)
         SELECT id, '{channel}' FROM bench_products;
         INSERT INTO product_prices (product_id, channel_id, currency_code, price, tax_included)
         SELECT id, '{channel}', 'EUR', 100, TRUE FROM bench_products;
         INSERT INTO inventory_items (product_id, source_code, quantity)
         SELECT id, 'default', 100000 FROM bench_products;
         COMMIT;",
        channel = shop.channel,
    ))
    .await;
}

async fn product_id(shop: &Shop, sku: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
        .bind(sku)
        .fetch_one(&shop.owner)
        .await
        .expect("product")
}

async fn project(shop: &Shop) -> (Duration, ProjectionReport) {
    let started = Instant::now();
    let report = shop.project().await;
    (started.elapsed(), report)
}

/// Six announced rules on `B-0001`, three automatic and three coded.
async fn six_targeted_rules(shop: &Shop) {
    for (i, value) in ["5", "10", "15", "20", "25", "30"].into_iter().enumerate() {
        let index = i32::try_from(i).expect("index");
        let code = (i % 2 == 1).then(|| format!("CIBLE{i}"));
        let mut input = shop.draft(
            &format!("Ciblée {i}"),
            100 + index * 10,
            code.as_deref(),
            RuleActionType::Percent,
            value,
        );
        input.conditions = RuleConditions {
            include_skus: vec!["B-0001".to_owned()],
            ..RuleConditions::default()
        };
        shop.create(&input).await;
    }
}

/// A global automatic rule, returned with its input to edit it later.
async fn global_rule(shop: &Shop) -> (Uuid, UpsertSalesRuleInput) {
    let input = shop.draft("Globale", 900, None, RuleActionType::Percent, "1");
    let created = shop.create(&input).await;
    (created.id, input)
}

async fn bump_global(shop: &Shop, rule: Uuid, input: &mut UpsertSalesRuleInput, step: u32) {
    let current = gelyan_core::promotions::get_sales_rule(&shop.app, rule)
        .await
        .expect("rule");
    input.action_value = dec(&format!("{}", 2 + step % 5));
    input.expected_updated_at = Some(current.updated_at);
    shop.update(rule, input).await;
}

/// A20 on `count` products: targeted edits, idle passes and global replays.
async fn a20(owner: PgPool, count: u32, assert_budget: bool) {
    let shop = Shop::open(owner).await;
    bulk_products(&shop, count).await;
    let target = product_id(&shop, "B-0001").await;
    shop.at_day(32).await;
    let (first, report) = project(&shop).await;
    println!(
        "BENCH a20 products={count} initial_projection_ms={} products={} keys={}",
        ms(first),
        report.products,
        report.published_keys
    );
    six_targeted_rules(&shop).await;
    let (global, mut global_input) = global_rule(&shop).await;
    shop.project().await;

    let statements = Statements::default();
    let _logging = statements.install();
    // Warm-up, then 30 measured targeted edits.
    for price in ["99", "100"] {
        shop.price(target, price).await;
        shop.project().await;
    }
    statements.take();
    let mut targeted = Vec::new();
    let mut queries = Vec::new();
    let mut keys = 0;
    for run in 0..30 {
        shop.price(target, if run % 2 == 0 { "99" } else { "100" })
            .await;
        statements.take();
        let (elapsed, report) = project(&shop).await;
        queries.push(statements.take());
        assert_eq!(report.products, 1, "a targeted edit evaluates its SKU only");
        assert!(report.complete);
        keys = report.published_keys;
        targeted.push(elapsed);
    }
    let mut idle = Vec::new();
    let mut idle_queries = Vec::new();
    for _ in 0..30 {
        statements.take();
        let started = Instant::now();
        let report = shop
            .engine
            .project_pending(&shop.app)
            .await
            .expect("idle pass");
        idle.push(started.elapsed());
        idle_queries.push(statements.take());
        assert!(report.is_none(), "{report:?}");
    }
    let mut replays = Vec::new();
    let mut replay_queries = Vec::new();
    let mut replay_hold = Duration::ZERO;
    for step in 0..5 {
        bump_global(&shop, global, &mut global_input, step).await;
        statements.take();
        let (elapsed, report) = project(&shop).await;
        replay_queries.push(statements.take());
        assert_eq!(report.products, count as usize, "{report:?}");
        replay_hold = replay_hold.max(report.longest_guard_hold);
        replays.push(elapsed);
    }
    let t = summary(&targeted);
    let i = summary(&idle);
    let g = summary(&replays);
    println!(
        "BENCH a20 products={count} targeted runs=30 keys={keys} p50_ms={} p95_ms={} max_ms={} statements_p50={}",
        ms(t.p50),
        ms(t.p95),
        ms(t.max),
        median(&queries)
    );
    println!(
        "BENCH a20 products={count} idle runs=30 p50_ms={} p95_ms={} max_ms={} statements_p50={}",
        ms(i.p50),
        ms(i.p95),
        ms(i.max),
        median(&idle_queries)
    );
    println!(
        "BENCH a20 products={count} global runs=5 p50_ms={} max_ms={} longest_guard_hold_ms={} statements_p50={} rule={global}",
        ms(g.p50),
        ms(g.max),
        ms(replay_hold),
        median(&replay_queries)
    );
    if assert_budget {
        assert!(
            t.p95 < Duration::from_millis(500),
            "targeted p95 {:?}",
            t.p95
        );
        assert!(i.p95 < Duration::from_millis(20), "idle p95 {:?}", i.p95);
    }
}

fn median(values: &[usize]) -> usize {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    sorted.get(sorted.len() / 2).copied().unwrap_or_default()
}

/// A20: 130 products × every group × six rules on one SKU, under the budget.
#[sqlx::test(migrations = "./migrations")]
#[ignore = "benchmark"]
async fn bench_a20_130_products(owner: PgPool) {
    a20(owner, 130, true).await;
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "benchmark"]
async fn bench_a20_100_products(owner: PgPool) {
    a20(owner, 100, true).await;
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "benchmark"]
async fn bench_a20_1000_products(owner: PgPool) {
    a20(owner, 1_000, true).await;
}

/// A26: a global replay of 1,000 products while maintenance ticks every second and eight
/// workers run 100 checkouts and Admin price edits. Then a lag past the budget pauses the
/// claims and the projector recovers.
#[sqlx::test(migrations = "./migrations")]
#[ignore = "benchmark"]
async fn bench_a26_replay_beside_checkouts_and_maintenance(owner: PgPool) {
    let shop = Arc::new(Shop::open(owner).await);
    bulk_products(&shop, 1_000).await;
    shop.at_day(32).await;
    let (global, mut global_input) = global_rule(&shop).await;
    shop.project().await;

    let baseline = mixed_transactions(&shop, 0).await;
    println!(
        "BENCH a26 baseline transactions=100 concurrency=8 throughput_tps={}.{} p50_ms={} p95_ms={} max_ms={} cart_changed={}",
        baseline.throughput_tenths / 10,
        baseline.throughput_tenths % 10,
        ms(baseline.latency.p50),
        ms(baseline.latency.p95),
        ms(baseline.latency.max),
        baseline.retries
    );

    // Maintenance: one tick a second, measured against its schedule.
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let maintenance = {
        let pool = shop.app.clone();
        tokio::spawn(async move { maintenance_ticks(pool, stopped).await })
    };
    bump_global(&shop, global, &mut global_input, 1).await;
    let replay = {
        let shop = Arc::clone(&shop);
        tokio::spawn(async move { replay_in_batches(&shop).await })
    };
    let loaded = mixed_transactions(&shop, 1).await;
    let (replay_time, holds) = replay.await.expect("replay");
    let (_, replay_report) = project(&shop).await;
    let hold = summary(&holds);
    stop.send(true).expect("stop");
    let late = maintenance.await.expect("maintenance");
    let lateness = summary(&late);
    println!(
        "BENCH a26 replay products=1000 duration_ms={} batches={} guard_hold_p50_ms={} guard_hold_p95_ms={} guard_hold_max_ms={} leftover_products={} rule={global}",
        ms(replay_time),
        holds.len(),
        ms(hold.p50),
        ms(hold.p95),
        ms(hold.max),
        replay_report.products
    );
    println!(
        "BENCH a26 loaded transactions=100 concurrency=8 throughput_tps={}.{} p50_ms={} p95_ms={} max_ms={} cart_changed={}",
        loaded.throughput_tenths / 10,
        loaded.throughput_tenths % 10,
        ms(loaded.latency.p50),
        ms(loaded.latency.p95),
        ms(loaded.latency.max),
        loaded.retries
    );
    println!(
        "BENCH a26 maintenance ticks={} lateness_p95_ms={} lateness_max_ms={}",
        late.len(),
        ms(lateness.p95),
        ms(lateness.max)
    );
    assert!(
        lateness.max < Duration::from_secs(1),
        "maintenance delayed by {:?}",
        lateness.max
    );
    assert!(
        hold.p95 < Duration::from_millis(50),
        "guard held {:?} at p95",
        hold.p95
    );

    // Lag past the budget: a change waits more than 60 s on the history clock.
    bump_global(&shop, global, &mut global_input, 2).await;
    shop.at_hour(32 * 24 + 1).await;
    let lag = projection_lag(&shop.app).await.expect("lag");
    println!("BENCH a26 forced_lag {lag:?}");
    assert!(lag.iter().any(|l| l.needs_attention()), "{lag:?}");
    let (recovery, report) = project(&shop).await;
    let lag = projection_lag(&shop.app).await.expect("lag");
    println!(
        "BENCH a26 recovery_ms={} products={} needs_attention={}",
        ms(recovery),
        report.products,
        lag.iter().any(|l| l.needs_attention())
    );
    assert!(lag.iter().all(|l| !l.needs_attention()), "{lag:?}");
}

/// The projector's batches over every product, timed one by one: same batch size, same
/// evaluation and the same guarded publication as `OfferEngine::project_channel`.
async fn replay_in_batches(shop: &Shop) -> (Duration, Vec<Duration>) {
    let started = Instant::now();
    let products: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM products WHERE sku LIKE 'B-%' ORDER BY id")
            .fetch_all(&shop.owner)
            .await
            .expect("products");
    let mut conn = shop.app.acquire().await.expect("connection");
    let mut holds = Vec::new();
    // 100 keys a batch over 8 keys a product, as the projector computes it.
    for chunk in products.chunks(12) {
        if let Some(prepared) = shop
            .engine
            .prepare_products(&mut conn, shop.channel, chunk)
            .await
            .expect("prepare")
        {
            holds.push(
                prepared
                    .publish_timed(&mut conn)
                    .await
                    .expect("publish")
                    .guard_hold,
            );
        }
        tokio::task::yield_now().await;
    }
    (started.elapsed(), holds)
}

struct Mixed {
    /// Transactions per second, in tenths (no floats in Gelyan).
    throughput_tenths: u128,
    latency: Summary,
    retries: usize,
}

/// 100 transactions on eight workers: 60 checkouts and 40 Admin price edits.
async fn mixed_transactions(shop: &Arc<Shop>, round: u32) -> Mixed {
    let started = Instant::now();
    let next = Arc::new(AtomicUsize::new(0));
    let retries = Arc::new(AtomicUsize::new(0));
    let mut workers = Vec::new();
    for worker in 0..8_u32 {
        let shop = Arc::clone(shop);
        let next = Arc::clone(&next);
        let retries = Arc::clone(&retries);
        workers.push(tokio::spawn(async move {
            let mut latencies = Vec::new();
            loop {
                let n = next.fetch_add(1, Ordering::Relaxed);
                if n >= 100 {
                    break;
                }
                let sku = format!("B-{:04}", 2 + (n as u32 + round * 100) % 990);
                let product = product_id(&shop, &sku).await;
                let begun = Instant::now();
                if n % 5 < 3 {
                    loop {
                        // As the storefront does before pricing a cart (`AppState::catch_up_cart`).
                        let basket = shop.basket(&[(product, 1)], None).await;
                        shop.engine
                            .catch_up_cart(&shop.app, Some(&basket.token), None, CATCH_UP)
                            .await;
                        let basket = shop.ship(&basket).await;
                        assert!(merchandise(&basket.cart) > dec("0"));
                        match shop.place(&shop.checkout(&basket)).await {
                            Ok(_) => break,
                            Err(gelyan_types::GelyanError::Conflict { code, .. })
                            | Err(gelyan_types::GelyanError::ConflictDetail { code, .. })
                                if code == "cart_changed" || code == "price_changed" =>
                            {
                                retries.fetch_add(1, Ordering::Relaxed);
                            }
                            Err(err) => panic!("worker {worker}: {err:?}"),
                        }
                    }
                } else {
                    shop.price(
                        product,
                        if round.is_multiple_of(2) {
                            "99.50"
                        } else {
                            "100"
                        },
                    )
                    .await;
                }
                latencies.push(begun.elapsed());
            }
            latencies
        }));
    }
    let mut latencies = Vec::new();
    for worker in workers {
        latencies.extend(worker.await.expect("worker"));
    }
    let elapsed = started.elapsed();
    Mixed {
        throughput_tenths: 1_000_000 / elapsed.as_millis().max(1),
        latency: summary(&latencies),
        retries: retries.load(Ordering::Relaxed),
    }
}

/// Runs the expiry sweep every second until stopped and returns how late each tick started.
async fn maintenance_ticks(
    pool: PgPool,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> Vec<Duration> {
    let mut late = Vec::new();
    let mut due = tokio::time::Instant::now();
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(due) => {}
            _ = stop.changed() => return late,
        }
        late.push(tokio::time::Instant::now().saturating_duration_since(due));
        gelyan_core::sweep_expired_unpaid_orders(&pool, 100)
            .await
            .expect("expiry sweep");
        due += Duration::from_secs(1);
    }
}

/// Guarded publication time by batch size, after a global edit of 1,000 products.
#[sqlx::test(migrations = "./migrations")]
#[ignore = "benchmark"]
async fn bench_publish_by_batch_size(owner: PgPool) {
    let shop = Shop::open(owner).await;
    bulk_products(&shop, 1_000).await;
    shop.at_day(32).await;
    let (global, mut global_input) = global_rule(&shop).await;
    shop.project().await;
    bump_global(&shop, global, &mut global_input, 1).await;
    let products: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM products WHERE sku LIKE 'B-%' ORDER BY sku")
            .fetch_all(&shop.owner)
            .await
            .expect("products");
    let mut conn = shop.app.acquire().await.expect("connection");
    let mut offset = 0;
    for size in [1_usize, 1, 2, 5, 10, 20, 40, 80, 160] {
        let chunk = &products[offset..offset + size];
        offset += size;
        let started = Instant::now();
        let prepared = shop
            .engine
            .prepare_products(&mut conn, shop.channel, chunk)
            .await
            .expect("prepare")
            .expect("output");
        let prepare = started.elapsed();
        let outcome = prepared.publish_timed(&mut conn).await.expect("publish");
        println!(
            "BENCH publish products={size} keys={} skipped={} prepare_ms={} guard_hold_ms={}",
            outcome.published,
            outcome.skipped,
            ms(prepare),
            ms(outcome.guard_hold)
        );
    }
}
