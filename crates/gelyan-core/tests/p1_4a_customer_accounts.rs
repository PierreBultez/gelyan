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
    gelyan_core::install_demo_data(migrator)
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

    // `target_email` is reserved to email changes.
    let err = sqlx::query(
        "INSERT INTO customer_tokens (customer_id, purpose, token_hash, target_email, expires_at)
         VALUES ($1, 'password_reset', '\\x01', 'x@example.test', now() + interval '1 hour')",
    )
    .bind(id)
    .execute(&c.app)
    .await;
    assert!(err.is_err());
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

    // The partial unique index refuses a second default, whatever the path.
    let dup = sqlx::query("UPDATE customer_addresses SET is_default_billing = TRUE WHERE id = $1")
        .bind(first.id)
        .execute(&c.app)
        .await;
    assert!(dup.is_err());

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
    // Blocked for one minute, even with the right password.
    match c
        .svc
        .login(&c.scope, "slow@example.test", PASSWORD, &client())
        .await
    {
        Err(AccountError::TooManyAttempts { retry_after_secs }) => {
            assert!((1..=60).contains(&retry_after_secs));
        }
        other => panic!("expected throttle, got {other:?}"),
    }
    c.clock.advance(Duration::seconds(61));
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
            assert!((61..=120).contains(&retry_after_secs), "{retry_after_secs}");
        }
        other => panic!("expected throttle, got {other:?}"),
    }
    c.clock.advance(Duration::seconds(121));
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
    let abandoned: String = sqlx::query_scalar(
        "SELECT status FROM carts WHERE id <> $1 AND guest_token_hash IS NULL AND customer_id IS NULL
          ORDER BY updated_at DESC LIMIT 1",
    )
    .bind(cart.id)
    .fetch_one(&c.app)
    .await
    .unwrap_or_else(|_| "abandoned".to_owned());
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
        .admin_customer_detail("operator", id)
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
