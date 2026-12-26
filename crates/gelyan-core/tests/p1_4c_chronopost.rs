#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint P1.4c database tests under `gelyan_app`, with a fixed clock: two pick-up carriers active
//! at once, both using the point id `000101`. The shared flow must never mix them, and the frozen
//! Chronopost point must reach the order, the contract, the shipment, the e-mails and Factur-X.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use gelyan_core::accounting::facturx::{FacturxRenderHandler, download_pdf};
use gelyan_core::accounts::AccountTokenKey;
use gelyan_core::orders::{CheckoutAccount, PlaceOrderPickupOptions};
use gelyan_core::pickup::PickupRecipientInput;
use gelyan_core::{
    AsyncWorker, CartWithToken, ConfirmBankTransferInput, CreateShipmentInput, DEMO_PRODUCT_SKU,
    JOB_TYPE_ACCOUNTING_RENDER_FACTURX_PDF, PlaceOrderInput, PlaceOrderOutput, ShipmentItemInput,
    ShipmentTrackInput, WorkerConfig, add_cart_item_with_services, confirm_bank_transfer,
    create_shipment, get_admin_order_detail, install_test_catalog,
    place_order_for_storefront_with_pickup, select_cart_shipping_method,
    select_cart_shipping_method_with_pickup,
};
use gelyan_ext::{
    AccountingDocumentKind, CarrierErrorCategory, GelyanBuilder, MediaStorage, OpeningDay,
    OpeningSlot, PickupPoint, PickupPointKind, PickupPointSearch, ShippingCarrier,
    ShippingRateQuote, ShippingRateRequest, carrier_error,
};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_shipping_standard::StandardShippingCarrier;
use gelyan_types::{Address, GelyanError, Money};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::PgPool;
use time::macros::{datetime, time};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

const POINT: &str = "000101";
const T0: OffsetDateTime = datetime!(2026-07-01 10:00 UTC);

#[derive(Clone, Copy)]
enum Lookup {
    Found,
    Gone,
    Outage,
    Refused,
}

/// Pick-up carrier parameterised by its identity only: the shared code must need nothing more.
struct Relay {
    code: &'static str,
    method: &'static str,
    point_name: &'static str,
    price: Decimal,
    lookup: Mutex<Lookup>,
}

impl Relay {
    fn new(
        code: &'static str,
        method: &'static str,
        point_name: &'static str,
        cents: i64,
    ) -> Arc<Self> {
        Arc::new(Self {
            code,
            method,
            point_name,
            price: Decimal::new(cents, 2),
            lookup: Mutex::new(Lookup::Found),
        })
    }

    fn answer(&self, lookup: Lookup) {
        *self.lookup.lock().unwrap() = lookup;
    }

    fn point(&self) -> PickupPoint {
        PickupPoint {
            carrier_code: self.code.to_owned(),
            method_code: self.method.to_owned(),
            id: POINT.to_owned(),
            name: self.point_name.to_owned(),
            street_lines: vec!["21 RUE OBERKAMPF".to_owned()],
            postcode: "75011".to_owned(),
            city: "PARIS".to_owned(),
            country_code: "FR".to_owned(),
            latitude: None,
            longitude: None,
            distance_meters: None,
            opening_hours: vec![OpeningDay {
                weekday: 1,
                slots: vec![OpeningSlot {
                    opens: time!(9:00),
                    closes: time!(19:00),
                }],
            }],
            closures: vec![],
            max_weight_grams: Some(20_000),
            point_kind: PickupPointKind::Shop,
            wheelchair_accessible: None,
        }
    }
}

#[async_trait]
impl ShippingCarrier for Relay {
    fn code(&self) -> &'static str {
        self.code
    }

    fn title(&self) -> &'static str {
        self.code
    }

    fn supports_pickup_points(&self) -> bool {
        true
    }

    fn method_supports_pickup_points(&self, method_code: &str) -> bool {
        method_code == self.method
    }

    async fn quote_rates(
        &self,
        req: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        Ok(vec![ShippingRateQuote {
            carrier_code: self.code.to_owned(),
            carrier_title: self.code.to_owned(),
            method_code: self.method.to_owned(),
            method_title: self.point_name.to_owned(),
            amount: Money::new(self.price, req.currency),
            price_tax_included: true,
            estimated_days_min: None,
            estimated_days_max: None,
            description: None,
            is_pickup_point: true,
            pickup_countries: Vec::new(),
        }])
    }

    async fn search_pickup_points(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
        _query: &PickupPointSearch,
    ) -> Result<Vec<PickupPoint>, GelyanError> {
        Ok(vec![self.point()])
    }

    async fn get_pickup_point(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
        _method_code: &str,
        _country_code: &str,
        point_id: &str,
        _total_weight_grams: i64,
    ) -> Result<Option<PickupPoint>, GelyanError> {
        match *self.lookup.lock().unwrap() {
            Lookup::Found => Ok(Some(self.point()).filter(|p| p.id == point_id)),
            Lookup::Gone => Ok(None),
            Lookup::Outage => Err(carrier_error(CarrierErrorCategory::Unavailable)),
            Lookup::Refused => Err(carrier_error(CarrierErrorCategory::Misconfigured)),
        }
    }
}

#[derive(Default)]
struct MemoryStorage(Mutex<HashMap<String, Vec<u8>>>);

#[async_trait]
impl MediaStorage for MemoryStorage {
    async fn put(&self, key: &str, data: Vec<u8>, _content_type: &str) -> Result<(), GelyanError> {
        self.0.lock().unwrap().insert(key.to_owned(), data);
        Ok(())
    }
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, GelyanError> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    async fn delete(&self, key: &str) -> Result<(), GelyanError> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

struct Shop {
    pool: PgPool,
    product_id: Uuid,
    chronopost: Arc<Relay>,
    carriers: Vec<Arc<dyn ShippingCarrier>>,
}

impl Shop {
    async fn open(migrator_pool: &PgPool) -> Self {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .after_connect(|conn, _| {
                Box::pin(async move {
                    sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                    Ok(())
                })
            })
            .connect_with((*migrator_pool.connect_options()).clone())
            .await
            .unwrap();
        install_test_catalog(&pool).await.unwrap();
        let product_id = sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
            .bind(DEMO_PRODUCT_SKU)
            .fetch_one(&pool)
            .await
            .unwrap();
        let mondial_relay = Relay::new("mondial_relay", "relay", "LIBRAIRIE VOLTAIRE", 490);
        let chronopost = Relay::new("chronopost", "pickup", "EPICERIE PICKUP", 690);
        Self {
            pool,
            product_id,
            chronopost: chronopost.clone(),
            carriers: vec![
                Arc::new(StandardShippingCarrier::with_defaults()),
                mondial_relay,
                chronopost,
            ],
        }
    }

    async fn cart(&self) -> String {
        add_cart_item_with_services(
            &self.pool,
            None,
            None,
            self.product_id,
            Decimal::ONE,
            json!({}),
            &self.carriers,
            &[],
        )
        .await
        .unwrap()
        .cart_token
        .unwrap()
    }

    async fn select(&self, token: &str, carrier: &str, method: &str) -> CartWithToken {
        select_cart_shipping_method_with_pickup(
            &self.pool,
            token,
            carrier,
            method,
            Some(POINT),
            Some("FR"),
            Some(T0),
            &self.carriers,
            &[],
        )
        .await
        .unwrap()
    }

    async fn place(
        &self,
        token: &str,
        total: Money,
        at: OffsetDateTime,
    ) -> Result<PlaceOrderOutput, GelyanError> {
        let address = Address {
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
        };
        place_order_for_storefront_with_pickup(
            &self.pool,
            &PlaceOrderInput {
                pricing_revision: None,
                cart_token: token.to_owned(),
                customer_email: "relais@example.test".to_owned(),
                customer_first_name: "Camille".to_owned(),
                customer_last_name: "Laurent".to_owned(),
                billing_address: address.clone(),
                shipping_address: Some(address),
                buyer_company_name: None,
                buyer_siren: None,
                buyer_vat_number: None,
                payment_provider_code: "bank_transfer".to_owned(),
                terms_accepted: true,
                terms_version: "2026-01".to_owned(),
                expected_grand_total: total,
            },
            &BankTransferProvider::demo(),
            &self.carriers,
            None,
            &[],
            &CheckoutAccount {
                customer_id: None,
                tracking_key: Some(AccountTokenKey::new([7; 32])),
                coupon_subject_key: None,
            },
            &PlaceOrderPickupOptions {
                recipient: Some(PickupRecipientInput {
                    first_name: "Camille".to_owned(),
                    last_name: "Laurent".to_owned(),
                    phone: "06 12 34 56 78".to_owned(),
                }),
                clock_override: Some(at),
                expected_point_id: None,
                expected_country_code: None,
            },
        )
        .await
    }

    async fn snapshot_of(&self, table: &str, id: Uuid) -> Value {
        // `table` is a literal of this file.
        sqlx::query_scalar::<_, Option<Value>>(sqlx::AssertSqlSafe(format!(
            "SELECT pickup_point_snapshot FROM {table} WHERE id = $1"
        )))
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .unwrap()
        .unwrap_or(Value::Null)
    }
}

fn carrier_and_name(snapshot: &Value) -> (&str, &str, &str) {
    (
        snapshot["carrier_code"].as_str().unwrap_or(""),
        snapshot["method_code"].as_str().unwrap_or(""),
        snapshot["name"].as_str().unwrap_or(""),
    )
}

const CHRONOPOST_POINT: (&str, &str, &str) = ("chronopost", "pickup", "EPICERIE PICKUP");

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn r2_same_point_id_at_two_carriers_never_mixes(migrator_pool: PgPool) {
    let shop = Shop::open(&migrator_pool).await;
    let token = shop.cart().await;

    let mr = shop.select(&token, "mondial_relay", "relay").await;
    assert_eq!(
        carrier_and_name(&shop.snapshot_of("carts", mr.cart.id).await),
        ("mondial_relay", "relay", "LIBRAIRIE VOLTAIRE")
    );

    // Back and forth without a point, then with it.
    for (carrier, method) in [("chronopost", "pickup"), ("mondial_relay", "relay")] {
        let bare =
            select_cart_shipping_method(&shop.pool, &token, carrier, method, &shop.carriers, &[])
                .await
                .unwrap();
        assert!(bare.cart.pickup_point_snapshot.is_none());
        assert!(shop.snapshot_of("carts", mr.cart.id).await.is_null());
    }
    let chr = shop.select(&token, "chronopost", "pickup").await;
    assert_eq!(
        carrier_and_name(&shop.snapshot_of("carts", mr.cart.id).await),
        CHRONOPOST_POINT
    );
    assert_ne!(chr.cart.grand_total, mr.cart.grand_total, "its own price");

    // Switching directly, point to point, replaces the whole snapshot too.
    shop.select(&token, "mondial_relay", "relay").await;
    let chr = shop.select(&token, "chronopost", "pickup").await;
    let order = shop
        .place(&token, chr.cart.grand_total, T0)
        .await
        .expect("place");
    assert_eq!(
        carrier_and_name(&shop.snapshot_of("orders", order.order_id).await),
        CHRONOPOST_POINT
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn r2_24h_tolerance_is_for_outages_only(migrator_pool: PgPool) {
    let shop = Shop::open(&migrator_pool).await;

    // Removed point or refused account: no tolerance, even one minute after the selection.
    for refusal in [Lookup::Gone, Lookup::Refused] {
        shop.chronopost.answer(Lookup::Found);
        let token = shop.cart().await;
        let cart = shop.select(&token, "chronopost", "pickup").await.cart;
        shop.chronopost.answer(refusal);
        let err = shop
            .place(&token, cart.grand_total, T0 + Duration::MINUTE)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, GelyanError::Conflict { code, .. } if code == "pickup_point_unavailable"),
            "{err:?}"
        );
        assert!(shop.snapshot_of("carts", cart.id).await.is_null());
    }

    // Outage: accepted until 24 h with an unverified point, refused from 24 h on.
    for (age, accepted) in [
        (Duration::DAY - Duration::SECOND, true),
        (Duration::DAY, false),
    ] {
        shop.chronopost.answer(Lookup::Found);
        let token = shop.cart().await;
        let cart = shop.select(&token, "chronopost", "pickup").await.cart;
        shop.chronopost.answer(Lookup::Outage);
        let placed = shop.place(&token, cart.grand_total, T0 + age).await;
        assert_eq!(placed.is_ok(), accepted, "after {age}");
        if let Ok(order) = placed {
            let snapshot = shop.snapshot_of("orders", order.order_id).await;
            assert_eq!(carrier_and_name(&snapshot), CHRONOPOST_POINT);
            assert!(snapshot["checked_at"].is_null(), "« point non revérifié »");
        }
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn r2_frozen_point_reaches_contract_shipment_emails_and_facturx(migrator_pool: PgPool) {
    let shop = Shop::open(&migrator_pool).await;
    let pool = &shop.pool;
    gelyan_core::mail::register_contract_document(
        pool,
        gelyan_core::mail::ContractDocumentKind::Terms,
        "2026-01",
        "Conditions générales de vente Kopang (test P1.4c).",
    )
    .await
    .unwrap();

    let token = shop.cart().await;
    let cart = shop.select(&token, "chronopost", "pickup").await.cart;
    let order_id = shop
        .place(&token, cart.grand_total, T0)
        .await
        .unwrap()
        .order_id;
    // The carrier may forget the point afterwards: everything below reads the snapshot.
    shop.chronopost.answer(Lookup::Gone);

    let (contract, shipping): (Value, Value) = sqlx::query_as(
        "SELECT contract_snapshot, shipping_address_snapshot FROM orders WHERE id = $1",
    )
    .bind(order_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        carrier_and_name(&contract["pickup_point"]),
        CHRONOPOST_POINT
    );
    assert_eq!(shipping["company"], "EPICERIE PICKUP");
    assert_eq!(shipping["phone"], "+33612345678");

    let detail = get_admin_order_detail(pool, order_id).await.unwrap();
    confirm_bank_transfer(
        pool,
        order_id,
        &ConfirmBankTransferInput {
            received_amount: detail.grand_total,
            bank_reference: Some("VIR-CHR-1".to_owned()),
            received_at: Some(T0),
            comment: None,
            admin_id: None,
        },
    )
    .await
    .unwrap();
    create_shipment(
        pool,
        order_id,
        &CreateShipmentInput {
            items: Some(vec![ShipmentItemInput {
                order_item_id: detail.items[0].id,
                qty: Decimal::ONE,
            }]),
            source_code: Some("default".to_owned()),
            carrier_code: None,
            method_code: None,
            mark_as_shipped: true,
            tracks: vec![ShipmentTrackInput {
                carrier_code: "chronopost".to_owned(),
                tracking_number: "XX000000000FR".to_owned(),
                tracking_url: None,
            }],
            comment: None,
            actor_admin_id: None,
            actor_name: Some("Admin".to_owned()),
        },
    )
    .await
    .unwrap();
    let shipment_id: Uuid = sqlx::query_scalar("SELECT id FROM shipments WHERE order_id = $1")
        .bind(order_id)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(
        carrier_and_name(&shop.snapshot_of("shipments", shipment_id).await),
        CHRONOPOST_POINT
    );

    // E-mails.
    let catalog = gelyan_core::mail::templates::MailTemplates::new();
    let settings = gelyan_core::mail::settings::MailSettings {
        sender_name: "Kopang".to_owned(),
        sender_email: "commandes@kopang.test".to_owned(),
        reply_to: None,
        locale: "fr-FR".to_owned(),
        transport: "capture".to_owned(),
        links_base_url: "http://localhost:4200".to_owned(),
    };
    for template in ["order_confirmation", "shipment_tracking"] {
        let email_id: Uuid =
            sqlx::query_scalar("SELECT id FROM email_outbox WHERE template_id = $1")
                .bind(template)
                .fetch_one(pool)
                .await
                .unwrap();
        let mut tx = pool.begin().await.unwrap();
        let row = gelyan_core::mail::outbox::load_row_tx(&mut tx, email_id)
            .await
            .unwrap()
            .unwrap();
        let recipient = gelyan_core::mail::outbox::recipient_of_tx(&mut tx, email_id)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let prepared = gelyan_core::mail::render::prepare_context(
            pool,
            &settings,
            &row,
            recipient.as_deref(),
            &gelyan_core::mail::WithdrawalDestination::Native,
        )
        .await
        .unwrap();
        let text = catalog
            .render(
                prepared.template,
                gelyan_core::mail::templates::MailTemplateVariant::Text,
                &prepared.ctx,
            )
            .unwrap();
        assert!(
            text.contains("EPICERIE PICKUP") && text.contains("75011 PARIS"),
            "{template}:\n{text}"
        );
    }

    // Sealed invoice: the point is the Factur-X delivery party (BT-70).
    let invoice_id = gelyan_core::list_order_invoices(pool, order_id)
        .await
        .unwrap()[0]
        .id;
    let media: Arc<dyn MediaStorage> = Arc::new(MemoryStorage::default());
    let worker = AsyncWorker::new(
        pool.clone(),
        WorkerConfig::default(),
        &GelyanBuilder::new().build().unwrap(),
    )
    .with_handler(
        JOB_TYPE_ACCOUNTING_RENDER_FACTURX_PDF,
        Arc::new(FacturxRenderHandler::new(pool.clone(), media.clone())),
    );
    for _ in 0..5 {
        worker.process_one().await.unwrap();
    }
    let pdf = download_pdf(
        pool,
        media.as_ref(),
        AccountingDocumentKind::Invoice,
        invoice_id,
    )
    .await
    .expect("sealed PDF");
    let xml = lopdf::Document::load_mem(&pdf.bytes)
        .unwrap()
        .objects
        .values()
        .filter_map(|object| object.as_stream().ok())
        .filter_map(|stream| stream.get_plain_content().ok())
        .filter_map(|bytes| String::from_utf8(bytes).ok())
        .find(|text| text.contains("CrossIndustryInvoice"))
        .expect("embedded factur-x.xml");
    assert!(xml.contains("<ram:ShipToTradeParty><ram:Name>EPICERIE PICKUP</ram:Name>"));
    assert!(xml.contains("<ram:PostcodeCode>75011</ram:PostcodeCode>"));
}
