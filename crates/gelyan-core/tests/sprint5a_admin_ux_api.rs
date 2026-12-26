use std::str::FromStr;

use gelyan_core::{
    AdminOrderListFilter, AdminOrderSort, AdminOrderView, AdminProductListFilter,
    AdminProductStockState, AdminProductView, ConfirmBankTransferInput, CreateAdminInput,
    CreateAdminProductInput, CreateProductPriceInput, CreateProductPromotionInput,
    CreateTaxRuleInput, DashboardContext, PlaceOrderInput, ProductChannelInput,
    ProductCompletenessIssue, ProductInventoryInput, ProductTranslationInput,
    RecordLateWireRefundInput, ScheduleTaxRateChangeInput, SearchServiceStatus, StripeServiceMode,
    TaxRuleListFilter, UpdateAdminProductInput, WorkerHeartbeat, WorkerServiceStatus,
    add_cart_item, add_order_comment, cancel_order, confirm_bank_transfer, count_admin_order_views,
    count_admin_product_views, create_admin_product, create_admin_user, create_product_price,
    create_product_promotion, create_tax_rule, delete_tax_rule, get_admin_dashboard,
    get_admin_order_detail, get_admin_product, get_admin_product_for_store, hold_order,
    install_test_catalog, list_admin_orders, list_admin_products, list_admin_scopes,
    list_tax_classes, list_tax_rules, place_order, record_late_bank_transfer_refund,
    schedule_tax_rate_change, unhold_order, update_admin_product,
};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{Address, CurrencyCode, GelyanError, OrderNextAction};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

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

fn fr_addr(first: &str, last: &str, company: Option<&str>) -> Address {
    Address {
        first_name: first.to_owned(),
        last_name: last.to_owned(),
        company: company.map(str::to_owned),
        street_line1: "12 Rue de la Paix".to_owned(),
        street_line2: None,
        city: "Paris".to_owned(),
        region: Some("Île-de-France".to_owned()),
        postcode: "75002".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn place_bank_order_custom(
    pool: &PgPool,
    product_id: Uuid,
    email: &str,
    first: &str,
    last: &str,
    company: Option<&str>,
    siren: Option<&str>,
    qty: i64,
) -> gelyan_core::PlaceOrderOutput {
    let cart = add_cart_item(pool, None, None, product_id, Decimal::from(qty), json!({}))
        .await
        .expect("add cart item");
    let provider = BankTransferProvider::demo();
    place_order(
        pool,
        &PlaceOrderInput {
            pricing_revision: None,
            cart_token: cart.cart_token.expect("token"),
            customer_email: email.to_owned(),
            customer_first_name: first.to_owned(),
            customer_last_name: last.to_owned(),
            billing_address: fr_addr(first, last, company),
            shipping_address: Some(fr_addr(first, last, company)),
            buyer_company_name: company.map(str::to_owned),
            buyer_siren: siren.map(str::to_owned),
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: cart.cart.grand_total,
        },
        &provider,
    )
    .await
    .expect("place order")
}

async fn create_test_admin(pool: &PgPool) -> Uuid {
    create_admin_user(
        pool,
        &CreateAdminInput {
            email: "ops.s5@gelyan.test".to_owned(),
            password: "StrongPassword!12345".to_owned(),
            first_name: "Camille".to_owned(),
            last_name: "Dupont".to_owned(),
            role_code: "super_admin".to_owned(),
        },
    )
    .await
    .expect("create admin")
    .id
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn dashboard_search_uses_due_jobs_and_real_completion_times(pool: PgPool) {
    let app = connect_as_gelyan_app(&pool).await;
    install_test_catalog(&app).await.unwrap();
    sqlx::query(
        "INSERT INTO async_jobs (job_type, payload, run_at) SELECT 'search.upsert_product', '{}', now() + interval '1 day' FROM generate_series(1, 21)",
    ).execute(&app).await.unwrap();
    let done_at = OffsetDateTime::now_utc() - Duration::minutes(1);
    sqlx::query(
        "INSERT INTO async_jobs (job_type, payload, status, created_at, completed_at) VALUES ('search.upsert_product', '{}', 'completed', now() - interval '1 day', $1)",
    ).bind(done_at).execute(&app).await.unwrap();
    let ctx = DashboardContext {
        demo_mode: true,
        search_engine: Some(std::sync::Arc::new(gelyan_ext::NoopSearchEngine)),
        stripe_provider: None,
        worker_heartbeat: None,
    };
    let dash = get_admin_dashboard(&app, &ctx).await.unwrap();
    assert_eq!(dash.services.search.status, SearchServiceStatus::Ok);
    assert_eq!(dash.services.search.pending_jobs, 0);
    assert_eq!(
        dash.services
            .search
            .last_synced_at
            .unwrap()
            .unix_timestamp(),
        done_at.unix_timestamp()
    );
    assert_eq!(dash.services.worker.status, WorkerServiceStatus::Disabled);

    sqlx::query("INSERT INTO async_jobs (job_type, payload, status) VALUES ('search.upsert_product', '{}', 'dead')")
        .execute(&app).await.unwrap();
    assert_eq!(
        get_admin_dashboard(&app, &ctx)
            .await
            .unwrap()
            .services
            .search
            .status,
        SearchServiceStatus::Lagging
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn dashboard_counts_only_recent_settled_receipts_by_currency(pool: PgPool) {
    let app = connect_as_gelyan_app(&pool).await;
    let demo = install_test_catalog(&app).await.expect("demo fixtures");
    let mut placed = Vec::new();
    for suffix in ["pending", "eur", "usd", "old"] {
        placed.push(
            place_bank_order_custom(
                &app,
                demo.demo_product_id,
                &format!("{suffix}@example.test"),
                "Camille",
                "Martin",
                None,
                None,
                1,
            )
            .await,
        );
    }
    for (index, order) in placed.iter().enumerate().skip(1) {
        let date = OffsetDateTime::now_utc() - Duration::days(if index == 3 { 8 } else { 1 });
        confirm_bank_transfer(
            &app,
            order.order_id,
            &ConfirmBankTransferInput {
                received_amount: order.grand_total,
                bank_reference: None,
                received_at: Some(date),
                comment: None,
                admin_id: None,
            },
        )
        .await
        .expect("confirm");
    }
    // Fixtures for an imported second-currency receipt and a partial refund on the EUR receipt.
    // `currency_code` is frozen by `trg_orders_financial_immutability` (Lot D, M9): the owner
    // briefly lifts the guard to fabricate an imported second-currency receipt and a partially
    // refunded receipt whose `total_paid` is below the order total.
    let mut fixture = pool.begin().await.unwrap();
    sqlx::query("ALTER TABLE orders DISABLE TRIGGER trg_orders_financial_immutability")
        .execute(&mut *fixture)
        .await
        .unwrap();
    sqlx::query("UPDATE orders SET currency_code = 'USD', total_paid = 50 WHERE id = $1")
        .bind(placed[2].order_id)
        .execute(&mut *fixture)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE orders SET total_paid = 80, total_refunded = 10, payment_status = 'partially_refunded' WHERE id = $1",
    )
    .bind(placed[1].order_id)
    .execute(&mut *fixture)
    .await
    .unwrap();
    sqlx::query("ALTER TABLE orders ENABLE TRIGGER trg_orders_financial_immutability")
        .execute(&mut *fixture)
        .await
        .unwrap();
    fixture.commit().await.unwrap();

    let dashboard = get_admin_dashboard(
        &app,
        &DashboardContext {
            demo_mode: true,
            search_engine: None,
            stripe_provider: None,
            worker_heartbeat: None,
        },
    )
    .await
    .expect("dashboard");
    let activity = dashboard.activity_7d;
    assert_eq!(activity.orders_count, 2);
    assert_eq!(activity.pending_bank_transfers, 1);
    assert_eq!(activity.items_per_order, "1");
    assert_eq!(activity.by_currency.len(), 2);
    assert_eq!(activity.by_currency[0].currency_code, CurrencyCode::EUR);
    assert_eq!(activity.by_currency[0].revenue_display, "70,00\u{202F}€");
    assert_eq!(activity.by_currency[1].currency_code, CurrencyCode::USD);
    assert_eq!(activity.by_currency[1].orders_count, 1);
    assert_eq!(
        activity.by_currency[1].revenue_display,
        activity.by_currency[1].average_basket_display
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn next_action_priority_dashboard_and_view_counts_stay_strictly_consistent(pool: PgPool) {
    let app = connect_as_gelyan_app(&pool).await;
    let demo = install_test_catalog(&app).await.expect("install demo");
    let admin_id = create_test_admin(&app).await;

    // Order 1: bank_transfer pending -> confirm_bank_transfer (needs_action)
    let o_wire = place_bank_order_custom(
        &app,
        demo.demo_product_id,
        "wire@example.test",
        "Alice",
        "Martin",
        Some("Atelier Nord SAS"),
        Some("892345678"),
        1,
    )
    .await;

    // Order 2: bank_transfer confirmed & paid & unfulfilled -> prepare_shipment (needs_action)
    let o_ship = place_bank_order_custom(
        &app,
        demo.demo_product_id,
        "ship@example.test",
        "Bruno",
        "Bernard",
        None,
        None,
        1,
    )
    .await;
    confirm_bank_transfer(
        &app,
        o_ship.order_id,
        &ConfirmBankTransferInput {
            received_amount: o_ship.grand_total,
            bank_reference: Some("VIR-SHIP-01".to_owned()),
            received_at: None,
            comment: Some("Reçu".to_owned()),
            admin_id: Some(admin_id),
        },
    )
    .await
    .expect("confirm ship wire");

    // Order 3: paid & held -> resume_on_hold (beats prepare_shipment per §5.2 priority)
    let o_hold = place_bank_order_custom(
        &app,
        demo.demo_product_id,
        "hold@example.test",
        "Chloé",
        "Leroy",
        None,
        None,
        1,
    )
    .await;
    confirm_bank_transfer(
        &app,
        o_hold.order_id,
        &ConfirmBankTransferInput {
            received_amount: o_hold.grand_total,
            bank_reference: Some("VIR-HOLD-01".to_owned()),
            received_at: None,
            comment: None,
            admin_id: Some(admin_id),
        },
    )
    .await
    .expect("confirm hold wire");
    hold_order(
        &app,
        o_hold.order_id,
        Some("Vérification adresse"),
        Some(admin_id),
    )
    .await
    .expect("hold order");

    // Order 4: canceled + late wire recorded -> review_refund (highest priority, needs_action)
    let o_refund = place_bank_order_custom(
        &app,
        demo.demo_product_id,
        "refund@example.test",
        "David",
        "Morel",
        None,
        None,
        1,
    )
    .await;
    cancel_order(
        &app,
        o_refund.order_id,
        Some("Annulée client"),
        Some(admin_id),
    )
    .await
    .expect("cancel order");
    record_late_bank_transfer_refund(
        &app,
        o_refund.order_id,
        &RecordLateWireRefundInput {
            received_amount: o_refund.grand_total,
            bank_reference: Some("LATE-VIR-01".to_owned()),
            comment: Some("Virement tardif".to_owned()),
            admin_id: Some(admin_id),
        },
    )
    .await
    .expect("record late wire");

    // Order 5: shipped, untracked and ready for explicit completion.
    let o_complete = place_bank_order_custom(
        &app,
        demo.demo_product_id,
        "shipped@example.test",
        "Élodie",
        "Petit",
        None,
        None,
        1,
    )
    .await;
    confirm_bank_transfer(
        &app,
        o_complete.order_id,
        &ConfirmBankTransferInput {
            received_amount: o_complete.grand_total,
            bank_reference: Some("VIR-COMP-01".to_owned()),
            received_at: None,
            comment: None,
            admin_id: Some(admin_id),
        },
    )
    .await
    .expect("confirm complete wire");
    let shipment = gelyan_core::create_shipment(
        &app,
        o_complete.order_id,
        &gelyan_core::CreateShipmentInput {
            items: None,
            source_code: None,
            carrier_code: None,
            method_code: None,
            mark_as_shipped: true,
            tracks: vec![gelyan_core::ShipmentTrackInput {
                carrier_code: "postal".to_owned(),
                tracking_number: "TRACKED-TEST".to_owned(),
                tracking_url: None,
            }],
            comment: None,
            actor_admin_id: Some(admin_id),
            actor_name: None,
        },
    )
    .await
    .expect("tracked shipment");
    let complete = gelyan_core::TransitionOrderAxesInput {
        order_status: Some(gelyan_types::OrderStatus::Completed),
        fulfillment_status: None,
        comment: None,
        admin_id: Some(admin_id),
    };
    assert_eq!(
        get_admin_order_detail(&app, o_complete.order_id)
            .await
            .expect("tracked detail")
            .next_action,
        OrderNextAction::None,
    );
    assert!(
        gelyan_core::transition_order_axes(&app, o_complete.order_id, &complete)
            .await
            .is_err()
    );
    gelyan_core::delete_shipment_track(&app, shipment.id, shipment.tracks[0].id)
        .await
        .expect("remove erroneous tracking number");
    assert_eq!(
        get_admin_order_detail(&app, o_complete.order_id)
            .await
            .expect("untracked detail")
            .next_action,
        OrderNextAction::Complete,
    );

    // Order 6: canceled cleanly (no anomaly) -> none (NOT needs_action)
    let o_canceled = place_bank_order_custom(
        &app,
        demo.demo_product_id,
        "cancel@example.test",
        "François",
        "Roux",
        None,
        None,
        1,
    )
    .await;
    cancel_order(&app, o_canceled.order_id, Some("Doublon"), Some(admin_id))
        .await
        .expect("cancel clean");

    // Verify exact `next_action` on each order detail
    assert_eq!(
        get_admin_order_detail(&app, o_wire.order_id)
            .await
            .unwrap()
            .next_action,
        OrderNextAction::ConfirmBankTransfer
    );
    assert_eq!(
        get_admin_order_detail(&app, o_ship.order_id)
            .await
            .unwrap()
            .next_action,
        OrderNextAction::PrepareShipment
    );
    assert_eq!(
        get_admin_order_detail(&app, o_hold.order_id)
            .await
            .unwrap()
            .next_action,
        OrderNextAction::ResumeOnHold
    );
    assert_eq!(
        get_admin_order_detail(&app, o_refund.order_id)
            .await
            .unwrap()
            .next_action,
        OrderNextAction::ReviewRefund
    );
    assert_eq!(
        get_admin_order_detail(&app, o_complete.order_id)
            .await
            .unwrap()
            .next_action,
        OrderNextAction::Complete
    );
    assert_eq!(
        get_admin_order_detail(&app, o_canceled.order_id)
            .await
            .unwrap()
            .next_action,
        OrderNextAction::None
    );

    // Verify strict precedence: if a bank-transfer pending order is also placed on_hold,
    // `confirm_bank_transfer` still takes precedence over `resume_on_hold` per §5.2!
    let o_wire_hold = place_bank_order_custom(
        &app,
        demo.demo_product_id,
        "wirehold@example.test",
        "Gaspard",
        "Blanc",
        None,
        None,
        1,
    )
    .await;
    hold_order(
        &app,
        o_wire_hold.order_id,
        Some("En attente"),
        Some(admin_id),
    )
    .await
    .expect("hold wire order");
    assert_eq!(
        get_admin_order_detail(&app, o_wire_hold.order_id)
            .await
            .unwrap()
            .next_action,
        OrderNextAction::ConfirmBankTransfer
    );
    unhold_order(&app, o_wire_hold.order_id, Some("Reprise"), Some(admin_id))
        .await
        .expect("unhold wire order");
    cancel_order(
        &app,
        o_wire_hold.order_id,
        Some("Nettoyage"),
        Some(admin_id),
    )
    .await
    .expect("cancel wire order");

    // Verify single-predicate consistency across list, view-counts, and dashboard!
    let (needs_action_rows, needs_action_total) = list_admin_orders(
        &app,
        &AdminOrderListFilter {
            view: Some(AdminOrderView::NeedsAction),
            limit: 50,
            offset: 0,
            ..AdminOrderListFilter::default()
        },
    )
    .await
    .expect("list needs_action");
    let counts = count_admin_order_views(&app, &AdminOrderListFilter::default())
        .await
        .expect("count views");

    let hb = WorkerHeartbeat::new();
    hb.beat();
    let dash = get_admin_dashboard(
        &app,
        &DashboardContext {
            demo_mode: true,
            search_engine: None,
            stripe_provider: None,
            worker_heartbeat: Some(&hb),
        },
    )
    .await
    .expect("get dashboard");

    assert_eq!(needs_action_total, 5);
    assert_eq!(needs_action_rows.len(), 5);
    assert_eq!(counts.needs_action, needs_action_total);
    assert_eq!(dash.todo_total, needs_action_total);
    assert_eq!(dash.todo.len(), 5);
    assert!(
        dash.todo
            .iter()
            .any(|item| item.order_id == o_complete.order_id
                && item.next_action == OrderNextAction::Complete)
    );
    assert!(
        needs_action_rows.iter().any(
            |row| row.id == o_complete.order_id && row.next_action == OrderNextAction::Complete
        )
    );
    let completed = gelyan_core::transition_order_axes(&app, o_complete.order_id, &complete)
        .await
        .expect("complete untracked shipment from projected action");
    assert_eq!(completed.order_status, gelyan_types::OrderStatus::Completed);
    assert_eq!(completed.next_action, OrderNextAction::None);
    assert_eq!(counts.all, 7);
    assert_eq!(counts.awaiting_payment, 1);
    assert_eq!(counts.to_ship, 1);
    assert_eq!(counts.on_hold, 1);
    assert_eq!(counts.canceled, 3);
    assert!(dash.demo_mode);
    assert_eq!(dash.services.worker.status, WorkerServiceStatus::Ok);
    assert_eq!(dash.services.search.status, SearchServiceStatus::Down);
    assert_eq!(dash.services.stripe_mode, StripeServiceMode::Disabled);
    assert_eq!(dash.activity_7d.pending_bank_transfers, 1);
    assert_eq!(dash.activity_7d.orders_count, 3); // Only settled orders enter activity.

    // Verify `actor_display` on order history (`Boutique`, `Camille Dupont`, `Système`)
    add_order_comment(&app, o_ship.order_id, "Note interne", Some(admin_id))
        .await
        .expect("add admin note");
    add_order_comment(&app, o_ship.order_id, "Note système", None)
        .await
        .expect("add system note");
    sqlx::query("UPDATE admin_users SET first_name = 'Renamed' WHERE id = $1")
        .bind(admin_id)
        .execute(&pool)
        .await
        .unwrap();
    let detail = get_admin_order_detail(&app, o_ship.order_id)
        .await
        .expect("detail");
    assert_eq!(detail.store_name, "Boutique France");
    assert!(
        detail
            .history
            .iter()
            .any(|h| h.comment.as_deref() == Some("Order placed") && h.actor_display == "Boutique")
    );
    assert!(detail.history.iter().any(
        |h| h.comment.as_deref() == Some("Note interne") && h.actor_display == "Camille Dupont"
    ));
    assert!(
        detail
            .history
            .iter()
            .any(|h| h.comment.as_deref() == Some("Note système") && h.actor_display == "Système")
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn order_list_search_escaping_date_range_and_sorting(pool: PgPool) {
    let app = connect_as_gelyan_app(&pool).await;
    let demo = install_test_catalog(&app).await.expect("install demo");

    let o1 = place_bank_order_custom(
        &app,
        demo.demo_product_id,
        "camille.b2b@atelier-nord.fr",
        "Camille",
        "Laurent",
        Some("Atelier_100%_Nord"),
        Some("892345678"),
        1,
    )
    .await;
    let o2 = place_bank_order_custom(
        &app,
        demo.demo_product_id,
        "other@example.test",
        "Luc",
        "Durand",
        Some("Autre Société"),
        Some("111222333"),
        3,
    )
    .await;

    // Search by SIREN
    let (by_siren, total) = list_admin_orders(
        &app,
        &AdminOrderListFilter {
            q: Some("892345678".to_owned()),
            limit: 20,
            ..AdminOrderListFilter::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(total, 1);
    assert_eq!(by_siren[0].id, o1.order_id);
    assert_eq!(by_siren[0].buyer_siren.as_deref(), Some("892345678"));
    assert_eq!(
        by_siren[0].payment_method_title.as_deref(),
        Some("Virement bancaire (Démo)")
    );

    // Search by order number prefix
    let prefix = o2.order_number.chars().take(12).collect::<String>();
    let (by_prefix, _) = list_admin_orders(
        &app,
        &AdminOrderListFilter {
            q: Some(prefix),
            limit: 20,
            ..AdminOrderListFilter::default()
        },
    )
    .await
    .unwrap();
    assert!(by_prefix.iter().any(|r| r.id == o2.order_id));

    // Wildcard escaping: `%` and `_` must match literally, NOT act as wildcards
    let (literal_percent, total_pct) = list_admin_orders(
        &app,
        &AdminOrderListFilter {
            q: Some("100%".to_owned()),
            limit: 20,
            ..AdminOrderListFilter::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(total_pct, 1);
    assert_eq!(literal_percent[0].id, o1.order_id);

    let (_, total_fake_wildcard) = list_admin_orders(
        &app,
        &AdminOrderListFilter {
            q: Some("%%%".to_owned()),
            limit: 20,
            ..AdminOrderListFilter::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(total_fake_wildcard, 0);

    // Query > 100 chars rejected with Validation 422
    let err = list_admin_orders(
        &app,
        &AdminOrderListFilter {
            q: Some("a".repeat(101)),
            limit: 20,
            ..AdminOrderListFilter::default()
        },
    )
    .await
    .expect_err("q > 100 must fail");
    assert!(matches!(err, GelyanError::Validation { .. }));

    // Sort by total desc vs asc
    let (desc, _) = list_admin_orders(
        &app,
        &AdminOrderListFilter {
            sort: Some(AdminOrderSort::TotalDesc),
            limit: 20,
            ..AdminOrderListFilter::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(desc[0].id, o2.order_id);
    assert_eq!(desc[1].id, o1.order_id);

    // Half-open date window `[created_from, created_to)`
    let future_from = OffsetDateTime::now_utc() + Duration::hours(1);
    let (_, future_total) = list_admin_orders(
        &app,
        &AdminOrderListFilter {
            created_from: Some(future_from),
            limit: 20,
            ..AdminOrderListFilter::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(future_total, 0);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn products_completeness_stock_filters_lowest_30d_and_tier_discount(pool: PgPool) {
    let app = connect_as_gelyan_app(&pool).await;
    let demo = install_test_catalog(&app).await.expect("install demo");

    let scopes = list_admin_scopes(&app).await.expect("scopes");
    let channel_id = scopes[0].id;
    let store_id = scopes[0].stores[0].id;
    assert!(
        !scopes[0].stores[0].base_url.is_empty(),
        "scopes must expose base_url"
    );

    let tax_class_id: Uuid =
        sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(&app)
            .await
            .expect("tax class");
    let attr_set_id: Uuid =
        sqlx::query_scalar("SELECT id FROM attribute_sets ORDER BY code ASC LIMIT 1")
            .fetch_one(&app)
            .await
            .expect("attr set");

    // Create an incomplete draft product with low stock (available=2 <= threshold=5), no image, no GPSR, no category
    let draft = create_admin_product(
        &app,
        &CreateAdminProductInput {
            rapidly_perishable: false,
            product_type: None,
            sku: "S5-INCOMPLETE-LOW".to_owned(),
            attribute_set_id: attr_set_id,
            tax_class_id,
            status: "draft".to_owned(),
            visibility: "catalog_search".to_owned(),
            weight_grams: Some(250),
            unit_measure: None,
            unit_quantity: None,
            is_withdrawal_excluded: false,
            withdrawal_exclusion_reason: None,
            gpsr_manufacturer: None,
            gpsr_eu_responsible: None,
            gpsr_safety_warnings_i18n: None,
            attributes: json!({}),
            channels: vec![ProductChannelInput {
                channel_id,
                is_enabled: true,
            }],
            translations: vec![ProductTranslationInput {
                store_id,
                name: "Brouillon Incomplet".to_owned(),
                slug: "brouillon-incomplet-s5".to_owned(),
                short_description: None,
                description: None,
                meta_title: None,
                meta_description: None,
                attributes_i18n: json!({}),
            }],
            category_ids: vec![],
            inventory: Some(ProductInventoryInput {
                quantity: Decimal::from(2),
                manage_stock: true,
                allow_backorder: false,
                low_stock_threshold: Some(Decimal::from(5)),
            }),
            initial_price: None,
        },
    )
    .await
    .expect("create draft");

    let renamed = update_admin_product(
        &app,
        draft.id,
        &UpdateAdminProductInput {
            sku: Some("S5-INCOMPLETE-RENAMED".to_owned()),
            ..UpdateAdminProductInput::default()
        },
    )
    .await
    .expect("rename a never-published draft");
    assert_eq!(renamed.sku, "S5-INCOMPLETE-RENAMED");
    let existing_sku: String =
        sqlx::query_scalar("SELECT sku FROM products WHERE id <> $1 LIMIT 1")
            .bind(draft.id)
            .fetch_one(&app)
            .await
            .expect("existing SKU");
    assert!(matches!(
        update_admin_product(&app, draft.id, &UpdateAdminProductInput {
            sku: Some(existing_sku), ..UpdateAdminProductInput::default()
        }).await,
        Err(GelyanError::Conflict { code, .. }) if code == "product_sku_already_exists"
    ));
    let published_id: Uuid =
        sqlx::query_scalar("SELECT id FROM products WHERE status = 'active' LIMIT 1")
            .fetch_one(&app)
            .await
            .expect("published product");
    assert!(matches!(
        update_admin_product(&app, published_id, &UpdateAdminProductInput {
            sku: Some("S5-MUST-NOT-RENAME".to_owned()), ..UpdateAdminProductInput::default()
        }).await,
        Err(GelyanError::Conflict { code, .. }) if code == "product_sku_locked"
    ));

    // Add a base price of 100,00 € and a tier price for min_qty=5 at 90,00 € (-10 %)
    let now = OffsetDateTime::now_utc();
    create_product_price(
        &app,
        draft.id,
        &CreateProductPriceInput {
            channel_id,
            customer_group_id: None,
            min_qty: Decimal::ONE,
            currency_code: CurrencyCode::EUR,
            tax_included: true,
            price: Decimal::from(100),
            valid_from: now - Duration::days(2),
            valid_to: None,
            close_overlapping_open: false,
        },
    )
    .await
    .expect("create base price");

    let tier = create_product_price(
        &app,
        draft.id,
        &CreateProductPriceInput {
            channel_id,
            customer_group_id: None,
            min_qty: Decimal::from(5),
            currency_code: CurrencyCode::EUR,
            tax_included: true,
            price: Decimal::from(90),
            valid_from: now - Duration::days(2),
            valid_to: None,
            close_overlapping_open: false,
        },
    )
    .await
    .expect("create tier price");
    assert_eq!(tier.discount_display.as_deref(), Some("-10\u{202F}%"));

    // A draft's prepared prices are not evidence of an actual offer.
    let detail_no_promo = get_admin_product(&app, draft.id).await.expect("get detail");
    assert!(detail_no_promo.lowest_price_30d_display.is_none());
    let before_launch = count_admin_product_views(&app, &AdminProductListFilter::default())
        .await
        .expect("product counts including the draft");
    assert!(before_launch.draft >= 1);
    assert!(
        detail_no_promo
            .completeness_issues
            .contains(&ProductCompletenessIssue::MissingImage)
    );
    assert!(
        detail_no_promo
            .completeness_issues
            .contains(&ProductCompletenessIssue::MissingGpsrManufacturer)
    );
    assert!(
        detail_no_promo
            .completeness_issues
            .contains(&ProductCompletenessIssue::MissingCategory)
    );

    create_product_promotion(
        &app,
        draft.id,
        &CreateProductPromotionInput {
            channel_id,
            customer_group_id: None,
            currency_code: CurrencyCode::EUR,
            tax_included: true,
            promotional_price: Decimal::from(70),
            valid_from: now - Duration::hours(5),
            valid_to: Some(now - Duration::hours(2)),
        },
    )
    .await
    .expect("expired flash sale");
    let other_channel: Uuid = sqlx::query_scalar(
        "INSERT INTO channels (legal_entity_id, code, name, base_currency, default_country) SELECT legal_entity_id, 'usd', 'Other channel', 'USD', default_country FROM channels WHERE id = $1 RETURNING id",
    ).bind(channel_id).fetch_one(&app).await.expect("second channel");
    sqlx::query("INSERT INTO product_channels (product_id, channel_id) VALUES ($1, $2)")
        .bind(draft.id)
        .bind(other_channel)
        .execute(&app)
        .await
        .unwrap();
    create_product_promotion(
        &app,
        draft.id,
        &CreateProductPromotionInput {
            channel_id: other_channel,
            customer_group_id: None,
            currency_code: CurrencyCode::USD,
            tax_included: true,
            promotional_price: Decimal::from(25),
            valid_from: now - Duration::hours(1),
            valid_to: Some(now + Duration::days(3)),
        },
    )
    .await
    .expect("another channel's promotion");

    let other_store: Uuid = sqlx::query_scalar(
        "INSERT INTO stores (channel_id, code, name, base_url) VALUES ($1, 'usd', 'Other store', 'https://other.example.test') RETURNING id",
    ).bind(other_channel).fetch_one(&app).await.expect("second store");
    assert!(
        get_admin_product_for_store(&app, draft.id, Some(other_store))
            .await
            .unwrap()
            .omnibus
            .is_none(),
        "an unpriced store does not inherit the default channel's price"
    );
    create_product_price(
        &app,
        draft.id,
        &CreateProductPriceInput {
            channel_id: other_channel,
            customer_group_id: None,
            min_qty: Decimal::ONE,
            currency_code: CurrencyCode::USD,
            tax_included: true,
            price: Decimal::from(30),
            valid_from: now - Duration::days(2),
            valid_to: None,
            close_overlapping_open: false,
        },
    )
    .await
    .expect("other channel price");
    update_admin_product(
        &app,
        draft.id,
        &UpdateAdminProductInput {
            unit_measure: Some(Some("l".to_owned())),
            unit_quantity: Some(Some(Decimal::from(2))),
            ..UpdateAdminProductInput::default()
        },
    )
    .await
    .expect("unit pricing");
    // Add an active promotion at 80,00 € and check on_sale filter & active_promotion summary
    create_product_promotion(
        &app,
        draft.id,
        &CreateProductPromotionInput {
            channel_id,
            customer_group_id: None,
            currency_code: CurrencyCode::EUR,
            tax_included: true,
            promotional_price: Decimal::from(80),
            valid_from: now - Duration::hours(1),
            valid_to: Some(now + Duration::days(5)),
        },
    )
    .await
    .expect("create promo");

    sqlx::query("UPDATE products SET status='active' WHERE id=$1")
        .bind(draft.id)
        .execute(&app)
        .await
        .unwrap();
    let launch = get_admin_product(&app, draft.id)
        .await
        .unwrap()
        .omnibus
        .unwrap();
    assert!(!launch.show_discount_badge);
    assert!(launch.reference_price.is_none());
    // Simulate a genuinely published catalog for the rest of the Admin fixture.
    sqlx::query(
        "UPDATE product_publications SET offered=tstzrange($2,NULL,'[)') WHERE product_id=$1",
    )
    .bind(draft.id)
    .bind(now - Duration::days(2))
    .execute(&pool)
    .await
    .unwrap();
    let other_detail = get_admin_product_for_store(&app, draft.id, Some(other_store))
        .await
        .unwrap();
    let effective = other_detail.omnibus.unwrap().current_price;
    assert_eq!(effective.currency, CurrencyCode::USD);
    assert_eq!(effective.amount, Decimal::from(25));
    assert_eq!(
        other_detail.unit_price.unwrap().unit_price.currency,
        CurrencyCode::USD
    );
    assert!(
        other_detail
            .lowest_price_30d_display
            .unwrap()
            .contains("25,00")
    );

    let (low_rows, low_total) = list_admin_products(
        &app,
        &AdminProductListFilter {
            stock_state: Some(AdminProductStockState::Low),
            limit: 50,
            ..AdminProductListFilter::default()
        },
    )
    .await
    .expect("list low stock");
    assert_eq!(low_total, 1);
    assert_eq!(low_rows[0].id, draft.id);
    assert!(low_rows[0].is_low_stock);
    assert!(low_rows[0].is_on_sale);
    assert_eq!(
        low_rows[0]
            .active_promotion
            .as_ref()
            .map(|p| p.price_display.as_str()),
        Some("80,00\u{202F}€")
    );

    let promo = low_rows[0].active_promotion.as_ref().unwrap();
    assert!(promo.reference_price_display.is_none());
    assert!(promo.compliance_warning.is_some());
    let detail = get_admin_product(&app, draft.id).await.unwrap();
    assert_eq!(
        detail.lowest_price_30d_display.as_deref(),
        Some("70,00\u{202F}€")
    );
    assert_eq!(
        detail
            .prices
            .iter()
            .find(|price| price.id == tier.id)
            .unwrap()
            .discount_display,
        tier.discount_display
    );

    let (incomplete_rows, incomplete_total) = list_admin_products(
        &app,
        &AdminProductListFilter {
            view: Some(AdminProductView::NeedsCompletion),
            limit: 50,
            ..AdminProductListFilter::default()
        },
    )
    .await
    .expect("list incomplete");
    let counts = count_admin_product_views(&app, &AdminProductListFilter::default())
        .await
        .expect("product view counts");
    assert_eq!(counts.needs_completion, incomplete_total);
    assert!(incomplete_rows.iter().any(|p| p.id == draft.id));
    assert!(counts.all >= 2);
    assert_eq!(counts.active, before_launch.active + 1);
    assert_eq!(counts.draft, before_launch.draft - 1);

    // Suppress unused demo binding warning while confirming demo product is listed
    assert!(counts.all > 0 && demo.demo_product_id != draft.id);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn schedule_tax_rate_change_is_atomic_dst_safe_and_guards_overlaps(pool: PgPool) {
    let app = connect_as_gelyan_app(&pool).await;
    install_test_catalog(&app).await.expect("install demo");

    let rules = list_tax_rules(
        &app,
        &TaxRuleListFilter {
            country_code: Some("FR".to_owned()),
            active_only: true,
            ..TaxRuleListFilter::default()
        },
    )
    .await
    .expect("list FR rules");
    let reduced = rules
        .iter()
        .find(|r| r.product_tax_class_code == "product_reduced_5_5")
        .expect("FR 5.5% rule");
    assert_eq!(reduced.rate_display, "5,5\u{202F}%");

    let future_year = OffsetDateTime::now_utc().year() + 2;
    for (rate, date) in [
        ("99.99996", format!("{future_year}-01-01")),
        ("-1", format!("{future_year}-01-01")),
        ("5.5", format!("{future_year}-01-01")),
        ("7", format!("{future_year}-01-01T10:00:00+01:00")),
        ("7", format!("{future_year}0101")),
    ] {
        let error = schedule_tax_rate_change(
            &app,
            reduced.id,
            &ScheduleTaxRateChangeInput {
                new_rate: Decimal::from_str(rate).unwrap(),
                effective_from: date,
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(error, GelyanError::Validation { .. }));
    }

    // 1. Reject past date with 422
    let past_err = schedule_tax_rate_change(
        &app,
        reduced.id,
        &ScheduleTaxRateChangeInput {
            new_rate: Decimal::from(7),
            effective_from: "2020-01-01".to_owned(),
        },
    )
    .await
    .expect_err("past date must fail");
    assert!(matches!(past_err, GelyanError::Validation { .. }));

    // 2. Schedule winter CET switchover (2028-01-01 00:00 Europe/Paris == 2027-12-31T23:00:00Z)
    let scheduled = schedule_tax_rate_change(
        &app,
        reduced.id,
        &ScheduleTaxRateChangeInput {
            new_rate: Decimal::from_str("7.0").unwrap(),
            effective_from: format!("{future_year}-01-01"),
        },
    )
    .await
    .expect("schedule winter switchover");
    assert_eq!(
        scheduled.closed_rule.valid_to,
        Some(scheduled.scheduled_rule.valid_from)
    );
    assert_eq!(scheduled.scheduled_rule.valid_from.year(), future_year - 1);
    assert_eq!(scheduled.scheduled_rule.valid_from.hour(), 23);
    assert_eq!(scheduled.scheduled_rule.rate_display, "7\u{202F}%");
    assert!(scheduled.scheduled_rule.valid_to.is_none());

    // 3. Reject overlapping / already-scheduled change on the now-closed rule with 409 tax_rule_overlap
    let overlap_err = schedule_tax_rate_change(
        &app,
        reduced.id,
        &ScheduleTaxRateChangeInput {
            new_rate: Decimal::from(8),
            effective_from: format!("{future_year}-06-01"),
        },
    )
    .await
    .expect_err("scheduling on already-closed rule past valid_to must fail");
    assert!(
        matches!(overlap_err, GelyanError::Conflict { ref code, .. } if code == "tax_rule_overlap"),
        "expected tax_rule_overlap, got {overlap_err:?}"
    );

    // 4. Schedule summer CEST switchover on the newly created successor rule
    // (2028-07-01 00:00 Europe/Paris == 2028-06-30T22:00:00Z — DST offset UTC+2!)
    let summer_input = ScheduleTaxRateChangeInput {
        new_rate: Decimal::from_str("6.5").unwrap(),
        effective_from: format!("{future_year}-07-01"),
    };
    let (a, b) = tokio::join!(
        schedule_tax_rate_change(&app, scheduled.scheduled_rule.id, &summer_input),
        schedule_tax_rate_change(&app, scheduled.scheduled_rule.id, &summer_input),
    );
    let (summer, rejected) = match (a, b) {
        (Ok(summer), Err(error)) | (Err(error), Ok(summer)) => (summer, error),
        result => panic!("expected exactly one concurrent schedule to succeed: {result:?}"),
    };
    assert!(matches!(rejected, GelyanError::Conflict { code, .. } if code == "tax_rule_overlap"));
    assert_eq!(summer.scheduled_rule.name, reduced.name);
    assert_eq!(summer.scheduled_rule.valid_from.month(), time::Month::June);
    assert_eq!(summer.scheduled_rule.valid_from.day(), 30);
    assert_eq!(summer.scheduled_rule.valid_from.hour(), 22);
    assert_eq!(summer.scheduled_rule.rate_display, "6,5\u{202F}%");

    // 5. Deleting a contiguous scheduled successor must fail with 409 tax_rule_continuity_gap
    for successor_id in [scheduled.scheduled_rule.id, summer.scheduled_rule.id] {
        let gap_err = delete_tax_rule(&app, successor_id)
            .await
            .expect_err("deleting contiguous scheduled successor must fail");
        assert!(
            matches!(gap_err, GelyanError::Conflict { ref code, .. } if code == "tax_rule_continuity_gap"),
            "expected tax_rule_continuity_gap, got {gap_err:?}"
        );
    }

    // Both contiguous boundaries remain intact after the refused deletions
    let after_refusal = list_tax_rules(
        &app,
        &TaxRuleListFilter {
            country_code: Some("FR".to_owned()),
            ..TaxRuleListFilter::default()
        },
    )
    .await
    .expect("list FR rules after refused delete");
    let r_orig = after_refusal
        .iter()
        .find(|r| r.id == reduced.id)
        .expect("original rule intact");
    let r_winter = after_refusal
        .iter()
        .find(|r| r.id == scheduled.scheduled_rule.id)
        .expect("winter successor intact");
    let r_summer = after_refusal
        .iter()
        .find(|r| r.id == summer.scheduled_rule.id)
        .expect("summer successor intact");
    assert_eq!(r_orig.valid_to, Some(r_winter.valid_from));
    assert_eq!(r_winter.valid_to, Some(r_summer.valid_from));
    assert!(r_summer.valid_to.is_none());

    // 6. An independent future rule (no contiguous predecessor in the same zone) remains deletable
    let classes = list_tax_classes(&app, None)
        .await
        .expect("list tax classes");
    let customer_retail = classes
        .iter()
        .find(|c| c.code == "customer_retail")
        .expect("customer_retail class");
    let independent = create_tax_rule(
        &app,
        &CreateTaxRuleInput {
            product_tax_class_id: reduced.product_tax_class_id,
            customer_tax_class_id: customer_retail.id,
            country_code: "FR".to_owned(),
            region_code: "20".to_owned(),
            postcode_pattern: "20*".to_owned(),
            rate: Decimal::from_str("2.1000").unwrap(),
            name: "FR Corse future test".to_owned(),
            priority: 10,
            valid_from: summer.scheduled_rule.valid_from,
            valid_to: None,
        },
    )
    .await
    .expect("create independent future rule");
    delete_tax_rule(&app, independent.id)
        .await
        .expect("independent future rule remains deletable");
}
