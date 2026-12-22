//! A small shop whose price history clock can be moved forward.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use async_trait::async_trait;
use gelyan_core::accounts::ThrottleKey;
use gelyan_core::offers::{OfferEngine, ProjectionReport};
use gelyan_core::orders::{CheckoutAccount, place_order_for_storefront};
use gelyan_core::promotions::{
    Announcement, CouponMode, CouponSubjectKey, RuleActionType, RuleConditions,
    SalesRuleDetailView, UpsertSalesRuleInput, create_sales_rule, delete_sales_rule,
    get_sales_rule, update_sales_rule,
};
use gelyan_core::{
    CartView, CartWithToken, PlaceOrderInput, PlaceOrderOutput, add_cart_item_for_customer,
    apply_cart_coupon_with_services, get_guest_cart_with_services, seed_baseline,
    select_cart_shipping_method_with_pickup_for_customer, update_cart_destination_with_services,
};
use gelyan_ext::{
    PaymentProvider, RecordedSettings, ShippingCarrier, ShippingRateQuote, ShippingRateRequest,
};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{Address, GelyanError, Money};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

pub fn dec(s: &str) -> Decimal {
    s.parse().expect("valid decimal literal")
}

/// Delivers everywhere for one price, now and in any recorded state.
pub struct FlatCarrier(pub Decimal);

impl FlatCarrier {
    fn quote(&self, req: &ShippingRateRequest) -> Vec<ShippingRateQuote> {
        vec![ShippingRateQuote {
            carrier_code: "flat_test".to_owned(),
            method_code: "standard".to_owned(),
            carrier_title: "Livraison".to_owned(),
            method_title: "Standard".to_owned(),
            description: None,
            amount: Money::new(self.0, req.currency),
            price_tax_included: true,
            estimated_days_min: None,
            estimated_days_max: None,
            is_pickup_point: false,
            pickup_countries: Vec::new(),
        }]
    }
}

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
        Ok(self.quote(req))
    }

    fn quote_rates_in_record(
        &self,
        _settings: &RecordedSettings,
        req: &ShippingRateRequest,
    ) -> Option<Vec<ShippingRateQuote>> {
        Some(self.quote(req))
    }

    fn destination_key_in_record(
        &self,
        _settings: &RecordedSettings,
        _channel_id: Uuid,
        _store_id: Uuid,
        _country_code: &str,
        _is_eu_vat_territory: bool,
    ) -> String {
        "everywhere".to_owned()
    }
}

/// Delivers for 5 € from a 20 € subtotal. Below it, a carrier following the `ShippingCarrier`
/// contract that cannot tell from the record (`unknown`), or that certainly delivers nothing
/// (review P14I-047).
pub struct SmallOrderCarrier {
    pub unknown: bool,
}

impl SmallOrderCarrier {
    fn quote(req: &ShippingRateRequest) -> Option<Vec<ShippingRateQuote>> {
        Some(if req.subtotal_incl_tax >= Decimal::from(20) {
            FlatCarrier(Decimal::from(5)).quote(req)
        } else {
            Vec::new()
        })
    }
}

#[async_trait]
impl ShippingCarrier for SmallOrderCarrier {
    fn code(&self) -> &'static str {
        "small_test"
    }

    fn title(&self) -> &'static str {
        "Livraison"
    }

    async fn quote_rates(
        &self,
        req: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        Ok(Self::quote(req).unwrap_or_default())
    }

    fn quote_rates_in_record(
        &self,
        _settings: &RecordedSettings,
        req: &ShippingRateRequest,
    ) -> Option<Vec<ShippingRateQuote>> {
        if self.unknown && req.subtotal_incl_tax < Decimal::from(20) {
            return None;
        }
        Self::quote(req)
    }

    fn destination_key_in_record(
        &self,
        _settings: &RecordedSettings,
        _channel_id: Uuid,
        _store_id: Uuid,
        _country_code: &str,
        _is_eu_vat_territory: bool,
    ) -> String {
        "everywhere".to_owned()
    }
}

/// Delivers only inside the EU VAT territory, like a carrier limited to an EU zone.
pub struct EuOnlyCarrier(pub Decimal);

impl EuOnlyCarrier {
    fn quote(&self, req: &ShippingRateRequest) -> Vec<ShippingRateQuote> {
        if req.destination_is_eu_vat_territory {
            FlatCarrier(self.0).quote(req)
        } else {
            Vec::new()
        }
    }
}

#[async_trait]
impl ShippingCarrier for EuOnlyCarrier {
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
        Ok(self.quote(req))
    }

    fn quote_rates_in_record(
        &self,
        _settings: &RecordedSettings,
        req: &ShippingRateRequest,
    ) -> Option<Vec<ShippingRateQuote>> {
        Some(self.quote(req))
    }

    fn destination_key_in_record(
        &self,
        _settings: &RecordedSettings,
        _channel_id: Uuid,
        _store_id: Uuid,
        _country_code: &str,
        is_eu_vat_territory: bool,
    ) -> String {
        if is_eu_vat_territory { "eu" } else { "none" }.to_owned()
    }
}

/// Delivers for free, only the orders of the listed stores.
#[derive(Default)]
pub struct StoreCarrier(pub Arc<std::sync::RwLock<Vec<Uuid>>>);

impl StoreCarrier {
    fn quote(&self, req: &ShippingRateRequest) -> Vec<ShippingRateQuote> {
        if self.0.read().expect("stores").contains(&req.store_id) {
            FlatCarrier(Decimal::ZERO).quote(req)
        } else {
            Vec::new()
        }
    }
}

#[async_trait]
impl ShippingCarrier for StoreCarrier {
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
        Ok(self.quote(req))
    }

    fn quote_rates_in_record(
        &self,
        _settings: &RecordedSettings,
        req: &ShippingRateRequest,
    ) -> Option<Vec<ShippingRateQuote>> {
        Some(self.quote(req))
    }

    fn destination_key_in_record(
        &self,
        _settings: &RecordedSettings,
        _channel_id: Uuid,
        _store_id: Uuid,
        _country_code: &str,
        _is_eu_vat_territory: bool,
    ) -> String {
        "everywhere".to_owned()
    }
}

pub async fn connect_as_app(migrator: &PgPool, max_connections: u32) -> PgPool {
    connect_as_app_named(migrator, max_connections, "gelyan-test").await
}

/// [`connect_as_app`] whose backends carry `name` as `application_name`, for logs only: a barrier
/// identifies a requester by the PIDs of its pinned pool ([`connect_as_app_pinned`]).
async fn connect_as_app_named(migrator: &PgPool, max_connections: u32, name: &str) -> PgPool {
    let options = (*migrator.connect_options()).clone().application_name(name);
    PgPoolOptions::new()
        .max_connections(max_connections)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await
        .expect("gelyan_app pool")
}

/// A `gelyan_app` pool whose `connections` backends are all opened now and kept for its whole
/// life, with their PIDs: every transaction the pool runs, a checkout or a projector pass, runs on
/// one of them (review P14I-026). A barrier waits for these PIDs, never for a name. A backend the
/// pool would replace is not in the list, so the barrier then times out instead of opening.
pub async fn connect_as_app_pinned(
    migrator: &PgPool,
    connections: u32,
    name: &str,
) -> (PgPool, Vec<i32>) {
    let options = (*migrator.connect_options()).clone().application_name(name);
    let pool = PgPoolOptions::new()
        .min_connections(connections)
        .max_connections(connections)
        .idle_timeout(None)
        .max_lifetime(None)
        .test_before_acquire(false)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await
        .expect("gelyan_app pool");
    let mut held = Vec::new();
    let mut pids = Vec::new();
    for _ in 0..connections {
        let mut conn = pool.acquire().await.expect("pinned backend");
        pids.push(
            sqlx::query_scalar("SELECT pg_backend_pid()")
                .fetch_one(&mut *conn)
                .await
                .expect("backend pid"),
        );
        held.push(conn);
    }
    drop(held);
    pids.sort_unstable();
    pids.dedup();
    assert_eq!(pids.len(), connections as usize, "distinct backends");
    (pool, pids)
}

pub struct Shop {
    /// Schema owner: prepares the catalogue and moves the clock. The application cannot do either.
    pub owner: PgPool,
    pub app: PgPool,
    pub channel: Uuid,
    pub groups: Vec<Uuid>,
    pub guest: Uuid,
    pub carriers: Vec<Arc<dyn ShippingCarrier>>,
    pub engine: OfferEngine,
    pub started: OffsetDateTime,
}

/// One cart of the shop.
pub struct Basket {
    pub token: String,
    pub cart: CartView,
}

impl From<CartWithToken> for Basket {
    fn from(out: CartWithToken) -> Self {
        Self {
            token: out.cart_token.expect("cart token"),
            cart: out.cart,
        }
    }
}

impl Shop {
    pub async fn open(owner: PgPool) -> Self {
        Self::open_with_shipping(owner, dec("5.00")).await
    }

    pub async fn open_with_shipping(owner: PgPool, shipping: Decimal) -> Self {
        Self::open_with_carriers(owner, vec![Arc::new(FlatCarrier(shipping))]).await
    }

    pub async fn open_with_carriers(
        owner: PgPool,
        carriers: Vec<Arc<dyn ShippingCarrier>>,
    ) -> Self {
        seed_baseline(&owner).await.expect("seed");
        let app = connect_as_app(&owner, 8).await;
        let channel: Uuid =
            sqlx::query_scalar("SELECT id FROM channels ORDER BY created_at LIMIT 1")
                .fetch_one(&owner)
                .await
                .expect("channel");
        let groups = sqlx::query_scalar("SELECT id FROM customer_groups ORDER BY code")
            .fetch_all(&owner)
            .await
            .expect("groups");
        let guest = sqlx::query_scalar("SELECT id FROM customer_groups WHERE code = 'guest'")
            .fetch_one(&owner)
            .await
            .expect("guest group");
        let payments: Vec<Arc<dyn PaymentProvider>> = vec![Arc::new(BankTransferProvider::demo())];
        let started = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&owner)
            .await
            .expect("clock");
        // Like the worker when it starts: the startup values of the modules are recorded first.
        let engine = OfferEngine::from_parts(carriers.clone(), payments);
        engine
            .record_runtime_defaults(&app)
            .await
            .expect("startup defaults");
        Self {
            engine,
            owner,
            app,
            channel,
            groups,
            guest,
            carriers,
            started,
        }
    }

    /// The same shop on another database, a restored copy of its own.
    pub async fn on_copy(&self, owner: PgPool) -> Self {
        let app = connect_as_app(&owner, 4).await;
        let payments: Vec<Arc<dyn PaymentProvider>> = vec![Arc::new(BankTransferProvider::demo())];
        let engine = OfferEngine::from_parts(self.carriers.clone(), payments);
        let recorded = engine.record_runtime_defaults(&app).await;
        assert_eq!(recorded.expect("startup defaults"), 0, "nothing changed");
        Self {
            engine,
            owner,
            app,
            channel: self.channel,
            groups: self.groups.clone(),
            guest: self.guest,
            carriers: self.carriers.clone(),
            started: self.started,
        }
    }

    /// Move the clock of the price history to the given number of hours after the opening.
    /// Only the owner of the schema can replace the function, on a disposable database.
    pub async fn at_hour(&self, hours: i64) {
        self.at_minute(hours * 60).await;
    }

    pub async fn at_minute(&self, minutes: i64) {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE OR REPLACE FUNCTION cart_offer_clock() RETURNS TIMESTAMPTZ
             LANGUAGE sql VOLATILE SET search_path = pg_catalog, pg_temp
             AS $$ SELECT clock_timestamp() + interval '{minutes} minutes' $$"
        )))
        .execute(&self.owner)
        .await
        .expect("move the clock");
    }

    pub async fn at_day(&self, day: i64) {
        self.at_hour(day * 24).await;
    }

    pub async fn sql(&self, statement: &str) -> u64 {
        sqlx::raw_sql(sqlx::AssertSqlSafe(statement.to_owned()))
            .execute(&self.owner)
            .await
            .unwrap_or_else(|err| panic!("{err}\n{statement}"))
            .rows_affected()
    }

    pub async fn product(&self, sku: &str, price: &str) -> Uuid {
        self.product_of_type(sku, price, "simple").await
    }

    pub async fn product_of_type(&self, sku: &str, price: &str, kind: &str) -> Uuid {
        let id = Uuid::now_v7();
        let weight = if kind == "simple" { "500" } else { "NULL" };
        self.sql(&format!(
            "BEGIN;
             SELECT cart_offer_take_guard(NULL);
             INSERT INTO products (id, sku, product_type, attribute_set_id, status, tax_class_id,
                                   weight_grams, attributes)
             SELECT '{id}', '{sku}', '{kind}', (SELECT id FROM attribute_sets LIMIT 1), 'active',
                    (SELECT id FROM tax_classes WHERE code = 'product_standard'), {weight}, '{{}}';
             INSERT INTO product_translations (product_id, store_id, name, slug, short_description)
             SELECT '{id}', id, 'Produit {sku}', lower('{sku}'), '' FROM stores
             WHERE channel_id = '{channel}';
             INSERT INTO product_channels (product_id, channel_id) VALUES ('{id}', '{channel}');
             INSERT INTO product_prices (product_id, channel_id, currency_code, price, tax_included)
             VALUES ('{id}', '{channel}', 'EUR', {price}, TRUE);
             INSERT INTO inventory_items (product_id, source_code, quantity)
             VALUES ('{id}', 'default', 1000);
             COMMIT;",
            channel = self.channel,
        ))
        .await;
        id
    }

    pub async fn price(&self, product: Uuid, price: &str) {
        self.sql(&format!(
            "UPDATE product_prices SET price = {price} WHERE product_id = '{product}'"
        ))
        .await;
    }

    /// Run the projector until nothing is left.
    pub async fn project(&self) -> ProjectionReport {
        self.engine
            .project_pending(&self.app)
            .await
            .expect("projection")
            .unwrap_or_default()
    }

    /// Draft of an active rule for every group, starting now.
    pub fn draft(
        &self,
        name: &str,
        priority: i32,
        code: Option<&str>,
        action: RuleActionType,
        value: &str,
    ) -> UpsertSalesRuleInput {
        UpsertSalesRuleInput {
            channel_id: self.channel,
            name: name.to_owned(),
            label_i18n: BTreeMap::from([("fr-FR".to_owned(), name.to_owned())]),
            is_active: true,
            valid_from: "2020-01-01T00:00:00Z".to_owned(),
            valid_to: None,
            coupon_mode: if code.is_some() {
                CouponMode::SingleCode
            } else {
                CouponMode::Automatic
            },
            announcement: Some(Announcement::Public),
            personal_reason: None,
            individual_distribution_confirmed: false,
            progressive_steps: Vec::new(),
            priority,
            stop_further_rules: false,
            action_type: action,
            action_value: dec(value),
            max_discounted_units: None,
            applies_to_shipping: false,
            free_shipping_methods: Vec::new(),
            conditions: RuleConditions::default(),
            customer_group_ids: self.groups.clone(),
            uses_per_customer: None,
            uses_per_guest_email: None,
            single_coupon_code: code.map(str::to_owned),
            single_coupon_usage_limit: None,
            expected_updated_at: None,
            publication_token: None,
        }
    }

    pub async fn create(&self, input: &UpsertSalesRuleInput) -> SalesRuleDetailView {
        create_sales_rule(&self.app, input, &self.carriers)
            .await
            .unwrap_or_else(|err| panic!("create rule {}: {err:?}", input.name))
    }

    /// Public percentage, coded when `code` is given.
    pub async fn percent(&self, priority: i32, code: Option<&str>, value: &str) -> Uuid {
        let name = code.unwrap_or("Automatique");
        let input = self.draft(name, priority, code, RuleActionType::Percent, value);
        self.create(&input).await.id
    }

    pub async fn deactivate(&self, rule: Uuid) {
        gelyan_core::promotions::deactivate_sales_rule(&self.app, rule)
            .await
            .expect("deactivate");
    }

    /// Frozen references of a rule for one product, by launch, for a guest in France.
    pub async fn references(&self, rule: Uuid, product: Uuid) -> Vec<Decimal> {
        self.references_in(rule, product, "FR").await
    }

    pub async fn references_in(&self, rule: Uuid, product: Uuid, country: &str) -> Vec<Decimal> {
        sqlx::query_scalar(
            "SELECT DISTINCT ON (launched_at) reference_amount FROM cart_offer_launches l
             JOIN cart_offer_markets m ON m.id = l.market_id AND $4 = ANY (m.destinations)
             WHERE rule_id = $1 AND product_id = $2 AND customer_group_id = $3
               AND inherited_from IS NULL
             ORDER BY launched_at, l.id",
        )
        .bind(rule)
        .bind(product)
        .bind(self.guest)
        .bind(country)
        .fetch_all(&self.owner)
        .await
        .expect("references")
    }

    pub async fn basket(&self, lines: &[(Uuid, i64)], code: Option<&str>) -> Basket {
        self.basket_to(lines, code, "FR", "75004").await
    }

    pub async fn basket_to(
        &self,
        lines: &[(Uuid, i64)],
        code: Option<&str>,
        country: &str,
        postcode: &str,
    ) -> Basket {
        let mut token: Option<String> = None;
        for (product, qty) in lines {
            let out = add_cart_item_for_customer(
                &self.app,
                token.as_deref(),
                None,
                *product,
                Decimal::from(*qty),
                json!({}),
                None,
                &self.carriers,
                &[],
            )
            .await
            .expect("add item");
            token = out.cart_token;
        }
        let mut out = update_cart_destination_with_services(
            &self.app,
            token.as_deref(),
            None,
            country,
            Some(postcode),
            &self.carriers,
            &[],
        )
        .await
        .expect("destination");
        let token = out.cart_token.clone().expect("token");
        if let Some(code) = code {
            out = self.apply(&token, code).await.expect("apply code");
        }
        out.into()
    }

    /// Cart whose shopper has not given a delivery country.
    pub async fn basket_without_address(&self, lines: &[(Uuid, i64)]) -> Basket {
        let mut out: Option<CartWithToken> = None;
        for (product, qty) in lines {
            let token = out.as_ref().and_then(|o| o.cart_token.clone());
            out = Some(
                add_cart_item_for_customer(
                    &self.app,
                    token.as_deref(),
                    None,
                    *product,
                    Decimal::from(*qty),
                    json!({}),
                    None,
                    &self.carriers,
                    &[],
                )
                .await
                .expect("add item"),
            );
        }
        out.expect("at least one line").into()
    }

    pub async fn send_to(&self, basket: &Basket, country: &str, postcode: &str) -> Basket {
        update_cart_destination_with_services(
            &self.app,
            Some(&basket.token),
            None,
            country,
            Some(postcode),
            &self.carriers,
            &[],
        )
        .await
        .expect("destination")
        .into()
    }

    /// Price of one unit for a French guest.
    pub async fn pays(&self, product: Uuid, code: Option<&str>) -> Decimal {
        merchandise(&self.basket(&[(product, 1)], code).await.cart)
    }

    pub async fn update(&self, rule: Uuid, input: &UpsertSalesRuleInput) -> SalesRuleDetailView {
        let current = get_sales_rule(&self.app, rule).await.expect("rule");
        let mut input = input.clone();
        input.expected_updated_at = Some(current.updated_at);
        update_sales_rule(&self.app, rule, &input, &self.carriers)
            .await
            .unwrap_or_else(|err| panic!("update rule {}: {err:?}", input.name))
    }

    pub async fn delete(&self, rule: Uuid) {
        delete_sales_rule(&self.app, rule)
            .await
            .expect("delete rule");
    }

    /// Instant of the shop's calendar, as the Admin sends it.
    pub fn day(&self, day: i64) -> String {
        (self.started + Duration::days(day))
            .format(&time::format_description::well_known::Rfc3339)
            .expect("date")
    }

    pub async fn apply(&self, token: &str, code: &str) -> Result<CartWithToken, GelyanError> {
        apply_cart_coupon_with_services(
            &self.app,
            &ThrottleKey::new([7; 32]),
            token,
            code,
            IpAddr::V4(Ipv4Addr::new(198, 51, 100, 10)),
            None,
            &self.carriers,
            &[],
        )
        .await
    }

    pub async fn refresh(&self, basket: &Basket) -> Basket {
        get_guest_cart_with_services(&self.app, Some(&basket.token), None, &self.carriers, &[])
            .await
            .expect("cart")
            .into()
    }

    pub async fn ship(&self, basket: &Basket) -> Basket {
        self.try_ship(basket).await.expect("shipping method")
    }

    /// [`Self::ship`], or the refusal when no carrier delivers the basket.
    pub async fn try_ship(&self, basket: &Basket) -> Result<Basket, GelyanError> {
        select_cart_shipping_method_with_pickup_for_customer(
            &self.app,
            &basket.token,
            "flat_test",
            "standard",
            None,
            None,
            None,
            None,
            &self.carriers,
            &[],
        )
        .await
        .map(Into::into)
    }

    pub fn checkout(&self, basket: &Basket) -> PlaceOrderInput {
        let country = basket.cart.destination_country.clone();
        let address = Address {
            first_name: "Camille".to_owned(),
            last_name: "Dupont".to_owned(),
            company: None,
            street_line1: "14 Rue de Rivoli".to_owned(),
            street_line2: None,
            city: "Paris".to_owned(),
            region: None,
            postcode: basket
                .cart
                .destination_postcode
                .clone()
                .unwrap_or_else(|| "75004".to_owned()),
            country_code: country,
            phone: None,
        };
        PlaceOrderInput {
            cart_token: basket.token.clone(),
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
            expected_grand_total: basket.cart.grand_total,
            pricing_revision: Some(basket.cart.pricing_revision.clone()),
        }
    }

    pub async fn place(&self, input: &PlaceOrderInput) -> Result<PlaceOrderOutput, GelyanError> {
        place_order_for_storefront(
            &self.app,
            input,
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
    }

    /// Catalogue promotion, on days counted from the opening.
    pub async fn sale(&self, product: Uuid, price: &str, from_day: i64, to_day: i64) {
        let from = self.started + Duration::days(from_day);
        let to = self.started + Duration::days(to_day);
        sqlx::query(
            "INSERT INTO product_promotions (product_id, channel_id, currency_code,
                                             promotional_price, tax_included, valid_period)
             VALUES ($1, $2, 'EUR', $3, TRUE, tstzrange($4, $5, '[)'))",
        )
        .bind(product)
        .bind(self.channel)
        .bind(dec(price))
        .bind(from)
        .bind(to)
        .execute(&self.owner)
        .await
        .expect("catalogue promotion");
    }
}

/// Merchandise of a cart after discounts.
pub fn merchandise(cart: &CartView) -> Decimal {
    cart.subtotal_incl_tax.amount
}

/// Statements sent by sqlx on this thread, counted from its own `sqlx::query` events.
/// With `SHOW_SQL` set, each statement summary is also printed, to see which reads a count holds.
///
/// One process-wide subscriber always listens to `sqlx::query` and adds each event to the counter
/// installed on the emitting thread, if any. A thread-local subscriber per test would let the
/// callsite interest cache of `tracing`, shared by the tests running in parallel, drop events
/// (review P14I-021: a warm cart counted no statement at all under load).
#[derive(Clone, Default)]
pub struct Statements(std::sync::Arc<std::sync::Mutex<Vec<Statement>>>);

/// One statement: its first words, and when it ended.
#[derive(Clone, Debug)]
pub struct Statement {
    pub summary: String,
    pub ended: std::time::Instant,
}

thread_local! {
    static COUNTER: std::cell::RefCell<Option<Statements>> = const { std::cell::RefCell::new(None) };
}

struct StatementLayer;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for StatementLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let Some(counter) = COUNTER.with(|c| c.borrow().clone()) else {
            return;
        };
        struct Summary(String);
        impl tracing::field::Visit for Summary {
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                if f.name() == "summary" {
                    self.0 = format!("{v:?}");
                }
            }
        }
        let mut summary = Summary(String::new());
        event.record(&mut summary);
        // A connection the pool opens under load sets its role first: not a read of the code
        // under test, and its count depends on the machine's load.
        if summary.0.trim_matches('"').starts_with("SET ROLE") {
            return;
        }
        if let Ok(mut seen) = counter.0.lock() {
            seen.push(Statement {
                summary: summary.0.clone(),
                ended: std::time::Instant::now(),
            });
        }
        if std::env::var_os("SHOW_SQL").is_some() {
            eprintln!("SQL {}", summary.0);
        }
    }
}

/// Counts statements on the current thread until dropped.
pub struct Counting(());

impl Drop for Counting {
    fn drop(&mut self) {
        COUNTER.with(|c| c.borrow_mut().take());
    }
}

impl Statements {
    pub fn install(&self) -> Counting {
        static GLOBAL: std::sync::Once = std::sync::Once::new();
        GLOBAL.call_once(|| {
            use tracing_subscriber::Layer as _;
            use tracing_subscriber::layer::SubscriberExt as _;
            let subscriber = tracing_subscriber::registry().with(
                StatementLayer.with_filter(
                    tracing_subscriber::filter::Targets::new()
                        .with_target("sqlx::query", tracing::Level::TRACE),
                ),
            );
            tracing::subscriber::set_global_default(subscriber).expect("one global subscriber");
        });
        COUNTER.with(|c| *c.borrow_mut() = Some(self.clone()));
        Counting(())
    }

    pub fn take_all(&self) -> Vec<Statement> {
        std::mem::take(&mut *self.0.lock().expect("statements"))
    }

    pub fn take(&self) -> usize {
        self.take_all().len()
    }
}
