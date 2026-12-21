//! Decision 28: concurrent writers, projectors and checkouts, ordered by locks only (A14, A15,
//! A16, A19). Every wait is observed with `pg_blocking_pids` on a third connection, restricted to
//! the test database, and bounded.

use std::time::Duration;

use gelyan_core::orders::{cancel_order, expire_unpaid_order};
use gelyan_types::GelyanError;
use rust_decimal::Decimal;
use sqlx::{Connection, PgConnection, PgPool};

use crate::support::{Shop, connect_as_app_named, dec, merchandise};

/// A dedicated `gelyan_app` connection and its backend PID.
async fn pinned(shop: &Shop) -> (PgConnection, i32) {
    let mut conn = PgConnection::connect_with(&shop.owner.connect_options())
        .await
        .expect("pinned connection");
    sqlx::query("SET ROLE gelyan_app")
        .execute(&mut conn)
        .await
        .expect("role");
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut conn)
        .await
        .expect("pid");
    (conn, pid)
}

/// Wait until every backend named in `names` (its `application_name`) is queued behind `holder`,
/// directly or behind another waiter, and return their PIDs in the order of `names`. A backend
/// of another name, or of another database, never opens the barrier (review P14I-026).
async fn queued(observer: &PgPool, holder: i32, names: &[&str]) -> Vec<i32> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let wanted: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
    loop {
        let queue: Vec<(i32, String)> = sqlx::query_as(
            "WITH RECURSIVE queue(pid) AS (
                 SELECT pid FROM pg_stat_activity
                 WHERE datname = current_database() AND $1 = ANY (pg_blocking_pids(pid))
                 UNION
                 SELECT a.pid FROM pg_stat_activity a JOIN queue q
                   ON q.pid = ANY (pg_blocking_pids(a.pid))
                 WHERE a.datname = current_database())
             SELECT a.pid, a.application_name FROM queue q
             JOIN pg_stat_activity a ON a.pid = q.pid",
        )
        .bind(holder)
        .fetch_all(observer)
        .await
        .expect("blocking pids");
        let found: Vec<Option<i32>> = wanted
            .iter()
            .map(|name| {
                queue
                    .iter()
                    .find(|(_, application)| application == name)
                    .map(|(pid, _)| *pid)
            })
            .collect();
        if found.iter().all(Option::is_some) {
            return found.into_iter().flatten().collect();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "waiting for {wanted:?} behind backend {holder}, queued: {queue:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Wait until every backend of `pids`, each given by the requester itself, is queued behind
/// `holder`, directly or behind another waiter. A backend of another PID, of another database or
/// of the same name never opens the barrier (review P14I-026).
async fn queued_pids(observer: &PgPool, holder: i32, pids: &[i32]) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let queue: Vec<i32> = sqlx::query_scalar(
            "WITH RECURSIVE queue(pid) AS (
                 SELECT pid FROM pg_stat_activity
                 WHERE datname = current_database() AND $1 = ANY (pg_blocking_pids(pid))
                 UNION
                 SELECT a.pid FROM pg_stat_activity a JOIN queue q
                   ON q.pid = ANY (pg_blocking_pids(a.pid))
                 WHERE a.datname = current_database())
             SELECT pid FROM queue",
        )
        .bind(holder)
        .fetch_all(observer)
        .await
        .expect("blocking pids");
        if pids.iter().all(|pid| queue.contains(pid)) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "waiting for {pids:?} behind backend {holder}, queued: {queue:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Backend PID of a single-connection pool: the connection every transaction of the requester
/// runs on, given by the requester before it starts (review P14I-026).
async fn requester_pid(pool: &PgPool) -> i32 {
    assert_eq!(pool.options().get_max_connections(), 1, "one backend");
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(pool)
        .await
        .expect("requester pid")
}

/// PlaceOrder on its own pool, as a second shopper would run it.
/// `application_name` of the checkout spawned for `subject`.
fn checkout_name(subject: u8) -> String {
    format!("checkout-{subject}")
}

fn spawn_checkout(
    shop: &Shop,
    input: gelyan_core::orders::PlaceOrderInput,
    subject: u8,
) -> tokio::task::JoinHandle<Result<gelyan_core::orders::PlaceOrderOutput, GelyanError>> {
    let owner = shop.owner.clone();
    let carriers = shop.carriers.clone();
    tokio::spawn(async move {
        let app = connect_as_app_named(&owner, 2, &checkout_name(subject)).await;
        gelyan_core::orders::place_order_for_storefront(
            &app,
            &input,
            &gelyan_payment_bank_transfer::BankTransferProvider::demo(),
            &carriers,
            None,
            &[],
            &gelyan_core::orders::CheckoutAccount {
                customer_id: None,
                tracking_key: None,
                coupon_subject_key: Some(gelyan_core::promotions::CouponSubjectKey::new(
                    [subject; 32],
                )),
            },
        )
        .await
    })
}

/// A14: an output evaluated before a change is published for the revision it saw, never for the
/// later one, and a second publication of it is refused.
#[sqlx::test(migrations = "./migrations")]
async fn a14_delayed_projection_never_publishes_stale_reference(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let first = shop.percent(10, Some("NOEL20"), "20").await;

    let mut conn = shop.app.acquire().await.expect("conn");
    let held = shop
        .engine
        .prepare_products(&mut conn, shop.channel, &[product])
        .await
        .expect("prepare")
        .expect("keys to publish");

    // While A is evaluated but not published, the cart reports pending, never a guess.
    let waiting = shop.basket(&[(product, 1)], Some("NOEL20")).await;
    assert_eq!(merchandise(&waiting.cart), dec("100"));
    assert!(waiting.cart.items[0].cart_reductions.is_empty());

    shop.at_day(33).await;
    let second = shop.percent(20, Some("HIVER10"), "10").await;
    let pending = shop.basket(&[(product, 1)], Some("HIVER10")).await;
    assert_eq!(
        merchandise(&pending.cart),
        dec("100"),
        "B waits for its reference"
    );

    let (published, skipped) = held.publish(&mut conn).await.expect("publish A");
    assert!(published > 0 && skipped == 0, "{published} {skipped}");
    let again = held.publish(&mut conn).await.expect("duplicate completion");
    assert_eq!(again.0, 0, "a duplicate completion publishes nothing");
    drop(conn);

    shop.project().await;
    assert_eq!(shop.references(first, product).await, [dec("100")]);
    assert_eq!(
        shop.references(second, product).await,
        [dec("80")],
        "never 100, so never 90"
    );
    assert_eq!(shop.pays(product, Some("HIVER10")).await, dec("72"));
    assert_eq!(shop.pays(product, Some("HIVER10")).await, dec("72"));
}

/// A15: an activation that commits after a pass started is captured exactly once; a rollback
/// leaves nothing.
#[sqlx::test(migrations = "./migrations")]
async fn a15_activation_committed_during_a_pass_is_captured_once(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let mut draft = shop.draft(
        "Activée",
        10,
        None,
        gelyan_core::promotions::RuleActionType::Percent,
        "20",
    );
    draft.is_active = false;
    let rule = shop.create(&draft).await.id;
    let rolled = {
        let mut other = shop.draft(
            "Annulée",
            20,
            Some("ANNULE20"),
            gelyan_core::promotions::RuleActionType::Percent,
            "20",
        );
        other.is_active = false;
        shop.create(&other).await.id
    };
    shop.project().await;

    for (target, commit) in [(rolled, false), (rule, true)] {
        let (mut writer, writer_pid) = pinned(&shop).await;
        let mut tx = writer.begin().await.expect("begin");
        sqlx::query("SELECT cart_offer_take_guard(ARRAY[$1]::uuid[])")
            .bind(shop.channel)
            .execute(&mut *tx)
            .await
            .expect("guard");
        sqlx::query("UPDATE sales_rules SET is_active = TRUE WHERE id = $1")
            .bind(target)
            .execute(&mut *tx)
            .await
            .expect("activate");

        let projector = connect_as_app_named(&shop.owner, 2, "projector").await;
        let engine = shop.engine.clone();
        let channel = shop.channel;
        let pass = tokio::spawn(async move { engine.project_channel(&projector, channel).await });
        let waiter = queued(&shop.owner, writer_pid, &["projector"]).await[0];
        assert_ne!(waiter, writer_pid);
        if commit {
            tx.commit().await.expect("commit");
        } else {
            tx.rollback().await.expect("rollback");
        }
        tokio::time::timeout(Duration::from_secs(20), pass)
            .await
            .expect("pass ends")
            .expect("task")
            .expect("pass");
    }
    for _ in 0..2 {
        shop.project().await;
    }
    assert_eq!(
        shop.references(rule, product).await,
        [dec("100")],
        "exactly once"
    );
    assert!(
        shop.references(rolled, product).await.is_empty(),
        "a rollback leaves nothing"
    );
    assert_eq!(shop.pays(product, None).await, dec("80"));
}

/// A19: a checkout waiting for an Admin edit of its code is refused once the edit commits, with
/// no order, no use and no stock taken.
#[sqlx::test(migrations = "./migrations")]
async fn a19_checkout_waiting_for_an_edit_is_refused(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let rule = shop.percent(10, Some("ANCIEN5"), "5").await;
    shop.project().await;
    let basket = shop
        .ship(&shop.basket(&[(product, 1)], Some("ANCIEN5")).await)
        .await;
    assert_eq!(merchandise(&basket.cart), dec("95"));
    let stock_before: Decimal =
        sqlx::query_scalar("SELECT quantity FROM inventory_items WHERE product_id = $1")
            .bind(product)
            .fetch_one(&shop.owner)
            .await
            .expect("stock");

    let (mut admin, admin_pid) = pinned(&shop).await;
    let mut tx = admin.begin().await.expect("begin");
    sqlx::query("SELECT cart_offer_take_guard(ARRAY[$1]::uuid[])")
        .bind(shop.channel)
        .execute(&mut *tx)
        .await
        .expect("guard");
    sqlx::query("UPDATE sales_rules SET action_value = 1 WHERE id = $1")
        .bind(rule)
        .execute(&mut *tx)
        .await
        .expect("edit");

    let checkout = spawn_checkout(&shop, shop.checkout(&basket), 9);
    queued(&shop.owner, admin_pid, &[&checkout_name(9)]).await;
    tx.commit().await.expect("commit edit");
    let refused = tokio::time::timeout(Duration::from_secs(20), checkout)
        .await
        .expect("checkout ends")
        .expect("task")
        .expect_err("stale quote");
    assert!(
        matches!(&refused, GelyanError::Conflict { code, .. } if code == "cart_changed" || code == "price_changed")
            || matches!(&refused, GelyanError::ConflictDetail { code, .. } if code == "cart_changed" || code == "price_changed"),
        "{refused:?}"
    );
    let orders: i64 = sqlx::query_scalar("SELECT count(*) FROM orders")
        .fetch_one(&shop.owner)
        .await
        .expect("orders");
    let uses: i64 = sqlx::query_scalar("SELECT count(*) FROM sales_rule_usages")
        .fetch_one(&shop.owner)
        .await
        .expect("uses");
    let stock_after: Decimal =
        sqlx::query_scalar("SELECT quantity FROM inventory_items WHERE product_id = $1")
            .bind(product)
            .fetch_one(&shop.owner)
            .await
            .expect("stock");
    assert_eq!((orders, uses, stock_after), (0, 0, stock_before));
    assert_eq!(reserved(&shop).await, 0, "no stock reservation");
}

/// Units of stock reserved by orders.
async fn reserved(shop: &Shop) -> i64 {
    sqlx::query_scalar("SELECT COALESCE(sum(qty_delta), 0)::bigint FROM inventory_reservations")
        .fetch_one(&shop.owner)
        .await
        .expect("reservations")
}

/// A19: renaming the rule at an equal total while a checkout waits for the edit also invalidates
/// the quote, because the shopper confirmed what the reduction was called.
#[sqlx::test(migrations = "./migrations")]
async fn a19_rename_at_equal_total_is_refused(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let rule = shop.percent(10, Some("ANCIEN"), "5").await;
    shop.project().await;
    let basket = shop
        .ship(&shop.basket(&[(product, 1)], Some("ANCIEN")).await)
        .await;
    assert_eq!(merchandise(&basket.cart), dec("95"));

    let (mut admin, admin_pid) = pinned(&shop).await;
    let mut tx = admin.begin().await.expect("begin");
    sqlx::query("SELECT cart_offer_take_guard(ARRAY[$1]::uuid[])")
        .bind(shop.channel)
        .execute(&mut *tx)
        .await
        .expect("guard");
    sqlx::query("UPDATE sales_rules SET label_i18n = '{\"fr-FR\": \"NOUVEAU\"}' WHERE id = $1")
        .bind(rule)
        .execute(&mut *tx)
        .await
        .expect("rename");

    let checkout = spawn_checkout(&shop, shop.checkout(&basket), 11);
    queued(&shop.owner, admin_pid, &[&checkout_name(11)]).await;
    tx.commit().await.expect("commit rename");
    let refused = tokio::time::timeout(Duration::from_secs(20), checkout)
        .await
        .expect("checkout ends")
        .expect("task")
        .expect_err("renamed reduction");
    assert!(
        matches!(&refused, GelyanError::Conflict { code, .. } if code == "cart_changed"),
        "{refused:?}"
    );
    let orders: i64 = sqlx::query_scalar("SELECT count(*) FROM orders")
        .fetch_one(&shop.owner)
        .await
        .expect("orders");
    let uses: i64 = sqlx::query_scalar("SELECT count(*) FROM sales_rule_usages")
        .fetch_one(&shop.owner)
        .await
        .expect("uses");
    assert_eq!((orders, uses, reserved(&shop).await), (0, 0, 0));
    // The refreshed quote has the same total and the new name.
    let refreshed = shop.refresh(&basket).await;
    assert_eq!(merchandise(&refreshed.cart), dec("95"));
    assert_ne!(
        refreshed.cart.pricing_revision,
        basket.cart.pricing_revision
    );
}

/// A27: a cancellation that frees a one-use code and a checkout that wants it, in both orders.
/// Checkout first: it is refused, then the cancellation frees the code. Freed first: the code is
/// accessible again only once the history records it, so the waiting checkout is refused with its
/// quote changed, without order, use or stock; once the history caught up, the shopper's next
/// confirmation takes the code, which is the serial outcome. Never a mixed state.
#[sqlx::test(migrations = "./migrations")]
async fn a27_release_and_checkout_in_both_orders(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let mut input = shop.draft(
        "Unique",
        10,
        Some("UNIQUE20"),
        gelyan_core::promotions::RuleActionType::Percent,
        "20",
    );
    input.single_coupon_usage_limit = Some(1);
    let rule = shop.create(&input).await.id;
    shop.project().await;
    let times_used = |shop: &Shop| {
        let owner = shop.owner.clone();
        async move {
            sqlx::query_scalar::<_, i32>(
                "SELECT times_used FROM sales_rule_coupons WHERE rule_id = $1",
            )
            .bind(rule)
            .fetch_one(&owner)
            .await
            .expect("times used")
        }
    };

    for (round, release_first) in [(0_u8, true), (1, false)] {
        // Both shoppers were quoted while the code was free; A then holds it with a pending order.
        let first = shop
            .ship(&shop.basket(&[(product, 1)], Some("UNIQUE20")).await)
            .await;
        let second = shop
            .ship(&shop.basket(&[(product, 1)], Some("UNIQUE20")).await)
            .await;
        assert_eq!(merchandise(&second.cart), dec("80"), "round {round}");
        let held = shop.place(&shop.checkout(&first)).await.expect("order A");
        assert_eq!(times_used(&shop).await, 1);
        let orders_before: i64 = sqlx::query_scalar("SELECT count(*) FROM orders")
            .fetch_one(&shop.owner)
            .await
            .expect("orders");

        let (mut holder, holder_pid) = pinned(&shop).await;
        let mut tx = holder.begin().await.expect("begin");
        sqlx::query("SELECT cart_offer_take_guard(ARRAY[$1]::uuid[])")
            .bind(shop.channel)
            .execute(&mut *tx)
            .await
            .expect("guard");
        let canceller = connect_as_app_named(&shop.owner, 1, "cancel").await;
        let cancel_pid = requester_pid(&canceller).await;
        let cancel = {
            let app = canceller.clone();
            let order = held.order_id;
            move || tokio::spawn(async move { cancel_order(&app, order, Some("test"), None).await })
        };
        let (cancelled, checkout) = if release_first {
            let cancelled = cancel();
            queued_pids(&shop.owner, holder_pid, &[cancel_pid]).await;
            let checkout = spawn_checkout(&shop, shop.checkout(&second), 20 + round);
            queued(
                &shop.owner,
                holder_pid,
                &["cancel", &checkout_name(20 + round)],
            )
            .await;
            (cancelled, checkout)
        } else {
            let checkout = spawn_checkout(&shop, shop.checkout(&second), 20 + round);
            queued(&shop.owner, holder_pid, &[&checkout_name(20 + round)]).await;
            let cancelled = cancel();
            queued_pids(&shop.owner, holder_pid, &[cancel_pid]).await;
            queued(
                &shop.owner,
                holder_pid,
                &[&checkout_name(20 + round), "cancel"],
            )
            .await;
            (cancelled, checkout)
        };
        tx.commit().await.expect("release the guard");
        let bounded = Duration::from_secs(20);
        tokio::time::timeout(bounded, cancelled)
            .await
            .expect("cancel ends")
            .expect("task")
            .expect("cancel");
        let placed = tokio::time::timeout(bounded, checkout)
            .await
            .expect("checkout ends")
            .expect("task");
        let orders: i64 = sqlx::query_scalar("SELECT count(*) FROM orders")
            .fetch_one(&shop.owner)
            .await
            .expect("orders");
        if release_first {
            let refused = placed.expect_err("the release is not recorded yet");
            assert!(
                matches!(&refused, GelyanError::ConflictDetail { code, .. } | GelyanError::Conflict { code, .. }
                    if code == "price_changed" || code == "cart_changed"),
                "{refused:?}"
            );
            assert_eq!(orders, orders_before);
            assert_eq!((times_used(&shop).await, reserved(&shop).await), (0, 0));
            shop.project().await;
            let refreshed = shop.refresh(&second).await;
            assert_eq!(
                merchandise(&refreshed.cart),
                dec("80"),
                "the freed code applies"
            );
            let order = shop
                .place(&shop.checkout(&refreshed))
                .await
                .expect("the freed code is taken");
            assert_eq!(times_used(&shop).await, 1);
            // Leave the code free for the next round.
            cancel_order(&shop.app, order.order_id, Some("test"), None)
                .await
                .expect("cancel B");
        } else {
            let refused = placed.expect_err("the code is still held");
            assert!(
                matches!(&refused, GelyanError::Validation { code, .. } | GelyanError::Conflict { code, .. }
                    if code == "coupon_usage_exhausted"),
                "{refused:?}"
            );
            assert_eq!(orders, orders_before);
        }
        assert_eq!(
            times_used(&shop).await,
            0,
            "round {round}: exactly one release each"
        );
        assert_eq!(
            reserved(&shop).await,
            0,
            "round {round}: every reservation returned"
        );
        shop.project().await;
        assert_eq!(
            shop.references(rule, product).await,
            [dec("100")],
            "round {round}"
        );
    }
}

/// A27: a code generator and the deletion of its rule, in both orders. Deleted first, the generator
/// stops without a code; generated first, the deletion removes the rule with its codes. Never an
/// orphan code, a deadlock or a half-written batch.
#[sqlx::test(migrations = "./migrations")]
async fn a27_generator_and_deletion_in_both_orders(owner: PgPool) {
    use gelyan_core::promotions::{
        Announcement, CouponFormat, CouponMode, GenerateCouponsInput, PersonalReason,
        delete_sales_rule, enqueue_coupon_batch, run_coupon_batch_generation,
    };
    let shop = Shop::open(owner).await;
    shop.product("PULL", "100").await;
    shop.at_day(32).await;

    for (round, delete_first) in [(0_i32, true), (1, false)] {
        let mut input = shop.draft(
            &format!("Anniversaire {round}"),
            10 + round,
            None,
            gelyan_core::promotions::RuleActionType::Percent,
            "20",
        );
        input.coupon_mode = CouponMode::Generated;
        input.announcement = Some(Announcement::Personal);
        input.personal_reason = Some(PersonalReason::Birthday);
        input.individual_distribution_confirmed = true;
        let rule = shop.create(&input).await.id;
        let batch = enqueue_coupon_batch(
            &shop.app,
            rule,
            &GenerateCouponsInput {
                quantity: 20,
                code_length: None,
                format: CouponFormat::Alphanumeric,
                prefix: None,
                suffix: None,
                dash_every: None,
                usage_limit: Some(1),
            },
        )
        .await
        .expect("batch")
        .id;

        let (mut holder, holder_pid) = pinned(&shop).await;
        let mut tx = holder.begin().await.expect("begin");
        sqlx::query("SELECT cart_offer_take_guard(ARRAY[$1]::uuid[])")
            .bind(shop.channel)
            .execute(&mut *tx)
            .await
            .expect("guard");
        let generator = connect_as_app_named(&shop.owner, 1, "generate").await;
        let deleter = connect_as_app_named(&shop.owner, 1, "delete").await;
        let (generate_pid, delete_pid) = (
            requester_pid(&generator).await,
            requester_pid(&deleter).await,
        );
        let generate = {
            let app = generator.clone();
            move || tokio::spawn(async move { run_coupon_batch_generation(&app, batch).await })
        };
        let delete = {
            let app = deleter.clone();
            move || tokio::spawn(async move { delete_sales_rule(&app, rule).await })
        };
        let (generated, deleted) = if delete_first {
            let deleted = delete();
            queued_pids(&shop.owner, holder_pid, &[delete_pid]).await;
            let generated = generate();
            queued_pids(&shop.owner, holder_pid, &[delete_pid, generate_pid]).await;
            (generated, deleted)
        } else {
            let generated = generate();
            queued_pids(&shop.owner, holder_pid, &[generate_pid]).await;
            let deleted = delete();
            queued_pids(&shop.owner, holder_pid, &[generate_pid, delete_pid]).await;
            (generated, deleted)
        };
        tx.commit().await.expect("release the guard");
        let bounded = Duration::from_secs(20);
        tokio::time::timeout(bounded, deleted)
            .await
            .expect("deletion ends")
            .expect("task")
            .expect("delete");
        tokio::time::timeout(bounded, generated)
            .await
            .expect("generator ends")
            .expect("task")
            .expect("generator stops cleanly");
        let (rules, codes, batches): (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM sales_rules WHERE id = $1),
                    (SELECT count(*) FROM sales_rule_coupons WHERE rule_id = $1),
                    (SELECT count(*) FROM sales_rule_coupon_batches WHERE id = $2)",
        )
        .bind(rule)
        .bind(batch)
        .fetch_one(&shop.owner)
        .await
        .expect("state");
        assert_eq!((rules, codes, batches), (0, 0, 0), "round {round}");
        assert!(shop.project().await.complete, "round {round}");
    }
}

/// A16: a one-use code taken by a pending order keeps its reference; once released by expiry the
/// public price is still the one that counted, and the next campaign starts from it.
#[sqlx::test(migrations = "./migrations")]
async fn a16_one_use_code_released_by_expiry(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let mut draft = shop.draft(
        "UNIQUE20",
        10,
        Some("UNIQUE20"),
        gelyan_core::promotions::RuleActionType::Percent,
        "20",
    );
    draft.single_coupon_usage_limit = Some(1);
    let rule = shop.create(&draft).await.id;
    shop.project().await;

    let basket = shop
        .ship(&shop.basket(&[(product, 1)], Some("UNIQUE20")).await)
        .await;
    assert_eq!(basket.cart.grand_total.amount, dec("85"));
    let order = shop.place(&shop.checkout(&basket)).await.expect("order");
    shop.project().await;
    let exhausted = shop.basket(&[(product, 1)], None).await;
    assert!(
        shop.apply(&exhausted.token, "UNIQUE20").await.is_err(),
        "code used"
    );

    // The payment deadline passes (owner only: the application cannot move it).
    sqlx::query("UPDATE orders SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(order.order_id)
        .execute(&shop.owner)
        .await
        .expect("deadline");
    let outcome = expire_unpaid_order(&shop.app, order.order_id)
        .await
        .expect("expire");
    assert_eq!(outcome, gelyan_core::orders::ExpireOrderOutcome::Expired);
    let twice = expire_unpaid_order(&shop.app, order.order_id)
        .await
        .expect("expire again");
    assert_eq!(
        twice,
        gelyan_core::orders::ExpireOrderOutcome::AlreadyHandled
    );
    shop.project().await;
    shop.project().await;
    assert_eq!(
        shop.pays(product, Some("UNIQUE20")).await,
        dec("80"),
        "released"
    );
    assert_eq!(
        shop.references(rule, product).await,
        [dec("100")],
        "one launch, kept while exhausted"
    );

    shop.at_day(34).await;
    shop.deactivate(rule).await;
    let next = shop.percent(20, Some("HIVER10"), "10").await;
    shop.project().await;
    assert_eq!(shop.references(next, product).await, [dec("80")]);
    assert_eq!(shop.pays(product, Some("HIVER10")).await, dec("72"));
}

/// A16, cancellation: an Admin cancellation releases the code exactly once.
#[sqlx::test(migrations = "./migrations")]
async fn a16_one_use_code_released_by_cancellation(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let mut draft = shop.draft(
        "UNIQUE20",
        10,
        Some("UNIQUE20"),
        gelyan_core::promotions::RuleActionType::Percent,
        "20",
    );
    draft.single_coupon_usage_limit = Some(1);
    shop.create(&draft).await;
    shop.project().await;
    let basket = shop
        .ship(&shop.basket(&[(product, 1)], Some("UNIQUE20")).await)
        .await;
    let order = shop.place(&shop.checkout(&basket)).await.expect("order");
    cancel_order(&shop.app, order.order_id, Some("test"), None)
        .await
        .expect("cancel");
    let released: i64 = sqlx::query_scalar(
        "SELECT times_used FROM sales_rule_coupons WHERE code_normalized = 'UNIQUE20'",
    )
    .fetch_one(&shop.owner)
    .await
    .unwrap_or(0);
    assert_eq!(released, 0, "exactly one release");
    shop.project().await;
    assert_eq!(shop.pays(product, Some("UNIQUE20")).await, dec("80"));
}

/// A27: two shoppers confirm the last use of a code at once. Exactly one order takes it, as in a
/// serial run; the other is refused with the P1.4e exhaustion code, without stock or order.
#[sqlx::test(migrations = "./migrations")]
async fn a27_last_code_goes_to_exactly_one_checkout(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let mut input = shop.draft(
        "Dernier",
        10,
        Some("DERNIER"),
        gelyan_core::promotions::RuleActionType::Percent,
        "20",
    );
    input.single_coupon_usage_limit = Some(1);
    let rule = shop.create(&input).await.id;
    shop.project().await;
    let first = shop
        .ship(&shop.basket(&[(product, 1)], Some("DERNIER")).await)
        .await;
    let second = shop
        .ship(&shop.basket(&[(product, 1)], Some("DERNIER")).await)
        .await;
    assert_eq!(merchandise(&first.cart), dec("80"));
    assert_eq!(merchandise(&second.cart), dec("80"));
    // Hold the code row in a lock-only transaction while both checkouts reach it.
    let (mut holder, holder_pid) = pinned(&shop).await;
    let mut tx = holder.begin().await.expect("begin");
    sqlx::query("SELECT 1 FROM sales_rule_coupons WHERE rule_id = $1 FOR UPDATE")
        .bind(rule)
        .execute(&mut *tx)
        .await
        .expect("code lock");
    let one = spawn_checkout(&shop, shop.checkout(&first), 1);
    let two = spawn_checkout(&shop, shop.checkout(&second), 2);
    queued(
        &shop.owner,
        holder_pid,
        &[&checkout_name(1), &checkout_name(2)],
    )
    .await;
    tx.rollback().await.expect("release");

    let mut outcomes = Vec::new();
    for task in [one, two] {
        outcomes.push(
            tokio::time::timeout(Duration::from_secs(20), task)
                .await
                .expect("checkout ends")
                .expect("task"),
        );
    }
    let placed: Vec<_> = outcomes.iter().filter_map(|o| o.as_ref().ok()).collect();
    let refused: Vec<_> = outcomes.iter().filter_map(|o| o.as_ref().err()).collect();
    assert_eq!(placed.len(), 1, "{outcomes:?}");
    assert_eq!(placed[0].grand_total.amount, dec("85"));
    assert!(
        refused.iter().all(|e| matches!(e,
            GelyanError::Validation { code, .. } | GelyanError::Conflict { code, .. }
                if code == "coupon_usage_exhausted")),
        "{refused:?}"
    );
    let (orders, uses, reserved): (i64, i64, Decimal) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM orders), (SELECT count(*) FROM sales_rule_usages),
                (SELECT COALESCE(sum(qty_delta), 0) FROM inventory_reservations
                 WHERE product_id = $1)",
    )
    .bind(product)
    .fetch_one(&shop.owner)
    .await
    .expect("counts");
    assert_eq!((orders, uses, reserved), (1, 1, Decimal::ONE));
    // The reservation keeps the reference: the campaign is provisionally exhausted, not ended.
    shop.project().await;
    assert_eq!(shop.references(rule, product).await, [dec("100")]);
}

/// A27: a new campaign generation invalidates an open quote even when the client confirms the
/// right total: the generation restarts from the €80 the first one made public.
#[sqlx::test(migrations = "./migrations")]
async fn a27_generation_change_invalidates_the_quote_at_the_right_total(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let input = shop.draft(
        "Noel",
        10,
        Some("NOEL20"),
        gelyan_core::promotions::RuleActionType::Percent,
        "20",
    );
    let rule = shop.create(&input).await;
    shop.project().await;
    let basket = shop
        .ship(&shop.basket(&[(product, 1)], Some("NOEL20")).await)
        .await;
    assert_eq!(merchandise(&basket.cart), dec("80"));

    let mut per_item = input.clone();
    per_item.action_type = gelyan_core::promotions::RuleActionType::FixedPerItem;
    per_item.action_value = dec("20");
    per_item.expected_updated_at = Some(rule.updated_at);
    shop.update(rule.id, &per_item).await;
    shop.project().await;
    assert_eq!(
        shop.references(rule.id, product).await,
        [dec("100"), dec("80")]
    );

    let mut stale = shop.checkout(&basket);
    stale.expected_grand_total.amount = dec("65");
    let refused = shop.place(&stale).await.expect_err("old generation");
    assert!(
        matches!(&refused, GelyanError::Conflict { code, .. } if code == "cart_changed"),
        "{refused:?}"
    );
    let fresh = shop.refresh(&basket).await;
    assert_eq!(merchandise(&fresh.cart), dec("60"));
    assert_ne!(fresh.cart.pricing_revision, basket.cart.pricing_revision);
    let placed = shop.place(&shop.checkout(&fresh)).await.expect("new quote");
    assert_eq!(placed.grand_total.amount, dec("65"));
    let orders: i64 = sqlx::query_scalar("SELECT count(*) FROM orders")
        .fetch_one(&shop.owner)
        .await
        .expect("orders");
    assert_eq!(orders, 1);
}

/// A27: the channel's store closes while a pass is evaluated but not published. The output covers
/// the revisions before the move, so publishing it late is a consistent prefix, published once; the
/// next pass applies the move: the product is no longer offered anywhere, and its frozen reference
/// is kept. Same result as a serial run.
#[sqlx::test(migrations = "./migrations")]
async fn a27_store_move_during_a_pass_is_never_published(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    assert_eq!(shop.references(rule, product).await, [dec("100")]);
    let open_paths = |shop: &Shop| {
        let owner = shop.owner.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM cart_offer_intervals
                 WHERE product_id = $1 AND path_kind = 'code' AND upper_inf(validity)",
            )
            .bind(product)
            .fetch_one(&owner)
            .await
            .expect("open paths")
        }
    };
    assert!(open_paths(&shop).await > 0);

    // A price edit makes the next pass publish something, evaluated before the store moves.
    shop.price(product, "90").await;
    let mut conn = shop.app.acquire().await.expect("conn");
    let held = shop
        .engine
        .prepare_products(&mut conn, shop.channel, &[product])
        .await
        .expect("prepare")
        .expect("keys to publish");
    shop.sql(&format!(
        "SELECT cart_offer_take_guard(NULL);
         UPDATE stores SET is_active = false WHERE channel_id = '{}'",
        shop.channel
    ))
    .await;
    let (published, skipped) = held.publish(&mut conn).await.expect("late publish");
    assert!(published > 0 && skipped == 0, "{published} {skipped}");
    assert_eq!(
        held.publish(&mut conn).await.expect("duplicate").0,
        0,
        "a duplicate completion publishes nothing"
    );
    assert!(
        open_paths(&shop).await > 0,
        "the prefix ends before the move"
    );
    drop(conn);

    assert!(shop.project().await.complete);
    assert_eq!(
        open_paths(&shop).await,
        0,
        "nothing is offered without a store"
    );
    assert_eq!(
        shop.references(rule, product).await,
        [dec("100")],
        "the frozen reference stays"
    );
}

/// A destination change read the selected method before a concurrent method choice committed:
/// it must not erase that choice when it writes the cart (seen in CI as « Livraison À choisir »).
#[sqlx::test(migrations = "./migrations")]
async fn destination_change_keeps_a_method_chosen_meanwhile(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    let basket = shop.basket_to(&[(product, 1)], None, "FR", "35000").await;
    assert_eq!(basket.cart.shipping_method_code, None);

    // The method choice holds the cart row, not yet committed.
    let (mut chooser, pid) = pinned(&shop).await;
    let mut choice = chooser.begin().await.expect("begin");
    sqlx::query(
        "UPDATE carts SET shipping_carrier_code = 'flat_test', shipping_method_code = 'standard'
         WHERE guest_token_hash = $1",
    )
    .bind(gelyan_core::cart::hash_opaque_token(&basket.token))
    .execute(&mut *choice)
    .await
    .expect("choose a method");

    let destination_pool = connect_as_app_named(&shop.owner, 1, "destination").await;
    let destination_pid = requester_pid(&destination_pool).await;
    let moved = tokio::spawn({
        let shop_pool = destination_pool.clone();
        let carriers = shop.carriers.clone();
        let token = basket.token.clone();
        async move {
            gelyan_core::cart::update_cart_destination_with_services(
                &shop_pool,
                Some(&token),
                None,
                "FR",
                Some("75001"),
                &carriers,
                &[],
            )
            .await
        }
    });
    queued_pids(&shop.owner, pid, &[destination_pid]).await;
    choice.commit().await.expect("commit the choice");

    let out = moved.await.expect("task").expect("destination");
    assert_eq!(out.cart.shipping_method_code.as_deref(), Some("standard"));
    assert_eq!(out.cart.destination_postcode.as_deref(), Some("75001"));
    let stored: Option<String> =
        sqlx::query_scalar("SELECT shipping_method_code FROM carts WHERE guest_token_hash = $1")
            .bind(gelyan_core::cart::hash_opaque_token(&basket.token))
            .fetch_one(&shop.owner)
            .await
            .expect("cart");
    assert_eq!(stored.as_deref(), Some("standard"));
}

/// P14I-026: a decoy of the same database queued on the same lock, and a decoy of another
/// database queued under the same name, do not open the barrier of the requester; the barrier
/// opens once the requester, whose PID comes from its own transaction, is queued.
#[sqlx::test(migrations = "./migrations")]
async fn a14_the_barrier_waits_for_its_own_requester(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let (mut holder, holder_pid) = pinned(&shop).await;
    let mut tx = holder.begin().await.expect("begin");
    sqlx::query("SELECT cart_offer_take_guard(ARRAY[$1]::uuid[])")
        .bind(shop.channel)
        .execute(&mut *tx)
        .await
        .expect("guard");
    // Each guarded transaction gives its PID from inside, before it waits for the guard.
    let guarded = |name: &'static str| {
        let owner = shop.owner.clone();
        let channel = shop.channel;
        let (sent, pid) = tokio::sync::oneshot::channel::<i32>();
        let task = tokio::spawn(async move {
            let app = connect_as_app_named(&owner, 1, name).await;
            let mut tx = app.begin().await.expect("begin");
            let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                .fetch_one(&mut *tx)
                .await
                .expect("pid");
            sent.send(pid).expect("send pid");
            sqlx::query("SELECT cart_offer_take_guard(ARRAY[$1]::uuid[])")
                .bind(channel)
                .execute(&mut *tx)
                .await
                .expect("guard");
            tx.rollback().await.expect("release");
        });
        (task, pid)
    };
    let (decoy, decoy_pid) = guarded("decoy");
    let decoy_pid = decoy_pid.await.expect("decoy pid");
    queued_pids(&shop.owner, holder_pid, &[decoy_pid]).await;

    // Another database: a backend named like the requester waits there on its own lock.
    let other = format!("gelyan_p14i_decoy_{}", uuid::Uuid::now_v7().simple());
    // The name is made here from a UUID: no outside input.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE {other}")))
        .execute(&shop.owner)
        .await
        .expect("other database");
    let elsewhere = (*shop.owner.connect_options()).clone().database(&other);
    let mut far_holder = PgConnection::connect_with(&elsewhere)
        .await
        .expect("far holder");
    sqlx::query("SELECT pg_advisory_lock(26)")
        .execute(&mut far_holder)
        .await
        .expect("far lock");
    let mut far_decoy =
        PgConnection::connect_with(&elsewhere.clone().application_name("requester"))
            .await
            .expect("far decoy");
    let far_decoy_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut far_decoy)
        .await
        .expect("far pid");
    let far_wait = tokio::spawn(async move {
        sqlx::query("SELECT pg_advisory_lock(26)")
            .execute(&mut far_decoy)
            .await
            .expect("far wait");
        far_decoy
    });
    // The far decoy really waits, in its own database.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                            WHERE pid = $1 AND datname = $2 AND wait_event_type = 'Lock')",
        )
        .bind(far_decoy_pid)
        .bind(&other)
        .fetch_one(&shop.owner)
        .await
        .expect("far decoy state");
        if waiting {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "far decoy never waited"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Both decoys are queued and the requester is not started: its barrier must stay closed,
    // whether it waits for a name or for the PID the requester gives.
    let observer = shop.owner.clone();
    let mut by_name =
        tokio::spawn(async move { queued(&observer, holder_pid, &["requester"]).await });
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut by_name)
            .await
            .is_err(),
        "a decoy opened the barrier of the requester"
    );
    let (requester, requester_pid) = guarded("requester");
    let requester_pid = requester_pid.await.expect("requester pid");
    assert_ne!(requester_pid, far_decoy_pid);
    tokio::time::timeout(
        Duration::from_secs(20),
        queued_pids(&shop.owner, holder_pid, &[requester_pid]),
    )
    .await
    .expect("barrier opens on the requester's PID");
    let pids = tokio::time::timeout(Duration::from_secs(20), by_name)
        .await
        .expect("barrier opens")
        .expect("task");
    assert_eq!(pids, [requester_pid], "the requester of this database");
    tx.rollback().await.expect("release");
    for task in [decoy, requester] {
        tokio::time::timeout(Duration::from_secs(20), task)
            .await
            .expect("guarded ends")
            .expect("task");
    }
    sqlx::query("SELECT pg_advisory_unlock(26)")
        .execute(&mut far_holder)
        .await
        .expect("far unlock");
    let far_decoy = tokio::time::timeout(Duration::from_secs(20), far_wait)
        .await
        .expect("far decoy ends")
        .expect("task");
    far_decoy.close().await.expect("close far decoy");
    far_holder.close().await.expect("close far holder");
    drop_database(&shop.owner, &other).await;
}

/// Drop a database this test created. `WITH (FORCE)` refuses when a short-lived backend of
/// another role is connected (PostgreSQL logged « permission denied to terminate process »
/// once); the drop is retried a few times, then the error is reported.
async fn drop_database(owner: &PgPool, name: &str) {
    let mut last = None;
    for _ in 0..10 {
        match sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
        )))
        .execute(owner)
        .await
        {
            Ok(_) => return,
            Err(error) => last = Some(error),
        }
        // A retry pause for cleanup only, not an ordering proof.
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("drop database {name}: {last:?}");
}
