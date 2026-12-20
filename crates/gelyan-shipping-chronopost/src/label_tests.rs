//! Chronopost label tests: configuration, readiness, ShippingServiceWS/TrackingServiceWS over
//! loopback HTTP, cancellation and ignored live tests. Every XML body and credential below is an
//! original synthetic fixture; the Admin search credentials deliberately differ from the injected
//! label credentials to prove the label flow never falls back to configuration secrets.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use gelyan_ext::{
    ConfigResolver, LabelError, LabelFailureReason, LabelFormat, LabelParty, LabelPickupPoint,
    LabelReadinessStatus, LabelRequest,
};
use gelyan_shipping_support::{
    CONNECT_TIMEOUT, MAX_CHRONOPOST_SOAP_ANSWER_BYTES, MAX_LABEL_PDF_BYTES, parse_xml_tree_bounded,
    validate_label_pdf,
};
use gelyan_types::{ConfigFieldType, CurrencyCode, GelyanError, Scope};
use sha2::{Digest, Sha256};
use time::macros::datetime;

use super::*;

const LABEL_ACCOUNT: &str = "10203040";
const LABEL_PASSWORD: &str = "505152";
const SEARCH_ACCOUNT: &str = "99999999";
const SEARCH_PASSWORD: &str = "000000";
const PRODUCT: &str = "T1";
const NOW: OffsetDateTime = datetime!(2026-12-14 09:00 UTC);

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

fn label_cfg() -> ChronopostConfig {
    ChronopostConfig {
        enabled: true,
        account_number: Some(SEARCH_ACCOUNT.to_owned()),
        password: Some(SEARCH_PASSWORD.to_owned()),
        product_code: ProductCode::parse(PRODUCT),
        label_format: LabelFormat::A4,
        label_sender: sender_config(),
        ..ChronopostConfig::default()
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

fn pickup_point() -> LabelPickupPoint {
    LabelPickupPoint {
        point_id: "7501A".to_owned(),
        name: "Relais Exemple".to_owned(),
        street_lines: vec!["8 rue des Tests".to_owned()],
        postcode: "75001".to_owned(),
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
        carrier_code: CHRONOPOST_CARRIER_CODE.to_owned(),
        method_code: METHOD_PICKUP.to_owned(),
        weight_grams: 1_500,
        format,
        sender: sender_party(),
        recipient: recipient_party(),
        pickup_point: Some(pickup_point()),
    }
}

fn cancel_request(parcel: &str) -> CancelLabelRequest {
    CancelLabelRequest {
        label_id: Uuid::nil(),
        channel_id: Uuid::nil(),
        store_id: Uuid::nil(),
        carrier_reference: "GEL_LABEL_1".to_owned(),
        parcel_number: parcel.to_owned(),
    }
}

fn carrier_with(
    config: ChronopostConfig,
    origin: Option<&str>,
    label_credentials: Option<(&str, &str)>,
    demo: bool,
) -> ChronopostCarrier {
    let mut carrier = ChronopostCarrier::new(config)
        .unwrap()
        .with_clock(Arc::new(|| NOW));
    if let Some(origin) = origin {
        carrier = carrier.with_loopback_test_origin(origin).unwrap();
    }
    if let Some((account, password)) = label_credentials {
        carrier = carrier.with_label_credentials(account, password);
    }
    if demo {
        carrier = carrier.with_demo_synthetic_labels();
    }
    carrier
}

fn ready_carrier(origin: &str) -> ChronopostCarrier {
    carrier_with(
        label_cfg(),
        Some(origin),
        Some((LABEL_ACCOUNT, LABEL_PASSWORD)),
        false,
    )
}

// ---- Loopback server -------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct MockRequest {
    method: String,
    path: String,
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

    fn empty(status: u16) -> Self {
        Self {
            status,
            content_type: "text/plain",
            body: Vec::new(),
        }
    }
}

/// Minimal blocking HTTP server; `handler` answers every request and may return a delay.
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
            let first = head.lines().next().unwrap_or_default();
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or_default().to_owned();
            let path = parts.next().unwrap_or_default().to_owned();
            let request = MockRequest {
                method,
                path,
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

fn demo_pdf() -> Vec<u8> {
    demo_label_pdf("Chronopost", "GEL_LABEL_1", "CR900000001FR").unwrap()
}

fn shipping_soap_body(inner: &str) -> String {
    format!(
        r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><ns2:shippingMultiParcelV7Response xmlns:ns2="{SHIPPING_NAMESPACE}"><return>{inner}</return></ns2:shippingMultiParcelV7Response></soap:Body></soap:Envelope>"#
    )
}

fn shipping_success_body(pdf: &[u8]) -> String {
    let encoded = BASE64.encode(pdf);
    shipping_soap_body(&format!(
        "<errorCode>0</errorCode><resultMultiParcelValue><pdfEtiquette>{encoded}</pdfEtiquette><skybillNumber>CR900000001FR</skybillNumber></resultMultiParcelValue>"
    ))
}

fn shipping_error_body(code: i32, message: &str) -> String {
    shipping_soap_body(&format!(
        "<errorCode>{code}</errorCode><errorMessage>{message}</errorMessage>"
    ))
}

fn cancel_body(code: i32, message: &str) -> String {
    format!(
        r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><ns2:cancelSkybillResponse xmlns:ns2="{TRACKING_NAMESPACE}"><return><errorCode>{code}</errorCode><errorMessage>{message}</errorMessage><statusCode>0</statusCode></return></ns2:cancelSkybillResponse></soap:Body></soap:Envelope>"#
    )
}

fn soap_fault_body(code: &str, message: &str) -> String {
    format!(
        r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><soap:Fault><faultcode>soap:{code}</faultcode><faultstring>{message}</faultstring></soap:Fault></soap:Body></soap:Envelope>"#
    )
}

// ---- Configuration ----------------------------------------------------------------------------

#[test]
fn label_schema_exposes_format_and_sender_in_french() {
    let schema = config::config_section_schema_with_defaults(&ChronopostConfig::default());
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
    }
}

#[test]
fn label_overrides_validate_format_country_email_and_phone() {
    let base = ChronopostConfig::default();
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
    let mut bad = ChronopostConfig::default();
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
async fn readiness_uses_injected_label_credentials_only_and_maps_every_state() {
    let (ch, st) = (Uuid::nil(), Uuid::nil());
    let ready = carrier_with(
        label_cfg(),
        None,
        Some((LABEL_ACCOUNT, LABEL_PASSWORD)),
        false,
    );
    let r = ready.label_readiness(ch, st).await;
    assert_eq!(r.status, LabelReadinessStatus::Ready);
    assert_eq!(r.format, Some(LabelFormat::A4));
    assert!(r.credentials_present);
    assert!(r.product_code_configured);
    assert!(r.sender_configured);
    let settings = ready.label_settings(ch, st).await.unwrap();
    assert_eq!(settings.format, LabelFormat::A4);
    assert_eq!(settings.sender.first_name, "Camille");

    // No injected label credentials: the Admin search secrets (99999999 / 000000) must NOT be
    // used for labels, even though they are valid and configured.
    let no_label_creds = carrier_with(label_cfg(), None, None, false);
    let r = no_label_creds.label_readiness(ch, st).await;
    assert_eq!(r.status, LabelReadinessStatus::MissingCredentials);
    assert!(!r.credentials_present);
    assert_eq!(
        no_label_creds
            .create_label(&label_request(LabelFormat::A4))
            .await,
        Err(LabelError::Misconfigured {
            reason: LabelFailureReason::CredentialsRefused
        })
    );

    // Malformed injected credentials are InvalidCredentials.
    let bad_creds = carrier_with(label_cfg(), None, Some(("123", LABEL_PASSWORD)), false);
    assert_eq!(
        bad_creds.label_readiness(ch, st).await.status,
        LabelReadinessStatus::InvalidCredentials
    );
    let bad_creds = carrier_with(label_cfg(), None, Some((LABEL_ACCOUNT, "abcdef")), false);
    assert_eq!(
        bad_creds.label_readiness(ch, st).await.status,
        LabelReadinessStatus::InvalidCredentials
    );

    // Missing product code.
    let no_product = carrier_with(
        ChronopostConfig {
            product_code: None,
            ..label_cfg()
        },
        None,
        Some((LABEL_ACCOUNT, LABEL_PASSWORD)),
        false,
    );
    let r = no_product.label_readiness(ch, st).await;
    assert_eq!(r.status, LabelReadinessStatus::MissingProductCode);
    assert!(!r.product_code_configured);

    // Missing / incomplete sender.
    let missing_sender = carrier_with(
        ChronopostConfig {
            label_sender: LabelSenderConfig::default(),
            ..label_cfg()
        },
        None,
        Some((LABEL_ACCOUNT, LABEL_PASSWORD)),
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
    let incomplete_sender = carrier_with(
        ChronopostConfig {
            label_sender: LabelSenderConfig {
                first_name: Some("Camille".to_owned()),
                last_name: Some("Exemple".to_owned()),
                postcode: Some("75002".to_owned()),
                city: Some("Paris".to_owned()),
                ..LabelSenderConfig::default()
            },
            ..label_cfg()
        },
        None,
        Some((LABEL_ACCOUNT, LABEL_PASSWORD)),
        false,
    );
    assert_eq!(
        incomplete_sender.label_readiness(ch, st).await.status,
        LabelReadinessStatus::InvalidSender
    );

    // Format from configuration is returned by label_settings.
    let a5 = carrier_with(
        ChronopostConfig {
            label_format: LabelFormat::A5,
            ..label_cfg()
        },
        None,
        Some((LABEL_ACCOUNT, LABEL_PASSWORD)),
        false,
    );
    assert_eq!(
        a5.label_settings(ch, st).await.unwrap().format,
        LabelFormat::A5
    );

    // Demo mode is ready without credentials, product or sender.
    let demo = carrier_with(
        ChronopostConfig {
            label_sender: LabelSenderConfig::default(),
            product_code: None,
            account_number: None,
            password: None,
            ..label_cfg()
        },
        None,
        None,
        true,
    );
    let r = demo.label_readiness(ch, st).await;
    assert_eq!(r.status, LabelReadinessStatus::Demo);
    assert!(r.is_ready());
    let settings = demo.label_settings(ch, st).await.unwrap();
    assert_eq!(settings.format, LabelFormat::A4);
    assert_eq!(settings.sender.first_name, "Gelyan");

    // Network disabled outside demo mode: labels cannot be generated.
    let disabled = carrier_with(
        label_cfg(),
        None,
        Some((LABEL_ACCOUNT, LABEL_PASSWORD)),
        false,
    )
    .with_network_disabled();
    let r = disabled.label_readiness(ch, st).await;
    assert_eq!(r.status, LabelReadinessStatus::Unavailable);
    assert_eq!(r.format, Some(LabelFormat::A4));

    // Invalid stored overrides make readiness Unavailable and settings Misconfigured.
    let invalid_resolver = Arc::new(TestResolver {
        overrides: BTreeMap::from([(CONFIG_LABEL_FORMAT.to_owned(), serde_json::json!("a3"))]),
        fail: false,
    });
    let invalid_cfg = carrier_with(
        label_cfg(),
        None,
        Some((LABEL_ACCOUNT, LABEL_PASSWORD)),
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
        Some((LABEL_ACCOUNT, LABEL_PASSWORD)),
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

#[tokio::test]
async fn labels_disabled_blocks_readiness_settings_creation_and_cancellation_without_network() {
    let (origin, seen) = serve_routes(|_| (MockReply::empty(200), Duration::ZERO));
    let carrier = carrier_with(
        label_cfg(),
        Some(&origin),
        Some((LABEL_ACCOUNT, LABEL_PASSWORD)),
        false,
    )
    .with_labels_disabled();
    let (ch, st) = (Uuid::nil(), Uuid::nil());
    let readiness = carrier.label_readiness(ch, st).await;
    assert_eq!(readiness.status, LabelReadinessStatus::Unavailable);
    assert_eq!(readiness.format, Some(LabelFormat::A4));
    assert!(readiness.product_code_configured);
    assert!(readiness.sender_configured);
    assert!(!carrier.supports_label_cancellation());
    assert_eq!(
        carrier.label_settings(ch, st).await,
        Err(LabelError::Misconfigured {
            reason: LabelFailureReason::InvalidRequest
        })
    );
    assert_eq!(
        carrier.create_label(&label_request(LabelFormat::A4)).await,
        Err(LabelError::Misconfigured {
            reason: LabelFailureReason::InvalidRequest
        })
    );
    assert_eq!(
        carrier.cancel_label(&cancel_request("CR900000001FR")).await,
        Err(LabelError::Misconfigured {
            reason: LabelFailureReason::InvalidRequest
        })
    );
    assert!(
        seen.lock().unwrap().is_empty(),
        "disabled labels must never reach the carrier"
    );
}

#[test]
fn tracking_portal_and_label_capabilities() {
    let carrier = carrier_with(
        label_cfg(),
        None,
        Some((LABEL_ACCOUNT, LABEL_PASSWORD)),
        false,
    );
    assert!(carrier.supports_labels());
    assert!(carrier.supports_label_cancellation());
    assert_eq!(
        carrier.label_tracking_url("CR900000001FR").as_deref(),
        Some("https://www.chronopost.fr/tracking-no-cms/suivi-page?listeNumerosLT=CR900000001FR")
    );
    assert_eq!(carrier.label_tracking_url(""), None);
    assert_eq!(carrier.label_tracking_url("CR 900"), None);
    assert_eq!(carrier.label_tracking_url("CR/900"), None);
    assert_eq!(
        carrier.label_portal_url(),
        Some("https://www.chronopost.fr/")
    );
}

#[tokio::test]
async fn demo_synthetic_labels_disable_search_and_label_network() {
    // Even if a loopback origin is attached afterwards, the demo mode must not call the network.
    let (origin, seen) = serve_routes(|_| (MockReply::empty(200), Duration::ZERO));
    let carrier = carrier_with(
        ChronopostConfig {
            label_sender: LabelSenderConfig::default(),
            product_code: None,
            account_number: None,
            password: None,
            ..label_cfg()
        },
        Some(&origin),
        None,
        true,
    );
    let (ch, st) = (Uuid::nil(), Uuid::nil());
    assert_eq!(
        carrier.label_readiness(ch, st).await.status,
        LabelReadinessStatus::Demo
    );
    assert_eq!(
        carrier.pickup_connection_status(ch, st).await,
        PickupCarrierStatus::NetworkDisabled
    );
    // Search is rejected before any carrier call.
    assert!(
        carrier
            .search_pickup_points(
                ch,
                st,
                &PickupPointSearch {
                    carrier_code: CHRONOPOST_CARRIER_CODE.to_owned(),
                    method_code: METHOD_PICKUP.to_owned(),
                    country_code: "FR".to_owned(),
                    postcode: "75011".to_owned(),
                    city: None,
                    total_weight_grams: 1_000,
                    max_results: 10,
                },
            )
            .await
            .is_err()
    );
    assert!(
        carrier
            .quote_rates(&ShippingRateRequest {
                channel_id: ch,
                store_id: st,
                store_locale: "fr-FR".to_owned(),
                destination_country: "FR".to_owned(),
                destination_postcode: None,
                destination_is_eu_member: true,
                destination_is_eu_vat_territory: true,
                currency: CurrencyCode::EUR,
                currency_minor_units: 2,
                subtotal_excl_tax: Decimal::new(5000, 2),
                subtotal_incl_tax: Decimal::new(6000, 2),
                total_weight_grams: 1_000,
                item_count: 1,
                channel_tax_included: true,
            })
            .await
            .unwrap()
            .is_empty()
    );

    let request = label_request(LabelFormat::TenByFifteen);
    let result = carrier.create_label(&request).await.unwrap();
    assert_eq!(result.format, LabelFormat::TenByFifteen);
    assert_eq!(result.carrier_reference, "GEL_LABEL_1");
    assert_eq!(
        result.parcel_number,
        format!("DEMO-{}", Uuid::nil().simple())
    );
    validate_label_pdf(&result.pdf, MAX_LABEL_PDF_BYTES).unwrap();
    assert!(result.pdf.starts_with(b"%PDF-"));
    let text = String::from_utf8_lossy(&result.pdf);
    assert!(text.contains("Chronopost"));
    assert!(text.contains("GEL_LABEL_1"));
    // Synthetic labels can be cancelled locally without any network call.
    assert_eq!(
        carrier
            .cancel_label(&cancel_request(&result.parcel_number))
            .await,
        Ok(())
    );
    assert!(
        seen.lock().unwrap().is_empty(),
        "demo mode must never call the network"
    );
}

#[test]
fn debug_never_exposes_label_or_search_credentials_or_sender_pii() {
    let carrier = carrier_with(
        label_cfg(),
        Some("http://127.0.0.1:12114"),
        Some((LABEL_ACCOUNT, LABEL_PASSWORD)),
        false,
    );
    let shown = format!("{carrier:?}");
    for secret in [
        LABEL_ACCOUNT,
        LABEL_PASSWORD,
        SEARCH_ACCOUNT,
        SEARCH_PASSWORD,
    ] {
        assert!(!shown.contains(secret), "secret leaked: {secret}");
    }
    for pii in [
        "Camille",
        "Exemple",
        "12 rue de la Paix",
        "expediteur@example.invalid",
    ] {
        assert!(!shown.contains(pii), "sender PII leaked: {pii}");
    }
    assert!(shown.contains("label_credentials"));
    assert!(shown.contains("demo_synthetic_labels"));
    assert!(shown.contains("loopback_test_origin"));
    let cfg = format!("{:?}", label_cfg());
    assert!(!cfg.contains("Camille"));
    assert!(!cfg.contains("12 rue de la Paix"));
    assert!(!cfg.contains(SEARCH_ACCOUNT));
    assert!(!cfg.contains(SEARCH_PASSWORD));
}

#[test]
fn label_constants_match_the_documented_limits() {
    assert_eq!(MAX_CHRONOPOST_SOAP_ANSWER_BYTES, 8_388_608);
    assert_eq!(MAX_LABEL_PDF_BYTES, 5_242_880);
    assert_eq!(MAX_CHRONOPOST_WEIGHT_GRAMS, 20_000);
    assert_eq!(REQUEST_TIMEOUT, Duration::from_secs(6));
    assert_eq!(CONNECT_TIMEOUT, Duration::from_secs(3));
}

// ---- Loopback HTTP: ShippingServiceWS + TrackingServiceWS --------------------------------------

#[tokio::test]
async fn shipping_success_sends_the_wsdl_fields_and_returns_the_base64_pdf() {
    let expected_pdf = demo_pdf();
    let pdf_for_server = expected_pdf.clone();
    let (origin, seen) = serve_routes(move |req| {
        if req.method == "POST" && req.path == "/shipping-cxf/ShippingServiceWS" {
            return (
                MockReply::xml(200, shipping_success_body(&pdf_for_server)),
                Duration::ZERO,
            );
        }
        (MockReply::empty(404), Duration::ZERO)
    });
    let carrier = ready_carrier(&origin);
    let mut request = label_request(LabelFormat::A5);
    request.weight_grams = 2_000;
    let result = carrier.create_label(&request).await.unwrap();
    assert_eq!(result.parcel_number, "CR900000001FR");
    assert_eq!(result.format, LabelFormat::A5);
    assert_eq!(result.carrier_reference, "GEL_LABEL_1");
    assert_eq!(result.pdf, expected_pdf);
    assert_eq!(
        carrier.label_tracking_url(&result.parcel_number).as_deref(),
        Some("https://www.chronopost.fr/tracking-no-cms/suivi-page?listeNumerosLT=CR900000001FR")
    );
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/shipping-cxf/ShippingServiceWS");
    let xml = &requests[0].body;
    assert!(xml.contains("xmlns:cxf=\"http://cxf.shipping.soap.chronopost.fr/\""));
    assert!(xml.contains("<cxf:shippingMultiParcelV7>"));
    assert!(xml.contains("<accountNumber>10203040</accountNumber>"));
    assert!(
        !xml.contains(SEARCH_ACCOUNT),
        "search credentials must never be used"
    );
    assert!(xml.contains("<subAccount>0</subAccount>"));
    assert!(xml.contains("<password>505152</password>"));
    assert!(xml.contains("<shipperRef>GEL_LABEL_1</shipperRef>"));
    assert!(xml.contains("<idRelais>7501A</idRelais>"));
    assert!(xml.contains("<productCode>T1</productCode>"));
    assert!(xml.contains("<shipHour>10</shipHour>"));
    assert!(xml.contains("<weight>2</weight>"));
    assert!(xml.contains("<weightUnit>KG</weightUnit>"));
    assert!(xml.contains("<height>0</height>"));
    assert!(xml.contains("<length>0</length>"));
    assert!(xml.contains("<width>0</width>"));
    assert!(xml.contains("<mode>PDF</mode>"));
    assert!(xml.contains("<withReservation>0</withReservation>"));
    assert!(xml.contains("<numberOfParcel>1</numberOfParcel>"));
    assert!(xml.contains("<shipperPreAlert>0</shipperPreAlert>"));
    assert!(xml.contains("<recipientPreAlert>0</recipientPreAlert>"));
    assert!(xml.contains("<customerPreAlert>0</customerPreAlert>"));
    // No undocumented optional fields are sent.
    for omitted in ["<version>", "<modeRetour>", "<service>", "<content1>"] {
        assert!(!xml.contains(omitted), "{omitted}");
    }
}

#[tokio::test]
async fn shipping_refusals_http_statuses_and_faults_map_to_typed_errors() {
    struct Case {
        name: &'static str,
        status: u16,
        body: String,
        expected: LabelError,
    }
    let cases = vec![
        Case {
            name: "carrier refused",
            status: 200,
            body: shipping_error_body(99, "Expédition refusée"),
            expected: LabelError::Rejected {
                reason: LabelFailureReason::CarrierRefused,
            },
        },
        Case {
            name: "invalid credentials text",
            status: 200,
            body: shipping_error_body(2, "Compte ou mot de passe invalide"),
            expected: LabelError::Misconfigured {
                reason: LabelFailureReason::CredentialsRefused,
            },
        },
        Case {
            name: "invalid product text",
            status: 200,
            body: shipping_error_body(4, "Produit non autorisé"),
            expected: LabelError::Misconfigured {
                reason: LabelFailureReason::ProductRefused,
            },
        },
        Case {
            name: "HTTP 401",
            status: 401,
            body: String::new(),
            expected: LabelError::Misconfigured {
                reason: LabelFailureReason::CredentialsRefused,
            },
        },
        Case {
            name: "HTTP 403",
            status: 403,
            body: String::new(),
            expected: LabelError::Misconfigured {
                reason: LabelFailureReason::CredentialsRefused,
            },
        },
        Case {
            name: "HTTP 429 quota",
            status: 429,
            body: String::new(),
            expected: LabelError::Rejected {
                reason: LabelFailureReason::QuotaExceeded,
            },
        },
        Case {
            name: "HTTP 408",
            status: 408,
            body: String::new(),
            expected: LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            },
        },
        Case {
            name: "HTTP 500",
            status: 500,
            body: String::new(),
            expected: LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            },
        },
        Case {
            name: "HTTP 503",
            status: 503,
            body: String::new(),
            expected: LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            },
        },
        Case {
            name: "HTTP 302 redirect",
            status: 302,
            body: String::new(),
            expected: LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            },
        },
        Case {
            name: "HTTP 400",
            status: 400,
            body: String::new(),
            expected: LabelError::Rejected {
                reason: LabelFailureReason::CarrierRefused,
            },
        },
        Case {
            name: "HTTP 404",
            status: 404,
            body: String::new(),
            expected: LabelError::Rejected {
                reason: LabelFailureReason::CarrierRefused,
            },
        },
        Case {
            name: "server fault",
            status: 200,
            body: r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><soap:Fault><faultcode>soap:Server</faultcode><faultstring>mot de passe invalide</faultstring></soap:Fault></soap:Body></soap:Envelope>"#.to_owned(),
            expected: LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            },
        },
        Case {
            name: "client fault with credentials",
            status: 200,
            body: r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><soap:Fault><faultcode>soap:Client</faultcode><faultstring>mot de passe invalide</faultstring></soap:Fault></soap:Body></soap:Envelope>"#.to_owned(),
            expected: LabelError::Misconfigured {
                reason: LabelFailureReason::CredentialsRefused,
            },
        },
        Case {
            name: "client fault other",
            status: 200,
            body: r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><soap:Fault><faultcode>soap:Client</faultcode><faultstring>requête invalide</faultstring></soap:Fault></soap:Body></soap:Envelope>"#.to_owned(),
            expected: LabelError::Rejected {
                reason: LabelFailureReason::CarrierRefused,
            },
        },
        Case {
            name: "HTTP 500 client fault with credentials",
            status: 500,
            body: soap_fault_body("Client", "mot de passe invalide"),
            expected: LabelError::Misconfigured {
                reason: LabelFailureReason::CredentialsRefused,
            },
        },
        Case {
            name: "HTTP 500 client fault with product",
            status: 500,
            body: soap_fault_body("Client", "produit non autorisé"),
            expected: LabelError::Misconfigured {
                reason: LabelFailureReason::ProductRefused,
            },
        },
        Case {
            name: "HTTP 500 server fault",
            status: 500,
            body: soap_fault_body("Server", "mot de passe invalide"),
            expected: LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            },
        },
        Case {
            name: "HTTP 500 non-SOAP body",
            status: 500,
            body: "<html>gateway error</html>".to_owned(),
            expected: LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            },
        },
        Case {
            name: "HTTP 403 client fault with credentials",
            status: 403,
            body: soap_fault_body("Client", "compte inconnu"),
            expected: LabelError::Misconfigured {
                reason: LabelFailureReason::CredentialsRefused,
            },
        },
        Case {
            name: "HTTP 403 client fault with product",
            status: 403,
            body: soap_fault_body("Client", "produit non autorisé"),
            expected: LabelError::Misconfigured {
                reason: LabelFailureReason::ProductRefused,
            },
        },
        Case {
            name: "HTTP 429 stays a quota refusal even with a fault body",
            status: 429,
            body: soap_fault_body("Client", "mot de passe invalide"),
            expected: LabelError::Rejected {
                reason: LabelFailureReason::QuotaExceeded,
            },
        },
        Case {
            name: "missing errorCode",
            status: 200,
            body: shipping_soap_body("<resultMultiParcelValue/>"),
            expected: LabelError::Uncertain {
                reason: LabelFailureReason::InvalidResponse,
            },
        },
        Case {
            name: "non xml",
            status: 200,
            body: "not xml".to_owned(),
            expected: LabelError::Uncertain {
                reason: LabelFailureReason::InvalidResponse,
            },
        },
        Case {
            name: "truncated",
            status: 200,
            body: shipping_success_body(&demo_pdf())[..80].to_owned(),
            expected: LabelError::Uncertain {
                reason: LabelFailureReason::InvalidResponse,
            },
        },
    ];
    for case in cases {
        let body = case.body.clone();
        let status = case.status;
        let (origin, seen) = serve_routes(move |_| {
            (
                MockReply {
                    status,
                    content_type: "text/xml; charset=utf-8",
                    body: body.clone().into_bytes(),
                },
                Duration::ZERO,
            )
        });
        let carrier = ready_carrier(&origin);
        assert_eq!(
            carrier.create_label(&label_request(LabelFormat::A4)).await,
            Err(case.expected),
            "{}",
            case.name
        );
        assert_eq!(seen.lock().unwrap().len(), 1, "{}", case.name);
    }
}

#[tokio::test]
async fn missing_credentials_or_product_are_refused_before_any_network_call() {
    let (origin, seen) = serve_routes(|_| (MockReply::empty(500), Duration::ZERO));
    // The config still has valid Admin search credentials, proving labels never fall back to them.
    let no_label_credentials = carrier_with(label_cfg(), Some(&origin), None, false);
    assert_eq!(
        no_label_credentials
            .create_label(&label_request(LabelFormat::A4))
            .await,
        Err(LabelError::Misconfigured {
            reason: LabelFailureReason::CredentialsRefused
        })
    );
    let bad_label_credentials = carrier_with(
        label_cfg(),
        Some(&origin),
        Some(("12345678", "12345")),
        false,
    );
    assert_eq!(
        bad_label_credentials
            .create_label(&label_request(LabelFormat::A4))
            .await,
        Err(LabelError::Misconfigured {
            reason: LabelFailureReason::CredentialsRefused
        })
    );
    let no_product = carrier_with(
        ChronopostConfig {
            product_code: None,
            ..label_cfg()
        },
        Some(&origin),
        Some((LABEL_ACCOUNT, LABEL_PASSWORD)),
        false,
    );
    assert_eq!(
        no_product
            .create_label(&label_request(LabelFormat::A4))
            .await,
        Err(LabelError::Misconfigured {
            reason: LabelFailureReason::ProductRefused
        })
    );
    // Wrong method, weight and pickup point are refused locally.
    let carrier = ready_carrier(&origin);
    let mut bad_method = label_request(LabelFormat::A4);
    bad_method.method_code = "relay".to_owned();
    assert_eq!(
        carrier.create_label(&bad_method).await,
        Err(LabelError::Rejected {
            reason: LabelFailureReason::InvalidRequest
        })
    );
    let mut heavy = label_request(LabelFormat::A4);
    heavy.weight_grams = 20_001;
    assert_eq!(
        carrier.create_label(&heavy).await,
        Err(LabelError::Rejected {
            reason: LabelFailureReason::WeightAboveLimit
        })
    );
    let mut no_point = label_request(LabelFormat::A4);
    no_point.pickup_point = None;
    assert_eq!(
        carrier.create_label(&no_point).await,
        Err(LabelError::Rejected {
            reason: LabelFailureReason::PickupPointUnknown
        })
    );
    let mut bad_recipient = label_request(LabelFormat::A4);
    bad_recipient.recipient.street_line1 = "  ".to_owned();
    assert_eq!(
        carrier.create_label(&bad_recipient).await,
        Err(LabelError::Rejected {
            reason: LabelFailureReason::InvalidRecipient
        })
    );
    assert_eq!(seen.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn invalid_base64_and_invalid_pdf_are_uncertain() {
    let cases: Vec<(&str, String, LabelFailureReason)> = vec![
        (
            "invalid base64",
            shipping_soap_body(
                "<errorCode>0</errorCode><resultMultiParcelValue><pdfEtiquette>not base64!!</pdfEtiquette><skybillNumber>CR900000001FR</skybillNumber></resultMultiParcelValue>",
            ),
            LabelFailureReason::InvalidPdf,
        ),
        (
            "non pdf bytes",
            shipping_soap_body(&format!(
                "<errorCode>0</errorCode><resultMultiParcelValue><pdfEtiquette>{}</pdfEtiquette><skybillNumber>CR900000001FR</skybillNumber></resultMultiParcelValue>",
                BASE64.encode(b"this is not a pdf fixture")
            )),
            LabelFailureReason::InvalidPdf,
        ),
        (
            "empty pdf element",
            shipping_soap_body(
                "<errorCode>0</errorCode><resultMultiParcelValue><pdfEtiquette>   </pdfEtiquette><skybillNumber>CR900000001FR</skybillNumber></resultMultiParcelValue>",
            ),
            LabelFailureReason::InvalidPdf,
        ),
        (
            "missing pdf element",
            shipping_soap_body(
                "<errorCode>0</errorCode><resultMultiParcelValue><skybillNumber>CR900000001FR</skybillNumber></resultMultiParcelValue>",
            ),
            LabelFailureReason::InvalidResponse,
        ),
        (
            "two parcel values",
            shipping_soap_body(&format!(
                "<errorCode>0</errorCode><resultMultiParcelValue><pdfEtiquette>{0}</pdfEtiquette><skybillNumber>CR900000001FR</skybillNumber></resultMultiParcelValue><resultMultiParcelValue><pdfEtiquette>{0}</pdfEtiquette><skybillNumber>CR900000002FR</skybillNumber></resultMultiParcelValue>",
                BASE64.encode(demo_pdf())
            )),
            LabelFailureReason::InvalidResponse,
        ),
        (
            "unsafe skybill",
            shipping_soap_body(&format!(
                "<errorCode>0</errorCode><resultMultiParcelValue><pdfEtiquette>{}</pdfEtiquette><skybillNumber>CR 900</skybillNumber></resultMultiParcelValue>",
                BASE64.encode(demo_pdf())
            )),
            LabelFailureReason::InvalidResponse,
        ),
    ];
    for (name, body, reason) in cases {
        let (origin, _) =
            serve_routes(move |_| (MockReply::xml(200, body.clone()), Duration::ZERO));
        let carrier = ready_carrier(&origin);
        assert_eq!(
            carrier.create_label(&label_request(LabelFormat::A4)).await,
            Err(LabelError::Uncertain { reason }),
            "{name}"
        );
    }
}

#[tokio::test]
async fn shipping_timeout_is_uncertain_not_retryable() {
    let (origin, seen) = serve_routes(|_| (MockReply::empty(200), Duration::from_millis(7_000)));
    let carrier = ready_carrier(&origin);
    let started = Instant::now();
    assert_eq!(
        carrier.create_label(&label_request(LabelFormat::A4)).await,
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

// ---- Cancellation (TrackingServiceWS) ----------------------------------------------------------

#[tokio::test]
async fn cancellation_success_uses_tracking_service_and_exact_fields() {
    let (origin, seen) = serve_routes(|req| {
        if req.method == "POST" && req.path == "/tracking-cxf/TrackingServiceWS" {
            return (MockReply::xml(200, cancel_body(0, "")), Duration::ZERO);
        }
        (MockReply::empty(404), Duration::ZERO)
    });
    let carrier = ready_carrier(&origin);
    assert_eq!(
        carrier.cancel_label(&cancel_request("CR900000001FR")).await,
        Ok(())
    );
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/tracking-cxf/TrackingServiceWS");
    let xml = &requests[0].body;
    assert!(xml.contains("xmlns:cxf=\"http://cxf.tracking.soap.chronopost.fr/\""));
    assert!(xml.contains("<cxf:cancelSkybill>"));
    assert!(xml.contains("<accountNumber>10203040</accountNumber>"));
    assert!(xml.contains("<password>505152</password>"));
    assert!(xml.contains("<language>fr-FR</language>"));
    assert!(xml.contains("<skybillNumber>CR900000001FR</skybillNumber>"));
    assert!(!xml.contains(SEARCH_ACCOUNT));
}

#[tokio::test]
async fn cancellation_refusals_and_http_errors_are_classified() {
    let cases: Vec<(u16, String, LabelError)> = vec![
        (
            200,
            cancel_body(5, "Annulation refusée"),
            LabelError::Rejected {
                reason: LabelFailureReason::CarrierRefused,
            },
        ),
        (
            200,
            cancel_body(2, "Compte inconnu"),
            LabelError::Misconfigured {
                reason: LabelFailureReason::CredentialsRefused,
            },
        ),
        (
            200,
            cancel_body(4, "Produit non autorisé"),
            LabelError::Rejected {
                reason: LabelFailureReason::CarrierRefused,
            },
        ),
        (
            401,
            String::new(),
            LabelError::Misconfigured {
                reason: LabelFailureReason::CredentialsRefused,
            },
        ),
        (
            429,
            String::new(),
            LabelError::Rejected {
                reason: LabelFailureReason::QuotaExceeded,
            },
        ),
        (
            408,
            String::new(),
            LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            },
        ),
        (
            503,
            String::new(),
            LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            },
        ),
        (
            500,
            soap_fault_body("Client", "compte inconnu"),
            LabelError::Misconfigured {
                reason: LabelFailureReason::CredentialsRefused,
            },
        ),
        (
            500,
            soap_fault_body("Server", "compte inconnu"),
            LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            },
        ),
        (
            500,
            "<html>gateway error</html>".to_owned(),
            LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            },
        ),
        (
            400,
            String::new(),
            LabelError::Rejected {
                reason: LabelFailureReason::CarrierRefused,
            },
        ),
        (
            200,
            cancel_body(0, "")[..40].to_owned(),
            LabelError::Uncertain {
                reason: LabelFailureReason::InvalidResponse,
            },
        ),
    ];
    for (status, body, expected) in cases {
        let (origin, seen) = serve_routes(move |_| {
            (
                MockReply {
                    status,
                    content_type: "text/xml; charset=utf-8",
                    body: body.clone().into_bytes(),
                },
                Duration::ZERO,
            )
        });
        let carrier = ready_carrier(&origin);
        assert_eq!(
            carrier.cancel_label(&cancel_request("CR900000001FR")).await,
            Err(expected),
            "status {status}"
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    // Missing injected credentials are refused before any request (search secrets ignored).
    let (origin, seen) = serve_routes(|_| (MockReply::empty(500), Duration::ZERO));
    let no_creds = carrier_with(label_cfg(), Some(&origin), None, false);
    assert_eq!(
        no_creds
            .cancel_label(&cancel_request("CR900000001FR"))
            .await,
        Err(LabelError::Misconfigured {
            reason: LabelFailureReason::CredentialsRefused
        })
    );
    let carrier = ready_carrier(&origin);
    assert_eq!(
        carrier.cancel_label(&cancel_request("bad number!")).await,
        Err(LabelError::Rejected {
            reason: LabelFailureReason::InvalidRequest
        })
    );
    assert_eq!(seen.lock().unwrap().len(), 0);
}

// ---- Ignored live tests -----------------------------------------------------------------------

fn live_credentials() -> (String, String, String) {
    let (Ok(account), Ok(password), Ok(product)) = (
        std::env::var("GELYAN_CHRONOPOST_ACCOUNT_NUMBER"),
        std::env::var("GELYAN_CHRONOPOST_PASSWORD"),
        std::env::var("GELYAN_CHRONOPOST_PRODUCT_CODE"),
    ) else {
        panic!(
            "set GELYAN_CHRONOPOST_ACCOUNT_NUMBER, GELYAN_CHRONOPOST_PASSWORD and GELYAN_CHRONOPOST_PRODUCT_CODE"
        );
    };
    if std::env::var("GELYAN_CHRONOPOST_LIVE_APPROVED").as_deref() != Ok("1") {
        panic!(
            "set GELYAN_CHRONOPOST_LIVE_APPROVED=1: each call can create a real billable Chronopost shipment"
        );
    }
    (account, password, product)
}

fn live_config(product: &str) -> ChronopostConfig {
    ChronopostConfig {
        enabled: true,
        product_code: ProductCode::parse(product),
        label_format: LabelFormat::A4,
        label_sender: sender_config(),
        ..ChronopostConfig::default()
    }
}

/// Relay fixture matching the local mock's `000101` entry. P1.7 replaces this whole fixture (point
/// id and frozen address together) with a contract-validated relay point before closing R5e.
#[derive(Debug, Clone, Copy)]
struct LiveRelay {
    point_id: &'static str,
    name: &'static str,
    street_lines: &'static [&'static str],
    postcode: &'static str,
    city: &'static str,
    country_code: &'static str,
}

const LIVE_RELAY: LiveRelay = LiveRelay {
    point_id: "000101",
    name: "EPICERIE OBERKAMPF PICKUP",
    street_lines: &["21 RUE OBERKAMPF", "FOND DE COUR"],
    postcode: "75011",
    city: "PARIS",
    country_code: "FR",
};

fn live_relay_point() -> LabelPickupPoint {
    LabelPickupPoint {
        point_id: LIVE_RELAY.point_id.to_owned(),
        name: LIVE_RELAY.name.to_owned(),
        street_lines: LIVE_RELAY
            .street_lines
            .iter()
            .map(|line| (*line).to_owned())
            .collect(),
        postcode: LIVE_RELAY.postcode.to_owned(),
        city: LIVE_RELAY.city.to_owned(),
        country_code: LIVE_RELAY.country_code.to_owned(),
    }
}

/// Frozen relay address as the real worker builds it for a pick-up order
/// (`build_relay_shipping_address` + `party_from_preview`): the point's frozen name/address, the
/// shopper's names, E.164 mobile and customer email.
fn frozen_relay_recipient(point: &LabelPickupPoint) -> LabelParty {
    LabelParty {
        first_name: "Jean".to_owned(),
        last_name: "Test".to_owned(),
        company: Some(point.name.clone()),
        street_line1: point
            .street_lines
            .first()
            .cloned()
            .unwrap_or_else(|| point.name.clone()),
        street_line2: (point.street_lines.len() > 1).then(|| point.street_lines[1..].join(", ")),
        postcode: point.postcode.clone(),
        city: point.city.clone(),
        country_code: point.country_code.clone(),
        phone: Some("+33612345678".to_owned()),
        email: Some("destinataire@example.invalid".to_owned()),
    }
}

/// Production-shaped reference: SHA-256 of the whole UUID, first 11 hex digits, `LBL-` prefix (15
/// characters), so two UUIDv7s in the same timestamp range cannot share a reference (P14H-028).
fn live_carrier_reference(label_id: Uuid) -> String {
    let digest = Sha256::digest(label_id.as_bytes());
    let short: String = hex::encode(digest)
        .chars()
        .take(11)
        .collect::<String>()
        .to_ascii_uppercase();
    format!("LBL-{short}")
}

fn live_label_request() -> LabelRequest {
    let mut request = label_request(LabelFormat::A4);
    request.label_id = Uuid::now_v7();
    request.carrier_reference = live_carrier_reference(request.label_id);
    let point = live_relay_point();
    request.recipient = frozen_relay_recipient(&point);
    request.pickup_point = Some(point);
    request
}

#[test]
fn live_fixture_uses_the_frozen_relay_address_and_a_whole_uuid_reference() {
    let request = live_label_request();
    assert_eq!(request.carrier_reference.len(), 15);
    assert!(request.carrier_reference.starts_with("LBL-"));
    assert!(
        request.carrier_reference[4..]
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    );
    let first = Uuid::from_u128(0x0190_1234_5678_7000_8000_0000_0000_0001);
    let second = Uuid::from_u128(0x0190_1234_5678_7000_8000_0000_0000_0002);
    assert_eq!(
        &first.simple().to_string()[..7],
        &second.simple().to_string()[..7],
        "same UUIDv7 timestamp prefix"
    );
    assert_ne!(
        live_carrier_reference(first),
        live_carrier_reference(second)
    );

    let point = request.pickup_point.as_ref().expect("live point");
    let recipient = &request.recipient;
    assert_eq!(
        recipient.company.as_deref(),
        Some("EPICERIE OBERKAMPF PICKUP")
    );
    assert_eq!(recipient.street_line1, "21 RUE OBERKAMPF");
    assert_eq!(recipient.street_line2.as_deref(), Some("FOND DE COUR"));
    assert_eq!(recipient.postcode, "75011");
    assert_eq!(recipient.city, "PARIS");
    assert_eq!(recipient.country_code, "FR");
    assert_eq!(recipient.phone.as_deref(), Some("+33612345678"));
    assert_eq!(
        recipient.email.as_deref(),
        Some("destinataire@example.invalid")
    );

    let credentials = Credentials {
        account: AccountNumber::parse(LABEL_ACCOUNT).expect("account"),
        password: AccountPassword::parse(LABEL_PASSWORD).expect("password"),
    };
    let product = ProductCode::parse(PRODUCT).expect("product");
    let xml = build_shipping_envelope(&ShippingRequest {
        credentials: &credentials,
        product_code: &product,
        carrier_reference: &request.carrier_reference,
        weight_grams: request.weight_grams,
        ship_hour: 10,
        sender: &request.sender,
        recipient: &request.recipient,
        pickup_point_id: &point.point_id,
    })
    .expect("shipping envelope");
    let root = parse_xml_tree_bounded(xml.as_bytes(), 1024 * 1024).expect("SOAP XML");
    let body = root.child("Body").expect("Body");
    let operation = body
        .children_named("shippingMultiParcelV7")
        .next()
        .expect("shippingMultiParcelV7");
    assert_eq!(
        operation
            .child("headerValue")
            .and_then(|header| header.value("accountNumber")),
        Some(LABEL_ACCOUNT)
    );
    let reference = operation.child("refValue").expect("refValue");
    assert_eq!(
        reference.value("shipperRef"),
        Some(request.carrier_reference.as_str())
    );
    assert_eq!(reference.value("idRelais"), Some("000101"));
    let recipient_xml = operation.child("recipientValue").expect("recipientValue");
    assert_eq!(
        recipient_xml.value("recipientAdress1"),
        Some("21 RUE OBERKAMPF")
    );
    assert_eq!(
        recipient_xml.value("recipientAdress2"),
        Some("FOND DE COUR")
    );
    assert_eq!(
        recipient_xml.value("recipientName"),
        Some("EPICERIE OBERKAMPF PICKUP")
    );
    assert_eq!(recipient_xml.value("recipientName2"), Some("Jean Test"));
    assert_eq!(
        recipient_xml.value("recipientContactName"),
        Some("Jean Test")
    );
    assert_eq!(
        recipient_xml.value("recipientMobilePhone"),
        Some("+33612345678")
    );
    assert_eq!(recipient_xml.value("recipientCity"), Some("PARIS"));
    assert_eq!(recipient_xml.value("recipientZipCode"), Some("75011"));
    assert_eq!(recipient_xml.value("recipientCountry"), Some("FR"));
    assert_eq!(
        recipient_xml.value("recipientEmail"),
        Some("destinataire@example.invalid")
    );
}

/// Live creation of one Chronopost label (real, potentially billable).
///
/// Requires `GELYAN_CHRONOPOST_ACCOUNT_NUMBER`, `GELYAN_CHRONOPOST_PASSWORD`,
/// `GELYAN_CHRONOPOST_PRODUCT_CODE` and the explicit guard `GELYAN_CHRONOPOST_LIVE_APPROVED=1`.
/// The request uses the coherent frozen relay fixture above (point id and address together), the
/// same recipient shape as the real worker, and a production-shaped reference derived from the
/// whole UUID. Only the skybill number and format are printed: never credentials or the request.
#[tokio::test]
#[ignore = "creates a real billable Chronopost shipment; requires GELYAN_CHRONOPOST_LIVE_APPROVED=1"]
async fn live_chronopost_create_label() {
    let (account, password, product) = live_credentials();
    let carrier = ChronopostCarrier::new(live_config(&product))
        .expect("carrier")
        .with_label_credentials(account, password);
    let request = live_label_request();
    match carrier.create_label(&request).await {
        Ok(result) => {
            validate_label_pdf(&result.pdf, MAX_LABEL_PDF_BYTES)
                .expect("live Chronopost answer must be a valid PDF");
            println!(
                "chronopost live label: skybill={} format={} pdf_bytes={}",
                result.parcel_number,
                result.format,
                result.pdf.len()
            );
        }
        Err(error) => panic!("live Chronopost label failed: {error}"),
    }
}

/// Live cancellation of one Chronopost letter of transport.
///
/// Requires the same account variables, the explicit guard `GELYAN_CHRONOPOST_LIVE_APPROVED=1`
/// and `GELYAN_CHRONOPOST_CANCEL_SKYBILL`. Only the result is printed.
#[tokio::test]
#[ignore = "cancels a real Chronopost shipment; requires GELYAN_CHRONOPOST_LIVE_APPROVED=1 and GELYAN_CHRONOPOST_CANCEL_SKYBILL"]
async fn live_chronopost_cancel_label() {
    let (account, password, product) = live_credentials();
    let Ok(skybill) = std::env::var("GELYAN_CHRONOPOST_CANCEL_SKYBILL") else {
        panic!("set GELYAN_CHRONOPOST_CANCEL_SKYBILL to the skybill number to cancel");
    };
    let carrier = ChronopostCarrier::new(live_config(&product))
        .expect("carrier")
        .with_label_credentials(account, password);
    match carrier.cancel_label(&cancel_request(skybill.trim())).await {
        Ok(()) => println!("chronopost live cancellation: accepted"),
        Err(error) => panic!("live Chronopost cancellation failed: {error}"),
    }
}
