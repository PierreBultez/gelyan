//! Sprint 4 SQL migration invariants (`#[sqlx::test]` on native PostgreSQL 18+ under `gelyan_app`).
//!
//! Covers:
//! - `tax_classes` EN 16931 `vat_category_code` / `exemption_mention` / `exemption_reason_code` checks
//! - `webhook_events` unique `(provider_code, external_event_id)` and least-privilege grants
//! - `payment_refunds` positive amount, status check, nullable `credit_memo_id`, partial unique
//!   `(provider_code, provider_refund_id)`, `ON DELETE RESTRICT`, and least-privilege grants

use gelyan_core::seed_baseline;
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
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

#[derive(sqlx::FromRow)]
struct TaxClassRow {
    code: String,
    class_type: String,
    vat_category_code: Option<String>,
    exemption_mention: Option<String>,
    exemption_reason_code: Option<String>,
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn seed_populates_en16931_tax_class_categories_and_exemptions(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    seed_baseline(&pool).await.expect("seed must succeed");

    let rows: Vec<TaxClassRow> = sqlx::query_as(
        r#"
        SELECT code, class_type, vat_category_code, exemption_mention, exemption_reason_code
        FROM tax_classes
        ORDER BY code ASC
        "#,
    )
    .fetch_all(&pool)
    .await
    .expect("query tax_classes");

    for TaxClassRow {
        code,
        class_type,
        vat_category_code: cat,
        exemption_mention: mention,
        exemption_reason_code: reason_code,
    } in rows
    {
        match code.as_str() {
            "product_standard"
            | "product_reduced_10"
            | "product_reduced_5_5"
            | "product_super_reduced_2_1" => {
                assert_eq!(class_type, "product");
                assert_eq!(cat.as_deref(), Some("S"), "expected S for {code}");
                assert!(mention.is_none());
                assert!(reason_code.is_none());
            }
            "product_exempt" => {
                assert_eq!(class_type, "product");
                assert_eq!(cat.as_deref(), Some("E"));
                assert!(mention.as_deref().is_some_and(|m| !m.trim().is_empty()));
                assert_eq!(reason_code.as_deref(), Some("VATEX-EU-132"));
            }
            "customer_retail" | "customer_b2b" => {
                assert_eq!(class_type, "customer");
                assert!(
                    cat.is_none(),
                    "customer class {code} must have NULL category"
                );
                assert!(mention.is_none());
                assert!(reason_code.is_none());
            }
            other => panic!("unexpected seeded tax_class {other}"),
        }
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn tax_classes_check_constraints_enforce_en16931_rules(pool: PgPool) {
    // 1. Valid product zero-rated class ('Z') is allowed.
    sqlx::query(
        r#"
        INSERT INTO tax_classes (code, name, class_type, vat_category_code)
        VALUES ('product_zero_rated', 'Zero-Rated Goods', 'product', 'Z')
        "#,
    )
    .execute(&pool)
    .await
    .expect("valid Z product class must succeed");

    // 2. Categories G and K MUST NOT be stored on tax_classes (territoriality/B2B only).
    for forbidden_cat in ["G", "K", "O", "X"] {
        let res = sqlx::query(
            r#"
            INSERT INTO tax_classes (code, name, class_type, vat_category_code)
            VALUES ($1, 'Invalid Cat', 'product', $2)
            "#,
        )
        .bind(format!("bad_cat_{forbidden_cat}"))
        .bind(forbidden_cat)
        .execute(&pool)
        .await;
        assert!(
            res.is_err(),
            "tax_classes must reject vat_category_code='{forbidden_cat}'"
        );
    }

    // 3. Customer tax classes MUST NOT have vat_category_code set.
    let res = sqlx::query(
        r#"
        INSERT INTO tax_classes (code, name, class_type, vat_category_code)
        VALUES ('customer_bad', 'Customer With Cat', 'customer', 'S')
        "#,
    )
    .execute(&pool)
    .await;
    assert!(
        res.is_err(),
        "customer tax class with non-null vat_category_code must be rejected"
    );

    // 4. Exempt ('E') product class MUST have non-empty exemption_mention (BT-120).
    let res_null = sqlx::query(
        r#"
        INSERT INTO tax_classes (code, name, class_type, vat_category_code, exemption_mention)
        VALUES ('exempt_no_mention', 'Exempt Missing Mention', 'product', 'E', NULL)
        "#,
    )
    .execute(&pool)
    .await;
    assert!(res_null.is_err(), "E without exemption_mention must fail");

    let res_blank = sqlx::query(
        r#"
        INSERT INTO tax_classes (code, name, class_type, vat_category_code, exemption_mention)
        VALUES ('exempt_blank_mention', 'Exempt Blank Mention', 'product', 'E', '   ')
        "#,
    )
    .execute(&pool)
    .await;
    assert!(
        res_blank.is_err(),
        "E with blank exemption_mention must fail"
    );

    // 5. exemption_reason_code MUST match CEF VATEX regex (`^VATEX-[A-Z]{2}-[A-Z0-9-]+$`).
    for bad_code in ["INVALID", "vatex-eu-132", "VATEX-123-ABC", "VATEX-EU-"] {
        let res = sqlx::query(
            r#"
            INSERT INTO tax_classes (
                code, name, class_type, vat_category_code, exemption_mention, exemption_reason_code
            )
            VALUES ($1, 'Bad VATEX', 'product', 'E', 'Mention légale', $2)
            "#,
        )
        .bind(format!("bad_vatex_{bad_code}"))
        .bind(bad_code)
        .execute(&pool)
        .await;
        assert!(
            res.is_err(),
            "invalid exemption_reason_code '{bad_code}' must be rejected"
        );
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn webhook_events_enforces_uniqueness_and_gelyan_app_least_privilege(pool: PgPool) {
    let mut tx = pool.begin().await.expect("begin tx");
    sqlx::query("SET LOCAL ROLE gelyan_app")
        .execute(&mut *tx)
        .await
        .expect("switch to gelyan_app");

    // 1. Insert first event.
    let event_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO webhook_events (provider_code, external_event_id, event_type, payload)
        VALUES ('stripe', 'evt_12345', 'checkout.session.completed', $1)
        RETURNING id
        "#,
    )
    .bind(json!({"id": "evt_12345"}))
    .fetch_one(&mut *tx)
    .await
    .expect("gelyan_app must be able to insert webhook_events");

    // 2. Duplicate (provider_code, external_event_id) is rejected via ON CONFLICT / unique index.
    let dup: Option<Uuid> = sqlx::query_scalar(
        r#"
        INSERT INTO webhook_events (provider_code, external_event_id, event_type, payload)
        VALUES ('stripe', 'evt_12345', 'checkout.session.completed', $1)
        ON CONFLICT (provider_code, external_event_id) DO NOTHING
        RETURNING id
        "#,
    )
    .bind(json!({"id": "evt_12345"}))
    .fetch_optional(&mut *tx)
    .await
    .expect("ON CONFLICT query should succeed");
    assert!(dup.is_none(), "duplicate webhook event must return 0 rows");

    // 3. Same external_event_id for a different provider is permitted.
    let other_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO webhook_events (provider_code, external_event_id, event_type, payload)
        VALUES ('other_psp', 'evt_12345', 'payment.captured', $1)
        RETURNING id
        "#,
    )
    .bind(json!({"id": "evt_12345"}))
    .fetch_one(&mut *tx)
    .await
    .expect("distinct provider with same external_event_id must succeed");
    assert_ne!(event_id, other_id);

    // 4. gelyan_app can stamp processed_at.
    sqlx::query("UPDATE webhook_events SET processed_at = now() WHERE id = $1")
        .bind(event_id)
        .execute(&mut *tx)
        .await
        .expect("gelyan_app must be allowed to update processed_at");

    // 5. gelyan_app MUST NOT DELETE or TRUNCATE webhook_events.
    sqlx::query("SAVEPOINT sp_del")
        .execute(&mut *tx)
        .await
        .expect("savepoint");
    let del_res = sqlx::query("DELETE FROM webhook_events WHERE id = $1")
        .bind(event_id)
        .execute(&mut *tx)
        .await;
    assert!(
        del_res.is_err(),
        "gelyan_app must not DELETE webhook_events"
    );
    sqlx::query("ROLLBACK TO SAVEPOINT sp_del")
        .execute(&mut *tx)
        .await
        .expect("rollback savepoint");

    sqlx::query("SAVEPOINT sp_trunc")
        .execute(&mut *tx)
        .await
        .expect("savepoint");
    let trunc_res = sqlx::query("TRUNCATE webhook_events")
        .execute(&mut *tx)
        .await;
    assert!(
        trunc_res.is_err(),
        "gelyan_app must not TRUNCATE webhook_events"
    );
    sqlx::query("ROLLBACK TO SAVEPOINT sp_trunc")
        .execute(&mut *tx)
        .await
        .expect("rollback savepoint");

    tx.commit().await.expect("commit");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn payment_refunds_enforces_constraints_partial_unique_and_least_privilege(pool: PgPool) {
    let seeded = seed_baseline(&pool).await.expect("seed must succeed");

    // Create a minimal order + order_payment to attach refunds to.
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
            'ORD-2026-900001', $1, $2, $3,
            'buyer@example.invalid', 'Alice', 'Nord',
            now(), 'cgv-2026', now() + interval '11 years', '{}'::jsonb,
            'EUR', 'EUR', '{}'::jsonb,
            83.33, 100.00, 16.67, 100.00
        )
        RETURNING id
        "#,
    )
    .bind(seeded.legal_entity_id)
    .bind(seeded.channel_id)
    .bind(seeded.store_id)
    .fetch_one(&pool)
    .await
    .expect("insert order");

    let order_payment_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO order_payments (
            order_id, attempt_number, provider_code, method_title,
            provider_transaction_id, currency_code, amount_captured, status
        )
        VALUES ($1, 1, 'stripe', 'Carte bancaire (Stripe)', 'cs_test_001', 'EUR', 100.00, 'captured')
        RETURNING id
        "#,
    )
    .bind(order_id)
    .fetch_one(&pool)
    .await
    .expect("insert order_payment");

    let mut tx = pool.begin().await.expect("begin tx");
    sqlx::query("SET LOCAL ROLE gelyan_app")
        .execute(&mut *tx)
        .await
        .expect("switch to gelyan_app");

    // 1. Multiple pending refunds with NULL provider_refund_id & NULL credit_memo_id are allowed.
    let r1: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO payment_refunds (
            order_payment_id, credit_memo_id, provider_code, provider_refund_id,
            currency_code, amount, status, metadata
        )
        VALUES ($1, NULL, 'stripe', NULL, 'EUR', $2, 'pending', '{"reason":"late_webhook_after_expiry"}'::jsonb)
        RETURNING id
        "#,
    )
    .bind(order_payment_id)
    .bind(Decimal::new(5000, 2))
    .fetch_one(&mut *tx)
    .await
    .expect("first pending refund with NULL provider_refund_id must succeed");

    let r2: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO payment_refunds (
            order_payment_id, credit_memo_id, provider_code, provider_refund_id,
            currency_code, amount, status
        )
        VALUES ($1, NULL, 'stripe', NULL, 'EUR', $2, 'pending')
        RETURNING id
        "#,
    )
    .bind(order_payment_id)
    .bind(Decimal::new(5000, 2))
    .fetch_one(&mut *tx)
    .await
    .expect("second pending refund with NULL provider_refund_id must succeed");
    assert_ne!(r1, r2);

    // 2. Updating provider_refund_id & status works; duplicate (provider_code, provider_refund_id) is blocked.
    sqlx::query(
        "UPDATE payment_refunds SET provider_refund_id = 're_test_123', status = 'succeeded', updated_at = now() WHERE id = $1",
    )
    .bind(r1)
    .execute(&mut *tx)
    .await
    .expect("updating refund to succeeded must succeed");

    sqlx::query("SAVEPOINT sp_dup_ref")
        .execute(&mut *tx)
        .await
        .expect("savepoint");
    let dup_ref =
        sqlx::query("UPDATE payment_refunds SET provider_refund_id = 're_test_123' WHERE id = $1")
            .bind(r2)
            .execute(&mut *tx)
            .await;
    assert!(
        dup_ref.is_err(),
        "duplicate (provider_code, provider_refund_id) must violate partial unique index"
    );
    sqlx::query("ROLLBACK TO SAVEPOINT sp_dup_ref")
        .execute(&mut *tx)
        .await
        .expect("rollback savepoint");

    // 3. Zero or negative amount is rejected.
    for bad_amount in [Decimal::ZERO, Decimal::new(-100, 2)] {
        sqlx::query("SAVEPOINT sp_amt")
            .execute(&mut *tx)
            .await
            .expect("savepoint");
        let res = sqlx::query(
            r#"
            INSERT INTO payment_refunds (
                order_payment_id, provider_code, currency_code, amount, status
            )
            VALUES ($1, 'stripe', 'EUR', $2, 'pending')
            "#,
        )
        .bind(order_payment_id)
        .bind(bad_amount)
        .execute(&mut *tx)
        .await;
        assert!(
            res.is_err(),
            "non-positive refund amount {bad_amount} must fail"
        );
        sqlx::query("ROLLBACK TO SAVEPOINT sp_amt")
            .execute(&mut *tx)
            .await
            .expect("rollback savepoint");
    }

    // 4. Invalid status is rejected.
    sqlx::query("SAVEPOINT sp_status")
        .execute(&mut *tx)
        .await
        .expect("savepoint");
    let bad_status = sqlx::query(
        r#"
        INSERT INTO payment_refunds (
            order_payment_id, provider_code, currency_code, amount, status
        )
        VALUES ($1, 'stripe', 'EUR', 10.00, 'canceled')
        "#,
    )
    .bind(order_payment_id)
    .execute(&mut *tx)
    .await;
    assert!(bad_status.is_err(), "invalid status must be rejected");
    sqlx::query("ROLLBACK TO SAVEPOINT sp_status")
        .execute(&mut *tx)
        .await
        .expect("rollback savepoint");

    // 5. gelyan_app MUST NOT mutate financial columns (`amount`, `currency_code`, `order_payment_id`)
    //    and MUST NOT DELETE or TRUNCATE payment_refunds.
    sqlx::query("SAVEPOINT sp_immut_amt")
        .execute(&mut *tx)
        .await
        .expect("savepoint");
    let mut_amt = sqlx::query("UPDATE payment_refunds SET amount = 1.00 WHERE id = $1")
        .bind(r1)
        .execute(&mut *tx)
        .await;
    assert!(
        mut_amt.is_err(),
        "gelyan_app must not be allowed to UPDATE payment_refunds.amount"
    );
    sqlx::query("ROLLBACK TO SAVEPOINT sp_immut_amt")
        .execute(&mut *tx)
        .await
        .expect("rollback savepoint");

    sqlx::query("SAVEPOINT sp_del")
        .execute(&mut *tx)
        .await
        .expect("savepoint");
    let del_res = sqlx::query("DELETE FROM payment_refunds WHERE id = $1")
        .bind(r1)
        .execute(&mut *tx)
        .await;
    assert!(
        del_res.is_err(),
        "gelyan_app must not DELETE payment_refunds"
    );
    sqlx::query("ROLLBACK TO SAVEPOINT sp_del")
        .execute(&mut *tx)
        .await
        .expect("rollback savepoint");

    tx.commit().await.expect("commit");

    // 6. Controlled SECURITY DEFINER purge_expired_webhook_events is revoked from PUBLIC (m1)
    //    and explicitly granted to gelyan_app.
    let public_can_exec: bool = sqlx::query_scalar(
        "SELECT has_function_privilege('public', 'purge_expired_webhook_events(integer)', 'EXECUTE')",
    )
    .fetch_one(&pool)
    .await
    .expect("check PUBLIC execute privilege");
    assert!(
        !public_can_exec,
        "PUBLIC must NOT have EXECUTE privilege on SECURITY DEFINER purge_expired_webhook_events"
    );
    let app_can_exec: bool = sqlx::query_scalar(
        "SELECT has_function_privilege('gelyan_app', 'purge_expired_webhook_events(integer)', 'EXECUTE')",
    )
    .fetch_one(&pool)
    .await
    .expect("check gelyan_app execute privilege");
    assert!(
        app_can_exec,
        "gelyan_app must keep EXECUTE privilege on purge_expired_webhook_events"
    );

    sqlx::query(
        r#"
        INSERT INTO webhook_events (provider_code, external_event_id, event_type, payload, created_at)
        VALUES ('stripe', 'evt_old_purge_1', 'checkout.session.completed', '{}'::jsonb, now() - interval '120 days')
        "#,
    )
    .execute(&pool)
    .await
    .expect("insert aged webhook_event");

    let mut purge_tx = pool.begin().await.expect("begin purge tx");
    sqlx::query("SET LOCAL ROLE gelyan_app")
        .execute(&mut *purge_tx)
        .await
        .expect("set role gelyan_app");
    let purged: i64 = sqlx::query_scalar("SELECT purge_expired_webhook_events(90)")
        .fetch_one(&mut *purge_tx)
        .await
        .expect("gelyan_app must be able to execute purge_expired_webhook_events");
    assert_eq!(purged, 1);
    purge_tx.commit().await.expect("commit purge tx");

    // 7. ON DELETE RESTRICT protects order_payments referenced by payment_refunds.
    let del_pay = sqlx::query("DELETE FROM order_payments WHERE id = $1")
        .bind(order_payment_id)
        .execute(&pool)
        .await;
    assert!(
        del_pay.is_err(),
        "deleting order_payments referenced by payment_refunds must fail via ON DELETE RESTRICT"
    );
}
