//! Regression tests for the PR #7 review findings (Sprint 2), under `gelyan_app`:
//! - stale `processing` jobs (worker crash) are reclaimed instead of being lost,
//! - one failing order never blocks the unpaid-order expiration sweep,
//! - `ConfigResolver::get_module_values` returns explicit rows only (never schema defaults),
//! - housekeeping purges old completed jobs and expired sessions but keeps dead letters.

use std::time::Duration;

use gelyan_core::{
    ConfigService, ConfigValueUpdate, MasterKey, PlaceOrderInput, WorkerStepOutcome, add_cart_item,
    claim_next_job, complete_job, enqueue_async_job, fail_job, install_test_catalog, place_order,
    purge_housekeeping, sweep_expired_unpaid_orders,
};
use gelyan_ext::{ConfigResolver, GelyanModule};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{Address, CurrencyCode, Money, Scope};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    PgPoolOptions::new()
        .max_connections(8)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(connect_options)
        .await
        .expect("gelyan_app pool")
}

fn checkout_input(cart_token: String) -> PlaceOrderInput {
    let addr = Address {
        first_name: "Camille".to_owned(),
        last_name: "Laurent".to_owned(),
        company: None,
        street_line1: "24 rue des Martyrs".to_owned(),
        street_line2: None,
        city: "Paris".to_owned(),
        region: None,
        postcode: "75009".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    };
    PlaceOrderInput {
        pricing_revision: None,
        cart_token,
        customer_email: "camille@example.invalid".to_owned(),
        customer_first_name: "Camille".to_owned(),
        customer_last_name: "Laurent".to_owned(),
        billing_address: addr.clone(),
        shipping_address: Some(addr),
        buyer_company_name: None,
        buyer_siren: None,
        buyer_vat_number: None,
        payment_provider_code: "bank_transfer".to_owned(),
        terms_accepted: true,
        terms_version: "v1.0-fr".to_owned(),
        expected_grand_total: Money::new(Decimal::new(8990, 2), CurrencyCode::EUR),
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn stale_processing_job_is_reclaimed_after_visibility_timeout(pool: PgPool) {
    let app_pool = connect_as_gelyan_app(&pool).await;
    let job_id = enqueue_async_job(&app_pool, "reclaim", "order.paid", &json!({}), 5)
        .await
        .unwrap();

    // Worker A claims the job, then "crashes" (never completes nor fails it).
    let first = claim_next_job(&app_pool, "reclaim", Duration::from_secs(300))
        .await
        .unwrap()
        .expect("first claim");
    assert_eq!(first.id, job_id);

    // While within the visibility timeout, nobody else may take it.
    assert!(
        claim_next_job(&app_pool, "reclaim", Duration::from_secs(300))
            .await
            .unwrap()
            .is_none()
    );

    // Once the lock is stale, the job is reclaimed (at-least-once) with attempts incremented.
    sqlx::query("UPDATE async_jobs SET locked_at = now() - interval '10 minutes' WHERE id = $1")
        .bind(job_id)
        .execute(&app_pool)
        .await
        .unwrap();
    let reclaimed = claim_next_job(&app_pool, "reclaim", Duration::from_secs(300))
        .await
        .unwrap()
        .expect("stale job must be reclaimed");
    assert_eq!(reclaimed.id, job_id);
    assert_eq!(reclaimed.attempts, 2);

    // Worker A wakes up late: its lease is gone, so its outcome is discarded (review m26) and
    // the job stays owned by the reclaiming worker.
    assert!(!complete_job(&app_pool, &first).await.unwrap());
    let stale_fail = fail_job(&app_pool, &first, "late failure from worker A", 30, 3_600)
        .await
        .unwrap();
    assert!(matches!(stale_fail, WorkerStepOutcome::LeaseLost { .. }));
    let (status, last_error): (String, Option<String>) =
        sqlx::query_as("SELECT status, last_error FROM async_jobs WHERE id = $1")
            .bind(job_id)
            .fetch_one(&app_pool)
            .await
            .unwrap();
    assert_eq!(status, "processing");
    assert_eq!(last_error, None);

    // The current owner completes normally.
    assert!(complete_job(&app_pool, &reclaimed).await.unwrap());
    let status: String = sqlx::query_scalar("SELECT status FROM async_jobs WHERE id = $1")
        .bind(job_id)
        .fetch_one(&app_pool)
        .await
        .unwrap();
    assert_eq!(status, "completed");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn failing_order_does_not_block_expiration_sweep(pool: PgPool) {
    let report = install_test_catalog(&pool).await.unwrap();
    let app_pool = connect_as_gelyan_app(&pool).await;
    let provider = BankTransferProvider::demo();

    let mut order_ids = Vec::new();
    for _ in 0..2 {
        let cart = add_cart_item(
            &app_pool,
            None,
            None,
            report.demo_product_id,
            Decimal::ONE,
            json!({}),
        )
        .await
        .unwrap();
        let placed = place_order(
            &app_pool,
            &checkout_input(cart.cart_token.unwrap()),
            &provider,
        )
        .await
        .unwrap();
        order_ids.push(placed.order_id);
    }

    // Poison the OLDEST due order (it sorts first): its reservation can no longer be released.
    sqlx::query("UPDATE orders SET expires_at = now() - interval '2 hours' WHERE id = $1")
        .bind(order_ids[0])
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE orders SET expires_at = now() - interval '1 hour' WHERE id = $1")
        .bind(order_ids[1])
        .execute(&pool)
        .await
        .unwrap();
    // `qty_ordered` is frozen by `trg_order_items_immutability` (Lot D, M9): the owner briefly
    // lifts the guard to fabricate a corrupted line that the sweep must survive.
    let mut fixture = pool.begin().await.unwrap();
    sqlx::query("ALTER TABLE order_items DISABLE TRIGGER trg_order_items_immutability")
        .execute(&mut *fixture)
        .await
        .unwrap();
    sqlx::query("UPDATE order_items SET qty_ordered = 1000 WHERE order_id = $1")
        .bind(order_ids[0])
        .execute(&mut *fixture)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE order_items ENABLE TRIGGER trg_order_items_immutability")
        .execute(&mut *fixture)
        .await
        .unwrap();
    fixture.commit().await.unwrap();

    let sweep = sweep_expired_unpaid_orders(&app_pool, 100).await.unwrap();
    assert_eq!(sweep.failed, 1, "the poisoned order fails");
    assert_eq!(sweep.expired, 1, "the healthy order still expires");

    let status: String = sqlx::query_scalar("SELECT order_status FROM orders WHERE id = $1")
        .bind(order_ids[1])
        .fetch_one(&app_pool)
        .await
        .unwrap();
    assert_eq!(status, "canceled");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn module_values_return_explicit_rows_only_with_scope_precedence(pool: PgPool) {
    let report = install_test_catalog(&pool).await.unwrap();
    let app_pool = connect_as_gelyan_app(&pool).await;
    let channel_id: Uuid = sqlx::query_scalar("SELECT channel_id FROM stores WHERE id = $1")
        .bind(report.baseline.store_id)
        .fetch_one(&app_pool)
        .await
        .unwrap();

    let provider = BankTransferProvider::demo();
    let service = ConfigService::new(
        app_pool.clone(),
        MasterKey::generate(),
        provider.config_sections(),
    )
    .unwrap();

    // No explicit rows: nothing returned, even though the schema has defaults.
    let empty = service
        .get_module_values(Scope::Channel(channel_id), "bank_transfer")
        .await
        .unwrap();
    assert!(empty.is_empty());

    service
        .update_values(
            Scope::Global,
            &[ConfigValueUpdate {
                module_id: "bank_transfer".to_owned(),
                path: "expiration_days".to_owned(),
                value: Some(json!(10)),
                inherit: false,
            }],
        )
        .await
        .unwrap();
    service
        .update_values(
            Scope::Channel(channel_id),
            &[ConfigValueUpdate {
                module_id: "bank_transfer".to_owned(),
                path: "expiration_days".to_owned(),
                value: Some(json!(12)),
                inherit: false,
            }],
        )
        .await
        .unwrap();

    let values = service
        .get_module_values(Scope::Channel(channel_id), "bank_transfer")
        .await
        .unwrap();
    assert_eq!(values.len(), 1);
    assert_eq!(values.get("expiration_days"), Some(&json!(12)));

    // End to end: the provider keeps its demo safety texts and picks the channel override.
    let effective = provider
        .with_config_resolver(std::sync::Arc::new(service))
        .resolve_config_for_channel(channel_id)
        .await
        .unwrap();
    assert!(
        effective
            .instructions_i18n
            .starts_with("MODE DÉMONSTRATION")
    );
    assert_eq!(effective.expiration_days, 12);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn housekeeping_purges_old_completed_jobs_and_sessions_but_keeps_dead_letters(pool: PgPool) {
    let app_pool = connect_as_gelyan_app(&pool).await;
    let admin = gelyan_core::create_admin_user(
        &app_pool,
        &gelyan_core::CreateAdminInput {
            email: "housekeeping@gelyan.example".to_owned(),
            password: "HousekeepingPassword!2026".to_owned(),
            first_name: "House".to_owned(),
            last_name: "Keeper".to_owned(),
            role_code: "admin".to_owned(),
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO async_jobs (job_type, payload, status, created_at) VALUES
         ('old.done', '{}', 'completed', now() - interval '30 days'),
         ('fresh.done', '{}', 'completed', now()),
         ('old.dead', '{}', 'dead', now() - interval '30 days')",
    )
    .execute(&app_pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions (token_hash, subject_type, subject_id, expires_at) VALUES
         (decode(md5('a'), 'hex'), 'admin', gen_random_uuid(), now() - interval '30 days'),
         (decode(md5('b'), 'hex'), 'admin', gen_random_uuid(), now() + interval '1 day')",
    )
    .execute(&app_pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO admin_login_lockouts (admin_user_id, client_ip, failed_login_attempts, locked_until, updated_at) VALUES
         ($1, '198.51.100.1/32'::cidr, 5, now() - interval '29 days', now() - interval '30 days'),
         ($1, '198.51.100.2/32'::cidr, 5, now() + interval '10 minutes', now() - interval '30 days')",
    )
    .bind(admin.id)
    .execute(&app_pool)
    .await
    .unwrap();

    let report = purge_housekeeping(&app_pool, Duration::from_secs(7 * 86_400))
        .await
        .unwrap();
    assert_eq!(report.purged_jobs, 1);
    assert_eq!(report.purged_sessions, 1);
    assert_eq!(report.purged_login_lockouts, 1);

    let remaining_lockouts: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM admin_login_lockouts WHERE admin_user_id = $1")
            .bind(admin.id)
            .fetch_one(&app_pool)
            .await
            .unwrap();
    assert_eq!(
        remaining_lockouts, 1,
        "active future lockout must not be purged"
    );

    let remaining: Vec<String> =
        sqlx::query_scalar("SELECT job_type FROM async_jobs ORDER BY job_type")
            .fetch_all(&app_pool)
            .await
            .unwrap();
    assert_eq!(
        remaining,
        vec!["fresh.done".to_owned(), "old.dead".to_owned()]
    );
}
