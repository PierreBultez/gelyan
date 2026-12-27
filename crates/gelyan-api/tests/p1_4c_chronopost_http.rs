#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint P1.4c HTTP tests through the real Axum router under `gelyan_app`, with the real
//! Chronopost and Mondial Relay carriers both active, each on its own in-process loopback mock.
//! The two mocks share the point id `000101` on purpose.
//!
//! Nothing here proves anything about the real Chronopost service: see the `#[ignore]` live tests
//! of `gelyan-shipping-chronopost`.

use std::io::Write;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use gelyan_api::{AppState, AppStateConfig, CSRF_CLIENT_HEADER, TrustedProxies, build_app_router};
use gelyan_core::{ConfigService, CreateAdminInput, MasterKey, create_admin_user};
use gelyan_ext::GelyanBuilder;
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_shipping_chronopost::ChronopostCarrier;
use gelyan_shipping_mondial_relay::MondialRelayCarrier;
use gelyan_shipping_standard::StandardShippingCarrier;
use serde_json::{Value, json};
use sqlx::PgPool;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

const ORIGIN: &str = "http://localhost:4200";
const ADMIN_PASSWORD: &str = "PickupAdmin!2026";
const ACCOUNT: &str = "91827364";
const PASSWORD: &str = "736455";
const PHONE: &str = "0699887766";
const PHONE_E164: &str = "+33699887766";
const STREET: &str = "99 rue Confidentielle";
const SHARED_POINT: &str = "000101";
const CHR_STATUS: &str = "/api/admin/v1/shipping/pickup-carriers/status";

// ---- Log capture ----------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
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
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// Every log line of this test binary at TRACE level. Global, because `tracing` caches per
/// process whether a call site is watched: a per-thread capture misses lines of parallel tests.
fn captured_logs() -> &'static Captured {
    static LOGS: OnceLock<Captured> = OnceLock::new();
    LOGS.get_or_init(|| {
        let captured = Captured::default();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(captured.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::set_global_default(subscriber).expect("first subscriber");
        captured
    })
}

/// Stands for a removed value, so that its two neighbours never join into a new match.
const REMOVED: char = '~';

/// The logs without the values that differ at every run and may hold any digits by chance: the
/// timestamp opening a line, the `elapsed` and `elapsed_secs` measures of sqlx, and UUIDs.
///
/// Everything else stays as it is, so a plain search still finds a secret stuck to other
/// characters, such as `%3D736455` in an encoded URL or `\n736455` in an escaped body.
fn without_chance_digits(logs: &str) -> String {
    let mut kept = String::with_capacity(logs.len());
    for line in logs.split_inclusive('\n') {
        let mut rest = line;
        if let Some((first, after)) = line.split_once(' ')
            && OffsetDateTime::parse(first, &Rfc3339).is_ok()
        {
            kept.push(REMOVED);
            kept.push(' ');
            rest = after;
        }
        for word in rest.split_inclusive(char::is_whitespace) {
            let text = word.trim_end();
            let measure = text
                .strip_prefix("elapsed=")
                .or_else(|| text.strip_prefix("elapsed_secs="));
            if measure.is_some_and(is_measure) {
                kept.push(REMOVED);
                kept.push_str(&word[text.len()..]);
            } else {
                push_without_uuids(&mut kept, word);
            }
        }
    }
    kept
}

/// `1.736455ms`, `438µs` or `0.000438`, never a bare run of digits.
fn is_measure(value: &str) -> bool {
    value.starts_with(|c: char| c.is_ascii_digit())
        && value.contains(|c: char| !c.is_ascii_digit())
        && value
            .chars()
            .all(|c| c.is_ascii_digit() || ".e-nµms".contains(c))
}

fn push_without_uuids(kept: &mut String, word: &str) {
    const UUID_LEN: usize = 36;
    let mut rest = word;
    while let Some(first) = rest.chars().next() {
        let is_uuid = rest.as_bytes().get(8) == Some(&b'-')
            && rest
                .get(..UUID_LEN)
                .is_some_and(|text| Uuid::try_parse(text).is_ok());
        if is_uuid {
            kept.push(REMOVED);
            rest = &rest[UUID_LEN..];
        } else {
            kept.push(first);
            rest = &rest[first.len_utf8()..];
        }
    }
}

/// Labels of the secrets present in the logs. Only labels, so a failure never prints a secret.
fn leaked<'a>(logs: &str, secrets: &[(&'a str, &str)]) -> Vec<&'a str> {
    let logs = without_chance_digits(logs);
    secrets
        .iter()
        .filter(|(_, secret)| logs.contains(secret))
        .map(|(label, _)| *label)
        .collect()
}

#[test]
fn the_leak_check_finds_a_secret_wherever_it_is() {
    for line in [
        format!("password={PASSWORD}"),
        format!("password=\"{PASSWORD}\" attempt=1"),
        format!("credentials=Credentials {{ password: Some(\"{PASSWORD}\") }}"),
        format!("body={{\"path\":\"credentials.password\",\"value\":\"{PASSWORD}\"}}"),
        format!("body={{\"password\":{PASSWORD}}}"),
        format!("body=\"{{\\\"value\\\":\\\"{PASSWORD}\\\"}}\""),
        format!("body=<soap:Body><password>{PASSWORD}</password></soap:Body>"),
        format!("body=\"<password>\\n{PASSWORD}\\n</password>\""),
        format!("uri=/search?q=password%3D{PASSWORD}"),
        format!("message=refused{PASSWORD}x"),
        // Right next to removed values, or in a field named like one.
        format!("id=0198c1f2-7364-7000-8000-5736455a0b1c{PASSWORD} elapsed=1.5ms"),
        format!("elapsed={PASSWORD} elapsed_secs={PASSWORD}"),
    ] {
        let logs = format!("2026-12-22T12:59:01.000001Z TRACE gelyan: {line}\n");
        assert_eq!(
            leaked(&logs, &[("password", PASSWORD), ("account", ACCOUNT)]),
            ["password"],
            "{}",
            line.replace(PASSWORD, "<password>")
        );
    }
    assert_eq!(
        leaked(
            &format!("first line\n{PASSWORD}\n"),
            &[("password", PASSWORD)]
        ),
        ["password"],
        "a secret alone on a line without timestamp"
    );
}

#[test]
fn the_leak_check_ignores_digits_that_match_by_chance() {
    let logs = "\
        2026-12-22T12:59:01.736455Z DEBUG sqlx::query: summary=\"SELECT 1\" rows_returned=1 \
        elapsed=1.736455ms elapsed_secs=0.001736455\n\
        2026-12-22T12:59:02.000001Z DEBUG sqlx::query: elapsed=736.455µs elapsed_secs=1.736455\n\
        2026-12-22T12:59:02.000002Z TRACE gelyan: cart=0198c1f2-7364-7000-8000-5736455a0b1c \
        path=\"/orders/91827364-7364-4000-8000-a73645500000\"\n";
    assert!(logs.contains(PASSWORD) && logs.contains(ACCOUNT));
    assert!(leaked(logs, &[("password", PASSWORD), ("account", ACCOUNT)]).is_empty());
    assert_eq!(
        without_chance_digits(logs),
        "~ DEBUG sqlx::query: summary=\"SELECT 1\" rows_returned=1 ~ ~\n\
         ~ DEBUG sqlx::query: ~ ~\n\
         ~ TRACE gelyan: cart=~ path=\"/orders/~\"\n",
        "nothing else is removed"
    );
}

// ---- Carrier mocks --------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Normal,
    RefuseAccount,
    /// A firewall in front of the carrier blocks any request holding a city.
    BlockCity,
    RefuseProduct,
    Outage,
    /// Same outage, answered after 1.5 s: room for a change during the call.
    SlowOutage,
    PointRemoved,
}

#[derive(Clone)]
struct Mock {
    mode: Arc<Mutex<Mode>>,
    searches: Arc<AtomicUsize>,
    lookups: Arc<AtomicUsize>,
}

impl Mock {
    fn set(&self, mode: Mode) {
        *self.mode.lock().unwrap() = mode;
    }
    fn searches(&self) -> usize {
        self.searches.load(Ordering::SeqCst)
    }
}

fn tag<'a>(xml: &'a str, name: &str) -> &'a str {
    xml.split_once(&format!("<{name}>"))
        .and_then(|(_, rest)| rest.split_once(&format!("</{name}>")))
        .map_or("", |(value, _)| value)
}

fn chronopost_point(id: &str, name: &str, distance: u32) -> String {
    format!(
        "<listePointRelais><accesPersonneMobiliteReduite>false</accesPersonneMobiliteReduite>\
         <actif>true</actif><adresse1>21 RUE OBERKAMPF</adresse1>\
         <codePays>FR</codePays><codePostal>75011</codePostal>\
         <distanceEnMetre>{distance}</distanceEnMetre><identifiant>{id}</identifiant>\
         <listeHoraireOuverture><jour>1</jour><listeHoraireOuverture><debut>09:00</debut>\
         <fin>19:00</fin></listeHoraireOuverture></listeHoraireOuverture>\
         <localite>PARIS</localite><nom>{name}</nom><poidsMaxi>20000</poidsMaxi></listePointRelais>"
    )
}

async fn chronopost_mock(State(mock): State<Mock>, body: String) -> (StatusCode, String) {
    if *mock.mode.lock().unwrap() == Mode::SlowOutage {
        tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
        return (StatusCode::SERVICE_UNAVAILABLE, String::new());
    }
    let is_lookup = body.contains("rechercheDetailPointChronopost");
    if is_lookup {
        mock.lookups.fetch_add(1, Ordering::SeqCst);
    } else {
        mock.searches.fetch_add(1, Ordering::SeqCst);
    }
    let mode = *mock.mode.lock().unwrap();
    let points = match is_lookup {
        true if tag(&body, "identifiant") == SHARED_POINT => {
            chronopost_point(SHARED_POINT, "EPICERIE PICKUP", 280)
        }
        true => String::new(),
        // Far point first: the sorted answer proves that Gelyan sorts.
        false => {
            chronopost_point("CHR303", "PRESSING PICKUP", 1_870)
                + &chronopost_point(SHARED_POINT, "EPICERIE PICKUP", 280)
        }
    };
    let (code, message, points) = match mode {
        Mode::Outage => return (StatusCode::SERVICE_UNAVAILABLE, String::new()),
        Mode::BlockCity if !tag(&body, "city").is_empty() => {
            return (StatusCode::FORBIDDEN, "blocked".to_owned());
        }
        _ if tag(&body, "accountNumber").is_empty() => (1, "Numéro de compte obligatoire", ""),
        Mode::RefuseAccount => (2, "Compte ou mot de passe invalide", ""),
        Mode::RefuseProduct if !is_lookup => (4, "Produit non autorisé", ""),
        Mode::PointRemoved => (0, "", ""),
        _ => (0, "", points.as_str()),
    };
    let operation = if is_lookup {
        "rechercheDetailPointChronopost"
    } else {
        "recherchePointChronopostInter"
    };
    (
        StatusCode::OK,
        format!(
            "<soap:Envelope xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\"><soap:Body>\
             <n:{operation}Response xmlns:n=\"http://cxf.rechercheBt.soap.chronopost.fr/\"><return>\
             <errorCode>{code}</errorCode><errorMessage>{message}</errorMessage>{points}\
             <qualiteReponse>1</qualiteReponse></return></n:{operation}Response></soap:Body></soap:Envelope>"
        ),
    )
}

async fn mondial_relay_mock(State(mock): State<Mock>, body: String) -> (StatusCode, String) {
    if tag(&body, "NumPointRelais").is_empty() {
        mock.searches.fetch_add(1, Ordering::SeqCst);
    } else {
        mock.lookups.fetch_add(1, Ordering::SeqCst);
    }
    if *mock.mode.lock().unwrap() == Mode::Outage {
        return (StatusCode::SERVICE_UNAVAILABLE, String::new());
    }
    (
        StatusCode::OK,
        format!(
            "<soap:Envelope xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\"><soap:Body>\
             <WSI4_PointRelais_RechercheResponse xmlns=\"http://www.mondialrelay.fr/webservice/\">\
             <WSI4_PointRelais_RechercheResult><STAT>0</STAT><PointsRelais><PointRelais_Details>\
             <STAT>0</STAT><Num>{SHARED_POINT}</Num><LgAdr1>LIBRAIRIE VOLTAIRE</LgAdr1>\
             <LgAdr3>14 BOULEVARD VOLTAIRE</LgAdr3><CP>75011</CP><Ville>PARIS</Ville><Pays>FR</Pays>\
             <Latitude>48,8610000</Latitude><Longitude>2,3701000</Longitude>\
             <TypeActivite>5942</TypeActivite><Distance>320</Distance></PointRelais_Details>\
             </PointsRelais></WSI4_PointRelais_RechercheResult></WSI4_PointRelais_RechercheResponse>\
             </soap:Body></soap:Envelope>"
        ),
    )
}

async fn serve(chronopost: bool) -> (String, Mock) {
    let mock = Mock {
        mode: Arc::new(Mutex::new(Mode::Normal)),
        searches: Arc::default(),
        lookups: Arc::default(),
    };
    let app = if chronopost {
        Router::new().route(
            "/recherchebt-ws-cxf/PointRelaisServiceWS",
            axum::routing::post(chronopost_mock),
        )
    } else {
        Router::new().route(
            "/Web_Services.asmx",
            axum::routing::post(mondial_relay_mock),
        )
    }
    .with_state(mock.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (origin, mock)
}

// ---- Shop -----------------------------------------------------------------------------------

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
}

struct Shop {
    app: Router,
    pool: PgPool,
    chronopost: Mock,
    mondial_relay: Mock,
    /// Minutes added to the Chronopost carrier's clock.
    minutes_later: Arc<AtomicI64>,
    channel_id: Uuid,
    product_id: Uuid,
    admin: String,
    operator: String,
}

/// Who sends the request: a shopper cart (or none) from an IP, or an Admin session.
#[derive(Clone, Copy)]
enum As<'a> {
    Cart(&'a str, &'a str),
    Admin(&'a str),
}

impl Shop {
    /// Demo shop with Mondial Relay configured, Chronopost enabled but without account.
    async fn open(owner: &PgPool) -> Self {
        captured_logs();
        gelyan_core::install_test_catalog(owner)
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
            .unwrap();
        for (email, role) in [
            ("root@gelyan.local", "super_admin"),
            ("ops@gelyan.local", "operator"),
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
            .unwrap();
        }

        let (chr_origin, chronopost) = serve(true).await;
        let (mr_origin, mondial_relay) = serve(false).await;
        let standard = Arc::new(StandardShippingCarrier::with_defaults());
        let schema = GelyanBuilder::new()
            .register_payment_provider(Arc::new(BankTransferProvider::demo()))
            .register_module(standard.clone())
            .register_module(Arc::new(MondialRelayCarrier::with_defaults().unwrap()))
            .register_module(Arc::new(ChronopostCarrier::with_defaults().unwrap()))
            .build()
            .unwrap();
        let config = Arc::new(ConfigService::from_registry(
            pool.clone(),
            MasterKey::generate(),
            &schema,
        ));
        let mr = Arc::new(
            MondialRelayCarrier::with_defaults()
                .unwrap()
                .with_loopback_test_origin(&mr_origin)
                .unwrap()
                .with_config_resolver(config.clone()),
        );
        let minutes_later = Arc::new(AtomicI64::new(0));
        let offset = minutes_later.clone();
        let chr = Arc::new(
            ChronopostCarrier::with_defaults()
                .unwrap()
                .with_loopback_test_origin(&chr_origin)
                .unwrap()
                .with_config_resolver(config.clone())
                .with_clock(Arc::new(move || {
                    time::OffsetDateTime::now_utc()
                        + time::Duration::minutes(offset.load(Ordering::SeqCst))
                })),
        );
        let registry = Arc::new(
            GelyanBuilder::new()
                .register_payment_provider(Arc::new(BankTransferProvider::demo()))
                .register_module(standard.clone())
                .register_shipping_carrier(standard)
                .register_module(mr.clone())
                .register_shipping_carrier(mr)
                .register_module(chr.clone())
                .register_shipping_carrier(chr)
                .build()
                .unwrap(),
        );
        let state = AppState::new(
            pool.clone(),
            registry,
            config,
            AppStateConfig {
                demo_mode: true,
                cookie_secure: false,
                terms_version: Some("v1.0-fr".to_owned()),
                trusted_proxies: TrustedProxies::parse("127.0.0.1/32").unwrap(),
                ..AppStateConfig::default()
            },
        )
        .with_pickup_rate_limits(60, 4);
        let channel_id = sqlx::query_scalar("SELECT id FROM channels LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
        let product_id = sqlx::query_scalar(
            "SELECT p.id FROM products p JOIN inventory_items ii ON ii.product_id = p.id
              WHERE p.status = 'active' AND p.product_type = 'simple'
                AND ii.quantity - ii.reserved_qty >= 5 ORDER BY p.id LIMIT 1",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let mut shop = Self {
            app: build_app_router(state, &[], None),
            pool,
            chronopost,
            mondial_relay,
            minutes_later,
            channel_id,
            product_id,
            admin: String::new(),
            operator: String::new(),
        };
        shop.admin = shop.login("root@gelyan.local").await;
        shop.operator = shop.login("ops@gelyan.local").await;
        shop.configure(json!([
            { "module_id": "shipping_mondial_relay", "path": "enabled", "value": true },
            { "module_id": "shipping_mondial_relay", "path": "credentials.enseigne", "value": "SECRETP1" },
            { "module_id": "shipping_mondial_relay", "path": "credentials.private_key", "value": "MR_PRIVATE_KEY" },
            { "module_id": "shipping_chronopost", "path": "enabled", "value": true }
        ]))
        .await;
        shop
    }

    async fn send(&self, method: Method, uri: &str, who: As<'_>, body: Option<Value>) -> Reply {
        let mut b = Request::builder().method(method).uri(uri);
        b = match who {
            As::Cart(token, ip) => {
                let b = b
                    .header(header::ORIGIN, ORIGIN)
                    .header("x-forwarded-for", ip);
                if token.is_empty() {
                    b
                } else {
                    b.header("x-cart-token", token)
                }
            }
            As::Admin(cookie) => b
                .header(CSRF_CLIENT_HEADER, "gelyan-admin-test")
                .header(header::COOKIE, cookie),
        };
        let mut request = match body {
            Some(body) => b
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string())),
            None => b.body(Body::empty()),
        }
        .unwrap();
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [127, 0, 0, 1],
                40000,
            ))));
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        Reply {
            status,
            headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    async fn login(&self, email: &str) -> String {
        let r = self
            .send(
                Method::POST,
                "/api/admin/v1/auth/login",
                As::Admin(""),
                Some(json!({ "email": email, "password": ADMIN_PASSWORD })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK);
        let cookie = r.headers[header::SET_COOKIE].to_str().unwrap();
        cookie.split(';').next().unwrap().to_owned()
    }

    async fn configure(&self, updates: Value) {
        let r = self
            .send(
                Method::PUT,
                "/api/admin/v1/config/values",
                As::Admin(&self.admin),
                Some(json!({ "scope_type": "channel", "scope_id": self.channel_id, "updates": updates })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    }

    /// Move the Chronopost carrier's clock forward.
    fn later(&self, minutes: i64) {
        self.minutes_later.fetch_add(minutes, Ordering::SeqCst);
    }

    async fn configure_chronopost_account(&self) {
        self.configure(json!([
            { "module_id": "shipping_chronopost", "path": "credentials.account_number", "value": ACCOUNT },
            { "module_id": "shipping_chronopost", "path": "credentials.password", "value": PASSWORD },
            { "module_id": "shipping_chronopost", "path": "product_code", "value": "T1" }
        ]))
        .await;
    }

    /// Connection test of a carrier by the super administrator.
    async fn test_connection(&self, carrier: &str) -> Reply {
        let uri = format!(
            "/api/admin/v1/shipping/pickup-carriers/{carrier}/test?channel_id={}",
            self.channel_id
        );
        self.send(Method::POST, &uri, As::Admin(&self.admin), None)
            .await
    }

    async fn carrier_status(&self, carrier: &str) -> Value {
        let uri = format!("{CHR_STATUS}?channel_id={}", self.channel_id);
        let r = self
            .send(Method::GET, &uri, As::Admin(&self.admin), None)
            .await;
        assert_eq!(r.status, StatusCode::OK);
        let carriers = r.body["carriers"].as_array().unwrap();
        carriers
            .iter()
            .find(|c| c["carrier_code"] == carrier)
            .expect("registered carrier")
            .clone()
    }

    async fn new_cart(&self, ip: &str) -> String {
        let r = self
            .send(
                Method::POST,
                "/api/store/v1/cart/items",
                As::Cart("", ip),
                Some(json!({ "product_id": self.product_id, "qty": "1" })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK);
        r.body["cart_token"].as_str().unwrap().to_owned()
    }

    /// Carrier codes offered at checkout, in order.
    async fn offered(&self, cart: &str, ip: &str) -> Vec<String> {
        let r = self
            .send(
                Method::GET,
                "/api/store/v1/cart/shipping-rates",
                As::Cart(cart, ip),
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "checkout never fails");
        let mut codes: Vec<String> = r.body["rates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|rate| rate["carrier_code"].as_str().unwrap().to_owned())
            .collect();
        codes.sort();
        codes.dedup();
        codes
    }

    async fn search(&self, carrier: &str, postcode: &str, cart: &str, ip: &str) -> Reply {
        let method = if carrier == "chronopost" {
            "pickup"
        } else {
            "relay"
        };
        let uri = format!(
            "/api/store/v1/pickup-points?carrier={carrier}&method={method}&country=FR&postcode={postcode}"
        );
        self.send(Method::GET, &uri, As::Cart(cart, ip), None).await
    }

    async fn select(&self, carrier: &str, point: Option<&str>, cart: &str, ip: &str) -> Reply {
        let method = if carrier == "chronopost" {
            "pickup"
        } else {
            "relay"
        };
        let mut body = json!({ "carrier_code": carrier, "method_code": method });
        if let Some(point) = point {
            body["pickup_point_id"] = json!(point);
            body["pickup_country_code"] = json!("FR");
        }
        self.send(
            Method::PUT,
            "/api/store/v1/cart/shipping",
            As::Cart(cart, ip),
            Some(body),
        )
        .await
    }

    async fn place(&self, total: &Value, cart: &str, ip: &str) -> Reply {
        let address = json!({
            "first_name": "Camille", "last_name": "Laurent", "street_line1": STREET,
            "city": "Paris", "postcode": "75001", "country_code": "FR"
        });
        self.send(
            Method::POST,
            "/api/store/v1/checkout/place-order",
            As::Cart(cart, ip),
            Some(json!({
                "customer_email": "relais@example.test",
                "customer_first_name": "Camille",
                "customer_last_name": "Laurent",
                "billing_address": address,
                "payment_provider_code": "bank_transfer",
                "terms_accepted": true,
                "terms_version": "v1.0-fr",
                "expected_grand_total": total,
                "expected_pickup_point_id": SHARED_POINT,
                "expected_pickup_country_code": "FR",
                "pickup_recipient": { "first_name": "Camille", "last_name": "Laurent", "phone": PHONE }
            })),
        )
        .await
    }
}

const ALL: [&str; 3] = ["chronopost", "mondial_relay", "standard"];
const WITHOUT_CHRONOPOST: [&str; 2] = ["mondial_relay", "standard"];

// ---- Tests ----------------------------------------------------------------------------------

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn r4_account_problems_hide_only_chronopost_and_the_admin_test_explains_them(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let ip = "203.0.113.10";
    let cart = shop.new_cart(ip).await;

    // No account: hidden from checkout, explained in the Admin.
    let status = shop.carrier_status("chronopost").await;
    assert_eq!(status["status"], "missing_credentials");
    assert_eq!(status["config_module_id"], "shipping_chronopost");
    assert_eq!(shop.offered(&cart, ip).await, WITHOUT_CHRONOPOST);
    let hidden = shop.search("chronopost", "75011", &cart, ip).await;
    assert_ne!(hidden.status, StatusCode::OK);
    assert_eq!(
        shop.chronopost.searches(),
        0,
        "no shopper call without account"
    );
    let test = shop.test_connection("chronopost").await;
    assert_eq!(test.status, StatusCode::OK);
    assert_eq!(test.body["ok"], false);
    assert_eq!(test.body["status"], "account_required");
    assert!(
        test.body["message"]
            .as_str()
            .unwrap()
            .contains("Recherche impossible sans compte")
    );

    // Complete and accepted.
    shop.configure_chronopost_account().await;
    let test = shop.test_connection("chronopost").await;
    assert_eq!(
        (&test.body["ok"], &test.body["status"]),
        (&json!(true), &json!("ready"))
    );
    assert!(
        test.body["message"]
            .as_str()
            .unwrap()
            .contains("a accepté la recherche de test")
    );
    assert_eq!(test.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(shop.offered(&cart, ip).await, ALL);

    // Secrets are write-only.
    let uri = format!(
        "/api/admin/v1/config/values?scope_type=channel&scope_id={}",
        shop.channel_id
    );
    let values = shop
        .send(Method::GET, &uri, As::Admin(&shop.admin), None)
        .await
        .body
        .to_string();
    assert!(values.contains("shipping_chronopost"));
    assert!(!values.contains(ACCOUNT) && !values.contains(PASSWORD));

    // Refused during a shopper search: a 503 for this search, then the method disappears.
    shop.chronopost.set(Mode::RefuseAccount);
    let refused = shop.search("chronopost", "75011", &cart, ip).await;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refused.code(), "pickup_search_unavailable");
    assert_eq!(shop.offered(&cart, ip).await, WITHOUT_CHRONOPOST);
    assert_eq!(
        shop.carrier_status("chronopost").await["status"],
        "credentials_refused"
    );
    assert_eq!(
        shop.search("mondial_relay", "75011", &cart, ip)
            .await
            .status,
        StatusCode::OK,
        "Mondial Relay is not affected"
    );
    let test = shop.test_connection("chronopost").await;
    assert_eq!(test.body["status"], "credentials_refused");
    assert!(!test.body.to_string().contains(ACCOUNT));

    // Accepted again: a successful test brings the method back at once.
    shop.chronopost.set(Mode::Normal);
    assert_eq!(shop.test_connection("chronopost").await.body["ok"], true);
    assert_eq!(shop.offered(&cart, ip).await, ALL);

    // Refused product, then an outage: the first hides the method, the second does not.
    shop.chronopost.set(Mode::RefuseProduct);
    let test = shop.test_connection("chronopost").await;
    assert_eq!(test.body["status"], "product_code_refused");
    assert_eq!(shop.offered(&cart, ip).await, WITHOUT_CHRONOPOST);
    shop.chronopost.set(Mode::Normal);
    shop.test_connection("chronopost").await;
    shop.chronopost.set(Mode::Outage);
    let test = shop.test_connection("chronopost").await;
    assert_eq!(test.body["status"], "unavailable");
    assert!(
        test.body["message"]
            .as_str()
            .unwrap()
            .contains("Service indisponible")
    );
    assert_eq!(shop.offered(&cart, ip).await, ALL);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn admin_connection_test_is_reserved_and_rate_limited(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    shop.configure_chronopost_account().await;

    let uri = "/api/admin/v1/shipping/pickup-carriers/chronopost/test";
    let operator = shop
        .send(Method::POST, uri, As::Admin(&shop.operator), None)
        .await;
    assert_eq!(operator.status, StatusCode::FORBIDDEN);
    let anonymous = shop.send(Method::POST, uri, As::Admin(""), None).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        shop.test_connection("nobody").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(shop.chronopost.searches(), 0);

    // 10 tests for this administrator, whatever the carrier.
    for i in 0..10 {
        let carrier = if i % 2 == 0 {
            "chronopost"
        } else {
            "mondial_relay"
        };
        assert_eq!(shop.test_connection(carrier).await.status, StatusCode::OK);
    }
    let limited = shop.test_connection("chronopost").await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited.code(), "too_many_requests");
    assert!(limited.headers.contains_key(header::RETRY_AFTER));
    assert_eq!(shop.chronopost.searches(), 5);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn r1_r3_both_carriers_have_their_own_cache_outages_and_shared_limits(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    shop.configure_chronopost_account().await;
    let ip = "203.0.113.20";
    let cart = shop.new_cart(ip).await;

    let chr = shop.search("chronopost", "75011", &cart, ip).await;
    assert_eq!(chr.status, StatusCode::OK, "{:?}", chr.body);
    assert_eq!(chr.headers[header::CACHE_CONTROL], "no-store");
    let points = chr.body["points"].as_array().unwrap();
    assert_eq!(
        points
            .iter()
            .map(|p| p["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [SHARED_POINT, "CHR303"],
        "sorted by distance"
    );
    assert_eq!(points[0]["distance_display"], "280 m");
    assert_eq!(points[1]["distance_display"], "1,9 km");
    assert_eq!(
        points[0]["opening_hours"][0]["hours_display"],
        "09:00 – 19:00"
    );
    // The mock lists Monday only: the other days are unknown, not closed.
    assert_eq!(
        points[0]["opening_hours"][6]["hours_display"],
        "Non communiqué"
    );

    // Same postcode and same point id at the other carrier: its own call, its own point.
    let mr = shop.search("mondial_relay", "75011", &cart, ip).await;
    assert_eq!(mr.body["points"][0]["id"], SHARED_POINT);
    assert_eq!(mr.body["points"][0]["name"], "LIBRAIRIE VOLTAIRE");
    let again = shop.search("chronopost", "75011", &cart, ip).await;
    assert_eq!(again.body["points"][0]["name"], "EPICERIE PICKUP");
    assert_eq!(
        (shop.chronopost.searches(), shop.mondial_relay.searches()),
        (1, 1),
        "the second Chronopost search is cached"
    );

    // The 4 searches allowed for a cart are counted across carriers.
    assert_eq!(
        shop.search("mondial_relay", "75011", &cart, ip)
            .await
            .status,
        StatusCode::OK
    );
    for carrier in ["chronopost", "mondial_relay"] {
        let limited = shop.search(carrier, "75011", &cart, ip).await;
        assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
    }

    // One carrier down: the other one and home delivery stay available.
    let cart = shop.new_cart(ip).await;
    shop.chronopost.set(Mode::Outage);
    let down = shop.search("chronopost", "75001", &cart, ip).await;
    assert_eq!(down.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(down.code(), "pickup_search_unavailable");
    assert_eq!(
        shop.search("mondial_relay", "75001", &cart, ip)
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(shop.offered(&cart, ip).await, ALL);
    shop.chronopost.set(Mode::Normal);
    shop.mondial_relay.set(Mode::Outage);
    assert_eq!(
        shop.search("mondial_relay", "69001", &cart, ip)
            .await
            .status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        shop.search("chronopost", "69001", &cart, ip).await.status,
        StatusCode::OK
    );
}

/// P14C-001: after a change of contract product, neither a cached search nor a point chosen
/// directly may lead to an order with a product the carrier refuses.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_new_contract_product_is_proven_before_any_order(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    shop.configure_chronopost_account().await;
    let ip = "203.0.113.35";
    let cart = shop.new_cart(ip).await;
    assert_eq!(
        shop.search("chronopost", "75011", &cart, ip).await.status,
        StatusCode::OK
    );

    shop.configure(json!([
        { "module_id": "shipping_chronopost", "path": "product_code", "value": "T2" }
    ]))
    .await;
    shop.chronopost.set(Mode::RefuseProduct);
    let searches = shop.chronopost.searches();
    let again = shop.search("chronopost", "75011", &cart, ip).await;
    assert_eq!(
        again.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{:?}",
        again.body
    );
    assert!(
        shop.chronopost.searches() > searches,
        "never served from the old cache"
    );

    // A point chosen without searching first is refused too, and nothing is ordered.
    let other = shop.new_cart("203.0.113.36").await;
    let direct = shop
        .select("chronopost", Some(SHARED_POINT), &other, "203.0.113.36")
        .await;
    assert!(!direct.status.is_success(), "{:?}", direct.body);
    assert_eq!(
        shop.offered(&other, "203.0.113.36").await,
        WITHOUT_CHRONOPOST
    );
    let orders: i64 = sqlx::query_scalar("SELECT count(*) FROM orders")
        .fetch_one(&shop.pool)
        .await
        .unwrap();
    assert_eq!(orders, 0);
}

/// P14C-001 (counter-review): a point proven under one contract never uses the outage tolerance
/// once the merchant changed the contract, even though it was chosen less than 24 hours ago.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn an_outage_never_carries_a_proof_across_a_contract_change(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    shop.configure_chronopost_account().await;
    let ip = "203.0.113.38";
    let cart = shop.new_cart(ip).await;
    let chosen = shop
        .select("chronopost", Some(SHARED_POINT), &cart, ip)
        .await;
    assert_eq!(chosen.status, StatusCode::OK, "{:?}", chosen.body);
    let total = chosen.body["cart"]["grand_total"].clone();

    shop.configure(json!([
        { "module_id": "shipping_chronopost", "path": "product_code", "value": "T2" }
    ]))
    .await;
    shop.chronopost.set(Mode::Outage);
    let refused = shop.place(&total, &cart, ip).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    assert_eq!(refused.code(), "pickup_point_unavailable");
    let orders: i64 = sqlx::query_scalar("SELECT count(*) FROM orders")
        .fetch_one(&shop.pool)
        .await
        .unwrap();
    assert_eq!(orders, 0);

    // Control: without a contract change, the same outage keeps the tolerance.
    let cart = shop.new_cart(ip).await;
    shop.chronopost.set(Mode::Normal);
    shop.configure(json!([
        { "module_id": "shipping_chronopost", "path": "product_code", "value": "T1" }
    ]))
    .await;
    let chosen = shop
        .select("chronopost", Some(SHARED_POINT), &cart, ip)
        .await;
    assert_eq!(chosen.status, StatusCode::OK, "{:?}", chosen.body);
    shop.chronopost.set(Mode::Outage);
    let placed = shop
        .place(&chosen.body["cart"]["grand_total"], &cart, ip)
        .await;
    assert_eq!(placed.status, StatusCode::CREATED, "{:?}", placed.body);
}

/// P14C-001 (second counter-read): a contract saved while the order waits for the carrier never
/// lets the outage tolerance through, whatever the order of the two.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_contract_saved_during_the_recheck_refuses_the_tolerance(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    shop.configure_chronopost_account().await;
    let ip = "203.0.113.39";
    let cart = shop.new_cart(ip).await;
    let chosen = shop
        .select("chronopost", Some(SHARED_POINT), &cart, ip)
        .await;
    assert_eq!(chosen.status, StatusCode::OK, "{:?}", chosen.body);
    let total = chosen.body["cart"]["grand_total"].clone();

    shop.chronopost.set(Mode::SlowOutage);
    let (placed, ()) = tokio::join!(shop.place(&total, &cart, ip), async {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        shop.configure(json!([
            { "module_id": "shipping_chronopost", "path": "product_code", "value": "T2" }
        ]))
        .await;
    });
    assert_eq!(placed.status, StatusCode::CONFLICT, "{:?}", placed.body);
    assert_eq!(placed.code(), "pickup_point_unavailable");
    let orders: i64 = sqlx::query_scalar("SELECT count(*) FROM orders")
        .fetch_one(&shop.pool)
        .await
        .unwrap();
    assert_eq!(orders, 0);
}

/// P14C-004: a secret that cannot be decrypted takes Chronopost out, never the other modes,
/// whether Chronopost is enabled or not.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn an_unreadable_chronopost_secret_never_blocks_checkout(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    shop.configure_chronopost_account().await;
    let ip = "203.0.113.37";
    let cart = shop.new_cart(ip).await;
    assert_eq!(shop.offered(&cart, ip).await, ALL);
    sqlx::query(
        "UPDATE config_values SET encrypted_value = decode('00', 'hex') || encrypted_value
          WHERE module_id = 'shipping_chronopost' AND path = 'credentials.password'",
    )
    .execute(&owner)
    .await
    .unwrap();
    let lookups = shop.chronopost.lookups.load(Ordering::SeqCst);
    assert_eq!(shop.offered(&cart, ip).await, WITHOUT_CHRONOPOST);
    assert_eq!(
        shop.carrier_status("chronopost").await["status"],
        "unavailable"
    );
    shop.configure(json!([
        { "module_id": "shipping_chronopost", "path": "enabled", "value": false }
    ]))
    .await;
    assert_eq!(shop.offered(&cart, ip).await, WITHOUT_CHRONOPOST);
    assert_eq!(
        shop.carrier_status("chronopost").await["status"],
        "disabled"
    );
    assert_eq!(shop.chronopost.lookups.load(Ordering::SeqCst), lookups);
    let leaks = leaked(&captured_logs().text(), &[("password", PASSWORD)]);
    assert!(leaks.is_empty(), "leaked in the logs: {leaks:?}");

    // Entering the password again brings the method back.
    shop.configure(json!([
        { "module_id": "shipping_chronopost", "path": "enabled", "value": true },
        { "module_id": "shipping_chronopost", "path": "credentials.password", "value": PASSWORD }
    ]))
    .await;
    assert_eq!(shop.offered(&cart, ip).await, ALL);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn r2_switching_carriers_leaves_no_ghost_point_and_logs_stay_quiet(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    shop.configure_chronopost_account().await;
    let ip = "203.0.113.30";
    let cart = shop.new_cart(ip).await;

    let mr = shop
        .select("mondial_relay", Some(SHARED_POINT), &cart, ip)
        .await;
    assert_eq!(mr.status, StatusCode::OK, "{:?}", mr.body);
    assert_eq!(
        mr.body["cart"]["pickup_point_snapshot"]["carrier_code"],
        "mondial_relay"
    );

    // Choosing the other carrier drops the point, even though both use the same id.
    let bare = shop.select("chronopost", None, &cart, ip).await;
    assert_eq!(bare.status, StatusCode::OK, "{:?}", bare.body);
    assert_eq!(bare.body["cart"]["shipping_carrier_code"], "chronopost");
    assert!(bare.body["cart"]["pickup_point_snapshot"].is_null());
    let no_point = shop
        .place(&bare.body["cart"]["grand_total"], &cart, ip)
        .await;
    assert!(!no_point.status.is_success());

    let chr = shop
        .select("chronopost", Some(SHARED_POINT), &cart, ip)
        .await;
    assert_eq!(chr.status, StatusCode::OK, "{:?}", chr.body);
    let snapshot = &chr.body["cart"]["pickup_point_snapshot"];
    assert_eq!(snapshot["carrier_code"], "chronopost");
    assert_eq!(snapshot["name"], "EPICERIE PICKUP");

    // The point is gone at the last moment: refused, and the selection is cleared.
    shop.chronopost.set(Mode::PointRemoved);
    let total = chr.body["cart"]["grand_total"].clone();
    let gone = shop.place(&total, &cart, ip).await;
    assert_eq!(gone.status, StatusCode::CONFLICT);
    assert_eq!(gone.code(), "pickup_point_unavailable");
    // A refused account is a refusal too, never an outage to tolerate.
    shop.chronopost.set(Mode::Normal);
    shop.select("chronopost", Some(SHARED_POINT), &cart, ip)
        .await;
    shop.chronopost.set(Mode::RefuseAccount);
    // Past the one-a-minute pace of the synthetic search that proved the product at selection.
    shop.later(2);
    let refused = shop.place(&total, &cart, ip).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    // Confirmed without any shopper input, the refusal withdraws the method (REV-06).
    assert_eq!(shop.offered(&cart, ip).await, WITHOUT_CHRONOPOST);

    shop.chronopost.set(Mode::Normal);
    assert_eq!(shop.test_connection("chronopost").await.body["ok"], true);
    shop.select("chronopost", Some(SHARED_POINT), &cart, ip)
        .await;
    let placed = shop.place(&total, &cart, ip).await;
    assert_eq!(placed.status, StatusCode::CREATED, "{:?}", placed.body);
    let order_id = placed.body["order_id"].as_str().unwrap();
    let uri = format!("/api/admin/v1/orders/{order_id}");
    let order = shop
        .send(Method::GET, &uri, As::Admin(&shop.admin), None)
        .await;
    assert_eq!(order.status, StatusCode::OK);
    let frozen = order.body.to_string();
    assert!(frozen.contains("EPICERIE PICKUP") && !frozen.contains("LIBRAIRIE VOLTAIRE"));
    let (carrier, method): (String, String) = sqlx::query_as(
        "SELECT pickup_point_snapshot ->> 'carrier_code', pickup_point_snapshot ->> 'method_code'
           FROM orders WHERE id = $1::uuid",
    )
    .bind(order_id)
    .fetch_one(&shop.pool)
    .await
    .unwrap();
    assert_eq!(
        (carrier.as_str(), method.as_str()),
        ("chronopost", "pickup")
    );

    // Outage during a search on an active cart, outside the cache, then during a test, to log
    // those paths too (P14C-018).
    let active = shop.new_cart(ip).await;
    shop.chronopost.set(Mode::Outage);
    let searches = shop.chronopost.searches();
    let down = shop.search("chronopost", "75020", &active, ip).await;
    assert_eq!(
        down.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{:?}",
        down.body
    );
    assert_eq!(
        shop.chronopost.searches(),
        searches + 1,
        "the search reached the carrier"
    );
    shop.test_connection("chronopost").await;

    let logs = captured_logs().text();
    assert!(
        logs.contains("chronopost refused the account")
            && logs.contains("chronopost answer unusable"),
        "the capture sees the carrier's log lines"
    );
    let leaks = leaked(
        &logs,
        &[
            ("account", ACCOUNT),
            ("password", PASSWORD),
            ("phone", PHONE),
            ("phone E.164", PHONE_E164),
            ("street", STREET),
            ("SOAP body", "accountNumber"),
            ("SOAP envelope", "soap:Envelope"),
            ("carrier message", "mot de passe invalide"),
        ],
    );
    assert!(leaks.is_empty(), "leaked in the logs: {leaks:?}");
    for line in logs.lines().filter(|line| line.contains(&cart)) {
        assert!(
            leaked(line, &[("postcode", "75011")]).is_empty(),
            "postcode logged together with the cart token"
        );
    }
}

/// REV-01: an anonymous shopper cannot withdraw the method for the others.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_hostile_city_never_withdraws_the_method(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    shop.configure_chronopost_account().await;
    let (hostile_ip, ip) = ("203.0.113.40", "203.0.113.41");
    let hostile = shop.new_cart(hostile_ip).await;
    let cart = shop.new_cart(ip).await;
    shop.chronopost.set(Mode::BlockCity);
    let uri = |city: &str| {
        format!(
            "/api/store/v1/pickup-points?carrier=chronopost&method=pickup&country=FR&postcode=75011&city={city}"
        )
    };
    let blocked = shop
        .send(
            Method::GET,
            &uri("x%27%20UNION%20SELECT%201--"),
            As::Cart(&hostile, hostile_ip),
            None,
        )
        .await;
    assert_eq!(blocked.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(shop.carrier_status("chronopost").await["status"], "ready");
    assert_eq!(shop.offered(&cart, ip).await, ALL);
    assert_eq!(
        shop.search("chronopost", "75011", &cart, ip).await.status,
        StatusCode::OK
    );

    let before = shop.chronopost.searches();
    let long = shop
        .send(
            Method::GET,
            &uri(&"a".repeat(101)),
            As::Cart(&hostile, hostile_ip),
            None,
        )
        .await;
    assert_eq!(long.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(long.code(), "invalid_city");
    assert_eq!(shop.chronopost.searches(), before);
}

/// Each pick-up carrier works alone, next to home delivery.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn each_carrier_works_without_the_other(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    shop.configure_chronopost_account().await;
    let ip = "203.0.113.50";
    for (off, on) in [
        ("mondial_relay", "chronopost"),
        ("chronopost", "mondial_relay"),
    ] {
        let toggle = |value: bool| json!([{ "module_id": format!("shipping_{off}"), "path": "enabled", "value": value }]);
        shop.configure(toggle(false)).await;
        let cart = shop.new_cart(ip).await;
        assert_eq!(shop.offered(&cart, ip).await, [on, "standard"]);
        assert_ne!(
            shop.search(off, "75011", &cart, ip).await.status,
            StatusCode::OK
        );
        let chosen = shop.select(on, Some(SHARED_POINT), &cart, ip).await;
        assert_eq!(chosen.status, StatusCode::OK, "{:?}", chosen.body);
        let placed = shop
            .place(&chosen.body["cart"]["grand_total"], &cart, ip)
            .await;
        assert_eq!(placed.status, StatusCode::CREATED, "{:?}", placed.body);
        shop.configure(toggle(true)).await;
    }
}
