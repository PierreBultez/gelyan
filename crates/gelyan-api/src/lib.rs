#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

//! Axum HTTP layer, RFC 9457 error responses, `ApiModuleExtension`, Admin Auth & CSRF middleware,
//! trusted-proxy rate limiting, static `/admin` SPA serving, and `utoipa` 6 OpenAPI contract.

pub mod admin;
pub mod admin_catalog;
pub mod admin_catalog_import;
pub mod admin_cms;
pub mod admin_customers;
pub mod admin_invoicing;
pub mod admin_kulamail;
pub mod admin_labels;
pub mod admin_mail;
pub mod admin_promotions;
pub mod catalog_dto;
pub mod contact;
pub mod customer;
pub mod dto;
pub mod error;
pub mod health;
pub mod invoicing_dto;
pub mod labels_dto;
pub mod listing;
pub mod mail_dto;
pub mod media_static;
pub mod openapi;
mod privacy;
pub mod promotions_dto;
pub mod security;
pub mod static_admin;
pub mod store_home;
pub mod storefront;
pub mod storefront_assets;
mod withdrawals;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderName, Request};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{delete, get, patch, post, put};
use gelyan_core::{
    ConfigService, DEFAULT_ADMIN_SESSION_TTL_HOURS, MasterKey, PickupSearchCache, WorkerHeartbeat,
};
use gelyan_ext::{GelyanBuilder, GelyanRegistry, PaymentProvider};
use sqlx::PgPool;
use tower_http::request_id::{
    MakeRequestId, PropagateRequestIdLayer, RequestId, SetRequestIdLayer,
};
use tower_http::trace::TraceLayer;
use uuid::Uuid;

pub use error::ApiError;
pub use health::HealthResponse;
pub use openapi::{ApiDoc, openapi_json};
pub use security::{
    ADMIN_SESSION_COOKIE, CSRF_CLIENT_HEADER, DEFAULT_TRUSTED_PROXIES, IpRateLimiter,
    KeyRateLimiter, TrustedProxies,
};

/// Longest wait of a shopper for the price history of their cart.
const CART_CATCH_UP_BUDGET: Duration = Duration::from_millis(50);

/// Shared runtime state injected into Axum route handlers.
#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub(crate) privacy_db: PgPool,
    pub demo_mode: bool,
    /// Fixed CGV version when the deployment manages the terms (`GELYAN_TERMS_VERSION`, or the
    /// demo synthetic terms); `None` when the Admin manages them or no terms are published.
    pub terms_version: Option<String>,
    /// `true` when the fixed version above wins and Admin publication is refused.
    pub terms_managed_by_deployment: bool,
    /// `true` when the current version is read from the database (Admin-managed terms).
    pub terms_admin_managed: bool,
    /// Pre-production closes checkout while still allowing the Admin to prepare terms.
    pub terms_checkout_closed: bool,
    /// Short in-process cache of the current Admin-published terms version.
    pub terms_cache: Arc<gelyan_core::terms::TermsCache>,
    /// External online withdrawal page (`GELYAN_WITHDRAWAL_URL`, Art. D221-5 du Code de la
    /// consommation) validated at startup; `None` = the storefront keeps its `/retractation` page.
    pub withdrawal_url: Option<String>,
    pub(crate) native_withdrawal: bool,
    pub(crate) kulamail: Option<Arc<gelyan_core::mail::kulamail::KulamailService>>,
    pub mediator: Option<dto::MediatorDto>,
    pub version: &'static str,
    pub registry: Arc<GelyanRegistry>,
    /// Announced cart reductions: brings a cart's reference prices up to date before pricing.
    pub(crate) offers: gelyan_core::offers::OfferEngine,
    pub config_service: Arc<ConfigService>,
    pub trusted_proxies: Arc<TrustedProxies>,
    pub admin_login_limiter: Arc<IpRateLimiter>,
    pub api_limiter: Arc<IpRateLimiter>,
    pub(crate) withdrawal_limiter: Arc<IpRateLimiter>,
    pub(crate) privacy_limiter: Arc<IpRateLimiter>,
    pub(crate) callback_limiter: Arc<IpRateLimiter>,
    /// Callbacks handled at once: they never take the database connections of the shop.
    pub(crate) callback_slots: Arc<tokio::sync::Semaphore>,
    pub cookie_secure: bool,
    pub session_ttl_hours: i64,
    pub worker_heartbeat: WorkerHeartbeat,
    pub(crate) csv_exports: Arc<tokio::sync::Semaphore>,
    /// P1.4a customer accounts and guest tracking.
    pub accounts: gelyan_core::accounts::AccountsService,
    /// Per-IP limit of the public account endpoints.
    pub(crate) account_limiter: Arc<IpRateLimiter>,
    /// Allowed `Origin` values of state-changing customer requests (lower-case
    /// `scheme://host[:port]`). Empty: the active stores' `base_url` origins.
    pub(crate) storefront_origins: Arc<Vec<String>>,
    /// Bounded 15-minute in-memory cache for carrier pick-up point search responses (R1).
    pub pickup_search_cache: PickupSearchCache,
    /// Pick-up point search rate limiter per client IP (60 / hour behind `TrustedProxies`).
    pub pickup_ip_limiter: Arc<IpRateLimiter>,
    /// Pick-up point search rate limiter per cart (30 / hour).
    pub pickup_cart_limiter: Arc<KeyRateLimiter<Uuid>>,
    /// Carrier connection tests per administrator (10 / 10 minutes).
    pub pickup_test_limiter: Arc<KeyRateLimiter<Uuid>>,
    /// P1.4d product CSV import (private file store, limits); `None` = routes answer 503.
    pub catalog_import: Option<Arc<gelyan_core::catalog_import::runner::CatalogImportRuntime>>,
    /// P1.4g contact form: signed minimum-fill tokens and hashed per-address hourly counters.
    pub contact_token_key: gelyan_core::contact::ContactTokenKey,
    pub contact_rate_secret: [u8; 32],
    pub(crate) contact_ip_limiter: Arc<KeyRateLimiter<[u8; 32]>>,
    pub(crate) contact_email_limiter: Arc<KeyRateLimiter<[u8; 32]>>,
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("demo_mode", &self.demo_mode)
            .field("version", &self.version)
            .field("registry", &self.registry)
            .field("cookie_secure", &self.cookie_secure)
            .field("session_ttl_hours", &self.session_ttl_hours)
            .finish_non_exhaustive()
    }
}

/// Configuration knobs for constructing [`AppState`].
#[derive(Debug, Clone)]
pub struct AppStateConfig {
    pub demo_mode: bool,
    /// See [`AppState::terms_version`].
    pub terms_version: Option<String>,
    /// Read the current CGV version from the database when `terms_version` is unset (P1.4g).
    pub terms_admin_managed: bool,
    /// Pre-production closes checkout while still allowing the Admin to prepare terms.
    pub terms_checkout_closed: bool,
    pub mediator: Option<dto::MediatorDto>,
    /// See [`AppState::withdrawal_url`].
    pub withdrawal_url: Option<String>,
    pub trusted_proxies: TrustedProxies,
    pub cookie_secure: bool,
    pub session_ttl_hours: i64,
    pub admin_login_max_per_min: u32,
    pub api_max_per_min: u32,
    /// Signed provider callbacks accepted per minute and address.
    pub callback_max_per_min: u32,
    /// Public account requests (sign-in, registration, reset, tracking) per minute and address.
    pub account_max_per_min: u32,
    /// Storefront origins allowed on state-changing customer requests
    /// (`GELYAN_STOREFRONT_ORIGINS`). Empty: the active stores' `base_url` origins.
    pub storefront_origins: Vec<String>,
}

impl Default for AppStateConfig {
    fn default() -> Self {
        Self {
            demo_mode: false,
            terms_version: None,
            terms_admin_managed: false,
            terms_checkout_closed: false,
            mediator: None,
            withdrawal_url: None,
            trusted_proxies: TrustedProxies::default(),
            cookie_secure: true,
            session_ttl_hours: DEFAULT_ADMIN_SESSION_TTL_HOURS,
            admin_login_max_per_min: 20,
            api_max_per_min: 300,
            callback_max_per_min: 600,
            account_max_per_min: 30,
            storefront_origins: Vec::new(),
        }
    }
}

impl AppState {
    /// Construct full Sprint 2 [`AppState`] from a validated [`GelyanRegistry`] and [`ConfigService`].
    #[must_use]
    pub fn new(
        db: PgPool,
        registry: Arc<GelyanRegistry>,
        config_service: Arc<ConfigService>,
        cfg: AppStateConfig,
    ) -> Self {
        let db_for_accounts = db.clone();
        let accounts_keys = config_service.account_keys();
        let contact_token_key = config_service.contact_token_key();
        let contact_rate_secret = config_service.contact_rate_secret();
        let terms_version = cfg
            .terms_version
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        let terms_managed_by_deployment = terms_version.is_some();
        Self {
            privacy_db: db.clone(),
            db,
            demo_mode: cfg.demo_mode,
            terms_version,
            terms_managed_by_deployment,
            terms_admin_managed: cfg.terms_admin_managed,
            terms_checkout_closed: cfg.terms_checkout_closed,
            terms_cache: Arc::new(gelyan_core::terms::TermsCache::default()),
            withdrawal_url: cfg
                .withdrawal_url
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty()),
            mediator: cfg.mediator,
            native_withdrawal: false,
            kulamail: None,
            version: env!("CARGO_PKG_VERSION"),
            offers: gelyan_core::offers::OfferEngine::new(&registry),
            registry,
            config_service,
            trusted_proxies: Arc::new(cfg.trusted_proxies),
            admin_login_limiter: Arc::new(IpRateLimiter::new(
                cfg.admin_login_max_per_min,
                Duration::from_secs(60),
            )),
            api_limiter: Arc::new(IpRateLimiter::new(
                cfg.api_max_per_min,
                Duration::from_secs(60),
            )),
            withdrawal_limiter: Arc::new(IpRateLimiter::new(12, Duration::from_secs(60))),
            privacy_limiter: Arc::new(IpRateLimiter::new(10, Duration::from_secs(60))),
            callback_limiter: Arc::new(IpRateLimiter::new(
                cfg.callback_max_per_min,
                Duration::from_secs(60),
            )),
            callback_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            cookie_secure: cfg.cookie_secure,
            session_ttl_hours: cfg.session_ttl_hours,
            worker_heartbeat: WorkerHeartbeat::configured(false, Duration::ZERO),
            csv_exports: Arc::new(tokio::sync::Semaphore::new(2)),
            accounts: gelyan_core::accounts::AccountsService::new(db_for_accounts, accounts_keys),
            account_limiter: Arc::new(IpRateLimiter::new(
                cfg.account_max_per_min,
                Duration::from_secs(60),
            )),
            storefront_origins: Arc::new(
                cfg.storefront_origins
                    .iter()
                    .filter_map(|o| customer::origin_of(o))
                    .collect(),
            ),
            pickup_search_cache: PickupSearchCache::default(),
            pickup_ip_limiter: Arc::new(IpRateLimiter::new(60, Duration::from_secs(3600))),
            pickup_cart_limiter: Arc::new(KeyRateLimiter::new(30, Duration::from_secs(3600))),
            pickup_test_limiter: Arc::new(KeyRateLimiter::new(10, Duration::from_secs(600))),
            catalog_import: None,
            contact_token_key,
            contact_rate_secret,
            contact_ip_limiter: Arc::new(KeyRateLimiter::new(
                gelyan_core::contact::CONTACT_MAX_PER_IP_PER_HOUR,
                Duration::from_secs(3600),
            )),
            contact_email_limiter: Arc::new(KeyRateLimiter::new(
                gelyan_core::contact::CONTACT_MAX_PER_EMAIL_PER_HOUR,
                Duration::from_secs(3600),
            )),
        }
    }

    /// Enable the P1.4d product CSV import routes.
    #[must_use]
    pub fn with_catalog_import(
        mut self,
        runtime: Arc<gelyan_core::catalog_import::runner::CatalogImportRuntime>,
    ) -> Self {
        self.catalog_import = Some(runtime);
        self
    }

    /// Price history engine of this process. The server records its startup defaults before it
    /// listens, and the projector runs with a clone (review P14I-055).
    #[must_use]
    pub const fn offer_engine(&self) -> &gelyan_core::offers::OfferEngine {
        &self.offers
    }

    /// Give the projector a short head start on the products of a cart before it is priced
    /// (`cart-announced-reductions.md` decision 18). Whatever is left is shown as pending.
    pub(crate) async fn catch_up_cart(
        &self,
        cart_token: Option<&str>,
        product: Option<uuid::Uuid>,
    ) {
        self.offers
            .catch_up_cart(&self.db, cart_token, product, CART_CATCH_UP_BUDGET)
            .await;
    }

    /// Current CGV version accepted at checkout for the active default store: the
    /// deployment-managed version, else the store's active Admin publication through the cache.
    pub async fn current_terms_version(&self) -> Result<Option<String>, gelyan_types::GelyanError> {
        if self.terms_checkout_closed {
            return Ok(None);
        }
        if self.terms_managed_by_deployment {
            return Ok(self.terms_version.clone());
        }
        if self.terms_admin_managed {
            return self
                .terms_cache
                .current_version_for_active_store(&self.db)
                .await;
        }
        Ok(None)
    }

    /// Current CGV version for a resolved store, used by storefront handlers that received a
    /// store selector. Pre-production remains closed.
    pub async fn current_terms_version_for_store(
        &self,
        store_id: uuid::Uuid,
    ) -> Result<Option<String>, gelyan_types::GelyanError> {
        if self.terms_checkout_closed {
            return Ok(None);
        }
        if self.terms_managed_by_deployment {
            return Ok(self.terms_version.clone());
        }
        if self.terms_admin_managed {
            return self.terms_cache.current_version(&self.db, store_id).await;
        }
        Ok(None)
    }

    /// Current CGV version shown by the Admin. Unlike checkout, pre-production can read the
    /// active version (or the deployment one) while preparing the first merchant terms.
    pub async fn current_admin_terms_version_for_store(
        &self,
        store_id: uuid::Uuid,
    ) -> Result<Option<String>, gelyan_types::GelyanError> {
        if self.terms_managed_by_deployment {
            return Ok(self.terms_version.clone());
        }
        if self.terms_admin_managed {
            return self.terms_cache.current_version(&self.db, store_id).await;
        }
        Ok(None)
    }

    /// Drop this process's cached terms version after a publication.
    pub fn invalidate_terms_cache(&self, store_id: uuid::Uuid) {
        self.terms_cache.invalidate_store(store_id);
    }

    /// Override the pick-up search cache (e.g. deterministic clock in tests).
    #[must_use]
    pub fn with_pickup_search_cache(mut self, cache: PickupSearchCache) -> Self {
        self.pickup_search_cache = cache;
        self
    }

    /// Override pick-up search per-IP and per-cart rate limits (for deterministic HTTP tests).
    #[must_use]
    pub fn with_pickup_rate_limits(
        mut self,
        max_per_ip_per_hour: u32,
        max_per_cart_per_hour: u32,
    ) -> Self {
        self.pickup_ip_limiter = Arc::new(IpRateLimiter::new(
            max_per_ip_per_hour,
            Duration::from_secs(3600),
        ));
        self.pickup_cart_limiter = Arc::new(KeyRateLimiter::new(
            max_per_cart_per_hour,
            Duration::from_secs(3600),
        ));
        self
    }

    /// Replace the account service clock (deterministic tests).
    #[must_use]
    pub fn with_account_clock(mut self, clock: gelyan_core::accounts::Clock) -> Self {
        self.accounts = self.accounts.with_clock(clock);
        self
    }

    /// Attach the restricted database login used by the privacy routes.
    #[must_use]
    pub fn with_privacy_db(mut self, pool: PgPool) -> Self {
        self.privacy_db = pool;
        self
    }

    /// Expose native filing for a deployment with an enabled withdrawal delivery worker.
    #[must_use]
    pub fn with_native_withdrawal(mut self, enabled: bool) -> Self {
        self.native_withdrawal = enabled;
        self
    }

    /// Attach the KulaMail integration (settings, message follow-up and callbacks).
    #[must_use]
    pub fn with_kulamail(
        mut self,
        service: Arc<gelyan_core::mail::kulamail::KulamailService>,
    ) -> Self {
        self.kulamail = Some(service);
        self
    }

    /// Attach a shared [`WorkerHeartbeat`] updated by `AsyncWorker` for dashboard liveness.
    #[must_use]
    pub fn with_worker_heartbeat(mut self, heartbeat: WorkerHeartbeat) -> Self {
        self.worker_heartbeat = heartbeat;
        self
    }

    /// Convenience constructor for tests registering a single [`PaymentProvider`].
    #[must_use]
    pub fn with_payment_provider(
        db: PgPool,
        demo_mode: bool,
        payment_provider: Arc<dyn PaymentProvider>,
    ) -> Self {
        let registry = Arc::new(
            GelyanBuilder::new()
                .register_payment_provider(payment_provider)
                .build()
                .unwrap_or_default(),
        );
        let config_service = Arc::new(ConfigService::from_registry(
            db.clone(),
            MasterKey::generate(),
            &registry,
        ));
        Self::new(
            db,
            registry,
            config_service,
            AppStateConfig {
                demo_mode,
                cookie_secure: !demo_mode,
                ..AppStateConfig::default()
            },
        )
    }
}

/// Thin optional Axum HTTP extension trait for modules that mount custom routes
/// (e.g. `/api/webhooks/v1/stripe` in Sprint 4).
///
/// Domain crates that do not expose custom HTTP routes implement only `gelyan-ext` traits
/// and remain strictly free of Axum dependencies.
pub trait ApiModuleExtension: Send + Sync {
    /// Stable module identifier matching `GelyanModule::id()`.
    fn module_id(&self) -> &'static str;

    /// Mount module-specific routes onto the Gelyan Axum router.
    fn routes(&self) -> Router<AppState>;
}

#[derive(Debug, Clone, Copy, Default)]
struct MakeUuidV7RequestId;

impl MakeRequestId for MakeUuidV7RequestId {
    fn make_request_id<B>(&mut self, _request: &Request<B>) -> Option<RequestId> {
        let id = Uuid::now_v7().to_string();
        id.parse().ok().map(RequestId::new)
    }
}

/// Validate client-supplied `x-request-id` tokens before propagation or logging.
///
/// Only accepts `1..=128` ASCII characters in `[A-Za-z0-9._-]`. Any invalid or overly long
/// header is stripped so [`SetRequestIdLayer`] replaces it with a fresh server-generated UUIDv7.
fn is_valid_request_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

async fn sanitize_request_id(mut request: Request<Body>, next: Next) -> Response {
    let x_request_id = HeaderName::from_static("x-request-id");
    let invalid = request
        .headers()
        .get(&x_request_id)
        .is_some_and(|val| !val.to_str().is_ok_and(is_valid_request_id));
    if invalid {
        request.headers_mut().remove(&x_request_id);
    }
    next.run(request).await
}

fn storefront_routes(state: &AppState) -> Router<AppState> {
    Router::new()
        .route("/bootstrap", get(storefront::get_bootstrap))
        .route("/home", get(store_home::get_home))
        .route("/terms", get(storefront::get_terms))
        // P1.4g: contact form (signed fill-time token + message) and storefront SEO files.
        .merge(contact_storefront_routes(state))
        .route(
            "/storefront/robots.txt",
            get(storefront_assets::get_robots_txt),
        )
        .route(
            "/storefront/sitemap-index",
            get(storefront_assets::get_sitemap_index),
        )
        .route(
            "/storefront/sitemaps/{file}",
            get(storefront_assets::get_sitemap_child),
        )
        .route(
            "/withdrawals",
            post(withdrawals::post_withdrawal)
                .layer(DefaultBodyLimit::max(64 * 1024))
                .layer(middleware::from_fn_with_state(
                    state.clone(),
                    security::rate_limit_withdrawals,
                ))
                .layer(middleware::from_fn(security::disable_admin_cache)),
        )
        .merge(privacy_storefront_routes(state))
        .route("/resolve", get(storefront::resolve_path))
        .route("/search", get(listing::search_products))
        .route(
            "/categories/{id}/products",
            get(listing::list_category_products),
        )
        .route("/cart", get(storefront::get_cart))
        .route(
            "/cart/destination",
            patch(storefront::patch_cart_destination),
        )
        .route(
            "/cart/shipping-rates",
            get(storefront::get_cart_shipping_rates)
                .layer(middleware::from_fn(security::disable_admin_cache)),
        )
        .route(
            "/pickup-points",
            get(storefront::get_pickup_points)
                .layer(middleware::from_fn(security::disable_admin_cache)),
        )
        .route(
            "/cart/shipping",
            put(storefront::put_cart_shipping)
                .patch(storefront::put_cart_shipping)
                .layer(middleware::from_fn(security::disable_admin_cache)),
        )
        .route("/cart/items", post(storefront::post_cart_item))
        .route(
            "/cart/items/{item_id}",
            patch(storefront::patch_cart_item).delete(storefront::delete_cart_item),
        )
        .route(
            "/cart/coupon",
            post(storefront::post_cart_coupon).delete(storefront::delete_cart_coupon),
        )
        .route("/checkout/place-order", post(storefront::post_place_order))
        .route(
            "/orders/{id}/payment-attempts",
            post(storefront::post_order_payment_attempt),
        )
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            customer::guard_account_cart,
        ))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            security::rate_limit_api,
        ))
        .merge(customer_routes(state))
        // Outermost: wraps the account guard and the rate limiter so their early refusals on
        // cart/checkout/pick-up/order routes are `no-store` too (P14B-015).
        .layer(middleware::from_fn(security::no_store_private_storefront))
}

/// P1.4a customer accounts and guest tracking: small bodies, `Origin` check on every
/// state-changing request, never cached, never leaking a referrer.
fn customer_routes(state: &AppState) -> Router<AppState> {
    use axum::routing::put;
    let public = Router::new()
        .route("/customer/registrations", post(customer::post_registration))
        .route(
            "/customer/email-verifications",
            post(customer::post_email_verification),
        )
        .route(
            "/customer/email-verifications/resend",
            post(customer::post_verification_resend),
        )
        .route("/customer/sessions", post(customer::post_login))
        .route(
            "/customer/password-resets",
            post(customer::post_password_reset),
        )
        .route(
            "/customer/password-resets/confirm",
            post(customer::post_password_reset_confirm),
        )
        .route(
            "/customer/email-change/confirm",
            post(customer::post_email_change_confirm),
        )
        .route(
            "/order-tracking/lookup",
            post(customer::post_tracking_lookup),
        )
        .route(
            "/order-tracking/documents/{id}",
            post(customer::post_tracking_document),
        )
        .route("/order-tracking/links", post(customer::post_tracking_link))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            customer::rate_limit_accounts,
        ));
    let signed_in = Router::new()
        .route(
            "/customer/sessions/current",
            axum::routing::delete(customer::delete_session),
        )
        .route(
            "/customer/me",
            get(customer::get_me).patch(customer::patch_me),
        )
        .route("/customer/password", post(customer::post_password_change))
        .route("/customer/email-change", post(customer::post_email_change))
        .route(
            "/customer/addresses",
            get(customer::list_addresses).post(customer::post_address),
        )
        .route(
            "/customer/addresses/{id}",
            put(customer::put_address).delete(customer::delete_address),
        )
        .route(
            "/customer/addresses/{id}/default",
            post(customer::post_address_default),
        )
        .route("/customer/orders", get(customer::list_orders))
        .route("/customer/orders/{id}", get(customer::get_order))
        .route(
            "/customer/invoices/{id}/pdf",
            get(customer::get_invoice_pdf),
        )
        .route(
            "/customer/credit-memos/{id}/pdf",
            get(customer::get_credit_memo_pdf),
        )
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            security::rate_limit_api,
        ));
    public
        .merge(signed_in)
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            customer::require_storefront_origin,
        ))
        .layer(middleware::from_fn(customer::customer_response_headers))
}

/// Public contact form endpoints: signed duration token and submission, never cached and
/// guarded by the storefront Origin check like every state-changing customer request.
fn contact_storefront_routes(state: &AppState) -> Router<AppState> {
    Router::new()
        .route("/contact-form-token", get(contact::get_contact_form_token))
        .route("/contact-messages", post(contact::post_contact_message))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            customer::require_storefront_origin,
        ))
        .layer(middleware::from_fn(security::disable_admin_cache))
}

/// Privacy intake and capability endpoints: small bodies, their own rate limit, never cached,
/// never leaking a referrer.
fn privacy_storefront_routes(state: &AppState) -> Router<AppState> {
    Router::new()
        .route("/privacy/requests", post(privacy::post_privacy_request))
        .route(
            "/privacy/verifications",
            post(privacy::post_privacy_verification),
        )
        .route(
            "/privacy/exports/download",
            post(privacy::post_privacy_export_download),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security::rate_limit_privacy,
        ))
        .layer(middleware::from_fn(security::privacy_response_headers))
}

fn kulamail_settings_routes() -> Router<AppState> {
    Router::new()
        .route("/", get(admin_kulamail::get_kulamail))
        .route("/connections", post(admin_kulamail::post_connection))
        .route(
            "/connections/{id}/send-key",
            put(admin_kulamail::put_send_key),
        )
        .route(
            "/connections/{id}/full-key",
            put(admin_kulamail::put_full_key),
        )
        .route(
            "/connections/{id}/webhook-secret",
            put(admin_kulamail::put_webhook_secret),
        )
        .route(
            "/connections/{id}/webhook",
            post(admin_kulamail::post_webhook),
        )
        .route(
            "/connections/{id}/domains",
            get(admin_kulamail::get_domains),
        )
        .route(
            "/connections/{id}/domains/verify",
            post(admin_kulamail::post_verify_domains),
        )
        .route("/connections/{id}/test", post(admin_kulamail::post_test))
        .route(
            "/connections/{id}/activate",
            post(admin_kulamail::post_activate),
        )
        .route(
            "/connections/{id}/retire",
            post(admin_kulamail::post_retire),
        )
}

/// Signed KulaMail callbacks: bounded body and rate, no session, never cached.
fn kulamail_callback_routes(state: &AppState) -> Router<AppState> {
    Router::new()
        .route(
            "/api/webhooks/v1/kulamail/{token}",
            post(admin_kulamail::post_callback),
        )
        .layer(DefaultBodyLimit::max(
            gelyan_core::mail::kulamail::feedback::MAX_CALLBACK_BYTES,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security::limit_callbacks,
        ))
        .layer(middleware::from_fn(security::disable_admin_cache))
}

/// Request path for the logs. The opaque part of a callback address is not written there.
fn logged_path(path: &str) -> &str {
    const CALLBACK: &str = gelyan_core::mail::kulamail::connection::CALLBACK_PATH;
    if path.starts_with(CALLBACK) {
        CALLBACK
    } else {
        path
    }
}

fn admin_routes(state: &AppState) -> Router<AppState> {
    let login_route = Router::new()
        .route("/auth/login", post(admin::post_login))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            security::rate_limit_admin_login,
        ));

    Router::new()
        .merge(login_route)
        .route("/auth/logout", post(admin::post_logout))
        .route("/auth/me", get(admin::get_me))
        .route("/dashboard", get(admin::get_dashboard))
        .route("/scopes", get(admin::list_scopes))
        .route("/config/schema", get(admin::get_config_schema))
        .route(
            "/config/values",
            get(admin::get_config_values).put(admin::put_config_values),
        )
        // P1.4g legal CMS, seller information, sale terms and contact messages.
        .route(
            "/legal-info",
            get(admin_cms::get_legal_info).put(admin_cms::put_legal_info),
        )
        .route(
            "/cms/pages",
            get(admin_cms::get_cms_pages).post(admin_cms::post_cms_page),
        )
        .route(
            "/cms/pages/{id}",
            get(admin_cms::get_cms_page_detail).patch(admin_cms::patch_cms_page),
        )
        .route("/cms/pages/{id}/versions", post(admin_cms::post_cms_draft))
        .route(
            "/cms/pages/{id}/versions/{version_id}/publish",
            post(admin_cms::post_cms_publish),
        )
        .route(
            "/cms/pages/{id}/versions/{version_id}/copy",
            post(admin_cms::post_cms_copy),
        )
        .route("/terms", get(admin_cms::get_admin_terms))
        .route(
            "/terms/publications",
            post(admin_cms::post_terms_publication),
        )
        .route("/contact-messages", get(admin_cms::get_contact_messages))
        .route(
            "/contact-messages/{id}/handled",
            post(admin_cms::post_contact_message_handled),
        )
        .route("/customers", get(admin_customers::list_customers))
        .route("/customers/{id}", get(admin_customers::get_customer))
        .route(
            "/customers/{id}/actions",
            post(admin_customers::post_customer_action),
        )
        .route("/orders", get(admin::list_orders))
        .route("/orders/view-counts", get(admin::get_order_view_counts))
        .route("/orders/export.csv", get(admin::export_orders_csv))
        .route("/orders/{id}", get(admin::get_order))
        .route(
            "/orders/{id}/confirm-bank-transfer",
            post(admin::post_confirm_bank_transfer),
        )
        .route("/orders/{id}/cancel", post(admin::post_cancel_order))
        .route("/orders/{id}/hold", post(admin::post_hold_order))
        .route("/orders/{id}/unhold", post(admin::post_unhold_order))
        .route(
            "/orders/{id}/transition",
            post(admin::post_transition_order),
        )
        .route("/orders/{id}/comments", post(admin::post_order_comment))
        .route(
            "/orders/{id}/late-wire-refund",
            post(admin::post_late_wire_refund),
        )
        .route(
            "/payment-refunds/{id}/mark-succeeded",
            post(admin::post_mark_payment_refund_succeeded),
        )
        // Sprint P1.3a — Transactional mail queue monitoring & safe retry
        .route("/withdrawals", get(withdrawals::list_withdrawals))
        .route("/withdrawals/{id}", get(withdrawals::get_withdrawal))
        .route(
            "/withdrawals/{id}/match",
            post(withdrawals::match_withdrawal),
        )
        .route(
            "/withdrawals/{id}/decision",
            post(withdrawals::decide_withdrawal),
        )
        .route(
            "/withdrawals/{id}/complete",
            post(withdrawals::complete_withdrawal),
        )
        .route(
            "/withdrawals/{id}/receipt-handoffs",
            post(withdrawals::record_receipt_handoff),
        )
        // Sprint P1.3c — data subject rights and the restricted archive
        .route("/privacy/access", get(privacy::get_privacy_access))
        .route(
            "/privacy/intake-stores",
            get(privacy::list_privacy_intake_stores),
        )
        .route(
            "/privacy/requests",
            get(privacy::list_privacy_requests).post(privacy::post_assisted_privacy_request),
        )
        .route("/privacy/requests/{id}", get(privacy::get_privacy_request))
        .route(
            "/privacy/requests/{id}/resend-verification",
            post(privacy::post_privacy_resend),
        )
        .route(
            "/privacy/requests/{id}/verify",
            post(privacy::post_privacy_verify),
        )
        .route(
            "/privacy/requests/{id}/verify-reply",
            post(privacy::post_privacy_verify_reply),
        )
        .route(
            "/privacy/requests/{id}/records",
            post(privacy::post_privacy_record_link),
        )
        .route(
            "/privacy/requests/{id}/records/decision",
            post(privacy::post_privacy_record_decision),
        )
        .route(
            "/privacy/requests/{id}/extension",
            post(privacy::post_privacy_extension),
        )
        .route(
            "/privacy/requests/{id}/export",
            post(privacy::post_privacy_export),
        )
        .route(
            "/privacy/requests/{id}/erasure",
            post(privacy::post_privacy_erasure),
        )
        .route(
            "/privacy/requests/{id}/messages/retry",
            post(privacy::post_privacy_message_retry),
        )
        .route(
            "/privacy/requests/{id}/extension-handoff",
            post(privacy::post_privacy_extension_handoff),
        )
        .route(
            "/privacy/requests/{id}/recipient-notices",
            post(privacy::post_privacy_notice),
        )
        .route(
            "/privacy/requests/{id}/close",
            post(privacy::post_privacy_close),
        )
        .route(
            "/privacy/archive/lookup",
            post(privacy::post_archive_lookup),
        )
        .route(
            "/privacy/archive/documents/{kind}/{id}/download",
            post(privacy::post_archive_document_download),
        )
        .route(
            "/privacy/archive/orders/{id}/exceptions",
            post(privacy::post_archive_exception),
        )
        .route(
            "/privacy/archive/exceptions/{id}/close",
            post(privacy::post_close_archive_exception),
        )
        .route(
            "/privacy/holds",
            get(privacy::list_privacy_holds).post(privacy::post_privacy_hold),
        )
        .route(
            "/privacy/holds/{id}/release",
            post(privacy::post_release_privacy_hold),
        )
        .route(
            "/privacy/retention-policies",
            get(privacy::list_retention_policies),
        )
        .route(
            "/privacy/retention-policies/{case_type}",
            put(privacy::put_retention_policy),
        )
        .route(
            "/privacy/disposal/health",
            get(privacy::get_disposal_health),
        )
        .route(
            "/privacy/grants",
            get(privacy::list_privacy_grants).post(privacy::post_privacy_grant),
        )
        .route(
            "/privacy/grants/{id}/revoke",
            post(privacy::post_revoke_privacy_grant),
        )
        .route("/mail/outbox", get(admin_mail::get_mail_outbox))
        .route(
            "/mail/outbox/search",
            post(admin_mail::post_search_mail_outbox),
        )
        .route("/mail/health", get(admin_mail::get_mail_health))
        .route("/mail/outbox/{id}", get(admin_mail::get_mail_outbox_item))
        .route(
            "/mail/outbox/{id}/retry",
            post(admin_mail::post_retry_mail_outbox_item),
        )
        .route(
            "/mail/outbox/{id}/check",
            post(admin_kulamail::post_check_message),
        )
        .route(
            "/mail/outbox/{id}/close",
            post(admin_kulamail::post_close_message),
        )
        .nest(
            "/mail/kulamail",
            kulamail_settings_routes().layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/payment-alerts", get(admin::list_payment_alerts_handler))
        .route(
            "/payment-alerts/{id}/acknowledge",
            post(admin::post_acknowledge_payment_alert),
        )
        // Sprint P1.2a — Shipments, Immutable Invoices, Credit Memos & Refunds
        .route(
            "/orders/{order_id}/cancel-items",
            post(admin_invoicing::post_cancel_order_items),
        )
        .route(
            "/orders/{order_id}/shipments",
            get(admin_invoicing::get_order_shipments).post(admin_invoicing::post_order_shipment),
        )
        .route(
            "/shipments/{id}/transition",
            post(admin_invoicing::post_transition_shipment),
        )
        .route(
            "/shipments/{id}/tracks",
            post(admin_invoicing::post_shipment_track),
        )
        .route(
            "/shipments/{id}/tracks/{track_id}",
            delete(admin_invoicing::delete_shipment_track_handler),
        )
        // Sprint P1.4h — Carrier shipping labels
        .route(
            "/shipments/{id}/labels",
            post(admin_labels::post_shipment_label),
        )
        .route(
            "/shipment-labels/{id}/retry",
            post(admin_labels::post_shipment_label_retry),
        )
        .route(
            "/shipment-labels/{id}/void",
            post(admin_labels::post_shipment_label_void),
        )
        .route(
            "/shipment-labels/{id}/file",
            get(admin_labels::get_shipment_label_file),
        )
        .route("/orders/labels", post(admin_labels::post_order_labels_bulk))
        .route(
            "/shipping/label-carriers/status",
            get(admin_labels::get_label_carriers_status),
        )
        .route("/invoices", get(admin_invoicing::get_invoices))
        .route(
            "/orders/{order_id}/invoices",
            get(admin_invoicing::get_order_invoices).post(admin_invoicing::post_order_invoice),
        )
        .route("/invoices/{id}", get(admin_invoicing::get_invoice_detail))
        .route("/invoices/{id}/pdf", get(admin_invoicing::get_invoice_pdf))
        .route("/credit-memos", get(admin_invoicing::get_credit_memos))
        .route(
            "/orders/{order_id}/credit-memos",
            get(admin_invoicing::get_order_credit_memos)
                .post(admin_invoicing::post_order_credit_memo),
        )
        .route(
            "/credit-memos/{id}",
            get(admin_invoicing::get_credit_memo_detail),
        )
        .route(
            "/credit-memos/{id}/pdf",
            get(admin_invoicing::get_credit_memo_pdf),
        )
        .route(
            "/payment-refunds/{id}/confirm",
            post(admin_invoicing::post_confirm_payment_refund),
        )
        .route(
            "/payment-refunds/{id}/retry",
            post(admin_invoicing::post_retry_payment_refund),
        )
        // Sprint P1.4e — Marketing › Cart price rules & coupon codes
        .route(
            "/customer-groups",
            get(admin_promotions::list_admin_customer_groups),
        )
        .route(
            "/marketing/sales-rules",
            get(admin_promotions::list_sales_rules_handler).post(admin_promotions::post_sales_rule),
        )
        .route(
            "/marketing/sales-rules/simulate",
            post(admin_promotions::post_simulate_sales_rules),
        )
        .route(
            "/marketing/sales-rules/publication-preview",
            post(admin_promotions::post_preview_sales_rule_publication),
        )
        .route(
            "/marketing/sales-rules/{id}",
            get(admin_promotions::get_sales_rule_handler)
                .put(admin_promotions::put_sales_rule)
                .delete(admin_promotions::delete_sales_rule_handler),
        )
        .route(
            "/marketing/sales-rules/{id}/deactivate",
            post(admin_promotions::post_deactivate_sales_rule),
        )
        .route(
            "/marketing/sales-rules/{id}/references",
            get(admin_promotions::list_sales_rule_references_handler),
        )
        .route(
            "/marketing/sales-rules/{id}/coupons",
            get(admin_promotions::list_sales_rule_coupons_handler),
        )
        .route(
            "/marketing/sales-rules/{id}/coupons/batches",
            get(admin_promotions::list_sales_rule_coupon_batches_handler),
        )
        .route(
            "/marketing/sales-rules/{id}/coupons/generate",
            post(admin_promotions::post_generate_sales_rule_coupons),
        )
        .route(
            "/marketing/sales-rules/{id}/coupons/publication-preview",
            get(admin_promotions::get_preview_sales_rule_coupons),
        )
        .route(
            "/marketing/sales-rules/{id}/coupons/batches/{batch_id}",
            get(admin_promotions::get_sales_rule_coupon_batch_handler),
        )
        .route(
            "/marketing/sales-rules/{id}/coupons/batches/{batch_id}/export.csv",
            get(admin_promotions::export_sales_rule_coupon_batch_csv),
        )
        // Sprint 4 — EN 16931 Tax Rules, EU OSS Tracker & Art. 293 B
        .route(
            "/tax-rules",
            get(admin::get_tax_rules).post(admin::post_tax_rule),
        )
        .route(
            "/tax-rules/{id}",
            patch(admin::patch_tax_rule).delete(admin::delete_tax_rule_handler),
        )
        .route(
            "/tax-rules/{id}/schedule-rate-change",
            post(admin::post_schedule_tax_rate_change),
        )
        .route("/tax/oss-status", get(admin::get_oss_status))
        .route(
            "/shipping/pickup-carriers/status",
            get(admin::get_pickup_carriers_status),
        )
        .route(
            "/shipping/pickup-carriers/{carrier_code}/test",
            post(admin::post_test_pickup_carrier),
        )
        .route(
            "/legal-entities/{id}/tax-regime",
            patch(admin::patch_legal_entity_tax_regime),
        )
        // Sprint 3 — Hybrid Catalog, Pricing/Omnibus, Categories (`ltree`) & Media
        .route("/tax-classes", get(admin_catalog::list_tax_classes_handler))
        .route(
            "/attributes",
            get(admin_catalog::list_attributes).post(admin_catalog::post_attribute),
        )
        .route(
            "/attributes/{id}",
            get(admin_catalog::get_attribute)
                .patch(admin_catalog::patch_attribute)
                .delete(admin_catalog::delete_attribute),
        )
        .route(
            "/attributes/{id}/options",
            post(admin_catalog::post_attribute_option),
        )
        .route(
            "/attributes/{id}/options/{option_id}",
            patch(admin_catalog::patch_attribute_option)
                .delete(admin_catalog::delete_attribute_option_handler),
        )
        .route(
            "/attributes/{attribute_id}/options/{option_id}/swatch-image",
            post(admin_catalog::post_attribute_option_swatch_image)
                .layer(DefaultBodyLimit::max(
                    admin_catalog::MEDIA_UPLOAD_BODY_LIMIT_BYTES,
                ))
                .delete(admin_catalog::delete_attribute_option_swatch_image_handler),
        )
        .route(
            "/attribute-sets",
            get(admin_catalog::list_attribute_sets_handler).post(admin_catalog::post_attribute_set),
        )
        .route(
            "/attribute-sets/{id}",
            get(admin_catalog::get_attribute_set_handler)
                .patch(admin_catalog::patch_attribute_set)
                .delete(admin_catalog::delete_attribute_set_handler),
        )
        .route(
            "/categories/tree",
            get(admin_catalog::get_category_tree_handler),
        )
        .route("/categories", post(admin_catalog::post_category))
        .route(
            "/categories/{id}",
            patch(admin_catalog::patch_category).delete(admin_catalog::delete_category_handler),
        )
        .route(
            "/categories/{id}/move",
            post(admin_catalog::post_move_category),
        )
        .route(
            "/categories/{id}/image",
            put(store_home::put_category_image)
                .layer(DefaultBodyLimit::max(
                    admin_catalog::MEDIA_UPLOAD_BODY_LIMIT_BYTES,
                ))
                .delete(store_home::delete_category_image_handler),
        )
        .route(
            "/stores/{store_id}/home",
            get(store_home::get_admin_store_home).put(store_home::put_admin_store_home),
        )
        .route(
            "/stores/{store_id}/home/media",
            post(store_home::post_admin_store_home_media).layer(DefaultBodyLimit::max(
                admin_catalog::MEDIA_UPLOAD_BODY_LIMIT_BYTES,
            )),
        )
        .route(
            "/products/{id}/links",
            get(store_home::get_product_links).put(store_home::put_product_links),
        )
        .route(
            "/stores/{store_id}/root-category",
            put(admin_catalog::put_store_root_category),
        )
        .route("/stores/{store_id}/search", get(listing::get_store_search))
        .route(
            "/stores/{store_id}/search/synonyms",
            post(listing::post_search_synonym),
        )
        .route(
            "/stores/{store_id}/search/synonyms/{id}",
            put(listing::put_search_synonym).delete(listing::delete_search_synonym_handler),
        )
        .route(
            "/stores/{store_id}/search/stop-words",
            post(listing::post_search_stop_word),
        )
        .route(
            "/stores/{store_id}/search/stop-words/{word}",
            delete(listing::delete_search_stop_word_handler),
        )
        .route(
            "/stores/{store_id}/search/reindex",
            post(listing::post_store_search_reindex),
        )
        .route(
            "/products",
            get(admin_catalog::list_products).post(admin_catalog::post_product),
        )
        .route(
            "/products/view-counts",
            get(admin_catalog::get_product_view_counts),
        )
        .route(
            "/products/withdrawal-exclusion-reasons",
            get(admin_catalog::list_withdrawal_exclusion_reasons),
        )
        .route(
            "/products/{id}",
            get(admin_catalog::get_product)
                .patch(admin_catalog::patch_product)
                .delete(admin_catalog::delete_product),
        )
        .route(
            "/products/{id}/archive",
            post(admin_catalog::post_archive_product),
        )
        .route(
            "/products/{id}/prices",
            post(admin_catalog::post_product_price),
        )
        .route(
            "/products/{id}/prices/{price_id}",
            delete(admin_catalog::delete_product_price_handler),
        )
        .route(
            "/products/{id}/promotions",
            post(admin_catalog::post_product_promotion),
        )
        .route(
            "/products/{id}/promotions/{promotion_id}",
            delete(admin_catalog::delete_product_promotion_handler),
        )
        .route(
            "/products/{id}/media",
            // Axum's `Multipart` extractor caps bodies at 2 MB by default: raise it for this route
            // only so real phone photos up to `MAX_MEDIA_UPLOAD_BYTES` reach the WebP pipeline.
            post(admin_catalog::post_product_media).layer(DefaultBodyLimit::max(
                admin_catalog::MEDIA_UPLOAD_BODY_LIMIT_BYTES,
            )),
        )
        .route(
            "/products/{id}/media/reorder",
            put(admin_catalog::put_reorder_product_media),
        )
        .route(
            "/products/{id}/media/{media_id}",
            patch(admin_catalog::patch_product_media)
                .delete(admin_catalog::delete_product_media_handler),
        )
        // Sprint P1.1a — Configurable Products & Variants
        .route(
            "/products/{id}/variants",
            get(admin_catalog::get_product_variants),
        )
        .route(
            "/products/{id}/variant-axes",
            put(admin_catalog::put_product_variant_axes),
        )
        .route(
            "/products/{id}/variants/generate",
            post(admin_catalog::post_generate_product_variants),
        )
        .route(
            "/products/{id}/variants/attach",
            post(admin_catalog::post_attach_product_variants),
        )
        .route(
            "/products/{id}/variants/{variant_id}",
            delete(admin_catalog::delete_product_variant_handler),
        )
        .route(
            "/products/{id}/attachable-candidates",
            get(admin_catalog::get_attachable_variant_candidates),
        )
        // Sprint P1.4d — Product CSV import
        .route(
            "/catalog-imports",
            // The body limit is raised for the upload only (CSV + ZIP + multipart framing).
            get(admin_catalog_import::list_catalog_imports).merge(
                post(admin_catalog_import::post_catalog_import).layer(DefaultBodyLimit::max(
                    state
                        .catalog_import
                        .as_deref()
                        .map_or(64 * 1024, admin_catalog_import::upload_body_limit),
                )),
            ),
        )
        .route(
            "/catalog-imports/{id}",
            get(admin_catalog_import::get_catalog_import),
        )
        .route(
            "/catalog-imports/{id}/mappings",
            put(admin_catalog_import::put_catalog_import_mappings),
        )
        .route(
            "/catalog-imports/{id}/apply",
            post(admin_catalog_import::post_apply_catalog_import),
        )
        .route(
            "/catalog-imports/{id}/resume",
            post(admin_catalog_import::post_resume_catalog_import),
        )
        .route(
            "/catalog-imports/{id}/cancel",
            post(admin_catalog_import::post_cancel_catalog_import),
        )
        .route(
            "/catalog-imports/{id}/report",
            get(admin_catalog_import::get_catalog_import_report),
        )
        .route(
            "/catalog-imports/{id}/report.csv",
            get(admin_catalog_import::get_catalog_import_report_csv),
        )
        .route_layer(middleware::from_fn(security::require_admin_csrf_header))
        .route_layer(middleware::from_fn(security::disable_admin_cache))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            security::rate_limit_api,
        ))
}

/// Build the unified Gelyan HTTP router (`/health`, `/media/*`, `/api/store/v1/*`, authenticated `/api/admin/v1/*`,
/// optional [`ApiModuleExtension`] sub-routers, and optional static `/admin` SPA serving).
pub fn build_app_router(
    state: AppState,
    extensions: &[&dyn ApiModuleExtension],
    admin_static_dir: Option<PathBuf>,
) -> Router {
    let mut router = Router::new()
        .route("/health", get(health::get_health))
        .route("/media/{*key}", get(media_static::get_media_blob))
        .nest("/api/store/v1", storefront_routes(&state))
        .nest("/api/admin/v1", admin_routes(&state))
        .merge(kulamail_callback_routes(&state));

    for ext in extensions {
        router = router.merge(ext.routes());
    }

    if let Some(dir) = admin_static_dir {
        router = router.merge(static_admin::build_static_admin_router(dir));
    }

    router = router.fallback(error::not_found_fallback);
    apply_common_layers(router, state)
}

/// Build the public Storefront-only HTTP router (`/health` + `/api/store/v1/*`, never mounts `/api/admin/v1/*`).
pub fn build_storefront_router(state: AppState) -> Router {
    build_storefront_router_with_extensions(state, &[])
}

/// Build the public Storefront HTTP router and mount optional [`ApiModuleExtension`] sub-routers.
pub fn build_storefront_router_with_extensions(
    state: AppState,
    extensions: &[&dyn ApiModuleExtension],
) -> Router {
    let mut router = Router::new()
        .route("/health", get(health::get_health))
        .route("/media/{*key}", get(media_static::get_media_blob))
        .nest("/api/store/v1", storefront_routes(&state))
        .fallback(error::not_found_fallback);

    for ext in extensions {
        router = router.merge(ext.routes());
    }

    apply_common_layers(router, state)
}

/// Build the Admin HTTP router (`/health` + authenticated & CSRF-protected `/api/admin/v1/*`).
pub fn build_admin_router(state: AppState) -> Router {
    let router = Router::new()
        .route("/health", get(health::get_health))
        .nest("/api/admin/v1", admin_routes(&state))
        .fallback(error::not_found_fallback);

    apply_common_layers(router, state)
}

fn apply_common_layers(router: Router<AppState>, state: AppState) -> Router {
    let x_request_id = HeaderName::from_static("x-request-id");
    router
        .layer(middleware::from_fn(
            security::apply_default_security_headers,
        ))
        .layer(PropagateRequestIdLayer::new(x_request_id.clone()))
        .layer(
            TraceLayer::new_for_http().make_span_with(move |request: &Request<_>| {
                let request_id = request
                    .headers()
                    .get("x-request-id")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("missing");
                tracing::info_span!(
                    "http_request",
                    method = %request.method(),
                    uri = %logged_path(request.uri().path()),
                    request_id = %request_id,
                )
            }),
        )
        .layer(SetRequestIdLayer::new(x_request_id, MakeUuidV7RequestId))
        .layer(middleware::from_fn(sanitize_request_id))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;
    use axum::http::{Method, StatusCode};
    use gelyan_types::ProblemDetails;
    use tower::ServiceExt;

    use super::*;

    #[test]
    fn request_id_validator_accepts_safe_tokens_and_rejects_untrusted_values() {
        assert!(is_valid_request_id("0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b9c"));
        assert!(is_valid_request_id("req_123.abc-XYZ"));
        assert!(!is_valid_request_id(""));
        assert!(!is_valid_request_id("has space"));
        assert!(!is_valid_request_id("inject\"json"));
        assert!(!is_valid_request_id(&"a".repeat(129)));
    }

    #[tokio::test]
    async fn admin_csrf_middleware_blocks_mutations_without_header_and_allows_reads() {
        let app = Router::new()
            .route(
                "/api/admin/v1/test",
                get(|| async { StatusCode::OK }).post(|| async { StatusCode::OK }),
            )
            .route_layer(middleware::from_fn(security::require_admin_csrf_header));

        // GET without CSRF header -> allowed
        let resp_get = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/admin/v1/test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp_get.status(), StatusCode::OK);

        // POST without CSRF header -> 403 csrf_header_missing
        let resp_post_no_csrf = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/admin/v1/test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp_post_no_csrf.status(), StatusCode::FORBIDDEN);
        let bytes = to_bytes(resp_post_no_csrf.into_body(), 16 * 1024)
            .await
            .unwrap();
        let problem: ProblemDetails = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(problem.problem_type, "urn:gelyan:error:csrf_header_missing");

        // POST with valid X-Gelyan-Client -> allowed
        let resp_post_csrf = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/admin/v1/test")
                    .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp_post_csrf.status(), StatusCode::OK);
    }
}
