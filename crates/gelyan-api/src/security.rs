//! HTTP security primitives for Gelyan Admin & Storefront APIs:
//! - Anti-CSRF custom header guard (`X-Gelyan-Client`) on all mutating Admin requests
//! - `HttpOnly; SameSite=Lax` Admin session cookie parser, formatter & Axum extractor
//! - Trusted-proxy client IP extraction (`GELYAN_TRUSTED_PROXIES`, ignoring forged `X-Forwarded-For`)
//! - Bounded in-memory fixed-window per-IP rate limiting

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{ConnectInfo, FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, Request, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use gelyan_core::{AuthenticatedAdminSession, verify_admin_session};
use gelyan_types::{GelyanError, ProblemDetails};
use ipnet::IpNet;

use crate::{ApiError, AppState};

/// Name of the `HttpOnly` Admin session cookie.
pub const ADMIN_SESSION_COOKIE: &str = "gelyan_admin_session";

/// Cookie path scoping the Admin session cookie strictly to `/api/admin`.
pub const ADMIN_SESSION_COOKIE_PATH: &str = "/api/admin";

/// Mandatory anti-CSRF header required on EVERY mutating Admin request (`POST`/`PUT`/`PATCH`/`DELETE`).
pub const CSRF_CLIENT_HEADER: &str = "x-gelyan-client";

/// Default trusted proxy allowlist (`127.0.0.1/32` and `::1/128` for local Node SSR / reverse proxy).
pub const DEFAULT_TRUSTED_PROXIES: &str = "127.0.0.1/32,::1/128";

/// Allowlist of trusted reverse-proxy / SSR-server CIDR ranges permitted to supply `X-Forwarded-For`.
#[derive(Debug, Clone)]
pub struct TrustedProxies {
    cidrs: Vec<IpNet>,
}

impl Default for TrustedProxies {
    fn default() -> Self {
        Self {
            cidrs: vec![
                IpNet::from(IpAddr::V4(Ipv4Addr::LOCALHOST)),
                IpNet::from(IpAddr::V6(Ipv6Addr::LOCALHOST)),
            ],
        }
    }
}

impl TrustedProxies {
    /// Empty allowlist (never trusts `X-Forwarded-For` from any peer).
    #[must_use]
    pub fn none() -> Self {
        Self { cidrs: Vec::new() }
    }

    /// Parse comma-separated IP addresses or CIDRs (e.g. `"127.0.0.1/32,::1/128,10.0.0.0/8"`).
    pub fn parse(raw: &str) -> Result<Self, GelyanError> {
        let mut cidrs = Vec::new();
        for entry in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let net = if let Ok(net) = entry.parse::<IpNet>() {
                net
            } else if let Ok(ip) = entry.parse::<IpAddr>() {
                IpNet::from(ip)
            } else {
                return Err(GelyanError::Validation {
                    code: "invalid_trusted_proxies".to_owned(),
                    message: format!("invalid IP or CIDR in GELYAN_TRUSTED_PROXIES: '{entry}'"),
                    fields: Default::default(),
                });
            };
            cidrs.push(net);
        }
        Ok(Self { cidrs })
    }

    /// Returns `true` if `ip` matches any configured trusted proxy CIDR.
    #[must_use]
    pub fn is_trusted(&self, ip: IpAddr) -> bool {
        self.cidrs.iter().any(|net| net.contains(&ip))
    }

    /// Extract the real client IP address using secure right-to-left `X-Forwarded-For` resolution:
    ///
    /// 1. If the direct TCP `peer_ip` is NOT in `self.cidrs`, `X-Forwarded-For` is **completely
    ///    ignored** (prevents remote clients from spoofing their IP).
    /// 2. If `peer_ip` IS trusted, walk `X-Forwarded-For` entries from **right to left** (closest
    ///    hop to farthest hop), skipping trusted proxies, and return the first untrusted IP.
    /// 3. If `X-Forwarded-For` is absent, malformed, or contains only trusted proxies, fall back
    ///    to `peer_ip`.
    #[must_use]
    pub fn extract_client_ip(&self, peer_ip: IpAddr, x_forwarded_for: Option<&str>) -> IpAddr {
        if !self.is_trusted(peer_ip) {
            return peer_ip;
        }
        let Some(xff) = x_forwarded_for else {
            return peer_ip;
        };

        for raw_hop in xff.rsplit(',').map(str::trim).filter(|s| !s.is_empty()) {
            let Ok(hop_ip) = raw_hop.parse::<IpAddr>() else {
                // Stop on malformed entry rather than trusting attacker-controlled text further left.
                return peer_ip;
            };
            if !self.is_trusted(hop_ip) {
                return hop_ip;
            }
        }

        peer_ip
    }
}

/// Extract the validated client IP from an Axum request using [`TrustedProxies`].
#[must_use]
pub fn client_ip_from_request(
    peer_addr: Option<SocketAddr>,
    headers: &HeaderMap,
    trusted_proxies: &TrustedProxies,
) -> Option<IpAddr> {
    let peer_ip = peer_addr?.ip();
    let xff = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok());
    Some(trusted_proxies.extract_client_ip(peer_ip, xff))
}

/// Optional peer [`SocketAddr`] extractor reading [`ConnectInfo<SocketAddr>`] from request extensions
/// without failing when tests invoke routers via `tower::ServiceExt::oneshot`.
#[derive(Debug, Clone, Copy)]
pub struct OptionalPeerAddr(pub Option<SocketAddr>);

impl<S: Send + Sync> FromRequestParts<S> for OptionalPeerAddr {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let addr = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(addr)| *addr);
        Ok(Self(addr))
    }
}

/// Bounded in-memory fixed-window per-IP rate limiter.
#[derive(Debug)]
pub struct IpRateLimiter {
    max_requests: u32,
    window: Duration,
    max_tracked_ips: usize,
    buckets: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl IpRateLimiter {
    #[must_use]
    pub fn new(max_requests: u32, window: Duration) -> Self {
        Self::with_capacity(max_requests, window, 16_384)
    }

    /// Limiter tracking at most `max_tracked_ips` distinct IPs (memory bound).
    #[must_use]
    pub fn with_capacity(max_requests: u32, window: Duration, max_tracked_ips: usize) -> Self {
        Self {
            max_requests: max_requests.max(1),
            window,
            max_tracked_ips: max_tracked_ips.max(8),
            buckets: Mutex::new(HashMap::new()),
        }
    }

    #[cfg(test)]
    fn tracked_ips(&self) -> usize {
        self.buckets.lock().map(|m| m.len()).unwrap_or(0)
    }

    /// Check and consume one request quota unit for `ip`.
    ///
    /// Returns `Ok(())` when allowed or `Err(retry_after_secs)` when throttled.
    pub fn check(&self, ip: IpAddr) -> Result<(), u64> {
        let now = Instant::now();
        let Ok(mut map) = self.buckets.lock() else {
            // Never panic on poisoned lock in production; fail open only on mutex poison.
            return Ok(());
        };

        if map.len() >= self.max_tracked_ips && !map.contains_key(&ip) {
            map.retain(|_, (_, started)| now.duration_since(*started) < self.window);
            // Hard memory bound: if every tracked window is still active (e.g. a flood of
            // distinct source IPs), evict the oldest windows instead of growing without limit.
            if map.len() >= self.max_tracked_ips {
                let excess = map.len() + 1 - self.max_tracked_ips;
                let mut by_age: Vec<(IpAddr, Instant)> = map
                    .iter()
                    .map(|(ip, (_, started))| (*ip, *started))
                    .collect();
                by_age.sort_by_key(|(_, started)| *started);
                for (old_ip, _) in by_age
                    .into_iter()
                    .take(excess.max(self.max_tracked_ips / 8))
                {
                    map.remove(&old_ip);
                }
            }
        }

        let entry = map.entry(ip).or_insert((0, now));
        let elapsed = now.duration_since(entry.1);
        if elapsed >= self.window {
            *entry = (1, now);
            return Ok(());
        }

        if entry.0 >= self.max_requests {
            let remaining = self.window.saturating_sub(elapsed).as_secs().max(1);
            return Err(remaining);
        }

        entry.0 += 1;
        Ok(())
    }
}

/// Bounded in-memory fixed-window per-key rate limiter (used for per-cart pick-up search caps).
#[derive(Debug)]
pub struct KeyRateLimiter<K: Eq + std::hash::Hash + Copy> {
    max_requests: u32,
    window: Duration,
    max_tracked_keys: usize,
    buckets: Mutex<HashMap<K, Vec<Instant>>>,
}

impl<K: Eq + std::hash::Hash + Copy> KeyRateLimiter<K> {
    #[must_use]
    pub fn new(max_requests: u32, window: Duration) -> Self {
        Self::with_capacity(max_requests, window, 16_384)
    }

    #[must_use]
    pub fn with_capacity(max_requests: u32, window: Duration, max_tracked_keys: usize) -> Self {
        Self {
            max_requests: max_requests.max(1),
            window,
            max_tracked_keys: max_tracked_keys.max(8),
            buckets: Mutex::new(HashMap::new()),
        }
    }

    pub fn check(&self, key: K) -> Result<(), u64> {
        self.check_at(key, Instant::now())
    }

    fn check_at(&self, key: K, now: Instant) -> Result<(), u64> {
        let Ok(mut map) = self.buckets.lock() else {
            return Ok(());
        };
        if map.len() >= self.max_tracked_keys && !map.contains_key(&key) {
            map.retain(|_, times| times.iter().any(|t| now.duration_since(*t) < self.window));
            while map.len() >= self.max_tracked_keys {
                let oldest = map
                    .iter()
                    .filter_map(|(k, times)| times.first().map(|first| (*k, *first)))
                    .min_by_key(|(_, first)| *first);
                let Some((old_k, _)) = oldest else {
                    break;
                };
                map.remove(&old_k);
            }
        }
        let entry = map.entry(key).or_default();
        entry.retain(|at| now.duration_since(*at) < self.window);
        if entry.len() >= self.max_requests as usize {
            let oldest = entry.first().copied().unwrap_or(now);
            let elapsed = now.duration_since(oldest);
            let remaining = self.window.saturating_sub(elapsed).as_secs().max(1);
            return Err(remaining);
        }
        entry.push(now);
        Ok(())
    }
}

/// Middleware enforcing trusted-proxy rate limiting on Admin login requests.
pub async fn rate_limit_admin_login(
    State(state): State<AppState>,
    request: Request<Body>,
    next: Next,
) -> Response {
    enforce_rate_limit(
        &state.trusted_proxies,
        &state.admin_login_limiter,
        request,
        next,
    )
    .await
}

/// Middleware enforcing trusted-proxy rate limiting on general API endpoints.
pub async fn rate_limit_api(
    State(state): State<AppState>,
    request: Request<Body>,
    next: Next,
) -> Response {
    enforce_rate_limit(&state.trusted_proxies, &state.api_limiter, request, next).await
}

pub async fn rate_limit_withdrawals(
    State(state): State<AppState>,
    request: Request<Body>,
    next: Next,
) -> Response {
    enforce_rate_limit(
        &state.trusted_proxies,
        &state.withdrawal_limiter,
        request,
        next,
    )
    .await
}

/// Per-IP limit on privacy intake and capability endpoints (10/min).
pub async fn rate_limit_privacy(
    State(state): State<AppState>,
    request: Request<Body>,
    next: Next,
) -> Response {
    enforce_rate_limit(
        &state.trusted_proxies,
        &state.privacy_limiter,
        request,
        next,
    )
    .await
}

/// How long a callback waits for a free slot. KulaMail repeats one that is refused.
const CALLBACK_WAIT: Duration = Duration::from_secs(2);

/// Rate and concurrency limits of the public callback route, before any storage access. The answer
/// says nothing about the address that was called.
pub async fn limit_callbacks(
    State(state): State<AppState>,
    request: Request<Body>,
    next: Next,
) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| *addr);
    let ip = client_ip_from_request(peer, request.headers(), &state.trusted_proxies)
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    let wait = match state.callback_limiter.check(ip) {
        Err(seconds) => Some(seconds),
        Ok(()) => match tokio::time::timeout(CALLBACK_WAIT, state.callback_slots.acquire()).await {
            Ok(Ok(_slot)) => return next.run(request).await,
            _ => Some(CALLBACK_WAIT.as_secs()),
        },
    };
    ApiError::from(GelyanError::TooManyRequests {
        code: "rate_limited".to_owned(),
        message: "too many requests; please retry shortly".to_owned(),
        retry_after_secs: wait,
    })
    .with_instance(gelyan_core::mail::kulamail::connection::CALLBACK_PATH.to_owned())
    .into_response()
}

/// Privacy responses are never stored by a cache and never leak a referrer.
pub async fn privacy_response_headers(request: Request<Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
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

async fn enforce_rate_limit(
    trusted_proxies: &TrustedProxies,
    limiter: &IpRateLimiter,
    request: Request<Body>,
    next: Next,
) -> Response {
    let peer_addr = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| *addr);
    let client_ip = client_ip_from_request(peer_addr, request.headers(), trusted_proxies)
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));

    if let Err(retry_after) = limiter.check(client_ip) {
        let path = request.uri().path().to_owned();
        return ApiError::from(GelyanError::TooManyRequests {
            code: "rate_limited".to_owned(),
            message: "too many requests; please retry shortly".to_owned(),
            retry_after_secs: Some(retry_after),
        })
        .with_instance(path)
        .into_response();
    }

    next.run(request).await
}

/// Validate that a client-supplied `X-Gelyan-Client` anti-CSRF header token is non-empty
/// and consists of safe ASCII identifier characters.
#[must_use]
pub fn is_valid_csrf_client_header(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 64
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Default Content-Security-Policy applied to API / non-HTML responses (`S8`).
pub const API_DEFAULT_CSP: &str = "default-src 'none'; frame-ancestors 'none'";

/// Middleware applying baseline HTTP security headers across every response (`S8`) without
/// overwriting stricter or handler-specific policies (such as `/admin/*` SPA CSP &
/// `Referrer-Policy: same-origin` set by `static_admin`).
pub async fn apply_default_security_headers(request: Request<Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers
        .entry(header::X_CONTENT_TYPE_OPTIONS)
        .or_insert_with(|| HeaderValue::from_static("nosniff"));
    headers
        .entry(header::X_FRAME_OPTIONS)
        .or_insert_with(|| HeaderValue::from_static("DENY"));
    headers
        .entry(header::REFERRER_POLICY)
        .or_insert_with(|| HeaderValue::from_static("no-referrer"));
    headers
        .entry(header::CONTENT_SECURITY_POLICY)
        .or_insert_with(|| HeaderValue::from_static(API_DEFAULT_CSP));
    response
}

/// Anti-CSRF middleware applied to EVERY `/api/admin/v1/*` route:
/// rejects any mutating HTTP method (`POST`, `PUT`, `PATCH`, `DELETE`) lacking a valid
/// `X-Gelyan-Client` header with `403 Forbidden` (`urn:gelyan:error:csrf_header_missing`).
pub async fn require_admin_csrf_header(request: Request<Body>, next: Next) -> Response {
    let is_mutating = matches!(
        *request.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    );

    if is_mutating {
        let valid = request
            .headers()
            .get(CSRF_CLIENT_HEADER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(is_valid_csrf_client_header);

        if !valid {
            let path = request.uri().path().to_owned();
            let problem = ProblemDetails::new("csrf_header_missing", "Forbidden", 403)
                .with_detail(
                    "mutating Admin API requests require a valid X-Gelyan-Client anti-CSRF header",
                )
                .with_instance(path);
            return ApiError::from_problem(problem).into_response();
        }
    }

    next.run(request).await
}

/// Extract the raw `gelyan_admin_session` cookie value from HTTP `Cookie` headers.
#[must_use]
pub fn extract_admin_session_cookie(headers: &HeaderMap) -> Option<String> {
    for raw in headers.get_all(header::COOKIE) {
        let Ok(cookie_header) = raw.to_str() else {
            continue;
        };
        for part in cookie_header.split(';') {
            let trimmed = part.trim();
            if let Some((name, val)) = trimmed.split_once('=')
                && name.trim() == ADMIN_SESSION_COOKIE
            {
                let value = val.trim();
                if !value.is_empty() {
                    return Some(value.to_owned());
                }
            }
        }
    }
    None
}

/// Admin responses may contain customer, account or configuration data.
pub async fn disable_admin_cache(request: Request<Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Whether a storefront path (relative to `/api/store/v1`, or absolute) serves cart-bound or
/// order-bound data that must never be stored by a browser or an intermediary cache.
#[must_use]
pub fn is_private_storefront_path(path: &str) -> bool {
    let relative = path.strip_prefix("/api/store/v1").unwrap_or(path);
    relative == "/cart"
        || relative.starts_with("/cart/")
        || relative.starts_with("/checkout/")
        || relative == "/pickup-points"
        || relative.starts_with("/orders/")
}

/// Outermost storefront layer: `Cache-Control: no-store` on EVERY response of a cart, checkout,
/// pick-up or order route — successes and early rejections from the account guard or the rate
/// limiter alike (P14B-015). Public routes such as `/resolve` keep their own cache policy.
pub async fn no_store_private_storefront(request: Request<Body>, next: Next) -> Response {
    let private = is_private_storefront_path(request.uri().path());
    let mut response = next.run(request).await;
    if private {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// Build the `Set-Cookie` header value establishing an Admin session (`HttpOnly; SameSite=Lax`).
pub fn build_session_set_cookie(
    token: &str,
    max_age_secs: i64,
    secure: bool,
) -> Result<HeaderValue, GelyanError> {
    let secure_attr = if secure { "; Secure" } else { "" };
    let max_age = max_age_secs.max(0);
    let raw = format!(
        "{ADMIN_SESSION_COOKIE}={token}; Path={ADMIN_SESSION_COOKIE_PATH}; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure_attr}"
    );
    HeaderValue::from_str(&raw).map_err(|err| GelyanError::Internal {
        message: format!("failed to construct Set-Cookie header: {err}"),
    })
}

/// Build the `Set-Cookie` header value clearing the Admin session cookie immediately.
pub fn build_clear_session_cookie(secure: bool) -> Result<HeaderValue, GelyanError> {
    build_session_set_cookie("", 0, secure)
}

/// Axum extractor enforcing an authenticated Admin session via the `HttpOnly` cookie.
///
/// Rejects missing, expired, or revoked sessions with `401 Unauthorized`
/// (`urn:gelyan:error:unauthorized`).
#[derive(Debug, Clone)]
pub struct AuthenticatedAdmin {
    pub session: AuthenticatedAdminSession,
    pub raw_token: String,
}

impl FromRequestParts<AppState> for AuthenticatedAdmin {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let path = parts.uri.path().to_owned();
        let Some(raw_token) = extract_admin_session_cookie(&parts.headers) else {
            return Err(ApiError::from(GelyanError::Unauthorized {
                message: "admin authentication required".to_owned(),
            })
            .with_instance(path));
        };

        let verified = verify_admin_session(&state.db, &raw_token)
            .await
            .map_err(|err| ApiError::from(err).with_instance(path.clone()))?;

        let Some(session) = verified else {
            return Err(ApiError::from(GelyanError::Unauthorized {
                message: "invalid, expired, or revoked admin session".to_owned(),
            })
            .with_instance(path));
        };

        Ok(Self { session, raw_token })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusted_proxy_ignores_forged_xff_from_untrusted_peer_and_parses_right_to_left() {
        let trusted = TrustedProxies::parse("127.0.0.1/32,::1/128,10.0.0.0/8").unwrap();
        let remote_attacker = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 99));
        let local_proxy = IpAddr::V4(Ipv4Addr::LOCALHOST);

        // Untrusted peer sending forged X-Forwarded-For -> MUST ignore XFF and return peer IP!
        assert_eq!(
            trusted.extract_client_ip(remote_attacker, Some("203.0.113.5")),
            remote_attacker
        );

        // Trusted loopback proxy forwarding real shopper IP (with attacker-prepended spoofed leftmost IP)
        // Right-to-left scan skips trusted 10.0.1.5 and picks 203.0.113.42, ignoring spoofed 1.2.3.4!
        assert_eq!(
            trusted.extract_client_ip(local_proxy, Some("1.2.3.4, 203.0.113.42, 10.0.1.5")),
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 42))
        );

        // Trusted proxy with malformed XFF falls back safely to peer_ip
        assert_eq!(
            trusted.extract_client_ip(local_proxy, Some("203.0.113.42, not-an-ip")),
            local_proxy
        );
    }

    #[test]
    fn rate_limiter_memory_stays_bounded_under_ip_flood() {
        let limiter = IpRateLimiter::with_capacity(5, Duration::from_secs(60), 64);
        for i in 0..10_000_u32 {
            let ip = IpAddr::V4(Ipv4Addr::from(0x0A00_0000 + i));
            assert!(limiter.check(ip).is_ok());
        }
        assert!(limiter.tracked_ips() <= 64);
    }

    #[test]
    fn key_rate_limiter_uses_a_rolling_window() {
        let limiter = KeyRateLimiter::new(5, Duration::from_secs(3600));
        let start = Instant::now();
        assert!(limiter.check_at(1_u8, start).is_ok());
        // Four requests 59 minutes later: five messages in the last hour.
        for offset in 0..4 {
            assert!(
                limiter
                    .check_at(1_u8, start + Duration::from_secs(59 * 60 + offset))
                    .is_ok()
            );
        }
        // One minute later the first message falls out of the rolling hour.
        assert!(
            limiter
                .check_at(1_u8, start + Duration::from_secs(61 * 60))
                .is_ok()
        );
        // A fixed-window limiter would have reset here and accepted the second message. The
        // five messages at 10:59 and 11:01 are still within the same rolling hour.
        assert!(
            limiter
                .check_at(1_u8, start + Duration::from_secs(61 * 60 + 1))
                .is_err()
        );
    }

    #[test]
    fn cookie_parser_extracts_admin_session_cleanly() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("other=1; gelyan_admin_session=tok_abc123; foo=bar"),
        );
        assert_eq!(
            extract_admin_session_cookie(&headers).as_deref(),
            Some("tok_abc123")
        );
    }
}
