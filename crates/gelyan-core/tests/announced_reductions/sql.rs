//! Database invariants of migration 38 (A8, A25): upgrade of a populated shop, roles, guard order,
//! net effect and immutable evidence.

use rust_decimal::Decimal;
use sqlx::{Connection, PgConnection, PgPool};
use uuid::Uuid;

use crate::support::{Shop, connect_as_app, dec, merchandise};

fn constraint_of(err: &sqlx::Error) -> Option<String> {
    err.as_database_error()
        .and_then(|db| db.constraint().map(str::to_owned))
}

fn is_permission_denied(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .and_then(|db| db.code())
        .is_some_and(|code| code == "42501")
}

/// A25: a shop populated through migration 37 upgrades; incompatible P1.4e rules wait for a
/// review, inactive, and the others keep working.
#[sqlx::test(migrations = false)]
async fn a25_upgrade_of_a_populated_shop_suspends_incompatible_rules(pool: PgPool) {
    gelyan_core::MIGRATOR
        .run_to(20260101000037, &pool)
        .await
        .expect("migrations through 37");
    gelyan_core::seed_baseline(&pool)
        .await
        .expect("pre-38 baseline");
    let channel: Uuid = sqlx::query_scalar("SELECT id FROM channels ORDER BY created_at LIMIT 1")
        .fetch_one(&pool)
        .await
        .expect("channel");
    let insert = |name: &'static str,
                  mode: &'static str,
                  announcement: &'static str,
                  conditions: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO sales_rules (channel_id, name, label_i18n, is_active, valid_period,
                                          coupon_mode, announcement, priority, action_type,
                                          action_value, conditions)
                 VALUES ($1, $2, jsonb_build_object('fr-FR', $2::text), TRUE,
                         tstzrange(now() - interval '1 day', NULL, '[)'), $3, $4,
                         (SELECT COALESCE(max(priority), 0) + 10 FROM sales_rules), 'percent', 10,
                         $5::jsonb)
                 RETURNING id",
            )
            .bind(channel)
            .bind(name)
            .bind(mode)
            .bind(announcement)
            .bind(conditions)
            .fetch_one(&pool)
            .await
            .expect("legacy rule")
        }
    };
    let shared_personal = insert(
        "Code partagé personnel",
        "single_code",
        "personal",
        r#"{"min_qty": 2}"#,
    )
    .await;
    let generated_personal = insert(
        "Codes anniversaire",
        "generated",
        "personal",
        r#"{"min_qty": 2}"#,
    )
    .await;
    let conditional = insert("Trois articles", "automatic", "public", r#"{"min_qty": 3}"#).await;

    // A18: a legacy 100 % rule including shipping, with no product outside its reach. P1.4e
    // accepted it as a code behind a quantity threshold.
    let universal: Uuid = sqlx::query_scalar(
        "INSERT INTO sales_rules (channel_id, name, label_i18n, is_active, valid_period,
                                  coupon_mode, announcement, priority, action_type, action_value,
                                  applies_to_shipping, conditions)
         VALUES ($1, 'Tout offert', '{\"fr-FR\": \"Tout offert\"}', TRUE,
                 tstzrange(now() - interval '1 day', NULL, '[)'), 'single_code', 'public', 900,
                 'percent', 100, TRUE, '{\"min_qty\": 2}')
         RETURNING id",
    )
    .bind(channel)
    .fetch_one(&pool)
    .await
    .expect("legacy universal rule");

    let mut conn = pool.acquire().await.expect("migration connection");
    gelyan_core::MIGRATOR
        .run(&mut *conn)
        .await
        .expect("migration 38 applies to a populated shop");
    drop(conn);

    let state = |id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (bool, Option<String>, bool, String)>(
                "SELECT is_active, review_reason, review_previous_active, offer_class
                 FROM sales_rules WHERE id = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .expect("rule state")
        }
    };
    assert_eq!(
        state(shared_personal).await,
        (
            false,
            Some("personal_shared_code".to_owned()),
            true,
            "personal".to_owned()
        )
    );
    assert_eq!(
        state(generated_personal).await,
        (
            false,
            Some("personal_unconfirmed".to_owned()),
            true,
            "personal".to_owned()
        )
    );
    let (active, reason, previous, _) = state(universal).await;
    assert_eq!(
        (active, reason.as_deref(), previous),
        (false, Some("universal_free"), true)
    );
    assert_eq!(
        state(conditional).await,
        (true, None, false, "conditional".to_owned())
    );

    // Every channel starts its trusted epoch at revision 1, nothing inferred before it.
    let channels: Vec<(i64, String)> =
        sqlx::query_as("SELECT head_revision, health FROM cart_offer_channels ORDER BY channel_id")
            .fetch_all(&pool)
            .await
            .expect("channels");
    assert!(!channels.is_empty());
    assert!(
        channels
            .iter()
            .all(|(head, health)| *head == 1 && health == "warming"),
        "{channels:?}"
    );
    let evidence: i64 = sqlx::query_scalar("SELECT count(*) FROM cart_offer_launches")
        .fetch_one(&pool)
        .await
        .expect("launches");
    assert_eq!(
        evidence, 0,
        "no reference is reconstructed from today's rows"
    );
}

/// A25: neither the application nor the privacy role can forge or erase commercial evidence.
#[sqlx::test(migrations = "./migrations")]
async fn a25_roles_cannot_forge_evidence(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    assert!(!shop.references(rule, product).await.is_empty());

    for statement in [
        "UPDATE cart_offer_launches SET reference_amount = 1",
        "DELETE FROM cart_offer_launches",
        "UPDATE cart_offer_intervals SET unit_amount = 1",
        "DELETE FROM cart_offer_intervals",
        "DELETE FROM cart_offer_changes",
        "UPDATE cart_offer_progress SET blocked = FALSE",
        "INSERT INTO cart_offer_steps SELECT * FROM cart_offer_steps",
    ] {
        let err = sqlx::raw_sql(sqlx::AssertSqlSafe(statement.to_owned()))
            .execute(&shop.app)
            .await
            .expect_err(statement);
        assert!(is_permission_denied(&err), "{statement}: {err}");
    }
    // Even the schema owner cannot rewrite a frozen reference.
    let err = sqlx::query("UPDATE cart_offer_launches SET reference_amount = 1")
        .execute(&shop.owner)
        .await
        .expect_err("frozen evidence");
    assert!(err.to_string().contains("cart_offer"), "{err}");

    let mut privacy = PgConnection::connect_with(&shop.owner.connect_options())
        .await
        .expect("connection");
    sqlx::query("SET ROLE gelyan_privacy")
        .execute(&mut privacy)
        .await
        .expect("privacy role");
    for statement in [
        "UPDATE cart_offer_launches SET reference_amount = 1",
        "DELETE FROM cart_offer_intervals",
    ] {
        let err = sqlx::raw_sql(sqlx::AssertSqlSafe(statement.to_owned()))
            .execute(&mut privacy)
            .await
            .expect_err(statement);
        assert!(
            is_permission_denied(&err),
            "privacy role, {statement}: {err}"
        );
    }
}

/// A25: a price write needs the channel guard first, and the guard cannot come after a row lock.
#[sqlx::test(migrations = "./migrations")]
async fn a25_unguarded_writes_are_refused(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    let app = connect_as_app(&shop.owner, 2).await;

    let mut tx = app.begin().await.expect("begin");
    sqlx::query("SELECT 1 FROM carts LIMIT 1 FOR UPDATE")
        .execute(&mut *tx)
        .await
        .expect("row lock");
    sqlx::query("SELECT pg_current_xact_id()")
        .execute(&mut *tx)
        .await
        .expect("assign a transaction id");
    let err = sqlx::query("UPDATE product_prices SET price = 90 WHERE product_id = $1")
        .bind(product)
        .execute(&mut *tx)
        .await
        .expect_err("unguarded write");
    assert_eq!(
        constraint_of(&err).as_deref(),
        Some("cart_offer_unguarded_write"),
        "{err}"
    );
    tx.rollback().await.expect("rollback");

    let mut tx = app.begin().await.expect("begin");
    sqlx::query("SELECT pg_current_xact_id()")
        .execute(&mut *tx)
        .await
        .expect("assign a transaction id");
    let err = sqlx::query("SELECT cart_offer_take_guard(ARRAY[$1]::uuid[])")
        .bind(shop.channel)
        .execute(&mut *tx)
        .await
        .expect_err("guard after a write");
    assert_eq!(
        constraint_of(&err).as_deref(),
        Some("cart_offer_guard_order"),
        "{err}"
    );
    tx.rollback().await.expect("rollback");

    // Positive path: guard first, then the write.
    let mut tx = app.begin().await.expect("begin");
    sqlx::query("SELECT cart_offer_take_guard(NULL)")
        .execute(&mut *tx)
        .await
        .expect("guard");
    sqlx::query("UPDATE product_prices SET price = 90 WHERE product_id = $1")
        .bind(product)
        .execute(&mut *tx)
        .await
        .expect("guarded write");
    tx.commit().await.expect("commit");
}

/// A8: a transaction that leaves every price input as it found it writes no revision.
#[sqlx::test(migrations = "./migrations")]
async fn a8_net_effect_of_a_transaction(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.project().await;
    let head = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT head_revision FROM cart_offer_channels WHERE channel_id = $1",
        )
        .bind(shop.channel)
        .fetch_one(&shop.owner)
        .await
        .expect("head")
    };
    let before = head().await;
    let mut tx = shop.app.begin().await.expect("begin");
    sqlx::query("SELECT cart_offer_take_guard(NULL)")
        .execute(&mut *tx)
        .await
        .expect("guard");
    for price in [50_i32, 100] {
        sqlx::query("UPDATE product_prices SET price = $2 WHERE product_id = $1")
            .bind(product)
            .bind(rust_decimal::Decimal::from(price))
            .execute(&mut *tx)
            .await
            .expect("price");
    }
    tx.commit().await.expect("commit");
    assert_eq!(
        head().await,
        before,
        "insert then undo has no accessible duration"
    );

    shop.price(product, "90").await;
    assert_eq!(head().await, before + 1, "a real change is one revision");
}

/// Decision 27, A24: commercial evidence keeps no raw code, customer, address, cart or order key,
/// so erasing a customer or anonymizing an order never has to touch it.
#[sqlx::test(migrations = "./migrations")]
async fn a24_evidence_holds_no_personal_data(owner: PgPool) {
    let shop = Shop::open_with_shipping(owner, rust_decimal::Decimal::from(5)).await;
    let product = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    let basket = shop
        .ship(&shop.basket(&[(product, 1)], Some("NOEL20")).await)
        .await;
    let input = shop.checkout(&basket);
    let order = shop.place(&input).await.expect("order");
    shop.project().await;

    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT table_name || '.' || column_name FROM information_schema.columns
         WHERE table_schema = 'public' AND table_name LIKE 'cart\\_offer\\_%'
           AND table_name NOT IN ('cart_offer_dirty', 'cart_offer_guards')
           AND column_name ~ '(order|customer|cart_id|email|address|coupon|code|token|ip)'
           AND column_name NOT IN ('currency_code', 'customer_group_id')",
    )
    .fetch_all(&shop.owner)
    .await
    .expect("columns");
    assert!(columns.is_empty(), "{columns:?}");

    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name FROM information_schema.tables
         WHERE table_schema = 'public' AND table_name LIKE 'cart\\_offer\\_%' ORDER BY 1",
    )
    .fetch_all(&shop.owner)
    .await
    .expect("tables");
    assert!(tables.len() >= 10, "{tables:?}");
    let needles = [
        "NOEL20".to_owned(),
        input.customer_email.clone(),
        input.customer_last_name.clone(),
        order.order_id.to_string(),
        basket.cart.id.to_string(),
        basket.token.clone(),
    ];
    for table in tables {
        let hits: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {table} t
             WHERE EXISTS (SELECT 1 FROM unnest($1::text[]) n
                           WHERE strpos(lower(row_to_json(t)::text), lower(n)) > 0)"
        )))
        .bind(&needles)
        .fetch_one(&shop.owner)
        .await
        .expect("scan");
        assert_eq!(hits, 0, "{table} holds personal or order data");
    }
}

/// Market of a French guest.
async fn guest_market(shop: &Shop) -> Uuid {
    sqlx::query_scalar(
        "SELECT market_id FROM cart_offer_market_members
         WHERE channel_id = $1 AND customer_group_id = $2 AND destination = 'FR'
           AND upper_inf(valid_during)",
    )
    .bind(shop.channel)
    .bind(shop.guest)
    .fetch_one(&shop.owner)
    .await
    .expect("guest market")
}

async fn progress_state(shop: &Shop, market: Uuid, product: Uuid) -> serde_json::Value {
    sqlx::query_scalar(
        "SELECT state FROM cart_offer_progress
         WHERE market_id = $1 AND product_id = $2 AND customer_group_id = $3",
    )
    .bind(market)
    .bind(product)
    .bind(shop.guest)
    .fetch_one(&shop.owner)
    .await
    .expect("progress")
}

/// `cart_offer_publish_keys` with an output written by hand, as `pool` would send it.
async fn publish_raw(
    conn: &mut PgConnection,
    channel: Uuid,
    output: &serde_json::Value,
) -> Result<Vec<String>, sqlx::Error> {
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT cart_offer_take_guard(ARRAY[$1]::uuid[])")
        .bind(channel)
        .execute(&mut *tx)
        .await?;
    let accepted = sqlx::query_scalar("SELECT cart_offer_publish_keys($1, $2)")
        .bind(channel)
        .bind(output)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(accepted)
}

/// The key entry of `product` for the guest market in a prepared output.
fn key_entry(
    output: &mut serde_json::Value,
    market: Uuid,
    product: Uuid,
    group: Uuid,
) -> &mut serde_json::Value {
    output["keys"]
        .as_array_mut()
        .expect("keys")
        .iter_mut()
        .find(|key| {
            key["market_id"] == market.to_string()
                && key["product_id"] == product.to_string()
                && key["customer_group_id"] == group.to_string()
        })
        .expect("key of the guest market")
}

/// P14I-002: a published state can only name launches of its own key, rule and generation, with
/// their frozen reference; the cart serves the amount of the immutable launch; a role that only
/// inherits the reads of the application cannot publish.
#[sqlx::test(migrations = "./migrations")]
async fn a25_publication_cannot_diverge_from_the_frozen_launch(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    let other = shop.product("GILET", "100").await;
    shop.at_day(10).await;
    shop.price(product, "80").await;
    shop.at_day(15).await;
    shop.price(product, "100").await;
    shop.at_day(32).await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    assert_eq!(shop.references(rule, product).await, [dec("80")]);
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("64"));

    let market = guest_market(&shop).await;
    let foreign: Uuid = sqlx::query_scalar(
        "SELECT id FROM cart_offer_launches
         WHERE product_id = $1 AND market_id = $2 AND customer_group_id = $3",
    )
    .bind(other)
    .bind(market)
    .bind(shop.guest)
    .fetch_one(&shop.owner)
    .await
    .expect("launch of another product");
    let before = progress_state(&shop, market, product).await;

    // A later step of the same key, evaluated honestly, then altered before publication.
    shop.at_day(33).await;
    shop.sql(&format!(
        "UPDATE products SET attributes = '{{\"couleur\": \"bleu\"}}' WHERE id = '{product}'"
    ))
    .await;
    let mut conn = shop.app.acquire().await.expect("connection");
    let prepared = shop
        .engine
        .prepare_products(&mut conn, shop.channel, &[product])
        .await
        .expect("prepare")
        .expect("keys to publish");
    let rule_key = rule.to_string();
    let forgeries: [(&str, serde_json::Value); 4] = [
        ("reference", serde_json::json!("100")),
        ("id", serde_json::json!(Uuid::now_v7())),
        ("id", serde_json::json!(foreign)),
        ("source", serde_json::json!(Uuid::now_v7())),
    ];
    for (field, value) in forgeries {
        let mut forged = prepared.output().clone();
        let key = key_entry(&mut forged, market, product, shop.guest);
        key["state"]["rules"][&rule_key]["launch"][field] = value.clone();
        let err = publish_raw(&mut conn, shop.channel, &forged)
            .await
            .expect_err("a state that differs from its launch");
        assert_eq!(
            constraint_of(&err).as_deref(),
            Some("cart_offer_invalid_projection"),
            "{field} = {value}: {err}"
        );
        assert_eq!(progress_state(&shop, market, product).await, before);
    }
    let mut generation = prepared.output().clone();
    let key = key_entry(&mut generation, market, product, shop.guest);
    key["state"]["rules"][&rule_key]["generation"] = serde_json::json!(2);
    let err = publish_raw(&mut conn, shop.channel, &generation)
        .await
        .expect_err("another generation");
    assert_eq!(
        constraint_of(&err).as_deref(),
        Some("cart_offer_invalid_projection"),
        "{err}"
    );
    assert_eq!(progress_state(&shop, market, product).await, before);

    // The privacy service inherits EXECUTE but is not a writer.
    let mut privacy = PgConnection::connect_with(&shop.owner.connect_options())
        .await
        .expect("connection");
    sqlx::query("SET ROLE gelyan_privacy")
        .execute(&mut privacy)
        .await
        .expect("privacy role");
    let err = publish_raw(&mut privacy, shop.channel, prepared.output())
        .await
        .expect_err("privacy cannot publish");
    assert!(is_permission_denied(&err), "{err}");
    for statement in [
        "SELECT cart_offer_block_channel($1, 'test')",
        "SELECT cart_offer_mark_swept($1, 0, 0)",
        "SELECT cart_offer_publish_markets($1, 0, 1, '{}')",
    ] {
        let err = sqlx::query(statement)
            .bind(shop.channel)
            .execute(&mut privacy)
            .await
            .expect_err(statement);
        assert!(is_permission_denied(&err), "{statement}: {err}");
    }

    let (published, _) = prepared.publish(&mut conn).await.expect("honest output");
    assert!(published > 0);
    drop(conn);
    assert_eq!(shop.pays(product, Some("NOEL20")).await, dec("64"));

    // Even a state rewritten by the schema owner is never served: the launch is the authority.
    shop.sql(&format!(
        "UPDATE cart_offer_progress
         SET state = jsonb_set(state, '{{rules,{rule},launch,reference}}', '\"100\"')
         WHERE market_id = '{market}' AND product_id = '{product}'
           AND customer_group_id = '{guest}'",
        guest = shop.guest
    ))
    .await;
    let basket = shop.basket(&[(product, 1)], Some("NOEL20")).await;
    assert_eq!(merchandise(&basket.cart), dec("100"), "never 80");
    assert!(basket.cart.items[0].cart_reductions.is_empty());
}

/// P14I-034: the window of a frozen reference is the exact local one, to the microsecond.
#[sqlx::test(migrations = "./migrations")]
async fn a23_publication_checks_the_exact_local_window(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    // 80 € only during the first minutes of the window of a launch on day 32.
    shop.at_minute(2 * 1440 - 10).await;
    shop.price(product, "80").await;
    shop.at_minute(2 * 1440 + 20).await;
    shop.price(product, "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let rule = shop.percent(10, Some("NOEL20"), "20").await;
    let market = guest_market(&shop).await;
    let current: Uuid = sqlx::query_scalar(
        "SELECT id FROM cart_offer_intervals
         WHERE market_id = $1 AND product_id = $2 AND customer_group_id = $3
           AND upper_inf(validity)",
    )
    .bind(market)
    .bind(product)
    .bind(shop.guest)
    .fetch_one(&shop.owner)
    .await
    .expect("interval at 100 €");

    let mut conn = shop.app.acquire().await.expect("connection");
    let prepared = shop
        .engine
        .prepare_products(&mut conn, shop.channel, &[product])
        .await
        .expect("prepare")
        .expect("keys to publish");
    let rule_key = rule.to_string();
    let shifted = |micros: i64, source: Option<Uuid>| {
        let mut output = prepared.output().clone();
        let launch = output["launches"]
            .as_array_mut()
            .expect("launches")
            .iter_mut()
            .find(|l| {
                l["market_id"] == market.to_string()
                    && l["product_id"] == product.to_string()
                    && l["customer_group_id"] == shop.guest.to_string()
                    && l["rule_id"] == rule_key
            })
            .expect("launch of the guest market");
        let start = time::OffsetDateTime::parse(
            launch["window_start"].as_str().expect("window start"),
            &time::format_description::well_known::Rfc3339,
        )
        .expect("instant");
        let moved = start + time::Duration::microseconds(micros);
        launch["window_start"] = serde_json::json!(
            moved
                .format(&time::format_description::well_known::Rfc3339)
                .expect("format")
        );
        if let Some(source) = source {
            launch["reference_amount"] = serde_json::json!("100");
            launch["source_interval"] = serde_json::json!(source);
        }
        let key = key_entry(&mut output, market, product, shop.guest);
        let state = &mut key["state"]["rules"][&rule_key]["launch"];
        state["window_start"] =
            serde_json::json!(state["window_start"].as_i64().expect("micros") + micros);
        if let Some(source) = source {
            state["reference"] = serde_json::json!("100");
            state["source"] = serde_json::json!(source);
        }
        output
    };
    for (micros, source) in [
        (1, None),
        (-1, None),
        (3_600_000_000, Some(current)),
        (-3_600_000_000, None),
    ] {
        let err = publish_raw(&mut conn, shop.channel, &shifted(micros, source))
            .await
            .expect_err("a window that is not the exact local one");
        assert_eq!(
            constraint_of(&err).as_deref(),
            Some("cart_offer_invalid_projection"),
            "{micros} µs: {err}"
        );
    }
    let (published, _) = prepared.publish(&mut conn).await.expect("exact window");
    assert!(published > 0);
    drop(conn);
    assert_eq!(shop.references(rule, product).await, [dec("80")]);
}

/// P14I-034: the SQL window and coverage instants are those of the engine around clock changes,
/// including a 30-minute change and times that are skipped or repeated.
#[sqlx::test(migrations = "./migrations")]
async fn a23_sql_window_matches_the_engine_across_clock_changes(owner: PgPool) {
    let app = connect_as_app(&owner, 1).await;
    for (zone, starts) in [
        (
            "Europe/Paris",
            [
                "2027-03-27T12:00:00Z",
                "2027-04-26T12:00:00Z",
                "2027-10-30T12:00:00Z",
                "2027-11-29T12:00:00Z",
            ],
        ),
        (
            "Australia/Lord_Howe",
            [
                "2027-04-03T00:00:00Z",
                "2027-05-02T00:00:00Z",
                "2027-10-02T00:00:00Z",
                "2027-11-01T00:00:00Z",
            ],
        ),
    ] {
        for start in starts {
            let rows: Vec<(time::OffsetDateTime, time::OffsetDateTime)> = sqlx::query_as(
                "SELECT at, cart_offer_window_start(at, $2)
                 FROM generate_series($1::timestamptz + interval '0.123457 seconds',
                                      $1::timestamptz + interval '36 hours',
                                      interval '5 minutes') AS at",
            )
            .bind(start)
            .bind(zone)
            .fetch_all(&app)
            .await
            .expect("window starts");
            assert!(rows.len() > 400);
            for (at, sql) in rows {
                let engine = gelyan_types::subtract_calendar_days_in_timezone(at, 30, zone)
                    .expect("engine window");
                assert_eq!(sql, engine, "{zone} {at}");
            }
        }
    }
}

/// P14I-064: the query of the operations guide, read from the guide itself, runs with the
/// application role in a read-only transaction and gives what the log reports: a healthy channel,
/// one over a minute late, the same once caught up, then a blocked one.
#[sqlx::test(migrations = "./migrations")]
async fn a27_the_documented_lag_query_works(owner: PgPool) {
    use gelyan_core::offers::projection_lag;
    use sqlx::Row;
    let guide = include_str!("../../../../docs/consumer-operations.md");
    let query = guide
        .split_once("-- price-history-lag")
        .and_then(|(_, rest)| rest.split_once("SQL\n"))
        .map(|(query, _)| query.trim())
        .expect("the query of the guide");
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    shop.project().await;
    let read = || async {
        let mut tx = shop.app.begin().await.expect("transaction");
        sqlx::query("SET TRANSACTION READ ONLY")
            .execute(&mut *tx)
            .await
            .expect("read only");
        let rows = sqlx::raw_sql(sqlx::AssertSqlSafe(query.to_owned()))
            .fetch_all(&mut *tx)
            .await
            .expect("the documented query");
        let logged = projection_lag(&shop.app).await.expect("lag");
        assert_eq!(rows.len(), logged.len());
        let row = rows
            .iter()
            .find(|row| row.get::<Uuid, _>("channel_id") == shop.channel)
            .expect("channel");
        let lag = logged
            .iter()
            .find(|lag| lag.channel_id == shop.channel)
            .expect("channel");
        assert_eq!(row.get::<String, _>("health"), lag.health);
        assert_eq!(
            row.get::<i64, _>("pending_revisions"),
            lag.pending_revisions
        );
        assert_eq!(
            row.get::<i64, _>("overdue_boundaries"),
            lag.overdue_boundaries
        );
        assert_eq!(row.get::<i64, _>("blocked_keys"), lag.blocked_keys);
        assert_eq!(row.get::<bool, _>("needs_attention"), lag.needs_attention());
        (
            row.get::<i64, _>("oldest_pending_seconds") > 60,
            row.get::<bool, _>("needs_attention"),
        )
    };
    assert_eq!(read().await, (false, false), "healthy");
    shop.price(product, "90").await;
    shop.at_minute(2).await;
    assert_eq!(read().await, (true, true), "over a minute late");
    shop.project().await;
    assert_eq!(read().await, (false, false), "recovered");
    shop.sql(&format!(
        "SELECT cart_offer_block_channel('{}', 'test')",
        shop.channel
    ))
    .await;
    assert_eq!(read().await, (false, true), "blocked");
}

/// P14I-075: `pg_restore` creates every trigger with an empty `search_path`. Each definition, as
/// `pg_dump` writes it, must be accepted there: an operator of an extension that lives in `public`
/// is not found. The rollout rehearsal runs the real dump and restore.
#[sqlx::test(migrations = "./migrations")]
async fn a25_every_trigger_can_be_restored(owner: PgPool) {
    let mut conn = owner.acquire().await.expect("connection");
    sqlx::query("SELECT set_config('search_path', '', false)")
        .execute(&mut *conn)
        .await
        .expect("empty search path");
    let triggers: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT t.tgname::text, t.tgrelid::regclass::text, pg_get_triggerdef(t.oid)
         FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid
         WHERE NOT t.tgisinternal AND c.relnamespace = 'public'::regnamespace",
    )
    .fetch_all(&mut *conn)
    .await
    .expect("triggers");
    assert!(triggers.len() > 50, "{}", triggers.len());
    let mut refused = Vec::new();
    for (name, table, definition) in triggers {
        let mut tx = conn.begin().await.expect("transaction");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP TRIGGER \"{name}\" ON {table}"
        )))
        .execute(&mut *tx)
        .await
        .expect("drop");
        if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(definition))
            .execute(&mut *tx)
            .await
        {
            refused.push(format!("{table}.{name}: {err}"));
        }
        tx.rollback().await.expect("rollback");
    }
    assert!(refused.is_empty(), "{refused:#?}");
}

/// P14I-075: moving a category records the products it carries, descendants included; an update
/// that keeps the path records nothing.
#[sqlx::test(migrations = "./migrations")]
async fn a25_moving_a_category_is_captured(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    let [winter, knits, jumpers] = [(); 3].map(|()| Uuid::now_v7());
    shop.sql(&format!(
        "INSERT INTO categories (id, parent_id) VALUES ('{winter}', NULL), ('{knits}', NULL)"
    ))
    .await;
    shop.sql(&format!(
        "INSERT INTO categories (id, parent_id) VALUES ('{jumpers}', '{knits}')"
    ))
    .await;
    shop.sql(&format!(
        "INSERT INTO product_categories (product_id, category_id) VALUES ('{product}', '{jumpers}')"
    ))
    .await;
    let head = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT head_revision FROM cart_offer_channels WHERE channel_id = $1",
        )
        .bind(shop.channel)
        .fetch_one(&shop.owner)
        .await
        .expect("head")
    };
    let before = head().await;
    shop.sql("UPDATE categories SET path = path").await;
    assert_eq!(head().await, before);
    // Its child moves with it.
    shop.sql(&format!(
        "UPDATE categories SET parent_id = '{winter}' WHERE id = '{knits}'"
    ))
    .await;
    assert!(head().await > before);
    let reached: bool = sqlx::query_scalar(
        "SELECT payload -> 'categories' ? $2 FROM cart_offer_facts
         WHERE kind = 'product' AND entity_key = $1 AND to_revision IS NULL",
    )
    .bind(product.to_string())
    .bind(winter.to_string())
    .fetch_one(&shop.owner)
    .await
    .expect("fact");
    assert!(reached);
}

/// A PostgreSQL client program of the most recent installed version: a dump needs one at least as
/// recent as the server, and a machine can hold several.
fn postgres_program(name: &str) -> std::path::PathBuf {
    std::fs::read_dir("/usr/lib/postgresql")
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let version: u32 = entry.file_name().to_str()?.parse().ok()?;
            let program = entry.path().join("bin").join(name);
            program.exists().then_some((version, program))
        })
        .max()
        .map_or_else(|| name.into(), |(_, program)| program)
}

/// Run a PostgreSQL client program on `database`, with the login of the tests.
fn run_on(database: &str, name: &str, arguments: &[&str]) {
    let login = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let (server, _) = login.rsplit_once('/').expect("a database in DATABASE_URL");
    let output = std::process::Command::new(postgres_program(name))
        .args(arguments)
        .arg(format!("--dbname={server}/{database}"))
        .output()
        .unwrap_or_else(|err| panic!("{name}: {err}"));
    assert!(
        output.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// What a campaign on the category `winter` did once `knits` moved under it on day 34 and its end
/// passed: references by product, then the prices recorded with their end, in days when it is the
/// deadline itself.
type CampaignTrail = (Vec<(String, Decimal)>, Vec<(String, Decimal, bool)>);

async fn move_and_pass_the_deadline(
    shop: &Shop,
    rule: Uuid,
    [winter, knits]: [Uuid; 2],
) -> CampaignTrail {
    shop.at_day(34).await;
    shop.sql(&format!(
        "UPDATE categories SET parent_id = '{winter}' WHERE id = '{knits}'"
    ))
    .await;
    shop.project().await;
    shop.at_day(41).await;
    shop.project().await;
    let launches = sqlx::query_as(
        "SELECT DISTINCT p.sku, l.reference_amount FROM cart_offer_launches l
         JOIN products p ON p.id = l.product_id WHERE l.rule_id = $1 ORDER BY 1, 2",
    )
    .bind(rule)
    .fetch_all(&shop.owner)
    .await
    .expect("launches");
    let prices = sqlx::query_as(
        "SELECT DISTINCT p.sku, i.unit_amount,
                COALESCE(upper(i.validity) = (SELECT upper(valid_period) FROM sales_rules
                                              WHERE id = $1), FALSE)
         FROM cart_offer_intervals i JOIN products p ON p.id = i.product_id ORDER BY 1, 2, 3",
    )
    .bind(rule)
    .fetch_all(&shop.owner)
    .await
    .expect("prices");
    (launches, prices)
}

/// P14I-075: a real backup taken while a campaign waits for its end restores without any error, and
/// both copies and the original then give the same launches, prices and end: the category trigger
/// is there and records a move, and the deadline is still met.
#[sqlx::test(migrations = "./migrations")]
async fn a25_a_restored_backup_keeps_the_history_going(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let jumper = shop.product("PULL", "100").await;
    let gloves = shop.product("GANTS", "50").await;
    let [winter, knits] = [(); 2].map(|()| Uuid::now_v7());
    shop.sql(&format!(
        "INSERT INTO categories (id, parent_id) VALUES ('{winter}', NULL), ('{knits}', NULL)"
    ))
    .await;
    shop.sql(&format!(
        "INSERT INTO product_categories (product_id, category_id)
         VALUES ('{jumper}', '{knits}'), ('{gloves}', '{winter}')"
    ))
    .await;
    shop.at_day(32).await;
    let mut input = shop.draft(
        "Hiver",
        10,
        Some("HIVER20"),
        gelyan_core::promotions::RuleActionType::Percent,
        "20",
    );
    input.conditions.include_category_ids = vec![winter];
    input.valid_to = Some(shop.day(40));
    let rule = shop.create(&input).await.id;
    shop.project().await;

    let source = shop
        .owner
        .connect_options()
        .get_database()
        .expect("a database")
        .to_owned();
    let file = std::env::temp_dir().join(format!("{source}.dump"));
    let path = file.to_str().expect("path").to_owned();
    run_on(&source, "pg_dump", &["-Fc", &format!("--file={path}")]);
    let copies = [(); 2].map(|()| format!("gelyan_restore_{}", Uuid::now_v7().simple()));
    let mut trails = Vec::new();
    for copy in &copies {
        shop.sql(&format!("CREATE DATABASE \"{copy}\"")).await;
        run_on(copy, "pg_restore", &["-e", &path]);
        let options = (*shop.owner.connect_options()).clone().database(copy);
        let restored = shop
            .on_copy(PgPool::connect_with(options).await.expect("restored copy"))
            .await;
        let pending: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM cart_offer_progress
             WHERE next_boundary = (SELECT upper(valid_period) FROM sales_rules WHERE id = $1)",
        )
        .bind(rule)
        .fetch_one(&restored.owner)
        .await
        .expect("deadline");
        assert!(pending > 0, "the end of the campaign is still awaited");
        trails.push(move_and_pass_the_deadline(&restored, rule, [winter, knits]).await);
        restored.app.close().await;
        restored.owner.close().await;
    }
    std::fs::remove_file(&file).expect("dump removed");
    trails.push(move_and_pass_the_deadline(&shop, rule, [winter, knits]).await);
    for copy in &copies {
        shop.sql(&format!("DROP DATABASE \"{copy}\"")).await;
    }
    assert_eq!(
        trails[2].0,
        [
            ("GANTS".to_owned(), dec("41.67")),
            ("GANTS".to_owned(), dec("50")),
            ("PULL".to_owned(), dec("83.33")),
            ("PULL".to_owned(), dec("100"))
        ],
        "in France and, without tax, outside the EU"
    );
    for (sku, reduced) in [("GANTS", "40"), ("PULL", "80")] {
        assert!(
            trails[2].1.contains(&(sku.to_owned(), dec(reduced), true)),
            "{sku} ends with the campaign: {:?}",
            trails[2].1
        );
    }
    assert_eq!(trails[0], trails[2], "first copy");
    assert_eq!(trails[1], trails[2], "second copy");
}
