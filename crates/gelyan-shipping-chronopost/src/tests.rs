//! Unit, property and loopback-HTTP tests. Every XML body is an original fixture written from the
//! public WSDL; no account, password or point below exists.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::time::Instant;

use super::*;
use gelyan_ext::{PickupPointKind, classify_carrier_error};
use gelyan_types::CurrencyCode;
use proptest::prelude::*;
use time::macros::{date, datetime};

const ACCOUNT: &str = "10203040";
const PASSWORD: &str = "505152";
const NOW: OffsetDateTime = datetime!(2026-12-14 09:00 UTC);
const TODAY: time::Date = date!(2026 - 12 - 14);

fn full_config() -> ChronopostConfig {
    ChronopostConfig {
        enabled: true,
        account_number: Some(ACCOUNT.to_owned()),
        password: Some(PASSWORD.to_owned()),
        product_code: ProductCode::parse("T1"),
        ..ChronopostConfig::default()
    }
}

struct Point {
    id: &'static str,
    distance: &'static str,
    weight: &'static str,
    active: &'static str,
    country: &'static str,
    postcode: &'static str,
    extra: String,
}

impl Default for Point {
    fn default() -> Self {
        Self {
            id: "7501A",
            distance: "320",
            weight: "20000",
            active: "true",
            country: "FR",
            postcode: "75011",
            extra: String::new(),
        }
    }
}

impl Point {
    fn xml(&self) -> String {
        format!(
            "<listePointRelais><accesPersonneMobiliteReduite>false</accesPersonneMobiliteReduite>\
             <actif>{}</actif><adresse1>9 RUE DES TESTS</adresse1><codePays>{}</codePays>\
             <codePostal>{}</codePostal><distanceEnMetre>{}</distanceEnMetre>\
             <identifiant>{}</identifiant>{}<localite>PARIS</localite><nom>RELAIS {}</nom>\
             <poidsMaxi>{}</poidsMaxi></listePointRelais>",
            self.active,
            self.country,
            self.postcode,
            self.distance,
            self.id,
            self.extra,
            self.id,
            self.weight
        )
    }
}

fn answer(code: &str, message: &str, points: &[Point]) -> String {
    let points: String = points.iter().map(Point::xml).collect();
    let message = if message.is_empty() {
        String::new()
    } else {
        format!("<errorMessage>{message}</errorMessage>")
    };
    format!(
        "<soap:Envelope xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\"><soap:Body>\
         <ns1:recherchePointChronopostInterResponse xmlns:ns1=\"{}\"><return>\
         <errorCode>{code}</errorCode>{message}{points}<qualiteReponse>1</qualiteReponse></return>\
         </ns1:recherchePointChronopostInterResponse></soap:Body></soap:Envelope>",
        soap::SERVICE_NAMESPACE
    )
}

fn fault(code: &str, text: &str) -> String {
    format!(
        "<soap:Envelope xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\"><soap:Body>\
         <soap:Fault><faultcode>soap:{code}</faultcode><faultstring>{text}</faultstring>\
         </soap:Fault></soap:Body></soap:Envelope>"
    )
}

fn read(status: u16, body: &str) -> Result<Vec<PickupPoint>, Refusal> {
    soap::read_reply(
        &SoapReply {
            status,
            body: body.as_bytes().to_vec(),
        },
        TODAY,
        soap::Operation::Search,
        None,
    )
}

fn one(point: Point) -> Option<PickupPoint> {
    read(200, &answer("0", "", &[point])).unwrap().pop()
}

fn with_extra(extra: &str) -> Option<PickupPoint> {
    one(Point {
        extra: extra.to_owned(),
        ..Point::default()
    })
}

// ---- Loopback server ------------------------------------------------------------------------

type Reply = (u16, String);

/// Answers each POST with `respond(request body)`; returns its origin and a call counter.
fn serve(respond: impl Fn(&str) -> Reply + Send + 'static) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut raw = Vec::new();
            let mut buf = [0_u8; 4096];
            let body = loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).into_owned();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length: ")?
                                .parse()
                                .ok()
                        })
                        .unwrap_or(0_usize);
                    if body.len() >= len {
                        break body.to_owned();
                    }
                }
                if n == 0 {
                    break String::new();
                }
            };
            counter.fetch_add(1, Ordering::SeqCst);
            let (status, reply) = respond(&body);
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
    });
    (origin, calls)
}

fn carrier(config: ChronopostConfig, origin: &str) -> ChronopostCarrier {
    ChronopostCarrier::new(config)
        .unwrap()
        .with_loopback_test_origin(origin)
        .unwrap()
        .with_clock(Arc::new(|| NOW))
}

fn paris_search() -> PickupPointSearch {
    PickupPointSearch {
        carrier_code: CHRONOPOST_CARRIER_CODE.to_owned(),
        method_code: METHOD_PICKUP.to_owned(),
        country_code: "FR".to_owned(),
        postcode: "75011".to_owned(),
        city: None,
        total_weight_grams: 1_000,
        max_results: 10,
    }
}

async fn search(c: &ChronopostCarrier) -> Result<Vec<PickupPoint>, CarrierErrorCategory> {
    c.search_pickup_points(Uuid::nil(), Uuid::nil(), &paris_search())
        .await
        .map_err(|e| classify_carrier_error(&e).unwrap())
}

async fn status(c: &ChronopostCarrier) -> PickupCarrierStatus {
    c.pickup_connection_status(Uuid::nil(), Uuid::nil()).await
}

async fn probe(c: &ChronopostCarrier) -> PickupConnectionOutcome {
    c.test_pickup_connection(Uuid::nil(), Uuid::nil())
        .await
        .unwrap()
}

fn rate_request(weight: i64) -> ShippingRateRequest {
    ShippingRateRequest {
        channel_id: Uuid::nil(),
        store_id: Uuid::nil(),
        store_locale: "fr-FR".to_owned(),
        destination_country: "FR".to_owned(),
        destination_postcode: None,
        destination_is_eu_member: true,
        destination_is_eu_vat_territory: true,
        currency: CurrencyCode::parse("EUR").unwrap(),
        currency_minor_units: 2,
        subtotal_excl_tax: Decimal::new(50_00, 2),
        subtotal_incl_tax: Decimal::new(60_00, 2),
        total_weight_grams: weight,
        item_count: 1,
        channel_tax_included: true,
    }
}

// ---- Requests -------------------------------------------------------------------------------

#[test]
fn search_envelope_follows_the_wsdl_order_and_escapes_input() {
    let credentials = full_config().valid_credentials().unwrap();
    let product = ProductCode::parse("t1").unwrap();
    let xml = soap::SearchRequest {
        credentials: Some(&credentials),
        product_code: Some(&product),
        postcode: "75011",
        city: Some("L'<Haÿ> & Co"),
        country_code: "FR",
        weight_grams: 1_250,
        shipping_date: date!(2026 - 01 - 05),
        max_points: 10,
    }
    .envelope()
    .unwrap();
    let root = gelyan_shipping_support::parse_xml_tree(xml.as_bytes()).unwrap();
    let op = &root.child("Body").unwrap().children[0];
    assert_eq!(op.name, "recherchePointChronopostInter");
    let fields: Vec<(&str, &str)> = op
        .children
        .iter()
        .map(|c| (c.name.as_str(), c.text.as_str()))
        .collect();
    assert_eq!(
        fields,
        [
            ("accountNumber", ACCOUNT),
            ("password", PASSWORD),
            ("zipCode", "75011"),
            ("city", "L'<Haÿ> & Co"),
            ("countryCode", "FR"),
            ("productCode", "T1"),
            ("weight", "1250"),
            ("shippingDate", "05/01/2026"),
            ("maxPointChronopost", "10"),
        ]
    );
    // Operation elements are qualified, their children are not.
    assert!(xml.contains("<cxf:recherchePointChronopostInter>"));
    assert!(xml.contains("<zipCode>"));
}

#[test]
fn detail_envelope_sends_account_and_id_only() {
    let xml = soap::detail_envelope(
        &full_config().valid_credentials().unwrap(),
        &PointId::parse("7501A").unwrap(),
    )
    .unwrap();
    let root = gelyan_shipping_support::parse_xml_tree(xml.as_bytes()).unwrap();
    let op = &root.child("Body").unwrap().children[0];
    assert_eq!(op.name, "rechercheDetailPointChronopost");
    let names: Vec<&str> = op.children.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["accountNumber", "password", "identifiant"]);
}

// ---- Answers --------------------------------------------------------------------------------

#[test]
fn refusals_are_classified_and_unknown_codes_fail_closed() {
    let cases = [
        (
            answer("3", "Erreur inconnue", &[]),
            Refusal::Rejected(Some(3)),
        ),
        (answer("-1", "", &[]), Refusal::Rejected(Some(-1))),
        (
            answer("2", "Mot de passe invalide", &[]),
            Refusal::Credentials,
        ),
        (
            answer("2", "Numéro de compte inconnu", &[]),
            Refusal::Credentials,
        ),
        (answer("9", "Invalid account", &[]), Refusal::Credentials),
        (
            answer("4", "Produit non autorisé pour ce compte", &[]),
            Refusal::Product,
        ),
        // « prise en compte » speaks of no account.
        (
            answer("5", "La demande ne peut être prise en compte", &[]),
            Refusal::Rejected(Some(5)),
        ),
        // A maintenance wording next to an explicit code never opens the 24 h tolerance.
        (
            answer("6", "Service momentanément indisponible", &[]),
            Refusal::Rejected(Some(6)),
        ),
        (
            fault("Client", "Unmarshalling error"),
            Refusal::Rejected(None),
        ),
        (fault("Server", "Internal failure"), Refusal::Unavailable),
        (
            fault("Server", "Authentication required: password"),
            Refusal::Credentials,
        ),
        (answer("", "", &[]), Refusal::Unavailable),
        (answer("abc", "", &[]), Refusal::Unavailable),
        (
            "<html><body>maintenance</body></html>".to_owned(),
            Refusal::Unavailable,
        ),
        (String::new(), Refusal::Unavailable),
    ];
    for (body, expected) in cases {
        assert_eq!(read(200, &body), Err(expected), "{body}");
    }
    for (status, expected) in [
        (400, Refusal::Rejected(None)),
        (401, Refusal::Credentials),
        (403, Refusal::Rejected(None)),
        (404, Refusal::Rejected(None)),
        (429, Refusal::Unavailable),
        (500, Refusal::Unavailable),
        (503, Refusal::Unavailable),
    ] {
        assert_eq!(read(status, "oops"), Err(expected), "{status}");
    }
    assert_eq!(
        read(500, &fault("Client", "Bad request")),
        Err(Refusal::Rejected(None)),
        "SOAP 1.1 carries client faults with HTTP 500"
    );
    for refusal in [
        Refusal::Credentials,
        Refusal::Product,
        Refusal::Rejected(Some(1)),
    ] {
        assert_ne!(refusal.category(), CarrierErrorCategory::Unavailable);
    }
}

#[test]
fn text_typed_by_the_shopper_never_looks_like_a_credential_refusal() {
    let reply = SoapReply {
        status: 200,
        body: answer("7", "Ville inconnue : Mot-de-passe", &[]).into_bytes(),
    };
    assert_eq!(
        soap::read_reply(&reply, TODAY, soap::Operation::Search, Some("mot de passe")),
        Err(Refusal::Rejected(Some(7)))
    );
}

/// REV-02: an incident that mentions the account or a « product » is not a refusal.
#[test]
fn outages_that_name_the_account_stay_outages() {
    for (status, body) in [
        (500, fault("Server", "Un incident s'est produit")),
        (500, fault("Server", "Internal error in account service")),
        (
            500,
            fault(
                "Server",
                "Could not call account service: Connection refused",
            ),
        ),
        (500, fault("Server", "Unknown error in account lookup")),
        // REV-29: a word of refusal about something else than the credentials.
        (
            500,
            fault(
                "Server",
                "Erreur d'authentification : connexion refusée au serveur LDAP",
            ),
        ),
        (
            500,
            fault("Server", "Account service blocked by circuit breaker"),
        ),
        (
            500,
            fault("Server", "Compte: base de données bloquée (verrou)"),
        ),
        (
            500,
            fault(
                "Server",
                "Compte : traitement suspendu, service indisponible",
            ),
        ),
        (
            500,
            fault("Server", "java.net.UnknownHostException: account.internal"),
        ),
        (
            500,
            fault("Server", "Délai expiré lors de la lecture du compte"),
        ),
        (
            500,
            fault("Server", "Invalid connection state while reading product"),
        ),
        (429, fault("Server", "Trop de requêtes pour ce compte")),
        (
            503,
            fault("Server", "account service temporarily unavailable"),
        ),
        (502, fault("Client", "Mot de passe invalide")),
        (504, answer("2", "Compte inconnu", &[])),
        (408, String::new()),
    ] {
        assert_eq!(read(status, &body), Err(Refusal::Unavailable), "{body}");
    }
    // With a code and HTTP 200 the request was refused: no tolerance, but no account is blamed.
    for text in [
        "Un problème technique s'est produit",
        "Une erreur s'est produite",
        "Service d'authentification indisponible",
    ] {
        assert_eq!(
            read(200, &answer("99", text, &[])),
            Err(Refusal::Rejected(Some(99))),
            "{text}"
        );
    }
}

/// REV-17: a suspended account is refused, even in a `Server` fault: no 24 h tolerance.
#[test]
fn a_suspended_account_is_not_an_outage() {
    for text in [
        "Compte temporairement suspendu",
        "Compte clos",
        "Account has been suspended",
        "Blocked account",
        "Mot de passe invalide",
        // REV-26: a technical word never hides an explicit refusal.
        "Mot de passe invalide pour le service",
        "Authentification refusée par le serveur",
        "Invalid password for web service user",
        "Compte inconnu sur le serveur",
        "Login refused: invalid credentials (SecurityException)",
        "Compte bloqué: connexion refusée",
        "Accès refusé au service de recherche",
    ] {
        assert_eq!(
            read(500, &fault("Server", text)),
            Err(Refusal::Credentials),
            "{text}"
        );
    }
}

/// REV-03: usual wordings of an account refusal.
#[test]
fn common_account_refusals_are_recognised() {
    for text in [
        "Identifiants incorrects",
        "Accès refusé",
        "Utilisateur inconnu",
        "Login ou mdp invalide",
        "Non autorisé",
        "Unauthorized",
    ] {
        assert_eq!(
            read(200, &answer("2", text, &[])),
            Err(Refusal::Credentials),
            "{text}"
        );
    }
    // In a detail answer, « identifiant » is the point.
    let reply = SoapReply {
        status: 200,
        body: answer("8", "Identifiant inconnu", &[]).into_bytes(),
    };
    assert_eq!(
        soap::read_reply(&reply, TODAY, soap::Operation::Detail, Some("7501A")),
        Err(Refusal::Rejected(Some(8)))
    );
}

#[test]
fn truncated_answers_are_never_a_shorter_list() {
    let full = answer(
        "0",
        "",
        &[
            Point::default(),
            Point {
                id: "B",
                ..Point::default()
            },
        ],
    );
    assert_eq!(read(200, &full).unwrap().len(), 2);
    for end in 0..full.len() {
        assert_eq!(read(200, &full[..end]), Err(Refusal::Unavailable), "{end}");
    }
    let with_dtd = format!("<!DOCTYPE x [<!ENTITY e \"x\">]>{full}");
    assert_eq!(read(200, &with_dtd), Err(Refusal::Unavailable));
}

#[test]
fn unusable_points_are_dropped() {
    let drop = |p: Point| assert!(one(p).is_none());
    drop(Point {
        active: "false",
        ..Point::default()
    });
    drop(Point {
        active: "",
        ..Point::default()
    });
    drop(Point {
        id: "",
        ..Point::default()
    });
    drop(Point {
        id: "A B",
        ..Point::default()
    });
    drop(Point {
        country: "",
        ..Point::default()
    });
    drop(Point {
        country: "BE",
        postcode: "1000",
        ..Point::default()
    });
    drop(Point {
        postcode: "97400",
        ..Point::default()
    });
    drop(Point {
        postcode: "98800",
        ..Point::default()
    });
    assert!(
        one(Point {
            postcode: "20000",
            ..Point::default()
        })
        .is_some()
    );
}

#[test]
fn optional_values_stay_unknown_when_unusable() {
    let point = one(Point {
        distance: "-1",
        weight: "0",
        extra: "<coordGeolocalisationLatitude>xx</coordGeolocalisationLatitude>\
                <coordGeolocalisationLongitude>2,3785</coordGeolocalisationLongitude>"
            .to_owned(),
        ..Point::default()
    })
    .unwrap();
    assert_eq!(point.distance_meters, None);
    assert_eq!(point.max_weight_grams, None);
    assert_eq!(point.latitude, None);
    assert_eq!(point.longitude, Some(Decimal::new(23_785, 4)));
    assert_eq!(
        point.wheelchair_accessible, None,
        "« false » is not a statement"
    );
    assert_eq!(point.point_kind, PickupPointKind::Other);
    assert_eq!(soap::max_weight_grams(Some("20")), Some(20_000));
    assert_eq!(soap::max_weight_grams(Some("15000")), Some(15_000));
    assert_eq!(soap::max_weight_grams(Some("-4")), None);
    assert_eq!(soap::max_weight_grams(Some("x")), None);
    let locker = with_extra("<typeDePoint>CONSIGNE</typeDePoint>").unwrap();
    assert_eq!(locker.point_kind, PickupPointKind::Locker);
}

fn day(jour: &str, slots: &[(&str, &str)]) -> String {
    let slots: String = slots
        .iter()
        .map(|(a, b)| {
            format!(
                "<listeHoraireOuverture><debut>{a}</debut><fin>{b}</fin></listeHoraireOuverture>"
            )
        })
        .collect();
    format!("<listeHoraireOuverture><jour>{jour}</jour>{slots}</listeHoraireOuverture>")
}

fn hours(extra: &str) -> Vec<(u8, Vec<String>)> {
    with_extra(extra)
        .unwrap()
        .opening_hours
        .into_iter()
        .map(|d| {
            let slots = d
                .slots
                .iter()
                .map(|s| {
                    format!(
                        "{:02}:{:02}-{:02}:{:02}",
                        s.opens.hour(),
                        s.opens.minute(),
                        s.closes.hour(),
                        s.closes.minute()
                    )
                })
                .collect();
            (d.weekday, slots)
        })
        .collect()
}

#[test]
fn opening_hours_are_exact_or_unknown() {
    let week = [
        day("2", &[("09:00", "12:30"), ("14:00", "19:00")]),
        day("1", &[("00:00", "24:00")]),
        day("7", &[("00:00", "00:00")]),
        day("3", &[]),
        "<listeHoraireOuverture><horairesAsString>8:30-12:00 1400-1900</horairesAsString><jour>4</jour></listeHoraireOuverture>".to_owned(),
    ]
    .concat();
    let slot = |s: &str| s.to_owned();
    assert_eq!(
        hours(&week),
        [
            (1, vec![slot("00:00-23:59")]),
            (2, vec![slot("09:00-12:30"), slot("14:00-19:00")]),
            (3, vec![]),
            (4, vec![slot("08:30-12:00"), slot("14:00-19:00")]),
            (7, vec![]),
        ]
    );
    // One unreadable day makes the whole table unknown rather than partly wrong.
    let good = day("1", &[("09:00", "19:00")]);
    for bad in [
        day("0", &[("09:00", "19:00")]),
        day("8", &[]),
        day("1", &[("09:00", "19:00")]),
        day("2", &[("19:00", "09:00")]),
        day("2", &[("09:00", "14:00"), ("12:00", "19:00")]),
        day("2", &[("9h", "19h")]),
        day("2", &[("09:00", "")]),
        day("2", &[("25:00", "26:00")]),
    ] {
        assert!(hours(&format!("{good}{bad}")).is_empty(), "{bad}");
    }
}

fn closure(from: &str, to: &str) -> String {
    let tag = |name: &str, v: &str| {
        if v.is_empty() {
            String::new()
        } else {
            format!("<{name}>{v}</{name}>")
        }
    };
    format!(
        "<listePeriodeFermeture>{}{}<numero>1</numero></listePeriodeFermeture>",
        tag("calendarDeDebut", from),
        tag("calendarDeFin", to)
    )
}

#[test]
fn closures_use_paris_days_and_unreadable_ones_drop_the_point() {
    let period = |from: &str, to: &str| {
        with_extra(&closure(from, to)).map(|p| {
            p.closures
                .iter()
                .map(|c| (c.from, c.to))
                .collect::<Vec<_>>()
        })
    };
    let expected = Some(vec![(date!(2027 - 08 - 01), date!(2027 - 08 - 15))]);
    assert_eq!(
        period("2027-08-01T00:00:00+02:00", "2027-08-15T00:00:00+02:00"),
        expected
    );
    // Midnight in Paris written in UTC is the same Paris day.
    assert_eq!(
        period("2027-07-31T22:00:00Z", "2027-08-14T22:00:00.000Z"),
        expected
    );
    assert_eq!(
        period("2027-08-01T00:00:00", "2027-08-15T00:00:00"),
        expected
    );
    assert_eq!(
        period("2026-01-01T00:00:00Z", "2026-01-09T00:00:00Z"),
        Some(vec![])
    );
    assert_eq!(period("", ""), Some(vec![]));
    assert_eq!(period("2027-08-01T00:00:00Z", ""), None);
    assert_eq!(period("", "2027-08-01T00:00:00Z"), None);
    assert_eq!(period("2027-08-15T00:00:00Z", "2027-08-01T00:00:00Z"), None);
    assert_eq!(period("01/08/2027", "15/08/2027"), None);
}

// ---- Configuration --------------------------------------------------------------------------

#[test]
fn newtypes_follow_the_published_formats() {
    assert!(AccountNumber::parse(" 10203040 ").is_some());
    assert!(AccountNumber::parse("1020304").is_none());
    assert!(AccountNumber::parse("1020304A").is_none());
    assert!(AccountPassword::parse("505152").is_some());
    assert!(AccountPassword::parse("50515").is_none());
    assert_eq!(ProductCode::parse(" t1 ").unwrap().as_str(), "T1");
    for bad in ["", "ABCDE", "A-1", "é"] {
        assert!(ProductCode::parse(bad).is_none(), "{bad}");
    }
    assert!(PointId::parse("7501A").is_some());
    assert!(PointId::parse("<x>").is_none());
    assert!(PointId::parse(&"9".repeat(33)).is_none());
}

#[test]
fn debug_output_never_shows_credentials() {
    let carrier = ChronopostCarrier::new(full_config()).unwrap();
    let credentials = full_config().valid_credentials().unwrap();
    let shown = format!("{carrier:?} {:?} {credentials:?}", full_config());
    assert!(
        !shown.contains(ACCOUNT) && !shown.contains(PASSWORD),
        "{shown}"
    );
}

#[test]
fn schema_is_complete_in_french_without_guessed_product_code() {
    let schema = config::config_section_schema_with_defaults(&ChronopostConfig::default());
    schema.validate().unwrap();
    schema.assert_has_locale("fr-FR").unwrap();
    let field = |path: &str| schema.fields.iter().find(|f| f.path == path).unwrap();
    assert_eq!(field(config::CONFIG_PRODUCT_CODE).default_value, None);
    for secret in [config::CONFIG_ACCOUNT_NUMBER, config::CONFIG_PASSWORD] {
        assert_eq!(
            field(secret).field_type,
            gelyan_types::ConfigFieldType::Secret
        );
        assert_eq!(field(secret).default_value, None);
    }
}

#[test]
fn overrides_are_validated_field_by_field() {
    let base = ChronopostConfig::default();
    let apply = |path: &str, value: serde_json::Value| {
        base.apply_overrides(&BTreeMap::from([(path.to_owned(), value)]))
    };
    use serde_json::json;
    for (path, value) in [
        (config::CONFIG_ENABLED, json!("yes")),
        (config::CONFIG_ACCOUNT_NUMBER, json!("123")),
        (config::CONFIG_PASSWORD, json!("abcdef")),
        (config::CONFIG_PRODUCT_CODE, json!("TOO-LONG")),
        (config::CONFIG_TITLE, json!("  ")),
        (config::CONFIG_ALLOWED_COUNTRIES, json!([])),
        (config::CONFIG_ALLOWED_COUNTRIES, json!(["BE"])),
        (config::CONFIG_MAX_WEIGHT_GRAMS, json!(20_001)),
        (config::CONFIG_MAX_RESULTS, json!(21)),
        (config::CONFIG_FREE_SHIPPING_THRESHOLD, json!("-1")),
        (
            config::CONFIG_WEIGHT_BANDS,
            json!([{"country_code":"FR","up_to_grams":0,"price":"1"}]),
        ),
        (
            config::CONFIG_WEIGHT_BANDS,
            json!([{"country_code":"FR","up_to_grams":9,"price":"x"}]),
        ),
    ] {
        let err = apply(path, value.clone()).expect_err(path);
        let GelyanError::Validation { code, fields, .. } = err else {
            panic!("{path}");
        };
        assert_eq!(code, "invalid_shipping_config");
        assert!(fields.keys().any(|k| k.starts_with(path)), "{path} {value}");
    }
    assert!(apply(config::CONFIG_ACCOUNT_NUMBER, json!(null)).is_ok());
    assert_eq!(
        apply(config::CONFIG_PRODUCT_CODE, json!("ab"))
            .unwrap()
            .product_code,
        ProductCode::parse("AB")
    );
}

#[tokio::test]
async fn rates_need_a_complete_configuration_weight_country_and_physical_cart() {
    let quote = |config: ChronopostConfig, request: ShippingRateRequest| async move {
        ChronopostCarrier::new(config)
            .unwrap()
            .quote_rates(&request)
            .await
            .unwrap()
    };
    let quotes = quote(full_config(), rate_request(1_200)).await;
    assert_eq!(quotes.len(), 1);
    assert_eq!(quotes[0].method_code, METHOD_PICKUP);
    assert_eq!(quotes[0].amount.amount, Decimal::new(9_90, 2));
    assert!(quotes[0].is_pickup_point && quotes[0].price_tax_included);
    assert_eq!(quotes[0].pickup_countries, ["FR"]);

    for incomplete in [
        ChronopostConfig {
            enabled: false,
            ..full_config()
        },
        ChronopostConfig {
            account_number: None,
            ..full_config()
        },
        ChronopostConfig {
            password: None,
            ..full_config()
        },
        ChronopostConfig {
            product_code: None,
            ..full_config()
        },
    ] {
        assert!(quote(incomplete, rate_request(1_200)).await.is_empty());
    }
    assert!(quote(full_config(), rate_request(20_001)).await.is_empty());
    assert!(quote(full_config(), rate_request(0)).await.is_empty());
    let virtual_cart = ShippingRateRequest {
        item_count: 0,
        ..rate_request(1_000)
    };
    assert!(quote(full_config(), virtual_cart).await.is_empty());
    let abroad = ShippingRateRequest {
        destination_country: "BE".to_owned(),
        ..rate_request(1_000)
    };
    assert!(quote(full_config(), abroad).await.is_empty());
    let free = ChronopostConfig {
        free_shipping_threshold: Some(Decimal::from(60)),
        ..full_config()
    };
    assert!(
        quote(free, rate_request(1_000)).await[0]
            .amount
            .amount
            .is_zero()
    );
}

// ---- Carrier over loopback HTTP --------------------------------------------------------------

#[tokio::test]
async fn search_sorts_filters_and_caps_points() {
    let week = closure("2026-12-10T00:00:00+01:00", "2026-12-20T00:00:00+01:00");
    let body = answer(
        "0",
        "",
        &[
            Point {
                id: "FAR",
                distance: "2400",
                ..Point::default()
            },
            Point {
                id: "NEAR",
                distance: "320",
                weight: "30",
                ..Point::default()
            },
            Point {
                id: "LIGHT",
                distance: "10",
                weight: "500",
                ..Point::default()
            },
            Point {
                id: "SHUT",
                distance: "20",
                extra: week,
                ..Point::default()
            },
        ],
    );
    let (origin, _) = serve(move |_| (200, body.clone()));
    let points = search(&carrier(full_config(), &origin)).await.unwrap();
    let ids: Vec<&str> = points.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["NEAR", "FAR"]);
    assert_eq!(points[0].max_weight_grams, Some(20_000), "capped at 20 kg");
}

#[tokio::test]
async fn lookup_matches_id_country_and_weight() {
    let body = answer(
        "0",
        "",
        &[Point {
            weight: "5000",
            ..Point::default()
        }],
    );
    let (origin, calls) = serve(move |_| (200, body.clone()));
    let c = carrier(full_config(), &origin);
    let get = |id: &'static str, weight| {
        let c = c.clone();
        async move {
            c.get_pickup_point(Uuid::nil(), Uuid::nil(), METHOD_PICKUP, "FR", id, weight)
                .await
                .unwrap()
        }
    };
    assert_eq!(get("7501A", 5_000).await.unwrap().id, "7501A");
    assert!(get("7501A", 5_001).await.is_none());
    assert!(get("OTHER", 1_000).await.is_none());
    let before = calls.load(Ordering::SeqCst);
    assert!(get("<bad>", 1_000).await.is_none());
    assert!(get("7501A", 20_001).await.is_none());
    assert_eq!(
        calls.load(Ordering::SeqCst),
        before,
        "no call for invalid input"
    );
}

#[tokio::test]
async fn refused_credentials_withdraw_the_method_until_retry_or_expiry() {
    let (origin, calls) = serve(|body| {
        if body.contains(PASSWORD) {
            (200, answer("2", "Mot de passe invalide", &[]))
        } else {
            (200, answer("0", "", &[Point::default()]))
        }
    });
    let elapsed = Arc::new(AtomicI64::new(0));
    let shared = elapsed.clone();
    let c = carrier(full_config(), &origin).with_clock(Arc::new(move || {
        NOW + Duration::minutes(shared.load(Ordering::SeqCst))
    }));
    assert_eq!(status(&c).await, PickupCarrierStatus::Ready);
    assert_eq!(search(&c).await, Err(CarrierErrorCategory::Misconfigured));

    // Withdrawn everywhere, without another call.
    assert_eq!(status(&c).await, PickupCarrierStatus::CredentialsRefused);
    assert!(c.can_test_pickup_connection(PickupCarrierStatus::CredentialsRefused));
    assert!(
        c.quote_rates(&rate_request(1_000))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        !c.is_enabled_for_scope(Uuid::nil(), Uuid::nil())
            .await
            .unwrap()
    );
    assert!(
        c.pickup_eligible_countries(Uuid::nil(), Uuid::nil(), METHOD_PICKUP, 1_000)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(search(&c).await, Err(CarrierErrorCategory::Misconfigured));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "the search, then its synthetic confirmation"
    );

    // Other credentials are judged on their own.
    let mut fixed = c.clone();
    fixed.config.password = Some("999999".to_owned());
    assert_eq!(status(&fixed).await, PickupCarrierStatus::Ready);
    assert_eq!(search(&fixed).await.unwrap().len(), 1);

    elapsed.store(60, Ordering::SeqCst);
    assert_eq!(
        status(&c).await,
        PickupCarrierStatus::Ready,
        "retried after the TTL"
    );
}

/// Answers the synthetic search with `probe` and every other request with `shopper`.
fn serve_split(shopper: Reply, probe: Reply) -> (String, Arc<AtomicUsize>) {
    serve(move |body| {
        if body.contains("<zipCode>75001</zipCode>") {
            probe.clone()
        } else {
            shopper.clone()
        }
    })
}

async fn lookup(c: &ChronopostCarrier) -> Result<Option<PickupPoint>, CarrierErrorCategory> {
    c.get_pickup_point(Uuid::nil(), Uuid::nil(), METHOD_PICKUP, "FR", "7501A", 100)
        .await
        .map_err(|e| classify_carrier_error(&e).unwrap())
}

/// REV-01: whatever one shopper types, the others keep the method while the account works.
#[tokio::test]
async fn one_shopper_request_never_withdraws_a_working_account() {
    let ok = || (200, answer("0", "", &[Point::default()]));
    for shopper in [
        (403, "<html>blocked</html>".to_owned()),
        (
            200,
            answer("7", "Ville inconnue: Paris mot de passe et un tex", &[]),
        ),
        (200, answer("7", "Produit absent de cette ville", &[])),
    ] {
        let (origin, calls) = serve_split(shopper, ok());
        let c = carrier(full_config(), &origin);
        let hostile = PickupPointSearch {
            city: Some("Paris mot de passe et un texte trop long".to_owned()),
            ..paris_search()
        };
        for _ in 0..5 {
            let err = c
                .search_pickup_points(Uuid::nil(), Uuid::nil(), &hostile)
                .await
                .unwrap_err();
            assert_eq!(
                classify_carrier_error(&err),
                Some(CarrierErrorCategory::Rejected)
            );
        }
        assert_eq!(status(&c).await, PickupCarrierStatus::Ready);
        assert_eq!(c.quote_rates(&rate_request(1_000)).await.unwrap().len(), 1);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            6,
            "one confirmation per minute at most"
        );
    }
}

/// REV-06: a refusal seen while choosing a point is confirmed, then withdraws the method.
#[tokio::test]
async fn a_refused_lookup_withdraws_the_method_only_once_confirmed() {
    let refused = || (200, answer("2", "Compte inconnu", &[]));
    let (origin, _) = serve_split(refused(), (200, answer("0", "", &[Point::default()])));
    let c = carrier(full_config(), &origin);
    assert_eq!(lookup(&c).await, Err(CarrierErrorCategory::Rejected));
    assert_eq!(status(&c).await, PickupCarrierStatus::Ready);

    let (origin, _) = serve_split(refused(), (503, String::new()));
    let c = carrier(full_config(), &origin);
    assert_eq!(
        lookup(&c).await,
        Err(CarrierErrorCategory::Misconfigured),
        "an unconfirmed refusal never opens the outage tolerance"
    );
    assert_eq!(status(&c).await, PickupCarrierStatus::Ready);

    let (origin, _) = serve_split(refused(), refused());
    let c = carrier(full_config(), &origin);
    assert_eq!(lookup(&c).await, Err(CarrierErrorCategory::Misconfigured));
    assert_eq!(status(&c).await, PickupCarrierStatus::CredentialsRefused);

    // A removed point is an ordinary refusal: no confirmation call.
    let (origin, calls) = serve(|_| (200, answer("8", "Identifiant inconnu", &[])));
    let c = carrier(full_config(), &origin);
    assert_eq!(lookup(&c).await, Err(CarrierErrorCategory::Rejected));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// REV-03: a refusal nobody can name still withdraws the method, for a shorter time.
#[tokio::test]
async fn an_unknown_refusal_of_the_synthetic_search_withdraws_the_method() {
    let (origin, _) = serve(|_| (200, answer("12", "?", &[])));
    let elapsed = Arc::new(AtomicI64::new(0));
    let shared = elapsed.clone();
    let c = carrier(full_config(), &origin).with_clock(Arc::new(move || {
        NOW + Duration::minutes(shared.load(Ordering::SeqCst))
    }));
    assert_eq!(search(&c).await, Err(CarrierErrorCategory::Misconfigured));
    assert_eq!(status(&c).await, PickupCarrierStatus::RequestRefused);
    assert!(c.can_test_pickup_connection(PickupCarrierStatus::RequestRefused));
    assert!(
        c.quote_rates(&rate_request(1_000))
            .await
            .unwrap()
            .is_empty()
    );
    elapsed.store(10, Ordering::SeqCst);
    assert_eq!(status(&c).await, PickupCarrierStatus::Ready);
}

async fn wait_for(c: &ChronopostCarrier, expected: PickupCarrierStatus) {
    for _ in 0..80 {
        if status(c).await == expected {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(status(c).await, expected);
}

fn serve_slow(seconds: u64, reply: Reply) -> (String, Arc<AtomicUsize>) {
    serve(move |_| {
        std::thread::sleep(std::time::Duration::from_secs(seconds));
        reply.clone()
    })
}

/// REV-16: the shopper waits 6 s at most, and the slow confirmation still decides.
#[tokio::test]
async fn a_slow_confirmation_decides_after_the_shopper_was_answered() {
    let (origin, calls) = serve_slow(4, (200, answer("2", "Compte inconnu", &[])));
    let c = carrier(full_config(), &origin);
    let started = Instant::now();
    assert_eq!(search(&c).await, Err(CarrierErrorCategory::Misconfigured));
    assert!(started.elapsed() < std::time::Duration::from_millis(6_900));
    wait_for(&c, PickupCarrierStatus::CredentialsRefused).await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

/// REV-16: a shopper who leaves does not cancel the confirmation.
#[tokio::test]
async fn an_abandoned_request_does_not_cancel_the_confirmation() {
    let (origin, _) = serve_slow(1, (200, answer("2", "Compte inconnu", &[])));
    let c = carrier(full_config(), &origin);
    let left = tokio::time::timeout(std::time::Duration::from_millis(1_500), search(&c)).await;
    assert!(left.is_err(), "left while the confirmation was running");
    assert_eq!(status(&c).await, PickupCarrierStatus::Ready);
    wait_for(&c, PickupCarrierStatus::CredentialsRefused).await;
}

/// REV-21: an Admin test that succeeds meanwhile has the last word.
#[test]
fn an_outdated_confirmation_never_overrides_an_admin_test() {
    let memory = RefusalMemory::default();
    let key = [7; 32];
    let Confirmation::Run(started_after) = memory.claim_confirmation(key, NOW) else {
        panic!("first claim runs");
    };
    memory.record_admin_test(key, None, NOW);
    memory.settle_confirmation(key, started_after, Some(Refusal::Credentials), NOW);
    assert_eq!(memory.get(&key, NOW), None);
    assert!(matches!(
        memory.claim_confirmation(key, NOW),
        Confirmation::Run(1)
    ));

    // REV-28: a test of another account does not cancel this one.
    let other = [8; 32];
    let Confirmation::Run(started_after) = memory.claim_confirmation(other, NOW) else {
        panic!("first claim runs");
    };
    memory.record_admin_test(key, None, NOW);
    memory.settle_confirmation(other, started_after, Some(Refusal::Credentials), NOW);
    assert_eq!(memory.get(&other, NOW), Some(Refusal::Credentials));
}

/// REV-22: a firewall page that blocks the whole server does not blame the account.
#[tokio::test]
async fn a_firewall_page_is_an_unknown_refusal() {
    let (origin, _) = serve(|_| (403, "<html>blocked</html>".to_owned()));
    let c = carrier(full_config(), &origin);
    assert_eq!(
        probe(&c).await,
        PickupConnectionOutcome::Rejected { reason_code: None }
    );
    assert_eq!(status(&c).await, PickupCarrierStatus::RequestRefused);
}

#[tokio::test]
async fn the_live_diagnostic_keeps_numbers_and_no_text() {
    for (reply, expected) in [
        (
            (200, answer("2", "Mot de passe invalide", &[])),
            (Some(200), true, Some(2), Err(Refusal::Credentials)),
        ),
        (
            (200, answer("0", "", &[Point::default()])),
            (Some(200), true, Some(0), Ok(1)),
        ),
        (
            (200, "--uuid:1\r\nContent-Type: text/xml".to_owned()),
            (Some(200), false, None, Err(Refusal::Unavailable)),
        ),
    ] {
        let (origin, _) = serve(move |_| reply.clone());
        let d = carrier(full_config(), &origin).diagnose().await;
        assert_eq!((d.http_status, d.is_soap, d.error_code, d.result), expected);
        assert_eq!(d.raw_max_weight.is_some(), d.result.is_ok());
        assert!(!format!("{d:?}").contains("passe"));
    }
}

#[tokio::test]
async fn connection_test_tells_each_situation_apart() {
    let outcome = |reply: Reply, config: ChronopostConfig| async move {
        let (origin, _) = serve(move |_| reply.clone());
        let c = carrier(config, &origin);
        (probe(&c).await, status(&c).await)
    };
    use PickupCarrierStatus as S;
    use PickupConnectionOutcome as O;
    let ok = (200, answer("0", "", &[Point::default()]));
    let no_account = ChronopostConfig {
        account_number: None,
        password: None,
        ..full_config()
    };
    let refused = (200, answer("2", "Compte inconnu", &[]));

    assert_eq!(
        outcome(ok.clone(), full_config()).await,
        (O::Ready { points_found: 1 }, S::Ready)
    );
    assert_eq!(
        outcome(refused.clone(), full_config()).await,
        (O::CredentialsRefused, S::CredentialsRefused)
    );
    assert_eq!(
        outcome((200, answer("4", "Produit refusé", &[])), full_config()).await,
        (O::ProductCodeRefused, S::ProductCodeRefused)
    );
    assert_eq!(
        outcome((200, answer("12", "?", &[])), full_config()).await,
        (
            O::Rejected {
                reason_code: Some(12)
            },
            S::RequestRefused
        )
    );
    assert_eq!(
        outcome((503, String::new()), full_config()).await,
        (O::Unavailable, S::Ready)
    );
    assert_eq!(
        outcome(refused, no_account.clone()).await,
        (O::AccountRequired, S::MissingCredentials)
    );
    assert_eq!(
        outcome(ok, no_account).await,
        (
            O::ReachableWithoutAccount { points_found: 1 },
            S::MissingCredentials
        )
    );
}

#[tokio::test]
async fn disabled_network_makes_no_call_and_offers_nothing() {
    let c = ChronopostCarrier::new(full_config())
        .unwrap()
        .with_network_disabled();
    assert_eq!(status(&c).await, PickupCarrierStatus::NetworkDisabled);
    assert!(!c.can_test_pickup_connection(PickupCarrierStatus::NetworkDisabled));
    assert_eq!(probe(&c).await, PickupConnectionOutcome::NetworkDisabled);
    assert!(
        c.quote_rates(&rate_request(1_000))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(search(&c).await, Err(CarrierErrorCategory::Misconfigured));
}

#[tokio::test]
async fn overseas_postcodes_return_nothing_without_a_call() {
    let (origin, calls) = serve(|_| (200, answer("0", "", &[Point::default()])));
    let found = carrier(full_config(), &origin)
        .search_pickup_points(
            Uuid::nil(),
            Uuid::nil(),
            &PickupPointSearch {
                postcode: "97400".to_owned(),
                ..paris_search()
            },
        )
        .await
        .unwrap();
    assert!(found.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn only_loopback_test_origins_are_accepted() {
    assert_eq!(
        parse_loopback_test_endpoint("http://127.0.0.1:12114").unwrap(),
        "http://127.0.0.1:12114/recherchebt-ws-cxf/PointRelaisServiceWS"
    );
    for refused in [
        "https://ws.chronopost.fr",
        "http://localhost:12114",
        "http://10.0.0.1",
    ] {
        assert!(parse_loopback_test_endpoint(refused).is_err(), "{refused}");
    }
}

proptest! {
    #[test]
    fn arbitrary_answers_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..512), status in 100_u16..600) {
        let _ = soap::read_reply(&SoapReply { status, body: bytes }, TODAY, soap::Operation::Search, Some("x"));
    }

    #[test]
    fn arbitrary_hours_are_ordered_or_unknown(jour in ".{0,3}", from in "[0-9:h ]{0,6}", to in "[0-9:h ]{0,6}") {
        if let Some(point) = with_extra(&day(&jour.replace(['<', '&', '>'], ""), &[(&from, &to)])) {
            for d in &point.opening_hours {
                prop_assert!((1..=7).contains(&d.weekday));
                prop_assert!(d.slots.iter().all(|s| s.opens < s.closes));
            }
        }
    }

    #[test]
    fn arbitrary_closures_never_panic(from in "[0-9TZ:+-]{0,25}", to in "[0-9TZ:+-]{0,25}") {
        if let Some(point) = with_extra(&closure(&from, &to)) {
            prop_assert!(point.closures.iter().all(|c| c.from <= c.to && c.to >= TODAY));
        }
    }

    #[test]
    fn explicit_codes_never_open_the_outage_tolerance(code in any::<i32>().prop_filter("refusal", |c| *c != 0), message in "[a-zA-Zéèàç ]{0,60}") {
        let refusal = read(200, &answer(&code.to_string(), &message, &[])).unwrap_err();
        prop_assert_ne!(refusal.category(), CarrierErrorCategory::Unavailable);
    }

    #[test]
    fn capacity_is_unknown_or_at_least_one_kilogram_scale(raw in any::<i64>()) {
        prop_assert!(soap::max_weight_grams(Some(&raw.to_string())).is_none_or(|w| w > 30));
    }

    #[test]
    fn band_always_holds_the_weight(weight in 0_i64..25_000) {
        let config = full_config();
        match config.matching_band("FR", weight) {
            Some((up_to, _)) => prop_assert!(weight <= up_to && weight <= 20_000),
            None => prop_assert!(weight > 20_000),
        }
    }
}

// ---- Real service, on explicit request only ---------------------------------------------------

/// Config from the owner's environment. Panics name the missing variable, never a value.
fn live_config() -> ChronopostConfig {
    let var = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| panic!("set {name} to run this live test"))
    };
    let config = ChronopostConfig {
        enabled: true,
        account_number: Some(var("GELYAN_CHRONOPOST_LIVE_ACCOUNT")),
        password: Some(var("GELYAN_CHRONOPOST_LIVE_PASSWORD")),
        product_code: ProductCode::parse(&var("GELYAN_CHRONOPOST_LIVE_PRODUCT_CODE")),
        ..ChronopostConfig::default()
    };
    assert!(
        config.is_complete(),
        "the live account must be 8 digits, the password 6 digits, the product code 1 to 4 letters or digits"
    );
    config
}

/// Prints numbers only: HTTP status, whether the body is SOAP, `errorCode`, the first `poidsMaxi`
/// as sent (this settles its unit), and the classification.
#[tokio::test]
#[ignore = "calls the real Chronopost service with the owner's account; run with --ignored"]
async fn live_status_diagnostic() {
    let seen = ChronopostCarrier::new(live_config())
        .expect("carrier")
        .diagnose()
        .await;
    println!("chronopost diagnostic: {seen:?}");
    assert!(
        seen.error_code == Some(0) && seen.result.is_ok_and(|points| points > 0),
        "the service did not accept the search"
    );
}

/// Prints the public data of the first points, to compare with the Chronopost point finder: this
/// settles the weekday numbering and the distances. The weight is the one Gelyan applies, 20 kg at
/// most: the raw value is in `live_status_diagnostic`.
#[tokio::test]
#[ignore = "calls the real Chronopost service with the owner's account; run with --ignored"]
async fn live_public_points_to_compare() {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let c = ChronopostCarrier::new(live_config()).expect("carrier");
    let points = search(&c).await.expect("live search");
    assert!(!points.is_empty());
    for p in points.iter().take(3) {
        println!(
            "{} | {} {} | {:?} m | applied limit {:?} g",
            p.name, p.postcode, p.city, p.distance_meters, p.max_weight_grams
        );
        for day in &p.opening_hours {
            let slots: Vec<String> = day
                .slots
                .iter()
                .map(|s| format!("{}-{}", s.opens, s.closes))
                .collect();
            println!(
                "  {} {}",
                DAYS[usize::from(day.weekday) - 1],
                slots.join(" ")
            );
        }
    }
}

/// R4 proof of search and detail: `75011`, sorted points, then the first one found again by id.
#[tokio::test]
#[ignore = "calls the real Chronopost service with the owner's account; run with --ignored"]
async fn live_search_75011_then_detail_of_the_first_point() {
    let c = ChronopostCarrier::new(live_config()).expect("carrier");
    let points = search(&c).await.expect("live search");
    assert!(!points.is_empty() && points.len() <= 10);
    assert!(
        points
            .windows(2)
            .all(|p| p[0].distance_meters.unwrap_or(u32::MAX)
                <= p[1].distance_meters.unwrap_or(u32::MAX))
    );
    let first = &points[0];
    let detail = c
        .get_pickup_point(
            Uuid::nil(),
            Uuid::nil(),
            METHOD_PICKUP,
            "FR",
            &first.id,
            1_000,
        )
        .await
        .expect("live detail")
        .expect("first point found by id");
    assert_eq!((&detail.id, &detail.postcode), (&first.id, &first.postcode));
    // Aggregates only: they settle the assumptions of the spec without printing any answer.
    println!(
        "chronopost live: points={} with_hours={} with_distance={} with_capacity_below_20kg={}",
        points.len(),
        points
            .iter()
            .filter(|p| !p.opening_hours.is_empty())
            .count(),
        points
            .iter()
            .filter(|p| p.distance_meters.is_some())
            .count(),
        points
            .iter()
            .filter(|p| p.max_weight_grams.is_some_and(|w| w < 20_000))
            .count(),
    );
}
