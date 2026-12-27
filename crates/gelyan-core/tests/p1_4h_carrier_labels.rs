//! Sprint P1.4h — carrier labels from the Admin: SQL invariants, state machine, crash recovery,
//! concurrency, retention and erasure (R5b–R5d at the core level).
//!
//! The carrier call is a deterministic test double: it records each call, can refuse, fail before
//! sending, fail after a possible send, or block so the test can abort the worker task and inject
//! a crash between the call and the result save.

use std::collections::{HashMap, HashSet, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use async_trait::async_trait;
use gelyan_core::accounts::AccountTokenKey;
use gelyan_core::media::LOCAL_LABEL_TEMP_STALE_AFTER_SECS;
use gelyan_core::orders::{CheckoutAccount, PlaceOrderPickupOptions};
use gelyan_core::pickup::PickupRecipientInput;
use gelyan_core::privacy::disposal::{JournalEntry, replay_journal};
use gelyan_core::privacy::handling::{self, Handler};
use gelyan_core::shipment_labels::{
    LABEL_CLEANUP_RETRY_MAX_SECS, LabelHandlerTestHooks, MAX_LABEL_PDF_BYTES,
};
use gelyan_core::{
    AsyncJobHandler, AsyncWorker, ClaimedAsyncJob, ConfirmBankTransferInput, CreateAdminInput,
    CreateShipmentInput, JOB_TYPE_SHIPPING_CREATE_LABEL, LABEL_ATTEMPT_TIMEOUT_SECS,
    LABEL_RETENTION_DAYS, LabelCarriers, LabelVoidMode, LocalMediaStorage, PlaceOrderInput,
    ShipmentItemInput, ShipmentLabelJobHandler, WorkerConfig, add_cart_item_with_services,
    carrier_reference_for_label, confirm_bank_transfer, create_admin_user, create_shipment,
    download_shipment_label, erase_label_files_for_request, get_shipment_label,
    install_test_catalog, list_shipment_labels, place_order_for_storefront_with_pickup,
    purge_due_label_files, recover_label_attempts, request_labels_for_orders,
    request_shipment_label, retry_shipment_label, select_cart_shipping_method_with_pickup,
    suggested_label_weight_grams, void_shipment_label,
};
use gelyan_ext::{
    LabelError, LabelFailureReason, LabelFormat, LabelParty, LabelReadiness, LabelReadinessStatus,
    LabelRequest, LabelResult, LabelSettings, MediaStorage, OpeningDay, OpeningSlot, PickupPoint,
    PickupPointKind, PickupPointSearch, ShippingCarrier, ShippingRateQuote, ShippingRateRequest,
};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{Address, GelyanError, Money};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use time::macros::{datetime, time};
use time::{Duration, OffsetDateTime};
use tokio::sync::{Notify, mpsc};
use uuid::Uuid;

const POINT: &str = "000101";

fn valid_pdf(tag: &str) -> Vec<u8> {
    format!("%PDF-1.4\n1 0 obj << /Type /Catalog >> endobj\n% {tag}\n%%EOF\n").into_bytes()
}

async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(10)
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

async fn connect_as_privacy(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_privacy").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(connect_options)
        .await
        .expect("failed to build gelyan_privacy pool")
}

async fn create_test_admin(pool: &PgPool, role: &str) -> Uuid {
    create_admin_user(
        pool,
        &CreateAdminInput {
            email: format!("label-admin-{}@example.test", Uuid::now_v7()),
            password: "StrongPassword123!".to_owned(),
            first_name: "Label".to_owned(),
            last_name: "Admin".to_owned(),
            role_code: role.to_owned(),
        },
    )
    .await
    .expect("create admin")
    .id
}

#[derive(Default)]
struct MemoryStorage {
    files: Mutex<HashMap<String, Vec<u8>>>,
    fail_delete: AtomicBool,
    fail_delete_keys: Mutex<HashSet<String>>,
    fail_put_contains: Mutex<Option<String>>,
    delete_gates: Mutex<VecDeque<StorageGate>>,
}

struct StorageGate {
    entered_tx: mpsc::UnboundedSender<()>,
    release_rx: mpsc::UnboundedReceiver<()>,
}

struct StorageGateHandle {
    entered: mpsc::UnboundedReceiver<()>,
    release: mpsc::UnboundedSender<()>,
}

impl StorageGateHandle {
    async fn wait_entered(&mut self) {
        tokio::time::timeout(std::time::Duration::from_secs(5), self.entered.recv())
            .await
            .expect("storage delete was entered")
            .expect("gate signal");
    }

    fn release(&mut self) {
        let _ = self.release.send(());
    }
}

#[async_trait]
impl MediaStorage for MemoryStorage {
    async fn put(&self, key: &str, bytes: Vec<u8>, _mime: &str) -> Result<(), GelyanError> {
        if self
            .fail_put_contains
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(|needle| key.contains(needle))
        {
            return Err(GelyanError::ServiceUnavailableCode {
                code: "label_storage_unavailable".to_owned(),
                message: "simulated put failure".to_owned(),
            });
        }
        self.files.lock().unwrap().insert(key.to_owned(), bytes);
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, GelyanError> {
        Ok(self.files.lock().unwrap().get(key).cloned())
    }

    async fn metadata(&self, key: &str) -> Result<Option<u64>, GelyanError> {
        Ok(self
            .files
            .lock()
            .unwrap()
            .get(key)
            .map(|bytes| u64::try_from(bytes.len()).unwrap_or(u64::MAX)))
    }

    async fn open(
        &self,
        key: &str,
    ) -> Result<Option<Box<dyn tokio::io::AsyncRead + Send + Unpin>>, GelyanError> {
        Ok(self.files.lock().unwrap().get(key).cloned().map(|bytes| {
            Box::new(std::io::Cursor::new(bytes)) as Box<dyn tokio::io::AsyncRead + Send + Unpin>
        }))
    }

    async fn delete(&self, key: &str) -> Result<(), GelyanError> {
        let gate = self.delete_gates.lock().unwrap().pop_front();
        if let Some(mut gate) = gate {
            let _ = gate.entered_tx.send(());
            let _ = gate.release_rx.recv().await;
        }
        if self.fail_delete.load(Ordering::SeqCst)
            || self.fail_delete_keys.lock().unwrap().contains(key)
        {
            return Err(GelyanError::ServiceUnavailableCode {
                code: "label_storage_unavailable".to_owned(),
                message: "simulated deletion failure".to_owned(),
            });
        }
        self.files.lock().unwrap().remove(key);
        Ok(())
    }
}

impl MemoryStorage {
    fn contains(&self, key: &str) -> bool {
        self.files.lock().unwrap().contains_key(key)
    }

    fn tamper(&self, key: &str, bytes: &[u8]) {
        self.files
            .lock()
            .unwrap()
            .insert(key.to_owned(), bytes.to_vec());
    }

    fn set_delete_failure(&self, fail: bool) {
        self.fail_delete.store(fail, Ordering::SeqCst);
    }

    fn set_delete_failures_for_keys(&self, keys: impl IntoIterator<Item = String>) {
        *self.fail_delete_keys.lock().unwrap() = keys.into_iter().collect();
    }

    fn set_fail_put_containing(&self, needle: Option<&str>) {
        *self.fail_put_contains.lock().unwrap() = needle.map(str::to_owned);
    }

    fn gate_next_delete(&self) -> StorageGateHandle {
        let (entered_tx, entered) = mpsc::unbounded_channel();
        let (release, release_rx) = mpsc::unbounded_channel();
        self.delete_gates.lock().unwrap().push_back(StorageGate {
            entered_tx,
            release_rx,
        });
        StorageGateHandle { entered, release }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LabelBehaviour {
    Success,
    Rejected(LabelFailureReason),
    Misconfigured(LabelFailureReason),
    BeforeSend,
    Uncertain(LabelFailureReason),
    Blocking,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CancelBehaviour {
    Success,
    Refused,
    Uncertain,
}

#[derive(Clone, Copy)]
enum CallOutcome {
    Success,
    Uncertain(LabelFailureReason),
}

struct CallGate {
    entered_tx: mpsc::UnboundedSender<()>,
    release_rx: mpsc::UnboundedReceiver<CallOutcome>,
}

struct CallGateHandle {
    entered: mpsc::UnboundedReceiver<()>,
    release: mpsc::UnboundedSender<CallOutcome>,
}

impl CallGateHandle {
    async fn wait_entered(&mut self) {
        tokio::time::timeout(std::time::Duration::from_secs(5), self.entered.recv())
            .await
            .expect("carrier call was entered")
            .expect("gate signal");
    }

    fn release(&self, outcome: CallOutcome) {
        let _ = self.release.send(outcome);
    }
}

struct CarrierControl {
    label: LabelBehaviour,
    cancel: CancelBehaviour,
    calls: usize,
    cancel_calls: usize,
    last_request: Option<LabelRequest>,
    block_tx: Option<mpsc::UnboundedSender<()>>,
    gates: VecDeque<CallGate>,
    readiness: LabelReadinessStatus,
    format: LabelFormat,
    sender_complete: bool,
    supports_cancellation: bool,
    parcel_prefix: String,
}

struct TestCarrier {
    code: &'static str,
    method: &'static str,
    price_cents: i64,
    control: Arc<Mutex<CarrierControl>>,
    calls: Arc<AtomicUsize>,
    pdf: Arc<Mutex<Vec<u8>>>,
}

impl TestCarrier {
    fn new(code: &'static str, method: &'static str, price_cents: i64) -> Arc<Self> {
        let prefix = if code == "chronopost" { "XR" } else { "MR" };
        Arc::new(Self {
            code,
            method,
            price_cents,
            control: Arc::new(Mutex::new(CarrierControl {
                label: LabelBehaviour::Success,
                cancel: CancelBehaviour::Success,
                calls: 0,
                cancel_calls: 0,
                last_request: None,
                block_tx: None,
                gates: VecDeque::new(),
                readiness: LabelReadinessStatus::Ready,
                format: LabelFormat::A4,
                sender_complete: true,
                supports_cancellation: code == "chronopost",
                parcel_prefix: prefix.to_owned(),
            })),
            calls: Arc::new(AtomicUsize::new(0)),
            pdf: Arc::new(Mutex::new(valid_pdf(code))),
        })
    }

    fn set_label(&self, label: LabelBehaviour) {
        self.control.lock().unwrap().label = label;
    }

    fn set_cancel(&self, cancel: CancelBehaviour) {
        self.control.lock().unwrap().cancel = cancel;
    }

    fn set_readiness(&self, status: LabelReadinessStatus) {
        self.control.lock().unwrap().readiness = status;
    }

    fn block_with(&self) -> mpsc::UnboundedReceiver<()> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut control = self.control.lock().unwrap();
        control.block_tx = Some(tx);
        control.label = LabelBehaviour::Blocking;
        rx
    }

    fn gate_next_call(&self) -> CallGateHandle {
        let (entered_tx, entered) = mpsc::unbounded_channel();
        let (release, release_rx) = mpsc::unbounded_channel();
        self.control.lock().unwrap().gates.push_back(CallGate {
            entered_tx,
            release_rx,
        });
        CallGateHandle { entered, release }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn cancel_calls(&self) -> usize {
        self.control.lock().unwrap().cancel_calls
    }

    fn last_request(&self) -> Option<LabelRequest> {
        self.control.lock().unwrap().last_request.clone()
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

#[async_trait]
impl ShippingCarrier for TestCarrier {
    fn code(&self) -> &'static str {
        self.code
    }

    fn title(&self) -> &'static str {
        if self.code == "chronopost" {
            "Chronopost Pickup"
        } else {
            "Point Relais Mondial Relay"
        }
    }

    fn supports_pickup_points(&self) -> bool {
        true
    }

    fn method_supports_pickup_points(&self, method_code: &str) -> bool {
        method_code == self.method
    }

    fn supports_labels(&self) -> bool {
        true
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

    async fn label_readiness(&self, _channel_id: Uuid, _store_id: Uuid) -> LabelReadiness {
        let control = self.control.lock().unwrap();
        LabelReadiness {
            status: control.readiness,
            format: Some(control.format),
            product_code_configured: self.code == "chronopost",
            credentials_present: !matches!(
                control.readiness,
                LabelReadinessStatus::MissingCredentials | LabelReadinessStatus::InvalidCredentials
            ),
            sender_configured: control.sender_complete,
        }
    }

    async fn label_settings(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<LabelSettings, LabelError> {
        let control = self.control.lock().unwrap();
        if !control.sender_complete {
            return Err(LabelError::Misconfigured {
                reason: LabelFailureReason::InvalidSender,
            });
        }
        Ok(LabelSettings {
            format: control.format,
            sender: LabelParty {
                first_name: "Kopang".to_owned(),
                last_name: "Expédition".to_owned(),
                company: Some("Kopang SAS".to_owned()),
                street_line1: "4 avenue de l'Entrepôt".to_owned(),
                street_line2: None,
                postcode: "35000".to_owned(),
                city: "Rennes".to_owned(),
                country_code: "FR".to_owned(),
                phone: Some("+33299000000".to_owned()),
                email: Some("expeditions@kopang.test".to_owned()),
            },
        })
    }

    async fn create_label(&self, request: &LabelRequest) -> Result<LabelResult, LabelError> {
        let call_number = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        let (gate, behaviour, block_tx, prefix) = {
            let mut control = self.control.lock().unwrap();
            control.calls = call_number;
            control.last_request = Some(request.clone());
            (
                control.gates.pop_front(),
                control.label,
                control.block_tx.clone(),
                control.parcel_prefix.clone(),
            )
        };
        if let Some(mut gate) = gate {
            let _ = gate.entered_tx.send(());
            let outcome = gate
                .release_rx
                .recv()
                .await
                .unwrap_or(CallOutcome::Uncertain(LabelFailureReason::Interrupted));
            return match outcome {
                CallOutcome::Success => Ok(LabelResult {
                    parcel_number: format!("{prefix}{:08}", 10_000_000 + call_number),
                    pdf: self.pdf.lock().unwrap().clone(),
                    format: request.format,
                    carrier_reference: request.carrier_reference.clone(),
                }),
                CallOutcome::Uncertain(reason) => Err(LabelError::Uncertain { reason }),
            };
        }
        if behaviour == LabelBehaviour::Blocking {
            if let Some(tx) = block_tx {
                let _ = tx.send(());
            }
            return std::future::pending::<Result<LabelResult, LabelError>>().await;
        }
        match behaviour {
            LabelBehaviour::Success => Ok(LabelResult {
                parcel_number: format!("{prefix}{:08}", 10_000_000 + call_number),
                pdf: self.pdf.lock().unwrap().clone(),
                format: request.format,
                carrier_reference: request.carrier_reference.clone(),
            }),
            LabelBehaviour::Rejected(reason) => Err(LabelError::Rejected { reason }),
            LabelBehaviour::Misconfigured(reason) => Err(LabelError::Misconfigured { reason }),
            LabelBehaviour::BeforeSend => Err(LabelError::UnavailableBeforeSend),
            LabelBehaviour::Uncertain(reason) => Err(LabelError::Uncertain { reason }),
            LabelBehaviour::Blocking => Err(LabelError::Uncertain {
                reason: LabelFailureReason::Interrupted,
            }),
        }
    }

    fn supports_label_cancellation(&self) -> bool {
        self.control.lock().unwrap().supports_cancellation
    }

    async fn cancel_label(
        &self,
        _request: &gelyan_ext::CancelLabelRequest,
    ) -> Result<(), LabelError> {
        let behaviour = {
            let mut control = self.control.lock().unwrap();
            control.cancel_calls += 1;
            control.cancel
        };
        match behaviour {
            CancelBehaviour::Success => Ok(()),
            CancelBehaviour::Refused => Err(LabelError::Rejected {
                reason: LabelFailureReason::CarrierRefused,
            }),
            CancelBehaviour::Uncertain => Err(LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            }),
        }
    }

    fn label_tracking_url(&self, parcel_number: &str) -> Option<String> {
        if parcel_number.trim().is_empty() {
            return None;
        }
        if self.code == "chronopost" {
            Some(format!(
                "https://www.chronopost.fr/tracking-no-cms/suivi-page?listeNumerosLT={parcel_number}"
            ))
        } else {
            Some(format!(
                "https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition={parcel_number}"
            ))
        }
    }

    fn label_portal_url(&self) -> Option<&'static str> {
        if self.code == "chronopost" {
            Some("https://www.chronopost.fr/")
        } else {
            Some("https://connect.mondialrelay.com")
        }
    }
}

struct Shop {
    app: PgPool,
    migrator: PgPool,
    carrier: Arc<TestCarrier>,
    string_carriers: Vec<Arc<dyn ShippingCarrier>>,
    labels: LabelCarriers,
    admin_id: Uuid,
    product_id: Uuid,
}

impl Shop {
    async fn open(migrator: &PgPool, code: &'static str, method: &'static str) -> Self {
        let app = connect_as_gelyan_app(migrator).await;
        install_test_catalog(&app).await.expect("install demo");
        Self::finish(app, migrator, code, method).await
    }

    /// Open a second carrier view of an already seeded database (same test database).
    async fn open_reusing_demo(
        migrator: &PgPool,
        code: &'static str,
        method: &'static str,
    ) -> Self {
        let app = connect_as_gelyan_app(migrator).await;
        Self::finish(app, migrator, code, method).await
    }

    async fn finish(
        app: PgPool,
        migrator: &PgPool,
        code: &'static str,
        method: &'static str,
    ) -> Self {
        let admin_id = create_test_admin(migrator, "super_admin").await;
        let product_id: Uuid = sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
            .bind(gelyan_core::DEMO_PRODUCT_SKU)
            .fetch_one(&app)
            .await
            .unwrap();
        let carrier = TestCarrier::new(code, method, 490);
        let string_carriers: Vec<Arc<dyn ShippingCarrier>> = vec![carrier.clone()];
        let labels = LabelCarriers::from_carriers(vec![carrier.clone()]);
        Self {
            app,
            migrator: migrator.clone(),
            carrier,
            string_carriers,
            labels,
            admin_id,
            product_id,
        }
    }

    /// Place a paid pickup order (one physical item), confirm the bank transfer and create one
    /// draft shipment (`status = 'created'`).
    async fn paid_order_with_shipment(&self) -> (Uuid, Uuid) {
        let token = add_cart_item_with_services(
            &self.app,
            None,
            None,
            self.product_id,
            Decimal::ONE,
            json!({}),
            &self.string_carriers,
            &[],
        )
        .await
        .unwrap()
        .cart_token
        .unwrap();
        let selected = select_cart_shipping_method_with_pickup(
            &self.app,
            &token,
            self.carrier.code,
            self.carrier.method,
            Some(POINT),
            Some("FR"),
            Some(T0),
            &self.string_carriers,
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
            &self.app,
            &PlaceOrderInput {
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
            &self.string_carriers,
            None,
            &[],
            &CheckoutAccount {
                customer_id: None,
                tracking_key: Some(AccountTokenKey::new([9; 32])),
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
        let detail = gelyan_core::get_admin_order_detail(&self.app, placed.order_id)
            .await
            .unwrap();
        confirm_bank_transfer(
            &self.app,
            placed.order_id,
            &ConfirmBankTransferInput {
                received_amount: detail.grand_total,
                bank_reference: Some(format!("VIR-{}", placed.order_number)),
                received_at: Some(T0),
                comment: None,
                admin_id: Some(self.admin_id),
            },
        )
        .await
        .unwrap();
        let shipment = create_shipment(
            &self.app,
            placed.order_id,
            &CreateShipmentInput {
                items: Some(vec![ShipmentItemInput {
                    order_item_id: detail.items[0].id,
                    qty: Decimal::ONE,
                }]),
                source_code: Some("default".to_owned()),
                carrier_code: None,
                method_code: None,
                mark_as_shipped: false,
                tracks: vec![],
                comment: None,
                actor_admin_id: Some(self.admin_id),
                actor_name: Some("Label Admin".to_owned()),
            },
        )
        .await
        .unwrap();
        (placed.order_id, shipment.id)
    }

    async fn request_label(
        &self,
        shipment_id: Uuid,
        weight: i64,
    ) -> gelyan_core::ShipmentLabelRecord {
        request_shipment_label(
            &self.app,
            &self.labels,
            shipment_id,
            weight,
            self.admin_id,
            Some("Label Admin"),
        )
        .await
        .expect("request label")
    }

    async fn claim_label_job(&self) -> ClaimedAsyncJob {
        // The default queue also carries e-mail jobs; claim the next label job specifically,
        // with the same lease rules as `claim_next_job`.
        let row = sqlx::query(
            "WITH next_job AS (
                 SELECT id FROM async_jobs
                  WHERE queue = 'default'
                    AND job_type = 'shipping.create_label'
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
        .fetch_one(&self.app)
        .await
        .expect("a label job");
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

    fn handler(&self, storage: Arc<MemoryStorage>) -> ShipmentLabelJobHandler {
        ShipmentLabelJobHandler::new(self.app.clone(), self.labels.clone(), storage)
    }
}

const T0: OffsetDateTime = datetime!(2026-07-01 10:00 UTC);

async fn run_handler(
    shop: &Shop,
    storage: &Arc<MemoryStorage>,
    job: &ClaimedAsyncJob,
) -> Result<(), GelyanError> {
    shop.handler(storage.clone()).handle(job).await
}

/// Two UUIDv7 values created in the same millisecond share their first 11 hex characters. The
/// carrier reference must still differ: hashing the full id prevents a bulk batch from sending
/// the same `OrderNo`/`shipperRef` for every parcel.
#[test]
fn carrier_references_are_unique_even_for_identical_timestamps() {
    let first = Uuid::parse_str("0190a5e0-0000-7000-8000-000000000001").unwrap();
    let second = Uuid::parse_str("0190a5e0-0000-7000-8000-000000000002").unwrap();
    assert_eq!(
        &first.simple().to_string()[..11],
        &second.simple().to_string()[..11],
        "the fixture must share the UUIDv7 timestamp prefix"
    );
    let first_reference = carrier_reference_for_label(first);
    let second_reference = carrier_reference_for_label(second);
    assert_eq!(first_reference.len(), 15);
    assert!(first_reference.starts_with("LBL-"));
    assert_eq!(
        first_reference,
        carrier_reference_for_label(first),
        "the reference is deterministic"
    );
    assert_ne!(first_reference, second_reference);

    // A burst of real UUIDv7s (almost all sharing the same millisecond) produces distinct
    // references.
    let references: std::collections::HashSet<String> = (0..200)
        .map(|_| carrier_reference_for_label(Uuid::now_v7()))
        .collect();
    assert_eq!(references.len(), 200);
}

#[sqlx::test(migrations = "./migrations")]
async fn carrier_reference_is_unique_in_the_database(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let (_first_order, first_shipment) = shop.paid_order_with_shipment().await;
    let (_second_order, second_shipment) = shop.paid_order_with_shipment().await;
    let reference = carrier_reference_for_label(Uuid::now_v7());
    for (index, shipment_id) in [first_shipment, second_shipment].into_iter().enumerate() {
        let result = sqlx::query(
            "INSERT INTO shipment_labels
                 (id, shipment_id, carrier_code, status, weight_grams, carrier_reference,
                  requested_by_admin_id)
             VALUES (uuidv7(), $1, 'mondial_relay', 'requested', 1000, $2, $3)",
        )
        .bind(shipment_id)
        .bind(&reference)
        .bind(shop.admin_id)
        .execute(&shop.app)
        .await;
        if index == 0 {
            result.expect("first label with the reference");
        } else {
            let err = result.expect_err("second label with the same carrier reference");
            assert!(
                matches!(&err, sqlx::Error::Database(info)
                    if info.code().as_deref() == Some("23505")
                        && info.constraint() == Some("idx_shipment_labels_carrier_reference")),
                "expected the carrier-reference unique index, got {err:?}"
            );
        }
    }
}

// ============================================================================
// Schema invariants
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn schema_invariants_refuse_invalid_labels_and_transitions(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let app = &shop.app;
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    assert_eq!(label.status, gelyan_core::LabelStatus::Requested);
    assert_eq!(label.attempts, 0);
    assert_eq!(label.carrier_reference.len(), 15);
    assert!(label.carrier_reference.starts_with("LBL-"));

    // Weight must be positive and bounded.
    for weight in [0_i64, -1, 30_001] {
        let err =
            request_shipment_label(app, &shop.labels, shipment_id, weight, shop.admin_id, None)
                .await
                .unwrap_err();
        assert!(
            matches!(&err, GelyanError::Validation { code, .. } if code == "validation_failed"),
            "{err:?}"
        );
    }

    // The partial unique index refuses a second active label directly in SQL.
    let err = sqlx::query(
        "INSERT INTO shipment_labels
             (shipment_id, carrier_code, status, weight_grams, carrier_reference, requested_by_admin_id)
         VALUES ($1, 'mondial_relay', 'requested', 1000, 'LBL-DUPLICATE01', $2)",
    )
    .bind(shipment_id)
    .bind(shop.admin_id)
    .execute(app)
    .await
    .unwrap_err();
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("23505")
    );

    // A label cannot be created without parcel number, digest, format and a live key. The
    // attempt starts on a requested label first, then the created-state CHECK refuses the update.
    sqlx::query(
        "UPDATE shipment_labels
            SET attempts = 1, attempt_started_at = now()
          WHERE id = $1",
    )
    .bind(label.id)
    .execute(app)
    .await
    .unwrap();
    let err = sqlx::query(
        "UPDATE shipment_labels
            SET status = 'created', attempt_finished_at = now()
          WHERE id = $1",
    )
    .bind(label.id)
    .execute(app)
    .await
    .unwrap_err();
    assert!(err.to_string().contains("check"), "{err}");

    // Attempt count cannot decrease; weight cannot change after an attempt starts.
    let err = sqlx::query("UPDATE shipment_labels SET attempts = 0 WHERE id = $1")
        .bind(label.id)
        .execute(app)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("attempts cannot decrease") || err.to_string().contains("check")
    );
    let err = sqlx::query("UPDATE shipment_labels SET weight_grams = 2000 WHERE id = $1")
        .bind(label.id)
        .execute(app)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("immutable") || err.to_string().contains("check"));

    // A failed label cannot become created; failed is terminal and releases the active index.
    sqlx::query(
        "UPDATE shipment_labels
            SET status = 'failed', failure_category = 'carrier_refused',
                attempt_finished_at = now()
          WHERE id = $1",
    )
    .bind(label.id)
    .execute(app)
    .await
    .unwrap();
    let err = sqlx::query("UPDATE shipment_labels SET status = 'created' WHERE id = $1")
        .bind(label.id)
        .execute(app)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("immutable") || err.to_string().contains("forbidden"));

    // A new request after the failure is accepted (the partial unique index was released), then
    // moves to uncertain through the same documented steps to test the retry guard.
    let second = shop.request_label(shipment_id, 1_500).await;
    sqlx::query(
        "UPDATE shipment_labels SET attempts = 1, attempt_started_at = now() WHERE id = $1",
    )
    .bind(second.id)
    .execute(app)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE shipment_labels
            SET status = 'uncertain', failure_category = 'carrier_unavailable',
                attempt_finished_at = now()
          WHERE id = $1",
    )
    .bind(second.id)
    .execute(app)
    .await
    .unwrap();
    let uncertain = get_shipment_label(&shop.app, second.id).await.unwrap();
    assert_eq!(uncertain.status, gelyan_core::LabelStatus::Uncertain);

    // Uncertain -> requested without an operator decision is refused in SQL.
    let err = sqlx::query(
        "UPDATE shipment_labels
            SET status = 'requested', failure_category = NULL,
                attempt_started_at = NULL, attempt_finished_at = NULL
          WHERE id = $1",
    )
    .bind(second.id)
    .execute(app)
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("operator")
            || err.to_string().contains("clean pending request")
            || err.to_string().contains("forbidden"),
        "{err}"
    );

    // Retry audit fields cannot be written outside an uncertain -> requested transition.
    let err = sqlx::query(
        "UPDATE shipment_labels SET operator_retry_at = now(), operator_retry_by_admin_id = $2, operator_retry_reason = 'x' WHERE id = $1",
    )
    .bind(second.id)
    .bind(shop.admin_id)
    .execute(app)
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("operator") || err.to_string().contains("retry"),
        "{err}"
    );

    // A secondary attempt cannot be created with only half of the operator audit trail.
    let err = sqlx::query(
        "UPDATE shipment_labels
            SET status = 'requested', failure_category = NULL,
                attempt_started_at = NULL, attempt_finished_at = NULL,
                operator_retry_at = now(), operator_retry_by_admin_id = NULL,
                operator_retry_reason = NULL
          WHERE id = $1",
    )
    .bind(second.id)
    .execute(app)
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("check") || err.to_string().contains("operator"),
        "{err}"
    );

    // DELETE is refused for every role and gelyan_app has no DELETE grant.
    let err = sqlx::query("DELETE FROM shipment_labels WHERE id = $1")
        .bind(second.id)
        .execute(app)
        .await
        .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("permission denied") || msg.contains("cannot be deleted"),
        "{msg}"
    );
    let err = sqlx::query("DELETE FROM shipment_labels WHERE id = $1")
        .bind(second.id)
        .execute(&shop.migrator)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("cannot be deleted"), "{err}");
}

#[sqlx::test(migrations = "./migrations")]
async fn file_deletion_coherence_is_enforced_by_checks(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let key = gelyan_core::label_storage_key(Uuid::now_v7(), shipment_id, label.id, 1);
    sqlx::query(
        "UPDATE shipment_labels SET attempts = 1, attempt_started_at = now() WHERE id = $1",
    )
    .bind(label.id)
    .execute(&shop.app)
    .await
    .unwrap();
    // A created label with a key but no digest is refused.
    let err = sqlx::query(
        "UPDATE shipment_labels
            SET status = 'created', parcel_number = 'MR1', label_storage_key = $2,
                label_format = 'a4', attempt_finished_at = now()
          WHERE id = $1",
    )
    .bind(label.id)
    .bind(&key)
    .execute(&shop.app)
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("check")
            || err.to_string().contains("digest")
            || err.to_string().contains("storage")
            || err.to_string().contains("label_storage_key"),
        "{err}"
    );

    // A file deletion flag with a live key is refused.
    let err = sqlx::query("UPDATE shipment_labels SET file_deleted_at = now() WHERE id = $1")
        .bind(label.id)
        .execute(&shop.app)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("check") || err.to_string().contains("file"),
        "{err}"
    );
}

// ============================================================================
// Request, worker, tracking and download
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn label_request_job_and_download_round_trip(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let (order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let suggested = suggested_label_weight_grams(&shop.app, shipment_id)
        .await
        .unwrap();
    assert_eq!(suggested, 580, "prefilled from the demo product weight");

    let label = shop.request_label(shipment_id, 1_000).await;
    assert_eq!(label.job_status.as_deref(), Some("pending"));
    let job = shop.claim_label_job().await;
    assert_eq!(job.job_type, JOB_TYPE_SHIPPING_CREATE_LABEL);
    assert_eq!(
        job.payload,
        json!({"label_id": label.id, "shipment_id": shipment_id, "generation": 1})
    );
    run_handler(&shop, &storage, &job).await.unwrap();

    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(created.status, gelyan_core::LabelStatus::Created);
    assert_eq!(created.attempts, 1);
    assert!(created.parcel_number.as_deref().unwrap().starts_with("MR"));
    assert_eq!(created.label_format, Some(LabelFormat::A4));
    assert!(created.has_live_file());
    let key = created.label_storage_key.clone().unwrap();
    assert!(key.starts_with(&format!(
        "shipping-labels/{}/{}/{}-a1.pdf",
        created
            .label_storage_key
            .as_deref()
            .unwrap()
            .split('/')
            .nth(1)
            .unwrap(),
        shipment_id,
        label.id
    )));
    assert!(storage.contains(&key));

    // The carrier request carries the frozen recipient, point and format.
    let sent = shop.carrier.last_request().unwrap();
    assert_eq!(sent.label_id, label.id);
    assert_eq!(sent.carrier_reference, label.carrier_reference);
    assert_eq!(sent.weight_grams, 1_000);
    assert_eq!(sent.format, LabelFormat::A4);
    assert_eq!(sent.recipient.first_name, "Camille");
    assert_eq!(sent.recipient.phone.as_deref(), Some("+33612345678"));
    assert_eq!(sent.pickup_point.as_ref().unwrap().point_id, POINT);
    assert_eq!(sent.sender.country_code, "FR");

    // The parcel number is the tracking number, with a trusted URL linked to the label.
    let track = sqlx::query(
        "SELECT carrier_code, tracking_number, tracking_url, source_label_id
           FROM shipment_tracks WHERE shipment_id = $1",
    )
    .bind(shipment_id)
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(track.get::<String, _>("carrier_code"), "mondial_relay");
    assert_eq!(
        track.get::<String, _>("tracking_number"),
        created.parcel_number.clone().unwrap()
    );
    assert_eq!(
        track.get::<Option<Uuid>, _>("source_label_id"),
        Some(label.id)
    );
    assert!(
        track
            .get::<Option<String>, _>("tracking_url")
            .unwrap()
            .starts_with("https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition=")
    );

    // The label is created but the shipment is still not marked shipped: the merchant decides.
    let shipment_status: String = sqlx::query_scalar("SELECT status FROM shipments WHERE id = $1")
        .bind(shipment_id)
        .fetch_one(&shop.app)
        .await
        .unwrap();
    assert_eq!(shipment_status, "created");

    // Download verifies the digest before returning bytes.
    let file = download_shipment_label(&shop.app, storage.as_ref(), label.id)
        .await
        .unwrap();
    assert_eq!(file.bytes, valid_pdf("mondial_relay"));
    assert_eq!(file.sha256, created.label_sha256.clone().unwrap());

    // A tampered file is refused and alerts; no byte is returned.
    storage.tamper(&key, b"%PDF-1.4 tampered");
    let err = download_shipment_label(&shop.app, storage.as_ref(), label.id)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "label_integrity_failed"),
        "{err:?}"
    );
    assert_eq!(shop.carrier.calls(), 1);

    // The order history has an audit line for the request (actor = admin).
    let history: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM order_status_history
          WHERE order_id = $1 AND comment LIKE 'Shipment label % requested%'",
    )
    .bind(order_id)
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(history, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn refused_or_misconfigured_labels_fail_with_a_sanitized_category(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());

    for (behaviour, expected) in [
        (
            LabelBehaviour::Rejected(LabelFailureReason::WeightAboveLimit),
            "weight_above_limit",
        ),
        (
            LabelBehaviour::Rejected(LabelFailureReason::PickupPointClosed),
            "pickup_point_closed",
        ),
        (
            LabelBehaviour::Misconfigured(LabelFailureReason::CredentialsRefused),
            "credentials_refused",
        ),
    ] {
        shop.carrier.set_label(behaviour);
        let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
        let label = shop.request_label(shipment_id, 1_000).await;
        let job = shop.claim_label_job().await;
        run_handler(&shop, &storage, &job).await.unwrap();
        let failed = get_shipment_label(&shop.app, label.id).await.unwrap();
        assert_eq!(failed.status, gelyan_core::LabelStatus::Failed);
        assert_eq!(failed.failure_category.as_deref(), Some(expected));
        assert_eq!(failed.attempts, 1);
        assert!(failed.attempt_finished_at.is_some());
        assert!(failed.parcel_number.is_none());
        assert!(failed.label_storage_key.is_none());
    }

    // The active-label index is released after a definite failure: a new request is accepted.
    let (_order, shipment) = shop.paid_order_with_shipment().await;
    shop.carrier.set_label(LabelBehaviour::Rejected(
        LabelFailureReason::WeightAboveLimit,
    ));
    let failed = shop.request_label(shipment, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    assert_eq!(
        get_shipment_label(&shop.app, failed.id)
            .await
            .unwrap()
            .status,
        gelyan_core::LabelStatus::Failed
    );
    let retry = request_shipment_label(
        &shop.app,
        &shop.labels,
        shipment,
        1_000,
        shop.admin_id,
        None,
    )
    .await
    .unwrap();
    assert_eq!(retry.status, gelyan_core::LabelStatus::Requested);
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
}

#[sqlx::test(migrations = "./migrations")]
async fn before_send_failure_is_retryable_and_never_marks_uncertain(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    shop.carrier.set_label(LabelBehaviour::BeforeSend);
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    let err = run_handler(&shop, &storage, &job).await.unwrap_err();
    assert!(
        matches!(&err, GelyanError::ServiceUnavailableCode { code, .. } if code == "label_carrier_unavailable"),
        "{err:?}"
    );
    let pending = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(pending.status, gelyan_core::LabelStatus::Requested);
    assert!(pending.attempt_started_at.is_none());
    assert!(pending.attempt_finished_at.is_none());
    assert_eq!(pending.attempts, 1);

    // The next worker attempt may call the carrier again and succeeds.
    shop.carrier.set_label(LabelBehaviour::Success);
    run_handler(&shop, &storage, &job).await.unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(created.status, gelyan_core::LabelStatus::Created);
    assert_eq!(created.attempts, 2);
    assert_eq!(shop.carrier.calls(), 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn uncertain_label_is_never_retried_automatically_after_crash_or_lease_loss(
    migrator: PgPool,
) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;

    // Inject a crash after the carrier call: the fake carrier records the call, signals the test
    // and never answers; the test aborts the worker task before the result can be saved.
    let mut blocked = shop.carrier.block_with();
    let handler = shop.handler(storage.clone());
    let job_for_task = job.clone();
    let worker_task = tokio::spawn(async move { handler.handle(&job_for_task).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), blocked.recv())
        .await
        .expect("carrier was called")
        .expect("signal");
    // The carrier call runs outside any SQL transaction: no connection of this test database is
    // left idle in transaction while the carrier is blocked.
    let idle_in_transaction: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_stat_activity
          WHERE datname = current_database()
            AND state LIKE 'idle in transaction%'
            AND pid <> pg_backend_pid()",
    )
    .fetch_one(&migrator)
    .await
    .unwrap();
    assert_eq!(
        idle_in_transaction, 0,
        "the carrier must never be called inside a SQL transaction"
    );
    worker_task.abort();
    let _ = worker_task.await;

    let crashed = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(crashed.status, gelyan_core::LabelStatus::Requested);
    assert!(crashed.attempt_started_at.is_some());
    assert!(crashed.attempt_finished_at.is_none());
    assert_eq!(crashed.attempts, 1);
    assert_eq!(shop.carrier.calls(), 1);

    // Lease loss: the job is still `processing`; after the visibility timeout another worker
    // claims it and re-runs it with a brand-new handler (server restart). It must NOT call the
    // carrier again: it recognises the open attempt and marks the label uncertain.
    sqlx::query(
        "UPDATE async_jobs
            SET locked_at = now() - interval '10 minutes', lease_extended_until = NULL
          WHERE id = $1",
    )
    .bind(job.id)
    .execute(&shop.app)
    .await
    .unwrap();
    let reclaimed = shop.claim_label_job().await;
    assert_eq!(reclaimed.id, job.id);
    run_handler(&shop, &storage, &reclaimed).await.unwrap();
    let uncertain = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(uncertain.status, gelyan_core::LabelStatus::Uncertain);
    assert_eq!(uncertain.failure_category.as_deref(), Some("interrupted"));
    assert_eq!(uncertain.attempts, 1);
    assert_eq!(
        shop.carrier.calls(),
        1,
        "a lost lease must never produce a second carrier call"
    );
    assert!(uncertain.parcel_number.is_none());
    assert!(uncertain.label_storage_key.is_none());

    // Replaying the job again (same or new handler) is a no-op: still uncertain, still one call.
    run_handler(&shop, &storage, &reclaimed).await.unwrap();
    let still = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(still.status, gelyan_core::LabelStatus::Uncertain);
    assert_eq!(shop.carrier.calls(), 1);

    // Maintenance recovery of a fresh open attempt: a second label is requested, its worker
    // crashes again, and the maintenance sweep marks it uncertain after the attempt timeout.
    let (_order2, shipment2) = shop.paid_order_with_shipment().await;
    let label2 = shop.request_label(shipment2, 1_000).await;
    let job2 = shop.claim_label_job().await;
    let mut blocked2 = shop.carrier.block_with();
    let handler2 = shop.handler(storage.clone());
    let job2_task = job2.clone();
    let worker2 = tokio::spawn(async move { handler2.handle(&job2_task).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), blocked2.recv())
        .await
        .expect("carrier called")
        .expect("signal");
    worker2.abort();
    let _ = worker2.await;
    shop.carrier.set_label(LabelBehaviour::Success);
    let now = OffsetDateTime::now_utc() + Duration::seconds(LABEL_ATTEMPT_TIMEOUT_SECS + 5);
    let report = recover_label_attempts(&shop.app, now).await.unwrap();
    assert!(report.attempts_recovered >= 1);
    let recovered = get_shipment_label(&shop.app, label2.id).await.unwrap();
    assert_eq!(recovered.status, gelyan_core::LabelStatus::Uncertain);
    assert_eq!(recovered.failure_category.as_deref(), Some("interrupted"));
    let calls_before = shop.carrier.calls();
    run_handler(&shop, &storage, &job2).await.unwrap();
    assert_eq!(
        shop.carrier.calls(),
        calls_before,
        "maintenance recovery leaves no automatic carrier retry"
    );
    assert_eq!(
        get_shipment_label(&shop.app, label2.id)
            .await
            .unwrap()
            .status,
        gelyan_core::LabelStatus::Uncertain
    );

    // Confirmed operator retry: audited with the operator and a new attempt.
    let operator = create_test_admin(&migrator, "admin").await;
    let retried = retry_shipment_label(
        &shop.app,
        &shop.labels,
        label.id,
        operator,
        Some("Admin Opérateur"),
        Some("Vérifié sur le portail : aucune expédition créée"),
    )
    .await
    .unwrap();
    assert_eq!(retried.status, gelyan_core::LabelStatus::Requested);
    assert_eq!(retried.operator_retry_by_admin_id, Some(operator));
    assert!(retried.operator_retry_at.is_some());
    assert_eq!(
        retried.operator_retry_by_admin_name.as_deref(),
        Some("Label Admin")
    );
    assert_eq!(
        retried.operator_retry_reason.as_deref(),
        Some("Vérifié sur le portail : aucune expédition créée")
    );
    assert_eq!(retried.attempts, 1, "previous attempts stay traceable");
    assert_eq!(retried.job_status.as_deref(), Some("pending"));
    let shipment_order_id: Uuid =
        sqlx::query_scalar("SELECT order_id FROM shipments WHERE id = $1")
            .bind(shipment_id)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    let audit: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM order_status_history
          WHERE order_id = $1 AND comment LIKE 'Shipment label % retry confirmed by operator%'",
    )
    .bind(shipment_order_id)
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(audit, 1);

    // The new job is claimed and creates the label; a second carrier call is now legitimate.
    let job3 = shop.claim_label_job().await;
    assert_ne!(job3.id, job.id);
    run_handler(&shop, &storage, &job3).await.unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(created.status, gelyan_core::LabelStatus::Created);
    assert_eq!(created.attempts, 2);
    assert_eq!(shop.carrier.calls(), calls_before + 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn uncertain_label_can_only_be_retried_by_an_operator(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    shop.carrier.set_label(LabelBehaviour::Uncertain(
        LabelFailureReason::CarrierUnavailable,
    ));
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    let uncertain = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(uncertain.status, gelyan_core::LabelStatus::Uncertain);
    assert_eq!(
        uncertain.failure_category.as_deref(),
        Some("carrier_unavailable")
    );

    // Retrying a non-uncertain label is refused.
    let err = retry_shipment_label(&shop.app, &shop.labels, label.id, shop.admin_id, None, None)
        .await
        .unwrap();
    assert_eq!(err.status, gelyan_core::LabelStatus::Requested);
    // It is now requested, so a second retry is refused until it becomes uncertain again.
    let err = retry_shipment_label(&shop.app, &shop.labels, label.id, shop.admin_id, None, None)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "label_retry_not_allowed"),
        "{err:?}"
    );
}

// ============================================================================
// R5c — uniqueness under real concurrency
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn r5c_second_request_while_pending_conflicts_including_under_concurrency(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let first = shop.request_label(shipment_id, 1_000).await;
    let err = request_shipment_label(
        &shop.app,
        &shop.labels,
        shipment_id,
        1_000,
        shop.admin_id,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "label_already_exists"),
        "{err:?}"
    );
    assert_eq!(
        list_shipment_labels(&shop.app, shipment_id)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(first.status, gelyan_core::LabelStatus::Requested);

    // Real concurrency: several requests race on a fresh shipment; PostgreSQL's partial unique
    // index and the shipment row lock let exactly one win, the others get label_already_exists.
    let (_order2, shipment2) = shop.paid_order_with_shipment().await;
    let mut tasks = Vec::new();
    for _ in 0..6 {
        let app = shop.app.clone();
        let labels = shop.labels.clone();
        let admin = shop.admin_id;
        tasks.push(tokio::spawn(async move {
            request_shipment_label(&app, &labels, shipment2, 1_000, admin, None).await
        }));
    }
    let mut ok = 0;
    let mut conflicts = 0;
    for task in tasks {
        match task.await.unwrap() {
            Ok(_) => ok += 1,
            Err(GelyanError::Conflict { code, .. }) if code == "label_already_exists" => {
                conflicts += 1
            }
            Err(other) => panic!("unexpected concurrent result: {other:?}"),
        }
    }
    assert_eq!(ok, 1, "exactly one label request may win");
    assert_eq!(conflicts, 5);
    assert_eq!(
        list_shipment_labels(&shop.app, shipment2)
            .await
            .unwrap()
            .len(),
        1
    );
    let jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM async_jobs
          WHERE job_type = 'shipping.create_label'
            AND payload ->> 'shipment_id' = $1",
    )
    .bind(shipment2.to_string())
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(jobs, 1);
    // Drain the two pending jobs so this test leaves no work behind its own assertions.
    for _ in 0..2 {
        let _ = shop.claim_label_job().await;
    }
}

// ============================================================================
// Void
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn carrier_cancellation_voids_a_chronopost_label_and_removes_its_track(migrator: PgPool) {
    let shop = Shop::open(&migrator, "chronopost", "pickup").await;
    let storage = Arc::new(MemoryStorage::default());
    let (order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_500).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    let key = created.label_storage_key.clone().unwrap();
    assert!(storage.contains(&key));

    // Chronopost has a published cancellation service: mode = carrier is available and used.
    let voided = void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Carrier,
        true,
        shop.admin_id,
        Some("Label Admin"),
        Some("Colis annulé avant enlèvement"),
    )
    .await
    .unwrap();
    assert_eq!(voided.status, gelyan_core::LabelStatus::Voided);
    assert_eq!(voided.void_mode.as_deref(), Some("carrier"));
    assert_eq!(shop.carrier.cancel_calls(), 1);
    assert_eq!(
        voided.parcel_number, created.parcel_number,
        "parcel number kept"
    );
    assert_eq!(voided.label_sha256, created.label_sha256, "digest kept");
    assert!(voided.label_storage_key.is_none());
    assert!(voided.file_deleted_at.is_some());
    assert!(!storage.contains(&key), "file deleted on void");
    let tracks: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM shipment_tracks WHERE shipment_id = $1")
            .bind(shipment_id)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    assert_eq!(tracks, 0, "the label tracking row is removed");
    let audit: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM order_status_history
          WHERE order_id = $1 AND comment LIKE 'Shipment label % voided%'",
    )
    .bind(order_id)
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(audit, 1);
    // The active-label index is released: a new label can be requested.
    let next = request_shipment_label(
        &shop.app,
        &shop.labels,
        shipment_id,
        1_500,
        shop.admin_id,
        None,
    )
    .await
    .unwrap();
    assert_eq!(next.status, gelyan_core::LabelStatus::Requested);
    let _ = shop.claim_label_job().await;
}

#[sqlx::test(migrations = "./migrations")]
async fn portal_void_is_required_for_mondial_relay_and_uncertain_labels(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let (order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();

    // Mondial Relay has no published cancellation service: carrier mode is refused.
    let err = void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Carrier,
        true,
        shop.admin_id,
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "label_cancel_unsupported"),
        "{err:?}"
    );
    // A portal void without explicit confirmation is refused.
    let err = void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Portal,
        false,
        shop.admin_id,
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, GelyanError::Validation { code, .. } if code == "confirmation_required"),
        "{err:?}"
    );
    // The operator confirms the portal cancellation.
    let voided = void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Portal,
        true,
        shop.admin_id,
        Some("Label Admin"),
        None,
    )
    .await
    .unwrap();
    assert_eq!(voided.status, gelyan_core::LabelStatus::Voided);
    assert_eq!(voided.void_mode.as_deref(), Some("portal"));
    let tracks: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM shipment_tracks WHERE shipment_id = $1")
            .bind(shipment_id)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    assert_eq!(tracks, 0);
    let audit: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM order_status_history
          WHERE order_id = $1 AND comment LIKE 'Shipment label % voided%'",
    )
    .bind(order_id)
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(audit, 1);

    // An uncertain Chronopost label is voided through the portal path only; the carrier
    // cancellation service is not called without a parcel number.
    let chr = Shop::open_reusing_demo(&migrator, "chronopost", "pickup").await;
    let (_o, s2) = chr.paid_order_with_shipment().await;
    chr.carrier
        .set_label(LabelBehaviour::Uncertain(LabelFailureReason::InvalidPdf));
    let uncertain = chr.request_label(s2, 1_000).await;
    let job2 = chr.claim_label_job().await;
    run_handler(&chr, &storage, &job2).await.unwrap();
    let err = void_shipment_label(
        &chr.app,
        &chr.labels,
        storage.as_ref(),
        uncertain.id,
        LabelVoidMode::Carrier,
        true,
        chr.admin_id,
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "label_void_not_allowed"),
        "{err:?}"
    );
    let voided = void_shipment_label(
        &chr.app,
        &chr.labels,
        storage.as_ref(),
        uncertain.id,
        LabelVoidMode::Portal,
        true,
        chr.admin_id,
        None,
        Some("Annulée sur le portail"),
    )
    .await
    .unwrap();
    assert_eq!(voided.status, gelyan_core::LabelStatus::Voided);
    assert_eq!(chr.carrier.cancel_calls(), 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn refused_carrier_cancellation_leaves_the_label_created(migrator: PgPool) {
    let shop = Shop::open(&migrator, "chronopost", "pickup").await;
    let storage = Arc::new(MemoryStorage::default());
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    shop.carrier.set_cancel(CancelBehaviour::Refused);
    let err = void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Carrier,
        true,
        shop.admin_id,
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "label_cancel_refused"),
        "{err:?}"
    );
    let still = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(still.status, gelyan_core::LabelStatus::Created);
    assert!(still.has_live_file());
    let tracks: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM shipment_tracks WHERE shipment_id = $1")
            .bind(shipment_id)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    assert_eq!(tracks, 1);

    // An uncertain cancellation answer is reported as unconfirmed and changes nothing either.
    shop.carrier.set_cancel(CancelBehaviour::Uncertain);
    let err = void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Carrier,
        true,
        shop.admin_id,
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, GelyanError::ServiceUnavailableCode { code, .. } if code == "label_cancel_uncertain"),
        "{err:?}"
    );
    let still = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(still.status, gelyan_core::LabelStatus::Created);
    assert!(storage.contains(still.label_storage_key.as_deref().unwrap()));
}

// ============================================================================
// R5d — retention, erasure, export and digest
// ============================================================================

#[sqlx::test(migrations = "./migrations")]
async fn r5d_retention_deletes_files_after_90_days_and_keeps_parcel_and_digest(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    let key = created.label_storage_key.clone().unwrap();
    let parcel = created.parcel_number.clone().unwrap();
    let digest = created.label_sha256.clone().unwrap();

    // Mark the shipment delivered, then backdate the terminal event (the order was created just
    // now, so the backdated instant is set directly on the shipment for a deterministic clock).
    let terminal = OffsetDateTime::now_utc().replace_nanosecond(0).unwrap() - Duration::days(100);
    let delivered = gelyan_core::transition_shipment(
        &shop.app,
        shipment_id,
        &gelyan_core::TransitionShipmentInput {
            status: gelyan_core::ShipmentStatus::Delivered,
            delivered_at: Some(OffsetDateTime::now_utc()),
            comment: None,
            actor_admin_id: Some(shop.admin_id),
            actor_name: Some("Label Admin".to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(delivered.status, gelyan_core::ShipmentStatus::Delivered);
    sqlx::query("UPDATE shipments SET delivered_at = $2, updated_at = $2 WHERE id = $1")
        .bind(shipment_id)
        .bind(terminal)
        .execute(&shop.app)
        .await
        .unwrap();
    // A later non-terminal edit (tracking remark, export, …) must not extend the retention clock
    // of a delivered shipment: the delivery timestamp, not `updated_at`, decides.
    sqlx::query("UPDATE shipments SET updated_at = now() WHERE id = $1")
        .bind(shipment_id)
        .execute(&shop.app)
        .await
        .unwrap();

    // One day before the 90-day deadline nothing is deleted.
    let early = terminal + Duration::days(LABEL_RETENTION_DAYS - 1);
    let report = purge_due_label_files(&shop.app, storage.as_ref(), early)
        .await
        .unwrap();
    assert_eq!(report.deleted, 0);
    assert!(storage.contains(&key));
    assert!(
        get_shipment_label(&shop.app, label.id)
            .await
            .unwrap()
            .has_live_file()
    );

    // At 90 days the file is deleted, the key cleared, and the parcel number + digest remain.
    let due = terminal + Duration::days(LABEL_RETENTION_DAYS) + Duration::seconds(1);
    let report = purge_due_label_files(&shop.app, storage.as_ref(), due)
        .await
        .unwrap();
    assert_eq!(report.deleted, 1);
    assert_eq!(report.failures, 0);
    assert!(!storage.contains(&key));
    let cleaned = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(cleaned.status, gelyan_core::LabelStatus::Created);
    assert!(cleaned.label_storage_key.is_none());
    assert_eq!(cleaned.file_deleted_at, Some(due));
    assert_eq!(cleaned.parcel_number.as_deref(), Some(parcel.as_str()));
    assert_eq!(cleaned.label_sha256.as_deref(), Some(digest.as_str()));
    let err = download_shipment_label(&shop.app, storage.as_ref(), label.id)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "label_file_deleted"),
        "{err:?}"
    );
    // The tracking number stays on the shipment.
    let tracks: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM shipment_tracks WHERE shipment_id = $1 AND tracking_number = $2",
    )
    .bind(shipment_id)
    .bind(&parcel)
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(tracks, 1);

    // A returned and a canceled shipment are due too (same 90-day window).
    for status in [
        gelyan_core::ShipmentStatus::Returned,
        gelyan_core::ShipmentStatus::Canceled,
    ] {
        let (_order, sid) = shop.paid_order_with_shipment().await;
        let l = shop.request_label(sid, 1_000).await;
        let j = shop.claim_label_job().await;
        run_handler(&shop, &storage, &j).await.unwrap();
        let c = get_shipment_label(&shop.app, l.id).await.unwrap();
        if status == gelyan_core::ShipmentStatus::Canceled {
            gelyan_core::transition_shipment(
                &shop.app,
                sid,
                &gelyan_core::TransitionShipmentInput {
                    status,
                    delivered_at: None,
                    comment: None,
                    actor_admin_id: Some(shop.admin_id),
                    actor_name: None,
                },
            )
            .await
            .unwrap();
        } else {
            gelyan_core::transition_shipment(
                &shop.app,
                sid,
                &gelyan_core::TransitionShipmentInput {
                    status: gelyan_core::ShipmentStatus::Shipped,
                    delivered_at: None,
                    comment: None,
                    actor_admin_id: Some(shop.admin_id),
                    actor_name: None,
                },
            )
            .await
            .unwrap();
            gelyan_core::transition_shipment(
                &shop.app,
                sid,
                &gelyan_core::TransitionShipmentInput {
                    status: gelyan_core::ShipmentStatus::Delivered,
                    delivered_at: Some(OffsetDateTime::now_utc()),
                    comment: None,
                    actor_admin_id: Some(shop.admin_id),
                    actor_name: None,
                },
            )
            .await
            .unwrap();
            gelyan_core::transition_shipment(
                &shop.app,
                sid,
                &gelyan_core::TransitionShipmentInput {
                    status,
                    delivered_at: None,
                    comment: None,
                    actor_admin_id: Some(shop.admin_id),
                    actor_name: None,
                },
            )
            .await
            .unwrap();
        }
        sqlx::query("UPDATE shipments SET delivered_at = $2, updated_at = $2 WHERE id = $1")
            .bind(sid)
            .bind(terminal)
            .execute(&shop.app)
            .await
            .unwrap();
        let report = purge_due_label_files(&shop.app, storage.as_ref(), due)
            .await
            .unwrap();
        assert!(report.deleted >= 1, "status {status:?}");
        let cleaned = get_shipment_label(&shop.app, l.id).await.unwrap();
        assert!(cleaned.file_deleted_at.is_some());
        assert_eq!(cleaned.label_sha256, c.label_sha256);
        assert_eq!(cleaned.parcel_number, c.parcel_number);
        assert!(!storage.contains(c.label_storage_key.as_deref().unwrap()));
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn void_delete_failure_records_an_orphan_that_retention_cleans(migrator: PgPool) {
    let shop = Shop::open(&migrator, "chronopost", "pickup").await;
    let storage = Arc::new(MemoryStorage::default());
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    let key = created.label_storage_key.clone().unwrap();
    let parcel = created.parcel_number.clone().unwrap();
    let digest = created.label_sha256.clone().unwrap();

    // The carrier confirms cancellation, but the storage delete fails. The label must still be
    // voided (never downloadable), and the orphan object recorded for the housekeeping sweep.
    storage.set_delete_failure(true);
    let voided = void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Carrier,
        true,
        shop.admin_id,
        Some("Label Admin"),
        None,
    )
    .await
    .unwrap();
    assert_eq!(voided.status, gelyan_core::LabelStatus::Voided);
    assert_eq!(voided.parcel_number.as_deref(), Some(parcel.as_str()));
    assert_eq!(voided.label_sha256.as_deref(), Some(digest.as_str()));
    assert!(
        storage.contains(&key),
        "the failed deletion left the object"
    );
    let orphaned: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM label_orphan_files WHERE storage_key = $1")
            .bind(&key)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    assert_eq!(orphaned, 1, "the orphan key is recorded");
    let err = download_shipment_label(&shop.app, storage.as_ref(), label.id)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "label_file_deleted"),
        "{err:?}"
    );

    storage.set_delete_failure(false);
    let report = purge_due_label_files(&shop.app, storage.as_ref(), T0)
        .await
        .unwrap();
    assert_eq!(report.deleted, 1);
    assert_eq!(report.failures, 0);
    assert!(
        !storage.contains(&key),
        "the sweep deletes the orphan object"
    );
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM label_orphan_files")
        .fetch_one(&shop.app)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
    let still = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(still.status, gelyan_core::LabelStatus::Voided);
    assert!(still.label_storage_key.is_none());
}

#[sqlx::test(migrations = "./migrations")]
async fn crash_after_storage_write_records_an_orphan_that_retention_cleans(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let legal_entity_id: Uuid =
        sqlx::query_scalar("SELECT s.legal_entity_id FROM shipments s WHERE s.id = $1")
            .bind(shipment_id)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    let key = gelyan_core::label_storage_key(legal_entity_id, shipment_id, label.id, 1);
    // A worker started attempt 1 and wrote the PDF, then vanished before recording the result.
    sqlx::query(
        "UPDATE shipment_labels SET attempts = 1, attempt_started_at = now() WHERE id = $1",
    )
    .bind(label.id)
    .execute(&shop.app)
    .await
    .unwrap();
    storage
        .files
        .lock()
        .unwrap()
        .insert(key.clone(), valid_pdf("crash"));

    let later = OffsetDateTime::now_utc() + Duration::seconds(LABEL_ATTEMPT_TIMEOUT_SECS + 60);
    let recovered = recover_label_attempts(&shop.app, later).await.unwrap();
    assert_eq!(recovered.attempts_recovered, 1);
    let row = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(row.status, gelyan_core::LabelStatus::Uncertain);
    assert_eq!(row.failure_category.as_deref(), Some("interrupted"));
    let orphaned: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM label_orphan_files WHERE storage_key = $1")
            .bind(&key)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    assert_eq!(
        orphaned, 1,
        "crash recovery records the attempt-scoped object"
    );

    // The sweep reaches the orphan and removes it; the label keeps the uncertain audit state.
    let report = purge_due_label_files(&shop.app, storage.as_ref(), T0)
        .await
        .unwrap();
    assert_eq!(report.deleted, 1);
    assert!(!storage.contains(&key));
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM label_orphan_files")
        .fetch_one(&shop.app)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
    let still = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(still.status, gelyan_core::LabelStatus::Uncertain);
}

#[sqlx::test(migrations = "./migrations")]
async fn r5d_erasure_deletes_label_files_at_once_and_export_lists_parcel_numbers(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let privacy = connect_as_privacy(&migrator).await;
    let admin = create_test_admin(&migrator, "super_admin").await;
    let admin_email: String = sqlx::query_scalar("SELECT email FROM admin_users WHERE id = $1")
        .bind(admin)
        .fetch_one(&migrator)
        .await
        .unwrap();
    handling::grant_privacy_access(&privacy, admin, &admin_email, None, "DPO de test")
        .await
        .unwrap();

    let (order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    let key = created.label_storage_key.clone().unwrap();
    let parcel = created.parcel_number.clone().unwrap();
    let (channel_id, store_id, legal_entity_id): (Uuid, Uuid, Uuid) = sqlx::query_as(
        "SELECT o.channel_id, o.store_id, o.legal_entity_id FROM orders o WHERE o.id = $1",
    )
    .bind(order_id)
    .fetch_one(&shop.app)
    .await
    .unwrap();

    // A real verified erasure request, created and verified through the privacy tables.
    let request_id: Uuid = sqlx::query_scalar(
        "INSERT INTO privacy_requests
             (legal_entity_id, channel_id, store_id, rights, origin, filed_by,
              given_name, family_name, reply_email)
         VALUES ($1, $2, $3, ARRAY['erasure'], 'assisted', $4, 'Camille', 'Laurent', $5)
         RETURNING id",
    )
    .bind(legal_entity_id)
    .bind(channel_id)
    .bind(store_id)
    .bind(admin)
    .bind("relais@example.test")
    .fetch_one(&privacy)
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
    .bind(admin)
    .execute(&migrator)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO privacy_request_records
             (request_id, record_type, record_id, basis, decision, note, decided_by, decided_at)
         VALUES ($1, 'order', $2, 'handler', 'included', 'Commande de test', $3, transaction_timestamp())",
    )
    .bind(request_id)
    .bind(order_id)
    .bind(admin)
    .execute(&migrator)
    .await
    .unwrap();

    // The RGPD export lists the parcel number.
    let exported: Value = sqlx::query_scalar("SELECT privacy_subject_shipment_labels($1, $2)")
        .bind(request_id)
        .bind(admin)
        .fetch_one(&privacy)
        .await
        .unwrap();
    assert_eq!(exported[0]["parcel_number"], json!(parcel));
    assert_eq!(exported[0]["carrier"], json!("mondial_relay"));
    let portable = gelyan_core::privacy::export::portable_subset(&json!({
        "accounts": [],
        "orders": [],
        "shipment_labels": exported,
    }));
    assert_eq!(
        portable["shipment_labels"][0]["parcel_number"],
        json!(parcel)
    );

    // Execute the verified erasure, then delete the label files immediately.
    handling::execute_erasure(&privacy, Handler { admin_id: admin }, request_id, 1)
        .await
        .unwrap();
    // A storage outage during the immediate deletion must leave the file live so the retention
    // sweep retries it. The sweep runs as gelyan_app, which RLS prevents from selecting the
    // restricted erasure archive directly: only the SECURITY DEFINER helper reaches it.
    storage.set_delete_failure(true);
    let failed =
        erase_label_files_for_request(&privacy, &shop.app, storage.as_ref(), request_id, T0)
            .await
            .unwrap();
    assert_eq!(failed.deleted, 0);
    assert_eq!(failed.failures, 1);
    assert!(storage.contains(&key));
    let untouched = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(untouched.label_storage_key.as_deref(), Some(key.as_str()));
    assert!(untouched.file_deleted_at.is_none());
    storage.set_delete_failure(false);
    let swept = purge_due_label_files(&shop.app, storage.as_ref(), T0)
        .await
        .unwrap();
    assert_eq!(
        swept.deleted, 1,
        "the sweep must reach the restricted erasure archive"
    );
    assert!(!storage.contains(&key));
    let row = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert!(row.label_storage_key.is_none());
    assert_eq!(row.file_deleted_at, Some(T0));
    assert_eq!(row.parcel_number.as_deref(), Some(parcel.as_str()));
    assert_eq!(row.label_sha256, created.label_sha256);
    let err = download_shipment_label(&shop.app, storage.as_ref(), label.id)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "label_file_deleted"),
        "{err:?}"
    );
    // Idempotent replay: nothing left to delete.
    let again =
        erase_label_files_for_request(&privacy, &shop.app, storage.as_ref(), request_id, T0)
            .await
            .unwrap();
    assert_eq!(again.deleted, 0);
    assert_eq!(again.failures, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn ready_checks_block_requests_when_the_carrier_is_not_ready(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    for status in [
        LabelReadinessStatus::MissingCredentials,
        LabelReadinessStatus::InvalidCredentials,
        LabelReadinessStatus::MissingSender,
    ] {
        shop.carrier.set_readiness(status);
        let err = request_shipment_label(
            &shop.app,
            &shop.labels,
            shipment_id,
            1_000,
            shop.admin_id,
            None,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(&err, GelyanError::Conflict { code, .. } if code == "label_configuration_incomplete"),
            "{status:?}: {err:?}"
        );
    }
    // An unregistered / non-label carrier is refused with 422 label_not_supported.
    shop.carrier.set_readiness(LabelReadinessStatus::Ready);
    let (_order, shipment) = shop.paid_order_with_shipment().await;
    let no_carriers = LabelCarriers::from_carriers(vec![]);
    let err = request_shipment_label(
        &shop.app,
        &no_carriers,
        shipment,
        1_000,
        shop.admin_id,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, GelyanError::Validation { code, .. } if code == "label_not_supported"),
        "{err:?}"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn dispatch_email_links_the_label_tracking_number_but_never_a_manual_url(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    let parcel = created.parcel_number.clone().unwrap();
    let label_url = format!("https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition={parcel}");

    // A freely typed manual tracking URL must never become a link in the dispatch e-mail.
    gelyan_core::add_shipment_track(
        &shop.app,
        shipment_id,
        &gelyan_core::ShipmentTrackInput {
            carrier_code: "mondial_relay".to_owned(),
            tracking_number: "MANUAL-123".to_owned(),
            tracking_url: Some("https://attacker.example/track".to_owned()),
        },
    )
    .await
    .unwrap();

    // The merchant decides when the shipment is dispatched: the label itself never marks it.
    gelyan_core::transition_shipment(
        &shop.app,
        shipment_id,
        &gelyan_core::TransitionShipmentInput {
            status: gelyan_core::ShipmentStatus::Shipped,
            delivered_at: None,
            comment: None,
            actor_admin_id: Some(shop.admin_id),
            actor_name: Some("Label Admin".to_owned()),
        },
    )
    .await
    .unwrap();
    let email_id: Uuid =
        sqlx::query_scalar("SELECT id FROM email_outbox WHERE template_id = 'shipment_tracking'")
            .fetch_one(&shop.app)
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
    let mut tx = shop.app.begin().await.unwrap();
    let row = gelyan_core::mail::outbox::load_row_tx(&mut tx, email_id)
        .await
        .unwrap()
        .unwrap();
    let recipient = gelyan_core::mail::outbox::recipient_of_tx(&mut tx, email_id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let prepared = gelyan_core::mail::render::prepare_context(
        &shop.app,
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
    let html = catalog
        .render(
            prepared.template,
            gelyan_core::mail::templates::MailTemplateVariant::Html,
            &prepared.ctx,
        )
        .unwrap();
    assert!(
        text.contains(&parcel) && text.contains(&label_url),
        "the dispatch e-mail must carry the parcel number and its trusted link:\n{text}"
    );
    assert!(
        html.contains("Suivre le colis")
            && html.contains("numeroExpedition=")
            && html.contains(&parcel)
            && !html.contains("attacker.example"),
        "only a carrier-label URL may become a link:\n{html}"
    );
    assert!(
        !text.contains("attacker.example"),
        "a manually typed URL must not appear as a link:\n{text}"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn orphaned_request_without_a_live_job_is_failed_by_maintenance(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    // Simulate a job that exhausted its retries (dead letter) without any carrier call.
    sqlx::query(
        "UPDATE async_jobs SET status = 'dead', last_error = 'carrier unavailable'
          WHERE job_type = 'shipping.create_label' AND payload ->> 'label_id' = $1",
    )
    .bind(label.id.to_string())
    .execute(&shop.app)
    .await
    .unwrap();
    let report = recover_label_attempts(&shop.app, OffsetDateTime::now_utc())
        .await
        .unwrap();
    assert_eq!(report.orphan_requests_failed, 1);
    let failed = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(failed.status, gelyan_core::LabelStatus::Failed);
    assert_eq!(
        failed.failure_category.as_deref(),
        Some("carrier_unavailable")
    );
    assert_eq!(failed.attempts, 0);
    // The failed label releases the active index; a new request is accepted.
    let retry = request_shipment_label(
        &shop.app,
        &shop.labels,
        shipment_id,
        1_000,
        shop.admin_id,
        None,
    )
    .await
    .unwrap();
    assert_eq!(retry.status, gelyan_core::LabelStatus::Requested);
    let _ = shop.claim_label_job().await;
}

#[sqlx::test(migrations = "./migrations")]
async fn retry_refuses_a_shipment_that_became_terminal(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    shop.carrier
        .set_label(LabelBehaviour::Uncertain(LabelFailureReason::InvalidPdf));
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    let uncertain = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(uncertain.status, gelyan_core::LabelStatus::Uncertain);

    gelyan_core::transition_shipment(
        &shop.app,
        shipment_id,
        &gelyan_core::TransitionShipmentInput {
            status: gelyan_core::ShipmentStatus::Canceled,
            delivered_at: None,
            comment: None,
            actor_admin_id: Some(shop.admin_id),
            actor_name: None,
        },
    )
    .await
    .unwrap();
    let err = retry_shipment_label(
        &shop.app,
        &shop.labels,
        label.id,
        shop.admin_id,
        Some("Label Admin"),
        Some("Vérifié sur le portail"),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "shipment_not_labelable"),
        "{err:?}"
    );
    let still = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(still.status, gelyan_core::LabelStatus::Uncertain);
    assert_eq!(still.operator_retry_at, None);
}

#[sqlx::test(migrations = "./migrations")]
async fn terminal_shipment_refuses_label_requests(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    gelyan_core::transition_shipment(
        &shop.app,
        shipment_id,
        &gelyan_core::TransitionShipmentInput {
            status: gelyan_core::ShipmentStatus::Canceled,
            delivered_at: None,
            comment: None,
            actor_admin_id: Some(shop.admin_id),
            actor_name: None,
        },
    )
    .await
    .unwrap();
    let err = request_shipment_label(
        &shop.app,
        &shop.labels,
        shipment_id,
        1_000,
        shop.admin_id,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "shipment_not_labelable"),
        "{err:?}"
    );
    // No label row or job was created.
    assert!(
        list_shipment_labels(&shop.app, shipment_id)
            .await
            .unwrap()
            .is_empty()
    );
    let jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM async_jobs
          WHERE job_type = 'shipping.create_label' AND payload ->> 'shipment_id' = $1",
    )
    .bind(shipment_id.to_string())
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(jobs, 0);
}

// ============================================================================
// P14H-003/004/005/006/007/016/017/041 — attempt ownership, storage and sweep
// ============================================================================

async fn run_handler_with_hooks(
    shop: &Shop,
    storage: &Arc<MemoryStorage>,
    job: &ClaimedAsyncJob,
    hooks: LabelHandlerTestHooks,
) -> Result<(), GelyanError> {
    shop.handler(storage.clone())
        .with_test_hooks(hooks)
        .handle(job)
        .await
}

async fn attempt_storage_key(
    shop: &Shop,
    shipment_id: Uuid,
    label_id: Uuid,
    attempt: i32,
) -> String {
    let legal_entity_id: Uuid =
        sqlx::query_scalar("SELECT legal_entity_id FROM shipments WHERE id = $1")
            .bind(shipment_id)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    gelyan_core::label_storage_key(legal_entity_id, shipment_id, label_id, attempt)
}

async fn orphan_row_count(shop: &Shop, storage_key: Option<&str>) -> i64 {
    match storage_key {
        Some(key) => {
            sqlx::query_scalar("SELECT COUNT(*) FROM label_orphan_files WHERE storage_key = $1")
                .bind(key)
                .fetch_one(&shop.app)
                .await
                .unwrap()
        }
        None => sqlx::query_scalar("SELECT COUNT(*) FROM label_orphan_files")
            .fetch_one(&shop.app)
            .await
            .unwrap(),
    }
}

struct RepeatingReader {
    remaining: u64,
    byte: u8,
}

impl tokio::io::AsyncRead for RepeatingReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.remaining == 0 || buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let take =
            usize::try_from(self.remaining.min(buf.remaining() as u64).min(65_536)).unwrap_or(0);
        let dest = buf.initialize_unfilled();
        dest[..take].fill(self.byte);
        buf.advance(take);
        self.remaining -= u64::try_from(take).unwrap_or(0);
        Poll::Ready(Ok(()))
    }
}

struct StreamStorage {
    key: String,
    byte: u8,
    declared_len: Option<u64>,
    stream_len: u64,
    open_calls: AtomicUsize,
    get_calls: AtomicUsize,
}

impl StreamStorage {
    fn new(key: &str, declared_len: Option<u64>, stream_len: u64) -> Self {
        Self {
            key: key.to_owned(),
            byte: b'x',
            declared_len,
            stream_len,
            open_calls: AtomicUsize::new(0),
            get_calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl MediaStorage for StreamStorage {
    async fn put(&self, _key: &str, _bytes: Vec<u8>, _mime: &str) -> Result<(), GelyanError> {
        Err(GelyanError::Internal {
            message: "stream test storage is read-only".to_owned(),
        })
    }

    async fn get(&self, _key: &str) -> Result<Option<Vec<u8>>, GelyanError> {
        self.get_calls.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    }

    async fn delete(&self, _key: &str) -> Result<(), GelyanError> {
        Ok(())
    }

    async fn metadata(&self, key: &str) -> Result<Option<u64>, GelyanError> {
        Ok((key == self.key).then_some(self.declared_len).flatten())
    }

    async fn open(
        &self,
        key: &str,
    ) -> Result<Option<Box<dyn tokio::io::AsyncRead + Send + Unpin>>, GelyanError> {
        if key != self.key {
            return Ok(None);
        }
        self.open_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Some(Box::new(RepeatingReader {
            remaining: self.stream_len,
            byte: self.byte,
        })))
    }
}

async fn insert_created_label_with_digest(
    shop: &Shop,
    shipment_id: Uuid,
    digest: &str,
    parcel_number: &str,
) -> (Uuid, String) {
    let legal_entity_id: Uuid =
        sqlx::query_scalar("SELECT legal_entity_id FROM shipments WHERE id = $1")
            .bind(shipment_id)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    let label_id = Uuid::now_v7();
    let carrier_reference = carrier_reference_for_label(label_id);
    sqlx::query(
        "INSERT INTO shipment_labels
             (id, shipment_id, carrier_code, status, weight_grams, carrier_reference,
              requested_by_admin_id)
         VALUES ($1, $2, $3, 'requested', 1000, $4, $5)",
    )
    .bind(label_id)
    .bind(shipment_id)
    .bind(shop.carrier.code)
    .bind(&carrier_reference)
    .bind(shop.admin_id)
    .execute(&shop.app)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE shipment_labels
            SET attempts = 1, attempt_started_at = now() - interval '5 seconds'
          WHERE id = $1",
    )
    .bind(label_id)
    .execute(&shop.app)
    .await
    .unwrap();
    let key = gelyan_core::label_storage_key(legal_entity_id, shipment_id, label_id, 1);
    sqlx::query(
        "UPDATE shipment_labels
            SET status = 'created', parcel_number = $2, label_storage_key = $3,
                label_sha256 = $4, label_format = 'a4', attempt_finished_at = now(),
                updated_at = now()
          WHERE id = $1",
    )
    .bind(label_id)
    .bind(parcel_number)
    .bind(&key)
    .bind(digest)
    .execute(&shop.app)
    .await
    .unwrap();
    (label_id, key)
}

async fn create_due_label(
    shop: &Shop,
    template_shipment_id: Uuid,
    index: usize,
    legal_entity_id: Uuid,
    delivered_at: OffsetDateTime,
) -> (Uuid, String) {
    let shipment_id = Uuid::from_u128(0x5a00_0000 + u128::try_from(index).unwrap());
    let label_id = Uuid::from_u128(0x6a00_0000 + u128::try_from(index).unwrap());
    let shipment_number = format!("BULK-{index:04}");
    sqlx::query(
        "INSERT INTO shipments
             (id, shipment_number, legal_entity_id, order_id, source_code, carrier_code,
              method_code, pickup_point_snapshot, shipping_address_snapshot, status,
              created_at, updated_at)
         SELECT $1, $2, legal_entity_id, order_id, source_code, carrier_code, method_code,
                pickup_point_snapshot, shipping_address_snapshot, 'created', $3, $3
           FROM shipments WHERE id = $4",
    )
    .bind(shipment_id)
    .bind(&shipment_number)
    .bind(delivered_at)
    .bind(template_shipment_id)
    .execute(&shop.app)
    .await
    .unwrap();
    let carrier_reference = format!("LBL-BULK{index:06}");
    sqlx::query(
        "INSERT INTO shipment_labels
             (id, shipment_id, carrier_code, status, weight_grams, carrier_reference,
              requested_by_admin_id)
         VALUES ($1, $2, 'mondial_relay', 'requested', 1000, $3, $4)",
    )
    .bind(label_id)
    .bind(shipment_id)
    .bind(&carrier_reference)
    .bind(shop.admin_id)
    .execute(&shop.app)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE shipment_labels
            SET attempts = 1, attempt_started_at = now() - interval '5 seconds'
          WHERE id = $1",
    )
    .bind(label_id)
    .execute(&shop.app)
    .await
    .unwrap();
    let key = gelyan_core::label_storage_key(legal_entity_id, shipment_id, label_id, 1);
    sqlx::query(
        "UPDATE shipment_labels
            SET status = 'created', parcel_number = $2, label_storage_key = $3,
                label_sha256 = $4, label_format = 'a4', attempt_finished_at = now(),
                updated_at = now()
          WHERE id = $1",
    )
    .bind(label_id)
    .bind(format!("MRBULK{index:06}"))
    .bind(&key)
    .bind("a".repeat(64))
    .execute(&shop.app)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE shipments
            SET status = 'delivered', delivered_at = $2, updated_at = $2
          WHERE id = $1",
    )
    .bind(shipment_id)
    .bind(delivered_at)
    .execute(&shop.app)
    .await
    .unwrap();
    (label_id, key)
}

#[sqlx::test(migrations = "./migrations")]
async fn late_ambiguous_result_from_attempt_a_never_closes_attempt_b(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job_a = shop.claim_label_job().await;

    let mut gate_a = shop.carrier.gate_next_call();
    let handler_a = shop.handler(storage.clone());
    let job_a_task = job_a.clone();
    let task_a = tokio::spawn(async move { handler_a.handle(&job_a_task).await });
    gate_a.wait_entered().await;

    // Crash recovery: the open attempt of generation 1 becomes uncertain.
    let recovered_at =
        OffsetDateTime::now_utc() + Duration::seconds(LABEL_ATTEMPT_TIMEOUT_SECS + 100);
    let report = recover_label_attempts(&shop.app, recovered_at)
        .await
        .unwrap();
    assert_eq!(report.attempts_recovered, 1);
    let uncertain = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(uncertain.status, gelyan_core::LabelStatus::Uncertain);
    assert_eq!(uncertain.generation, 1);
    assert_eq!(uncertain.attempts, 1);

    // Explicit operator retry: generation 2 owns a new job.
    let operator = create_test_admin(&migrator, "admin").await;
    let retried = retry_shipment_label(
        &shop.app,
        &shop.labels,
        label.id,
        operator,
        Some("Admin Opérateur"),
        Some("Vérifié sur le portail : aucune expédition créée"),
    )
    .await
    .unwrap();
    assert_eq!(retried.status, gelyan_core::LabelStatus::Requested);
    assert_eq!(retried.generation, 2);
    assert_eq!(retried.attempts, 1);
    let job_b = shop.claim_label_job().await;
    assert_ne!(job_b.id, job_a.id);
    assert_eq!(job_b.payload["generation"], json!(2));

    let mut gate_b = shop.carrier.gate_next_call();
    let handler_b = shop.handler(storage.clone());
    let job_b_task = job_b.clone();
    let task_b = tokio::spawn(async move { handler_b.handle(&job_b_task).await });
    gate_b.wait_entered().await;

    // A answers late with an ambiguous error while B owns attempt 2: A must not close B.
    gate_a.release(CallOutcome::Uncertain(
        LabelFailureReason::CarrierUnavailable,
    ));
    task_a.await.unwrap().unwrap();
    let during_b = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(during_b.status, gelyan_core::LabelStatus::Requested);
    assert_eq!(during_b.generation, 2);
    assert_eq!(during_b.attempts, 2);
    assert!(during_b.attempt_started_at.is_some());
    assert!(during_b.attempt_finished_at.is_none());
    assert!(during_b.failure_category.is_none());

    // B completes normally with its own attempt-scoped PDF.
    gate_b.release(CallOutcome::Success);
    task_b.await.unwrap().unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(created.status, gelyan_core::LabelStatus::Created);
    assert_eq!(created.generation, 2);
    assert_eq!(created.attempts, 2);
    let key = created.label_storage_key.clone().unwrap();
    assert!(key.ends_with(&format!("{}-a2.pdf", label.id)));
    assert!(storage.contains(&key));
    let file = download_shipment_label(&shop.app, storage.as_ref(), label.id)
        .await
        .unwrap();
    assert_eq!(file.bytes, valid_pdf("mondial_relay"));
    assert_eq!(shop.carrier.calls(), 2);
}

#[derive(Clone, Copy, Debug)]
enum LateAttemptOutcome {
    Success,
    StorageFailure,
}

#[sqlx::test(migrations = "./migrations")]
async fn late_success_or_storage_failure_of_a_leaves_attempt_b_untouched(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let operator = create_test_admin(&migrator, "admin").await;

    for outcome in [
        LateAttemptOutcome::Success,
        LateAttemptOutcome::StorageFailure,
    ] {
        let calls_before = shop.carrier.calls();
        let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
        let label = shop.request_label(shipment_id, 1_000).await;
        let job_a = shop.claim_label_job().await;
        let key_a = attempt_storage_key(&shop, shipment_id, label.id, 1).await;

        let mut gate_a = shop.carrier.gate_next_call();
        let handler_a = shop.handler(storage.clone());
        let job_a_task = job_a.clone();
        let task_a = tokio::spawn(async move { handler_a.handle(&job_a_task).await });
        gate_a.wait_entered().await;
        assert_eq!(shop.carrier.calls(), calls_before + 1);

        let recovered_at =
            OffsetDateTime::now_utc() + Duration::seconds(LABEL_ATTEMPT_TIMEOUT_SECS + 100);
        recover_label_attempts(&shop.app, recovered_at)
            .await
            .unwrap();
        let retried = retry_shipment_label(
            &shop.app,
            &shop.labels,
            label.id,
            operator,
            Some("Admin Opérateur"),
            None,
        )
        .await
        .unwrap();
        assert_eq!(retried.generation, 2);

        let job_b = shop.claim_label_job().await;
        let mut gate_b = shop.carrier.gate_next_call();
        let handler_b = shop.handler(storage.clone());
        let job_b_task = job_b.clone();
        let task_b = tokio::spawn(async move { handler_b.handle(&job_b_task).await });
        gate_b.wait_entered().await;
        assert_eq!(shop.carrier.calls(), calls_before + 2);

        if matches!(outcome, LateAttemptOutcome::StorageFailure) {
            storage.set_fail_put_containing(Some("-a1.pdf"));
        }
        gate_a.release(CallOutcome::Success);
        task_a.await.unwrap().unwrap();
        storage.set_fail_put_containing(None);

        // A's late success (or failed storage write) must not close or replace B's attempt.
        let during_b = get_shipment_label(&shop.app, label.id).await.unwrap();
        assert_eq!(
            during_b.status,
            gelyan_core::LabelStatus::Requested,
            "{outcome:?}"
        );
        assert_eq!(during_b.generation, 2, "{outcome:?}");
        assert_eq!(during_b.attempts, 2, "{outcome:?}");
        assert!(during_b.attempt_started_at.is_some(), "{outcome:?}");
        assert!(during_b.attempt_finished_at.is_none(), "{outcome:?}");
        assert!(
            !storage.contains(&key_a),
            "{outcome:?}: A's object must be cleaned"
        );
        assert_eq!(
            orphan_row_count(&shop, Some(&key_a)).await,
            0,
            "{outcome:?}"
        );

        gate_b.release(CallOutcome::Success);
        task_b.await.unwrap().unwrap();
        let created = get_shipment_label(&shop.app, label.id).await.unwrap();
        assert_eq!(created.status, gelyan_core::LabelStatus::Created);
        assert_eq!(created.generation, 2);
        assert_eq!(created.attempts, 2);
        let key_b = created.label_storage_key.clone().unwrap();
        assert!(key_b.ends_with(&format!("{}-a2.pdf", label.id)));
        assert!(storage.contains(&key_b));
        let file = download_shipment_label(&shop.app, storage.as_ref(), label.id)
            .await
            .unwrap();
        assert_eq!(file.bytes, valid_pdf("mondial_relay"));
        assert_eq!(shop.carrier.calls(), calls_before + 2);
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn stale_previous_generation_job_cannot_interrupt_a_confirmed_retry(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let operator = create_test_admin(&migrator, "admin").await;

    // Scenario 1: the previous job's lease expires while the retry job is already working.
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job_a = shop.claim_label_job().await;
    let mut gate_a = shop.carrier.gate_next_call();
    let handler_a = shop.handler(storage.clone());
    let job_a_task = job_a.clone();
    let task_a = tokio::spawn(async move { handler_a.handle(&job_a_task).await });
    gate_a.wait_entered().await;
    task_a.abort();
    let _ = task_a.await;
    let crashed = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(crashed.status, gelyan_core::LabelStatus::Requested);
    assert!(crashed.attempt_started_at.is_some());
    assert_eq!(shop.carrier.calls(), 1);

    let recovered_at =
        OffsetDateTime::now_utc() + Duration::seconds(LABEL_ATTEMPT_TIMEOUT_SECS + 100);
    recover_label_attempts(&shop.app, recovered_at)
        .await
        .unwrap();
    let retried = retry_shipment_label(
        &shop.app,
        &shop.labels,
        label.id,
        operator,
        Some("Admin Opérateur"),
        Some("Vérifié sur le portail : aucune expédition créée"),
    )
    .await
    .unwrap();
    assert_eq!(retried.generation, 2);

    let job_b = shop.claim_label_job().await;
    assert_ne!(job_b.id, job_a.id);
    let mut gate_b = shop.carrier.gate_next_call();
    let handler_b = shop.handler(storage.clone());
    let job_b_task = job_b.clone();
    let task_b = tokio::spawn(async move { handler_b.handle(&job_b_task).await });
    gate_b.wait_entered().await;
    assert_eq!(shop.carrier.calls(), 2);

    // The first job's lease expires; another worker reclaims it while B is in the carrier.
    sqlx::query(
        "UPDATE async_jobs
            SET locked_at = now() - interval '10 minutes', lease_extended_until = NULL
          WHERE id = $1",
    )
    .bind(job_a.id)
    .execute(&shop.app)
    .await
    .unwrap();
    let resumed_old = shop.claim_label_job().await;
    assert_eq!(resumed_old.id, job_a.id);
    assert_eq!(resumed_old.payload["generation"], json!(1));
    run_handler(&shop, &storage, &resumed_old).await.unwrap();

    let during_b = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(during_b.status, gelyan_core::LabelStatus::Requested);
    assert_eq!(during_b.generation, 2);
    assert_eq!(during_b.attempts, 2);
    assert!(during_b.attempt_started_at.is_some());
    assert!(during_b.attempt_finished_at.is_none());
    assert_eq!(
        shop.carrier.calls(),
        2,
        "the stale job must not call the carrier or recover B's attempt"
    );

    gate_b.release(CallOutcome::Success);
    task_b.await.unwrap().unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(created.status, gelyan_core::LabelStatus::Created);
    assert_eq!(created.generation, 2);
    assert_eq!(created.attempts, 2);

    // Scenario 2: the old job runs before the retry job starts; it must be a pure no-op.
    let calls_before = shop.carrier.calls();
    let (_order2, shipment2) = shop.paid_order_with_shipment().await;
    let label2 = shop.request_label(shipment2, 1_000).await;
    let job_old = shop.claim_label_job().await;
    let mut gate_old = shop.carrier.gate_next_call();
    let handler_old = shop.handler(storage.clone());
    let job_old_task = job_old.clone();
    let task_old = tokio::spawn(async move { handler_old.handle(&job_old_task).await });
    gate_old.wait_entered().await;
    task_old.abort();
    let _ = task_old.await;
    let recovered_at2 =
        OffsetDateTime::now_utc() + Duration::seconds(LABEL_ATTEMPT_TIMEOUT_SECS + 100);
    recover_label_attempts(&shop.app, recovered_at2)
        .await
        .unwrap();
    let retried2 = retry_shipment_label(
        &shop.app,
        &shop.labels,
        label2.id,
        operator,
        Some("Admin Opérateur"),
        None,
    )
    .await
    .unwrap();
    assert_eq!(retried2.status, gelyan_core::LabelStatus::Requested);
    assert_eq!(retried2.generation, 2);
    assert_eq!(retried2.attempts, 1);
    assert!(retried2.attempt_started_at.is_none());

    run_handler(&shop, &storage, &job_old).await.unwrap();
    let still = get_shipment_label(&shop.app, label2.id).await.unwrap();
    assert_eq!(still.status, gelyan_core::LabelStatus::Requested);
    assert_eq!(still.generation, 2);
    assert_eq!(still.attempts, 1);
    assert!(still.attempt_started_at.is_none());
    assert!(still.failure_category.is_none());
    assert_eq!(shop.carrier.calls(), calls_before + 1);

    let job_new = shop.claim_label_job().await;
    assert_ne!(job_new.id, job_old.id);
    run_handler(&shop, &storage, &job_new).await.unwrap();
    let created2 = get_shipment_label(&shop.app, label2.id).await.unwrap();
    assert_eq!(created2.status, gelyan_core::LabelStatus::Created);
    assert_eq!(created2.generation, 2);
    assert_eq!(created2.attempts, 2);
    assert_eq!(shop.carrier.calls(), calls_before + 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn recovery_never_deletes_a_pdf_when_a_concurrent_creation_wins(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());

    // Scenario 1: creation saves the PDF before the recovery transition runs.
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    let mut gate = shop.carrier.gate_next_call();
    let worker_handler = shop.handler(storage.clone());
    let worker_job = job.clone();
    let worker_task = tokio::spawn(async move { worker_handler.handle(&worker_job).await });
    gate.wait_entered().await;

    let hooks = LabelHandlerTestHooks::default();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    hooks.pause_recovery_before_transition(entered.clone(), release.clone());
    let recovery_handler = shop.handler(storage.clone()).with_test_hooks(hooks);
    let recovery_job = job.clone();
    let recovery_task = tokio::spawn(async move { recovery_handler.handle(&recovery_job).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .expect("recovery reached its pre-transition gate");

    // The first worker wins the creation race while the recovery handler is paused.
    gate.release(CallOutcome::Success);
    worker_task.await.unwrap().unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(created.status, gelyan_core::LabelStatus::Created);
    let key = created.label_storage_key.clone().unwrap();
    assert!(storage.contains(&key));

    release.notify_one();
    recovery_task.await.unwrap().unwrap();
    let still = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(still.status, gelyan_core::LabelStatus::Created);
    assert_eq!(still.label_storage_key.as_deref(), Some(key.as_str()));
    assert!(
        storage.contains(&key),
        "the winner's PDF must not be deleted"
    );
    assert_eq!(orphan_row_count(&shop, Some(&key)).await, 0);
    let file = download_shipment_label(&shop.app, storage.as_ref(), label.id)
        .await
        .unwrap();
    assert_eq!(file.bytes, valid_pdf("mondial_relay"));
    assert_eq!(shop.carrier.calls(), 1);

    // Scenario 2: recovery wins first; the late creation must not resurrect the file.
    let (_order2, shipment2) = shop.paid_order_with_shipment().await;
    let label2 = shop.request_label(shipment2, 1_000).await;
    let job2 = shop.claim_label_job().await;
    let key2 = attempt_storage_key(&shop, shipment2, label2.id, 1).await;
    let mut gate2 = shop.carrier.gate_next_call();
    let worker_handler2 = shop.handler(storage.clone());
    let worker_job2 = job2.clone();
    let worker_task2 = tokio::spawn(async move { worker_handler2.handle(&worker_job2).await });
    gate2.wait_entered().await;

    // Recovery wins requested -> uncertain + orphan before any delete.
    run_handler(&shop, &storage, &job2).await.unwrap();
    let recovered = get_shipment_label(&shop.app, label2.id).await.unwrap();
    assert_eq!(recovered.status, gelyan_core::LabelStatus::Uncertain);
    assert_eq!(recovered.failure_category.as_deref(), Some("interrupted"));
    assert_eq!(recovered.attempts, 1);
    assert_eq!(shop.carrier.calls(), 2);
    assert!(!storage.contains(&key2));

    // The first worker finishes late; its result is stale and its file is cleaned up.
    gate2.release(CallOutcome::Success);
    worker_task2.await.unwrap().unwrap();
    let still2 = get_shipment_label(&shop.app, label2.id).await.unwrap();
    assert_eq!(still2.status, gelyan_core::LabelStatus::Uncertain);
    assert_eq!(still2.generation, 1);
    assert_eq!(still2.attempts, 1);
    assert!(
        !storage.contains(&key2),
        "a stale attempt PDF must not survive"
    );
    assert_eq!(orphan_row_count(&shop, Some(&key2)).await, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn void_rollback_keeps_the_file_and_the_orphan_queue_atomic(migrator: PgPool) {
    let shop = Shop::open(&migrator, "chronopost", "pickup").await;
    let storage = Arc::new(MemoryStorage::default());
    let (order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    let key = created.label_storage_key.clone().unwrap();
    assert!(storage.contains(&key));

    // Inject the two failures from P14H-006: the storage delete fails, then the order-history
    // insert aborts the void transaction after the orphan key was inserted.
    storage.set_delete_failure(true);
    sqlx::query(
        "CREATE OR REPLACE FUNCTION test_fail_label_history() RETURNS trigger
         LANGUAGE plpgsql AS $$
         BEGIN
             IF NEW.comment LIKE 'Shipment label % voided%' THEN
                 RAISE EXCEPTION 'injected history failure';
             END IF;
             RETURN NEW;
         END
         $$",
    )
    .execute(&shop.migrator)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER test_fail_label_history
             BEFORE INSERT ON order_status_history
             FOR EACH ROW EXECUTE FUNCTION test_fail_label_history()",
    )
    .execute(&shop.migrator)
    .await
    .unwrap();

    let err = void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Carrier,
        true,
        shop.admin_id,
        Some("Label Admin"),
        None,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, GelyanError::ServiceUnavailableCode { code, .. } if code == "label_cancel_uncertain"),
        "{err:?}"
    );
    assert_eq!(shop.carrier.cancel_calls(), 1);

    let still = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(still.status, gelyan_core::LabelStatus::Created);
    assert_eq!(still.label_storage_key.as_deref(), Some(key.as_str()));
    assert!(still.file_deleted_at.is_none());
    assert!(
        storage.contains(&key),
        "the PDF must still be present after rollback"
    );
    assert_eq!(
        orphan_row_count(&shop, Some(&key)).await,
        0,
        "no orphan row may survive the rolled-back void"
    );
    let tracks: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM shipment_tracks WHERE shipment_id = $1")
            .bind(shipment_id)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    assert_eq!(tracks, 1, "the tracking row survives the rollback");
    let audit: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM order_status_history
          WHERE order_id = $1 AND comment LIKE 'Shipment label % voided%'",
    )
    .bind(order_id)
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(audit, 0);

    // The sweep cannot delete a still-referenced PDF: the orphan queue rolled back with the void.
    let report = purge_due_label_files(&shop.app, storage.as_ref(), T0)
        .await
        .unwrap();
    assert_eq!(report.deleted, 0);
    assert!(storage.contains(&key));

    // Reconcile through an explicit portal confirmation once the local failure is cleared. While
    // the storage outage lasts, the portal path still refuses to void without removing the file.
    sqlx::query("DROP TRIGGER test_fail_label_history ON order_status_history")
        .execute(&shop.migrator)
        .await
        .unwrap();
    let err = void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Portal,
        true,
        shop.admin_id,
        Some("Label Admin"),
        Some("Annulée sur le portail"),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, GelyanError::ServiceUnavailableCode { code, .. } if code == "label_file_delete_failed"),
        "{err:?}"
    );
    assert_eq!(
        get_shipment_label(&shop.app, label.id)
            .await
            .unwrap()
            .status,
        gelyan_core::LabelStatus::Created
    );

    storage.set_delete_failure(false);
    let voided = void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Portal,
        true,
        shop.admin_id,
        Some("Label Admin"),
        Some("Annulée sur le portail"),
    )
    .await
    .unwrap();
    assert_eq!(voided.status, gelyan_core::LabelStatus::Voided);
    assert_eq!(voided.void_mode.as_deref(), Some("portal"));
    assert!(!storage.contains(&key));
    assert_eq!(orphan_row_count(&shop, None).await, 0);
    let tracks: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM shipment_tracks WHERE shipment_id = $1")
            .bind(shipment_id)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    assert_eq!(tracks, 0);
    let audit: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM order_status_history
          WHERE order_id = $1 AND comment LIKE 'Shipment label % voided%'",
    )
    .bind(order_id)
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(audit, 1);
    assert_eq!(
        shop.carrier.cancel_calls(),
        1,
        "portal reconciliation must not call the carrier again"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn void_orphan_insert_failure_rolls_back_the_void(migrator: PgPool) {
    let shop = Shop::open(&migrator, "chronopost", "pickup").await;
    let storage = Arc::new(MemoryStorage::default());
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    let key = created.label_storage_key.clone().unwrap();

    storage.set_delete_failure(true);
    sqlx::query(
        "CREATE OR REPLACE FUNCTION test_fail_label_orphan() RETURNS trigger
         LANGUAGE plpgsql AS $$
         BEGIN
             RAISE EXCEPTION 'injected orphan insert failure';
         END
         $$",
    )
    .execute(&shop.migrator)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER test_fail_label_orphan
             BEFORE INSERT ON label_orphan_files
             FOR EACH ROW EXECUTE FUNCTION test_fail_label_orphan()",
    )
    .execute(&shop.migrator)
    .await
    .unwrap();

    let err = void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Carrier,
        true,
        shop.admin_id,
        Some("Label Admin"),
        None,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, GelyanError::ServiceUnavailableCode { code, .. } if code == "label_cancel_uncertain"),
        "{err:?}"
    );
    let still = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(still.status, gelyan_core::LabelStatus::Created);
    assert!(
        storage.contains(&key),
        "the failed orphan insert must roll the void back"
    );
    assert_eq!(orphan_row_count(&shop, None).await, 0);
    let tracks: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM shipment_tracks WHERE shipment_id = $1")
            .bind(shipment_id)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    assert_eq!(tracks, 1);

    sqlx::query("DROP TRIGGER test_fail_label_orphan ON label_orphan_files")
        .execute(&shop.migrator)
        .await
        .unwrap();
    storage.set_delete_failure(false);
    let voided = void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Portal,
        true,
        shop.admin_id,
        Some("Label Admin"),
        Some("Annulée sur le portail"),
    )
    .await
    .unwrap();
    assert_eq!(voided.status, gelyan_core::LabelStatus::Voided);
    assert!(!storage.contains(&key));
}

#[sqlx::test(migrations = "./migrations")]
async fn portal_void_is_refused_when_the_uncertain_attempt_changed_meanwhile(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    shop.carrier.set_label(LabelBehaviour::Uncertain(
        LabelFailureReason::CarrierUnavailable,
    ));
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    let uncertain = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(uncertain.status, gelyan_core::LabelStatus::Uncertain);
    assert_eq!(uncertain.generation, 1);
    assert_eq!(uncertain.attempts, 1);
    assert_eq!(shop.carrier.calls(), 1);

    // Operator A starts a portal confirmation; it blocks in the storage delete of attempt 1.
    let mut delete_gate = storage.gate_next_delete();
    let void_task = {
        let app = shop.app.clone();
        let labels = shop.labels.clone();
        let storage = storage.clone();
        let admin = shop.admin_id;
        let label_id = label.id;
        tokio::spawn(async move {
            void_shipment_label(
                &app,
                &labels,
                storage.as_ref(),
                label_id,
                LabelVoidMode::Portal,
                true,
                admin,
                Some("Label Admin"),
                None,
            )
            .await
        })
    };
    delete_gate.wait_entered().await;

    // Meanwhile the operator confirms a retry (generation 2) and B fails uncertain.
    let retried = retry_shipment_label(
        &shop.app,
        &shop.labels,
        label.id,
        shop.admin_id,
        Some("Label Admin"),
        Some("Vérifié sur le portail"),
    )
    .await
    .unwrap();
    assert_eq!(retried.generation, 2);
    let job_b = shop.claim_label_job().await;
    assert_ne!(job_b.id, job.id);
    run_handler(&shop, &storage, &job_b).await.unwrap();
    let uncertain_b = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(uncertain_b.status, gelyan_core::LabelStatus::Uncertain);
    assert_eq!(uncertain_b.generation, 2);
    assert_eq!(uncertain_b.attempts, 2);
    assert_eq!(
        uncertain_b.failure_category.as_deref(),
        Some("carrier_unavailable")
    );
    assert_eq!(shop.carrier.calls(), 2);

    // A's stale portal confirmation must not void B's attempt.
    delete_gate.release();
    let err = void_task.await.unwrap().unwrap_err();
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "label_void_not_allowed"),
        "{err:?}"
    );
    let still_b = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(still_b.status, gelyan_core::LabelStatus::Uncertain);
    assert_eq!(still_b.generation, 2);
    assert_eq!(still_b.attempts, 2);
    assert!(still_b.voided_at.is_none());
    assert!(still_b.void_mode.is_none());
    assert_eq!(orphan_row_count(&shop, None).await, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn chronopost_created_label_reconciles_via_portal_after_an_uncertain_carrier_cancel(
    migrator: PgPool,
) {
    let shop = Shop::open(&migrator, "chronopost", "pickup").await;
    let storage = Arc::new(MemoryStorage::default());
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    let key = created.label_storage_key.clone().unwrap();

    // The carrier cancellation answer is ambiguous: the label stays created and downloadable.
    shop.carrier.set_cancel(CancelBehaviour::Uncertain);
    let err = void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Carrier,
        true,
        shop.admin_id,
        Some("Label Admin"),
        None,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, GelyanError::ServiceUnavailableCode { code, .. } if code == "label_cancel_uncertain"),
        "{err:?}"
    );
    let still = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(still.status, gelyan_core::LabelStatus::Created);
    assert!(still.has_live_file());
    assert!(storage.contains(&key));
    assert_eq!(shop.carrier.cancel_calls(), 1);

    // After checking the carrier portal, the operator confirms the cancellation through the
    // portal path on the still-created Chronopost label (the backend reconciliation path).
    let voided = void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Portal,
        true,
        shop.admin_id,
        Some("Label Admin"),
        Some("Annulation constatée sur le portail Chronopost"),
    )
    .await
    .unwrap();
    assert_eq!(voided.status, gelyan_core::LabelStatus::Voided);
    assert_eq!(voided.void_mode.as_deref(), Some("portal"));
    assert!(!storage.contains(&key));
    assert_eq!(
        shop.carrier.cancel_calls(),
        1,
        "portal reconciliation must not trigger a second carrier call"
    );
    let tracks: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM shipment_tracks WHERE shipment_id = $1")
            .bind(shipment_id)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    assert_eq!(tracks, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn save_created_commit_ambiguity_reconciles_instead_of_deleting(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());

    // Case 1: the commit applied but its acknowledgement was lost. Keep the valid PDF.
    let (_order1, shipment1) = shop.paid_order_with_shipment().await;
    let label1 = shop.request_label(shipment1, 1_000).await;
    let job1 = shop.claim_label_job().await;
    let key1 = attempt_storage_key(&shop, shipment1, label1.id, 1).await;
    let hooks1 = LabelHandlerTestHooks::default();
    hooks1.fail_next_save_after_commit();
    run_handler_with_hooks(&shop, &storage, &job1, hooks1)
        .await
        .unwrap();
    let created = get_shipment_label(&shop.app, label1.id).await.unwrap();
    assert_eq!(created.status, gelyan_core::LabelStatus::Created);
    assert_eq!(created.label_storage_key.as_deref(), Some(key1.as_str()));
    assert!(
        storage.contains(&key1),
        "a lost commit acknowledgement must keep the PDF"
    );
    assert_eq!(orphan_row_count(&shop, Some(&key1)).await, 0);
    let tracks: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM shipment_tracks WHERE shipment_id = $1")
            .bind(shipment1)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    assert_eq!(tracks, 1);
    let file = download_shipment_label(&shop.app, storage.as_ref(), label1.id)
        .await
        .unwrap();
    assert_eq!(file.bytes, valid_pdf("mondial_relay"));

    // Case 2: a true rollback leaves the attempt open and uncreated; reconcile closes it as
    // uncertain, queues the orphan and removes the unlinked PDF.
    let (_order2, shipment2) = shop.paid_order_with_shipment().await;
    let label2 = shop.request_label(shipment2, 1_000).await;
    let job2 = shop.claim_label_job().await;
    let key2 = attempt_storage_key(&shop, shipment2, label2.id, 1).await;
    let hooks2 = LabelHandlerTestHooks::default();
    hooks2.fail_next_save_with_rollback();
    run_handler_with_hooks(&shop, &storage, &job2, hooks2)
        .await
        .unwrap();
    let rolled_back = get_shipment_label(&shop.app, label2.id).await.unwrap();
    assert_eq!(rolled_back.status, gelyan_core::LabelStatus::Uncertain);
    assert_eq!(rolled_back.failure_category.as_deref(), Some("interrupted"));
    assert_eq!(rolled_back.attempts, 1);
    assert!(rolled_back.parcel_number.is_none());
    assert!(rolled_back.label_storage_key.is_none());
    assert!(
        !storage.contains(&key2),
        "the rolled-back attempt PDF is cleaned"
    );
    assert_eq!(orphan_row_count(&shop, Some(&key2)).await, 0);
    let tracks: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM shipment_tracks WHERE shipment_id = $1")
            .bind(shipment2)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    assert_eq!(tracks, 0);

    // Case 3: the database state cannot be established. Leave the attempt and file for recovery.
    let (_order3, shipment3) = shop.paid_order_with_shipment().await;
    let label3 = shop.request_label(shipment3, 1_000).await;
    let job3 = shop.claim_label_job().await;
    let key3 = attempt_storage_key(&shop, shipment3, label3.id, 1).await;
    let hooks3 = LabelHandlerTestHooks::default();
    hooks3.fail_next_save_with_rollback();
    hooks3.make_next_reconcile_unavailable();
    let err = run_handler_with_hooks(&shop, &storage, &job3, hooks3)
        .await
        .unwrap_err();
    assert!(matches!(err, GelyanError::Internal { .. }), "{err:?}");
    let pending = get_shipment_label(&shop.app, label3.id).await.unwrap();
    assert_eq!(pending.status, gelyan_core::LabelStatus::Requested);
    assert_eq!(pending.attempts, 1);
    assert!(pending.attempt_started_at.is_some());
    assert!(pending.attempt_finished_at.is_none());
    assert!(
        storage.contains(&key3),
        "without a database answer the PDF must not be deleted"
    );
    assert_eq!(orphan_row_count(&shop, None).await, 0);

    // The maintenance recovery later closes the open attempt and its orphan sweep cleans the file.
    let recovered_at =
        OffsetDateTime::now_utc() + Duration::seconds(LABEL_ATTEMPT_TIMEOUT_SECS + 60);
    let recovery = recover_label_attempts(&shop.app, recovered_at)
        .await
        .unwrap();
    assert!(recovery.attempts_recovered >= 1);
    let recovered = get_shipment_label(&shop.app, label3.id).await.unwrap();
    assert_eq!(recovered.status, gelyan_core::LabelStatus::Uncertain);
    assert_eq!(recovered.failure_category.as_deref(), Some("interrupted"));
    assert_eq!(orphan_row_count(&shop, Some(&key3)).await, 1);
    let swept = purge_due_label_files(&shop.app, storage.as_ref(), T0)
        .await
        .unwrap();
    assert_eq!(swept.deleted, 1);
    assert!(!storage.contains(&key3));
    assert_eq!(orphan_row_count(&shop, Some(&key3)).await, 0);
    assert_eq!(
        get_shipment_label(&shop.app, label3.id)
            .await
            .unwrap()
            .status,
        gelyan_core::LabelStatus::Uncertain
    );
}

/// P14H-007 regression: the reconciliation probe sees `requested` while the winning `created`
/// transaction is still uncommitted; its close then loses (0 rows) once that transaction commits.
/// The losing reconciliation must re-read the reference and keep the winning PDF.
#[sqlx::test(migrations = "./migrations")]
async fn lost_close_reconciliation_keeps_the_winning_created_pdf(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    let key = attempt_storage_key(&shop, shipment_id, label.id, 1).await;
    let pdf = valid_pdf("mondial_relay");
    let sha = hex::encode(Sha256::digest(&pdf));

    let hooks = LabelHandlerTestHooks::default();
    hooks.fail_next_save_with_rollback();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    hooks.pause_reconcile_before_close(entered.clone(), release.clone());

    let reconcile = run_handler_with_hooks(&shop, &storage, &job, hooks);
    let winner = async {
        entered.notified().await;
        let mut tx = shop.app.begin().await.unwrap();
        let row = sqlx::query(
            "SELECT generation, attempts, attempt_started_at
               FROM shipment_labels WHERE id = $1",
        )
        .bind(label.id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let generation: i32 = row.get("generation");
        let attempts: i32 = row.get("attempts");
        let started_at: OffsetDateTime = row.get("attempt_started_at");
        // The winning worker's created row is visible only when it commits; keep the row lock
        // until after the losing reconciliation has attempted its conditional close.
        sqlx::query(
            "UPDATE shipment_labels
                SET status = 'created', parcel_number = 'MR-RACE-0001',
                    label_storage_key = $2, label_sha256 = $3, label_format = 'a4',
                    attempt_finished_at = now(), updated_at = now()
              WHERE id = $1 AND status = 'requested' AND generation = $4
                AND attempts = $5 AND attempt_started_at = $6
              RETURNING id",
        )
        .bind(label.id)
        .bind(&key)
        .bind(&sha)
        .bind(generation)
        .bind(attempts)
        .bind(started_at)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        release.notify_one();
        tokio::time::sleep(std::time::Duration::from_millis(75)).await;
        tx.commit().await.unwrap();
    };
    let (result, ()) = tokio::join!(reconcile, winner);
    result.unwrap();

    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(created.status, gelyan_core::LabelStatus::Created);
    assert_eq!(created.parcel_number.as_deref(), Some("MR-RACE-0001"));
    assert_eq!(created.label_storage_key.as_deref(), Some(key.as_str()));
    assert!(
        storage.contains(&key),
        "losing reconciliation must not delete the winning created PDF"
    );
    assert_eq!(orphan_row_count(&shop, Some(&key)).await, 0);
    let swept = purge_due_label_files(&shop.app, storage.as_ref(), T0)
        .await
        .unwrap();
    assert_eq!(swept.deleted, 0);
    assert!(storage.contains(&key), "sweep must leave a referenced PDF");
    let file = download_shipment_label(&shop.app, storage.as_ref(), label.id)
        .await
        .unwrap();
    assert_eq!(file.bytes, pdf);
}

#[sqlx::test(migrations = "./migrations")]
async fn download_bounds_the_pdf_read_before_verifying_the_digest(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let (_order_id, shipment_id) = shop.paid_order_with_shipment().await;

    // SHA-256 of exactly MAX_LABEL_PDF_BYTES copies of b'x', computed in fixed-size chunks so
    // no big fixture is allocated.
    let mut hasher = Sha256::new();
    let chunk = vec![b'x'; 64 * 1024];
    for _ in 0..(MAX_LABEL_PDF_BYTES / chunk.len()) {
        hasher.update(&chunk);
    }
    let remainder = MAX_LABEL_PDF_BYTES % chunk.len();
    if remainder > 0 {
        hasher.update(&chunk[..remainder]);
    }
    let exact_digest = hex::encode(hasher.finalize());
    let (label_id, key) =
        insert_created_label_with_digest(&shop, shipment_id, &exact_digest, "MR-EXACT-1").await;

    // Exactly the accepted limit: the streamed buffer is accepted and its digest verified.
    let exact_storage = StreamStorage::new(
        &key,
        Some(u64::try_from(MAX_LABEL_PDF_BYTES).unwrap()),
        u64::try_from(MAX_LABEL_PDF_BYTES).unwrap(),
    );
    let file = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        download_shipment_label(&shop.app, &exact_storage, label_id),
    )
    .await
    .expect("the exact-limit read must finish")
    .expect("exact limit accepted");
    assert_eq!(file.bytes.len(), MAX_LABEL_PDF_BYTES);
    assert_eq!(file.sha256, exact_digest);
    assert_eq!(exact_storage.open_calls.load(Ordering::SeqCst), 1);
    assert_eq!(exact_storage.get_calls.load(Ordering::SeqCst), 0);

    // An object reported as one byte over the limit is refused before it is opened or read.
    let oversized_storage = StreamStorage::new(
        &key,
        Some(u64::try_from(MAX_LABEL_PDF_BYTES + 1).unwrap()),
        0,
    );
    let err = download_shipment_label(&shop.app, &oversized_storage, label_id)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "label_integrity_failed"),
        "{err:?}"
    );
    assert_eq!(
        oversized_storage.open_calls.load(Ordering::SeqCst),
        0,
        "an oversized object must be refused from metadata, before any read"
    );
    assert_eq!(oversized_storage.get_calls.load(Ordering::SeqCst), 0);

    // A backend that under-reports the size (or lacks metadata) cannot make the download read an
    // unbounded object: the limit + 1 byte read refuses an endless oversized source.
    let endless_storage = StreamStorage::new(&key, Some(1), u64::MAX);
    let err = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        download_shipment_label(&shop.app, &endless_storage, label_id),
    )
    .await
    .expect("the bounded read must terminate on an endless oversized object")
    .unwrap_err();
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "label_integrity_failed"),
        "{err:?}"
    );
    assert_eq!(endless_storage.open_calls.load(Ordering::SeqCst), 1);
    assert_eq!(endless_storage.get_calls.load(Ordering::SeqCst), 0);

    // The refused rows are still live in the database; no byte of PDF was sent.
    let still = get_shipment_label(&shop.app, label_id).await.unwrap();
    assert!(still.has_live_file());
}

#[sqlx::test(migrations = "./migrations")]
async fn sweep_defers_failing_keys_so_the_101st_is_not_starved(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let (_order_id, template_shipment_id) = shop.paid_order_with_shipment().await;
    let legal_entity_id: Uuid =
        sqlx::query_scalar("SELECT legal_entity_id FROM shipments WHERE id = $1")
            .bind(template_shipment_id)
            .fetch_one(&shop.app)
            .await
            .unwrap();
    let delivered_at = T0 - Duration::days(100);

    // 101 due label files and 101 orphans; only the first 100 of each (in sweep order) fail.
    let mut due_labels = Vec::new();
    let mut orphan_keys = Vec::new();
    let mut failing_keys = Vec::new();
    for index in 0..101_usize {
        let (label_id, key) = create_due_label(
            &shop,
            template_shipment_id,
            index,
            legal_entity_id,
            delivered_at,
        )
        .await;
        if index < 100 {
            failing_keys.push(key.clone());
        }
        due_labels.push((label_id, key));

        let orphan_key = gelyan_core::label_storage_key(
            legal_entity_id,
            Uuid::from_u128(0xbb00_0000 + u128::try_from(index).unwrap()),
            Uuid::from_u128(0xcc00_0000 + u128::try_from(index).unwrap()),
            1,
        );
        let created_at =
            T0 - Duration::seconds(1_000) + Duration::seconds(i64::try_from(index).unwrap());
        sqlx::query(
            "INSERT INTO label_orphan_files (storage_key, label_id, created_at)
             VALUES ($1, $2, $3)",
        )
        .bind(&orphan_key)
        .bind(Uuid::from_u128(
            0xcc00_0000 + u128::try_from(index).unwrap(),
        ))
        .bind(created_at)
        .execute(&shop.app)
        .await
        .unwrap();
        if index < 100 {
            failing_keys.push(orphan_key.clone());
        }
        orphan_keys.push(orphan_key);
    }
    storage.set_delete_failures_for_keys(failing_keys);

    // Run 1: the first page of each source (100 keys) fails and is deferred; the 101st waits.
    let first = purge_due_label_files(&shop.app, storage.as_ref(), T0)
        .await
        .unwrap();
    assert_eq!(first.deleted, 0);
    assert_eq!(first.failures, 200);
    assert_eq!(first.scanned, 200);
    let still_due = get_shipment_label(&shop.app, due_labels[100].0)
        .await
        .unwrap();
    assert!(still_due.has_live_file());
    assert_eq!(orphan_row_count(&shop, Some(&orphan_keys[100])).await, 1);
    let deferred: (i32, Option<OffsetDateTime>, Option<OffsetDateTime>) = sqlx::query_as(
        "SELECT file_cleanup_attempts, file_cleanup_last_attempt_at,
                file_cleanup_next_attempt_at
           FROM shipment_labels WHERE id = $1",
    )
    .bind(due_labels[0].0)
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(deferred.0, 1);
    assert_eq!(deferred.1, Some(T0));
    assert_eq!(deferred.2, Some(T0 + Duration::seconds(300)));
    let deferred_orphan: (i32, Option<OffsetDateTime>, Option<OffsetDateTime>) = sqlx::query_as(
        "SELECT cleanup_attempts, last_attempt_at, next_attempt_at
           FROM label_orphan_files WHERE storage_key = $1",
    )
    .bind(&orphan_keys[0])
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(deferred_orphan.0, 1);
    assert_eq!(deferred_orphan.1, Some(T0));
    assert_eq!(deferred_orphan.2, Some(T0 + Duration::seconds(300)));

    // Run 2: the 100 failing keys are deferred, so the 101st of each source is processed first.
    let second = purge_due_label_files(&shop.app, storage.as_ref(), T0)
        .await
        .unwrap();
    assert_eq!(second.deleted, 2, "the 101st due file and the 101st orphan");
    assert_eq!(second.failures, 0);
    assert_eq!(second.scanned, 2);
    let cleared = get_shipment_label(&shop.app, due_labels[100].0)
        .await
        .unwrap();
    assert!(cleared.label_storage_key.is_none());
    assert_eq!(cleared.file_deleted_at, Some(T0));
    assert_eq!(orphan_row_count(&shop, Some(&orphan_keys[100])).await, 0);
    assert_eq!(
        orphan_row_count(&shop, Some(&orphan_keys[0])).await,
        1,
        "the deferred orphans stay queued"
    );

    // Run 3: nothing is eligible and the sweep returns without looping.
    let third = purge_due_label_files(&shop.app, storage.as_ref(), T0)
        .await
        .unwrap();
    assert_eq!(third.scanned, 0);
    assert_eq!(third.deleted, 0);
    assert_eq!(third.failures, 0);

    // Run 4: once the storage recovers and the backoff elapsed, the 200 deferred keys are deleted.
    storage.set_delete_failures_for_keys(Vec::<String>::new());
    let later = T0 + Duration::seconds(LABEL_CLEANUP_RETRY_MAX_SECS + 60);
    let fourth = purge_due_label_files(&shop.app, storage.as_ref(), later)
        .await
        .unwrap();
    assert_eq!(fourth.failures, 0);
    assert_eq!(fourth.deleted, 200);
    for (label_id, _) in &due_labels[..100] {
        let row = get_shipment_label(&shop.app, *label_id).await.unwrap();
        assert!(row.label_storage_key.is_none());
        assert_eq!(row.file_deleted_at, Some(later));
    }
    assert_eq!(orphan_row_count(&shop, None).await, 0);

    // Run 5: idempotent, no infinite loop.
    let fifth = purge_due_label_files(&shop.app, storage.as_ref(), later)
        .await
        .unwrap();
    assert_eq!(fifth.scanned, 0);
    assert_eq!(fifth.deleted, 0);

    // Bounded pagination without failures: 101 healthy orphans are all removed in one sweep.
    for index in 0..101_usize {
        let orphan_key = gelyan_core::label_storage_key(
            legal_entity_id,
            Uuid::from_u128(0xdd00_0000 + u128::try_from(index).unwrap()),
            Uuid::from_u128(0xee00_0000 + u128::try_from(index).unwrap()),
            1,
        );
        sqlx::query(
            "INSERT INTO label_orphan_files (storage_key, label_id, created_at)
             VALUES ($1, $2, $3)",
        )
        .bind(&orphan_key)
        .bind(Uuid::from_u128(
            0xee00_0000 + u128::try_from(index).unwrap(),
        ))
        .bind(later - Duration::seconds(1_000) + Duration::seconds(i64::try_from(index).unwrap()))
        .execute(&shop.app)
        .await
        .unwrap();
    }
    let healthy = purge_due_label_files(&shop.app, storage.as_ref(), later)
        .await
        .unwrap();
    assert_eq!(healthy.failures, 0);
    assert_eq!(healthy.deleted, 101);
    assert_eq!(healthy.scanned, 101);
    assert_eq!(orphan_row_count(&shop, None).await, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn r5d_export_applies_the_recipient_filter_to_created_and_voided_labels(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let privacy = connect_as_privacy(&migrator).await;
    let admin = create_test_admin(&migrator, "super_admin").await;
    let admin_email: String = sqlx::query_scalar("SELECT email FROM admin_users WHERE id = $1")
        .bind(admin)
        .fetch_one(&migrator)
        .await
        .unwrap();
    handling::grant_privacy_access(&privacy, admin, &admin_email, None, "DPO de test")
        .await
        .unwrap();
    let (order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    let parcel = created.parcel_number.clone().unwrap();
    let (channel_id, store_id, legal_entity_id): (Uuid, Uuid, Uuid) = sqlx::query_as(
        "SELECT o.channel_id, o.store_id, o.legal_entity_id FROM orders o WHERE o.id = $1",
    )
    .bind(order_id)
    .fetch_one(&migrator)
    .await
    .unwrap();
    let request_id: Uuid = sqlx::query_scalar(
        "INSERT INTO privacy_requests
             (legal_entity_id, channel_id, store_id, rights, origin, filed_by,
              given_name, family_name, reply_email)
         VALUES ($1, $2, $3, ARRAY['access', 'portability'], 'assisted', $4,
                 'Camille', 'Laurent', 'relais@example.test')
         RETURNING id",
    )
    .bind(legal_entity_id)
    .bind(channel_id)
    .bind(store_id)
    .bind(admin)
    .fetch_one(&privacy)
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
    .bind(admin)
    .execute(&migrator)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO privacy_request_records
             (request_id, record_type, record_id, basis, decision, note, decided_by, decided_at)
         VALUES ($1, 'order', $2, 'handler', 'included', 'Commande de test', $3, transaction_timestamp())",
    )
    .bind(request_id)
    .bind(order_id)
    .bind(admin)
    .execute(&migrator)
    .await
    .unwrap();

    let export = || async {
        sqlx::query_scalar::<_, Value>("SELECT privacy_subject_shipment_labels($1, $2)")
            .bind(request_id)
            .bind(admin)
            .fetch_one(&privacy)
            .await
            .unwrap()
    };
    // Same recipient as the buyer: the label metadata is included.
    let exported = export().await;
    assert_eq!(exported[0]["parcel_number"], json!(parcel));

    // Gift recipient (different name): neither tracking nor label metadata is the buyer's data.
    sqlx::query(
        "UPDATE shipments
            SET shipping_address_snapshot = jsonb_set(
                    jsonb_set(shipping_address_snapshot, '{first_name}', to_jsonb('Jean'::text)),
                    '{last_name}', to_jsonb('Test'::text))
          WHERE id = $1",
    )
    .bind(shipment_id)
    .execute(&migrator)
    .await
    .unwrap();
    assert_eq!(export().await, json!([]));
    // Restore the buyer's own recipient and void the label: a voided label stays in the export.
    sqlx::query(
        "UPDATE shipments
            SET shipping_address_snapshot = jsonb_set(
                    jsonb_set(shipping_address_snapshot, '{first_name}', to_jsonb('Camille'::text)),
                    '{last_name}', to_jsonb('Laurent'::text))
          WHERE id = $1",
    )
    .bind(shipment_id)
    .execute(&migrator)
    .await
    .unwrap();
    void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Portal,
        true,
        admin,
        Some("Label Admin"),
        Some("Annulée sur le portail"),
    )
    .await
    .unwrap();
    let after_void = export().await;
    assert_eq!(after_void[0]["status"], json!("voided"));
    assert_eq!(after_void[0]["parcel_number"], json!(parcel));
    sqlx::query(
        "UPDATE shipments
            SET shipping_address_snapshot = jsonb_set(
                    jsonb_set(shipping_address_snapshot, '{first_name}', to_jsonb('Jean'::text)),
                    '{last_name}', to_jsonb('Test'::text))
          WHERE id = $1",
    )
    .bind(shipment_id)
    .execute(&migrator)
    .await
    .unwrap();
    assert_eq!(export().await, json!([]));
}

#[sqlx::test(migrations = "./migrations")]
async fn r5d_anonymization_clears_label_recipient_data(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let (order_id, shipment_id) = shop.paid_order_with_shipment().await;
    // Reach a label that carries both a retry reason and a void reason, then anonymise the order.
    shop.carrier
        .set_label(LabelBehaviour::Uncertain(LabelFailureReason::InvalidPdf));
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    let retry_reason = "Note interne : M. Dupont, 06 00 00 00 00";
    let retried = retry_shipment_label(
        &shop.app,
        &shop.labels,
        label.id,
        shop.admin_id,
        Some("Label Admin"),
        Some(retry_reason),
    )
    .await
    .unwrap();
    assert_eq!(retried.operator_retry_reason.as_deref(), Some(retry_reason));
    shop.carrier.set_label(LabelBehaviour::Success);
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    let digest = created.label_sha256.clone().unwrap();
    let void_reason = "Annulée sur le portail pour M. Dupont";
    let voided = void_shipment_label(
        &shop.app,
        &shop.labels,
        storage.as_ref(),
        label.id,
        LabelVoidMode::Portal,
        true,
        shop.admin_id,
        Some("Label Admin"),
        Some(void_reason),
    )
    .await
    .unwrap();
    assert_eq!(voided.void_reason.as_deref(), Some(void_reason));
    assert!(voided.parcel_number.is_some());

    // Owner-side clock fixture: the retention trigger refuses to shorten a live order.
    let mut tx = migrator.begin().await.unwrap();
    sqlx::query("ALTER TABLE orders DISABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE orders
            SET created_at = now() - interval '11 years',
                retention_until = now() - interval '1 day'
          WHERE id = $1",
    )
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("ALTER TABLE orders ENABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let anonymized: bool = sqlx::query_scalar("SELECT privacy_anonymize_order($1)")
        .bind(order_id)
        .fetch_one(&migrator)
        .await
        .unwrap();
    assert!(anonymized);
    let row = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert_eq!(row.status, gelyan_core::LabelStatus::Voided);
    assert!(row.parcel_number.is_none(), "parcel number must be wiped");
    assert!(
        row.operator_retry_reason.is_none(),
        "retry note must be wiped"
    );
    assert!(row.void_reason.is_none(), "void note must be wiped");
    assert_eq!(row.label_sha256.as_deref(), Some(digest.as_str()));
    assert!(
        row.label_format.is_some(),
        "format stays as non-nominative audit"
    );
    let anonymized_at: Option<OffsetDateTime> =
        sqlx::query_scalar("SELECT anonymized_at FROM shipment_labels WHERE id = $1")
            .bind(label.id)
            .fetch_one(&migrator)
            .await
            .unwrap();
    assert!(anonymized_at.is_some());
}

#[sqlx::test(migrations = "./migrations")]
async fn bulk_generation_refuses_a_partial_unknown_weight(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let second_product: Uuid = sqlx::query_scalar(
        "SELECT id FROM products
          WHERE id <> $1 AND product_type NOT IN ('virtual', 'downloadable')
            AND status = 'active' AND weight_grams IS NOT NULL
          ORDER BY id LIMIT 1",
    )
    .bind(shop.product_id)
    .fetch_one(&shop.app)
    .await
    .unwrap();
    let token = add_cart_item_with_services(
        &shop.app,
        None,
        None,
        shop.product_id,
        Decimal::ONE,
        json!({}),
        &shop.string_carriers,
        &[],
    )
    .await
    .unwrap()
    .cart_token
    .unwrap();
    let token = add_cart_item_with_services(
        &shop.app,
        Some(&token),
        None,
        second_product,
        Decimal::ONE,
        json!({}),
        &shop.string_carriers,
        &[],
    )
    .await
    .unwrap()
    .cart_token
    .unwrap();
    let selected = select_cart_shipping_method_with_pickup(
        &shop.app,
        &token,
        shop.carrier.code,
        shop.carrier.method,
        Some(POINT),
        Some("FR"),
        Some(T0),
        &shop.string_carriers,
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
        &shop.app,
        &PlaceOrderInput {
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
        &shop.string_carriers,
        None,
        &[],
        &CheckoutAccount {
            customer_id: None,
            tracking_key: Some(AccountTokenKey::new([9; 32])),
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
    let detail = gelyan_core::get_admin_order_detail(&shop.app, placed.order_id)
        .await
        .unwrap();
    confirm_bank_transfer(
        &shop.app,
        placed.order_id,
        &ConfirmBankTransferInput {
            received_amount: detail.grand_total,
            bank_reference: Some(format!("VIR-{}", placed.order_number)),
            received_at: Some(T0),
            comment: None,
            admin_id: Some(shop.admin_id),
        },
    )
    .await
    .unwrap();
    let shipment = create_shipment(
        &shop.app,
        placed.order_id,
        &CreateShipmentInput {
            items: Some(
                detail
                    .items
                    .iter()
                    .map(|item| ShipmentItemInput {
                        order_item_id: item.id,
                        qty: Decimal::ONE,
                    })
                    .collect(),
            ),
            source_code: Some("default".to_owned()),
            carrier_code: None,
            method_code: None,
            mark_as_shipped: false,
            tracks: vec![],
            comment: None,
            actor_admin_id: Some(shop.admin_id),
            actor_name: Some("Label Admin".to_owned()),
        },
    )
    .await
    .unwrap();

    // One physical line has an unknown weight: bulk must not label the parcel with the weight of
    // the other line alone (P14H-015).
    sqlx::query("UPDATE products SET weight_grams = 0 WHERE id = $1")
        .bind(second_product)
        .execute(&migrator)
        .await
        .unwrap();
    let outcomes = request_labels_for_orders(
        &shop.app,
        &shop.labels,
        &[placed.order_id],
        shop.admin_id,
        Some("Label Admin"),
    )
    .await
    .unwrap();
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0].status, "rejected");
    assert!(
        outcomes[0]
            .message
            .as_deref()
            .is_some_and(|message| message.contains("Poids")),
        "{:?}",
        outcomes[0].message
    );
    assert!(
        list_shipment_labels(&shop.app, shipment.id)
            .await
            .unwrap()
            .is_empty()
    );
    let jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM async_jobs
          WHERE job_type = 'shipping.create_label' AND payload ->> 'shipment_id' = $1",
    )
    .bind(shipment.id.to_string())
    .fetch_one(&migrator)
    .await
    .unwrap();
    assert_eq!(jobs, 0, "no job for the incomplete parcel");

    // With both physical weights known, the same bulk request is accepted.
    sqlx::query("UPDATE products SET weight_grams = 250 WHERE id = $1")
        .bind(second_product)
        .execute(&migrator)
        .await
        .unwrap();
    let accepted = request_labels_for_orders(
        &shop.app,
        &shop.labels,
        &[placed.order_id],
        shop.admin_id,
        Some("Label Admin"),
    )
    .await
    .unwrap();
    assert_eq!(accepted[0].status, "requested", "{:?}", accepted[0]);
}

#[sqlx::test(migrations = "./migrations")]
async fn offline_journal_replay_purges_restored_label_files_and_orphans(migrator: PgPool) {
    let shop = Shop::open(&migrator, "mondial_relay", "relay").await;
    let storage = Arc::new(MemoryStorage::default());
    let (order_id, shipment_id) = shop.paid_order_with_shipment().await;
    let label = shop.request_label(shipment_id, 1_000).await;
    let job = shop.claim_label_job().await;
    run_handler(&shop, &storage, &job).await.unwrap();
    let created = get_shipment_label(&shop.app, label.id).await.unwrap();
    let key = created.label_storage_key.clone().unwrap();
    let legal_entity_id: Uuid =
        sqlx::query_scalar("SELECT legal_entity_id FROM shipments WHERE id = $1")
            .bind(shipment_id)
            .fetch_one(&migrator)
            .await
            .unwrap();
    let orphan_key = gelyan_core::label_storage_key(legal_entity_id, shipment_id, label.id, 2);
    storage
        .put(&orphan_key, valid_pdf("restored-orphan"), "application/pdf")
        .await
        .unwrap();
    sqlx::query("INSERT INTO label_orphan_files (storage_key, label_id) VALUES ($1, $2)")
        .bind(&orphan_key)
        .bind(label.id)
        .execute(&migrator)
        .await
        .unwrap();

    // A backup taken before erasure may restore the PDF and the orphan row; replaying the
    // journal must purge both before the shop reopens (P14H-010).
    let journal = vec![JournalEntry {
        seq: 1,
        action: "order_restricted".to_owned(),
        target_id: order_id,
    }];
    replay_journal(&migrator, storage.as_ref(), &journal)
        .await
        .unwrap();
    assert!(!storage.contains(&key), "restored label PDF removed");
    assert!(
        !storage.contains(&orphan_key),
        "restored orphan PDF removed"
    );
    let row = get_shipment_label(&shop.app, label.id).await.unwrap();
    assert!(row.label_storage_key.is_none());
    assert!(row.file_deleted_at.is_some());
    let orphans: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM label_orphan_files")
        .fetch_one(&migrator)
        .await
        .unwrap();
    assert_eq!(orphans, 0);
    // Replay is idempotent.
    replay_journal(&migrator, storage.as_ref(), &journal)
        .await
        .unwrap();
    assert!(!storage.contains(&key));
}

/// P14H-008 regression: the real worker maintenance pass removes stale `.tmp-*` siblings under
/// `shipping-labels/` (including one whose key is no longer referenced) while keeping a fresh
/// temp that may belong to an active write and a final PDF.
#[sqlx::test(migrations = "./migrations")]
async fn worker_maintenance_sweeps_only_abandoned_label_temps(migrator: PgPool) {
    let dir = std::env::temp_dir().join(format!("gelyan-label-temp-{}", Uuid::now_v7()));
    let storage: Arc<dyn MediaStorage> = Arc::new(LocalMediaStorage::new(dir.clone()));
    let registry = gelyan_ext::GelyanBuilder::new()
        .with_media_storage(storage)
        .build()
        .expect("registry");
    let worker = AsyncWorker::new(
        migrator.clone(),
        WorkerConfig {
            run_maintenance: true,
            sitemap_builds: false,
            ..WorkerConfig::default()
        },
        &registry,
    );
    let label_dir = dir.join("shipping-labels").join("le").join("shipment");
    tokio::fs::create_dir_all(&label_dir).await.unwrap();
    let old_temp = label_dir.join(".tmp-old");
    let fresh_temp = label_dir.join(".tmp-fresh");
    let final_pdf = label_dir.join("final.pdf");
    tokio::fs::write(&old_temp, b"old").await.unwrap();
    tokio::fs::write(&fresh_temp, b"fresh").await.unwrap();
    tokio::fs::write(&final_pdf, b"final").await.unwrap();
    let old_time = std::time::SystemTime::now()
        - std::time::Duration::from_secs(LOCAL_LABEL_TEMP_STALE_AFTER_SECS + 600);
    std::fs::File::options()
        .write(true)
        .open(&old_temp)
        .unwrap()
        .set_modified(old_time)
        .unwrap();
    std::fs::File::options()
        .write(true)
        .open(&final_pdf)
        .unwrap()
        .set_modified(old_time)
        .unwrap();

    // Trigger the real maintenance pass; it must run the bounded temp sweep itself.
    worker.run_maintenance_tick(0).await;

    assert!(
        !old_temp.exists(),
        "the maintenance pass removes a stale abandoned temp file"
    );
    assert!(
        fresh_temp.exists(),
        "a fresh temp may belong to an active write and must be kept"
    );
    assert!(
        final_pdf.exists(),
        "the temp sweep never touches a final label PDF"
    );
    std::fs::remove_dir_all(&dir).ok();
}
