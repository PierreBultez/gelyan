//! Database invariants of migration 38 (A8, A25): upgrade of a populated shop, roles, guard order,
//! net effect and immutable evidence.

use sqlx::{Connection, PgConnection, PgPool};
use uuid::Uuid;

use crate::support::{Shop, connect_as_app};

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
