//! Sprint P1.2a — Shipments, Immutable Invoices, Credit Memos, Refunds & SQL Guards
//! Verification Matrix T1–T6 (`docs/specs/invoicing-and-credit-memos.md §11`).

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use gelyan_core::{
    AsyncWorker, ConfirmBankTransferInput, ConfirmPaymentRefundInput, CreateAdminInput,
    CreateCreditMemoInput, CreateShipmentInput, CreditMemoAdjustmentInput, CreditMemoItemInput,
    IssueInvoiceInput, JOB_TYPE_PAYMENT_EXECUTE_REFUND, PaymentExecuteRefundHandler,
    PlaceOrderInput, RefundMode, ShipmentItemInput, ShipmentStatus, ShipmentTrackInput,
    TaxBreakdownInputEntry, TransitionShipmentInput, WorkerConfig, WorkerStepOutcome,
    add_cart_item, add_shipment_track, build_tax_breakdown, confirm_bank_transfer,
    confirm_payment_refund, create_admin_user, create_credit_memo, create_shipment,
    delete_shipment_track, get_admin_order_detail, install_demo_data, issue_invoice,
    list_order_credit_memos, list_order_invoices, list_order_shipments, place_order,
    prorate_line_amounts, transition_shipment,
};
use gelyan_ext::{
    GelyanBuilder, PaymentInitiationContext, PaymentInitiationResult, PaymentProvider,
    PaymentRefundContext, PaymentRefundResult,
};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{
    Address, CurrencyCode, FulfillmentStatus, GelyanError, Money, OrderNextAction, OrderStatus,
    PaymentStatus, calendar_year_in_timezone, round_currency,
};
use proptest::prelude::*;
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
        first_name: "Camille".to_owned(),
        last_name: "Dupont".to_owned(),
        company: None,
        street_line1: "14 Rue de Rivoli".to_owned(),
        street_line2: None,
        city: "Paris".to_owned(),
        region: None,
        postcode: "75004".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    }
}

async fn create_test_admin(pool: &PgPool) -> Uuid {
    create_admin_user(
        pool,
        &CreateAdminInput {
            email: format!("admin-{}@example.test", Uuid::now_v7()),
            password: "StrongPassword123!".to_owned(),
            first_name: "Admin".to_owned(),
            last_name: "Test".to_owned(),
            role_code: "super_admin".to_owned(),
        },
    )
    .await
    .expect("create admin")
    .id
}

async fn find_first_physical_product_with_stock(pool: &PgPool) -> Uuid {
    sqlx::query_scalar(
        r#"
        SELECT p.id
        FROM products p
        JOIN inventory_items ii ON ii.product_id = p.id
        WHERE p.status = 'active'
          AND p.product_type = 'simple'
          AND ii.quantity - ii.reserved_qty >= 10
        ORDER BY p.id ASC
        LIMIT 1
        "#,
    )
    .fetch_one(pool)
    .await
    .expect("physical product with stock")
}

async fn place_and_pay_bank_order(
    app: &PgPool,
    admin_id: Uuid,
    items: &[(Uuid, Decimal)],
) -> gelyan_core::AdminOrderDetail {
    let mut cart_token: Option<String> = None;
    let mut last_total = Money::new(Decimal::ZERO, CurrencyCode::EUR);
    for (product_id, qty) in items {
        let out = add_cart_item(
            app,
            cart_token.as_deref(),
            None,
            *product_id,
            *qty,
            json!({}),
        )
        .await
        .expect("add cart item");
        cart_token = out.cart_token.or(cart_token);
        last_total = out.cart.grand_total;
    }

    let placed = place_order(
        app,
        &PlaceOrderInput {
            cart_token: cart_token.expect("cart token"),
            customer_email: "camille@example.test".to_owned(),
            customer_first_name: "Camille".to_owned(),
            customer_last_name: "Dupont".to_owned(),
            billing_address: fr_addr(),
            shipping_address: Some(fr_addr()),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: last_total,
        },
        &BankTransferProvider::demo(),
    )
    .await
    .expect("place order");

    confirm_bank_transfer(
        app,
        placed.order_id,
        &ConfirmBankTransferInput {
            received_amount: placed.grand_total,
            bank_reference: Some(format!("VIR-{}", placed.order_number)),
            received_at: None,
            comment: Some("Paid in test".to_owned()),
            admin_id: Some(admin_id),
        },
    )
    .await
    .expect("confirm bank transfer")
}

// ============================================================================
// T1 — PostgreSQL Immutability Triggers & Role Revocations under `gelyan_app`
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn t1_accounting_immutability_under_gelyan_app(migrator: PgPool) {
    let _demo = install_demo_data(&migrator).await.expect("install demo");
    let app = connect_as_gelyan_app(&migrator).await;
    let admin_id = create_test_admin(&migrator).await;
    let product_id = find_first_physical_product_with_stock(&app).await;

    let order = place_and_pay_bank_order(&app, admin_id, &[(product_id, Decimal::from(2))]).await;
    let invoices = list_order_invoices(&app, order.id)
        .await
        .expect("list invoices");
    assert_eq!(
        invoices.len(),
        1,
        "auto_invoice_on_payment=true must issue 1 invoice on payment confirmation"
    );
    let inv = &invoices[0];
    assert_eq!(inv.grand_total, order.grand_total.amount);

    // 1. UPDATE accounting column on invoices -> rejected.
    let err = sqlx::query("UPDATE invoices SET grand_total = grand_total + 1 WHERE id = $1")
        .bind(inv.id)
        .execute(&app)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("immutable"),
        "expected immutability error, got: {err}"
    );

    // 2. DELETE on invoices -> rejected (permission denied or trigger).
    assert!(
        sqlx::query("DELETE FROM invoices WHERE id = $1")
            .bind(inv.id)
            .execute(&app)
            .await
            .is_err()
    );

    // 3. TRUNCATE on invoices -> rejected.
    assert!(
        sqlx::query("TRUNCATE invoices")
            .execute(&app)
            .await
            .is_err()
    );

    // 4. Post-commit INSERT into invoice_items -> rejected by created_xid + issued_at lock.
    let err = sqlx::query(
        r#"
        INSERT INTO invoice_items (
            invoice_id, order_item_id, sku, product_name, qty,
            unit_price_excl_tax, tax_rate, vat_category_code,
            row_tax_amount, row_discount_amount, row_total_excl_tax, row_total_incl_tax
        )
        VALUES ($1, $2, 'FORGED', 'Forged', 1, 10, 20, 'S', 2, 0, 10, 12)
        "#,
    )
    .bind(inv.id)
    .bind(order.items[0].id)
    .execute(&app)
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("already-issued"),
        "expected same-tx line lock error, got: {err}"
    );

    // 5. UPDATE / DELETE on invoice_items -> rejected.
    assert!(
        sqlx::query("UPDATE invoice_items SET qty = 99 WHERE invoice_id = $1")
            .bind(inv.id)
            .execute(&app)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM invoice_items WHERE invoice_id = $1")
            .bind(inv.id)
            .execute(&app)
            .await
            .is_err()
    );

    // 6. Empty invoice COMMIT -> rejected by deferred constraint trigger.
    {
        let mut tx = app.begin().await.expect("begin");
        sqlx::query(
            r#"
            INSERT INTO invoices (
                invoice_number, legal_entity_id, order_id, currency_code,
                seller_snapshot, buyer_snapshot, tax_breakdown_snapshot,
                subtotal_excl_tax, discount_amount, shipping_excl_tax, shipping_tax_amount,
                tax_amount, rounding_amount, grand_total, retention_until
            )
            VALUES ('INV-EMPTY-1', $1, $2, 'EUR', '{}'::jsonb, '{}'::jsonb, '[]'::jsonb,
                    0, 0, 0, 0, 0, 0, 0, now() + interval '11 years')
            "#,
        )
        .bind(inv.legal_entity_id)
        .bind(order.id)
        .execute(&mut *tx)
        .await
        .expect("insert empty header before commit");
        let commit_err = tx.commit().await.unwrap_err();
        assert!(
            commit_err
                .to_string()
                .contains("at least one invoice_items"),
            "expected empty invoice error on commit, got: {commit_err}"
        );
    }

    // 7. Mismatched totals COMMIT -> rejected by deferred constraint trigger.
    {
        let mut tx = app.begin().await.expect("begin");
        let bad_inv_id: Uuid = sqlx::query_scalar(
            r#"
            INSERT INTO invoices (
                invoice_number, legal_entity_id, order_id, currency_code,
                seller_snapshot, buyer_snapshot, tax_breakdown_snapshot,
                subtotal_excl_tax, discount_amount, shipping_excl_tax, shipping_tax_amount,
                tax_amount, rounding_amount, grand_total, retention_until
            )
            VALUES ('INV-BAD-1', $1, $2, 'EUR', '{}'::jsonb, '{}'::jsonb, '[]'::jsonb,
                    99, 0, 0, 0, 2, 0, 101, now() + interval '11 years')
            RETURNING id
            "#,
        )
        .bind(inv.legal_entity_id)
        .bind(order.id)
        .fetch_one(&mut *tx)
        .await
        .expect("insert mismatched header");

        sqlx::query(
            r#"
            INSERT INTO invoice_items (
                invoice_id, order_item_id, sku, product_name, qty,
                unit_price_excl_tax, tax_rate, vat_category_code,
                row_tax_amount, row_discount_amount, row_total_excl_tax, row_total_incl_tax
            )
            VALUES ($1, $2, 'SKU-1', 'Item', 1, 10, 20, 'S', 2, 0, 10, 12)
            "#,
        )
        .bind(bad_inv_id)
        .bind(order.items[0].id)
        .execute(&mut *tx)
        .await
        .expect("insert line");

        let commit_err = tx.commit().await.unwrap_err();
        assert!(
            commit_err.to_string().contains("does not match"),
            "expected total mismatch error on commit, got: {commit_err}"
        );
    }

    // 8. One-way pdf_storage_key + pdf_sha256 seal: first seal succeeds, second overwrite rejected.
    let sha = "a".repeat(64);
    sqlx::query("UPDATE invoices SET pdf_storage_key = $2, pdf_sha256 = $3 WHERE id = $1")
        .bind(inv.id)
        .bind("accounting/test/INV-1.pdf")
        .bind(&sha)
        .execute(&app)
        .await
        .expect("first PDF seal must succeed");

    let second_seal_err = sqlx::query(
        "UPDATE invoices SET pdf_storage_key = 'accounting/test/INV-2.pdf', pdf_sha256 = $2 WHERE id = $1",
    )
    .bind(inv.id)
    .bind("b".repeat(64))
    .execute(&app)
    .await
    .unwrap_err();
    assert!(
        second_seal_err
            .to_string()
            .contains("immutable once generated"),
        "expected immutable PDF error, got: {second_seal_err}"
    );
}

// ============================================================================
// T2 — Statutory Retention (Fiscal Year-End + 10y, Deferred Delivery) & GDPR
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn t2_retention_and_gdpr_anonymization(migrator: PgPool) {
    let _demo = install_demo_data(&migrator).await.expect("install demo");
    let app = connect_as_gelyan_app(&migrator).await;
    let admin_id = create_test_admin(&migrator).await;
    let product_id = find_first_physical_product_with_stock(&app).await;

    let order = place_and_pay_bank_order(&app, admin_id, &[(product_id, Decimal::ONE)]).await;
    let invoices = list_order_invoices(&app, order.id).await.expect("invoices");
    let inv = &invoices[0];

    // Verify retention_until >= issued_at + 10 years (fiscal year-end + 10y).
    assert!(
        inv.retention_until >= inv.issued_at + Duration::days(3650),
        "invoice retention_until must be at least 10 years from fiscal year-end"
    );

    // Anonymization BEFORE retention_until must be rejected on invoices.
    let early_err = sqlx::query(
        r#"
        UPDATE invoices
        SET anonymized_at = now(),
            buyer_snapshot = '{"anonymized": true}'::jsonb
        WHERE id = $1
        "#,
    )
    .bind(inv.id)
    .execute(&app)
    .await
    .unwrap_err();
    assert!(
        early_err.to_string().contains("retention_until"),
        "expected retention_until error, got: {early_err}"
    );

    // Create shipment and record delivery -> extends orders.retention_until when delivered_at + 10y > current.
    let shipment = create_shipment(
        &app,
        order.id,
        &CreateShipmentInput {
            items: None,
            source_code: None,
            carrier_code: None,
            method_code: None,
            mark_as_shipped: true,
            tracks: Vec::new(),
            comment: None,
            actor_admin_id: Some(admin_id),
            actor_name: Some("Admin Test".to_owned()),
        },
    )
    .await
    .expect("create shipment");

    // Simulate a deferred delivery far in the future via migrator to verify trg_shipments_extend_order_retention.
    let future_delivery = OffsetDateTime::now_utc() + Duration::days(400);
    sqlx::query("UPDATE shipments SET status = 'delivered', delivered_at = $2 WHERE id = $1")
        .bind(shipment.id)
        .bind(future_delivery)
        .execute(&migrator)
        .await
        .expect("set delivered_at");

    let extended_retention: OffsetDateTime =
        sqlx::query_scalar("SELECT retention_until FROM orders WHERE id = $1")
            .bind(order.id)
            .fetch_one(&app)
            .await
            .expect("retention_until");
    assert!(
        extended_retention >= future_delivery + Duration::days(3650),
        "trg_shipments_extend_order_retention must extend orders.retention_until to delivered_at + 10y"
    );

    // Simulate post-retention expiry (via migrator disabling trigger briefly to backdate retention_until)
    // and verify atomic GDPR anonymization scrubs shipments.shipping_address_snapshot & pickup_point_snapshot.
    sqlx::query("ALTER TABLE orders DISABLE TRIGGER trg_orders_retention_guard")
        .execute(&migrator)
        .await
        .expect("disable order guard");
    sqlx::query("ALTER TABLE orders DROP CONSTRAINT orders_check")
        .execute(&migrator)
        .await
        .expect("drop check");
    sqlx::query("UPDATE orders SET retention_until = now() - interval '1 day' WHERE id = $1")
        .bind(order.id)
        .execute(&migrator)
        .await
        .expect("backdate order retention");
    sqlx::query("ALTER TABLE orders ENABLE TRIGGER trg_orders_retention_guard")
        .execute(&migrator)
        .await
        .expect("re-enable order guard");

    sqlx::query(
        r#"
        UPDATE orders
        SET anonymized_at = now(),
            contract_snapshot = '{"anonymized": true}'::jsonb,
            customer_email = 'anonymized@invalid',
            customer_first_name = 'ANONYMIZED',
            customer_last_name = 'ANONYMIZED',
            billing_address_snapshot = '{"anonymized": true}'::jsonb,
            shipping_address_snapshot = '{"anonymized": true}'::jsonb,
            pickup_point_snapshot = NULL,
            buyer_company_name = NULL,
            buyer_siren = NULL,
            buyer_vat_number = NULL,
            tracking_token_hash = NULL,
            extension_data = '{}'::jsonb
        WHERE id = $1
        "#,
    )
    .bind(order.id)
    .execute(&app)
    .await
    .expect("post-retention order anonymization must succeed");

    let scrubbed_addr: serde_json::Value =
        sqlx::query_scalar("SELECT shipping_address_snapshot FROM shipments WHERE id = $1")
            .bind(shipment.id)
            .fetch_one(&app)
            .await
            .expect("shipment addr");
    assert_eq!(scrubbed_addr, json!({"anonymized": true}));
}

// ============================================================================
// T3 — Concurrent Gapless Sequences, Jan-1 Rollover & Deadlock-Free Shipments
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn t3_concurrency_gapless_sequences_and_rollover(migrator: PgPool) {
    let _demo = install_demo_data(&migrator).await.expect("install demo");
    let app = connect_as_gelyan_app(&migrator).await;
    let admin_id = create_test_admin(&migrator).await;

    // Disable auto_invoice_on_payment globally so we can issue invoices concurrently on demand.
    sqlx::query(
        r#"
        INSERT INTO config_values (scope_type, scope_id, module_id, path, value_json)
        VALUES ('global', NULL, 'core_sales_invoicing', 'auto_invoice_on_payment', 'false'::jsonb)
        "#,
    )
    .execute(&app)
    .await
    .expect("disable auto invoice");

    // Pick 2 distinct physical products with plenty of stock.
    let products: Vec<Uuid> = sqlx::query_scalar(
        r#"
        SELECT p.id
        FROM products p
        JOIN inventory_items ii ON ii.product_id = p.id
        WHERE p.status = 'active' AND p.product_type = 'simple'
          AND ii.quantity - ii.reserved_qty >= 10
        ORDER BY p.id ASC
        LIMIT 2
        "#,
    )
    .fetch_all(&app)
    .await
    .expect("2 physical products");
    assert_eq!(products.len(), 2);

    let o1 = place_and_pay_bank_order(
        &app,
        admin_id,
        &[
            (products[0], Decimal::from(2)),
            (products[1], Decimal::from(2)),
        ],
    )
    .await;
    let o2 = place_and_pay_bank_order(
        &app,
        admin_id,
        &[
            (products[1], Decimal::from(2)),
            (products[0], Decimal::from(2)),
        ],
    )
    .await;
    let o3 = place_and_pay_bank_order(&app, admin_id, &[(products[0], Decimal::ONE)]).await;

    // 1. Verify next_action == IssueInvoice when auto_invoice_on_payment = false.
    let o1_refreshed = get_admin_order_detail(&app, o1.id)
        .await
        .expect("o1 detail");
    assert_eq!(o1_refreshed.next_action, OrderNextAction::IssueInvoice);

    // 2. Concurrent invoice issuances produce gapless sequential numbers 1, 2, 3.
    let inv_default = IssueInvoiceInput::default();
    let (r1, r2, r3) = tokio::join!(
        issue_invoice(&app, o1.id, &inv_default),
        issue_invoice(&app, o2.id, &inv_default),
        issue_invoice(&app, o3.id, &inv_default),
    );
    let mut nums = vec![
        r1.expect("inv 1").invoice_number,
        r2.expect("inv 2").invoice_number,
        r3.expect("inv 3").invoice_number,
    ];
    nums.sort();
    assert!(nums[0].ends_with("-000001"), "got {:?}", nums);
    assert!(nums[1].ends_with("-000002"), "got {:?}", nums);
    assert!(nums[2].ends_with("-000003"), "got {:?}", nums);

    // 3. Invalid issuance (already fully invoiced) rolls back without consuming sequence 4.
    let err = issue_invoice(&app, o3.id, &IssueInvoiceInput::default())
        .await
        .unwrap_err();
    assert!(
        matches!(err, GelyanError::Conflict { ref code, .. } if code == "order_not_invoiceable")
    );

    let o4 = place_and_pay_bank_order(&app, admin_id, &[(products[0], Decimal::ONE)]).await;
    let inv4 = issue_invoice(&app, o4.id, &IssueInvoiceInput::default())
        .await
        .expect("inv 4");
    assert!(
        inv4.invoice_number.ends_with("-000004"),
        "expected gapless 000004, got {}",
        inv4.invoice_number
    );

    // 4. Jan-1 Europe/Paris rollover: 2026-12-31T23:30:00Z is 2027-01-01T00:30:00+01:00 in Europe/Paris.
    let rollover_ts = OffsetDateTime::from_unix_timestamp(1_798_759_800).expect("ts"); // 2026-12-31T23:30:00Z
    assert_eq!(
        calendar_year_in_timezone(rollover_ts, "Europe/Paris").expect("paris year"),
        2027
    );

    // 5. Concurrent shipments on overlapping products in opposite order -> zero deadlocks!
    let ship_in_1 = CreateShipmentInput {
        items: Some(vec![
            ShipmentItemInput {
                order_item_id: o1.items[0].id,
                qty: Decimal::ONE,
            },
            ShipmentItemInput {
                order_item_id: o1.items[1].id,
                qty: Decimal::ONE,
            },
        ]),
        source_code: None,
        carrier_code: None,
        method_code: None,
        mark_as_shipped: false,
        tracks: Vec::new(),
        comment: None,
        actor_admin_id: Some(admin_id),
        actor_name: None,
    };
    let ship_in_2 = CreateShipmentInput {
        items: Some(vec![
            ShipmentItemInput {
                order_item_id: o2.items[1].id,
                qty: Decimal::ONE,
            },
            ShipmentItemInput {
                order_item_id: o2.items[0].id,
                qty: Decimal::ONE,
            },
        ]),
        source_code: None,
        carrier_code: None,
        method_code: None,
        mark_as_shipped: false,
        tracks: Vec::new(),
        comment: None,
        actor_admin_id: Some(admin_id),
        actor_name: None,
    };
    let (s1, s2) = tokio::join!(
        create_shipment(&app, o1.id, &ship_in_1),
        create_shipment(&app, o2.id, &ship_in_2),
    );
    s1.expect("shipment 1");
    s2.expect("shipment 2");
}

// ============================================================================
// T4 — Shipments Lifecycle, Stock Restoration & 100% Virtual Order Auto-Delivery
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn t4_shipments_lifecycle_and_virtual_orders(migrator: PgPool) {
    let _demo = install_demo_data(&migrator).await.expect("install demo");
    let app = connect_as_gelyan_app(&migrator).await;
    let admin_id = create_test_admin(&migrator).await;
    let product_id = find_first_physical_product_with_stock(&app).await;

    let initial_stock: (Decimal, Decimal) = sqlx::query_as(
        "SELECT quantity, reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&app)
    .await
    .expect("initial stock");

    let order = place_and_pay_bank_order(&app, admin_id, &[(product_id, Decimal::from(3))]).await;
    assert_eq!(order.fulfillment_status, FulfillmentStatus::Unfulfilled);
    assert_eq!(order.next_action, OrderNextAction::PrepareShipment);

    // 1. Partial shipment (1 of 3) -> partially_shipped; stock quantity & reserved_qty decrease by 1.
    let s1 = create_shipment(
        &app,
        order.id,
        &CreateShipmentInput {
            items: Some(vec![ShipmentItemInput {
                order_item_id: order.items[0].id,
                qty: Decimal::ONE,
            }]),
            source_code: None,
            carrier_code: Some("colissimo".to_owned()),
            method_code: Some("home".to_owned()),
            mark_as_shipped: false,
            tracks: Vec::new(),
            comment: None,
            actor_admin_id: Some(admin_id),
            actor_name: Some("Admin".to_owned()),
        },
    )
    .await
    .expect("partial shipment 1");
    assert_eq!(s1.status, ShipmentStatus::Created);

    let after_s1 = get_admin_order_detail(&app, order.id)
        .await
        .expect("detail");
    assert_eq!(
        after_s1.fulfillment_status,
        FulfillmentStatus::PartiallyShipped
    );

    let stock_after_s1: (Decimal, Decimal) = sqlx::query_as(
        "SELECT quantity, reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&app)
    .await
    .expect("stock after s1");
    assert_eq!(stock_after_s1.0, initial_stock.0 - Decimal::ONE);
    assert_eq!(stock_after_s1.1, initial_stock.1 + Decimal::from(2));

    // 2. Cancel s1 while `created` -> restores quantity & reserved_qty, fulfillment returns to unfulfilled.
    let s1_canceled = transition_shipment(
        &app,
        s1.id,
        &TransitionShipmentInput {
            status: ShipmentStatus::Canceled,
            delivered_at: None,
            comment: Some("Wrong label".to_owned()),
            actor_admin_id: Some(admin_id),
            actor_name: None,
        },
    )
    .await
    .expect("cancel s1");
    assert_eq!(s1_canceled.status, ShipmentStatus::Canceled);

    let stock_after_cancel: (Decimal, Decimal) = sqlx::query_as(
        "SELECT quantity, reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&app)
    .await
    .expect("stock after cancel");
    assert_eq!(stock_after_cancel.0, initial_stock.0);
    assert_eq!(stock_after_cancel.1, initial_stock.1 + Decimal::from(3));

    let after_cancel = get_admin_order_detail(&app, order.id)
        .await
        .expect("detail");
    assert_eq!(
        after_cancel.fulfillment_status,
        FulfillmentStatus::Unfulfilled
    );

    // 3. Ship 1 then remaining 2, add/delete track, mark both delivered -> order becomes completed.
    let s2 = create_shipment(
        &app,
        order.id,
        &CreateShipmentInput {
            items: Some(vec![ShipmentItemInput {
                order_item_id: order.items[0].id,
                qty: Decimal::ONE,
            }]),
            source_code: None,
            carrier_code: None,
            method_code: None,
            mark_as_shipped: true,
            tracks: Vec::new(),
            comment: None,
            actor_admin_id: Some(admin_id),
            actor_name: None,
        },
    )
    .await
    .expect("s2");
    let track = add_shipment_track(
        &app,
        s2.id,
        &ShipmentTrackInput {
            carrier_code: "colissimo".to_owned(),
            tracking_number: "6A12345678901".to_owned(),
            tracking_url: Some("https://track.example/6A12345678901".to_owned()),
        },
    )
    .await
    .expect("add track");
    delete_shipment_track(&app, s2.id, track.id)
        .await
        .expect("delete track");

    let s3 = create_shipment(
        &app,
        order.id,
        &CreateShipmentInput {
            items: None, // remaining 2
            source_code: None,
            carrier_code: None,
            method_code: None,
            mark_as_shipped: true,
            tracks: Vec::new(),
            comment: None,
            actor_admin_id: Some(admin_id),
            actor_name: None,
        },
    )
    .await
    .expect("s3");
    let after_s3 = get_admin_order_detail(&app, order.id)
        .await
        .expect("detail");
    assert_eq!(after_s3.fulfillment_status, FulfillmentStatus::Shipped);

    transition_shipment(
        &app,
        s2.id,
        &TransitionShipmentInput {
            status: ShipmentStatus::Delivered,
            delivered_at: None,
            comment: None,
            actor_admin_id: Some(admin_id),
            actor_name: None,
        },
    )
    .await
    .expect("deliver s2");
    transition_shipment(
        &app,
        s3.id,
        &TransitionShipmentInput {
            status: ShipmentStatus::Delivered,
            delivered_at: None,
            comment: None,
            actor_admin_id: Some(admin_id),
            actor_name: None,
        },
    )
    .await
    .expect("deliver s3");

    let final_order = get_admin_order_detail(&app, order.id)
        .await
        .expect("detail");
    assert_eq!(final_order.fulfillment_status, FulfillmentStatus::Delivered);
    assert_eq!(final_order.order_status, OrderStatus::Completed);
    assert_eq!(
        list_order_shipments(&app, order.id)
            .await
            .expect("list")
            .len(),
        3
    );

    // 4. 100% virtual order auto-reaches `delivered` on payment; attempting to ship returns 422.
    let virtual_product: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM products WHERE status = 'active' AND product_type = 'virtual' LIMIT 1",
    )
    .fetch_optional(&app)
    .await
    .expect("virtual product");

    if let Some(vp_id) = virtual_product {
        let cart = add_cart_item(&app, None, None, vp_id, Decimal::ONE, json!({}))
            .await
            .expect("add virtual cart");
        let placed = place_order(
            &app,
            &PlaceOrderInput {
                cart_token: cart.cart_token.expect("token"),
                customer_email: "virtual@example.test".to_owned(),
                customer_first_name: "Camille".to_owned(),
                customer_last_name: "Virtuel".to_owned(),
                billing_address: fr_addr(),
                shipping_address: None,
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
        .expect("place virtual order");

        let paid_virtual = confirm_bank_transfer(
            &app,
            placed.order_id,
            &ConfirmBankTransferInput {
                received_amount: placed.grand_total,
                bank_reference: Some("VIR-VIRTUAL-1".to_owned()),
                received_at: None,
                comment: None,
                admin_id: Some(admin_id),
            },
        )
        .await
        .expect("confirm virtual payment");

        assert_eq!(
            paid_virtual.fulfillment_status,
            FulfillmentStatus::Delivered
        );

        let ship_err = create_shipment(
            &app,
            paid_virtual.id,
            &CreateShipmentInput {
                items: Some(vec![ShipmentItemInput {
                    order_item_id: paid_virtual.items[0].id,
                    qty: Decimal::ONE,
                }]),
                source_code: None,
                carrier_code: None,
                method_code: None,
                mark_as_shipped: false,
                tracks: Vec::new(),
                comment: None,
                actor_admin_id: Some(admin_id),
                actor_name: None,
            },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(ship_err, GelyanError::Validation { ref code, .. } if code == "virtual_item_not_shippable"),
            "expected 422 virtual_item_not_shippable, got: {ship_err:?}"
        );
    }
}

// ============================================================================
// T5 — Credit Memos, Restock, Offline Confirmation & Online PSP Refund Worker
// ============================================================================

struct MockOnlinePaymentProvider {
    recorded_idempotency_keys: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl PaymentProvider for MockOnlinePaymentProvider {
    fn code(&self) -> &'static str {
        "stripe"
    }

    fn title(&self) -> &str {
        "Mock Stripe"
    }

    fn order_expiration_seconds(&self) -> i64 {
        2400
    }

    fn supports_online_refund(&self) -> bool {
        true
    }

    async fn execute_refund(
        &self,
        ctx: &PaymentRefundContext,
    ) -> Result<PaymentRefundResult, GelyanError> {
        self.recorded_idempotency_keys
            .lock()
            .expect("lock")
            .push(ctx.idempotency_key.clone());
        Ok(PaymentRefundResult {
            provider_refund_id: format!("re_mock_{}", ctx.payment_refund_id.simple()),
            status: Some("succeeded".to_owned()),
            metadata: json!({ "mock": true }),
        })
    }

    async fn initiate_payment(
        &self,
        _ctx: &PaymentInitiationContext,
    ) -> Result<PaymentInitiationResult, GelyanError> {
        Ok(PaymentInitiationResult {
            provider_transaction_id: Some(format!("cs_mock_{}", Uuid::now_v7().simple())),
            redirect_url: Some("https://checkout.stripe.test/mock".to_owned()),
            bank_transfer_instructions: None,
            metadata: json!({}),
        })
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn t5_credit_memos_restock_and_online_offline_refunds(migrator: PgPool) {
    let _demo = install_demo_data(&migrator).await.expect("install demo");
    let app = connect_as_gelyan_app(&migrator).await;
    let admin_id = create_test_admin(&migrator).await;
    let product_id = find_first_physical_product_with_stock(&app).await;

    let recorded_keys = Arc::new(Mutex::new(Vec::new()));
    let registry = Arc::new(
        GelyanBuilder::new()
            .register_payment_provider(Arc::new(BankTransferProvider::demo()))
            .register_payment_provider(Arc::new(MockOnlinePaymentProvider {
                recorded_idempotency_keys: Arc::clone(&recorded_keys),
            }))
            .build()
            .expect("registry"),
    );

    // Part A: Bank Transfer order -> offline credit memo with return_to_stock & adjustment.
    let order = place_and_pay_bank_order(&app, admin_id, &[(product_id, Decimal::from(2))]).await;
    let inv = &list_order_invoices(&app, order.id).await.expect("invoices")[0];

    // Online refund on bank_transfer must be rejected with 422 online_refund_not_supported.
    let online_err = create_credit_memo(
        &app,
        &registry,
        order.id,
        &CreateCreditMemoInput {
            invoice_id: inv.id,
            items: vec![CreditMemoItemInput {
                order_item_id: order.items[0].id,
                qty: Decimal::ONE,
                return_to_stock: false,
            }],
            shipping_refund_excl_tax: Decimal::ZERO,
            adjustment: None,
            refund_mode: RefundMode::Online,
            mark_offline_settled: false,
            bank_reference: None,
            reason: None,
            actor_admin_id: Some(admin_id),
            actor_name: None,
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(online_err, GelyanError::Validation { ref code, .. } if code == "online_refund_not_supported")
    );

    let qty_before_restock: Decimal = sqlx::query_scalar(
        "SELECT quantity FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&app)
    .await
    .expect("qty before");

    // Partial credit memo (1 of 2, return_to_stock=true, negative adjustment -2.00 HT, offline pending).
    let cm = create_credit_memo(
        &app,
        &registry,
        order.id,
        &CreateCreditMemoInput {
            invoice_id: inv.id,
            items: vec![CreditMemoItemInput {
                order_item_id: order.items[0].id,
                qty: Decimal::ONE,
                return_to_stock: true,
            }],
            shipping_refund_excl_tax: Decimal::ZERO,
            adjustment: Some(CreditMemoAdjustmentInput {
                amount_excl_tax: Decimal::from(-2),
                label: "Frais de reconditionnement".to_owned(),
                tax_class_id: None,
            }),
            refund_mode: RefundMode::Offline,
            mark_offline_settled: false,
            bank_reference: None,
            reason: Some("Retour partiel".to_owned()),
            actor_admin_id: Some(admin_id),
            actor_name: Some("Admin".to_owned()),
        },
    )
    .await
    .expect("create offline credit memo");
    assert!(cm.credit_memo_number.starts_with("CM-"));
    let refund = cm.refund.as_ref().expect("refund");
    assert_eq!(refund.status, "pending");

    // Verify stock was incremented by 1.
    let qty_after_restock: Decimal = sqlx::query_scalar(
        "SELECT quantity FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&app)
    .await
    .expect("qty after");
    assert_eq!(qty_after_restock, qty_before_restock + Decimal::ONE);

    // Order next_action must surface `review_refund` while offline refund is pending!
    let detail_pending = get_admin_order_detail(&app, order.id)
        .await
        .expect("detail");
    assert_eq!(detail_pending.next_action, OrderNextAction::ReviewRefund);

    // Confirm offline refund via Admin endpoint helper.
    let confirmed = confirm_payment_refund(
        &app,
        refund.id,
        &ConfirmPaymentRefundInput {
            bank_reference: Some("VIR-RET-001".to_owned()),
            comment: Some("Virement retour effectué".to_owned()),
            actor_admin_id: Some(admin_id),
            actor_name: Some("Admin".to_owned()),
        },
    )
    .await
    .expect("confirm offline refund");
    assert_eq!(confirmed.status, "succeeded");

    let detail_after = get_admin_order_detail(&app, order.id)
        .await
        .expect("detail");
    assert_eq!(
        detail_after.payment_status,
        PaymentStatus::PartiallyRefunded
    );
    assert_eq!(detail_after.total_refunded.amount, cm.grand_total);
    assert_eq!(
        list_order_credit_memos(&app, order.id)
            .await
            .expect("list")
            .len(),
        1
    );

    // Refunding more than total_paid must be rejected with 409 refund_exceeds_paid_amount.
    let over_err = create_credit_memo(
        &app,
        &registry,
        order.id,
        &CreateCreditMemoInput {
            invoice_id: inv.id,
            items: vec![CreditMemoItemInput {
                order_item_id: order.items[0].id,
                qty: Decimal::ONE,
                return_to_stock: false,
            }],
            shipping_refund_excl_tax: Decimal::ZERO,
            adjustment: Some(CreditMemoAdjustmentInput {
                amount_excl_tax: Decimal::from(500),
                label: "Geste commercial excessif".to_owned(),
                tax_class_id: None,
            }),
            refund_mode: RefundMode::Offline,
            mark_offline_settled: true,
            bank_reference: None,
            reason: None,
            actor_admin_id: Some(admin_id),
            actor_name: None,
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(over_err, GelyanError::Conflict { ref code, .. } if code == "refund_exceeds_paid_amount"),
        "expected 409 refund_exceeds_paid_amount, got: {over_err:?}"
    );

    // Part B: Stripe order -> online refund executed outside SQL tx by PaymentExecuteRefundHandler.
    let cart = add_cart_item(&app, None, None, product_id, Decimal::ONE, json!({}))
        .await
        .expect("cart");
    let stripe_provider = MockOnlinePaymentProvider {
        recorded_idempotency_keys: Arc::clone(&recorded_keys),
    };
    let placed_stripe = place_order(
        &app,
        &PlaceOrderInput {
            cart_token: cart.cart_token.expect("token"),
            customer_email: "stripe@example.test".to_owned(),
            customer_first_name: "Camille".to_owned(),
            customer_last_name: "Stripe".to_owned(),
            billing_address: fr_addr(),
            shipping_address: Some(fr_addr()),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "stripe".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: cart.cart.grand_total,
        },
        &stripe_provider,
    )
    .await
    .expect("place stripe order");

    // Simulate Stripe capture on order_payments & orders, then issue invoice.
    sqlx::query(
        r#"
        UPDATE order_payments
        SET status = 'captured',
            amount_captured = $2,
            metadata = metadata || '{"payment_intent_id": "pi_mock_123"}'::jsonb,
            updated_at = now()
        WHERE order_id = $1
        "#,
    )
    .bind(placed_stripe.order_id)
    .bind(placed_stripe.grand_total.amount)
    .execute(&app)
    .await
    .expect("capture stripe payment");
    sqlx::query(
        r#"
        UPDATE orders
        SET order_status = 'confirmed',
            payment_status = 'paid',
            total_paid = $2,
            payment_settled_at = now(),
            expires_at = NULL,
            updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(placed_stripe.order_id)
    .bind(placed_stripe.grand_total.amount)
    .execute(&app)
    .await
    .expect("mark stripe order paid");

    let stripe_inv = issue_invoice(&app, placed_stripe.order_id, &IssueInvoiceInput::default())
        .await
        .expect("issue stripe invoice");
    let stripe_detail = get_admin_order_detail(&app, placed_stripe.order_id)
        .await
        .expect("stripe detail");

    let stripe_cm = create_credit_memo(
        &app,
        &registry,
        placed_stripe.order_id,
        &CreateCreditMemoInput {
            invoice_id: stripe_inv.id,
            items: vec![CreditMemoItemInput {
                order_item_id: stripe_detail.items[0].id,
                qty: Decimal::ONE,
                return_to_stock: false,
            }],
            shipping_refund_excl_tax: stripe_inv.shipping_excl_tax,
            adjustment: None,
            refund_mode: RefundMode::Online,
            mark_offline_settled: false,
            bank_reference: None,
            reason: Some("Remboursement intégral Stripe".to_owned()),
            actor_admin_id: Some(admin_id),
            actor_name: None,
        },
    )
    .await
    .expect("create stripe online credit memo");
    let stripe_refund_id = stripe_cm.refund.as_ref().expect("refund").id;

    // Drain async_jobs with AsyncWorker wired to PaymentExecuteRefundHandler.
    let worker = AsyncWorker::new(app.clone(), WorkerConfig::default(), &registry).with_handler(
        JOB_TYPE_PAYMENT_EXECUTE_REFUND,
        Arc::new(PaymentExecuteRefundHandler::new(
            app.clone(),
            Arc::clone(&registry),
        )),
    );
    for _ in 0..10 {
        match worker.process_one().await.expect("worker tick") {
            WorkerStepOutcome::Idle => break,
            _ => continue,
        }
    }

    {
        let keys = recorded_keys.lock().expect("lock");
        assert!(
            keys.contains(&format!("refund:{stripe_refund_id}")),
            "expected Idempotency-Key refund:{stripe_refund_id}, got {keys:?}"
        );
    }

    let stripe_after = get_admin_order_detail(&app, placed_stripe.order_id)
        .await
        .expect("stripe after");
    assert_eq!(stripe_after.payment_status, PaymentStatus::Refunded);
    assert_eq!(stripe_after.total_refunded.amount, stripe_cm.grand_total);
}

// ============================================================================
// T6 — Proptest: Multi-Rate Partial Invoicing & Credit Memo Conservation
// ============================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn t6_proptest_en16931_partial_proration_conservation(
        qty_a in 1i64..=10,
        qty_b in 1i64..=10,
        unit_cents_a in 100i64..=50_000,
        unit_cents_b in 100i64..=50_000,
        split_a in 1i64..=10,
        split_b in 1i64..=10,
    ) {
        let minor_units = 2u32;
        let rate_a = Decimal::new(2000, 2); // 20.00%
        let rate_b = Decimal::new(550, 2);  // 5.50%

        let qa = Decimal::from(qty_a);
        let qb = Decimal::from(qty_b);
        let excl_a = round_currency(Decimal::new(unit_cents_a, 2) * qa, minor_units);
        let excl_b = round_currency(Decimal::new(unit_cents_b, 2) * qb, minor_units);
        let tax_a = round_currency(excl_a * rate_a / Decimal::from(100), minor_units);
        let tax_b = round_currency(excl_b * rate_b / Decimal::from(100), minor_units);
        let incl_a = excl_a + tax_a;
        let incl_b = excl_b + tax_b;

        let part1_qa = Decimal::from(split_a.min(qty_a));
        let part2_qa = qa - part1_qa;
        let part1_qb = Decimal::from(split_b.min(qty_b));
        let part2_qb = qb - part1_qb;

        // Split line A into 1 or 2 partial invoices.
        let p1a = prorate_line_amounts(
            qa, Decimal::ZERO, excl_a, tax_a, incl_a,
            Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO,
            part1_qa, minor_units,
        );
        let (sum_excl_a, sum_tax_a, sum_incl_a) = if part2_qa > Decimal::ZERO {
            let p2a = prorate_line_amounts(
                qa, Decimal::ZERO, excl_a, tax_a, incl_a,
                part1_qa, p1a.row_discount_amount, p1a.row_total_excl_tax, p1a.row_tax_amount, p1a.row_total_incl_tax,
                part2_qa, minor_units,
            );
            (
                p1a.row_total_excl_tax + p2a.row_total_excl_tax,
                p1a.row_tax_amount + p2a.row_tax_amount,
                p1a.row_total_incl_tax + p2a.row_total_incl_tax,
            )
        } else {
            (p1a.row_total_excl_tax, p1a.row_tax_amount, p1a.row_total_incl_tax)
        };
        prop_assert_eq!(sum_excl_a, excl_a);
        prop_assert_eq!(sum_tax_a, tax_a);
        prop_assert_eq!(sum_incl_a, incl_a);

        // Split line B into 1 or 2 partial credit memos.
        let p1b = prorate_line_amounts(
            qb, Decimal::ZERO, excl_b, tax_b, incl_b,
            Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO,
            part1_qb, minor_units,
        );
        let (sum_excl_b, sum_tax_b, sum_incl_b) = if part2_qb > Decimal::ZERO {
            let p2b = prorate_line_amounts(
                qb, Decimal::ZERO, excl_b, tax_b, incl_b,
                part1_qb, p1b.row_discount_amount, p1b.row_total_excl_tax, p1b.row_tax_amount, p1b.row_total_incl_tax,
                part2_qb, minor_units,
            );
            (
                p1b.row_total_excl_tax + p2b.row_total_excl_tax,
                p1b.row_tax_amount + p2b.row_tax_amount,
                p1b.row_total_incl_tax + p2b.row_total_incl_tax,
            )
        } else {
            (p1b.row_total_excl_tax, p1b.row_tax_amount, p1b.row_total_incl_tax)
        };
        prop_assert_eq!(sum_excl_b, excl_b);
        prop_assert_eq!(sum_tax_b, tax_b);
        prop_assert_eq!(sum_incl_b, incl_b);

        // EN 16931 VAT breakdown conservation on partial document 1.
        let breakdown = build_tax_breakdown(
            &[
                TaxBreakdownInputEntry {
                    vat_category_code: "S".to_owned(),
                    tax_rate: rate_a,
                    exemption_reason_code: None,
                    exemption_mention: None,
                    taxable_amount: p1a.row_total_excl_tax,
                    tax_amount: p1a.row_tax_amount,
                },
                TaxBreakdownInputEntry {
                    vat_category_code: "S".to_owned(),
                    tax_rate: rate_b,
                    exemption_reason_code: None,
                    exemption_mention: None,
                    taxable_amount: p1b.row_total_excl_tax,
                    tax_amount: p1b.row_tax_amount,
                },
            ],
            minor_units,
        );
        let sum_tb_base: Decimal = breakdown.iter().map(|b| b.taxable_amount).sum();
        let sum_tb_tax: Decimal = breakdown.iter().map(|b| b.tax_amount).sum();
        prop_assert_eq!(sum_tb_base, p1a.row_total_excl_tax + p1b.row_total_excl_tax);
        prop_assert_eq!(sum_tb_tax, p1a.row_tax_amount + p1b.row_tax_amount);
    }
}
