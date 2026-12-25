use std::str::FromStr;
use std::sync::Arc;

use gelyan_core::mail::core_mail_config_section_with_metadata;
use gelyan_core::mail::outbox::JOB_TYPE_EMAIL_DELIVER;
use gelyan_core::mail::service::{MailJobHandler, MailService};
use gelyan_core::mail::settings::{
    CONFIG_MAIL_SENDER_EMAIL, CONFIG_MAIL_TRANSPORT, MAIL_MODULE_ID,
};
use gelyan_core::{
    AdminOrderListFilter, AsyncWorker, ConfigService, ConfirmBankTransferInput, CreateAdminInput,
    LocalMediaStorage, MasterKey, PlaceOrderInput, RecordLateWireRefundInput,
    TransitionOrderAxesInput, WorkerConfig, WorkerStepOutcome, add_cart_item, add_order_comment,
    cancel_order, complete_admin_payment_refund, confirm_bank_transfer, create_admin_user,
    get_admin_order_detail, hold_order, install_test_catalog, list_admin_orders, place_order,
    record_late_bank_transfer_refund, transition_order_axes, unhold_order,
};
use gelyan_ext::{CaptureEmailTransport, EmailTransport, GelyanBuilder, MediaStorage};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{
    Address, CurrencyCode, FulfillmentStatus, GelyanError, Money, OrderStatus, PaymentStatus,
};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

/// Build a pool where EVERY connection runs `SET ROLE gelyan_app`, so the code under test is
/// exercised with the least-privilege runtime grants (`checkout-and-payment-state-machine.md §8`).
async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(16)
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

/// Mail dispatch handler wired to the capture transport in demo mode (zero external
/// connections), so workers under test can run the `email.deliver` jobs that
/// `place_order` enqueues atomically.
async fn capture_mail_handler(
    app: &PgPool,
    media: Option<Arc<dyn MediaStorage>>,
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

fn fr_addr() -> Address {
    Address {
        first_name: "Claire".to_owned(),
        last_name: "Moreau".to_owned(),
        company: None,
        street_line1: "8 Place Bellecour".to_owned(),
        street_line2: None,
        city: "Lyon".to_owned(),
        region: Some("Auvergne-Rhône-Alpes".to_owned()),
        postcode: "69002".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    }
}

async fn place_bank_order(pool: &PgPool, qty: i64) -> (Uuid, gelyan_core::PlaceOrderOutput) {
    let demo = install_test_catalog(pool).await.expect("install demo");
    let cart = add_cart_item(
        pool,
        None,
        None,
        demo.demo_product_id,
        Decimal::from(qty),
        json!({}),
    )
    .await
    .expect("add cart item");
    let provider = BankTransferProvider::demo();
    let placed = place_order(
        pool,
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
        &provider,
    )
    .await
    .expect("place order");
    (demo.demo_product_id, placed)
}

async fn create_test_admin(pool: &PgPool) -> Uuid {
    create_admin_user(
        pool,
        &CreateAdminInput {
            email: "ops.admin@gelyan.test".to_owned(),
            password: "StrongPassword!12345".to_owned(),
            first_name: "Ops".to_owned(),
            last_name: "Admin".to_owned(),
            role_code: "super_admin".to_owned(),
        },
    )
    .await
    .expect("create admin user")
    .id
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn admin_hold_unhold_orthogonal_fulfillment_and_audit_comments(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let (product_id, placed) = place_bank_order(&pool, 1).await;
    let admin_id = create_test_admin(&pool).await;

    // 1. Fulfillment never moves by hand in P0 (no shipments yet, review M2): 409 for any order.
    let illegal_ship = transition_order_axes(
        &pool,
        placed.order_id,
        &TransitionOrderAxesInput {
            order_status: None,
            fulfillment_status: Some(FulfillmentStatus::Shipped),
            comment: None,
            admin_id: Some(admin_id),
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(illegal_ship, GelyanError::Conflict { ref code, .. } if code == "fulfillment_requires_shipments"),
        "expected fulfillment_requires_shipments, got {illegal_ship:?}"
    );

    // 2. Hold unpaid pending -> on_hold, then Unhold -> deterministically restores `pending`!
    let held = hold_order(&pool, placed.order_id, Some("Fraud check"), Some(admin_id))
        .await
        .expect("hold unpaid");
    assert_eq!(held.order_status, OrderStatus::OnHold);

    let unheld = unhold_order(&pool, placed.order_id, Some("Cleared"), Some(admin_id))
        .await
        .expect("unhold unpaid");
    assert_eq!(unheld.order_status, OrderStatus::Pending);

    // 3. Confirm payment -> confirmed / paid, Hold -> on_hold, Unhold -> deterministically restores `confirmed`!
    let paid = confirm_bank_transfer(
        &pool,
        placed.order_id,
        &ConfirmBankTransferInput {
            received_amount: placed.grand_total,
            bank_reference: Some("VIR-LOTF-001".to_owned()),
            received_at: None,
            comment: None,
            admin_id: Some(admin_id),
        },
    )
    .await
    .expect("confirm wire");
    assert_eq!(paid.order_status, OrderStatus::Confirmed);
    assert_eq!(paid.payment_status, PaymentStatus::Paid);

    let held_paid = hold_order(
        &pool,
        placed.order_id,
        Some("Address check"),
        Some(admin_id),
    )
    .await
    .expect("hold paid");
    assert_eq!(held_paid.order_status, OrderStatus::OnHold);
    let unheld_paid = unhold_order(&pool, placed.order_id, None, Some(admin_id))
        .await
        .expect("unhold paid");
    assert_eq!(unheld_paid.order_status, OrderStatus::Confirmed);

    // 4. Even on a paid order, every manual fulfillment change is refused until P1.2 shipments,
    //    and stock / `qty_shipped` stay untouched (review M2).
    let reserved_before: Decimal = sqlx::query_scalar(
        "SELECT reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&pool)
    .await
    .expect("reserved_qty before");
    for target in [
        FulfillmentStatus::PartiallyShipped,
        FulfillmentStatus::Shipped,
        FulfillmentStatus::Delivered,
        FulfillmentStatus::Returned,
    ] {
        let err = transition_order_axes(
            &pool,
            placed.order_id,
            &TransitionOrderAxesInput {
                order_status: None,
                fulfillment_status: Some(target),
                comment: Some("Parcel dispatched".to_owned()),
                admin_id: Some(admin_id),
            },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, GelyanError::Conflict { ref code, .. } if code == "fulfillment_requires_shipments"),
            "expected fulfillment_requires_shipments for {target:?}, got {err:?}"
        );
    }
    let reserved_after: Decimal = sqlx::query_scalar(
        "SELECT reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&pool)
    .await
    .expect("reserved_qty after");
    assert_eq!(reserved_after, reserved_before);
    let shipped_units: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(qty_shipped), 0) FROM order_items WHERE order_id = $1",
    )
    .bind(placed.order_id)
    .fetch_one(&pool)
    .await
    .expect("qty_shipped");
    assert_eq!(shipped_units, Decimal::ZERO);

    // `completed` requires shipped goods, so it stays out of reach in P0.
    let early_complete = transition_order_axes(
        &pool,
        placed.order_id,
        &TransitionOrderAxesInput {
            order_status: Some(OrderStatus::Completed),
            fulfillment_status: None,
            comment: None,
            admin_id: Some(admin_id),
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(early_complete, GelyanError::Conflict { ref code, .. } if code == "invalid_order_transition"),
        "expected invalid_order_transition, got {early_complete:?}"
    );
    let after = get_admin_order_detail(&pool, placed.order_id)
        .await
        .expect("order detail");
    assert_eq!(after.order_status, OrderStatus::Confirmed);
    assert_eq!(after.fulfillment_status, FulfillmentStatus::Unfulfilled);

    // 5. Append internal audit comment with created_by_admin_id.
    let with_note = add_order_comment(
        &pool,
        placed.order_id,
        "Customer confirmed satisfaction",
        Some(admin_id),
    )
    .await
    .expect("add comment");
    let last = with_note.history.last().expect("last history entry");
    assert_eq!(
        last.comment.as_deref(),
        Some("Customer confirmed satisfaction")
    );
    assert_eq!(last.created_by_admin_id, Some(admin_id));

    // 6. Every outbox event written above (placed, held, unheld, paid…) has a worker route:
    //    draining the queue completes them all, none is retried or dead-lettered (review M1).
    let media_dir = std::env::temp_dir().join(format!("gelyan-order-worker-{}", Uuid::new_v4()));
    let media: Arc<dyn MediaStorage> = Arc::new(LocalMediaStorage::new(&media_dir));
    let registry = GelyanBuilder::new()
        .with_media_storage(media.clone())
        .build()
        .expect("registry");
    let worker = AsyncWorker::new(pool.clone(), WorkerConfig::default(), &registry)
        // `place_order` enqueues an `email.deliver` job in the same transaction (and the
        // sealed invoice another one); route them through the capture transport (demo
        // mode) so draining the queue completes them all.
        .with_handler(
            JOB_TYPE_EMAIL_DELIVER,
            capture_mail_handler(&pool, Some(media)).await,
        );
    let mut completed = Vec::new();
    loop {
        match worker.process_one().await.expect("worker step") {
            WorkerStepOutcome::Idle => break,
            WorkerStepOutcome::Completed { job_type, .. } => completed.push(job_type),
            other => panic!("order event job was not routed: {other:?}"),
        }
    }
    for expected in ["order.placed", "order.held", "order.unheld", "order.paid"] {
        assert!(
            completed.iter().any(|t| t == expected),
            "{expected} not processed; completed = {completed:?}"
        );
    }
    let stuck: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM async_jobs WHERE job_type LIKE 'order.%' AND status <> 'completed'",
    )
    .fetch_one(&pool)
    .await
    .expect("count stuck jobs");
    assert_eq!(stuck, 0);
    tokio::fs::remove_dir_all(media_dir)
        .await
        .expect("clean up test media");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn admin_cancel_unpaid_on_hold_releases_stock_and_late_wire_records_refund(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let (product_id, placed) = place_bank_order(&pool, 3).await;
    let admin_id = create_test_admin(&pool).await;

    // Place unpaid order on_hold, then cancel pre-invoice -> must release reserved_qty (3 -> 0).
    let held = hold_order(&pool, placed.order_id, Some("Review"), Some(admin_id))
        .await
        .expect("hold");
    assert_eq!(held.order_status, OrderStatus::OnHold);

    let canceled = cancel_order(
        &pool,
        placed.order_id,
        Some("Customer canceled while on hold"),
        Some(admin_id),
    )
    .await
    .expect("cancel unpaid on_hold order");
    assert_eq!(canceled.order_status, OrderStatus::Canceled);

    let reserved: Decimal = sqlx::query_scalar(
        "SELECT reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&pool)
    .await
    .expect("reserved qty");
    assert_eq!(reserved, Decimal::ZERO);

    // Record late wire received after cancellation (`§5.2.5`): order MUST stay `canceled`, stock untouched!
    let with_refund = record_late_bank_transfer_refund(
        &pool,
        placed.order_id,
        &RecordLateWireRefundInput {
            received_amount: Money::new(
                Decimal::from_str("269.70").expect("dec"),
                CurrencyCode::EUR,
            ),
            bank_reference: Some("VIR-LATE-DAY8".to_owned()),
            comment: Some("Wire received on Day 8; scheduling return transfer".to_owned()),
            admin_id: Some(admin_id),
        },
    )
    .await
    .expect("record late wire refund");
    assert_eq!(with_refund.order_status, OrderStatus::Canceled);
    assert!(with_refund.has_payment_anomaly);
    assert_eq!(with_refund.refunds.len(), 1);
    assert!(with_refund.refunds[0].credit_memo_id.is_none());
    assert_eq!(
        with_refund.refunds[0].status,
        gelyan_types::PaymentRefundStatus::Pending
    );

    // `C4`: replaying the SAME bank reference is idempotent (409), never a duplicate refund row.
    let replay_err = record_late_bank_transfer_refund(
        &pool,
        placed.order_id,
        &RecordLateWireRefundInput {
            received_amount: Money::new(
                Decimal::from_str("269.70").expect("dec"),
                CurrencyCode::EUR,
            ),
            bank_reference: Some("VIR-LATE-DAY8".to_owned()),
            comment: None,
            admin_id: Some(admin_id),
        },
    )
    .await
    .expect_err("duplicate late wire must be rejected");
    assert!(matches!(
        replay_err,
        GelyanError::Conflict { ref code, .. } if code == "late_wire_already_recorded"
    ));
    // `C4`: a late wire without bank reference cannot be recorded idempotently -> 422.
    let missing_ref_err = record_late_bank_transfer_refund(
        &pool,
        placed.order_id,
        &RecordLateWireRefundInput {
            received_amount: Money::new(
                Decimal::from_str("269.70").expect("dec"),
                CurrencyCode::EUR,
            ),
            bank_reference: Some("   ".to_owned()),
            comment: None,
            admin_id: Some(admin_id),
        },
    )
    .await
    .expect_err("missing bank reference must be rejected");
    assert!(matches!(missing_ref_err, GelyanError::Validation { .. }));
    let refund_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM payment_refunds pr JOIN order_payments op ON op.id = pr.order_payment_id WHERE op.order_id = $1",
    )
    .bind(placed.order_id)
    .fetch_one(&pool)
    .await
    .expect("count refunds");
    assert_eq!(refund_rows, 1);

    // Verify Admin list surfaces `has_payment_anomaly = true`.
    let (orders, _) = list_admin_orders(&pool, &AdminOrderListFilter::default())
        .await
        .expect("list orders");
    let listed = orders
        .iter()
        .find(|o| o.id == placed.order_id)
        .expect("order in list");
    assert!(listed.has_payment_anomaly);

    // Mark refund succeeded from Admin.
    let refund_id = with_refund.refunds[0].id;
    let completed = complete_admin_payment_refund(
        &pool,
        refund_id,
        Some("SEPA-RET-001"),
        Some("Returned via SEPA wire"),
        Some(admin_id),
    )
    .await
    .expect("complete refund");
    assert_eq!(
        completed.refunds[0].status,
        gelyan_types::PaymentRefundStatus::Succeeded
    );
    assert_eq!(
        completed.refunds[0].provider_refund_id.as_deref(),
        Some("SEPA-RET-001")
    );

    // `M12`: a concurrent double-click settles exactly once (one audit entry, idempotent replay).
    let (a, b) = tokio::join!(
        complete_admin_payment_refund(&pool, refund_id, None, Some("Double click"), Some(admin_id)),
        complete_admin_payment_refund(&pool, refund_id, None, Some("Double click"), Some(admin_id)),
    );
    a.expect("first replay");
    b.expect("second replay");
    let settled_entries: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM order_status_history WHERE order_id = $1 AND (comment = 'Returned via SEPA wire' OR comment = 'Double click')",
    )
    .bind(placed.order_id)
    .fetch_one(&pool)
    .await
    .expect("count settlement history");
    assert_eq!(settled_entries, 1);

    // Stock remains 0 (untouched).
    let detail_again = get_admin_order_detail(&pool, placed.order_id)
        .await
        .expect("get detail");
    assert_eq!(detail_again.order_status, OrderStatus::Canceled);
    let reserved_after: Decimal = sqlx::query_scalar(
        "SELECT reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&pool)
    .await
    .expect("reserved after");
    assert_eq!(reserved_after, Decimal::ZERO);
}
