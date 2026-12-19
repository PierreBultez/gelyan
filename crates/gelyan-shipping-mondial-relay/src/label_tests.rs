//! Mondial Relay API2 label tests: configuration, readiness, request mapping, loopback HTTP and
//! ignored live test. Every XML body and credential below is an original synthetic fixture.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use gelyan_ext::{ConfigResolver, LabelFormat};
use gelyan_shipping_support::{MAX_MONDIAL_RELAY_API2_XML_BYTES, validate_label_pdf};
use gelyan_types::{ConfigFieldType, GelyanError, Scope};
use time::macros::datetime;

use super::*;

const LOGIN: &str = "test-api2@gelyan.local";
const PASSWORD: &str = "test-api2-password";
const CUSTOMER_ID: &str = "BDTEST13";

fn sender_config() -> LabelSenderConfig {
    LabelSenderConfig {
        first_name: Some("Camille".to_owned()),
        last_name: Some("Exemple".to_owned()),
        company: Some("Atelier Exemple".to_owned()),
        street_line1: Some("12 rue de la Paix".to_owned()),
        street_line2: Some("Bâtiment B".to_owned()),
        postcode: Some("75002".to_owned()),
        city: Some("Paris".to_owned()),
        country_code: Some("FR".to_owned()),
        phone: Some("+33 1 23 45 67 89".to_owned()),
        email: Some("expediteur@example.invalid".to_owned()),
    }
}

fn label_cfg() -> MondialRelayConfig {
    MondialRelayConfig {
        enabled: true,
        enseigne: Some("BDTEST13".to_owned()),
        private_key: Some("PrivateK".to_owned()),
        label_format: LabelFormat::A4,
        label_sender: sender_config(),
        ..MondialRelayConfig::default()
    }
}

fn sender_party() -> LabelParty {
    sender_config().to_party()
}

fn recipient_party() -> LabelParty {
    LabelParty {
        first_name: "Jean".to_owned(),
        last_name: "Test".to_owned(),
        company: None,
        street_line1: "4 avenue des Tests".to_owned(),
        street_line2: None,
        postcode: "69001".to_owned(),
        city: "Lyon".to_owned(),
        country_code: "FR".to_owned(),
        phone: Some("0612345678".to_owned()),
        email: Some("destinataire@example.invalid".to_owned()),
    }
}

fn pickup_point() -> gelyan_ext::LabelPickupPoint {
    gelyan_ext::LabelPickupPoint {
        point_id: "000101".to_owned(),
        name: "Relais Exemple".to_owned(),
        street_lines: vec!["14 boulevard Voltaire".to_owned()],
        postcode: "75011".to_owned(),
        city: "Paris".to_owned(),
        country_code: "FR".to_owned(),
    }
}

fn label_request(format: LabelFormat) -> LabelRequest {
    LabelRequest {
        label_id: Uuid::nil(),
        carrier_reference: "GEL_LABEL_1".to_owned(),
        channel_id: Uuid::nil(),
        store_id: Uuid::nil(),
        carrier_code: MONDIAL_RELAY_CARRIER_CODE.to_owned(),
        method_code: METHOD_RELAY.to_owned(),
        weight_grams: 1_500,
        format,
        sender: sender_party(),
        recipient: recipient_party(),
        pickup_point: Some(pickup_point()),
    }
}

fn carrier_with(
    config: MondialRelayConfig,
    origin: Option<&str>,
    credentials: Option<(&str, &str, &str)>,
    environment: Api2Environment,
    demo: bool,
) -> MondialRelayCarrier {
    let mut carrier = MondialRelayCarrier::new(config).unwrap();
    if let Some(origin) = origin {
        carrier = carrier.with_loopback_test_origin(origin).unwrap();
    }
    if let Some((login, password, customer_id)) = credentials {
        carrier = carrier.with_api2_credentials(login, password, customer_id);
    }
    carrier = carrier.with_api2_environment(environment);
    if demo {
        carrier = carrier.with_demo_synthetic_labels();
    }
    carrier
}

fn ready_carrier(origin: &str) -> MondialRelayCarrier {
    carrier_with(
        label_cfg(),
        Some(origin),
        Some((LOGIN, PASSWORD, CUSTOMER_ID)),
        Api2Environment::Sandbox,
        false,
    )
}

// ---- Loopback server -------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct MockRequest {
    method: String,
    path: String,
    host: String,
    body: String,
}

struct MockReply {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

impl MockReply {
    fn xml(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: "text/xml; charset=utf-8",
            body: body.into().into_bytes(),
        }
    }

    fn pdf(body: Vec<u8>) -> Self {
        Self {
            status: 200,
            content_type: "application/pdf",
            body,
        }
    }

    fn empty(status: u16) -> Self {
        Self {
            status,
            content_type: "text/plain",
            body: Vec::new(),
        }
    }
}

/// Minimal blocking HTTP server. `handler` answers every request and may return a delay.
fn serve_routes(
    handler: impl Fn(&MockRequest) -> (MockReply, Duration) + Send + Sync + 'static,
) -> (String, Arc<Mutex<Vec<MockRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_thread = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut raw = Vec::new();
            let mut buf = [0_u8; 4096];
            let mut content_length = 0_usize;
            let mut header_end = None;
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                if header_end.is_none()
                    && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let head = String::from_utf8_lossy(&raw[..pos]);
                    content_length = head
                        .lines()
                        .find_map(|line| {
                            let lower = line.to_ascii_lowercase();
                            lower
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                }
                if header_end.is_some_and(|end| raw.len() >= end + content_length) {
                    break;
                }
            }
            let head = header_end
                .map(|end| String::from_utf8_lossy(&raw[..end - 4]).into_owned())
                .unwrap_or_default();
            let body = header_end
                .map(|end| raw[end..].to_vec())
                .unwrap_or_default();
            let mut lines = head.lines();
            let first = lines.next().unwrap_or_default();
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or_default().to_owned();
            let path = parts.next().unwrap_or_default().to_owned();
            let host = head
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.trim()
                        .eq_ignore_ascii_case("host")
                        .then(|| value.trim().to_owned())
                })
                .unwrap_or_default();
            let request = MockRequest {
                method,
                path,
                host,
                body: String::from_utf8_lossy(&body).into_owned(),
            };
            seen_thread.lock().unwrap().push(request.clone());
            let (reply, delay) = handler(&request);
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            let head = format!(
                "HTTP/1.1 {} X\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                reply.status,
                reply.content_type,
                reply.body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&reply.body);
        }
    });
    (origin, seen)
}

fn success_body(host: &str, shipment: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<ShipmentCreationResponse xmlns="http://www.example.org/Response">
  <OutputOptions><OutputFormat>A4</OutputFormat><OutputType>PdfUrl</OutputType></OutputOptions>
  <ShipmentsList>
    <Shipment ShipmentNumber="{shipment}">
      <LabelList><Label><Output>http://{host}/etiquette/{shipment}.pdf</Output></Label></LabelList>
    </Shipment>
  </ShipmentsList>
  <StatusList />
</ShipmentCreationResponse>"#
    )
}

fn error_body(code: i64, level: &str) -> String {
    format!(
        r#"<ShipmentCreationResponse xmlns="http://www.example.org/Response"><StatusList><Status Code="{code}" Level="{level}" Message="fixture"/></StatusList></ShipmentCreationResponse>"#
    )
}

fn demo_pdf_fixture() -> Vec<u8> {
    gelyan_shipping_support::demo_label_pdf("Mondial Relay", "GEL_LABEL_1", "96408887").unwrap()
}

// ---- Configuration ----------------------------------------------------------------------------

#[test]
fn label_schema_exposes_format_and_sender_in_french() {
    let schema = config_section_schema_with_defaults(&MondialRelayConfig::default());
    schema.validate().unwrap();
    schema.assert_has_locale("fr-FR").unwrap();
    let field = |path: &str| schema.fields.iter().find(|f| f.path == path).unwrap();
    let format = field(CONFIG_LABEL_FORMAT);
    assert_eq!(format.field_type, ConfigFieldType::Select);
    assert_eq!(format.default_value, Some(serde_json::json!("a4")));
    let values: Vec<&str> = format.options.iter().map(|o| o.value.as_str()).collect();
    assert_eq!(values, ["a4", "a5", "10x15"]);
    assert_eq!(
        field(CONFIG_LABEL_SENDER_COUNTRY_CODE).default_value,
        Some(serde_json::json!("FR"))
    );
    for path in [
        CONFIG_LABEL_SENDER_FIRST_NAME,
        CONFIG_LABEL_SENDER_LAST_NAME,
        CONFIG_LABEL_SENDER_COMPANY,
        CONFIG_LABEL_SENDER_STREET_LINE1,
        CONFIG_LABEL_SENDER_STREET_LINE2,
        CONFIG_LABEL_SENDER_POSTCODE,
        CONFIG_LABEL_SENDER_CITY,
        CONFIG_LABEL_SENDER_PHONE,
        CONFIG_LABEL_SENDER_EMAIL,
    ] {
        assert_eq!(field(path).field_type, ConfigFieldType::Text);
        assert!(!field(path).required);
        assert!(field(path).default_value.is_none());
    }
}

#[test]
fn label_overrides_validate_format_country_email_and_phone() {
    let base = MondialRelayConfig::default();
    let apply = |path: &str, value: serde_json::Value| {
        base.apply_overrides(&BTreeMap::from([(path.to_owned(), value)]))
    };
    assert_eq!(
        apply(CONFIG_LABEL_FORMAT, serde_json::json!("a5"))
            .unwrap()
            .label_format,
        LabelFormat::A5
    );
    assert_eq!(
        apply(CONFIG_LABEL_FORMAT, serde_json::json!("10x15"))
            .unwrap()
            .label_format,
        LabelFormat::TenByFifteen
    );
    assert_eq!(
        apply(CONFIG_LABEL_FORMAT, serde_json::Value::Null)
            .unwrap()
            .label_format,
        LabelFormat::A4
    );
    for bad in [
        apply(CONFIG_LABEL_FORMAT, serde_json::json!("a3")),
        apply(CONFIG_LABEL_FORMAT, serde_json::json!(4)),
        apply(CONFIG_LABEL_SENDER_COUNTRY_CODE, serde_json::json!("FRA")),
        apply(CONFIG_LABEL_SENDER_EMAIL, serde_json::json!("not-an-email")),
        apply(CONFIG_LABEL_SENDER_PHONE, serde_json::json!("12345")),
    ] {
        let err = bad.expect_err("invalid label override");
        let GelyanError::Validation { code, fields, .. } = err else {
            panic!("validation error expected");
        };
        assert_eq!(code, "invalid_shipping_config");
        assert!(!fields.is_empty());
    }
    // Sender fields are optional; a complete address saves and normalises the country.
    let applied = base
        .apply_overrides(&BTreeMap::from([
            (
                CONFIG_LABEL_SENDER_FIRST_NAME.to_owned(),
                serde_json::json!("Camille"),
            ),
            (
                CONFIG_LABEL_SENDER_LAST_NAME.to_owned(),
                serde_json::json!("Exemple"),
            ),
            (
                CONFIG_LABEL_SENDER_STREET_LINE1.to_owned(),
                serde_json::json!("12 rue de la Paix"),
            ),
            (
                CONFIG_LABEL_SENDER_POSTCODE.to_owned(),
                serde_json::json!("75002"),
            ),
            (
                CONFIG_LABEL_SENDER_CITY.to_owned(),
                serde_json::json!("Paris"),
            ),
            (
                CONFIG_LABEL_SENDER_COUNTRY_CODE.to_owned(),
                serde_json::json!("be"),
            ),
            (
                CONFIG_LABEL_SENDER_EMAIL.to_owned(),
                serde_json::json!("contact@example.invalid"),
            ),
            (
                CONFIG_LABEL_SENDER_PHONE.to_owned(),
                serde_json::json!("+33 6 12 34 56 78"),
            ),
        ]))
        .unwrap();
    assert_eq!(applied.label_sender.country_code.as_deref(), Some("BE"));
    assert!(matches!(
        applied.label_sender_state(),
        LabelSenderState::Complete(_)
    ));
    // Clearing every sender field returns to Missing.
    let cleared = applied
        .apply_overrides(&BTreeMap::from([
            (
                CONFIG_LABEL_SENDER_FIRST_NAME.to_owned(),
                serde_json::Value::Null,
            ),
            (
                CONFIG_LABEL_SENDER_LAST_NAME.to_owned(),
                serde_json::json!("  "),
            ),
            (
                CONFIG_LABEL_SENDER_STREET_LINE1.to_owned(),
                serde_json::Value::Null,
            ),
            (
                CONFIG_LABEL_SENDER_POSTCODE.to_owned(),
                serde_json::Value::Null,
            ),
            (CONFIG_LABEL_SENDER_CITY.to_owned(), serde_json::Value::Null),
            (
                CONFIG_LABEL_SENDER_EMAIL.to_owned(),
                serde_json::Value::Null,
            ),
            (
                CONFIG_LABEL_SENDER_PHONE.to_owned(),
                serde_json::Value::Null,
            ),
        ]))
        .unwrap();
    assert_eq!(cleared.label_sender_state(), LabelSenderState::Missing);
    // Config validation catches malformed sender values built directly.
    let mut bad = MondialRelayConfig::default();
    bad.label_sender.email = Some("nope".to_owned());
    bad.label_sender.phone = Some("abc".to_owned());
    bad.label_sender.country_code = Some("F".to_owned());
    let GelyanError::Validation { fields, .. } = bad.validate().unwrap_err() else {
        panic!("validation error expected");
    };
    for path in [
        CONFIG_LABEL_SENDER_EMAIL,
        CONFIG_LABEL_SENDER_PHONE,
        CONFIG_LABEL_SENDER_COUNTRY_CODE,
    ] {
        assert!(fields.contains_key(path), "{path}");
    }
    // The documented limits keep a long street or a malformed e-mail out of Ready.
    let mut long = sender_config();
    long.street_line1 = Some("1".repeat(41));
    assert_eq!(
        MondialRelayConfig {
            label_sender: long,
            ..MondialRelayConfig::default()
        }
        .label_sender_state(),
        LabelSenderState::Invalid
    );
}

// ---- Readiness / settings / URLs / demo --------------------------------------------------------

struct TestResolver {
    overrides: BTreeMap<String, serde_json::Value>,
    fail: bool,
}

#[async_trait]
impl ConfigResolver for TestResolver {
    async fn get_value(
        &self,
        _scope: Scope,
        _module_id: &str,
        _path: &str,
    ) -> Result<Option<serde_json::Value>, GelyanError> {
        Ok(None)
    }

    async fn get_module_values(
        &self,
        _scope: Scope,
        _module_id: &str,
    ) -> Result<BTreeMap<String, serde_json::Value>, GelyanError> {
        if self.fail {
            return Err(GelyanError::Internal {
                message: "config service unavailable".to_owned(),
            });
        }
        Ok(self.overrides.clone())
    }

    async fn get_secret(
        &self,
        _scope: Scope,
        _module_id: &str,
        _path: &str,
    ) -> Result<Option<String>, GelyanError> {
        Ok(None)
    }
}

#[tokio::test]
async fn readiness_maps_credentials_sender_format_and_demo() {
    let (ch, st) = (Uuid::nil(), Uuid::nil());

    let ready = carrier_with(
        label_cfg(),
        None,
        Some((LOGIN, PASSWORD, CUSTOMER_ID)),
        Api2Environment::Sandbox,
        false,
    );
    let r = ready.label_readiness(ch, st).await;
    assert_eq!(r.status, LabelReadinessStatus::Ready);
    assert_eq!(r.format, Some(LabelFormat::A4));
    assert!(r.credentials_present && r.sender_configured);
    assert!(!r.product_code_configured);
    let settings = ready.label_settings(ch, st).await.unwrap();
    assert_eq!(settings.format, LabelFormat::A4);
    assert_eq!(settings.sender.first_name, "Camille");

    // Format from configuration is returned by label_settings.
    let a5 = carrier_with(
        MondialRelayConfig {
            label_format: LabelFormat::A5,
            ..label_cfg()
        },
        None,
        Some((LOGIN, PASSWORD, CUSTOMER_ID)),
        Api2Environment::Sandbox,
        false,
    );
    assert_eq!(
        a5.label_settings(ch, st).await.unwrap().format,
        LabelFormat::A5
    );

    // Missing / invalid credentials.
    let missing_creds = carrier_with(label_cfg(), None, None, Api2Environment::Sandbox, false);
    let r = missing_creds.label_readiness(ch, st).await;
    assert_eq!(r.status, LabelReadinessStatus::MissingCredentials);
    assert!(!r.credentials_present);
    assert!(r.sender_configured);
    assert_eq!(r.format, Some(LabelFormat::A4));

    let invalid_creds = carrier_with(
        label_cfg(),
        None,
        Some((LOGIN, PASSWORD, "bad")),
        Api2Environment::Sandbox,
        false,
    );
    let r = invalid_creds.label_readiness(ch, st).await;
    assert_eq!(r.status, LabelReadinessStatus::InvalidCredentials);
    assert!(r.credentials_present);

    // Missing / invalid sender.
    let missing_sender = carrier_with(
        MondialRelayConfig {
            label_sender: LabelSenderConfig::default(),
            ..label_cfg()
        },
        None,
        Some((LOGIN, PASSWORD, CUSTOMER_ID)),
        Api2Environment::Sandbox,
        false,
    );
    assert_eq!(
        missing_sender.label_readiness(ch, st).await.status,
        LabelReadinessStatus::MissingSender
    );
    assert_eq!(
        missing_sender.label_settings(ch, st).await,
        Err(LabelError::Misconfigured {
            reason: LabelFailureReason::InvalidSender
        })
    );
    let mut bad_sender = sender_config();
    // A 41-character street passes configuration validation but violates the API2 40-character
    // address limit, so readiness reports InvalidSender without rejecting the whole module.
    bad_sender.street_line1 = Some("1".repeat(41));
    let invalid_sender = carrier_with(
        MondialRelayConfig {
            label_sender: bad_sender,
            ..label_cfg()
        },
        None,
        Some((LOGIN, PASSWORD, CUSTOMER_ID)),
        Api2Environment::Sandbox,
        false,
    );
    assert_eq!(
        invalid_sender.label_readiness(ch, st).await.status,
        LabelReadinessStatus::InvalidSender
    );

    // Demo mode is ready without credentials or sender, and label_settings stays usable.
    let demo = carrier_with(
        MondialRelayConfig {
            label_sender: LabelSenderConfig::default(),
            ..label_cfg()
        },
        None,
        None,
        Api2Environment::Sandbox,
        true,
    );
    let r = demo.label_readiness(ch, st).await;
    assert_eq!(r.status, LabelReadinessStatus::Demo);
    assert!(r.is_ready());
    let settings = demo.label_settings(ch, st).await.unwrap();
    assert_eq!(settings.format, LabelFormat::A4);
    assert_eq!(settings.sender.first_name, "Gelyan");
    assert_eq!(settings.sender.country_code, "FR");

    // Invalid stored overrides make readiness Unavailable and settings Misconfigured.
    let invalid_resolver = Arc::new(TestResolver {
        overrides: BTreeMap::from([(CONFIG_LABEL_FORMAT.to_owned(), serde_json::json!("a3"))]),
        fail: false,
    });
    let invalid_cfg = carrier_with(
        label_cfg(),
        None,
        Some((LOGIN, PASSWORD, CUSTOMER_ID)),
        Api2Environment::Sandbox,
        false,
    )
    .with_config_resolver(invalid_resolver);
    let r = invalid_cfg.label_readiness(ch, st).await;
    assert_eq!(r.status, LabelReadinessStatus::Unavailable);
    assert_eq!(r.format, None);
    assert_eq!(
        invalid_cfg.label_settings(ch, st).await,
        Err(LabelError::Misconfigured {
            reason: LabelFailureReason::InvalidRequest
        })
    );

    // A resolver failure also reports Unavailable.
    let failing = carrier_with(
        label_cfg(),
        None,
        Some((LOGIN, PASSWORD, CUSTOMER_ID)),
        Api2Environment::Sandbox,
        false,
    )
    .with_config_resolver(Arc::new(TestResolver {
        overrides: BTreeMap::new(),
        fail: true,
    }));
    assert_eq!(
        failing.label_readiness(ch, st).await.status,
        LabelReadinessStatus::Unavailable
    );
}

#[test]
fn tracking_portal_and_cancellation_are_fixed_and_safe() {
    let carrier = carrier_with(
        label_cfg(),
        None,
        Some((LOGIN, PASSWORD, CUSTOMER_ID)),
        Api2Environment::Sandbox,
        false,
    );
    assert!(carrier.supports_labels());
    assert!(!carrier.supports_label_cancellation());
    assert_eq!(
        carrier.label_tracking_url("96408887").as_deref(),
        Some("https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition=96408887")
    );
    assert_eq!(
        carrier.label_tracking_url("AB-123_x").as_deref(),
        Some("https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition=AB-123_x")
    );
    assert_eq!(carrier.label_tracking_url(""), None);
    assert_eq!(carrier.label_tracking_url("96 40"), None);
    assert_eq!(carrier.label_tracking_url("A/B"), None);
    assert_eq!(
        carrier.label_tracking_url("x?y=1"),
        None,
        "query injection must be refused"
    );
    assert_eq!(
        carrier.label_portal_url(),
        Some("https://connect.mondialrelay.com")
    );
}

#[tokio::test]
async fn demo_synthetic_labels_never_call_the_network() {
    // No loopback origin, no credentials and no server: any network attempt would fail fast (or
    // hang); the synthetic path must succeed immediately.
    let carrier = carrier_with(
        MondialRelayConfig {
            label_sender: LabelSenderConfig::default(),
            ..label_cfg()
        },
        None,
        None,
        Api2Environment::Production,
        true,
    );
    let request = label_request(LabelFormat::TenByFifteen);
    let started = Instant::now();
    let result = carrier.create_label(&request).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(result.format, LabelFormat::TenByFifteen);
    assert_eq!(result.carrier_reference, "GEL_LABEL_1");
    assert_eq!(
        result.parcel_number,
        format!("DEMO-{}", Uuid::nil().simple())
    );
    validate_label_pdf(&result.pdf, MAX_LABEL_PDF_BYTES).unwrap();
    assert!(result.pdf.starts_with(b"%PDF-"));
    let text = String::from_utf8_lossy(&result.pdf);
    assert!(text.contains("GEL_LABEL_1"));
    assert!(text.contains("Mondial Relay"));
    // The synthetic parcel number is safe for the public tracking URL.
    assert_eq!(
        carrier.label_tracking_url(&result.parcel_number).as_deref(),
        Some(
            format!(
                "https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition={}",
                result.parcel_number
            )
            .as_str()
        )
    );
    // Demo labels are not real carrier parcels: cancellation remains unsupported.
    assert_eq!(
        carrier
            .cancel_label(&CancelLabelRequest {
                label_id: Uuid::nil(),
                channel_id: Uuid::nil(),
                store_id: Uuid::nil(),
                carrier_reference: "GEL_LABEL_1".to_owned(),
                parcel_number: result.parcel_number,
            })
            .await,
        Err(LabelError::Rejected {
            reason: LabelFailureReason::CancelNotSupported
        })
    );
}

// ---- Loopback HTTP ----------------------------------------------------------------------------

#[tokio::test]
async fn api2_success_requests_xml_downloads_pdf_and_returns_parcel() {
    let expected_pdf = demo_pdf_fixture();
    let pdf_for_server = expected_pdf.clone();
    let (origin, seen) = serve_routes(move |req| match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/api/shipment") => (
            MockReply::xml(200, success_body(&req.host, "96408887")),
            Duration::ZERO,
        ),
        ("GET", "/etiquette/96408887.pdf") => {
            (MockReply::pdf(pdf_for_server.clone()), Duration::ZERO)
        }
        _ => (MockReply::empty(404), Duration::ZERO),
    });
    // Production is selected explicitly: the loopback origin must still win.
    let carrier = carrier_with(
        label_cfg(),
        Some(&origin),
        Some((LOGIN, PASSWORD, CUSTOMER_ID)),
        Api2Environment::Production,
        false,
    );
    let mut request = label_request(LabelFormat::A5);
    request.weight_grams = 2_000;
    let result = carrier.create_label(&request).await.unwrap();
    assert_eq!(result.parcel_number, "96408887");
    assert_eq!(result.format, LabelFormat::A5);
    assert_eq!(result.carrier_reference, "GEL_LABEL_1");
    assert_eq!(result.pdf, expected_pdf);
    assert_eq!(
        carrier.label_tracking_url(&result.parcel_number).as_deref(),
        Some("https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition=96408887")
    );
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/api/shipment");
    let xml = &requests[0].body;
    assert!(xml.contains("xmlns=\"http://www.example.org/Request\""));
    assert!(xml.contains("<Login>test-api2@gelyan.local</Login>"));
    assert!(xml.contains("<CustomerId>BDTEST13</CustomerId>"));
    assert!(xml.contains("<OutputFormat>A5</OutputFormat>"));
    assert!(xml.contains("<OrderNo>GEL_LABEL_1</OrderNo>"));
    assert!(xml.contains("Mode=\"24R\""));
    assert!(xml.contains("Location=\"000101\""));
    assert!(xml.contains("Value=\"2000\""));
    assert!(xml.contains("<CountryCode>FR</CountryCode>"));
    assert_eq!(requests[1].method, "GET");
    assert_eq!(requests[1].path, "/etiquette/96408887.pdf");
}

#[tokio::test]
async fn api2_refusals_and_credentials_map_to_typed_label_errors() {
    let cases: Vec<(u16, String, LabelError, usize)> = vec![
        (
            200,
            error_body(10034, "Error"),
            LabelError::Rejected {
                reason: LabelFailureReason::WeightAboveLimit,
            },
            1,
        ),
        (
            200,
            error_body(10001, "Critical Error"),
            LabelError::Misconfigured {
                reason: LabelFailureReason::CredentialsRefused,
            },
            1,
        ),
        (
            200,
            error_body(10002, "Critical Error"),
            LabelError::Misconfigured {
                reason: LabelFailureReason::ContractRefused,
            },
            1,
        ),
        (
            200,
            error_body(10073, "Error"),
            LabelError::Rejected {
                reason: LabelFailureReason::PickupPointClosed,
            },
            1,
        ),
        (
            200,
            error_body(10071, "Error"),
            LabelError::Rejected {
                reason: LabelFailureReason::PickupPointUnknown,
            },
            1,
        ),
        (
            200,
            error_body(10061, "Error"),
            LabelError::Rejected {
                reason: LabelFailureReason::InvalidRequest,
            },
            1,
        ),
        (
            200,
            error_body(10064, "Error"),
            LabelError::Uncertain {
                reason: LabelFailureReason::InvalidResponse,
            },
            1,
        ),
        (
            401,
            String::new(),
            LabelError::Misconfigured {
                reason: LabelFailureReason::CredentialsRefused,
            },
            1,
        ),
        (
            403,
            String::new(),
            LabelError::Misconfigured {
                reason: LabelFailureReason::CredentialsRefused,
            },
            1,
        ),
        (
            404,
            String::new(),
            LabelError::Misconfigured {
                reason: LabelFailureReason::ContractRefused,
            },
            1,
        ),
        (
            429,
            String::new(),
            LabelError::Rejected {
                reason: LabelFailureReason::QuotaExceeded,
            },
            1,
        ),
        (
            400,
            String::new(),
            LabelError::Rejected {
                reason: LabelFailureReason::CarrierRefused,
            },
            1,
        ),
        (
            500,
            String::new(),
            LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            },
            1,
        ),
        (
            302,
            String::new(),
            LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            },
            1,
        ),
    ];
    for (status, body, expected, calls) in cases {
        let reply = if status == 200 {
            MockReply::xml(200, body)
        } else {
            MockReply::empty(status)
        };
        let (origin, seen) = serve_routes(move |_| {
            (
                MockReply {
                    status: reply.status,
                    content_type: reply.content_type,
                    body: reply.body.clone(),
                },
                Duration::ZERO,
            )
        });
        let carrier = ready_carrier(&origin);
        assert_eq!(
            carrier.create_label(&label_request(LabelFormat::A4)).await,
            Err(expected),
            "status {status}"
        );
        assert_eq!(seen.lock().unwrap().len(), calls, "status {status}");
    }

    // Missing or malformed credentials are refused before any request.
    let (origin, seen) = serve_routes(|_| (MockReply::empty(500), Duration::ZERO));
    let no_credentials = carrier_with(
        label_cfg(),
        Some(&origin),
        None,
        Api2Environment::Sandbox,
        false,
    );
    assert_eq!(
        no_credentials
            .create_label(&label_request(LabelFormat::A4))
            .await,
        Err(LabelError::Misconfigured {
            reason: LabelFailureReason::CredentialsRefused
        })
    );
    let bad_customer = carrier_with(
        label_cfg(),
        Some(&origin),
        Some((LOGIN, PASSWORD, "bad")),
        Api2Environment::Sandbox,
        false,
    );
    assert_eq!(
        bad_customer
            .create_label(&label_request(LabelFormat::A4))
            .await,
        Err(LabelError::Misconfigured {
            reason: LabelFailureReason::CredentialsRefused
        })
    );
    assert_eq!(seen.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn api2_truncated_invalid_pdf_and_untrusted_url_are_uncertain() {
    let cases: Vec<(&'static str, LabelError)> = vec![
        (
            "truncated XML",
            LabelError::Uncertain {
                reason: LabelFailureReason::InvalidResponse,
            },
        ),
        (
            "PDF is not a PDF",
            LabelError::Uncertain {
                reason: LabelFailureReason::InvalidPdf,
            },
        ),
        (
            "PDF too short",
            LabelError::Uncertain {
                reason: LabelFailureReason::InvalidPdf,
            },
        ),
        (
            "PDF download 404",
            LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            },
        ),
        (
            "untrusted PDF host",
            LabelError::Uncertain {
                reason: LabelFailureReason::InvalidPdf,
            },
        ),
    ];
    for (name, expected) in cases {
        let (origin, seen) = serve_routes(move |req| {
            if req.method == "POST" {
                let body = match name {
                    "truncated XML" => success_body("placeholder", "96408887")[..120].to_owned(),
                    "untrusted PDF host" => success_body("evil.example", "96408887"),
                    _ => success_body(&req.host, "96408887"),
                };
                return (MockReply::xml(200, body), Duration::ZERO);
            }
            let reply = match name {
                "PDF is not a PDF" => MockReply::pdf(b"this is not a pdf fixture".to_vec()),
                "PDF too short" => MockReply::pdf(b"%PDF-1.4\n".to_vec()),
                "PDF download 404" => MockReply::empty(404),
                _ => MockReply::pdf(demo_pdf_fixture()),
            };
            (reply, Duration::ZERO)
        });
        let carrier = ready_carrier(&origin);
        assert_eq!(
            carrier.create_label(&label_request(LabelFormat::A4)).await,
            Err(expected),
            "{name}"
        );
        let requests = seen.lock().unwrap().clone();
        if name == "untrusted PDF host" {
            assert_eq!(requests.len(), 1, "untrusted URL must never be fetched");
        }
    }
}

#[tokio::test]
async fn api2_timeout_is_uncertain_not_an_unavailable_before_send() {
    let (origin, seen) = serve_routes(|_| (MockReply::empty(200), Duration::from_millis(7_000)));
    let carrier = ready_carrier(&origin);
    let started = Instant::now();
    let result = carrier.create_label(&label_request(LabelFormat::A4)).await;
    assert_eq!(
        result,
        Err(LabelError::Uncertain {
            reason: LabelFailureReason::CarrierUnavailable
        })
    );
    assert!(started.elapsed() >= Duration::from_secs(5));
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn connection_refused_before_send_is_the_only_retryable_failure() {
    let probe = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", probe.local_addr().unwrap());
    drop(probe);
    let carrier = ready_carrier(&origin);
    assert_eq!(
        carrier.create_label(&label_request(LabelFormat::A4)).await,
        Err(LabelError::UnavailableBeforeSend)
    );
}

#[test]
fn debug_never_exposes_api2_credentials_or_sender_pii() {
    let carrier = carrier_with(
        label_cfg(),
        Some("http://127.0.0.1:12113"),
        Some((LOGIN, PASSWORD, CUSTOMER_ID)),
        Api2Environment::Sandbox,
        false,
    );
    let shown = format!("{carrier:?}");
    assert!(!shown.contains(LOGIN));
    assert!(!shown.contains(PASSWORD));
    assert!(!shown.contains(CUSTOMER_ID));
    assert!(!shown.contains("Camille"));
    assert!(!shown.contains("12 rue de la Paix"));
    assert!(shown.contains("api2_credentials"));
    assert!(shown.contains("loopback_test_origin"));
    assert!(shown.contains("demo_synthetic_labels"));
}

#[test]
fn api2_request_timeout_and_limits_are_the_documented_constants() {
    assert_eq!(MAX_MONDIAL_RELAY_API2_XML_BYTES, 1_048_576);
    assert_eq!(MAX_LABEL_PDF_BYTES, 5_242_880);
    assert_eq!(REQUEST_TIMEOUT, Duration::from_secs(6));
    assert_eq!(CONNECT_TIMEOUT, Duration::from_secs(3));
}

// ---- Ignored live test ------------------------------------------------------------------------

/// Live acceptance against the Mondial Relay API2 **sandbox** only.
///
/// Requires `GELYAN_MONDIAL_RELAY_API2_LOGIN`, `GELYAN_MONDIAL_RELAY_API2_PASSWORD` and
/// `GELYAN_MONDIAL_RELAY_API2_CUSTOMER_ID`. The production endpoint is never selected here. The
/// point id can be overridden with `GELYAN_MONDIAL_RELAY_API2_POINT_ID` (defaults to the public
/// API2 example location `FR-66974`); the recipient is synthetic. Only the parcel number, format
/// and PDF size are printed: never credentials, the request or the full response.
#[tokio::test]
#[ignore = "calls live Mondial Relay API2 sandbox; run with --ignored and sandbox credentials"]
async fn live_api2_sandbox_create_label() {
    let (Ok(login), Ok(password), Ok(customer_id)) = (
        std::env::var("GELYAN_MONDIAL_RELAY_API2_LOGIN"),
        std::env::var("GELYAN_MONDIAL_RELAY_API2_PASSWORD"),
        std::env::var("GELYAN_MONDIAL_RELAY_API2_CUSTOMER_ID"),
    ) else {
        panic!(
            "set GELYAN_MONDIAL_RELAY_API2_LOGIN, GELYAN_MONDIAL_RELAY_API2_PASSWORD and GELYAN_MONDIAL_RELAY_API2_CUSTOMER_ID to a Mondial Relay API2 sandbox account"
        );
    };
    let point_id = std::env::var("GELYAN_MONDIAL_RELAY_API2_POINT_ID")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "FR-66974".to_owned());
    let cfg = MondialRelayConfig {
        enabled: true,
        label_format: LabelFormat::A4,
        label_sender: sender_config(),
        ..MondialRelayConfig::default()
    };
    // Sandbox is the default and is selected explicitly. No loopback override is set.
    let carrier = MondialRelayCarrier::new(cfg)
        .expect("carrier")
        .with_api2_credentials(login, password, customer_id)
        .with_api2_environment(Api2Environment::Sandbox)
        .with_clock(Arc::new(|| datetime!(2026-12-14 09:00 UTC)));
    let mut request = label_request(LabelFormat::A4);
    request.label_id = Uuid::now_v7();
    let label_hex = request.label_id.simple().to_string();
    request.carrier_reference = format!("GELTEST{}", &label_hex[..7]).to_ascii_uppercase();
    request.pickup_point = Some(gelyan_ext::LabelPickupPoint {
        point_id,
        name: "Point relais de test".to_owned(),
        street_lines: Vec::new(),
        postcode: String::new(),
        city: String::new(),
        country_code: "FR".to_owned(),
    });
    match carrier.create_label(&request).await {
        Ok(result) => {
            validate_label_pdf(&result.pdf, MAX_LABEL_PDF_BYTES)
                .expect("sandbox answer must be a valid PDF");
            println!(
                "mondial_relay API2 sandbox label: parcel={} format={} pdf_bytes={}",
                result.parcel_number,
                result.format,
                result.pdf.len()
            );
        }
        Err(error) => panic!("live API2 sandbox label failed: {error}"),
    }
}
