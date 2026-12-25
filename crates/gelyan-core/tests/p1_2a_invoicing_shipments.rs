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
    delete_shipment_track, get_admin_order_detail, install_test_catalog, issue_invoice,
    list_order_credit_memos, list_order_invoices, list_order_shipments, place_order,
    prorate_line_amounts, transition_shipment,
};
use gelyan_ext::{
    GelyanBuilder, MediaStorage, PaymentInitiationContext, PaymentInitiationResult,
    PaymentProvider, PaymentRefundContext, PaymentRefundResult,
};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{
    Address, CurrencyCode, FulfillmentStatus, GelyanError, Money, OrderNextAction, OrderStatus,
    PaymentStatus, round_currency,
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
    place_and_pay_bank_order_on_store(app, admin_id, items, None).await
}

async fn place_and_pay_bank_order_on_store(
    app: &PgPool,
    admin_id: Uuid,
    items: &[(Uuid, Decimal)],
    store_code: Option<&str>,
) -> gelyan_core::AdminOrderDetail {
    let mut cart_token: Option<String> = None;
    let mut last_total = Money::new(Decimal::ZERO, CurrencyCode::EUR);
    for (product_id, qty) in items {
        let out = add_cart_item(
            app,
            cart_token.as_deref(),
            store_code,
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
            pricing_revision: None,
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
    let _demo = install_test_catalog(&migrator).await.expect("install demo");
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
        err.to_string().contains("permission denied"),
        "expected privilege rejection, got: {err}"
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
                tax_amount, rounding_amount, grand_total
            )
            VALUES ('INV-EMPTY-1', $1, $2, 'EUR', '{}'::jsonb, '{}'::jsonb, '[]'::jsonb,
                    0, 0, 0, 0, 0, 0, 0)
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
                tax_amount, rounding_amount, grand_total
            )
            VALUES ('INV-BAD-1', $1, $2, 'EUR', '{}'::jsonb, '{}'::jsonb, '[]'::jsonb,
                    99, 0, 0, 0, 2, 0, 101)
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

    let other = place_and_pay_bank_order(&app, admin_id, &[(product_id, Decimal::ONE)]).await;
    let registry = GelyanBuilder::new().build().expect("registry");
    let credit = create_credit_memo(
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
            refund_mode: RefundMode::Offline,
            mark_offline_settled: false,
            bank_reference: None,
            reason: None,
            actor_admin_id: None,
            actor_name: None,
        },
    )
    .await
    .expect("credit memo");
    for (table, ref_column, id) in [
        ("invoices", "invoice_number", inv.id),
        ("credit_memos", "credit_memo_number", credit.id),
    ] {
        let invoice_column = if table == "credit_memos" {
            ", invoice_id"
        } else {
            ""
        };
        let request = format!(
            "INSERT INTO {table} ({ref_column}, order_id, legal_entity_id, currency_code,
                seller_snapshot, buyer_snapshot, tax_breakdown_snapshot, subtotal_excl_tax,
                tax_amount, grand_total, pdf_storage_key, pdf_sha256 {invoice_column})
             SELECT 'FORGED-SEAL', order_id, legal_entity_id, currency_code,
                seller_snapshot, buyer_snapshot, tax_breakdown_snapshot, subtotal_excl_tax,
                tax_amount, grand_total, 'forged.pdf', repeat('a',64) {invoice_column}
             FROM {table} WHERE id = $1"
        );
        let privilege = sqlx::query(sqlx::AssertSqlSafe(request.as_str()))
            .bind(id)
            .execute(&app)
            .await
            .expect_err("application cannot insert a seal");
        assert_eq!(
            privilege
                .as_database_error()
                .and_then(|err| err.code())
                .as_deref(),
            Some("42501")
        );
        let trigger = sqlx::query(sqlx::AssertSqlSafe(request.as_str()))
            .bind(id)
            .execute(&migrator)
            .await
            .expect_err("trigger rejects forged seal even for owner");
        assert_eq!(
            trigger
                .as_database_error()
                .and_then(|err| err.code())
                .as_deref(),
            Some("23514")
        );
        let request = format!(
            "INSERT INTO {table} ({ref_column}, order_id, legal_entity_id, currency_code,
                seller_snapshot, buyer_snapshot, tax_breakdown_snapshot, subtotal_excl_tax,
                tax_amount, grand_total {invoice_column})
             SELECT 'FORGED-BUYER', order_id, legal_entity_id, currency_code,
                seller_snapshot, jsonb_build_object('anonymized', true), tax_breakdown_snapshot,
                subtotal_excl_tax, tax_amount, grand_total {invoice_column}
             FROM {table} WHERE id = $1"
        );
        let bad_buyer = sqlx::query(sqlx::AssertSqlSafe(request.as_str()))
            .bind(id)
            .execute(&app)
            .await
            .expect_err("canonical scrub snapshot forbidden at issuance");
        assert_eq!(
            bad_buyer
                .as_database_error()
                .and_then(|err| err.code())
                .as_deref(),
            Some("23514")
        );
    }
    let foreign_invoice = sqlx::query(
        "INSERT INTO credit_memos (credit_memo_number, order_id, invoice_id, legal_entity_id, currency_code,
                seller_snapshot, buyer_snapshot, tax_breakdown_snapshot, subtotal_excl_tax, tax_amount, grand_total)
         SELECT 'FORGED-ORDER', $2, invoice_id, legal_entity_id, currency_code,
                seller_snapshot, buyer_snapshot, tax_breakdown_snapshot, subtotal_excl_tax, tax_amount, grand_total
         FROM credit_memos WHERE id = $1",
    ).bind(credit.id).bind(other.id).execute(&app).await.expect_err("credit memo and invoice must share order");
    assert_eq!(
        foreign_invoice
            .as_database_error()
            .and_then(|err| err.code())
            .as_deref(),
        Some("23503")
    );
    let duplicate = sqlx::query(
        "INSERT INTO payment_refunds (credit_memo_id, order_payment_id, provider_code, currency_code, amount, status)
         SELECT credit_memo_id, order_payment_id, provider_code, currency_code, amount, 'pending'
         FROM payment_refunds WHERE credit_memo_id = $1",
    ).bind(credit.id).execute(&app).await.expect_err("one refund per credit");
    assert_eq!(
        duplicate
            .as_database_error()
            .and_then(|err| err.code())
            .as_deref(),
        Some("23505")
    );
}

// ============================================================================
// T2 — Statutory Retention (Fiscal Year-End + 10y, Deferred Delivery) & GDPR
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn t2_retention_and_gdpr_anonymization(migrator: PgPool) {
    let _demo = install_test_catalog(&migrator).await.expect("install demo");
    let app = connect_as_gelyan_app(&migrator).await;
    let admin_id = create_test_admin(&migrator).await;
    let product_id = find_first_physical_product_with_stock(&app).await;

    let order = place_and_pay_bank_order(&app, admin_id, &[(product_id, Decimal::ONE)]).await;
    let invoices = list_order_invoices(&app, order.id).await.expect("invoices");
    let inv = &invoices[0];

    let exact: OffsetDateTime = sqlx::query_scalar(
        "SELECT compute_statutory_retention_until(legal_entity_id, issued_at) FROM invoices WHERE id = $1",
    ).bind(inv.id).fetch_one(&app).await.expect("fiscal retention");
    assert_eq!(inv.retention_until, exact);

    let registry = GelyanBuilder::new().build().expect("registry");
    let credit = create_credit_memo(
        &app,
        &registry,
        order.id,
        &CreateCreditMemoInput {
            invoice_id: inv.id,
            items: vec![],
            shipping_refund_excl_tax: Decimal::ZERO,
            adjustment: Some(CreditMemoAdjustmentInput {
                amount_excl_tax: Decimal::ONE,
                label: "Adjustment".to_owned(),
                tax_class_id: None,
            }),
            refund_mode: RefundMode::Offline,
            mark_offline_settled: false,
            bank_reference: None,
            reason: None,
            actor_admin_id: None,
            actor_name: None,
        },
    )
    .await
    .expect("credit");
    let credit_exact: OffsetDateTime = sqlx::query_scalar(
        "SELECT compute_statutory_retention_until(legal_entity_id, issued_at) FROM credit_memos WHERE id = $1",
    ).bind(credit.id).fetch_one(&app).await.expect("fiscal credit retention");
    assert_eq!(credit.retention_until, credit_exact);

    sqlx::query("DELETE FROM async_jobs WHERE job_type = 'accounting.render_facturx_pdf'")
        .execute(&migrator)
        .await
        .expect("simulate housekeeping of completed placeholder jobs");
    for expected in [2_i64, 0] {
        let recovered: i64 = sqlx::query_scalar("SELECT enqueue_unsealed_facturx_documents()")
            .fetch_one(&app)
            .await
            .expect("recover missing render jobs");
        assert_eq!(recovered, expected);
    }
    let recovered: Vec<String> = sqlx::query_scalar(
        "SELECT payload->>'document_id' FROM async_jobs WHERE job_type = 'accounting.render_facturx_pdf'",
    ).fetch_all(&app).await.expect("recovered jobs");
    assert!(recovered.contains(&inv.id.to_string()));
    assert!(recovered.contains(&credit.id.to_string()));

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
        early_err.to_string().contains("permission denied"),
        "expected direct permission denial, got: {early_err}"
    );

    let mut disposal = migrator.begin().await.expect("begin disposal check");
    sqlx::query("SET LOCAL ROLE gelyan_privacy")
        .execute(&mut *disposal)
        .await
        .expect("disposal login");
    let early: bool = sqlx::query_scalar("SELECT privacy_anonymize_document('invoice', $1)")
        .bind(inv.id)
        .fetch_one(&mut *disposal)
        .await
        .expect("checked anonymization path");
    disposal.rollback().await.expect("end disposal check");
    assert!(
        !early,
        "the worker path honors the statutory retention floor"
    );

    // Seed a schema-v1 pickup_point_snapshot on the order before creating the shipment so
    // create_shipment copies it naturally and we can assert post-retention scrubbing on both.
    let (order_carrier, order_method): (String, String) = sqlx::query_as(
        "SELECT COALESCE(shipping_carrier_code, 'standard'), COALESCE(shipping_method_code, 'flat_rate') FROM orders WHERE id = $1",
    )
    .bind(order.id)
    .fetch_one(&migrator)
    .await
    .expect("order carrier");
    sqlx::query("ALTER TABLE orders DISABLE TRIGGER trg_orders_pickup_snapshot_immutability")
        .execute(&migrator)
        .await
        .expect("disable pickup snapshot trigger for test seed");
    // Migration 31 (P14B-007): a snapshot needs the row's carrier and method set and equal to it.
    sqlx::query(
        "UPDATE orders SET pickup_point_snapshot = $2, shipping_carrier_code = $3, shipping_method_code = $4 WHERE id = $1",
    )
    .bind(order.id)
    .bind(json!({
            "schema": 1,
            "carrier_code": order_carrier,
            "method_code": order_method,
            "point_id": "000101",
            "name": "Relais Test",
            "street_lines": ["14 BOULEVARD VOLTAIRE"],
            "postcode": "75011",
            "city": "PARIS",
            "country_code": "FR",
            "opening_hours": [],
            "selected_at": "2026-12-14T10:00:00Z",
            "checked_at": "2026-12-14T10:05:00Z"
        }))
    .bind(&order_carrier)
    .bind(&order_method)
    .execute(&migrator)
    .await
    .expect("seed order pickup snapshot");
    sqlx::query("ALTER TABLE orders ENABLE TRIGGER trg_orders_pickup_snapshot_immutability")
        .execute(&migrator)
        .await
        .expect("re-enable pickup snapshot trigger");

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

    let mut anonymization = migrator.begin().await.expect("anonymization transaction");
    sqlx::query("SET LOCAL ROLE gelyan_privacy")
        .execute(&mut *anonymization)
        .await
        .expect("disposal login");
    sqlx::query("SELECT id FROM orders WHERE id = $1 FOR UPDATE")
        .bind(order.id)
        .execute(&mut *anonymization)
        .await
        .expect("lock parent order for scrub");
    let shipping_app = app.clone();
    let shipment_id = shipment.id;
    let transition = tokio::spawn(async move {
        transition_shipment(
            &shipping_app,
            shipment_id,
            &TransitionShipmentInput {
                status: ShipmentStatus::Returned,
                delivered_at: None,
                comment: None,
                actor_admin_id: None,
                actor_name: None,
            },
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname = current_database()
                    AND wait_event_type = 'Lock' AND query LIKE '%SELECT o.id, o.order_status, o.payment_status, o.created_at%')",
            ).fetch_one(&migrator).await.expect("inspect blocked transition");
            if waiting { break; }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }).await.expect("shipment transition waits on order");
    sqlx::query("SELECT id FROM shipments WHERE id = $1 FOR UPDATE NOWAIT")
        .bind(shipment_id)
        .execute(&mut *anonymization)
        .await
        .expect("waiting transition does not hold shipment lock");

    let scrubbed: bool = sqlx::query_scalar("SELECT privacy_anonymize_order($1)")
        .bind(order.id)
        .fetch_one(&mut *anonymization)
        .await
        .expect("post-retention order anonymization must succeed");
    assert!(scrubbed);
    anonymization.commit().await.expect("commit scrub");
    assert!(
        transition.await.expect("transition task").is_err(),
        "an operation waiting on the archived order must stop after anonymization"
    );

    let (scrubbed_addr, scrubbed_pickup): (serde_json::Value, Option<serde_json::Value>) =
        sqlx::query_as(
            "SELECT shipping_address_snapshot, pickup_point_snapshot FROM shipments WHERE id = $1",
        )
        .bind(shipment.id)
        .fetch_one(&app)
        .await
        .expect("shipment snapshots");
    assert_eq!(scrubbed_addr, json!({"anonymized": true}));
    assert_eq!(scrubbed_pickup, None);
}

// ============================================================================
// T3 — Concurrent Gapless Sequences, Jan-1 Rollover & Deadlock-Free Shipments
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn t3_concurrency_gapless_sequences_and_rollover(migrator: PgPool) {
    let _demo = install_test_catalog(&migrator).await.expect("install demo");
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

    // Force a deferred failure after document insertion and sequence allocation.
    sqlx::raw_sql(
        "CREATE FUNCTION fail_invoice_at_commit() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'forced commit failure'; END; $$;
         CREATE CONSTRAINT TRIGGER fail_invoice_at_commit AFTER INSERT ON invoices
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION fail_invoice_at_commit();",
    )
    .execute(&migrator)
    .await
    .expect("add deferred failure");
    let o4 = place_and_pay_bank_order(&app, admin_id, &[(products[0], Decimal::ONE)]).await;
    assert!(issue_invoice(&app, o4.id, &inv_default).await.is_err());
    let current: i64 =
        sqlx::query_scalar("SELECT current_value FROM sequences WHERE entity_type = 'invoice'")
            .fetch_one(&app)
            .await
            .expect("sequence after rollback");
    assert_eq!(current, 3);
    assert!(
        list_order_invoices(&app, o4.id)
            .await
            .expect("rolled-back documents")
            .is_empty()
    );
    sqlx::query("DROP TRIGGER fail_invoice_at_commit ON invoices")
        .execute(&migrator)
        .await
        .expect("remove deferred failure");
    let inv4 = issue_invoice(&app, o4.id, &inv_default)
        .await
        .expect("invoice after rollback");
    assert!(inv4.invoice_number.ends_with("-000004"));

    // Inject the transaction clock inside this isolated database. Real issuance and
    // line triggers still run, including their same-transaction and retention checks.
    sqlx::raw_sql(
        "CREATE SCHEMA issuance_clock;
         CREATE FUNCTION issuance_clock.now() RETURNS timestamptz LANGUAGE sql STABLE AS
         $$ SELECT COALESCE(NULLIF(current_setting('gelyan.test_issued_at', true), '')::timestamptz, pg_catalog.now()) $$;
         GRANT USAGE ON SCHEMA issuance_clock TO gelyan_app;
         ALTER FUNCTION stamp_accounting_doc_issuance() SET search_path = issuance_clock, pg_catalog, public, pg_temp;
         ALTER FUNCTION enforce_invoice_item_same_tx() SET search_path = issuance_clock, pg_catalog, public, pg_temp;",
    ).execute(&migrator).await.expect("test clock");
    for (instant, year) in [
        ("2036-12-31 22:59:59+00", 2036_i16),
        ("2036-12-31 23:00:00+00", 2037_i16),
    ] {
        let order = place_and_pay_bank_order(&app, admin_id, &[(products[0], Decimal::ONE)]).await;
        let mut tx = app.begin().await.expect("issuance transaction");
        sqlx::query("SET LOCAL search_path = issuance_clock, pg_catalog, public, pg_temp")
            .execute(&mut *tx)
            .await
            .expect("test clock search path");
        let timestamp: OffsetDateTime =
            sqlx::query_scalar("SELECT set_config('gelyan.test_issued_at', $1, true)::timestamptz")
                .bind(instant)
                .fetch_one(&mut *tx)
                .await
                .expect("clock instant");
        let invoice = gelyan_core::invoicing::issue_invoice_in_tx(&mut tx, order.id, &inv_default)
            .await
            .expect("actual invoice at test instant");
        tx.commit().await.expect("committed at calendar boundary");
        assert_eq!(invoice.issued_at, timestamp);
        assert_eq!(invoice.invoice_number, format!("INV-{year}-000001"));
        let sequence: i64 = sqlx::query_scalar(
            "SELECT current_value FROM sequences WHERE legal_entity_id = $1 AND entity_type = 'invoice' AND calendar_year = $2",
        ).bind(invoice.legal_entity_id).bind(year).fetch_one(&app).await.expect("annual sequence");
        assert_eq!(sequence, 1);
    }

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

    let order = place_and_pay_bank_order(&app, admin_id, &[(products[0], Decimal::from(2))]).await;
    let original_payment = order.total_paid;
    let cancel_items = [gelyan_core::InvoiceItemInput {
        order_item_id: order.items[0].id,
        qty: Decimal::ONE,
    }];
    gelyan_core::cancel_order_items_pre_invoice(
        &app,
        order.id,
        &cancel_items,
        None,
        Some(admin_id),
        None,
    )
    .await
    .expect("cancel unpaid-to-invoice quantity after capture");
    let amended = get_admin_order_detail(&app, order.id)
        .await
        .expect("amended order");
    assert_eq!(amended.items[0].qty_canceled, "1");
    assert_eq!(amended.total_paid, original_payment);
    let qty_released: Decimal = sqlx::query_scalar(
        "SELECT qty_delta FROM inventory_reservations
        WHERE order_id = $1 AND reason = 'order_item_canceled'",
    )
    .bind(order.id)
    .fetch_one(&app)
    .await
    .expect("partial cancellation reservation release");
    assert_eq!(qty_released, -Decimal::ONE);
    let invoice = issue_invoice(&app, order.id, &inv_default)
        .await
        .expect("invoice remaining quantity");
    assert_eq!(invoice.items[0].qty, Decimal::ONE);
    let alert: serde_json::Value = sqlx::query_scalar(
        "SELECT payload FROM async_jobs
        WHERE payload->>'reason' = 'paid_order_items_canceled' AND payload->>'order_id' = $1",
    )
    .bind(order.id.to_string())
    .fetch_one(&app)
    .await
    .expect("reconcile captured balance");
    assert_eq!(
        alert["amount"],
        Money::rounded(
            original_payment.amount - invoice.grand_total,
            CurrencyCode::EUR,
            2
        )
        .display_with_minor_units(2)
    );

    let channel_two: Uuid = sqlx::query_scalar(
        "INSERT INTO channels (legal_entity_id, code, name, base_currency, default_country, default_tax_included)
         SELECT legal_entity_id, 'second', 'Second channel', base_currency, default_country, default_tax_included
         FROM channels WHERE legal_entity_id = $1 RETURNING id",
    ).bind(inv4.legal_entity_id).fetch_one(&migrator).await.expect("second channel of same legal entity");
    let store_two: Uuid = sqlx::query_scalar("INSERT INTO stores (channel_id, code, name, base_url, is_default)
        VALUES ($1, 'second-store', 'Second store', 'https://second.example.test', true) RETURNING id")
        .bind(channel_two).fetch_one(&migrator).await.expect("second store");
    sqlx::query("INSERT INTO product_channels (product_id, channel_id) VALUES ($1, $2)")
        .bind(products[0])
        .bind(channel_two)
        .execute(&migrator)
        .await
        .expect("enable second channel");
    sqlx::query("INSERT INTO product_prices (product_id, channel_id, currency_code, tax_included, price, valid_period)
        SELECT product_id, $2, currency_code, tax_included, price, valid_period FROM product_prices
        WHERE product_id = $1 AND customer_group_id IS NULL LIMIT 1")
        .bind(products[0]).bind(channel_two).execute(&migrator).await.expect("second channel pricing");
    sqlx::query(
        "INSERT INTO product_translations (product_id, store_id, name, slug)
        SELECT product_id, $2, name, slug FROM product_translations WHERE product_id = $1 LIMIT 1",
    )
    .bind(products[0])
    .bind(store_two)
    .execute(&migrator)
    .await
    .expect("second store translation");
    sqlx::query(
        "INSERT INTO config_values (scope_type, scope_id, module_id, path, value_json)
        VALUES ('channel', $1, 'core_sales_invoicing', 'invoice_prefix', $2)",
    )
    .bind(channel_two)
    .bind(json!("SECOND-"))
    .execute(&app)
    .await
    .expect("configure second prefix");
    let second = place_and_pay_bank_order_on_store(
        &app,
        admin_id,
        &[(products[0], Decimal::ONE)],
        Some("second-store"),
    )
    .await;
    let second_invoice = issue_invoice(&app, second.id, &inv_default)
        .await
        .expect("second channel invoice");
    assert!(second_invoice.invoice_number.starts_with("SECOND-"));
    assert!(second_invoice.invoice_number.ends_with("-000006"));
    assert_eq!(second_invoice.legal_entity_id, inv4.legal_entity_id);
    assert!(
        gelyan_core::get_invoice(&app, inv4.id)
            .await
            .expect("historical number")
            .invoice_number
            .ends_with("-000004")
    );
}

// ============================================================================
// T4 — Shipments Lifecycle, Stock Restoration & 100% Virtual Order Auto-Delivery
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn t4_shipments_lifecycle_and_virtual_orders(migrator: PgPool) {
    let _demo = install_test_catalog(&migrator).await.expect("install demo");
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
                pricing_revision: None,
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

#[derive(Default)]
struct MockOnlinePaymentProvider {
    recorded_idempotency_keys: Mutex<Vec<String>>,
    next_status: Mutex<Option<&'static str>>,
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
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
        let status = self
            .next_status
            .lock()
            .expect("lock")
            .take()
            .unwrap_or("pending");
        if status == "early_webhook" {
            self.started.notify_one();
            self.release.notified().await;
        } else if status == "unknown" {
            return Err(GelyanError::Internal {
                message: "mock transport error".to_owned(),
            });
        }
        let provider_refund_id = mock_refund_id(&ctx.idempotency_key);
        Ok(PaymentRefundResult {
            provider_refund_id,
            status: Some(
                if status == "early_webhook" {
                    "pending"
                } else {
                    status
                }
                .to_owned(),
            ),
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

fn mock_refund_id(idempotency_key: &str) -> String {
    format!("re_mock_{}", idempotency_key.replace(':', "_"))
}

async fn stripe_refund_event(
    pool: &PgPool,
    refund: &gelyan_core::CreditMemoRefundSummary,
    order_id: Uuid,
    attempt: i32,
    status: &str,
) {
    let key = if attempt == 1 {
        format!("refund:{}", refund.id)
    } else {
        format!("refund:{}:{attempt}", refund.id)
    };
    gelyan_core::process_stripe_webhook_event(pool, &gelyan_core::StripeWebhookEvent {
        external_event_id: format!("evt_refund_{}", Uuid::now_v7()),
        event_type: "refund.updated".to_owned(),
        raw_payload: json!({
            "payment_refund_id": refund.id,
            "refund_order_id": order_id,
            "refund_attempt": attempt.to_string(),
            "refund_amount": Money::rounded(refund.amount, refund.currency_code, 2).to_minor_units(2).expect("Stripe amount"),
            "refund_currency": refund.currency_code.as_str(),
        }),
        kind: gelyan_core::StripeWebhookEventKind::RefundUpdated {
            provider_refund_id: mock_refund_id(&key),
            status: status.to_owned(),
        },
    }).await.expect("refund webhook");
}

#[sqlx::test(migrations = "./migrations")]
async fn t5_credit_memos_restock_and_online_offline_refunds(migrator: PgPool) {
    let _demo = install_test_catalog(&migrator).await.expect("install demo");
    let app = connect_as_gelyan_app(&migrator).await;
    let admin_id = create_test_admin(&migrator).await;
    let product_id = find_first_physical_product_with_stock(&app).await;

    let stripe = Arc::new(MockOnlinePaymentProvider::default());
    let registry = Arc::new(
        GelyanBuilder::new()
            .register_payment_provider(Arc::new(BankTransferProvider::demo()))
            .register_payment_provider(stripe.clone())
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

    let stock_before_credit: (Decimal, Decimal) = sqlx::query_as(
        "SELECT quantity, reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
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
    assert_eq!(refund.status, gelyan_types::PaymentRefundStatus::Pending);

    let stock_after_credit: (Decimal, Decimal) = sqlx::query_as(
        "SELECT quantity, reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&app)
    .await
    .expect("stock after credit");
    assert_eq!(
        stock_after_credit,
        (stock_before_credit.0, stock_before_credit.1 - Decimal::ONE)
    );
    assert!(!cm.items[0].returned_to_stock);
    let release: Decimal = sqlx::query_scalar(
        "SELECT qty_delta FROM inventory_reservations
         WHERE order_id = $1 AND reason = 'credit_memo_reservation_release'",
    )
    .bind(order.id)
    .fetch_one(&app)
    .await
    .expect("credit release journal");
    assert_eq!(release, -Decimal::ONE);
    assert_eq!(cm.adjustment_tax_rate, Decimal::from(20));

    // Order next_action must surface `review_refund` while offline refund is pending!
    let detail_pending = get_admin_order_detail(&app, order.id)
        .await
        .expect("detail");
    assert_eq!(detail_pending.next_action, OrderNextAction::ReviewRefund);
    assert_eq!(detail_pending.items[0].qty_shippable, "1");
    let updated = gelyan_core::get_invoice(&app, inv.id)
        .await
        .expect("updated invoice");
    assert_eq!(updated.items[0].qty_creditable, Decimal::ONE);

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
    assert_eq!(
        confirmed.status,
        gelyan_types::PaymentRefundStatus::Succeeded
    );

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

    let shipped = create_shipment(
        &app,
        order.id,
        &CreateShipmentInput {
            items: None,
            source_code: None,
            carrier_code: None,
            method_code: None,
            mark_as_shipped: true,
            tracks: vec![],
            comment: None,
            actor_admin_id: None,
            actor_name: None,
        },
    )
    .await
    .expect("ship only the unit still reserved");
    assert_eq!(shipped.items[0].qty, Decimal::ONE);
    assert_eq!(shipped.source_code, "default");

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

    let credit_shipped = create_credit_memo(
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
            adjustment: None,
            refund_mode: RefundMode::Offline,
            mark_offline_settled: false,
            bank_reference: None,
            reason: None,
            actor_admin_id: None,
            actor_name: None,
        },
    )
    .await
    .expect("return shipped item");
    assert!(credit_shipped.items[0].returned_to_stock);
    let journal: (String, Decimal) = sqlx::query_as(
        "SELECT source_code, qty_delta FROM inventory_reservations WHERE shipment_item_id = $1",
    )
    .bind(shipped.items[0].id)
    .fetch_one(&app)
    .await
    .expect("return journal");
    assert_eq!(journal, ("default".to_owned(), Decimal::ONE));

    let contested = place_and_pay_bank_order(&app, admin_id, &[(product_id, Decimal::ONE)]).await;
    let invoice = &list_order_invoices(&app, contested.id)
        .await
        .expect("contested invoice")[0];
    let contention = CreateCreditMemoInput {
        invoice_id: invoice.id,
        items: vec![CreditMemoItemInput {
            order_item_id: contested.items[0].id,
            qty: Decimal::ONE,
            return_to_stock: false,
        }],
        shipping_refund_excl_tax: Decimal::ZERO,
        adjustment: None,
        refund_mode: RefundMode::Offline,
        mark_offline_settled: false,
        bank_reference: None,
        reason: None,
        actor_admin_id: None,
        actor_name: None,
    };
    let (left, right) = tokio::join!(
        create_credit_memo(&app, &registry, contested.id, &contention),
        create_credit_memo(&app, &registry, contested.id, &contention),
    );
    assert_ne!(left.is_ok(), right.is_ok());
    assert_eq!(
        list_order_credit_memos(&app, contested.id)
            .await
            .expect("one contested credit")
            .len(),
        1
    );

    // Part B: Stripe order -> online refund executed outside SQL tx by PaymentExecuteRefundHandler.
    let cart = add_cart_item(&app, None, None, product_id, Decimal::from(3), json!({}))
        .await
        .expect("cart");

    let placed_stripe = place_order(
        &app,
        &PlaceOrderInput {
            pricing_revision: None,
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
        stripe.as_ref(),
    )
    .await
    .expect("place stripe order");

    let amount_minor = placed_stripe
        .grand_total
        .to_minor_units(2)
        .expect("Stripe amount");
    let session_id: String = sqlx::query_scalar(
        "SELECT provider_transaction_id FROM order_payments WHERE order_id = $1",
    )
    .bind(placed_stripe.order_id)
    .fetch_one(&app)
    .await
    .expect("Stripe session");
    for (attempt, session) in [(1, session_id), (2, "cs_test_excess".to_owned())] {
        let outcome = gelyan_core::process_stripe_webhook_event(
            &app,
            &gelyan_core::StripeWebhookEvent {
                external_event_id: format!("evt_capture_{attempt}"),
                event_type: "checkout.session.completed".to_owned(),
                raw_payload: json!({}),
                kind: gelyan_core::StripeWebhookEventKind::CheckoutSessionCompleted {
                    session_id: session,
                    payment_status: "paid".to_owned(),
                    amount_total_minor: amount_minor,
                    currency: "eur".to_owned(),
                    order_id: Some(placed_stripe.order_id),
                    attempt_number: Some(attempt),
                    payment_intent_id: Some(format!("pi_test_{attempt}")),
                    charge_id: None,
                },
            },
        )
        .await
        .expect("Stripe capture webhook");
        if attempt == 1 {
            assert!(matches!(
                outcome,
                gelyan_core::WebhookProcessOutcome::Captured { .. }
            ));
        } else {
            assert!(matches!(
                outcome,
                gelyan_core::WebhookProcessOutcome::AnomalyRefundQueued { .. }
            ));
        }
    }
    let invoices = list_order_invoices(&app, placed_stripe.order_id)
        .await
        .expect("Stripe invoices");
    assert_eq!(invoices.len(), 1);
    let stripe_inv = gelyan_core::get_invoice(&app, invoices[0].id)
        .await
        .expect("auto-invoiced on capture");
    let stripe_detail = get_admin_order_detail(&app, placed_stripe.order_id)
        .await
        .expect("stripe detail");

    let order_id = stripe_detail.id;
    let input = CreateCreditMemoInput {
        invoice_id: stripe_inv.id,
        items: vec![CreditMemoItemInput {
            order_item_id: stripe_detail.items[0].id,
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
    };
    let worker = AsyncWorker::new(
        app.clone(),
        WorkerConfig {
            queue: "refund-test".to_owned(),
            ..WorkerConfig::default()
        },
        &registry,
    )
    .with_handler(
        JOB_TYPE_PAYMENT_EXECUTE_REFUND,
        Arc::new(PaymentExecuteRefundHandler::new(
            app.clone(),
            Arc::clone(&registry),
        )),
    );
    let isolate_jobs = async || {
        sqlx::query("UPDATE async_jobs SET queue = 'refund-test' WHERE job_type = $1 AND status = 'pending'")
            .bind(JOB_TYPE_PAYMENT_EXECUTE_REFUND)
            .execute(&app).await.expect("isolate refund job");
    };
    let new_credit = async || {
        create_credit_memo(&app, &registry, order_id, &input)
            .await
            .expect("online credit")
            .refund
            .expect("linked refund")
    };
    let confirm = ConfirmPaymentRefundInput {
        bank_reference: Some("VIR-STRIPE-FALLBACK".to_owned()),
        comment: None,
        actor_admin_id: Some(admin_id),
        actor_name: None,
    };

    let first = new_credit().await;
    assert_eq!(first.order_payment_id, stripe_detail.payments[0].id);
    assert_ne!(first.order_payment_id, stripe_detail.payments[1].id);
    isolate_jobs().await;
    let outcome = worker.process_one().await.expect("refund worker tick");
    assert!(
        matches!(outcome, WorkerStepOutcome::Completed { .. }),
        "{outcome:?}"
    );
    assert!(
        confirm_payment_refund(&app, first.id, &confirm)
            .await
            .is_err()
    );
    stripe_refund_event(&app, &first, order_id, 1, "succeeded").await;
    stripe_refund_event(&app, &first, order_id, 1, "succeeded").await;

    let second = new_credit().await;
    *stripe.next_status.lock().expect("mock status") = Some("early_webhook");
    isolate_jobs().await;
    let (outcome, ()) = tokio::join!(worker.process_one(), async {
        tokio::time::timeout(std::time::Duration::from_secs(5), stripe.started.notified())
            .await
            .expect("PSP reached outside transaction");
        assert!(
            confirm_payment_refund(&app, second.id, &confirm)
                .await
                .is_err()
        );
        stripe_refund_event(&app, &second, order_id, 1, "succeeded").await;
        stripe.release.notify_one();
    });
    assert!(matches!(
        outcome.expect("worker result"),
        WorkerStepOutcome::Completed { .. }
    ));

    let third = new_credit().await;
    *stripe.next_status.lock().expect("mock status") = Some("failed");
    isolate_jobs().await;
    assert!(matches!(
        worker.process_one().await.expect("failure"),
        WorkerStepOutcome::Completed { .. }
    ));
    let (retry1, retry2) = tokio::join!(
        gelyan_core::retry_payment_refund(&app, &registry, third.id),
        gelyan_core::retry_payment_refund(&app, &registry, third.id),
    );
    assert_ne!(retry1.is_ok(), retry2.is_ok());
    let jobs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM async_jobs WHERE job_type = $1 AND payload @> $2")
            .bind(JOB_TYPE_PAYMENT_EXECUTE_REFUND)
            .bind(json!({"payment_refund_id": third.id, "psp_attempt": 2}))
            .fetch_one(&app)
            .await
            .expect("retry jobs");
    assert_eq!(jobs, 1);
    assert!(
        confirm_payment_refund(&app, third.id, &confirm)
            .await
            .is_err()
    );
    stripe_refund_event(&app, &third, order_id, 1, "succeeded").await;
    *stripe.next_status.lock().expect("mock status") = Some("unknown");
    isolate_jobs().await;
    sqlx::query(
        "UPDATE async_jobs SET max_attempts = 1 WHERE queue = 'refund-test' AND status = 'pending'",
    )
    .execute(&app)
    .await
    .expect("test retry exhaustion");
    assert!(matches!(
        worker.process_one().await.expect("unknown Stripe outcome"),
        WorkerStepOutcome::DeadLettered { .. }
    ));
    assert!(
        confirm_payment_refund(&app, third.id, &confirm)
            .await
            .is_err()
    );
    stripe_refund_event(&app, &third, order_id, 2, "canceled").await;
    let (manual, duplicate) = tokio::join!(
        gelyan_core::complete_admin_payment_refund(&app, third.id, None, None, Some(admin_id)),
        gelyan_core::complete_admin_payment_refund(&app, third.id, None, None, Some(admin_id)),
    );
    manual.expect("offline fallback");
    duplicate.expect("idempotent legacy replay");

    let keys = stripe
        .recorded_idempotency_keys
        .lock()
        .expect("keys")
        .clone();
    assert!(keys.contains(&format!("refund:{}", first.id)));
    assert!(keys.contains(&format!("refund:{}:2", third.id)));
    let detail = get_admin_order_detail(&app, order_id)
        .await
        .expect("order after settlement");
    let credited = first.amount + second.amount + third.amount;
    assert_eq!(detail.total_refunded.amount, credited);
    assert_eq!(detail.payments[0].amount_refunded.amount, credited);
    assert!(detail.payments[1].amount_refunded.amount.is_zero());
    assert_eq!(
        detail
            .history
            .iter()
            .filter(|entry| entry
                .comment
                .as_deref()
                .is_some_and(|comment| comment.contains("refund settled")
                    || comment.contains("refund confirmed")))
            .count(),
        3
    );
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
        let sum_tb_base: Decimal = breakdown.iter().map(|b| b.taxable_amount.parse::<Decimal>().expect("VAT base")).sum();
        let sum_tb_tax: Decimal = breakdown.iter().map(|b| b.vat_amount.parse::<Decimal>().expect("VAT amount")).sum();
        prop_assert_eq!(sum_tb_base, p1a.row_total_excl_tax + p1b.row_total_excl_tax);
        prop_assert_eq!(sum_tb_tax, p1a.row_tax_amount + p1b.row_tax_amount);
    }
}

#[test]
fn t6_five_cent_rounded_slices_preserve_small_vat() {
    for vat in [Decimal::new(1, 2), Decimal::new(3, 2)] {
        let base = Decimal::new(15, 2);
        let mut posted_base = Decimal::ZERO;
        let mut posted_vat = Decimal::ZERO;
        let mut posted_gross = Decimal::ZERO;
        for previous in 0..5 {
            let slice = prorate_line_amounts(
                Decimal::from(5),
                Decimal::ZERO,
                base,
                vat,
                base + vat,
                Decimal::from(previous),
                Decimal::ZERO,
                posted_base,
                posted_vat,
                posted_gross,
                Decimal::ONE,
                2,
            );
            assert!(!slice.row_tax_amount.is_sign_negative());
            assert_eq!(
                slice.row_total_excl_tax + slice.row_tax_amount,
                slice.row_total_incl_tax
            );
            posted_base += slice.row_total_excl_tax;
            posted_vat += slice.row_tax_amount;
            posted_gross += slice.row_total_incl_tax;
        }
        assert_eq!(
            (posted_base, posted_vat, posted_gross),
            (base, vat, base + vat)
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn t6_final_invoice_shipping_and_cumulative_shipping_credits(migrator: PgPool) {
    install_test_catalog(&migrator).await.expect("install demo");
    let app = connect_as_gelyan_app(&migrator).await;
    let admin_id = create_test_admin(&migrator).await;
    sqlx::query(
        "INSERT INTO config_values (scope_type, module_id, path, value_json)
        VALUES ('global', 'core_sales_invoicing', 'auto_invoice_on_payment', 'false'::jsonb)",
    )
    .execute(&app)
    .await
    .expect("manual invoicing");

    let provider = BankTransferProvider::demo();
    let product = find_first_physical_product_with_stock(&app).await;
    let added = add_cart_item(&app, None, None, product, Decimal::from(5), json!({}))
        .await
        .expect("cart");
    let token = added.cart_token.expect("cart token");
    let addr = fr_addr();
    gelyan_core::update_cart_destination(&app, Some(&token), None, "FR", Some(&addr.postcode))
        .await
        .expect("shipping destination");
    let carriers: Vec<Arc<dyn gelyan_ext::ShippingCarrier>> = vec![Arc::new(
        gelyan_shipping_standard::StandardShippingCarrier::new(
            gelyan_shipping_standard::StandardShippingConfig {
                flat_rate_price: Decimal::new(18, 2),
                ..gelyan_shipping_standard::StandardShippingConfig::default()
            },
        )
        .expect("shipping method"),
    )];
    let cart = gelyan_core::select_cart_shipping_method(
        &app,
        &token,
        "standard",
        "flat_rate",
        &carriers,
        &[],
    )
    .await
    .expect("select flat shipping");
    let order = gelyan_core::place_order_with_services(
        &app,
        &PlaceOrderInput {
            pricing_revision: None,
            cart_token: token,
            customer_email: "shipping@example.test".to_owned(),
            customer_first_name: "Camille".to_owned(),
            customer_last_name: "Dupont".to_owned(),
            billing_address: addr.clone(),
            shipping_address: Some(addr),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: cart.cart.grand_total,
        },
        &provider,
        &carriers,
        Some(("standard", "flat_rate")),
        &[],
    )
    .await
    .expect("checkout with shipping");
    let paid = confirm_bank_transfer(
        &app,
        order.order_id,
        &ConfirmBankTransferInput {
            received_amount: order.grand_total,
            bank_reference: None,
            received_at: None,
            comment: None,
            admin_id: Some(admin_id),
        },
    )
    .await
    .expect("payment");

    let slice = IssueInvoiceInput {
        items: Some(vec![gelyan_core::InvoiceItemInput {
            order_item_id: paid.items[0].id,
            qty: Decimal::ONE,
        }]),
        include_shipping: Some(false),
        ..IssueInvoiceInput::default()
    };
    let mut invoiced = Decimal::ZERO;
    let mut partial = Vec::new();
    for _ in 0..4 {
        let invoice = issue_invoice(&app, paid.id, &slice)
            .await
            .expect("partial invoice");
        assert!(invoice.shipping_excl_tax.is_zero());
        invoiced += invoice.grand_total;
        partial.push(invoice);
    }
    let failure = issue_invoice(&app, paid.id, &slice)
        .await
        .expect_err("shipping cannot be left behind");
    assert!(
        matches!(failure, GelyanError::Conflict { code, .. } if code == "shipping_required_on_final_invoice")
    );
    let final_invoice = issue_invoice(&app, paid.id, &IssueInvoiceInput::default())
        .await
        .expect("invoice remaining items and shipping");
    assert_eq!(final_invoice.shipping_excl_tax, Decimal::new(15, 2));
    assert_eq!(final_invoice.shipping_tax_amount, Decimal::new(3, 2));
    assert_eq!(
        invoiced + final_invoice.grand_total,
        order.grand_total.amount
    );
    assert_eq!(final_invoice.tax_breakdown_snapshot[0]["rate"], "20.0000");

    let registry = GelyanBuilder::new().build().expect("registry");
    let mut refunded_shipping_vat = Decimal::ZERO;
    for _ in 0..5 {
        let credit = create_credit_memo(
            &app,
            &registry,
            paid.id,
            &CreateCreditMemoInput {
                invoice_id: final_invoice.id,
                items: vec![],
                shipping_refund_excl_tax: Decimal::new(3, 2),
                adjustment: None,
                refund_mode: RefundMode::Offline,
                mark_offline_settled: false,
                bank_reference: None,
                reason: None,
                actor_admin_id: None,
                actor_name: None,
            },
        )
        .await
        .expect("shipping credit");
        assert!(credit.shipping_tax_amount >= Decimal::ZERO);
        assert_eq!(
            credit.grand_total,
            credit.shipping_excl_tax + credit.tax_amount
        );
        assert_eq!(credit.tax_breakdown_snapshot[0]["rate"], "20.0000");
        refunded_shipping_vat += credit.shipping_tax_amount;
    }
    assert_eq!(refunded_shipping_vat, final_invoice.shipping_tax_amount);
    let adjusted = create_credit_memo(
        &app,
        &registry,
        paid.id,
        &CreateCreditMemoInput {
            invoice_id: partial[0].id,
            items: vec![],
            shipping_refund_excl_tax: Decimal::ZERO,
            adjustment: Some(CreditMemoAdjustmentInput {
                amount_excl_tax: Decimal::new(5, 2),
                label: "Partial invoice adjustment".to_owned(),
                tax_class_id: None,
            }),
            refund_mode: RefundMode::Offline,
            mark_offline_settled: false,
            bank_reference: None,
            reason: None,
            actor_admin_id: None,
            actor_name: None,
        },
    )
    .await
    .expect("default partial invoice VAT rate");
    assert_eq!(adjusted.adjustment_tax_rate, Decimal::from(20));
    assert_eq!(adjusted.adjustment_tax_amount, Decimal::new(1, 2));
}

#[test]
fn t6_canonical_zero_rate_groups_keep_their_exemptions() {
    let groups = build_tax_breakdown(
        &["VATEX-FR-FRANCHISE", "VATEX-FR-CGI261"].map(|reason| TaxBreakdownInputEntry {
            vat_category_code: "E".to_owned(),
            tax_rate: Decimal::ZERO,
            exemption_reason_code: Some(reason.to_owned()),
            exemption_mention: Some(reason.to_owned()),
            taxable_amount: Decimal::ONE,
            tax_amount: Decimal::ZERO,
        }),
        2,
    );
    let snapshot = serde_json::to_value(groups).expect("canonical snapshot");
    let entries = snapshot.as_array().expect("groups");
    assert_eq!(entries.len(), 2);
    assert_ne!(
        entries[0]["exemption_reason_code"],
        entries[1]["exemption_reason_code"]
    );
    for entry in entries {
        assert_eq!(entry["rate"], "0.0000");
        assert_eq!(entry["vat_amount"], "0.00");
        assert_eq!(entry["gross_total"], "1.00");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn t4_shipment_and_credit_use_the_orders_reserved_source(migrator: PgPool) {
    install_test_catalog(&migrator).await.expect("install demo");
    let app = connect_as_gelyan_app(&migrator).await;
    let admin = create_test_admin(&migrator).await;
    let product = find_first_physical_product_with_stock(&app).await;
    let order = place_and_pay_bank_order(&app, admin, &[(product, Decimal::ONE)]).await;
    sqlx::query(
        "INSERT INTO inventory_items (product_id, source_code, quantity, reserved_qty)
        VALUES ($1, 'overflow', 10, 1)",
    )
    .bind(product)
    .execute(&migrator)
    .await
    .expect("unrelated source reservation");
    let mut input = CreateShipmentInput {
        items: None,
        source_code: Some("overflow".to_owned()),
        carrier_code: None,
        method_code: None,
        mark_as_shipped: false,
        tracks: vec![],
        comment: None,
        actor_admin_id: None,
        actor_name: None,
    };
    assert!(
        matches!(create_shipment(&app, order.id, &input).await, Err(GelyanError::Conflict { code, .. })
        if code == "insufficient_order_reservation")
    );

    // Seed a stock allocation sourced from overflow while preserving the original ledger.
    let mut tx = migrator.begin().await.expect("fixture transaction");
    sqlx::query("UPDATE inventory_items SET reserved_qty = reserved_qty + CASE source_code
        WHEN 'default' THEN -1 ELSE 1 END WHERE product_id = $1 AND source_code IN ('default', 'overflow')")
        .bind(product).execute(&mut *tx).await.expect("transfer fixture reservation");
    sqlx::query("INSERT INTO inventory_reservations (product_id, source_code, order_id, qty_delta, reason)
        VALUES ($1, 'default', $2, -1, 'source_reallocation'), ($1, 'overflow', $2, 1, 'source_reallocation')")
        .bind(product).bind(order.id).execute(&mut *tx).await.expect("reallocate fixture");
    tx.commit().await.expect("reservation transferred");

    let draft = create_shipment(&app, order.id, &input)
        .await
        .expect("ship from reserved source");
    assert_eq!(draft.source_code, "overflow");
    transition_shipment(
        &app,
        draft.id,
        &TransitionShipmentInput {
            status: ShipmentStatus::Canceled,
            delivered_at: None,
            comment: None,
            actor_admin_id: None,
            actor_name: None,
        },
    )
    .await
    .expect("restore the same source reservation");
    input.source_code = None;
    input.mark_as_shipped = true;
    let sent = create_shipment(&app, order.id, &input)
        .await
        .expect("dispatch from order's only available source");
    assert_eq!(sent.source_code, "overflow");

    let invoice = &list_order_invoices(&app, order.id).await.expect("invoice")[0];
    let registry = GelyanBuilder::new().build().expect("registry");
    create_credit_memo(
        &app,
        &registry,
        order.id,
        &CreateCreditMemoInput {
            invoice_id: invoice.id,
            items: vec![CreditMemoItemInput {
                order_item_id: order.items[0].id,
                qty: Decimal::ONE,
                return_to_stock: true,
            }],
            shipping_refund_excl_tax: Decimal::ZERO,
            adjustment: None,
            refund_mode: RefundMode::Offline,
            mark_offline_settled: false,
            bank_reference: None,
            reason: None,
            actor_admin_id: None,
            actor_name: None,
        },
    )
    .await
    .expect("physical return");
    let movements: Vec<(String, Decimal)> = sqlx::query_as(
        "SELECT reason, qty_delta FROM inventory_reservations WHERE order_id = $1 AND source_code = 'overflow'
           AND reason <> 'source_reallocation' ORDER BY id",
    ).bind(order.id).fetch_all(&app).await.expect("overflow journal");
    assert_eq!(
        movements,
        [
            ("shipment_created".to_owned(), -Decimal::ONE),
            ("shipment_canceled".to_owned(), Decimal::ONE),
            ("shipment_created".to_owned(), -Decimal::ONE),
            ("credit_memo_shipment_return".to_owned(), Decimal::ONE),
        ]
    );
    let (physical, reserved): (Decimal, Decimal) = sqlx::query_as(
        "SELECT quantity, reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'overflow'",
    ).bind(product).fetch_one(&app).await.expect("stock balances");
    assert_eq!((physical, reserved), (Decimal::TEN, Decimal::ONE));
}

// ============================================================================
// P1.2b review — orphaned Factur-X blob sweep (review finding on storage.rs)
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn p12b_orphaned_facturx_blob_sweep_removes_unreferenced_blob(migrator: PgPool) {
    let _demo = install_test_catalog(&migrator).await.expect("install demo");
    let app = connect_as_gelyan_app(&migrator).await;
    let admin_id = create_test_admin(&app).await;
    let product_id = find_first_physical_product_with_stock(&app).await;
    let order = place_and_pay_bank_order(&app, admin_id, &[(product_id, Decimal::ONE)]).await;
    let invoices = list_order_invoices(&app, order.id).await.expect("invoices");
    let inv = &invoices[0];

    let root = std::env::temp_dir().join(format!("gelyan-facturx-sweep-{}", Uuid::new_v4()));
    let storage = Arc::new(gelyan_core::media::LocalMediaStorage::new(&root));

    // Simulate a render job that wrote the blob, then dead-lettered before the seal UPDATE.
    sqlx::query(
        "UPDATE async_jobs SET status = 'dead' WHERE job_type = 'accounting.render_facturx_pdf'",
    )
    .execute(&migrator)
    .await
    .expect("dead-letter render job");
    let key: String = sqlx::query_scalar(
        r#"
        SELECT format('accounting/%s/invoices/%s/%s.pdf', i.legal_entity_id,
               EXTRACT(YEAR FROM (i.issued_at AT TIME ZONE COALESCE(i.seller_snapshot->>'timezone', le.timezone))::date)::int,
               i.invoice_number)
        FROM invoices i
        JOIN legal_entities le ON le.id = i.legal_entity_id
        WHERE i.id = $1
        "#,
    )
    .bind(inv.id)
    .fetch_one(&app)
    .await
    .expect("deterministic storage key");
    storage
        .put(&key, b"orphaned pdf".to_vec(), "application/pdf")
        .await
        .expect("put orphan blob");

    let removed =
        gelyan_core::accounting::facturx::sweep_orphaned_facturx_blobs(&app, storage.as_ref())
            .await
            .expect("sweep");
    assert!(removed >= 1, "the orphaned blob must be swept");
    assert!(storage.get(&key).await.unwrap().is_none());

    // A sealed document's blob is never swept: re-render, seal, sweep again.
    sqlx::query("DELETE FROM async_jobs WHERE job_type <> 'accounting.render_facturx_pdf'")
        .execute(&migrator)
        .await
        .expect("clear other jobs");
    assert_eq!(
        gelyan_core::accounting::facturx::recover_unsealed_documents(&app)
            .await
            .expect("re-enqueue"),
        1
    );
    let registry = GelyanBuilder::new()
        .with_media_storage(storage.clone())
        .build()
        .expect("registry");
    let worker = AsyncWorker::new(app.clone(), WorkerConfig::default(), &registry);
    assert!(matches!(
        worker.process_one().await.unwrap(),
        WorkerStepOutcome::Completed { .. }
    ));
    let sealed: Option<String> =
        sqlx::query_scalar("SELECT pdf_storage_key FROM invoices WHERE id = $1")
            .bind(inv.id)
            .fetch_one(&app)
            .await
            .expect("sealed key");
    assert_eq!(sealed.as_deref(), Some(key.as_str()));
    assert!(storage.get(&key).await.unwrap().is_some());
    let removed =
        gelyan_core::accounting::facturx::sweep_orphaned_facturx_blobs(&app, storage.as_ref())
            .await
            .expect("second sweep");
    assert_eq!(removed, 0);
    assert!(storage.get(&key).await.unwrap().is_some());

    tokio::fs::remove_dir_all(&root).await.ok();
}

// ============================================================================
// P1.2b review — EXECUTE hardening on the Factur-X functions (migration 0015)
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn p12b_facturx_functions_execute_grants_follow_hardening_pattern(migrator: PgPool) {
    // The runtime role keeps EXECUTE on both functions.
    let app = connect_as_gelyan_app(&migrator).await;
    let enqueued: i64 = sqlx::query_scalar("SELECT enqueue_unsealed_facturx_documents()")
        .fetch_one(&app)
        .await
        .expect("gelyan_app may call enqueue_unsealed_facturx_documents");
    assert_eq!(enqueued, 0);

    // PUBLIC no longer holds the default EXECUTE grant (non-privileged roles get
    // "permission denied"), while gelyan_app is granted explicitly.
    for function in [
        "enqueue_unsealed_facturx_documents()",
        "enqueue_anonymized_facturx_cleanup()",
    ] {
        let public: bool =
            sqlx::query_scalar("SELECT has_function_privilege('public', $1, 'EXECUTE')")
                .bind(function)
                .fetch_one(&migrator)
                .await
                .expect("has_function_privilege public");
        assert!(!public, "PUBLIC must not EXECUTE {function}");
        let app_role: bool =
            sqlx::query_scalar("SELECT has_function_privilege('gelyan_app', $1, 'EXECUTE')")
                .bind(function)
                .fetch_one(&migrator)
                .await
                .expect("has_function_privilege gelyan_app");
        assert!(app_role, "gelyan_app must EXECUTE {function}");
    }
}
