//! Storefront HTTP API handlers (`/api/store/v1/*`).
//!
//! CRITICAL SSR REQUIREMENT (`docs/03-technical-architecture.md §1`):
//! `GET /api/store/v1/bootstrap` and `GET /api/store/v1/resolve` MUST remain strictly cookieless
//! and MUST NEVER emit `Cache-Control: no-store`, `Cache-Control: private`, or `Set-Cookie`.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::str::FromStr;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use gelyan_core::{
    CreatePaymentAttemptInput, PickupRecipientInput, PickupSearchCacheKey, PlaceOrderInput,
    PlaceOrderPickupOptions, add_cart_item_for_customer, apply_cart_coupon_with_services,
    create_order_payment_attempt, format_closures_fr, format_distance_fr, format_opening_hours_fr,
    format_point_kind_fr, get_guest_cart_for_customer, get_storefront_bootstrap,
    place_order_for_storefront_with_pickup, quote_cart_shipping_rates,
    read_cart_pickup_search_context, remove_cart_coupon_with_services,
    remove_cart_item_for_customer, resolve_storefront_path_page,
    select_cart_shipping_method_with_pickup_for_customer, update_cart_destination_for_customer,
    update_cart_item_for_customer, validate_search_postcode,
};
use gelyan_ext::{
    CarrierErrorCategory, PickupPointKind, PickupPointSearch, classify_carrier_error,
};
use gelyan_types::{GelyanError, ProblemDetails};
use rust_decimal::Decimal;
use serde::Deserialize;
use utoipa::IntoParams;
use uuid::Uuid;

use crate::dto::{
    AddCartItemRequestDto, CartResponseDto, CartShippingRatesResponseDto,
    CreatePaymentAttemptRequestDto, FormattedClosureDto, FormattedOpeningDayDto,
    PaymentAttemptResponseDto, PickupPointSearchItemDto, PickupPointSearchResponseDto,
    PlaceOrderRequestDto, PlaceOrderResponseDto, ResolveRouteResponseDto,
    SelectCartShippingRequestDto, StorefrontBootstrapDto, StorefrontPaymentMethodDto,
    UpdateCartDestinationRequestDto, UpdateCartItemRequestDto,
};
use crate::promotions_dto::ApplyCartCouponRequestDto;
use crate::security::{OptionalPeerAddr, client_ip_from_request};
use crate::{ApiError, AppState};

/// Header name carrying the opaque guest cart token on transactional cart & checkout endpoints.
pub const CART_TOKEN_HEADER: &str = "x-cart-token";

#[derive(Debug, Deserialize, IntoParams)]
pub struct StoreQuery {
    /// Optional store code override (defaults to the active default store).
    pub store: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ResolveQuery {
    /// Storefront path to resolve (e.g. `hoodie-essentiel-kopang-noir`).
    pub path: String,
    /// Optional store code override.
    pub store: Option<String>,
    /// 1-based page of a category listing (`48` products per page); ignored for products.
    pub page: Option<u32>,
}

fn extract_cart_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(CART_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn require_cart_token(headers: &HeaderMap) -> Result<&str, ApiError> {
    extract_cart_token(headers).ok_or_else(|| {
        let mut fields = BTreeMap::new();
        fields.insert(
            CART_TOKEN_HEADER.to_owned(),
            vec!["missing X-Cart-Token header".to_owned()],
        );
        ApiError::from(GelyanError::Validation {
            code: "missing_cart_token".to_owned(),
            message: "X-Cart-Token header is required".to_owned(),
            fields,
        })
    })
}

fn parse_qty(raw: &str) -> Result<Decimal, ApiError> {
    Decimal::from_str(raw.trim()).map_err(|_| {
        let mut fields = BTreeMap::new();
        fields.insert(
            "qty".to_owned(),
            vec!["must be a valid decimal number string".to_owned()],
        );
        ApiError::from(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid quantity format".to_owned(),
            fields,
        })
    })
}

/// `Cache-Control` shared by the cookieless resolve endpoint, on both `200 OK` and `304 Not
/// Modified` (NEVER `no-store`, `private`, or `Set-Cookie`); `/bootstrap` and `/terms` use
/// `TERMS_SENSITIVE_CACHE_CONTROL` so a freshly published CGV version is revalidated.
const PUBLIC_SSR_CACHE_CONTROL: &str = "public, max-age=60";
/// Responses carrying the current terms version or terms text must be revalidated so a freshly
/// published version is never hidden behind a previous public cache entry.
const TERMS_SENSITIVE_CACHE_CONTROL: &str = "no-cache";
/// A catalogue comparison (a prior price beside a promotion) can be withdrawn by the price
/// history at any time, and no shared cache is told: a payload that shows one is revalidated on
/// every use, still public and without cookies (review P14I-031). The `ETag` keeps it a cheap 304.
pub(crate) const COMPARISON_CACHE_CONTROL: &str = "public, no-cache";
/// Field present, set, only in a payload that shows a catalogue comparison.
const COMPARISON_MARK: &[u8] = b"\"show_discount_badge\":true";

/// `cache_control`, or [`COMPARISON_CACHE_CONTROL`] when the serialized payload shows a comparison.
pub(crate) fn cache_control_for(body: &[u8], cache_control: &'static str) -> &'static str {
    // Already revalidated on every use: nothing to add.
    if cache_control.contains("no-cache") || cache_control.contains("no-store") {
        return cache_control;
    }
    if body
        .windows(COMPARISON_MARK.len())
        .any(|window| window == COMPARISON_MARK)
    {
        COMPARISON_CACHE_CONTROL
    } else {
        cache_control
    }
}

/// Strong entity tag for a serialized JSON body: `"<sha256-hex>"` (`m23`). Deterministic for
/// identical bytes, so every API node and every revalidation of the same payload agree.
pub(crate) fn json_entity_tag(body: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;

    let digest = Sha256::digest(body);
    let mut tag = String::with_capacity(66);
    tag.push('"');
    for byte in digest {
        let _ = write!(tag, "{byte:02x}");
    }
    tag.push('"');
    tag
}

/// RFC 9110 §13.1.2 `If-None-Match` evaluation with the weak comparison function: `*` matches
/// any current representation, the header may carry a comma-separated list (possibly split over
/// several header lines), and a `W/` prefix is ignored on either side.
pub(crate) fn if_none_match_matches(headers: &HeaderMap, current_etag: &str) -> bool {
    let current_opaque = current_etag.strip_prefix("W/").unwrap_or(current_etag);
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .filter(|candidate| !candidate.is_empty())
        .any(|candidate| {
            candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == current_opaque
        })
}

/// Serialize `payload` once, tag it with a SHA-256 `ETag`, and answer `304 Not Modified` (empty
/// body) when the request's `If-None-Match` already holds that representation (`m23`). Both
/// statuses carry `ETag` + the requested `Cache-Control` so a reverse proxy / CDN can
/// revalidate instead of refetching; nothing here ever sets a cookie.
pub(crate) fn public_cacheable_json<T: serde::Serialize>(
    request_headers: &HeaderMap,
    payload: &T,
) -> Result<Response, ApiError> {
    public_cacheable_json_with(request_headers, payload, PUBLIC_SSR_CACHE_CONTROL)
}

/// [`public_cacheable_json`] with an explicit public `Cache-Control` (listings: a shorter
/// `max-age` while serving the degraded SQL fallback).
pub(crate) fn public_cacheable_json_with<T: serde::Serialize>(
    request_headers: &HeaderMap,
    payload: &T,
    cache_control: &'static str,
) -> Result<Response, ApiError> {
    let body = serde_json::to_vec(payload).map_err(|err| {
        ApiError::from(GelyanError::Internal {
            message: format!("failed to serialize cacheable storefront payload: {err}"),
        })
    })?;
    let cache_control = cache_control_for(&body, cache_control);
    let etag = json_entity_tag(&body);
    let etag_value = HeaderValue::from_str(&etag).map_err(|err| {
        ApiError::from(GelyanError::Internal {
            message: format!("invalid ETag header value: {err}"),
        })
    })?;

    let mut resp = if if_none_match_matches(request_headers, &etag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let mut ok = (StatusCode::OK, body).into_response();
        ok.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        ok
    };
    // Explicitly public cacheable (NEVER no-store, private, or Set-Cookie) for Angular v22 SSR Transfer Cache.
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    resp.headers_mut().insert(header::ETAG, etag_value);
    Ok(resp)
}

/// Cookieless storefront bootstrap returning store metadata, the main menu and public settings.
#[utoipa::path(
    get,
    path = "/api/store/v1/bootstrap",
    operation_id = "getStorefrontBootstrap",
    tag = "storefront",
    params(StoreQuery),
    responses(
        (status = 200, description = "Storefront bootstrap metadata (strong SHA-256 `ETag`, `Cache-Control: no-cache` because it carries the active terms version)", body = StorefrontBootstrapDto),
        (status = 304, description = "Not Modified: `If-None-Match` matches the current `ETag` (empty body)"),
        (status = 404, description = "Store not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_bootstrap(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<StoreQuery>,
) -> Result<Response, ApiError> {
    let bootstrap = get_storefront_bootstrap(&state.db, query.store.as_deref())
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/bootstrap"))?;
    let mut payment_methods = Vec::new();
    for provider in state.registry.payment_providers() {
        let enabled = provider
            .is_enabled_for_scope(bootstrap.channel_id, bootstrap.store_id)
            .await
            .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/bootstrap"))?;
        if enabled {
            let title = provider
                .resolve_title(bootstrap.channel_id, bootstrap.store_id)
                .await
                .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/bootstrap"))?;
            payment_methods.push(StorefrontPaymentMethodDto {
                code: provider.code().to_owned(),
                title,
            });
        }
    }
    let terms_version = state
        .current_terms_version_for_store(bootstrap.store_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/bootstrap"))?;
    let mut dto = StorefrontBootstrapDto::from_core(
        bootstrap,
        state.demo_mode,
        payment_methods,
        terms_version,
        state.withdrawal_url.clone(),
    );
    dto.mediator = state.mediator.clone();
    let filter_codes = gelyan_core::listing::load_listing_filter_codes(&state.db)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/bootstrap"))?;
    dto.listing_filters = crate::dto::StorefrontListingFiltersDto {
        category: filter_codes.category,
        search: filter_codes.search,
    };
    dto.main_categories = gelyan_core::listing::load_main_categories(&state.db, dto.store_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/bootstrap"))?
        .into_iter()
        .map(crate::listing::link_dto)
        .collect();
    dto.main_menu = gelyan_core::store_home::load_main_menu(&state.db, dto.store_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/bootstrap"))?
        .into_iter()
        .map(Into::into)
        .collect();
    let showcase = gelyan_core::store_home::load_store_showcase(&state.db, dto.store_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/bootstrap"))?;
    dto.sharing_image = showcase.sharing_image.map(Into::into);
    dto.size_guide_path = showcase.size_guide_path;
    dto.native_withdrawal =
        state.native_withdrawal && state.withdrawal_url.is_none() && query.store.is_none();
    let cms_settings = gelyan_core::cms::load_cms_settings_for_store(&state.db, dto.store_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/bootstrap"))?;
    dto.contact_retention_handled_days = cms_settings.contact_retention_handled_days;
    dto.contact_retention_unhandled_days = cms_settings.contact_retention_unhandled_days;
    for carrier in state.registry.shipping_carriers_vec() {
        let enabled = carrier
            .is_enabled_for_scope(dto.channel_id, dto.store_id)
            .await
            .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/bootstrap"))?;
        if enabled && carrier.supports_pickup_points() {
            dto.enabled_relay_carriers.push(carrier.title().to_owned());
        }
        let methods = carrier
            .delivery_methods(dto.channel_id, dto.store_id)
            .await
            .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/bootstrap"))?;
        for method in methods {
            dto.shipping_methods
                .push(crate::dto::StorefrontShippingMethodDto {
                    title: method.title,
                    countries: method.countries,
                });
        }
    }
    let (contact, office, siren): (String, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT le.contact_email,
                NULLIF(concat_ws(', ', le.legal_address->>'street_line1', le.legal_address->>'street_line2',
                  NULLIF(concat_ws(' ', le.legal_address->>'postcode', le.legal_address->>'city'), ''),
                  (SELECT name_i18n->>'fr' FROM countries WHERE code=le.legal_address->>'country_code')), ''), le.siren
         FROM channels c JOIN legal_entities le ON le.id = c.legal_entity_id WHERE c.id = $1",
    )
    .bind(dto.channel_id)
    .fetch_one(&state.db)
    .await
    .map_err(|_| ApiError::from(GelyanError::Internal {
        message: "seller contact lookup failed".to_owned(),
    }))?;
    dto.withdrawal_contact_email =
        gelyan_core::mail::settings::is_valid_email(&contact).then_some(contact);
    dto.registered_office = office;
    dto.seller_siren = siren;
    dto.seller_notice = Some(
        sqlx::query_as(
            "SELECT le.legal_form, le.share_capital_display, le.registration, le.vat_number,
            le.public_phone, le.publication_director, le.hosting_provider, le.hosting_address,
            le.hosting_phone, le.dpo_contact, le.privacy_recipients, le.privacy_transfers,
            policies.decided_days, policies.unmatched_days, policies.privacy_days
         FROM channels c JOIN legal_entities le ON le.id=c.legal_entity_id
         CROSS JOIN public_evidence_periods policies WHERE c.id=$1",
        )
        .bind(dto.channel_id)
        .fetch_one(&state.db)
        .await
        .map_err(|_| {
            ApiError::from(GelyanError::Internal {
                message: "seller notice unavailable".to_owned(),
            })
        })?,
    );
    public_cacheable_json_with(&headers, &dto, TERMS_SENSITIVE_CACHE_CONTROL)
        .map_err(|err| err.with_instance("/api/store/v1/bootstrap"))
}

/// Public, read-only view of the same immutable terms referenced by checkout.
/// There is no client-controlled document ID or access to older publications.
#[utoipa::path(
    get, path = "/api/store/v1/terms", operation_id = "getStorefrontTerms", tag = "storefront",
    params(StoreQuery),
    responses(
        (status = 200, description = "Published sale terms", body = crate::dto::StorefrontTermsDto),
        (status = 304, description = "Not modified"),
        (status = 404, description = "Store not found or no published terms for that store", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub async fn get_terms(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<StoreQuery>,
) -> Result<Response, ApiError> {
    let path = "/api/store/v1/terms";
    let missing = || {
        ApiError::from(GelyanError::NotFound {
            resource: "terms".into(),
        })
        .with_instance(path)
    };
    let store_id = gelyan_core::catalog::resolve_active_store_id(&state.db, query.store.as_deref())
        .await
        .map_err(|err| ApiError::from(err).with_instance(path))?;
    let version = state
        .current_terms_version_for_store(store_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(path))?
        .ok_or_else(missing)?;
    let text = gelyan_core::terms::load_terms_text(&state.db, &version)
        .await
        .map_err(|err| ApiError::from(err).with_instance(path))?
        .ok_or_else(missing)?;
    public_cacheable_json_with(
        &headers,
        &crate::dto::StorefrontTermsDto { version, text },
        TERMS_SENSITIVE_CACHE_CONTROL,
    )
    .map_err(|err| err.with_instance(path))
}

/// Cookieless storefront route resolver backed by `route_aliases`.
#[utoipa::path(
    get,
    path = "/api/store/v1/resolve",
    operation_id = "resolveStorefrontPath",
    tag = "storefront",
    params(ResolveQuery),
    responses(
        (status = 200, description = "Resolved product or redirect target (strong SHA-256 `ETag`, `Cache-Control: public, max-age=60`)", body = ResolveRouteResponseDto),
        (status = 304, description = "Not Modified: `If-None-Match` matches the current `ETag` (empty body)"),
        (status = 404, description = "Route not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn resolve_path(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ResolveQuery>,
) -> Result<Response, ApiError> {
    let resolved = resolve_storefront_path_page(
        &state.db,
        &query.path,
        query.store.as_deref(),
        query.page.unwrap_or(1),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/resolve"))?;
    let dto = ResolveRouteResponseDto::from(resolved);
    public_cacheable_json(&headers, &dto).map_err(|err| err.with_instance("/api/store/v1/resolve"))
}

/// Retrieve the current guest cart with full EN 16931 recalculated totals.
///
/// When `X-Cart-Token` is absent or expired, returns an ephemeral empty cart with `cart_token: null`
/// and performs zero database writes.
#[utoipa::path(
    get,
    path = "/api/store/v1/cart",
    operation_id = "getCart",
    tag = "storefront",
    params(StoreQuery),
    responses(
        (status = 200, description = "Active recalculated guest cart or ephemeral empty cart", body = CartResponseDto),
    )
)]
pub async fn get_cart(
    State(state): State<AppState>,
    crate::customer::OptionalCustomer(customer): crate::customer::OptionalCustomer,
    headers: HeaderMap,
    Query(query): Query<StoreQuery>,
) -> Result<Json<CartResponseDto>, ApiError> {
    let token = extract_cart_token(&headers);
    state.catch_up_cart(token, None).await;
    let carriers = state.registry.shipping_carriers_vec();
    let cart = get_guest_cart_for_customer(
        &state.db,
        token,
        query.store.as_deref(),
        customer.as_ref().map(|c| c.customer_id),
        &carriers,
        state.registry.cart_hooks(),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/cart"))?;
    Ok(Json(cart.into()))
}

/// Update the guest cart shipping destination (`country_code`, optional `postcode`) and
/// return immediately recalculated VAT / DOM / export totals.
#[utoipa::path(
    patch,
    path = "/api/store/v1/cart/destination",
    operation_id = "updateCartDestination",
    tag = "storefront",
    request_body = UpdateCartDestinationRequestDto,
    responses(
        (status = 200, description = "Updated guest cart recalculated for destination", body = CartResponseDto),
        (status = 409, description = "Cart expired or contains unavailable product", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Unsupported or invalid country code", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn patch_cart_destination(
    State(state): State<AppState>,
    crate::customer::OptionalCustomer(customer): crate::customer::OptionalCustomer,
    headers: HeaderMap,
    Json(body): Json<UpdateCartDestinationRequestDto>,
) -> Result<Json<CartResponseDto>, ApiError> {
    let token = extract_cart_token(&headers);
    state.catch_up_cart(token, None).await;
    let carriers = state.registry.shipping_carriers_vec();
    let cart = update_cart_destination_for_customer(
        &state.db,
        token,
        body.store_code.as_deref(),
        &body.country_code,
        body.postcode.as_deref(),
        customer.as_ref().map(|c| c.customer_id),
        &carriers,
        state.registry.cart_hooks(),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/cart/destination"))?;
    Ok(Json(cart.into()))
}

/// Quote eligible shipping rates for the active guest cart across all registered shipping carriers.
#[utoipa::path(
    get,
    path = "/api/store/v1/cart/shipping-rates",
    operation_id = "getCartShippingRates",
    tag = "storefront",
    responses(
        (status = 200, description = "Available shipping rate options for the current cart", body = CartShippingRatesResponseDto),
        (status = 404, description = "Cart not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Cart expired", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_cart_shipping_rates(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<CartShippingRatesResponseDto>, ApiError> {
    let token = require_cart_token(&headers)?;
    state.catch_up_cart(Some(token), None).await;
    let carriers = state.registry.shipping_carriers_vec();
    let rates = quote_cart_shipping_rates(&state.db, token, &carriers)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/cart/shipping-rates"))?;
    Ok(Json(CartShippingRatesResponseDto {
        rates: rates.into_iter().map(Into::into).collect(),
    }))
}

/// Select a shipping carrier and method on the guest cart and return full recalculated totals (incl. shipping VAT).
#[derive(Debug, Deserialize, IntoParams)]
pub struct PickupPointSearchQuery {
    /// Carrier code of the selected shipping rate.
    pub carrier: String,
    /// Method code of the selected shipping rate.
    pub method: String,
    /// ISO 3166-1 alpha-2 country code (`FR`, `BE`, `LU`).
    pub country: String,
    /// Destination postcode (validated according to `country`).
    pub postcode: String,
    /// Optional city name refinement.
    #[serde(default)]
    pub city: Option<String>,
}

const TOO_MANY_SEARCHES: &str = "Too many pick-up point searches. Please wait before trying again.";

pub(crate) fn rate_limit_429_response(
    instance: &str,
    retry_after_secs: u64,
    detail: &str,
) -> Response {
    let mut problem = ProblemDetails::new(
        "too_many_requests",
        "Too Many Requests",
        StatusCode::TOO_MANY_REQUESTS.as_u16(),
    )
    .with_detail(detail)
    .with_instance(instance);
    problem.extensions.insert(
        "retry_after_seconds".to_owned(),
        serde_json::json!(retry_after_secs),
    );
    let mut resp = (
        StatusCode::TOO_MANY_REQUESTS,
        [(header::CONTENT_TYPE, "application/problem+json")],
        Json(problem),
    )
        .into_response();
    if let Ok(val) = HeaderValue::from_str(&retry_after_secs.to_string()) {
        resp.headers_mut().insert(header::RETRY_AFTER, val);
    }
    resp
}

/// Search eligible carrier pick-up points near a postcode for the active cart (`docs/specs/pickup-point-carriers.md §4`).
///
/// - Parcel weight is read exclusively from the server-side cart (never from query params).
/// - Results are cached in memory for 15 minutes per `(channel, carrier, method, country, postcode, weight_band)`.
/// - Rate limited to 30 searches / cart / hour and 60 searches / IP / hour behind `TrustedProxies`.
#[utoipa::path(
    get,
    path = "/api/store/v1/pickup-points",
    operation_id = "searchPickupPoints",
    tag = "storefront",
    params(PickupPointSearchQuery),
    responses(
        (status = 200, description = "Display-ready pick-up points sorted by distance", body = PickupPointSearchResponseDto),
        (status = 404, description = "Cart not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid carrier, method or postcode (`invalid_postcode`), city over 100 characters or with control characters (`invalid_city`), or country not delivered by this method for this cart (`pickup_country_unavailable`)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "Rate limit exceeded (per cart or per IP)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "Carrier pick-up point search temporarily unavailable (pickup_search_unavailable)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_pickup_points(
    State(state): State<AppState>,
    OptionalPeerAddr(peer_addr): OptionalPeerAddr,
    headers: HeaderMap,
    Query(query): Query<PickupPointSearchQuery>,
) -> Result<Response, ApiError> {
    const INSTANCE: &str = "/api/store/v1/pickup-points";

    let token = require_cart_token(&headers)?;

    // Enforce 60/IP/hour behind TrustedProxies first so invalid traffic cannot exhaust DB connections.
    // Fail closed to 127.0.0.1 when ConnectInfo is absent, consistent with `enforce_rate_limit`.
    let client_ip = client_ip_from_request(peer_addr, &headers, &state.trusted_proxies)
        .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    if let Err(retry_after) = state.pickup_ip_limiter.check(client_ip) {
        return Ok(rate_limit_429_response(
            INSTANCE,
            retry_after,
            TOO_MANY_SEARCHES,
        ));
    }

    // Load server-authoritative cart weight & scope strictly outside any SQL transaction.
    let search_ctx = read_cart_pickup_search_context(&state.db, token)
        .await
        .map_err(|err| ApiError::from(err).with_instance(INSTANCE))?;

    // Enforce 30/cart/hour cap.
    if let Err(retry_after) = state.pickup_cart_limiter.check(search_ctx.cart_id) {
        return Ok(rate_limit_429_response(
            INSTANCE,
            retry_after,
            TOO_MANY_SEARCHES,
        ));
    }

    if !search_ctx.has_physical_items {
        return Err(ApiError::from(GelyanError::Validation {
            code: "pickup_point_not_expected".to_owned(),
            message: "virtual carts cannot search pick-up points".to_owned(),
            fields: BTreeMap::new(),
        })
        .with_instance(INSTANCE));
    }

    let carrier_code = query.carrier.trim().to_owned();
    let method_code = query.method.trim().to_owned();
    let country_code = query.country.trim().to_ascii_uppercase();
    let postcode = validate_search_postcode(&country_code, &query.postcode)
        .map_err(|err| ApiError::from(err).with_instance(INSTANCE))?;
    let city = query
        .city
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    // Control characters cannot appear in an XML 1.0 envelope and never belong to a city name
    // (P14C-024).
    if city.as_ref().is_some_and(|c| {
        c.chars().count() > 100
            || c.chars()
                .any(|ch| ch.is_control() || matches!(ch, '\u{FFFE}' | '\u{FFFF}'))
    }) {
        return Err(ApiError::from(GelyanError::Validation {
            code: "invalid_city".to_owned(),
            message: "city must be at most 100 printable characters".to_owned(),
            fields: BTreeMap::from([(
                "city".to_owned(),
                vec!["Saisissez un nom de ville de 100 caractères au plus, sans caractère spécial invisible.".to_owned()],
            )]),
        })
        .with_instance(INSTANCE));
    }

    let carriers = state.registry.shipping_carriers_vec();
    let Some(carrier) = carriers
        .iter()
        .find(|c| c.code() == carrier_code && c.method_supports_pickup_points(&method_code))
    else {
        return Err(ApiError::from(GelyanError::Validation {
            code: "invalid_shipping_method".to_owned(),
            message: "pick-up point search is not supported for this carrier or method".to_owned(),
            fields: BTreeMap::from([(
                "carrier".to_owned(),
                vec!["ce transporteur ou mode ne propose pas de points relais".to_owned()],
            )]),
        })
        .with_instance(INSTANCE));
    };

    // One read of the carrier's configuration for the whole search (P14C-022). Eligibility of
    // (method, country, weight) is evaluated on EVERY search, before any cache read, so a country
    // or mode disabled in the Admin stops being served at once (P14B-014), and a country the mode
    // does not deliver is reported as such, not as a bad postcode (P14B-017).
    let profile = carrier
        .pickup_search_profile(
            search_ctx.channel_id,
            search_ctx.store_id,
            &method_code,
            &country_code,
            search_ctx.total_weight_grams,
        )
        .await
        .map_err(|err| ApiError::from(err).with_instance(INSTANCE))?;
    if !profile.enabled {
        return Err(ApiError::from(GelyanError::ServiceUnavailableCode {
            code: "pickup_search_unavailable".to_owned(),
            message: "pick-up point carrier is currently unavailable".to_owned(),
        })
        .with_instance(INSTANCE));
    }
    if !profile
        .eligible_countries
        .iter()
        .any(|c| c == &country_code)
    {
        return Err(ApiError::from(GelyanError::Validation {
            code: "pickup_country_unavailable".to_owned(),
            message: "this pick-up method does not deliver to the requested country for this cart"
                .to_owned(),
            fields: BTreeMap::from([(
                "country".to_owned(),
                vec![
                    "Ce mode de livraison n’est pas proposé dans ce pays pour votre colis."
                        .to_owned(),
                ],
            )]),
        })
        .with_instance(INSTANCE));
    }
    let weight_band_grams = profile.weight_band_grams;
    let max_results = profile.max_results.clamp(1, 20);
    let normalized_city = city.as_ref().map(|c| c.to_ascii_uppercase());
    let cache_key = PickupSearchCacheKey {
        channel_id: search_ctx.channel_id,
        carrier_code: carrier_code.clone(),
        method_code: method_code.clone(),
        country_code: country_code.clone(),
        postcode: postcode.clone(),
        city: normalized_city,
        weight_band_grams,
        max_results,
        config_version: profile.config_version,
    };

    let today_paris = gelyan_core::pickup::today_in_paris(time::OffsetDateTime::now_utc());
    let raw_points = if let Some(cached) = state.pickup_search_cache.get(&cache_key) {
        cached
    } else {
        // Query using the bucket upper bound (`weight_band_grams >= total_weight_grams`) so every
        // cached point safely supports every cart weight inside the bucket.
        let query_weight = weight_band_grams.max(search_ctx.total_weight_grams);
        let search_req = PickupPointSearch {
            carrier_code: carrier_code.clone(),
            method_code: method_code.clone(),
            country_code: country_code.clone(),
            postcode: postcode.clone(),
            city: city.clone(),
            total_weight_grams: query_weight,
            max_results,
        };
        let fetched = match carrier
            .search_pickup_points(search_ctx.channel_id, search_ctx.store_id, &search_req)
            .await
        {
            Ok(pts) => pts,
            Err(err) => {
                // Never log postcode alongside cart_id, and never expose carrier text.
                return match classify_carrier_error(&err) {
                    Some(CarrierErrorCategory::Rejected) => {
                        Err(ApiError::from(GelyanError::Validation {
                            code: "invalid_postcode".to_owned(),
                            message:
                                "the requested postcode or country was rejected by the carrier"
                                    .to_owned(),
                            fields: BTreeMap::from([(
                                "postcode".to_owned(),
                                vec!["Aucun point relais trouvé pour ce code postal.".to_owned()],
                            )]),
                        })
                        .with_instance(INSTANCE))
                    }
                    Some(
                        CarrierErrorCategory::Unavailable | CarrierErrorCategory::Misconfigured,
                    )
                    | None => Err(ApiError::from(GelyanError::ServiceUnavailableCode {
                        code: "pickup_search_unavailable".to_owned(),
                        message: "pick-up point search is temporarily unavailable".to_owned(),
                    })
                    .with_instance(INSTANCE)),
                };
            }
        };
        state.pickup_search_cache.insert(cache_key, fetched.clone());
        fetched
    };

    // Always re-apply exact cart weight, current Paris 7-day closure rule, and configured cap on read.
    let points: Vec<gelyan_ext::PickupPoint> = raw_points
        .into_iter()
        .filter(|pt| {
            pt.country_code == country_code
                && pt
                    .max_weight_grams
                    .is_none_or(|max_w| search_ctx.total_weight_grams <= max_w)
                && !gelyan_core::pickup::is_closed_for_next_7_days(&pt.closures, today_paris)
        })
        .take(usize::from(max_results))
        .collect();

    let items: Vec<PickupPointSearchItemDto> = points
        .into_iter()
        .map(|pt| {
            let point_kind_str = match pt.point_kind {
                PickupPointKind::Shop => "shop",
                PickupPointKind::Locker => "locker",
                PickupPointKind::Other => "other",
            };
            let opening_hours = format_opening_hours_fr(&pt.opening_hours)
                .into_iter()
                .map(|d| FormattedOpeningDayDto {
                    weekday: d.weekday,
                    day_label: d.day_label,
                    hours_display: d.hours_display,
                })
                .collect();
            let closures = format_closures_fr(&pt.closures)
                .into_iter()
                .map(|c| FormattedClosureDto {
                    from: c.from,
                    to: c.to,
                    display: c.display,
                })
                .collect();
            PickupPointSearchItemDto {
                id: pt.id,
                carrier_code: pt.carrier_code,
                method_code: pt.method_code,
                name: pt.name,
                street_lines: pt.street_lines,
                postcode: pt.postcode,
                city: pt.city,
                country_code: pt.country_code,
                distance_display: pt.distance_meters.map(format_distance_fr),
                distance_meters: pt.distance_meters,
                point_kind: point_kind_str.to_owned(),
                point_kind_label: format_point_kind_fr(pt.point_kind).to_owned(),
                wheelchair_accessible: pt.wheelchair_accessible,
                opening_hours,
                closures,
            }
        })
        .collect();

    Ok(Json(PickupPointSearchResponseDto {
        carrier_code,
        method_code,
        country_code,
        postcode,
        points: items,
    })
    .into_response())
}

/// Select a shipping carrier + method (and optional pick-up point) on the active guest cart.
#[utoipa::path(
    put,
    path = "/api/store/v1/cart/shipping",
    operation_id = "selectCartShipping",
    tag = "storefront",
    request_body = SelectCartShippingRequestDto,
    responses(
        (status = 200, description = "Updated recalculated guest cart with selected shipping method", body = CartResponseDto),
        (status = 404, description = "Cart not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Selected shipping method or pick-up point is not eligible", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "Pick-up point carrier temporarily unavailable", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_cart_shipping(
    State(state): State<AppState>,
    crate::customer::OptionalCustomer(customer): crate::customer::OptionalCustomer,
    headers: HeaderMap,
    Json(body): Json<SelectCartShippingRequestDto>,
) -> Result<Json<CartResponseDto>, ApiError> {
    let token = require_cart_token(&headers)?;
    state.catch_up_cart(Some(token), None).await;
    let carriers = state.registry.shipping_carriers_vec();
    let cart = select_cart_shipping_method_with_pickup_for_customer(
        &state.db,
        token,
        &body.carrier_code,
        &body.method_code,
        body.pickup_point_id.as_deref(),
        body.pickup_country_code.as_deref(),
        None,
        customer.as_ref().map(|c| c.customer_id),
        &carriers,
        state.registry.cart_hooks(),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/cart/shipping"))?;
    Ok(Json(cart.into()))
}

/// Add a product to the guest cart (deduplicated via SHA-256 `custom_options_hash`) and return the full recalculated cart.
#[utoipa::path(
    post,
    path = "/api/store/v1/cart/items",
    operation_id = "addCartItem",
    tag = "storefront",
    request_body = AddCartItemRequestDto,
    responses(
        (status = 200, description = "Updated recalculated guest cart", body = CartResponseDto),
        (status = 404, description = "Product not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error (non-empty `custom_options` are not supported yet; the cumulative line quantity is capped at 10000)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_cart_item(
    State(state): State<AppState>,
    crate::customer::OptionalCustomer(customer): crate::customer::OptionalCustomer,
    headers: HeaderMap,
    Json(body): Json<AddCartItemRequestDto>,
) -> Result<Json<CartResponseDto>, ApiError> {
    let qty = parse_qty(&body.qty)?;
    let custom_options = body
        .custom_options
        .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()));
    let token = extract_cart_token(&headers);
    state.catch_up_cart(token, Some(body.product_id)).await;

    let carriers = state.registry.shipping_carriers_vec();
    let cart = add_cart_item_for_customer(
        &state.db,
        token,
        body.store_code.as_deref(),
        body.product_id,
        qty,
        custom_options,
        customer.as_ref().map(|c| c.customer_id),
        &carriers,
        state.registry.cart_hooks(),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/cart/items"))?;

    Ok(Json(cart.into()))
}

/// Update quantity of an existing cart line and return the full recalculated cart.
#[utoipa::path(
    patch,
    path = "/api/store/v1/cart/items/{item_id}",
    operation_id = "updateCartItem",
    tag = "storefront",
    params(
        ("item_id" = Uuid, Path, description = "Cart item identifier")
    ),
    request_body = UpdateCartItemRequestDto,
    responses(
        (status = 200, description = "Updated recalculated guest cart", body = CartResponseDto),
        (status = 404, description = "Cart or item not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn patch_cart_item(
    State(state): State<AppState>,
    crate::customer::OptionalCustomer(customer): crate::customer::OptionalCustomer,
    headers: HeaderMap,
    Path(item_id): Path<Uuid>,
    Json(body): Json<UpdateCartItemRequestDto>,
) -> Result<Json<CartResponseDto>, ApiError> {
    let token = require_cart_token(&headers)?;
    state.catch_up_cart(Some(token), None).await;
    let qty = parse_qty(&body.qty)?;

    let carriers = state.registry.shipping_carriers_vec();
    let cart = update_cart_item_for_customer(
        &state.db,
        token,
        item_id,
        qty,
        customer.as_ref().map(|c| c.customer_id),
        &carriers,
        state.registry.cart_hooks(),
    )
    .await
    .map_err(|err| {
        ApiError::from(err).with_instance(format!("/api/store/v1/cart/items/{item_id}"))
    })?;

    Ok(Json(cart.into()))
}

/// Remove an item from the guest cart and return the full recalculated cart.
#[utoipa::path(
    delete,
    path = "/api/store/v1/cart/items/{item_id}",
    operation_id = "removeCartItem",
    tag = "storefront",
    params(
        ("item_id" = Uuid, Path, description = "Cart item identifier")
    ),
    responses(
        (status = 200, description = "Updated recalculated guest cart", body = CartResponseDto),
        (status = 404, description = "Cart or item not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_cart_item(
    State(state): State<AppState>,
    crate::customer::OptionalCustomer(customer): crate::customer::OptionalCustomer,
    headers: HeaderMap,
    Path(item_id): Path<Uuid>,
) -> Result<Json<CartResponseDto>, ApiError> {
    let token = require_cart_token(&headers)?;
    state.catch_up_cart(Some(token), None).await;

    let carriers = state.registry.shipping_carriers_vec();
    let cart = remove_cart_item_for_customer(
        &state.db,
        token,
        item_id,
        customer.as_ref().map(|c| c.customer_id),
        &carriers,
        state.registry.cart_hooks(),
    )
    .await
    .map_err(|err| {
        ApiError::from(err).with_instance(format!("/api/store/v1/cart/items/{item_id}"))
    })?;

    Ok(Json(cart.into()))
}

/// Apply or replace a coupon code on the active storefront cart (`cart-price-rules-and-coupons.md §5 & §10`).
#[utoipa::path(
    post,
    path = "/api/store/v1/cart/coupon",
    operation_id = "applyCartCoupon",
    tag = "storefront",
    request_body = ApplyCartCouponRequestDto,
    responses(
        (status = 200, description = "Updated recalculated cart (coupon applied or kept with status `not_applicable`)", body = CartResponseDto),
        (status = 404, description = "Cart not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "`coupon_invalid`, `coupon_expired`, or `coupon_usage_exhausted`", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "`too_many_attempts` (10 failed codes/cart/hour or 30/IP/hour)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_cart_coupon(
    State(state): State<AppState>,
    crate::customer::OptionalCustomer(customer): crate::customer::OptionalCustomer,
    OptionalPeerAddr(peer_addr): OptionalPeerAddr,
    headers: HeaderMap,
    Json(body): Json<ApplyCartCouponRequestDto>,
) -> Result<Json<CartResponseDto>, ApiError> {
    let token = require_cart_token(&headers)?;
    state.catch_up_cart(Some(token), None).await;
    let client_ip = client_ip_from_request(peer_addr, &headers, &state.trusted_proxies)
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    let throttle_key = state.config_service.account_keys().throttle;
    let carriers = state.registry.shipping_carriers_vec();
    let cart = apply_cart_coupon_with_services(
        &state.db,
        &throttle_key,
        token,
        &body.code,
        client_ip,
        customer.as_ref().map(|c| c.customer_id),
        &carriers,
        state.registry.cart_hooks(),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/cart/coupon"))?;

    Ok(Json(cart.into()))
}

/// Remove the active coupon code from the storefront cart and return the freshly recalculated cart.
#[utoipa::path(
    delete,
    path = "/api/store/v1/cart/coupon",
    operation_id = "removeCartCoupon",
    tag = "storefront",
    responses(
        (status = 200, description = "Updated recalculated cart without coupon", body = CartResponseDto),
        (status = 404, description = "Cart not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_cart_coupon(
    State(state): State<AppState>,
    crate::customer::OptionalCustomer(customer): crate::customer::OptionalCustomer,
    headers: HeaderMap,
) -> Result<Json<CartResponseDto>, ApiError> {
    let token = require_cart_token(&headers)?;
    state.catch_up_cart(Some(token), None).await;
    let carriers = state.registry.shipping_carriers_vec();
    let cart = remove_cart_coupon_with_services(
        &state.db,
        token,
        customer.as_ref().map(|c| c.customer_id),
        &carriers,
        state.registry.cart_hooks(),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/cart/coupon"))?;

    Ok(Json(cart.into()))
}

/// Execute FK-safe 3-phase `PlaceOrder` for registered payment providers.
#[utoipa::path(
    post,
    path = "/api/store/v1/checkout/place-order",
    operation_id = "placeOrder",
    tag = "storefront",
    request_body = PlaceOrderRequestDto,
    responses(
        (status = 201, description = "Order placed (pending payment)", body = PlaceOrderResponseDto),
        (status = 409, description = "Checkout closed (checkout_closed, no order created), coupon_usage_exhausted, promotion_usage_exhausted, order_total_zero, price changed, out of stock, product unavailable, or cart already converted", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "Order created but payment initiation failed (retryable; includes order_id, order_number, tracking_token)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_place_order(
    State(state): State<AppState>,
    crate::customer::OptionalCustomer(customer): crate::customer::OptionalCustomer,
    headers: HeaderMap,
    Json(body): Json<PlaceOrderRequestDto>,
) -> Result<(StatusCode, Json<PlaceOrderResponseDto>), ApiError> {
    let token = require_cart_token(&headers)?;
    state.catch_up_cart(Some(token), None).await;
    // An account belongs to one channel: a session of another channel orders as a guest.
    let customer = match customer {
        Some(c) => {
            let channel = gelyan_core::accounts::cart_merge::cart_channel(&state.db, token)
                .await
                .map_err(|err| {
                    ApiError::from(err).with_instance("/api/store/v1/checkout/place-order")
                })?;
            (channel == Some(c.channel_id)).then_some(c)
        }
        None => None,
    };

    // A closed pre-production storefront cannot be bypassed with a fabricated version.
    let cart_store = gelyan_core::accounts::cart_merge::cart_store_id(&state.db, token)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/checkout/place-order"))?;
    let current_terms = match cart_store {
        Some(store_id) => state.current_terms_version_for_store(store_id).await,
        None => state.current_terms_version().await,
    }
    .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/checkout/place-order"))?;
    let expected = current_terms.as_deref().ok_or_else(|| {
        ApiError::from(GelyanError::Conflict {
            code: "checkout_closed".into(),
            message: "checkout is closed".into(),
        })
        .with_instance("/api/store/v1/checkout/place-order")
    })?;
    if body.terms_version.trim() != expected {
        let mut fields = BTreeMap::new();
        fields.insert(
            "terms_version".to_owned(),
            vec![format!(
                "the published terms of sale version is '{expected}'"
            )],
        );
        return Err(ApiError::from(GelyanError::Validation {
            code: "terms_version_mismatch".to_owned(),
            message: "the accepted terms of sale are not the published version".to_owned(),
            fields,
        })
        .with_instance("/api/store/v1/checkout/place-order"));
    }

    let provider_code = body.payment_provider_code.trim().to_owned();
    let payment_provider = state
        .registry
        .payment_provider(&provider_code)
        .ok_or_else(|| {
            let mut fields = BTreeMap::new();
            fields.insert(
                "payment_provider_code".to_owned(),
                vec![format!("unsupported payment provider '{provider_code}'")],
            );
            ApiError::from(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "checkout payload validation failed".to_owned(),
                fields,
            })
            .with_instance("/api/store/v1/checkout/place-order")
        })?;

    // A signed-in customer orders with the account's verified address (spec §3).
    let customer_email = customer
        .as_ref()
        .map_or(body.customer_email, |c| c.email.clone());
    let saved_address = (customer.is_some() && body.save_address).then(|| {
        body.shipping_address
            .clone()
            .unwrap_or_else(|| body.billing_address.clone())
    });
    let input = PlaceOrderInput {
        cart_token: token.to_owned(),
        customer_email,
        customer_first_name: body.customer_first_name,
        customer_last_name: body.customer_last_name,
        billing_address: body.billing_address,
        shipping_address: body.shipping_address,
        buyer_company_name: body.buyer_company_name,
        buyer_siren: body.buyer_siren,
        buyer_vat_number: body.buyer_vat_number,
        payment_provider_code: provider_code,
        terms_accepted: body.terms_accepted,
        terms_version: body.terms_version,
        expected_grand_total: body.expected_grand_total,
        pricing_revision: body.pricing_revision,
    };

    let explicit_shipping = match (
        body.shipping_carrier_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        body.shipping_method_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        (Some(c), Some(m)) => Some((c, m)),
        (None, None) => None,
        _ => {
            let mut fields = BTreeMap::new();
            fields.insert(
                "shipping_method_code".to_owned(),
                vec![
                    "shipping_carrier_code and shipping_method_code must be provided together"
                        .to_owned(),
                ],
            );
            return Err(ApiError::from(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "checkout payload validation failed".to_owned(),
                fields,
            })
            .with_instance("/api/store/v1/checkout/place-order"));
        }
    };

    let carriers = state.registry.shipping_carriers_vec();
    let account = gelyan_core::orders::CheckoutAccount {
        customer_id: customer.as_ref().map(|c| c.customer_id),
        tracking_key: customer
            .is_none()
            .then(|| state.config_service.account_token_key()),
        coupon_subject_key: Some(state.config_service.coupon_subject_key()),
    };
    let pickup_options = PlaceOrderPickupOptions {
        recipient: body.pickup_recipient.map(|r| PickupRecipientInput {
            first_name: r.first_name,
            last_name: r.last_name,
            phone: r.phone,
        }),
        clock_override: None,
        expected_point_id: body.expected_pickup_point_id,
        expected_country_code: body.expected_pickup_country_code,
    };
    let output = place_order_for_storefront_with_pickup(
        &state.db,
        &input,
        payment_provider.as_ref(),
        &carriers,
        explicit_shipping,
        state.registry.checkout_hooks(),
        &account,
        &pickup_options,
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/checkout/place-order"))?;

    // Guardrail (P1.4a / P1.4b): a pick-up point address is NEVER saved to the customer's address book.
    if output.pickup_point_snapshot.is_none()
        && let (Some(c), Some(address)) = (customer.as_ref(), saved_address.as_ref())
    {
        // The order is placed: a failed save never turns it into an error.
        if state
            .accounts
            .save_checkout_address(c.customer_id, address)
            .await
            .is_err()
        {
            tracing::warn!("checkout address was not saved to the address book");
        }
    }

    Ok((StatusCode::CREATED, Json(output.into())))
}

/// Create a serialized retry payment attempt on a pending/failed order (`checkout-and-payment-state-machine.md §6.3`).
#[utoipa::path(
    post,
    path = "/api/store/v1/orders/{id}/payment-attempts",
    operation_id = "createOrderPaymentAttempt",
    tag = "storefront",
    params(
        ("id" = Uuid, Path, description = "Pending order identifier")
    ),
    request_body = CreatePaymentAttemptRequestDto,
    responses(
        (status = 201, description = "Hosted payment attempt created (prior open session expired first)", body = PaymentAttemptResponseDto),
        (status = 403, description = "Invalid tracking token", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Payment attempt already in progress, order already paid, expired, or reservation window exhausted", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error, or `payment_provider_not_retryable` for an offline provider without a hosted payment session (e.g. bank transfer)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_order_payment_attempt(
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
    Json(body): Json<CreatePaymentAttemptRequestDto>,
) -> Result<(StatusCode, Json<PaymentAttemptResponseDto>), ApiError> {
    let instance = format!("/api/store/v1/orders/{order_id}/payment-attempts");
    let provider_code = body.payment_provider_code.trim().to_owned();
    let payment_provider = state
        .registry
        .payment_provider(&provider_code)
        .ok_or_else(|| {
            let mut fields = BTreeMap::new();
            fields.insert(
                "payment_provider_code".to_owned(),
                vec![format!("unsupported payment provider '{provider_code}'")],
            );
            ApiError::from(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "payment retry payload validation failed".to_owned(),
                fields,
            })
            .with_instance(instance.clone())
        })?;

    let input = CreatePaymentAttemptInput {
        order_id,
        tracking_token: body.tracking_token,
        payment_provider_code: provider_code,
        success_url: body.success_url,
        cancel_url: body.cancel_url,
    };

    let output = create_order_payment_attempt(&state.db, &input, payment_provider.as_ref())
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;

    Ok((StatusCode::CREATED, Json(output.into())))
}

#[cfg(test)]
mod comparison_cache_tests {
    use super::{COMPARISON_CACHE_CONTROL, PUBLIC_SSR_CACHE_CONTROL, cache_control_for};

    /// Review P14I-031: a payload showing a comparison is revalidated on every use, still public.
    #[test]
    fn a_shown_comparison_is_always_revalidated() {
        let shown =
            br#"{"omnibus":{"reference_price_display":"80,00 EUR","show_discount_badge":true}}"#;
        let hidden = br#"{"omnibus":{"reference_price_display":null,"show_discount_badge":false}}"#;
        assert_eq!(
            cache_control_for(shown, PUBLIC_SSR_CACHE_CONTROL),
            COMPARISON_CACHE_CONTROL
        );
        assert_eq!(
            cache_control_for(hidden, PUBLIC_SSR_CACHE_CONTROL),
            PUBLIC_SSR_CACHE_CONTROL
        );
        assert_eq!(cache_control_for(shown, "no-cache"), "no-cache");
        assert!(COMPARISON_CACHE_CONTROL.starts_with("public"));
        assert!(!COMPARISON_CACHE_CONTROL.contains("no-store"));
        assert!(!COMPARISON_CACHE_CONTROL.contains("private"));
    }
}
