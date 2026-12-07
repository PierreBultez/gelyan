//! Sprint 2 `#[sqlx::test]` integration suite executed under least-privilege `gelyan_app`
//! on native PostgreSQL 18+:
//! - Config scope inheritance (`Store -> Channel -> Global -> Rust schema default`) + AES-256-GCM secrets
//! - `GelyanBuilder`, `CartHook`, `CheckoutHook`, `OrderEventSubscriber`, `extension_data`
//! - Admin Auth (`Argon2id`, case-insensitive email, brute-force lockout, sessions & revocation)
//! - `SKIP LOCKED` async worker concurrency, retry/backoff/dead-letter, and unpaid order expiration

use std::net::{IpAddr, Ipv4Addr};
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use gelyan_core::{
    AsyncJobHandler, AsyncWorker, ClaimedAsyncJob, ConfigService, ConfigValueSource,
    ConfigValueUpdate, CreateAdminInput, MAX_FAILED_LOGIN_ATTEMPTS, MasterKey, PlaceOrderInput,
    WorkerConfig, WorkerStepOutcome, add_cart_item_with_hooks, authenticate_admin,
    create_admin_user, enqueue_async_job, get_admin_order_detail, install_demo_data,
    place_order_with_hooks, revoke_admin_session, seed_baseline, sweep_expired_unpaid_orders,
    verify_admin_session,
};
use gelyan_ext::{
    CartHook, CartHookContext, CheckoutHook, CheckoutHookContext, ConfigResolver, GelyanBuilder,
    GelyanModule, OrderEvent, OrderEventSubscriber,
};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{
    Address, ConfigFieldSchema, ConfigFieldType, ConfigSectionSchema, CurrencyCode, GelyanError,
    Money, OrderStatus, Scope, ScopeLevel,
};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tokio::sync::Barrier;
use uuid::Uuid;

async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    PgPoolOptions::new()
        .max_connections(24)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(connect_options)
        .await
        .expect("gelyan_app pool")
}

struct StoreScopedSampleModule;

impl GelyanModule for StoreScopedSampleModule {
    fn id(&self) -> &'static str {
        "sample_store_mod"
    }

    fn name(&self) -> &'static str {
        "Sample Store Module"
    }

    fn version(&self) -> &'static str {
        "0.1.0"
    }

    fn config_sections(&self) -> Vec<ConfigSectionSchema> {
        vec![ConfigSectionSchema {
            module_id: "sample_store_mod".to_owned(),
            section_id: "general".to_owned(),
            label: "Sample Store Settings".to_owned(),
            description: None,
            scope_level: ScopeLevel::Store,
            category: Default::default(),
            order: 0,
            i18n: std::collections::BTreeMap::new(),
            fields: vec![
                ConfigFieldSchema {
                    path: "banner_text".to_owned(),
                    label: "Banner Text".to_owned(),
                    description: None,
                    field_type: ConfigFieldType::Text,
                    required: false,
                    default_value: Some(json!("Default Banner")),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: std::collections::BTreeMap::new(),
                },
                ConfigFieldSchema {
                    path: "api_secret".to_owned(),
                    label: "API Secret".to_owned(),
                    description: None,
                    field_type: ConfigFieldType::Secret,
                    required: false,
                    default_value: None,
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: std::collections::BTreeMap::new(),
                },
            ],
        }]
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn config_scope_inheritance_and_aes_gcm_secret_encryption_under_gelyan_app(pool: PgPool) {
    let seeded = seed_baseline(&pool).await.expect("seed");
    let app_pool = connect_as_gelyan_app(&pool).await;

    let master_key = MasterKey::generate();
    let registry = GelyanBuilder::new()
        .register_module(Arc::new(BankTransferProvider::demo()))
        .register_module(Arc::new(StoreScopedSampleModule))
        .build()
        .expect("builder must validate schemas");

    let cfg = ConfigService::from_registry(app_pool.clone(), master_key, &registry);

    // 1. Initially, store scope resolves Rust schema default ("Default Banner") and unset secret.
    let initial = cfg
        .get_resolved_values(Scope::Store(seeded.store_id))
        .await
        .expect("resolve initial");
    let banner = initial
        .iter()
        .find(|e| e.module_id == "sample_store_mod" && e.path == "banner_text")
        .expect("banner_text field");
    assert_eq!(banner.value, Some(json!("Default Banner")));
    assert_eq!(banner.source, ConfigValueSource::Default);
    assert!(banner.is_inherited);

    let secret_entry = initial
        .iter()
        .find(|e| e.module_id == "sample_store_mod" && e.path == "api_secret")
        .expect("api_secret field");
    assert!(secret_entry.is_secret);
    assert!(!secret_entry.secret_configured);
    assert!(secret_entry.value.is_none());

    // 2. Set Global override + Global secret -> Store inherits Global.
    cfg.update_values(
        Scope::Global,
        &[
            ConfigValueUpdate {
                module_id: "sample_store_mod".to_owned(),
                path: "banner_text".to_owned(),
                value: Some(json!("Global Banner")),
                inherit: false,
            },
            ConfigValueUpdate {
                module_id: "sample_store_mod".to_owned(),
                path: "api_secret".to_owned(),
                value: Some(json!("sk_test_global_secret_123")),
                inherit: false,
            },
        ],
    )
    .await
    .expect("update global");

    let from_store = cfg
        .get_resolved_values(Scope::Store(seeded.store_id))
        .await
        .expect("resolve store after global");
    let banner = from_store.iter().find(|e| e.path == "banner_text").unwrap();
    assert_eq!(banner.value, Some(json!("Global Banner")));
    assert_eq!(banner.source, ConfigValueSource::Global);
    assert!(banner.is_inherited);

    let secret_entry = from_store.iter().find(|e| e.path == "api_secret").unwrap();
    assert!(secret_entry.secret_configured);
    assert!(
        secret_entry.value.is_none(),
        "API resolved config MUST NEVER expose plaintext secret"
    );
    assert_eq!(secret_entry.source, ConfigValueSource::Global);

    // Raw DB row must have value_json IS NULL and encrypted_value NOT containing plaintext.
    let raw_secret: (Option<serde_json::Value>, Option<Vec<u8>>) = sqlx::query_as(
        "SELECT value_json, encrypted_value FROM config_values WHERE module_id = 'sample_store_mod' AND path = 'api_secret'",
    )
    .fetch_one(&app_pool)
    .await
    .expect("fetch raw secret row");
    assert!(raw_secret.0.is_none());
    let cipher_bytes = raw_secret.1.expect("encrypted_value must be set");
    assert!(!cipher_bytes.windows(7).any(|w| w == b"sk_test"));

    // Internal ConfigResolver decrypts the inherited secret cleanly!
    assert_eq!(
        cfg.get_secret(
            Scope::Store(seeded.store_id),
            "sample_store_mod",
            "api_secret"
        )
        .await
        .unwrap()
        .as_deref(),
        Some("sk_test_global_secret_123")
    );

    // 3. Channel override beats Global; Store override beats Channel!
    cfg.update_values(
        Scope::Channel(seeded.channel_id),
        &[ConfigValueUpdate {
            module_id: "sample_store_mod".to_owned(),
            path: "banner_text".to_owned(),
            value: Some(json!("Channel Banner")),
            inherit: false,
        }],
    )
    .await
    .expect("update channel");

    assert_eq!(
        cfg.get_value(
            Scope::Store(seeded.store_id),
            "sample_store_mod",
            "banner_text"
        )
        .await
        .unwrap(),
        Some(json!("Channel Banner"))
    );

    cfg.update_values(
        Scope::Store(seeded.store_id),
        &[
            ConfigValueUpdate {
                module_id: "sample_store_mod".to_owned(),
                path: "banner_text".to_owned(),
                value: Some(json!("Store Banner")),
                inherit: false,
            },
            ConfigValueUpdate {
                module_id: "sample_store_mod".to_owned(),
                path: "api_secret".to_owned(),
                value: Some(json!("sk_test_store_override_999")),
                inherit: false,
            },
        ],
    )
    .await
    .expect("update store");

    assert_eq!(
        cfg.get_value(
            Scope::Store(seeded.store_id),
            "sample_store_mod",
            "banner_text"
        )
        .await
        .unwrap(),
        Some(json!("Store Banner"))
    );
    assert_eq!(
        cfg.get_secret(
            Scope::Store(seeded.store_id),
            "sample_store_mod",
            "api_secret"
        )
        .await
        .unwrap()
        .as_deref(),
        Some("sk_test_store_override_999")
    );

    // 4. Leaving secret empty/None on update preserves existing secret!
    cfg.update_values(
        Scope::Store(seeded.store_id),
        &[ConfigValueUpdate {
            module_id: "sample_store_mod".to_owned(),
            path: "api_secret".to_owned(),
            value: Some(json!("")),
            inherit: false,
        }],
    )
    .await
    .expect("empty secret leaves existing unchanged");
    assert_eq!(
        cfg.get_secret(
            Scope::Store(seeded.store_id),
            "sample_store_mod",
            "api_secret"
        )
        .await
        .unwrap()
        .as_deref(),
        Some("sk_test_store_override_999")
    );

    // 5. Reverting Store override with `inherit: true` falls back to Channel / Global cleanly.
    cfg.update_values(
        Scope::Store(seeded.store_id),
        &[ConfigValueUpdate {
            module_id: "sample_store_mod".to_owned(),
            path: "banner_text".to_owned(),
            value: None,
            inherit: true,
        }],
    )
    .await
    .expect("revert to inherited");
    assert_eq!(
        cfg.get_value(
            Scope::Store(seeded.store_id),
            "sample_store_mod",
            "banner_text"
        )
        .await
        .unwrap(),
        Some(json!("Channel Banner"))
    );

    // 6. BankTransferProvider wired to ConfigService honors live channel overrides (expiration_days = 14).
    cfg.update_values(
        Scope::Channel(seeded.channel_id),
        &[ConfigValueUpdate {
            module_id: "bank_transfer".to_owned(),
            path: "expiration_days".to_owned(),
            value: Some(json!(14)),
            inherit: false,
        }],
    )
    .await
    .expect("update bank transfer expiration_days");
    let bt = BankTransferProvider::demo().with_config_resolver(Arc::new(cfg));
    let resolved_bt = bt
        .resolve_config_for_channel(seeded.channel_id)
        .await
        .expect("resolve bank transfer");
    assert_eq!(resolved_bt.expiration_days, 14);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn admin_auth_case_insensitive_lockout_and_session_revocation(pool: PgPool) {
    let app_pool = connect_as_gelyan_app(&pool).await;

    let created = create_admin_user(
        &app_pool,
        &CreateAdminInput {
            email: "Founder@Gelyan.Example".to_owned(),
            password: "SuperSecurePassword!2026".to_owned(),
            first_name: "Marie".to_owned(),
            last_name: "Curie".to_owned(),
            role_code: "super_admin".to_owned(),
        },
    )
    .await
    .expect("create admin");

    // Duplicate email with different case must fail with 409 conflict.
    let dup = create_admin_user(
        &app_pool,
        &CreateAdminInput {
            email: "founder@gelyan.example".to_owned(),
            password: "AnotherSecurePassword!2026".to_owned(),
            first_name: "Dup".to_owned(),
            last_name: "User".to_owned(),
            role_code: "admin".to_owned(),
        },
    )
    .await;
    assert!(
        matches!(dup, Err(GelyanError::Conflict { ref code, .. }) if code == "admin_email_already_exists")
    );

    // Trigger per-(account, IP) brute-force lockout after MAX_FAILED_LOGIN_ATTEMPTS failures from attacker IP.
    let attacker_ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 10));
    let legitimate_ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 42));
    for attempt in 1..=MAX_FAILED_LOGIN_ATTEMPTS {
        let res = authenticate_admin(
            &app_pool,
            "FOUNDER@gelyan.example",
            "WrongPassword!999",
            Some(attacker_ip),
            Some("TestAgent/1.0"),
            12,
        )
        .await;
        // Every failure (including the one that triggers the lockout) returns the same generic
        // 401 so responses never reveal whether an account exists or is locked.
        assert!(
            matches!(res, Err(GelyanError::Unauthorized { .. })),
            "attempt {attempt} must return generic 401"
        );
    }
    let ip_locked_until: Option<time::OffsetDateTime> = sqlx::query_scalar(
        "SELECT locked_until FROM admin_login_lockouts WHERE admin_user_id = $1 AND client_ip = '198.51.100.10/32'::cidr",
    )
    .bind(created.id)
    .fetch_one(&app_pool)
    .await
    .expect("ip locked_until");
    assert!(
        ip_locked_until.is_some(),
        "5th failure from attacker IP must lock that (account, IP) pair"
    );
    let global_locked_until: Option<time::OffsetDateTime> =
        sqlx::query_scalar("SELECT locked_until FROM admin_users WHERE id = $1")
            .bind(created.id)
            .fetch_one(&app_pool)
            .await
            .expect("global locked_until");
    assert!(
        global_locked_until.is_none(),
        "automatic IP lockout must NOT set account-wide admin_users.locked_until (S7)"
    );

    // Even with the right password, the locked attacker IP MUST be rejected until locked_until passes.
    let locked_try = authenticate_admin(
        &app_pool,
        "founder@gelyan.example",
        "SuperSecurePassword!2026",
        Some(attacker_ip),
        None,
        12,
    )
    .await;
    assert!(
        matches!(locked_try, Err(GelyanError::Unauthorized { .. })),
        "locked (account, IP) must be rejected with the same generic 401 as a wrong password"
    );

    // S7 anti-DoS guarantee: the legitimate admin logging in from a DIFFERENT IP is NOT locked out!
    let legit_login = authenticate_admin(
        &app_pool,
        "founder@gelyan.example",
        "SuperSecurePassword!2026",
        Some(legitimate_ip),
        Some("GelyanAdmin/2.0"),
        12,
    )
    .await
    .expect("legitimate admin from another IP must not be locked out by attacker IP");
    assert_eq!(legit_login.admin.id, created.id);
    assert!(
        revoke_admin_session(&app_pool, &legit_login.session_token)
            .await
            .expect("revoke legit session")
    );

    // IPv6 host rotation inside the same /64 shares a single lockout bucket (S7).
    for host in 1..=u16::try_from(MAX_FAILED_LOGIN_ATTEMPTS).unwrap() {
        let ipv6_attacker: IpAddr = format!("2001:db8:cafe:1::{host}").parse().unwrap();
        let res = authenticate_admin(
            &app_pool,
            "founder@gelyan.example",
            "WrongPassword!999",
            Some(ipv6_attacker),
            None,
            12,
        )
        .await;
        assert!(matches!(res, Err(GelyanError::Unauthorized { .. })));
    }
    let ipv6_same_prefix: IpAddr = "2001:db8:cafe:1::9999".parse().unwrap();
    let ipv6_blocked = authenticate_admin(
        &app_pool,
        "founder@gelyan.example",
        "SuperSecurePassword!2026",
        Some(ipv6_same_prefix),
        None,
        12,
    )
    .await;
    assert!(
        matches!(ipv6_blocked, Err(GelyanError::Unauthorized { .. })),
        "another address in the locked IPv6 /64 prefix must still be blocked"
    );

    // Expire attacker IP lockout in DB -> valid case-insensitive login succeeds and clears its lockout row.
    sqlx::query(
        "UPDATE admin_login_lockouts SET locked_until = now() - interval '1 minute' WHERE admin_user_id = $1 AND client_ip = '198.51.100.10/32'::cidr",
    )
    .bind(created.id)
    .execute(&app_pool)
    .await
    .expect("expire lockout");

    let login = authenticate_admin(
        &app_pool,
        "founder@gelyan.example",
        "SuperSecurePassword!2026",
        Some(attacker_ip),
        Some("GelyanAdmin/2.0"),
        12,
    )
    .await
    .expect("valid login must succeed after lockout expires");
    assert_eq!(login.admin.id, created.id);
    let remaining_attacker_lockout: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_login_lockouts WHERE admin_user_id = $1 AND client_ip = '198.51.100.10/32'::cidr",
    )
    .bind(created.id)
    .fetch_one(&app_pool)
    .await
    .expect("count lockout rows");
    assert_eq!(
        remaining_attacker_lockout, 0,
        "successful login must clear that IP's lockout row"
    );

    // Session verifies cleanly, then revocation invalidates it immediately.
    let verified = verify_admin_session(&app_pool, &login.session_token)
        .await
        .expect("verify")
        .expect("session active");
    assert_eq!(verified.admin.id, created.id);

    assert!(
        revoke_admin_session(&app_pool, &login.session_token)
            .await
            .expect("revoke")
    );
    assert!(
        verify_admin_session(&app_pool, &login.session_token)
            .await
            .expect("verify after revoke")
            .is_none()
    );
}

struct CountingHandler {
    processed: Arc<Mutex<Vec<Uuid>>>,
}

#[async_trait]
impl AsyncJobHandler for CountingHandler {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        self.processed.lock().unwrap().push(job.id);
        Ok(())
    }
}

struct AlwaysFailHandler {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl AsyncJobHandler for AlwaysFailHandler {
    async fn handle(&self, _job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(GelyanError::ServiceUnavailable {
            message: "downstream SMTP unavailable".to_owned(),
        })
    }
}

struct RecordingCartHook;
#[async_trait]
impl CartHook for RecordingCartHook {
    fn id(&self) -> &'static str {
        "loyalty_preview"
    }
    async fn after_recalculate(&self, ctx: &mut CartHookContext) -> Result<(), GelyanError> {
        ctx.set_module_data(self.id(), json!({ "points": 89 }));
        Ok(())
    }
}

struct RecordingCheckoutHook;
#[async_trait]
impl CheckoutHook for RecordingCheckoutHook {
    fn id(&self) -> &'static str {
        "erp_sync"
    }
    async fn before_place_order(&self, ctx: &mut CheckoutHookContext) -> Result<(), GelyanError> {
        ctx.set_module_data(self.id(), json!({ "queued": true }));
        Ok(())
    }
}

struct RecordingOrderSubscriber(Arc<Mutex<Vec<String>>>);
#[async_trait]
impl OrderEventSubscriber for RecordingOrderSubscriber {
    fn id(&self) -> &'static str {
        "recording_order_subscriber"
    }
    async fn on_order_event(&self, event: &OrderEvent) -> Result<(), GelyanError> {
        self.0
            .lock()
            .unwrap()
            .push(format!("{}:{}", event.kind.job_type(), event.order_number));
        Ok(())
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn skip_locked_worker_concurrency_retry_dead_letter_hooks_and_unpaid_order_expiry(
    pool: PgPool,
) {
    let report = install_demo_data(&pool).await.expect("demo install");
    let app_pool = connect_as_gelyan_app(&pool).await;

    // 1. Concurrent SKIP LOCKED processing: 20 workers racing on 10 jobs -> zero double execution.
    let mut expected_ids = Vec::new();
    for i in 0..10 {
        let id = enqueue_async_job(
            &app_pool,
            "test_concurrent",
            "test.count",
            &json!({ "i": i }),
            3,
        )
        .await
        .expect("enqueue");
        expected_ids.push(id);
    }

    let processed = Arc::new(Mutex::new(Vec::new()));
    let barrier = Arc::new(Barrier::new(20));
    let mut handles = Vec::new();
    for _ in 0..20 {
        let p = app_pool.clone();
        let b = barrier.clone();
        let rec = processed.clone();
        handles.push(tokio::spawn(async move {
            let registry = GelyanBuilder::new().build().unwrap();
            let worker = AsyncWorker::new(
                p,
                WorkerConfig {
                    queue: "test_concurrent".to_owned(),
                    base_backoff_seconds: 0,
                    ..WorkerConfig::default()
                },
                &registry,
            )
            .with_handler("test.count", Arc::new(CountingHandler { processed: rec }));

            b.wait().await;
            while !matches!(worker.process_one().await.unwrap(), WorkerStepOutcome::Idle) {}
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    let mut actual_ids = processed.lock().unwrap().clone();
    actual_ids.sort();
    expected_ids.sort();
    assert_eq!(
        actual_ids, expected_ids,
        "every job must be processed strictly once under SKIP LOCKED contention"
    );

    // 2. Retry + exponential backoff + dead-letter (`status = 'dead'`) preserving `last_error`.
    let fail_job_id = enqueue_async_job(&app_pool, "test_retry", "test.always_fail", &json!({}), 3)
        .await
        .expect("enqueue failing job");
    let fail_calls = Arc::new(AtomicUsize::new(0));
    let registry = GelyanBuilder::new().build().unwrap();
    let retry_worker = AsyncWorker::new(
        app_pool.clone(),
        WorkerConfig {
            queue: "test_retry".to_owned(),
            base_backoff_seconds: 0, // immediate eligibility for deterministic test ticks
            ..WorkerConfig::default()
        },
        &registry,
    )
    .with_handler(
        "test.always_fail",
        Arc::new(AlwaysFailHandler {
            calls: fail_calls.clone(),
        }),
    );

    assert!(matches!(
        retry_worker.process_one().await.unwrap(),
        WorkerStepOutcome::Retried { attempts: 1, .. }
    ));
    assert!(matches!(
        retry_worker.process_one().await.unwrap(),
        WorkerStepOutcome::Retried { attempts: 2, .. }
    ));
    assert!(matches!(
        retry_worker.process_one().await.unwrap(),
        WorkerStepOutcome::DeadLettered { attempts: 3, .. }
    ));
    assert_eq!(fail_calls.load(Ordering::SeqCst), 3);

    let (status, attempts, last_error): (String, i32, Option<String>) =
        sqlx::query_as("SELECT status, attempts, last_error FROM async_jobs WHERE id = $1")
            .bind(fail_job_id)
            .fetch_one(&app_pool)
            .await
            .expect("fetch dead job");
    assert_eq!(status, "dead");
    assert_eq!(attempts, 3);
    assert!(
        last_error
            .as_deref()
            .unwrap_or_default()
            .contains("downstream SMTP unavailable")
    );

    // 3. Hooks (`CartHook` + `CheckoutHook` -> `extension_data`), `OrderEventSubscriber`,
    //    and periodic unpaid-order expiration sweep releasing stock exactly once.
    let recorded_events = Arc::new(Mutex::new(Vec::new()));
    let hook_registry = GelyanBuilder::new()
        .register_cart_hook(Arc::new(RecordingCartHook))
        .register_checkout_hook(Arc::new(RecordingCheckoutHook))
        .register_order_event_subscriber(Arc::new(RecordingOrderSubscriber(
            recorded_events.clone(),
        )))
        .build()
        .expect("build hook registry");

    let cart_res = add_cart_item_with_hooks(
        &app_pool,
        None,
        None,
        report.demo_product_id,
        Decimal::from(2),
        json!({}),
        hook_registry.cart_hooks(),
    )
    .await
    .expect("add cart item with hook");
    assert_eq!(
        cart_res.cart.extension_data["loyalty_preview"]["points"],
        json!(89)
    );

    let addr = Address {
        first_name: "Alice".to_owned(),
        last_name: "Martin".to_owned(),
        company: None,
        street_line1: "10 rue de Rivoli".to_owned(),
        street_line2: None,
        city: "Paris".to_owned(),
        region: None,
        postcode: "75001".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    };
    let placed = place_order_with_hooks(
        &app_pool,
        &PlaceOrderInput {
            cart_token: cart_res.cart_token.expect("token"),
            customer_email: "alice@example.invalid".to_owned(),
            customer_first_name: "Alice".to_owned(),
            customer_last_name: "Martin".to_owned(),
            billing_address: addr.clone(),
            shipping_address: Some(addr),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0".to_owned(),
            expected_grand_total: Money::new(
                Decimal::from_str("179.80").unwrap(),
                CurrencyCode::EUR,
            ),
        },
        &BankTransferProvider::demo(),
        hook_registry.checkout_hooks(),
    )
    .await
    .expect("place order with checkout hook");

    let detail = get_admin_order_detail(&app_pool, placed.order_id)
        .await
        .expect("detail");
    assert_eq!(
        detail.extension_data["loyalty_preview"]["points"],
        json!(89)
    );
    assert_eq!(detail.extension_data["erp_sync"]["queued"], json!(true));

    // Process `order.placed` outbox event via AsyncWorker -> notifies RecordingOrderSubscriber!
    let default_worker =
        AsyncWorker::new(app_pool.clone(), WorkerConfig::default(), &hook_registry);
    let step = default_worker
        .process_one()
        .await
        .expect("process order.placed");
    assert!(
        matches!(step, WorkerStepOutcome::Completed { ref job_type, .. } if job_type == "order.placed")
    );
    assert_eq!(
        recorded_events.lock().unwrap().as_slice(),
        &[format!("order.placed:{}", placed.order_number)]
    );

    // Backdate `orders.expires_at` into the past and run periodic expiration sweep!
    sqlx::query("UPDATE orders SET expires_at = now() - interval '1 minute' WHERE id = $1")
        .bind(placed.order_id)
        .execute(&app_pool)
        .await
        .expect("expire order");

    let sweep = sweep_expired_unpaid_orders(&app_pool, 50)
        .await
        .expect("sweep");
    assert_eq!(sweep.scanned, 1);
    assert_eq!(sweep.expired, 1);

    // Running sweep a second time is completely idempotent (0 scanned, stock released strictly once!).
    let sweep2 = sweep_expired_unpaid_orders(&app_pool, 50)
        .await
        .expect("second sweep");
    assert_eq!(sweep2.scanned, 0);
    assert_eq!(sweep2.expired, 0);

    let after = get_admin_order_detail(&app_pool, placed.order_id)
        .await
        .expect("after expiry");
    assert_eq!(after.order_status, OrderStatus::Canceled);

    let reserved_qty: Decimal =
        sqlx::query_scalar("SELECT reserved_qty FROM inventory_items WHERE product_id = $1")
            .bind(report.demo_product_id)
            .fetch_one(&app_pool)
            .await
            .expect("reserved_qty");
    assert_eq!(reserved_qty, Decimal::ZERO);
}
