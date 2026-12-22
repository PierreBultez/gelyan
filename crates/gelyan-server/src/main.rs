#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

mod demo_mail_drop;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use gelyan_api::dto::MediatorDto;
use gelyan_api::{
    ApiModuleExtension, AppState, AppStateConfig, DEFAULT_TRUSTED_PROXIES, TrustedProxies,
};
use gelyan_core::accounting::facturx::recover_unsealed_documents;
use gelyan_core::mail::kulamail::connection::StoreProof;
use gelyan_core::mail::kulamail::{
    self, KULAMAIL_TRANSPORT, KulamailClient, KulamailEmailTransport, KulamailService,
};
use gelyan_core::mail::{
    MailJobHandler, MailService, SmtpEmailTransport, SmtpProfileSource, WithdrawalDestination,
    resolve_mail_settings,
};
use gelyan_core::terms::{DEMO_TERMS_VERSION, MediatorBlock};
use gelyan_core::{
    AsyncWorker, ConfigService, JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY, JOB_TYPE_EMAIL_DELIVER,
    JOB_TYPE_PAYMENT_EXECUTE_REFUND, JOB_TYPE_STRIPE_EXECUTE_REFUND,
    JOB_TYPE_STRIPE_EXPIRE_SESSION, KulamailJobHandler, LocalMediaStorage, MasterKey,
    PaymentAnomalyAlertHandler, PaymentExecuteRefundHandler, WorkerConfig, WorkerHeartbeat,
};
use gelyan_ext::{CaptureEmailTransport, EmailTransport, GelyanBuilder};
use gelyan_payment_bank_transfer::{BANK_TRANSFER_CODE, BankTransferConfig, BankTransferProvider};
use gelyan_payment_stripe::{
    StripeConfig, StripeExecuteRefundHandler, StripeExpireSessionHandler, StripePaymentProvider,
    StripeWebhookExtension,
};
use gelyan_search_meilisearch::{MeilisearchConfig, MeilisearchEngine};
use gelyan_shipping_chronopost::ChronopostCarrier;
use gelyan_shipping_mondial_relay::{Api2Environment, MondialRelayCarrier};
use gelyan_shipping_standard::StandardShippingCarrier;
use gelyan_types::{GelyanError, Scope};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

fn first_party_builder(
    bank_transfer: Arc<BankTransferProvider>,
    stripe: Arc<StripePaymentProvider>,
    shipping: Arc<StandardShippingCarrier>,
    mondial_relay: Arc<MondialRelayCarrier>,
    chronopost: Arc<ChronopostCarrier>,
    meilisearch: Arc<MeilisearchEngine>,
) -> GelyanBuilder {
    GelyanBuilder::new()
        .register_module(bank_transfer.clone())
        .register_payment_provider(bank_transfer)
        .register_module(stripe.clone())
        .register_payment_provider(stripe)
        .register_module(shipping.clone())
        .register_shipping_carrier(shipping)
        .register_module(mondial_relay.clone())
        .register_shipping_carrier(mondial_relay)
        .register_module(chronopost.clone())
        .register_shipping_carrier(chronopost)
        .register_module(meilisearch.clone())
        .with_search_engine(meilisearch)
}

/// Loopback origin of a local carrier mock. Refused outside demo and preproduction, so a
/// production shop can only ever call the carrier's official endpoint.
fn carrier_test_origin(
    variable: &str,
    error_code: &str,
    allowed: bool,
) -> Result<Option<String>, GelyanError> {
    let origin = std::env::var(variable)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    if origin.is_some() && !allowed {
        return Err(configuration_error(
            error_code,
            format!("{variable} is only permitted in demo or preproduction mode"),
        ));
    }
    Ok(origin)
}

/// Read a non-empty server environment value, trimmed. Secrets are never logged or echoed.
fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Runtime class for carrier label operations (P14H-012, P14H-013).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LabelRuntimeMode {
    Demo,
    Preproduction,
    Production,
}

impl LabelRuntimeMode {
    fn from_flags(demo_mode: bool, preproduction: bool) -> Self {
        if demo_mode {
            Self::Demo
        } else if preproduction {
            Self::Preproduction
        } else {
            Self::Production
        }
    }
}

/// How carrier label operations behave in this runtime.
///
/// `Mock` uses the loopback carrier mocks (demo/preproduction with a test origin), `Synthetic`
/// produces local « DÉMO » PDFs without any network (demo without mock), `Live` uses the real
/// carrier origin, and `Disabled` refuses label operations without touching the network
/// (preproduction without mock, or Mondial Relay sandbox in production).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CarrierLabelMode {
    Live,
    Mock,
    Synthetic,
    Disabled,
}

fn mondial_relay_label_mode(
    runtime: LabelRuntimeMode,
    has_mock: bool,
    environment: Api2Environment,
) -> CarrierLabelMode {
    match (runtime, has_mock, environment) {
        (_, true, _) => CarrierLabelMode::Mock,
        (LabelRuntimeMode::Demo, false, _) => CarrierLabelMode::Synthetic,
        (LabelRuntimeMode::Preproduction, false, _) => CarrierLabelMode::Disabled,
        (LabelRuntimeMode::Production, false, Api2Environment::Production) => {
            CarrierLabelMode::Live
        }
        (LabelRuntimeMode::Production, false, Api2Environment::Sandbox) => {
            CarrierLabelMode::Disabled
        }
    }
}

fn chronopost_label_mode(runtime: LabelRuntimeMode, has_mock: bool) -> CarrierLabelMode {
    match (runtime, has_mock) {
        (_, true) => CarrierLabelMode::Mock,
        (LabelRuntimeMode::Demo, false) => CarrierLabelMode::Synthetic,
        (LabelRuntimeMode::Preproduction, false) => CarrierLabelMode::Disabled,
        (LabelRuntimeMode::Production, false) => CarrierLabelMode::Live,
    }
}

/// Keep significant surrounding bytes of a secret (API2 CustomerId padding, password spaces).
/// Presence is still decided on a non-blank trimmed view (P14H-019).
fn preserved_nonblank(raw: Option<String>) -> Option<String> {
    raw.filter(|value| !value.trim().is_empty())
}

/// Server-held Mondial Relay API2 label credentials. Values are never logged or echoed.
struct MondialRelayApi2Env {
    login: Option<String>,
    password: Option<String>,
    customer_id: Option<String>,
}

impl MondialRelayApi2Env {
    fn any(&self) -> bool {
        self.login.is_some() || self.password.is_some() || self.customer_id.is_some()
    }
}

fn load_mondial_relay_api2_env(get_env: impl Fn(&str) -> Option<String>) -> MondialRelayApi2Env {
    MondialRelayApi2Env {
        login: get_env("GELYAN_MONDIAL_RELAY_API2_LOGIN")
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty()),
        password: preserved_nonblank(get_env("GELYAN_MONDIAL_RELAY_API2_PASSWORD")),
        customer_id: preserved_nonblank(get_env("GELYAN_MONDIAL_RELAY_API2_CUSTOMER_ID")),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let _ = dotenvy::dotenv();
    init_tracing();

    match serve().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!(error = %err, "gelyan-server terminated with error");
            ExitCode::FAILURE
        }
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,gelyan=debug,tower_http=info"));
    let log_format = std::env::var("GELYAN_LOG_FORMAT").unwrap_or_else(|_| "json".to_owned());

    if log_format.eq_ignore_ascii_case("pretty") {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    } else {
        tracing_subscriber::fmt()
            .json()
            .with_current_span(true)
            .with_span_list(false)
            .with_env_filter(filter)
            .init();
    }
}

/// True when the private import folder lies inside (or is) the public media folder. Both are
/// created then canonicalised, so `./var/media`, `..` segments and symlinks cannot hide it.
fn import_dir_inside_media(import_dir: &Path, media_dir: &Path) -> Result<bool, GelyanError> {
    let resolve = |dir: &Path| -> Result<PathBuf, GelyanError> {
        std::fs::create_dir_all(dir)
            .and_then(|()| dir.canonicalize())
            .map_err(|err| GelyanError::Internal {
                message: format!("cannot prepare a storage folder: {}", err.kind()),
            })
    };
    Ok(resolve(import_dir)?.starts_with(resolve(media_dir)?))
}

/// P1.4d import limits and private folder from the environment (`.env.example`).
fn resolve_catalog_import_config<F>(
    get_env: F,
) -> Result<(PathBuf, gelyan_core::catalog_import::CatalogImportLimits), GelyanError>
where
    F: Fn(&str) -> Option<String>,
{
    let defaults = gelyan_core::catalog_import::CatalogImportLimits::default();
    let read = |key: &str, default: u64| -> Result<u64, GelyanError> {
        match get_env(key)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
        {
            None => Ok(default),
            Some(v) => {
                v.parse::<u64>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| GelyanError::Internal {
                        message: format!("{key} must be a positive integer"),
                    })
            }
        }
    };
    let dir = get_env("GELYAN_CATALOG_IMPORT_DIR")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map_or_else(|| PathBuf::from("var/catalog-imports"), PathBuf::from);
    let mb = 1024 * 1024;
    let limits = gelyan_core::catalog_import::CatalogImportLimits {
        max_csv_bytes: read(
            "GELYAN_CATALOG_IMPORT_MAX_CSV_MB",
            defaults.max_csv_bytes / mb,
        )?
        .saturating_mul(mb),
        max_csv_rows: read("GELYAN_CATALOG_IMPORT_MAX_CSV_ROWS", defaults.max_csv_rows)?,
        max_zip_bytes: read(
            "GELYAN_CATALOG_IMPORT_MAX_ZIP_MB",
            defaults.max_zip_bytes / mb,
        )?
        .saturating_mul(mb),
    };
    Ok((dir, limits))
}

fn parse_bool_env(raw: Option<String>, default: bool) -> bool {
    match raw.as_deref().map(str::trim) {
        Some(v) if !v.is_empty() => matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"),
        _ => default,
    }
}

fn resolve_rate_limit_env<F>(var_name: &str, default: u32, get_env: F) -> Result<u32, GelyanError>
where
    F: Fn(&str) -> Option<String>,
{
    match get_env(var_name)
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => Ok(default),
        Some(raw) => match raw.parse::<u32>() {
            Ok(n) if n >= 1 => Ok(n),
            _ => Err(GelyanError::Validation {
                code: "invalid_rate_limit".to_owned(),
                message: format!("{var_name} must be a positive integer (>= 1), got '{raw}'"),
                fields: BTreeMap::new(),
            }),
        },
    }
}

/// Parse `GELYAN_STOREFRONT_ORIGINS`: comma-separated absolute `http(s)://host[:port]` origins
/// allowed on state-changing customer requests (P1.4a). Empty: the active stores' `base_url`.
fn resolve_storefront_origins(raw: Option<String>) -> Result<Vec<String>, GelyanError> {
    let mut origins = Vec::new();
    for item in raw
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let Some(origin) = gelyan_api::customer::origin_of(item) else {
            return Err(GelyanError::Validation {
                code: "invalid_storefront_origin".to_owned(),
                message: format!(
                    "GELYAN_STOREFRONT_ORIGINS entries must be http(s)://host[:port], got '{item}'"
                ),
                fields: BTreeMap::new(),
            });
        };
        origins.push(origin);
    }
    Ok(origins)
}

/// Resolve whether the Admin session cookie carries `Secure` (`M3`).
///
/// The documented production topology (`docs/03 §1`) binds `gelyan-server` to `127.0.0.1` behind a
/// TLS-terminating reverse proxy (Nginx / Caddy). Defaulting to `!bind_addr.ip().is_loopback()`
/// silently dropped `Secure` in production, so default to `true` whenever `GELYAN_DEMO_MODE=false`
/// (and `false` only in demo mode unless `GELYAN_COOKIE_SECURE` is explicitly set).
fn resolve_cookie_secure<F>(demo_mode: bool, get_env: F) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    parse_bool_env(get_env("GELYAN_COOKIE_SECURE"), !demo_mode)
}

fn resolve_terms_version<F>(demo_mode: bool, get_env: F) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    if demo_mode {
        return Some(DEMO_TERMS_VERSION.to_owned());
    }
    get_env("GELYAN_TERMS_VERSION")
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

/// Synthetic CGV text of the demo store, frozen under [`DEMO_TERMS_VERSION`].
const DEMO_TERMS_TEXT: &str = "\
Conditions générales de vente — boutique de démonstration Gelyan (version demo-v2.0-fr)

Cette boutique de démonstration ne conclut aucune vente réelle. Les commandes passées ici sont
fictives : aucun paiement n'est encaissé et aucun produit n'est expédié.
";

/// Maximum size of `GELYAN_TERMS_FILE` (the `contract_documents.content_text` bound).
const MAX_TERMS_FILE_CHARS: usize = 500_000;
/// Tries to record the startup defaults of the carriers and payment methods, about six seconds in
/// all, before the server gives up starting.
const STARTUP_DEFAULTS_ATTEMPTS: u32 = 7;

/// Text of the published CGV version, registered as an immutable contract document at start-up
/// so every order freezes it (P1.3a review #1). Outside demo mode a published version
/// (`GELYAN_TERMS_VERSION`) requires its text (`GELYAN_TERMS_FILE`, UTF-8 plain text).
fn resolve_terms_document<F, R>(
    demo_mode: bool,
    terms_version: Option<&str>,
    get_env: F,
    read_file: R,
) -> Result<Option<(String, String)>, GelyanError>
where
    F: Fn(&str) -> Option<String>,
    R: Fn(&str) -> std::io::Result<String>,
{
    let Some(version) = terms_version else {
        return Ok(None);
    };
    if gelyan_core::terms::is_reserved_demo_terms_label(version, demo_mode) {
        return Err(configuration_error(
            "reserved_terms_version",
            "The demo-v2.0-fr label is reserved for the synthetic demonstration terms: use a merchant version label",
        ));
    }
    let invalid = |message: String| GelyanError::Validation {
        code: "invalid_terms_file".to_owned(),
        message,
        fields: BTreeMap::new(),
    };
    if demo_mode && version == DEMO_TERMS_VERSION {
        return Ok(Some((version.to_owned(), DEMO_TERMS_TEXT.to_owned())));
    }
    match get_env("GELYAN_TERMS_FILE")
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
    {
        Some(path) => {
            let text = read_file(&path)
                .map_err(|err| invalid(format!("GELYAN_TERMS_FILE cannot be read: {err}")))?;
            if text.trim().is_empty() {
                return Err(invalid("GELYAN_TERMS_FILE is empty".to_owned()));
            }
            if text.chars().count() > MAX_TERMS_FILE_CHARS {
                return Err(invalid(format!(
                    "GELYAN_TERMS_FILE exceeds {MAX_TERMS_FILE_CHARS} characters"
                )));
            }
            Ok(Some((version.to_owned(), text)))
        }
        None => Err(GelyanError::Validation {
            code: "missing_terms_file".to_owned(),
            message: "GELYAN_TERMS_VERSION is set but GELYAN_TERMS_FILE is not: the text of the published CGV must be frozen with every order (Art. L221-13 du Code de la consommation). Set GELYAN_TERMS_FILE to the UTF-8 text of that version".to_owned(),
            fields: BTreeMap::new(),
        }),
    }
}

fn configuration_error(code: &str, message: impl Into<String>) -> GelyanError {
    GelyanError::Validation {
        code: code.into(),
        message: message.into(),
        fields: BTreeMap::new(),
    }
}

fn mediator(demo: bool, get: impl Fn(&str) -> Option<String>) -> Result<MediatorDto, GelyanError> {
    if demo {
        return Ok(MediatorDto {
            name: "Médiation Kopang (organisme fictif de démonstration)".into(),
            contact: "1 rue de l’Exemple, 75001 Paris • mediation@example.invalid".into(),
            website: "https://www.economie.gouv.fr/mediation-conso".into(),
        });
    }
    let field = |key: &str| {
        get(key)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
            .ok_or_else(|| {
                configuration_error(
                    "invalid_mediator",
                    format!("Set {key} to the competent mediator’s public details (1–512 bytes)"),
                )
            })
    };
    let website = field("GELYAN_MEDIATOR_URL")?;
    validate_withdrawal_url(&website).map_err(|_| {
        configuration_error(
            "invalid_mediator",
            "GELYAN_MEDIATOR_URL must be an absolute HTTPS URL without credentials",
        )
    })?;
    Ok(MediatorDto {
        name: field("GELYAN_MEDIATOR_NAME")?,
        contact: field("GELYAN_MEDIATOR_CONTACT")?,
        website,
    })
}

/// Terms and mediation are process-wide. Reject ambiguous live deployments.
async fn validate_live_seller(pool: &sqlx::PgPool) -> Result<(), GelyanError> {
    let entities = gelyan_core::seller::active_legal_entity_ids(pool)
        .await
        .map_err(|_| {
            configuration_error("seller_unavailable", "Apply the public seller migrations")
        })?;
    let [entity_id] = entities.as_slice() else {
        return Err(configuration_error(
            "seller_scope",
            "Live checkout requires exactly one active selling entity",
        ));
    };
    let gaps = gelyan_core::seller::seller_gaps(pool, *entity_id)
        .await
        .map_err(|_| {
            configuration_error("seller_unavailable", "Apply the public seller migrations")
        })?;
    if !gaps.is_empty() {
        let missing: Vec<&str> = gaps.iter().map(|g| g.field.as_str()).collect();
        return Err(configuration_error(
            "seller_incomplete",
            format!(
                "Complete the live seller identity, office, contact, registration, host and privacy disclosures (missing: {}; docs/consumer-operations.md)",
                missing.join(", ")
            ),
        ));
    }
    Ok(())
}

fn published_terms(text: &str, mediator: &MediatorDto) -> String {
    gelyan_core::terms::append_mediator_block(
        text,
        &mediator.name,
        &mediator.contact,
        &mediator.website,
    )
}

fn mediator_block_of(mediator: &MediatorDto) -> MediatorBlock {
    MediatorBlock {
        name: mediator.name.clone(),
        contact: mediator.contact.clone(),
        website: mediator.website.clone(),
    }
}

fn resolve_withdrawal_url(
    get_env: impl Fn(&str) -> Option<String>,
) -> Result<Option<String>, GelyanError> {
    get_env("GELYAN_WITHDRAWAL_URL")
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .map(|raw| validate_withdrawal_url(&raw))
        .transpose()
}

/// A relay connection is deliberately absent from this check. Route resolution only
/// checks the scoped configuration. Once live, intake stays independent of SMTP health.
fn withdrawal_destination(
    external: Option<String>,
    preproduction: bool,
    readiness: Result<(), &'static str>,
) -> Result<WithdrawalDestination, GelyanError> {
    if let Some(url) = external {
        return Ok(WithdrawalDestination::External(url));
    }
    match readiness {
        Ok(()) => Ok(WithdrawalDestination::Native),
        Err(_) if preproduction => Ok(WithdrawalDestination::NotAnnounced),
        Err(reason) => Err(configuration_error(
            "missing_withdrawal_function",
            format!(
                "Native withdrawal unavailable: {reason}. Configure filing and durable receipts or supply GELYAN_WITHDRAWAL_URL"
            ),
        )),
    }
}

/// Strict `https://host[:port][/path][?query][#fragment]` check for `GELYAN_WITHDRAWAL_URL`: no
/// other scheme, a non-empty DNS host, no `user:pass@` credentials, no whitespace, control
/// characters, backslashes, quotes or angle brackets (the value is rendered as a storefront link).
fn validate_withdrawal_url(raw: &str) -> Result<String, GelyanError> {
    let invalid = |reason: &str| GelyanError::Validation {
        code: "invalid_withdrawal_url".to_owned(),
        message: format!("GELYAN_WITHDRAWAL_URL must be an absolute https:// URL: {reason}"),
        fields: BTreeMap::new(),
    };
    if raw
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\\' | '"' | '\'' | '<' | '>'))
    {
        return Err(invalid(
            "whitespace, control characters, backslashes, quotes and angle brackets are not allowed",
        ));
    }
    let rest = raw
        .strip_prefix("https://")
        .ok_or_else(|| invalid("the scheme must be https://"))?;
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.contains('@') {
        return Err(invalid("credentials (user:password@) are not allowed"));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let valid_host = !host.is_empty()
        && host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        });
    if !valid_host {
        return Err(invalid("the host must be a non-empty DNS name"));
    }
    if let Some(port) = port
        && !port.parse::<u16>().is_ok_and(|p| p > 0)
    {
        return Err(invalid("the port must be a number between 1 and 65535"));
    }
    Ok(raw.to_owned())
}

fn load_master_key<F>(demo_mode: bool, get_env: F) -> Result<MasterKey, GelyanError>
where
    F: Fn(&str) -> Option<String>,
{
    match get_env("GELYAN_MASTER_KEY")
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => MasterKey::parse(raw),
        None if demo_mode => {
            tracing::warn!(
                "GELYAN_DEMO_MODE=true without GELYAN_MASTER_KEY: generating ephemeral dev master key (secrets will not survive restart)"
            );
            Ok(MasterKey::generate())
        }
        None => Err(GelyanError::Validation {
            code: "missing_master_key".to_owned(),
            message: "GELYAN_MASTER_KEY must be set outside GELYAN_DEMO_MODE=true (64 hex chars or 32-byte base64)".to_owned(),
            fields: BTreeMap::new(),
        }),
    }
}

fn build_bank_transfer_provider<F>(
    demo_mode: bool,
    get_env: F,
) -> Result<BankTransferProvider, GelyanError>
where
    F: Fn(&str) -> Option<String>,
{
    let mut cfg = if demo_mode {
        BankTransferConfig::demo_defaults()
    } else {
        BankTransferConfig::unconfigured()
    };

    if let Some(v) = get_env("GELYAN_BANK_TRANSFER_ENABLED")
        && !v.trim().is_empty()
    {
        cfg.enabled = matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes");
    }
    if let Some(v) = get_env("GELYAN_BANK_TRANSFER_ACCOUNT_HOLDER")
        && !v.trim().is_empty()
    {
        cfg.account_holder = v;
    }
    if let Some(v) = get_env("GELYAN_BANK_TRANSFER_BANK_NAME")
        && !v.trim().is_empty()
    {
        cfg.bank_name = v;
    }
    if let Some(v) = get_env("GELYAN_BANK_TRANSFER_IBAN")
        && !v.trim().is_empty()
    {
        cfg.iban = v;
    }
    if let Some(v) = get_env("GELYAN_BANK_TRANSFER_BIC")
        && !v.trim().is_empty()
    {
        cfg.bic = v;
    }
    if let Some(v) = get_env("GELYAN_BANK_TRANSFER_EXPIRATION_DAYS")
        && let Ok(days) = v.trim().parse::<i64>()
    {
        cfg.expiration_days = days;
    }
    if let Some(v) = get_env("GELYAN_BANK_TRANSFER_INSTRUCTIONS")
        && !v.trim().is_empty()
    {
        cfg.instructions_i18n = v;
    }

    BankTransferProvider::new_with_demo_mode(cfg, demo_mode)
}

async fn validate_demo_bank_transfer_settings(pool: &sqlx::PgPool) -> Result<(), GelyanError> {
    let ibans: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT value_json #>> '{}' FROM config_values WHERE module_id = $1 AND path = 'iban'",
    )
    .bind(BANK_TRANSFER_CODE)
    .fetch_all(pool)
    .await
    .map_err(|error| GelyanError::Internal {
        message: format!("could not check demo bank-transfer settings: {error}"),
    })?;
    for iban in ibans {
        BankTransferProvider::validate_demo_iban(true, iban.as_deref().unwrap_or_default())?;
    }
    Ok(())
}

fn build_stripe_provider<F>(
    demo_mode: bool,
    get_env: F,
) -> Result<StripePaymentProvider, GelyanError>
where
    F: Fn(&str) -> Option<String>,
{
    let mut cfg = StripeConfig::disabled(demo_mode);

    if let Some(v) = get_env("STRIPE_PUBLISHABLE_KEY")
        && !v.trim().is_empty()
    {
        cfg.publishable_key = v.trim().to_owned();
    }
    if let Some(v) = get_env("STRIPE_SECRET_KEY")
        && !v.trim().is_empty()
    {
        cfg.secret_key = v.trim().to_owned();
    }
    if let Some(v) = get_env("STRIPE_WEBHOOK_SECRET")
        && !v.trim().is_empty()
    {
        cfg.webhook_secret = v.trim().to_owned();
    }
    if let Some(v) = get_env("STRIPE_API_BASE_URL")
        && !v.trim().is_empty()
    {
        cfg.api_base_url = v.trim().to_owned();
    }
    if let Some(v) = get_env("STRIPE_SESSION_EXPIRY_MINUTES")
        && let Ok(mins) = v.trim().parse::<i64>()
    {
        cfg.session_expiry_minutes = mins;
    }
    if let Some(v) = get_env("STRIPE_ORDER_EXPIRY_BUFFER_MINUTES")
        && let Ok(mins) = v.trim().parse::<i64>()
    {
        cfg.order_expiry_buffer_minutes = mins;
    }
    if let Some(v) = get_env("STRIPE_MAX_RESERVATION_MINUTES")
        && let Ok(mins) = v.trim().parse::<i64>()
    {
        cfg.max_reservation_minutes = mins;
    }

    match get_env("STRIPE_ENABLED")
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            cfg.enabled = matches!(raw.to_ascii_lowercase().as_str(), "1" | "true" | "yes");
        }
        None => {
            cfg.enabled = !cfg.secret_key.is_empty() && !cfg.webhook_secret.is_empty();
        }
    }

    StripePaymentProvider::new(cfg)
}

fn resolve_admin_static_dir<F>(get_env: F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(raw) = get_env("GELYAN_ADMIN_STATIC_DIR") {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            return None;
        }
        return Some(PathBuf::from(trimmed));
    }
    let default_dir = PathBuf::from("dist/admin/browser");
    if default_dir.is_dir() {
        Some(default_dir)
    } else {
        None
    }
}

/// The official KulaMail origin. `GELYAN_KULAMAIL_TEST_ORIGIN` selects a local stub and only
/// accepts a literal loopback address, so it can never send a merchant's key elsewhere.
fn kulamail_client(env: impl Fn(&str) -> Option<String>) -> Result<KulamailClient, GelyanError> {
    match env("GELYAN_KULAMAIL_TEST_ORIGIN").filter(|origin| !origin.trim().is_empty()) {
        Some(origin) => {
            let client = KulamailClient::loopback_stub(&origin)?;
            tracing::warn!("GELYAN_KULAMAIL_TEST_ORIGIN: KulaMail calls go to a local stub");
            Ok(client)
        }
        None => KulamailClient::official(),
    }
}

async fn serve() -> Result<(), GelyanError> {
    let database_url = std::env::var("DATABASE_URL").map_err(|_| GelyanError::Validation {
        code: "missing_database_url".to_owned(),
        message: "DATABASE_URL environment variable must be set".to_owned(),
        fields: BTreeMap::new(),
    })?;

    let bind_raw =
        std::env::var("GELYAN_BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let bind_addr: SocketAddr = bind_raw.parse().map_err(|err| GelyanError::Validation {
        code: "invalid_bind_addr".to_owned(),
        message: format!("invalid GELYAN_BIND_ADDR '{bind_raw}': {err}"),
        fields: BTreeMap::new(),
    })?;

    let demo_mode = parse_bool_env(std::env::var("GELYAN_DEMO_MODE").ok(), false);
    let cookie_secure = resolve_cookie_secure(demo_mode, |k| std::env::var(k).ok());
    if !demo_mode && !cookie_secure {
        tracing::warn!(
            "GELYAN_COOKIE_SECURE=false outside GELYAN_DEMO_MODE=true: Admin session cookies will be sent over plain HTTP"
        );
    }
    let trusted_proxies_raw = std::env::var("GELYAN_TRUSTED_PROXIES")
        .unwrap_or_else(|_| DEFAULT_TRUSTED_PROXIES.to_owned());
    let trusted_proxies = TrustedProxies::parse(&trusted_proxies_raw)?;

    let master_key = load_master_key(demo_mode, |k| std::env::var(k).ok())?;
    let env = |k: &str| std::env::var(k).ok();
    if env("GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL").is_some() {
        tracing::warn!(
            "GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL is obsolete and ignored since P1.3d. Use GELYAN_PREPRODUCTION=true for closed staging"
        );
    }
    let preproduction = !demo_mode && parse_bool_env(env("GELYAN_PREPRODUCTION"), false);
    let withdrawal_url = resolve_withdrawal_url(env)?;
    if preproduction {
        tracing::warn!("Pre-production: storefront checkout is closed");
    }
    let terms_checkout_closed = preproduction;
    // Pre-production closes checkout but still honours GELYAN_TERMS_VERSION: the deployed
    // document remains registered/read-only and has priority over the Admin.
    let version = resolve_terms_version(demo_mode, env);
    let mediator = if preproduction {
        mediator(demo_mode, env).ok()
    } else {
        Some(mediator(demo_mode, env)?)
    };
    if version.is_some() && mediator.is_none() {
        return Err(configuration_error(
            "invalid_mediator",
            "GELYAN_MEDIATOR_NAME, GELYAN_MEDIATOR_CONTACT and GELYAN_MEDIATOR_URL are required when a sale terms version is registered",
        ));
    }
    let terms_document: Option<(String, String, String)> =
        match (version.as_deref(), mediator.as_ref()) {
            (Some(version), Some(mediator)) => {
                resolve_terms_document(demo_mode, Some(version), env, |path| {
                    std::fs::read_to_string(path)
                })?
                .map(|(version, source)| {
                    let frozen = published_terms(&source, mediator);
                    (version, source, frozen)
                })
            }
            _ => None,
        };
    let terms_admin_managed = version.is_none() && !demo_mode;
    let (terms_version, mediator, terms_document, terms_admin_managed) =
        (version, mediator, terms_document, terms_admin_managed);
    let bank_transfer_base = build_bank_transfer_provider(demo_mode, |k| std::env::var(k).ok())?;
    let stripe_base = build_stripe_provider(demo_mode, |k| std::env::var(k).ok())?;
    if demo_mode && std::env::var("GELYAN_BANK_TRANSFER_IBAN").is_err() {
        tracing::warn!(
            "GELYAN_DEMO_MODE=true without explicit bank transfer env vars: using synthetic demo IBAN/BIC"
        );
    }

    let meilisearch = Arc::new(
        MeilisearchEngine::new(MeilisearchConfig {
            base_url: std::env::var("MEILISEARCH_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:7700".to_owned()),
            api_key: std::env::var("MEILISEARCH_API_KEY")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
        })
        .with_wait_for_tasks(true),
    );

    let pool = gelyan_core::connect_pool(&database_url, 16).await?;
    if terms_admin_managed && let Some(mediator) = mediator.as_ref() {
        let block = mediator_block_of(mediator);
        // Databases created before P1.4g have no per-store reference. Adopt the last
        // deployment-registered document for every selling store that has none (never an Admin
        // publication of another store).
        gelyan_core::terms::adopt_legacy_terms_for_selling_stores(&pool, &block).await?;
        if !preproduction {
            gelyan_core::terms::validate_admin_terms_for_selling_stores(&pool, &block).await?;
        }
    }
    let privacy_database_url =
        std::env::var("GELYAN_PRIVACY_DATABASE_URL").map_err(|_| GelyanError::Validation {
            code: "missing_privacy_database_url".to_owned(),
            message: "GELYAN_PRIVACY_DATABASE_URL must point to the gelyan_privacy login"
                .to_owned(),
            fields: BTreeMap::new(),
        })?;
    let privacy_pool = gelyan_core::connect_pool(&privacy_database_url, 4).await?;
    if demo_mode {
        validate_demo_bank_transfer_settings(&pool).await?;
    } else if !preproduction {
        validate_live_seller(&pool).await?;
    }

    // P1.4f: push the index settings (filterable / sortable fields, synonyms, stop words) of
    // every active store at start-up, in the background: idempotent, never blocks the API, and a
    // daemon that is down only delays it (the next settings change or reindex job retries).
    {
        let pool = pool.clone();
        let engine = meilisearch.clone();
        tokio::spawn(async move {
            if let Err(err) =
                gelyan_core::sync_search_settings_all_stores(&pool, engine.as_ref()).await
            {
                tracing::warn!(error = %err, "search index settings not pushed at start-up");
            }
        });
    }

    let shipping_standard_base = StandardShippingCarrier::with_defaults();
    let label_runtime = LabelRuntimeMode::from_flags(demo_mode, preproduction);

    // P1.4h carrier labels: credentials come only from the server environment. The Admin reports
    // whether they are present, never their value; nothing is read from merchant configuration or
    // written to logs. The API2 environment is server-selected (sandbox by default, production
    // only when explicitly requested); a merchant can never point a label at another origin.
    // Preproduction without a loopback mock and production with the sandbox default disable label
    // operations instead of reaching a real carrier (P14H-012, P14H-013).
    let mr_api2_env = load_mondial_relay_api2_env(|name| std::env::var(name).ok());
    let mr_api2_environment = match env_nonempty("GELYAN_MONDIAL_RELAY_API2_ENVIRONMENT").as_deref()
    {
        None | Some("sandbox") => Api2Environment::Sandbox,
        Some("production") => Api2Environment::Production,
        Some(_) => {
            return Err(configuration_error(
                "invalid_mondial_relay_api2_environment",
                "GELYAN_MONDIAL_RELAY_API2_ENVIRONMENT must be 'sandbox' or 'production'",
            ));
        }
    };
    let mr_test_origin = carrier_test_origin(
        "GELYAN_MONDIAL_RELAY_TEST_ORIGIN",
        "invalid_mondial_relay_test_origin",
        demo_mode || preproduction,
    )?;
    let mr_label_mode =
        mondial_relay_label_mode(label_runtime, mr_test_origin.is_some(), mr_api2_environment);
    let mut mondial_relay_base =
        MondialRelayCarrier::with_defaults()?.with_api2_environment(mr_api2_environment);
    if matches!(
        mr_label_mode,
        CarrierLabelMode::Live | CarrierLabelMode::Mock
    ) && mr_api2_env.any()
    {
        mondial_relay_base = mondial_relay_base.with_api2_credentials(
            mr_api2_env.login.unwrap_or_default(),
            mr_api2_env.password.unwrap_or_default(),
            mr_api2_env.customer_id.unwrap_or_default(),
        );
    }
    if let Some(test_origin) = &mr_test_origin {
        mondial_relay_base = mondial_relay_base.with_loopback_test_origin(test_origin)?;
        tracing::info!("Mondial Relay test loopback origin override enabled");
    } else {
        match mr_label_mode {
            CarrierLabelMode::Synthetic => {
                // Demo shop without a local carrier mock: synthetic « DÉMO » labels, zero external calls.
                mondial_relay_base = mondial_relay_base.with_demo_synthetic_labels();
            }
            CarrierLabelMode::Disabled => {
                mondial_relay_base = mondial_relay_base.with_labels_disabled();
                if label_runtime == LabelRuntimeMode::Preproduction {
                    tracing::warn!(
                        "preproduction without a carrier mock: Mondial Relay label operations are disabled; set GELYAN_MONDIAL_RELAY_TEST_ORIGIN to exercise them locally"
                    );
                } else {
                    tracing::warn!(
                        "Mondial Relay API2 is still on the sandbox origin in production: Mondial Relay label operations are disabled; set GELYAN_MONDIAL_RELAY_API2_ENVIRONMENT=production and production credentials to enable them"
                    );
                }
            }
            CarrierLabelMode::Live | CarrierLabelMode::Mock => {}
        }
    }

    let chronopost_test_origin = carrier_test_origin(
        gelyan_shipping_chronopost::TEST_ORIGIN_ENV,
        "invalid_chronopost_test_origin",
        demo_mode || preproduction,
    )?;
    let chronopost_label_mode =
        chronopost_label_mode(label_runtime, chronopost_test_origin.is_some());
    let mut chronopost_base = ChronopostCarrier::with_defaults()?;
    if matches!(
        chronopost_label_mode,
        CarrierLabelMode::Live | CarrierLabelMode::Mock
    ) && let Some(account) = env_nonempty("GELYAN_CHRONOPOST_ACCOUNT_NUMBER")
    {
        let password = env_nonempty("GELYAN_CHRONOPOST_PASSWORD").unwrap_or_default();
        chronopost_base = chronopost_base.with_label_credentials(account, password);
    }
    if let Some(test_origin) = &chronopost_test_origin {
        chronopost_base = chronopost_base.with_loopback_test_origin(test_origin)?;
        tracing::info!("Chronopost test loopback origin override enabled");
    } else {
        match chronopost_label_mode {
            CarrierLabelMode::Synthetic => {
                // The public sources give no usable test account: a demo shop never calls the
                // production service for search, and produces synthetic « DÉMO » labels without
                // any network call.
                chronopost_base = chronopost_base
                    .with_network_disabled()
                    .with_demo_synthetic_labels();
            }
            CarrierLabelMode::Disabled => {
                chronopost_base = chronopost_base.with_labels_disabled();
                tracing::warn!(
                    "preproduction without a carrier mock: Chronopost label operations are disabled; set GELYAN_CHRONOPOST_TEST_ORIGIN to exercise them locally"
                );
            }
            CarrierLabelMode::Live | CarrierLabelMode::Mock => {}
        }
    }

    let startup_registry = first_party_builder(
        Arc::new(bank_transfer_base.clone()),
        Arc::new(stripe_base.clone()),
        Arc::new(shipping_standard_base.clone()),
        Arc::new(mondial_relay_base.clone()),
        Arc::new(chronopost_base.clone()),
        meilisearch.clone(),
    )
    .build()?;
    let mut schemas = gelyan_core::core_config_sections_with_metadata();
    schemas.extend_from_slice(startup_registry.config_sections_with_metadata());
    let config_service = Arc::new(
        ConfigService::new_with_metadata(pool.clone(), master_key, schemas)?
            .with_validators(startup_registry.modules().to_vec())
            .with_kulamail_test_spaces(preproduction),
    );

    // Wire providers to the live multi-scope ConfigService.
    let bank_transfer = Arc::new(bank_transfer_base.with_config_resolver(config_service.clone()));
    let stripe = Arc::new(stripe_base.with_config_resolver(config_service.clone()));
    let shipping_standard =
        Arc::new(shipping_standard_base.with_config_resolver(config_service.clone()));
    let mondial_relay = Arc::new(mondial_relay_base.with_config_resolver(config_service.clone()));
    let chronopost = Arc::new(chronopost_base.with_config_resolver(config_service.clone()));

    let media_dir = std::env::var("GELYAN_MEDIA_DIR")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map_or_else(|| PathBuf::from("var/media"), PathBuf::from);
    let media_storage = Arc::new(LocalMediaStorage::new(media_dir.clone()));
    let (import_dir, import_limits) = resolve_catalog_import_config(|k| std::env::var(k).ok())?;
    if import_dir_inside_media(&import_dir, &media_dir)? {
        return Err(GelyanError::Internal {
            message: "GELYAN_CATALOG_IMPORT_DIR must be outside the public GELYAN_MEDIA_DIR"
                .to_owned(),
        });
    }
    let catalog_import = Arc::new(gelyan_core::catalog_import::runner::CatalogImportRuntime {
        limits: import_limits,
        ..gelyan_core::catalog_import::runner::CatalogImportRuntime::new(
            pool.clone(),
            gelyan_core::catalog_import::files::ImportFileStore::new(import_dir),
            media_storage.clone(),
        )
    });

    if let Some((version, source, frozen)) = &terms_document {
        let mediator = mediator.as_ref().map(mediator_block_of).ok_or_else(|| {
            configuration_error(
                "invalid_mediator",
                "the terms mediator is required to synchronise the published sale terms",
            )
        })?;
        let reference = gelyan_core::terms::apply_startup_terms(
            &pool, version, source, frozen, &mediator, demo_mode,
        )
        .await?;
        tracing::info!(version = %reference.version, sha256 = %reference.sha256, "published CGV frozen");
        if demo_mode {
            tracing::info!("demo mode: merchant store terms bindings are left untouched");
        }
    }

    // P1.3a transactional mail transports. The capture transport is registered under
    // "capture" and is ALWAYS selected first in demo mode (MailService forces it before any
    // SMTP connection, whatever the configured transport or credentials say). The encrypted
    // lettre SMTP transport is registered under "smtp" and resolves scoped credentials itself.
    // Capture keeps outcomes only (no content, no address), bounded in count and age.
    let capture_transport: Arc<CaptureEmailTransport> = Arc::new(
        CaptureEmailTransport::result_only(256, Duration::from_secs(3600)),
    );
    // Demo stacks may also drop each message as a text file (GELYAN_DEMO_MAIL_DIR) so testers
    // read the real links; never outside demo mode.
    let demo_capture: Arc<dyn EmailTransport> = match env("GELYAN_DEMO_MAIL_DIR")
        .map(|d| d.trim().to_owned())
        .filter(|d| !d.is_empty())
    {
        Some(dir) if demo_mode => {
            tracing::info!("demo mail drop enabled");
            Arc::new(demo_mail_drop::DemoMailDrop::new(
                capture_transport.clone(),
                PathBuf::from(dir),
            ))
        }
        Some(_) => {
            tracing::warn!("GELYAN_DEMO_MAIL_DIR is ignored outside demo mode");
            capture_transport.clone()
        }
        None => capture_transport.clone(),
    };
    // A local KulaMail stub means a rehearsal: no message may leave through a real relay either.
    let rehearsal =
        env("GELYAN_KULAMAIL_TEST_ORIGIN").is_some_and(|origin| !origin.trim().is_empty());
    let smtp_transport: Arc<dyn EmailTransport> = Arc::new(
        SmtpEmailTransport::new(config_service.clone() as Arc<dyn SmtpProfileSource>)
            .loopback_only(rehearsal),
    );

    let kulamail_client = kulamail_client(env)?;
    let kulamail_service = |pool: &sqlx::PgPool| {
        Arc::new(KulamailService::new(
            pool.clone(),
            config_service.clone(),
            kulamail_client.clone(),
            demo_mode,
        ))
    };
    // The worker also follows privacy messages, which the ordinary login cannot see.
    let kulamail_worker = kulamail_service(&privacy_pool);
    let kulamail_api = kulamail_service(&pool);

    let registry = Arc::new(
        first_party_builder(
            bank_transfer,
            stripe.clone(),
            shipping_standard,
            mondial_relay,
            chronopost,
            meilisearch,
        )
        .with_media_storage(media_storage.clone())
        .with_email_transport(demo_capture)
        .with_email_transport(smtp_transport)
        .with_email_transport(Arc::new(KulamailEmailTransport::new(
            kulamail_worker.clone(),
        )))
        .build()?,
    );

    let worker_enabled = parse_bool_env(std::env::var("GELYAN_WORKER_ENABLED").ok(), true);
    let poll_ms = std::env::var("GELYAN_WORKER_POLL_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(1_000)
        .max(50);
    let expiry_sweep_secs = std::env::var("GELYAN_EXPIRY_SWEEP_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(60)
        .max(5);

    let privacy_disposal = gelyan_core::privacy::disposal::DisposalConfig::from_restrict_after(
        std::env::var("GELYAN_PRIVACY_RESTRICT_AFTER_DAYS")
            .ok()
            .as_deref(),
    )?;
    let worker_cfg = WorkerConfig {
        poll_interval: Duration::from_millis(poll_ms),
        expiry_sweep_interval: Duration::from_secs(expiry_sweep_secs),
        privacy_disposal,
        sitemap_builds: !demo_mode,
        ..WorkerConfig::default()
    };

    let mut mail_service = MailService::new(
        privacy_pool.clone(),
        config_service.clone(),
        registry.clone(),
        demo_mode,
        Some(media_storage),
    )
    .with_worker_policy(&worker_cfg);
    let readiness = if withdrawal_url.is_some() {
        // An external deployment never selects native intake.
        Err("external function selected")
    } else if !worker_enabled {
        Err("enable GELYAN_WORKER_ENABLED")
    } else if !gelyan_core::withdrawals::filing_schema_ready(&pool).await? {
        Err("apply withdrawal and outbox migrations and runtime grants")
    } else if let Some(store_id) = gelyan_core::withdrawals::default_filing_store_id(&pool).await? {
        let scope = Scope::Store(store_id);
        let settings =
            resolve_mail_settings(&pool, config_service.as_ref(), scope, demo_mode).await;
        let proof = kulamail::connection::store_proof(&pool, store_id).await?;
        match settings.and_then(|settings| mail_service.resolve_transport(&settings)) {
            // KulaMail resolves to a stored, tested connection: no network call is made here.
            Ok(transport)
                if (demo_mode && transport.code() == "capture")
                    || (!demo_mode && transport.code() == "smtp")
                    || (!demo_mode
                        && transport.code() == KULAMAIL_TRANSPORT
                        && proof != StoreProof::Missing) =>
            {
                if transport.code() == KULAMAIL_TRANSPORT && proof == StoreProof::Refused {
                    tracing::warn!(
                        target: "gelyan::alert",
                        %store_id,
                        "KulaMail refused the latest test of the sender in use"
                    );
                }
                transport
                    .resolve_route(scope)
                    .await
                    .map(|_| ())
                    .map_err(|_| "configure the scoped SMTP relay or a live KulaMail connection (a test space needs GELYAN_PREPRODUCTION=true)")
            }
            _ => Err(
                "configure the mail sender, public origin and a durable transport (SMTP or an active KulaMail connection)",
            ),
        }
    } else {
        Err("configure an active default store with a trusted public origin")
    };
    let withdrawal_destination =
        withdrawal_destination(withdrawal_url.clone(), preproduction, readiness)?;
    let native_withdrawal = withdrawal_destination == WithdrawalDestination::Native;
    mail_service = mail_service.with_withdrawal_destination(withdrawal_destination);
    let mail_service = Arc::new(mail_service);
    if demo_mode {
        tracing::info!(
            "GELYAN_DEMO_MODE=true: transactional mail uses the in-process capture transport; zero external email connections"
        );
    }

    let default_state_cfg = AppStateConfig::default();
    let api_max_per_min = resolve_rate_limit_env(
        "GELYAN_API_RATE_LIMIT_PER_MIN",
        default_state_cfg.api_max_per_min,
        |k| std::env::var(k).ok(),
    )?;
    let admin_login_max_per_min = resolve_rate_limit_env(
        "GELYAN_ADMIN_LOGIN_RATE_LIMIT_PER_MIN",
        default_state_cfg.admin_login_max_per_min,
        |k| std::env::var(k).ok(),
    )?;

    let callback_max_per_min = resolve_rate_limit_env(
        "GELYAN_CALLBACK_RATE_LIMIT_PER_MIN",
        default_state_cfg.callback_max_per_min,
        |k| std::env::var(k).ok(),
    )?;

    let account_max_per_min = resolve_rate_limit_env(
        "GELYAN_ACCOUNT_RATE_LIMIT_PER_MIN",
        default_state_cfg.account_max_per_min,
        |k| std::env::var(k).ok(),
    )?;
    let storefront_origins =
        resolve_storefront_origins(std::env::var("GELYAN_STOREFRONT_ORIGINS").ok())?;

    let worker_heartbeat =
        WorkerHeartbeat::configured(worker_enabled, Duration::from_millis(poll_ms));
    let state = AppState::new(
        pool.clone(),
        registry.clone(),
        config_service,
        AppStateConfig {
            demo_mode,
            terms_version,
            terms_admin_managed,
            terms_checkout_closed,
            mediator,
            withdrawal_url,
            trusted_proxies,
            cookie_secure,
            admin_login_max_per_min,
            api_max_per_min,
            callback_max_per_min,
            account_max_per_min,
            storefront_origins,
            ..default_state_cfg
        },
    )
    .with_privacy_db(privacy_pool.clone())
    .with_worker_heartbeat(worker_heartbeat.clone())
    .with_native_withdrawal(native_withdrawal)
    .with_kulamail(kulamail_api)
    .with_catalog_import(catalog_import.clone());

    let stripe_webhook_ext = StripeWebhookExtension::new(stripe.clone());
    let extensions: [&dyn ApiModuleExtension; 1] = [&stripe_webhook_ext];
    let admin_static_dir = resolve_admin_static_dir(|k| std::env::var(k).ok());
    // P1.4i: carriers and payment methods fall back to the values this process started with. They
    // join the price history before the first request is served, or the server does not start:
    // orders would follow values the reference prices ignore (review P14I-055).
    let offer_engine = state.offer_engine().clone();
    offer_engine
        .record_startup_defaults(&pool, STARTUP_DEFAULTS_ATTEMPTS)
        .await?;
    let app = gelyan_api::build_app_router(state, &extensions, admin_static_dir.clone());

    let listener = TcpListener::bind(bind_addr)
        .await
        .map_err(|err| GelyanError::Internal {
            message: format!("failed to bind {bind_addr}: {err}"),
        })?;

    tracing::info!(
        bind_addr = %bind_addr,
        demo_mode,
        cookie_secure,
        worker_enabled,
        admin_static_dir = ?admin_static_dir,
        modules_count = registry.modules().len(),
        "gelyan-server started"
    );

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        shutdown_signal().await;
        let _ = shutdown_tx.send(true);
    });

    let mut http_shutdown_rx = shutdown_rx.clone();
    let http_srv = async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let _ = http_shutdown_rx.wait_for(|v| *v).await;
        })
        .await
        .map_err(|err| GelyanError::Internal {
            message: format!("HTTP server error: {err}"),
        })
    };

    if worker_enabled {
        let kulamail_jobs = Arc::new(KulamailJobHandler::new(kulamail_worker));
        let worker = AsyncWorker::new(pool.clone(), worker_cfg, &registry)
            .with_privacy_db(privacy_pool.clone())
            .with_heartbeat(worker_heartbeat)
            .with_handler(
                JOB_TYPE_STRIPE_EXECUTE_REFUND,
                Arc::new(StripeExecuteRefundHandler::new(
                    pool.clone(),
                    stripe.clone(),
                )),
            )
            .with_handler(
                JOB_TYPE_STRIPE_EXPIRE_SESSION,
                Arc::new(StripeExpireSessionHandler::new(pool.clone(), stripe)),
            )
            .with_handler(
                JOB_TYPE_PAYMENT_EXECUTE_REFUND,
                Arc::new(PaymentExecuteRefundHandler::new(
                    privacy_pool,
                    Arc::clone(&registry),
                )),
            )
            .with_handler(
                JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY,
                Arc::new(PaymentAnomalyAlertHandler::new(pool.clone())),
            )
            .with_handler(
                JOB_TYPE_EMAIL_DELIVER,
                Arc::new(MailJobHandler::new(mail_service)),
            )
            .with_handler(kulamail::JOB_TYPE_KULAMAIL_EVENT, kulamail_jobs.clone())
            .with_handler(kulamail::JOB_TYPE_KULAMAIL_SWEEP, kulamail_jobs);
        let recovered = recover_unsealed_documents(&pool).await?;
        tracing::info!(recovered, "recovered unsealed Factur-X documents");
        // P1.4d: the catalogue import runs on its own queue so a long import never delays
        // mail, payments or search jobs. Its jobs work in time slices under a lease.
        let import_worker = AsyncWorker::new(
            pool.clone(),
            WorkerConfig {
                queue: gelyan_core::catalog_import::CATALOG_IMPORT_QUEUE.to_owned(),
                poll_interval: Duration::from_millis(poll_ms),
                visibility_timeout: Duration::from_secs(2 * 3600),
                run_maintenance: false,
                ..WorkerConfig::default()
            },
            &registry,
        )
        .with_handler(
            gelyan_core::catalog_import::JOB_TYPE_CATALOG_IMPORT_ANALYSE_CHECK,
            Arc::new(
                gelyan_core::catalog_import::runner::CatalogImportJobHandler {
                    runtime: catalog_import.clone(),
                },
            ),
        )
        .with_handler(
            gelyan_core::catalog_import::JOB_TYPE_CATALOG_IMPORT_APPLY,
            Arc::new(
                gelyan_core::catalog_import::runner::CatalogImportJobHandler {
                    runtime: catalog_import.clone(),
                },
            ),
        );
        // P1.4f: full search reindexes have their own queue too: a rebuild that lasts minutes
        // (large catalogue, slow engine) never holds back mail, refunds or product updates.
        let reindex_worker = AsyncWorker::new(
            pool.clone(),
            WorkerConfig {
                queue: gelyan_core::SEARCH_REINDEX_QUEUE.to_owned(),
                poll_interval: Duration::from_millis(poll_ms),
                run_maintenance: false,
                ..WorkerConfig::default()
            },
            &registry,
        );
        let mut purge_shutdown = shutdown_rx.clone();
        let purge_runtime = catalog_import.clone();
        let purge_task = async move {
            let mut tick = tokio::time::interval(Duration::from_secs(3600));
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        if let Err(err) = gelyan_core::catalog_import::service::purge_expired_import_files(
                            &purge_runtime.pool,
                            &purge_runtime.files,
                        )
                        .await
                        {
                            tracing::warn!(error = %err, "catalog import file purge failed");
                        }
                    }
                    _ = purge_shutdown.wait_for(|v| *v) => break,
                }
            }
            Ok::<(), GelyanError>(())
        };
        // P1.4i: the price history of announced cart reductions has its own task and
        // connections, so maintenance never delays a reference price and the reverse.
        let offers_pool = gelyan_core::connect_pool(&database_url, 3).await?;
        let offers_worker = gelyan_core::offers::ProjectionWorker::new(offers_pool, offer_engine);
        let offers_shutdown = shutdown_rx.clone();
        let offers_task = async move {
            offers_worker.run(offers_shutdown).await;
            Ok::<(), GelyanError>(())
        };
        let import_task = import_worker.run(shutdown_rx.clone());
        let reindex_task = reindex_worker.run(shutdown_rx.clone());
        let worker_task = worker.run(shutdown_rx);
        tokio::try_join!(
            http_srv,
            worker_task,
            import_task,
            reindex_task,
            purge_task,
            offers_task
        )?;
    } else {
        http_srv.await?;
    }

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            let _ = sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }

    tracing::info!("shutdown signal received, draining connections and worker");
}

#[cfg(test)]
mod tests {
    /// Review R8: `./var/media/…` and `..` segments cannot slip the import folder into the
    /// public media folder.
    #[test]
    fn import_dir_inside_media_is_detected_after_canonicalisation() {
        let root = std::env::temp_dir().join(format!("gelyan-r8-{}", std::process::id()));
        let media = root.join("media");
        assert!(import_dir_inside_media(&root.join("media/imp"), &root.join("./media")).unwrap());
        assert!(import_dir_inside_media(&root.join("other/../media/imp"), &media).unwrap());
        assert!(!import_dir_inside_media(&root.join("imports"), &media).unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn storefront_origins_are_validated_and_normalised() {
        assert_eq!(
            resolve_storefront_origins(Some(
                " http://LOCALHOST:4200 , https://shop.example/ ".into()
            ))
            .ok(),
            Some(vec![
                "http://localhost:4200".to_owned(),
                "https://shop.example".to_owned()
            ])
        );
        assert_eq!(resolve_storefront_origins(None).ok(), Some(Vec::new()));
        assert!(resolve_storefront_origins(Some("shop.example".into())).is_err());
    }

    use super::*;

    fn code_of(err: GelyanError) -> String {
        match err {
            GelyanError::Validation { code, .. } => code,
            other => panic!("unexpected error {other:?}"),
        }
    }

    #[test]
    fn published_terms_require_their_full_text_outside_demo() {
        let no_env = |_: &str| None;
        let unreadable =
            |_: &str| -> std::io::Result<String> { Err(std::io::ErrorKind::NotFound.into()) };
        assert_eq!(
            code_of(
                resolve_terms_document(false, Some(DEMO_TERMS_VERSION), no_env, unreadable)
                    .expect_err("reserved demo label")
            ),
            "reserved_terms_version"
        );
        // No CGV published: nothing to freeze (orders are closed elsewhere).
        assert_eq!(
            resolve_terms_document(false, None, no_env, unreadable).expect("ok"),
            None
        );
        // A published version without its text refuses to start.
        assert_eq!(
            code_of(
                resolve_terms_document(false, Some("cgv-2027-01"), no_env, unreadable)
                    .expect_err("missing")
            ),
            "missing_terms_file"
        );
        let file = |k: &str| (k == "GELYAN_TERMS_FILE").then(|| "/etc/gelyan/cgv.txt".to_owned());
        assert_eq!(
            code_of(
                resolve_terms_document(false, Some("cgv-2027-01"), file, unreadable)
                    .expect_err("unreadable")
            ),
            "invalid_terms_file"
        );
        assert_eq!(
            code_of(
                resolve_terms_document(false, Some("cgv-2027-01"), file, |_: &str| Ok(
                    "  \n".to_owned()
                ))
                .expect_err("empty")
            ),
            "invalid_terms_file"
        );
        let huge = "a".repeat(MAX_TERMS_FILE_CHARS + 1);
        assert_eq!(
            code_of(
                resolve_terms_document(
                    false,
                    Some("cgv-2027-01"),
                    file,
                    |_: &str| Ok(huge.clone())
                )
                .expect_err("too long")
            ),
            "invalid_terms_file"
        );
        assert_eq!(
            resolve_terms_document(false, Some("cgv-2027-01"), file, |p: &str| {
                assert_eq!(p, "/etc/gelyan/cgv.txt");
                Ok("Conditions générales de vente…".to_owned())
            })
            .expect("ok"),
            Some((
                "cgv-2027-01".to_owned(),
                "Conditions générales de vente…".to_owned()
            ))
        );
    }

    #[test]
    fn live_admin_managed_start_refuses_the_synthetic_demo_terms() {
        assert_eq!(
            code_of(
                gelyan_core::terms::validate_admin_terms_start(Some(DEMO_TERMS_VERSION))
                    .unwrap_err(),
            ),
            "demo_terms_not_valid_live"
        );
        assert_eq!(
            code_of(gelyan_core::terms::validate_admin_terms_start(None).unwrap_err()),
            "missing_terms_version"
        );
        gelyan_core::terms::validate_admin_terms_start(Some("cgv-2027-01"))
            .expect("merchant terms");
    }

    #[test]
    fn demo_mode_freezes_the_built_in_placeholder_terms_only_for_the_demo_version() {
        let no_env = |_: &str| None;
        let unreadable =
            |_: &str| -> std::io::Result<String> { Err(std::io::ErrorKind::NotFound.into()) };
        let (version, text) = resolve_terms_document(
            true,
            Some(DEMO_TERMS_VERSION),
            |_| Some("/merchant.txt".to_owned()),
            unreadable,
        )
        .expect("ok")
        .expect("demo terms");
        assert_eq!(version, DEMO_TERMS_VERSION);
        assert_eq!(text, DEMO_TERMS_TEXT);
        assert_eq!(
            code_of(
                resolve_terms_document(true, Some("cgv-2027-01"), no_env, unreadable)
                    .expect_err("custom version")
            ),
            "missing_terms_file"
        );
    }

    #[test]
    fn non_demo_server_refuses_unconfigured_enabled_bank_transfer() {
        let err = build_bank_transfer_provider(false, |_| None).unwrap_err();
        match err {
            GelyanError::Validation { code, .. } => {
                assert_eq!(code, "invalid_bank_transfer_config");
            }
            other => panic!("expected Validation error, got {other:?}"),
        }
    }

    #[test]
    fn non_demo_server_allows_explicitly_disabled_bank_transfer() {
        let provider = build_bank_transfer_provider(false, |key| match key {
            "GELYAN_BANK_TRANSFER_ENABLED" => Some("false".to_owned()),
            _ => None,
        })
        .expect("disabled bank transfer should pass config validation");
        assert!(!provider.config().enabled);
    }

    #[test]
    fn terms_version_comes_from_env_or_the_demo_placeholder() {
        let none = |_: &str| None;
        assert_eq!(resolve_terms_version(false, none), None);
        assert_eq!(
            resolve_terms_version(true, none).as_deref(),
            Some(DEMO_TERMS_VERSION)
        );
        let set = |k: &str| (k == "GELYAN_TERMS_VERSION").then(|| " cgv-2027-01 ".to_owned());
        assert_eq!(
            resolve_terms_version(true, set).as_deref(),
            Some(DEMO_TERMS_VERSION)
        );
        assert_eq!(
            resolve_terms_version(false, set).as_deref(),
            Some("cgv-2027-01")
        );
    }

    #[test]
    fn demo_mode_provides_synthetic_demo_bank_transfer_defaults() {
        let provider = build_bank_transfer_provider(true, |_| None)
            .expect("demo mode should supply synthetic bank transfer defaults");
        assert!(provider.config().enabled);
        assert_eq!(provider.config().bic, "KPNGFR00XXX");
    }

    #[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
    async fn demo_startup_checks_persisted_ibans_at_every_scope(pool: sqlx::PgPool) {
        validate_demo_bank_transfer_settings(&pool).await.unwrap();
        let demo_iban = BankTransferConfig::demo_defaults().iban;
        sqlx::query(
            "INSERT INTO config_values (scope_type, module_id, path, value_json) \
             VALUES ('global', $1, 'iban', to_jsonb($2::text))",
        )
        .bind(BANK_TRANSFER_CODE)
        .bind(demo_iban)
        .execute(&pool)
        .await
        .unwrap();
        validate_demo_bank_transfer_settings(&pool).await.unwrap();

        sqlx::query(
            "INSERT INTO config_values (scope_type, scope_id, module_id, path, value_json) \
             VALUES ('store', uuidv7(), $1, 'iban', to_jsonb('non-demo fixture'::text))",
        )
        .bind(BANK_TRANSFER_CODE)
        .execute(&pool)
        .await
        .unwrap();
        assert!(matches!(
            validate_demo_bank_transfer_settings(&pool).await,
            Err(GelyanError::Validation { code, .. }) if code == "bank_transfer_non_demo_iban"
        ));
    }

    fn env_of<'a>(
        pairs: &'a [(&'static str, &'static str)],
    ) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn l2_withdrawal_rollout_requires_readiness_or_external_url_and_closes_preproduction() {
        for reason in ["worker", "schema", "store", "SMTP"] {
            let url = resolve_withdrawal_url(env_of(&[(
                "GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL",
                "true",
            )]))
            .unwrap();
            assert_eq!(
                code_of(withdrawal_destination(url, false, Err(reason)).unwrap_err()),
                "missing_withdrawal_function"
            );
            assert_eq!(
                withdrawal_destination(None, true, Err(reason)).unwrap(),
                WithdrawalDestination::NotAnnounced
            );
        }
        let external = resolve_withdrawal_url(env_of(&[(
            "GELYAN_WITHDRAWAL_URL",
            " https://service.example.fr/retrait ",
        )]))
        .unwrap();
        for ready in [Ok(()), Err("worker")] {
            assert_eq!(
                withdrawal_destination(external.clone(), false, ready).unwrap(),
                WithdrawalDestination::External("https://service.example.fr/retrait".into())
            );
        }
        assert_eq!(
            withdrawal_destination(None, false, Ok(())).unwrap(),
            WithdrawalDestination::Native
        );
    }

    #[test]
    fn l1_merchant_mediator_is_required_and_frozen_into_the_terms() {
        let settings = [
            ("GELYAN_MEDIATOR_NAME", "Médiation Test"),
            ("GELYAN_MEDIATOR_CONTACT", "1 rue Exemple, Paris"),
            ("GELYAN_MEDIATOR_URL", "https://mediation.example.org"),
        ];
        for i in 0..3 {
            let mut missing = settings;
            missing[i].1 = " ";
            assert!(mediator(false, env_of(&missing)).is_err());
        }
        let mut bad = settings;
        bad[2].1 = "javascript:alert(1)";
        assert!(mediator(false, env_of(&bad)).is_err());
        let published = published_terms("CGV", &mediator(false, env_of(&settings)).unwrap());
        for (_, value) in settings {
            assert!(published.contains(value));
        }
        assert!(
            mediator(true, env_of(&settings))
                .unwrap()
                .name
                .contains("fictif")
        );
    }

    #[test]
    fn withdrawal_url_is_validated_strictly_in_every_mode() {
        for bad in [
            "http://boutique.example.fr/retractation",
            "HTTPS://boutique.example.fr",
            "javascript:alert(1)",
            "//boutique.example.fr",
            "https://",
            "https:///retractation",
            "https://user:pass@boutique.example.fr/retractation",
            "https://boutique.example.fr@evil.example/",
            "https://boutique.example.fr/a b",
            "https://boutique.example.fr/\tretractation",
            "https://boutique.example.fr/\u{7}",
            "https://boutique.example.fr\\@evil.example",
            "https://boutique.example.fr/\"onclick",
            "https://boutique..example.fr",
            "https://-boutique.example.fr",
            "https://boutique.example.fr:0",
            "https://boutique.example.fr:99999",
            "https://boutique.example.fr:/",
        ] {
            {
                let err = resolve_withdrawal_url(|k| {
                    (k == "GELYAN_WITHDRAWAL_URL").then(|| bad.to_owned())
                })
                .unwrap_err();
                assert!(
                    matches!(&err, GelyanError::Validation { code, .. } if code == "invalid_withdrawal_url"),
                    "{bad:?} must be rejected, got {err:?}"
                );
            }
        }
        // A configured URL wins over the opt-in, and is still validated.
        let err = resolve_withdrawal_url(env_of(&[
            ("GELYAN_WITHDRAWAL_URL", "http://boutique.example.fr"),
            ("GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL", "true"),
        ]))
        .unwrap_err();
        assert!(
            matches!(err, GelyanError::Validation { code, .. } if code == "invalid_withdrawal_url")
        );
    }

    #[test]
    fn non_demo_server_requires_valid_master_key() {
        let err = load_master_key(false, |_| None).unwrap_err();
        assert!(
            matches!(err, GelyanError::Validation { code, .. } if code == "missing_master_key")
        );

        let valid_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert!(load_master_key(false, |_| Some(valid_hex.to_owned())).is_ok());

        // Demo mode falls back to ephemeral key cleanly
        assert!(load_master_key(true, |_| None).is_ok());
    }

    #[test]
    fn demo_mode_refuses_live_stripe_keys_at_startup() {
        let err = build_stripe_provider(true, |key| match key {
            "STRIPE_ENABLED" => Some("true".to_owned()),
            "STRIPE_SECRET_KEY" => Some("sk_live_not_allowed".to_owned()),
            "STRIPE_WEBHOOK_SECRET" => Some("whsec_test_123".to_owned()),
            _ => None,
        })
        .unwrap_err();
        assert!(matches!(
            err,
            GelyanError::Validation { code, .. } if code == "stripe_live_key_in_demo_mode"
        ));
    }

    #[test]
    fn stripe_defaults_disabled_when_env_unset() {
        let provider = build_stripe_provider(false, |_| None)
            .expect("unset Stripe env vars should cleanly stay disabled");
        assert!(!provider.config().enabled);
    }

    #[test]
    fn cookie_secure_defaults_true_outside_demo_mode_and_honors_explicit_override() {
        let unset = |_: &str| None;
        // Production (non-demo): Secure by default even when bound to loopback behind nginx/Caddy.
        assert!(resolve_cookie_secure(false, unset));
        // Demo mode: local HTTP dev works without TLS unless overridden.
        assert!(!resolve_cookie_secure(true, unset));

        let explicit_false = |k: &str| (k == "GELYAN_COOKIE_SECURE").then(|| "false".to_owned());
        assert!(!resolve_cookie_secure(false, explicit_false));

        let explicit_true = |k: &str| (k == "GELYAN_COOKIE_SECURE").then(|| "true".to_owned());
        assert!(resolve_cookie_secure(true, explicit_true));
    }

    #[test]
    fn rate_limit_env_defaults_and_validates_positive_integers() {
        let unset = |_: &str| None;
        assert_eq!(
            resolve_rate_limit_env("GELYAN_API_RATE_LIMIT_PER_MIN", 300, unset).unwrap(),
            300
        );

        let blank = |_: &str| Some("   ".to_owned());
        assert_eq!(
            resolve_rate_limit_env("GELYAN_API_RATE_LIMIT_PER_MIN", 300, blank).unwrap(),
            300
        );

        let override_val =
            |k: &str| (k == "GELYAN_API_RATE_LIMIT_PER_MIN").then(|| "5000".to_owned());
        assert_eq!(
            resolve_rate_limit_env("GELYAN_API_RATE_LIMIT_PER_MIN", 300, override_val).unwrap(),
            5000
        );

        for invalid in ["0", "-5", "abc"] {
            let err = resolve_rate_limit_env("GELYAN_API_RATE_LIMIT_PER_MIN", 300, |_| {
                Some(invalid.to_owned())
            })
            .unwrap_err();
            assert!(
                matches!(err, GelyanError::Validation { code, .. } if code == "invalid_rate_limit"),
                "expected invalid_rate_limit for '{invalid}'"
            );
        }
    }

    #[test]
    fn every_first_party_config_section_ships_fr_fr_labels_and_category() {
        let registry = first_party_builder(
            Arc::new(BankTransferProvider::demo()),
            Arc::new(StripePaymentProvider::new(StripeConfig::disabled(true)).expect("stripe")),
            Arc::new(StandardShippingCarrier::with_defaults()),
            Arc::new(MondialRelayCarrier::with_defaults().expect("mondial relay")),
            Arc::new(ChronopostCarrier::with_defaults().expect("chronopost")),
            Arc::new(MeilisearchEngine::new(MeilisearchConfig {
                base_url: "http://127.0.0.1:7700".to_owned(),
                api_key: None,
            })),
        )
        .build()
        .expect("first-party registry");
        let mut schemas = gelyan_core::core_config_sections_with_metadata();
        schemas.extend_from_slice(registry.config_sections_with_metadata());

        assert!(
            schemas.len() >= 6,
            "expected at least 6 first-party sections, got {}",
            schemas.len()
        );
        for section in &schemas {
            section.validate().unwrap_or_else(|e| {
                panic!(
                    "invalid section {}.{}: {e}",
                    section.module_id, section.section_id
                )
            });
            section
                .assert_has_locale("fr-FR")
                .unwrap_or_else(|e| panic!("{e}"));
            assert_ne!(
                section.category,
                gelyan_types::ConfigSectionCategory::Extensions,
                "first-party section '{}.{}' must declare an explicit non-extensions category",
                section.module_id,
                section.section_id
            );
        }
    }

    /// P14H-012/P14H-013: inspect the startup policy without any network or database.
    /// Demo without mock is synthetic; preproduction without mock disables label operations; a
    /// live production server needs an explicit production API2 environment, never the sandbox
    /// default.
    #[test]
    fn label_environment_matrix_never_runs_real_operations_by_default() {
        use CarrierLabelMode::{Disabled, Live, Mock, Synthetic};
        use LabelRuntimeMode::{Demo, Preproduction, Production};

        for environment in [Api2Environment::Sandbox, Api2Environment::Production] {
            assert_eq!(mondial_relay_label_mode(Demo, true, environment), Mock);
            assert_eq!(
                mondial_relay_label_mode(Preproduction, true, environment),
                Mock
            );
            assert_eq!(
                mondial_relay_label_mode(Demo, false, environment),
                Synthetic
            );
            assert_eq!(
                mondial_relay_label_mode(Preproduction, false, environment),
                Disabled
            );
        }
        assert_eq!(
            mondial_relay_label_mode(Production, false, Api2Environment::Production),
            Live
        );
        assert_eq!(
            mondial_relay_label_mode(Production, false, Api2Environment::Sandbox),
            Disabled
        );

        assert_eq!(chronopost_label_mode(Demo, true), Mock);
        assert_eq!(chronopost_label_mode(Preproduction, true), Mock);
        assert_eq!(chronopost_label_mode(Demo, false), Synthetic);
        assert_eq!(chronopost_label_mode(Preproduction, false), Disabled);
        assert_eq!(chronopost_label_mode(Production, false), Live);
        // A production test origin is refused earlier by `carrier_test_origin`; the policy still
        // never classifies it as Live.
        assert_eq!(chronopost_label_mode(Production, true), Mock);

        assert_eq!(LabelRuntimeMode::from_flags(true, true), Demo);
        assert_eq!(LabelRuntimeMode::from_flags(false, true), Preproduction);
        assert_eq!(LabelRuntimeMode::from_flags(false, false), Production);
    }

    /// P14H-019: the server keeps the significant bytes of the API2 CustomerId and password. A
    /// padded eight-character id (`BDTEST  `) is valid, and leading/trailing password spaces are
    /// significant; only a whitespace-only value counts as absent.
    #[test]
    fn api2_label_environment_preserves_significant_padding() {
        let get = |name: &str| match name {
            "GELYAN_MONDIAL_RELAY_API2_LOGIN" => Some("  test-api2@gelyan.local  ".to_owned()),
            "GELYAN_MONDIAL_RELAY_API2_PASSWORD" => Some("  test-api2-password  ".to_owned()),
            "GELYAN_MONDIAL_RELAY_API2_CUSTOMER_ID" => Some("BDTEST  ".to_owned()),
            _ => None,
        };
        let loaded = load_mondial_relay_api2_env(get);
        assert_eq!(loaded.login.as_deref(), Some("test-api2@gelyan.local"));
        assert_eq!(
            loaded.password.as_deref(),
            Some("  test-api2-password  "),
            "password bytes must survive loading"
        );
        assert_eq!(
            loaded.customer_id.as_deref(),
            Some("BDTEST  "),
            "CustomerId padding must survive loading"
        );
        assert!(loaded.any());
        assert!(
            gelyan_shipping_mondial_relay::is_valid_api2_customer_id(
                loaded.customer_id.as_deref().unwrap_or_default()
            ),
            "the padded id accepted by the carrier validator must not be trimmed away"
        );

        let blank = load_mondial_relay_api2_env(|_| Some("   ".to_owned()));
        assert!(blank.login.is_none());
        assert!(blank.password.is_none());
        assert!(blank.customer_id.is_none());
        assert!(!blank.any());
        assert_eq!(
            preserved_nonblank(Some("  x  ".to_owned())).as_deref(),
            Some("  x  ")
        );
    }
}
