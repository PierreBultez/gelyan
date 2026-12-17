//! Sprint P1.4e — Cart Price Rules & Coupon Codes (`docs/specs/cart-price-rules-and-coupons.md`).
//!
//! Runs every business operation under the least-privilege runtime role `gelyan_app` on native
//! PostgreSQL 18+, proving:
//! - SQL invariants, constraints, one-way usage ledger transitions, immutability guards, and grants;
//! - **P1**: cent-exact TTC & HT vectors across all 4 actions + rule stacking + `stop_further_rules`
//!   with `cart == order == invoice == simulation` parity;
//! - **P2**: Omnibus 30-day prior-price calculation on announced reductions vs conditional/personal
//!   rules, and zero coupon-derived strikethrough on product reads;
//! - **P3**: 50 real concurrent PostgreSQL `PlaceOrder` calls against a 10-use coupon (0 deadlocks,
//!   exact 10 orders, exact stock parity), concurrent cancel-vs-expiry release-once race,
//!   per-customer & per-guest-email HMAC counters, and no release on credit memo/refund;
//! - **P4**: Factur-X EN 16931 BG-27 (`ReasonCode=95`, `Reason=<label>`) + partial then final
//!   credit memo returning the exact discount to the cent;
//! - Cart merge `CouponRemoved`, GDPR export + anonymisation scrubbing guest `subject_key`,
//!   `Europe/Paris` DST validity conversion, and idempotent coupon batch generation + CSV escaping.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use async_trait::async_trait;
use gelyan_core::accounting::facturx::download_pdf;
use gelyan_core::accounts::cart_merge::{CartAdjustmentKind, merge_at_sign_in};
use gelyan_core::accounts::lifecycle::RegistrationInput;
use gelyan_core::accounts::{
    AccountKeys, AccountTokenKey, AccountsService, Clock, ThrottleKey, resolve_store_scope,
};
use gelyan_core::orders::{CheckoutAccount, place_order_for_storefront};
use gelyan_core::promotions::{
    Announcement, AppliedRuleUsageTarget, CartCouponStatus, CouponBatchStatus, CouponFormat,
    CouponMode, CouponNotApplicableReason, CouponSubjectKey, GenerateCouponsInput, RuleActionType,
    RuleConditions, SalesRuleStatus, SimulationInput, SimulationLineInput, UpsertSalesRuleInput,
    create_sales_rule, customer_subject_key, deactivate_sales_rule, delete_sales_rule,
    enqueue_coupon_batch, export_coupon_batch_csv, format_coupon_batch_csv, get_coupon_batch,
    get_sales_rule, list_rule_coupons, lock_and_increment_usage_counters_tx,
    record_accessible_prices, refresh_accessible_prices, run_coupon_batch_generation,
    simulate_cart_rules, update_sales_rule,
};
use gelyan_core::{
    AsyncWorker, ConfirmBankTransferInput, CreateAdminInput, CreateCreditMemoInput,
    CreditMemoItemInput, ExpireOrderOutcome, LocalMediaStorage, PlaceOrderInput, RefundMode,
    ResolvedStorefrontRoute, WorkerConfig, WorkerStepOutcome, add_cart_item_for_customer,
    apply_cart_coupon_with_services, cancel_order, confirm_bank_transfer, create_admin_user,
    create_credit_memo, expire_unpaid_order, get_admin_order_detail, get_guest_cart_with_services,
    install_demo_data, list_order_invoices, remove_cart_coupon_with_services,
    resolve_storefront_path, select_cart_shipping_method_with_pickup_for_customer,
    update_cart_destination,
};
use gelyan_ext::{
    AccountingDocumentKind, GelyanBuilder, MediaStorage, ShippingCarrier, ShippingRateQuote,
    ShippingRateRequest,
};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{Address, GelyanError, Money, round_currency};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use time::{Duration, OffsetDateTime};
use tokio::sync::Barrier;
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    s.parse().expect("valid decimal literal")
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

fn subject_key() -> CouponSubjectKey {
    CouponSubjectKey::new([0x42; 32])
}

fn throttle_key() -> ThrottleKey {
    ThrottleKey::new([0x24; 32])
}

fn test_ip() -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(198, 51, 100, 10))
}

async fn connect_as_gelyan_app(migrator: &PgPool, max_connections: u32) -> PgPool {
    let options = (*migrator.connect_options()).clone();
    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await
        .expect("gelyan_app pool");
    let role: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&pool)
        .await
        .expect("current_user");
    assert_eq!(role, "gelyan_app");
    pool
}

async fn create_test_admin(pool: &PgPool) -> Uuid {
    create_admin_user(
        pool,
        &CreateAdminInput {
            email: format!("promo-admin-{}@example.test", Uuid::now_v7()),
            password: "StrongPassword123!".to_owned(),
            first_name: "Ada".to_owned(),
            last_name: "Lovelace".to_owned(),
            role_code: "super_admin".to_owned(),
        },
    )
    .await
    .expect("create admin")
    .id
}

/// Deterministic flat-rate shipping carrier for P1/P3/P4 verification.
struct FlatTestCarrier {
    amount: Decimal,
    price_tax_included: bool,
}

#[async_trait]
impl ShippingCarrier for FlatTestCarrier {
    fn code(&self) -> &'static str {
        "flat_test"
    }

    fn title(&self) -> &'static str {
        "Livraison Test"
    }

    async fn quote_rates(
        &self,
        req: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        Ok(vec![ShippingRateQuote {
            carrier_code: self.code().to_owned(),
            method_code: "standard".to_owned(),
            carrier_title: self.title().to_owned(),
            method_title: "Standard Test".to_owned(),
            description: None,
            amount: Money::new(self.amount, req.currency),
            price_tax_included: self.price_tax_included,
            estimated_days_min: Some(2),
            estimated_days_max: Some(4),
            is_pickup_point: false,
            pickup_countries: Vec::new(),
        }])
    }
}

async fn default_channel_and_groups(pool: &PgPool) -> (Uuid, Vec<Uuid>, Uuid, Uuid) {
    let channel_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM channels WHERE is_active = TRUE ORDER BY created_at LIMIT 1",
    )
    .fetch_one(pool)
    .await
    .expect("active channel");
    let guest_id: Uuid = sqlx::query_scalar("SELECT id FROM customer_groups WHERE code = 'guest'")
        .fetch_one(pool)
        .await
        .expect("guest group");
    let general_id: Uuid =
        sqlx::query_scalar("SELECT id FROM customer_groups WHERE code = 'general'")
            .fetch_one(pool)
            .await
            .expect("general group");
    let all_groups: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM customer_groups ORDER BY code")
        .fetch_all(pool)
        .await
        .expect("groups");
    (channel_id, all_groups, guest_id, general_id)
}

#[allow(clippy::too_many_arguments)]
async fn create_priced_product(
    migrator: &PgPool,
    channel_id: Uuid,
    sku: &str,
    name: &str,
    price: Decimal,
    tax_included: bool,
    tax_class_code: &str,
    stock: Decimal,
    prior_30d_price: Option<Decimal>,
) -> Uuid {
    create_priced_product_of_type(
        migrator,
        channel_id,
        sku,
        name,
        "simple",
        price,
        tax_included,
        tax_class_code,
        stock,
        prior_30d_price,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn create_priced_product_of_type(
    migrator: &PgPool,
    channel_id: Uuid,
    sku: &str,
    name: &str,
    product_type: &str,
    price: Decimal,
    tax_included: bool,
    tax_class_code: &str,
    stock: Decimal,
    prior_30d_price: Option<Decimal>,
) -> Uuid {
    let tax_class_id: Uuid = sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = $1")
        .bind(tax_class_code)
        .fetch_one(migrator)
        .await
        .expect("tax class");
    let store_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM stores WHERE channel_id = $1 AND is_default = TRUE LIMIT 1",
    )
    .bind(channel_id)
    .fetch_one(migrator)
    .await
    .expect("default store");
    let attribute_set_id: Uuid = sqlx::query_scalar("SELECT id FROM attribute_sets LIMIT 1")
        .fetch_one(migrator)
        .await
        .expect("attribute set");

    let product_id = Uuid::now_v7();
    let now = OffsetDateTime::now_utc();
    let published_at = now - Duration::days(45);

    let weight_grams =
        (product_type != "virtual" && product_type != "downloadable").then_some(500_i32);
    sqlx::query(
        r#"
        INSERT INTO products (
            id, sku, product_type, attribute_set_id, status, tax_class_id, weight_grams, attributes, created_at, updated_at
        )
        VALUES ($1, $2, $3, $4, 'active', $5, $6, '{}'::jsonb, $7, $7)
        "#,
    )
    .bind(product_id)
    .bind(sku)
    .bind(product_type)
    .bind(attribute_set_id)
    .bind(tax_class_id)
    .bind(weight_grams)
    .bind(published_at)
    .execute(migrator)
    .await
    .expect("insert product");

    sqlx::query(
        r#"
        INSERT INTO product_translations (product_id, store_id, name, slug, short_description)
        VALUES ($1, $2, $3, $4, $3)
        "#,
    )
    .bind(product_id)
    .bind(store_id)
    .bind(name)
    .bind(sku.to_ascii_lowercase())
    .execute(migrator)
    .await
    .expect("insert translation");

    sqlx::query("INSERT INTO product_channels (product_id, channel_id) VALUES ($1, $2)")
        .bind(product_id)
        .bind(channel_id)
        .execute(migrator)
        .await
        .expect("insert product_channels");

    sqlx::query(
        r#"
        UPDATE product_publications
        SET offered = tstzrange($3, NULL, '[)')
        WHERE product_id = $1 AND channel_id = $2
        "#,
    )
    .bind(product_id)
    .bind(channel_id)
    .bind(published_at)
    .execute(migrator)
    .await
    .expect("update publication");

    sqlx::query(
        r#"
        INSERT INTO product_prices (
            product_id, channel_id, currency_code, price, tax_included
        )
        VALUES ($1, $2, 'EUR', $3, $4)
        "#,
    )
    .bind(product_id)
    .bind(channel_id)
    .bind(price)
    .bind(tax_included)
    .execute(migrator)
    .await
    .expect("insert product_prices");

    if let Some(low) = prior_30d_price {
        sqlx::query(
            r#"
            INSERT INTO price_history (
                product_id, channel_id, currency_code, tax_included, effective_price, recorded_at
            )
            VALUES ($1, $2, 'EUR', $3, $4, $5),
                   ($1, $2, 'EUR', $3, $6, $7)
            "#,
        )
        .bind(product_id)
        .bind(channel_id)
        .bind(tax_included)
        .bind(low)
        .bind(now - Duration::days(10))
        .bind(price)
        .bind(now - Duration::days(2))
        .execute(migrator)
        .await
        .expect("insert price_history");
    }

    sqlx::query(
        r#"
        INSERT INTO inventory_items (product_id, source_code, quantity, reserved_qty)
        VALUES ($1, 'default', $2, 0)
        "#,
    )
    .bind(product_id)
    .bind(stock)
    .execute(migrator)
    .await
    .expect("insert inventory");

    sqlx::query(
        "INSERT INTO route_aliases (store_id, path, target_type, target_id, http_status, is_system_managed) VALUES ($1, $2, 'product', $3, 200, TRUE)",
    )
    .bind(store_id)
    .bind(sku.to_ascii_lowercase())
    .bind(product_id)
    .execute(migrator)
    .await
    .expect("insert route_alias");

    product_id
}

#[allow(clippy::too_many_arguments)]
fn base_rule_input(
    channel_id: Uuid,
    groups: Vec<Uuid>,
    name: &str,
    label_fr: &str,
    priority: i32,
    coupon_mode: CouponMode,
    action_type: RuleActionType,
    action_value: Decimal,
) -> UpsertSalesRuleInput {
    let mut label_i18n = BTreeMap::new();
    label_i18n.insert("fr-FR".to_owned(), label_fr.to_owned());
    label_i18n.insert("en-US".to_owned(), label_fr.to_owned());
    UpsertSalesRuleInput {
        channel_id,
        name: name.to_owned(),
        label_i18n,
        is_active: true,
        valid_from: "2020-01-01T00:00:00Z".to_owned(),
        valid_to: None,
        coupon_mode,
        announcement: None,
        priority,
        stop_further_rules: false,
        action_type,
        action_value,
        max_discounted_units: None,
        applies_to_shipping: false,
        free_shipping_methods: Vec::new(),
        conditions: RuleConditions::default(),
        customer_group_ids: groups,
        uses_per_customer: None,
        uses_per_guest_email: None,
        single_coupon_code: None,
        single_coupon_usage_limit: None,
        expected_updated_at: None,
    }
}

// ============================================================================
// 1. SQL Invariants, Constraints, Guards & Least-Privilege `gelyan_app`
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn sql_invariants_enforced_under_gelyan_app(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 8).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;

    let mut input = base_rule_input(
        channel_id,
        groups.clone(),
        "Invariant rule",
        "Remise Invariant",
        10,
        CouponMode::SingleCode,
        RuleActionType::Percent,
        dec("10"),
    );
    input.single_coupon_code = Some("INVARIANT10".to_owned());
    input.single_coupon_usage_limit = Some(5);
    let rule = create_sales_rule(&app, &input, &[])
        .await
        .expect("create rule");

    // Active priority conflict on same channel -> 409 sales_rule_priority_conflict
    let mut conflict = input.clone();
    conflict.name = "Conflicting priority".to_owned();
    conflict.single_coupon_code = Some("OTHERCODE10".to_owned());
    let err = create_sales_rule(&app, &conflict, &[])
        .await
        .expect_err("priority conflict");
    assert!(
        matches!(err, GelyanError::Conflict { ref code, .. } if code == "sales_rule_priority_conflict"),
        "expected sales_rule_priority_conflict, got {err:?}"
    );

    // Inactive rule with same priority 10 MUST succeed (partial unique index WHERE is_active)
    let mut inactive_same_prio = input.clone();
    inactive_same_prio.name = "Inactive same priority".to_owned();
    inactive_same_prio.is_active = false;
    inactive_same_prio.single_coupon_code = Some("INACTIVE10".to_owned());
    let inactive_rule = create_sales_rule(&app, &inactive_same_prio, &[])
        .await
        .expect("inactive rule allowed same priority");

    // Duplicate code_normalized on same channel rejected (case-insensitive)
    let mut dup_code = input.clone();
    dup_code.name = "Duplicate code".to_owned();
    dup_code.priority = 20;
    dup_code.single_coupon_code = Some("  invariant10 ".to_owned());
    let err = create_sales_rule(&app, &dup_code, &[])
        .await
        .expect_err("duplicate code");
    assert!(
        matches!(err, GelyanError::Validation { ref code, .. } if code == "coupon_code_exists"),
        "expected coupon_code_exists, got {err:?}"
    );

    // DB-level CHECK constraints
    let coupon_id: Uuid =
        sqlx::query_scalar("SELECT id FROM sales_rule_coupons WHERE rule_id = $1")
            .bind(rule.id)
            .fetch_one(&app)
            .await
            .expect("coupon row");

    let neg_used = sqlx::query("UPDATE sales_rule_coupons SET times_used = -1 WHERE id = $1")
        .bind(coupon_id)
        .execute(&app)
        .await;
    assert!(neg_used.is_err(), "times_used < 0 must fail CHECK");

    let over_limit = sqlx::query("UPDATE sales_rule_coupons SET times_used = 6 WHERE id = $1")
        .bind(coupon_id)
        .execute(&app)
        .await;
    assert!(
        over_limit.is_err(),
        "times_used > usage_limit must fail CHECK"
    );

    let neg_counter = sqlx::query(
        "INSERT INTO sales_rule_usage_counters (rule_id, subject_key, uses) VALUES ($1, $2, -1)",
    )
    .bind(rule.id)
    .bind(&[1_u8; 32][..])
    .execute(&app)
    .await;
    assert!(neg_counter.is_err(), "uses < 0 must fail CHECK");

    let bad_cond = sqlx::query(
        "UPDATE sales_rules SET conditions = '{\"unknown_key\": true}'::jsonb WHERE id = $1",
    )
    .bind(rule.id)
    .execute(&app)
    .await;
    assert!(
        bad_cond.is_err(),
        "unknown top-level conditions key must fail CHECK"
    );

    // Place an order using `INVARIANT10`
    let free_carriers: Vec<Arc<dyn ShippingCarrier>> = vec![Arc::new(FlatTestCarrier {
        amount: dec("0.00"),
        price_tax_included: true,
    })];
    let product_id = create_priced_product(
        &migrator,
        channel_id,
        "SKU-INV-1",
        "Produit Invariant",
        dec("50.00"),
        true,
        "product_standard",
        dec("10"),
        None,
    )
    .await;
    let cart = add_cart_item_for_customer(
        &app,
        None,
        None,
        product_id,
        dec("1"),
        json!({}),
        None,
        &free_carriers,
        &[],
    )
    .await
    .expect("add item");
    let token = cart.cart_token.expect("token");
    let _ = select_cart_shipping_method_with_pickup_for_customer(
        &app,
        &token,
        "flat_test",
        "standard",
        None,
        None,
        None,
        None,
        &free_carriers,
        &[],
    )
    .await
    .expect("select shipping");
    let cart = apply_cart_coupon_with_services(
        &app,
        &throttle_key(),
        &token,
        "INVARIANT10",
        test_ip(),
        None,
        &free_carriers,
        &[],
    )
    .await
    .expect("apply coupon");
    assert_eq!(cart.cart.discount_amount.amount, dec("5.00"));

    let placed = place_order_for_storefront(
        &app,
        &PlaceOrderInput {
            cart_token: token,
            customer_email: "inv@example.test".to_owned(),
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
            expected_grand_total: cart.cart.grand_total,
        },
        &BankTransferProvider::demo(),
        &free_carriers,
        None,
        &[],
        &CheckoutAccount {
            customer_id: None,
            tracking_key: None,
            coupon_subject_key: Some(subject_key()),
        },
    )
    .await
    .expect("place order");

    // UNIQUE (order_id, rule_id) on `sales_rule_usages`
    let dup_usage = sqlx::query(
        r#"
        INSERT INTO sales_rule_usages (order_id, rule_id, coupon_id, status)
        VALUES ($1, $2, $3, 'reserved')
        "#,
    )
    .bind(placed.order_id)
    .bind(rule.id)
    .bind(coupon_id)
    .execute(&app)
    .await;
    assert!(
        dup_usage.is_err(),
        "duplicate (order_id, rule_id) must fail UNIQUE"
    );

    // `orders.coupon_code` and `orders.applied_rules_snapshot` frozen after insert
    let mutate_code = sqlx::query("UPDATE orders SET coupon_code = 'HACKED' WHERE id = $1")
        .bind(placed.order_id)
        .execute(&app)
        .await;
    assert!(mutate_code.is_err(), "orders.coupon_code must be immutable");

    let mutate_snap =
        sqlx::query("UPDATE orders SET applied_rules_snapshot = '[]'::jsonb WHERE id = $1")
            .bind(placed.order_id)
            .execute(&app)
            .await;
    assert!(
        mutate_snap.is_err(),
        "orders.applied_rules_snapshot must be immutable"
    );

    // Used rule CANNOT be deleted, CAN be deactivated; unused rule CAN be deleted
    let del_used = delete_sales_rule(&app, rule.id)
        .await
        .expect_err("used rule delete rejected");
    assert!(
        matches!(del_used, GelyanError::Conflict { ref code, .. } if code == "sales_rule_in_use"),
        "expected sales_rule_in_use, got {del_used:?}"
    );
    let raw_del_used = sqlx::query("DELETE FROM sales_rules WHERE id = $1")
        .bind(rule.id)
        .execute(&app)
        .await;
    assert!(
        raw_del_used.is_err(),
        "SQL ON DELETE RESTRICT must block deleting used rule"
    );

    let deactivated = deactivate_sales_rule(&app, rule.id)
        .await
        .expect("deactivate used rule");
    assert!(!deactivated.is_active);
    assert_eq!(deactivated.status, SalesRuleStatus::Inactive);

    delete_sales_rule(&app, inactive_rule.id)
        .await
        .expect("unused rule can be deleted");

    // `gelyan_app` has NO DELETE privilege on `sales_rule_usages`
    let del_usage = sqlx::query("DELETE FROM sales_rule_usages WHERE order_id = $1")
        .bind(placed.order_id)
        .execute(&app)
        .await;
    assert!(
        del_usage.is_err(),
        "gelyan_app must have no DELETE on sales_rule_usages"
    );

    // One-way status transition guard on `sales_rule_usages`
    cancel_order(&app, placed.order_id, Some("test"), None)
        .await
        .expect("cancel order");

    let revert_to_reserved =
        sqlx::query("UPDATE sales_rule_usages SET status = 'reserved' WHERE order_id = $1")
            .bind(placed.order_id)
            .execute(&app)
            .await;
    assert!(
        revert_to_reserved.is_err(),
        "released -> reserved must be rejected"
    );

    let released_to_consumed =
        sqlx::query("UPDATE sales_rule_usages SET status = 'consumed' WHERE order_id = $1")
            .bind(placed.order_id)
            .execute(&app)
            .await;
    assert!(
        released_to_consumed.is_err(),
        "released -> consumed must be rejected"
    );

    // Optimistic concurrency check on `update_sales_rule` (`409 sales_rule_changed`)
    let mut stale_update = input;
    stale_update.is_active = false;
    stale_update.expected_updated_at = Some(deactivated.updated_at - Duration::seconds(60));
    let stale_err = update_sales_rule(&app, rule.id, &stale_update, &[])
        .await
        .expect_err("stale update must fail");
    assert!(
        matches!(stale_err, GelyanError::Conflict { ref code, .. } if code == "sales_rule_changed"),
        "expected sales_rule_changed, got {stale_err:?}"
    );
}

// ============================================================================
// P1 — Cent-Exact Vectors in TTC & HT: Cart == Order == Invoice == Simulation
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn p1_exact_vectors_ttc_and_ht_reconcile_cart_order_and_invoice(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 8).await;
    let admin_id = create_test_admin(&migrator).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;

    for tax_included in [true, false] {
        let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![Arc::new(FlatTestCarrier {
            amount: dec("10.00"),
            price_tax_included: tax_included,
        })];

        sqlx::query("UPDATE channels SET default_tax_included = $2 WHERE id = $1")
            .bind(channel_id)
            .bind(tax_included)
            .execute(&migrator)
            .await
            .expect("set channel tax mode");
        sqlx::query("UPDATE sales_rules SET is_active = FALSE WHERE channel_id = $1")
            .bind(channel_id)
            .execute(&migrator)
            .await
            .expect("deactivate previous rules");

        let mode_tag = if tax_included { "TTC" } else { "HT" };
        let p_20 = create_priced_product(
            &migrator,
            channel_id,
            &format!("P1-20-{mode_tag}"),
            "Article TVA 20%",
            dec("33.33"),
            tax_included,
            "product_standard",
            dec("50"),
            None,
        )
        .await;
        let p_55 = create_priced_product(
            &migrator,
            channel_id,
            &format!("P1-55-{mode_tag}"),
            "Article TVA 5.5%",
            dec("19.99"),
            tax_included,
            "product_reduced_5_5",
            dec("50"),
            None,
        )
        .await;

        // --- Vector A: Percent (-15%) on 2-rate cart + shipping (applies_to_shipping = true) ---
        let mut r_pct = base_rule_input(
            channel_id,
            groups.clone(),
            &format!("Pct15-{mode_tag}"),
            "Remise -15 %",
            100 + i32::from(tax_included) * 100,
            CouponMode::SingleCode,
            RuleActionType::Percent,
            dec("15"),
        );
        r_pct.announcement = Some(Announcement::Personal);
        r_pct.applies_to_shipping = true;
        r_pct.single_coupon_code = Some(format!("PCT15{mode_tag}"));
        let rule_pct = create_sales_rule(&app, &r_pct, &carriers)
            .await
            .expect("create pct rule");

        let cart = add_cart_item_for_customer(
            &app,
            None,
            None,
            p_20,
            dec("2"),
            json!({}),
            None,
            &carriers,
            &[],
        )
        .await
        .expect("add p20");
        let token = cart.cart_token.expect("token");
        let _ = add_cart_item_for_customer(
            &app,
            Some(&token),
            None,
            p_55,
            dec("3"),
            json!({}),
            None,
            &carriers,
            &[],
        )
        .await
        .expect("add p55");
        let _ = update_cart_destination(&app, Some(&token), None, "FR", Some("75004"))
            .await
            .expect("dest");
        let _ = select_cart_shipping_method_with_pickup_for_customer(
            &app,
            &token,
            "flat_test",
            "standard",
            None,
            None,
            None,
            None,
            &carriers,
            &[],
        )
        .await
        .expect("shipping");
        let cart_out = apply_cart_coupon_with_services(
            &app,
            &throttle_key(),
            &token,
            &format!("PCT15{mode_tag}"),
            test_ip(),
            None,
            &carriers,
            &[],
        )
        .await
        .expect("apply pct");

        // 2*33.33 = 66.66, 3*19.99 = 59.97 -> total eligible = 126.63
        // 15% of 126.63 = 18.9945 -> round_currency = 18.99; shipping 15% of 10.00 = 1.50; combined = 20.49
        // Per `vat-and-rounding.md §7.1` & `tax.rs`, `cart.discount_amount == Σ row_discount_amount` (18.99),
        // while shipping discount (1.50) reduces shipping BEFORE VAT and is recorded in `applied_rules[0]`.
        assert_eq!(
            cart_out.cart.discount_amount.amount,
            dec("18.99"),
            "{mode_tag}"
        );
        let sum_row_disc: Decimal = cart_out
            .cart
            .items
            .iter()
            .map(|i| i.row_discount_amount.amount)
            .sum();
        assert_eq!(sum_row_disc, dec("18.99"), "{mode_tag} line discount sum");
        assert_eq!(cart_out.cart.applied_rules.len(), 1);
        assert_eq!(
            cart_out.cart.applied_rules[0].discount_amount.amount,
            dec("18.99")
        );
        assert_eq!(
            cart_out.cart.applied_rules[0]
                .shipping_discount_amount
                .amount,
            dec("1.50")
        );
        assert_eq!(
            cart_out.cart.applied_rules[0].total_discount_amount.amount,
            dec("20.49")
        );
        if tax_included {
            assert_eq!(cart_out.cart.shipping_incl_tax.amount, dec("8.50"));
        } else {
            assert_eq!(cart_out.cart.shipping_excl_tax.amount, dec("8.50"));
        }

        // Verify simulation matches cart bit-for-bit with ZERO DB writes
        let sim = simulate_cart_rules(
            &app,
            &SimulationInput {
                channel_id,
                customer_group_id: None,
                destination_country: Some("FR".to_owned()),
                shipping_carrier_code: Some("flat_test".to_owned()),
                shipping_method_code: Some("standard".to_owned()),
                shipping_amount: Some(dec("10.00")),
                coupon_code: Some(format!("PCT15{mode_tag}")),
                items: vec![
                    SimulationLineInput {
                        product_id: p_20,
                        qty: dec("2"),
                    },
                    SimulationLineInput {
                        product_id: p_55,
                        qty: dec("3"),
                    },
                ],
                draft_rule_id: None,
                draft_rule: None,
            },
            &carriers,
        )
        .await
        .expect("simulate");
        assert_eq!(
            sim.grand_total, cart_out.cart.grand_total,
            "{mode_tag} sim==cart grand_total"
        );
        assert_eq!(
            sim.tax_amount, cart_out.cart.tax_amount,
            "{mode_tag} sim==cart tax"
        );
        assert_eq!(
            sim.discount_amount, cart_out.cart.discount_amount,
            "{mode_tag} sim==cart discount"
        );

        // Place order & confirm bank transfer -> verify Cart == Order == Invoice to the cent
        let placed = place_order_for_storefront(
            &app,
            &PlaceOrderInput {
                cart_token: token,
                customer_email: format!("p1-{mode_tag}@example.test"),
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
                expected_grand_total: cart_out.cart.grand_total,
            },
            &BankTransferProvider::demo(),
            &carriers,
            None,
            &[],
            &CheckoutAccount {
                customer_id: None,
                tracking_key: None,
                coupon_subject_key: Some(subject_key()),
            },
        )
        .await
        .expect("place order");
        assert_eq!(
            placed.grand_total, cart_out.cart.grand_total,
            "{mode_tag} order==cart"
        );

        let paid = confirm_bank_transfer(
            &app,
            placed.order_id,
            &ConfirmBankTransferInput {
                received_amount: placed.grand_total,
                bank_reference: Some(format!("VIR-P1-{mode_tag}")),
                received_at: None,
                comment: None,
                admin_id: Some(admin_id),
            },
        )
        .await
        .expect("confirm payment");
        assert_eq!(
            paid.grand_total, cart_out.cart.grand_total,
            "{mode_tag} admin_order==cart"
        );
        assert_eq!(
            paid.tax_amount, cart_out.cart.tax_amount,
            "{mode_tag} admin_order tax"
        );
        assert_eq!(paid.applied_rules.len(), 1);

        let invoices = list_order_invoices(&app, paid.id).await.expect("invoices");
        assert_eq!(invoices.len(), 1, "{mode_tag} auto invoice");
        let inv = &invoices[0];
        assert_eq!(
            inv.grand_total, cart_out.cart.grand_total.amount,
            "{mode_tag} invoice==cart grand_total"
        );
        assert_eq!(
            inv.tax_amount, cart_out.cart.tax_amount.amount,
            "{mode_tag} invoice==cart tax"
        );
        assert_eq!(
            inv.subtotal_excl_tax, cart_out.cart.subtotal_excl_tax.amount,
            "{mode_tag} invoice==cart subtotal_excl_tax"
        );
        assert_eq!(
            inv.shipping_excl_tax, cart_out.cart.shipping_excl_tax.amount,
            "{mode_tag} invoice==cart shipping_excl_tax"
        );

        deactivate_sales_rule(&app, rule_pct.id)
            .await
            .expect("deactivate pct");

        // --- Vector B: `fixed_cart` strictly greater than eligible amount (clamped) ---
        let mut r_fc = base_rule_input(
            channel_id,
            groups.clone(),
            &format!("FixedCartCap-{mode_tag}"),
            "Bon 500 €",
            101 + i32::from(tax_included) * 100,
            CouponMode::SingleCode,
            RuleActionType::FixedCart,
            dec("500.00"),
        );
        r_fc.single_coupon_code = Some(format!("BIG500{mode_tag}"));
        let rule_fc = create_sales_rule(&app, &r_fc, &carriers)
            .await
            .expect("create fixed_cart");
        let sim_fc = simulate_cart_rules(
            &app,
            &SimulationInput {
                channel_id,
                customer_group_id: None,
                destination_country: Some("FR".to_owned()),
                shipping_carrier_code: None,
                shipping_method_code: None,
                shipping_amount: None,
                coupon_code: Some(format!("BIG500{mode_tag}")),
                items: vec![SimulationLineInput {
                    product_id: p_20,
                    qty: dec("1"),
                }],
                draft_rule_id: None,
                draft_rule: None,
            },
            &carriers,
        )
        .await
        .expect("sim fixed_cart");
        assert_eq!(
            sim_fc.discount_amount.amount,
            dec("33.33"),
            "{mode_tag} fixed_cart capped at eligible"
        );
        assert_eq!(
            sim_fc.grand_total.amount,
            dec("0.00"),
            "{mode_tag} grand_total never negative"
        );
        assert_eq!(sim_fc.lines[0].row_total_incl_tax.amount, dec("0.00"));
        deactivate_sales_rule(&app, rule_fc.id)
            .await
            .expect("deactivate fc");

        // --- Vector C: `fixed_per_item` with `max_discounted_units = 2` on qty 5 ---
        let mut r_fpi = base_rule_input(
            channel_id,
            groups.clone(),
            &format!("FixedPerItem-{mode_tag}"),
            "-4 € par article (max 2)",
            102 + i32::from(tax_included) * 100,
            CouponMode::SingleCode,
            RuleActionType::FixedPerItem,
            dec("4.00"),
        );
        r_fpi.announcement = Some(Announcement::Personal);
        r_fpi.max_discounted_units = Some(2);
        r_fpi.single_coupon_code = Some(format!("FPI4{mode_tag}"));
        let rule_fpi = create_sales_rule(&app, &r_fpi, &carriers)
            .await
            .expect("create fpi");
        let sim_fpi = simulate_cart_rules(
            &app,
            &SimulationInput {
                channel_id,
                customer_group_id: None,
                destination_country: Some("FR".to_owned()),
                shipping_carrier_code: None,
                shipping_method_code: None,
                shipping_amount: None,
                coupon_code: Some(format!("FPI4{mode_tag}")),
                items: vec![SimulationLineInput {
                    product_id: p_55,
                    qty: dec("5"),
                }],
                draft_rule_id: None,
                draft_rule: None,
            },
            &carriers,
        )
        .await
        .expect("sim fpi");
        assert_eq!(
            sim_fpi.discount_amount.amount,
            dec("8.00"),
            "{mode_tag} 2 capped units * 4.00"
        );
        deactivate_sales_rule(&app, rule_fpi.id)
            .await
            .expect("deactivate fpi");

        // --- Vector D: Two stacked rules + `stop_further_rules` skipping rule #3 ---
        let mut r1 = base_rule_input(
            channel_id,
            groups.clone(),
            &format!("Stack1-{mode_tag}"),
            "Auto -10 %",
            103 + i32::from(tax_included) * 100,
            CouponMode::Automatic,
            RuleActionType::Percent,
            dec("10"),
        );
        r1.announcement = Some(Announcement::Personal);
        let rule_s1 = create_sales_rule(&app, &r1, &carriers)
            .await
            .expect("stack1");

        let mut r2 = base_rule_input(
            channel_id,
            groups.clone(),
            &format!("Stack2-{mode_tag}"),
            "Auto -5 € (stop)",
            104 + i32::from(tax_included) * 100,
            CouponMode::Automatic,
            RuleActionType::FixedCart,
            dec("5.00"),
        );
        r2.stop_further_rules = true;
        let rule_s2 = create_sales_rule(&app, &r2, &carriers)
            .await
            .expect("stack2");

        let mut r3 = base_rule_input(
            channel_id,
            groups.clone(),
            &format!("Stack3-Skipped-{mode_tag}"),
            "Auto -50 % (ignorée)",
            105 + i32::from(tax_included) * 100,
            CouponMode::Automatic,
            RuleActionType::Percent,
            dec("50"),
        );
        r3.announcement = Some(Announcement::Personal);
        let rule_s3 = create_sales_rule(&app, &r3, &carriers)
            .await
            .expect("stack3");

        let sim_stack = simulate_cart_rules(
            &app,
            &SimulationInput {
                channel_id,
                customer_group_id: None,
                destination_country: Some("FR".to_owned()),
                shipping_carrier_code: None,
                shipping_method_code: None,
                shipping_amount: None,
                coupon_code: None,
                items: vec![SimulationLineInput {
                    product_id: p_20,
                    qty: dec("2"),
                }],
                draft_rule_id: None,
                draft_rule: None,
            },
            &carriers,
        )
        .await
        .expect("sim stack");
        assert_eq!(
            sim_stack.applied_rules.len(),
            2,
            "{mode_tag} rule 3 must be stopped"
        );
        assert_eq!(
            sim_stack.discount_amount.amount,
            dec("11.67"),
            "{mode_tag} 6.67 + 5.00"
        );
        deactivate_sales_rule(&app, rule_s1.id).await.expect("d1");
        deactivate_sales_rule(&app, rule_s2.id).await.expect("d2");
        deactivate_sales_rule(&app, rule_s3.id).await.expect("d3");

        // --- Vector E: `free_shipping` zeroes shipping before VAT ---
        let mut r_fs = base_rule_input(
            channel_id,
            groups.clone(),
            &format!("FreeShip-{mode_tag}"),
            "Livraison offerte",
            106 + i32::from(tax_included) * 100,
            CouponMode::SingleCode,
            RuleActionType::FreeShipping,
            dec("0"),
        );
        r_fs.single_coupon_code = Some(format!("FREESHIP{mode_tag}"));
        let rule_fs = create_sales_rule(&app, &r_fs, &carriers)
            .await
            .expect("create free_shipping");
        let sim_fs = simulate_cart_rules(
            &app,
            &SimulationInput {
                channel_id,
                customer_group_id: None,
                destination_country: Some("FR".to_owned()),
                shipping_carrier_code: Some("flat_test".to_owned()),
                shipping_method_code: Some("standard".to_owned()),
                shipping_amount: Some(dec("10.00")),
                coupon_code: Some(format!("FREESHIP{mode_tag}")),
                items: vec![SimulationLineInput {
                    product_id: p_20,
                    qty: dec("1"),
                }],
                draft_rule_id: None,
                draft_rule: None,
            },
            &carriers,
        )
        .await
        .expect("sim free_shipping");
        assert_eq!(
            sim_fs.shipping_excl_tax.amount,
            dec("0.00"),
            "{mode_tag} shipping HT == 0"
        );
        assert_eq!(
            sim_fs.shipping_incl_tax.amount,
            dec("0.00"),
            "{mode_tag} shipping TTC == 0"
        );
        assert_eq!(
            sim_fs.discount_amount.amount,
            dec("0.00"),
            "{mode_tag} line discount == 0"
        );
        assert_eq!(
            sim_fs.applied_rules[0].shipping_discount_amount.amount,
            dec("10.00")
        );
        assert_eq!(
            sim_fs.applied_rules[0].total_discount_amount.amount,
            dec("10.00")
        );
        deactivate_sales_rule(&app, rule_fs.id)
            .await
            .expect("deactivate fs");
    }
}

// ============================================================================
// P2 — Omnibus Announced Reduction vs Conditional / Personal Rule
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn p2_announced_reduction_uses_30d_prior_price_vs_conditional_rule(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 8).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;

    let p_100 = create_priced_product(
        &migrator,
        channel_id,
        "P2-A-100",
        "Veste 100 €",
        dec("100.00"),
        true,
        "product_standard",
        dec("50"),
        Some(dec("80.00")),
    )
    .await;
    let p_80 = create_priced_product(
        &migrator,
        channel_id,
        "P2-B-80",
        "Pull 80 €",
        dec("80.00"),
        true,
        "product_standard",
        dec("50"),
        Some(dec("80.00")),
    )
    .await;
    let p_no_hist = create_priced_product(
        &migrator,
        channel_id,
        "P2-C-NOHIST",
        "Nouveauté 100 €",
        dec("100.00"),
        true,
        "product_standard",
        dec("50"),
        None,
    )
    .await;

    // 1. Public announced rule "-20%" (no min_subtotal, no min_qty)
    let mut announced_in = base_rule_input(
        channel_id,
        groups.clone(),
        "Soldes -20%",
        "Soldes -20 %",
        10,
        CouponMode::SingleCode,
        RuleActionType::Percent,
        dec("20"),
    );
    announced_in.announcement = Some(Announcement::Public);
    announced_in.single_coupon_code = Some("SOLDES20".to_owned());
    let announced = create_sales_rule(&app, &announced_in, &[])
        .await
        .expect("announced rule");
    assert!(announced.announced_qualification.is_announced);

    let sim_announced = simulate_cart_rules(
        &app,
        &SimulationInput {
            channel_id,
            customer_group_id: None,
            destination_country: Some("FR".to_owned()),
            shipping_carrier_code: None,
            shipping_method_code: None,
            shipping_amount: None,
            coupon_code: Some("SOLDES20".to_owned()),
            items: vec![
                SimulationLineInput {
                    product_id: p_100,
                    qty: dec("1"),
                },
                SimulationLineInput {
                    product_id: p_80,
                    qty: dec("1"),
                },
                SimulationLineInput {
                    product_id: p_no_hist,
                    qty: dec("1"),
                },
            ],
            draft_rule_id: None,
            draft_rule: None,
        },
        &[],
    )
    .await
    .expect("sim announced");

    // Product A (100 € current, 80 € ref) -> costs 64.00 € (discount 36.00 €)
    assert_eq!(
        sim_announced.lines[0].row_total_incl_tax.amount,
        dec("64.00")
    );
    assert_eq!(
        sim_announced.lines[0].row_discount_amount.amount,
        dec("36.00")
    );
    // Product B (80 € current, 80 € ref) -> costs 64.00 € (discount 16.00 €)
    assert_eq!(
        sim_announced.lines[1].row_total_incl_tax.amount,
        dec("64.00")
    );
    assert_eq!(
        sim_announced.lines[1].row_discount_amount.amount,
        dec("16.00")
    );
    // Product C (100 € current, no history) -> falls back to current price -> 80.00 €
    assert_eq!(
        sim_announced.lines[2].row_total_incl_tax.amount,
        dec("80.00")
    );
    assert_eq!(
        sim_announced.lines[2].row_discount_amount.amount,
        dec("20.00")
    );

    // 2. Conditional rule "-20% dès 3 articles" -> NOT announced -> 80 € per item at 100 €
    let mut cond_in = base_rule_input(
        channel_id,
        groups.clone(),
        "Conditionnelle 3 articles",
        "-20 % dès 3 articles",
        20,
        CouponMode::SingleCode,
        RuleActionType::Percent,
        dec("20"),
    );
    cond_in.announcement = Some(Announcement::Public);
    cond_in.conditions.min_qty = Some(3);
    cond_in.single_coupon_code = Some("LOT3X20".to_owned());
    let cond = create_sales_rule(&app, &cond_in, &[])
        .await
        .expect("cond rule");
    assert!(!cond.announced_qualification.is_announced);

    let sim_cond = simulate_cart_rules(
        &app,
        &SimulationInput {
            channel_id,
            customer_group_id: None,
            destination_country: Some("FR".to_owned()),
            shipping_carrier_code: None,
            shipping_method_code: None,
            shipping_amount: None,
            coupon_code: Some("LOT3X20".to_owned()),
            items: vec![SimulationLineInput {
                product_id: p_100,
                qty: dec("3"),
            }],
            draft_rule_id: None,
            draft_rule: None,
        },
        &[],
    )
    .await
    .expect("sim cond");
    assert_eq!(sim_cond.lines[0].row_total_incl_tax.amount, dec("240.00"));
    assert_eq!(sim_cond.lines[0].row_discount_amount.amount, dec("60.00"));

    let sim_cond_not_met = simulate_cart_rules(
        &app,
        &SimulationInput {
            channel_id,
            customer_group_id: None,
            destination_country: Some("FR".to_owned()),
            shipping_carrier_code: None,
            shipping_method_code: None,
            shipping_amount: None,
            coupon_code: Some("LOT3X20".to_owned()),
            items: vec![SimulationLineInput {
                product_id: p_100,
                qty: dec("2"),
            }],
            draft_rule_id: None,
            draft_rule: None,
        },
        &[],
    )
    .await
    .expect("sim not met");
    assert_eq!(
        sim_cond_not_met.coupon_status,
        Some(CartCouponStatus {
            status: "not_applicable".to_owned(),
            code: "LOT3X20".to_owned(),
            reason: Some(CouponNotApplicableReason::MinimumQuantity {
                min_qty: 3,
                current_qty: 2,
            }),
        })
    );

    // 3. No product page displays a strikethrough / prior price derived from the coupon code!
    let resolved = resolve_storefront_path(&app, "p2-a-100", None)
        .await
        .expect("resolve product");
    match resolved {
        ResolvedStorefrontRoute::Product { product, .. } => {
            assert_eq!(product.price.amount, dec("100.00"));
            if let Some(omnibus) = &product.omnibus {
                assert!(
                    !omnibus.is_on_sale
                        && !omnibus.show_discount_badge
                        && omnibus.reference_price.is_none()
                        && omnibus.discount_percent.is_none(),
                    "cart coupon must never trigger strikethrough prior_price or discount badge on a product page (got {omnibus:?})"
                );
            }
        }
        other => panic!("expected Product route, got {other:?}"),
    }
}

// ============================================================================
// P3 — 50 Concurrent PlaceOrders (Real PG Connections) + Cancel/Expiry Race
//      + Per-Customer & Per-Guest-Email Counters + No Release on Refund
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn p3_concurrent_50_place_orders_on_10_use_code_and_cancel_expiry_race(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 65).await;
    let admin_id = create_test_admin(&migrator).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;

    let product_id = create_priced_product(
        &migrator,
        channel_id,
        "P3-CONC-1",
        "Produit Concurrence",
        dec("40.00"),
        true,
        "product_standard",
        dec("100"),
        None,
    )
    .await;

    let mut rule_in = base_rule_input(
        channel_id,
        groups.clone(),
        "Limite 10 utilisations",
        "Promo Limitée -10 €",
        10,
        CouponMode::SingleCode,
        RuleActionType::FixedCart,
        dec("10.00"),
    );
    rule_in.single_coupon_code = Some("LIMIT10".to_owned());
    rule_in.single_coupon_usage_limit = Some(10);
    let rule = create_sales_rule(&app, &rule_in, &[])
        .await
        .expect("create limit10");

    let free_carriers: Vec<Arc<dyn ShippingCarrier>> = vec![Arc::new(FlatTestCarrier {
        amount: dec("0.00"),
        price_tax_included: true,
    })];
    let mut prepared_carts: Vec<(String, Money)> = Vec::with_capacity(50);
    for _ in 0..50 {
        let c = add_cart_item_for_customer(
            &app,
            None,
            None,
            product_id,
            dec("1"),
            json!({}),
            None,
            &free_carriers,
            &[],
        )
        .await
        .expect("add item");
        let tok = c.cart_token.expect("token");
        let _ = select_cart_shipping_method_with_pickup_for_customer(
            &app,
            &tok,
            "flat_test",
            "standard",
            None,
            None,
            None,
            None,
            &free_carriers,
            &[],
        )
        .await
        .expect("select ship");
        let applied = apply_cart_coupon_with_services(
            &app,
            &throttle_key(),
            &tok,
            "LIMIT10",
            test_ip(),
            None,
            &free_carriers,
            &[],
        )
        .await
        .expect("apply LIMIT10");
        assert_eq!(applied.cart.grand_total.amount, dec("30.00"));
        prepared_carts.push((tok, applied.cart.grand_total));
    }

    // Fire 50 concurrent PlaceOrder calls simultaneously over real PostgreSQL connections!
    let barrier = Arc::new(Barrier::new(50));
    let mut handles = Vec::with_capacity(50);
    for (idx, (token, expected_total)) in prepared_carts.into_iter().enumerate() {
        let pool = app.clone();
        let bar = Arc::clone(&barrier);
        let task_carriers = free_carriers.clone();
        handles.push(tokio::spawn(async move {
            bar.wait().await;
            place_order_for_storefront(
                &pool,
                &PlaceOrderInput {
                    cart_token: token,
                    customer_email: format!("buyer-{idx}@example.test"),
                    customer_first_name: "Buyer".to_owned(),
                    customer_last_name: format!("N{idx}"),
                    billing_address: fr_addr(),
                    shipping_address: Some(fr_addr()),
                    buyer_company_name: None,
                    buyer_siren: None,
                    buyer_vat_number: None,
                    payment_provider_code: "bank_transfer".to_owned(),
                    terms_accepted: true,
                    terms_version: "v1.0-fr".to_owned(),
                    expected_grand_total: expected_total,
                },
                &BankTransferProvider::demo(),
                &task_carriers,
                None,
                &[],
                &CheckoutAccount {
                    customer_id: None,
                    tracking_key: None,
                    coupon_subject_key: Some(subject_key()),
                },
            )
            .await
        }));
    }

    let mut succeeded_orders = Vec::new();
    let mut exhausted_count = 0_usize;
    for h in handles {
        match h.await.expect("task join") {
            Ok(placed) => succeeded_orders.push(placed),
            Err(GelyanError::Conflict { ref code, .. }) if code == "coupon_usage_exhausted" => {
                exhausted_count += 1;
            }
            Err(other) => panic!("unexpected error under concurrency (deadlock/other): {other:?}"),
        }
    }

    assert_eq!(succeeded_orders.len(), 10, "exact 10 orders must win");
    assert_eq!(
        exhausted_count, 40,
        "exact 40 calls must get coupon_usage_exhausted"
    );

    let times_used: i32 =
        sqlx::query_scalar("SELECT times_used FROM sales_rule_coupons WHERE rule_id = $1")
            .bind(rule.id)
            .fetch_one(&app)
            .await
            .expect("times_used");
    assert_eq!(times_used, 10);

    let reserved_usages: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sales_rule_usages WHERE rule_id = $1 AND status = 'reserved'",
    )
    .bind(rule.id)
    .fetch_one(&app)
    .await
    .expect("reserved usages");
    assert_eq!(reserved_usages, 10);

    let reserved_qty: Decimal =
        sqlx::query_scalar("SELECT reserved_qty FROM inventory_items WHERE product_id = $1")
            .bind(product_id)
            .fetch_one(&app)
            .await
            .expect("reserved_qty");
    assert_eq!(
        reserved_qty,
        dec("10"),
        "stock reserved must equal winning orders"
    );

    // --- Race: simultaneous cancel_order AND expire_unpaid_order on order #0 ---
    let race_order_id = succeeded_orders[0].order_id;
    sqlx::query("UPDATE orders SET expires_at = now() - interval '5 minutes' WHERE id = $1")
        .bind(race_order_id)
        .execute(&migrator)
        .await
        .expect("backdate expires_at");

    let race_bar = Arc::new(Barrier::new(2));
    let p_cancel = app.clone();
    let b1 = Arc::clone(&race_bar);
    let t_cancel = tokio::spawn(async move {
        b1.wait().await;
        cancel_order(
            &p_cancel,
            race_order_id,
            Some("race cancel"),
            Some(admin_id),
        )
        .await
    });
    let p_expire = app.clone();
    let b2 = Arc::clone(&race_bar);
    let t_expire = tokio::spawn(async move {
        b2.wait().await;
        expire_unpaid_order(&p_expire, race_order_id).await
    });

    let res_cancel = t_cancel.await.expect("cancel join");
    let res_expire = t_expire.await.expect("expire join");
    let cancel_won = res_cancel.is_ok();
    let expire_won = matches!(res_expire, Ok(ExpireOrderOutcome::Expired));
    assert!(
        cancel_won ^ expire_won,
        "exactly one of cancel ({res_cancel:?}) or expire ({res_expire:?}) must win"
    );

    let times_used_after_race: i32 =
        sqlx::query_scalar("SELECT times_used FROM sales_rule_coupons WHERE rule_id = $1")
            .bind(rule.id)
            .fetch_one(&app)
            .await
            .expect("times_used");
    assert_eq!(times_used_after_race, 9, "release must happen EXACTLY ONCE");

    let race_status: String =
        sqlx::query_scalar("SELECT status FROM sales_rule_usages WHERE order_id = $1")
            .bind(race_order_id)
            .fetch_one(&app)
            .await
            .expect("race usage status");
    assert_eq!(race_status, "released");

    let reserved_after_race: Decimal =
        sqlx::query_scalar("SELECT reserved_qty FROM inventory_items WHERE product_id = $1")
            .bind(product_id)
            .fetch_one(&app)
            .await
            .expect("reserved_qty");
    assert_eq!(reserved_after_race, dec("9"));

    // --- Pure expiration on order #1 releases 1 usage (9 -> 8) ---
    let exp_order_id = succeeded_orders[1].order_id;
    sqlx::query("UPDATE orders SET expires_at = now() - interval '1 minute' WHERE id = $1")
        .bind(exp_order_id)
        .execute(&migrator)
        .await
        .expect("backdate order #1");
    let exp_out = expire_unpaid_order(&app, exp_order_id)
        .await
        .expect("expire");
    assert_eq!(exp_out, ExpireOrderOutcome::Expired);
    let exp_again = expire_unpaid_order(&app, exp_order_id)
        .await
        .expect("expire twice");
    assert_eq!(exp_again, ExpireOrderOutcome::AlreadyHandled);

    // --- Pure cancellation on order #2 releases 1 usage (8 -> 7) ---
    cancel_order(
        &app,
        succeeded_orders[2].order_id,
        Some("admin cancel"),
        Some(admin_id),
    )
    .await
    .expect("cancel order #2");
    let times_used_after_both: i32 =
        sqlx::query_scalar("SELECT times_used FROM sales_rule_coupons WHERE rule_id = $1")
            .bind(rule.id)
            .fetch_one(&app)
            .await
            .expect("times_used");
    assert_eq!(times_used_after_both, 7);

    // --- Payment on order #3 moves usage to `consumed`, and refund does NOT release it ---
    let paid_order_id = succeeded_orders[3].order_id;
    let paid_detail = confirm_bank_transfer(
        &app,
        paid_order_id,
        &ConfirmBankTransferInput {
            received_amount: succeeded_orders[3].grand_total,
            bank_reference: Some("VIR-P3-3".to_owned()),
            received_at: None,
            comment: None,
            admin_id: Some(admin_id),
        },
    )
    .await
    .expect("confirm payment");
    let status_paid: String =
        sqlx::query_scalar("SELECT status FROM sales_rule_usages WHERE order_id = $1")
            .bind(paid_order_id)
            .fetch_one(&app)
            .await
            .expect("paid usage status");
    assert_eq!(status_paid, "consumed");

    let invoices = list_order_invoices(&app, paid_order_id)
        .await
        .expect("invoices");
    let reg = GelyanBuilder::new().build().expect("reg");
    let _cm = create_credit_memo(
        &app,
        &reg,
        paid_order_id,
        &CreateCreditMemoInput {
            invoice_id: invoices[0].id,
            reason: Some("Retour client".to_owned()),
            items: paid_detail
                .items
                .iter()
                .map(|it| CreditMemoItemInput {
                    order_item_id: it.id,
                    qty: it.qty_ordered.parse::<Decimal>().expect("qty"),
                    return_to_stock: false,
                })
                .collect(),
            shipping_refund_excl_tax: Decimal::ZERO,
            adjustment: None,
            refund_mode: RefundMode::Offline,
            mark_offline_settled: true,
            bank_reference: Some("REF-P3".to_owned()),
            actor_admin_id: Some(admin_id),
            actor_name: Some("Ada Lovelace".to_owned()),
        },
    )
    .await
    .expect("create credit memo");

    let status_after_refund: String =
        sqlx::query_scalar("SELECT status FROM sales_rule_usages WHERE order_id = $1")
            .bind(paid_order_id)
            .fetch_one(&app)
            .await
            .expect("usage after refund");
    assert_eq!(
        status_after_refund, "consumed",
        "refund MUST NOT release usage"
    );
    let times_used_after_refund: i32 =
        sqlx::query_scalar("SELECT times_used FROM sales_rule_coupons WHERE rule_id = $1")
            .bind(rule.id)
            .fetch_one(&app)
            .await
            .expect("times_used");
    assert_eq!(
        times_used_after_refund, 7,
        "times_used unchanged by credit memo"
    );

    // --- Per-guest-email HMAC counter & Per-customer counter ---
    let mut per_subj_in = base_rule_input(
        channel_id,
        groups,
        "1 par sujet",
        "Bienvenue -5 €",
        25,
        CouponMode::SingleCode,
        RuleActionType::FixedCart,
        dec("5.00"),
    );
    per_subj_in.single_coupon_code = Some("ONCE5".to_owned());
    per_subj_in.uses_per_customer = Some(1);
    per_subj_in.uses_per_guest_email = Some(1);
    let per_subj_rule = create_sales_rule(&app, &per_subj_in, &[])
        .await
        .expect("per_subj");

    let c1 = add_cart_item_for_customer(
        &app,
        None,
        None,
        product_id,
        dec("1"),
        json!({}),
        None,
        &free_carriers,
        &[],
    )
    .await
    .expect("c1");
    let t1 = c1.cart_token.expect("t1");
    let _ = select_cart_shipping_method_with_pickup_for_customer(
        &app,
        &t1,
        "flat_test",
        "standard",
        None,
        None,
        None,
        None,
        &free_carriers,
        &[],
    )
    .await
    .expect("ship1");
    let c1 = apply_cart_coupon_with_services(
        &app,
        &throttle_key(),
        &t1,
        "ONCE5",
        test_ip(),
        None,
        &free_carriers,
        &[],
    )
    .await
    .expect("apply once5");
    place_order_for_storefront(
        &app,
        &PlaceOrderInput {
            cart_token: t1,
            customer_email: "Alice.Guest@Example.Test".to_owned(),
            customer_first_name: "Alice".to_owned(),
            customer_last_name: "Guest".to_owned(),
            billing_address: fr_addr(),
            shipping_address: Some(fr_addr()),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: c1.cart.grand_total,
        },
        &BankTransferProvider::demo(),
        &free_carriers,
        None,
        &[],
        &CheckoutAccount {
            customer_id: None,
            tracking_key: None,
            coupon_subject_key: Some(subject_key()),
        },
    )
    .await
    .expect("first guest order");

    let c2 = add_cart_item_for_customer(
        &app,
        None,
        None,
        product_id,
        dec("1"),
        json!({}),
        None,
        &free_carriers,
        &[],
    )
    .await
    .expect("c2");
    let t2 = c2.cart_token.expect("t2");
    let _ = select_cart_shipping_method_with_pickup_for_customer(
        &app,
        &t2,
        "flat_test",
        "standard",
        None,
        None,
        None,
        None,
        &free_carriers,
        &[],
    )
    .await
    .expect("ship2");
    let c2 = apply_cart_coupon_with_services(
        &app,
        &throttle_key(),
        &t2,
        "ONCE5",
        test_ip(),
        None,
        &free_carriers,
        &[],
    )
    .await
    .expect("apply once5 #2");
    let err_guest2 = place_order_for_storefront(
        &app,
        &PlaceOrderInput {
            cart_token: t2,
            customer_email: "  alice.guest@example.test ".to_owned(),
            customer_first_name: "Alice".to_owned(),
            customer_last_name: "Guest".to_owned(),
            billing_address: fr_addr(),
            shipping_address: Some(fr_addr()),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: c2.cart.grand_total,
        },
        &BankTransferProvider::demo(),
        &free_carriers,
        None,
        &[],
        &CheckoutAccount {
            customer_id: None,
            tracking_key: None,
            coupon_subject_key: Some(subject_key()),
        },
    )
    .await
    .expect_err("second guest order must fail");
    assert!(
        matches!(err_guest2, GelyanError::Conflict { ref code, .. } if code == "coupon_usage_exhausted"),
        "expected coupon_usage_exhausted, got {err_guest2:?}"
    );

    let stored_key: Vec<u8> =
        sqlx::query_scalar("SELECT subject_key FROM sales_rule_usage_counters WHERE rule_id = $1")
            .bind(per_subj_rule.id)
            .fetch_one(&app)
            .await
            .expect("subject_key");
    assert_eq!(stored_key.len(), 32);
    assert_eq!(
        stored_key.as_slice(),
        &subject_key().for_guest_email("alice.guest@example.test")
    );

    // Signed-in customer 1st order succeeds, 2nd fails with coupon_usage_exhausted
    let acc_keys = AccountKeys {
        tokens: AccountTokenKey::new([7; 32]),
        throttle: throttle_key(),
    };
    let svc = AccountsService::new(app.clone(), acc_keys.clone())
        .with_clock(Clock::fixed(OffsetDateTime::now_utc()));
    let scope = resolve_store_scope(&app, None).await.expect("scope");
    svc.register(
        &scope,
        &RegistrationInput {
            email: "signedin.p3@example.test".to_owned(),
            password: "Kopang-Granit-2026".to_owned(),
            first_name: "Luc".to_owned(),
            last_name: "Moreau".to_owned(),
            company_name: None,
            siren: None,
            vat_number: None,
            order_id: None,
            order_token: None,
        },
    )
    .await
    .expect("register");
    let cust_id: Uuid =
        sqlx::query_scalar("SELECT id FROM customers WHERE email = 'signedin.p3@example.test'")
            .fetch_one(&app)
            .await
            .expect("cust_id");

    let cc1 = add_cart_item_for_customer(
        &app,
        None,
        None,
        product_id,
        dec("1"),
        json!({}),
        Some(cust_id),
        &free_carriers,
        &[],
    )
    .await
    .expect("cc1");
    let ct1 = cc1.cart_token.expect("ct1");
    let _ = select_cart_shipping_method_with_pickup_for_customer(
        &app,
        &ct1,
        "flat_test",
        "standard",
        None,
        None,
        None,
        Some(cust_id),
        &free_carriers,
        &[],
    )
    .await
    .expect("ship cust1");
    let cc1 = apply_cart_coupon_with_services(
        &app,
        &throttle_key(),
        &ct1,
        "ONCE5",
        test_ip(),
        Some(cust_id),
        &free_carriers,
        &[],
    )
    .await
    .expect("apply customer #1");
    place_order_for_storefront(
        &app,
        &PlaceOrderInput {
            cart_token: ct1,
            customer_email: "signedin.p3@example.test".to_owned(),
            customer_first_name: "Luc".to_owned(),
            customer_last_name: "Moreau".to_owned(),
            billing_address: fr_addr(),
            shipping_address: Some(fr_addr()),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: cc1.cart.grand_total,
        },
        &BankTransferProvider::demo(),
        &free_carriers,
        None,
        &[],
        &CheckoutAccount {
            customer_id: Some(cust_id),
            tracking_key: Some(acc_keys.tokens.clone()),
            coupon_subject_key: Some(subject_key()),
        },
    )
    .await
    .expect("customer 1st order");

    let cc2 = add_cart_item_for_customer(
        &app,
        None,
        None,
        product_id,
        dec("1"),
        json!({}),
        Some(cust_id),
        &[],
        &[],
    )
    .await
    .expect("cc2");
    let ct2 = cc2.cart_token.expect("ct2");
    let err_cust_apply = apply_cart_coupon_with_services(
        &app,
        &throttle_key(),
        &ct2,
        "ONCE5",
        test_ip(),
        Some(cust_id),
        &[],
        &[],
    )
    .await
    .expect_err("customer 2nd coupon apply must be exhausted");
    assert!(
        matches!(err_cust_apply, GelyanError::Validation { ref code, .. } if code == "coupon_usage_exhausted"),
        "expected coupon_usage_exhausted, got {err_cust_apply:?}"
    );
}

// ============================================================================
// P4 — Factur-X EN 16931 BG-27 + Partial Then Final Credit Memo Exactness
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn p4_facturx_bg27_and_partial_then_final_credit_memo_exact(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 8).await;
    let admin_id = create_test_admin(&migrator).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![Arc::new(FlatTestCarrier {
        amount: dec("12.00"),
        price_tax_included: true,
    })];

    let p_20 = create_priced_product(
        &migrator,
        channel_id,
        "P4-20",
        "Lampe Granit",
        dec("49.99"),
        true,
        "product_standard",
        dec("50"),
        None,
    )
    .await;
    let p_55 = create_priced_product(
        &migrator,
        channel_id,
        "P4-55",
        "Carnet Papier",
        dec("17.50"),
        true,
        "product_reduced_5_5",
        dec("50"),
        None,
    )
    .await;

    let mut rule_in = base_rule_input(
        channel_id,
        groups,
        "FacturX BG27 -15%",
        "Remise Code PRINTEMPS15",
        10,
        CouponMode::SingleCode,
        RuleActionType::Percent,
        dec("15"),
    );
    rule_in.announcement = Some(Announcement::Personal);
    rule_in.applies_to_shipping = true;
    rule_in.single_coupon_code = Some("PRINTEMPS15".to_owned());
    create_sales_rule(&app, &rule_in, &carriers)
        .await
        .expect("create rule");

    let c = add_cart_item_for_customer(
        &app,
        None,
        None,
        p_20,
        dec("3"),
        json!({}),
        None,
        &carriers,
        &[],
    )
    .await
    .expect("add p20");
    let tok = c.cart_token.expect("tok");
    let _ = add_cart_item_for_customer(
        &app,
        Some(&tok),
        None,
        p_55,
        dec("3"),
        json!({}),
        None,
        &carriers,
        &[],
    )
    .await
    .expect("add p55");
    let _ = update_cart_destination(&app, Some(&tok), None, "FR", Some("75004"))
        .await
        .expect("dest");
    let _ = select_cart_shipping_method_with_pickup_for_customer(
        &app,
        &tok,
        "flat_test",
        "standard",
        None,
        None,
        None,
        None,
        &carriers,
        &[],
    )
    .await
    .expect("ship");
    let cart = apply_cart_coupon_with_services(
        &app,
        &throttle_key(),
        &tok,
        "PRINTEMPS15",
        test_ip(),
        None,
        &carriers,
        &[],
    )
    .await
    .expect("apply");

    let placed = place_order_for_storefront(
        &app,
        &PlaceOrderInput {
            cart_token: tok,
            customer_email: "p4@example.test".to_owned(),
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
            expected_grand_total: cart.cart.grand_total,
        },
        &BankTransferProvider::demo(),
        &carriers,
        None,
        &[],
        &CheckoutAccount {
            customer_id: None,
            tracking_key: None,
            coupon_subject_key: Some(subject_key()),
        },
    )
    .await
    .expect("place");

    let paid = confirm_bank_transfer(
        &app,
        placed.order_id,
        &ConfirmBankTransferInput {
            received_amount: placed.grand_total,
            bank_reference: Some("VIR-P4".to_owned()),
            received_at: None,
            comment: None,
            admin_id: Some(admin_id),
        },
    )
    .await
    .expect("confirm");

    let invoices = list_order_invoices(&app, paid.id).await.expect("invoices");
    assert_eq!(invoices.len(), 1);
    let inv = &invoices[0];

    // Render and seal the real Factur-X PDF/A-3b via AsyncWorker + LocalMediaStorage and inspect
    // the embedded `factur-x.xml` directly inside the sealed PDF bytes!
    let tmp_media_dir = std::env::temp_dir().join(format!("gelyan-p4-facturx-{}", Uuid::now_v7()));
    let storage: Arc<dyn MediaStorage> = Arc::new(LocalMediaStorage::new(&tmp_media_dir));
    let reg = GelyanBuilder::new()
        .with_media_storage(Arc::clone(&storage))
        .build()
        .expect("reg");
    let worker = AsyncWorker::new(app.clone(), WorkerConfig::default(), &reg);
    let mut rendered = false;
    for _ in 0..8 {
        match worker.process_one().await.expect("worker step") {
            WorkerStepOutcome::Completed { job_type, .. }
                if job_type == "accounting.render_facturx_pdf" =>
            {
                rendered = true;
                break;
            }
            WorkerStepOutcome::Idle => break,
            _ => {}
        }
    }
    assert!(
        rendered,
        "Factur-X render job must complete for issued invoice"
    );
    let sealed_pdf = download_pdf(
        &app,
        storage.as_ref(),
        AccountingDocumentKind::Invoice,
        inv.id,
    )
    .await
    .expect("download sealed Factur-X PDF");
    if let Ok(dump_dir) = std::env::var("GELYAN_P4_FACTURX_DUMP_DIR") {
        let dir = std::path::Path::new(&dump_dir).join("invoice");
        std::fs::create_dir_all(&dir).expect("create dump dir");
        std::fs::write(dir.join("document.pdf"), &sealed_pdf.bytes).expect("write inv pdf");
    }
    let pdf_doc = lopdf::Document::load_mem(&sealed_pdf.bytes).expect("parse Factur-X PDF");
    let embedded_xml = pdf_doc
        .objects
        .values()
        .filter_map(|obj| obj.as_stream().ok())
        .filter_map(|stream| stream.decompressed_content().ok())
        .filter_map(|bytes| String::from_utf8(bytes).ok())
        .find(|text| text.contains("CrossIndustryInvoice"))
        .expect("embedded factur-x.xml stream inside sealed PDF");
    assert!(
        embedded_xml.contains("<ram:SpecifiedTradeAllowanceCharge>"),
        "BG-27 must be emitted in Factur-X XML"
    );
    assert!(
        embedded_xml.contains("<ram:ReasonCode>95</ram:ReasonCode>"),
        "BT-140 must be 95"
    );
    assert!(
        embedded_xml.contains("<ram:Reason>Remise Code PRINTEMPS15</ram:Reason>"),
        "BT-139 must carry customer rule label"
    );
    assert!(
        embedded_xml.contains(&format!(
            "<ram:GrandTotalAmount>{}</ram:GrandTotalAmount>",
            round_currency(inv.grand_total, 2).normalize()
        )),
        "XML GrandTotalAmount must equal invoice grand_total"
    );
    // Partial credit memo: qty 1 of each line, no shipping refund
    let cm1 = create_credit_memo(
        &app,
        &reg,
        paid.id,
        &CreateCreditMemoInput {
            invoice_id: inv.id,
            reason: Some("Avoir partiel".to_owned()),
            items: paid
                .items
                .iter()
                .map(|it| CreditMemoItemInput {
                    order_item_id: it.id,
                    qty: dec("1"),
                    return_to_stock: false,
                })
                .collect(),
            shipping_refund_excl_tax: Decimal::ZERO,
            adjustment: None,
            refund_mode: RefundMode::Offline,
            mark_offline_settled: true,
            bank_reference: Some("REF-P4-1".to_owned()),
            actor_admin_id: Some(admin_id),
            actor_name: Some("Ada Lovelace".to_owned()),
        },
    )
    .await
    .expect("partial cm");

    // Final credit memo: remaining qty 2 of each line + full discounted shipping
    let cm2 = create_credit_memo(
        &app,
        &reg,
        paid.id,
        &CreateCreditMemoInput {
            invoice_id: inv.id,
            reason: Some("Avoir final".to_owned()),
            items: paid
                .items
                .iter()
                .map(|it| CreditMemoItemInput {
                    order_item_id: it.id,
                    qty: dec("2"),
                    return_to_stock: false,
                })
                .collect(),
            shipping_refund_excl_tax: inv.shipping_excl_tax,
            adjustment: None,
            refund_mode: RefundMode::Offline,
            mark_offline_settled: true,
            bank_reference: Some("REF-P4-2".to_owned()),
            actor_admin_id: Some(admin_id),
            actor_name: Some("Ada Lovelace".to_owned()),
        },
    )
    .await
    .expect("final cm");

    assert_eq!(
        round_currency(cm1.grand_total + cm2.grand_total, 2),
        inv.grand_total,
        "partial + final credit memos must equal invoice grand_total to the cent"
    );
    assert_eq!(
        round_currency(cm1.tax_amount + cm2.tax_amount, 2),
        inv.tax_amount,
        "partial + final credit memos must equal invoice tax_amount to the cent"
    );
    assert_eq!(
        round_currency(cm1.subtotal_excl_tax + cm2.subtotal_excl_tax, 2),
        inv.subtotal_excl_tax,
        "partial + final credit memos must equal invoice subtotal_excl_tax to the cent"
    );

    for oi in &paid.items {
        let cm_disc: Decimal = sqlx::query_scalar(
            "SELECT COALESCE(SUM(row_discount_amount), 0) FROM credit_memo_items WHERE order_item_id = $1",
        )
        .bind(oi.id)
        .fetch_one(&app)
        .await
        .expect("cm item disc sum");
        assert_eq!(
            cm_disc, oi.row_discount_amount.amount,
            "credit memos must return exact row_discount_amount without losing a cent"
        );
    }

    // Also render Factur-X PDFs for BOTH partial and final credit memos and verify BG-27 + TypeCode=381.
    for _ in 0..12 {
        if worker.process_one().await.expect("cm worker step") == WorkerStepOutcome::Idle {
            break;
        }
    }
    for (label, cm_id, expected_grand) in [
        ("partial credit memo", cm1.id, cm1.grand_total),
        ("final credit memo", cm2.id, cm2.grand_total),
    ] {
        let cm_pdf = download_pdf(
            &app,
            storage.as_ref(),
            AccountingDocumentKind::CreditMemo,
            cm_id,
        )
        .await
        .expect("download sealed credit memo Factur-X PDF");
        if let Ok(dump_dir) = std::env::var("GELYAN_P4_FACTURX_DUMP_DIR") {
            let slug = label.replace(' ', "-");
            let dir = std::path::Path::new(&dump_dir).join(slug);
            std::fs::create_dir_all(&dir).expect("create cm dump dir");
            std::fs::write(dir.join("document.pdf"), &cm_pdf.bytes).expect("write cm pdf");
        }
        let cm_doc = lopdf::Document::load_mem(&cm_pdf.bytes).expect("parse CM Factur-X PDF");
        let cm_xml = cm_doc
            .objects
            .values()
            .filter_map(|obj| obj.as_stream().ok())
            .filter_map(|stream| stream.decompressed_content().ok())
            .filter_map(|bytes| String::from_utf8(bytes).ok())
            .find(|text| text.contains("CrossIndustryInvoice"))
            .expect("embedded factur-x.xml inside credit memo PDF");
        assert!(
            cm_xml.contains("<ram:TypeCode>381</ram:TypeCode>"),
            "{label} must be TypeCode 381"
        );
        assert!(
            cm_xml.contains("<ram:ReasonCode>95</ram:ReasonCode>"),
            "{label} must emit BG-27 BT-140=95"
        );
        assert!(
            cm_xml.contains("<ram:Reason>Remise Code PRINTEMPS15</ram:Reason>"),
            "{label} must carry customer rule label in BT-139"
        );
        assert!(
            cm_xml.contains(&format!(
                "<ram:GrandTotalAmount>{}</ram:GrandTotalAmount>",
                round_currency(expected_grand, 2).normalize()
            )),
            "{label} XML GrandTotalAmount must equal credit memo grand_total"
        );
    }
    let _ = std::fs::remove_dir_all(&tmp_media_dir);

    // Order confirmation intent is enqueued with zero-PII payload (ID only) and `orders.applied_rules_snapshot`
    // supplies the frozen label + display amount at mail render time.
    let outbox_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM email_outbox WHERE template_id = 'order_confirmation' AND payload->>'order_id' = $1)",
    )
    .bind(paid.id.to_string())
    .fetch_one(&app)
    .await
    .expect("order_confirmation outbox");
    assert!(outbox_exists, "order_confirmation outbox intent must exist");
    let snap: Value = sqlx::query_scalar("SELECT applied_rules_snapshot FROM orders WHERE id = $1")
        .bind(paid.id)
        .fetch_one(&app)
        .await
        .expect("order applied_rules_snapshot");
    let rules_in_snap = snap.as_array().expect("applied_rules array");
    assert_eq!(rules_in_snap.len(), 1);
    assert_eq!(rules_in_snap[0]["label"], "Remise Code PRINTEMPS15");
    assert!(
        rules_in_snap[0]["total_discount_amount_display"]
            .as_str()
            .is_some()
    );
}

// ============================================================================
// Cart Merge (`CouponRemoved`), GDPR Export & Anonymisation, DST, Batch Job
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn cart_merge_gdpr_export_anonymisation_dst_and_batch_idempotence(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 8).await;
    let (channel_id, all_groups, guest_group_id, _general_group_id) =
        default_channel_and_groups(&app).await;

    let product_id = create_priced_product(
        &migrator,
        channel_id,
        "P14E-MISC-1",
        "Produit Divers",
        dec("60.00"),
        true,
        "product_standard",
        dec("50"),
        None,
    )
    .await;

    // 1. Cart merge: guest-only coupon is stripped when merging into signed-in customer
    let mut guest_only_in = base_rule_input(
        channel_id,
        vec![guest_group_id],
        "Invités uniquement",
        "Offre Invité -10 €",
        10,
        CouponMode::SingleCode,
        RuleActionType::FixedCart,
        dec("10.00"),
    );
    guest_only_in.single_coupon_code = Some("GUESTONLY10".to_owned());
    create_sales_rule(&app, &guest_only_in, &[])
        .await
        .expect("guest only rule");

    let guest_cart = add_cart_item_for_customer(
        &app,
        None,
        None,
        product_id,
        dec("1"),
        json!({}),
        None,
        &[],
        &[],
    )
    .await
    .expect("guest cart");
    let guest_token = guest_cart.cart_token.expect("guest token");
    let guest_cart = apply_cart_coupon_with_services(
        &app,
        &throttle_key(),
        &guest_token,
        "GUESTONLY10",
        test_ip(),
        None,
        &[],
        &[],
    )
    .await
    .expect("apply guest coupon");
    assert_eq!(guest_cart.cart.discount_amount.amount, dec("10.00"));

    let acc_keys = AccountKeys {
        tokens: AccountTokenKey::new([8; 32]),
        throttle: throttle_key(),
    };
    let svc = AccountsService::new(app.clone(), acc_keys)
        .with_clock(Clock::fixed(OffsetDateTime::now_utc()));
    let scope = resolve_store_scope(&app, None).await.expect("scope");
    svc.register(
        &scope,
        &RegistrationInput {
            email: "merge.p14e@example.test".to_owned(),
            password: "Kopang-Granit-2026".to_owned(),
            first_name: "Nora".to_owned(),
            last_name: "Martin".to_owned(),
            company_name: None,
            siren: None,
            vat_number: None,
            order_id: None,
            order_token: None,
        },
    )
    .await
    .expect("register merge customer");
    let customer_id: Uuid =
        sqlx::query_scalar("SELECT id FROM customers WHERE email = 'merge.p14e@example.test'")
            .fetch_one(&app)
            .await
            .expect("cust id");

    let merged = merge_at_sign_in(&app, customer_id, scope.store_id, Some(&guest_token), &[])
        .await
        .expect("merge");
    assert!(
        merged
            .adjustments
            .iter()
            .any(|a| a.kind == CartAdjustmentKind::CouponRemoved),
        "expected CouponRemoved adjustment, got {:?}",
        merged.adjustments
    );
    let merged_tok = merged.cart_token.expect("merged token");
    let cart_after_merge = get_guest_cart_with_services(&app, Some(&merged_tok), None, &[], &[])
        .await
        .expect("cart after merge");
    assert!(cart_after_merge.cart.coupon_code.is_none());
    assert_eq!(cart_after_merge.cart.discount_amount.amount, dec("0.00"));

    // 2. Remove coupon works cleanly
    let mut all_in = base_rule_input(
        channel_id,
        all_groups.clone(),
        "Tous groupes",
        "Code ALL10",
        20,
        CouponMode::SingleCode,
        RuleActionType::FixedCart,
        dec("10.00"),
    );
    all_in.single_coupon_code = Some("ALL10".to_owned());
    all_in.uses_per_guest_email = Some(2);
    create_sales_rule(&app, &all_in, &[])
        .await
        .expect("all rule");

    let applied = apply_cart_coupon_with_services(
        &app,
        &throttle_key(),
        &merged_tok,
        "ALL10",
        test_ip(),
        Some(customer_id),
        &[],
        &[],
    )
    .await
    .expect("apply ALL10");
    assert_eq!(applied.cart.discount_amount.amount, dec("10.00"));
    let removed = remove_cart_coupon_with_services(&app, &merged_tok, Some(customer_id), &[], &[])
        .await
        .expect("remove ALL10");
    assert!(removed.cart.coupon_code.is_none());
    assert_eq!(removed.cart.discount_amount.amount, dec("0.00"));

    // 3. GDPR export & anonymisation of guest order scrubs `subject_key` + orphaned guest counter
    let free_carriers: Vec<Arc<dyn ShippingCarrier>> = vec![Arc::new(FlatTestCarrier {
        amount: dec("0.00"),
        price_tax_included: true,
    })];
    let anon_cart = add_cart_item_for_customer(
        &app,
        None,
        None,
        product_id,
        dec("1"),
        json!({}),
        None,
        &free_carriers,
        &[],
    )
    .await
    .expect("anon cart");
    let anon_tok = anon_cart.cart_token.expect("anon tok");
    let _ = select_cart_shipping_method_with_pickup_for_customer(
        &app,
        &anon_tok,
        "flat_test",
        "standard",
        None,
        None,
        None,
        None,
        &free_carriers,
        &[],
    )
    .await
    .expect("anon ship");
    let anon_cart = apply_cart_coupon_with_services(
        &app,
        &throttle_key(),
        &anon_tok,
        "ALL10",
        test_ip(),
        None,
        &free_carriers,
        &[],
    )
    .await
    .expect("apply ALL10 guest");
    let anon_order = place_order_for_storefront(
        &app,
        &PlaceOrderInput {
            cart_token: anon_tok,
            customer_email: "gdpr.guest@example.test".to_owned(),
            customer_first_name: "Claire".to_owned(),
            customer_last_name: "Bernard".to_owned(),
            billing_address: fr_addr(),
            shipping_address: Some(fr_addr()),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: anon_cart.cart.grand_total,
        },
        &BankTransferProvider::demo(),
        &free_carriers,
        None,
        &[],
        &CheckoutAccount {
            customer_id: None,
            tracking_key: None,
            coupon_subject_key: Some(subject_key()),
        },
    )
    .await
    .expect("place gdpr order");

    // Create a verified GDPR access+portability request linking the guest order and invoke `privacy_subject_data`
    // under the dedicated `gelyan_privacy` role.
    let gdpr_admin_id = create_test_admin(&migrator).await;
    sqlx::query(
        "INSERT INTO privacy_access_grants (admin_user_id, channel_id, granted_by, reason) VALUES ($1, $2, $1, 'P1.4e GDPR export test')",
    )
    .bind(gdpr_admin_id)
    .bind(channel_id)
    .execute(&migrator)
    .await
    .expect("grant privacy handler");
    let legal_entity_id: Uuid =
        sqlx::query_scalar("SELECT legal_entity_id FROM channels WHERE id = $1")
            .bind(channel_id)
            .fetch_one(&migrator)
            .await
            .expect("legal_entity_id");
    let req_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO privacy_requests (
            legal_entity_id, channel_id, store_id, rights, origin, filed_by,
            given_name, family_name, reply_email, status, response_due_at
        )
        VALUES (
            $1, $2, $3, ARRAY['access', 'portability']::text[], 'assisted', $4,
            'Claire', 'Bernard', 'gdpr.guest@example.test', 'received', now() + interval '30 days'
        )
        RETURNING id
        "#,
    )
    .bind(legal_entity_id)
    .bind(channel_id)
    .bind(scope.store_id)
    .bind(gdpr_admin_id)
    .fetch_one(&migrator)
    .await
    .expect("insert privacy_request");
    sqlx::query(
        "UPDATE privacy_requests SET status = 'verified', verified_at = now(), verification_method = 'assisted', verified_by = $2, revision = revision + 1 WHERE id = $1",
    )
        .bind(req_id)
        .bind(gdpr_admin_id)
        .execute(&migrator)
        .await
        .expect("verify privacy_request");
    sqlx::query(
        r#"
        INSERT INTO privacy_request_records (request_id, record_type, record_id, basis, decision, decided_by, decided_at)
        VALUES ($1, 'order', $2, 'email_and_name', 'included', $3, now())
        "#,
    )
    .bind(req_id)
    .bind(anon_order.order_id)
    .bind(gdpr_admin_id)
    .execute(&migrator)
    .await
    .expect("insert privacy_request_records");

    let mut priv_tx = migrator.begin().await.expect("priv tx");
    sqlx::query("SET LOCAL ROLE gelyan_privacy")
        .execute(&mut *priv_tx)
        .await
        .expect("set role gelyan_privacy");
    let exported: Value = sqlx::query_scalar("SELECT privacy_subject_data($1, $2)")
        .bind(req_id)
        .bind(gdpr_admin_id)
        .fetch_one(&mut *priv_tx)
        .await
        .expect("privacy_subject_data");
    priv_tx.commit().await.expect("priv commit");
    let exp_orders = exported["orders"].as_array().expect("orders array");
    assert_eq!(exp_orders.len(), 1);
    assert_eq!(exp_orders[0]["coupon_code"], "ALL10");
    let exp_rules = exp_orders[0]["applied_rules"].as_array().expect("rules");
    assert_eq!(exp_rules.len(), 1);
    // P14E-038: the public name, never the internal `rule_id` or line shares.
    assert!(exp_rules[0]["sales_rule_id"].is_string());
    assert!(exp_rules[0].get("rule_id").is_none());
    assert!(exp_rules[0].get("line_shares").is_none());
    let portable = gelyan_core::privacy::export::portable_subset(&exported);
    assert_eq!(portable["orders"][0]["coupon_code"], "ALL10");

    let pre_key: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT subject_key FROM sales_rule_usages WHERE order_id = $1")
            .bind(anon_order.order_id)
            .fetch_one(&app)
            .await
            .expect("pre_key");
    assert!(pre_key.is_some());

    // Backdate `retention_until` on the now-completed order and run the real `privacy_anonymize_order`
    // routine as `gelyan_privacy` to prove `trg_orders_scrub_sales_rule_usages` scrubs guest HMAC PII.
    let mut fix_tx = migrator.begin().await.expect("fix tx");
    sqlx::query("ALTER TABLE orders DISABLE TRIGGER trg_orders_retention_guard")
        .execute(&mut *fix_tx)
        .await
        .expect("disable retention guard");
    sqlx::query(
        "UPDATE orders SET order_status = 'completed', payment_status = 'paid', fulfillment_status = 'delivered', created_at = '2014-06-01T10:00:00Z'::timestamptz, retention_until = '2025-01-01T00:00:00Z'::timestamptz WHERE id = $1",
    )
    .bind(anon_order.order_id)
    .execute(&mut *fix_tx)
    .await
    .expect("backdate order");
    sqlx::query("ALTER TABLE orders ENABLE TRIGGER trg_orders_retention_guard")
        .execute(&mut *fix_tx)
        .await
        .expect("enable retention guard");
    fix_tx.commit().await.expect("commit fix");

    let mut disp_tx = migrator.begin().await.expect("disp tx");
    sqlx::query("SET LOCAL ROLE gelyan_privacy")
        .execute(&mut *disp_tx)
        .await
        .expect("role gelyan_privacy");
    let did_anonymize: bool = sqlx::query_scalar("SELECT privacy_anonymize_order($1)")
        .bind(anon_order.order_id)
        .fetch_one(&mut *disp_tx)
        .await
        .expect("privacy_anonymize_order");
    assert!(did_anonymize, "privacy_anonymize_order must return true");
    disp_tx.commit().await.expect("commit disp");

    let post_key: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT subject_key FROM sales_rule_usages WHERE order_id = $1")
            .bind(anon_order.order_id)
            .fetch_one(&app)
            .await
            .expect("post_key");
    assert!(
        post_key.is_none(),
        "order anonymisation must scrub guest subject_key"
    );

    let remaining_guest_counter: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sales_rule_usage_counters WHERE subject_key = $1")
            .bind(&subject_key().for_guest_email("gdpr.guest@example.test")[..])
            .fetch_one(&app)
            .await
            .expect("counter count");
    assert_eq!(
        remaining_guest_counter, 0,
        "orphaned guest usage counter must be removed on order anonymisation"
    );

    let ord_detail = get_admin_order_detail(&app, anon_order.order_id)
        .await
        .expect("order detail");
    assert_eq!(ord_detail.coupon_code.as_deref(), Some("ALL10"));
    assert_eq!(ord_detail.applied_rules.len(), 1);

    // 4. DST validity boundaries in `Europe/Paris`
    let mut dst_in = base_rule_input(
        channel_id,
        all_groups.clone(),
        "DST Paris",
        "Promo DST",
        30,
        CouponMode::Generated,
        RuleActionType::Percent,
        dec("5"),
    );
    dst_in.valid_from = "2026-03-29T01:30".to_owned();
    dst_in.valid_to = Some("2026-03-29T03:30".to_owned());
    let dst_rule = create_sales_rule(&app, &dst_in, &[])
        .await
        .expect("dst rule");
    assert_eq!(dst_rule.valid_from.hour(), 0); // 01:30 CET = 00:30 UTC
    assert_eq!(dst_rule.valid_from.minute(), 30);
    let dst_end = dst_rule.valid_to.expect("valid_to");
    assert_eq!(dst_end.hour(), 1); // 03:30 CEST = 01:30 UTC
    assert_eq!(dst_end.minute(), 30);
    let fetched_dst = get_sales_rule(&app, dst_rule.id).await.expect("get dst");
    assert_eq!(fetched_dst.valid_from_local, "2026-03-29T01:30");
    assert_eq!(
        fetched_dst.valid_to_local.as_deref(),
        Some("2026-03-29T03:30")
    );

    // 5. Coupon batch generation via `async_jobs` + replay idempotence + CSV formula escaping
    let batch = enqueue_coupon_batch(
        &app,
        dst_rule.id,
        &GenerateCouponsInput {
            quantity: 25,
            code_length: Some(10),
            format: CouponFormat::Alphanumeric,
            prefix: Some("VIP-".to_owned()),
            suffix: None,
            dash_every: Some(4),
            usage_limit: Some(1),
        },
    )
    .await
    .expect("enqueue batch");
    assert_eq!(batch.status, CouponBatchStatus::Queued);

    let registry = GelyanBuilder::new().build().expect("registry");
    let worker = AsyncWorker::new(app.clone(), WorkerConfig::default(), &registry);
    let mut batch_done = false;
    for _ in 0..10 {
        match worker.process_one().await.expect("run worker") {
            WorkerStepOutcome::Completed { job_type, .. }
                if job_type == "promotions.generate_coupons" =>
            {
                batch_done = true;
                break;
            }
            WorkerStepOutcome::Idle => break,
            _ => {}
        }
    }
    assert!(batch_done, "promotions.generate_coupons job must complete");

    let done_batch = get_coupon_batch(&app, dst_rule.id, batch.id)
        .await
        .expect("done batch");
    assert_eq!(done_batch.status, CouponBatchStatus::Completed);
    assert_eq!(done_batch.generated_qty, 25);

    let listed = list_rule_coupons(&app, dst_rule.id, None, Some(batch.id), 1, 50)
        .await
        .expect("list coupons");
    assert_eq!(listed.total, 25);
    assert_eq!(listed.items.len(), 25);
    for c in &listed.items {
        assert!(c.code.starts_with("VIP-"));
        let body = c.code.strip_prefix("VIP-").unwrap_or(&c.code);
        for forbidden in ['0', 'O', '1', 'I', 'L'] {
            assert!(
                !body.contains(forbidden),
                "forbidden char {forbidden} in {}",
                c.code
            );
        }
    }

    // Replay the exact same batch generation -> idempotent (still 25, 0 new rows!)
    run_coupon_batch_generation(&app, batch.id)
        .await
        .expect("replay idempotent");
    let listed_after_replay = list_rule_coupons(&app, dst_rule.id, None, Some(batch.id), 1, 50)
        .await
        .expect("list after replay");
    assert_eq!(listed_after_replay.total, 25);

    let (_filename, csv) = export_coupon_batch_csv(&app, dst_rule.id, batch.id)
        .await
        .expect("export csv");
    assert_eq!(csv.lines().count(), 26);

    let now = OffsetDateTime::now_utc();
    let dangerous_csv = format_coupon_batch_csv(&[
        ("-EVIL".to_owned(), Some(1), 0, now),
        ("=CMD()".to_owned(), Some(1), 0, now),
        ("+SUM".to_owned(), Some(1), 0, now),
        ("@AT".to_owned(), Some(1), 0, now),
    ]);
    assert!(
        dangerous_csv.contains("'-EVIL;"),
        "leading '-' must be formula-escaped"
    );
    assert!(
        dangerous_csv.contains("'=CMD();"),
        "leading '=' must be formula-escaped"
    );
    assert!(
        dangerous_csv.contains("'+SUM;"),
        "leading '+' must be formula-escaped"
    );
    assert!(
        dangerous_csv.contains("'@AT;"),
        "leading '@' must be formula-escaped"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn p3_concurrent_per_subject_caps_rename_guard_and_simulation_order_independence(
    migrator: PgPool,
) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 24).await;
    let admin_id = create_test_admin(&migrator).await;
    let (channel_id, all_groups, _guest_group_id, _general_group_id) =
        default_channel_and_groups(&app).await;
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![Arc::new(FlatTestCarrier {
        amount: dec("5.00"),
        price_tax_included: true,
    })];

    let phys_prod = create_priced_product(
        &migrator,
        channel_id,
        "P3-SUBJ-PHYS",
        "Article Physique Concurrence",
        dec("50.00"),
        true,
        "product_standard",
        dec("200"),
        None,
    )
    .await;

    // Also create a virtual product to test simulation line-order independence on non-EU export (`US`).
    let virt_prod = create_priced_product_of_type(
        &migrator,
        channel_id,
        "P3-SUBJ-VIRT",
        "Guide Numérique",
        "virtual",
        dec("24.00"),
        true,
        "product_standard",
        dec("200"),
        None,
    )
    .await;

    // 1. Real concurrent PostgreSQL `uses_per_customer = 1` race (12 connections, same customer).
    let mut cust_rule_in = base_rule_input(
        channel_id,
        all_groups.clone(),
        "Concurrent Per-Customer Cap",
        "1 par client -10 €",
        10,
        CouponMode::SingleCode,
        RuleActionType::FixedCart,
        dec("10.00"),
    );
    cust_rule_in.uses_per_customer = Some(1);
    cust_rule_in.single_coupon_code = Some("RACECUST1".to_owned());
    create_sales_rule(&app, &cust_rule_in, &carriers)
        .await
        .expect("create per-customer rule");

    let acc_keys = AccountKeys {
        tokens: AccountTokenKey::new([9; 32]),
        throttle: throttle_key(),
    };
    let svc = AccountsService::new(app.clone(), acc_keys)
        .with_clock(Clock::fixed(OffsetDateTime::now_utc()));
    let scope = resolve_store_scope(&app, None).await.expect("scope");
    svc.register(
        &scope,
        &RegistrationInput {
            email: "race.customer@example.test".to_owned(),
            password: "Kopang-Granit-2026".to_owned(),
            first_name: "Claire".to_owned(),
            last_name: "Moreau".to_owned(),
            company_name: None,
            siren: None,
            vat_number: None,
            order_id: None,
            order_token: None,
        },
    )
    .await
    .expect("register customer");
    let customer_id: Uuid =
        sqlx::query_scalar("SELECT id FROM customers WHERE email = 'race.customer@example.test'")
            .fetch_one(&migrator)
            .await
            .expect("customer_id");

    let mut cust_carts = Vec::with_capacity(12);
    for _ in 0..12 {
        let c = add_cart_item_for_customer(
            &app,
            None,
            None,
            phys_prod,
            dec("1"),
            json!({}),
            None,
            &carriers,
            &[],
        )
        .await
        .expect("add item");
        let tok = c.cart_token.expect("token");
        let _ = update_cart_destination(&app, Some(&tok), None, "FR", Some("75004"))
            .await
            .expect("dest");
        let _ = select_cart_shipping_method_with_pickup_for_customer(
            &app,
            &tok,
            "flat_test",
            "standard",
            None,
            None,
            None,
            None,
            &carriers,
            &[],
        )
        .await
        .expect("ship");
        let cart = apply_cart_coupon_with_services(
            &app,
            &throttle_key(),
            &tok,
            "RACECUST1",
            test_ip(),
            None,
            &carriers,
            &[],
        )
        .await
        .expect("apply");
        cust_carts.push((tok, cart.cart.grand_total));
    }

    let barrier = Arc::new(Barrier::new(12));
    let mut handles = Vec::with_capacity(12);
    for (tok, expected_total) in cust_carts {
        let pool_c = app.clone();
        let carriers_c = carriers.clone();
        let bar_c = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            bar_c.wait().await;
            place_order_for_storefront(
                &pool_c,
                &PlaceOrderInput {
                    cart_token: tok,
                    customer_email: "race.customer@example.test".to_owned(),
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
                    expected_grand_total: expected_total,
                },
                &BankTransferProvider::demo(),
                &carriers_c,
                None,
                &[],
                &CheckoutAccount {
                    customer_id: Some(customer_id),
                    tracking_key: None,
                    coupon_subject_key: Some(subject_key()),
                },
            )
            .await
        }));
    }
    let mut cust_ok = 0usize;
    let mut cust_exhausted = 0usize;
    for h in handles {
        match h.await.expect("join") {
            Ok(_) => cust_ok += 1,
            Err(GelyanError::Conflict { code, .. }) if code == "coupon_usage_exhausted" => {
                cust_exhausted += 1;
            }
            Err(other) => panic!("unexpected concurrent customer cap error: {other:?}"),
        }
    }
    assert_eq!(cust_ok, 1, "uses_per_customer=1 must allow exactly 1 order");
    assert_eq!(
        cust_exhausted, 11,
        "all 11 losing concurrent customer orders must get coupon_usage_exhausted"
    );

    // 2. Real concurrent PostgreSQL `uses_per_guest_email = 1` race (12 connections, mixed email casing).
    let mut guest_rule_in = base_rule_input(
        channel_id,
        all_groups.clone(),
        "Concurrent Per-Guest-Email Cap",
        "1 par email invité -10 €",
        20,
        CouponMode::SingleCode,
        RuleActionType::FixedCart,
        dec("10.00"),
    );
    guest_rule_in.uses_per_guest_email = Some(1);
    guest_rule_in.single_coupon_code = Some("RACEGUEST1".to_owned());
    let guest_rule = create_sales_rule(&app, &guest_rule_in, &carriers)
        .await
        .expect("create per-guest rule");

    let mut guest_carts = Vec::with_capacity(12);
    for _ in 0..12 {
        let c = add_cart_item_for_customer(
            &app,
            None,
            None,
            phys_prod,
            dec("1"),
            json!({}),
            None,
            &carriers,
            &[],
        )
        .await
        .expect("add item");
        let tok = c.cart_token.expect("token");
        let _ = update_cart_destination(&app, Some(&tok), None, "FR", Some("75004"))
            .await
            .expect("dest");
        let _ = select_cart_shipping_method_with_pickup_for_customer(
            &app,
            &tok,
            "flat_test",
            "standard",
            None,
            None,
            None,
            None,
            &carriers,
            &[],
        )
        .await
        .expect("ship");
        let cart = apply_cart_coupon_with_services(
            &app,
            &throttle_key(),
            &tok,
            "RACEGUEST1",
            test_ip(),
            None,
            &carriers,
            &[],
        )
        .await
        .expect("apply");
        guest_carts.push((tok, cart.cart.grand_total));
    }

    let barrier = Arc::new(Barrier::new(12));
    let mut g_handles = Vec::with_capacity(12);
    for (idx, (tok, expected_total)) in guest_carts.into_iter().enumerate() {
        let pool_c = app.clone();
        let carriers_c = carriers.clone();
        let bar_c = Arc::clone(&barrier);
        let email = if idx % 2 == 0 {
            "  Guest.Race@Example.Test ".to_owned()
        } else {
            "guest.race@example.test".to_owned()
        };
        g_handles.push(tokio::spawn(async move {
            bar_c.wait().await;
            place_order_for_storefront(
                &pool_c,
                &PlaceOrderInput {
                    cart_token: tok,
                    customer_email: email,
                    customer_first_name: "Sam".to_owned(),
                    customer_last_name: "Guest".to_owned(),
                    billing_address: fr_addr(),
                    shipping_address: Some(fr_addr()),
                    buyer_company_name: None,
                    buyer_siren: None,
                    buyer_vat_number: None,
                    payment_provider_code: "bank_transfer".to_owned(),
                    terms_accepted: true,
                    terms_version: "v1.0-fr".to_owned(),
                    expected_grand_total: expected_total,
                },
                &BankTransferProvider::demo(),
                &carriers_c,
                None,
                &[],
                &CheckoutAccount {
                    customer_id: None,
                    tracking_key: None,
                    coupon_subject_key: Some(subject_key()),
                },
            )
            .await
        }));
    }
    let mut guest_winner: Option<Uuid> = None;
    let mut guest_exhausted = 0usize;
    for h in g_handles {
        match h.await.expect("join") {
            Ok(placed) => {
                assert!(guest_winner.is_none(), "at most 1 guest order may succeed");
                guest_winner = Some(placed.order_id);
            }
            Err(GelyanError::Conflict { code, .. }) if code == "coupon_usage_exhausted" => {
                guest_exhausted += 1;
            }
            Err(other) => panic!("unexpected concurrent guest cap error: {other:?}"),
        }
    }
    let winning_guest_order = guest_winner.expect("exactly 1 guest order must succeed");
    assert_eq!(guest_exhausted, 11);

    // 3. Cancel the guest order -> `times_used` drops back to 0, yet renaming the single_code coupon
    // MUST still be rejected (`409 sales_rule_in_use`) because `sales_rule_usages` references it.
    cancel_order(
        &app,
        winning_guest_order,
        Some("Cancel before rename check"),
        Some(admin_id),
    )
    .await
    .expect("cancel winning guest order");

    let times_used_after_cancel: i32 = sqlx::query_scalar(
        "SELECT times_used FROM sales_rule_coupons WHERE code_normalized = 'RACEGUEST1'",
    )
    .fetch_one(&app)
    .await
    .expect("times_used");
    assert_eq!(times_used_after_cancel, 0);

    let mut rename_attempt = guest_rule_in.clone();
    rename_attempt.single_coupon_code = Some("RENAMED-CODE".to_owned());
    let rename_err = update_sales_rule(&app, guest_rule.id, &rename_attempt, &carriers)
        .await
        .expect_err("renaming a coupon referenced by a canceled order must fail");
    assert!(
        matches!(rename_err, GelyanError::Conflict { ref code, .. } if code == "sales_rule_in_use"),
        "expected sales_rule_in_use, got {rename_err:?}"
    );

    // 4. Simulation line-order independence: [virtual, physical] == [physical, virtual] on non-EU export (`US`).
    let sim_vp = simulate_cart_rules(
        &app,
        &SimulationInput {
            channel_id,
            customer_group_id: None,
            destination_country: Some("US".to_owned()),
            shipping_carrier_code: None,
            shipping_method_code: None,
            shipping_amount: Some(dec("12.00")),
            coupon_code: Some("RACEGUEST1".to_owned()),
            items: vec![
                SimulationLineInput {
                    product_id: virt_prod,
                    qty: dec("1"),
                },
                SimulationLineInput {
                    product_id: phys_prod,
                    qty: dec("1"),
                },
            ],
            draft_rule_id: None,
            draft_rule: None,
        },
        &carriers,
    )
    .await
    .expect("sim virtual then physical");
    let sim_pv = simulate_cart_rules(
        &app,
        &SimulationInput {
            channel_id,
            customer_group_id: None,
            destination_country: Some("US".to_owned()),
            shipping_carrier_code: None,
            shipping_method_code: None,
            shipping_amount: Some(dec("12.00")),
            coupon_code: Some("RACEGUEST1".to_owned()),
            items: vec![
                SimulationLineInput {
                    product_id: phys_prod,
                    qty: dec("1"),
                },
                SimulationLineInput {
                    product_id: virt_prod,
                    qty: dec("1"),
                },
            ],
            draft_rule_id: None,
            draft_rule: None,
        },
        &carriers,
    )
    .await
    .expect("sim physical then virtual");
    assert_eq!(sim_vp.grand_total, sim_pv.grand_total);
    assert_eq!(sim_vp.tax_amount, sim_pv.tax_amount);
    assert_eq!(sim_vp.discount_amount, sim_pv.discount_amount);

    // Negative simulated shipping_amount must fail cleanly with 422 validation_failed.
    let neg_ship_err = simulate_cart_rules(
        &app,
        &SimulationInput {
            channel_id,
            customer_group_id: None,
            destination_country: Some("FR".to_owned()),
            shipping_carrier_code: None,
            shipping_method_code: None,
            shipping_amount: Some(dec("-5.00")),
            coupon_code: None,
            items: vec![SimulationLineInput {
                product_id: phys_prod,
                qty: dec("1"),
            }],
            draft_rule_id: None,
            draft_rule: None,
        },
        &carriers,
    )
    .await
    .expect_err("negative shipping_amount must fail validation");
    assert!(
        matches!(neg_ship_err, GelyanError::Validation { ref code, .. } if code == "validation_failed"),
        "expected validation_failed, got {neg_ship_err:?}"
    );
}

// ============================================================================
// Review CR-05 / CR-06: stacked rules with different scopes on a real order
// ============================================================================

/// Two stacked rules with different scopes: each Factur-X BG-27 line allowance must carry the
/// label of the rule that discounted that line (BT-139), never the combination of all rules.
/// The sealed PDF is dumped for `scripts/check-facturx.sh` (veraPDF + XSD + Schematron).
#[sqlx::test(migrations = "./migrations")]
async fn p4_stacked_rules_emit_one_bg27_allowance_per_rule_share(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 8).await;
    let admin_id = create_test_admin(&migrator).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![Arc::new(FlatTestCarrier {
        amount: dec("6.90"),
        price_tax_included: true,
    })];
    let lamp = create_priced_product(
        &migrator,
        channel_id,
        "P4S-20",
        "Lampe Granit",
        dec("49.99"),
        true,
        "product_standard",
        dec("50"),
        None,
    )
    .await;
    let book = create_priced_product(
        &migrator,
        channel_id,
        "P4S-55",
        "Carnet Papier",
        dec("17.50"),
        true,
        "product_reduced_5_5",
        dec("50"),
        None,
    )
    .await;

    // Rule A (automatic, lamps only): -2 € per lamp.
    let mut lamps_rule = base_rule_input(
        channel_id,
        groups.clone(),
        "Lamps -2 € each",
        "Lampes -2 € l’unité",
        5,
        CouponMode::Automatic,
        RuleActionType::FixedPerItem,
        dec("2.00"),
    );
    lamps_rule.announcement = Some(Announcement::Personal);
    lamps_rule.conditions = RuleConditions {
        include_skus: vec!["P4S-20".to_owned()],
        ..RuleConditions::default()
    };
    create_sales_rule(&app, &lamps_rule, &carriers)
        .await
        .expect("create lamps rule");
    // Rule B (code, whole cart): -10 %.
    let mut cart_rule = base_rule_input(
        channel_id,
        groups,
        "Whole cart -10 %",
        "Code AUTOMNE10",
        10,
        CouponMode::SingleCode,
        RuleActionType::Percent,
        dec("10"),
    );
    cart_rule.announcement = Some(Announcement::Personal);
    cart_rule.single_coupon_code = Some("AUTOMNE10".to_owned());
    create_sales_rule(&app, &cart_rule, &carriers)
        .await
        .expect("create cart rule");

    let c = add_cart_item_for_customer(
        &app,
        None,
        None,
        lamp,
        dec("2"),
        json!({}),
        None,
        &carriers,
        &[],
    )
    .await
    .expect("add lamp");
    let tok = c.cart_token.expect("tok");
    add_cart_item_for_customer(
        &app,
        Some(&tok),
        None,
        book,
        dec("1"),
        json!({}),
        None,
        &carriers,
        &[],
    )
    .await
    .expect("add book");
    update_cart_destination(&app, Some(&tok), None, "FR", Some("75004"))
        .await
        .expect("dest");
    select_cart_shipping_method_with_pickup_for_customer(
        &app,
        &tok,
        "flat_test",
        "standard",
        None,
        None,
        None,
        None,
        &carriers,
        &[],
    )
    .await
    .expect("ship");
    let cart = apply_cart_coupon_with_services(
        &app,
        &throttle_key(),
        &tok,
        "AUTOMNE10",
        test_ip(),
        None,
        &carriers,
        &[],
    )
    .await
    .expect("apply");
    assert_eq!(cart.cart.applied_rules.len(), 2);

    let placed = place_order_for_storefront(
        &app,
        &PlaceOrderInput {
            cart_token: tok,
            customer_email: "p4-stacked@example.test".to_owned(),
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
            expected_grand_total: cart.cart.grand_total,
        },
        &BankTransferProvider::demo(),
        &carriers,
        None,
        &[],
        &CheckoutAccount {
            customer_id: None,
            tracking_key: None,
            coupon_subject_key: Some(subject_key()),
        },
    )
    .await
    .expect("place");

    // The frozen snapshot keys every rule share by order item, and the shares add up per line.
    let snapshot: Value =
        sqlx::query_scalar("SELECT applied_rules_snapshot FROM orders WHERE id = $1")
            .bind(placed.order_id)
            .fetch_one(&migrator)
            .await
            .expect("snapshot");
    // The VAT basis of the discounts is frozen with the order (review P14E-036).
    for rule in snapshot.as_array().expect("array") {
        assert_eq!(rule["amounts_tax_included"], json!(true));
    }
    let items: Vec<(Uuid, String, Decimal)> =
        sqlx::query_as("SELECT id, sku, row_discount_amount FROM order_items WHERE order_id = $1")
            .bind(placed.order_id)
            .fetch_all(&migrator)
            .await
            .expect("items");
    for (item_id, sku, row_discount) in &items {
        let shares: Decimal = snapshot
            .as_array()
            .expect("array")
            .iter()
            .flat_map(|rule| rule["line_shares"].as_array().cloned().unwrap_or_default())
            .filter(|share| share["item_id"] == json!(item_id))
            .map(|share| dec(share["amount"]["amount"].as_str().expect("amount")))
            .sum();
        assert_eq!(&shares, row_discount, "rule shares must add up on {sku}");
    }

    confirm_bank_transfer(
        &app,
        placed.order_id,
        &ConfirmBankTransferInput {
            received_amount: placed.grand_total,
            bank_reference: Some("VIR-P4S".to_owned()),
            received_at: None,
            comment: None,
            admin_id: Some(admin_id),
        },
    )
    .await
    .expect("confirm");
    let invoices = list_order_invoices(&app, placed.order_id)
        .await
        .expect("invoices");
    assert_eq!(invoices.len(), 1);

    let tmp_media_dir = std::env::temp_dir().join(format!("gelyan-p4s-facturx-{}", Uuid::now_v7()));
    let storage: Arc<dyn MediaStorage> = Arc::new(LocalMediaStorage::new(&tmp_media_dir));
    let reg = GelyanBuilder::new()
        .with_media_storage(Arc::clone(&storage))
        .build()
        .expect("reg");
    let worker = AsyncWorker::new(app.clone(), WorkerConfig::default(), &reg);
    let mut rendered = false;
    for _ in 0..8 {
        match worker.process_one().await.expect("worker step") {
            WorkerStepOutcome::Completed { job_type, .. }
                if job_type == "accounting.render_facturx_pdf" =>
            {
                rendered = true;
                break;
            }
            WorkerStepOutcome::Idle => break,
            _ => {}
        }
    }
    assert!(rendered, "Factur-X render job must complete");
    let pdf = download_pdf(
        &app,
        storage.as_ref(),
        AccountingDocumentKind::Invoice,
        invoices[0].id,
    )
    .await
    .expect("download");
    if let Ok(dump_dir) = std::env::var("GELYAN_P4_FACTURX_DUMP_DIR") {
        let dir = std::path::Path::new(&dump_dir).join("stacked-rules-invoice");
        std::fs::create_dir_all(&dir).expect("create dump dir");
        std::fs::write(dir.join("document.pdf"), &pdf.bytes).expect("write pdf");
    }
    let xml = lopdf::Document::load_mem(&pdf.bytes)
        .expect("parse pdf")
        .objects
        .values()
        .filter_map(|obj| obj.as_stream().ok())
        .filter_map(|stream| stream.decompressed_content().ok())
        .filter_map(|bytes| String::from_utf8(bytes).ok())
        .find(|text| text.contains("CrossIndustryInvoice"))
        .expect("embedded CII XML");
    let _ = std::fs::remove_dir_all(&tmp_media_dir);

    // Lamp line: one allowance per rule; book line: only the whole-cart rule.
    assert_eq!(
        xml.matches("<ram:ReasonCode>95</ram:ReasonCode>").count(),
        3,
        "{xml}"
    );
    assert_eq!(
        xml.matches("<ram:Reason>Lampes -2 € l’unité</ram:Reason>")
            .count(),
        1
    );
    assert_eq!(
        xml.matches("<ram:Reason>Code AUTOMNE10</ram:Reason>")
            .count(),
        2
    );
    assert!(!xml.contains(" + "), "no combined label may remain: {xml}");
    let book_line = xml
        .split("<ram:IncludedSupplyChainTradeLineItem>")
        .find(|line| line.contains("Carnet Papier"))
        .expect("book line");
    assert!(
        !book_line.contains("Lampes"),
        "book line must not carry the lamps rule"
    );
}

// ============================================================================
// Review fixes: CR-02, CR-03, CR-07, CR-09, CR-13
// ============================================================================

async fn shipped_cart(
    app: &PgPool,
    product: Uuid,
    carriers: &[Arc<dyn ShippingCarrier>],
) -> String {
    let c = add_cart_item_for_customer(
        app,
        None,
        None,
        product,
        dec("1"),
        json!({}),
        None,
        carriers,
        &[],
    )
    .await
    .expect("add item");
    let tok = c.cart_token.expect("token");
    update_cart_destination(app, Some(&tok), None, "FR", Some("75004"))
        .await
        .expect("dest");
    select_cart_shipping_method_with_pickup_for_customer(
        app,
        &tok,
        "flat_test",
        "standard",
        None,
        None,
        None,
        None,
        carriers,
        &[],
    )
    .await
    .expect("ship");
    tok
}

fn guest_order_input(cart_token: String, expected: Money) -> PlaceOrderInput {
    PlaceOrderInput {
        cart_token,
        customer_email: "review@example.test".to_owned(),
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
        expected_grand_total: expected,
    }
}

fn guest_account() -> CheckoutAccount {
    CheckoutAccount {
        customer_id: None,
        tracking_key: None,
        coupon_subject_key: Some(subject_key()),
    }
}

/// CR-03: an Admin rule edit or deletion never deadlocks with a checkout that holds the coupon row
/// and then needs `FOR KEY SHARE` on the rule (usage foreign keys).
#[sqlx::test(migrations = "./migrations")]
async fn cr03_admin_rule_edit_and_delete_never_deadlock_with_checkout(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 6).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![];
    for (attempt, delete) in [(1, false), (2, true)] {
        let mut input = base_rule_input(
            channel_id,
            groups.clone(),
            &format!("Lock order {attempt}"),
            "Verrou -10 %",
            900 + attempt,
            CouponMode::SingleCode,
            RuleActionType::Percent,
            dec("10"),
        );
        input.single_coupon_code = Some(format!("VERROU{attempt}"));
        let rule = create_sales_rule(&app, &input, &carriers)
            .await
            .expect("rule");

        // "Checkout" connection: holds the coupon row, as PlaceOrder phase 1 does.
        let mut checkout = app.begin().await.expect("begin");
        sqlx::query("SELECT id FROM sales_rule_coupons WHERE rule_id = $1 FOR UPDATE")
            .bind(rule.id)
            .execute(&mut *checkout)
            .await
            .expect("lock coupon");

        let admin_pool = app.clone();
        let carriers_c = carriers.clone();
        let mut edited = input.clone();
        edited.name = format!("Lock order {attempt} (edited)");
        let admin = tokio::spawn(async move {
            if delete {
                delete_sales_rule(&admin_pool, rule.id).await
            } else {
                update_sales_rule(&admin_pool, rule.id, &edited, &carriers_c)
                    .await
                    .map(|_| ())
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;

        // The checkout now needs the rule row in KEY SHARE mode (usage insert): it must not wait
        // for the Admin transaction, which is itself waiting for the coupon row.
        sqlx::query("SET LOCAL lock_timeout = '3s'")
            .execute(&mut *checkout)
            .await
            .expect("lock timeout");
        sqlx::query("SELECT 1 FROM sales_rules WHERE id = $1 FOR KEY SHARE")
            .bind(rule.id)
            .execute(&mut *checkout)
            .await
            .expect("checkout must get KEY SHARE on the rule without waiting for the Admin");
        checkout.commit().await.expect("commit checkout");
        admin
            .await
            .expect("join")
            .expect("the Admin edit/delete completes once the checkout commits");
    }
}

/// CR-02: a guest-email limit needs a code, so an automatic rule can never be shown in the cart
/// and then refused at PlaceOrder.
#[sqlx::test(migrations = "./migrations")]
async fn cr02_guest_email_limit_requires_a_code(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 4).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let mut input = base_rule_input(
        channel_id,
        groups,
        "Automatic guest cap",
        "Offre invité",
        950,
        CouponMode::Automatic,
        RuleActionType::Percent,
        dec("10"),
    );
    input.uses_per_guest_email = Some(1);
    match create_sales_rule(&app, &input, &[]).await {
        Err(GelyanError::Validation { fields, .. }) => {
            assert!(fields.contains_key("uses_per_guest_email"), "{fields:?}");
        }
        other => panic!("expected a validation error, got {other:?}"),
    }
    // The database refuses it too, whatever the writer.
    let err = sqlx::query(
        r#"
        INSERT INTO sales_rules (channel_id, name, label_i18n, is_active, valid_period, coupon_mode,
                                 announcement, priority, action_type, action_value, uses_per_guest_email)
        VALUES ($1, 'x', '{}'::jsonb, FALSE, tstzrange(now(), NULL, '[)'), 'automatic',
                'personal', 951, 'percent', 10, 1)
        "#,
    )
    .bind(channel_id)
    .execute(&app)
    .await
    .expect_err("CHECK must refuse an automatic rule with a guest-email limit");
    assert!(
        err.to_string()
            .contains("chk_sales_rules_guest_limit_needs_code"),
        "{err}"
    );
}

/// CR-07 and CR-09: a zero-total order is refused before any lock, and a valid code that did not
/// apply is not frozen on the order.
#[sqlx::test(migrations = "./migrations")]
async fn cr07_zero_total_refused_and_cr09_unapplied_code_not_frozen(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 4).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![Arc::new(FlatTestCarrier {
        amount: dec("5.00"),
        price_tax_included: true,
    })];
    let product = create_priced_product(
        &migrator,
        channel_id,
        "CR07-PROD",
        "Article Revue",
        dec("20.00"),
        true,
        "product_standard",
        dec("10"),
        None,
    )
    .await;

    // CR-07: -100 % including shipping.
    let mut full = base_rule_input(
        channel_id,
        groups.clone(),
        "Everything free",
        "Tout offert",
        960,
        CouponMode::SingleCode,
        RuleActionType::Percent,
        dec("100"),
    );
    full.applies_to_shipping = true;
    full.single_coupon_code = Some("TOUTOFFERT".to_owned());
    create_sales_rule(&app, &full, &carriers)
        .await
        .expect("rule");
    let tok = shipped_cart(&app, product, &carriers).await;
    let cart = apply_cart_coupon_with_services(
        &app,
        &throttle_key(),
        &tok,
        "TOUTOFFERT",
        test_ip(),
        None,
        &carriers,
        &[],
    )
    .await
    .expect("apply");
    assert!(cart.cart.grand_total.amount.is_zero());
    let err = place_order_for_storefront(
        &app,
        &guest_order_input(tok.clone(), cart.cart.grand_total),
        &BankTransferProvider::demo(),
        &carriers,
        None,
        &[],
        &guest_account(),
    )
    .await
    .expect_err("zero total must be refused");
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "order_total_zero"),
        "{err:?}"
    );
    let (orders, reserved, times_used): (i64, Decimal, i32) = sqlx::query_as(
        r#"
        SELECT (SELECT COUNT(*) FROM orders),
               (SELECT reserved_qty FROM inventory_items WHERE product_id = $1),
               (SELECT times_used FROM sales_rule_coupons WHERE code_normalized = 'TOUTOFFERT')
        "#,
    )
    .bind(product)
    .fetch_one(&migrator)
    .await
    .expect("state");
    assert_eq!((orders, reserved, times_used), (0, Decimal::ZERO, 0));

    // CR-09: a code whose minimum subtotal is not met stays on the cart but not on the order.
    let mut threshold = base_rule_input(
        channel_id,
        groups,
        "Big basket",
        "Gros panier -10 %",
        961,
        CouponMode::SingleCode,
        RuleActionType::Percent,
        dec("10"),
    );
    threshold.conditions = RuleConditions {
        min_subtotal: Some(dec("500")),
        ..RuleConditions::default()
    };
    threshold.single_coupon_code = Some("GROSPANIER".to_owned());
    create_sales_rule(&app, &threshold, &carriers)
        .await
        .expect("rule");
    let tok = shipped_cart(&app, product, &carriers).await;
    let cart = apply_cart_coupon_with_services(
        &app,
        &throttle_key(),
        &tok,
        "GROSPANIER",
        test_ip(),
        None,
        &carriers,
        &[],
    )
    .await
    .expect("apply");
    assert_eq!(
        cart.cart.coupon_status.as_ref().map(|s| s.status.as_str()),
        Some("not_applicable")
    );
    let placed = place_order_for_storefront(
        &app,
        &guest_order_input(tok, cart.cart.grand_total),
        &BankTransferProvider::demo(),
        &carriers,
        None,
        &[],
        &guest_account(),
    )
    .await
    .expect("place");
    let frozen: Option<String> = sqlx::query_scalar("SELECT coupon_code FROM orders WHERE id = $1")
        .bind(placed.order_id)
        .fetch_one(&migrator)
        .await
        .expect("coupon_code");
    assert_eq!(
        frozen, None,
        "an unapplied code must not be frozen on the order"
    );
}

/// CR-13: two workers running the same batch at once never generate more than requested.
#[sqlx::test(migrations = "./migrations")]
async fn cr13_overlapping_batch_runs_never_overshoot(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 6).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let rule = create_sales_rule(
        &app,
        &base_rule_input(
            channel_id,
            groups,
            "Batch overlap",
            "Lot -5 €",
            970,
            CouponMode::Generated,
            RuleActionType::FixedCart,
            dec("5.00"),
        ),
        &[],
    )
    .await
    .expect("rule");
    let batch = enqueue_coupon_batch(
        &app,
        rule.id,
        &GenerateCouponsInput {
            quantity: 2_500,
            code_length: Some(12),
            format: CouponFormat::Alphanumeric,
            prefix: None,
            suffix: None,
            dash_every: None,
            usage_limit: Some(1),
        },
    )
    .await
    .expect("enqueue");
    let (a, b) = tokio::join!(
        run_coupon_batch_generation(&app, batch.id),
        run_coupon_batch_generation(&app, batch.id)
    );
    a.expect("first run");
    b.expect("second run");
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sales_rule_coupons WHERE batch_id = $1")
            .bind(batch.id)
            .fetch_one(&migrator)
            .await
            .expect("count");
    assert_eq!(count, 2_500);
    let view = get_coupon_batch(&app, rule.id, batch.id)
        .await
        .expect("batch");
    assert_eq!(view.status, CouponBatchStatus::Completed);
}

// ============================================================================
// Counter-review fixes: CC-03, CC-04, CC-06
// ============================================================================

/// CC-06: an Admin edit and an Admin delete of the same rule take its coupons before the rule, so
/// they serialise instead of deadlocking.
#[sqlx::test(migrations = "./migrations")]
async fn cc06_admin_edit_and_delete_of_one_rule_never_deadlock(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 8).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![];
    for attempt in 0..8 {
        let mut input = base_rule_input(
            channel_id,
            groups.clone(),
            &format!("Edit vs delete {attempt}"),
            "Course -5 %",
            1000 + attempt,
            CouponMode::SingleCode,
            RuleActionType::Percent,
            dec("5"),
        );
        input.single_coupon_code = Some(format!("COURSE{attempt}"));
        let rule = create_sales_rule(&app, &input, &carriers)
            .await
            .expect("rule");
        let mut edited = input.clone();
        edited.name = format!("Edit vs delete {attempt} (edited)");
        let (edit, delete) = tokio::join!(
            update_sales_rule(&app, rule.id, &edited, &carriers),
            delete_sales_rule(&app, rule.id)
        );
        delete.expect("the delete always completes");
        match edit {
            Ok(_) | Err(GelyanError::NotFound { .. }) => {}
            Err(other) => panic!("edit must succeed or find the rule gone, got {other:?}"),
        }
    }
}

/// CC-03: switching `coupon_mode` waits for a checkout still holding the rule through a usage
/// foreign key, so the "already used" guard sees that order; a plain edit does not wait.
#[sqlx::test(migrations = "./migrations")]
async fn cc03_mode_switch_waits_for_in_flight_checkouts(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 6).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![];
    let input = base_rule_input(
        channel_id,
        groups,
        "Automatic in flight",
        "Offre -5 %",
        1100,
        CouponMode::Automatic,
        RuleActionType::Percent,
        dec("5"),
    );
    let rule = create_sales_rule(&app, &input, &carriers)
        .await
        .expect("rule");

    let mut checkout = app.begin().await.expect("begin");
    sqlx::query("SELECT 1 FROM sales_rules WHERE id = $1 FOR KEY SHARE")
        .bind(rule.id)
        .execute(&mut *checkout)
        .await
        .expect("key share");

    // A plain edit goes through while the checkout is in flight.
    let mut renamed = input.clone();
    renamed.name = "Automatic in flight (renamed)".to_owned();
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        update_sales_rule(&app, rule.id, &renamed, &carriers),
    )
    .await
    .expect("a plain edit must not wait for checkouts")
    .expect("edit");

    // A mode switch waits until the checkout ends.
    let mut switched = renamed.clone();
    switched.coupon_mode = CouponMode::SingleCode;
    switched.single_coupon_code = Some("ENVOL5".to_owned());
    let admin_pool = app.clone();
    let carriers_c = carriers.clone();
    let switch = tokio::spawn(async move {
        update_sales_rule(&admin_pool, rule.id, &switched, &carriers_c).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert!(
        !switch.is_finished(),
        "the mode switch must wait for the in-flight checkout"
    );
    checkout.commit().await.expect("commit");
    switch
        .await
        .expect("join")
        .expect("switch completes after the checkout");
}

/// CC-04: only the code's own rule reports `coupon_usage_exhausted`; an automatic rule at its
/// per-customer limit reports `promotion_usage_exhausted`, so the storefront keeps the code.
#[sqlx::test(migrations = "./migrations")]
async fn cc04_automatic_rule_exhaustion_has_its_own_code(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 4).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let customer = Uuid::now_v7();
    for (mode, expected) in [
        (CouponMode::Automatic, "promotion_usage_exhausted"),
        (CouponMode::SingleCode, "coupon_usage_exhausted"),
    ] {
        let mut input = base_rule_input(
            channel_id,
            groups.clone(),
            &format!("Once per customer {expected}"),
            "Une fois -5 %",
            if mode == CouponMode::Automatic {
                1200
            } else {
                1201
            },
            mode,
            RuleActionType::Percent,
            dec("5"),
        );
        input.uses_per_customer = Some(1);
        if mode == CouponMode::SingleCode {
            input.single_coupon_code = Some("UNEFOIS5".to_owned());
        }
        let rule = create_sales_rule(&app, &input, &[]).await.expect("rule");
        let coupon_id: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM sales_rule_coupons WHERE rule_id = $1")
                .bind(rule.id)
                .fetch_optional(&app)
                .await
                .expect("coupon");
        sqlx::query(
            "INSERT INTO sales_rule_usage_counters (rule_id, subject_key, uses, updated_at) VALUES ($1, $2, 1, now())",
        )
        .bind(rule.id)
        .bind(customer_subject_key(customer).as_slice())
        .execute(&app)
        .await
        .expect("counter at its limit");

        let mut tx = app.begin().await.expect("begin");
        let targets = [AppliedRuleUsageTarget {
            rule_id: rule.id,
            coupon_id,
            coupon_code: input.single_coupon_code.clone(),
            rule_updated_at: rule.updated_at,
            uses_per_customer: Some(1),
            uses_per_guest_email: None,
        }];
        let err = lock_and_increment_usage_counters_tx(
            &mut tx,
            &targets,
            Some(customer),
            "",
            None,
            OffsetDateTime::now_utc(),
        )
        .await
        .expect_err("limit reached");
        assert!(
            matches!(err, GelyanError::Conflict { ref code, .. } if code == expected),
            "{err:?}"
        );
    }
}

/// P14E-001: deleting a generated rule while a generation chunk holds its batch waits for that
/// chunk instead of deadlocking with it (batches, then coupons, then the rule).
#[sqlx::test(migrations = "./migrations")]
async fn p14e001_delete_waits_for_a_generation_chunk(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 6).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let input = base_rule_input(
        channel_id,
        groups,
        "Generated vs delete",
        "Lot -5 %",
        1300,
        CouponMode::Generated,
        RuleActionType::Percent,
        dec("5"),
    );
    let rule = create_sales_rule(&app, &input, &[]).await.expect("rule");
    let batch = enqueue_coupon_batch(
        &app,
        rule.id,
        &GenerateCouponsInput {
            quantity: 10,
            code_length: Some(12),
            format: CouponFormat::Alphanumeric,
            prefix: None,
            suffix: None,
            dash_every: None,
            usage_limit: Some(1),
        },
    )
    .await
    .expect("batch");

    // The worker's chunk transaction: batch row first, as `run_coupon_batch_generation` does.
    let mut chunk = app.begin().await.expect("begin");
    sqlx::query("SELECT id FROM sales_rule_coupon_batches WHERE id = $1 FOR UPDATE")
        .bind(batch.id)
        .execute(&mut *chunk)
        .await
        .expect("batch lock");

    let delete_pool = app.clone();
    let delete = tokio::spawn(async move { delete_sales_rule(&delete_pool, rule.id).await });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    // The chunk inserts a code (`FOR KEY SHARE` on the rule) and commits.
    sqlx::query(
        "INSERT INTO sales_rule_coupons (rule_id, channel_id, code, code_normalized, usage_limit, batch_id) VALUES ($1, $2, 'LOTCOURSE01', 'LOTCOURSE01', 1, $3)",
    )
    .bind(rule.id)
    .bind(channel_id)
    .bind(batch.id)
    .execute(&mut *chunk)
    .await
    .expect("the chunk never deadlocks with the delete");
    chunk.commit().await.expect("chunk commit");

    tokio::time::timeout(std::time::Duration::from_secs(10), delete)
        .await
        .expect("delete finishes")
        .expect("join")
        .expect("the delete completes after the chunk");
    let left: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sales_rule_coupons WHERE rule_id = $1")
            .bind(rule.id)
            .fetch_one(&app)
            .await
            .expect("count");
    assert_eq!(left, 0, "no orphan code survives the delete");
}

/// P14E-009: a code renamed after the cart was priced keeps its row id; PlaceOrder refuses with
/// `cart_changed` instead of debiting the new code, and accepts once the cart is priced again.
#[sqlx::test(migrations = "./migrations")]
async fn p14e009_renamed_code_is_never_debited_for_the_old_one(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 4).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let mut input = base_rule_input(
        channel_id,
        groups,
        "Renamed code",
        "Ancien -5 %",
        1310,
        CouponMode::SingleCode,
        RuleActionType::Percent,
        dec("5"),
    );
    input.single_coupon_code = Some("ANCIEN5".to_owned());
    input.single_coupon_usage_limit = Some(3);
    let rule = create_sales_rule(&app, &input, &[]).await.expect("rule");
    let coupon_id: Uuid =
        sqlx::query_scalar("SELECT id FROM sales_rule_coupons WHERE rule_id = $1")
            .bind(rule.id)
            .fetch_one(&app)
            .await
            .expect("coupon");
    let priced = AppliedRuleUsageTarget {
        rule_id: rule.id,
        coupon_id: Some(coupon_id),
        coupon_code: Some("ANCIEN5".to_owned()),
        rule_updated_at: rule.updated_at,
        uses_per_customer: None,
        uses_per_guest_email: None,
    };

    let mut renamed = input.clone();
    renamed.single_coupon_code = Some("NOUVEAU5".to_owned());
    renamed.expected_updated_at = Some(rule.updated_at);
    let after = update_sales_rule(&app, rule.id, &renamed, &[])
        .await
        .expect("rename");

    let mut tx = app.begin().await.expect("begin");
    let err = lock_and_increment_usage_counters_tx(
        &mut tx,
        std::slice::from_ref(&priced),
        None,
        "",
        None,
        OffsetDateTime::now_utc(),
    )
    .await
    .expect_err("stale pricing is refused");
    assert!(
        matches!(err, GelyanError::Conflict { ref code, .. } if code == "cart_changed"),
        "{err:?}"
    );
    tx.rollback().await.expect("rollback");

    let repriced = AppliedRuleUsageTarget {
        coupon_code: Some("NOUVEAU5".to_owned()),
        rule_updated_at: after.updated_at,
        ..priced
    };
    let mut tx = app.begin().await.expect("begin");
    lock_and_increment_usage_counters_tx(
        &mut tx,
        &[repriced],
        None,
        "",
        None,
        OffsetDateTime::now_utc(),
    )
    .await
    .expect("a cart priced with the new code goes through");
    tx.commit().await.expect("commit");
    let used: i32 = sqlx::query_scalar("SELECT times_used FROM sales_rule_coupons WHERE id = $1")
        .bind(coupon_id)
        .fetch_one(&app)
        .await
        .expect("times_used");
    assert_eq!(used, 1, "only the repriced attempt counts");
}

/// P14E-002: a customer label or rule name with a control character is refused before it can be
/// frozen on an order (it would become an unrenderable Factur-X BT-139 reason).
#[sqlx::test(migrations = "./migrations")]
async fn p14e002_control_characters_are_refused_in_labels(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 2).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let input = base_rule_input(
        channel_id,
        groups,
        "Label check",
        "Offre\u{B}spéciale",
        1320,
        CouponMode::Automatic,
        RuleActionType::Percent,
        dec("5"),
    );
    let err = create_sales_rule(&app, &input, &[])
        .await
        .expect_err("label refused");
    assert!(
        matches!(&err, GelyanError::Validation { fields, .. } if fields.contains_key("label_i18n")),
        "{err:?}"
    );
    let mut named = input.clone();
    named.label_i18n = BTreeMap::from([("fr-FR".to_owned(), "Soldes <été> & co".to_owned())]);
    named.name = "Nom\twith tab".to_owned();
    let err = create_sales_rule(&app, &named, &[])
        .await
        .expect_err("name refused");
    assert!(
        matches!(&err, GelyanError::Validation { fields, .. } if fields.contains_key("name")),
        "{err:?}"
    );
    named.name = "Label check".to_owned();
    create_sales_rule(&app, &named, &[])
        .await
        .expect("accents, angle brackets and ampersands are fine");
}

async fn insert_history_point(
    migrator: &PgPool,
    product_id: Uuid,
    channel_id: Uuid,
    price: Decimal,
    at: OffsetDateTime,
) {
    sqlx::query(
        "INSERT INTO price_history (product_id, channel_id, currency_code, tax_included, effective_price, recorded_at) VALUES ($1, $2, 'EUR', TRUE, $3, $4)",
    )
    .bind(product_id)
    .bind(channel_id)
    .bind(price)
    .bind(at)
    .execute(migrator)
    .await
    .expect("history point");
}

async fn simulate_one(app: &PgPool, channel_id: Uuid, product_id: Uuid, code: &str) -> Decimal {
    let sim = simulate_cart_rules(
        app,
        &SimulationInput {
            channel_id,
            customer_group_id: None,
            destination_country: Some("FR".to_owned()),
            shipping_carrier_code: None,
            shipping_method_code: None,
            shipping_amount: None,
            coupon_code: Some(code.to_owned()),
            items: vec![SimulationLineInput {
                product_id,
                qty: dec("1"),
            }],
            draft_rule_id: None,
            draft_rule: None,
        },
        &[],
    )
    .await
    .expect("simulation");
    sim.lines[0].row_total_incl_tax.amount
}

/// P14E-004/005/006/032: the 30-day reference of an announced reduction is taken before the
/// campaign started, includes earlier public campaigns, ignores group prices the cart never sells
/// at, and a minimum quantity of one does not make the offer conditional.
#[sqlx::test(migrations = "./migrations")]
async fn p14e005_reference_is_anchored_and_includes_public_campaigns(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 4).await;
    let (channel_id, groups, guest_id, _) = default_channel_and_groups(&app).await;
    let now = OffsetDateTime::now_utc();

    // P14E-005: 80 € 36 days ago, 100 € since 35 days ago; the campaign started 8 days ago.
    let anchored = create_priced_product(
        &migrator,
        channel_id,
        "P14E-ANCHOR",
        "Veste ancrée",
        dec("100.00"),
        true,
        "product_standard",
        dec("10"),
        None,
    )
    .await;
    insert_history_point(
        &migrator,
        anchored,
        channel_id,
        dec("80.00"),
        now - Duration::days(36),
    )
    .await;
    insert_history_point(
        &migrator,
        anchored,
        channel_id,
        dec("100.00"),
        now - Duration::days(35),
    )
    .await;
    let mut launch = base_rule_input(
        channel_id,
        groups.clone(),
        "Anchored -20",
        "Soldes -20 %",
        1400,
        CouponMode::SingleCode,
        RuleActionType::Percent,
        dec("20"),
    );
    launch.announcement = Some(Announcement::Public);
    launch.single_coupon_code = Some("ANCRE20".to_owned());
    launch.conditions = RuleConditions {
        include_skus: vec!["P14E-ANCHOR".to_owned()],
        ..RuleConditions::default()
    };
    let rule = create_sales_rule(&app, &launch, &[]).await.expect("rule");
    assert_eq!(
        simulate_one(&app, channel_id, anchored, "ANCRE20").await,
        dec("80.00"),
        "a campaign that starts now only sees 100 € in its window"
    );
    sqlx::query(
        r#"
        INSERT INTO sales_rule_revisions (rule_id, channel_id, recorded_at, is_active, valid_period,
            announcement, action_type, action_value, conditions, customer_group_ids)
        SELECT rule_id, channel_id, $2, is_active, valid_period, announcement, action_type,
               action_value, conditions, customer_group_ids
        FROM sales_rule_revisions WHERE rule_id = $1
        "#,
    )
    .bind(rule.id)
    .bind(now - Duration::days(8))
    .execute(&migrator)
    .await
    .expect("backdated launch");
    assert_eq!(
        simulate_one(&app, channel_id, anchored, "ANCRE20").await,
        dec("64.00"),
        "launched 8 days ago, the 80 € price of day -36 is still in its window"
    );

    // P14E-006: a public -20 % campaign (since deleted) ran from day -20 to day -13.
    let campaigned = create_priced_product(
        &migrator,
        channel_id,
        "P14E-PAST",
        "Pull campagne",
        dec("100.00"),
        true,
        "product_standard",
        dec("10"),
        None,
    )
    .await;
    insert_history_point(
        &migrator,
        campaigned,
        channel_id,
        dec("100.00"),
        now - Duration::days(40),
    )
    .await;
    // What the cart engine journaled while that campaign ran: 80 € for every group.
    journal_rows(
        &migrator,
        channel_id,
        campaigned,
        &groups,
        &[
            (now - Duration::days(20), Some("80.00")),
            (now - Duration::days(13), None),
        ],
    )
    .await;
    let mut second = base_rule_input(
        channel_id,
        groups.clone(),
        "Second campaign",
        "Promo -10 %",
        1401,
        CouponMode::SingleCode,
        RuleActionType::Percent,
        dec("10"),
    );
    second.announcement = Some(Announcement::Public);
    second.single_coupon_code = Some("ENCORE10".to_owned());
    second.conditions = RuleConditions {
        include_skus: vec!["P14E-PAST".to_owned()],
        ..RuleConditions::default()
    };
    create_sales_rule(&app, &second, &[])
        .await
        .expect("second rule");
    assert_eq!(
        simulate_one(&app, channel_id, campaigned, "ENCORE10").await,
        dec("72.00"),
        "-10 % applies to the 80 € everyone could pay during the first campaign"
    );

    // P14E-032: a guest group price the cart never sells at stays out of the reference, and
    // P14E-004: a minimum quantity of one keeps the offer announced.
    let grouped = create_priced_product(
        &migrator,
        channel_id,
        "P14E-GROUP",
        "Bonnet groupe",
        dec("100.00"),
        true,
        "product_standard",
        dec("10"),
        Some(dec("80.00")),
    )
    .await;
    sqlx::query(
        "INSERT INTO product_prices (product_id, channel_id, currency_code, price, tax_included, customer_group_id) VALUES ($1, $2, 'EUR', 40, TRUE, $3)",
    )
    .bind(grouped)
    .bind(channel_id)
    .bind(guest_id)
    .execute(&migrator)
    .await
    .expect("group price");
    let mut group_rule = base_rule_input(
        channel_id,
        groups,
        "Group check",
        "Bonnets -20 %",
        1402,
        CouponMode::SingleCode,
        RuleActionType::Percent,
        dec("20"),
    );
    group_rule.announcement = Some(Announcement::Public);
    group_rule.single_coupon_code = Some("BONNET20".to_owned());
    group_rule.conditions = RuleConditions {
        include_skus: vec!["P14E-GROUP".to_owned()],
        min_qty: Some(1),
        ..RuleConditions::default()
    };
    let created = create_sales_rule(&app, &group_rule, &[])
        .await
        .expect("group rule");
    assert!(
        created.announced_qualification.is_announced,
        "min_qty = 1 restricts nothing"
    );
    assert_eq!(
        simulate_one(&app, channel_id, grouped, "BONNET20").await,
        dec("64.00"),
        "the 40 € guest price never offered by the cart is not a reference"
    );
}

/// P14E-030/031: when only this cart could cross the EUR 10,000 Art. 59c threshold, the decision is
/// taken on its net after discounts, in the cart and in the simulator alike.
#[sqlx::test(migrations = "./migrations")]
async fn p14e030_oss_threshold_is_decided_after_discounts(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 4).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    sqlx::query(
        r#"
        INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id, country_code,
            region_code, postcode_pattern, rate, name, priority, valid_period)
        SELECT ptc.id, ctc.id, 'BE', '', '', 21, 'BE TVA 21% (test)', 0,
               tstzrange('2020-01-01T00:00:00Z'::timestamptz, NULL, '[)')
        FROM tax_classes ptc, tax_classes ctc
        WHERE ptc.class_type = 'product' AND ctc.code = 'customer_retail'
        "#,
    )
    .execute(&migrator)
    .await
    .expect("BE rule");
    let product = create_priced_product(
        &migrator,
        channel_id,
        "P14E-OSS",
        "Parka export",
        dec("89.90"),
        true,
        "product_standard",
        dec("500"),
        None,
    )
    .await;
    let mut lot = base_rule_input(
        channel_id,
        groups,
        "Lot -20",
        "Lot -20 %",
        1500,
        CouponMode::SingleCode,
        RuleActionType::Percent,
        dec("20"),
    );
    lot.announcement = Some(Announcement::Personal);
    lot.single_coupon_code = Some("LOT20".to_owned());
    create_sales_rule(&app, &lot, &[]).await.expect("rule");

    let cart_tax = |code: Option<&'static str>| {
        let app = app.clone();
        async move {
            let c = add_cart_item_for_customer(
                &app,
                None,
                None,
                product,
                dec("150"),
                json!({}),
                None,
                &[],
                &[],
            )
            .await
            .expect("add");
            let tok = c.cart_token.expect("tok");
            let cart = update_cart_destination(&app, Some(&tok), None, "BE", Some("1000"))
                .await
                .expect("dest");
            match code {
                Some(code) => {
                    apply_cart_coupon_with_services(
                        &app,
                        &throttle_key(),
                        &tok,
                        code,
                        test_ip(),
                        None,
                        &[],
                        &[],
                    )
                    .await
                    .expect("apply")
                    .cart
                    .tax_amount
                    .amount
                }
                None => cart.cart.tax_amount.amount,
            }
        }
    };
    let simulated_tax = |code: Option<&str>| {
        let app = app.clone();
        let code = code.map(str::to_owned);
        async move {
            simulate_cart_rules(
                &app,
                &SimulationInput {
                    channel_id,
                    customer_group_id: None,
                    destination_country: Some("BE".to_owned()),
                    shipping_carrier_code: None,
                    shipping_method_code: None,
                    shipping_amount: None,
                    coupon_code: code,
                    items: vec![SimulationLineInput {
                        product_id: product,
                        qty: dec("150"),
                    }],
                    draft_rule_id: None,
                    draft_rule: None,
                },
                &[],
            )
            .await
            .expect("simulation")
            .tax_amount
            .amount
        }
    };

    // 13 485 € TTC, 11 237,50 € HT at origin: this cart alone crosses, Belgian VAT.
    assert_eq!(cart_tax(None).await, dec("2340.37"));
    assert_eq!(simulated_tax(None).await, dec("2340.37"));
    // After -20 %: 10 788 € TTC, 8 990 € HT at origin: under the threshold, French VAT.
    assert_eq!(cart_tax(Some("LOT20")).await, dec("1798.00"));
    assert_eq!(simulated_tax(Some("LOT20")).await, dec("1798.00"));
}

/// P14E-011: guessing resistance is bounded over every batch of the channel with the same shape.
#[sqlx::test(migrations = "./migrations")]
async fn p14e011_guessing_bound_counts_earlier_batches_of_the_channel(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 4).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let mk_rule = |name: &'static str, priority: i32| {
        base_rule_input(
            channel_id,
            groups.clone(),
            name,
            name,
            priority,
            CouponMode::Generated,
            RuleActionType::Percent,
            dec("5"),
        )
    };
    let first = create_sales_rule(&app, &mk_rule("Lot A", 100), &[])
        .await
        .expect("A");
    let second = create_sales_rule(&app, &mk_rule("Lot B", 101), &[])
        .await
        .expect("B");
    // 8 digits per position, 7 positions: 2 097 152 values, room for 2 codes at 1e-6 per guess.
    let input = |prefix: Option<&str>| GenerateCouponsInput {
        quantity: 2,
        code_length: Some(7),
        format: CouponFormat::Digits,
        prefix: prefix.map(str::to_owned),
        suffix: None,
        dash_every: None,
        usage_limit: Some(1),
    };
    enqueue_coupon_batch(&app, first.id, &input(None))
        .await
        .expect("first batch");
    let err = enqueue_coupon_batch(&app, second.id, &input(None))
        .await
        .expect_err("the channel keyspace is full");
    assert!(
        matches!(&err, GelyanError::Validation { fields, .. } if fields.contains_key("code_length")),
        "{err:?}"
    );
    // A distinct prefix is a separate keyspace.
    enqueue_coupon_batch(&app, second.id, &input(Some("B")))
        .await
        .expect("separate prefix");
}

/// P14E-012/013: simulation quantities share the cart's bounds, and a generated-mode draft only
/// stands for one of its own unused codes (or the marked placeholder when no code is typed).
#[sqlx::test(migrations = "./migrations")]
async fn p14e013_generated_draft_only_takes_its_own_codes(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 4).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let product = create_priced_product(
        &migrator,
        channel_id,
        "P14E-SIM",
        "Pull simulé",
        dec("50.00"),
        true,
        "product_standard",
        dec("500"),
        None,
    )
    .await;
    let draft = base_rule_input(
        channel_id,
        groups,
        "Lot vide",
        "Lot -10 %",
        1600,
        CouponMode::Generated,
        RuleActionType::Percent,
        dec("10"),
    );
    let rule = create_sales_rule(&app, &draft, &[]).await.expect("rule");
    let simulate = |code: Option<&str>, qty: &str| {
        let app = app.clone();
        let draft = draft.clone();
        let input = SimulationInput {
            channel_id,
            customer_group_id: None,
            destination_country: Some("FR".to_owned()),
            shipping_carrier_code: None,
            shipping_method_code: None,
            shipping_amount: None,
            coupon_code: code.map(str::to_owned),
            items: vec![SimulationLineInput {
                product_id: product,
                qty: dec(qty),
            }],
            draft_rule_id: Some(rule.id),
            draft_rule: Some(draft),
        };
        async move { simulate_cart_rules(&app, &input, &[]).await }
    };

    // No code: the marked placeholder stands for a valid code of the draft.
    let sim = simulate(None, "1").await.expect("no code");
    let status = sim.coupon_status.expect("status");
    assert_eq!(status.code, "SIMU-CODE");
    assert_eq!(status.status, "applied");
    // A code that belongs to no batch of the rule is not the draft's code.
    let sim = simulate(Some("INCONNU99"), "1")
        .await
        .expect("unknown code");
    assert_ne!(
        sim.coupon_status.map(|s| s.status),
        Some("applied".to_owned())
    );
    assert_eq!(sim.discount_amount.amount, Decimal::ZERO);

    // P14E-012: quantities above the cart's bound are refused before any computation.
    let err = simulate(None, "10000000000000000000000000000")
        .await
        .expect_err("qty bound");
    assert!(
        matches!(&err, GelyanError::Validation { fields, .. } if fields.contains_key("items")),
        "{err:?}"
    );
    simulate(None, "10000")
        .await
        .expect("largest cart quantity");
}

/// P14E-016: a slow success only gives its slot back to the window it was taken from.
#[sqlx::test(migrations = "./migrations")]
async fn p14e016_release_only_touches_its_own_window(migrator: PgPool) {
    use gelyan_core::accounts::throttle::{release_fixed_window_pair, reserve_fixed_window_pair};
    let app = connect_as_gelyan_app(&migrator, 2).await;
    let key = throttle_key();
    let channel = Uuid::now_v7();
    let cart = key.subject("coupon_cart", channel, "cart");
    let ip = key.subject("coupon_ip", channel, "ip");
    let hour = time::Duration::hours(1);
    let t0 = time::macros::datetime!(2026-06-01 10:00 UTC);

    // A valid attempt reserved at the very end of the first window…
    let slow = reserve_fixed_window_pair(&app, (&cart, 1), (&ip, 5), hour, t0)
        .await
        .expect("reserve")
        .expect("allowed");
    // …a failure opens the next window…
    let t1 = t0 + hour + time::Duration::seconds(1);
    reserve_fixed_window_pair(&app, (&cart, 1), (&ip, 5), hour, t1)
        .await
        .expect("reserve")
        .expect("new window");
    // …and the slow success is released afterwards: the new failure must stay counted.
    release_fixed_window_pair(&app, &slow, t0 + time::Duration::seconds(30))
        .await
        .expect("release");
    let blocked = reserve_fixed_window_pair(&app, (&cart, 1), (&ip, 5), hour, t1)
        .await
        .expect("reserve");
    assert!(
        blocked.is_err(),
        "the failure of the new window was given back"
    );
}

/// P14E-033: an active, unrestricted automatic 100 % rule with shipping would make every cart
/// free and unorderable; it is refused, while a code or a threshold keeps it acceptable.
#[sqlx::test(migrations = "./migrations")]
async fn p14e033_universal_free_automatic_rule_is_refused(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 4).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let mut all_free = base_rule_input(
        channel_id,
        groups,
        "Tout gratuit",
        "Tout gratuit",
        1700,
        CouponMode::Automatic,
        RuleActionType::Percent,
        dec("100"),
    );
    all_free.applies_to_shipping = true;
    let err = create_sales_rule(&app, &all_free, &[])
        .await
        .expect_err("refused");
    assert!(
        matches!(&err, GelyanError::Validation { fields, .. } if fields.contains_key("action_value")),
        "{err:?}"
    );
    let mut inactive = all_free.clone();
    inactive.is_active = false;
    create_sales_rule(&app, &inactive, &[])
        .await
        .expect("inactive draft is fine");
    let mut with_threshold = all_free.clone();
    with_threshold.priority = 1701;
    with_threshold.conditions.min_subtotal = Some(dec("500"));
    create_sales_rule(&app, &with_threshold, &[])
        .await
        .expect("threshold");
}

/// P14E-035: saving a rule without touching its period keeps the stored instants, seconds and
/// second occurrence of the repeated autumn hour included.
#[sqlx::test(migrations = "./migrations")]
async fn p14e035_unedited_bounds_keep_their_instant(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 4).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let mut input = base_rule_input(
        channel_id,
        groups,
        "Heure doublée",
        "Heure doublée",
        1800,
        CouponMode::Automatic,
        RuleActionType::Percent,
        dec("5"),
    );
    input.valid_from = "2026-10-25T02:30:45+01:00".to_owned();
    let rule = create_sales_rule(&app, &input, &[]).await.expect("rule");
    let stored = rule.valid_from;
    let shown = get_sales_rule(&app, rule.id).await.expect("get");
    assert_eq!(shown.valid_from_local, "2026-10-25T02:30");

    let mut resave = input.clone();
    resave.valid_from = shown.valid_from_local.clone();
    resave.name = "Heure doublée (renommée)".to_owned();
    resave.expected_updated_at = Some(shown.updated_at);
    let saved = update_sales_rule(&app, rule.id, &resave, &[])
        .await
        .expect("resave");
    assert_eq!(saved.valid_from, stored);

    // An edited bound is still rebuilt from the local minute.
    let mut edited = resave.clone();
    edited.valid_from = "2026-10-25T03:15".to_owned();
    edited.expected_updated_at = Some(saved.updated_at);
    let moved = update_sales_rule(&app, rule.id, &edited, &[])
        .await
        .expect("edit");
    assert_eq!(
        moved.valid_from,
        time::macros::datetime!(2026-10-25 02:15 UTC)
    );
}

/// P14E-041: a checkout that waits on the coupon lock while an Admin edit is in flight must read
/// the rule as committed by that edit, not as it was when its statement started.
#[sqlx::test(migrations = "./migrations")]
async fn p14e041_rule_edit_committed_during_the_lock_wait_is_seen(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 4).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let mut input = base_rule_input(
        channel_id,
        groups,
        "Concurrent edit",
        "Ancien -5 %",
        1410,
        CouponMode::SingleCode,
        RuleActionType::Percent,
        dec("5"),
    );
    input.single_coupon_code = Some("ANCIEN5".to_owned());
    input.single_coupon_usage_limit = Some(3);
    let rule = create_sales_rule(&app, &input, &[]).await.expect("rule");
    let coupon_id: Uuid =
        sqlx::query_scalar("SELECT id FROM sales_rule_coupons WHERE rule_id = $1")
            .bind(rule.id)
            .fetch_one(&app)
            .await
            .expect("coupon");
    let priced = AppliedRuleUsageTarget {
        rule_id: rule.id,
        coupon_id: Some(coupon_id),
        coupon_code: Some("ANCIEN5".to_owned()),
        rule_updated_at: rule.updated_at,
        uses_per_customer: None,
        uses_per_guest_email: None,
    };

    // The Admin edit, as `update_sales_rule` does it: coupon locked first, rule rewritten, code kept.
    let mut admin = app.begin().await.expect("admin begin");
    let admin_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *admin)
        .await
        .expect("admin pid");
    sqlx::query("SELECT id FROM sales_rule_coupons WHERE id = $1 FOR UPDATE")
        .bind(coupon_id)
        .execute(&mut *admin)
        .await
        .expect("lock coupon");
    sqlx::query(
        "UPDATE sales_rules SET action_value = 1, updated_at = clock_timestamp() WHERE id = $1",
    )
    .bind(rule.id)
    .execute(&mut *admin)
    .await
    .expect("edit rule");
    sqlx::query("UPDATE sales_rule_coupons SET code = code WHERE id = $1")
        .bind(coupon_id)
        .execute(&mut *admin)
        .await
        .expect("rewrite coupon");

    let checkout_pool = app.clone();
    let (pid_tx, pid_rx) = tokio::sync::oneshot::channel::<i32>();
    let checkout = tokio::spawn(async move {
        let mut tx = checkout_pool.begin().await.expect("begin");
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *tx)
            .await
            .expect("checkout pid");
        pid_tx.send(pid).expect("send pid");
        let res = lock_and_increment_usage_counters_tx(
            &mut tx,
            std::slice::from_ref(&priced),
            None,
            "",
            None,
            OffsetDateTime::now_utc(),
        )
        .await;
        if res.is_ok() {
            tx.commit().await.expect("commit");
        }
        res
    });

    // Barrier: commit the edit only once this checkout's backend is blocked by this Admin
    // transaction. Both PIDs are checked, so a wait in another test database never opens it
    // (review P14E-050).
    let checkout_pid = pid_rx.await.expect("checkout pid");
    let mut waited = false;
    for _ in 0..200 {
        let blocked: bool = sqlx::query_scalar("SELECT $1::int = ANY(pg_blocking_pids($2::int))")
            .bind(admin_pid)
            .bind(checkout_pid)
            .fetch_one(&migrator)
            .await
            .expect("blocking pids");
        if blocked {
            waited = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(waited, "the checkout must wait on the coupon lock");
    admin.commit().await.expect("admin commit");

    let err = checkout
        .await
        .expect("join")
        .expect_err("pricing older than the committed edit is refused");
    assert!(
        matches!(err, GelyanError::Conflict { ref code, .. } if code == "cart_changed"),
        "{err:?}"
    );
    let used: i32 = sqlx::query_scalar("SELECT times_used FROM sales_rule_coupons WHERE id = $1")
        .bind(coupon_id)
        .fetch_one(&app)
        .await
        .expect("times_used");
    assert_eq!(used, 0, "nothing is debited for a stale price");
}

/// Public single-code rule on one SKU, for the Omnibus history tests.
fn public_code_rule(
    channel_id: Uuid,
    groups: Vec<Uuid>,
    name: &str,
    priority: i32,
    percent: &str,
    code: &str,
    skus: &[&str],
) -> UpsertSalesRuleInput {
    let mut input = base_rule_input(
        channel_id,
        groups,
        name,
        name,
        priority,
        CouponMode::SingleCode,
        RuleActionType::Percent,
        dec(percent),
    );
    input.announcement = Some(Announcement::Public);
    input.single_coupon_code = Some(code.to_owned());
    input.conditions = RuleConditions {
        include_skus: skus.iter().map(|s| (*s).to_owned()).collect(),
        ..RuleConditions::default()
    };
    input
}

/// P14E-043/044/045: the history of earlier campaigns is rebuilt faithfully — an earlier campaign
/// offered its own reference price, a deleted campaign stops at its deletion, and a product added
/// to a running campaign starts its own 30-day window when it is added.
#[sqlx::test(migrations = "./migrations")]
async fn p14e043_campaign_history_is_rebuilt_per_product(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 4).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let now = OffsetDateTime::now_utc();
    let product = |sku: &'static str| {
        let migrator = migrator.clone();
        async move {
            create_priced_product(
                &migrator,
                channel_id,
                sku,
                sku,
                dec("100.00"),
                true,
                "product_standard",
                dec("10"),
                None,
            )
            .await
        }
    };

    // P14E-043: 80 € at D-35, 100 € from D-34; a public -20 % campaign from D-20 to D-13 offered
    // 64 € (its own reference was 80 €), so -10 % launched now applies to 64 €.
    let chained = product("P14E-CHAIN").await;
    insert_history_point(
        &migrator,
        chained,
        channel_id,
        dec("80.00"),
        now - Duration::days(35),
    )
    .await;
    insert_history_point(
        &migrator,
        chained,
        channel_id,
        dec("100.00"),
        now - Duration::days(34),
    )
    .await;
    backdate_offer(&migrator, chained, channel_id, now - Duration::days(60)).await;
    let first = public_code_rule(
        channel_id,
        groups.clone(),
        "Chain -20",
        1419,
        "20",
        "CHAINE20",
        &["P14E-CHAIN"],
    );
    past_campaign(
        &app,
        &migrator,
        channel_id,
        chained,
        &first,
        now - Duration::days(20),
        now - Duration::days(13),
        dec("64.00"),
    )
    .await;
    create_sales_rule(
        &app,
        &public_code_rule(
            channel_id,
            groups.clone(),
            "Chain -10",
            1420,
            "10",
            "CHAINE10",
            &["P14E-CHAIN"],
        ),
        &[],
    )
    .await
    .expect("second campaign");
    assert_eq!(
        simulate_one(&app, channel_id, chained, "CHAINE10").await,
        dec("57.60"),
        "-10 % of the 64 € the first campaign offered"
    );

    // P14E-044: a public -20 % campaign on a 100 € item is deleted, then the price drops to 50 €.
    // The deleted campaign offered 80 € while it existed, never 40 €: -10 % gives 45 €.
    let dropped = product("P14E-DELETED").await;
    insert_history_point(
        &migrator,
        dropped,
        channel_id,
        dec("100.00"),
        now - Duration::days(40),
    )
    .await;
    let deleted = create_sales_rule(
        &app,
        &public_code_rule(
            channel_id,
            groups.clone(),
            "Deleted -20",
            1421,
            "20",
            "SUPPR20",
            &["P14E-DELETED"],
        ),
        &[],
    )
    .await
    .expect("campaign to delete");
    delete_sales_rule(&app, deleted.id).await.expect("delete");
    let closing: (bool, i64) = sqlx::query_as(
        "SELECT bool_or(NOT is_active), count(*) FROM sales_rule_revisions WHERE rule_id = $1",
    )
    .bind(deleted.id)
    .fetch_one(&migrator)
    .await
    .expect("revisions");
    assert_eq!(closing, (true, 2), "creation kept, deletion closes it");
    // The 100 € price ends and a 50 € price starts after the deletion, as a price change does.
    let drop_at = OffsetDateTime::now_utc();
    sqlx::query(
        "UPDATE product_prices SET valid_period = tstzrange(lower(valid_period), $2, '[)') WHERE product_id = $1 AND customer_group_id IS NULL",
    )
    .bind(dropped)
    .bind(drop_at)
    .execute(&migrator)
    .await
    .expect("close 100 €");
    sqlx::query(
        "INSERT INTO product_prices (product_id, channel_id, currency_code, price, tax_included, valid_period) VALUES ($1, $2, 'EUR', 50, TRUE, tstzrange($3, NULL, '[)'))",
    )
    .bind(dropped)
    .bind(channel_id)
    .bind(drop_at)
    .execute(&migrator)
    .await
    .expect("open 50 €");
    insert_history_point(&migrator, dropped, channel_id, dec("50.00"), drop_at).await;
    create_sales_rule(
        &app,
        &public_code_rule(
            channel_id,
            groups.clone(),
            "After delete -10",
            1422,
            "10",
            "APRES10",
            &["P14E-DELETED"],
        ),
        &[],
    )
    .await
    .expect("next campaign");
    assert_eq!(
        simulate_one(&app, channel_id, dropped, "APRES10").await,
        dec("45.00"),
        "the deleted campaign no longer lowers prices recorded after its deletion"
    );

    // P14E-045: a public -20 % campaign on another SKU started 40 days ago. The target was at
    // 50 € 20 days ago, 100 € since 10 days ago. Added to the campaign now, its window is the 30
    // days before now (50 €): -20 % gives 40 €, not the 80 € of a window 40 days back.
    let added = product("P14E-ADDED").await;
    insert_history_point(
        &migrator,
        added,
        channel_id,
        dec("100.00"),
        now - Duration::days(60),
    )
    .await;
    insert_history_point(
        &migrator,
        added,
        channel_id,
        dec("50.00"),
        now - Duration::days(20),
    )
    .await;
    insert_history_point(
        &migrator,
        added,
        channel_id,
        dec("100.00"),
        now - Duration::days(10),
    )
    .await;
    let input = public_code_rule(
        channel_id,
        groups.clone(),
        "Widened -20",
        1423,
        "20",
        "ELARGI20",
        &["P14E-OTHER"],
    );
    let rule = create_sales_rule(&app, &input, &[])
        .await
        .expect("campaign");
    sqlx::query(
        r#"
        INSERT INTO sales_rule_revisions (rule_id, channel_id, recorded_at, is_active, valid_period,
            announcement, action_type, action_value, conditions, customer_group_ids)
        SELECT rule_id, channel_id, $2, is_active, valid_period, announcement, action_type,
               action_value, conditions, customer_group_ids
        FROM sales_rule_revisions WHERE rule_id = $1
        "#,
    )
    .bind(rule.id)
    .bind(now - Duration::days(40))
    .execute(&migrator)
    .await
    .expect("backdated launch");
    let mut widened = input.clone();
    widened.conditions.include_skus = vec!["P14E-OTHER".to_owned(), "P14E-ADDED".to_owned()];
    widened.expected_updated_at = Some(rule.updated_at);
    let after = update_sales_rule(&app, rule.id, &widened, &[])
        .await
        .expect("widen");
    assert_eq!(
        simulate_one(&app, channel_id, added, "ELARGI20").await,
        dec("40.00"),
        "the product's own campaign start is when it was added"
    );
    // A purely editorial change afterwards keeps that start.
    let mut renamed = widened.clone();
    renamed.name = "Widened -20 (renamed)".to_owned();
    renamed.expected_updated_at = Some(after.updated_at);
    update_sales_rule(&app, rule.id, &renamed, &[])
        .await
        .expect("rename");
    assert_eq!(
        simulate_one(&app, channel_id, added, "ELARGI20").await,
        dec("40.00")
    );
}

/// Journal rows written as the cart engine would have, for every group (test fixtures).
async fn journal_rows(
    migrator: &PgPool,
    channel_id: Uuid,
    product_id: Uuid,
    groups: &[Uuid],
    rows: &[(OffsetDateTime, Option<&str>)],
) {
    for group in groups {
        for (at, price) in rows {
            sqlx::query(
                "INSERT INTO sales_rule_accessible_prices (channel_id, product_id, customer_group_id, tax_included, price, recorded_at) VALUES ($1, $2, $3, TRUE, $4, $5)",
            )
            .bind(channel_id)
            .bind(product_id)
            .bind(group)
            .bind(price.map(dec))
            .bind(at)
            .execute(migrator)
            .await
            .expect("journal row");
        }
    }
}

/// Make the product's public price and publication start at `since`.
async fn backdate_offer(
    migrator: &PgPool,
    product_id: Uuid,
    channel_id: Uuid,
    since: OffsetDateTime,
) {
    sqlx::query(
        "UPDATE product_prices SET valid_period = tstzrange($3, upper(valid_period), '[)') WHERE product_id = $1 AND channel_id = $2 AND customer_group_id IS NULL",
    )
    .bind(product_id)
    .bind(channel_id)
    .bind(since)
    .execute(migrator)
    .await
    .expect("backdate price");
    sqlx::query(
        "UPDATE product_publications SET offered = tstzrange($3, upper(offered), '[)') WHERE product_id = $1 AND channel_id = $2",
    )
    .bind(product_id)
    .bind(channel_id)
    .bind(since)
    .execute(migrator)
    .await
    .expect("backdate publication");
}

/// Accessible price journaled for the first group at the latest row at or before `at`.
async fn journaled(migrator: &PgPool, product_id: Uuid, at: OffsetDateTime) -> Option<Decimal> {
    sqlx::query_scalar(
        r#"
        SELECT price FROM sales_rule_accessible_prices
        WHERE product_id = $1 AND recorded_at <= $2
          AND customer_group_id = (SELECT id FROM customer_groups WHERE code = 'guest')
        ORDER BY recorded_at DESC, id DESC
        LIMIT 1
        "#,
    )
    .bind(product_id)
    .bind(at)
    .fetch_optional(migrator)
    .await
    .expect("journal")
    .flatten()
}

/// Run a public campaign from `from` to `to` in the past, journaling what the cart engine gave
/// at its start (asserted to be `offered`) and at its end.
#[allow(clippy::too_many_arguments)]
async fn past_campaign(
    app: &PgPool,
    migrator: &PgPool,
    channel_id: Uuid,
    product_id: Uuid,
    input: &UpsertSalesRuleInput,
    from: OffsetDateTime,
    to: OffsetDateTime,
    offered: Decimal,
) {
    let rule = create_sales_rule(app, input, &[])
        .await
        .expect("past campaign");
    sqlx::query("UPDATE sales_rules SET valid_period = tstzrange($2, $3, '[)') WHERE id = $1")
        .bind(rule.id)
        .bind(from)
        .bind(to)
        .execute(migrator)
        .await
        .expect("past validity");
    // Its first committed state, as it would have been recorded at launch.
    sqlx::query(
        r#"
        INSERT INTO sales_rule_revisions (rule_id, channel_id, recorded_at, is_active, valid_period,
            announcement, action_type, action_value, conditions, customer_group_ids)
        SELECT rule_id, channel_id, $2, is_active, valid_period, announcement, action_type,
               action_value, conditions, customer_group_ids
        FROM sales_rule_revisions WHERE rule_id = $1
        ORDER BY recorded_at DESC, id DESC LIMIT 1
        "#,
    )
    .bind(rule.id)
    .bind(from)
    .execute(migrator)
    .await
    .expect("launch revision");
    let launched = from + Duration::minutes(1);
    record_accessible_prices(app, channel_id, Some(&[product_id]), launched)
        .await
        .expect("journal at launch");
    assert_eq!(
        journaled(migrator, product_id, launched).await,
        Some(offered),
        "price the campaign offered at launch"
    );
    let ended = to + Duration::minutes(1);
    record_accessible_prices(app, channel_id, Some(&[product_id]), ended)
        .await
        .expect("journal at end");
    assert_eq!(journaled(migrator, product_id, ended).await, None);
}

/// P14E-047/048/049: the 30-day reference uses what the cart engine actually made accessible —
/// a code blocked by a stopping rule never lowers it, a long campaign keeps its launch price,
/// and the price is the one the engine sold at, to the cent.
#[sqlx::test(migrations = "./migrations")]
async fn p14e047_reference_reads_the_accessible_price_journal(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 4).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let now = OffsetDateTime::now_utc();
    let product = |sku: &'static str, price: &'static str| {
        let migrator = migrator.clone();
        async move {
            create_priced_product(
                &migrator,
                channel_id,
                sku,
                sku,
                dec(price),
                true,
                "product_standard",
                dec("10"),
                None,
            )
            .await
        }
    };
    let journal_now = |product_id: Uuid| {
        let app = app.clone();
        async move {
            record_accessible_prices(
                &app,
                channel_id,
                Some(&[product_id]),
                OffsetDateTime::now_utc(),
            )
            .await
            .expect("journal");
        }
    };

    // P14E-047: on 100 €, an automatic -10 % rule that stops later rules blocks BLOCK50 (-50 %):
    // the accessible price is 90 €. Both rules deleted, a -20 % campaign gives 72 €, not 36 €.
    let blocked = product("P14E-BLOCKED", "100.00").await;
    let mut stopper = base_rule_input(
        channel_id,
        groups.clone(),
        "Stopper -10",
        "Stopper -10 %",
        1430,
        CouponMode::Automatic,
        RuleActionType::Percent,
        dec("10"),
    );
    stopper.announcement = Some(Announcement::Public);
    stopper.stop_further_rules = true;
    stopper.conditions.include_skus = vec!["P14E-BLOCKED".to_owned()];
    let stopper = create_sales_rule(&app, &stopper, &[])
        .await
        .expect("stopper");
    let block = create_sales_rule(
        &app,
        &public_code_rule(
            channel_id,
            groups.clone(),
            "Block -50",
            1431,
            "50",
            "BLOCK50",
            &["P14E-BLOCKED"],
        ),
        &[],
    )
    .await
    .expect("blocked code");
    assert_eq!(
        simulate_one(&app, channel_id, blocked, "BLOCK50").await,
        dec("90.00")
    );
    journal_now(blocked).await;
    assert_eq!(
        journaled(&migrator, blocked, OffsetDateTime::now_utc()).await,
        Some(dec("90.00"))
    );
    delete_sales_rule(&app, block.id)
        .await
        .expect("delete code");
    delete_sales_rule(&app, stopper.id)
        .await
        .expect("delete stopper");
    journal_now(blocked).await;
    create_sales_rule(
        &app,
        &public_code_rule(
            channel_id,
            groups.clone(),
            "After block -20",
            1432,
            "20",
            "APRES20",
            &["P14E-BLOCKED"],
        ),
        &[],
    )
    .await
    .expect("next campaign");
    assert_eq!(
        simulate_one(&app, channel_id, blocked, "APRES20").await,
        dec("72.00"),
        "the blocked -50 % was never accessible"
    );

    // P14E-047: when the stop is lifted mid-campaign, the code counts from then on only.
    let lifted = product("P14E-LIFTED", "100.00").await;
    let mut lifting = base_rule_input(
        channel_id,
        groups.clone(),
        "Lifting -10",
        "Lifting -10 %",
        1433,
        CouponMode::Automatic,
        RuleActionType::Percent,
        dec("10"),
    );
    lifting.announcement = Some(Announcement::Public);
    lifting.stop_further_rules = true;
    lifting.conditions.include_skus = vec!["P14E-LIFTED".to_owned()];
    let lifting = create_sales_rule(&app, &lifting, &[])
        .await
        .expect("lifting");
    create_sales_rule(
        &app,
        &public_code_rule(
            channel_id,
            groups.clone(),
            "Lifted -50",
            1434,
            "50",
            "LEVEE50",
            &["P14E-LIFTED"],
        ),
        &[],
    )
    .await
    .expect("lifted code");
    journal_now(lifted).await;
    let before_lift = OffsetDateTime::now_utc();
    delete_sales_rule(&app, lifting.id)
        .await
        .expect("lift the stop");
    journal_now(lifted).await;
    assert_eq!(
        journaled(&migrator, lifted, before_lift).await,
        Some(dec("90.00"))
    );
    assert_eq!(
        journaled(&migrator, lifted, OffsetDateTime::now_utc()).await,
        Some(dec("50.00"))
    );

    // P14E-048: published 550 days ago; 80 € at D-415, 100 € from D-414. A -20 % campaign from
    // D-400 to D-13 offered 64 € throughout; a -10 % campaign launched now gives 57.60 €.
    let long = product("P14E-LONG", "100.00").await;
    backdate_offer(&migrator, long, channel_id, now - Duration::days(550)).await;
    insert_history_point(
        &migrator,
        long,
        channel_id,
        dec("80.00"),
        now - Duration::days(415),
    )
    .await;
    insert_history_point(
        &migrator,
        long,
        channel_id,
        dec("100.00"),
        now - Duration::days(414),
    )
    .await;
    past_campaign(
        &app,
        &migrator,
        channel_id,
        long,
        &public_code_rule(
            channel_id,
            groups.clone(),
            "Long -20",
            1435,
            "20",
            "LONGUE20",
            &["P14E-LONG"],
        ),
        now - Duration::days(400),
        now - Duration::days(13),
        dec("64.00"),
    )
    .await;
    create_sales_rule(
        &app,
        &public_code_rule(
            channel_id,
            groups.clone(),
            "After long -10",
            1436,
            "10",
            "SUITE10",
            &["P14E-LONG"],
        ),
        &[],
    )
    .await
    .expect("next campaign");
    assert_eq!(
        simulate_one(&app, channel_id, long, "SUITE10").await,
        dec("57.60"),
        "the 64 € offered until 13 days ago is the reference"
    );

    // P14E-049: on 100.05 €, -10 % sold at 90.04 €. That is the reference of the next -20 %
    // code: 72.03 €, not 72.04 € from a re-rounded 90.05 €.
    let cents = product("P14E-CENTS", "100.05").await;
    let first = create_sales_rule(
        &app,
        &public_code_rule(
            channel_id,
            groups.clone(),
            "Cents -10",
            1437,
            "10",
            "CENTIME10",
            &["P14E-CENTS"],
        ),
        &[],
    )
    .await
    .expect("first code");
    let sold = simulate_one(&app, channel_id, cents, "CENTIME10").await;
    assert_eq!(sold, dec("90.04"));
    journal_now(cents).await;
    assert_eq!(
        journaled(&migrator, cents, OffsetDateTime::now_utc()).await,
        Some(sold)
    );
    delete_sales_rule(&app, first.id)
        .await
        .expect("delete first");
    journal_now(cents).await;
    create_sales_rule(
        &app,
        &public_code_rule(
            channel_id,
            groups,
            "Cents -20",
            1438,
            "20",
            "CENTIME20",
            &["P14E-CENTS"],
        ),
        &[],
    )
    .await
    .expect("second code");
    assert_eq!(
        simulate_one(&app, channel_id, cents, "CENTIME20").await,
        dec("72.03")
    );
}

/// The worker's refresh journals a rule change on the next tick and appends nothing when nothing
/// changed.
#[sqlx::test(migrations = "./migrations")]
async fn p14e047_worker_refresh_journals_rule_changes(migrator: PgPool) {
    install_demo_data(&migrator).await.expect("demo");
    let app = connect_as_gelyan_app(&migrator, 4).await;
    let (channel_id, groups, _, _) = default_channel_and_groups(&app).await;
    let product = create_priced_product(
        &migrator,
        channel_id,
        "P14E-TICK",
        "P14E-TICK",
        dec("100.00"),
        true,
        "product_standard",
        dec("10"),
        None,
    )
    .await;
    refresh_accessible_prices(&app, OffsetDateTime::now_utc())
        .await
        .expect("first tick");
    assert_eq!(
        refresh_accessible_prices(&app, OffsetDateTime::now_utc())
            .await
            .expect("idle tick"),
        0,
        "nothing changed"
    );
    create_sales_rule(
        &app,
        &public_code_rule(
            channel_id,
            groups,
            "Tick -20",
            1440,
            "20",
            "TIC20",
            &["P14E-TICK"],
        ),
        &[],
    )
    .await
    .expect("rule");
    assert!(
        refresh_accessible_prices(&app, OffsetDateTime::now_utc())
            .await
            .expect("tick after the rule")
            > 0
    );
    assert_eq!(
        journaled(&migrator, product, OffsetDateTime::now_utc()).await,
        Some(dec("80.00"))
    );
}
