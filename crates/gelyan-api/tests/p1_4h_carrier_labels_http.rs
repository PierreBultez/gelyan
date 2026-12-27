//! Sprint P1.4h HTTP tests against the real Axum Admin API, the real Mondial Relay and Chronopost
//! crates and in-process fake carrier servers (R5a–R5d at the HTTP boundary).
//!
//! The fake carrier servers implement the published request/response shapes; nothing here proves
//! anything about the real carrier services (R5e is the separate live check).

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use gelyan_api::{AppState, AppStateConfig, CSRF_CLIENT_HEADER, TrustedProxies, build_app_router};
use gelyan_core::accounts::{AccountTokenKey, TokenPurpose};
use gelyan_core::orders::{CheckoutAccount, PlaceOrderPickupOptions};
use gelyan_core::pickup::PickupRecipientInput;
use gelyan_core::{
    AsyncJobHandler, ClaimedAsyncJob, ConfigService, ConfirmBankTransferInput, CreateAdminInput,
    CreateShipmentInput, LabelCarriers, MasterKey, ShipmentLabelJobHandler,
    add_cart_item_with_services, complete_job, confirm_bank_transfer, create_admin_user,
    create_shipment, get_admin_order_detail, get_shipment_label, install_test_catalog,
    list_shipment_labels, place_order_for_storefront_with_pickup, purge_due_label_files,
    select_cart_shipping_method_with_pickup,
};
use gelyan_ext::{
    GelyanBuilder, MediaStorage, OpeningDay, OpeningSlot, PickupPoint, PickupPointKind,
    PickupPointSearch, ShippingCarrier, ShippingRateQuote, ShippingRateRequest,
};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_shipping_chronopost::ChronopostCarrier;
use gelyan_shipping_mondial_relay::MondialRelayCarrier;
use gelyan_shipping_standard::StandardShippingCarrier;
use gelyan_types::{Address, GelyanError, Money};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sha2::Digest;
use sqlx::{PgPool, Row};
use time::OffsetDateTime;
use time::macros::{datetime, time};
use tokio::net::TcpListener;
use tower::ServiceExt;
use tracing_subscriber::Layer as _;
use tracing_subscriber::layer::SubscriberExt as _;
use uuid::Uuid;

const ADMIN_PASSWORD: &str = "LabelAdmin!2026";
const MR_LOGIN: &str = "test-api2@gelyan.local";
const MR_PASSWORD: &str = "test-api2-password";
const MR_CUSTOMER: &str = "BDTEST13";
const CHR_ACCOUNT: &str = "10203040";
const CHR_PASSWORD: &str = "505152";
const CHR_PRODUCT: &str = "T1";
const POINT: &str = "000101";
const T0: OffsetDateTime = datetime!(2026-07-01 10:00 UTC);

// ---- Log capture ----------------------------------------------------------------------------

/// In-memory buffer of the events formatted for one log-privacy scenario.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

thread_local! {
    /// Buffer of the scenario running on this thread, if any. `#[sqlx::test]` drives each test on
    /// a current-thread runtime, so the test future and its in-process carrier mocks all run on
    /// this thread; every other test thread has no active buffer and its events are discarded.
    static ACTIVE_CAPTURE: RefCell<Option<Captured>> = const { RefCell::new(None) };
}

/// Routing writer of the process-wide subscriber. It never stores a line itself: it forwards the
/// formatted event to the calling thread's active capture only. Tests running in parallel
/// therefore share neither a buffer nor lines, and the log-privacy test reads only its own run.
struct RoutingWriter;

impl Write for RoutingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = ACTIVE_CAPTURE.try_with(|active| {
            if let Some(capture) = active.borrow().as_ref() {
                capture.0.lock().unwrap().extend_from_slice(buf);
            }
        });
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RoutingWriter {
    type Writer = RoutingWriter;
    fn make_writer(&'a self) -> Self::Writer {
        RoutingWriter
    }
}

/// Dynamic per-layer filter: only a thread with an active capture formats events, so the other
/// tests of this binary keep the no-subscriber fast path instead of paying for TRACE formatting.
struct CaptureActive;

impl<S: tracing::Subscriber> tracing_subscriber::layer::Filter<S> for CaptureActive {
    fn enabled(
        &self,
        _meta: &tracing::Metadata<'_>,
        _cx: &tracing_subscriber::layer::Context<'_, S>,
    ) -> bool {
        ACTIVE_CAPTURE
            .try_with(|active| active.borrow().is_some())
            .unwrap_or(false)
    }

    fn callsite_enabled(
        &self,
        _meta: &'static tracing::Metadata<'static>,
    ) -> tracing::subscriber::Interest {
        // A capture starts and stops during the run, so no callsite may cache always/never.
        tracing::subscriber::Interest::sometimes()
    }

    fn max_level_hint(&self) -> Option<tracing_subscriber::filter::LevelFilter> {
        Some(tracing_subscriber::filter::LevelFilter::TRACE)
    }
}

/// Clears the thread-local capture when the scenario ends.
struct CaptureGuard;

impl Drop for CaptureGuard {
    fn drop(&mut self) {
        let _ = ACTIVE_CAPTURE.try_with(|active| {
            *active.borrow_mut() = None;
        });
    }
}

/// Start capturing TRACE events for the current test only.
///
/// The subscriber is installed once as the global default so `tracing`'s callsite interest cache
/// is always evaluated against it. A thread-local subscriber (`set_default`) was tried first, but
/// when other tests run in parallel and first hit a callsite without a subscriber, `tracing`
/// caches that callsite as disabled and drops this test's lines depending on scheduling. The
/// dynamic filter and thread-local routing keep the capture per test without that race.
fn capture_logs() -> (Captured, CaptureGuard) {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        let subscriber = tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .with_writer(RoutingWriter)
                .with_ansi(false)
                .with_filter(CaptureActive),
        );
        tracing::subscriber::set_global_default(subscriber)
            .expect("the label log capture subscriber is installed once");
        // Recompute callsites registered before this subscriber existed, including a callsite
        // first hit by a parallel test while the subscriber was being installed.
        tracing::callsite::rebuild_interest_cache();
    });
    let captured = Captured::default();
    ACTIVE_CAPTURE.with(|active| *active.borrow_mut() = Some(captured.clone()));
    (captured, CaptureGuard)
}

// ---- Storage --------------------------------------------------------------------------------

#[derive(Default)]
struct TestStorage {
    files: Mutex<HashMap<String, Vec<u8>>>,
    fail_get: AtomicBool,
    fail_delete: AtomicBool,
}

#[async_trait::async_trait]
impl MediaStorage for TestStorage {
    async fn put(&self, key: &str, bytes: Vec<u8>, _mime: &str) -> Result<(), GelyanError> {
        self.files.lock().unwrap().insert(key.to_owned(), bytes);
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, GelyanError> {
        if self.fail_get.load(Ordering::SeqCst) {
            return Err(GelyanError::ServiceUnavailableCode {
                code: "label_storage_unavailable".to_owned(),
                message: "simulated storage outage".to_owned(),
            });
        }
        Ok(self.files.lock().unwrap().get(key).cloned())
    }

    async fn delete(&self, key: &str) -> Result<(), GelyanError> {
        if self.fail_delete.load(Ordering::SeqCst) {
            return Err(GelyanError::ServiceUnavailableCode {
                code: "label_storage_unavailable".to_owned(),
                message: "simulated deletion failure".to_owned(),
            });
        }
        self.files.lock().unwrap().remove(key);
        Ok(())
    }
}

impl TestStorage {
    fn contains(&self, key: &str) -> bool {
        self.files.lock().unwrap().contains_key(key)
    }

    fn tamper(&self, key: &str, bytes: &[u8]) {
        self.files
            .lock()
            .unwrap()
            .insert(key.to_owned(), bytes.to_vec());
    }

    fn set_get_failure(&self, fail: bool) {
        self.fail_get.store(fail, Ordering::SeqCst);
    }

    fn set_delete_failure(&self, fail: bool) {
        self.fail_delete.store(fail, Ordering::SeqCst);
    }
}

fn fixture_pdf(tag: &str) -> Vec<u8> {
    let mut bytes = format!("%PDF-1.4\n% Gelyan fixture {tag}\n").into_bytes();
    bytes.extend_from_slice(&[b' '; 96]);
    bytes.extend_from_slice(b"\n%%EOF\n");
    bytes
}

async fn connect_privacy_pool(owner: &PgPool) -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_privacy").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*owner.connect_options()).clone())
        .await
        .unwrap()
}

fn xml_tag<'a>(xml: &'a str, name: &str) -> &'a str {
    xml.split_once(&format!("<{name}>"))
        .and_then(|(_, rest)| rest.split_once(&format!("</{name}>")))
        .map_or("", |(value, _)| value)
}

// ---- Fake Mondial Relay API2 server ---------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "the fake carrier implements every failure mode so each test can select one; not every variant is selected by this binary"
)]
enum MrMode {
    Success,
    RefuseWeight,
    RefusePoint,
    InvalidCredentials,
    Quota,
    Timeout,
    Truncate,
    InvalidPdf,
}

struct MrMock {
    origin: String,
    mode: Mutex<MrMode>,
    label_calls: AtomicUsize,
    pdf_calls: AtomicUsize,
    last_shipment_body: Mutex<String>,
}

impl MrMock {
    fn mode(&self) -> MrMode {
        *self.mode.lock().unwrap()
    }
    fn set_mode(&self, mode: MrMode) {
        *self.mode.lock().unwrap() = mode;
    }
    fn label_calls(&self) -> usize {
        self.label_calls.load(Ordering::SeqCst)
    }
    fn pdf_calls(&self) -> usize {
        self.pdf_calls.load(Ordering::SeqCst)
    }
    /// Last API2 shipment-creation XML received, so the log-privacy test can prove its synthetic
    /// recipient markers really left the product before asserting they never reach the logs.
    fn last_shipment_body(&self) -> String {
        self.last_shipment_body.lock().unwrap().clone()
    }
}

fn mr_error_xml(code: i32, message: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><ShipmentCreationResponse xmlns=\"http://www.example.org/Response\"><ShipmentsList /><StatusList><Status Code=\"{code}\" Level=\"Error\" Message=\"{message}\" /></StatusList></ShipmentCreationResponse>"
    )
}

fn mr_success_xml(origin: &str, shipment_number: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><ShipmentCreationResponse xmlns=\"http://www.example.org/Response\"><ShipmentsList><Shipment ShipmentNumber=\"{shipment_number}\"><LabelList><Label><Output>{origin}/etiquette/{shipment_number}.pdf</Output></Label></LabelList></Shipment></ShipmentsList><StatusList /></ShipmentCreationResponse>"
    )
}

async fn mr_shipment(State(mock): State<Arc<MrMock>>, body: String) -> Response {
    *mock.last_shipment_body.lock().unwrap() = body.clone();
    let call = mock.label_calls.fetch_add(1, Ordering::SeqCst) + 1;
    let mode = mock.mode();
    if mode == MrMode::Timeout {
        tokio::time::sleep(std::time::Duration::from_secs(8)).await;
    }
    if mode == MrMode::Quota {
        return (StatusCode::TOO_MANY_REQUESTS, "quota").into_response();
    }
    let credentials_ok = xml_tag(&body, "Login") == MR_LOGIN
        && xml_tag(&body, "Password") == MR_PASSWORD
        && xml_tag(&body, "CustomerId") == MR_CUSTOMER;
    let xml = match mode {
        MrMode::InvalidCredentials => mr_error_xml(10001, "Invalid user and/or password"),
        _ if !credentials_ok => mr_error_xml(10001, "Invalid user and/or password"),
        MrMode::RefuseWeight => mr_error_xml(10034, "Invalid weight"),
        MrMode::RefusePoint => mr_error_xml(10073, "Location not allowed for this shipment"),
        MrMode::Truncate => {
            return (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/xml")],
                "<?xml version=\"1.0\"?><ShipmentCreationResponse xmlns=\"http://www.example.org/Response\"><ShipmentsList>".to_owned(),
            )
                .into_response();
        }
        _ => mr_success_xml(&mock.origin, &format!("MR{call:08}")),
    };
    (StatusCode::OK, [(header::CONTENT_TYPE, "text/xml")], xml).into_response()
}

async fn mr_pdf(State(mock): State<Arc<MrMock>>, Path(name): Path<String>) -> Response {
    mock.pdf_calls.fetch_add(1, Ordering::SeqCst);
    if mock.mode() == MrMode::InvalidPdf {
        return (StatusCode::OK, "this is not a PDF").into_response();
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/pdf")],
        fixture_pdf(&name),
    )
        .into_response()
}

async fn serve_mr_mock() -> (String, Arc<MrMock>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    let mock = Arc::new(MrMock {
        origin: origin.clone(),
        mode: Mutex::new(MrMode::Success),
        label_calls: AtomicUsize::new(0),
        pdf_calls: AtomicUsize::new(0),
        last_shipment_body: Mutex::new(String::new()),
    });
    let app = Router::new()
        .route("/api/shipment", post(mr_shipment))
        .route("/etiquette/{name}", get(mr_pdf))
        .with_state(mock.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (origin, mock)
}

// ---- Fake Chronopost ShippingServiceWS / TrackingServiceWS server ----------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "the fake carrier implements every failure mode so each test can select one; not every variant is selected by this binary"
)]
enum ChrMode {
    Success,
    Refuse,
    InvalidCredentials,
    FaultServer,
    Quota,
    Timeout,
    Truncate,
    InvalidPdf,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "the fake carrier implements every cancellation outcome; not every variant is selected by this binary"
)]
enum ChrCancelMode {
    Success,
    Refused,
    Timeout,
    InvalidCredentials,
}

struct ChrMock {
    mode: Mutex<ChrMode>,
    cancel_mode: Mutex<ChrCancelMode>,
    label_calls: AtomicUsize,
    cancel_calls: AtomicUsize,
    last_shipping_body: Mutex<String>,
    last_cancel_body: Mutex<String>,
}

impl ChrMock {
    fn mode(&self) -> ChrMode {
        *self.mode.lock().unwrap()
    }
    fn set_mode(&self, mode: ChrMode) {
        *self.mode.lock().unwrap() = mode;
    }
    fn set_cancel_mode(&self, mode: ChrCancelMode) {
        *self.cancel_mode.lock().unwrap() = mode;
    }
    fn label_calls(&self) -> usize {
        self.label_calls.load(Ordering::SeqCst)
    }
    fn cancel_calls(&self) -> usize {
        self.cancel_calls.load(Ordering::SeqCst)
    }
    /// Last `shippingMultiParcelV7` SOAP envelope received (see `MrMock::last_shipment_body`).
    fn last_shipping_body(&self) -> String {
        self.last_shipping_body.lock().unwrap().clone()
    }
    /// Last `cancelSkybill` SOAP envelope received.
    fn last_cancel_body(&self) -> String {
        self.last_cancel_body.lock().unwrap().clone()
    }
}

fn chr_soap(inner: &str) -> String {
    format!(
        "<soap:Envelope xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\"><soap:Body>{inner}</soap:Body></soap:Envelope>"
    )
}

fn chr_shipping_success(skybill: &str, pdf: &[u8]) -> String {
    let encoded = BASE64.encode(pdf);
    chr_soap(&format!(
        "<ns2:shippingMultiParcelV7Response xmlns:ns2=\"http://cxf.shipping.soap.chronopost.fr/\"><return><errorCode>0</errorCode><resultMultiParcelValue><pdfEtiquette>{encoded}</pdfEtiquette><skybillNumber>{skybill}</skybillNumber></resultMultiParcelValue></return></ns2:shippingMultiParcelV7Response>"
    ))
}

fn chr_shipping_error(code: i32, message: &str) -> String {
    chr_soap(&format!(
        "<ns2:shippingMultiParcelV7Response xmlns:ns2=\"http://cxf.shipping.soap.chronopost.fr/\"><return><errorCode>{code}</errorCode><errorMessage>{message}</errorMessage></return></ns2:shippingMultiParcelV7Response>"
    ))
}

fn chr_soap_fault(code: &str, message: &str) -> String {
    chr_soap(&format!(
        "<soap:Fault><faultcode>soap:{code}</faultcode><faultstring>{message}</faultstring></soap:Fault>"
    ))
}

async fn chr_shipping(State(mock): State<Arc<ChrMock>>, body: String) -> Response {
    *mock.last_shipping_body.lock().unwrap() = body.clone();
    let call = mock.label_calls.fetch_add(1, Ordering::SeqCst) + 1;
    let mode = mock.mode();
    if mode == ChrMode::Timeout {
        tokio::time::sleep(std::time::Duration::from_secs(8)).await;
    }
    if mode == ChrMode::Quota {
        return (StatusCode::TOO_MANY_REQUESTS, "quota").into_response();
    }
    if mode == ChrMode::FaultServer {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "text/xml")],
            chr_soap_fault("Server", "Service indisponible"),
        )
            .into_response();
    }
    let credentials_ok = xml_tag(&body, "accountNumber") == CHR_ACCOUNT
        && xml_tag(&body, "password") == CHR_PASSWORD;
    let product_ok = xml_tag(&body, "productCode") == CHR_PRODUCT;
    if mode == ChrMode::InvalidCredentials || !credentials_ok {
        // Real CXF reports a client fault (bad account/password) with HTTP 500 and a SOAP Fault.
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "text/xml")],
            chr_soap_fault("Client", "mot de passe invalide"),
        )
            .into_response();
    }
    let xml = if !product_ok {
        chr_shipping_error(2, "produit inconnu")
    } else {
        match mode {
            ChrMode::Refuse => chr_shipping_error(5, "Demande refusee"),
            ChrMode::Truncate => {
                return (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/xml")],
                    "<soap:Envelope xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\"><soap:Body><ns2:shippingMultiParcelV7Response".to_owned(),
                )
                    .into_response();
            }
            ChrMode::InvalidPdf => {
                chr_shipping_success(&format!("XR{call:09}FR"), b"this is not a PDF")
            }
            _ => chr_shipping_success(&format!("XR{call:09}FR"), &fixture_pdf("chronopost")),
        }
    };
    (StatusCode::OK, [(header::CONTENT_TYPE, "text/xml")], xml).into_response()
}

fn chr_cancel_xml(code: i32, message: &str) -> String {
    chr_soap(&format!(
        "<ns2:cancelSkybillResponse xmlns:ns2=\"http://cxf.tracking.soap.chronopost.fr/\"><return><errorCode>{code}</errorCode><errorMessage>{message}</errorMessage><statusCode>0</statusCode></return></ns2:cancelSkybillResponse>"
    ))
}

async fn chr_cancel(State(mock): State<Arc<ChrMock>>, body: String) -> Response {
    *mock.last_cancel_body.lock().unwrap() = body.clone();
    mock.cancel_calls.fetch_add(1, Ordering::SeqCst);
    let mode = *mock.cancel_mode.lock().unwrap();
    if mode == ChrCancelMode::Timeout {
        tokio::time::sleep(std::time::Duration::from_secs(8)).await;
    }
    let credentials_ok = xml_tag(&body, "accountNumber") == CHR_ACCOUNT
        && xml_tag(&body, "password") == CHR_PASSWORD;
    let xml = if mode == ChrCancelMode::InvalidCredentials || !credentials_ok {
        chr_cancel_xml(1, "compte inconnu")
    } else if mode == ChrCancelMode::Refused {
        chr_cancel_xml(9, "colis deja pris en charge")
    } else {
        chr_cancel_xml(0, "")
    };
    (StatusCode::OK, [(header::CONTENT_TYPE, "text/xml")], xml).into_response()
}

async fn serve_chr_mock() -> (String, Arc<ChrMock>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    let mock = Arc::new(ChrMock {
        mode: Mutex::new(ChrMode::Success),
        cancel_mode: Mutex::new(ChrCancelMode::Success),
        label_calls: AtomicUsize::new(0),
        cancel_calls: AtomicUsize::new(0),
        last_shipping_body: Mutex::new(String::new()),
        last_cancel_body: Mutex::new(String::new()),
    });
    let app = Router::new()
        .route("/shipping-cxf/ShippingServiceWS", post(chr_shipping))
        .route("/tracking-cxf/TrackingServiceWS", post(chr_cancel))
        .with_state(mock.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (origin, mock)
}

// ---- Checkout carrier (only used to create realistic pickup orders) -------------------------

struct CheckoutCarrier {
    code: &'static str,
    method: &'static str,
    price_cents: i64,
}

impl CheckoutCarrier {
    fn new(code: &'static str, method: &'static str, price_cents: i64) -> Arc<Self> {
        Arc::new(Self {
            code,
            method,
            price_cents,
        })
    }

    fn point(&self) -> PickupPoint {
        PickupPoint {
            carrier_code: self.code.to_owned(),
            method_code: self.method.to_owned(),
            id: POINT.to_owned(),
            name: "POINT RELAIS TEST".to_owned(),
            street_lines: vec!["21 RUE OBERKAMPF".to_owned()],
            postcode: "75011".to_owned(),
            city: "PARIS".to_owned(),
            country_code: "FR".to_owned(),
            latitude: None,
            longitude: None,
            distance_meters: Some(280),
            opening_hours: vec![OpeningDay {
                weekday: 1,
                slots: vec![OpeningSlot {
                    opens: time!(9:00),
                    closes: time!(19:00),
                }],
            }],
            closures: vec![],
            max_weight_grams: Some(25_000),
            point_kind: PickupPointKind::Shop,
            wheelchair_accessible: None,
        }
    }
}

#[async_trait::async_trait]
impl ShippingCarrier for CheckoutCarrier {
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
        request: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        Ok(vec![ShippingRateQuote {
            carrier_code: self.code.to_owned(),
            method_code: self.method.to_owned(),
            carrier_title: self.title().to_owned(),
            method_title: self.title().to_owned(),
            description: None,
            amount: Money::new(Decimal::new(self.price_cents, 2), request.currency),
            price_tax_included: true,
            estimated_days_min: None,
            estimated_days_max: None,
            is_pickup_point: true,
            pickup_countries: vec!["FR".to_owned()],
        }])
    }
    async fn search_pickup_points(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
        _search: &PickupPointSearch,
    ) -> Result<Vec<PickupPoint>, GelyanError> {
        Ok(vec![self.point()])
    }
    async fn get_pickup_point(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
        _method_code: &str,
        _country_code: &str,
        id: &str,
        _total_weight_grams: i64,
    ) -> Result<Option<PickupPoint>, GelyanError> {
        Ok((id == POINT).then(|| self.point()))
    }
}

// ---- Shop -----------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ShopOptions {
    inject_mr_credentials: bool,
    inject_chr_credentials: bool,
    configure_sender: bool,
    demo_synthetic: bool,
}

impl Default for ShopOptions {
    fn default() -> Self {
        Self {
            inject_mr_credentials: true,
            inject_chr_credentials: true,
            configure_sender: true,
            demo_synthetic: false,
        }
    }
}

struct Shop {
    app: Router,
    state: AppState,
    pool: PgPool,
    owner: PgPool,
    privacy: PgPool,
    storage: Arc<TestStorage>,
    mr: Arc<MrMock>,
    chr: Arc<ChrMock>,
    channel_id: Uuid,
    product_id: Uuid,
    admin: String,
    operator: String,
    checkout_mr: Arc<CheckoutCarrier>,
    checkout_chr: Arc<CheckoutCarrier>,
    tracking_key: AccountTokenKey,
    admin_id: Uuid,
    admin_email: String,
}

impl Shop {
    async fn open(owner: &PgPool) -> Self {
        Self::open_with(owner, ShopOptions::default()).await
    }

    async fn open_with(owner: &PgPool, options: ShopOptions) -> Self {
        install_test_catalog(owner).await.expect("demo");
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
        let (admin_id, admin_email): (Uuid, String) =
            sqlx::query_as("SELECT id, email FROM admin_users WHERE email = 'root@gelyan.local'")
                .fetch_one(&pool)
                .await
                .unwrap();
        let privacy = connect_privacy_pool(owner).await;
        let (mr_origin, mr_mock) = serve_mr_mock().await;
        let (chr_origin, chr_mock) = serve_chr_mock().await;
        let storage = Arc::new(TestStorage::default());
        let standard = Arc::new(StandardShippingCarrier::with_defaults());
        let schema_registry = GelyanBuilder::new()
            .register_module(standard.clone())
            .register_module(Arc::new(MondialRelayCarrier::with_defaults().unwrap()))
            .register_module(Arc::new(ChronopostCarrier::with_defaults().unwrap()))
            .build()
            .unwrap();
        let config = Arc::new(ConfigService::from_registry(
            pool.clone(),
            MasterKey::generate(),
            &schema_registry,
        ));
        let tracking_key = config.account_keys().tokens;

        let mut mr_builder = if options.demo_synthetic {
            MondialRelayCarrier::with_defaults()
                .unwrap()
                .with_demo_synthetic_labels()
        } else {
            MondialRelayCarrier::with_defaults()
                .unwrap()
                .with_loopback_test_origin(&mr_origin)
                .unwrap()
        };
        if options.inject_mr_credentials {
            mr_builder = mr_builder.with_api2_credentials(MR_LOGIN, MR_PASSWORD, MR_CUSTOMER);
        }
        let mr = Arc::new(mr_builder.with_config_resolver(config.clone()));

        let mut chr_builder = if options.demo_synthetic {
            ChronopostCarrier::with_defaults()
                .unwrap()
                .with_network_disabled()
                .with_demo_synthetic_labels()
        } else {
            ChronopostCarrier::with_defaults()
                .unwrap()
                .with_loopback_test_origin(&chr_origin)
                .unwrap()
        };
        if options.inject_chr_credentials {
            chr_builder = chr_builder.with_label_credentials(CHR_ACCOUNT, CHR_PASSWORD);
        }
        let chr = Arc::new(chr_builder.with_config_resolver(config.clone()));

        let registry = Arc::new(
            GelyanBuilder::new()
                .register_payment_provider(Arc::new(BankTransferProvider::demo()))
                .register_module(standard.clone())
                .register_shipping_carrier(standard)
                .register_module(mr.clone())
                .register_shipping_carrier(mr)
                .register_module(chr.clone())
                .register_shipping_carrier(chr)
                .with_media_storage(storage.clone())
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
                terms_version: Some("2026-01".to_owned()),
                trusted_proxies: TrustedProxies::parse("127.0.0.1/32").unwrap(),
                ..AppStateConfig::default()
            },
        )
        .with_privacy_db(privacy.clone());
        let channel_id: Uuid = sqlx::query_scalar("SELECT id FROM channels LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
        let product_id: Uuid = sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
            .bind(gelyan_core::DEMO_PRODUCT_SKU)
            .fetch_one(&pool)
            .await
            .unwrap();
        let app = build_app_router(state.clone(), &[], None);
        let mut shop = Self {
            app,
            state,
            pool,
            owner: owner.clone(),
            privacy,
            storage,
            mr: mr_mock,
            chr: chr_mock,
            channel_id,
            product_id,
            admin: String::new(),
            operator: String::new(),
            checkout_mr: CheckoutCarrier::new("mondial_relay", "relay", 490),
            checkout_chr: CheckoutCarrier::new("chronopost", "pickup", 690),
            tracking_key,
            admin_id,
            admin_email,
        };
        shop.admin = shop.login("root@gelyan.local").await;
        shop.operator = shop.login("ops@gelyan.local").await;
        if options.configure_sender {
            shop.configure_sender().await;
        }
        shop
    }

    async fn configure(&self, updates: Value) {
        let r = self
            .send(
                Method::PUT,
                "/api/admin/v1/config/values",
                Some(&self.admin),
                Some(json!({
                    "scope_type": "channel",
                    "scope_id": self.channel_id,
                    "updates": updates,
                })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    }

    async fn configure_sender(&self) {
        self.configure(json!([
            { "module_id": "shipping_mondial_relay", "path": "label.format", "value": "a5" },
            { "module_id": "shipping_mondial_relay", "path": "label.sender.first_name", "value": "Kopang" },
            { "module_id": "shipping_mondial_relay", "path": "label.sender.last_name", "value": "Expedition" },
            { "module_id": "shipping_mondial_relay", "path": "label.sender.street_line1", "value": "4 avenue de l'Entrepot" },
            { "module_id": "shipping_mondial_relay", "path": "label.sender.postcode", "value": "35000" },
            { "module_id": "shipping_mondial_relay", "path": "label.sender.city", "value": "Rennes" },
            { "module_id": "shipping_mondial_relay", "path": "label.sender.country_code", "value": "FR" },
            { "module_id": "shipping_mondial_relay", "path": "label.sender.phone", "value": "+33299000000" },
            { "module_id": "shipping_mondial_relay", "path": "label.sender.email", "value": "expeditions@kopang.test" },
            { "module_id": "shipping_chronopost", "path": "label.format", "value": "a4" },
            { "module_id": "shipping_chronopost", "path": "label.sender.first_name", "value": "Kopang" },
            { "module_id": "shipping_chronopost", "path": "label.sender.last_name", "value": "Expedition" },
            { "module_id": "shipping_chronopost", "path": "label.sender.street_line1", "value": "4 avenue de l'Entrepot" },
            { "module_id": "shipping_chronopost", "path": "label.sender.postcode", "value": "35000" },
            { "module_id": "shipping_chronopost", "path": "label.sender.city", "value": "Rennes" },
            { "module_id": "shipping_chronopost", "path": "label.sender.country_code", "value": "FR" },
            { "module_id": "shipping_chronopost", "path": "label.sender.phone", "value": "+33299000000" },
            { "module_id": "shipping_chronopost", "path": "label.sender.email", "value": "expeditions@kopang.test" },
            { "module_id": "shipping_chronopost", "path": "product_code", "value": CHR_PRODUCT }
        ]))
        .await;
    }

    async fn login(&self, email: &str) -> String {
        let r = self
            .send(
                Method::POST,
                "/api/admin/v1/auth/login",
                None,
                Some(json!({ "email": email, "password": ADMIN_PASSWORD })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK);
        let cookie = r.headers[header::SET_COOKIE].to_str().unwrap();
        cookie.split(';').next().unwrap().to_owned()
    }

    async fn send(
        &self,
        method: Method,
        uri: &str,
        cookie: Option<&str>,
        body: Option<Value>,
    ) -> Reply {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(CSRF_CLIENT_HEADER, "gelyan-admin-test");
        if let Some(cookie) = cookie {
            builder = builder.header(header::COOKIE, cookie);
        }
        let mut request = match body {
            Some(body) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string())),
            None => builder.body(Body::empty()),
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
        let bytes = to_bytes(response.into_body(), 16 << 20).await.unwrap();
        Reply {
            status,
            headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            bytes: bytes.to_vec(),
        }
    }

    async fn create_customer(&self) -> Uuid {
        let group_id: Uuid =
            sqlx::query_scalar("SELECT id FROM customer_groups ORDER BY id LIMIT 1")
                .fetch_one(&self.pool)
                .await
                .unwrap();
        sqlx::query_scalar(
            "INSERT INTO customers (channel_id, group_id, email, password_hash, first_name, last_name)
             VALUES ($1, $2, $3, '!test', $4, $5) RETURNING id",
        )
        .bind(self.channel_id)
        .bind(group_id)
        .bind(format!("client-{}@example.test", Uuid::now_v7()))
        .bind("Camille")
        .bind("Laurent")
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// Place a paid pickup order through the real checkout core.
    async fn placed_and_paid(
        &self,
        carrier_code: &'static str,
        method: &'static str,
        customer_id: Option<Uuid>,
    ) -> (Uuid, gelyan_core::AdminOrderDetail) {
        let checkout: Arc<dyn ShippingCarrier> = match carrier_code {
            "mondial_relay" => self.checkout_mr.clone(),
            "chronopost" => self.checkout_chr.clone(),
            _ => CheckoutCarrier::new("standard", "standard", 490),
        };
        let carriers = vec![checkout];
        let token = add_cart_item_with_services(
            &self.pool,
            None,
            None,
            self.product_id,
            Decimal::ONE,
            json!({}),
            &carriers,
            &[],
        )
        .await
        .unwrap()
        .cart_token
        .unwrap();
        let selected = select_cart_shipping_method_with_pickup(
            &self.pool,
            &token,
            carrier_code,
            method,
            Some(POINT),
            Some("FR"),
            Some(T0),
            &carriers,
            &[],
        )
        .await
        .unwrap();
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
        let placed = place_order_for_storefront_with_pickup(
            &self.pool,
            &gelyan_core::PlaceOrderInput {
                pricing_revision: None,
                cart_token: token,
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
                expected_grand_total: selected.cart.grand_total,
            },
            &BankTransferProvider::demo(),
            &carriers,
            None,
            &[],
            &CheckoutAccount {
                customer_id,
                tracking_key: (customer_id.is_none()).then(|| self.tracking_key.clone()),
                coupon_subject_key: None,
            },
            &PlaceOrderPickupOptions {
                recipient: Some(PickupRecipientInput {
                    first_name: "Camille".to_owned(),
                    last_name: "Laurent".to_owned(),
                    phone: "06 12 34 56 78".to_owned(),
                }),
                clock_override: Some(T0),
                expected_point_id: None,
                expected_country_code: None,
            },
        )
        .await
        .unwrap();
        let detail = get_admin_order_detail(&self.pool, placed.order_id)
            .await
            .unwrap();
        confirm_bank_transfer(
            &self.pool,
            placed.order_id,
            &ConfirmBankTransferInput {
                received_amount: detail.grand_total,
                bank_reference: Some(format!("VIR-{}", placed.order_number)),
                received_at: Some(T0),
                comment: None,
                admin_id: None,
            },
        )
        .await
        .unwrap();
        (placed.order_id, detail)
    }

    /// Place a paid pickup order and create one draft shipment (`status = 'created'`).
    async fn paid_order(
        &self,
        carrier_code: &'static str,
        method: &'static str,
        customer_id: Option<Uuid>,
    ) -> (Uuid, Uuid) {
        let (order_id, detail) = self
            .placed_and_paid(carrier_code, method, customer_id)
            .await;
        let shipment = create_shipment(
            &self.pool,
            order_id,
            &CreateShipmentInput {
                items: Some(vec![gelyan_core::ShipmentItemInput {
                    order_item_id: detail.items[0].id,
                    qty: Decimal::ONE,
                }]),
                source_code: Some("default".to_owned()),
                carrier_code: None,
                method_code: None,
                mark_as_shipped: false,
                tracks: vec![],
                comment: None,
                actor_admin_id: None,
                actor_name: Some("Test".to_owned()),
            },
        )
        .await
        .unwrap();
        (order_id, shipment.id)
    }

    /// Place a paid pickup order without creating any shipment (bulk `rejected` case).
    async fn paid_order_without_shipment(&self) -> Uuid {
        let (order_id, _detail) = self.placed_and_paid("mondial_relay", "relay", None).await;
        order_id
    }

    async fn request_label(&self, shipment_id: Uuid, weight_grams: i64, admin: bool) -> Reply {
        self.send(
            Method::POST,
            &format!("/api/admin/v1/shipments/{shipment_id}/labels"),
            Some(if admin { &self.admin } else { &self.operator }),
            Some(json!({ "weight_grams": weight_grams })),
        )
        .await
    }

    async fn order_shipments(&self, order_id: Uuid, admin: bool) -> Value {
        let r = self
            .send(
                Method::GET,
                &format!("/api/admin/v1/orders/{order_id}/shipments"),
                Some(if admin { &self.admin } else { &self.operator }),
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        r.body
    }

    async fn download_label(&self, label_id: Uuid, admin: bool) -> Reply {
        self.send(
            Method::GET,
            &format!("/api/admin/v1/shipment-labels/{label_id}/file"),
            Some(if admin { &self.admin } else { &self.operator }),
            None,
        )
        .await
    }

    async fn claim_label_job(&self, label_id: Uuid) -> ClaimedAsyncJob {
        let row = sqlx::query(
            "WITH next_job AS (
                 SELECT id FROM async_jobs
                  WHERE queue = 'default'
                    AND job_type = 'shipping.create_label'
                    AND payload ->> 'label_id' = $1
                    AND (
                        (status = 'pending' AND run_at <= now())
                        OR (status = 'processing'
                            AND locked_at < now() - interval '300 seconds'
                            AND (lease_extended_until IS NULL OR lease_extended_until < now()))
                    )
                  ORDER BY priority DESC, run_at ASC, id ASC
                  FOR UPDATE SKIP LOCKED
                  LIMIT 1
             )
             UPDATE async_jobs j
                SET status = 'processing', attempts = j.attempts + 1,
                    locked_at = now(), lease_extended_until = NULL
               FROM next_job
              WHERE j.id = next_job.id
             RETURNING j.id, j.queue, j.job_type, j.payload, j.attempts, j.max_attempts, j.locked_at",
        )
        .bind(label_id.to_string())
        .fetch_one(&self.pool)
        .await
        .expect("label job");
        ClaimedAsyncJob {
            id: row.try_get("id").unwrap(),
            queue: row.try_get("queue").unwrap(),
            job_type: row.try_get("job_type").unwrap(),
            payload: row.try_get("payload").unwrap(),
            attempts: row.try_get("attempts").unwrap(),
            max_attempts: row.try_get("max_attempts").unwrap(),
            locked_at: row.try_get("locked_at").unwrap(),
        }
    }

    async fn process_label_job(&self, label_id: Uuid) -> Result<(), GelyanError> {
        let job = self.claim_label_job(label_id).await;
        let handler = ShipmentLabelJobHandler::new(
            self.pool.clone(),
            LabelCarriers::from_registry(&self.state.registry),
            self.storage.clone(),
        );
        let result = handler.handle(&job).await;
        if result.is_ok() {
            complete_job(&self.pool, &job).await?;
        }
        result
    }
}

#[derive(Debug)]
struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
    bytes: Vec<u8>,
}

fn label_from_shipments(body: &Value) -> &Value {
    &body["items"][0]["labels"][0]
}

// ============================================================================
// R5a — both carriers, download, digest, email, customer area and guest tracking
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn r5a_mondial_relay_label_reaches_download_email_and_guest_tracking(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let (order_id, shipment_id) = shop.paid_order("mondial_relay", "relay", None).await;

    // Request: one transaction, job created, no carrier call yet.
    let requested = shop.request_label(shipment_id, 1_000, true).await;
    assert_eq!(
        requested.status,
        StatusCode::CREATED,
        "{:?}",
        requested.body
    );
    assert_eq!(requested.body["status"], json!("requested"));
    assert_eq!(requested.body["weight_grams"], json!(1_000));
    assert_eq!(requested.body["job_status"], json!("pending"));
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    assert_eq!(
        shop.mr.label_calls(),
        0,
        "the request never calls the carrier"
    );
    assert_eq!(shop.mr.pdf_calls(), 0);
    let carrier_reference = requested.body["carrier_reference"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(carrier_reference.starts_with("LBL-"));

    // A second request while pending is refused with label_already_exists.
    let second = shop.request_label(shipment_id, 1_000, true).await;
    assert_eq!(second.status, StatusCode::CONFLICT);
    assert_eq!(
        second.body["type"],
        json!("urn:gelyan:error:label_already_exists")
    );

    // The worker calls the fake Mondial Relay API2 server outside any transaction.
    shop.process_label_job(label_id).await.unwrap();
    assert_eq!(shop.mr.label_calls(), 1);
    assert_eq!(shop.mr.pdf_calls(), 1);
    let shipments = shop.order_shipments(order_id, true).await;
    let label = label_from_shipments(&shipments);
    assert_eq!(label["status"], json!("created"));
    assert_eq!(label["label_format"], json!("a5"));
    assert_eq!(
        label["portal_url"],
        json!("https://connect.mondialrelay.com"),
        "a created Mondial Relay label offers its portal for the manual cancellation"
    );
    let parcel = label["parcel_number"].as_str().unwrap().to_owned();
    assert!(parcel.starts_with("MR"));
    let shipment = &shipments["items"][0];
    assert_eq!(
        shipment["tracks"][0]["tracking_number"],
        json!(parcel),
        "the parcel number becomes the tracking number"
    );
    assert_eq!(
        shipment["tracks"][0]["tracking_url"],
        json!(format!(
            "https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition={parcel}"
        ))
    );
    assert_eq!(
        shipment["status"],
        json!("created"),
        "generating a label never marks the shipment shipped"
    );
    assert_eq!(shipment["label_capability"]["can_generate"], json!(false));
    assert_eq!(shipment["label_capability"]["format"], json!("a5"));
    assert_eq!(shipment["suggested_label_weight_grams"], json!(580));

    // Download: no-store, PDF bytes, digest verified and exposed as ETag.
    let file = shop.download_label(label_id, true).await;
    assert_eq!(file.status, StatusCode::OK, "{:?}", file.body);
    assert_eq!(
        file.headers.get(header::CONTENT_TYPE).unwrap(),
        "application/pdf"
    );
    assert_eq!(file.headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
    assert!(file.bytes.starts_with(b"%PDF-"));
    let digest = hex::encode(sha2::Sha256::digest(&file.bytes));
    assert_eq!(
        file.headers.get(header::ETAG).unwrap().to_str().unwrap(),
        format!("\"{digest}\"")
    );
    assert_eq!(label["file_available"], json!(true));

    // Mark shipped: the dispatch e-mail carries the parcel number and its trusted link.
    let shipped = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipments/{shipment_id}/transition"),
            Some(&shop.admin),
            Some(json!({ "status": "shipped" })),
        )
        .await;
    assert_eq!(shipped.status, StatusCode::OK, "{:?}", shipped.body);
    let email_text = render_dispatch_email(&shop.pool).await;
    assert!(
        email_text.contains(&parcel),
        "dispatch mail carries the parcel number"
    );
    assert!(
        email_text.contains(&format!(
            "https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition={parcel}"
        )),
        "dispatch mail carries the tracking link: {email_text}"
    );

    // Guest tracking shows the parcel number and its link.
    let token_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM order_tracking_tokens WHERE order_id = $1 AND revoked_at IS NULL",
    )
    .bind(order_id)
    .fetch_one(&shop.pool)
    .await
    .unwrap();
    let token = shop
        .tracking_key
        .issue(TokenPurpose::OrderTracking, token_id);
    let tracked = shop
        .state
        .accounts
        .tracking_lookup(token.expose())
        .await
        .unwrap();
    let tracked_track = &tracked.shipments[0].tracks[0];
    assert_eq!(tracked_track.tracking_number, parcel);
    assert_eq!(
        tracked_track.tracking_url.as_deref(),
        Some(
            format!("https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition={parcel}")
                .as_str()
        )
    );

    // A manually typed https URL is recorded but never exposed as a link in guest tracking.
    let manual = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipments/{shipment_id}/tracks"),
            Some(&shop.admin),
            Some(json!({
                "carrier_code": "mondial_relay",
                "tracking_number": "MANUAL-123",
                "tracking_url": "https://attacker.example/track"
            })),
        )
        .await;
    assert_eq!(manual.status, StatusCode::CREATED, "{:?}", manual.body);
    let tracked = shop
        .state
        .accounts
        .tracking_lookup(token.expose())
        .await
        .unwrap();
    let manual_track = tracked.shipments[0]
        .tracks
        .iter()
        .find(|t| t.tracking_number == "MANUAL-123")
        .expect("manual track remains visible by number");
    assert!(
        manual_track.tracking_url.is_none(),
        "a manual URL must never become a link in guest tracking"
    );
}

async fn render_dispatch_email(pool: &PgPool) -> String {
    let email_id: Uuid =
        sqlx::query_scalar("SELECT id FROM email_outbox WHERE template_id = 'shipment_tracking'")
            .fetch_one(pool)
            .await
            .unwrap();
    let catalog = gelyan_core::mail::templates::MailTemplates::new();
    let settings = gelyan_core::mail::settings::MailSettings {
        sender_name: "Kopang".to_owned(),
        sender_email: "commandes@kopang.test".to_owned(),
        reply_to: None,
        locale: "fr-FR".to_owned(),
        transport: "capture".to_owned(),
        links_base_url: "http://localhost:4200".to_owned(),
    };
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
    catalog
        .render(
            prepared.template,
            gelyan_core::mail::templates::MailTemplateVariant::Text,
            &prepared.ctx,
        )
        .unwrap()
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn r5a_chronopost_label_reaches_download_email_and_customer_area(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let customer_id = shop.create_customer().await;
    let (order_id, shipment_id) = shop
        .paid_order("chronopost", "pickup", Some(customer_id))
        .await;
    let requested = shop.request_label(shipment_id, 1_500, true).await;
    assert_eq!(
        requested.status,
        StatusCode::CREATED,
        "{:?}",
        requested.body
    );
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(label_id).await.unwrap();
    assert_eq!(shop.chr.label_calls(), 1);

    let shipments = shop.order_shipments(order_id, true).await;
    let label = label_from_shipments(&shipments);
    let parcel = label["parcel_number"].as_str().unwrap().to_owned();
    assert!(parcel.starts_with("XR") && parcel.ends_with("FR"));
    assert_eq!(label["label_format"], json!("a4"));
    assert_eq!(
        shipments["items"][0]["tracks"][0]["tracking_number"],
        json!(parcel)
    );
    let file = shop.download_label(label_id, true).await;
    assert_eq!(file.status, StatusCode::OK, "{:?}", file.body);
    assert!(file.bytes.starts_with(b"%PDF-"));

    let shipped = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipments/{shipment_id}/transition"),
            Some(&shop.admin),
            Some(json!({ "status": "shipped" })),
        )
        .await;
    assert_eq!(shipped.status, StatusCode::OK, "{:?}", shipped.body);
    let email = render_dispatch_email(&shop.pool).await;
    assert!(email.contains(&parcel), "{email}");
    assert!(
        email.contains(&format!(
            "https://www.chronopost.fr/tracking-no-cms/suivi-page?listeNumerosLT={parcel}"
        )),
        "{email}"
    );

    // Customer area shows the parcel number and its link.
    let detail = shop
        .state
        .accounts
        .order_detail(customer_id, order_id)
        .await
        .unwrap();
    let track = &detail.shipments[0].tracks[0];
    assert_eq!(track.tracking_number, parcel);
    assert_eq!(
        track.tracking_url.as_deref(),
        Some(
            format!("https://www.chronopost.fr/tracking-no-cms/suivi-page?listeNumerosLT={parcel}")
                .as_str()
        )
    );

    // The customer area applies the same trust rule to a manually typed URL.
    let manual = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipments/{shipment_id}/tracks"),
            Some(&shop.admin),
            Some(json!({
                "carrier_code": "chronopost",
                "tracking_number": "MANUAL-CHR-1",
                "tracking_url": "https://attacker.example/chrono"
            })),
        )
        .await;
    assert_eq!(manual.status, StatusCode::CREATED, "{:?}", manual.body);
    let detail = shop
        .state
        .accounts
        .order_detail(customer_id, order_id)
        .await
        .unwrap();
    let manual_track = detail.shipments[0]
        .tracks
        .iter()
        .find(|t| t.tracking_number == "MANUAL-CHR-1")
        .expect("manual track remains visible by number");
    assert!(
        manual_track.tracking_url.is_none(),
        "a manual URL must never become a link in the customer area"
    );
}

// ============================================================================
// Permissions, masking and readiness
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn chronopost_http_500_soap_faults_are_classified_before_the_http_status(owner: PgPool) {
    let shop = Shop::open(&owner).await;

    // CXF answers a bad account/password with HTTP 500 and a SOAP Client fault. It must be a
    // definite, sanitized credentials refusal (failed), not an ambiguous uncertain label.
    shop.chr.set_mode(ChrMode::InvalidCredentials);
    let (order_id, shipment_id) = shop.paid_order("chronopost", "pickup", None).await;
    let requested = shop.request_label(shipment_id, 1_000, true).await;
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(label_id).await.unwrap();
    assert_eq!(shop.chr.label_calls(), 1);
    let view = shop.order_shipments(order_id, true).await;
    let label = label_from_shipments(&view);
    assert_eq!(label["status"], json!("failed"));
    assert_eq!(label["failure_category"], json!("credentials_refused"));
    assert!(
        label["failure_message"]
            .as_str()
            .unwrap()
            .contains("identifiants")
    );
    assert_eq!(label["retry_allowed"], json!(false));
    assert_eq!(label["void_allowed"], json!(false));
    assert_eq!(label["download_allowed"], json!(false));
    assert_eq!(label["attempts"], json!(1));

    // A Server fault on HTTP 500 stays uncertain and is never retried automatically.
    shop.chr.set_mode(ChrMode::FaultServer);
    let (order2, shipment2) = shop.paid_order("chronopost", "pickup", None).await;
    let requested2 = shop.request_label(shipment2, 1_000, true).await;
    let label2: Uuid = serde_json::from_value(requested2.body["id"].clone()).unwrap();
    shop.process_label_job(label2).await.unwrap();
    assert_eq!(shop.chr.label_calls(), 2);
    let view2 = shop.order_shipments(order2, true).await;
    let label = label_from_shipments(&view2);
    assert_eq!(label["status"], json!("uncertain"));
    assert_eq!(label["failure_category"], json!("carrier_unavailable"));
    assert_eq!(label["retry_allowed"], json!(true));
    assert_eq!(label["void_allowed"], json!(true));
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn mondial_relay_definite_refusals_and_truncated_answer_are_classified(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let cases = [
        (
            MrMode::RefuseWeight,
            "failed",
            "weight_above_limit",
            "poids",
        ),
        (
            MrMode::RefusePoint,
            "failed",
            "pickup_point_closed",
            "point relais",
        ),
        (
            MrMode::InvalidCredentials,
            "failed",
            "credentials_refused",
            "identifiants",
        ),
        (MrMode::Quota, "failed", "quota_exceeded", "quota"),
        (MrMode::Truncate, "uncertain", "invalid_response", "réponse"),
    ];
    let mut expected_calls = 0_usize;
    for (mode, status, category, message_fragment) in cases {
        shop.mr.set_mode(mode);
        let (order_id, shipment_id) = shop.paid_order("mondial_relay", "relay", None).await;
        let requested = shop.request_label(shipment_id, 1_000, true).await;
        let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
        shop.process_label_job(label_id).await.unwrap();
        expected_calls += 1;
        assert_eq!(shop.mr.label_calls(), expected_calls);
        let view = shop.order_shipments(order_id, true).await;
        let label = label_from_shipments(&view);
        assert_eq!(label["status"], json!(status), "{category}");
        assert_eq!(label["failure_category"], json!(category));
        let message = label["failure_message"].as_str().unwrap();
        assert!(message.contains(message_fragment), "{category}: {message}");
        assert_eq!(label["attempts"], json!(1));
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn operator_reads_label_states_with_masked_recipient_and_cannot_manage_them(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let (order_id, shipment_id) = shop.paid_order("mondial_relay", "relay", None).await;
    let requested = shop.request_label(shipment_id, 1_000, true).await;
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(label_id).await.unwrap();

    // Operator: labels are readable, but address, phone and e-mail are masked server-side and no
    // write action is allowed.
    let operator_view = shop.order_shipments(order_id, false).await;
    let shipment = &operator_view["items"][0];
    assert_eq!(shipment["labels"][0]["status"], json!("created"));
    let recipient = &shipment["label_recipient"];
    assert_eq!(recipient["masked"], json!(true));
    assert_eq!(recipient["name"], json!("Client protégé"));
    assert_eq!(recipient["street_lines"], json!([]));
    assert!(recipient["phone"].is_null());
    assert!(recipient["email"].is_null());
    assert_eq!(shipment["label_capability"]["can_generate"], json!(false));
    assert!(
        shipment["label_capability"]["generate_blocked_reason"]
            .as_str()
            .unwrap()
            .contains("rôle")
    );
    assert_eq!(shipment["labels"][0]["retry_allowed"], json!(false));
    assert_eq!(shipment["labels"][0]["void_allowed"], json!(false));
    assert_eq!(shipment["labels"][0]["download_allowed"], json!(false));

    // Every label write/download endpoint answers 403 for the operator.
    for (method, uri, body) in [
        (
            Method::POST,
            format!("/api/admin/v1/shipments/{shipment_id}/labels"),
            Some(json!({ "weight_grams": 1000 })),
        ),
        (
            Method::POST,
            format!("/api/admin/v1/shipment-labels/{label_id}/retry"),
            Some(json!({ "confirm": true })),
        ),
        (
            Method::POST,
            format!("/api/admin/v1/shipment-labels/{label_id}/void"),
            Some(json!({ "mode": "portal", "confirm": true })),
        ),
        (
            Method::GET,
            format!("/api/admin/v1/shipment-labels/{label_id}/file"),
            None,
        ),
        (
            Method::POST,
            "/api/admin/v1/orders/labels".to_owned(),
            Some(json!({ "order_ids": [order_id] })),
        ),
    ] {
        let r = shop.send(method, &uri, Some(&shop.operator), body).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}: {:?}", r.body);
        assert_eq!(r.body["type"], json!("urn:gelyan:error:insufficient_role"));
    }

    // Super administrator: full recipient preview and allowed actions.
    let admin_view = shop.order_shipments(order_id, true).await;
    let shipment = &admin_view["items"][0];
    let recipient = &shipment["label_recipient"];
    assert_eq!(recipient["masked"], json!(false));
    assert_eq!(recipient["phone"], json!("+33612345678"));
    assert_eq!(recipient["email"], json!("relais@example.test"));
    assert_eq!(shipment["labels"][0]["download_allowed"], json!(true));
    assert_eq!(shipment["labels"][0]["void_allowed"], json!(true));
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn missing_credentials_keep_the_button_hidden_and_explain_why(owner: PgPool) {
    // No API2 credentials: the button is hidden and the API refuses with a French explanation.
    let shop = Shop::open_with(
        &owner,
        ShopOptions {
            inject_mr_credentials: false,
            ..ShopOptions::default()
        },
    )
    .await;
    let (order_id, shipment_id) = shop.paid_order("mondial_relay", "relay", None).await;
    let view = shop.order_shipments(order_id, true).await;
    let capability = &view["items"][0]["label_capability"];
    assert_eq!(capability["supported"], json!(true));
    assert_eq!(capability["ready"], json!(false));
    assert_eq!(capability["status"], json!("missing_credentials"));
    assert_eq!(capability["can_generate"], json!(false));
    assert!(
        capability["message"]
            .as_str()
            .unwrap()
            .contains("Identifiants d’étiquette absents")
    );
    let r = shop.request_label(shipment_id, 1_000, true).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(
        r.body["type"],
        json!("urn:gelyan:error:label_configuration_incomplete")
    );
    assert_eq!(shop.mr.label_calls(), 0);

    // The settings endpoint reports presence only, never credential values.
    let status = shop
        .send(
            Method::GET,
            &format!(
                "/api/admin/v1/shipping/label-carriers/status?channel_id={}",
                shop.channel_id
            ),
            Some(&shop.admin),
            None,
        )
        .await;
    assert_eq!(status.status, StatusCode::OK, "{:?}", status.body);
    let carriers = status.body["carriers"].as_array().unwrap();
    let mr = carriers
        .iter()
        .find(|c| c["carrier_code"] == json!("mondial_relay"))
        .unwrap();
    assert_eq!(mr["credentials_present"], json!(false));
    assert_eq!(mr["sender_configured"], json!(true));
    assert_eq!(mr["supports_cancellation"], json!(false));
    let chr = carriers
        .iter()
        .find(|c| c["carrier_code"] == json!("chronopost"))
        .unwrap();
    assert_eq!(chr["credentials_present"], json!(true));
    assert_eq!(chr["product_code_configured"], json!(true));
    assert_eq!(chr["supports_cancellation"], json!(true));
    let text = status.body.to_string();
    assert!(!text.contains(MR_PASSWORD) && !text.contains(CHR_PASSWORD));
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn missing_sender_keeps_the_button_hidden_with_a_sender_message(owner: PgPool) {
    let shop = Shop::open_with(
        &owner,
        ShopOptions {
            configure_sender: false,
            ..ShopOptions::default()
        },
    )
    .await;
    let (order_id, shipment_id) = shop.paid_order("mondial_relay", "relay", None).await;
    let view = shop.order_shipments(order_id, true).await;
    let capability = &view["items"][0]["label_capability"];
    assert_eq!(capability["supported"], json!(true));
    assert_eq!(capability["status"], json!("missing_sender"));
    assert_eq!(capability["can_generate"], json!(false));
    assert!(
        capability["message"]
            .as_str()
            .unwrap()
            .contains("Adresse d’expédition incomplète")
    );
    let r = shop.request_label(shipment_id, 1_000, true).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(
        r.body["type"],
        json!("urn:gelyan:error:label_configuration_incomplete")
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn shipment_create_and_transition_responses_carry_the_label_information(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let (order_id, _) = shop.placed_and_paid("mondial_relay", "relay", None).await;
    let created = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/orders/{order_id}/shipments"),
            Some(&shop.admin),
            Some(json!({ "mark_as_shipped": false, "tracks": [] })),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    assert_eq!(created.body["label_capability"]["supported"], json!(true));
    assert_eq!(created.body["label_capability"]["ready"], json!(true));
    assert_eq!(
        created.body["label_capability"]["can_generate"],
        json!(true)
    );
    assert_eq!(created.body["label_capability"]["format"], json!("a5"));
    assert_eq!(created.body["label_recipient"]["masked"], json!(false));
    assert_eq!(
        created.body["label_recipient"]["name"],
        json!("Camille Laurent")
    );
    assert_eq!(
        created.body["label_recipient"]["phone"],
        json!("+33612345678")
    );
    assert_eq!(created.body["suggested_label_weight_grams"], json!(580));
    assert_eq!(created.body["labels"], json!([]));

    let shipment_id: Uuid = serde_json::from_value(created.body["id"].clone()).unwrap();
    let requested = shop.request_label(shipment_id, 1_000, true).await;
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(label_id).await.unwrap();
    let transitioned = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipments/{shipment_id}/transition"),
            Some(&shop.admin),
            Some(json!({ "status": "shipped" })),
        )
        .await;
    assert_eq!(
        transitioned.status,
        StatusCode::OK,
        "{:?}",
        transitioned.body
    );
    assert_eq!(transitioned.body["status"], json!("shipped"));
    assert_eq!(transitioned.body["labels"][0]["status"], json!("created"));
    assert_eq!(
        transitioned.body["labels"][0]["parcel_number"],
        transitioned.body["tracks"][0]["tracking_number"]
    );
    assert_eq!(
        transitioned.body["label_capability"]["can_generate"],
        json!(false)
    );
    assert_eq!(transitioned.body["label_capability"]["ready"], json!(true));
    assert_eq!(transitioned.body["label_recipient"]["masked"], json!(false));
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn unsupported_carrier_has_no_button_and_answers_label_not_supported(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let (order_id, shipment_id) = shop.paid_order("standard", "standard", None).await;
    let view = shop.order_shipments(order_id, true).await;
    let capability = &view["items"][0]["label_capability"];
    assert_eq!(capability["supported"], json!(false));
    assert_eq!(capability["ready"], json!(false));
    assert_eq!(capability["status"], json!("not_supported"));
    assert_eq!(capability["can_generate"], json!(false));
    let r = shop.request_label(shipment_id, 1_000, true).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        r.body["type"],
        json!("urn:gelyan:error:label_not_supported")
    );
}

// ============================================================================
// Download states, tampering, void and retention
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn download_requires_creation_and_detects_tampering_and_deletion(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let (_order_id, shipment_id) = shop.paid_order("mondial_relay", "relay", None).await;
    let requested = shop.request_label(shipment_id, 1_000, true).await;
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();

    // Before the worker creates it: 409 label_not_ready.
    let early = shop.download_label(label_id, true).await;
    assert_eq!(early.status, StatusCode::CONFLICT);
    assert_eq!(
        early.body["type"],
        json!("urn:gelyan:error:label_not_ready")
    );

    shop.process_label_job(label_id).await.unwrap();
    let row = get_shipment_label(&shop.pool, label_id).await.unwrap();
    let key = row.label_storage_key.clone().unwrap();
    // The private label prefix must never be reachable through the public media route.
    let public = shop
        .send(Method::GET, &format!("/media/{key}"), None, None)
        .await;
    assert_eq!(
        public.status,
        StatusCode::NOT_FOUND,
        "label files are private and never served by /media"
    );
    assert!(!public.bytes.starts_with(b"%PDF-"));
    let good = shop.download_label(label_id, true).await;
    assert_eq!(good.status, StatusCode::OK);
    assert!(good.bytes.starts_with(b"%PDF-"));

    // A private-storage outage is a clear 503, never an internal error.
    shop.storage.set_get_failure(true);
    let outage = shop.download_label(label_id, true).await;
    shop.storage.set_get_failure(false);
    assert_eq!(outage.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        outage.body["type"],
        json!("urn:gelyan:error:label_storage_unavailable")
    );

    // A tampered file is refused and never returned.
    shop.storage.tamper(&key, b"%PDF-1.4 tampered bytes");
    let tampered = shop.download_label(label_id, true).await;
    assert_eq!(tampered.status, StatusCode::CONFLICT);
    assert_eq!(
        tampered.body["type"],
        json!("urn:gelyan:error:label_integrity_failed")
    );
    assert!(!tampered.bytes.starts_with(b"%PDF-"));

    // Restore the file then void it through the portal path (Mondial Relay has no API service).
    shop.storage.tamper(&key, &fixture_pdf("restored"));
    let before_void = get_shipment_label(&shop.pool, label_id).await.unwrap();
    let created_digest = before_void.label_sha256.clone().unwrap();
    let created_parcel = before_void.parcel_number.clone().unwrap();
    let attempt_version = before_void.attempt_version();
    let unconfirmed = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/void"),
            Some(&shop.admin),
            Some(json!({ "mode": "portal", "confirm": false })),
        )
        .await;
    assert_eq!(unconfirmed.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        unconfirmed.body["type"],
        json!("urn:gelyan:error:confirmation_required")
    );
    let voided = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/void"),
            Some(&shop.admin),
            Some(json!({
                "attempt_version": attempt_version,
                "mode": "portal",
                "confirm": true,
                "reason": "Annulée sur le portail Mondial Relay"
            })),
        )
        .await;
    assert_eq!(voided.status, StatusCode::OK, "{:?}", voided.body);
    assert_eq!(voided.body["status"], json!("voided"));
    assert_eq!(voided.body["void_mode"], json!("portal"));
    assert_eq!(voided.body["file_available"], json!(false));
    assert!(!shop.storage.contains(&key));
    assert_eq!(
        voided.body["parcel_number"],
        json!(created_parcel),
        "parcel number kept"
    );
    assert_eq!(
        voided.body["label_sha256"],
        json!(created_digest),
        "digest kept for audit"
    );
    let gone = shop.download_label(label_id, true).await;
    assert_eq!(gone.status, StatusCode::CONFLICT);
    assert_eq!(
        gone.body["type"],
        json!("urn:gelyan:error:label_file_deleted")
    );
    let tracks: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM shipment_tracks WHERE shipment_id = $1")
            .bind(shipment_id)
            .fetch_one(&shop.pool)
            .await
            .unwrap();
    assert_eq!(tracks, 0);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn erasure_deletes_label_files_and_retries_after_a_storage_outage(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let (order_id, shipment_id) = shop.paid_order("mondial_relay", "relay", None).await;
    let requested = shop.request_label(shipment_id, 1_000, true).await;
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(label_id).await.unwrap();
    let before = get_shipment_label(&shop.pool, label_id).await.unwrap();
    let key = before.label_storage_key.clone().unwrap();

    gelyan_core::privacy::handling::grant_privacy_access(
        &shop.privacy,
        shop.admin_id,
        &shop.admin_email,
        None,
        "DPO de test",
    )
    .await
    .unwrap();
    let (channel_id, store_id, legal_entity_id): (Uuid, Uuid, Uuid) = sqlx::query_as(
        "SELECT o.channel_id, o.store_id, o.legal_entity_id FROM orders o WHERE o.id = $1",
    )
    .bind(order_id)
    .fetch_one(&shop.pool)
    .await
    .unwrap();
    let request_id: Uuid = sqlx::query_scalar(
        "INSERT INTO privacy_requests
             (legal_entity_id, channel_id, store_id, rights, origin, filed_by,
              given_name, family_name, reply_email)
         VALUES ($1, $2, $3, ARRAY['erasure'], 'assisted', $4, $5, $6, $7)
         RETURNING id",
    )
    .bind(legal_entity_id)
    .bind(channel_id)
    .bind(store_id)
    .bind(shop.admin_id)
    .bind("Camille")
    .bind("Laurent")
    .bind("relais@example.test")
    .fetch_one(&shop.privacy)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE privacy_requests
            SET status = 'verified', revision = revision + 1,
                verified_at = transaction_timestamp(), verification_method = 'assisted',
                identity_status = 'matched', reply_verified_at = transaction_timestamp(),
                reply_verified_by = $2, reply_verification_evidence = 'Test'
          WHERE id = $1",
    )
    .bind(request_id)
    .bind(shop.admin_id)
    .execute(&shop.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO privacy_request_records
             (request_id, record_type, record_id, basis, decision, note, decided_by, decided_at)
         VALUES ($1, 'order', $2, 'handler', 'included', 'Commande de test', $3, transaction_timestamp())",
    )
    .bind(request_id)
    .bind(order_id)
    .bind(shop.admin_id)
    .execute(&shop.owner)
    .await
    .unwrap();

    let uri = format!("/api/admin/v1/privacy/requests/{request_id}/erasure");
    // The erasure commits, but a storage outage prevents the label file deletion: the Admin gets
    // a clear 503 and the file stays live for the idempotent replay (and for the retention sweep).
    shop.storage.set_delete_failure(true);
    let failed = shop
        .send(
            Method::POST,
            &uri,
            Some(&shop.admin),
            Some(json!({ "revision": 1 })),
        )
        .await;
    shop.storage.set_delete_failure(false);
    assert_eq!(
        failed.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{:?}",
        failed.body
    );
    assert_eq!(
        failed.body["type"],
        json!("urn:gelyan:error:erasure_label_files_pending")
    );
    assert!(shop.storage.contains(&key));
    let restricted: bool =
        sqlx::query_scalar("SELECT restricted_at IS NOT NULL FROM orders WHERE id = $1")
            .bind(order_id)
            .fetch_one(&shop.owner)
            .await
            .unwrap();
    assert!(restricted, "the erasure transaction itself committed");
    // While the order is restricted, no Admin role may receive the still-present PDF, even
    // though the storage deletion failure left its key for the retry (P14H-001).
    let denied = shop.download_label(label_id, true).await;
    assert_eq!(denied.status, StatusCode::CONFLICT, "{:?}", denied.body);
    assert_eq!(
        denied.body["type"],
        json!("urn:gelyan:error:label_file_deleted")
    );
    assert!(
        !denied.bytes.starts_with(b"%PDF-"),
        "no label byte may be returned after restriction"
    );

    // Replaying the same action is idempotent and retries the file deletion.
    let replay = shop
        .send(
            Method::POST,
            &uri,
            Some(&shop.admin),
            Some(json!({ "revision": 1 })),
        )
        .await;
    assert_eq!(replay.status, StatusCode::OK, "{:?}", replay.body);
    assert!(!shop.storage.contains(&key));
    let after = get_shipment_label(&shop.pool, label_id).await.unwrap();
    assert!(after.label_storage_key.is_none());
    assert!(after.file_deleted_at.is_some());
    assert_eq!(after.parcel_number, before.parcel_number);
    assert_eq!(after.label_sha256, before.label_sha256);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn chronopost_void_calls_the_carrier_service_and_keeps_the_label_on_refusal(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let (_order_id, shipment_id) = shop.paid_order("chronopost", "pickup", None).await;
    let requested = shop.request_label(shipment_id, 1_000, true).await;
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(label_id).await.unwrap();
    let attempt_version = get_shipment_label(&shop.pool, label_id)
        .await
        .unwrap()
        .attempt_version();

    // Carrier refuses: label stays created, file and track remain.
    shop.chr.set_cancel_mode(ChrCancelMode::Refused);
    let refused = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/void"),
            Some(&shop.admin),
            Some(json!({ "attempt_version": attempt_version, "mode": "carrier", "confirm": true })),
        )
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    assert_eq!(
        refused.body["type"],
        json!("urn:gelyan:error:label_cancel_refused")
    );
    let still = shop.order_shipments(_order_id, true).await;
    assert_eq!(label_from_shipments(&still)["status"], json!("created"));

    // Unconfirmed cancellation answer: no state change either.
    shop.chr.set_cancel_mode(ChrCancelMode::Timeout);
    let uncertain = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/void"),
            Some(&shop.admin),
            Some(json!({ "attempt_version": attempt_version, "mode": "carrier", "confirm": true })),
        )
        .await;
    // The client times out at 6 s; the label stays created (this request takes about 6 s).
    assert_eq!(
        uncertain.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{:?}",
        uncertain.body
    );
    assert_eq!(
        uncertain.body["type"],
        json!("urn:gelyan:error:label_cancel_uncertain")
    );

    // Carrier confirms: the label is voided and the tracking row disappears.
    shop.chr.set_cancel_mode(ChrCancelMode::Success);
    let voided = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/void"),
            Some(&shop.admin),
            Some(json!({ "attempt_version": attempt_version, "mode": "carrier", "confirm": true })),
        )
        .await;
    assert_eq!(voided.status, StatusCode::OK, "{:?}", voided.body);
    assert_eq!(voided.body["status"], json!("voided"));
    assert_eq!(voided.body["void_mode"], json!("carrier"));
    assert!(shop.chr.cancel_calls() >= 3);
    let tracks: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM shipment_tracks WHERE shipment_id = $1")
            .bind(shipment_id)
            .fetch_one(&shop.pool)
            .await
            .unwrap();
    assert_eq!(tracks, 0);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn retention_removes_the_file_but_keeps_the_label_record(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let (order_id, shipment_id) = shop.paid_order("mondial_relay", "relay", None).await;
    let requested = shop.request_label(shipment_id, 1_000, true).await;
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(label_id).await.unwrap();
    let before = get_shipment_label(&shop.pool, label_id).await.unwrap();
    let key = before.label_storage_key.clone().unwrap();
    let parcel = before.parcel_number.clone().unwrap();
    let digest = before.label_sha256.clone().unwrap();

    // Deliver, then backdate the terminal event beyond 90 days.
    let delivered = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipments/{shipment_id}/transition"),
            Some(&shop.admin),
            Some(json!({ "status": "delivered" })),
        )
        .await;
    assert_eq!(delivered.status, StatusCode::OK, "{:?}", delivered.body);
    let terminal =
        OffsetDateTime::now_utc().replace_nanosecond(0).unwrap() - time::Duration::days(100);
    sqlx::query("UPDATE shipments SET delivered_at = $2, updated_at = $2 WHERE id = $1")
        .bind(shipment_id)
        .bind(terminal)
        .execute(&shop.pool)
        .await
        .unwrap();
    let report = purge_due_label_files(
        &shop.pool,
        shop.storage.as_ref(),
        terminal + time::Duration::days(91),
    )
    .await
    .unwrap();
    assert_eq!(report.deleted, 1);
    assert!(!shop.storage.contains(&key));

    let view = shop.order_shipments(order_id, true).await;
    let label = label_from_shipments(&view);
    assert_eq!(label["status"], json!("created"));
    assert_eq!(label["file_available"], json!(false));
    assert!(label["file_deleted_at"].is_string());
    assert_eq!(label["parcel_number"], json!(parcel));
    assert_eq!(label["label_sha256"], json!(digest));
    let file = shop.download_label(label_id, true).await;
    assert_eq!(file.status, StatusCode::CONFLICT);
    assert_eq!(
        file.body["type"],
        json!("urn:gelyan:error:label_file_deleted")
    );
}

// ============================================================================
// Tracking provenance, deletion lock and retry projection (P14H-014, P14H-022, P14H-023)
// ============================================================================

/// Add a manual tracking row through the Admin API and return its DTO.
async fn add_manual_track(
    shop: &Shop,
    shipment_id: Uuid,
    tracking_number: &str,
    tracking_url: Option<&str>,
) -> Value {
    let mut body = json!({
        "carrier_code": "mondial_relay",
        "tracking_number": tracking_number,
    });
    if let Some(url) = tracking_url {
        body["tracking_url"] = json!(url);
    }
    let reply = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipments/{shipment_id}/tracks"),
            Some(&shop.admin),
            Some(body),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body
}

async fn delete_track(shop: &Shop, shipment_id: Uuid, track_id: Uuid) -> Reply {
    shop.send(
        Method::DELETE,
        &format!("/api/admin/v1/shipments/{shipment_id}/tracks/{track_id}"),
        Some(&shop.admin),
        None,
    )
    .await
}

fn tracks_of(shipments: &Value) -> &[Value] {
    shipments["items"][0]["tracks"]
        .as_array()
        .expect("tracks array")
        .as_slice()
}

fn track_with_id(shipments: &Value, track_id: Uuid) -> Option<&Value> {
    tracks_of(shipments)
        .iter()
        .find(|track| track["id"] == json!(track_id))
}

fn track_id_of(track: &Value) -> Uuid {
    serde_json::from_value(track["id"].clone()).expect("track id")
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn label_generated_tracking_is_deletion_locked_and_manual_rows_stay_editable(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let (order_id, shipment_id) = shop.paid_order("mondial_relay", "relay", None).await;
    let requested = shop.request_label(shipment_id, 1_000, true).await;
    assert_eq!(
        requested.status,
        StatusCode::CREATED,
        "{:?}",
        requested.body
    );
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(label_id).await.unwrap();

    let view = shop.order_shipments(order_id, true).await;
    let tracks = tracks_of(&view);
    assert_eq!(
        tracks.len(),
        1,
        "the label created exactly one tracking row"
    );
    let label_track = &tracks[0];
    let label_track_id = track_id_of(label_track);
    assert_eq!(
        label_track["source_label_id"],
        json!(label_id),
        "the generated tracking row records the label that created it"
    );
    assert_eq!(
        label_track["tracking_number"],
        label_from_shipments(&view)["parcel_number"],
        "the label row carries the parcel number"
    );

    // A label-generated row cannot be removed by hand: only voiding the label removes it.
    let refused = delete_track(&shop, shipment_id, label_track_id).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    assert_eq!(
        refused.body["type"],
        json!("urn:gelyan:error:label_tracking_locked")
    );
    let view = shop.order_shipments(order_id, true).await;
    assert!(
        track_with_id(&view, label_track_id).is_some(),
        "the locked tracking row stays on the shipment"
    );

    // A manual row on the same shipment is still created with source_label_id = null and deleted.
    let manual = add_manual_track(
        &shop,
        shipment_id,
        "MANUAL-014",
        Some("https://manual.example/014"),
    )
    .await;
    assert!(manual["source_label_id"].is_null());
    let manual_id = track_id_of(&manual);
    let view = shop.order_shipments(order_id, true).await;
    assert_eq!(tracks_of(&view).len(), 2);
    let manual_in_view = track_with_id(&view, manual_id).expect("manual track");
    assert!(manual_in_view["source_label_id"].is_null());
    assert_eq!(
        manual_in_view["tracking_url"],
        json!("https://manual.example/014")
    );
    let deleted = delete_track(&shop, shipment_id, manual_id).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{:?}", deleted.body);
    let view = shop.order_shipments(order_id, true).await;
    assert!(track_with_id(&view, manual_id).is_none());
    assert!(track_with_id(&view, label_track_id).is_some());

    // Voiding the label removes only its own tracking row; a manual row left on the shipment stays.
    let attempt_version = get_shipment_label(&shop.pool, label_id)
        .await
        .unwrap()
        .attempt_version();
    let retained = add_manual_track(&shop, shipment_id, "MANUAL-KEPT", None).await;
    let retained_id = track_id_of(&retained);
    let voided = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/void"),
            Some(&shop.admin),
            Some(json!({ "mode": "portal", "confirm": true, "attempt_version": attempt_version })),
        )
        .await;
    assert_eq!(voided.status, StatusCode::OK, "{:?}", voided.body);
    let view = shop.order_shipments(order_id, true).await;
    assert!(
        track_with_id(&view, label_track_id).is_none(),
        "voiding removes the label-generated tracking row"
    );
    let kept = track_with_id(&view, retained_id).expect("manual row survives the void");
    assert!(kept["source_label_id"].is_null());
    assert_eq!(tracks_of(&view).len(), 1);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn homonym_tracking_rows_are_distinguished_by_source_label_id(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let (order_id, shipment_id) = shop.paid_order("mondial_relay", "relay", None).await;

    // The first Mondial Relay mock call on a fresh Shop answers MR00000001. Two manual homonym
    // rows are added before the label creates its own row with the same number, so the label row
    // is not the first matching row: the Admin must link by source_label_id, not by number.
    let predicted_parcel = "MR00000001";
    let manual_with_url = add_manual_track(
        &shop,
        shipment_id,
        predicted_parcel,
        Some("https://manual.example/suivi"),
    )
    .await;
    let manual_without_url = add_manual_track(&shop, shipment_id, predicted_parcel, None).await;
    let manual_with_url_id = track_id_of(&manual_with_url);
    let manual_without_url_id = track_id_of(&manual_without_url);
    assert!(manual_with_url["source_label_id"].is_null());
    assert!(manual_without_url["source_label_id"].is_null());

    let requested = shop.request_label(shipment_id, 1_000, true).await;
    assert_eq!(
        requested.status,
        StatusCode::CREATED,
        "{:?}",
        requested.body
    );
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(label_id).await.unwrap();

    let view = shop.order_shipments(order_id, true).await;
    let label = label_from_shipments(&view);
    assert_eq!(label["status"], json!("created"));
    let parcel = label["parcel_number"].as_str().unwrap().to_owned();
    assert_eq!(
        parcel, predicted_parcel,
        "the manual homonym rows share the label's parcel number"
    );
    let tracks = tracks_of(&view);
    assert_eq!(
        tracks.len(),
        3,
        "two manual rows and the label row share the parcel number"
    );
    assert!(
        tracks
            .iter()
            .all(|track| track["tracking_number"] == json!(parcel)),
        "all three rows carry the same tracking number"
    );
    assert!(
        tracks[0]["source_label_id"].is_null(),
        "the first row with that number is a manual entry, not the label row"
    );

    let manual_url = track_with_id(&view, manual_with_url_id).expect("manual row with URL");
    assert!(manual_url["source_label_id"].is_null());
    assert_eq!(
        manual_url["tracking_url"],
        json!("https://manual.example/suivi")
    );
    let manual_none = track_with_id(&view, manual_without_url_id).expect("manual row without URL");
    assert!(manual_none["source_label_id"].is_null());
    assert!(manual_none["tracking_url"].is_null());

    let label_rows: Vec<&Value> = tracks
        .iter()
        .filter(|track| track["source_label_id"] == json!(label_id))
        .collect();
    assert_eq!(label_rows.len(), 1, "exactly one row points at the label");
    assert_eq!(
        label_rows[0]["tracking_url"],
        json!(format!(
            "https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition={parcel}"
        )),
        "the label row keeps the trusted carrier link"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn uncertain_label_retry_projection_follows_shipment_and_carrier_state(owner: PgPool) {
    let shop = Shop::open(&owner).await;

    // Terminal shipment: the retry button disappears even though the portal link stays available.
    for (index, terminal) in ["delivered", "canceled"].into_iter().enumerate() {
        let (order_id, shipment_id) = shop.paid_order("mondial_relay", "relay", None).await;
        shop.mr.set_mode(MrMode::InvalidPdf);
        let requested = shop.request_label(shipment_id, 1_000, true).await;
        assert_eq!(
            requested.status,
            StatusCode::CREATED,
            "{terminal}: {:?}",
            requested.body
        );
        let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
        shop.process_label_job(label_id).await.unwrap();
        assert_eq!(shop.mr.label_calls(), index + 1);

        let view = shop.order_shipments(order_id, true).await;
        let label = label_from_shipments(&view);
        assert_eq!(label["status"], json!("uncertain"));
        assert_eq!(
            label["retry_allowed"],
            json!(true),
            "{terminal}: ready and labelable before the transition"
        );
        assert_eq!(
            label["portal_url"],
            json!("https://connect.mondialrelay.com")
        );

        let transitioned = shop
            .send(
                Method::POST,
                &format!("/api/admin/v1/shipments/{shipment_id}/transition"),
                Some(&shop.admin),
                Some(json!({ "status": terminal })),
            )
            .await;
        assert_eq!(
            transitioned.status,
            StatusCode::OK,
            "{terminal}: {:?}",
            transitioned.body
        );
        assert_eq!(transitioned.body["status"], json!(terminal));
        assert_eq!(transitioned.body["labels"][0]["status"], json!("uncertain"));
        assert_eq!(
            transitioned.body["labels"][0]["retry_allowed"],
            json!(false),
            "{terminal}: a terminal shipment cannot be retried"
        );
        assert_eq!(
            transitioned.body["labels"][0]["portal_url"],
            json!("https://connect.mondialrelay.com"),
            "{terminal}: the portal link stays offered"
        );

        let view = shop.order_shipments(order_id, true).await;
        let label = label_from_shipments(&view);
        assert_eq!(label["retry_allowed"], json!(false), "{terminal}");
        assert_eq!(
            label["portal_url"],
            json!("https://connect.mondialrelay.com")
        );
        let attempt_version = label["attempt_version"]
            .as_str()
            .expect("label attempt version")
            .to_owned();

        let retried = shop
            .send(
                Method::POST,
                &format!("/api/admin/v1/shipment-labels/{label_id}/retry"),
                Some(&shop.admin),
                Some(json!({ "confirm": true, "attempt_version": attempt_version })),
            )
            .await;
        assert_eq!(
            retried.status,
            StatusCode::CONFLICT,
            "{terminal}: {:?}",
            retried.body
        );
        assert_eq!(
            retried.body["type"],
            json!("urn:gelyan:error:shipment_not_labelable")
        );
        assert_eq!(
            shop.mr.label_calls(),
            index + 1,
            "{terminal}: the refused retry never called the carrier"
        );
    }

    // Active shipment but unready carrier: the projection and the retry endpoint agree.
    shop.mr.set_mode(MrMode::InvalidPdf);
    let (order_id, shipment_id) = shop.paid_order("mondial_relay", "relay", None).await;
    let requested = shop.request_label(shipment_id, 1_000, true).await;
    assert_eq!(
        requested.status,
        StatusCode::CREATED,
        "{:?}",
        requested.body
    );
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(label_id).await.unwrap();
    let calls_before = shop.mr.label_calls();

    let view = shop.order_shipments(order_id, true).await;
    let label = label_from_shipments(&view);
    assert_eq!(label["status"], json!("uncertain"));
    assert_eq!(label["retry_allowed"], json!(true));
    assert_eq!(view["items"][0]["label_capability"]["ready"], json!(true));

    // Clearing a mandatory sender field makes the remaining sender invalid, so the carrier is
    // no longer ready even though the shipment is still active and the label still uncertain.
    shop.configure(json!([
        { "module_id": "shipping_mondial_relay", "path": "label.sender.street_line1", "inherit": true }
    ]))
    .await;
    let view = shop.order_shipments(order_id, true).await;
    let capability = &view["items"][0]["label_capability"];
    assert_eq!(capability["ready"], json!(false));
    assert_eq!(capability["status"], json!("invalid_sender"));
    let label = label_from_shipments(&view);
    assert_eq!(label["status"], json!("uncertain"));
    assert_eq!(
        label["retry_allowed"],
        json!(false),
        "an unready carrier hides the retry action"
    );
    let attempt_version = label["attempt_version"]
        .as_str()
        .expect("label attempt version")
        .to_owned();
    assert_eq!(
        label["portal_url"],
        json!("https://connect.mondialrelay.com"),
        "the portal link is still offered"
    );

    let retried = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/retry"),
            Some(&shop.admin),
            Some(json!({ "confirm": true, "attempt_version": attempt_version })),
        )
        .await;
    assert_eq!(retried.status, StatusCode::CONFLICT, "{:?}", retried.body);
    assert_eq!(
        retried.body["type"],
        json!("urn:gelyan:error:label_configuration_incomplete")
    );
    assert_eq!(
        shop.mr.label_calls(),
        calls_before,
        "the refused retry never called the carrier"
    );

    // Restoring the sender brings the projection back to retryable on the very next request.
    shop.configure(json!([
        { "module_id": "shipping_mondial_relay", "path": "label.sender.street_line1", "value": "4 avenue de l'Entrepot" }
    ]))
    .await;
    let view = shop.order_shipments(order_id, true).await;
    assert_eq!(view["items"][0]["label_capability"]["ready"], json!(true));
    assert_eq!(label_from_shipments(&view)["retry_allowed"], json!(true));
}

// ============================================================================
// Retry, bulk and confidentiality
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn uncertain_label_requires_confirmed_operator_retry_and_is_audited(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let (order_id, shipment_id) = shop.paid_order("mondial_relay", "relay", None).await;
    shop.mr.set_mode(MrMode::InvalidPdf);
    let requested = shop.request_label(shipment_id, 1_000, true).await;
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(label_id).await.unwrap();
    assert_eq!(shop.mr.label_calls(), 1);
    assert_eq!(shop.mr.pdf_calls(), 1);

    // Uncertain: the Admin gets the carrier reference, the portal link and the two actions.
    let view = shop.order_shipments(order_id, true).await;
    let label = label_from_shipments(&view);
    assert_eq!(label["status"], json!("uncertain"));
    assert_eq!(label["failure_category"], json!("invalid_pdf"));
    assert_eq!(label["retry_allowed"], json!(true));
    assert_eq!(label["void_allowed"], json!(true));
    assert_eq!(
        label["portal_url"],
        json!("https://connect.mondialrelay.com")
    );
    assert!(
        label["carrier_reference"]
            .as_str()
            .unwrap()
            .starts_with("LBL-")
    );
    let attempt_version = label["attempt_version"]
        .as_str()
        .expect("label attempt version")
        .to_owned();
    // No automatic retry: the job is done and the carrier call count stays at one.
    let pending_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM async_jobs
          WHERE job_type = 'shipping.create_label' AND payload ->> 'label_id' = $1
            AND status IN ('pending', 'processing')",
    )
    .bind(label_id.to_string())
    .fetch_one(&shop.pool)
    .await
    .unwrap();
    assert_eq!(pending_jobs, 0);

    // Retry without explicit confirmation is refused.
    let unconfirmed = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/retry"),
            Some(&shop.admin),
            Some(json!({ "confirm": false })),
        )
        .await;
    assert_eq!(unconfirmed.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        unconfirmed.body["type"],
        json!("urn:gelyan:error:confirmation_required")
    );
    assert_eq!(shop.mr.label_calls(), 1);

    // Confirmed retry: audited with the operator, a new job, a second attempt allowed.
    let retried = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/retry"),
            Some(&shop.admin),
            Some(json!({
                "attempt_version": attempt_version.as_str(),
                "confirm": true,
                "reason": "Vérifié sur le portail : aucune expédition créée"
            })),
        )
        .await;
    assert_eq!(retried.status, StatusCode::OK, "{:?}", retried.body);
    assert_eq!(retried.body["status"], json!("requested"));
    assert_eq!(
        retried.body["operator_retry_reason"],
        json!("Vérifié sur le portail : aucune expédition créée")
    );
    assert_eq!(
        retried.body["operator_retry_by_admin_name"],
        json!("Test super_admin")
    );
    assert_eq!(retried.body["attempts"], json!(1));
    assert_ne!(
        retried.body["attempt_version"],
        json!(attempt_version),
        "the retry opens a new attempt with a new version"
    );
    let audit: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM order_status_history
          WHERE order_id = $1 AND comment LIKE 'Shipment label % retry confirmed by operator%'",
    )
    .bind(order_id)
    .fetch_one(&shop.pool)
    .await
    .unwrap();
    assert_eq!(audit, 1);

    shop.mr.set_mode(MrMode::Success);
    shop.process_label_job(label_id).await.unwrap();
    assert_eq!(shop.mr.label_calls(), 2);
    let created = shop.order_shipments(order_id, true).await;
    let label = label_from_shipments(&created);
    assert_eq!(label["status"], json!("created"));
    assert_eq!(label["attempts"], json!(2));
    assert_eq!(label["parcel_number"], json!("MR00000002"));
}

// ============================================================================
// P14H-016 — confirmations are bound to the displayed attempt version
// ============================================================================

async fn label_job_count(shop: &Shop, label_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM async_jobs
          WHERE job_type = 'shipping.create_label' AND payload ->> 'label_id' = $1",
    )
    .bind(label_id.to_string())
    .fetch_one(&shop.pool)
    .await
    .unwrap()
}

async fn order_history_count(shop: &Shop, order_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM order_status_history WHERE order_id = $1")
        .bind(order_id)
        .fetch_one(&shop.pool)
        .await
        .unwrap()
}

/// A confirmation dialog opened for attempt A (uncertain) must never void or retry attempt B
/// created after another Admin session retried the label under the same label id (P14H-016).
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn stale_attempt_confirmation_cannot_void_or_retry_a_newer_created_attempt(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let (order_id, shipment_id) = shop.paid_order("chronopost", "pickup", None).await;
    let session_b = shop.login("root@gelyan.local").await;

    // Attempt A ends uncertain: the operator's dialogs carry A's displayed attempt version.
    shop.chr.set_mode(ChrMode::InvalidPdf);
    let requested = shop.request_label(shipment_id, 1_000, true).await;
    assert_eq!(
        requested.status,
        StatusCode::CREATED,
        "{:?}",
        requested.body
    );
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(label_id).await.unwrap();
    assert_eq!(shop.chr.label_calls(), 1);
    let view_a = shop.order_shipments(order_id, true).await;
    let label_a = label_from_shipments(&view_a);
    assert_eq!(label_a["status"], json!("uncertain"));
    let version_a = label_a["attempt_version"]
        .as_str()
        .expect("label attempt version")
        .to_owned();
    assert!(!version_a.is_empty());

    // Another session retries with the version it sees; the worker creates B under generation 2
    // with a live PDF and its tracking row.
    shop.chr.set_mode(ChrMode::Success);
    let retried = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/retry"),
            Some(&session_b),
            Some(json!({ "confirm": true, "attempt_version": version_a })),
        )
        .await;
    assert_eq!(retried.status, StatusCode::OK, "{:?}", retried.body);
    assert_eq!(retried.body["status"], json!("requested"));
    shop.process_label_job(label_id).await.unwrap();
    assert_eq!(shop.chr.label_calls(), 2);

    let view_b = shop.order_shipments(order_id, true).await;
    let label_b = label_from_shipments(&view_b);
    assert_eq!(label_b["status"], json!("created"));
    assert_eq!(label_b["attempts"], json!(2));
    let version_b = label_b["attempt_version"]
        .as_str()
        .expect("label attempt version")
        .to_owned();
    assert_ne!(version_b, version_a, "a new attempt exposes a new version");
    let created_b = get_shipment_label(&shop.pool, label_id).await.unwrap();
    assert_eq!(created_b.generation, 2);
    assert_eq!(created_b.attempts, 2);
    let key_b = created_b.label_storage_key.clone().expect("B PDF key");
    let parcel_b = created_b.parcel_number.clone().expect("B parcel number");
    let sha_b = created_b.label_sha256.clone().expect("B digest");
    assert!(shop.storage.contains(&key_b), "attempt B has a live PDF");
    assert_eq!(tracks_of(&view_b).len(), 1);
    assert_eq!(tracks_of(&view_b)[0]["tracking_number"], json!(parcel_b));

    let history_before = order_history_count(&shop, order_id).await;
    let jobs_before = label_job_count(&shop, label_id).await;
    let cancel_calls_before = shop.chr.cancel_calls();

    // Stale retry of A: refused with 409 and no carrier call, job or audit note.
    let stale_retry = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/retry"),
            Some(&shop.admin),
            Some(json!({ "confirm": true, "attempt_version": version_a })),
        )
        .await;
    assert_eq!(
        stale_retry.status,
        StatusCode::CONFLICT,
        "{:?}",
        stale_retry.body
    );
    assert_eq!(
        stale_retry.body["type"],
        json!("urn:gelyan:error:label_retry_not_allowed")
    );
    let stale_retry_detail = stale_retry.body["detail"].as_str().unwrap_or_default();
    assert!(
        stale_retry_detail.contains("reload") && stale_retry_detail.contains("confirm"),
        "{stale_retry_detail}"
    );
    assert_eq!(
        shop.chr.label_calls(),
        2,
        "the stale retry never calls the carrier"
    );
    assert_eq!(label_job_count(&shop, label_id).await, jobs_before);
    assert_eq!(order_history_count(&shop, order_id).await, history_before);

    // Stale portal confirmation of A: refused before any file or tracking removal.
    let stale_portal = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/void"),
            Some(&shop.admin),
            Some(json!({
                "mode": "portal",
                "confirm": true,
                "reason": "Annulation déclarée pour la tentative A",
                "attempt_version": version_a
            })),
        )
        .await;
    assert_eq!(
        stale_portal.status,
        StatusCode::CONFLICT,
        "{:?}",
        stale_portal.body
    );
    assert_eq!(
        stale_portal.body["type"],
        json!("urn:gelyan:error:label_void_not_allowed")
    );
    assert!(
        shop.storage.contains(&key_b),
        "the stale portal void must keep B's PDF"
    );

    // Stale carrier confirmation of A: refused before cancelSkybill and before any deletion.
    let stale_carrier = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/void"),
            Some(&shop.admin),
            Some(json!({
                "mode": "carrier",
                "confirm": true,
                "attempt_version": version_a
            })),
        )
        .await;
    assert_eq!(
        stale_carrier.status,
        StatusCode::CONFLICT,
        "{:?}",
        stale_carrier.body
    );
    assert_eq!(
        stale_carrier.body["type"],
        json!("urn:gelyan:error:label_void_not_allowed")
    );
    assert_eq!(
        shop.chr.cancel_calls(),
        cancel_calls_before,
        "the stale carrier void never calls cancelSkybill"
    );

    // Missing or empty versions are conflicts (409), never an accepted 200 or a malformed-body 422.
    let missing_void = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/void"),
            Some(&shop.admin),
            Some(json!({ "mode": "portal", "confirm": true })),
        )
        .await;
    assert_eq!(
        missing_void.status,
        StatusCode::CONFLICT,
        "{:?}",
        missing_void.body
    );
    assert_eq!(
        missing_void.body["type"],
        json!("urn:gelyan:error:label_void_not_allowed")
    );
    let empty_retry = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/retry"),
            Some(&shop.admin),
            Some(json!({ "confirm": true, "attempt_version": "" })),
        )
        .await;
    assert_eq!(
        empty_retry.status,
        StatusCode::CONFLICT,
        "{:?}",
        empty_retry.body
    );
    assert_eq!(
        empty_retry.body["type"],
        json!("urn:gelyan:error:label_retry_not_allowed")
    );

    // B is untouched: same attempt, same PDF, same tracking row, same audit and job history.
    let unchanged = get_shipment_label(&shop.pool, label_id).await.unwrap();
    assert_eq!(unchanged.status, gelyan_core::LabelStatus::Created);
    assert_eq!(unchanged.generation, 2);
    assert_eq!(unchanged.attempts, 2);
    assert_eq!(unchanged.attempt_version(), version_b);
    assert_eq!(unchanged.parcel_number.as_deref(), Some(parcel_b.as_str()));
    assert_eq!(unchanged.label_sha256.as_deref(), Some(sha_b.as_str()));
    assert_eq!(unchanged.label_storage_key.as_deref(), Some(key_b.as_str()));
    assert!(unchanged.voided_at.is_none());
    assert!(shop.storage.contains(&key_b));
    let view_after = shop.order_shipments(order_id, true).await;
    assert_eq!(tracks_of(&view_after).len(), 1);
    assert_eq!(
        tracks_of(&view_after)[0]["tracking_number"],
        json!(parcel_b)
    );
    assert_eq!(order_history_count(&shop, order_id).await, history_before);
    assert_eq!(label_job_count(&shop, label_id).await, jobs_before);
    assert_eq!(shop.chr.label_calls(), 2);
    assert_eq!(shop.chr.cancel_calls(), cancel_calls_before);

    // The current version displayed for B still works: B can be voided.
    let voided = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/void"),
            Some(&session_b),
            Some(json!({
                "mode": "portal",
                "confirm": true,
                "attempt_version": version_b
            })),
        )
        .await;
    assert_eq!(voided.status, StatusCode::OK, "{:?}", voided.body);
    assert_eq!(voided.body["status"], json!("voided"));
    assert!(!shop.storage.contains(&key_b));
    let view_voided = shop.order_shipments(order_id, true).await;
    assert_eq!(tracks_of(&view_voided).len(), 0);
}

/// When the retried attempt B is itself uncertain under generation 2, a stale dialog from
/// attempt A cannot void or re-open B; only B's current version can open the next attempt.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn stale_attempt_confirmation_cannot_void_or_retry_a_newer_uncertain_attempt(owner: PgPool) {
    let shop = Shop::open(&owner).await;
    let (order_id, shipment_id) = shop.paid_order("mondial_relay", "relay", None).await;
    let session_b = shop.login("root@gelyan.local").await;

    shop.mr.set_mode(MrMode::InvalidPdf);
    let requested = shop.request_label(shipment_id, 1_000, true).await;
    assert_eq!(
        requested.status,
        StatusCode::CREATED,
        "{:?}",
        requested.body
    );
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(label_id).await.unwrap();
    let view_a = shop.order_shipments(order_id, true).await;
    let label_a = label_from_shipments(&view_a);
    assert_eq!(label_a["status"], json!("uncertain"));
    let version_a = label_a["attempt_version"]
        .as_str()
        .expect("label attempt version")
        .to_owned();

    // Session B retries A; the second carrier call ends uncertain too (generation 2, attempt B).
    let retried = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/retry"),
            Some(&session_b),
            Some(json!({ "confirm": true, "attempt_version": version_a })),
        )
        .await;
    assert_eq!(retried.status, StatusCode::OK, "{:?}", retried.body);
    shop.process_label_job(label_id).await.unwrap();
    assert_eq!(shop.mr.label_calls(), 2);

    let view_b = shop.order_shipments(order_id, true).await;
    let label_b = label_from_shipments(&view_b);
    assert_eq!(label_b["status"], json!("uncertain"));
    assert_eq!(label_b["attempts"], json!(2));
    let version_b = label_b["attempt_version"]
        .as_str()
        .expect("label attempt version")
        .to_owned();
    assert_ne!(version_b, version_a);

    let history_before = order_history_count(&shop, order_id).await;
    let jobs_before = label_job_count(&shop, label_id).await;
    let calls_before = shop.mr.label_calls();
    let stored_before = shop.storage.files.lock().unwrap().len();

    // Stale portal confirmation of A cannot void B.
    let stale_void = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/void"),
            Some(&shop.admin),
            Some(json!({
                "mode": "portal",
                "confirm": true,
                "attempt_version": version_a
            })),
        )
        .await;
    assert_eq!(
        stale_void.status,
        StatusCode::CONFLICT,
        "{:?}",
        stale_void.body
    );
    assert_eq!(
        stale_void.body["type"],
        json!("urn:gelyan:error:label_void_not_allowed")
    );

    // Stale retry of A cannot open a third generation or call the carrier.
    let stale_retry = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/retry"),
            Some(&shop.admin),
            Some(json!({ "confirm": true, "attempt_version": version_a })),
        )
        .await;
    assert_eq!(
        stale_retry.status,
        StatusCode::CONFLICT,
        "{:?}",
        stale_retry.body
    );
    assert_eq!(
        stale_retry.body["type"],
        json!("urn:gelyan:error:label_retry_not_allowed")
    );

    let still_b = get_shipment_label(&shop.pool, label_id).await.unwrap();
    assert_eq!(still_b.status, gelyan_core::LabelStatus::Uncertain);
    assert_eq!(still_b.generation, 2);
    assert_eq!(still_b.attempts, 2);
    assert_eq!(still_b.attempt_version(), version_b);
    assert!(still_b.operator_retry_at.is_some());
    assert_eq!(
        shop.mr.label_calls(),
        calls_before,
        "no stale request called the carrier"
    );
    assert_eq!(order_history_count(&shop, order_id).await, history_before);
    assert_eq!(label_job_count(&shop, label_id).await, jobs_before);
    assert_eq!(shop.storage.files.lock().unwrap().len(), stored_before);
    let retry_history: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM order_status_history
          WHERE order_id = $1 AND comment LIKE 'Shipment label % retry confirmed by operator%'",
    )
    .bind(order_id)
    .fetch_one(&shop.pool)
    .await
    .unwrap();
    assert_eq!(retry_history, 1, "only B's retry is audited");
    let void_history: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM order_status_history
          WHERE order_id = $1 AND comment LIKE 'Shipment label % voided%'",
    )
    .bind(order_id)
    .fetch_one(&shop.pool)
    .await
    .unwrap();
    assert_eq!(void_history, 0);

    // B's current version opens generation 3 and reaches created on the next healthy call.
    shop.mr.set_mode(MrMode::Success);
    let retried_b = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{label_id}/retry"),
            Some(&shop.admin),
            Some(json!({ "confirm": true, "attempt_version": version_b })),
        )
        .await;
    assert_eq!(retried_b.status, StatusCode::OK, "{:?}", retried_b.body);
    assert_eq!(retried_b.body["status"], json!("requested"));
    let opened = get_shipment_label(&shop.pool, label_id).await.unwrap();
    assert_eq!(opened.status, gelyan_core::LabelStatus::Requested);
    assert_eq!(opened.generation, 3);
    assert_ne!(opened.attempt_version(), version_b);
    shop.process_label_job(label_id).await.unwrap();
    let created = get_shipment_label(&shop.pool, label_id).await.unwrap();
    assert_eq!(created.status, gelyan_core::LabelStatus::Created);
    assert_eq!(created.generation, 3);
    assert_eq!(created.attempts, 3);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn bulk_generation_reports_each_shipment_and_never_calls_a_carrier(owner: PgPool) {
    let shop = Shop::open(&owner).await;

    // 1. Eligible Mondial Relay shipment.
    let (eligible_order, eligible_shipment) = shop.paid_order("mondial_relay", "relay", None).await;
    // 2. Shipment that already has an active label.
    let (existing_order, existing_shipment) = shop.paid_order("mondial_relay", "relay", None).await;
    let existing_label = shop.request_label(existing_shipment, 1_000, true).await;
    assert_eq!(existing_label.status, StatusCode::CREATED);
    // 3. Shipment of a carrier without label support.
    let (unsupported_order, _) = shop.paid_order("standard", "standard", None).await;
    // 4. Order without any shipment.
    let empty_order = shop.paid_order_without_shipment().await;

    let before_mr = shop.mr.label_calls();
    let before_chr = shop.chr.label_calls();
    let report = shop
        .send(
            Method::POST,
            "/api/admin/v1/orders/labels",
            Some(&shop.admin),
            Some(json!({
                "order_ids": [eligible_order, existing_order, unsupported_order, empty_order]
            })),
        )
        .await;
    assert_eq!(report.status, StatusCode::OK, "{:?}", report.body);
    assert_eq!(
        shop.mr.label_calls(),
        before_mr,
        "bulk generation never calls a carrier"
    );
    assert_eq!(shop.chr.label_calls(), before_chr);
    let outcomes = report.body["outcomes"].as_array().unwrap();
    let status_for = |order: Uuid| {
        outcomes
            .iter()
            .find(|o| o["order_id"] == json!(order))
            .map(|o| o["status"].as_str().unwrap().to_owned())
    };
    assert_eq!(status_for(eligible_order).as_deref(), Some("requested"));
    assert_eq!(
        status_for(existing_order).as_deref(),
        Some("already_exists")
    );
    assert_eq!(
        status_for(unsupported_order).as_deref(),
        Some("not_supported")
    );
    assert_eq!(status_for(empty_order).as_deref(), Some("rejected"));

    // The requested shipment received one job; process it and verify creation.
    let eligible_label_id: Uuid = outcomes
        .iter()
        .find(|o| o["order_id"] == json!(eligible_order))
        .and_then(|o| o["label_id"].as_str())
        .map(|s| Uuid::parse_str(s).unwrap())
        .unwrap();
    assert_eq!(
        list_shipment_labels(&shop.pool, eligible_shipment)
            .await
            .unwrap()
            .len(),
        1
    );
    shop.process_label_job(eligible_label_id).await.unwrap();
    let view = shop.order_shipments(eligible_order, true).await;
    assert_eq!(label_from_shipments(&view)["status"], json!("created"));

    // Empty selection: validation error.
    let empty = shop
        .send(
            Method::POST,
            "/api/admin/v1/orders/labels",
            Some(&shop.admin),
            Some(json!({ "order_ids": [] })),
        )
        .await;
    assert_eq!(empty.status, StatusCode::UNPROCESSABLE_ENTITY);
}

// ============================================================================
// Label log privacy
// ============================================================================

/// Unique, non-sensitive token for one run of the log-privacy test.
fn unique_scenario_token() -> String {
    Uuid::now_v7()
        .simple()
        .to_string()
        .chars()
        .take(10)
        .collect()
}

/// Emit a unique, non-sensitive witness inside the captured window and check the per-test
/// subscriber caught it. Create and refusal paths also emit their own product witnesses; this
/// brackets the paths that succeed silently (carrier cancellation accepted, portal cancellation)
/// so the absence assertions below are provably scoped to a run where those paths executed.
fn scenario_witness(logs: &Captured, name: &str, token: &str) {
    let marker = format!("p14h-log-witness-{name}-{token}");
    tracing::info!(marker = %marker, "label log privacy scenario");
    assert!(
        logs.text().contains(&marker),
        "the per-test subscriber must capture its own witness {marker}"
    );
}

/// Synthetic recipient PII sent to the carriers by one scenario.
struct SyntheticRecipient {
    first_name: String,
    last_name: String,
    email: String,
    street: String,
    phone: String,
}

impl SyntheticRecipient {
    fn new(token: &str, scenario: &str) -> Self {
        let seed = token.bytes().fold(0_u32, |acc, byte| {
            acc.wrapping_mul(31).wrapping_add(u32::from(byte))
        });
        Self {
            first_name: format!("Prenom-{scenario}-{token}"),
            last_name: format!("Nom-{scenario}-{token}"),
            email: format!("destinataire-{scenario}-{token}@example.test"),
            // A leading letter avoids the Mondial Relay house-number split, so the full synthetic
            // marker stays contiguous in the outgoing address.
            street: format!("rue {scenario} {token}"),
            phone: format!("+336{:08}", seed % 100_000_000),
        }
    }

    fn sensitive_values(&self) -> [&str; 5] {
        [
            &self.first_name,
            &self.last_name,
            &self.email,
            &self.street,
            &self.phone,
        ]
    }
}

/// Replace the checkout PII of the order and its shipment by this scenario's synthetic markers
/// before the label runs, so a leaked value is attributable to this scenario alone.
async fn stamp_recipient_markers(
    shop: &Shop,
    order_id: Uuid,
    shipment_id: Uuid,
    recipient: &SyntheticRecipient,
) {
    let address = Address {
        first_name: recipient.first_name.clone(),
        last_name: recipient.last_name.clone(),
        company: None,
        street_line1: recipient.street.clone(),
        street_line2: None,
        city: "Paris".to_owned(),
        region: None,
        postcode: "75001".to_owned(),
        country_code: "FR".to_owned(),
        phone: Some(recipient.phone.clone()),
    };
    let snapshot = serde_json::to_value(&address).unwrap();
    sqlx::query("UPDATE shipments SET shipping_address_snapshot = $2 WHERE id = $1")
        .bind(shipment_id)
        .bind(&snapshot)
        .execute(&shop.owner)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE orders
            SET customer_email = $2,
                customer_first_name = $3,
                customer_last_name = $4,
                billing_address_snapshot = $5,
                shipping_address_snapshot = $5
          WHERE id = $1",
    )
    .bind(order_id)
    .bind(&recipient.email)
    .bind(&recipient.first_name)
    .bind(&recipient.last_name)
    .bind(&snapshot)
    .execute(&shop.owner)
    .await
    .unwrap();
}

/// Assert one captured line contains every non-sensitive witness fragment.
#[track_caller]
fn assert_log_witness(logs: &str, needles: &[&str]) {
    assert!(
        logs.lines()
            .any(|line| needles.iter().all(|needle| line.contains(needle))),
        "missing non-sensitive log witness {needles:?} in captured logs:\n{logs}"
    );
}

/// Prove the synthetic recipient markers really left the product towards the carrier, so their
/// absence from the logs is not vacuous.
#[track_caller]
fn assert_request_carries_recipient(request: &str, recipient: &SyntheticRecipient) {
    for value in recipient.sensitive_values() {
        assert!(
            request.contains(value),
            "synthetic recipient marker {value:?} must reach the carrier request:\n{request}"
        );
    }
}

fn label_in_view(shipments: &Value, label_id: Uuid) -> &Value {
    shipments["items"][0]["labels"]
        .as_array()
        .expect("labels array")
        .iter()
        .find(|label| label["id"] == json!(label_id))
        .expect("requested label in the shipment view")
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn label_logs_never_contain_personal_data_or_credentials(owner: PgPool) {
    // Per-test capture: `set_default` installs a thread-local subscriber on the current-thread
    // `#[sqlx::test]` runtime. No process-global subscriber is installed and no buffer is shared,
    // so this test passes alone or in parallel with the rest of the binary without contamination.
    let (logs, _guard) = capture_logs();
    let shop = Shop::open(&owner).await;
    let token = unique_scenario_token();

    // ---- Mondial Relay: creation success, carrier-mode refusal, portal cancellation ----
    let mr_ok_recipient = SyntheticRecipient::new(&token, "mr-ok");
    let (mr_ok_order, mr_ok_shipment) = shop.paid_order("mondial_relay", "relay", None).await;
    stamp_recipient_markers(&shop, mr_ok_order, mr_ok_shipment, &mr_ok_recipient).await;
    let requested = shop.request_label(mr_ok_shipment, 1_000, true).await;
    assert_eq!(
        requested.status,
        StatusCode::CREATED,
        "{:?}",
        requested.body
    );
    let mr_ok_label: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(mr_ok_label).await.unwrap();
    let downloaded = shop.download_label(mr_ok_label, true).await;
    assert_eq!(downloaded.status, StatusCode::OK, "{:?}", downloaded.body);
    let view = shop.order_shipments(mr_ok_order, true).await;
    assert_eq!(
        label_in_view(&view, mr_ok_label)["status"],
        json!("created")
    );
    let mr_ok_version = label_in_view(&view, mr_ok_label)["attempt_version"]
        .as_str()
        .expect("label attempt version")
        .to_owned();
    let sent = shop.mr.last_shipment_body();
    assert_request_carries_recipient(&sent, &mr_ok_recipient);
    assert!(sent.contains(MR_LOGIN) && sent.contains(MR_PASSWORD) && sent.contains(MR_CUSTOMER));

    // Mondial Relay has no carrier cancellation service: carrier mode is refused, portal succeeds.
    let refused = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{mr_ok_label}/void"),
            Some(&shop.admin),
            Some(json!({ "mode": "carrier", "confirm": true, "attempt_version": mr_ok_version })),
        )
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    assert_eq!(
        refused.body["type"],
        json!("urn:gelyan:error:label_cancel_unsupported")
    );
    scenario_witness(&logs, "mr-cancel-refused", &token);

    let mr_void_reason = format!("portal-{token}");
    let voided = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{mr_ok_label}/void"),
            Some(&shop.admin),
            Some(json!({
                "mode": "portal",
                "confirm": true,
                "reason": mr_void_reason,
                "attempt_version": mr_ok_version
            })),
        )
        .await;
    assert_eq!(voided.status, StatusCode::OK, "{:?}", voided.body);
    assert_eq!(voided.body["status"], json!("voided"));
    let view = shop.order_shipments(mr_ok_order, true).await;
    assert_eq!(label_in_view(&view, mr_ok_label)["status"], json!("voided"));
    scenario_witness(&logs, "mr-cancel-ok", &token);

    // ---- Mondial Relay: definite point refusal, then credentials refusal ----
    let mr_refused_recipient = SyntheticRecipient::new(&token, "mr-refused");
    let (mr_refused_order, mr_refused_shipment) =
        shop.paid_order("mondial_relay", "relay", None).await;
    stamp_recipient_markers(
        &shop,
        mr_refused_order,
        mr_refused_shipment,
        &mr_refused_recipient,
    )
    .await;
    shop.mr.set_mode(MrMode::RefusePoint);
    let first = shop.request_label(mr_refused_shipment, 1_000, true).await;
    assert_eq!(first.status, StatusCode::CREATED, "{:?}", first.body);
    let mr_point_label: Uuid = serde_json::from_value(first.body["id"].clone()).unwrap();
    shop.process_label_job(mr_point_label).await.unwrap();
    let view = shop.order_shipments(mr_refused_order, true).await;
    let label = label_in_view(&view, mr_point_label);
    assert_eq!(label["status"], json!("failed"));
    assert_eq!(label["failure_category"], json!("pickup_point_closed"));
    let sent = shop.mr.last_shipment_body();
    assert_request_carries_recipient(&sent, &mr_refused_recipient);
    scenario_witness(&logs, "mr-refused-point", &token);

    shop.mr.set_mode(MrMode::InvalidCredentials);
    let second = shop.request_label(mr_refused_shipment, 1_000, true).await;
    assert_eq!(second.status, StatusCode::CREATED, "{:?}", second.body);
    let mr_credentials_label: Uuid = serde_json::from_value(second.body["id"].clone()).unwrap();
    shop.process_label_job(mr_credentials_label).await.unwrap();
    let view = shop.order_shipments(mr_refused_order, true).await;
    let label = label_in_view(&view, mr_credentials_label);
    assert_eq!(label["status"], json!("failed"));
    assert_eq!(label["failure_category"], json!("credentials_refused"));
    let sent = shop.mr.last_shipment_body();
    assert_request_carries_recipient(&sent, &mr_refused_recipient);
    scenario_witness(&logs, "mr-refused-credentials", &token);

    // ---- Chronopost: creation success, cancellation refusals, cancellation success ----
    let chr_ok_recipient = SyntheticRecipient::new(&token, "chr-ok");
    let (chr_ok_order, chr_ok_shipment) = shop.paid_order("chronopost", "pickup", None).await;
    stamp_recipient_markers(&shop, chr_ok_order, chr_ok_shipment, &chr_ok_recipient).await;
    let requested = shop.request_label(chr_ok_shipment, 1_000, true).await;
    assert_eq!(
        requested.status,
        StatusCode::CREATED,
        "{:?}",
        requested.body
    );
    let chr_ok_label: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(chr_ok_label).await.unwrap();
    let view = shop.order_shipments(chr_ok_order, true).await;
    let label = label_in_view(&view, chr_ok_label);
    assert_eq!(label["status"], json!("created"));
    let parcel = label["parcel_number"].as_str().unwrap().to_owned();
    let chr_ok_version = label["attempt_version"]
        .as_str()
        .expect("label attempt version")
        .to_owned();
    let sent = shop.chr.last_shipping_body();
    assert_request_carries_recipient(&sent, &chr_ok_recipient);
    assert!(sent.contains(CHR_ACCOUNT) && sent.contains(CHR_PASSWORD));

    shop.chr.set_cancel_mode(ChrCancelMode::Refused);
    let refused = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{chr_ok_label}/void"),
            Some(&shop.admin),
            Some(json!({ "mode": "carrier", "confirm": true, "attempt_version": chr_ok_version })),
        )
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    assert_eq!(
        refused.body["type"],
        json!("urn:gelyan:error:label_cancel_refused")
    );
    let cancel_body = shop.chr.last_cancel_body();
    assert!(
        cancel_body.contains(CHR_ACCOUNT)
            && cancel_body.contains(CHR_PASSWORD)
            && cancel_body.contains(&parcel)
    );
    let view = shop.order_shipments(chr_ok_order, true).await;
    assert_eq!(
        label_in_view(&view, chr_ok_label)["status"],
        json!("created")
    );
    scenario_witness(&logs, "chr-cancel-refused", &token);

    shop.chr.set_cancel_mode(ChrCancelMode::InvalidCredentials);
    let refused_credentials = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{chr_ok_label}/void"),
            Some(&shop.admin),
            Some(json!({ "mode": "carrier", "confirm": true, "attempt_version": chr_ok_version })),
        )
        .await;
    assert_eq!(
        refused_credentials.status,
        StatusCode::CONFLICT,
        "{:?}",
        refused_credentials.body
    );
    assert_eq!(
        refused_credentials.body["type"],
        json!("urn:gelyan:error:label_cancel_refused")
    );
    scenario_witness(&logs, "chr-cancel-refused-credentials", &token);

    shop.chr.set_cancel_mode(ChrCancelMode::Success);
    let chr_void_reason = format!("chr-void-{token}");
    let voided = shop
        .send(
            Method::POST,
            &format!("/api/admin/v1/shipment-labels/{chr_ok_label}/void"),
            Some(&shop.admin),
            Some(json!({
                "mode": "carrier",
                "confirm": true,
                "reason": chr_void_reason,
                "attempt_version": chr_ok_version
            })),
        )
        .await;
    assert_eq!(voided.status, StatusCode::OK, "{:?}", voided.body);
    assert_eq!(voided.body["status"], json!("voided"));
    assert_eq!(shop.chr.cancel_calls(), 3);
    let view = shop.order_shipments(chr_ok_order, true).await;
    assert_eq!(
        label_in_view(&view, chr_ok_label)["status"],
        json!("voided")
    );
    scenario_witness(&logs, "chr-cancel-ok", &token);

    // ---- Chronopost: business refusal, then credentials refusal ----
    let chr_refused_recipient = SyntheticRecipient::new(&token, "chr-refused");
    let (chr_refused_order, chr_refused_shipment) =
        shop.paid_order("chronopost", "pickup", None).await;
    stamp_recipient_markers(
        &shop,
        chr_refused_order,
        chr_refused_shipment,
        &chr_refused_recipient,
    )
    .await;
    shop.chr.set_mode(ChrMode::Refuse);
    let first = shop.request_label(chr_refused_shipment, 1_000, true).await;
    assert_eq!(first.status, StatusCode::CREATED, "{:?}", first.body);
    let chr_refused_label: Uuid = serde_json::from_value(first.body["id"].clone()).unwrap();
    shop.process_label_job(chr_refused_label).await.unwrap();
    let view = shop.order_shipments(chr_refused_order, true).await;
    let label = label_in_view(&view, chr_refused_label);
    assert_eq!(label["status"], json!("failed"));
    assert_eq!(label["failure_category"], json!("carrier_refused"));
    let sent = shop.chr.last_shipping_body();
    assert_request_carries_recipient(&sent, &chr_refused_recipient);
    scenario_witness(&logs, "chr-refused-business", &token);

    shop.chr.set_mode(ChrMode::InvalidCredentials);
    let second = shop.request_label(chr_refused_shipment, 1_000, true).await;
    assert_eq!(second.status, StatusCode::CREATED, "{:?}", second.body);
    let chr_credentials_label: Uuid = serde_json::from_value(second.body["id"].clone()).unwrap();
    shop.process_label_job(chr_credentials_label).await.unwrap();
    let view = shop.order_shipments(chr_refused_order, true).await;
    let label = label_in_view(&view, chr_credentials_label);
    assert_eq!(label["status"], json!("failed"));
    assert_eq!(label["failure_category"], json!("credentials_refused"));
    let sent = shop.chr.last_shipping_body();
    assert_request_carries_recipient(&sent, &chr_refused_recipient);
    assert!(sent.contains(CHR_ACCOUNT) && sent.contains(CHR_PASSWORD));
    scenario_witness(&logs, "chr-refused-credentials", &token);

    // ---- Witnesses: every exercised path logged non-sensitive proof of its execution ----
    let text = logs.text();

    let mr_ok_field = format!("label_id={mr_ok_label}");
    assert_log_witness(
        &text,
        &[
            "calling carrier to create shipment label",
            &mr_ok_field,
            "carrier=mondial_relay",
        ],
    );

    let mr_point_field = format!("label_id={mr_point_label}");
    assert_log_witness(
        &text,
        &[
            "carrier refused the label",
            &mr_point_field,
            "carrier=mondial_relay",
            "pickup_point_closed",
            "changed=1",
        ],
    );

    let mr_credentials_field = format!("label_id={mr_credentials_label}");
    assert_log_witness(
        &text,
        &[
            "carrier refused the label",
            &mr_credentials_field,
            "carrier=mondial_relay",
            "credentials_refused",
            "changed=1",
        ],
    );

    let chr_ok_field = format!("label_id={chr_ok_label}");
    assert_log_witness(
        &text,
        &[
            "calling carrier to create shipment label",
            &chr_ok_field,
            "carrier=chronopost",
        ],
    );
    assert_log_witness(
        &text,
        &[
            "carrier refused label cancellation",
            &chr_ok_field,
            "carrier=chronopost",
            "carrier_refused",
        ],
    );
    assert_log_witness(&text, &["chronopost cancellation refused", "error_code=9"]);
    assert_log_witness(
        &text,
        &[
            "carrier refused label cancellation",
            &chr_ok_field,
            "carrier=chronopost",
            "credentials_refused",
        ],
    );
    assert_log_witness(&text, &["chronopost cancellation refused", "error_code=1"]);

    let chr_refused_field = format!("label_id={chr_refused_label}");
    assert_log_witness(
        &text,
        &[
            "carrier refused the label",
            &chr_refused_field,
            "carrier=chronopost",
            "carrier_refused",
            "changed=1",
        ],
    );
    assert_log_witness(
        &text,
        &["chronopost shipping request refused", "error_code=5"],
    );

    let chr_credentials_field = format!("label_id={chr_credentials_label}");
    assert_log_witness(
        &text,
        &[
            "carrier refused the label",
            &chr_credentials_field,
            "carrier=chronopost",
            "credentials_refused",
            "changed=1",
        ],
    );

    // ---- Secrets: credentials, recipient PII, carrier texts and operator notes stay out ----
    let mut secrets: Vec<String> = vec![
        MR_LOGIN.to_owned(),
        MR_PASSWORD.to_owned(),
        MR_CUSTOMER.to_owned(),
        CHR_ACCOUNT.to_owned(),
        CHR_PASSWORD.to_owned(),
        // Checkout PII placed before the synthetic markers replace it.
        "Camille".to_owned(),
        "Laurent".to_owned(),
        "relais@example.test".to_owned(),
        "+33612345678".to_owned(),
        "06 12 34 56 78".to_owned(),
        // Raw carrier refusal texts, never a log field.
        "Location not allowed".to_owned(),
        "Invalid user".to_owned(),
        "Demande refusee".to_owned(),
        "mot de passe invalide".to_owned(),
        "colis deja pris en charge".to_owned(),
        "compte inconnu".to_owned(),
        // Free operator notes stored on the void audit trail.
        mr_void_reason.clone(),
        chr_void_reason.clone(),
    ];
    for recipient in [
        &mr_ok_recipient,
        &mr_refused_recipient,
        &chr_ok_recipient,
        &chr_refused_recipient,
    ] {
        secrets.extend(recipient.sensitive_values().into_iter().map(str::to_owned));
    }
    for secret in &secrets {
        assert!(
            !text.contains(secret.as_str()),
            "label logs must not contain {secret:?}:\n{text}"
        );
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn demo_mode_generates_a_synthetic_label_without_any_network_call(owner: PgPool) {
    let shop = Shop::open_with(
        &owner,
        ShopOptions {
            demo_synthetic: true,
            ..ShopOptions::default()
        },
    )
    .await;
    let (order_id, shipment_id) = shop.paid_order("mondial_relay", "relay", None).await;
    let view = shop.order_shipments(order_id, true).await;
    let capability = &view["items"][0]["label_capability"];
    assert_eq!(capability["ready"], json!(true));
    assert_eq!(capability["status"], json!("demo"));
    assert_eq!(capability["demo"], json!(true));
    assert_eq!(capability["can_generate"], json!(true));
    let requested = shop.request_label(shipment_id, 1_000, true).await;
    assert_eq!(
        requested.status,
        StatusCode::CREATED,
        "{:?}",
        requested.body
    );
    let label_id: Uuid = serde_json::from_value(requested.body["id"].clone()).unwrap();
    shop.process_label_job(label_id).await.unwrap();
    let view = shop.order_shipments(order_id, true).await;
    let label = label_from_shipments(&view);
    assert_eq!(label["status"], json!("created"));
    let parcel = label["parcel_number"].as_str().unwrap();
    assert!(parcel.starts_with("DEMO-"), "{parcel}");
    let file = shop.download_label(label_id, true).await;
    assert_eq!(file.status, StatusCode::OK, "{:?}", file.body);
    assert!(file.bytes.starts_with(b"%PDF-"));
    assert_eq!(shop.mr.label_calls(), 0);
    assert_eq!(shop.mr.pdf_calls(), 0);
    assert_eq!(shop.chr.label_calls(), 0);
}
