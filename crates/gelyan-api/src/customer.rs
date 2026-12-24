//! P1.4a storefront customer accounts and guest order tracking (`/api/store/v1/customer/*`,
//! `/api/store/v1/order-tracking/*`). Spec: `docs/specs/customer-accounts-and-order-tracking.md`.
//!
//! - The session cookie is `__Host-gelyan_customer` (`HttpOnly`, `Secure`, `SameSite=Lax`,
//!   `Path=/`, no `Max-Age`); only its SHA-256 is stored.
//! - Every state-changing request must carry an `Origin` of a configured storefront.
//! - Every response is `Cache-Control: no-store, private` and sends no referrer.
//! - Credentials (password, token, cookie, address) are never logged: the trace layer logs the
//!   path only, and these handlers never put a body field in an error message.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{ConnectInfo, FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use gelyan_core::accounts::addresses::{DefaultFlags, SavedAddress};
use gelyan_core::accounts::area::{CustomerOrderDetail, CustomerOrderSummary, ORDERS_PAGE_SIZE};
use gelyan_core::accounts::cart_merge::{CartAdjustment, guest_cart_store, merge_at_sign_in};
use gelyan_core::accounts::lifecycle::{
    CustomerProfile, ProfilePatch, RegistrationInput, SignedIn,
};
use gelyan_core::accounts::sessions::{ClientInfo, CustomerSession};
use gelyan_core::accounts::{AccountError, StoreScope, resolve_store_scope};
use gelyan_ext::AccountingDocumentKind;
use gelyan_types::order::Address;
use gelyan_types::{GelyanError, ProblemDetails};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::security::{OptionalPeerAddr, client_ip_from_request};
use crate::storefront::CART_TOKEN_HEADER;
use crate::{ApiError, AppState};

/// Customer session cookie (spec §3).
pub const CUSTOMER_SESSION_COOKIE: &str = "__Host-gelyan_customer";

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// RFC 9457 mapping of the account errors (spec §9).
pub(crate) fn account_problem(err: AccountError, instance: &str) -> ApiError {
    let problem = match err {
        AccountError::InvalidCredentials => {
            ProblemDetails::new("invalid_credentials", "Unauthorized", 401)
                .with_detail("the email address or the password is incorrect")
        }
        AccountError::EmailNotVerified => {
            ProblemDetails::new("email_not_verified", "Forbidden", 403)
                .with_detail("the email address of this account is not verified yet")
        }
        AccountError::TooManyAttempts { retry_after_secs } => {
            ProblemDetails::new("too_many_attempts", "Too Many Requests", 429)
                .with_detail("too many attempts; wait before trying again")
                .with_extension("retry_after_seconds", serde_json::json!(retry_after_secs))
        }
        AccountError::PasswordPolicy(rules) => {
            ProblemDetails::new("password_policy_violation", "Validation Failed", 422)
                .with_detail("the password does not meet the password policy")
                .with_extension(
                    "rules",
                    serde_json::json!(rules.iter().map(|r| r.as_str()).collect::<Vec<_>>()),
                )
        }
        AccountError::TokenInvalid => ProblemDetails::new("token_invalid", "Bad Request", 400)
            .with_detail("this link is invalid, already used or expired"),
        AccountError::EmailChangeConflict => {
            ProblemDetails::new("email_change_conflict", "Conflict", 409)
                .with_detail("the new email address is already used by another account")
        }
        AccountError::AddressLimitReached => {
            ProblemDetails::new("address_limit_reached", "Validation Failed", 422)
                .with_detail("an account holds at most 20 addresses")
        }
        AccountError::TrackingLinkInvalid => {
            ProblemDetails::new("tracking_link_invalid", "Not Found", 404)
                .with_detail("this tracking link is invalid or expired")
        }
        AccountError::SessionRequired => {
            ProblemDetails::new("authentication_required", "Unauthorized", 401)
                .with_detail("sign in to your customer account")
        }
        AccountError::NotFound => ProblemDetails::new("not_found", "Resource Not Found", 404)
            .with_detail("the requested resource was not found"),
        AccountError::PdfNotReady => ProblemDetails::new("pdf_not_ready", "Conflict", 409)
            .with_detail("the document is still being sealed; retry shortly"),
        AccountError::Validation { code, fields } => {
            return ApiError::from(GelyanError::Validation {
                code: code.to_owned(),
                message: "account payload validation failed".to_owned(),
                fields,
            })
            .with_instance(instance);
        }
        AccountError::Internal(err) => return ApiError::from(err).with_instance(instance),
    };
    ApiError::from_problem(problem).with_instance(instance)
}

fn origin_problem(instance: &str) -> Response {
    ApiError::from_problem(
        ProblemDetails::new("origin_not_allowed", "Forbidden", 403)
            .with_detail("the request origin is not an allowed storefront origin"),
    )
    .with_instance(instance)
    .into_response()
}

// ---------------------------------------------------------------------------
// Middleware
// ---------------------------------------------------------------------------

/// `scheme://host[:port]` of an absolute URL, lower-cased (`None` when not http(s)).
#[must_use]
pub fn origin_of(url: &str) -> Option<String> {
    let uri: axum::http::Uri = url.trim().parse().ok()?;
    let scheme = uri.scheme_str()?.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") {
        return None;
    }
    let authority = uri.authority()?;
    if authority.as_str().contains('@') {
        return None;
    }
    let host = authority.host().to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let default_port = if scheme == "https" { 443 } else { 80 };
    Some(match authority.port_u16() {
        Some(port) if port != default_port => format!("{scheme}://{host}:{port}"),
        _ => format!("{scheme}://{host}"),
    })
}

/// Allowed storefront origins: the configured list, else the active stores' `base_url`.
async fn origin_allowed(state: &AppState, origin: &str) -> bool {
    let Some(origin) = origin_of(origin) else {
        return false;
    };
    if !state.storefront_origins.is_empty() {
        return state.storefront_origins.contains(&origin);
    }
    let bases: Vec<String> = sqlx::query_scalar("SELECT base_url FROM stores WHERE is_active")
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
    bases
        .iter()
        .filter_map(|b| origin_of(b))
        .any(|o| o == origin)
}

/// CSRF defence in depth (spec §3): a state-changing request must come from a storefront page.
pub async fn require_storefront_origin(
    State(state): State<AppState>,
    request: Request<Body>,
    next: Next,
) -> Response {
    if matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    ) {
        return next.run(request).await;
    }
    let path = request.uri().path().to_owned();
    let origin = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    match origin {
        Some(origin) if origin_allowed(&state, &origin).await => next.run(request).await,
        _ => origin_problem(&path),
    }
}

/// Customer data is never stored by a cache and never leaks a referrer.
pub async fn customer_response_headers(request: Request<Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, private"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

/// Per-IP limit of the public account endpoints, answered like the account throttle
/// (`429 too_many_attempts`), so it says nothing about any address.
pub async fn rate_limit_accounts(
    State(state): State<AppState>,
    request: Request<Body>,
    next: Next,
) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| *addr);
    let ip = client_ip_from_request(peer, request.headers(), &state.trusted_proxies)
        .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    if let Err(retry_after_secs) = state.account_limiter.check(ip) {
        let path = request.uri().path().to_owned();
        return account_problem(AccountError::TooManyAttempts { retry_after_secs }, &path)
            .into_response();
    }
    next.run(request).await
}

/// An account's cart is only used with that account's session (spec §4): a cart token copied
/// from a signed-in browser is useless elsewhere.
pub async fn guard_account_cart(
    State(state): State<AppState>,
    request: Request<Body>,
    next: Next,
) -> Response {
    let token = request
        .headers()
        .get(CART_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if let Some(token) = token {
        let path = request.uri().path().to_owned();
        match gelyan_core::accounts::cart_merge::cart_owner(&state.db, &token).await {
            Ok(None) => {}
            Ok(Some(owner)) => {
                let session = session_from_headers(&state, request.headers()).await;
                if !matches!(session, Ok(Some(s)) if s.customer_id == owner) {
                    return ApiError::from(GelyanError::NotFound {
                        resource: "cart".to_owned(),
                    })
                    .with_instance(path)
                    .into_response();
                }
            }
            Err(err) => return ApiError::from(err).with_instance(path).into_response(),
        }
    }
    next.run(request).await
}

// ---------------------------------------------------------------------------
// Session extraction and cookies
// ---------------------------------------------------------------------------

/// Raw value of the customer cookie.
#[must_use]
pub fn customer_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == CUSTOMER_SESSION_COOKIE)
        .map(|(_, value)| value.trim().to_owned())
        .filter(|v| !v.is_empty() && v.len() <= 128)
}

async fn session_from_headers(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<CustomerSession>, AccountError> {
    match customer_cookie(headers) {
        Some(token) => state.accounts.verify_session(&token).await,
        None => Ok(None),
    }
}

/// A valid customer session (`401 authentication_required` otherwise).
#[derive(Debug, Clone)]
pub struct AuthenticatedCustomer(pub CustomerSession);

impl FromRequestParts<AppState> for AuthenticatedCustomer {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let instance = parts.uri.path().to_owned();
        match session_from_headers(state, &parts.headers).await {
            Ok(Some(session)) => Ok(Self(session)),
            Ok(None) => Err(account_problem(AccountError::SessionRequired, &instance)),
            Err(err) => Err(account_problem(err, &instance)),
        }
    }
}

/// The customer session, if any (checkout).
#[derive(Debug, Clone)]
pub struct OptionalCustomer(pub Option<CustomerSession>);

impl FromRequestParts<AppState> for OptionalCustomer {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let instance = parts.uri.path().to_owned();
        session_from_headers(state, &parts.headers)
            .await
            .map(Self)
            .map_err(|err| account_problem(err, &instance))
    }
}

fn session_cookie(token: &str) -> Result<HeaderValue, ApiError> {
    HeaderValue::from_str(&format!(
        "{CUSTOMER_SESSION_COOKIE}={token}; Path=/; HttpOnly; Secure; SameSite=Lax"
    ))
    .map_err(|_| {
        ApiError::from(GelyanError::Internal {
            message: "invalid customer session cookie".to_owned(),
        })
    })
}

fn clear_cookie() -> HeaderValue {
    HeaderValue::from_static(
        "__Host-gelyan_customer=; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=0",
    )
}

fn client_info(state: &AppState, peer: Option<SocketAddr>, headers: &HeaderMap) -> ClientInfo {
    ClientInfo {
        ip: client_ip_from_request(peer, headers, &state.trusted_proxies),
        user_agent: headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned),
    }
}

async fn scope(
    state: &AppState,
    store: Option<&str>,
    instance: &str,
) -> Result<StoreScope, ApiError> {
    resolve_store_scope(&state.db, store)
        .await
        .map_err(|err| account_problem(err, instance))
}

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, IntoParams)]
pub struct CustomerStoreQuery {
    /// Optional store code (defaults to the active default store).
    pub store: Option<String>,
}

/// Registration (spec §3: no gender, birth date or title).
#[derive(Debug, Deserialize, ToSchema)]
pub struct RegistrationRequestDto {
    pub email: String,
    #[schema(format = Password)]
    pub password: String,
    pub first_name: String,
    pub last_name: String,
    #[serde(default)]
    pub company_name: Option<String>,
    /// 9 digits with a valid Luhn key.
    #[serde(default)]
    pub siren: Option<String>,
    /// Intra-community VAT number (format checked only).
    #[serde(default)]
    pub vat_number: Option<String>,
    /// Order confirmation offer: the order to attach once the address is verified.
    #[serde(default)]
    pub order_id: Option<Uuid>,
    /// Checkout token of that order, held by the confirmation page.
    #[serde(default)]
    pub order_token: Option<String>,
}

/// Generic acknowledgement (always the same, whatever the address).
#[derive(Debug, Serialize, ToSchema)]
pub struct AccountAcknowledgementDto {
    /// `accepted`.
    pub status: String,
}

fn accepted() -> Response {
    (
        StatusCode::ACCEPTED,
        Json(AccountAcknowledgementDto {
            status: "accepted".to_owned(),
        }),
    )
        .into_response()
}

/// Address or email-change confirmation: the link credential and the account password (spec §11:
/// a link alone never signs anyone into an account whose password they did not choose).
#[derive(Debug, Deserialize, ToSchema)]
pub struct AccountLinkConfirmationDto {
    pub token: String,
    pub password: String,
}

/// An address-only request (resend, reset).
#[derive(Debug, Deserialize, ToSchema)]
pub struct AccountEmailDto {
    pub email: String,
}

/// Sign-in.
#[derive(Debug, Deserialize, ToSchema)]
pub struct LoginRequestDto {
    pub email: String,
    #[schema(format = Password)]
    pub password: String,
}

/// Reset confirmation.
#[derive(Debug, Deserialize, ToSchema)]
pub struct PasswordResetConfirmDto {
    pub token: String,
    #[schema(format = Password)]
    pub new_password: String,
}

/// Password change.
#[derive(Debug, Deserialize, ToSchema)]
pub struct PasswordChangeDto {
    #[schema(format = Password)]
    pub current_password: String,
    #[schema(format = Password)]
    pub new_password: String,
}

/// Email change request.
#[derive(Debug, Deserialize, ToSchema)]
pub struct EmailChangeDto {
    #[schema(format = Password)]
    pub current_password: String,
    pub new_email: String,
}

/// Customer profile.
#[derive(Debug, Serialize, ToSchema)]
pub struct CustomerProfileDto {
    pub id: Uuid,
    pub email: String,
    pub first_name: String,
    pub last_name: String,
    pub phone: Option<String>,
    pub company_name: Option<String>,
    pub siren: Option<String>,
    pub vat_number: Option<String>,
    #[schema(format = DateTime)]
    pub created_at: String,
    /// An email change waits for confirmation.
    pub email_change_pending: bool,
}

impl From<CustomerProfile> for CustomerProfileDto {
    fn from(p: CustomerProfile) -> Self {
        Self {
            id: p.id,
            email: p.email,
            first_name: p.first_name,
            last_name: p.last_name,
            phone: p.phone,
            company_name: p.company_name,
            siren: p.siren,
            vat_number: p.vat_number,
            created_at: rfc3339(p.created_at),
            email_change_pending: p.email_change_pending,
        }
    }
}

fn rfc3339(t: time::OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// Profile update (`""` clears an optional field).
#[derive(Debug, Deserialize, ToSchema)]
pub struct ProfilePatchDto {
    #[serde(default)]
    pub first_name: Option<String>,
    #[serde(default)]
    pub last_name: Option<String>,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub company_name: Option<String>,
    #[serde(default)]
    pub siren: Option<String>,
    #[serde(default)]
    pub vat_number: Option<String>,
}

/// Typed cart change made at sign-in.
#[derive(Debug, Serialize, ToSchema)]
pub struct CartAdjustmentDto {
    /// `quantity_reduced`, `item_removed_unavailable`, `price_changed`, `coupon_removed`,
    /// `shipping_method_reset`.
    pub kind: String,
    pub product_id: Option<Uuid>,
    pub product_name: Option<String>,
    pub previous_qty: Option<String>,
    pub new_qty: Option<String>,
}

impl From<CartAdjustment> for CartAdjustmentDto {
    fn from(a: CartAdjustment) -> Self {
        Self {
            kind: serde_json::to_value(a.kind)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default(),
            product_id: a.product_id,
            product_name: a.product_name,
            previous_qty: a.previous_qty,
            new_qty: a.new_qty,
        }
    }
}

/// Result of a sign-in (login, verification, reset, email change).
#[derive(Debug, Serialize, ToSchema)]
pub struct SignedInDto {
    pub customer: CustomerProfileDto,
    /// New `X-Cart-Token` of the account's cart in this store (omitted when it has none).
    pub cart_token: Option<String>,
    pub cart_adjustments: Vec<CartAdjustmentDto>,
}

/// Address book entry.
#[derive(Debug, Serialize, ToSchema)]
pub struct SavedAddressDto {
    pub id: Uuid,
    pub address: Address,
    pub is_default_billing: bool,
    pub is_default_shipping: bool,
}

impl From<SavedAddress> for SavedAddressDto {
    fn from(a: SavedAddress) -> Self {
        Self {
            id: a.id,
            address: a.address,
            is_default_billing: a.is_default_billing,
            is_default_shipping: a.is_default_shipping,
        }
    }
}

/// Address create or update.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SavedAddressInputDto {
    pub address: Address,
    #[serde(default)]
    pub is_default_billing: bool,
    #[serde(default)]
    pub is_default_shipping: bool,
}

/// Default switch.
#[derive(Debug, Deserialize, ToSchema)]
pub struct AddressDefaultDto {
    #[serde(default)]
    pub billing: bool,
    #[serde(default)]
    pub shipping: bool,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct OrdersPageQuery {
    /// 1-based page.
    pub page: Option<i64>,
}

/// One order of « Mes commandes ».
#[derive(Debug, Serialize, ToSchema)]
pub struct CustomerOrderSummaryDto {
    pub id: Uuid,
    pub order_number: String,
    #[schema(format = DateTime)]
    pub created_at: String,
    pub order_status: String,
    pub payment_status: String,
    pub fulfillment_status: String,
    pub grand_total_display: String,
}

impl From<CustomerOrderSummary> for CustomerOrderSummaryDto {
    fn from(o: CustomerOrderSummary) -> Self {
        Self {
            id: o.id,
            order_number: o.order_number,
            created_at: rfc3339(o.created_at),
            order_status: o.order_status,
            payment_status: o.payment_status,
            fulfillment_status: o.fulfillment_status,
            grand_total_display: o.grand_total_display,
        }
    }
}

/// Paginated orders.
#[derive(Debug, Serialize, ToSchema)]
pub struct CustomerOrdersPageDto {
    pub orders: Vec<CustomerOrderSummaryDto>,
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
}

/// A frozen variant option (`Couleur : Bleu`).
#[derive(Debug, Serialize, ToSchema)]
pub struct CustomerLineOptionDto {
    pub label: String,
    pub value: String,
}

/// One order line.
#[derive(Debug, Serialize, ToSchema)]
pub struct CustomerOrderLineDto {
    pub product_name: String,
    pub sku: String,
    pub qty: String,
    pub options: Vec<CustomerLineOptionDto>,
    pub unit_price_incl_tax_display: String,
    pub row_total_incl_tax_display: String,
    /// Announced reductions frozen on this line, with the 30-day prior price they start from, in
    /// the order they applied. Empty for any other line.
    pub cart_reductions: Vec<crate::promotions_dto::CartReductionDto>,
    /// Photo frozen with the line; absent once the merchant deleted it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
}

/// One tracking number (`tracking_url` only when it is `https`).
#[derive(Debug, Serialize, ToSchema)]
pub struct CustomerTrackDto {
    pub carrier_code: String,
    pub tracking_number: String,
    pub tracking_url: Option<String>,
}

/// A shipment.
#[derive(Debug, Serialize, ToSchema)]
pub struct CustomerShipmentDto {
    pub shipment_number: String,
    pub status: String,
    pub carrier_code: String,
    #[schema(format = DateTime)]
    pub shipped_at: Option<String>,
    #[schema(format = DateTime)]
    pub delivered_at: Option<String>,
    pub tracks: Vec<CustomerTrackDto>,
}

/// A sealed invoice or credit note.
#[derive(Debug, Serialize, ToSchema)]
pub struct CustomerDocumentDto {
    pub id: Uuid,
    /// `invoice` or `credit_memo`.
    pub kind: String,
    pub number: String,
    #[schema(format = DateTime)]
    pub issued_at: String,
    pub grand_total_display: String,
    /// The PDF is sealed and can be downloaded.
    pub is_ready: bool,
}

/// Order detail shared by the customer area and guest tracking. Statuses are codes for the
/// storefront's shared label map; money is pre-rendered; addresses are display lines.
#[derive(Debug, Serialize, ToSchema)]
pub struct CustomerPickupPointDto {
    pub name: String,
    pub street_lines: Vec<String>,
    pub postcode: String,
    pub city: String,
    pub country_code: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CustomerOrderDetailDto {
    pub id: Uuid,
    pub order_number: String,
    #[schema(format = DateTime)]
    pub created_at: String,
    pub order_status: String,
    pub payment_status: String,
    pub fulfillment_status: String,
    pub payment_provider_code: Option<String>,
    pub shipping_description: Option<String>,
    pub shipping_address_lines: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pickup_point: Option<CustomerPickupPointDto>,
    pub billing_address_lines: Vec<String>,
    pub items: Vec<CustomerOrderLineDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coupon_code: Option<String>,
    pub applied_rules: Vec<crate::promotions_dto::AppliedRuleDto>,
    pub subtotal_incl_tax_display: String,
    pub shipping_incl_tax_display: String,
    pub discount_amount_display: String,
    pub tax_amount_display: String,
    pub grand_total_display: String,
    pub shipments: Vec<CustomerShipmentDto>,
    pub documents: Vec<CustomerDocumentDto>,
}

fn detail_dto(d: CustomerOrderDetail) -> CustomerOrderDetailDto {
    CustomerOrderDetailDto {
        id: d.id,
        order_number: d.order_number,
        created_at: rfc3339(d.created_at),
        order_status: d.order_status,
        payment_status: d.payment_status,
        fulfillment_status: d.fulfillment_status,
        payment_provider_code: d.payment_provider_code,
        shipping_description: d.shipping_description,
        shipping_address_lines: d.shipping_address.map(|a| a.lines),
        pickup_point: d.pickup_point.map(|p| CustomerPickupPointDto {
            name: p.name,
            street_lines: p.street_lines,
            postcode: p.postcode,
            city: p.city,
            country_code: p.country_code,
        }),
        billing_address_lines: d.billing_address.lines,
        items: d
            .items
            .into_iter()
            .map(|l| CustomerOrderLineDto {
                product_name: l.product_name,
                sku: l.sku,
                qty: l.qty,
                options: l
                    .options
                    .into_iter()
                    .map(|o| CustomerLineOptionDto {
                        label: o.label,
                        value: o.value,
                    })
                    .collect(),
                unit_price_incl_tax_display: l.unit_price_incl_tax_display,
                row_total_incl_tax_display: l.row_total_incl_tax_display,
                cart_reductions: l.cart_reductions.into_iter().map(Into::into).collect(),
                image_url: l.image_url,
            })
            .collect(),
        coupon_code: d.coupon_code,
        applied_rules: d.applied_rules.into_iter().map(Into::into).collect(),
        subtotal_incl_tax_display: d.subtotal_incl_tax_display,
        shipping_incl_tax_display: d.shipping_incl_tax_display,
        discount_amount_display: d.discount_amount_display,
        tax_amount_display: d.tax_amount_display,
        grand_total_display: d.grand_total_display,
        shipments: d
            .shipments
            .into_iter()
            .map(|s| CustomerShipmentDto {
                shipment_number: s.shipment_number,
                status: s.status,
                carrier_code: s.carrier_code,
                shipped_at: s.shipped_at.map(rfc3339),
                delivered_at: s.delivered_at.map(rfc3339),
                tracks: s
                    .tracks
                    .into_iter()
                    .map(|t| CustomerTrackDto {
                        carrier_code: t.carrier_code,
                        tracking_number: t.tracking_number,
                        tracking_url: t.tracking_url,
                    })
                    .collect(),
            })
            .collect(),
        documents: d
            .documents
            .into_iter()
            .map(|doc| CustomerDocumentDto {
                id: doc.id,
                kind: doc.kind,
                number: doc.number,
                issued_at: rfc3339(doc.issued_at),
                grand_total_display: doc.grand_total_display,
                is_ready: doc.is_ready,
            })
            .collect(),
    }
}

/// Tracking lookup.
#[derive(Debug, Deserialize, ToSchema)]
pub struct TrackingLookupDto {
    pub token: String,
}

/// Tracking document download.
#[derive(Debug, Deserialize, ToSchema)]
pub struct TrackingDocumentDto {
    pub token: String,
    /// `invoice` or `credit_memo`.
    pub kind: String,
}

/// New tracking link request.
#[derive(Debug, Deserialize, ToSchema)]
pub struct TrackingLinkRequestDto {
    pub order_number: String,
    pub email: String,
}

// ---------------------------------------------------------------------------
// Handlers: lifecycle
// ---------------------------------------------------------------------------

async fn signed_in_response(
    state: &AppState,
    scope: &StoreScope,
    signed: SignedIn,
    headers: &HeaderMap,
    instance: &str,
) -> Result<Response, ApiError> {
    let guest = headers.get(CART_TOKEN_HEADER).and_then(|v| v.to_str().ok());
    state.catch_up_cart(guest, None).await;
    let merge = merge_at_sign_in(
        &state.db,
        signed.customer_id,
        scope.store_id,
        guest,
        state.registry.cart_hooks(),
    )
    .await;
    let (cart_token, adjustments) = match merge {
        Ok(outcome) => (outcome.cart_token, outcome.adjustments),
        // The session is open: a merge failure must not lose it; the cart stays as it was.
        Err(err) => {
            tracing::warn!(error = %err, "cart merge at sign-in failed");
            (None, Vec::new())
        }
    };
    let profile = state
        .accounts
        .profile(signed.customer_id)
        .await
        .map_err(|e| account_problem(e, instance))?;
    let mut response = Json(SignedInDto {
        customer: profile.into(),
        cart_token,
        cart_adjustments: adjustments.into_iter().map(Into::into).collect(),
    })
    .into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, session_cookie(signed.token.expose())?);
    Ok(response)
}

/// Create an account (always `202`, whatever the address).
#[utoipa::path(
    post, path = "/api/store/v1/customer/registrations", operation_id = "registerCustomer", tag = "customer",
    params(CustomerStoreQuery),
    request_body = RegistrationRequestDto,
    responses(
        (status = 202, description = "If the address is new, a verification link was sent; otherwise the holder was told", body = AccountAcknowledgementDto),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid field or urn:gelyan:error:password_policy_violation", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "urn:gelyan:error:too_many_attempts", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_registration(
    State(state): State<AppState>,
    Query(q): Query<CustomerStoreQuery>,
    Json(b): Json<RegistrationRequestDto>,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/customer/registrations";
    let scope = scope(&state, q.store.as_deref(), instance).await?;
    let input = RegistrationInput {
        email: b.email,
        password: b.password,
        first_name: b.first_name,
        last_name: b.last_name,
        company_name: b.company_name,
        siren: b.siren,
        vat_number: b.vat_number,
        order_id: b.order_id,
        order_token: b.order_token,
    };
    state
        .accounts
        .register(&scope, &input)
        .await
        .map_err(|e| account_problem(e, instance))?;
    Ok(accepted())
}

/// Confirm the address with the link of the verification message and the account password;
/// opens a session.
#[utoipa::path(
    post, path = "/api/store/v1/customer/email-verifications", operation_id = "verifyCustomerEmail", tag = "customer",
    params(CustomerStoreQuery),
    request_body = AccountLinkConfirmationDto,
    responses(
        (status = 200, description = "Verified and signed in (sets the session cookie)", body = SignedInDto),
        (status = 400, description = "urn:gelyan:error:token_invalid", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "urn:gelyan:error:invalid_credentials (wrong password; the link stays usable)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "urn:gelyan:error:too_many_attempts", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_email_verification(
    State(state): State<AppState>,
    OptionalPeerAddr(connect): OptionalPeerAddr,
    Query(q): Query<CustomerStoreQuery>,
    headers: HeaderMap,
    Json(b): Json<AccountLinkConfirmationDto>,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/customer/email-verifications";
    let scope = scope(&state, q.store.as_deref(), instance).await?;
    let client = client_info(&state, connect, &headers);
    let signed = state
        .accounts
        .verify_email(&scope, &b.token, &b.password, &client)
        .await
        .map_err(|e| account_problem(e, instance))?;
    signed_in_response(&state, &scope, signed, &headers, instance).await
}

/// Send a new verification link (always `202`).
#[utoipa::path(
    post, path = "/api/store/v1/customer/email-verifications/resend", operation_id = "resendCustomerVerification", tag = "customer",
    params(CustomerStoreQuery),
    request_body = AccountEmailDto,
    responses(
        (status = 202, description = "If an unverified account exists, a new link was sent", body = AccountAcknowledgementDto),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_verification_resend(
    State(state): State<AppState>,
    OptionalPeerAddr(connect): OptionalPeerAddr,
    Query(q): Query<CustomerStoreQuery>,
    headers: HeaderMap,
    Json(b): Json<AccountEmailDto>,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/customer/email-verifications/resend";
    let scope = scope(&state, q.store.as_deref(), instance).await?;
    let ip = client_info(&state, connect, &headers).ip;
    state
        .accounts
        .resend_verification(&scope, &b.email, ip)
        .await
        .map_err(|e| account_problem(e, instance))?;
    Ok(accepted())
}

/// Sign in; merges the browser's guest cart into the account's cart.
#[utoipa::path(
    post, path = "/api/store/v1/customer/sessions", operation_id = "loginCustomer", tag = "customer",
    params(CustomerStoreQuery),
    request_body = LoginRequestDto,
    responses(
        (status = 200, description = "Signed in (sets the session cookie)", body = SignedInDto),
        (status = 401, description = "urn:gelyan:error:invalid_credentials", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:email_not_verified or origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "urn:gelyan:error:too_many_attempts (Retry-After)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_login(
    State(state): State<AppState>,
    OptionalPeerAddr(connect): OptionalPeerAddr,
    Query(q): Query<CustomerStoreQuery>,
    headers: HeaderMap,
    Json(b): Json<LoginRequestDto>,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/customer/sessions";
    let scope = scope(&state, q.store.as_deref(), instance).await?;
    let client = client_info(&state, connect, &headers);
    let signed = state
        .accounts
        .login(&scope, &b.email, &b.password, &client)
        .await
        .map_err(|e| account_problem(e, instance))?;
    signed_in_response(&state, &scope, signed, &headers, instance).await
}

/// Result of a sign-out.
#[derive(Debug, Serialize, ToSchema)]
pub struct SignedOutDto {
    /// `false` only when the browser held a cart started while signed in and it could not be
    /// kept with the account (the session is closed anyway). The storefront then says so.
    pub cart_kept: bool,
}

/// Sign out: the session ends, the cart stays with the account, the browser starts without one.
#[utoipa::path(
    delete, path = "/api/store/v1/customer/sessions/current", operation_id = "logoutCustomer", tag = "customer",
    responses(
        (status = 200, description = "Signed out (clears the session cookie)", body = SignedOutDto),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_session(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/customer/sessions/current";
    let mut cart_kept = true;
    if let Some(token) = customer_cookie(&headers) {
        // A cart started while signed in is a guest cart of this browser: keep it with the
        // account before the browser forgets its token (spec §4). The merge keeps the lines
        // even if the recalculation fails; any other failure is reported, never hidden, and
        // the session is closed anyway.
        if let (Ok(Some(session)), Some(cart_token)) = (
            state.accounts.verify_session(&token).await,
            headers.get(CART_TOKEN_HEADER).and_then(|v| v.to_str().ok()),
        ) {
            let kept = match guest_cart_store(&state.db, cart_token, session.channel_id).await {
                Ok(None) => Ok(()),
                Ok(Some(store_id)) => {
                    state.catch_up_cart(Some(cart_token), None).await;
                    merge_at_sign_in(
                        &state.db,
                        session.customer_id,
                        store_id,
                        Some(cart_token),
                        state.registry.cart_hooks(),
                    )
                    .await
                    .map(|_| ())
                }
                Err(err) => Err(err),
            };
            if let Err(err) = kept {
                tracing::warn!(error = %err, "cart could not be kept with the account at logout");
                cart_kept = false;
            }
        }
        state
            .accounts
            .logout(&token)
            .await
            .map_err(|e| account_problem(e, instance))?;
    }
    let mut response = (StatusCode::OK, Json(SignedOutDto { cart_kept })).into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, clear_cookie());
    Ok(response)
}

/// Request a password reset link (always `202`, CNIL §56).
#[utoipa::path(
    post, path = "/api/store/v1/customer/password-resets", operation_id = "requestCustomerPasswordReset", tag = "customer",
    params(CustomerStoreQuery),
    request_body = AccountEmailDto,
    responses(
        (status = 202, description = "If an account exists, a link has been sent", body = AccountAcknowledgementDto),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_password_reset(
    State(state): State<AppState>,
    OptionalPeerAddr(connect): OptionalPeerAddr,
    Query(q): Query<CustomerStoreQuery>,
    headers: HeaderMap,
    Json(b): Json<AccountEmailDto>,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/customer/password-resets";
    let scope = scope(&state, q.store.as_deref(), instance).await?;
    let ip = client_info(&state, connect, &headers).ip;
    state
        .accounts
        .request_password_reset(&scope, &b.email, ip)
        .await
        .map_err(|e| account_problem(e, instance))?;
    Ok(accepted())
}

/// Choose a new password with the reset link; revokes every session and opens a fresh one.
#[utoipa::path(
    post, path = "/api/store/v1/customer/password-resets/confirm", operation_id = "confirmCustomerPasswordReset", tag = "customer",
    params(CustomerStoreQuery),
    request_body = PasswordResetConfirmDto,
    responses(
        (status = 200, description = "Password changed and signed in (sets the session cookie)", body = SignedInDto),
        (status = 400, description = "urn:gelyan:error:token_invalid", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "urn:gelyan:error:password_policy_violation", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_password_reset_confirm(
    State(state): State<AppState>,
    OptionalPeerAddr(connect): OptionalPeerAddr,
    Query(q): Query<CustomerStoreQuery>,
    headers: HeaderMap,
    Json(b): Json<PasswordResetConfirmDto>,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/customer/password-resets/confirm";
    let scope = scope(&state, q.store.as_deref(), instance).await?;
    let client = client_info(&state, connect, &headers);
    let signed = state
        .accounts
        .confirm_password_reset(&scope, &b.token, &b.new_password, &client)
        .await
        .map_err(|e| account_problem(e, instance))?;
    signed_in_response(&state, &scope, signed, &headers, instance).await
}

/// The signed-in customer's profile.
#[utoipa::path(
    get, path = "/api/store/v1/customer/me", operation_id = "getCustomerProfile", tag = "customer",
    responses(
        (status = 200, description = "Profile", body = CustomerProfileDto),
        (status = 401, description = "urn:gelyan:error:authentication_required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_me(
    State(state): State<AppState>,
    AuthenticatedCustomer(session): AuthenticatedCustomer,
) -> Result<Json<CustomerProfileDto>, ApiError> {
    state
        .accounts
        .profile(session.customer_id)
        .await
        .map(|p| Json(p.into()))
        .map_err(|e| account_problem(e, "/api/store/v1/customer/me"))
}

/// Update the profile (order snapshots are never rewritten).
#[utoipa::path(
    patch, path = "/api/store/v1/customer/me", operation_id = "updateCustomerProfile", tag = "customer",
    request_body = ProfilePatchDto,
    responses(
        (status = 200, description = "Profile", body = CustomerProfileDto),
        (status = 401, description = "urn:gelyan:error:authentication_required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid field", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn patch_me(
    State(state): State<AppState>,
    AuthenticatedCustomer(session): AuthenticatedCustomer,
    Json(b): Json<ProfilePatchDto>,
) -> Result<Json<CustomerProfileDto>, ApiError> {
    let patch = ProfilePatch {
        first_name: b.first_name,
        last_name: b.last_name,
        phone: b.phone,
        company_name: b.company_name,
        siren: b.siren,
        vat_number: b.vat_number,
    };
    state
        .accounts
        .update_profile(session.customer_id, &patch)
        .await
        .map(|p| Json(p.into()))
        .map_err(|e| account_problem(e, "/api/store/v1/customer/me"))
}

/// Change the password (current password required; other sessions are revoked).
#[utoipa::path(
    post, path = "/api/store/v1/customer/password", operation_id = "changeCustomerPassword", tag = "customer",
    params(CustomerStoreQuery),
    request_body = PasswordChangeDto,
    responses(
        (status = 204, description = "Changed (the session cookie is rotated)"),
        (status = 401, description = "urn:gelyan:error:invalid_credentials or authentication_required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "urn:gelyan:error:password_policy_violation", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "urn:gelyan:error:too_many_attempts", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_password_change(
    State(state): State<AppState>,
    Query(q): Query<CustomerStoreQuery>,
    AuthenticatedCustomer(session): AuthenticatedCustomer,
    Json(b): Json<PasswordChangeDto>,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/customer/password";
    let scope = scope(&state, q.store.as_deref(), instance).await?;
    let token = state
        .accounts
        .change_password(&scope, &session, &b.current_password, &b.new_password)
        .await
        .map_err(|e| account_problem(e, instance))?;
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, session_cookie(token.expose())?);
    Ok(response)
}

/// Request an email change (current password required).
#[utoipa::path(
    post, path = "/api/store/v1/customer/email-change", operation_id = "requestCustomerEmailChange", tag = "customer",
    params(CustomerStoreQuery),
    request_body = EmailChangeDto,
    responses(
        (status = 202, description = "Link sent to the new address, notice to the current one", body = AccountAcknowledgementDto),
        (status = 401, description = "urn:gelyan:error:invalid_credentials or authentication_required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid field", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "urn:gelyan:error:too_many_attempts", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_email_change(
    State(state): State<AppState>,
    Query(q): Query<CustomerStoreQuery>,
    AuthenticatedCustomer(session): AuthenticatedCustomer,
    Json(b): Json<EmailChangeDto>,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/customer/email-change";
    let scope = scope(&state, q.store.as_deref(), instance).await?;
    state
        .accounts
        .request_email_change(&scope, &session, &b.current_password, &b.new_email)
        .await
        .map_err(|e| account_problem(e, instance))?;
    Ok(accepted())
}

/// Confirm the new address with its link and the account password; every session is revoked
/// and a fresh one opened.
#[utoipa::path(
    post, path = "/api/store/v1/customer/email-change/confirm", operation_id = "confirmCustomerEmailChange", tag = "customer",
    params(CustomerStoreQuery),
    request_body = AccountLinkConfirmationDto,
    responses(
        (status = 200, description = "Address changed and signed in (sets the session cookie)", body = SignedInDto),
        (status = 400, description = "urn:gelyan:error:token_invalid", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "urn:gelyan:error:invalid_credentials (wrong password; the link stays usable)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "urn:gelyan:error:too_many_attempts", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "urn:gelyan:error:email_change_conflict", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_email_change_confirm(
    State(state): State<AppState>,
    OptionalPeerAddr(connect): OptionalPeerAddr,
    Query(q): Query<CustomerStoreQuery>,
    headers: HeaderMap,
    Json(b): Json<AccountLinkConfirmationDto>,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/customer/email-change/confirm";
    let scope = scope(&state, q.store.as_deref(), instance).await?;
    let client = client_info(&state, connect, &headers);
    let signed = state
        .accounts
        .confirm_email_change(&scope, &b.token, &b.password, &client)
        .await
        .map_err(|e| account_problem(e, instance))?;
    signed_in_response(&state, &scope, signed, &headers, instance).await
}

// ---------------------------------------------------------------------------
// Handlers: address book
// ---------------------------------------------------------------------------

const ADDRESSES: &str = "/api/store/v1/customer/addresses";

/// The address book.
#[utoipa::path(
    get, path = "/api/store/v1/customer/addresses", operation_id = "listCustomerAddresses", tag = "customer",
    responses(
        (status = 200, description = "Addresses, defaults first", body = [SavedAddressDto]),
        (status = 401, description = "urn:gelyan:error:authentication_required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_addresses(
    State(state): State<AppState>,
    AuthenticatedCustomer(session): AuthenticatedCustomer,
) -> Result<Json<Vec<SavedAddressDto>>, ApiError> {
    state
        .accounts
        .list_addresses(session.customer_id)
        .await
        .map(|v| Json(v.into_iter().map(Into::into).collect()))
        .map_err(|e| account_problem(e, ADDRESSES))
}

/// Add an address.
#[utoipa::path(
    post, path = "/api/store/v1/customer/addresses", operation_id = "createCustomerAddress", tag = "customer",
    request_body = SavedAddressInputDto,
    responses(
        (status = 201, description = "Created", body = SavedAddressDto),
        (status = 401, description = "urn:gelyan:error:authentication_required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid field or urn:gelyan:error:address_limit_reached", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_address(
    State(state): State<AppState>,
    AuthenticatedCustomer(session): AuthenticatedCustomer,
    Json(b): Json<SavedAddressInputDto>,
) -> Result<(StatusCode, Json<SavedAddressDto>), ApiError> {
    let flags = DefaultFlags {
        billing: b.is_default_billing,
        shipping: b.is_default_shipping,
    };
    state
        .accounts
        .create_address(session.customer_id, &b.address, flags)
        .await
        .map(|a| (StatusCode::CREATED, Json(a.into())))
        .map_err(|e| account_problem(e, ADDRESSES))
}

/// Replace an address.
#[utoipa::path(
    put, path = "/api/store/v1/customer/addresses/{id}", operation_id = "updateCustomerAddress", tag = "customer",
    params(("id" = Uuid, Path, description = "Address id")),
    request_body = SavedAddressInputDto,
    responses(
        (status = 200, description = "Updated", body = SavedAddressDto),
        (status = 401, description = "urn:gelyan:error:authentication_required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown address", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid field", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_address(
    State(state): State<AppState>,
    AuthenticatedCustomer(session): AuthenticatedCustomer,
    Path(id): Path<Uuid>,
    Json(b): Json<SavedAddressInputDto>,
) -> Result<Json<SavedAddressDto>, ApiError> {
    let flags = DefaultFlags {
        billing: b.is_default_billing,
        shipping: b.is_default_shipping,
    };
    state
        .accounts
        .update_address(session.customer_id, id, &b.address, flags)
        .await
        .map(|a| Json(a.into()))
        .map_err(|e| account_problem(e, &format!("{ADDRESSES}/{id}")))
}

/// Delete an address (a removed default passes to the most recent address).
#[utoipa::path(
    delete, path = "/api/store/v1/customer/addresses/{id}", operation_id = "deleteCustomerAddress", tag = "customer",
    params(("id" = Uuid, Path, description = "Address id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "urn:gelyan:error:authentication_required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown address", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_address(
    State(state): State<AppState>,
    AuthenticatedCustomer(session): AuthenticatedCustomer,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    state
        .accounts
        .delete_address(session.customer_id, id)
        .await
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(|e| account_problem(e, &format!("{ADDRESSES}/{id}")))
}

/// Make an address the default billing and/or shipping address.
#[utoipa::path(
    post, path = "/api/store/v1/customer/addresses/{id}/default", operation_id = "setCustomerDefaultAddress", tag = "customer",
    params(("id" = Uuid, Path, description = "Address id")),
    request_body = AddressDefaultDto,
    responses(
        (status = 200, description = "Updated", body = SavedAddressDto),
        (status = 401, description = "urn:gelyan:error:authentication_required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown address", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_address_default(
    State(state): State<AppState>,
    AuthenticatedCustomer(session): AuthenticatedCustomer,
    Path(id): Path<Uuid>,
    Json(b): Json<AddressDefaultDto>,
) -> Result<Json<SavedAddressDto>, ApiError> {
    let flags = DefaultFlags {
        billing: b.billing,
        shipping: b.shipping,
    };
    state
        .accounts
        .set_default_address(session.customer_id, id, flags)
        .await
        .map(|a| Json(a.into()))
        .map_err(|e| account_problem(e, &format!("{ADDRESSES}/{id}/default")))
}

// ---------------------------------------------------------------------------
// Handlers: orders and documents
// ---------------------------------------------------------------------------

/// « Mes commandes ».
#[utoipa::path(
    get, path = "/api/store/v1/customer/orders", operation_id = "listCustomerOrders", tag = "customer",
    params(OrdersPageQuery),
    responses(
        (status = 200, description = "Orders, newest first", body = CustomerOrdersPageDto),
        (status = 401, description = "urn:gelyan:error:authentication_required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_orders(
    State(state): State<AppState>,
    AuthenticatedCustomer(session): AuthenticatedCustomer,
    Query(q): Query<OrdersPageQuery>,
) -> Result<Json<CustomerOrdersPageDto>, ApiError> {
    let page = q.page.unwrap_or(1).clamp(1, 10_000);
    let (orders, total) = state
        .accounts
        .list_orders(session.customer_id, page)
        .await
        .map_err(|e| account_problem(e, "/api/store/v1/customer/orders"))?;
    Ok(Json(CustomerOrdersPageDto {
        orders: orders.into_iter().map(Into::into).collect(),
        total,
        page,
        page_size: ORDERS_PAGE_SIZE,
    }))
}

/// One order of the customer (`404` for anything else, archived orders included).
#[utoipa::path(
    get, path = "/api/store/v1/customer/orders/{id}", operation_id = "getCustomerOrder", tag = "customer",
    params(("id" = Uuid, Path, description = "Order id")),
    responses(
        (status = 200, description = "Order detail", body = CustomerOrderDetailDto),
        (status = 401, description = "urn:gelyan:error:authentication_required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_order(
    State(state): State<AppState>,
    AuthenticatedCustomer(session): AuthenticatedCustomer,
    Path(id): Path<Uuid>,
) -> Result<Json<CustomerOrderDetailDto>, ApiError> {
    state
        .accounts
        .order_detail(session.customer_id, id)
        .await
        .map(|d| Json(detail_dto(d)))
        .map_err(|e| account_problem(e, &format!("/api/store/v1/customer/orders/{id}")))
}

fn pdf_response(pdf: gelyan_core::accounting::facturx::PrivatePdf) -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/pdf".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", pdf.filename),
            ),
            (header::ETAG, format!("\"{}\"", pdf.sha256)),
        ],
        pdf.bytes,
    )
        .into_response()
}

fn storage(
    state: &AppState,
    instance: &str,
) -> Result<Arc<dyn gelyan_ext::MediaStorage>, ApiError> {
    state.registry.media_storage().ok_or_else(|| {
        ApiError::from(GelyanError::Internal {
            message: "no MediaStorage backend is configured".to_owned(),
        })
        .with_instance(instance)
    })
}

async fn customer_pdf(
    state: &AppState,
    session: &CustomerSession,
    kind: AccountingDocumentKind,
    id: Uuid,
    instance: &str,
) -> Result<Response, ApiError> {
    let storage = storage(state, instance)?;
    state
        .accounts
        .customer_document(storage.as_ref(), session.customer_id, kind, id)
        .await
        .map(pdf_response)
        .map_err(|e| account_problem(e, instance))
}

/// A sealed invoice of one of the customer's orders.
#[utoipa::path(
    get, path = "/api/store/v1/customer/invoices/{id}/pdf", operation_id = "downloadCustomerInvoicePdf", tag = "customer",
    params(("id" = Uuid, Path, description = "Invoice id")),
    responses(
        (status = 200, description = "Sealed Factur-X PDF", body = inline(crate::admin_invoicing::FacturxPdfBody), content_type = "application/pdf"),
        (status = 401, description = "urn:gelyan:error:authentication_required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "urn:gelyan:error:pdf_not_ready", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_invoice_pdf(
    State(state): State<AppState>,
    AuthenticatedCustomer(session): AuthenticatedCustomer,
    Path(id): Path<Uuid>,
) -> Result<Response, ApiError> {
    let instance = format!("/api/store/v1/customer/invoices/{id}/pdf");
    customer_pdf(
        &state,
        &session,
        AccountingDocumentKind::Invoice,
        id,
        &instance,
    )
    .await
}

/// A sealed credit note of one of the customer's orders.
#[utoipa::path(
    get, path = "/api/store/v1/customer/credit-memos/{id}/pdf", operation_id = "downloadCustomerCreditMemoPdf", tag = "customer",
    params(("id" = Uuid, Path, description = "Credit memo id")),
    responses(
        (status = 200, description = "Sealed Factur-X PDF", body = inline(crate::admin_invoicing::FacturxPdfBody), content_type = "application/pdf"),
        (status = 401, description = "urn:gelyan:error:authentication_required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "urn:gelyan:error:pdf_not_ready", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_credit_memo_pdf(
    State(state): State<AppState>,
    AuthenticatedCustomer(session): AuthenticatedCustomer,
    Path(id): Path<Uuid>,
) -> Result<Response, ApiError> {
    let instance = format!("/api/store/v1/customer/credit-memos/{id}/pdf");
    customer_pdf(
        &state,
        &session,
        AccountingDocumentKind::CreditMemo,
        id,
        &instance,
    )
    .await
}

// ---------------------------------------------------------------------------
// Handlers: guest tracking
// ---------------------------------------------------------------------------

/// Open an order with its tracking link (any failure is `404 tracking_link_invalid`).
#[utoipa::path(
    post, path = "/api/store/v1/order-tracking/lookup", operation_id = "lookupTrackedOrder", tag = "customer",
    request_body = TrackingLookupDto,
    responses(
        (status = 200, description = "Order detail", body = CustomerOrderDetailDto),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "urn:gelyan:error:tracking_link_invalid", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_tracking_lookup(
    State(state): State<AppState>,
    Json(b): Json<TrackingLookupDto>,
) -> Result<Json<CustomerOrderDetailDto>, ApiError> {
    state
        .accounts
        .tracking_lookup(&b.token)
        .await
        .map(|d| Json(detail_dto(d)))
        .map_err(|e| account_problem(e, "/api/store/v1/order-tracking/lookup"))
}

/// Download a sealed document with the tracking link.
#[utoipa::path(
    post, path = "/api/store/v1/order-tracking/documents/{id}", operation_id = "downloadTrackedOrderDocument", tag = "customer",
    params(("id" = Uuid, Path, description = "Invoice or credit memo id")),
    request_body = TrackingDocumentDto,
    responses(
        (status = 200, description = "Sealed Factur-X PDF", body = inline(crate::admin_invoicing::FacturxPdfBody), content_type = "application/pdf"),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "urn:gelyan:error:tracking_link_invalid", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "urn:gelyan:error:pdf_not_ready", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_tracking_document(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(b): Json<TrackingDocumentDto>,
) -> Result<Response, ApiError> {
    let instance = format!("/api/store/v1/order-tracking/documents/{id}");
    let kind = match b.kind.as_str() {
        "invoice" => AccountingDocumentKind::Invoice,
        "credit_memo" => AccountingDocumentKind::CreditMemo,
        _ => {
            return Err(account_problem(
                AccountError::TrackingLinkInvalid,
                &instance,
            ));
        }
    };
    let storage = storage(&state, &instance)?;
    state
        .accounts
        .tracking_document(storage.as_ref(), &b.token, kind, id)
        .await
        .map(pdf_response)
        .map_err(|e| account_problem(e, &instance))
}

/// Ask for a new tracking link (always `202`; the link goes to the order's own address).
#[utoipa::path(
    post, path = "/api/store/v1/order-tracking/links", operation_id = "requestTrackingLink", tag = "customer",
    params(CustomerStoreQuery),
    request_body = TrackingLinkRequestDto,
    responses(
        (status = 202, description = "If the number and address match a guest order, a new link was sent", body = AccountAcknowledgementDto),
        (status = 403, description = "urn:gelyan:error:origin_not_allowed", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_tracking_link(
    State(state): State<AppState>,
    OptionalPeerAddr(connect): OptionalPeerAddr,
    Query(q): Query<CustomerStoreQuery>,
    headers: HeaderMap,
    Json(b): Json<TrackingLinkRequestDto>,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/order-tracking/links";
    let scope = scope(&state, q.store.as_deref(), instance).await?;
    let ip = client_info(&state, connect, &headers).ip;
    state
        .accounts
        .request_tracking_link(&scope, &b.order_number, &b.email, ip)
        .await
        .map_err(|e| account_problem(e, instance))?;
    Ok(accepted())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_are_normalised() {
        assert_eq!(
            origin_of("http://LocalHost:4200/compte").as_deref(),
            Some("http://localhost:4200")
        );
        assert_eq!(
            origin_of("https://shop.example").as_deref(),
            Some("https://shop.example")
        );
        assert_eq!(origin_of("null"), None);
        assert_eq!(origin_of("javascript:alert(1)"), None);
    }

    #[test]
    fn cookie_is_read_among_others() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("a=1; __Host-gelyan_customer=abc; b=2"),
        );
        assert_eq!(customer_cookie(&headers).as_deref(), Some("abc"));
    }

    #[test]
    fn session_cookie_has_the_required_attributes() {
        let v = session_cookie("tok").unwrap_or_else(|_| HeaderValue::from_static(""));
        let s = v.to_str().unwrap_or("");
        assert!(s.starts_with("__Host-gelyan_customer=tok;"));
        for attr in ["Path=/", "HttpOnly", "Secure", "SameSite=Lax"] {
            assert!(s.contains(attr), "{attr}");
        }
        assert!(!s.contains("Max-Age") && !s.contains("Domain") && !s.contains("Expires"));
    }
}
