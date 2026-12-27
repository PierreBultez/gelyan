#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint P1.4b integration tests on native PostgreSQL 18+ under `gelyan_app`:
//! - Migration 31 CHECK constraints and `BEFORE UPDATE` immutability triggers (`carts`, `orders`, `shipments`)
//! - Pick-up point selection, recipient validation, and `pickup_point_not_expected` / `pickup_point_required`
//! - Pre-Phase-1 re-verification outside SQL tx: happy path, deleted point (`409`), 7-day `Europe/Paris`
//!   closure (`409`), overweight point (`409`), carrier timeout < 24 h (`checked_at = None`), timeout >= 24 h (`409`)
//! - Destination VAT driven by pick-up point country (Belgian point + French billing -> BE VAT 21%)
//! - Frozen snapshot propagated to `orders`, `contract_snapshot`, `shipments`, transactional emails
//!   (`order_confirmation`, `shipment_tracking`, `guest_tracking_link`), Admin order detail, and Factur-X PDF/XML
//! - Cart merge resets pick-up snapshot and emits `CartAdjustmentKind::ShippingMethodReset`.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use gelyan_core::accounting::facturx::{FacturxRenderHandler, download_pdf};
use gelyan_core::accounts::AccountTokenKey;
use gelyan_core::accounts::cart_merge::{CartAdjustmentKind, merge_at_sign_in};
use gelyan_core::orders::{CheckoutAccount, PlaceOrderPickupOptions};
use gelyan_core::pickup::{PICKUP_SNAPSHOT_SCHEMA_V1, PickupPointSnapshot, PickupRecipientInput};
use gelyan_core::{
    AsyncWorker, ConfirmBankTransferInput, CreateShipmentInput, DEMO_PRODUCT_SKU,
    IssueInvoiceInput, JOB_TYPE_ACCOUNTING_RENDER_FACTURX_PDF, PlaceOrderInput, ShipmentItemInput,
    ShipmentTrackInput, WorkerConfig, add_cart_item_with_services, confirm_bank_transfer,
    create_shipment, get_admin_order_detail, install_test_catalog, issue_invoice,
    place_order_for_storefront_with_pickup, quote_cart_shipping_rates, select_cart_shipping_method,
    select_cart_shipping_method_with_pickup,
};
use gelyan_ext::{
    AccountingDocumentKind, CarrierErrorCategory, ClosurePeriod, GelyanBuilder, MediaStorage,
    OpeningDay, OpeningSlot, PickupPoint, PickupPointKind, PickupPointSearch, ShippingCarrier,
    ShippingRateQuote, ShippingRateRequest, carrier_error,
};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_shipping_standard::{
    METHOD_FLAT_RATE, SHIPPING_STANDARD_CARRIER_CODE, StandardShippingCarrier,
};
use gelyan_types::{Address, GelyanError, Money};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use time::{Date, Duration, Month, OffsetDateTime, Time};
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

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn utc(year: i32, month: Month, day: u8, hour: u8, minute: u8) -> OffsetDateTime {
    Date::from_calendar_date(year, month, day)
        .unwrap()
        .with_time(Time::from_hms(hour, minute, 0).unwrap())
        .assume_utc()
}

fn french_billing_address() -> Address {
    Address {
        first_name: "Camille".to_owned(),
        last_name: "Laurent".to_owned(),
        company: None,
        street_line1: "10 rue de Rivoli".to_owned(),
        street_line2: None,
        city: "Paris".to_owned(),
        region: None,
        postcode: "75001".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    }
}

fn french_recipient() -> PickupRecipientInput {
    PickupRecipientInput {
        first_name: "Camille".to_owned(),
        last_name: "Laurent".to_owned(),
        phone: "06 12 34 56 78".to_owned(),
    }
}

fn belgian_recipient() -> PickupRecipientInput {
    PickupRecipientInput {
        first_name: "Lukas".to_owned(),
        last_name: "Peeters".to_owned(),
        phone: "0470 12 34 56".to_owned(),
    }
}

fn place_input(cart_token: String, email: &str, expected_grand_total: Money) -> PlaceOrderInput {
    PlaceOrderInput {
        pricing_revision: None,
        cart_token,
        customer_email: email.to_owned(),
        customer_first_name: "Camille".to_owned(),
        customer_last_name: "Laurent".to_owned(),
        billing_address: french_billing_address(),
        shipping_address: Some(french_billing_address()),
        buyer_company_name: None,
        buyer_siren: None,
        buyer_vat_number: None,
        payment_provider_code: "bank_transfer".to_owned(),
        terms_accepted: true,
        terms_version: "2026-01".to_owned(),
        expected_grand_total,
    }
}

#[derive(Default)]
struct InMemoryMediaStorage {
    blobs: Mutex<HashMap<String, Vec<u8>>>,
}

#[async_trait]
impl MediaStorage for InMemoryMediaStorage {
    async fn put(&self, key: &str, data: Vec<u8>, _content_type: &str) -> Result<(), GelyanError> {
        self.blobs.lock().unwrap().insert(key.to_owned(), data);
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, GelyanError> {
        Ok(self.blobs.lock().unwrap().get(key).cloned())
    }

    async fn delete(&self, key: &str) -> Result<(), GelyanError> {
        self.blobs.lock().unwrap().remove(key);
        Ok(())
    }
}

#[derive(Clone, Default)]
enum FakeLookupBehavior {
    #[default]
    ReturnConfigured,
    NotFound,
    Timeout,
    Misconfigured,
    /// Explicit carrier refusal (e.g. API1 STAT 91 / 98, HTTP 400/401/403).
    Rejected,
    /// Answer for the right id but another country (P14B-030).
    ForeignCountry,
}

#[derive(Clone)]
struct FakePickupCarrier {
    points: Arc<Mutex<HashMap<String, PickupPoint>>>,
    lookup_behavior: Arc<Mutex<FakeLookupBehavior>>,
    max_weight_grams: i64,
    /// Weights sent with each lookup by id.
    lookups: Arc<Mutex<Vec<i64>>>,
    hide_capacity_on_lookup: bool,
}

impl FakePickupCarrier {
    fn new() -> Self {
        let mut map = HashMap::new();
        map.insert(
            "FR-066974".to_owned(),
            PickupPoint {
                carrier_code: "mondial_relay".to_owned(),
                method_code: "relay".to_owned(),
                id: "FR-066974".to_owned(),
                name: "TABAC DE LA ROQUETTE".to_owned(),
                street_lines: vec!["42 RUE DE LA ROQUETTE".to_owned()],
                postcode: "75011".to_owned(),
                city: "PARIS".to_owned(),
                country_code: "FR".to_owned(),
                latitude: Some(dec("48.8543000")),
                longitude: Some(dec("2.3749000")),
                distance_meters: Some(350),
                opening_hours: vec![OpeningDay {
                    weekday: 1,
                    slots: vec![OpeningSlot {
                        opens: Time::from_hms(8, 30, 0).unwrap(),
                        closes: Time::from_hms(19, 30, 0).unwrap(),
                    }],
                }],
                closures: vec![],
                max_weight_grams: Some(20_000),
                point_kind: PickupPointKind::Shop,
                wheelchair_accessible: Some(true),
            },
        );
        map.insert(
            "BE-001000".to_owned(),
            PickupPoint {
                carrier_code: "mondial_relay".to_owned(),
                method_code: "relay".to_owned(),
                id: "BE-001000".to_owned(),
                name: "LIBRAIRIE GRAND PLACE".to_owned(),
                street_lines: vec!["12 RUE DU MARCHE AUX HERBES".to_owned()],
                postcode: "1000".to_owned(),
                city: "BRUXELLES".to_owned(),
                country_code: "BE".to_owned(),
                latitude: Some(dec("50.8476000")),
                longitude: Some(dec("4.3524000")),
                distance_meters: Some(220),
                opening_hours: vec![OpeningDay {
                    weekday: 1,
                    slots: vec![OpeningSlot {
                        opens: Time::from_hms(9, 0, 0).unwrap(),
                        closes: Time::from_hms(18, 0, 0).unwrap(),
                    }],
                }],
                closures: vec![],
                max_weight_grams: Some(20_000),
                point_kind: PickupPointKind::Shop,
                wheelchair_accessible: Some(true),
            },
        );
        Self {
            points: Arc::new(Mutex::new(map)),
            lookup_behavior: Arc::new(Mutex::new(FakeLookupBehavior::ReturnConfigured)),
            max_weight_grams: 25_000,
            lookups: Arc::new(Mutex::new(Vec::new())),
            hide_capacity_on_lookup: false,
        }
    }

    fn set_behavior(&self, behavior: FakeLookupBehavior) {
        *self.lookup_behavior.lock().unwrap() = behavior;
    }

    fn update_point(&self, id: &str, f: impl FnOnce(&mut PickupPoint)) {
        if let Some(pt) = self.points.lock().unwrap().get_mut(id) {
            f(pt);
        }
    }
}

#[async_trait]
impl ShippingCarrier for FakePickupCarrier {
    fn code(&self) -> &'static str {
        "mondial_relay"
    }

    fn title(&self) -> &'static str {
        "Mondial Relay"
    }

    fn supports_pickup_points(&self) -> bool {
        true
    }

    fn method_supports_pickup_points(&self, method_code: &str) -> bool {
        method_code == "relay"
    }

    async fn quote_rates(
        &self,
        req: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        if req.total_weight_grams > self.max_weight_grams {
            return Ok(vec![]);
        }
        let price = match req.destination_country.as_str() {
            "FR" => dec("4.90"),
            "BE" => dec("5.90"),
            _ => return Ok(vec![]),
        };
        Ok(vec![ShippingRateQuote {
            carrier_code: "mondial_relay".to_owned(),
            carrier_title: "Mondial Relay".to_owned(),
            method_code: "relay".to_owned(),
            method_title: "Mondial Relay — Point Relais".to_owned(),
            amount: Money::new(price, req.currency),
            price_tax_included: true,
            estimated_days_min: Some(3),
            estimated_days_max: Some(5),
            description: Some("Retrait en Point Relais".to_owned()),
            is_pickup_point: true,
            pickup_countries: Vec::new(),
        }])
    }

    async fn search_pickup_points(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
        query: &PickupPointSearch,
    ) -> Result<Vec<PickupPoint>, GelyanError> {
        let mut pts: Vec<PickupPoint> = self
            .points
            .lock()
            .unwrap()
            .values()
            .filter(|p| p.country_code == query.country_code)
            .cloned()
            .collect();
        pts.sort_by_key(|p| p.distance_meters.unwrap_or(u32::MAX));
        Ok(pts)
    }

    async fn get_pickup_point(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
        _method_code: &str,
        _country_code: &str,
        point_id: &str,
        total_weight_grams: i64,
    ) -> Result<Option<PickupPoint>, GelyanError> {
        self.lookups.lock().unwrap().push(total_weight_grams);
        match *self.lookup_behavior.lock().unwrap() {
            FakeLookupBehavior::NotFound => Ok(None),
            FakeLookupBehavior::Timeout => Err(carrier_error(CarrierErrorCategory::Unavailable)),
            FakeLookupBehavior::Misconfigured => {
                Err(carrier_error(CarrierErrorCategory::Misconfigured))
            }
            FakeLookupBehavior::Rejected => Err(carrier_error(CarrierErrorCategory::Rejected)),
            FakeLookupBehavior::ForeignCountry => Ok(self
                .points
                .lock()
                .unwrap()
                .get(point_id)
                .cloned()
                .map(|mut p| {
                    p.country_code = if p.country_code == "FR" { "BE" } else { "FR" }.to_owned();
                    p
                })),
            // Like API1: the carrier filters by weight itself and does NOT publish the point's
            // own capacity on a lookup by id (`max_weight_grams = None`, P14B-002).
            FakeLookupBehavior::ReturnConfigured => Ok(self
                .points
                .lock()
                .unwrap()
                .get(point_id)
                .filter(|p| p.max_weight_grams.is_none_or(|w| total_weight_grams <= w))
                .cloned()
                .map(|mut p| {
                    if self.hide_capacity_on_lookup {
                        p.max_weight_grams = None;
                    }
                    p
                })),
        }
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn migration_31_constraints_and_immutability_triggers(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    install_test_catalog(&pool).await.expect("demo install");

    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![
        Arc::new(StandardShippingCarrier::with_defaults()),
        Arc::new(FakePickupCarrier::new()),
    ];
    let payment = BankTransferProvider::demo();

    let product_id: Uuid = sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
        .bind(DEMO_PRODUCT_SKU)
        .fetch_one(&pool)
        .await
        .unwrap();

    let cart_out = add_cart_item_with_services(
        &pool,
        None,
        None,
        product_id,
        Decimal::ONE,
        json!({}),
        &carriers,
        &[],
    )
    .await
    .unwrap();
    let token = cart_out.cart_token.expect("token");

    // 1. Cart CHECK rejects malformed snapshot (wrong schema / overflow schema / mismatched carrier)
    let err_malformed = sqlx::query(
        "UPDATE carts SET shipping_carrier_code = 'mondial_relay', shipping_method_code = 'relay', pickup_point_snapshot = $1 WHERE id = $2",
    )
    .bind(json!({"schema": 2, "carrier_code": "mondial_relay", "method_code": "relay", "point_id": "FR-1"}))
    .bind(cart_out.cart.id)
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(
        err_malformed
            .to_string()
            .contains("chk_carts_pickup_snapshot_shape"),
        "expected carts CHECK violation, got: {err_malformed}"
    );

    // MR-02: huge schema integer must fail with check_violation (23514), never int4 overflow (22003)
    let err_overflow = sqlx::query(
        "UPDATE carts SET shipping_carrier_code = 'mondial_relay', shipping_method_code = 'relay', pickup_point_snapshot = $1 WHERE id = $2",
    )
    .bind(serde_json::from_str::<serde_json::Value>(
        r#"{"schema": 999999999999999999999, "carrier_code": "mondial_relay", "method_code": "relay", "point_id": "FR-1"}"#,
    ).unwrap())
    .bind(cart_out.cart.id)
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(
        err_overflow
            .to_string()
            .contains("chk_carts_pickup_snapshot_shape"),
        "overflow schema must raise chk_carts_pickup_snapshot_shape (23514), got: {err_overflow}"
    );

    let err_mismatch = sqlx::query(
        "UPDATE carts SET shipping_carrier_code = 'standard', pickup_point_snapshot = $1 WHERE id = $2",
    )
    .bind(json!({"schema": 1, "carrier_code": "mondial_relay", "method_code": "relay", "point_id": "FR-1"}))
    .bind(cart_out.cart.id)
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(
        err_mismatch
            .to_string()
            .contains("chk_carts_pickup_snapshot_carrier"),
        "expected carts carrier-match CHECK violation, got: {err_mismatch}"
    );

    // P14B-006: every required key is enforced — a missing key is a violation, never SQL NULL.
    for missing in ["schema", "carrier_code", "method_code", "point_id"] {
        let mut snap = json!({"schema": 1, "carrier_code": "mondial_relay", "method_code": "relay", "point_id": "FR-1"});
        snap.as_object_mut().unwrap().remove(missing);
        let is_valid: Option<bool> =
            sqlx::query_scalar("SELECT pickup_point_snapshot_is_valid($1)")
                .bind(&snap)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            is_valid,
            Some(false),
            "missing {missing} must be FALSE, never NULL"
        );
        let err = sqlx::query(
            "UPDATE carts SET shipping_carrier_code = 'mondial_relay', shipping_method_code = 'relay', pickup_point_snapshot = $1 WHERE id = $2",
        )
        .bind(&snap)
        .bind(cart_out.cart.id)
        .execute(&pool)
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("chk_carts_pickup_snapshot_"),
            "missing {missing} must be refused under gelyan_app, got: {err}"
        );
    }
    // P14B-007: a snapshot with a NULL or different carrier / method on the row is refused.
    for (carrier_sql, method_sql) in [
        (None, Some("relay")),
        (Some("mondial_relay"), None),
        (None, None),
        (Some("mondial_relay"), Some("relay_xl")),
    ] {
        let err = sqlx::query(
            "UPDATE carts SET shipping_carrier_code = $3, shipping_method_code = $4, pickup_point_snapshot = $1 WHERE id = $2",
        )
        .bind(json!({"schema": 1, "carrier_code": "mondial_relay", "method_code": "relay", "point_id": "FR-1"}))
        .bind(cart_out.cart.id)
        .bind(carrier_sql)
        .bind(method_sql)
        .execute(&pool)
        .await
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("chk_carts_pickup_snapshot_carrier"),
            "carrier {carrier_sql:?} / method {method_sql:?} must be refused, got: {err}"
        );
    }
    // A cart without snapshot keeps NULL carrier and method legitimately.
    sqlx::query(
        "UPDATE carts SET shipping_carrier_code = NULL, shipping_method_code = NULL, pickup_point_snapshot = NULL WHERE id = $1",
    )
    .bind(cart_out.cart.id)
    .execute(&pool)
    .await
    .expect("no snapshot, no carrier is legitimate");

    // 2. Place a real relay order + create a shipment, then assert immutability triggers
    let now = utc(2026, Month::July, 1, 10, 0);
    let selected_cart = select_cart_shipping_method_with_pickup(
        &pool,
        &token,
        "mondial_relay",
        "relay",
        Some("FR-066974"),
        Some("FR"),
        Some(now),
        &carriers,
        &[],
    )
    .await
    .expect("select relay");

    let order_out = place_order_for_storefront_with_pickup(
        &pool,
        &place_input(
            token,
            "immutability@example.test",
            selected_cart.cart.grand_total,
        ),
        &payment,
        &carriers,
        None,
        &[],
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions {
            recipient: Some(french_recipient()),
            clock_override: Some(now),
            expected_point_id: None,
            expected_country_code: None,
        },
    )
    .await
    .expect("place relay order");

    // Mutating orders.pickup_point_snapshot to another non-null value must fail!
    let mut modified_snap = serde_json::to_value(&order_out.pickup_point_snapshot).unwrap();
    modified_snap["name"] = json!("TAMPERED RELAY");
    let err_order_mutate =
        sqlx::query("UPDATE orders SET pickup_point_snapshot = $1 WHERE id = $2")
            .bind(&modified_snap)
            .bind(order_out.order_id)
            .execute(&pool)
            .await
            .unwrap_err();
    assert!(
        err_order_mutate.to_string().contains("immutable"),
        "expected order snapshot immutability trigger error, got: {err_order_mutate}"
    );

    // Confirm bank transfer so we can create a shipment
    let order_detail = get_admin_order_detail(&pool, order_out.order_id)
        .await
        .expect("order detail");
    confirm_bank_transfer(
        &pool,
        order_out.order_id,
        &ConfirmBankTransferInput {
            received_amount: order_detail.grand_total,
            bank_reference: Some("VIR-IMMUT-1".to_owned()),
            received_at: Some(now),
            comment: None,
            admin_id: None,
        },
    )
    .await
    .expect("confirm payment");

    let item_id = order_detail.items[0].id;
    let shipment = create_shipment(
        &pool,
        order_out.order_id,
        &CreateShipmentInput {
            items: Some(vec![ShipmentItemInput {
                order_item_id: item_id,
                qty: Decimal::ONE,
            }]),
            source_code: Some("default".to_owned()),
            carrier_code: Some("mondial_relay".to_owned()),
            method_code: Some("relay".to_owned()),
            mark_as_shipped: true,
            tracks: vec![ShipmentTrackInput {
                carrier_code: "mondial_relay".to_owned(),
                tracking_number: "MR12345678".to_owned(),
                tracking_url: None,
            }],
            comment: None,
            actor_admin_id: None,
            actor_name: Some("Admin Test".to_owned()),
        },
    )
    .await
    .expect("create shipment");

    assert!(
        shipment.pickup_point_snapshot.is_some(),
        "shipment must copy order pickup_point_snapshot"
    );

    // Mutating shipments.pickup_point_snapshot to another non-null value must fail!
    let err_ship_mutate =
        sqlx::query("UPDATE shipments SET pickup_point_snapshot = $1 WHERE id = $2")
            .bind(&modified_snap)
            .bind(shipment.id)
            .execute(&pool)
            .await
            .unwrap_err();
    assert!(
        err_ship_mutate.to_string().contains("immutable"),
        "expected shipment snapshot immutability trigger error, got: {err_ship_mutate}"
    );

    // Premature nullification of shipment or order snapshot must also fail!
    let err_ship_null =
        sqlx::query("UPDATE shipments SET pickup_point_snapshot = NULL WHERE id = $1")
            .bind(shipment.id)
            .execute(&pool)
            .await
            .unwrap_err();
    assert!(
        err_ship_null.to_string().contains("immutable"),
        "premature nullification of shipment snapshot must be blocked: {err_ship_null}"
    );

    // MR-02 + MR-15: pg_temp.orders shadowing attack MUST NOT bypass trg_shipments_pickup_snapshot_immutability!
    {
        let mut conn = pool.acquire().await.unwrap();
        sqlx::query("CREATE TEMP TABLE orders (id UUID, anonymized_at TIMESTAMPTZ)")
            .execute(&mut *conn)
            .await
            .expect("create pg_temp.orders shadow table on session connection");
        sqlx::query("INSERT INTO pg_temp.orders (id, anonymized_at) VALUES ($1, now())")
            .bind(order_out.order_id)
            .execute(&mut *conn)
            .await
            .expect("insert fake anonymized row into pg_temp.orders");
        let shadow_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pg_temp.orders")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert_eq!(
            shadow_count, 1,
            "pg_temp.orders must actually hold the fake anonymized row before testing the trigger"
        );
        let err_shadow_bypass =
            sqlx::query("UPDATE shipments SET pickup_point_snapshot = NULL WHERE id = $1")
                .bind(shipment.id)
                .execute(&mut *conn)
                .await
                .unwrap_err();
        assert!(
            err_shadow_bypass.to_string().contains("immutable"),
            "pg_temp.orders shadowing must never bypass shipment immutability: {err_shadow_bypass}"
        );
        sqlx::query("DROP TABLE pg_temp.orders")
            .execute(&mut *conn)
            .await
            .expect("cleanup pg_temp.orders");
    }

    // Post-retention GDPR anonymization on the order succeeds and cascades pickup_point_snapshot = NULL to shipments!
    sqlx::query("ALTER TABLE orders DISABLE TRIGGER USER")
        .execute(&migrator_pool)
        .await
        .expect("disable user triggers briefly to backdate retention_until");
    sqlx::query(
        "UPDATE orders SET created_at = now() - interval '11 years', terms_accepted_at = now() - interval '11 years', retention_until = now() - interval '1 day' WHERE id = $1",
    )
        .bind(order_out.order_id)
        .execute(&migrator_pool)
        .await
        .expect("backdate retention_until as migrator for GDPR test");
    sqlx::query("ALTER TABLE orders ENABLE TRIGGER USER")
        .execute(&migrator_pool)
        .await
        .expect("re-enable all user triggers before real anonymization");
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
               customer_id = NULL,
               extension_data = '{}'::jsonb
         WHERE id = $1
        "#,
    )
    .bind(order_out.order_id)
    .execute(&migrator_pool)
    .await
    .expect("post-retention GDPR anonymization succeeds with Migration 31 triggers");

    let scrubbed_ship: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT pickup_point_snapshot FROM shipments WHERE id = $1")
            .bind(shipment.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        scrubbed_ship.is_none(),
        "order anonymization trigger must scrub shipments.pickup_point_snapshot to NULL"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn recheck_rules_deleted_closed_overweight_timeout_24h_and_errors(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    install_test_catalog(&pool).await.expect("demo install");

    let mr = Arc::new(FakePickupCarrier::new());
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![
        Arc::new(StandardShippingCarrier::with_defaults()),
        mr.clone(),
    ];
    let payment = BankTransferProvider::demo();

    let product_id: Uuid = sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
        .bind(DEMO_PRODUCT_SKU)
        .fetch_one(&pool)
        .await
        .unwrap();

    // 1. Passing pickup_point_id on a home method -> 422 pickup_point_not_expected
    let cart_out = add_cart_item_with_services(
        &pool,
        None,
        None,
        product_id,
        Decimal::ONE,
        json!({}),
        &carriers,
        &[],
    )
    .await
    .unwrap();
    let token = cart_out.cart_token.expect("token");

    let err_not_expected = select_cart_shipping_method_with_pickup(
        &pool,
        &token,
        SHIPPING_STANDARD_CARRIER_CODE,
        METHOD_FLAT_RATE,
        Some("FR-066974"),
        Some("FR"),
        None,
        &carriers,
        &[],
    )
    .await
    .unwrap_err();
    match err_not_expected {
        GelyanError::Validation { code, .. } => assert_eq!(code, "pickup_point_not_expected"),
        other => panic!("expected pickup_point_not_expected, got {other:?}"),
    }

    // 2. Selecting relay method without a point, then attempting PlaceOrder -> 422 pickup_point_required
    let relay_no_pt =
        select_cart_shipping_method(&pool, &token, "mondial_relay", "relay", &carriers, &[])
            .await
            .expect("select relay method before choosing point");

    let err_required = place_order_for_storefront_with_pickup(
        &pool,
        &place_input(
            token.clone(),
            "required@example.test",
            relay_no_pt.cart.grand_total,
        ),
        &payment,
        &carriers,
        None,
        &[],
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions {
            recipient: Some(french_recipient()),
            clock_override: Some(utc(2026, Month::July, 1, 10, 0)),
            expected_point_id: None,
            expected_country_code: None,
        },
    )
    .await
    .unwrap_err();
    match err_required {
        GelyanError::Validation { code, .. } => assert_eq!(code, "pickup_point_required"),
        other => panic!("expected pickup_point_required, got {other:?}"),
    }

    // 3. Select FR-066974 at T0, then point disappears before PlaceOrder -> 409 pickup_point_unavailable & cart snapshot cleared!
    let t0 = utc(2026, Month::July, 1, 10, 0);
    let selected = select_cart_shipping_method_with_pickup(
        &pool,
        &token,
        "mondial_relay",
        "relay",
        Some("FR-066974"),
        Some("FR"),
        Some(t0),
        &carriers,
        &[],
    )
    .await
    .expect("select point");

    mr.set_behavior(FakeLookupBehavior::NotFound);
    let err_deleted = place_order_for_storefront_with_pickup(
        &pool,
        &place_input(
            token.clone(),
            "deleted@example.test",
            selected.cart.grand_total,
        ),
        &payment,
        &carriers,
        None,
        &[],
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions {
            recipient: Some(french_recipient()),
            clock_override: Some(t0 + Duration::minutes(5)),
            expected_point_id: None,
            expected_country_code: None,
        },
    )
    .await
    .unwrap_err();
    match err_deleted {
        GelyanError::Conflict { code, .. } => assert_eq!(code, "pickup_point_unavailable"),
        other => panic!("expected 409 pickup_point_unavailable, got {other:?}"),
    }
    let cleared_snap: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT pickup_point_snapshot FROM carts WHERE id = $1")
            .bind(cart_out.cart.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        cleared_snap.is_none(),
        "cart pickup_point_snapshot must be cleared when point disappears"
    );
    let orders_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(orders_count, 0, "zero order created before Phase 1");

    // 4. Point closed for the next 7 days in Europe/Paris -> 409 pickup_point_unavailable
    mr.set_behavior(FakeLookupBehavior::ReturnConfigured);
    let selected = select_cart_shipping_method_with_pickup(
        &pool,
        &token,
        "mondial_relay",
        "relay",
        Some("FR-066974"),
        Some("FR"),
        Some(t0),
        &carriers,
        &[],
    )
    .await
    .expect("reselect point");
    mr.update_point("FR-066974", |pt| {
        pt.closures = vec![ClosurePeriod {
            from: Date::from_calendar_date(2026, Month::July, 1).unwrap(),
            to: Date::from_calendar_date(2026, Month::July, 10).unwrap(),
        }];
    });
    let err_closed = place_order_for_storefront_with_pickup(
        &pool,
        &place_input(
            token.clone(),
            "closed@example.test",
            selected.cart.grand_total,
        ),
        &payment,
        &carriers,
        None,
        &[],
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions {
            recipient: Some(french_recipient()),
            clock_override: Some(t0 + Duration::minutes(10)),
            expected_point_id: None,
            expected_country_code: None,
        },
    )
    .await
    .unwrap_err();
    match err_closed {
        GelyanError::Conflict { code, .. } => assert_eq!(code, "pickup_point_unavailable"),
        other => panic!("expected 409 pickup_point_unavailable for 7-day closure, got {other:?}"),
    }

    // 5. Point becomes overweight (max_weight_grams lowered below cart weight) -> 409 pickup_point_unavailable
    mr.update_point("FR-066974", |pt| {
        pt.closures.clear();
        pt.max_weight_grams = Some(20_000);
    });
    let selected = select_cart_shipping_method_with_pickup(
        &pool,
        &token,
        "mondial_relay",
        "relay",
        Some("FR-066974"),
        Some("FR"),
        Some(t0),
        &carriers,
        &[],
    )
    .await
    .expect("reselect point for weight check");
    mr.update_point("FR-066974", |pt| {
        pt.max_weight_grams = Some(10); // smaller than demo hoodie weight
    });
    let err_weight = place_order_for_storefront_with_pickup(
        &pool,
        &place_input(
            token.clone(),
            "weight@example.test",
            selected.cart.grand_total,
        ),
        &payment,
        &carriers,
        None,
        &[],
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions {
            recipient: Some(french_recipient()),
            clock_override: Some(t0 + Duration::minutes(15)),
            expected_point_id: None,
            expected_country_code: None,
        },
    )
    .await
    .unwrap_err();
    match err_weight {
        GelyanError::Conflict { code, .. } => assert_eq!(code, "pickup_point_unavailable"),
        other => panic!("expected 409 pickup_point_unavailable for overweight, got {other:?}"),
    }

    // 6. Carrier timeout with snapshot >= 24 h old -> 409 pickup_point_unavailable
    mr.update_point("FR-066974", |pt| pt.max_weight_grams = Some(20_000));
    let selected = select_cart_shipping_method_with_pickup(
        &pool,
        &token,
        "mondial_relay",
        "relay",
        Some("FR-066974"),
        Some("FR"),
        Some(t0),
        &carriers,
        &[],
    )
    .await
    .expect("select for 24h expiry test");
    mr.set_behavior(FakeLookupBehavior::Timeout);

    let err_stale = place_order_for_storefront_with_pickup(
        &pool,
        &place_input(
            token.clone(),
            "stale@example.test",
            selected.cart.grand_total,
        ),
        &payment,
        &carriers,
        None,
        &[],
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions {
            recipient: Some(french_recipient()),
            clock_override: Some(t0 + Duration::hours(24) + Duration::seconds(1)),
            expected_point_id: None,
            expected_country_code: None,
        },
    )
    .await
    .unwrap_err();
    match err_stale {
        GelyanError::Conflict { code, .. } => assert_eq!(code, "pickup_point_unavailable"),
        other => panic!("expected 409 pickup_point_unavailable for >24h timeout, got {other:?}"),
    }

    // 6b. MR-R1: Carrier Misconfigured error fails closed (does NOT fall back to <24h unverified)
    mr.set_behavior(FakeLookupBehavior::ReturnConfigured);
    let selected = select_cart_shipping_method_with_pickup(
        &pool,
        &token,
        "mondial_relay",
        "relay",
        Some("FR-066974"),
        Some("FR"),
        Some(t0),
        &carriers,
        &[],
    )
    .await
    .expect("select for Misconfigured fail-closed test");
    mr.set_behavior(FakeLookupBehavior::Misconfigured);
    let err_misconfigured = place_order_for_storefront_with_pickup(
        &pool,
        &place_input(
            token.clone(),
            "misconf@example.test",
            selected.cart.grand_total,
        ),
        &payment,
        &carriers,
        None,
        &[],
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions {
            recipient: Some(french_recipient()),
            clock_override: Some(t0 + Duration::minutes(5)),
            expected_point_id: None,
            expected_country_code: None,
        },
    )
    .await
    .unwrap_err();
    match err_misconfigured {
        GelyanError::Conflict { code, .. } => assert_eq!(code, "pickup_point_unavailable"),
        other => panic!("expected 409 pickup_point_unavailable on Misconfigured, got {other:?}"),
    }

    // 7. Carrier timeout with fresh snapshot (< 24 h) -> order succeeds with checked_at = None!
    mr.set_behavior(FakeLookupBehavior::ReturnConfigured);
    let selected = select_cart_shipping_method_with_pickup(
        &pool,
        &token,
        "mondial_relay",
        "relay",
        Some("FR-066974"),
        Some("FR"),
        Some(t0),
        &carriers,
        &[],
    )
    .await
    .expect("select for <24h timeout test");
    mr.set_behavior(FakeLookupBehavior::Timeout);

    let unverified_out = place_order_for_storefront_with_pickup(
        &pool,
        &place_input(token, "unverified@example.test", selected.cart.grand_total),
        &payment,
        &carriers,
        None,
        &[],
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions {
            recipient: Some(french_recipient()),
            clock_override: Some(t0 + Duration::hours(23)),
            expected_point_id: None,
            expected_country_code: None,
        },
    )
    .await
    .expect("fresh snapshot < 24h must succeed on carrier timeout");

    let snap = unverified_out
        .pickup_point_snapshot
        .expect("snapshot returned");
    assert_eq!(snap.schema, PICKUP_SNAPSHOT_SCHEMA_V1);
    assert_eq!(snap.point_id, "FR-066974");
    assert!(
        snap.checked_at.is_none(),
        "checked_at must be None when carrier timed out"
    );
    assert_eq!(snap.selected_at, t0);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn belgian_pickup_point_drives_vat_emails_facturx_tracking_and_cart_merge(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    install_test_catalog(&pool).await.expect("demo install");

    let mr = Arc::new(FakePickupCarrier::new());
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![
        Arc::new(StandardShippingCarrier::with_defaults()),
        mr.clone(),
    ];
    let payment = BankTransferProvider::demo();

    let product_id: Uuid = sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
        .bind(DEMO_PRODUCT_SKU)
        .fetch_one(&pool)
        .await
        .unwrap();

    // 1. Enable EU OSS opt-in globally and seed a 21% BE tax rule so Belgian destination genuinely
    //    applies 21% BE VAT (MR-13); also seed a decoy `Corse` 50% rule + stale `region: "Corse"`
    //    on cart shipping_address to prove MR-09 strips stale region on relay selection!
    sqlx::query(
        r#"
        INSERT INTO config_values (scope_type, module_id, path, value_json)
        VALUES ('global', 'core', 'tax.oss_opted_in', 'true'::jsonb)
        "#,
    )
    .execute(&pool)
    .await
    .expect("enable EU OSS opt-in for BE VAT test");

    for (region, rate, priority) in [("", "21.0000", 0_i32), ("Corse", "50.0000", 10_i32)] {
        sqlx::query(
            r#"
            INSERT INTO tax_rules (
                product_tax_class_id, customer_tax_class_id, country_code,
                region_code, postcode_pattern, rate, name, priority, valid_period
            )
            SELECT ptc.id, ctc.id, 'BE', $1, '', $2::numeric, 'BE TVA 21% (test)', $3,
                   tstzrange('2020-01-01T00:00:00Z'::timestamptz, NULL, '[)')
            FROM tax_classes ptc, tax_classes ctc
            WHERE ptc.class_type = 'product' AND ctc.code = 'customer_retail'
            "#,
        )
        .bind(region)
        .bind(rate)
        .bind(priority)
        .execute(&pool)
        .await
        .expect("seed BE tax rule");
    }

    let cart_out = add_cart_item_with_services(
        &pool,
        None,
        None,
        product_id,
        Decimal::ONE,
        json!({}),
        &carriers,
        &[],
    )
    .await
    .unwrap();
    let token = cart_out.cart_token.expect("token");

    sqlx::query(
        r#"UPDATE carts SET shipping_address = '{"country_code":"FR","postcode":"20000","region":"Corse"}'::jsonb WHERE id = $1"#,
    )
    .bind(cart_out.cart.id)
    .execute(&pool)
    .await
    .unwrap();

    let now = utc(2026, Month::July, 1, 14, 0);
    let updated_cart = select_cart_shipping_method_with_pickup(
        &pool,
        &token,
        "mondial_relay",
        "relay",
        Some("BE-001000"),
        Some("BE"),
        Some(now),
        &carriers,
        &[],
    )
    .await
    .expect("select BE pickup point");

    // MR-09: stale region must be stripped when switching destination to the pick-up point
    let stored_region: Option<String> =
        sqlx::query_scalar("SELECT shipping_address ->> 'region' FROM carts WHERE id = $1")
            .bind(cart_out.cart.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        stored_region.is_none(),
        "stale region must be stripped on relay selection, got {stored_region:?}"
    );

    assert_eq!(updated_cart.cart.destination_country, "BE");
    assert_eq!(
        updated_cart.cart.destination_postcode.as_deref(),
        Some("1000")
    );
    assert_eq!(
        updated_cart
            .cart
            .pickup_point_snapshot
            .as_ref()
            .map(|s| s.point_id.as_str()),
        Some("BE-001000")
    );

    let rates_be = quote_cart_shipping_rates(&pool, &token, &carriers)
        .await
        .expect("quote BE");
    assert!(
        rates_be
            .iter()
            .any(|r| r.carrier_code == "mondial_relay" && r.is_pickup_point),
        "Mondial Relay BE rate must be flagged is_pickup_point = true"
    );

    // Register contract terms so order_confirmation email rendering succeeds
    gelyan_core::mail::register_contract_document(
        &pool,
        gelyan_core::mail::ContractDocumentKind::Terms,
        "2026-01",
        "Conditions générales de vente Kopang (test P1.4b).",
    )
    .await
    .expect("register terms");

    // Place order as guest with tracking key so both order_confirmation & guest_tracking_link mails are enqueued
    let out = place_order_for_storefront_with_pickup(
        &pool,
        &place_input(
            token,
            "belgian.relay@example.test",
            updated_cart.cart.grand_total,
        ),
        &payment,
        &carriers,
        None,
        &[],
        &CheckoutAccount {
            customer_id: None,
            tracking_key: Some(AccountTokenKey::new([7; 32])),
            coupon_subject_key: None,
        },
        &PlaceOrderPickupOptions {
            recipient: Some(belgian_recipient()),
            clock_override: Some(now),
            expected_point_id: None,
            expected_country_code: None,
        },
    )
    .await
    .expect("place BE relay order");

    // Verify VAT destination country on order is BE AND 21% BE VAT rate applied (MR-13),
    // shipping address has relay address & E.164 phone
    let (vat_country, shipping_addr, contract_snap, order_snap, tax_breakdown): (
        String,
        serde_json::Value,
        serde_json::Value,
        Option<serde_json::Value>,
        serde_json::Value,
    ) = sqlx::query_as(
        "SELECT vat_destination_country, shipping_address_snapshot, contract_snapshot, pickup_point_snapshot, tax_breakdown_snapshot FROM orders WHERE id = $1",
    )
    .bind(out.order_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        vat_country, "BE",
        "Belgian pick-up point must set VAT destination to BE"
    );
    assert!(
        tax_breakdown
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["rate"].as_str().is_some_and(|r| r.starts_with("21"))),
        "EU OSS Belgian pick-up order must apply 21% Belgian VAT rate; got: {tax_breakdown}"
    );
    assert_eq!(shipping_addr["country_code"], "BE");
    assert_eq!(shipping_addr["company"], "LIBRAIRIE GRAND PLACE");
    assert_eq!(shipping_addr["first_name"], "Lukas");
    assert_eq!(shipping_addr["phone"], "+32470123456");
    assert_eq!(contract_snap["pickup_point"]["point_id"], "BE-001000");
    let parsed_snap: PickupPointSnapshot = serde_json::from_value(order_snap.unwrap()).unwrap();
    assert_eq!(parsed_snap.checked_at, Some(now));

    // Confirm bank transfer -> create shipment -> issue & seal Factur-X invoice!
    let detail = get_admin_order_detail(&pool, out.order_id).await.unwrap();
    assert!(detail.pickup_point_snapshot.is_some());
    confirm_bank_transfer(
        &pool,
        out.order_id,
        &ConfirmBankTransferInput {
            received_amount: detail.grand_total,
            bank_reference: Some("VIR-BE-1".to_owned()),
            received_at: Some(now),
            comment: None,
            admin_id: None,
        },
    )
    .await
    .unwrap();

    create_shipment(
        &pool,
        out.order_id,
        &CreateShipmentInput {
            items: Some(vec![ShipmentItemInput {
                order_item_id: detail.items[0].id,
                qty: Decimal::ONE,
            }]),
            source_code: Some("default".to_owned()),
            carrier_code: Some("mondial_relay".to_owned()),
            method_code: Some("relay".to_owned()),
            mark_as_shipped: true,
            tracks: vec![ShipmentTrackInput {
                carrier_code: "mondial_relay".to_owned(),
                tracking_number: "MRBE998877".to_owned(),
                tracking_url: None,
            }],
            comment: None,
            actor_admin_id: None,
            actor_name: Some("Admin".to_owned()),
        },
    )
    .await
    .unwrap();

    // Verify all 3 transactional emails render the frozen pick-up point name & address
    let outbox_rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, template_id FROM email_outbox WHERE template_id IN ('order_confirmation', 'guest_tracking_link', 'shipment_tracking')",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let catalog = gelyan_core::mail::templates::MailTemplates::new();
    let mail_settings = gelyan_core::mail::settings::MailSettings {
        sender_name: "Kopang".to_owned(),
        sender_email: "commandes@kopang.test".to_owned(),
        reply_to: None,
        locale: "fr-FR".to_owned(),
        transport: "capture".to_owned(),
        links_base_url: "http://localhost:4200".to_owned(),
    };
    let withdrawal_dest = gelyan_core::mail::WithdrawalDestination::Native;
    for expected_template in [
        "order_confirmation",
        "guest_tracking_link",
        "shipment_tracking",
    ] {
        let (email_id, _) = outbox_rows
            .iter()
            .find(|(_, code)| code == expected_template)
            .unwrap_or_else(|| panic!("missing email template {expected_template}"));
        let mut tx = pool.begin().await.unwrap();
        let row = gelyan_core::mail::outbox::load_row_tx(&mut tx, *email_id)
            .await
            .unwrap()
            .expect("outbox row");
        let recipient = gelyan_core::mail::outbox::recipient_of_tx(&mut tx, *email_id)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let prepared = if expected_template == "guest_tracking_link" {
            gelyan_core::mail::account::prepare_account_context(
                &pool,
                &mail_settings,
                &row,
                recipient.as_deref(),
                &AccountTokenKey::new([7; 32]),
            )
            .await
            .expect("prepare account mail context")
        } else {
            gelyan_core::mail::render::prepare_context(
                &pool,
                &mail_settings,
                &row,
                recipient.as_deref(),
                &withdrawal_dest,
            )
            .await
            .expect("prepare mail context")
        };
        let text = catalog
            .render(
                prepared.template,
                gelyan_core::mail::templates::MailTemplateVariant::Text,
                &prepared.ctx,
            )
            .expect("render text");
        let html = catalog
            .render(
                prepared.template,
                gelyan_core::mail::templates::MailTemplateVariant::Html,
                &prepared.ctx,
            )
            .expect("render html");
        assert!(
            text.contains("LIBRAIRIE GRAND PLACE") && text.contains("1000 BRUXELLES"),
            "text email {expected_template} must display frozen pick-up point; got:\n{text}"
        );
        assert!(
            html.contains("LIBRAIRIE GRAND PLACE") && html.contains("1000 BRUXELLES"),
            "html email {expected_template} must display frozen pick-up point; got:\n{html}"
        );
    }

    // Payment confirmation auto-issued the invoice; fetch it and run FacturxRenderHandler to seal PDF/A-3b
    let existing_invoices = gelyan_core::list_order_invoices(&pool, out.order_id)
        .await
        .expect("list order invoices");
    let invoice_id = if let Some(inv) = existing_invoices.first() {
        inv.id
    } else {
        issue_invoice(
            &pool,
            out.order_id,
            &IssueInvoiceInput {
                items: None,
                include_shipping: Some(true),
                notes: None,
                actor_admin_id: None,
                actor_name: Some("Admin".to_owned()),
            },
        )
        .await
        .expect("issue invoice for relay order")
        .id
    };

    let media: Arc<dyn MediaStorage> = Arc::new(InMemoryMediaStorage::default());
    let registry = GelyanBuilder::new().build().unwrap();
    let worker = AsyncWorker::new(pool.clone(), WorkerConfig::default(), &registry).with_handler(
        JOB_TYPE_ACCOUNTING_RENDER_FACTURX_PDF,
        Arc::new(FacturxRenderHandler::new(pool.clone(), media.clone())),
    );
    for _ in 0..5 {
        let _ = worker.process_one().await.expect("worker process_one");
    }
    let pdf = download_pdf(
        &pool,
        media.as_ref(),
        AccountingDocumentKind::Invoice,
        invoice_id,
    )
    .await
    .expect("sealed Factur-X PDF for relay order");
    assert!(pdf.bytes.starts_with(b"%PDF-"), "valid PDF header");
    // MR-06: extract embedded factur-x.xml via lopdf and assert <ram:ShipToTradeParty> carries
    // the frozen pick-up point name (BT-70) and Belgian delivery address!
    let lopdf_doc = lopdf::Document::load_mem(&pdf.bytes).expect("parse sealed PDF");
    let catalog = lopdf_doc.catalog().unwrap();
    let af_ref = catalog.get(b"AF").unwrap().as_array().unwrap()[0]
        .as_reference()
        .unwrap();
    let ef_ref = lopdf_doc
        .get_dictionary(af_ref)
        .unwrap()
        .get(b"EF")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"F")
        .unwrap()
        .as_reference()
        .unwrap();
    let xml_bytes = lopdf_doc
        .get_object(ef_ref)
        .unwrap()
        .as_stream()
        .unwrap()
        .get_plain_content()
        .unwrap();
    let xml_str = String::from_utf8(xml_bytes).expect("utf-8 factur-x.xml");
    assert!(
        xml_str.contains("<ram:ShipToTradeParty><ram:Name>LIBRAIRIE GRAND PLACE</ram:Name>"),
        "Factur-X EN 16931 XML must include BT-70 pick-up point name inside ShipToTradeParty; got:\n{xml_str}"
    );
    assert!(xml_str.contains("<ram:LineOne>12 RUE DU MARCHE AUX HERBES</ram:LineOne>"));
    assert!(xml_str.contains("<ram:PostcodeCode>1000</ram:PostcodeCode>"));
    assert!(xml_str.contains("<ram:CountryID>BE</ram:CountryID>"));

    // 2. Cart merge: guest cart with pick-up point merged at sign-in emits ShippingMethodReset
    let guest_cart = add_cart_item_with_services(
        &pool,
        None,
        None,
        product_id,
        Decimal::ONE,
        json!({}),
        &carriers,
        &[],
    )
    .await
    .unwrap();
    let guest_token = guest_cart.cart_token.expect("guest token");
    select_cart_shipping_method_with_pickup(
        &pool,
        &guest_token,
        "mondial_relay",
        "relay",
        Some("FR-066974"),
        Some("FR"),
        Some(now),
        &carriers,
        &[],
    )
    .await
    .expect("select relay on guest cart");

    let channel_id: Uuid = sqlx::query_scalar("SELECT id FROM channels LIMIT 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    let store_id: Uuid = sqlx::query_scalar("SELECT id FROM stores LIMIT 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    let group_id: Uuid = sqlx::query_scalar("SELECT id FROM customer_groups LIMIT 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    let customer_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO customers (id, channel_id, group_id, email, password_hash, first_name, last_name, email_verified_at)
        VALUES ($1, $2, $3, 'merge.relay@example.test', 'hash', 'Camille', 'Laurent', now())
        "#,
    )
    .bind(customer_id)
    .bind(channel_id)
    .bind(group_id)
    .execute(&pool)
    .await
    .unwrap();

    // Give the customer an existing active cart so merge combines lines and resets shipping
    let cust_cart = add_cart_item_with_services(
        &pool,
        None,
        None,
        product_id,
        Decimal::ONE,
        json!({}),
        &carriers,
        &[],
    )
    .await
    .unwrap();
    sqlx::query("UPDATE carts SET customer_id = $1 WHERE id = $2")
        .bind(customer_id)
        .bind(cust_cart.cart.id)
        .execute(&pool)
        .await
        .unwrap();

    let merge_report = merge_at_sign_in(&pool, customer_id, store_id, Some(&guest_token), &[])
        .await
        .expect("merge guest pickup cart");
    assert!(
        merge_report
            .adjustments
            .iter()
            .any(|a| a.kind == CartAdjustmentKind::ShippingMethodReset),
        "merging a cart with a pick-up snapshot must emit ShippingMethodReset"
    );
}

/// MR-01 + MR-03 regression tests:
/// 1. Concurrent switch from home shipping to pick-up shipping between pre-read and Phase 1
///    is rejected with `409 cart_changed` and creates zero orders (never commits a pick-up order
///    with `pickup_point_snapshot = NULL`).
/// 2. Creating a shipment with an overridden carrier (`colissimo`) on a `mondial_relay` pick-up
///    order succeeds cleanly with `pickup_point_snapshot = None` instead of hitting HTTP 500.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn mr01_toctou_switch_to_pickup_and_mr03_shipment_carrier_override(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    install_test_catalog(&pool).await.expect("demo install");

    let product_id: Uuid = sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
        .bind(DEMO_PRODUCT_SKU)
        .fetch_one(&pool)
        .await
        .unwrap();

    // Carrier wrapper that mutates the cart in DB to `mondial_relay / relay` right when
    // `quote_rates` runs during PlaceOrder's outside-tx resolution — reproducing the exact MR-01 race!
    struct RacingCarrier {
        inner: FakePickupCarrier,
        pool: PgPool,
        cart_id: Uuid,
        armed: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl ShippingCarrier for RacingCarrier {
        fn code(&self) -> &'static str {
            self.inner.code()
        }
        fn title(&self) -> &'static str {
            self.inner.title()
        }
        fn supports_pickup_points(&self) -> bool {
            true
        }
        fn method_supports_pickup_points(&self, method_code: &str) -> bool {
            self.inner.method_supports_pickup_points(method_code)
        }
        async fn quote_rates(
            &self,
            req: &ShippingRateRequest,
        ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
            if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
                let snap = json!({
                    "schema": 1,
                    "carrier_code": "mondial_relay",
                    "method_code": "relay",
                    "point_id": "FR-066974",
                    "name": "TABAC DE LA ROQUETTE",
                    "street_lines": ["42 RUE DE LA ROQUETTE"],
                    "postcode": "75011",
                    "city": "PARIS",
                    "country_code": "FR",
                    "opening_hours": [],
                    "selected_at": "2026-07-01T10:00:00Z",
                    "checked_at": "2026-07-01T10:00:00Z"
                });
                sqlx::query(
                    "UPDATE carts SET shipping_carrier_code = 'mondial_relay', shipping_method_code = 'relay', pickup_point_snapshot = $1 WHERE id = $2",
                )
                .bind(snap)
                .bind(self.cart_id)
                .execute(&self.pool)
                .await
                .unwrap();
            }
            self.inner.quote_rates(req).await
        }
        async fn search_pickup_points(
            &self,
            ch: Uuid,
            st: Uuid,
            q: &PickupPointSearch,
        ) -> Result<Vec<PickupPoint>, GelyanError> {
            self.inner.search_pickup_points(ch, st, q).await
        }
        async fn get_pickup_point(
            &self,
            ch: Uuid,
            st: Uuid,
            m: &str,
            c: &str,
            id: &str,
            w: i64,
        ) -> Result<Option<PickupPoint>, GelyanError> {
            self.inner.get_pickup_point(ch, st, m, c, id, w).await
        }
    }

    let cart_out = add_cart_item_with_services(
        &pool,
        None,
        None,
        product_id,
        Decimal::ONE,
        json!({}),
        &[Arc::new(StandardShippingCarrier::with_defaults())],
        &[],
    )
    .await
    .unwrap();
    let token = cart_out.cart_token.expect("token");

    let std_cart = select_cart_shipping_method(
        &pool,
        &token,
        SHIPPING_STANDARD_CARRIER_CODE,
        METHOD_FLAT_RATE,
        &[Arc::new(StandardShippingCarrier::with_defaults())],
        &[],
    )
    .await
    .unwrap();

    let racing = Arc::new(RacingCarrier {
        inner: FakePickupCarrier::new(),
        pool: pool.clone(),
        cart_id: cart_out.cart.id,
        armed: std::sync::atomic::AtomicBool::new(true),
    });
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![
        Arc::new(StandardShippingCarrier::with_defaults()),
        racing.clone(),
    ];
    let payment = BankTransferProvider::demo();

    // MR-01: must reject concurrent switch into pick-up with 409 cart_changed and create 0 orders
    let race_err = place_order_for_storefront_with_pickup(
        &pool,
        &place_input(
            token.clone(),
            "toctou@example.test",
            std_cart.cart.grand_total,
        ),
        &payment,
        &carriers,
        None,
        &[],
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions::default(),
    )
    .await
    .unwrap_err();
    match race_err {
        GelyanError::Conflict { code, .. } => assert_eq!(code, "cart_changed"),
        other => panic!("expected 409 cart_changed on MR-01 TOCTOU race, got {other:?}"),
    }
    let orders_after_race: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(orders_after_race, 0);

    // MR-03: place a valid relay order, then create a shipment with an overridden carrier (`colissimo`)
    let now = utc(2026, Month::July, 1, 10, 0);
    let selected = select_cart_shipping_method_with_pickup(
        &pool,
        &token,
        "mondial_relay",
        "relay",
        Some("FR-066974"),
        Some("FR"),
        Some(now),
        &carriers,
        &[],
    )
    .await
    .unwrap();
    let order_out = place_order_for_storefront_with_pickup(
        &pool,
        &place_input(token, "override@example.test", selected.cart.grand_total),
        &payment,
        &carriers,
        None,
        &[],
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions {
            recipient: Some(french_recipient()),
            clock_override: Some(now),
            expected_point_id: None,
            expected_country_code: None,
        },
    )
    .await
    .unwrap();
    let detail = get_admin_order_detail(&pool, order_out.order_id)
        .await
        .unwrap();
    confirm_bank_transfer(
        &pool,
        order_out.order_id,
        &ConfirmBankTransferInput {
            received_amount: detail.grand_total,
            bank_reference: Some("VIR-MR03".to_owned()),
            received_at: Some(now),
            comment: None,
            admin_id: None,
        },
    )
    .await
    .unwrap();
    let rerouted = create_shipment(
        &pool,
        order_out.order_id,
        &CreateShipmentInput {
            items: Some(vec![ShipmentItemInput {
                order_item_id: detail.items[0].id,
                qty: Decimal::ONE,
            }]),
            source_code: Some("default".to_owned()),
            carrier_code: Some("colissimo".to_owned()),
            method_code: Some("home".to_owned()),
            mark_as_shipped: true,
            tracks: vec![],
            comment: Some("Rerouted manually".to_owned()),
            actor_admin_id: None,
            actor_name: Some("Admin".to_owned()),
        },
    )
    .await
    .expect("manual carrier override on relay order must succeed cleanly without 500");
    assert_eq!(rerouted.carrier_code, "colissimo");
    assert!(
        rerouted.pickup_point_snapshot.is_none(),
        "rerouted shipment on another carrier must not attach Mondial Relay snapshot"
    );
}

/// Carrier wrapper used by the round-4 review regressions (P14B-004/005): optional one-shot side
/// effects during the PlaceOrder recheck (`get_pickup_point`) or quote (`quote_rates`).
struct ReviewHookCarrier {
    inner: FakePickupCarrier,
    migrator_pool: PgPool,
    cart_id: Uuid,
    product_id: Uuid,
    /// P14B-004: on the next lookup, store a NEW selection (other `selected_at`) then answer `None`.
    reselect_on_lookup: std::sync::atomic::AtomicBool,
    /// P14B-005: on the next quote, add this many grams to the product AFTER quoting.
    bump_weight_after_quote: std::sync::atomic::AtomicI64,
    /// Weight up to which the relay costs 4.40 (5.90 above).
    first_band_grams: i64,
}

#[async_trait]
impl ShippingCarrier for ReviewHookCarrier {
    fn code(&self) -> &'static str {
        self.inner.code()
    }
    fn title(&self) -> &'static str {
        self.inner.title()
    }
    fn supports_pickup_points(&self) -> bool {
        true
    }
    fn method_supports_pickup_points(&self, method_code: &str) -> bool {
        self.inner.method_supports_pickup_points(method_code)
    }
    async fn quote_rates(
        &self,
        req: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        let mut quotes = self.inner.quote_rates(req).await?;
        for q in &mut quotes {
            let price = if req.total_weight_grams <= self.first_band_grams {
                dec("4.40")
            } else {
                dec("5.90")
            };
            q.amount = Money::new(price, req.currency);
        }
        let bump = self
            .bump_weight_after_quote
            .swap(0, std::sync::atomic::Ordering::SeqCst);
        if bump > 0 {
            sqlx::query("UPDATE products SET weight_grams = weight_grams + $1 WHERE id = $2")
                .bind(i32::try_from(bump).unwrap())
                .bind(self.product_id)
                .execute(&self.migrator_pool)
                .await
                .unwrap();
        }
        Ok(quotes)
    }
    async fn get_pickup_point(
        &self,
        ch: Uuid,
        st: Uuid,
        m: &str,
        c: &str,
        id: &str,
        w: i64,
    ) -> Result<Option<PickupPoint>, GelyanError> {
        if self
            .reselect_on_lookup
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            // Second browser tab validated the same point again (new `selected_at`).
            sqlx::query(
                "UPDATE carts SET pickup_point_snapshot = jsonb_set(pickup_point_snapshot, '{selected_at}', '\"2026-07-01T10:30:00Z\"')
                 WHERE id = $1",
            )
            .bind(self.cart_id)
            .execute(&self.migrator_pool)
            .await
            .unwrap();
            return Ok(None);
        }
        self.inner.get_pickup_point(ch, st, m, c, id, w).await
    }
}

async fn place_relay(
    pool: &PgPool,
    token: &str,
    email: &str,
    expected: Money,
    carriers: &[Arc<dyn ShippingCarrier>],
    at: OffsetDateTime,
) -> Result<gelyan_core::PlaceOrderOutput, GelyanError> {
    place_order_for_storefront_with_pickup(
        pool,
        &place_input(token.to_owned(), email, expected),
        &BankTransferProvider::demo(),
        carriers,
        None,
        &[],
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions {
            recipient: Some(french_recipient()),
            clock_override: Some(at),
            expected_point_id: None,
            expected_country_code: None,
        },
    )
    .await
}

fn assert_conflict(err: GelyanError, expected: &str) {
    match err {
        GelyanError::Conflict { code, .. } => assert_eq!(code, expected),
        other => panic!("expected 409 {expected}, got {other:?}"),
    }
}

async fn orders_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM orders")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p14b_review_regressions_refusals_weight_races_and_country(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    install_test_catalog(&pool).await.expect("demo install");
    let product_id: Uuid = sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
        .bind(DEMO_PRODUCT_SKU)
        .fetch_one(&pool)
        .await
        .unwrap();
    let unit_weight: i64 =
        sqlx::query_scalar::<_, i32>("SELECT weight_grams FROM products WHERE id = $1")
            .bind(product_id)
            .fetch_one(&pool)
            .await
            .unwrap()
            .into();
    assert!(unit_weight > 0);
    let t0 = utc(2026, Month::July, 1, 10, 0);

    let new_cart = |carriers: Vec<Arc<dyn ShippingCarrier>>| {
        let pool = pool.clone();
        async move {
            let out = add_cart_item_with_services(
                &pool,
                None,
                None,
                product_id,
                Decimal::ONE,
                json!({}),
                &carriers,
                &[],
            )
            .await
            .unwrap();
            (out.cart_token.expect("token"), out.cart.id)
        }
    };
    let select = |token: String, carriers: Vec<Arc<dyn ShippingCarrier>>| {
        let pool = pool.clone();
        async move {
            select_cart_shipping_method_with_pickup(
                &pool,
                &token,
                "mondial_relay",
                "relay",
                Some("FR-066974"),
                Some("FR"),
                Some(t0),
                &carriers,
                &[],
            )
            .await
        }
    };

    // --- P14B-001: an explicit carrier refusal never uses the < 24 h outage tolerance.
    let mr = Arc::new(FakePickupCarrier::new());
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![
        Arc::new(StandardShippingCarrier::with_defaults()),
        mr.clone(),
    ];
    let (token, cart_id) = new_cart(carriers.clone()).await;
    let selected = select(token.clone(), carriers.clone())
        .await
        .expect("select");
    mr.set_behavior(FakeLookupBehavior::Rejected);
    let err = place_relay(
        &pool,
        &token,
        "refused@example.test",
        selected.cart.grand_total,
        &carriers,
        t0 + Duration::minutes(10),
    )
    .await
    .unwrap_err();
    assert_conflict(err, "pickup_point_unavailable");
    assert_eq!(orders_count(&pool).await, 0);
    let snap: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT pickup_point_snapshot FROM carts WHERE id = $1")
            .bind(cart_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(snap.is_none(), "refusal clears the selection");
    // Witness: a real outage (STAT 99 / timeout) within 24 h still places the order with the badge.
    mr.set_behavior(FakeLookupBehavior::ReturnConfigured);
    let selected = select(token.clone(), carriers.clone())
        .await
        .expect("reselect");
    mr.set_behavior(FakeLookupBehavior::Timeout);
    let order = place_relay(
        &pool,
        &token,
        "outage@example.test",
        selected.cart.grand_total,
        &carriers,
        t0 + Duration::minutes(10),
    )
    .await
    .expect("outage tolerance still applies to a transient incident");
    let checked_at: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT pickup_point_snapshot -> 'checked_at' FROM orders WHERE id = $1",
    )
    .bind(order.order_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(checked_at, Some(serde_json::Value::Null));

    // --- P14B-030: a lookup answered for another country is refused at selection.
    let mr = Arc::new(FakePickupCarrier::new());
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![
        Arc::new(StandardShippingCarrier::with_defaults()),
        mr.clone(),
    ];
    let (token, cart_id) = new_cart(carriers.clone()).await;
    mr.set_behavior(FakeLookupBehavior::ForeignCountry);
    match select(token.clone(), carriers.clone()).await.unwrap_err() {
        GelyanError::Validation { code, .. } => assert_eq!(code, "pickup_point_unavailable"),
        other => panic!("expected 422 pickup_point_unavailable, got {other:?}"),
    }
    let (snap, country): (Option<serde_json::Value>, Option<String>) = sqlx::query_as(
        "SELECT pickup_point_snapshot, shipping_address ->> 'country_code' FROM carts WHERE id = $1",
    )
    .bind(cart_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(snap.is_none());
    assert_ne!(
        country.as_deref(),
        Some("BE"),
        "destination never moves to the foreign country"
    );

    // --- P14B-002: capacity unknown on lookup by id (WSDL has no PoidsMaxi). The weight the
    // carrier accepted is the proof: heavier carts are re-verified and never use the tolerance.
    let hidden = FakePickupCarrier {
        hide_capacity_on_lookup: true,
        ..FakePickupCarrier::new()
    };
    hidden.update_point("FR-066974", |pt| {
        pt.max_weight_grams = Some(unit_weight + 1)
    });
    let mr = Arc::new(hidden);
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![
        Arc::new(StandardShippingCarrier::with_defaults()),
        mr.clone(),
    ];
    let (token, cart_id) = new_cart(carriers.clone()).await;
    select(token.clone(), carriers.clone())
        .await
        .expect("select at 1 item");
    let stored: serde_json::Value =
        sqlx::query_scalar("SELECT pickup_point_snapshot FROM carts WHERE id = $1")
            .bind(cart_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored["checked_weight_grams"], json!(unit_weight));
    assert!(stored.get("max_weight_grams").is_none(), "capacity unknown");
    let item_id: Uuid = sqlx::query_scalar("SELECT id FROM cart_items WHERE cart_id = $1")
        .bind(cart_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let doubled = gelyan_core::update_cart_item_with_services(
        &pool,
        &token,
        item_id,
        Decimal::from(2),
        &carriers,
        &[],
    )
    .await
    .unwrap();
    // Outage: the carrier never confirmed 2 items -> no tolerance.
    mr.set_behavior(FakeLookupBehavior::Timeout);
    let err = place_relay(
        &pool,
        &token,
        "heavier-outage@example.test",
        doubled.cart.grand_total,
        &carriers,
        t0 + Duration::minutes(5),
    )
    .await
    .unwrap_err();
    assert_conflict(err, "pickup_point_unavailable");
    // Carrier up: the lookup carries the new weight and the carrier refuses the point.
    select_cart_shipping_method(&pool, &token, "mondial_relay", "relay", &carriers, &[])
        .await
        .unwrap();
    mr.set_behavior(FakeLookupBehavior::ReturnConfigured);
    sqlx::query("UPDATE products SET weight_grams = weight_grams WHERE id = $1")
        .bind(product_id)
        .execute(&migrator_pool)
        .await
        .unwrap();
    let doubled = gelyan_core::update_cart_item_with_services(
        &pool,
        &token,
        item_id,
        Decimal::ONE,
        &carriers,
        &[],
    )
    .await
    .unwrap();
    let _ = doubled;
    select(token.clone(), carriers.clone())
        .await
        .expect("select again at 1 item");
    let doubled = gelyan_core::update_cart_item_with_services(
        &pool,
        &token,
        item_id,
        Decimal::from(2),
        &carriers,
        &[],
    )
    .await
    .unwrap();
    mr.lookups.lock().unwrap().clear();
    let err = place_relay(
        &pool,
        &token,
        "heavier@example.test",
        doubled.cart.grand_total,
        &carriers,
        t0 + Duration::minutes(5),
    )
    .await
    .unwrap_err();
    assert_conflict(err, "pickup_point_unavailable");
    assert_eq!(*mr.lookups.lock().unwrap(), vec![2 * unit_weight]);
    assert_eq!(
        orders_count(&pool).await,
        1,
        "only the outage witness order exists"
    );

    // --- P14B-009: a known point capacity exceeded by a quantity change deselects the method.
    let mr = Arc::new(FakePickupCarrier::new());
    mr.update_point("FR-066974", |pt| {
        pt.max_weight_grams = Some(unit_weight + 1)
    });
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![
        Arc::new(StandardShippingCarrier::with_defaults()),
        mr.clone(),
    ];
    let (token, cart_id) = new_cart(carriers.clone()).await;
    select(token.clone(), carriers.clone())
        .await
        .expect("select");
    let item_id: Uuid = sqlx::query_scalar("SELECT id FROM cart_items WHERE cart_id = $1")
        .bind(cart_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let heavier = gelyan_core::update_cart_item_with_services(
        &pool,
        &token,
        item_id,
        Decimal::from(2),
        &carriers,
        &[],
    )
    .await
    .unwrap();
    assert!(
        heavier.cart.shipping_method_code.is_none(),
        "relay method reset"
    );
    assert!(
        heavier.cart.pickup_point_snapshot.is_none(),
        "point cleared"
    );
    let (carrier, method): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT shipping_carrier_code, shipping_method_code FROM carts WHERE id = $1",
    )
    .bind(cart_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((carrier, method), (None, None));

    // --- P14B-004: a late recheck failure never erases a newer selection.
    let (token, cart_id) = new_cart(vec![Arc::new(StandardShippingCarrier::with_defaults())]).await;
    let hook = Arc::new(ReviewHookCarrier {
        inner: FakePickupCarrier::new(),
        migrator_pool: migrator_pool.clone(),
        cart_id,
        product_id,
        reselect_on_lookup: std::sync::atomic::AtomicBool::new(false),
        bump_weight_after_quote: std::sync::atomic::AtomicI64::new(0),
        first_band_grams: unit_weight,
    });
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![
        Arc::new(StandardShippingCarrier::with_defaults()),
        hook.clone(),
    ];
    let selected = select(token.clone(), carriers.clone())
        .await
        .expect("select A");
    hook.reselect_on_lookup
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let err = place_relay(
        &pool,
        &token,
        "late@example.test",
        selected.cart.grand_total,
        &carriers,
        t0 + Duration::minutes(5),
    )
    .await
    .unwrap_err();
    assert_conflict(err, "cart_changed");
    let kept: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT pickup_point_snapshot -> 'selected_at' FROM carts WHERE id = $1",
    )
    .bind(cart_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        kept,
        Some(json!("2026-07-01T10:30:00Z")),
        "the newer choice survives"
    );

    // --- P14B-005: a weight change between the quote and the lock never applies a stale rate.
    let orders_before = orders_count(&pool).await;
    hook.bump_weight_after_quote
        .store(200, std::sync::atomic::Ordering::SeqCst);
    let current_total = gelyan_core::get_guest_cart(&pool, Some(&token), None)
        .await
        .unwrap()
        .cart
        .grand_total;
    assert!(current_total.amount > Decimal::ZERO);
    let err = place_relay(
        &pool,
        &token,
        "weight-race@example.test",
        current_total,
        &carriers,
        t0 + Duration::minutes(6),
    )
    .await
    .unwrap_err();
    match &err {
        GelyanError::Conflict { message, .. } => assert!(
            message.contains("weight changed"),
            "the stale quote is detected by the weight guard: {message}"
        ),
        other => panic!("expected cart_changed, got {other:?}"),
    }
    assert_conflict(err, "cart_changed");
    assert_eq!(orders_count(&pool).await, orders_before);
    // Next attempt quotes the new weight band (5.90 instead of 4.40): the old total is refused…
    let recalculated = match place_relay(
        &pool,
        &token,
        "weight-race@example.test",
        current_total,
        &carriers,
        t0 + Duration::minutes(7),
    )
    .await
    .unwrap_err()
    {
        GelyanError::ConflictDetail {
            code, extensions, ..
        } => {
            assert_eq!(code, "price_changed");
            dec(extensions["recalculated_grand_total"].as_str().unwrap())
        }
        other => panic!("expected price_changed with the new rate, got {other:?}"),
    };
    assert!(
        recalculated > current_total.amount,
        "the heavier band costs more"
    );
    // …and the recalculated total is accepted with the 5.90 rate.
    let new_total = Money::new(recalculated, current_total.currency);
    let order = place_relay(
        &pool,
        &token,
        "weight-race@example.test",
        new_total,
        &carriers,
        t0 + Duration::minutes(8),
    )
    .await
    .expect("order with the fresh rate");
    let shipping: Decimal =
        sqlx::query_scalar("SELECT shipping_incl_tax FROM orders WHERE id = $1")
            .bind(order.order_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(shipping, dec("5.90"));

    // --- P14B-008: the order is only placed for the point the buyer saw confirmed.
    let mr = Arc::new(FakePickupCarrier::new());
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![
        Arc::new(StandardShippingCarrier::with_defaults()),
        mr.clone(),
    ];
    let (token, cart_id) = new_cart(carriers.clone()).await;
    let selected = select(token.clone(), carriers.clone())
        .await
        .expect("select");
    let orders_before = orders_count(&pool).await;
    let place_expecting = |expected_point: &'static str, expected_country: Option<&'static str>| {
        let pool = pool.clone();
        let token = token.clone();
        let carriers = carriers.clone();
        let total = selected.cart.grand_total;
        async move {
            place_order_for_storefront_with_pickup(
                &pool,
                &place_input(token, "expected-point@example.test", total),
                &BankTransferProvider::demo(),
                &carriers,
                // Like the storefront: the screen sends the carrier and method it displays.
                Some(("mondial_relay", "relay")),
                &[],
                &CheckoutAccount::default(),
                &PlaceOrderPickupOptions {
                    recipient: Some(french_recipient()),
                    clock_override: Some(t0 + Duration::minutes(5)),
                    expected_point_id: Some(expected_point.to_owned()),
                    expected_country_code: expected_country.map(str::to_owned),
                },
            )
            .await
        }
    };
    let err = place_expecting("FR-000001", None).await.unwrap_err();
    assert_conflict(err, "cart_changed");
    assert_eq!(
        orders_count(&pool).await,
        orders_before,
        "no order for a stale screen"
    );
    let kept: Option<String> =
        sqlx::query_scalar("SELECT pickup_point_snapshot ->> 'point_id' FROM carts WHERE id = $1")
            .bind(cart_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        kept.as_deref(),
        Some("FR-066974"),
        "the cart selection is left untouched"
    );
    // Counter-review of P14B-008: same point id, but another country or another mode selected in a
    // second tab. The older screen gets 409 and the newest selection is kept byte for byte.
    let cart_snapshot = |pool: PgPool| async move {
        sqlx::query_as::<_, (Option<String>, Option<serde_json::Value>)>(
            "SELECT shipping_method_code, pickup_point_snapshot FROM carts WHERE id = $1",
        )
        .bind(cart_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before_country = cart_snapshot(pool.clone()).await;
    let err = place_expecting("FR-066974", Some("BE")).await.unwrap_err();
    assert_conflict(err, "cart_changed");
    assert_eq!(cart_snapshot(pool.clone()).await, before_country);

    sqlx::query(
        "UPDATE carts SET shipping_method_code = 'relay_xl', \
         pickup_point_snapshot = jsonb_set(pickup_point_snapshot, '{method_code}', '\"relay_xl\"') \
         WHERE id = $1",
    )
    .bind(cart_id)
    .execute(&pool)
    .await
    .expect("simulate a relay_xl selection of the same point in a second tab");
    let second_tab = cart_snapshot(pool.clone()).await;
    let err = place_expecting("FR-066974", Some("FR")).await.unwrap_err();
    assert_conflict(err, "cart_changed");
    assert_eq!(
        cart_snapshot(pool.clone()).await,
        second_tab,
        "the second tab's selection survives the older screen"
    );
    assert_eq!(orders_count(&pool).await, orders_before);
    sqlx::query(
        "UPDATE carts SET shipping_method_code = 'relay', \
         pickup_point_snapshot = jsonb_set(pickup_point_snapshot, '{method_code}', '\"relay\"') \
         WHERE id = $1",
    )
    .bind(cart_id)
    .execute(&pool)
    .await
    .expect("back to the relay selection");

    let order = place_expecting("FR-066974", Some("FR"))
        .await
        .expect("matching point places the order");
    let ordered: Option<String> =
        sqlx::query_scalar("SELECT pickup_point_snapshot ->> 'point_id' FROM orders WHERE id = $1")
            .bind(order.order_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(ordered.as_deref(), Some("FR-066974"));

    // --- P14B-019: a payment start failure after the commit returns the frozen point, as stored
    // on the order (re-verified address), so the retry screen never contradicts the order.
    let mr = Arc::new(FakePickupCarrier::new());
    let carriers: Vec<Arc<dyn ShippingCarrier>> = vec![
        Arc::new(StandardShippingCarrier::with_defaults()),
        mr.clone(),
    ];
    let (token, _cart_id) = new_cart(carriers.clone()).await;
    let selected = select(token.clone(), carriers.clone())
        .await
        .expect("select");
    mr.update_point("FR-066974", |pt| {
        pt.street_lines = vec!["2 rue déplacée".to_owned()];
    });
    let err = place_order_for_storefront_with_pickup(
        &pool,
        &place_input(token, "psp-down@example.test", selected.cart.grand_total),
        &FailingPsp,
        &carriers,
        None,
        &[],
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions {
            recipient: Some(french_recipient()),
            clock_override: Some(t0 + Duration::minutes(5)),
            expected_point_id: Some("FR-066974".to_owned()),
            expected_country_code: None,
        },
    )
    .await
    .unwrap_err();
    let GelyanError::PaymentInitiationRetryable {
        code, extensions, ..
    } = err
    else {
        panic!("expected payment_initiation_failed, got {err:?}");
    };
    assert_eq!(code, "payment_initiation_failed");
    let point = &extensions["pickup_point"];
    assert_eq!(point["point_id"], json!("FR-066974"));
    assert_eq!(point["street_lines"], json!(["2 rue déplacée"]));
    assert!(point.get("selected_at").is_none(), "public fields only");
    let order_id = Uuid::parse_str(extensions["order_id"].as_str().unwrap()).unwrap();
    let stored: serde_json::Value = sqlx::query_scalar(
        "SELECT pickup_point_snapshot -> 'street_lines' FROM orders WHERE id = $1",
    )
    .bind(order_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        &stored, &point["street_lines"],
        "same point as the stored order"
    );
}

struct FailingPsp;

#[async_trait]
impl gelyan_ext::PaymentProvider for FailingPsp {
    fn code(&self) -> &'static str {
        "bank_transfer"
    }
    fn title(&self) -> &str {
        "Simulated PSP outage"
    }
    fn is_enabled(&self) -> bool {
        true
    }
    fn order_expiration_seconds(&self) -> i64 {
        7 * 86_400
    }
    async fn initiate_payment(
        &self,
        _ctx: &gelyan_ext::PaymentInitiationContext,
    ) -> Result<gelyan_ext::PaymentInitiationResult, GelyanError> {
        Err(GelyanError::ServiceUnavailable {
            message: "simulated upstream PSP timeout".to_owned(),
        })
    }
}
