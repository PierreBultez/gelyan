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

use gelyan_core::LocalMediaStorage;
use gelyan_core::offers::{GUARD_HOLD_BUDGET, ProjectionReport, projection_lag};
use gelyan_core::promotions::{RuleActionType, RuleConditions, UpsertSalesRuleInput};
use gelyan_ext::MediaStorage;
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{Shop, Statement, Statements, dec, merchandise};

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
             SELECT uuidv7() AS id, 'B-' || lpad(g::text, greatest(4, length(g::text)), '0') AS sku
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

/// A26: a global replay of 1,000 products by the real projector, beside eight workers running
/// 60 checkouts and 40 real SQL price updates through the core services (not HTTP), while the
/// real maintenance pass expires one unpaid order and one privacy export coming due every second.
/// The same mutations and the same due work run once without the replay as a control. Then a lag past the budget pauses the claims and the
/// projector recovers.
#[sqlx::test(migrations = "./migrations")]
#[ignore = "benchmark"]
async fn bench_a26_replay_beside_checkouts_and_maintenance(owner: PgPool) {
    let shop = Arc::new(Shop::open(owner).await);
    bulk_products(&shop, 1_000).await;
    shop.at_day(32).await;
    let (global, mut global_input) = global_rule(&shop).await;
    shop.project().await;

    // Control: the same 60 checkouts and 40 real price edits, without a replay.
    let baseline = mixed_transactions(&shop, 0).await;
    print_mixed("services_catch_up_control", &baseline);
    let storage_dir = std::env::temp_dir().join(format!("gelyan-p14i-bench-{}", Uuid::now_v7()));
    let storage: Arc<dyn MediaStorage> = Arc::new(LocalMediaStorage::new(storage_dir.clone()));
    // Control of the due work: one unpaid order and one export coming due every second, without
    // a replay (reviews P14I-024, P14I-045).
    let quiet = start_due(&shop, &storage).await;
    let quiet = finish_due(&shop, quiet, "without_replay").await;

    // The same due work through global replays, one after another until the last deadline, so
    // that every due item meets a replay (review P14I-024).
    let due = start_due(&shop, &storage).await;
    bump_global(&shop, global, &mut global_input, 1).await;
    let replaying = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let replay = {
        let shop = Arc::clone(&shop);
        let replaying = Arc::clone(&replaying);
        let mut input = global_input.clone();
        tokio::spawn(async move {
            let started = Instant::now();
            let first = shop
                .engine
                .project_channel(&shop.app, shop.channel)
                .await
                .expect("replay");
            let first_time = started.elapsed();
            let (mut more, mut step) = (Vec::new(), 2_u32);
            while replaying.load(Ordering::Relaxed) {
                bump_global(&shop, global, &mut input, step).await;
                step += 1;
                more.push(
                    shop.engine
                        .project_channel(&shop.app, shop.channel)
                        .await
                        .expect("next replay"),
                );
            }
            (first_time, first, more, input, step)
        })
    };
    let loaded = mixed_transactions(&shop, 1).await;
    let busy = finish_due(&shop, due, "with_replay").await;
    replaying.store(false, Ordering::Relaxed);
    let (replay_time, replay, more, input, next_step) = replay.await.expect("replay");
    global_input = input;
    let (_, leftover) = project(&shop).await;
    let replays = 1 + more.len();
    let batches = replay.batches + more.iter().map(|r| r.batches).sum::<usize>();
    let over = replay.holds_over_budget + more.iter().map(|r| r.holds_over_budget).sum::<usize>();
    let longest = more
        .iter()
        .map(|r| r.longest_guard_hold)
        .fold(replay.longest_guard_hold, Duration::max);
    println!(
        "BENCH a26 replay products=1000 duration_ms={} batches={} guard_hold_max_ms={} holds_over_50ms={} published_keys={} leftover_products={} rule={global}",
        ms(replay_time),
        replay.batches,
        ms(replay.longest_guard_hold),
        replay.holds_over_budget,
        replay.published_keys,
        leftover.products
    );
    println!(
        "BENCH a26 replays_during_due_work replays={replays} batches={batches} guard_hold_max_ms={} holds_over_50ms={over}",
        ms(longest)
    );
    print_mixed("services_catch_up_during_replay", &loaded);
    // What the replay adds to the end of the due work, at p95.
    println!(
        "BENCH a26 replay_adds expiry_end_p95_ms={} export_end_p95_ms={}",
        signed_ms(busy.expiry_end.p95, quiet.expiry_end.p95),
        signed_ms(busy.export_end.p95, quiet.export_end.p95)
    );
    let _ = std::fs::remove_dir_all(&storage_dir);
    // Both series ran the same mutations (review P14I-025).
    for (series, mixed) in [("baseline", &baseline), ("loaded", &loaded)] {
        assert_eq!(mixed.orders, 60, "{series}: orders placed");
        assert_eq!(mixed.effective_edits, 40, "{series}: real price changes");
    }
    for phase in [&quiet, &busy] {
        assert!(
            phase.expiry_end.max < Duration::from_secs(1),
            "{}: a due order was released {:?} past its deadline",
            phase.label,
            phase.expiry_end.max
        );
        assert!(
            phase.export_end.max < Duration::from_secs(1),
            "{}: a due export was deleted {:?} past its deadline",
            phase.label,
            phase.export_end.max
        );
    }
    assert!(
        busy.expiry_end.p95 < quiet.expiry_end.p95 + Duration::from_secs(1)
            && busy.export_end.p95 < quiet.export_end.p95 + Duration::from_secs(1),
        "the replay delayed the maintenance by a second or more"
    );
    assert!(
        over * 100 <= batches * 5,
        "guard held past {GUARD_HOLD_BUDGET:?} on {over} of {batches} batches (longest {longest:?})"
    );

    // Lag past the budget: a change waits more than 60 s on the history clock.
    bump_global(&shop, global, &mut global_input, next_step).await;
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

/// P14I-045: an expiry that waits for the channel guard after it started ends after that wait.
/// Its start delay (the history row) leaves the wait out; the end delay the observer sees after
/// the commit includes it. The wait is proven with `pg_blocking_pids`; the hold only gives it a
/// length.
#[sqlx::test(migrations = "./migrations")]
async fn a26_the_end_delay_includes_the_wait_for_the_guard(owner: PgPool) {
    const HOLD: Duration = Duration::from_millis(400);
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let basket = shop.ship(&shop.basket(&[(product, 1)], None).await).await;
    let order = shop
        .place(&shop.checkout(&basket))
        .await
        .expect("order")
        .order_id;
    sqlx::query("UPDATE orders SET expires_at = now() WHERE id = $1")
        .bind(order)
        .execute(&shop.owner)
        .await
        .expect("due now");

    let mut holder = shop.app.acquire().await.expect("holder");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("holder pid");
    let mut tx = sqlx::Connection::begin(&mut *holder).await.expect("begin");
    sqlx::query("SELECT cart_offer_take_guard(ARRAY[$1]::uuid[])")
        .bind(shop.channel)
        .execute(&mut *tx)
        .await
        .expect("guard");
    let (_stop, stopped) = tokio::sync::watch::channel(false);
    let observer = tokio::spawn(observe_ends(
        shop.owner.clone(),
        vec![order],
        Vec::new(),
        stopped,
    ));
    let (expirer, expiry_pids) =
        crate::support::connect_as_app_pinned(&shop.owner, 1, "expiry").await;
    let expiry_pid = expiry_pids[0];
    let expiring =
        tokio::spawn(
            async move { gelyan_core::orders::expire_unpaid_order(&expirer, order).await },
        );
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let waiting: bool = sqlx::query_scalar("SELECT $1 = ANY (pg_blocking_pids($2))")
            .bind(holder_pid)
            .bind(expiry_pid)
            .fetch_one(&shop.owner)
            .await
            .expect("blocking pids");
        if waiting {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the expiry never waited for the guard"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(HOLD).await;
    tx.commit().await.expect("release the guard");
    tokio::time::timeout(Duration::from_secs(20), expiring)
        .await
        .expect("expiry ends")
        .expect("task")
        .expect("expire");
    let ends = tokio::time::timeout(Duration::from_secs(20), observer)
        .await
        .expect("observer ends")
        .expect("observer");
    let starts = expiry_start_delays(&shop, &[order]).await;
    assert_eq!((starts.len(), ends.orders.len()), (1, 1));
    assert!(ends.orders[0] >= HOLD, "end {:?}", ends.orders[0]);
    assert!(
        starts[0] + HOLD <= ends.orders[0],
        "the start delay {:?} leaves the wait out, the end delay {:?} includes it",
        starts[0],
        ends.orders[0]
    );
}

/// Unpaid orders, and privacy exports, coming due one a second in each phase.
const DUE_ORDERS: usize = 12;
/// Period of the observer connection that sees each due item end.
const OBSERVE_EVERY: Duration = Duration::from_millis(5);

/// Due work in progress: the maintenance pass and the observer run until [`finish_due`].
struct DuePhase {
    orders: Vec<Uuid>,
    exports: Vec<Uuid>,
    stop: tokio::sync::watch::Sender<bool>,
    maintenance: tokio::task::JoinHandle<Vec<Duration>>,
    observer: tokio::task::JoinHandle<Ends>,
}

/// What a phase of due work measured.
struct DueReport {
    label: &'static str,
    /// From each deadline to the moment the observer saw the order canceled and its stock
    /// released, after the commit.
    expiry_end: Summary,
    /// From each deadline to the moment the observer saw the export deleted.
    export_end: Summary,
}

async fn start_due(shop: &Shop, storage: &Arc<dyn MediaStorage>) -> DuePhase {
    let orders = due_orders(shop, DUE_ORDERS).await;
    let exports = due_exports(shop, storage.as_ref(), DUE_ORDERS).await;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let maintenance = {
        let pool = shop.app.clone();
        let privacy = privacy_pool(&shop.owner).await;
        let storage = Arc::clone(storage);
        let stopped = stopped.clone();
        tokio::spawn(async move { maintenance_ticks(pool, privacy, storage, stopped).await })
    };
    let observer = tokio::spawn(observe_ends(
        shop.owner.clone(),
        orders.clone(),
        exports.clone(),
        stopped,
    ));
    DuePhase {
        orders,
        exports,
        stop,
        maintenance,
        observer,
    }
}

/// Wait for the due work of a phase, stop it and print what it measured. The start delay of an
/// expiry is the timestamp of its history row: the start of its transaction, before it waits
/// for the channel guard (review P14I-045). The end delay is seen after the commit.
async fn finish_due(shop: &Shop, phase: DuePhase, label: &'static str) -> DueReport {
    let handled = all_due_handled(shop, &phase.orders).await;
    let ends = phase.observer.await.expect("observer");
    phase.stop.send(true).expect("stop");
    let late = phase.maintenance.await.expect("maintenance");
    let starts = expiry_start_delays(shop, &phase.orders).await;
    let picked = export_pickup_delays(shop, &phase.exports).await;
    assert!(handled, "{label}: a due order was never expired");
    assert_eq!(
        starts.len(),
        phase.orders.len(),
        "{label}: every due order is expired once"
    );
    assert_eq!(
        ends.orders.len(),
        phase.orders.len(),
        "{label}: every release is seen"
    );
    assert_eq!(
        picked.len(),
        phase.exports.len(),
        "{label}: every due export is deleted"
    );
    assert_eq!(
        ends.exports.len(),
        phase.exports.len(),
        "{label}: every deletion is seen"
    );
    assert!(!late.is_empty(), "{label}: the maintenance pass never ran");
    let lateness = summary(&late);
    let start = summary(&starts);
    let pickup = summary(&picked);
    let released: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(sum(qty_delta), 0) FROM inventory_reservations WHERE order_id = ANY($1)",
    )
    .bind(&phase.orders)
    .fetch_one(&shop.owner)
    .await
    .expect("reservations");
    let (expiry_end, export_end) = (summary(&ends.orders), summary(&ends.exports));
    println!(
        "BENCH a26 maintenance {label} ticks={} wake_lateness_p95_ms={} wake_lateness_max_ms={} due_orders={} expired={} expiry_start_delay_p50_ms={} expiry_start_delay_p95_ms={} expiry_end_delay_p50_ms={} expiry_end_delay_p95_ms={} expiry_end_delay_max_ms={} reserved_left={released}",
        late.len(),
        ms(lateness.p95),
        ms(lateness.max),
        phase.orders.len(),
        starts.len(),
        ms(start.p50),
        ms(start.p95),
        ms(expiry_end.p50),
        ms(expiry_end.p95),
        ms(expiry_end.max)
    );
    println!(
        "BENCH a26 exports {label} due_exports={} deleted={} export_pickup_delay_p50_ms={} export_pickup_delay_p95_ms={} export_end_delay_p50_ms={} export_end_delay_p95_ms={} export_end_delay_max_ms={}",
        phase.exports.len(),
        picked.len(),
        ms(pickup.p50),
        ms(pickup.p95),
        ms(export_end.p50),
        ms(export_end.p95),
        ms(export_end.max)
    );
    assert_eq!(
        released,
        Decimal::ZERO,
        "{label}: expired orders release their stock"
    );
    DueReport {
        label,
        expiry_end,
        export_end,
    }
}

/// A `gelyan_privacy` pool, the login the server gives privacy maintenance.
async fn privacy_pool(owner: &PgPool) -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_privacy").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*owner.connect_options()).clone())
        .await
        .expect("gelyan_privacy pool")
}

/// `count` ready privacy exports of one verified request, stored as files and due one a second
/// from two seconds on. Written by the schema owner, triggers off, like the privacy tests age an
/// export: the bench measures their expiry, not their preparation.
async fn due_exports(shop: &Shop, storage: &dyn MediaStorage, count: usize) -> Vec<Uuid> {
    let (request, admin) = crate::privacy::verified_request(shop, &[]).await;
    let mut ids = Vec::new();
    let mut keys = Vec::new();
    for _ in 0..count {
        let id = Uuid::now_v7();
        let key = format!("privacy/exports/{id}.json");
        storage
            .put(&key, b"{}".to_vec(), "application/json")
            .await
            .expect("export file");
        ids.push(id);
        keys.push(key);
    }
    let mut tx = shop.owner.begin().await.expect("tx");
    sqlx::query("ALTER TABLE privacy_exports DISABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .expect("triggers off");
    sqlx::query(
        "INSERT INTO privacy_exports (id, request_id, scope, format_version, storage_key, sha256,
                                      byte_size, created_by, created_at, expires_at, ready_at)
         SELECT d.id, $3, 'access', '2.6', d.key, repeat('0', 64), 2, $4,
                now() - interval '24 hours' + make_interval(secs => 2 + d.n),
                now() + make_interval(secs => 2 + d.n),
                now() - interval '24 hours' + make_interval(secs => 2 + d.n)
         FROM unnest($1::uuid[], $2::text[]) WITH ORDINALITY AS d(id, key, n)",
    )
    .bind(&ids)
    .bind(&keys)
    .bind(request)
    .bind(admin)
    .execute(&mut *tx)
    .await
    .expect("due exports");
    sqlx::query("ALTER TABLE privacy_exports ENABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .expect("triggers on");
    tx.commit().await.expect("commit");
    ids
}

/// When the observer first saw each item end, from its deadline.
#[derive(Default)]
struct Ends {
    orders: Vec<Duration>,
    exports: Vec<Duration>,
}

/// An observer connection that sees, after each commit, the orders canceled with their stock
/// released and the exports deleted, every [`OBSERVE_EVERY`], until all ended or `stop`. Its
/// resolution is that period.
async fn observe_ends(
    owner: PgPool,
    orders: Vec<Uuid>,
    exports: Vec<Uuid>,
    stop: tokio::sync::watch::Receiver<bool>,
) -> Ends {
    let mut conn = owner.acquire().await.expect("observer");
    let mut seen_orders: std::collections::BTreeMap<Uuid, i64> = std::collections::BTreeMap::new();
    let mut seen_exports: std::collections::BTreeMap<Uuid, i64> = std::collections::BTreeMap::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    while (seen_orders.len() < orders.len() || seen_exports.len() < exports.len())
        && !*stop.borrow()
        && Instant::now() < deadline
    {
        let ended: Vec<(Uuid, i64)> = sqlx::query_as(
            "SELECT o.id, (extract(epoch FROM clock_timestamp() - o.expires_at) * 1000000)::bigint
             FROM orders o
             WHERE o.id = ANY($1) AND o.order_status = 'canceled'
               AND COALESCE((SELECT sum(r.qty_delta) FROM inventory_reservations r
                             WHERE r.order_id = o.id), 0) = 0",
        )
        .bind(&orders)
        .fetch_all(&mut *conn)
        .await
        .expect("observe orders");
        for (id, micros) in ended {
            seen_orders.entry(id).or_insert(micros);
        }
        let deleted: Vec<(Uuid, i64)> = sqlx::query_as(
            "SELECT x.id, (extract(epoch FROM clock_timestamp() - x.expires_at) * 1000000)::bigint
             FROM privacy_exports x WHERE x.id = ANY($1) AND x.deleted_at IS NOT NULL",
        )
        .bind(&exports)
        .fetch_all(&mut *conn)
        .await
        .expect("observe exports");
        for (id, micros) in deleted {
            seen_exports.entry(id).or_insert(micros);
        }
        tokio::time::sleep(OBSERVE_EVERY).await;
    }
    let delay = |micros: &i64| Duration::from_micros(u64::try_from(*micros).unwrap_or(0));
    Ends {
        orders: seen_orders.values().map(delay).collect(),
        exports: seen_exports.values().map(delay).collect(),
    }
}

/// How long after its deadline each due export was deleted, on the database clock of the
/// deleting statement.
async fn export_pickup_delays(shop: &Shop, exports: &[Uuid]) -> Vec<Duration> {
    let micros: Vec<i64> = sqlx::query_scalar(
        "SELECT (extract(epoch FROM deleted_at - expires_at) * 1000000)::bigint
         FROM privacy_exports WHERE id = ANY($1) AND deleted_at IS NOT NULL",
    )
    .bind(exports)
    .fetch_all(&shop.owner)
    .await
    .expect("export delays");
    micros
        .into_iter()
        .map(|m| Duration::from_micros(u64::try_from(m).unwrap_or(0)))
        .collect()
}

/// `later - earlier` in milliseconds, signed.
fn signed_ms(later: Duration, earlier: Duration) -> String {
    if later >= earlier {
        ms(later - earlier)
    } else {
        format!("-{}", ms(earlier - later))
    }
}
/// Maintenance pass period of the bench: well under the second a due order may wait.
const MAINTENANCE_EVERY: Duration = Duration::from_millis(250);

/// One series of [`mixed_transactions`]: direct calls of the core services with the storefront
/// catch-up and SQL price updates, never HTTP (review P14I-052).
fn print_mixed(series: &str, mixed: &Mixed) {
    println!(
        "BENCH a26 {series} transactions=100 concurrency=8 mixed_tps={} orders={} order_attempts={} orders_per_s={} effective_edits={} p50_ms={} p95_ms={} max_ms={}",
        tenths(mixed.throughput_tenths),
        mixed.orders,
        mixed.attempts,
        tenths(mixed.orders_tenths),
        mixed.effective_edits,
        ms(mixed.latency.p50),
        ms(mixed.latency.p95),
        ms(mixed.latency.max)
    );
}

fn tenths(value: u128) -> String {
    format!("{}.{}", value / 10, value % 10)
}

/// `count` placed, unpaid orders (on SKUs the mixed series never touch), due one a second from
/// two seconds on.
async fn due_orders(shop: &Shop, count: usize) -> Vec<Uuid> {
    let mut orders = Vec::new();
    for i in 0..count {
        let product = product_id(shop, &format!("B-{:04}", 993 + i % 8)).await;
        let basket = shop.ship(&shop.basket(&[(product, 1)], None).await).await;
        orders.push(
            shop.place(&shop.checkout(&basket))
                .await
                .expect("order")
                .order_id,
        );
    }
    sqlx::query(
        "UPDATE orders o SET expires_at = now() + make_interval(secs => 2 + d.n)
         FROM unnest($1::uuid[]) WITH ORDINALITY AS d(id, n) WHERE o.id = d.id",
    )
    .bind(&orders)
    .execute(&shop.owner)
    .await
    .expect("due dates");
    orders
}

/// Whether every due order was expired, waiting for the last deadline (bounded).
async fn all_due_handled(shop: &Shop, due: &[Uuid]) -> bool {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let open: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM orders WHERE id = ANY($1) AND order_status = 'pending'",
        )
        .bind(due)
        .fetch_one(&shop.owner)
        .await
        .expect("open orders");
        if open == 0 {
            return true;
        }
        if Instant::now() > deadline {
            return false;
        }
        tokio::time::sleep(MAINTENANCE_EVERY).await;
    }
}

/// How long after its deadline each due order started to expire: its history row carries the
/// start of the expiring transaction (`now()`), taken before the wait for the channel guard, so
/// this is a start delay, not the moment the stock was released (review P14I-045).
async fn expiry_start_delays(shop: &Shop, due: &[Uuid]) -> Vec<Duration> {
    let micros: Vec<i64> = sqlx::query_scalar(
        "SELECT (extract(epoch FROM h.created_at - o.expires_at) * 1000000)::bigint
         FROM orders o JOIN order_status_history h
           ON h.order_id = o.id AND h.order_status = 'canceled'
         WHERE o.id = ANY($1)",
    )
    .bind(due)
    .fetch_all(&shop.owner)
    .await
    .expect("expiry delays");
    micros
        .into_iter()
        .map(|m| Duration::from_micros(u64::try_from(m).unwrap_or(0)))
        .collect()
}

struct Mixed {
    /// Transactions per second, in tenths (no floats in Gelyan).
    throughput_tenths: u128,
    /// Placed orders per second, in tenths.
    orders_tenths: u128,
    latency: Summary,
    orders: usize,
    /// Checkout attempts, a refused stale quote included.
    attempts: usize,
    /// Price edits that changed the price.
    effective_edits: usize,
}

/// 100 transactions on eight workers, through the core services, not HTTP (review P14I-052):
/// 60 checkouts that build a cart, run the storefront catch-up (`catch_up_cart`), choose a
/// delivery and place the order, and 40 price updates written in SQL by the schema owner, on the
/// same SKUs in every series, each update a real change (99.50 € then 99.00 €).
async fn mixed_transactions(shop: &Arc<Shop>, round: u32) -> Mixed {
    let started = Instant::now();
    let next = Arc::new(AtomicUsize::new(0));
    let attempts = Arc::new(AtomicUsize::new(0));
    let orders = Arc::new(AtomicUsize::new(0));
    let edits = Arc::new(AtomicUsize::new(0));
    let price = dec("100") - dec("0.5") * Decimal::from(round + 1);
    let mut workers = Vec::new();
    for worker in 0..8_u32 {
        let shop = Arc::clone(shop);
        let next = Arc::clone(&next);
        let attempts = Arc::clone(&attempts);
        let orders = Arc::clone(&orders);
        let edits = Arc::clone(&edits);
        workers.push(tokio::spawn(async move {
            let mut latencies = Vec::new();
            loop {
                let n = next.fetch_add(1, Ordering::Relaxed);
                if n >= 100 {
                    break;
                }
                let sku = format!("B-{:04}", 2 + n);
                let product = product_id(&shop, &sku).await;
                let begun = Instant::now();
                if n % 5 < 3 {
                    loop {
                        attempts.fetch_add(1, Ordering::Relaxed);
                        // As the storefront does before pricing a cart (`AppState::catch_up_cart`).
                        let basket = shop.basket(&[(product, 1)], None).await;
                        shop.engine
                            .catch_up_cart(&shop.app, Some(&basket.token), None, CATCH_UP)
                            .await;
                        let basket = shop.ship(&basket).await;
                        assert!(merchandise(&basket.cart) > dec("0"));
                        match shop.place(&shop.checkout(&basket)).await {
                            Ok(_) => {
                                orders.fetch_add(1, Ordering::Relaxed);
                                break;
                            }
                            Err(gelyan_types::GelyanError::Conflict { code, .. })
                            | Err(gelyan_types::GelyanError::ConflictDetail { code, .. })
                                if code == "cart_changed" || code == "price_changed" => {}
                            Err(err) => panic!("worker {worker}: {err:?}"),
                        }
                    }
                } else {
                    let before = current_price(&shop, product).await;
                    shop.price(product, &price.to_string()).await;
                    if current_price(&shop, product).await != before {
                        edits.fetch_add(1, Ordering::Relaxed);
                    }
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
    let elapsed = started.elapsed().as_millis().max(1);
    let orders = orders.load(Ordering::Relaxed);
    Mixed {
        throughput_tenths: 1_000_000 / elapsed,
        orders_tenths: 10_000 * orders as u128 / elapsed,
        latency: summary(&latencies),
        orders,
        attempts: attempts.load(Ordering::Relaxed),
        effective_edits: edits.load(Ordering::Relaxed),
    }
}

/// Current base price of a product on the channel.
async fn current_price(shop: &Shop, product: Uuid) -> Decimal {
    sqlx::query_scalar("SELECT price FROM product_prices WHERE product_id = $1 AND channel_id = $2")
        .bind(product)
        .bind(shop.channel)
        .fetch_one(&shop.owner)
        .await
        .expect("price")
}

/// Runs the real maintenance pass of the worker every [`MAINTENANCE_EVERY`] until stopped and
/// returns how late each pass started against its schedule.
async fn maintenance_ticks(
    pool: PgPool,
    privacy: PgPool,
    storage: Arc<dyn MediaStorage>,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> Vec<Duration> {
    let registry = gelyan_ext::GelyanBuilder::new()
        .with_media_storage(storage)
        .build()
        .expect("registry");
    // Like the server: privacy maintenance, the order expiry included, on its own login.
    let worker = gelyan_core::AsyncWorker::new(
        pool,
        gelyan_core::WorkerConfig {
            run_maintenance: true,
            sitemap_builds: false,
            expiry_sweep_interval: MAINTENANCE_EVERY,
            ..gelyan_core::WorkerConfig::default()
        },
        &registry,
    )
    .with_privacy_db(privacy);
    let mut late = Vec::new();
    let mut due = tokio::time::Instant::now();
    let mut ticks = 0_u64;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(due) => {}
            _ = stop.changed() => return late,
        }
        late.push(tokio::time::Instant::now().saturating_duration_since(due));
        worker.run_maintenance_tick(ticks).await;
        ticks += 1;
        due += MAINTENANCE_EVERY;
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

/// Preview of a public code on every product, then the write that checks its token under the
/// channel guard (reviews P14I-050, P14I-062). Logged: the write runs once per publication.
#[sqlx::test(migrations = "./migrations")]
#[ignore = "benchmark"]
async fn bench_publication_preview_1000_products(owner: PgPool) {
    use gelyan_core::promotions::preview_sales_rule_publication;
    let shop = Shop::open(owner).await;
    bulk_products(&shop, 1000).await;
    project(&shop).await;
    for day in [10, 20] {
        shop.at_day(day).await;
        shop.sql(&format!("UPDATE product_prices SET price = {}", 100 - day))
            .await;
        project(&shop).await;
    }
    shop.at_day(32).await;
    project(&shop).await;
    let statements = Statements::default();
    let _logging = statements.install();
    let mut previews = Vec::new();
    let mut writes = [Vec::new(), Vec::new()];
    let mut holds = [Vec::new(), Vec::new()];
    for step in 0..10_u32 {
        let code = format!("MESURE{step}");
        let mut input = shop.draft(&code, 10, Some(&code), RuleActionType::Percent, "10");
        let started = Instant::now();
        let preview = preview_sales_rule_publication(&shop.app, None, &input, &shop.carriers)
            .await
            .expect("preview");
        previews.push(started.elapsed());
        assert_eq!(preview.scope.verified_count, Some(1000), "{preview:?}");
        let checked = step % 2 == 0;
        input.publication_token = checked.then_some(preview.confirmation_token);
        statements.take();
        let started = Instant::now();
        let rule = shop.create(&input).await.id;
        writes[usize::from(checked)].push(started.elapsed());
        holds[usize::from(checked)].push(guard_times(started, &statements.take_all()).hold);
        shop.deactivate(rule).await;
        project(&shop).await;
    }
    for (series, samples) in [
        ("preview", &previews),
        ("write without token, service", &writes[0]),
        ("write without token, guard hold", &holds[0]),
        ("write with token, service", &writes[1]),
        ("write with token, guard hold", &holds[1]),
    ] {
        let s = summary(samples);
        println!(
            "BENCH PUBLICATION 1000 products {series}: p50 {} ms, max {} ms",
            ms(s.p50),
            ms(s.max)
        );
    }
}

/// What a write costs the others (review P14I-073): `wait` before it got the channel guard, and
/// `hold`, from then to the end of its commit. Only the hold delays a checkout; the rest of the
/// service call runs before the guard or after it.
struct GuardTimes {
    wait: Duration,
    hold: Duration,
}

/// Read them from the statements of one service call made at `started`.
fn guard_times(started: Instant, statements: &[Statement]) -> GuardTimes {
    let position = statements
        .iter()
        .position(|s| s.summary.contains("cart_offer_take_guard"))
        .unwrap_or_else(|| panic!("no guard in {statements:?}"));
    let guard = &statements[position];
    // The statement ran since the one before it, the release by the previous holder left out.
    let asked = statements[..position]
        .iter()
        .rfind(|s| !s.summary.contains("ROLLBACK"))
        .map_or(started, |s| s.ended);
    let commit = statements
        .iter()
        .rfind(|s| s.summary.contains("COMMIT"))
        .unwrap_or_else(|| panic!("no commit in {statements:?}"));
    GuardTimes {
        wait: guard.ended.duration_since(asked),
        hold: commit.ended.duration_since(guard.ended),
    }
}

/// P14I-073: a publication waits for another writer, then a checkout waits for the publication. The
/// hold reported leaves the first wait out, and covers the second. Both waits are proven by the PID
/// of the backend that blocks; the pause only gives the first one a length.
#[sqlx::test(migrations = "./migrations")]
async fn a26_the_publication_hold_leaves_out_its_own_wait(owner: PgPool) {
    use crate::concurrency::queued;
    use crate::support::connect_as_app_pinned;
    const PAUSE: Duration = Duration::from_millis(400);
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let input = shop.draft("Code", 10, Some("NOEL20"), RuleActionType::Percent, "20");

    let guard = "SELECT cart_offer_take_guard(ARRAY[$1]::uuid[])";
    let (holder_pool, holder_pids) = connect_as_app_pinned(&shop.owner, 1, "holder").await;
    let mut holder = holder_pool.begin().await.expect("holder");
    sqlx::query(guard)
        .bind(shop.channel)
        .execute(&mut *holder)
        .await
        .expect("guard");
    let (writer_pool, writer_pids) = connect_as_app_pinned(&shop.owner, 1, "publication").await;
    let carriers = shop.carriers.clone();
    let statements = Statements::default();
    let logging = statements.install();
    let started = Instant::now();
    let writing = tokio::spawn(async move {
        gelyan_core::promotions::create_sales_rule(&writer_pool, &input, &carriers)
            .await
            .expect("rule");
        started.elapsed()
    });
    queued(&shop.owner, holder_pids[0], &[&writer_pids]).await;
    // The next writer queues behind the publication itself.
    let (next_pool, next_pids) = connect_as_app_pinned(&shop.owner, 1, "next").await;
    let channel = shop.channel;
    let next = tokio::spawn(async move {
        let mut tx = next_pool.begin().await.expect("next");
        sqlx::query(guard)
            .bind(channel)
            .execute(&mut *tx)
            .await
            .expect("guard");
        tx.rollback().await.expect("rollback");
    });
    queued(&shop.owner, writer_pids[0], &[&next_pids]).await;
    tokio::time::sleep(PAUSE).await;
    holder.rollback().await.expect("release");
    let service = writing.await.expect("publication");
    next.await.expect("next writer");
    drop(logging);
    // The publication is the first to get the guard: its statement is the first one recorded.
    let times = guard_times(started, &statements.take_all());
    assert!(times.wait >= PAUSE, "waited {:?}", times.wait);
    assert!(
        times.hold + times.wait <= service,
        "hold {:?}, wait {:?}, service {service:?}",
        times.hold,
        times.wait
    );
    assert_eq!(shop.pays(product, None).await, dec("100"));
}
