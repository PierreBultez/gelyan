//! P0 review Lot D — financial immutability and payment follow-up (`#[sqlx::test]`, PostgreSQL 18).
//!
//! - M9:  settlement CHECKs, frozen order / order item / payment snapshots, column-scoped grants.
//! - m2:  one-way `payment_refunds` transitions.
//! - m3:  a PSP refund still `pending` cannot be settled by hand.
//! - m4:  late wires reject extra precision; bank references are unique per order only.
//! - m5:  a bank transfer value date cannot be in the future.
//! - m11: `admin.alert_payment_anomaly` jobs become persisted, acknowledgeable alerts.

use std::sync::Arc;

use gelyan_core::mail::core_mail_config_section_with_metadata;
use gelyan_core::mail::outbox::JOB_TYPE_EMAIL_DELIVER;
use gelyan_core::mail::service::{MailJobHandler, MailService};
use gelyan_core::mail::settings::{
    CONFIG_MAIL_SENDER_EMAIL, CONFIG_MAIL_TRANSPORT, MAIL_MODULE_ID,
};
use gelyan_core::{
    AsyncWorker, ConfigService, ConfirmBankTransferInput, CreateAdminInput, DashboardContext,
    JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY, MasterKey, PaymentAlertListFilter, PaymentAlertReason,
    PaymentAlertStatusFilter, PaymentAnomalyAlertHandler, PlaceOrderInput,
    RecordLateWireRefundInput, WorkerConfig, WorkerStepOutcome, acknowledge_payment_alert,
    add_cart_item, cancel_order, complete_admin_payment_refund, confirm_bank_transfer,
    create_admin_user, get_admin_dashboard, get_admin_order_detail, install_test_catalog,
    list_payment_alerts, mark_payment_refund_failed, place_order, record_late_bank_transfer_refund,
    record_payment_alert, refund_can_be_settled_manually,
};
use gelyan_ext::{CaptureEmailTransport, EmailTransport, GelyanBuilder};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{Address, CurrencyCode, GelyanError, Money};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(connect_options)
        .await
        .expect("failed to build gelyan_app pool")
}

fn fr_addr() -> Address {
    Address {
        first_name: "Claire".to_owned(),
        last_name: "Moreau".to_owned(),
        company: None,
        street_line1: "8 Place Bellecour".to_owned(),
        street_line2: None,
        city: "Lyon".to_owned(),
        region: None,
        postcode: "69002".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    }
}

async fn place_bank_order(app: &PgPool, product_id: Uuid) -> gelyan_core::PlaceOrderOutput {
    let cart = add_cart_item(app, None, None, product_id, Decimal::ONE, json!({}))
        .await
        .expect("add cart item");
    place_order(
        app,
        &PlaceOrderInput {
            pricing_revision: None,
            cart_token: cart.cart_token.expect("token"),
            customer_email: "claire@example.test".to_owned(),
            customer_first_name: "Claire".to_owned(),
            customer_last_name: "Moreau".to_owned(),
            billing_address: fr_addr(),
            shipping_address: Some(fr_addr()),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: cart.cart.grand_total,
        },
        &BankTransferProvider::demo(),
    )
    .await
    .expect("place order")
}

/// Mail dispatch handler wired to the capture transport in demo mode (zero external
/// connections), so workers under test can run the `email.deliver` jobs that
/// `place_order` enqueues atomically.
async fn capture_mail_handler(app: &PgPool) -> Arc<MailJobHandler> {
    capture_mail_handler_with_media(app, None).await
}

async fn capture_mail_handler_with_media(
    app: &PgPool,
    media: Option<Arc<dyn gelyan_ext::MediaStorage>>,
) -> Arc<MailJobHandler> {
    let capture = Arc::new(CaptureEmailTransport::new());
    let config = Arc::new(
        ConfigService::new_with_metadata(
            app.clone(),
            MasterKey::generate(),
            vec![core_mail_config_section_with_metadata()],
        )
        .expect("config service"),
    );
    for (path, value) in [
        (CONFIG_MAIL_SENDER_EMAIL, json!("no-reply@kopang.test")),
        (CONFIG_MAIL_TRANSPORT, json!("capture")),
    ] {
        sqlx::query(
            r#"INSERT INTO config_values (scope_type, module_id, path, value_json)
               VALUES ('global', $1, $2, $3)
               ON CONFLICT (scope_type, COALESCE(scope_id, '00000000-0000-0000-0000-000000000000'::uuid), module_id, path)
               DO UPDATE SET value_json = EXCLUDED.value_json"#,
        )
        .bind(MAIL_MODULE_ID)
        .bind(path)
        .bind(value)
        .execute(app)
        .await
        .expect("insert mail config");
    }
    let mail_registry = Arc::new(
        GelyanBuilder::new()
            .with_email_transport(capture.clone() as Arc<dyn EmailTransport>)
            .build()
            .expect("mail registry"),
    );
    let service = Arc::new(MailService::new(
        app.clone(),
        config,
        mail_registry,
        true,
        media,
    ));
    Arc::new(MailJobHandler::new(service))
}

async fn create_test_admin(pool: &PgPool) -> Uuid {
    create_admin_user(
        pool,
        &CreateAdminInput {
            email: "finance.lotd@gelyan.test".to_owned(),
            password: "StrongPassword!12345".to_owned(),
            first_name: "Inès".to_owned(),
            last_name: "Garnier".to_owned(),
            role_code: "admin".to_owned(),
        },
    )
    .await
    .expect("create admin")
    .id
}

fn eur(amount: &str) -> Money {
    Money::new(amount.parse().expect("decimal"), CurrencyCode::EUR)
}

/// Run `sql` and return the SQLSTATE of its failure (panics when it succeeds).
async fn sqlstate_of<'e, E>(executor: E, sql: &'static str, id: Uuid) -> String
where
    E: sqlx::PgExecutor<'e>,
{
    match sqlx::query(sql).bind(id).execute(executor).await {
        Ok(_) => panic!("statement must fail: {sql}"),
        Err(sqlx::Error::Database(db)) => db.code().map(|c| c.into_owned()).unwrap_or_default(),
        Err(other) => panic!("unexpected error for {sql}: {other}"),
    }
}

/// Insert a captured Stripe attempt plus a refund row in `status` on `order_id` (owner fixture).
async fn insert_stripe_refund(pool: &PgPool, order_id: Uuid, status: &str) -> Uuid {
    let attempt: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(attempt_number), 0) + 1 FROM order_payments WHERE order_id = $1",
    )
    .bind(order_id)
    .fetch_one(pool)
    .await
    .unwrap();
    let payment_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO order_payments (order_id, attempt_number, provider_code, method_title,
            provider_transaction_id, currency_code, amount_captured, status)
        VALUES ($1, $2, 'stripe', 'Carte bancaire', $3, 'EUR', 10.00, 'captured')
        RETURNING id
        "#,
    )
    .bind(order_id)
    .bind(attempt)
    .bind(format!("cs_test_{}", Uuid::now_v7().simple()))
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query_scalar(
        r#"
        INSERT INTO payment_refunds (order_payment_id, provider_code, currency_code, amount, status, metadata)
        VALUES ($1, 'stripe', 'EUR', 10.00, $2, '{"reason": "overpayment"}')
        RETURNING id
        "#,
    )
    .bind(payment_id)
    .bind(status)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m9_financial_snapshot_is_frozen_and_gelyan_app_cannot_rewrite_or_delete(pool: PgPool) {
    let app = connect_as_gelyan_app(&pool).await;
    let demo = install_test_catalog(&app).await.unwrap();
    let placed = place_bank_order(&app, demo.demo_product_id).await;
    let order_id = placed.order_id;

    // gelyan_app: no DELETE, no UPDATE outside the lifecycle columns (42501 insufficient_privilege).
    for sql in [
        "DELETE FROM order_items WHERE order_id = $1",
        "DELETE FROM order_payments WHERE order_id = $1",
        "UPDATE orders SET grand_total = grand_total + 1 WHERE id = $1",
        "UPDATE orders SET currency_code = 'USD' WHERE id = $1",
        "UPDATE order_items SET unit_price_incl_tax = 0 WHERE order_id = $1",
        "UPDATE order_payments SET provider_code = 'stripe' WHERE order_id = $1",
    ] {
        assert_eq!(sqlstate_of(&app, sql, order_id).await, "42501", "{sql}");
    }

    // Owner included: BEFORE UPDATE guards freeze the snapshot (23514 check_violation).
    for sql in [
        "UPDATE orders SET grand_total = grand_total + 1 WHERE id = $1",
        "UPDATE orders SET tax_breakdown_snapshot = '[]' WHERE id = $1",
        "UPDATE orders SET order_number = 'ORD-FORGED' WHERE id = $1",
        "UPDATE order_items SET qty_ordered = qty_ordered + 1 WHERE order_id = $1",
        "UPDATE order_items SET row_total_incl_tax = 0 WHERE order_id = $1",
        "UPDATE order_items SET attributes_snapshot = '{\"color\": \"forged\"}' WHERE order_id = $1",
        "UPDATE order_payments SET method_title = 'Forged' WHERE order_id = $1",
    ] {
        assert_eq!(sqlstate_of(&pool, sql, order_id).await, "23514", "{sql}");
    }

    // Settlement totals stay within [0, grand_total] and total_refunded <= total_paid.
    for sql in [
        "UPDATE orders SET total_paid = grand_total + 1 WHERE id = $1",
        "UPDATE orders SET total_paid = -1 WHERE id = $1",
        "UPDATE orders SET total_refunded = 1 WHERE id = $1",
    ] {
        assert_eq!(sqlstate_of(&app, sql, order_id).await, "23514", "{sql}");
    }

    // The normal lifecycle still works under gelyan_app: confirm the wire (status + settlement).
    let detail = confirm_bank_transfer(
        &app,
        order_id,
        &ConfirmBankTransferInput {
            received_amount: placed.grand_total,
            bank_reference: Some("VIR-LOT-D-1".to_owned()),
            received_at: None,
            comment: None,
            admin_id: None,
        },
    )
    .await
    .expect("confirm wire");
    assert_eq!(detail.payment_status.as_str(), "paid");

    // Once settled: total_paid cannot shrink, settlement date and the capture are frozen,
    // and the attempt cannot go back to pending.
    for sql in [
        "UPDATE orders SET total_paid = 0 WHERE id = $1",
        "UPDATE orders SET payment_settled_at = now() - interval '1 year' WHERE id = $1",
        "UPDATE order_payments SET amount_captured = 1 WHERE order_id = $1 AND status = 'captured'",
        "UPDATE order_payments SET status = 'pending' WHERE order_id = $1 AND status = 'captured'",
        "UPDATE order_payments SET provider_transaction_id = 'VIR-FORGED' WHERE order_id = $1 AND status = 'captured'",
    ] {
        assert_eq!(sqlstate_of(&app, sql, order_id).await, "23514", "{sql}");
    }

    // Snapshot scrubbing belongs to the retention trigger.
    assert_eq!(
        sqlstate_of(
            &app,
            "UPDATE order_items SET attributes_snapshot = '{}' WHERE order_id = $1",
            order_id,
        )
        .await,
        "42501"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m2_payment_refund_status_transitions_are_one_way(pool: PgPool) {
    let app = connect_as_gelyan_app(&pool).await;
    let demo = install_test_catalog(&app).await.unwrap();
    let placed = place_bank_order(&app, demo.demo_product_id).await;

    let failed = insert_stripe_refund(&pool, placed.order_id, "pending").await;
    sqlx::query("UPDATE payment_refunds SET status = 'failed' WHERE id = $1")
        .bind(failed)
        .execute(&app)
        .await
        .expect("pending -> failed");
    assert_eq!(
        sqlstate_of(
            &app,
            "UPDATE payment_refunds SET status = 'pending' WHERE id = $1",
            failed
        )
        .await,
        "23514",
        "failed -> pending is forbidden"
    );
    sqlx::query("UPDATE payment_refunds SET status = 'succeeded', provider_refund_id = 're_1' WHERE id = $1")
        .bind(failed)
        .execute(&app)
        .await
        .expect("failed -> succeeded (manual settlement)");
    for sql in [
        "UPDATE payment_refunds SET status = 'pending' WHERE id = $1",
        "UPDATE payment_refunds SET status = 'failed' WHERE id = $1",
        "UPDATE payment_refunds SET provider_refund_id = 're_2' WHERE id = $1",
    ] {
        assert_eq!(sqlstate_of(&app, sql, failed).await, "23514", "{sql}");
    }
    // Metadata-only updates on a settled refund remain allowed.
    sqlx::query("UPDATE payment_refunds SET metadata = metadata || '{\"note\": 1}' WHERE id = $1")
        .bind(failed)
        .execute(&app)
        .await
        .expect("metadata update keeps status");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m3_pending_psp_refund_cannot_be_settled_by_hand(pool: PgPool) {
    let app = connect_as_gelyan_app(&pool).await;
    let demo = install_test_catalog(&app).await.unwrap();
    let admin_id = create_test_admin(&app).await;
    let placed = place_bank_order(&app, demo.demo_product_id).await;

    assert!(refund_can_be_settled_manually("bank_transfer", "pending"));
    assert!(refund_can_be_settled_manually("stripe", "failed"));
    assert!(!refund_can_be_settled_manually("stripe", "pending"));
    assert!(!refund_can_be_settled_manually(
        "bank_transfer",
        "succeeded"
    ));

    let in_flight = insert_stripe_refund(&pool, placed.order_id, "pending").await;
    let given_up = insert_stripe_refund(&pool, placed.order_id, "pending").await;
    mark_payment_refund_failed(&app, given_up, "Stripe returned 'failed'")
        .await
        .unwrap();

    let detail = get_admin_order_detail(&app, placed.order_id).await.unwrap();
    let flag = |id: Uuid| {
        detail
            .refunds
            .iter()
            .find(|r| r.id == id)
            .expect("refund listed")
            .can_mark_succeeded
    };
    assert!(!flag(in_flight));
    assert!(flag(given_up));

    let err = complete_admin_payment_refund(&app, in_flight, None, None, Some(admin_id))
        .await
        .expect_err("a pending Stripe refund belongs to the worker");
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "refund_in_progress_at_provider"),
        "{err:?}"
    );
    let status: String = sqlx::query_scalar("SELECT status FROM payment_refunds WHERE id = $1")
        .bind(in_flight)
        .fetch_one(&app)
        .await
        .unwrap();
    assert_eq!(status, "pending", "the worker keeps ownership");

    complete_admin_payment_refund(&app, given_up, Some("re_manual"), None, Some(admin_id))
        .await
        .expect("a failed Stripe refund can be closed by hand");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m4_late_wire_rejects_extra_precision_and_scopes_bank_reference_per_order(pool: PgPool) {
    let app = connect_as_gelyan_app(&pool).await;
    let demo = install_test_catalog(&app).await.unwrap();
    let admin_id = create_test_admin(&app).await;
    let first = place_bank_order(&app, demo.demo_product_id).await;
    let second = place_bank_order(&app, demo.demo_product_id).await;
    for order in [&first, &second] {
        cancel_order(&app, order.order_id, Some("Expired"), Some(admin_id))
            .await
            .unwrap();
    }

    let late = |amount: &str, reference: &str| RecordLateWireRefundInput {
        received_amount: eur(amount),
        bank_reference: Some(reference.to_owned()),
        comment: None,
        admin_id: Some(admin_id),
    };

    let err = record_late_bank_transfer_refund(&app, first.order_id, &late("12.345", "VIR-SHARED"))
        .await
        .expect_err("12.345 EUR has too many decimals");
    assert!(
        matches!(&err, GelyanError::Validation { fields, .. } if fields.contains_key("received_amount")),
        "{err:?}"
    );
    let refunds: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM payment_refunds")
        .fetch_one(&app)
        .await
        .unwrap();
    assert_eq!(refunds, 0, "nothing recorded, nothing rounded");

    // Trailing zeros are fine; the same bank reference may appear on two different orders.
    let detail =
        record_late_bank_transfer_refund(&app, first.order_id, &late("12.3400", "VIR-SHARED"))
            .await
            .expect("first order");
    assert_eq!(detail.refunds.len(), 1);
    assert_eq!(detail.refunds[0].amount.amount, Decimal::new(1234, 2));
    record_late_bank_transfer_refund(&app, second.order_id, &late("20.00", "VIR-SHARED"))
        .await
        .expect("same bank reference on another order");

    // Replaying it on the same order is still rejected.
    let err = record_late_bank_transfer_refund(&app, first.order_id, &late("12.34", "VIR-SHARED"))
        .await
        .expect_err("same reference twice on one order");
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "late_wire_already_recorded"),
        "{err:?}"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m5_bank_transfer_value_date_cannot_be_in_the_future(pool: PgPool) {
    let app = connect_as_gelyan_app(&pool).await;
    let demo = install_test_catalog(&app).await.unwrap();
    let placed = place_bank_order(&app, demo.demo_product_id).await;

    let input = |received_at: OffsetDateTime| ConfirmBankTransferInput {
        received_amount: placed.grand_total,
        bank_reference: Some("VIR-LOT-D-5".to_owned()),
        received_at: Some(received_at),
        comment: None,
        admin_id: None,
    };
    let err = confirm_bank_transfer(
        &app,
        placed.order_id,
        &input(OffsetDateTime::now_utc() + Duration::days(1)),
    )
    .await
    .expect_err("tomorrow is in the future");
    assert!(
        matches!(&err, GelyanError::Validation { code, fields, .. }
            if code == "received_at_in_future" && fields.contains_key("received_at")),
        "{err:?}"
    );
    let (payment_status, settled): (String, Option<OffsetDateTime>) =
        sqlx::query_as("SELECT payment_status, payment_settled_at FROM orders WHERE id = $1")
            .bind(placed.order_id)
            .fetch_one(&app)
            .await
            .unwrap();
    assert_eq!(payment_status, "pending");
    assert!(settled.is_none());

    let yesterday = OffsetDateTime::now_utc() - Duration::days(1);
    confirm_bank_transfer(&app, placed.order_id, &input(yesterday))
        .await
        .expect("a past value date is accepted");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m11_payment_anomaly_alerts_are_persisted_idempotent_and_acknowledgeable(pool: PgPool) {
    let app = connect_as_gelyan_app(&pool).await;
    let demo = install_test_catalog(&app).await.unwrap();
    let admin_id = create_test_admin(&app).await;
    let placed = place_bank_order(&app, demo.demo_product_id).await;

    // A permanently failed refund escalates an alert job atomically, exactly once.
    let refund_id = insert_stripe_refund(&pool, placed.order_id, "pending").await;
    mark_payment_refund_failed(&app, refund_id, "card_declined")
        .await
        .unwrap();
    mark_payment_refund_failed(&app, refund_id, "card_declined")
        .await
        .unwrap();
    let jobs: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT payload FROM async_jobs WHERE job_type = $1 ORDER BY created_at",
    )
    .bind(JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY)
    .fetch_all(&app)
    .await
    .unwrap();
    assert_eq!(jobs.len(), 1, "the second call finds no pending refund");
    assert_eq!(jobs[0]["reason"], "refund_failed");
    assert_eq!(jobs[0]["payment_refund_id"], json!(refund_id));
    assert_eq!(jobs[0]["order_id"], json!(placed.order_id));

    // An alert without a known order (e.g. a refund made in the Stripe Dashboard).
    sqlx::query("INSERT INTO async_jobs (job_type, payload) VALUES ($1, $2)")
        .bind(JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY)
        .bind(json!({"reason": "untracked_provider_refund", "order_id": Uuid::now_v7(), "provider_refund_id": "re_x"}))
        .execute(&app)
        .await
        .unwrap();

    let registry = GelyanBuilder::new().build().expect("registry");
    let worker = AsyncWorker::new(app.clone(), WorkerConfig::default(), &registry)
        .with_handler(
            JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY,
            Arc::new(PaymentAnomalyAlertHandler::new(app.clone())),
        )
        // `place_order` enqueues an `email.deliver` job in the same transaction; the
        // worker under test must dispatch it (capture transport, demo mode).
        .with_handler(JOB_TYPE_EMAIL_DELIVER, capture_mail_handler(&app).await);
    for _ in 0..10 {
        match worker.process_one().await.expect("worker step") {
            WorkerStepOutcome::Idle => break,
            WorkerStepOutcome::Completed { .. } => {}
            other => panic!("unexpected worker outcome: {other:?}"),
        }
    }

    let page = list_payment_alerts(
        &app,
        &PaymentAlertListFilter {
            status: PaymentAlertStatusFilter::Open,
            order_id: None,
            limit: 20,
        },
    )
    .await
    .unwrap();
    assert_eq!(page.open_total, 2);
    let failed_alert = page
        .items
        .iter()
        .find(|a| a.reason == PaymentAlertReason::RefundFailed)
        .expect("refund_failed alert");
    assert_eq!(failed_alert.order_id, Some(placed.order_id));
    assert_eq!(
        failed_alert.order_number.as_deref(),
        Some(placed.order_number.as_str())
    );
    assert_eq!(failed_alert.payment_refund_id, Some(refund_id));
    assert_eq!(
        failed_alert.amount_display.as_deref(),
        Some("10,00\u{202F}€")
    );
    let orphan = page
        .items
        .iter()
        .find(|a| a.reason == PaymentAlertReason::UntrackedProviderRefund)
        .expect("untracked refund alert");
    assert_eq!(
        orphan.order_id, None,
        "unknown order ids are stored as NULL"
    );

    // Replaying the same job never duplicates the alert.
    let source_job: Uuid =
        sqlx::query_scalar("SELECT source_job_id FROM payment_alerts WHERE id = $1")
            .bind(failed_alert.id)
            .fetch_one(&app)
            .await
            .unwrap();
    assert_eq!(
        record_payment_alert(&app, source_job, &jobs[0])
            .await
            .unwrap(),
        None
    );

    // Order-scoped listing and dashboard surfacing.
    let for_order = list_payment_alerts(
        &app,
        &PaymentAlertListFilter {
            status: PaymentAlertStatusFilter::Open,
            order_id: Some(placed.order_id),
            limit: 20,
        },
    )
    .await
    .unwrap();
    assert_eq!(for_order.items.len(), 1);
    let ctx = DashboardContext {
        demo_mode: true,
        search_engine: None,
        stripe_provider: None,
        worker_heartbeat: None,
    };
    let dashboard = get_admin_dashboard(&app, &ctx).await.unwrap();
    assert_eq!(dashboard.payment_alerts_open, 2);
    assert_eq!(dashboard.payment_alerts.len(), 2);

    // Acknowledge: first one wins, the second call is idempotent.
    let acked = acknowledge_payment_alert(&app, failed_alert.id, Some(admin_id))
        .await
        .unwrap();
    let first_ack = acked.acknowledged_at.expect("acknowledged");
    assert_eq!(
        acked.acknowledged_by_display.as_deref(),
        Some("Inès Garnier")
    );
    let again = acknowledge_payment_alert(&app, failed_alert.id, None)
        .await
        .unwrap();
    assert_eq!(again.acknowledged_at, Some(first_ack));
    assert_eq!(
        again.acknowledged_by_display.as_deref(),
        Some("Inès Garnier")
    );
    let dashboard = get_admin_dashboard(&app, &ctx).await.unwrap();
    assert_eq!(dashboard.payment_alerts_open, 1);

    let err = acknowledge_payment_alert(&app, Uuid::now_v7(), Some(admin_id))
        .await
        .expect_err("unknown alert");
    assert!(matches!(err, GelyanError::NotFound { .. }), "{err:?}");

    // Alerts are append-only for gelyan_app and for the owner.
    assert_eq!(
        sqlstate_of(
            &app,
            "DELETE FROM payment_alerts WHERE id = $1",
            failed_alert.id
        )
        .await,
        "42501"
    );
    assert_eq!(
        sqlstate_of(
            &pool,
            "UPDATE payment_alerts SET reason = 'overpayment' WHERE id = $1",
            failed_alert.id
        )
        .await,
        "23514"
    );
    assert_eq!(
        sqlstate_of(
            &pool,
            "UPDATE payment_alerts SET acknowledged_at = now() WHERE id = $1",
            failed_alert.id
        )
        .await,
        "23514",
        "the first acknowledgement is final"
    );
}
