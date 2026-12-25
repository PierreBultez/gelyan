use gelyan_core::{install_test_catalog, seed_baseline};
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use time::macros::datetime;
use uuid::Uuid;

/// Build a pool where EVERY connection runs `SET ROLE gelyan_app`, so the catalog services and
/// routers under test run with the real least-privilege production grants (`docs/04-data-model.md`).
/// The migrator pool handed to `#[sqlx::test]` is kept only for explicitly privileged fixtures.
async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    let pool = PgPoolOptions::new()
        .max_connections(16)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(connect_options)
        .await
        .expect("failed to build gelyan_app pool");
    let role: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&pool)
        .await
        .expect("current_user");
    assert_eq!(role, "gelyan_app", "runtime pool must run as gelyan_app");
    pool
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn migrations_create_dedicated_core_table_and_exclude_future_sprint_tables(pool: PgPool) {
    let applied: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations_core WHERE success = TRUE")
            .fetch_one(&pool)
            .await
            .expect("should query _sqlx_migrations_core");
    // Sprint 0/1, Sprint 2, Sprint 3, Sprint 4 + P0 review Lot A (worker lease index) & Lot B (security hardening).
    assert_eq!(applied, gelyan_core::MIGRATOR.iter().count() as i64);
    let lease_index: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.idx_async_jobs_processing_lease') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .expect("to_regclass query failed");
    assert!(lease_index, "worker reclaim index must exist");
    let lockouts_table: bool =
        sqlx::query_scalar("SELECT to_regclass('public.admin_login_lockouts') IS NOT NULL")
            .fetch_one(&pool)
            .await
            .expect("to_regclass query failed");
    assert!(lockouts_table, "admin_login_lockouts table must exist");

    let sprint2_to_4_tables = [
        "admin_users",
        "sessions",
        "config_values",
        "product_categories",
        "product_media",
        "webhook_events",
        "payment_refunds",
    ];
    for table in sprint2_to_4_tables {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("public.{table}"))
            .fetch_one(&pool)
            .await
            .expect("to_regclass query failed");
        assert!(exists, "Sprint 2-4 table `{table}` must exist");
    }

    let p1_2_tables = [
        "shipments",
        "shipment_items",
        "shipment_tracks",
        "invoices",
        "invoice_items",
        "credit_memos",
        "credit_memo_items",
    ];
    for table in p1_2_tables {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("public.{table}"))
            .fetch_one(&pool)
            .await
            .expect("to_regclass query failed");
        assert!(exists, "P1.2 table `{table}` must exist");
    }

    let phase: i64 = sqlx::query_scalar(
        "SELECT min(version) FROM _sqlx_migrations_core WHERE description = 'p1 3b online withdrawal'",
    ).fetch_one(&pool).await.expect("withdrawal migration recorded");
    assert_eq!(phase, 20260101000017);
    let withdrawal_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.withdrawal_requests') IS NOT NULL")
            .fetch_one(&pool)
            .await
            .expect("withdrawal table lookup");
    assert!(withdrawal_exists);

    let p1_4e_phase: i64 = sqlx::query_scalar(
        "SELECT min(version) FROM _sqlx_migrations_core WHERE description = 'p1 4e coupons'",
    )
    .fetch_one(&pool)
    .await
    .expect("p1.4e migration recorded");
    assert_eq!(p1_4e_phase, 20260101000033);
    for table in [
        "sales_rules",
        "sales_rule_customer_groups",
        "sales_rule_coupon_batches",
        "sales_rule_coupons",
        "sales_rule_usage_counters",
        "sales_rule_usages",
    ] {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("public.{table}"))
            .fetch_one(&pool)
            .await
            .expect("to_regclass query failed");
        assert!(exists, "P1.4e table `{table}` must exist");
    }

    let p1_4g_phase: i64 = sqlx::query_scalar(
        "SELECT min(version) FROM _sqlx_migrations_core WHERE description = 'p1 4g legal cms'",
    )
    .fetch_one(&pool)
    .await
    .expect("p1.4g migration recorded");
    assert_eq!(p1_4g_phase, 20260101000036);
    for table in [
        "cms_pages",
        "cms_page_versions",
        "contact_messages",
        "sitemap_runs",
    ] {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("public.{table}"))
            .fetch_one(&pool)
            .await
            .expect("to_regclass query failed");
        assert!(exists, "P1.4g table `{table}` must exist");
    }

    let p1_4h_phase: i64 = sqlx::query_scalar(
        "SELECT min(version) FROM _sqlx_migrations_core WHERE description = 'p1 4h carrier labels'",
    )
    .fetch_one(&pool)
    .await
    .expect("p1.4h migration recorded");
    assert_eq!(p1_4h_phase, 20260101000037);
    let shipment_labels_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.shipment_labels') IS NOT NULL")
            .fetch_one(&pool)
            .await
            .expect("to_regclass query failed");
    assert!(
        shipment_labels_exists,
        "P1.4h table `shipment_labels` must exist"
    );

    // P1.6 tables stay forbidden until their own approved migration: the first sprint of P1
    // must never create them ahead of time.
    let forbidden_tables = ["admin_audit_logs"];

    for table in forbidden_tables {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("public.{table}"))
            .fetch_one(&pool)
            .await
            .expect("to_regclass query failed");
        assert!(
            !exists,
            "Future P1.6+ table `{table}` must NOT exist before its sprint"
        );
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn seed_baseline_is_idempotent_and_covers_b2b_and_vat_territories(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let first = seed_baseline(&pool).await.expect("first seed must succeed");
    let second = seed_baseline(&pool)
        .await
        .expect("second seed must be idempotent");

    assert_eq!(first.legal_entity_id, second.legal_entity_id);
    assert_eq!(first.channel_id, second.channel_id);
    assert_eq!(first.store_id, second.store_id);
    assert_eq!(first.root_category_id, second.root_category_id);
    assert_eq!(
        first.default_attribute_set_id,
        second.default_attribute_set_id
    );

    // Verify EU VAT territory flags across FR, Monaco (MC), Northern Ireland (XI), DOM (RE), COM (MF, BL), Åland (AX).
    let expected_territories = [
        ("FR", true, true),
        ("MC", false, true),
        ("XI", false, true),
        ("RE", true, false),
        ("MF", true, false),
        ("BL", false, false),
        ("AX", true, false),
    ];
    for (code, expected_eu, expected_vat) in expected_territories {
        let (eu_member, is_eu_vat_territory): (bool, bool) =
            sqlx::query_as("SELECT eu_member, is_eu_vat_territory FROM countries WHERE code = $1")
                .bind(code)
                .fetch_one(&pool)
                .await
                .unwrap_or_else(|e| panic!("country {code} must exist: {e}"));
        assert_eq!(eu_member, expected_eu, "eu_member mismatch for {code}");
        assert_eq!(
            is_eu_vat_territory, expected_vat,
            "is_eu_vat_territory mismatch for {code}"
        );
    }

    // Verify FR VAT rules exist for BOTH customer_retail (5) AND customer_b2b (5) = 10 total.
    let tax_rule_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tax_rules")
        .fetch_one(&pool)
        .await
        .expect("tax_rules count");
    assert_eq!(tax_rule_count, 10);

    let b2b_rule_count: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM tax_rules tr
        JOIN tax_classes tc ON tc.id = tr.customer_tax_class_id
        WHERE tc.code = 'customer_b2b' AND tr.country_code = 'FR'
        "#,
    )
    .fetch_one(&pool)
    .await
    .expect("b2b tax_rules count");
    assert_eq!(b2b_rule_count, 5);

    let group_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM customer_groups")
        .fetch_one(&pool)
        .await
        .expect("customer_groups count");
    assert_eq!(group_count, 4);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn gelyan_app_role_has_least_privilege_and_can_read_migrations_table(pool: PgPool) {
    let seeded = seed_baseline(&pool).await.expect("seed must succeed");

    let product_tax_class_id: Uuid =
        sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(&pool)
            .await
            .expect("tax class");

    let product_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO products (sku, attribute_set_id, tax_class_id, status)
        VALUES ('TEST-PRIV-001', $1, $2, 'active')
        RETURNING id
        "#,
    )
    .bind(seeded.default_attribute_set_id)
    .bind(product_tax_class_id)
    .fetch_one(&pool)
    .await
    .expect("insert product");

    let mut tx = pool.begin().await.expect("begin tx");
    sqlx::query("SET LOCAL ROLE gelyan_app")
        .execute(&mut *tx)
        .await
        .expect("SET LOCAL ROLE gelyan_app must succeed in dev/CI");

    // 1. gelyan_app MUST be able to read `_sqlx_migrations_core`.
    let migration_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations_core")
        .fetch_one(&mut *tx)
        .await
        .expect("gelyan_app must be allowed to SELECT from _sqlx_migrations_core");
    assert_eq!(migration_count, gelyan_core::MIGRATOR.iter().count() as i64);

    // 2. gelyan_app CAN insert into append-only price_history...
    let history_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO price_history (product_id, channel_id, currency_code, tax_included, effective_price)
        VALUES ($1, $2, 'EUR', TRUE, 49.90)
        RETURNING id
        "#,
    )
    .bind(product_id)
    .bind(seeded.channel_id)
    .fetch_one(&mut *tx)
    .await
    .expect("gelyan_app can INSERT into price_history");

    // 3. ...but MUST NOT be able to UPDATE or DELETE from append-only price_history.
    sqlx::query("SAVEPOINT sp_update_price_history")
        .execute(&mut *tx)
        .await
        .expect("savepoint");
    let update_res = sqlx::query("UPDATE price_history SET effective_price = 10.00 WHERE id = $1")
        .bind(history_id)
        .execute(&mut *tx)
        .await;
    assert!(
        update_res.is_err(),
        "gelyan_app must NOT be able to UPDATE price_history"
    );
    sqlx::query("ROLLBACK TO SAVEPOINT sp_update_price_history")
        .execute(&mut *tx)
        .await
        .expect("rollback savepoint");

    sqlx::query("SAVEPOINT sp_delete_price_history")
        .execute(&mut *tx)
        .await
        .expect("savepoint");
    let delete_res = sqlx::query("DELETE FROM price_history WHERE id = $1")
        .bind(history_id)
        .execute(&mut *tx)
        .await;
    assert!(
        delete_res.is_err(),
        "gelyan_app must NOT be able to DELETE from price_history"
    );
    sqlx::query("ROLLBACK TO SAVEPOINT sp_delete_price_history")
        .execute(&mut *tx)
        .await
        .expect("rollback savepoint");

    // 4. gelyan_app MUST NOT be able to TRUNCATE tables.
    sqlx::query("SAVEPOINT sp_truncate_carts")
        .execute(&mut *tx)
        .await
        .expect("savepoint");
    let truncate_res = sqlx::query("TRUNCATE TABLE carts").execute(&mut *tx).await;
    assert!(
        truncate_res.is_err(),
        "gelyan_app must NOT be able to TRUNCATE carts"
    );
    sqlx::query("ROLLBACK TO SAVEPOINT sp_truncate_carts")
        .execute(&mut *tx)
        .await
        .expect("rollback savepoint");

    tx.commit().await.expect("commit");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn cart_items_sha256_hash_handles_options_larger_than_4kb_and_deduplicates(pool: PgPool) {
    let seeded = seed_baseline(&pool).await.expect("seed");
    let product_tax_class_id: Uuid =
        sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(&pool)
            .await
            .expect("tax class");

    let product_id: Uuid = sqlx::query_scalar(
        "INSERT INTO products (sku, attribute_set_id, tax_class_id, status) VALUES ('LARGE-OPT-1', $1, $2, 'active') RETURNING id",
    )
    .bind(seeded.default_attribute_set_id)
    .bind(product_tax_class_id)
    .fetch_one(&pool)
    .await
    .expect("product");

    let cart_id: Uuid = sqlx::query_scalar(
        "INSERT INTO carts (channel_id, store_id, currency_code, expires_at) VALUES ($1, $2, 'EUR', now() + interval '1 day') RETURNING id",
    )
    .bind(seeded.channel_id)
    .bind(seeded.store_id)
    .fetch_one(&pool)
    .await
    .expect("cart");

    let long_engraving = "A".repeat(4_500);
    let large_options = json!({
        "engraving_text": long_engraving,
        "gift_wrap": true,
    });

    let hash_bytes: Vec<u8> = sqlx::query_scalar(
        r#"
        INSERT INTO cart_items (cart_id, product_id, qty, custom_options, custom_options_hash)
        VALUES ($1, $2, 1, $3, ''::bytea)
        RETURNING custom_options_hash
        "#,
    )
    .bind(cart_id)
    .bind(product_id)
    .bind(&large_options)
    .fetch_one(&pool)
    .await
    .expect("inserting >4KB custom_options must succeed via SHA-256 trigger");
    assert_eq!(hash_bytes.len(), 32, "SHA-256 hash must be 32 bytes");

    let dup = sqlx::query(
        r#"
        INSERT INTO cart_items (cart_id, product_id, qty, custom_options, custom_options_hash)
        VALUES ($1, $2, 1, $3, ''::bytea)
        "#,
    )
    .bind(cart_id)
    .bind(product_id)
    .bind(&large_options)
    .execute(&pool)
    .await;
    assert!(
        dup.is_err(),
        "duplicate (cart_id, product_id, custom_options_hash) must be rejected"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn compute_statutory_retention_until_matches_exact_boundaries_and_leap_years(pool: PgPool) {
    let seeded = seed_baseline(&pool).await.expect("seed");

    // 1. Default entity (Europe/Paris, FY end 31/12) — T5 Jan 1 rollover boundary:
    // 2026-12-31 22:59:59 UTC = 2026-12-31 23:59:59+01:00 (FY 2026) -> 2037-01-01 00:00:00+01:00 = 2036-12-31 23:00:00 UTC
    let r_fy2026: time::OffsetDateTime =
        sqlx::query_scalar("SELECT compute_statutory_retention_until($1, $2)")
            .bind(seeded.legal_entity_id)
            .bind(datetime!(2026-12-31 22:59:59 UTC))
            .fetch_one(&pool)
            .await
            .expect("compute retention FY 2026");
    assert_eq!(r_fy2026, datetime!(2036-12-31 23:00:00 UTC));

    // 2026-12-31 23:00:01 UTC = 2027-01-01 00:00:01+01:00 (FY 2027) -> 2038-01-01 00:00:00+01:00 = 2037-12-31 23:00:00 UTC
    let r_fy2027: time::OffsetDateTime =
        sqlx::query_scalar("SELECT compute_statutory_retention_until($1, $2)")
            .bind(seeded.legal_entity_id)
            .bind(datetime!(2026-12-31 23:00:01 UTC))
            .fetch_one(&pool)
            .await
            .expect("compute retention FY 2027");
    assert_eq!(r_fy2027, datetime!(2037-12-31 23:00:00 UTC));

    // 2. Non-Dec-31 fiscal year-end (Europe/Paris, FY end March 31 — CEST +02:00 on March 31):
    let march_entity_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO legal_entities (
            code, legal_name, timezone, fiscal_year_end_month, fiscal_year_end_day, contact_email
        )
        VALUES ('fy_march', 'March FY SAS', 'Europe/Paris', 3, 31, 'march@example.invalid')
        RETURNING id
        "#,
    )
    .fetch_one(&pool)
    .await
    .expect("insert march FY entity");

    // 2026-03-31 21:59:59 UTC = 2026-03-31 23:59:59+02:00 -> FY ends 2026-03-31 -> +10y = 2036-04-01 00:00:00+02:00 = 2036-03-31 22:00:00 UTC
    let r_march_before: time::OffsetDateTime =
        sqlx::query_scalar("SELECT compute_statutory_retention_until($1, $2)")
            .bind(march_entity_id)
            .bind(datetime!(2026-03-31 21:59:59 UTC))
            .fetch_one(&pool)
            .await
            .expect("march before boundary");
    assert_eq!(r_march_before, datetime!(2036-03-31 22:00:00 UTC));

    // 2026-03-31 22:00:01 UTC = 2026-04-01 00:00:01+02:00 -> FY ends 2027-03-31 -> +10y = 2037-04-01 00:00:00+02:00 = 2037-03-31 22:00:00 UTC
    let r_march_after: time::OffsetDateTime =
        sqlx::query_scalar("SELECT compute_statutory_retention_until($1, $2)")
            .bind(march_entity_id)
            .bind(datetime!(2026-03-31 22:00:01 UTC))
            .fetch_one(&pool)
            .await
            .expect("march after boundary");
    assert_eq!(r_march_after, datetime!(2037-03-31 22:00:00 UTC));

    // 3. Leap-year Feb 29 fiscal year-end (Europe/Paris, FY end 02/29):
    let leap_entity_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO legal_entities (
            code, legal_name, timezone, fiscal_year_end_month, fiscal_year_end_day, contact_email
        )
        VALUES ('fy_leap', 'Leap FY SAS', 'Europe/Paris', 2, 29, 'leap@example.invalid')
        RETURNING id
        "#,
    )
    .fetch_one(&pool)
    .await
    .expect("insert leap FY entity");

    // 2024-02-29 12:00:00 UTC -> FY ends 2024-02-29 -> +10y clamps 2034-02-28 -> +1 day = 2034-03-01 00:00:00+01:00 = 2034-02-28 23:00:00 UTC
    let r_leap: time::OffsetDateTime =
        sqlx::query_scalar("SELECT compute_statutory_retention_until($1, $2)")
            .bind(leap_entity_id)
            .bind(datetime!(2024-02-29 12:00:00 UTC))
            .fetch_one(&pool)
            .await
            .expect("leap year retention");
    assert_eq!(r_leap, datetime!(2034-02-28 23:00:00 UTC));
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn orders_triggers_block_premature_mutation_and_anonymize_atomically_after_retention(
    pool: PgPool,
) {
    let seeded = seed_baseline(&pool).await.expect("seed");

    // --- Part A: Live order guards (deletion, shortening, premature anonymization, early comment redaction) ---
    let (order_id, created_at, retention_until): (
        Uuid,
        time::OffsetDateTime,
        time::OffsetDateTime,
    ) = sqlx::query_as(
        r#"
            INSERT INTO orders (
                order_number, legal_entity_id, channel_id, store_id,
                customer_email, customer_first_name, customer_last_name,
                terms_accepted_at, terms_version, retention_until, contract_snapshot,
                currency_code, base_currency_code, billing_address_snapshot,
                subtotal_excl_tax, subtotal_incl_tax, tax_amount, grand_total
            )
            VALUES (
                'ORD-2026-000001', $1, $2, $3,
                'alice@example.invalid', 'Alice', 'Martin',
                now(), 'v1.0', now(), '{"cgv": "v1.0"}'::jsonb,
                'EUR', 'EUR', '{"city": "Paris"}'::jsonb,
                100.00, 120.00, 20.00, 120.00
            )
            RETURNING id, created_at, retention_until
            "#,
    )
    .bind(seeded.legal_entity_id)
    .bind(seeded.channel_id)
    .bind(seeded.store_id)
    .fetch_one(&pool)
    .await
    .expect("insert live order");

    let expected_live_retention: time::OffsetDateTime =
        sqlx::query_scalar("SELECT compute_statutory_retention_until($1, $2)")
            .bind(seeded.legal_entity_id)
            .bind(created_at)
            .fetch_one(&pool)
            .await
            .expect("compute expected retention");
    assert_eq!(retention_until, expected_live_retention);

    assert!(
        sqlx::query("DELETE FROM orders WHERE id = $1")
            .bind(order_id)
            .execute(&pool)
            .await
            .is_err(),
        "physical DELETE on orders must be blocked"
    );

    assert!(
        sqlx::query(
            "UPDATE orders SET retention_until = retention_until - interval '1 day' WHERE id = $1"
        )
        .bind(order_id)
        .execute(&pool)
        .await
        .is_err(),
        "shortening orders.retention_until must be blocked"
    );

    assert!(
        sqlx::query(
            r#"
            UPDATE orders
            SET anonymized_at = now(),
                contract_snapshot = '{"anonymized": true}'::jsonb,
                customer_email = 'anonymized@invalid',
                customer_first_name = 'ANONYMIZED',
                customer_last_name = 'ANONYMIZED',
                billing_address_snapshot = '{"anonymized": true}'::jsonb,
                pickup_point_snapshot = NULL,
                extension_data = '{}'::jsonb
            WHERE id = $1
            "#,
        )
        .bind(order_id)
        .execute(&pool)
        .await
        .is_err(),
        "anonymizing an order before retention_until must be blocked"
    );

    sqlx::query(
        r#"
        INSERT INTO order_status_history (order_id, order_status, payment_status, fulfillment_status, comment)
        VALUES ($1, 'pending', 'pending', 'unfulfilled', 'Customer phone: 0600000000')
        "#,
    )
    .bind(order_id)
    .execute(&pool)
    .await
    .expect("insert history row");

    assert!(
        sqlx::query("SELECT redact_order_history_comments($1)")
            .bind(order_id)
            .execute(&pool)
            .await
            .is_err(),
        "redact_order_history_comments must fail before parent order is anonymized"
    );

    // --- Part B: Successful GDPR anonymization after retention_until as `gelyan_app` ---
    // Temporarily disable `trg_orders_stamp_retention` (migrator owns table) to seed an already-expired order.
    let mut setup_tx = pool.begin().await.expect("begin setup tx");
    sqlx::query("ALTER TABLE orders DISABLE TRIGGER trg_orders_stamp_retention")
        .execute(&mut *setup_tx)
        .await
        .expect("disable stamp trigger");

    let expired_order_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO orders (
            order_number, legal_entity_id, channel_id, store_id,
            tracking_token_hash, customer_email, customer_first_name, customer_last_name,
            buyer_company_name, buyer_siren, buyer_vat_number,
            terms_accepted_at, terms_version, retention_until, contract_snapshot,
            currency_code, base_currency_code,
            billing_address_snapshot, shipping_address_snapshot, pickup_point_snapshot,
            shipping_carrier_code, shipping_method_code,
            subtotal_excl_tax, subtotal_incl_tax, tax_amount, grand_total,
            extension_data, created_at
        )
        VALUES (
            'ORD-2014-000001', $1, $2, $3,
            decode('0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef', 'hex'),
            'marie@example.invalid', 'Marie', 'Curie',
            'Radium SAS', '123456789', 'FR12123456789',
            '2014-06-01T10:00:00Z'::timestamptz, 'v1.0',
            '2025-01-01T00:00:00Z'::timestamptz,
            '{"buyer": "Marie Curie"}'::jsonb,
            'EUR', 'EUR',
            '{"street": "11 rue Pierre-et-Marie-Curie"}'::jsonb,
            '{"street": "11 rue Pierre-et-Marie-Curie"}'::jsonb,
            -- Valid `schema: 1` snapshot (migration 31 rejects any other shape, P14B-006/007).
            '{"schema": 1, "carrier_code": "mondial_relay", "method_code": "relay", "point_id": "000101",
              "name": "Relais Panthéon", "street_lines": ["1 place du Panthéon"], "postcode": "75005",
              "city": "PARIS", "country_code": "FR", "opening_hours": [],
              "selected_at": "2014-06-01T09:00:00Z", "checked_at": "2014-06-01T09:05:00Z"}'::jsonb,
            'mondial_relay', 'relay',
            100.00, 120.00, 20.00, 120.00,
            '{"custom_delivery_note": "Appeler Marie au 0611223344"}'::jsonb,
            '2014-06-01T10:00:00Z'::timestamptz
        )
        RETURNING id
        "#,
    )
    .bind(seeded.legal_entity_id)
    .bind(seeded.channel_id)
    .bind(seeded.store_id)
    .fetch_one(&mut *setup_tx)
    .await
    .expect("insert expired order");

    sqlx::query("ALTER TABLE orders ENABLE TRIGGER trg_orders_stamp_retention")
        .execute(&mut *setup_tx)
        .await
        .expect("re-enable stamp trigger");

    let item_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO order_items (
            order_id, product_type, sku, product_name,
            attributes_snapshot, qty_ordered,
            unit_price_excl_tax, unit_price_incl_tax, tax_rate,
            row_tax_amount, row_total_excl_tax, row_total_incl_tax,
            extension_data
        )
        VALUES (
            $1, 'simple', 'SKU-ENGRAVED-1', 'T-shirt gravé',
            '{"engraving": "Pour Marie Curie"}'::jsonb, 1,
            100.00, 120.00, 20.00,
            20.00, 100.00, 120.00,
            '{"gift_from": "Pierre"}'::jsonb
        )
        RETURNING id
        "#,
    )
    .bind(expired_order_id)
    .fetch_one(&mut *setup_tx)
    .await
    .expect("insert order_item with PII");

    let payment_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO order_payments (
            order_id, attempt_number, provider_code, method_title,
            currency_code, amount_captured, status, metadata
        )
        VALUES (
            $1, 1, 'bank_transfer', 'Virement bancaire',
            'EUR', 120.00, 'captured',
            '{"sender_iban": "FR7630001007941234567890185", "sender_name": "Marie Curie"}'::jsonb
        )
        RETURNING id
        "#,
    )
    .bind(expired_order_id)
    .fetch_one(&mut *setup_tx)
    .await
    .expect("insert order_payment with PII");

    sqlx::query(
        r#"
        INSERT INTO order_status_history (order_id, order_status, payment_status, fulfillment_status, comment)
        VALUES ($1, 'completed', 'paid', 'delivered', 'Livré en main propre à Marie Curie')
        "#,
    )
    .bind(expired_order_id)
    .execute(&mut *setup_tx)
    .await
    .expect("insert expired order history");

    setup_tx.commit().await.expect("commit setup");

    // Exercise the underlying snapshot constraint as the owner.
    let mut app_tx = pool.begin().await.expect("begin fixture transaction");

    // Partial anonymization forgetting `pickup_point_snapshot` / `extension_data` MUST fail.
    sqlx::query("SAVEPOINT sp_partial_anon")
        .execute(&mut *app_tx)
        .await
        .expect("savepoint");
    let partial_res = sqlx::query(
        r#"
        UPDATE orders
        SET anonymized_at = now(),
            contract_snapshot = '{"anonymized": true}'::jsonb,
            customer_email = 'anonymized@invalid',
            customer_first_name = 'ANONYMIZED',
            customer_last_name = 'ANONYMIZED',
            billing_address_snapshot = '{"anonymized": true}'::jsonb,
            shipping_address_snapshot = '{"anonymized": true}'::jsonb,
            buyer_company_name = NULL,
            buyer_siren = NULL,
            buyer_vat_number = NULL,
            tracking_token_hash = NULL
        WHERE id = $1
        "#,
    )
    .bind(expired_order_id)
    .execute(&mut *app_tx)
    .await;
    assert!(
        partial_res.is_err(),
        "anonymization omitting pickup_point_snapshot or extension_data must fail"
    );
    sqlx::query("ROLLBACK TO SAVEPOINT sp_partial_anon")
        .execute(&mut *app_tx)
        .await
        .expect("rollback savepoint");

    sqlx::query("SET LOCAL ROLE gelyan_privacy")
        .execute(&mut *app_tx)
        .await
        .expect("switch to gelyan_privacy");
    let anonymized: bool = sqlx::query_scalar("SELECT privacy_anonymize_order($1)")
        .bind(expired_order_id)
        .fetch_one(&mut *app_tx)
        .await
        .expect("complete GDPR anonymization after retention_until");
    assert!(anonymized);

    // Verify child tables (`order_items`, `order_payments`) were scrubbed atomically by the trigger.
    let (item_attrs, item_ext): (serde_json::Value, serde_json::Value) =
        sqlx::query_as("SELECT attributes_snapshot, extension_data FROM order_items WHERE id = $1")
            .bind(item_id)
            .fetch_one(&mut *app_tx)
            .await
            .expect("fetch order_item");
    assert_eq!(item_attrs, json!({}));
    assert_eq!(item_ext, json!({}));

    let payment_meta: serde_json::Value =
        sqlx::query_scalar("SELECT metadata FROM order_payments WHERE id = $1")
            .bind(payment_id)
            .fetch_one(&mut *app_tx)
            .await
            .expect("fetch order_payment");
    assert_eq!(payment_meta, json!({}));

    // Disposal already redacted the append-only history in the same transaction.
    let redacted_count: i32 = sqlx::query_scalar("SELECT redact_order_history_comments($1)")
        .bind(expired_order_id)
        .fetch_one(&mut *app_tx)
        .await
        .expect("redact_order_history_comments must succeed after anonymization");
    assert_eq!(redacted_count, 0);

    let (comment, redacted_at): (Option<String>, Option<time::OffsetDateTime>) = sqlx::query_as(
        "SELECT comment, comment_redacted_at FROM order_status_history WHERE order_id = $1",
    )
    .bind(expired_order_id)
    .fetch_one(&mut *app_tx)
    .await
    .expect("fetch redacted history");
    assert_eq!(comment.as_deref(), Some("[REDACTED - GDPR]"));
    assert!(redacted_at.is_some());

    // The runtime cannot reach an anonymized order for writes.
    let updated = sqlx::query(
        "UPDATE orders SET extension_data = '{\"readded\": true}'::jsonb WHERE id = $1",
    )
    .bind(expired_order_id)
    .execute(&mut *app_tx)
    .await
    .expect("attempt update under row-level security");
    assert_eq!(updated.rows_affected(), 0);

    app_tx.commit().await.expect("commit app tx");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn sql_hardening_constraints_and_function_acl_are_enforced(pool: PgPool) {
    let seeded = seed_baseline(&pool).await.expect("seed");

    // 1. PUBLIC must NOT have EXECUTE privilege on SECURITY DEFINER `redact_order_history_comments`,
    //    while `gelyan_app` MUST have it.
    let public_can_exec: bool = sqlx::query_scalar(
        "SELECT has_function_privilege('public', 'redact_order_history_comments(uuid)', 'EXECUTE')",
    )
    .fetch_one(&pool)
    .await
    .expect("check PUBLIC privilege");
    assert!(
        !public_can_exec,
        "PUBLIC must NOT have EXECUTE on redact_order_history_comments"
    );

    let app_can_exec: bool = sqlx::query_scalar(
        "SELECT has_function_privilege('gelyan_app', 'redact_order_history_comments(uuid)', 'EXECUTE')",
    )
    .fetch_one(&pool)
    .await
    .expect("check gelyan_app privilege");
    assert!(
        app_can_exec,
        "gelyan_app must have EXECUTE on redact_order_history_comments"
    );

    // 2. Invalid IANA timezone on `legal_entities` is rejected immediately on INSERT.
    let bad_tz = sqlx::query(
        "INSERT INTO legal_entities (code, legal_name, timezone, contact_email) VALUES ('bad_tz', 'Bad TZ', 'Mars/Olympus', 'bad@example.invalid')",
    )
    .execute(&pool)
    .await;
    assert!(bad_tz.is_err(), "invalid timezone must be rejected");

    // 3. Only one default store per channel (`idx_stores_default_per_channel`).
    let second_default = sqlx::query(
        "INSERT INTO stores (channel_id, code, name, base_url, is_default) VALUES ($1, 'second_default', 'Second Default', 'http://localhost:4201', TRUE)",
    )
    .bind(seeded.channel_id)
    .execute(&pool)
    .await;
    assert!(
        second_default.is_err(),
        "a second default store in the same channel must be rejected"
    );

    // 4. `inventory_items` anti-overselling CHECK constraint (`reserved_qty <= quantity` when managed & no backorder).
    let product_tax_class_id: Uuid =
        sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(&pool)
            .await
            .expect("tax class");

    let product_id: Uuid = sqlx::query_scalar(
        "INSERT INTO products (sku, attribute_set_id, tax_class_id, status) VALUES ('INV-CHK-1', $1, $2, 'active') RETURNING id",
    )
    .bind(seeded.default_attribute_set_id)
    .bind(product_tax_class_id)
    .fetch_one(&pool)
    .await
    .expect("product");

    let oversell = sqlx::query(
        "INSERT INTO inventory_items (product_id, quantity, reserved_qty, manage_stock, allow_backorder) VALUES ($1, 5, 6, TRUE, FALSE)",
    )
    .bind(product_id)
    .execute(&pool)
    .await;
    assert!(
        oversell.is_err(),
        "inventory_items CHECK must reject reserved_qty > quantity without backorder"
    );

    // 5. `products.product_type` & `route_aliases.target_type` format CHECKs.
    let bad_product_type = sqlx::query(
        "INSERT INTO products (sku, product_type, attribute_set_id, tax_class_id) VALUES ('BAD-TYPE', 'Invalid Type!', $1, $2)",
    )
    .bind(seeded.default_attribute_set_id)
    .bind(product_tax_class_id)
    .execute(&pool)
    .await;
    assert!(bad_product_type.is_err());

    let bad_route_target = sqlx::query(
        "INSERT INTO route_aliases (store_id, path, target_type) VALUES ($1, 'bad-path', 'BAD TARGET')",
    )
    .bind(seeded.store_id)
    .execute(&pool)
    .await;
    assert!(bad_route_target.is_err());

    // 6. Single pending payment attempt per order (`idx_order_payments_single_pending`) & history status CHECKs.
    let order_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO orders (
            order_number, legal_entity_id, channel_id, store_id,
            customer_email, customer_first_name, customer_last_name,
            terms_accepted_at, terms_version, retention_until, contract_snapshot,
            currency_code, base_currency_code, billing_address_snapshot,
            subtotal_excl_tax, subtotal_incl_tax, tax_amount, grand_total
        )
        VALUES (
            'ORD-2026-000099', $1, $2, $3,
            'bob@example.invalid', 'Bob', 'Dupont',
            now(), 'v1.0', now(), '{}'::jsonb,
            'EUR', 'EUR', '{}'::jsonb,
            10.00, 12.00, 2.00, 12.00
        )
        RETURNING id
        "#,
    )
    .bind(seeded.legal_entity_id)
    .bind(seeded.channel_id)
    .bind(seeded.store_id)
    .fetch_one(&pool)
    .await
    .expect("order");

    sqlx::query(
        "INSERT INTO order_payments (order_id, attempt_number, provider_code, method_title, currency_code, status) VALUES ($1, 1, 'stripe', 'Stripe', 'EUR', 'pending')",
    )
    .bind(order_id)
    .execute(&pool)
    .await
    .expect("first pending payment attempt");

    let second_pending = sqlx::query(
        "INSERT INTO order_payments (order_id, attempt_number, provider_code, method_title, currency_code, status) VALUES ($1, 2, 'stripe', 'Stripe', 'EUR', 'pending')",
    )
    .bind(order_id)
    .execute(&pool)
    .await;
    assert!(
        second_pending.is_err(),
        "idx_order_payments_single_pending must prevent two concurrent pending payment attempts"
    );

    let bad_history = sqlx::query(
        "INSERT INTO order_status_history (order_id, order_status, payment_status, fulfillment_status) VALUES ($1, 'bogus_status', 'pending', 'unfulfilled')",
    )
    .bind(order_id)
    .execute(&pool)
    .await;
    assert!(
        bad_history.is_err(),
        "order_status_history must reject invalid status values"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn demo_install_succeeds_on_empty_db_and_refuses_non_empty_db(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let report = install_test_catalog(&pool)
        .await
        .expect("demo install must succeed on an empty database");
    assert_eq!(report.demo_stage, "p1_1_configurables_virtual");
    assert_eq!(report.demo_product_sku, gelyan_core::DEMO_PRODUCT_SKU);
    assert_eq!(report.demo_product_path, gelyan_core::DEMO_PRODUCT_SLUG);

    // Calling demo install a second time MUST fail because the demo product now exists.
    let second = install_test_catalog(&pool).await;
    assert!(
        second.is_err(),
        "demo install MUST refuse a non-empty database"
    );
}
