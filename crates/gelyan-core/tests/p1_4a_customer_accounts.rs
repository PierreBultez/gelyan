//! Sprint P1.4a — customer accounts, sessions, address book, cart merge and guest tracking.
//!
//! Every business operation runs under the least-privilege runtime role **`gelyan_app`**
//! (pool configured with `SET ROLE gelyan_app`), with a deterministic [`Clock`]. The migrator
//! pool is only used for fixtures a runtime path can never produce.

use gelyan_core::accounts::addresses::DefaultFlags;
use gelyan_core::accounts::admin::{AdminActor, AdminCustomerAction, CustomerListFilter};
use gelyan_core::accounts::cart_merge::{CartAdjustmentKind, merge_at_sign_in};
use gelyan_core::accounts::lifecycle::{RegistrationInput, SignedIn};
use gelyan_core::accounts::sessions::ClientInfo;
use gelyan_core::accounts::{
    AccountError, AccountKeys, AccountTokenKey, AccountsService, Clock, PolicyViolation,
    StoreScope, ThrottleKey, TokenPurpose, resolve_store_scope,
};
use gelyan_core::orders::{CheckoutAccount, place_order_for_storefront};
use gelyan_core::{PlaceOrderInput, add_cart_item};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::Address;
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

const PASSWORD: &str = "Kopang-Granit-2026";

// ============================================================================
// Fixtures
// ============================================================================

async fn app_pool(migrator: &PgPool) -> PgPool {
    let options = (*migrator.connect_options()).clone();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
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

fn keys() -> AccountKeys {
    AccountKeys {
        tokens: AccountTokenKey::new([7; 32]),
        throttle: ThrottleKey::new([9; 32]),
    }
}

fn t0() -> OffsetDateTime {
    // Whole seconds: PostgreSQL keeps microseconds, the comparisons stay exact.
    let now = OffsetDateTime::now_utc();
    now.replace_nanosecond(0).unwrap_or(now)
}

struct Ctx {
    app: PgPool,
    svc: AccountsService,
    clock: Clock,
    scope: StoreScope,
}

async fn ctx(migrator: &PgPool) -> Ctx {
    gelyan_core::seed_baseline(migrator).await.expect("seed");
    ctx_seeded(migrator).await
}

/// With the demo catalog (carts and orders).
async fn ctx_demo(migrator: &PgPool) -> Ctx {
    gelyan_core::install_test_catalog(migrator)
        .await
        .expect("demo data");
    ctx_seeded(migrator).await
}

async fn ctx_seeded(migrator: &PgPool) -> Ctx {
    let app = app_pool(migrator).await;
    let clock = Clock::fixed(t0());
    let svc = AccountsService::new(app.clone(), keys()).with_clock(clock.clone());
    let scope = resolve_store_scope(&app, None)
        .await
        .expect("default store");
    Ctx {
        app,
        svc,
        clock,
        scope,
    }
}

fn client() -> ClientInfo {
    ClientInfo {
        ip: Some("203.0.113.7".parse().expect("ip")),
        user_agent: Some("p1-4a-tests".to_owned()),
    }
}

fn registration(email: &str) -> RegistrationInput {
    RegistrationInput {
        email: email.to_owned(),
        password: PASSWORD.to_owned(),
        first_name: "Camille".to_owned(),
        last_name: "Dupont".to_owned(),
        company_name: None,
        siren: None,
        vat_number: None,
        order_id: None,
        order_token: None,
    }
}

fn fr_addr() -> Address {
    Address {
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
    }
}

async fn customer_id_of(app: &PgPool, email: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM customers WHERE email = $1")
        .bind(email)
        .fetch_one(app)
        .await
        .expect("customer")
}

/// The plain link a mail would carry, recomputed from the open token row.
async fn open_token(c: &Ctx, customer_id: Uuid, purpose: TokenPurpose) -> Option<String> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM customer_tokens WHERE customer_id = $1 AND purpose = $2
            AND consumed_at IS NULL",
    )
    .bind(customer_id)
    .bind(purpose.db_purpose())
    .fetch_optional(&c.app)
    .await
    .expect("token row");
    id.map(|id| c.svc.keys().tokens.issue(purpose, id).expose().to_owned())
}

async fn outbox_count(app: &PgPool, template: &str, customer_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM email_outbox WHERE template_id = $1
            AND payload->>'customer_id' = $2",
    )
    .bind(template)
    .bind(customer_id.to_string())
    .fetch_one(app)
    .await
    .expect("outbox count")
}

/// Register and verify an account; returns its id and the verification session.
async fn verified_account(c: &Ctx, email: &str) -> (Uuid, SignedIn) {
    c.svc
        .register(&c.scope, &registration(email))
        .await
        .expect("register");
    let id = customer_id_of(&c.app, email).await;
    let token = open_token(c, id, TokenPurpose::EmailVerification)
        .await
        .expect("verification token");
    let signed = c
        .svc
        .verify_email(&c.scope, &token, PASSWORD, &client())
        .await
        .expect("verify");
    (id, signed)
}

async fn first_physical_product(app: &PgPool) -> Uuid {
    sqlx::query_scalar(
        "SELECT p.id FROM products p JOIN inventory_items ii ON ii.product_id = p.id
          WHERE p.status = 'active' AND p.product_type = 'simple'
            AND ii.quantity - ii.reserved_qty >= 5
          ORDER BY p.id LIMIT 1",
    )
    .fetch_one(app)
    .await
    .expect("seeded physical product")
}

async fn guest_cart(app: &PgPool, product_id: Uuid, qty: i64) -> String {
    add_cart_item(app, None, None, product_id, Decimal::from(qty), json!({}))
        .await
        .expect("add cart item")
        .cart_token
        .expect("cart token")
}

fn carriers() -> Vec<std::sync::Arc<dyn gelyan_ext::ShippingCarrier>> {
    vec![std::sync::Arc::new(
        gelyan_shipping_standard::StandardShippingCarrier::new(
            gelyan_shipping_standard::StandardShippingConfig {
                flat_rate_price: Decimal::new(18, 2),
                ..gelyan_shipping_standard::StandardShippingConfig::default()
            },
        )
        .expect("shipping method"),
    )]
}

async fn place(app: &PgPool, cart_token: String, email: &str, account: &CheckoutAccount) -> Uuid {
    place_full(app, cart_token, email, account).await.order_id
}

async fn place_full(
    app: &PgPool,
    cart_token: String,
    email: &str,
    account: &CheckoutAccount,
) -> gelyan_core::PlaceOrderOutput {
    let carriers = carriers();
    gelyan_core::update_cart_destination(app, Some(&cart_token), None, "FR", Some("75004"))
        .await
        .expect("destination");
    let cart = gelyan_core::select_cart_shipping_method(
        app,
        &cart_token,
        "standard",
        "flat_rate",
        &carriers,
        &[],
    )
    .await
    .expect("shipping");
    let input = PlaceOrderInput {
        pricing_revision: None,
        cart_token,
        customer_email: email.to_owned(),
        customer_first_name: "Camille".to_owned(),
        customer_last_name: "Dupont".to_owned(),
        billing_address: fr_addr(),
        shipping_address: Some(fr_addr()),
        buyer_company_name: None,
        buyer_siren: None,
        buyer_vat_number: None,
        payment_provider_code: "bank_transfer".to_owned(),
        terms_accepted: true,
        terms_version: "v1.0-fr".to_owned(),
        expected_grand_total: cart.cart.grand_total,
    };
    place_order_for_storefront(
        app,
        &input,
        &BankTransferProvider::demo(),
        &carriers,
        None,
        &[],
        account,
    )
    .await
    .expect("place order")
}

// ============================================================================
// A1 — schema invariants
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a1_one_open_token_per_purpose_and_hash_only(pool: PgPool) {
    let c = ctx(&pool).await;
    c.svc
        .register(&c.scope, &registration("a1@example.test"))
        .await
        .expect("register");
    let id = customer_id_of(&c.app, "a1@example.test").await;
    c.svc
        .resend_verification(&c.scope, "a1@example.test", None)
        .await
        .expect("resend");
    let open: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_tokens WHERE customer_id = $1 AND consumed_at IS NULL",
    )
    .bind(id)
    .fetch_one(&c.app)
    .await
    .expect("count");
    assert_eq!(open, 1, "a new link replaces the previous one");

    // The stored hash is 32 bytes, never the link itself.
    let len: i32 = sqlx::query_scalar(
        "SELECT octet_length(token_hash) FROM customer_tokens WHERE customer_id = $1",
    )
    .bind(id)
    .fetch_one(&c.app)
    .await
    .expect("hash");
    assert_eq!(len, 32);

    // `target_email` is reserved to email changes: every purpose, with and without a target,
    // with a valid 32-byte hash so only the target rule can fail.
    sqlx::query("DELETE FROM customer_tokens WHERE customer_id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .expect("clear");
    for (n, purpose) in ["email_verification", "password_reset", "email_change"]
        .into_iter()
        .enumerate()
    {
        let with_target = sqlx::query(
            "INSERT INTO customer_tokens (customer_id, purpose, token_hash, target_email, expires_at)
             VALUES ($1, $2, sha256($3::bytea), 'x@example.test', now() + interval '1 hour')",
        )
        .bind(id)
        .bind(purpose)
        .bind(format!("with-target-{n}").into_bytes())
        .execute(&c.app)
        .await;
        let without_target = sqlx::query(
            "INSERT INTO customer_tokens (customer_id, purpose, token_hash, target_email, expires_at)
             VALUES ($1, $2, sha256($3::bytea), NULL, now() + interval '1 hour')",
        )
        .bind(id)
        .bind(purpose)
        .bind(format!("without-target-{n}").into_bytes())
        .execute(&c.app)
        .await;
        if purpose == "email_change" {
            with_target.expect("an email change carries its target");
            let db = without_target.expect_err("an email change needs its target");
            assert_eq!(
                db.as_database_error().and_then(|e| e.constraint()),
                Some("customer_tokens_target_only_for_email_change"),
            );
        } else {
            let db = with_target.expect_err("no target outside email changes");
            let db = db.as_database_error().expect("database error");
            assert_eq!(db.code().as_deref(), Some("23514"), "{purpose}");
            assert_eq!(
                db.constraint(),
                Some("customer_tokens_target_only_for_email_change"),
                "{purpose}"
            );
            without_target.expect("no target is fine");
        }
        sqlx::query("DELETE FROM customer_tokens WHERE customer_id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .expect("clear");
    }
    // The hash rule has its own named constraint.
    let short = sqlx::query(
        "INSERT INTO customer_tokens (customer_id, purpose, token_hash, expires_at)
         VALUES ($1, 'password_reset', '\\x01', now() + interval '1 hour')",
    )
    .bind(id)
    .execute(&c.app)
    .await
    .expect_err("one byte is not a SHA-256");
    assert_eq!(
        short.as_database_error().and_then(|e| e.constraint()),
        Some("customer_tokens_hash_is_sha256")
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a1_one_default_address_and_twenty_at_most(pool: PgPool) {
    let c = ctx(&pool).await;
    let (id, _) = verified_account(&c, "book@example.test").await;
    let first = c
        .svc
        .create_address(id, &fr_addr(), DefaultFlags::default())
        .await
        .expect("first");
    assert!(first.is_default_billing && first.is_default_shipping);
    let mut other = fr_addr();
    other.street_line1 = "1 Place Bellecour".to_owned();
    other.city = "Lyon".to_owned();
    other.postcode = "69002".to_owned();
    let second = c
        .svc
        .create_address(
            id,
            &other,
            DefaultFlags {
                billing: true,
                shipping: false,
            },
        )
        .await
        .expect("second");
    let list = c.svc.list_addresses(id).await.expect("list");
    let billing: Vec<_> = list.iter().filter(|a| a.is_default_billing).collect();
    assert_eq!(billing.len(), 1);
    assert_eq!(billing[0].id, second.id);

    // Each partial unique index refuses a second default, whatever the path.
    for (column, sql, index) in [
        (
            "is_default_bill",
            "UPDATE customer_addresses SET is_default_bill = TRUE WHERE id = $1",
            "idx_customer_addresses_one_default_bill",
        ),
        (
            "is_default_ship",
            "UPDATE customer_addresses SET is_default_ship = TRUE WHERE id = $1",
            "idx_customer_addresses_one_default_ship",
        ),
    ] {
        let holder = if column == "is_default_bill" {
            first.id
        } else {
            second.id
        };
        let dup = sqlx::query(sql)
            .bind(holder)
            .execute(&c.app)
            .await
            .expect_err("a second default");
        let db = dup.as_database_error().expect("database error");
        assert_eq!(db.code().as_deref(), Some("23505"), "{column}");
        assert_eq!(db.constraint(), Some(index), "{column}");
    }

    for n in 2..20 {
        let mut a = fr_addr();
        a.street_line1 = format!("{n} Rue de la Paix");
        c.svc
            .create_address(id, &a, DefaultFlags::default())
            .await
            .expect("address");
    }
    let err = c
        .svc
        .create_address(id, &fr_addr(), DefaultFlags::default())
        .await;
    assert!(matches!(err, Err(AccountError::AddressLimitReached)));

    // Deleting the default passes it to the most recent remaining address.
    c.svc.delete_address(id, second.id).await.expect("delete");
    let list = c.svc.list_addresses(id).await.expect("list");
    assert_eq!(list.iter().filter(|a| a.is_default_billing).count(), 1);
}

// ============================================================================
// A2 — password policy and registration without enumeration
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a2_policy_examples_and_silent_duplicate(pool: PgPool) {
    let c = ctx(&pool).await;
    let mut weak = registration("weak@example.test");
    weak.password = "Azerty123".to_owned();
    match c.svc.register(&c.scope, &weak).await {
        Err(AccountError::PasswordPolicy(v)) => {
            assert!(v.contains(&PolicyViolation::CommonPassword))
        }
        other => panic!("expected policy violation, got {other:?}"),
    }
    weak.password = "abc12345".to_owned();
    assert!(matches!(
        c.svc.register(&c.scope, &weak).await,
        Err(AccountError::PasswordPolicy(_))
    ));
    for (n, ok) in ["Kopang12", "motdepassesur"].into_iter().enumerate() {
        let mut r = registration(&format!("client{n}@example.test"));
        r.password = ok.to_owned();
        c.svc.register(&c.scope, &r).await.expect(ok);
    }

    // A second registration of an address answers the same and only notifies the holder.
    let (id, _) = verified_account(&c, "dup@example.test").await;
    let mut again = registration("DUP@example.test");
    again.first_name = "Autre".to_owned();
    c.svc.register(&c.scope, &again).await.expect("same answer");
    let accounts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customers WHERE LOWER(email) = 'dup@example.test'",
    )
    .fetch_one(&c.app)
    .await
    .expect("count");
    assert_eq!(accounts, 1);
    assert_eq!(outbox_count(&c.app, "account_exists", id).await, 1);
    let name: String = sqlx::query_scalar("SELECT first_name FROM customers WHERE id = $1")
        .bind(id)
        .fetch_one(&c.app)
        .await
        .expect("name");
    assert_eq!(name, "Camille", "the existing account is never modified");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a2_unverified_login_says_so_only_with_the_right_password(pool: PgPool) {
    let c = ctx(&pool).await;
    c.svc
        .register(&c.scope, &registration("new@example.test"))
        .await
        .expect("register");
    assert!(matches!(
        c.svc
            .login(&c.scope, "new@example.test", "wrong-password-1", &client())
            .await,
        Err(AccountError::InvalidCredentials)
    ));
    assert!(matches!(
        c.svc
            .login(&c.scope, "new@example.test", PASSWORD, &client())
            .await,
        Err(AccountError::EmailNotVerified)
    ));
    assert!(matches!(
        c.svc
            .login(&c.scope, "nobody@example.test", PASSWORD, &client())
            .await,
        Err(AccountError::InvalidCredentials)
    ));
}

// ============================================================================
// A3 — throttling
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a3_delays_double_after_five_failures(pool: PgPool) {
    let c = ctx(&pool).await;
    let (_, _) = verified_account(&c, "slow@example.test").await;
    for _ in 0..5 {
        assert!(matches!(
            c.svc
                .login(&c.scope, "slow@example.test", "not-the-password", &client())
                .await,
            Err(AccountError::InvalidCredentials)
        ));
    }
    // Blocked for more than one minute (two), even with the right password.
    match c
        .svc
        .login(&c.scope, "slow@example.test", PASSWORD, &client())
        .await
    {
        Err(AccountError::TooManyAttempts { retry_after_secs }) => {
            assert!((61..=120).contains(&retry_after_secs), "{retry_after_secs}");
        }
        other => panic!("expected throttle, got {other:?}"),
    }
    // Just before the end of the delay: still refused.
    c.clock.advance(Duration::seconds(119));
    assert!(matches!(
        c.svc
            .login(&c.scope, "slow@example.test", PASSWORD, &client())
            .await,
        Err(AccountError::TooManyAttempts { .. })
    ));
    // At the end of the delay: an attempt is allowed.
    c.clock.advance(Duration::seconds(1));
    assert!(matches!(
        c.svc
            .login(&c.scope, "slow@example.test", "still-wrong", &client())
            .await,
        Err(AccountError::InvalidCredentials)
    ));
    // The sixth failure doubles the delay.
    match c
        .svc
        .login(&c.scope, "slow@example.test", PASSWORD, &client())
        .await
    {
        Err(AccountError::TooManyAttempts { retry_after_secs }) => {
            assert!(
                (121..=240).contains(&retry_after_secs),
                "{retry_after_secs}"
            );
        }
        other => panic!("expected throttle, got {other:?}"),
    }
    c.clock.advance(Duration::seconds(241));
    c.svc
        .login(&c.scope, "slow@example.test", PASSWORD, &client())
        .await
        .expect("a success after the delay clears the counter");

    // The throttle key holds no address.
    let rows: Vec<Vec<u8>> = sqlx::query_scalar("SELECT subject_key FROM customer_login_throttles")
        .fetch_all(&c.app)
        .await
        .expect("rows");
    assert!(rows.iter().all(|k| k.len() == 32));

    // An unknown address is throttled the same way (no enumeration by timing or answer).
    for _ in 0..5 {
        let _ = c
            .svc
            .login(&c.scope, "ghost@example.test", "whatever-123", &client())
            .await;
    }
    assert!(matches!(
        c.svc
            .login(&c.scope, "ghost@example.test", "whatever-123", &client())
            .await,
        Err(AccountError::TooManyAttempts { .. })
    ));
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a3_parallel_guesses_are_each_counted(pool: PgPool) {
    let c = ctx(&pool).await;
    verified_account(&c, "burst@example.test").await;
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let (svc, scope) = (c.svc.clone(), c.scope.clone());
        set.spawn(async move {
            svc.login(&scope, "burst@example.test", "wrong-password-9", &client())
                .await
                .map(|_| ())
        });
    }
    let results: Vec<Result<(), AccountError>> = set.join_all().await;
    let checked = results
        .iter()
        .filter(|r| matches!(r, Err(AccountError::InvalidCredentials)))
        .count();
    let refused = results
        .iter()
        .filter(|r| matches!(r, Err(AccountError::TooManyAttempts { .. })))
        .count();
    assert_eq!(
        checked, 5,
        "only the five free attempts reach the password check"
    );
    assert_eq!(refused, 15);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a2_pre_registered_address_cannot_be_taken_over(pool: PgPool) {
    let c = ctx(&pool).await;
    // Someone registers the victim's address with a password of their choosing.
    c.svc
        .register(&c.scope, &registration("victim@example.test"))
        .await
        .expect("register");
    let id = customer_id_of(&c.app, "victim@example.test").await;
    let link = open_token(&c, id, TokenPurpose::EmailVerification)
        .await
        .expect("link");
    // The victim follows the link: without that password nothing happens, the link survives.
    assert!(matches!(
        c.svc
            .verify_email(&c.scope, &link, "victim-guess-1", &client())
            .await,
        Err(AccountError::InvalidCredentials)
    ));
    assert!(
        open_token(&c, id, TokenPurpose::EmailVerification)
            .await
            .is_some()
    );
    // « Mot de passe oublié » on the unverified account sends a real reset link.
    c.svc
        .request_password_reset(&c.scope, "victim@example.test", None)
        .await
        .expect("generic answer");
    let reset = open_token(&c, id, TokenPurpose::PasswordReset)
        .await
        .expect("a reset link, not another verification");
    c.svc
        .confirm_password_reset(&c.scope, &reset, "Granit-Rose-Choisi-2026", &client())
        .await
        .expect("reset");
    assert!(
        open_token(&c, id, TokenPurpose::EmailVerification)
            .await
            .is_none(),
        "the pending verification link is gone"
    );
    // The first registrant's password no longer opens the account; the holder's does.
    assert!(matches!(
        c.svc
            .login(&c.scope, "victim@example.test", PASSWORD, &client())
            .await,
        Err(AccountError::InvalidCredentials)
    ));
    c.svc
        .login(
            &c.scope,
            "victim@example.test",
            "Granit-Rose-Choisi-2026",
            &client(),
        )
        .await
        .expect("verified by the reset");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a3_reset_requests_are_silently_capped(pool: PgPool) {
    let c = ctx(&pool).await;
    let (id, _) = verified_account(&c, "reset@example.test").await;
    for _ in 0..5 {
        c.svc
            .request_password_reset(&c.scope, "reset@example.test", None)
            .await
            .expect("always ok");
    }
    assert_eq!(outbox_count(&c.app, "password_reset", id).await, 3);
    c.svc
        .request_password_reset(&c.scope, "unknown@example.test", None)
        .await
        .expect("unknown is ok too");
}

// ============================================================================
// A4 — sessions, reset, password and email change
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a4_session_idle_and_absolute_expiry(pool: PgPool) {
    let c = ctx(&pool).await;
    let (id, signed) = verified_account(&c, "sess@example.test").await;
    let token = signed.token.expose().to_owned();
    let s = c
        .svc
        .verify_session(&token)
        .await
        .expect("ok")
        .expect("session");
    assert_eq!(s.customer_id, id);

    // Kept alive every 11 hours: valid until the 7-day absolute limit.
    for _ in 0..15 {
        c.clock.advance(Duration::hours(11));
        assert!(c.svc.verify_session(&token).await.expect("ok").is_some());
    }
    c.clock.advance(Duration::hours(4));
    assert!(
        c.svc.verify_session(&token).await.expect("ok").is_none(),
        "absolute 7 days"
    );

    // Idle 12 hours ends a fresh session.
    let fresh = c
        .svc
        .login(&c.scope, "sess@example.test", PASSWORD, &client())
        .await
        .expect("login");
    c.clock.advance(Duration::hours(12) + Duration::seconds(1));
    assert!(
        c.svc
            .verify_session(fresh.token.expose())
            .await
            .expect("ok")
            .is_none()
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a4_reset_revokes_every_session_and_rotates(pool: PgPool) {
    let c = ctx(&pool).await;
    let (id, first) = verified_account(&c, "rot@example.test").await;
    let second = c
        .svc
        .login(&c.scope, "rot@example.test", PASSWORD, &client())
        .await
        .expect("login");
    c.svc
        .request_password_reset(&c.scope, "rot@example.test", None)
        .await
        .expect("reset");
    let link = open_token(&c, id, TokenPurpose::PasswordReset)
        .await
        .expect("reset link");
    let after = c
        .svc
        .confirm_password_reset(&c.scope, &link, "Nouveau-Granit-77", &client())
        .await
        .expect("confirm");
    for old in [&first, &second] {
        assert!(
            c.svc
                .verify_session(old.token.expose())
                .await
                .expect("ok")
                .is_none()
        );
    }
    assert!(
        c.svc
            .verify_session(after.token.expose())
            .await
            .expect("ok")
            .is_some()
    );
    assert_eq!(outbox_count(&c.app, "password_changed", id).await, 1);
    // Single use.
    assert!(matches!(
        c.svc
            .confirm_password_reset(&c.scope, &link, "Encore-Autre-88", &client())
            .await,
        Err(AccountError::TokenInvalid)
    ));
    // A reset link expires after one hour.
    c.svc
        .request_password_reset(&c.scope, "rot@example.test", None)
        .await
        .expect("reset");
    let late = open_token(&c, id, TokenPurpose::PasswordReset)
        .await
        .expect("link");
    c.clock.advance(Duration::minutes(61));
    assert!(matches!(
        c.svc
            .confirm_password_reset(&c.scope, &late, "Encore-Autre-88", &client())
            .await,
        Err(AccountError::TokenInvalid)
    ));

    // A password change keeps the current session (rotated) and ends the others.
    let current = c
        .svc
        .login(&c.scope, "rot@example.test", "Nouveau-Granit-77", &client())
        .await
        .expect("login");
    let other = c
        .svc
        .login(&c.scope, "rot@example.test", "Nouveau-Granit-77", &client())
        .await
        .expect("login");
    let session = c
        .svc
        .verify_session(current.token.expose())
        .await
        .expect("ok")
        .expect("session");
    let rotated = c
        .svc
        .change_password(
            &c.scope,
            &session,
            "Nouveau-Granit-77",
            "Troisieme-Granit-99",
        )
        .await
        .expect("change");
    assert!(
        c.svc
            .verify_session(other.token.expose())
            .await
            .expect("ok")
            .is_none()
    );
    assert!(
        c.svc
            .verify_session(current.token.expose())
            .await
            .expect("ok")
            .is_none()
    );
    assert!(
        c.svc
            .verify_session(rotated.expose())
            .await
            .expect("ok")
            .is_some()
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a4_email_change_confirms_and_embargoes_reset(pool: PgPool) {
    let c = ctx(&pool).await;
    let (id, signed) = verified_account(&c, "old@example.test").await;
    let session = c
        .svc
        .verify_session(signed.token.expose())
        .await
        .expect("ok")
        .expect("session");
    assert!(matches!(
        c.svc
            .request_email_change(&c.scope, &session, "wrong-password", "new@example.test")
            .await,
        Err(AccountError::InvalidCredentials)
    ));
    c.svc
        .request_email_change(&c.scope, &session, PASSWORD, "new@example.test")
        .await
        .expect("request");
    assert_eq!(outbox_count(&c.app, "email_change_notice", id).await, 1);
    let link = open_token(&c, id, TokenPurpose::EmailChange)
        .await
        .expect("link");
    // Still the old address until the link is used.
    assert_eq!(
        c.svc.profile(id).await.expect("p").email,
        "old@example.test"
    );
    // The link alone does nothing: the account password is required, the link survives.
    assert!(matches!(
        c.svc
            .confirm_email_change(&c.scope, &link, "not-the-password-1", &client())
            .await,
        Err(AccountError::InvalidCredentials)
    ));
    assert_eq!(
        c.svc.profile(id).await.expect("p").email,
        "old@example.test"
    );
    let after = c
        .svc
        .confirm_email_change(&c.scope, &link, PASSWORD, &client())
        .await
        .expect("confirm");
    assert_eq!(
        c.svc.profile(id).await.expect("p").email,
        "new@example.test"
    );
    assert!(
        c.svc
            .verify_session(signed.token.expose())
            .await
            .expect("ok")
            .is_none()
    );
    assert!(
        c.svc
            .verify_session(after.token.expose())
            .await
            .expect("ok")
            .is_some()
    );

    // 72-hour embargo: the answer is the same, no reset link is issued.
    c.svc
        .request_password_reset(&c.scope, "new@example.test", None)
        .await
        .expect("generic answer");
    assert!(
        open_token(&c, id, TokenPurpose::PasswordReset)
            .await
            .is_none()
    );
    c.clock.advance(Duration::hours(73));
    c.svc
        .request_password_reset(&c.scope, "new@example.test", None)
        .await
        .expect("generic answer");
    assert!(
        open_token(&c, id, TokenPurpose::PasswordReset)
            .await
            .is_some()
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a4_email_change_to_a_taken_address_conflicts_at_confirmation(pool: PgPool) {
    let c = ctx(&pool).await;
    let (id, signed) = verified_account(&c, "one@example.test").await;
    let session = c
        .svc
        .verify_session(signed.token.expose())
        .await
        .expect("ok")
        .expect("session");
    c.svc
        .request_email_change(&c.scope, &session, PASSWORD, "two@example.test")
        .await
        .expect("request is accepted whatever the address");
    let link = open_token(&c, id, TokenPurpose::EmailChange)
        .await
        .expect("link");
    verified_account(&c, "two@example.test").await;
    assert!(matches!(
        c.svc
            .confirm_email_change(&c.scope, &link, PASSWORD, &client())
            .await,
        Err(AccountError::EmailChangeConflict)
    ));
    assert_eq!(
        c.svc.profile(id).await.expect("p").email,
        "one@example.test"
    );
}

// ============================================================================
// A5 — carts after sign-in
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a5_merge_sums_lines_and_logout_detaches_the_browser(pool: PgPool) {
    let c = ctx_demo(&pool).await;
    let (id, signed) = verified_account(&c, "cart@example.test").await;
    let product = first_physical_product(&c.app).await;

    // The account already has a cart with 1 unit.
    let own = guest_cart(&c.app, product, 1).await;
    let first = merge_at_sign_in(&c.app, id, c.scope.store_id, Some(&own), &[])
        .await
        .expect("adopt");
    let own_token = first.cart_token.expect("token");
    assert_ne!(own_token, own, "the token rotates at sign-in");

    // Another browser fills a guest cart, then signs in.
    let guest = guest_cart(&c.app, product, 2).await;
    let guest_id = cart_id_of(&c.app, &guest).await;
    let merged = merge_at_sign_in(&c.app, id, c.scope.store_id, Some(&guest), &[])
        .await
        .expect("merge");
    let cart = merged.cart.expect("cart");
    assert_eq!(cart.items.len(), 1);
    assert_eq!(
        cart.items[0].qty.parse::<Decimal>().ok(),
        Some(Decimal::from(3))
    );
    assert!(
        merged
            .adjustments
            .iter()
            .all(|a| a.kind != CartAdjustmentKind::ItemRemovedUnavailable)
    );
    let abandoned: String = sqlx::query_scalar("SELECT status FROM carts WHERE id = $1")
        .bind(guest_id)
        .fetch_one(&c.app)
        .await
        .expect("the guest cart row is still there");
    assert_eq!(abandoned, "abandoned");
    let active: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM carts WHERE customer_id = $1 AND status = 'active'",
    )
    .bind(id)
    .fetch_one(&c.app)
    .await
    .expect("count");
    assert_eq!(active, 1);

    // Logout: the cart stays with the account, no browser token opens it any more.
    c.svc.logout(signed.token.expose()).await.expect("logout");
    let token = merged.cart_token.expect("token");
    let after = gelyan_core::accounts::cart_merge::cart_owner(&c.app, &token)
        .await
        .expect("owner");
    assert_eq!(after, None, "the browser token no longer resolves");
    let kept: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM carts WHERE customer_id = $1 AND status = 'active'",
    )
    .bind(id)
    .fetch_one(&c.app)
    .await
    .expect("count");
    assert_eq!(kept, 1);

    // Next sign-in without a browser cart gets the account's cart back.
    let back = merge_at_sign_in(&c.app, id, c.scope.store_id, None, &[])
        .await
        .expect("restore");
    assert!(back.cart_token.is_some());
    assert_eq!(
        back.cart.expect("cart").items[0]
            .qty
            .parse::<Decimal>()
            .ok(),
        Some(Decimal::from(3))
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a5_concurrent_sign_ins_merge_once(pool: PgPool) {
    let c = ctx_demo(&pool).await;
    let (id, _) = verified_account(&c, "race@example.test").await;
    let product = first_physical_product(&c.app).await;
    let guest = guest_cart(&c.app, product, 2).await;

    // Two real logins of the same browser at once, each followed by its merge.
    let run = |svc: AccountsService, scope: StoreScope, app: PgPool, guest: String| async move {
        let signed = svc
            .login(&scope, "race@example.test", PASSWORD, &client())
            .await
            .expect("login");
        merge_at_sign_in(&app, signed.customer_id, scope.store_id, Some(&guest), &[]).await
    };
    let (a, b) = tokio::join!(
        run(c.svc.clone(), c.scope.clone(), c.app.clone(), guest.clone()),
        run(c.svc.clone(), c.scope.clone(), c.app.clone(), guest.clone()),
    );
    assert!(a.is_ok() && b.is_ok());
    let active: Vec<(Uuid,)> =
        sqlx::query_as("SELECT id FROM carts WHERE customer_id = $1 AND status = 'active'")
            .bind(id)
            .fetch_all(&c.app)
            .await
            .expect("carts");
    assert_eq!(active.len(), 1);
    let qty: Decimal = sqlx::query_scalar("SELECT SUM(qty) FROM cart_items WHERE cart_id = $1")
        .bind(active[0].0)
        .fetch_one(&c.app)
        .await
        .expect("qty");
    assert_eq!(qty, Decimal::from(2), "the guest lines are counted once");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a5_expired_account_cart_does_not_block_the_merge(pool: PgPool) {
    let c = ctx_demo(&pool).await;
    let (id, _) = verified_account(&c, "stale@example.test").await;
    let product = first_physical_product(&c.app).await;
    let old = guest_cart(&c.app, product, 1).await;
    merge_at_sign_in(&c.app, id, c.scope.store_id, Some(&old), &[])
        .await
        .expect("adopt");
    // The account cart is past its expiry but still `active` (housekeeping not run yet).
    sqlx::query(
        "UPDATE carts SET expires_at = now() - interval '1 day'
          WHERE customer_id = $1 AND status = 'active'",
    )
    .bind(id)
    .execute(&c.app)
    .await
    .expect("expire");
    let guest = guest_cart(&c.app, product, 2).await;
    let merged = merge_at_sign_in(&c.app, id, c.scope.store_id, Some(&guest), &[])
        .await
        .expect("the merge succeeds");
    assert!(merged.cart_token.is_some());
    assert_eq!(
        merged.cart.expect("cart").items[0]
            .qty
            .parse::<Decimal>()
            .ok(),
        Some(Decimal::from(2)),
        "the expired cart's lines are not revived"
    );
    let states: Vec<(String,)> =
        sqlx::query_as("SELECT status FROM carts WHERE customer_id = $1 ORDER BY created_at")
            .bind(id)
            .fetch_all(&c.app)
            .await
            .expect("carts");
    assert_eq!(
        states.into_iter().map(|s| s.0).collect::<Vec<_>>(),
        ["abandoned", "active"]
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a5_cart_started_while_signed_in_is_kept_at_logout(pool: PgPool) {
    let c = ctx_demo(&pool).await;
    let (id, signed) = verified_account(&c, "later@example.test").await;
    let session = c
        .svc
        .verify_session(signed.token.expose())
        .await
        .expect("ok")
        .expect("session");
    let product = first_physical_product(&c.app).await;
    // Signed in, no account cart: « Ajouter au panier » creates a plain browser cart.
    let browser = guest_cart(&c.app, product, 2).await;
    // What `DELETE /customer/sessions/current` does with the browser's `X-Cart-Token`.
    let store =
        gelyan_core::accounts::cart_merge::guest_cart_store(&c.app, &browser, session.channel_id)
            .await
            .expect("store")
            .expect("the browser cart is in the session's channel");
    merge_at_sign_in(&c.app, id, store, Some(&browser), &[])
        .await
        .expect("keep");
    c.svc.logout(signed.token.expose()).await.expect("logout");
    assert_eq!(
        gelyan_core::accounts::cart_merge::cart_owner(&c.app, &browser)
            .await
            .expect("owner"),
        None,
        "the browser token no longer opens anything"
    );
    let back = merge_at_sign_in(&c.app, id, c.scope.store_id, None, &[])
        .await
        .expect("restore");
    assert_eq!(
        back.cart.expect("the cart comes back").items[0]
            .qty
            .parse::<Decimal>()
            .ok(),
        Some(Decimal::from(2))
    );
    // A cart of another channel is never picked up.
    assert_eq!(
        gelyan_core::accounts::cart_merge::guest_cart_store(&c.app, &browser, Uuid::now_v7())
            .await
            .expect("store"),
        None
    );
}

/// `n` distinct sellable physical products with at least 5 units in stock.
async fn physical_products(app: &PgPool, n: i64) -> Vec<Uuid> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT p.id FROM products p JOIN inventory_items ii ON ii.product_id = p.id
          WHERE p.status = 'active' AND p.product_type = 'simple' AND ii.manage_stock
            AND NOT ii.allow_backorder AND ii.quantity - ii.reserved_qty >= 5
          ORDER BY p.id LIMIT $1",
    )
    .bind(n)
    .fetch_all(app)
    .await
    .expect("seeded physical products");
    assert_eq!(
        ids.len() as i64,
        n,
        "the demo catalog has {n} stocked products"
    );
    ids
}

async fn cart_id_of(app: &PgPool, token: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM carts WHERE guest_token_hash = $1")
        .bind(gelyan_core::cart::hash_opaque_token(token))
        .fetch_one(app)
        .await
        .expect("cart by token")
}

async fn add(app: &PgPool, token: Option<&str>, product: Uuid, qty: i64) -> String {
    add_cart_item(app, token, None, product, Decimal::from(qty), json!({}))
        .await
        .expect("add cart item")
        .cart_token
        .or_else(|| token.map(str::to_owned))
        .expect("cart token")
}

/// Out of stock, as the migrator (a runtime path never sets stock this way).
async fn sold_out(migrator: &PgPool, product: Uuid) {
    sqlx::query("UPDATE inventory_items SET quantity = reserved_qty WHERE product_id = $1")
        .bind(product)
        .execute(migrator)
        .await
        .expect("sold out");
}

fn qty_of(cart: &gelyan_core::CartView, product: Uuid) -> Option<Decimal> {
    cart.items
        .iter()
        .find(|i| i.product_id == product)
        .and_then(|i| i.qty.parse::<Decimal>().ok())
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a4_guest_and_account_carts_compose_exactly(pool: PgPool) {
    let c = ctx_demo(&pool).await;
    let (id, _) = verified_account(&c, "a4@example.test").await;
    let [a, b, cc] = physical_products(&c.app, 3).await[..] else {
        unreachable!("three products")
    };

    // Account cart: 1 × A and 1 × C, then C sells out.
    let own = add(&c.app, None, a, 1).await;
    let own = add(&c.app, Some(&own), cc, 1).await;
    let adopted = merge_at_sign_in(&c.app, id, c.scope.store_id, Some(&own), &[])
        .await
        .expect("adopt");
    assert!(adopted.adjustments.is_empty());
    sold_out(&pool, cc).await;

    // Guest cart of another browser: 2 × A and 1 × B.
    let guest = add(&c.app, None, a, 2).await;
    let guest = add(&c.app, Some(&guest), b, 1).await;
    let guest_id = cart_id_of(&c.app, &guest).await;
    let guest_lines: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cart_items WHERE cart_id = $1")
        .bind(guest_id)
        .fetch_one(&c.app)
        .await
        .expect("guest lines");
    assert_eq!(guest_lines, 2);

    let merged = merge_at_sign_in(&c.app, id, c.scope.store_id, Some(&guest), &[])
        .await
        .expect("merge");
    let cart = merged.cart.expect("cart");
    assert_eq!(cart.items.len(), 2, "exactly A and B");
    assert_eq!(qty_of(&cart, a), Some(Decimal::from(3)));
    assert_eq!(qty_of(&cart, b), Some(Decimal::ONE));
    assert_eq!(qty_of(&cart, cc), None);
    let removed: Vec<_> = merged
        .adjustments
        .iter()
        .filter(|x| x.kind == CartAdjustmentKind::ItemRemovedUnavailable)
        .collect();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].product_id, Some(cc));

    // The guest cart itself (by id): abandoned, emptied, no token, no personal data.
    type CartRow = (
        String,
        Option<Vec<u8>>,
        Option<String>,
        Option<serde_json::Value>,
        Option<serde_json::Value>,
    );
    let (status, token_hash, email, billing, shipping): CartRow = sqlx::query_as(
        "SELECT status, guest_token_hash, customer_email, billing_address, shipping_address
           FROM carts WHERE id = $1",
    )
    .bind(guest_id)
    .fetch_one(&c.app)
    .await
    .expect("the guest cart row is still there");
    assert_eq!(status, "abandoned");
    assert!(token_hash.is_none() && email.is_none() && billing.is_none() && shipping.is_none());
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cart_items WHERE cart_id = $1")
        .bind(guest_id)
        .fetch_one(&c.app)
        .await
        .expect("lines");
    assert_eq!(left, 0);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a4_price_change_seen_on_either_cart_is_announced_once(pool: PgPool) {
    let c = ctx_demo(&pool).await;
    let (id, _) = verified_account(&c, "price@example.test").await;
    let [a] = physical_products(&c.app, 1).await[..] else {
        unreachable!("one product")
    };
    let price_changes = |adj: &[gelyan_core::accounts::cart_merge::CartAdjustment]| {
        adj.iter()
            .filter(|x| x.kind == CartAdjustmentKind::PriceChanged)
            .count()
    };
    let own = add(&c.app, None, a, 1).await;
    merge_at_sign_in(&c.app, id, c.scope.store_id, Some(&own), &[])
        .await
        .expect("adopt");

    // 1. Nothing changed: no announcement.
    let guest = add(&c.app, None, a, 1).await;
    let merged = merge_at_sign_in(&c.app, id, c.scope.store_id, Some(&guest), &[])
        .await
        .expect("merge");
    assert_eq!(price_changes(&merged.adjustments), 0);

    // 2. The guest line showed a lower price than the catalog (and the account line): the
    //    shopper saw that price before signing in, the rise is announced once.
    let guest = add(&c.app, None, a, 1).await;
    sqlx::query(
        "UPDATE cart_items SET unit_price_incl_tax = unit_price_incl_tax - 1
          WHERE cart_id = (SELECT id FROM carts WHERE guest_token_hash = $1)",
    )
    .bind(gelyan_core::cart::hash_opaque_token(&guest))
    .execute(&pool)
    .await
    .expect("older guest price");
    let merged = merge_at_sign_in(&c.app, id, c.scope.store_id, Some(&guest), &[])
        .await
        .expect("merge");
    assert_eq!(price_changes(&merged.adjustments), 1);

    // 3. The account line kept an older price, the guest line is current: announced once.
    sqlx::query(
        "UPDATE cart_items SET unit_price_incl_tax = unit_price_incl_tax + 2
          WHERE cart_id = (SELECT id FROM carts WHERE customer_id = $1 AND status = 'active')",
    )
    .bind(id)
    .execute(&pool)
    .await
    .expect("older account price");
    let guest = add(&c.app, None, a, 1).await;
    let merged = merge_at_sign_in(&c.app, id, c.scope.store_id, Some(&guest), &[])
        .await
        .expect("merge");
    assert_eq!(price_changes(&merged.adjustments), 1);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a4_delivery_dropped_by_the_recalculation_is_announced(pool: PgPool) {
    let c = ctx_demo(&pool).await;
    let (id, _) = verified_account(&c, "ship@example.test").await;
    let [a] = physical_products(&c.app, 1).await[..] else {
        unreachable!("one product")
    };
    let virtual_product: Uuid = sqlx::query_scalar(
        "SELECT id FROM products WHERE product_type = 'virtual' AND status = 'active' LIMIT 1",
    )
    .fetch_one(&c.app)
    .await
    .expect("demo virtual product");
    let guest = add(&c.app, None, a, 1).await;
    let guest = add(&c.app, Some(&guest), virtual_product, 1).await;
    gelyan_core::update_cart_destination(&c.app, Some(&guest), None, "FR", Some("75004"))
        .await
        .expect("destination");
    gelyan_core::select_cart_shipping_method(
        &c.app,
        &guest,
        "standard",
        "flat_rate",
        &carriers(),
        &[],
    )
    .await
    .expect("shipping");
    sold_out(&pool, a).await;

    // A single cart (no account cart): the merge itself does not reset the method, the
    // recalculation drops it with the last physical line. Both changes are announced.
    let merged = merge_at_sign_in(&c.app, id, c.scope.store_id, Some(&guest), &[])
        .await
        .expect("adopt");
    let kinds: Vec<_> = merged.adjustments.iter().map(|x| x.kind).collect();
    assert_eq!(
        kinds,
        [
            CartAdjustmentKind::ItemRemovedUnavailable,
            CartAdjustmentKind::ShippingMethodReset
        ]
    );
    let cart = merged.cart.expect("cart");
    assert!(cart.shipping_method_code.is_none() && !cart.requires_shipping);
}

struct FailingRecalculation;
#[async_trait::async_trait]
impl gelyan_ext::CartHook for FailingRecalculation {
    fn id(&self) -> &'static str {
        "failing_test_hook"
    }
    async fn after_recalculate(
        &self,
        _ctx: &mut gelyan_ext::CartHookContext,
    ) -> Result<(), gelyan_types::GelyanError> {
        Err(gelyan_types::GelyanError::Internal {
            message: "test: recalculation failed".to_owned(),
        })
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a4_cart_is_kept_with_the_account_even_if_the_recalculation_fails(pool: PgPool) {
    let c = ctx_demo(&pool).await;
    let (id, signed) = verified_account(&c, "keep@example.test").await;
    let [a] = physical_products(&c.app, 1).await[..] else {
        unreachable!("one product")
    };
    // A cart started while signed in, kept at logout while a cart hook fails.
    let browser = add(&c.app, None, a, 2).await;
    let hooks: Vec<std::sync::Arc<dyn gelyan_ext::CartHook>> =
        vec![std::sync::Arc::new(FailingRecalculation)];
    let kept = merge_at_sign_in(&c.app, id, c.scope.store_id, Some(&browser), &hooks)
        .await
        .expect("the attachment does not depend on the recalculation");
    assert!(kept.cart.is_none(), "no recalculated view");
    c.svc.logout(signed.token.expose()).await.expect("logout");
    let back = merge_at_sign_in(&c.app, id, c.scope.store_id, None, &[])
        .await
        .expect("restore");
    assert_eq!(
        qty_of(&back.cart.expect("the cart comes back"), a),
        Some(Decimal::from(2))
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a4_two_merges_in_flight_together_merge_once(pool: PgPool) {
    let c = ctx_demo(&pool).await;
    let (id, _) = verified_account(&c, "overlap@example.test").await;
    let [a] = physical_products(&c.app, 1).await[..] else {
        unreachable!("one product")
    };
    let guest = add(&c.app, None, a, 2).await;
    let key = format!("cart-merge:{id}:{}", c.scope.store_id);

    // Hold the merge lock, start both merges, and wait until both are queued on it: the two
    // transactions are provably in flight at the same time.
    let mut holder = pool.acquire().await.expect("holder");
    sqlx::query("SELECT pg_advisory_lock(hashtextextended($1, 42))")
        .bind(&key)
        .execute(&mut *holder)
        .await
        .expect("hold");
    let spawn = |app: PgPool, store: Uuid, guest: String| {
        tokio::spawn(async move { merge_at_sign_in(&app, id, store, Some(&guest), &[]).await })
    };
    let first = spawn(c.app.clone(), c.scope.store_id, guest.clone());
    let second = spawn(c.app.clone(), c.scope.store_id, guest.clone());
    let mut waiting = 0_i64;
    for _ in 0..100 {
        waiting = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted",
        )
        .fetch_one(&pool)
        .await
        .expect("locks");
        if waiting == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(waiting, 2, "both merges wait on the same lock");
    sqlx::query("SELECT pg_advisory_unlock(hashtextextended($1, 42))")
        .bind(&key)
        .execute(&mut *holder)
        .await
        .expect("release");
    let (x, y) = (first.await.expect("join"), second.await.expect("join"));
    assert!(x.is_ok() && y.is_ok());
    let qty: Decimal = sqlx::query_scalar(
        "SELECT SUM(ci.qty) FROM cart_items ci JOIN carts ca ON ca.id = ci.cart_id
          WHERE ca.customer_id = $1 AND ca.status = 'active'",
    )
    .bind(id)
    .fetch_one(&c.app)
    .await
    .expect("qty");
    assert_eq!(qty, Decimal::from(2), "the guest lines are counted once");
}

// ============================================================================
// E — customer orders and guest tracking
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn e_signed_in_order_is_attached_and_guest_order_gets_a_link(pool: PgPool) {
    let c = ctx_demo(&pool).await;
    let (id, signed) = verified_account(&c, "buyer@example.test").await;
    let product = first_physical_product(&c.app).await;

    // Signed-in order: the cart is adopted by the account, then ordered with it.
    let guest = guest_cart(&c.app, product, 1).await;
    let merged = merge_at_sign_in(&c.app, id, c.scope.store_id, Some(&guest), &[])
        .await
        .expect("merge");
    let token = merged.cart_token.expect("token");

    // Someone else holding the token cannot order the account's cart.
    let stolen = gelyan_core::get_guest_cart(&c.app, Some(&token), None)
        .await
        .expect("cart");
    let refused = place_order_for_storefront(
        &c.app,
        &PlaceOrderInput {
            pricing_revision: None,
            cart_token: token.clone(),
            customer_email: "thief@example.test".to_owned(),
            customer_first_name: "X".to_owned(),
            customer_last_name: "Y".to_owned(),
            billing_address: fr_addr(),
            shipping_address: Some(fr_addr()),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: stolen.cart.grand_total,
        },
        &BankTransferProvider::demo(),
        &[],
        None,
        &[],
        &CheckoutAccount::default(),
    )
    .await;
    assert!(refused.is_err());

    let order = place(
        &c.app,
        token,
        "buyer@example.test",
        &CheckoutAccount {
            customer_id: Some(id),
            tracking_key: None,
            coupon_subject_key: None,
        },
    )
    .await;
    let (owner, guest_flag): (Option<Uuid>, bool) =
        sqlx::query_as("SELECT customer_id, is_guest_order FROM orders WHERE id = $1")
            .bind(order)
            .fetch_one(&c.app)
            .await
            .expect("order");
    assert_eq!(owner, Some(id));
    assert!(!guest_flag);
    let (orders, total) = c.svc.list_orders(id, 1).await.expect("orders");
    assert_eq!(total, 1);
    assert_eq!(orders[0].id, order);
    c.svc.order_detail(id, order).await.expect("detail");
    let _ = signed;

    // Guest order: a tracking link is created in the same transaction.
    let guest_cart_token = guest_cart(&c.app, product, 1).await;
    let guest_order = place(
        &c.app,
        guest_cart_token,
        "guest@example.test",
        &CheckoutAccount {
            customer_id: None,
            tracking_key: Some(c.svc.keys().tokens.clone()),
            coupon_subject_key: None,
        },
    )
    .await;
    let link_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM order_tracking_tokens WHERE order_id = $1 AND revoked_at IS NULL",
    )
    .bind(guest_order)
    .fetch_one(&c.app)
    .await
    .expect("tracking link");
    let link = c
        .svc
        .keys()
        .tokens
        .issue(TokenPurpose::OrderTracking, link_id);
    let detail = c.svc.tracking_lookup(link.expose()).await.expect("lookup");
    let value = serde_json::to_value(&detail).expect("json");
    assert_eq!(value["id"], json!(guest_order.to_string()));
    // Another customer's order is never reachable from the account area.
    assert!(matches!(
        c.svc.order_detail(id, guest_order).await,
        Err(AccountError::NotFound)
    ));

    // A new link revokes the old one, and only for the order's own address.
    let number: String = sqlx::query_scalar("SELECT order_number FROM orders WHERE id = $1")
        .bind(guest_order)
        .fetch_one(&c.app)
        .await
        .expect("number");
    c.svc
        .request_tracking_link(&c.scope, &number, "someone@example.test", None)
        .await
        .expect("generic");
    assert!(
        c.svc.tracking_lookup(link.expose()).await.is_ok(),
        "wrong address: nothing"
    );
    c.svc
        .request_tracking_link(&c.scope, &number, "GUEST@example.test", None)
        .await
        .expect("generic");
    assert!(matches!(
        c.svc.tracking_lookup(link.expose()).await,
        Err(AccountError::TrackingLinkInvalid)
    ));
    assert!(matches!(
        c.svc.tracking_lookup("not-a-token").await,
        Err(AccountError::TrackingLinkInvalid)
    ));
}

// ============================================================================
// F — Admin
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn f_operator_sees_masked_email_and_cannot_act(pool: PgPool) {
    let c = ctx(&pool).await;
    let (id, signed) = verified_account(&c, "camille.dupont@example.test").await;
    let filter = CustomerListFilter {
        q: Some("camille".to_owned()),
        page: 1,
        ..CustomerListFilter::default()
    };
    let (rows, total) = c
        .svc
        .admin_list_customers("operator", &filter)
        .await
        .expect("list");
    assert_eq!(total, 1);
    assert!(rows[0].email_masked);
    assert_ne!(rows[0].email, "camille.dupont@example.test");
    let detail = c
        .svc
        .admin_customer_detail("operator", id, 1)
        .await
        .expect("detail");
    assert!(detail.addresses.is_empty() && detail.phone.is_none());
    let (rows, _) = c
        .svc
        .admin_list_customers("admin", &filter)
        .await
        .expect("list");
    assert_eq!(rows[0].email, "camille.dupont@example.test");
    // A masked role cannot confirm a full address by searching it.
    let by_address = CustomerListFilter {
        q: Some("camille.dupont@example.test".to_owned()),
        page: 1,
        ..CustomerListFilter::default()
    };
    let (_, masked_total) = c
        .svc
        .admin_list_customers("operator", &by_address)
        .await
        .expect("list");
    assert_eq!(masked_total, 0);
    let (_, full_total) = c
        .svc
        .admin_list_customers("admin", &by_address)
        .await
        .expect("list");
    assert_eq!(full_total, 1);

    let operator = AdminActor {
        admin_id: Uuid::now_v7(),
        display_name: "Opé".to_owned(),
        role_code: "operator".to_owned(),
    };
    assert!(
        c.svc
            .admin_customer_action(&operator, id, AdminCustomerAction::Deactivate)
            .await
            .is_err()
    );
    let admin = AdminActor {
        role_code: "admin".to_owned(),
        ..operator
    };
    c.svc
        .admin_customer_action(&admin, id, AdminCustomerAction::Deactivate)
        .await
        .expect("deactivate");
    assert!(
        c.svc
            .verify_session(signed.token.expose())
            .await
            .expect("ok")
            .is_none()
    );
    assert!(matches!(
        c.svc
            .login(&c.scope, "camille.dupont@example.test", PASSWORD, &client())
            .await,
        Err(AccountError::InvalidCredentials)
    ));
    c.svc
        .admin_customer_action(&admin, id, AdminCustomerAction::Reactivate)
        .await
        .expect("reactivate");
    c.svc
        .login(&c.scope, "camille.dupont@example.test", PASSWORD, &client())
        .await
        .expect("login again");
}

// ============================================================================
// Housekeeping
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn housekeeping_purges_unverified_accounts_after_seven_days(pool: PgPool) {
    let c = ctx(&pool).await;
    c.svc
        .register(&c.scope, &registration("stale@example.test"))
        .await
        .expect("register");
    sqlx::query("UPDATE customers SET created_at = now() - interval '8 days' WHERE email = $1")
        .bind("stale@example.test")
        .execute(&pool)
        .await
        .expect("age");
    let report =
        gelyan_core::purge_housekeeping(&c.app, std::time::Duration::from_secs(7 * 86_400))
            .await
            .expect("housekeeping");
    assert!(report.purged_unverified_customers >= 1);
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM customers WHERE email = $1")
        .bind("stale@example.test")
        .fetch_one(&c.app)
        .await
        .expect("count");
    assert_eq!(left, 0);
}

// ============================================================================
// A1/E — order attachment, tracking lifetime and revocation
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a1_confirmation_offer_attaches_once_and_tracking_follows_the_order(pool: PgPool) {
    let c = ctx_demo(&pool).await;
    let product = first_physical_product(&c.app).await;
    let guest = CheckoutAccount {
        customer_id: None,
        tracking_key: Some(c.svc.keys().tokens.clone()),
        coupon_subject_key: None,
    };
    let placed = place_full(
        &c.app,
        guest_cart(&c.app, product, 1).await,
        "lea@example.test",
        &guest,
    )
    .await;

    // The confirmation page offer: the order is attached once the address is verified.
    let mut offer = registration("lea@example.test");
    offer.order_id = Some(placed.order_id);
    offer.order_token = Some(placed.tracking_token.clone());
    c.svc.register(&c.scope, &offer).await.expect("register");
    let id = customer_id_of(&c.app, "lea@example.test").await;
    let before: Option<Uuid> = sqlx::query_scalar("SELECT customer_id FROM orders WHERE id = $1")
        .bind(placed.order_id)
        .fetch_one(&c.app)
        .await
        .expect("order");
    assert_eq!(before, None, "nothing is attached before verification");
    let link = open_token(&c, id, TokenPurpose::EmailVerification)
        .await
        .expect("link");
    c.svc
        .verify_email(&c.scope, &link, PASSWORD, &client())
        .await
        .expect("verify");
    let (owner, is_guest): (Option<Uuid>, bool) =
        sqlx::query_as("SELECT customer_id, is_guest_order FROM orders WHERE id = $1")
            .bind(placed.order_id)
            .fetch_one(&c.app)
            .await
            .expect("order");
    assert_eq!(owner, Some(id));
    assert!(!is_guest);

    // The runtime can neither detach nor reassign an attached order.
    for sql in [
        "UPDATE orders SET customer_id = NULL WHERE id = $1",
        "UPDATE orders SET is_guest_order = TRUE WHERE id = $1",
    ] {
        assert!(
            sqlx::query(sql)
                .bind(placed.order_id)
                .execute(&c.app)
                .await
                .is_err(),
            "{sql}"
        );
    }

    // A guest order's link lives until settlement, then 180 days.
    let other = place(
        &c.app,
        guest_cart(&c.app, product, 1).await,
        "max@example.test",
        &guest,
    )
    .await;
    let expires: Option<OffsetDateTime> = sqlx::query_scalar(
        "SELECT expires_at FROM order_tracking_tokens WHERE order_id = $1 AND revoked_at IS NULL",
    )
    .bind(other)
    .fetch_one(&c.app)
    .await
    .expect("link");
    assert_eq!(expires, None);
    sqlx::query("UPDATE orders SET order_status = 'canceled', updated_at = now() WHERE id = $1")
        .bind(other)
        .execute(&c.app)
        .await
        .expect("cancel");
    let hours: i64 = sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM expires_at - now())::bigint / 3600
           FROM order_tracking_tokens WHERE order_id = $1 AND revoked_at IS NULL",
    )
    .bind(other)
    .fetch_one(&c.app)
    .await
    .expect("expiry");
    assert!((179 * 24..=180 * 24).contains(&hours), "{hours}");

    // Restriction revokes every link at once.
    sqlx::query(
        "UPDATE orders SET restricted_at = now(), restriction_reason = 'erasure' WHERE id = $1",
    )
    .bind(other)
    .execute(&pool)
    .await
    .expect("restrict");
    let open: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM order_tracking_tokens WHERE order_id = $1 AND revoked_at IS NULL",
    )
    .bind(other)
    .fetch_one(&c.app)
    .await
    .expect("count");
    assert_eq!(open, 0);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn f_admin_resend_sends_a_verification_link_not_a_reset(pool: PgPool) {
    let c = ctx(&pool).await;
    c.svc
        .register(&c.scope, &registration("pending@example.test"))
        .await
        .expect("register");
    let id = customer_id_of(&c.app, "pending@example.test").await;
    let first = open_token(&c, id, TokenPurpose::EmailVerification)
        .await
        .expect("first link");
    let admin = AdminActor {
        admin_id: Uuid::now_v7(),
        display_name: "Admin".to_owned(),
        role_code: "admin".to_owned(),
    };
    c.svc
        .admin_customer_action(&admin, id, AdminCustomerAction::ResendVerification)
        .await
        .expect("resend");
    let second = open_token(&c, id, TokenPurpose::EmailVerification)
        .await
        .expect("a new verification link");
    assert_ne!(first, second, "the previous link is replaced");
    assert!(
        open_token(&c, id, TokenPurpose::PasswordReset)
            .await
            .is_none(),
        "no reset link"
    );
    assert_eq!(outbox_count(&c.app, "email_verification", id).await, 2);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a1_reset_of_an_unverified_offer_account_keeps_the_order(pool: PgPool) {
    let c = ctx_demo(&pool).await;
    let product = first_physical_product(&c.app).await;
    let guest = CheckoutAccount {
        customer_id: None,
        tracking_key: Some(c.svc.keys().tokens.clone()),
        coupon_subject_key: None,
    };
    let placed = place_full(
        &c.app,
        guest_cart(&c.app, product, 1).await,
        "noe@example.test",
        &guest,
    )
    .await;
    let mut offer = registration("noe@example.test");
    offer.order_id = Some(placed.order_id);
    offer.order_token = Some(placed.tracking_token.clone());
    c.svc.register(&c.scope, &offer).await.expect("register");
    let id = customer_id_of(&c.app, "noe@example.test").await;
    // The buyer forgets the password before confirming: the reset confirms the address.
    c.svc
        .request_password_reset(&c.scope, "noe@example.test", None)
        .await
        .expect("generic answer");
    let reset = open_token(&c, id, TokenPurpose::PasswordReset)
        .await
        .expect("reset link");
    c.svc
        .confirm_password_reset(&c.scope, &reset, "Granit-Rose-Choisi-2026", &client())
        .await
        .expect("reset");
    let owner: Option<Uuid> = sqlx::query_scalar("SELECT customer_id FROM orders WHERE id = $1")
        .bind(placed.order_id)
        .fetch_one(&c.app)
        .await
        .expect("order");
    assert_eq!(owner, Some(id), "the offered order follows the account");
}

// ============================================================================
// Review fixes (PR #58)
// ============================================================================

async fn guest_order_number(c: &Ctx, email: &str) -> (Uuid, String) {
    let product = first_physical_product(&c.app).await;
    let order = place(
        &c.app,
        guest_cart(&c.app, product, 1).await,
        email,
        &CheckoutAccount {
            customer_id: None,
            tracking_key: Some(c.svc.keys().tokens.clone()),
            coupon_subject_key: None,
        },
    )
    .await;
    let number: String = sqlx::query_scalar("SELECT order_number FROM orders WHERE id = $1")
        .bind(order)
        .fetch_one(&c.app)
        .await
        .expect("number");
    (order, number)
}

async fn tracking_links(app: &PgPool, order: Uuid) -> Vec<(Option<OffsetDateTime>, bool)> {
    sqlx::query_as(
        "SELECT expires_at, revoked_at IS NULL FROM order_tracking_tokens
          WHERE order_id = $1 ORDER BY created_at, id",
    )
    .bind(order)
    .fetch_all(app)
    .await
    .expect("links")
}

/// P14A-023: a renewal inherits the settled deadline; past it, no link is sent.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn e_renewal_keeps_the_settlement_deadline(pool: PgPool) {
    let c = ctx_demo(&pool).await;
    let (order, number) = guest_order_number(&c, "renew@example.test").await;
    sqlx::query("UPDATE orders SET order_status = 'canceled', updated_at = now() WHERE id = $1")
        .bind(order)
        .execute(&c.app)
        .await
        .expect("settle");
    // Settled 170 days ago: 10 days of the 180 remain.
    sqlx::query(
        "UPDATE order_tracking_tokens SET expires_at = date_trunc('second', now()) + interval '10 days'
          WHERE order_id = $1",
    )
    .bind(order)
    .execute(&pool)
    .await
    .expect("age the link");
    let deadline = tracking_links(&c.app, order).await[0].0.expect("deadline");
    c.svc
        .request_tracking_link(&c.scope, &number, "renew@example.test", None)
        .await
        .expect("generic");
    let links = tracking_links(&c.app, order).await;
    assert_eq!(links.len(), 2);
    assert!(!links[0].1, "the previous link is revoked");
    assert_eq!(links[1], (Some(deadline), true), "same business deadline");

    // Day 181: the deadline has passed, nothing is issued nor sent.
    sqlx::query(
        "UPDATE order_tracking_tokens SET expires_at = now() - interval '1 day'
          WHERE order_id = $1 AND revoked_at IS NULL",
    )
    .bind(order)
    .execute(&pool)
    .await
    .expect("expire");
    let sent_before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM email_outbox WHERE template_id = 'guest_tracking_link'
            AND payload->>'order_id' = $1",
    )
    .bind(order.to_string())
    .fetch_one(&c.app)
    .await
    .expect("sent");
    c.svc
        .request_tracking_link(&c.scope, &number, "renew@example.test", None)
        .await
        .expect("generic");
    assert_eq!(tracking_links(&c.app, order).await.len(), 2);
    let sent_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM email_outbox WHERE template_id = 'guest_tracking_link'
            AND payload->>'order_id' = $1",
    )
    .bind(order.to_string())
    .fetch_one(&c.app)
    .await
    .expect("sent");
    assert_eq!(sent_after, sent_before);

    // A historical order settled before any link existed starts its 180 days at the renewal.
    let (old, old_number) = guest_order_number(&c, "history@example.test").await;
    sqlx::query("UPDATE orders SET order_status = 'canceled', updated_at = now() WHERE id = $1")
        .bind(old)
        .execute(&c.app)
        .await
        .expect("settle");
    sqlx::query("DELETE FROM order_tracking_tokens WHERE order_id = $1")
        .bind(old)
        .execute(&pool)
        .await
        .expect("historical order");
    c.svc
        .request_tracking_link(&c.scope, &old_number, "history@example.test", None)
        .await
        .expect("generic");
    let hours: i64 = sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM expires_at - now())::bigint / 3600
           FROM order_tracking_tokens WHERE order_id = $1 AND revoked_at IS NULL",
    )
    .bind(old)
    .fetch_one(&c.app)
    .await
    .expect("expiry");
    assert!((179 * 24..=180 * 24).contains(&hours), "{hours}");
}

/// P14A-051: a second reset request invalidates the first link, still unused.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a3_second_reset_request_replaces_the_first_link(pool: PgPool) {
    let c = ctx(&pool).await;
    let (id, _) = verified_account(&c, "twice@example.test").await;
    c.svc
        .request_password_reset(&c.scope, "twice@example.test", None)
        .await
        .expect("first");
    let first = open_token(&c, id, TokenPurpose::PasswordReset)
        .await
        .expect("first link");
    c.svc
        .request_password_reset(&c.scope, "twice@example.test", None)
        .await
        .expect("second");
    let second = open_token(&c, id, TokenPurpose::PasswordReset)
        .await
        .expect("second link");
    assert_ne!(first, second);
    assert!(matches!(
        c.svc
            .confirm_password_reset(&c.scope, &first, "Granit-Rose-Choisi-2026", &client())
            .await,
        Err(AccountError::TokenInvalid)
    ));
    c.svc
        .confirm_password_reset(&c.scope, &second, "Granit-Rose-Choisi-2026", &client())
        .await
        .expect("the second link works");
    assert!(matches!(
        c.svc
            .confirm_password_reset(&c.scope, &second, "Granit-Rose-Encore-2026", &client())
            .await,
        Err(AccountError::TokenInvalid)
    ));
}

/// P14A-050: the 26th failure of the day is refused, persisted in SQL, for both kinds of address.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a3_daily_cap_is_persisted_and_ends_with_the_window(pool: PgPool) {
    use gelyan_core::accounts::throttle::{MAX_FAILURES_PER_WINDOW, WINDOW, delay_after};
    let c = ctx(&pool).await;
    verified_account(&c, "capped@example.test").await;
    for address in ["capped@example.test", "nobody@example.test"] {
        let start = c.svc.now();
        for n in 1..=MAX_FAILURES_PER_WINDOW {
            assert!(
                matches!(
                    c.svc
                        .login(&c.scope, address, "wrong-password-1", &client())
                        .await,
                    Err(AccountError::InvalidCredentials)
                ),
                "{address} failure {n}"
            );
            if let Some(delay) = delay_after(n).filter(|_| n < MAX_FAILURES_PER_WINDOW) {
                c.clock.advance(delay);
            }
        }
        assert!(
            c.svc.now() < start + WINDOW,
            "25 failures fit in the window"
        );
        let failures: Vec<i32> = sqlx::query_scalar(
            "SELECT failures FROM customer_login_throttles WHERE failures >= 25",
        )
        .fetch_all(&c.app)
        .await
        .expect("rows");
        assert!(!failures.is_empty(), "{address}: the count is stored");
        // The 26th attempt is refused, even with the right password, until the window ends.
        match c.svc.login(&c.scope, address, PASSWORD, &client()).await {
            Err(AccountError::TooManyAttempts { retry_after_secs }) => {
                let left = (start + WINDOW - c.svc.now()).whole_seconds();
                assert!(
                    u64::try_from(left).is_ok_and(|l| retry_after_secs.abs_diff(l) <= 1),
                    "{retry_after_secs} vs {left}"
                );
            }
            other => panic!("{address}: expected the cap, got {other:?}"),
        }
        c.clock.advance(start + WINDOW - c.svc.now());
        let next = c.svc.login(&c.scope, address, PASSWORD, &client()).await;
        if address == "capped@example.test" {
            next.expect("a new window starts");
        } else {
            assert!(matches!(next, Err(AccountError::InvalidCredentials)));
        }
        sqlx::query("DELETE FROM customer_login_throttles")
            .execute(&pool)
            .await
            .expect("reset");
    }
}

/// P14A-048: the same address opens an independent account on another channel.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a2_same_address_on_two_channels_makes_two_accounts(pool: PgPool) {
    let c = ctx(&pool).await;
    let channel_two: Uuid = sqlx::query_scalar(
        "INSERT INTO channels (legal_entity_id, code, name, base_currency, default_country)
         SELECT legal_entity_id, 'second', 'Second channel', base_currency, default_country
           FROM channels WHERE id = $1 RETURNING id",
    )
    .bind(c.scope.channel_id)
    .fetch_one(&pool)
    .await
    .expect("second channel");
    sqlx::query(
        "INSERT INTO stores (channel_id, code, name, base_url, is_default)
         VALUES ($1, 'second-store', 'Second store', 'https://second.example.test', true)",
    )
    .bind(channel_two)
    .execute(&pool)
    .await
    .expect("second store");
    let second = resolve_store_scope(&c.app, Some("second-store"))
        .await
        .expect("second scope");
    assert_eq!(second.channel_id, channel_two);

    c.svc
        .register(&c.scope, &registration("both@example.test"))
        .await
        .expect("first channel");
    // Same channel, other letter case: still one account there.
    c.svc
        .register(&c.scope, &registration("BOTH@example.test"))
        .await
        .expect("silent duplicate");
    c.svc
        .register(&second, &registration("both@example.test"))
        .await
        .expect("second channel");
    let accounts: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT id, channel_id FROM customers WHERE LOWER(email) = 'both@example.test'
          ORDER BY channel_id",
    )
    .fetch_all(&c.app)
    .await
    .expect("accounts");
    assert_eq!(accounts.len(), 2);
    assert_ne!(accounts[0].0, accounts[1].0);
    for (id, channel) in &accounts {
        assert_eq!(
            outbox_count(&c.app, "email_verification", *id).await,
            1,
            "{channel}: its own verification message"
        );
        let store: Uuid = sqlx::query_scalar(
            "SELECT store_id FROM email_outbox WHERE template_id = 'email_verification'
                AND payload->>'customer_id' = $1",
        )
        .bind(id.to_string())
        .fetch_one(&c.app)
        .await
        .expect("store");
        let store_channel: Uuid = sqlx::query_scalar("SELECT channel_id FROM stores WHERE id = $1")
            .bind(store)
            .fetch_one(&c.app)
            .await
            .expect("channel");
        assert_eq!(store_channel, *channel);
    }
}

/// P14A-049: the 24-hour link and the 7-day purge, just before and just after their bounds.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn housekeeping_and_verification_bounds(pool: PgPool) {
    use gelyan_core::accounts::purge_account_data;
    let c = ctx(&pool).await;
    // Verification: valid at 24 h − 1 s, refused at 24 h + 1 s.
    c.svc
        .register(&c.scope, &registration("late@example.test"))
        .await
        .expect("register");
    let late = customer_id_of(&c.app, "late@example.test").await;
    let link = open_token(&c, late, TokenPurpose::EmailVerification)
        .await
        .expect("link");
    c.clock.advance(Duration::hours(24) + Duration::seconds(1));
    assert!(matches!(
        c.svc
            .verify_email(&c.scope, &link, PASSWORD, &client())
            .await,
        Err(AccountError::TokenInvalid)
    ));
    c.svc
        .register(&c.scope, &registration("ontime@example.test"))
        .await
        .expect("register");
    let ontime = customer_id_of(&c.app, "ontime@example.test").await;
    let link = open_token(&c, ontime, TokenPurpose::EmailVerification)
        .await
        .expect("link");
    c.clock.advance(Duration::hours(24) - Duration::seconds(1));
    c.svc
        .verify_email(&c.scope, &link, PASSWORD, &client())
        .await
        .expect("still valid");

    // Purge: an unverified account is kept at 7 days − 1 s and removed at 7 days + 1 s; a
    // verified one is never removed.
    let created: OffsetDateTime =
        sqlx::query_scalar("SELECT created_at FROM customers WHERE id = $1")
            .bind(late)
            .fetch_one(&c.app)
            .await
            .expect("created");
    let exists = |id: Uuid| {
        let app = c.app.clone();
        async move {
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM customers WHERE id = $1")
                .bind(id)
                .fetch_one(&app)
                .await
                .expect("count")
                == 1
        }
    };
    purge_account_data(&c.app, created + Duration::days(7) - Duration::seconds(1))
        .await
        .expect("purge");
    assert!(exists(late).await, "kept just before 7 days");
    let report = purge_account_data(&c.app, created + Duration::days(7) + Duration::seconds(1))
        .await
        .expect("purge");
    assert!(!exists(late).await, "removed just after 7 days");
    assert!(report.purged_unverified_customers >= 1);
    assert!(exists(ontime).await, "a verified account stays");
}

/// P14A-015: the offered order is still attached after the first link was purged (day 2).
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a1_offer_survives_the_purge_of_the_first_link(pool: PgPool) {
    use gelyan_core::accounts::purge_account_data;
    let c = ctx_demo(&pool).await;
    let product = first_physical_product(&c.app).await;
    let placed = place_full(
        &c.app,
        guest_cart(&c.app, product, 1).await,
        "later@example.test",
        &CheckoutAccount {
            customer_id: None,
            tracking_key: Some(c.svc.keys().tokens.clone()),
            coupon_subject_key: None,
        },
    )
    .await;
    let mut offer = registration("later@example.test");
    offer.order_id = Some(placed.order_id);
    offer.order_token = Some(placed.tracking_token.clone());
    c.svc.register(&c.scope, &offer).await.expect("register");
    let id = customer_id_of(&c.app, "later@example.test").await;
    // Day 2: the first link expired a day ago and housekeeping removed it.
    c.clock.advance(Duration::days(2) + Duration::hours(1));
    let report = purge_account_data(&c.app, c.svc.now())
        .await
        .expect("purge");
    assert!(report.purged_customer_tokens >= 1);
    assert!(
        open_token(&c, id, TokenPurpose::EmailVerification)
            .await
            .is_none()
    );
    c.svc
        .resend_verification(&c.scope, "later@example.test", None)
        .await
        .expect("resend");
    let link = open_token(&c, id, TokenPurpose::EmailVerification)
        .await
        .expect("new link");
    c.svc
        .verify_email(&c.scope, &link, PASSWORD, &client())
        .await
        .expect("verify");
    let owner: Option<Uuid> = sqlx::query_scalar("SELECT customer_id FROM orders WHERE id = $1")
        .bind(placed.order_id)
        .fetch_one(&c.app)
        .await
        .expect("order");
    assert_eq!(owner, Some(id));
    let pending: Option<Uuid> =
        sqlx::query_scalar("SELECT pending_order_id FROM customers WHERE id = $1")
            .bind(id)
            .fetch_one(&c.app)
            .await
            .expect("pending");
    assert_eq!(pending, None, "the offer is spent");
}

/// P14A-059: concurrent issuances of the same purpose leave one open link and no error.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a1_concurrent_resends_leave_one_open_link(pool: PgPool) {
    let c = ctx(&pool).await;
    c.svc
        .register(&c.scope, &registration("race@example.test"))
        .await
        .expect("register");
    let id = customer_id_of(&c.app, "race@example.test").await;
    let (a, b) = tokio::join!(
        c.svc
            .resend_verification(&c.scope, "race@example.test", None),
        c.svc
            .resend_verification(&c.scope, "race@example.test", None),
    );
    a.expect("first resend");
    b.expect("second resend");
    let open: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_tokens WHERE customer_id = $1 AND consumed_at IS NULL",
    )
    .bind(id)
    .fetch_one(&c.app)
    .await
    .expect("count");
    assert_eq!(open, 1);
}

/// P14A-005: two flats of one building are two addresses; the same address is saved once.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a1_checkout_saves_each_distinct_address_once(pool: PgPool) {
    let c = ctx(&pool).await;
    let (id, _) = verified_account(&c, "flats@example.test").await;
    let mut flat_a = fr_addr();
    flat_a.street_line2 = Some("Appartement 12".to_owned());
    let mut flat_b = fr_addr();
    flat_b.street_line2 = Some("Appartement 34".to_owned());
    let a = c.svc.save_checkout_address(id, &flat_a).await.expect("a");
    let b = c.svc.save_checkout_address(id, &flat_b).await.expect("b");
    assert!(a.is_some() && b.is_some());
    assert_ne!(a, b, "the second line tells them apart");
    // The same address again, other letter case: no copy.
    let mut again = flat_a.clone();
    again.city = "PARIS".to_owned();
    again.street_line2 = Some("appartement 12".to_owned());
    assert_eq!(
        c.svc
            .save_checkout_address(id, &again)
            .await
            .expect("again"),
        a
    );
    // A different recipient or phone at the same place is a different address.
    let mut other_phone = flat_a.clone();
    other_phone.phone = Some("+33612345678".to_owned());
    let p = c
        .svc
        .save_checkout_address(id, &other_phone)
        .await
        .expect("phone");
    assert!(p.is_some() && p != a);
    assert_eq!(c.svc.list_addresses(id).await.expect("list").len(), 3);
}

/// P14A-029: unticking a default in the address form removes it.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a1_unticking_a_default_removes_it(pool: PgPool) {
    let c = ctx(&pool).await;
    let (id, _) = verified_account(&c, "untick@example.test").await;
    let first = c
        .svc
        .create_address(id, &fr_addr(), DefaultFlags::default())
        .await
        .expect("first");
    assert!(first.is_default_billing && first.is_default_shipping);
    let updated = c
        .svc
        .update_address(
            id,
            first.id,
            &fr_addr(),
            DefaultFlags {
                billing: true,
                shipping: false,
            },
        )
        .await
        .expect("update");
    assert!(updated.is_default_billing);
    assert!(
        !updated.is_default_shipping,
        "the unticked default is removed"
    );
}

/// P14A-016: the upgrade keeps, for each kind, the default most recently updated *before* it ran.
#[sqlx::test(migrations = false)]
async fn migration_repairs_double_defaults_on_original_dates(pool: PgPool) {
    use sqlx::migrate::Migrate;
    gelyan_core::MIGRATOR
        .run_to(20260101000029, &pool)
        .await
        .expect("migrations before P1.4a");
    gelyan_core::seed_baseline(&pool).await.expect("seed");
    let customer: Uuid = sqlx::query_scalar(
        "INSERT INTO customers (channel_id, group_id, email, password_hash, first_name, last_name)
         SELECT (SELECT id FROM channels ORDER BY created_at LIMIT 1),
                (SELECT id FROM customer_groups WHERE code = 'general'),
                'legacy@example.test', 'x', 'Léa', 'Martin'
         RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .expect("legacy customer");
    let mut ids = Vec::new();
    for (street, bill, ship, days) in [
        ("A", true, true, 3),
        ("B", true, false, 1),
        ("C", false, true, 2),
    ] {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO customer_addresses (customer_id, first_name, last_name, street_line1, city,
                                             postcode, country_code, is_default_bill,
                                             is_default_ship, updated_at)
             VALUES ($1, 'Léa', 'Martin', $2, 'Paris', '75004', 'FR', $3, $4,
                     now() - make_interval(days => $5))
             RETURNING id",
        )
        .bind(customer)
        .bind(street)
        .bind(bill)
        .bind(ship)
        .bind(days)
        .fetch_one(&pool)
        .await
        .expect("legacy address");
        ids.push(id);
    }
    let mut conn = pool.acquire().await.expect("connection");
    gelyan_core::MIGRATOR
        .run(&mut *conn)
        .await
        .expect("P1.4a migration");
    conn.unlock().await.expect("unlock");
    drop(conn);
    let flags: Vec<(Uuid, bool, bool)> = sqlx::query_as(
        "SELECT id, is_default_bill, is_default_ship FROM customer_addresses
          WHERE customer_id = $1 ORDER BY street_line1",
    )
    .bind(customer)
    .fetch_all(&pool)
    .await
    .expect("flags");
    assert_eq!(
        flags,
        vec![
            (ids[0], false, false),
            (ids[1], true, false),
            (ids[2], false, true)
        ],
        "B keeps billing (newest of A/B), C keeps shipping (newest of A/C)"
    );
}

// ---------------------------------------------------------------------------
// Messages actually rendered through the capture transport (P14A-022/036/037)
// ---------------------------------------------------------------------------

struct MailBench {
    svc: AccountsService,
    capture: std::sync::Arc<gelyan_ext::CaptureEmailTransport>,
    worker: gelyan_core::AsyncWorker,
}

async fn mail_bench(app: &PgPool) -> MailBench {
    use gelyan_core::mail::core_mail_config_section_with_metadata;
    use gelyan_core::mail::outbox::JOB_TYPE_EMAIL_DELIVER;
    use gelyan_core::mail::service::{MailJobHandler, MailService};
    use gelyan_core::mail::settings::{
        CONFIG_MAIL_SENDER_EMAIL, CONFIG_MAIL_TRANSPORT, MAIL_MODULE_ID,
    };
    use gelyan_ext::{EmailTransport, GelyanBuilder};
    use std::sync::Arc;

    let capture = Arc::new(gelyan_ext::CaptureEmailTransport::new());
    let config = Arc::new(
        gelyan_core::ConfigService::new_with_metadata(
            app.clone(),
            gelyan_core::MasterKey::generate(),
            vec![core_mail_config_section_with_metadata()],
        )
        .expect("config service"),
    );
    for (path, value) in [
        (CONFIG_MAIL_SENDER_EMAIL, json!("no-reply@kopang.test")),
        (CONFIG_MAIL_TRANSPORT, json!("capture")),
    ] {
        sqlx::query(
            r#"INSERT INTO config_values (scope_type, module_id, path, value_json)
               VALUES ('global', $1, $2, $3)
               ON CONFLICT (scope_type, COALESCE(scope_id, '00000000-0000-0000-0000-000000000000'::uuid), module_id, path)
               DO UPDATE SET value_json = EXCLUDED.value_json"#,
        )
        .bind(MAIL_MODULE_ID)
        .bind(path)
        .bind(value)
        .execute(app)
        .await
        .expect("mail config");
    }
    let registry = Arc::new(
        GelyanBuilder::new()
            .with_email_transport(capture.clone() as Arc<dyn EmailTransport>)
            .build()
            .expect("registry"),
    );
    let svc = AccountsService::new(app.clone(), config.account_keys());
    let service = Arc::new(MailService::new(
        app.clone(),
        config,
        registry.clone(),
        true,
        None,
    ));
    let worker =
        gelyan_core::AsyncWorker::new(app.clone(), gelyan_core::WorkerConfig::default(), &registry)
            .with_handler(
                JOB_TYPE_EMAIL_DELIVER,
                Arc::new(MailJobHandler::new(service)),
            );
    MailBench {
        svc,
        capture,
        worker,
    }
}

impl MailBench {
    async fn drain(&self) {
        for _ in 0..200 {
            if matches!(
                self.worker.process_one().await.expect("worker step"),
                gelyan_core::WorkerStepOutcome::Idle
            ) {
                return;
            }
        }
        panic!("the mail queue does not drain");
    }

    fn body_to(&self, to: &str, subject_part: &str) -> Option<String> {
        self.capture
            .messages()
            .into_iter()
            .rev()
            .find(|m| m.to == to && m.subject.contains(subject_part))
            .map(|m| m.text_body)
    }
}

async fn outcome(app: &PgPool, template: &str, customer: Uuid) -> (String, Option<String>) {
    sqlx::query_as(
        "SELECT status, failure_code FROM email_outbox
          WHERE template_id = $1 AND payload->>'customer_id' = $2
          ORDER BY created_at DESC LIMIT 1",
    )
    .bind(template)
    .bind(customer.to_string())
    .fetch_one(app)
    .await
    .expect("outbox row")
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn mail_notices_follow_the_account_state(pool: PgPool) {
    let c = ctx(&pool).await;
    let bench = mail_bench(&c.app).await;
    let svc = &bench.svc;
    svc.register(&c.scope, &registration("notice@example.test"))
        .await
        .expect("register");
    let id = customer_id_of(&c.app, "notice@example.test").await;
    bench.drain().await;
    assert_eq!(
        outcome(&c.app, "email_verification", id).await,
        ("sent".to_owned(), None)
    );
    let row: Uuid = sqlx::query_scalar(
        "SELECT id FROM customer_tokens WHERE customer_id = $1 AND consumed_at IS NULL",
    )
    .bind(id)
    .fetch_one(&c.app)
    .await
    .expect("token");
    let link = svc
        .keys()
        .tokens
        .issue(TokenPurpose::EmailVerification, row);
    let body = bench
        .body_to("notice@example.test", "")
        .expect("verification message");
    assert!(
        body.contains(&format!("#t={}", link.expose())),
        "the link is in the message"
    );
    let signed = svc
        .verify_email(&c.scope, link.expose(), PASSWORD, &client())
        .await
        .expect("verify");
    let session = svc
        .verify_session(signed.token.expose())
        .await
        .expect("ok")
        .expect("session");

    // P14A-022: the notice to the old address is sent even once the credential row is gone.
    svc.request_email_change(&c.scope, &session, PASSWORD, "nouvelle@example.test")
        .await
        .expect("request");
    sqlx::query("DELETE FROM customer_tokens WHERE customer_id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .expect("credential purged");
    bench.drain().await;
    assert_eq!(
        outcome(&c.app, "email_change_notice", id).await,
        ("sent".to_owned(), None)
    );
    let notice = bench.body_to("notice@example.test", "").expect("notice");
    assert!(notice.contains("remplacer l'adresse e-mail"), "{notice}");
    assert!(!notice.contains(" par "), "no address to name: {notice}");

    // P14A-036: during the 72-hour embargo the password notice offers no reset link.
    sqlx::query("UPDATE customers SET email_changed_at = now() WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .expect("address changed");
    svc.change_password(&c.scope, &session, PASSWORD, "Granit-Rose-Choisi-2026")
        .await
        .expect("change");
    bench.drain().await;
    let changed = bench
        .body_to("notice@example.test", "")
        .expect("password notice");
    assert!(changed.contains("suspendue jusqu'au"), "{changed}");
    assert!(
        !changed.contains("/compte/mot-de-passe-oublie"),
        "{changed}"
    );
    assert!(changed.contains("contactez-nous"), "{changed}");

    // P14A-037: a link signed with a previous key is blocked, never sent unusable.
    let rotated = AccountsService::new(c.app.clone(), keys());
    rotated
        .register(&c.scope, &registration("rotated@example.test"))
        .await
        .expect("register");
    let other = customer_id_of(&c.app, "rotated@example.test").await;
    bench.drain().await;
    assert_eq!(
        outcome(&c.app, "email_verification", other).await,
        ("failed".to_owned(), Some("key_rotated".to_owned()))
    );
    assert!(bench.body_to("rotated@example.test", "").is_none());
}

/// P14A-011/012: the Admin reset applies to verified active accounts only, and says when it is
/// suspended instead of claiming a link left.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn f_admin_reset_states_and_embargo(pool: PgPool) {
    use gelyan_core::accounts::admin::AdminActionOutcome;
    let c = ctx(&pool).await;
    let admin = AdminActor {
        admin_id: Uuid::now_v7(),
        display_name: "Admin".to_owned(),
        role_code: "admin".to_owned(),
    };
    let not_applicable = |r: Result<AdminActionOutcome, AccountError>| {
        matches!(
            r,
            Err(AccountError::Validation {
                code: "customer_action_not_applicable",
                ..
            })
        )
    };
    // Unverified: no reset, the resend applies.
    c.svc
        .register(&c.scope, &registration("unverified@example.test"))
        .await
        .expect("register");
    let pending = customer_id_of(&c.app, "unverified@example.test").await;
    assert!(not_applicable(
        c.svc
            .admin_customer_action(&admin, pending, AdminCustomerAction::SendPasswordReset)
            .await
    ));
    assert_eq!(
        c.svc
            .admin_customer_action(&admin, pending, AdminCustomerAction::ResendVerification)
            .await
            .expect("resend"),
        AdminActionOutcome::Done
    );

    // Verified, then the address changed: suspended for 72 hours, nothing queued.
    let (id, signed) = verified_account(&c, "moved@example.test").await;
    let session = c
        .svc
        .verify_session(signed.token.expose())
        .await
        .expect("ok")
        .expect("session");
    c.svc
        .request_email_change(&c.scope, &session, PASSWORD, "moved-new@example.test")
        .await
        .expect("request");
    let link = open_token(&c, id, TokenPurpose::EmailChange)
        .await
        .expect("link");
    c.svc
        .confirm_email_change(&c.scope, &link, PASSWORD, &client())
        .await
        .expect("confirm");
    let changed_at = c.svc.now();
    c.clock.advance(Duration::hours(1));
    let before = outbox_count(&c.app, "password_reset", id).await;
    assert_eq!(
        c.svc
            .admin_customer_action(&admin, id, AdminCustomerAction::SendPasswordReset)
            .await
            .expect("h+1"),
        AdminActionOutcome::ResetEmbargoed {
            until: changed_at + Duration::hours(72)
        }
    );
    assert_eq!(outbox_count(&c.app, "password_reset", id).await, before);
    c.clock.advance(Duration::hours(72));
    assert_eq!(
        c.svc
            .admin_customer_action(&admin, id, AdminCustomerAction::SendPasswordReset)
            .await
            .expect("h+73"),
        AdminActionOutcome::Done
    );
    assert_eq!(outbox_count(&c.app, "password_reset", id).await, before + 1);

    // Deactivated: neither action applies.
    c.svc
        .admin_customer_action(&admin, id, AdminCustomerAction::Deactivate)
        .await
        .expect("deactivate");
    assert!(not_applicable(
        c.svc
            .admin_customer_action(&admin, id, AdminCustomerAction::SendPasswordReset)
            .await
    ));
}

/// P14A-031: the Admin detail pages the orders and reaches the 51st.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn f_admin_detail_pages_the_orders(pool: PgPool) {
    use gelyan_core::accounts::admin::CUSTOMER_ORDERS_PAGE_SIZE;
    let c = ctx_demo(&pool).await;
    let (id, _) = verified_account(&c, "loyal@example.test").await;
    let product = first_physical_product(&c.app).await;
    sqlx::query("UPDATE inventory_items SET quantity = 10000 WHERE product_id = $1")
        .bind(product)
        .execute(&pool)
        .await
        .expect("stock");
    let mut first = None;
    for _ in 0..=CUSTOMER_ORDERS_PAGE_SIZE {
        let order = place(
            &c.app,
            guest_cart(&c.app, product, 1).await,
            "loyal@example.test",
            &CheckoutAccount {
                customer_id: Some(id),
                tracking_key: None,
                coupon_subject_key: None,
            },
        )
        .await;
        first.get_or_insert(order);
    }
    let page1 = c
        .svc
        .admin_customer_detail("admin", id, 1)
        .await
        .expect("page 1");
    assert_eq!(page1.summary.order_count, CUSTOMER_ORDERS_PAGE_SIZE + 1);
    assert_eq!(page1.orders.len(), 50);
    assert!(page1.orders.iter().all(|o| Some(o.id) != first));
    let page2 = c
        .svc
        .admin_customer_detail("admin", id, 2)
        .await
        .expect("page 2");
    assert_eq!(page2.orders_page, 2);
    assert_eq!(page2.orders.len(), 1);
    assert_eq!(Some(page2.orders[0].id), first, "the oldest, 51st order");
}
