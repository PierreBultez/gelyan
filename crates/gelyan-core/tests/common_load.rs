//! Common load of P1.4e and P1.4i (review P14I-025): ordinary checkouts and price updates, with
//! no announced reduction, measured with the same file on both versions. It calls the core cart
//! and order services directly, without HTTP and without the storefront catch-up, and writes the
//! price updates in SQL as the schema owner (review P14I-052). Ignored by
//! default and run on demand:
//!
//! ```text
//! cargo test --release -p gelyan-core --test common_load -- --ignored --nocapture --test-threads=1
//! ```
//!
//! The file also compiles on the merge of P1.4e (`70af8de`) and on `master` before P1.4i
//! (`ac50639`, after P1.4h): run there, the one line marked `P1.4i only` is
//! removed (that version has no pricing revision). Each run prints one `BENCH common_load …` line
//! per round, copied into `docs/specs/cart-announced-reductions-implementation.md` §6.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use gelyan_core::orders::{CheckoutAccount, place_order_for_storefront};
use gelyan_core::promotions::CouponSubjectKey;
use gelyan_core::{
    PlaceOrderInput, add_cart_item_for_customer, seed_baseline,
    select_cart_shipping_method_with_pickup_for_customer, update_cart_destination_with_services,
};
use gelyan_ext::{ShippingCarrier, ShippingRateQuote, ShippingRateRequest};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{Address, GelyanError, Money};
use rust_decimal::Decimal;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

/// Products of the catalogue.
const PRODUCTS: u32 = 1_000;
/// Transactions of one round: 60 checkouts and 40 price edits.
const TRANSACTIONS: usize = 100;
const WORKERS: u32 = 8;
/// Rounds measured after one warm-up round.
const ROUNDS: u32 = 3;

struct FlatCarrier;

#[async_trait]
impl ShippingCarrier for FlatCarrier {
    fn code(&self) -> &'static str {
        "flat_test"
    }

    fn title(&self) -> &'static str {
        "Livraison"
    }

    async fn quote_rates(
        &self,
        req: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        Ok(vec![ShippingRateQuote {
            carrier_code: "flat_test".to_owned(),
            method_code: "standard".to_owned(),
            carrier_title: "Livraison".to_owned(),
            method_title: "Standard".to_owned(),
            description: None,
            amount: Money::new(Decimal::new(5, 0), req.currency),
            price_tax_included: true,
            estimated_days_min: None,
            estimated_days_max: None,
            is_pickup_point: false,
            pickup_countries: Vec::new(),
        }])
    }
}

/// Runs `statement` as the schema owner. On P1.4i the channel guard is taken first, as every
/// catalogue write does there; P1.4e has no guard.
async fn owner_sql(owner: &PgPool, statement: &str) {
    let guarded = format!(
        "BEGIN;
         DO $guard$ BEGIN
             IF to_regprocedure('cart_offer_take_guard(uuid[])') IS NOT NULL THEN
                 PERFORM cart_offer_take_guard(NULL::uuid[]);
             END IF;
         END $guard$;
         {statement};
         COMMIT;"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(guarded))
        .execute(owner)
        .await
        .unwrap_or_else(|err| panic!("{err}\n{statement}"));
}

struct Summary {
    p50: Duration,
    p95: Duration,
    max: Duration,
}

fn summary(samples: &[Duration]) -> Summary {
    let mut sorted = samples.to_vec();
    sorted.sort();
    let at = |q: usize| sorted[(sorted.len() * q).div_ceil(100).saturating_sub(1)];
    Summary {
        p50: at(50),
        p95: at(95),
        max: sorted.last().copied().unwrap_or_default(),
    }
}

fn ms(d: Duration) -> String {
    format!("{:.1}", d.as_secs_f64() * 1_000.0)
}

fn tenths(value: u128) -> String {
    format!("{}.{}", value / 10, value % 10)
}

struct Shop {
    owner: PgPool,
    app: PgPool,
    channel: Uuid,
    carriers: Vec<Arc<dyn ShippingCarrier>>,
}

impl Shop {
    async fn open(owner: PgPool) -> Self {
        seed_baseline(&owner).await.expect("seed");
        let app = PgPoolOptions::new()
            .max_connections(WORKERS * 2)
            .after_connect(|conn, _meta| {
                Box::pin(async move {
                    sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                    Ok(())
                })
            })
            .connect_with((*owner.connect_options()).clone())
            .await
            .expect("gelyan_app pool");
        let channel: Uuid =
            sqlx::query_scalar("SELECT id FROM channels ORDER BY created_at LIMIT 1")
                .fetch_one(&owner)
                .await
                .expect("channel");
        owner_sql(
            &owner,
            &format!(
                "CREATE TEMP TABLE load_products ON COMMIT DROP AS
                     SELECT uuidv7() AS id, 'L-' || lpad(g::text, 4, '0') AS sku
                     FROM generate_series(1, {PRODUCTS}) AS g;
                 INSERT INTO products (id, sku, product_type, attribute_set_id, status,
                                       tax_class_id, weight_grams, attributes)
                 SELECT id, sku, 'simple', (SELECT id FROM attribute_sets LIMIT 1), 'active',
                        (SELECT id FROM tax_classes WHERE code = 'product_standard'), 500, '{{}}'
                 FROM load_products;
                 INSERT INTO product_translations (product_id, store_id, name, slug,
                                                   short_description)
                 SELECT b.id, s.id, 'Produit ' || b.sku, lower(b.sku), ''
                 FROM load_products b JOIN stores s ON s.channel_id = '{channel}';
                 INSERT INTO product_channels (product_id, channel_id)
                 SELECT id, '{channel}' FROM load_products;
                 INSERT INTO product_prices (product_id, channel_id, currency_code, price,
                                             tax_included)
                 SELECT id, '{channel}', 'EUR', 100, TRUE FROM load_products;
                 INSERT INTO inventory_items (product_id, source_code, quantity)
                 SELECT id, 'default', 100000 FROM load_products"
            ),
        )
        .await;
        Self {
            owner,
            app,
            channel,
            carriers: vec![Arc::new(FlatCarrier)],
        }
    }

    async fn product(&self, sku: &str) -> Uuid {
        sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
            .bind(sku)
            .fetch_one(&self.owner)
            .await
            .expect("product")
    }

    async fn price(&self, product: Uuid) -> Decimal {
        sqlx::query_scalar(
            "SELECT price FROM product_prices WHERE product_id = $1 AND channel_id = $2",
        )
        .bind(product)
        .bind(self.channel)
        .fetch_one(&self.owner)
        .await
        .expect("price")
    }

    /// One guest checkout of one unit, as the storefront runs it: add, address, method, order.
    async fn checkout(&self, product: Uuid) -> Result<(), GelyanError> {
        let added = add_cart_item_for_customer(
            &self.app,
            None,
            None,
            product,
            Decimal::ONE,
            serde_json::json!({}),
            None,
            &self.carriers,
            &[],
        )
        .await?;
        let token = added.cart_token.expect("cart token");
        update_cart_destination_with_services(
            &self.app,
            Some(&token),
            None,
            "FR",
            Some("75004"),
            &self.carriers,
            &[],
        )
        .await?;
        let shipped = select_cart_shipping_method_with_pickup_for_customer(
            &self.app,
            &token,
            "flat_test",
            "standard",
            None,
            None,
            None,
            None,
            &self.carriers,
            &[],
        )
        .await?;
        let address = Address {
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
        };
        let input = PlaceOrderInput {
            cart_token: token,
            customer_email: "camille@example.test".to_owned(),
            customer_first_name: "Camille".to_owned(),
            customer_last_name: "Dupont".to_owned(),
            billing_address: address.clone(),
            shipping_address: Some(address),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "2026-01".to_owned(),
            expected_grand_total: shipped.cart.grand_total,
            pricing_revision: Some(shipped.cart.pricing_revision.clone()), // P1.4i only
        };
        place_order_for_storefront(
            &self.app,
            &input,
            &BankTransferProvider::demo(),
            &self.carriers,
            None,
            &[],
            &CheckoutAccount {
                customer_id: None,
                tracking_key: None,
                coupon_subject_key: Some(CouponSubjectKey::new([9; 32])),
            },
        )
        .await
        .map(|_| ())
    }
}

struct Round {
    throughput_tenths: u128,
    orders_tenths: u128,
    latency: Summary,
    orders: usize,
    attempts: usize,
    effective_edits: usize,
}

/// 100 transactions on eight workers: 60 checkouts and 40 SQL price updates on distinct SKUs,
/// each update a real change.
async fn round(shop: &Arc<Shop>, index: u32) -> Round {
    let started = Instant::now();
    let next = Arc::new(AtomicUsize::new(0));
    let attempts = Arc::new(AtomicUsize::new(0));
    let orders = Arc::new(AtomicUsize::new(0));
    let edits = Arc::new(AtomicUsize::new(0));
    let price = Decimal::new(10_000 - 50 * i64::from(index + 1), 2);
    let mut workers = Vec::new();
    for worker in 0..WORKERS {
        let shop = Arc::clone(shop);
        let next = Arc::clone(&next);
        let attempts = Arc::clone(&attempts);
        let orders = Arc::clone(&orders);
        let edits = Arc::clone(&edits);
        workers.push(tokio::spawn(async move {
            let mut latencies = Vec::new();
            loop {
                let n = next.fetch_add(1, Ordering::Relaxed);
                if n >= TRANSACTIONS {
                    break;
                }
                let product = shop.product(&format!("L-{:04}", 2 + n)).await;
                let begun = Instant::now();
                if n % 5 < 3 {
                    loop {
                        attempts.fetch_add(1, Ordering::Relaxed);
                        match shop.checkout(product).await {
                            Ok(()) => {
                                orders.fetch_add(1, Ordering::Relaxed);
                                break;
                            }
                            Err(GelyanError::Conflict { code, .. })
                            | Err(GelyanError::ConflictDetail { code, .. })
                                if code == "cart_changed" || code == "price_changed" => {}
                            Err(err) => panic!("worker {worker}: {err:?}"),
                        }
                    }
                } else {
                    let before = shop.price(product).await;
                    owner_sql(
                        &shop.owner,
                        &format!(
                            "UPDATE product_prices SET price = {price}
                             WHERE product_id = '{product}' AND channel_id = '{}'",
                            shop.channel
                        ),
                    )
                    .await;
                    if shop.price(product).await != before {
                        edits.fetch_add(1, Ordering::Relaxed);
                    }
                }
                latencies.push(begun.elapsed());
            }
            latencies
        }));
    }
    let mut latencies = Vec::new();
    for worker in workers {
        latencies.extend(worker.await.expect("worker"));
    }
    let elapsed = started.elapsed().as_millis().max(1);
    let orders = orders.load(Ordering::Relaxed);
    Round {
        throughput_tenths: 1_000_000 / elapsed,
        orders_tenths: 10_000 * orders as u128 / elapsed,
        latency: summary(&latencies),
        orders,
        attempts: attempts.load(Ordering::Relaxed),
        effective_edits: edits.load(Ordering::Relaxed),
    }
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "benchmark"]
async fn bench_common_load(owner: PgPool) {
    let label = std::env::var("BENCH_LABEL").unwrap_or_else(|_| "unlabelled".to_owned());
    let shop = Arc::new(Shop::open(owner).await);
    // Warm-up: caches, prepared statements and pool connections.
    round(&shop, 0).await;
    for index in 1..=ROUNDS {
        let measured = round(&shop, index).await;
        println!(
            "BENCH common_load version={label} round={index} transactions={TRANSACTIONS} concurrency={WORKERS} mixed_tps={} orders={} order_attempts={} orders_per_s={} effective_edits={} p50_ms={} p95_ms={} max_ms={}",
            tenths(measured.throughput_tenths),
            measured.orders,
            measured.attempts,
            tenths(measured.orders_tenths),
            measured.effective_edits,
            ms(measured.latency.p50),
            ms(measured.latency.p95),
            ms(measured.latency.max)
        );
        assert_eq!(measured.orders, 60, "orders placed");
        assert_eq!(measured.effective_edits, 40, "real price changes");
    }
}
