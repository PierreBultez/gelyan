#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint P1.4b HTTP integration tests through the real Axum router on native PostgreSQL 18+
//! under `gelyan_app` with a live in-process loopback SOAP mock server and the real
//! `MondialRelayCarrier`:
//! - R1: `GET /api/store/v1/pickup-points` sorted by distance, `fr-FR` distance/hours/closures,
//!   `Cache-Control: no-store`, 15-minute bounded in-memory cache hit (carrier NOT re-called),
//!   weight-band cache isolation, carrier outage -> `503 pickup_search_unavailable` while home
//!   delivery stays selectable, and rate limits (30/cart/h and 60/IP/h behind `TrustedProxies` ->
//!   `429 too_many_requests` with `Retry-After`)
//! - R2: `PUT /api/store/v1/cart/shipping` with `pickup_point_id` (and `422 pickup_point_not_expected`
//!   on home delivery), `POST /api/store/v1/checkout/place-order` with `save_address: true` NEVER
//!   persists a pick-up point address into `customer_addresses`, and customer order detail renders
//!   the frozen pick-up point
//! - R3: Admin write-only secrets never leak in `GET /api/admin/v1/config/values`, Admin status +
//!   « Tester la connexion » enforces `CONFIG_WRITE_ROLES` (`operator` -> 403, `super_admin` -> 200),
//!   and captured tracing logs at `TRACE` level contain ZERO occurrence of `enseigne`, `private_key`,
//!   MD5 `Security` hash, recipient phone, billing street, or `postcode` paired with cart token/UUID.

use std::io::Write;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::routing::post;
use gelyan_api::{AppState, AppStateConfig, CSRF_CLIENT_HEADER, TrustedProxies, build_app_router};
use gelyan_core::accounts::TokenPurpose;
use gelyan_core::{ConfigService, CreateAdminInput, MasterKey, create_admin_user};
use gelyan_ext::{GelyanBuilder, ShippingCarrier};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_shipping_mondial_relay::MondialRelayCarrier;
use gelyan_shipping_standard::StandardShippingCarrier;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

const ORIGIN: &str = "http://localhost:4200";
const ADMIN_PASSWORD: &str = "PickupAdmin!2026";
const CUSTOMER_EMAIL: &str = "pickup.http@example.test";
const CUSTOMER_PASSWORD: &str = "Kopang-Granit-2026";
const TEST_ENSEIGNE: &str = "SECRETP1";
const TEST_PRIVATE_KEY: &str = "SUPER_PRIVATE_KEY_P14B";
const SECRET_RECIPIENT_PHONE: &str = "0699887766";
const SECRET_RECIPIENT_PHONE_E164: &str = "+33699887766";
const SECRET_BILLING_STREET: &str = "99 rue Confidentielle";

// ----------------------------------------------------------------------------
// Log capture (R3)
// ----------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut v) = self.0.lock() {
            v.extend_from_slice(buf);
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

impl Captured {
    fn text(&self) -> String {
        self.0
            .lock()
            .map(|v| String::from_utf8_lossy(&v).into_owned())
            .unwrap_or_default()
    }
}

// ----------------------------------------------------------------------------
// In-process loopback SOAP mock for Mondial Relay API1
// ----------------------------------------------------------------------------

#[derive(Clone, Default)]
struct SoapMockState {
    search_calls: Arc<AtomicUsize>,
    lookup_calls: Arc<AtomicUsize>,
    force_503: Arc<AtomicBool>,
    last_security_hashes: Arc<Mutex<Vec<String>>>,
}

async fn soap_mock_handler(
    State(state): State<SoapMockState>,
    body: String,
) -> (StatusCode, String) {
    // Capture Security hash so R3 can verify it never leaks into Gelyan logs
    if let (Some(start), Some(end)) = (body.find("<Security>"), body.find("</Security>")) {
        let hash = body[start + 10..end].trim().to_owned();
        if !hash.is_empty() {
            state.last_security_hashes.lock().unwrap().push(hash);
        }
    }

    if state.force_503.load(Ordering::SeqCst) {
        return (StatusCode::SERVICE_UNAVAILABLE, "Unavailable".to_owned());
    }

    let is_lookup = body.contains("<NumPointRelais>066974</NumPointRelais>");
    if is_lookup {
        state.lookup_calls.fetch_add(1, Ordering::SeqCst);
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/">
  <soap:Body>
    <WSI4_PointRelais_RechercheResponse xmlns="http://www.mondialrelay.fr/webservice/">
      <WSI4_PointRelais_RechercheResult>
        <STAT>0</STAT>
        <PointsRelais>
          <PointRelais_Details>
            <STAT>0</STAT>
            <Num>066974</Num>
            <LgAdr1>TABAC DE LA ROQUETTE</LgAdr1>
            <LgAdr3>42 RUE DE LA ROQUETTE</LgAdr3>
            <CP>75011</CP>
            <Ville>PARIS</Ville>
            <Pays>FR</Pays>
            <Latitude>48,8543000</Latitude>
            <Longitude>02,3749000</Longitude>
            <Distance>350</Distance>
            <TypeActivite>02</TypeActivite>
            <Horaires_Lundi><string>0830</string><string>1930</string><string>0000</string><string>0000</string></Horaires_Lundi>
            <Horaires_Mardi><string>0830</string><string>1930</string><string>0000</string><string>0000</string></Horaires_Mardi>
            <Informations_Dispo>
              <Periode><Debut>2030-08-01</Debut><Fin>2030-08-03</Fin></Periode>
            </Informations_Dispo>
          </PointRelais_Details>
        </PointsRelais>
      </WSI4_PointRelais_RechercheResult>
    </WSI4_PointRelais_RechercheResponse>
  </soap:Body>
</soap:Envelope>"#;
        return (StatusCode::OK, xml.to_owned());
    }

    state.search_calls.fetch_add(1, Ordering::SeqCst);
    // Respect <Poids> like live Mondial Relay API1: Locker 075112 caps at 15 000 g; Shop 066974 accepts 25 000 g.
    let poids: i64 = body
        .find("<Poids>")
        .and_then(|s| {
            body[s + 7..]
                .find("</Poids>")
                .map(|e| &body[s + 7..s + 7 + e])
        })
        .and_then(|raw| raw.trim().parse().ok())
        .unwrap_or(0);
    let locker_xml = if poids <= 15_000 {
        r#"          <PointRelais_Details>
            <STAT>0</STAT>
            <Num>075112</Num>
            <LgAdr1>LOCKER BASTILLE</LgAdr1>
            <LgAdr3>18 BD RICHARD LENOIR</LgAdr3>
            <CP>75011</CP>
            <Ville>PARIS</Ville>
            <Pays>FR</Pays>
            <Latitude>48,8560000</Latitude>
            <Longitude>02,3700000</Longitude>
            <Distance>1400</Distance>
            <PoidsMaxi>15000</PoidsMaxi>
            <TypeActivite>APM</TypeActivite>
            <Horaires_Lundi><string>0000</string><string>2359</string><string>0000</string><string>0000</string></Horaires_Lundi>
          </PointRelais_Details>"#
    } else {
        ""
    };
    let xml = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/">
  <soap:Body>
    <WSI4_PointRelais_RechercheResponse xmlns="http://www.mondialrelay.fr/webservice/">
      <WSI4_PointRelais_RechercheResult>
        <STAT>0</STAT>
        <PointsRelais>
{locker_xml}
          <PointRelais_Details>
            <STAT>0</STAT>
            <Num>066974</Num>
            <LgAdr1>TABAC DE LA ROQUETTE</LgAdr1>
            <LgAdr3>42 RUE DE LA ROQUETTE</LgAdr3>
            <CP>75011</CP>
            <Ville>PARIS</Ville>
            <Pays>FR</Pays>
            <Latitude>48,8543000</Latitude>
            <Longitude>02,3749000</Longitude>
            <Distance>350</Distance>
            <PoidsMaxi>25000</PoidsMaxi>
            <TypeActivite>02</TypeActivite>
            <Horaires_Lundi><string>0830</string><string>1930</string><string>0000</string><string>0000</string></Horaires_Lundi>
            <Informations_Dispo>
              <Periode><Debut>2030-08-01</Debut><Fin>2030-08-03</Fin></Periode>
            </Informations_Dispo>
          </PointRelais_Details>
        </PointsRelais>
      </WSI4_PointRelais_RechercheResult>
    </WSI4_PointRelais_RechercheResponse>
  </soap:Body>
</soap:Envelope>"#
    );
    (StatusCode::OK, xml)
}

async fn spawn_soap_mock() -> (String, SoapMockState) {
    let state = SoapMockState::default();
    let app = Router::new()
        .route("/Web_Services.asmx", post(soap_mock_handler))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), state)
}

// ----------------------------------------------------------------------------
// HTTP helpers
// ----------------------------------------------------------------------------

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Reply {
    fn code(&self) -> &str {
        self.body["type"]
            .as_str()
            .and_then(|t| t.strip_prefix("urn:gelyan:error:"))
            .unwrap_or("")
    }

    fn session(&self) -> String {
        self.headers
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .and_then(|c| c.split(';').next().map(str::to_owned))
            .expect("session cookie")
    }
}

struct Call<'a> {
    method: Method,
    uri: &'a str,
    origin: Option<&'a str>,
    cookie: Option<&'a str>,
    cart: Option<&'a str>,
    forwarded_for: Option<&'a str>,
    admin: bool,
    body: Option<Value>,
}

impl<'a> Call<'a> {
    fn new(method: Method, uri: &'a str) -> Self {
        Self {
            method,
            uri,
            origin: Some(ORIGIN),
            cookie: None,
            cart: None,
            forwarded_for: None,
            admin: false,
            body: None,
        }
    }
    fn json(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }
    fn cookie(mut self, cookie: &'a str) -> Self {
        self.cookie = Some(cookie);
        self
    }
    fn cart(mut self, token: &'a str) -> Self {
        self.cart = Some(token);
        self
    }
    fn forwarded_for(mut self, ip: &'a str) -> Self {
        self.forwarded_for = Some(ip);
        self
    }
    fn origin(mut self, origin: Option<&'a str>) -> Self {
        self.origin = origin;
        self
    }
    fn admin(mut self) -> Self {
        self.admin = true;
        self
    }
}

async fn send(app: &Router, call: Call<'_>) -> Reply {
    let mut b = Request::builder().method(call.method).uri(call.uri);
    if let Some(o) = call.origin {
        b = b.header(header::ORIGIN, o);
    }
    if let Some(c) = call.cookie {
        b = b.header(header::COOKIE, c);
    }
    if let Some(t) = call.cart {
        b = b.header("x-cart-token", t);
    }
    if let Some(ip) = call.forwarded_for {
        b = b.header("x-forwarded-for", ip);
    }
    if call.admin {
        b = b.header(CSRF_CLIENT_HEADER, "gelyan-admin-test");
    }
    let mut request = match call.body {
        Some(body) => b
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
        None => b.body(Body::empty()),
    }
    .expect("request");
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(SocketAddr::from((
            [127, 0, 0, 1],
            40000,
        ))));
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
    Reply {
        status,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

async fn admin_login(app: &Router, email: &str) -> String {
    let r = send(
        app,
        Call::new(Method::POST, "/api/admin/v1/auth/login")
            .admin()
            .origin(None)
            .json(json!({ "email": email, "password": ADMIN_PASSWORD })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    r.session()
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn pickup_http_r1_r2_r3_cache_rate_limits_address_book_and_quiet_logs(owner: PgPool) {
    gelyan_core::install_test_catalog(&owner)
        .await
        .expect("demo");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*owner.connect_options()).clone())
        .await
        .expect("app pool");

    for (email, role) in [
        ("root-pickup@gelyan.local", "super_admin"),
        ("ops-pickup@gelyan.local", "operator"),
    ] {
        create_admin_user(
            &pool,
            &CreateAdminInput {
                email: email.to_owned(),
                password: ADMIN_PASSWORD.to_owned(),
                first_name: "Test".to_owned(),
                last_name: role.to_owned(),
                role_code: role.to_owned(),
            },
        )
        .await
        .expect("admin");
    }

    let (mock_origin, soap_mock) = spawn_soap_mock().await;

    let std_carrier = Arc::new(StandardShippingCarrier::with_defaults());
    let mr_schema_carrier = Arc::new(MondialRelayCarrier::with_defaults().unwrap());

    // Build registry + ConfigService + wire MondialRelayCarrier with ConfigService & loopback mock
    let preliminary = GelyanBuilder::new()
        .register_payment_provider(Arc::new(BankTransferProvider::demo()))
        .register_module(std_carrier.clone())
        .register_module(mr_schema_carrier)
        .build()
        .unwrap();
    let config_service = Arc::new(ConfigService::from_registry(
        pool.clone(),
        MasterKey::generate(),
        &preliminary,
    ));

    let mr_carrier = Arc::new(
        MondialRelayCarrier::with_defaults()
            .unwrap()
            .with_loopback_test_origin(&mock_origin)
            .unwrap()
            .with_config_resolver(config_service.clone()),
    );
    let mr_as_shipping: Arc<dyn ShippingCarrier> = mr_carrier.clone();
    let registry = Arc::new(
        GelyanBuilder::new()
            .register_payment_provider(Arc::new(BankTransferProvider::demo()))
            .register_module(std_carrier.clone())
            .register_shipping_carrier(std_carrier)
            .register_module(mr_carrier)
            .register_shipping_carrier(mr_as_shipping)
            .build()
            .unwrap(),
    );

    let state = AppState::new(
        pool.clone(),
        registry,
        config_service,
        AppStateConfig {
            demo_mode: true,
            cookie_secure: false,
            terms_version: Some("v1.0-fr".to_owned()),
            trusted_proxies: TrustedProxies::parse("127.0.0.1/32").unwrap(),
            ..AppStateConfig::default()
        },
    )
    .with_pickup_rate_limits(5, 3); // tight limits (5/IP/h, 3/cart/h) to prove both 429 paths cleanly!
    let keys = state.accounts.keys().clone();
    let app = build_app_router(state, &[], None);

    // Capture EVERY tracing log line at TRACE level across the entire end-to-end journey (R3)
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(captured.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    // ------------------------------------------------------------------------
    // 1. Admin configuration, write-only secrets, status & role guard (R3)
    // ------------------------------------------------------------------------
    let super_cookie = admin_login(&app, "root-pickup@gelyan.local").await;
    let ops_cookie = admin_login(&app, "ops-pickup@gelyan.local").await;

    // Before credentials: status is disabled / missing_credentials
    let st_before = send(
        &app,
        Call::new(Method::GET, "/api/admin/v1/shipping/pickup-carriers/status")
            .admin()
            .origin(None)
            .cookie(&super_cookie),
    )
    .await;
    assert_eq!(st_before.status, StatusCode::OK);
    let mr_before = st_before.body["carriers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["carrier_code"] == "mondial_relay")
        .expect("mondial_relay status");
    assert_eq!(mr_before["can_test_connection"], false);

    // Save Mondial Relay credentials + enable on channel scope
    let channel_id: Uuid = sqlx::query_scalar("SELECT id FROM channels LIMIT 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    let save_cfg = send(
        &app,
        Call::new(Method::PUT, "/api/admin/v1/config/values")
            .admin()
            .origin(None)
            .cookie(&super_cookie)
            .json(json!({
                "scope_type": "channel",
                "scope_id": channel_id,
                "updates": [
                    { "module_id": "shipping_mondial_relay", "path": "enabled", "value": true },
                    { "module_id": "shipping_mondial_relay", "path": "credentials.enseigne", "value": TEST_ENSEIGNE },
                    { "module_id": "shipping_mondial_relay", "path": "credentials.private_key", "value": TEST_PRIVATE_KEY }
                ]
            })),
    )
    .await;
    assert_eq!(
        save_cfg.status,
        StatusCode::OK,
        "save MR config: {:?}",
        save_cfg.body
    );

    // Write-only secrets must NEVER be returned by GET /api/admin/v1/config/values
    let cfg_get = send(
        &app,
        Call::new(
            Method::GET,
            &format!("/api/admin/v1/config/values?scope_type=channel&scope_id={channel_id}"),
        )
        .admin()
        .origin(None)
        .cookie(&super_cookie),
    )
    .await;
    assert_eq!(cfg_get.status, StatusCode::OK);
    let cfg_str = cfg_get.body.to_string();
    assert!(
        !cfg_str.contains(TEST_ENSEIGNE),
        "enseigne must never be returned by Admin API"
    );
    assert!(
        !cfg_str.contains(TEST_PRIVATE_KEY),
        "private_key must never be returned by Admin API"
    );

    // Role check: operator gets 403 on connection test; super_admin gets 200 ok=true
    let ops_test = send(
        &app,
        Call::new(
            Method::POST,
            "/api/admin/v1/shipping/pickup-carriers/mondial_relay/test",
        )
        .admin()
        .origin(None)
        .cookie(&ops_cookie),
    )
    .await;
    assert_eq!(ops_test.status, StatusCode::FORBIDDEN);

    let admin_test = send(
        &app,
        Call::new(
            Method::POST,
            &format!(
                "/api/admin/v1/shipping/pickup-carriers/mondial_relay/test?channel_id={channel_id}"
            ),
        )
        .admin()
        .origin(None)
        .cookie(&super_cookie),
    )
    .await;
    assert_eq!(
        admin_test.status,
        StatusCode::OK,
        "admin test: {:?}",
        admin_test.body
    );
    assert_eq!(admin_test.body["ok"], true);
    assert_eq!(admin_test.body["points_found"], 2);
    // MR-11: Admin carrier status & test responses must stay carrier-agnostic (no enseigne / 75001 wording)
    let admin_test_msg = admin_test.body["message"].as_str().unwrap_or("");
    assert!(!admin_test_msg.contains("75001"));
    assert!(
        !mr_before["message"]
            .as_str()
            .unwrap_or("")
            .contains("enseigne")
    );
    // Reset mock call counter before storefront R1 cache assertions
    soap_mock.search_calls.store(0, Ordering::SeqCst);

    // ------------------------------------------------------------------------
    // 2. Storefront R1: Search sorted, fr-FR formatted, 15-min cache hit, 503 outage
    // ------------------------------------------------------------------------
    let product_id: Uuid = sqlx::query_scalar(
        "SELECT p.id FROM products p JOIN inventory_items ii ON ii.product_id = p.id
          WHERE p.status = 'active' AND p.product_type = 'simple' AND ii.quantity - ii.reserved_qty >= 5
          ORDER BY p.id LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    let add_r = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/cart/items")
            .forwarded_for("203.0.113.10")
            .json(json!({ "product_id": product_id, "qty": "1" })),
    )
    .await;
    assert_eq!(add_r.status, StatusCode::OK);
    let cart_token = add_r.body["cart_token"].as_str().unwrap().to_owned();

    // First search for 75011
    let s1 = send(
        &app,
        Call::new(
            Method::GET,
            "/api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75011",
        )
        .cart(&cart_token)
        .forwarded_for("203.0.113.10"),
    )
    .await;
    assert_eq!(s1.status, StatusCode::OK, "s1: {:?}", s1.body);
    assert_eq!(s1.headers[header::CACHE_CONTROL], "no-store");
    let points = s1.body["points"].as_array().unwrap();
    assert_eq!(points.len(), 2);
    // Sorted by distance: 350 m BEFORE 1,4 km!
    assert_eq!(points[0]["id"], "066974");
    assert_eq!(points[0]["distance_display"], "350 m");
    assert_eq!(points[0]["opening_hours"][0]["day_label"], "Lundi");
    assert_eq!(points[1]["id"], "075112");
    assert_eq!(points[1]["distance_display"], "1,4 km");
    assert_eq!(soap_mock.search_calls.load(Ordering::SeqCst), 1);

    // Second identical search within 15 min MUST hit cache (search_calls stays 1!)
    let s2 = send(
        &app,
        Call::new(
            Method::GET,
            "/api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75011",
        )
        .cart(&cart_token)
        .forwarded_for("203.0.113.10"),
    )
    .await;
    assert_eq!(s2.status, StatusCode::OK);
    assert_eq!(
        soap_mock.search_calls.load(Ordering::SeqCst),
        1,
        "second search within 15 min must hit in-memory cache without re-calling carrier"
    );

    // Carrier outage -> 503 pickup_search_unavailable while Standard home shipping remains selectable
    soap_mock.force_503.store(true, Ordering::SeqCst);
    let s_outage = send(
        &app,
        Call::new(
            Method::GET,
            "/api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75001",
        )
        .cart(&cart_token)
        .forwarded_for("203.0.113.10"),
    )
    .await;
    assert_eq!(s_outage.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(s_outage.code(), "pickup_search_unavailable");

    let rates_during_outage = send(
        &app,
        Call::new(Method::GET, "/api/store/v1/cart/shipping-rates")
            .cart(&cart_token)
            .forwarded_for("203.0.113.10"),
    )
    .await;
    assert_eq!(rates_during_outage.status, StatusCode::OK);
    assert!(
        rates_during_outage.body["rates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["carrier_code"] == "standard"),
        "Standard home delivery must stay selectable during relay outage"
    );
    soap_mock.force_503.store(false, Ordering::SeqCst);

    // ------------------------------------------------------------------------
    // 3. Rate limits: per-cart (3/h) and per-IP behind TrustedProxies (5/h)
    // ------------------------------------------------------------------------
    // Cart has already made 3 searches (s1, s2, s_outage) -> 4th search on same cart must return 429!
    let r_cart_429 = send(
        &app,
        Call::new(
            Method::GET,
            "/api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75011",
        )
        .cart(&cart_token)
        .forwarded_for("203.0.113.10"),
    )
    .await;
    assert_eq!(r_cart_429.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r_cart_429.code(), "too_many_requests");
    // P14B-015: the rate limiter's early 429 is private too.
    assert_eq!(r_cart_429.headers[header::CACHE_CONTROL], "no-store");
    assert!(r_cart_429.headers.contains_key(header::RETRY_AFTER));
    assert!(r_cart_429.body["retry_after_seconds"].as_u64().unwrap_or(0) > 0);

    // New cart on SAME forwarded IP 203.0.113.10 (already has 4/5 IP hits: s1, s2, s_outage, r_cart_429) -> 1 more succeeds, next returns 429!
    let add_r2 = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/cart/items")
            .forwarded_for("203.0.113.10")
            .json(json!({ "product_id": product_id, "qty": "1" })),
    )
    .await;
    let cart_token_2 = add_r2.body["cart_token"].as_str().unwrap().to_owned();
    let ok_5 = send(
        &app,
        Call::new(
            Method::GET,
            "/api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75011",
        )
        .cart(&cart_token_2)
        .forwarded_for("203.0.113.10"),
    )
    .await;
    assert_eq!(ok_5.status, StatusCode::OK);
    let r_ip_429 = send(
        &app,
        Call::new(
            Method::GET,
            "/api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75011",
        )
        .cart(&cart_token_2)
        .forwarded_for("203.0.113.10"),
    )
    .await;
    assert_eq!(r_ip_429.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r_ip_429.code(), "too_many_requests");
    assert!(r_ip_429.headers.contains_key(header::RETRY_AFTER));

    // ------------------------------------------------------------------------
    // 4. R2: Signed-in customer selects relay point, places order with save_address=true,
    //    verifies relay point NEVER saved to address book, and customer order detail shows snapshot!
    // ------------------------------------------------------------------------
    let reg = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/customer/registrations")
            .forwarded_for("203.0.113.20")
            .json(json!({
                "email": CUSTOMER_EMAIL,
                "password": CUSTOMER_PASSWORD,
                "first_name": "Camille",
                "last_name": "Laurent"
            })),
    )
    .await;
    assert_eq!(reg.status, StatusCode::ACCEPTED);
    let ver_id: Uuid = sqlx::query_scalar(
        "SELECT t.id FROM customer_tokens t JOIN customers c ON c.id = t.customer_id
          WHERE LOWER(c.email) = LOWER($1) AND t.purpose = 'email_verification' AND t.consumed_at IS NULL",
    )
    .bind(CUSTOMER_EMAIL)
    .fetch_one(&pool)
    .await
    .unwrap();
    let ver_token = keys
        .tokens
        .issue(TokenPurpose::EmailVerification, ver_id)
        .expose()
        .to_owned();
    let ver = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/customer/email-verifications")
            .forwarded_for("203.0.113.20")
            .json(json!({ "token": ver_token, "password": CUSTOMER_PASSWORD })),
    )
    .await;
    assert_eq!(ver.status, StatusCode::OK, "ver: {:?}", ver.body);
    let customer_cookie = ver.session();

    let cust_add = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/cart/items")
            .cookie(&customer_cookie)
            .forwarded_for("203.0.113.20")
            .json(json!({ "product_id": product_id, "qty": "1" })),
    )
    .await;
    assert_eq!(cust_add.status, StatusCode::OK);
    let cust_cart_token = cust_add.body["cart_token"].as_str().unwrap().to_owned();

    // Selecting pickup_point_id on Standard home method -> 422 pickup_point_not_expected
    let bad_sel = send(
        &app,
        Call::new(Method::PUT, "/api/store/v1/cart/shipping")
            .cookie(&customer_cookie)
            .cart(&cust_cart_token)
            .forwarded_for("203.0.113.20")
            .json(json!({
                "carrier_code": "standard",
                "method_code": "flat_rate",
                "pickup_point_id": "066974",
                "pickup_country_code": "FR"
            })),
    )
    .await;
    assert_eq!(bad_sel.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad_sel.code(), "pickup_point_not_expected");
    assert_eq!(bad_sel.headers[header::CACHE_CONTROL], "no-store");

    // Selecting real Mondial Relay point 066974 via PUT /api/store/v1/cart/shipping
    let sel = send(
        &app,
        Call::new(Method::PUT, "/api/store/v1/cart/shipping")
            .cookie(&customer_cookie)
            .cart(&cust_cart_token)
            .forwarded_for("203.0.113.20")
            .json(json!({
                "carrier_code": "mondial_relay",
                "method_code": "relay",
                "pickup_point_id": "066974",
                "pickup_country_code": "FR"
            })),
    )
    .await;
    assert_eq!(sel.status, StatusCode::OK, "sel: {:?}", sel.body);
    assert_eq!(sel.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        sel.body["cart"]["pickup_point_snapshot"]["point_id"],
        "066974"
    );
    assert_eq!(sel.body["cart"]["pickup_point_snapshot"]["schema"], 1);
    let expected_total = sel.body["cart"]["grand_total"].clone();

    // P14B-015: every cart / checkout / order response is `no-store`, including GET /cart (which
    // now carries the point) and early guard rejections; the public /resolve keeps its policy.
    let cart_read = send(
        &app,
        Call::new(Method::GET, "/api/store/v1/cart")
            .cookie(&customer_cookie)
            .cart(&cust_cart_token)
            .forwarded_for("203.0.113.20"),
    )
    .await;
    assert_eq!(cart_read.status, StatusCode::OK);
    assert_eq!(cart_read.headers[header::CACHE_CONTROL], "no-store");
    let unknown_cart = send(
        &app,
        Call::new(Method::GET, "/api/store/v1/cart")
            .cart("not-a-real-cart-token")
            .forwarded_for("203.0.113.21"),
    )
    .await;
    assert_eq!(unknown_cart.headers[header::CACHE_CONTROL], "no-store");
    let forged_cookie = format!(
        "{}=expired-or-forged",
        customer_cookie.split('=').next().unwrap()
    );
    let foreign_session = send(
        &app,
        Call::new(
            Method::GET,
            "/api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75011",
        )
        .cookie(&forged_cookie)
        .cart(&cust_cart_token)
        .forwarded_for("203.0.113.22"),
    )
    .await;
    assert_eq!(foreign_session.headers[header::CACHE_CONTROL], "no-store");
    let resolve = send(
        &app,
        Call::new(Method::GET, "/api/store/v1/resolve?path=does-not-exist-404")
            .forwarded_for("203.0.113.23"),
    )
    .await;
    assert_ne!(
        resolve
            .headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store"),
        "/resolve keeps its public cache policy"
    );

    // P14B-008: an order submitted for a point other than the cart's selection is refused.
    let stale_point = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/checkout/place-order")
            .cookie(&customer_cookie)
            .cart(&cust_cart_token)
            .forwarded_for("203.0.113.20")
            .json(json!({
                "customer_email": CUSTOMER_EMAIL,
                "customer_first_name": "Camille",
                "customer_last_name": "Laurent",
                "billing_address": {
                    "first_name": "Camille",
                    "last_name": "Laurent",
                    "street_line1": SECRET_BILLING_STREET,
                    "city": "Paris",
                    "postcode": "75001",
                    "country_code": "FR"
                },
                "payment_provider_code": "bank_transfer",
                "terms_accepted": true,
                "terms_version": "v1.0-fr",
                "expected_grand_total": expected_total,
                "expected_pickup_point_id": "066974",
                // Same point id, another country: the screen did not show this cart's point.
                "expected_pickup_country_code": "BE",
                "pickup_recipient": {
                    "first_name": "Camille",
                    "last_name": "Laurent",
                    "phone": SECRET_RECIPIENT_PHONE
                }
            })),
    )
    .await;
    assert_eq!(
        stale_point.status,
        StatusCode::CONFLICT,
        "{:?}",
        stale_point.body
    );
    assert_eq!(stale_point.code(), "cart_changed");
    assert_eq!(stale_point.headers[header::CACHE_CONTROL], "no-store");

    // Place order with save_address: true -> relay address MUST NOT be saved to address book!
    let place = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/checkout/place-order")
            .cookie(&customer_cookie)
            .cart(&cust_cart_token)
            .forwarded_for("203.0.113.20")
            .json(json!({
                "customer_email": CUSTOMER_EMAIL,
                "customer_first_name": "Camille",
                "customer_last_name": "Laurent",
                "billing_address": {
                    "first_name": "Camille",
                    "last_name": "Laurent",
                    "street_line1": SECRET_BILLING_STREET,
                    "city": "Paris",
                    "postcode": "75001",
                    "country_code": "FR"
                },
                "payment_provider_code": "bank_transfer",
                "terms_accepted": true,
                "terms_version": "v1.0-fr",
                "expected_grand_total": expected_total,
                "save_address": true,
                "expected_pickup_point_id": "066974",
                "expected_pickup_country_code": "FR",
                "pickup_recipient": {
                    "first_name": "Camille",
                    "last_name": "Laurent",
                    "phone": SECRET_RECIPIENT_PHONE
                }
            })),
    )
    .await;
    assert_eq!(place.status, StatusCode::CREATED, "place: {:?}", place.body);
    assert_eq!(place.body["pickup_point_snapshot"]["point_id"], "066974");
    assert_eq!(place.body["pickup_point_snapshot"]["is_unverified"], false);
    let order_id = place.body["order_id"].as_str().unwrap().to_owned();

    // Verify customer address book has ZERO pick-up point addresses!
    let addrs = send(
        &app,
        Call::new(Method::GET, "/api/store/v1/customer/addresses")
            .cookie(&customer_cookie)
            .forwarded_for("203.0.113.20"),
    )
    .await;
    assert_eq!(addrs.status, StatusCode::OK);
    let addrs_str = addrs.body.to_string();
    assert!(
        !addrs_str.contains("TABAC DE LA ROQUETTE") && !addrs_str.contains("42 RUE DE LA ROQUETTE"),
        "pick-up point address must NEVER be stored in customer address book: {addrs_str}"
    );

    // Verify customer order detail returns frozen pickup_point
    let order_detail = send(
        &app,
        Call::new(
            Method::GET,
            &format!("/api/store/v1/customer/orders/{order_id}"),
        )
        .cookie(&customer_cookie)
        .forwarded_for("203.0.113.20"),
    )
    .await;
    assert_eq!(order_detail.status, StatusCode::OK);
    assert_eq!(
        order_detail.body["pickup_point"]["name"],
        "TABAC DE LA ROQUETTE"
    );
    assert_eq!(order_detail.body["pickup_point"]["postcode"], "75011");

    // ------------------------------------------------------------------------
    // 5. MR-04 + MR-05 + MR-13: Weight-band & capacity isolation (12 kg vs 20 kg) + ?city= caching
    // ------------------------------------------------------------------------
    // Set product weight to 12 000 g temporarily (1x = 12 kg in 15 kg tier; 2x = 24 kg in 25 kg tier,
    // both inside the same 10–25 kg pricing band!) to prove ZERO false inclusion & ZERO false exclusion.
    sqlx::query("UPDATE products SET weight_grams = 12000 WHERE id = $1")
        .bind(product_id)
        .execute(&owner)
        .await
        .unwrap();
    let add_12kg = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/cart/items")
            .forwarded_for("203.0.113.30")
            .json(json!({ "product_id": product_id, "qty": "1" })),
    )
    .await;
    let tok_12kg = add_12kg.body["cart_token"].as_str().unwrap().to_owned();

    let add_24kg = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/cart/items")
            .forwarded_for("203.0.113.31")
            .json(json!({ "product_id": product_id, "qty": "2" })),
    )
    .await;
    let tok_24kg = add_24kg.body["cart_token"].as_str().unwrap().to_owned();

    soap_mock.search_calls.store(0, Ordering::SeqCst);
    // 12 kg cart -> 15 kg bucket -> gets BOTH 15 kg locker (075112) and 25 kg shop (066974)
    let r_12kg = send(
        &app,
        Call::new(
            Method::GET,
            "/api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75011",
        )
        .cart(&tok_12kg)
        .forwarded_for("203.0.113.30"),
    )
    .await;
    assert_eq!(r_12kg.status, StatusCode::OK);
    assert_eq!(r_12kg.body["points"].as_array().unwrap().len(), 2);
    assert_eq!(soap_mock.search_calls.load(Ordering::SeqCst), 1);

    // 24 kg cart -> 25 kg bucket -> separate cache key -> gets ONLY 25 kg shop (never false inclusion of 15 kg locker!)
    let r_24kg = send(
        &app,
        Call::new(
            Method::GET,
            "/api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75011",
        )
        .cart(&tok_24kg)
        .forwarded_for("203.0.113.31"),
    )
    .await;
    assert_eq!(r_24kg.status, StatusCode::OK);
    let pts_24kg = r_24kg.body["points"].as_array().unwrap();
    assert_eq!(pts_24kg.len(), 1);
    assert_eq!(pts_24kg[0]["id"], "066974");
    assert_eq!(soap_mock.search_calls.load(Ordering::SeqCst), 2);

    // MR-05: repeated ?city=Paris search hits cache without re-calling carrier
    let c1 = send(
        &app,
        Call::new(
            Method::GET,
            "/api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75011&city=Paris",
        )
        .cart(&tok_12kg)
        .forwarded_for("203.0.113.30"),
    )
    .await;
    assert_eq!(c1.status, StatusCode::OK);
    let calls_after_c1 = soap_mock.search_calls.load(Ordering::SeqCst);
    let c2 = send(
        &app,
        Call::new(
            Method::GET,
            "/api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75011&city=PARIS",
        )
        .cart(&tok_12kg)
        .forwarded_for("203.0.113.30"),
    )
    .await;
    assert_eq!(c2.status, StatusCode::OK);
    assert_eq!(
        soap_mock.search_calls.load(Ordering::SeqCst),
        calls_after_c1,
        "repeated normalized ?city= search must hit cache (MR-05)"
    );

    // P14B-014 / P14B-017: eligibility is checked on every search, before the cache. Restricting
    // the relay mode to BE makes a FR search (whose result is cached) answer 422 at once, with no
    // carrier call.
    let restrict = send(
        &app,
        Call::new(Method::PUT, "/api/admin/v1/config/values")
            .admin()
            .origin(None)
            .cookie(&super_cookie)
            .json(json!({
                "scope_type": "channel",
                "scope_id": channel_id,
                "updates": [
                    { "module_id": "shipping_mondial_relay", "path": "allowed_countries", "value": ["BE"] }
                ]
            })),
    )
    .await;
    assert_eq!(
        restrict.status,
        StatusCode::OK,
        "restrict: {:?}",
        restrict.body
    );
    let add_fr = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/cart/items")
            .forwarded_for("203.0.113.40")
            .json(json!({ "product_id": product_id, "qty": "1" })),
    )
    .await;
    let tok_fr = add_fr.body["cart_token"].as_str().unwrap().to_owned();
    let calls_before = soap_mock.search_calls.load(Ordering::SeqCst);
    let fr_off = send(
        &app,
        Call::new(
            Method::GET,
            "/api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75011",
        )
        .cart(&tok_fr)
        .forwarded_for("203.0.113.40"),
    )
    .await;
    assert_eq!(
        fr_off.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{:?}",
        fr_off.body
    );
    assert_eq!(fr_off.code(), "pickup_country_unavailable");
    assert_eq!(fr_off.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(soap_mock.search_calls.load(Ordering::SeqCst), calls_before);

    // ------------------------------------------------------------------------
    // 6. R3: Captured tracing logs at TRACE level contain ZERO secrets / MD5 / PII / postcode+cart
    // ------------------------------------------------------------------------
    let logs = captured.text();
    assert!(!logs.is_empty(), "tracing logs must be captured");
    let hashes = soap_mock.last_security_hashes.lock().unwrap().clone();
    assert!(
        !hashes.is_empty(),
        "SOAP mock must have seen at least one MD5 Security hash"
    );

    for (label, forbidden) in [
        ("enseigne", TEST_ENSEIGNE),
        ("private_key", TEST_PRIVATE_KEY),
        ("recipient_phone_raw", SECRET_RECIPIENT_PHONE),
        ("recipient_phone_e164", SECRET_RECIPIENT_PHONE_E164),
        ("billing_street", SECRET_BILLING_STREET),
    ] {
        assert!(
            !logs.contains(forbidden),
            "R3 log leak detected: {label} appeared in captured tracing logs"
        );
    }
    for hash in &hashes {
        assert!(
            !logs.contains(hash),
            "R3 log leak detected: MD5 Security hash appeared in captured tracing logs"
        );
    }
    for line in logs.lines() {
        assert!(
            !(line.contains("75011")
                && (line.contains(&cart_token) || line.contains(&cust_cart_token))),
            "R3 privacy leak: postcode 75011 logged together with cart token"
        );
    }
}
