//! Bounded SOAP 1.1 over HTTPS client shared by carrier crates.

use std::net::IpAddr;
use std::time::Duration;

use gelyan_ext::{CarrierErrorCategory, carrier_error};
use gelyan_types::GelyanError;
use url::Url;

/// Connect timeout (3 s) and total request timeout (6 s) per `docs/specs/pickup-point-carriers.md §3`.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(6);

/// Maximum accepted SOAP response size (512 KiB). Larger payloads are rejected as `Unavailable`.
pub const MAX_RESPONSE_BYTES: usize = 512 * 1024;

/// Build the carrier HTTP client: 3 s connect, 6 s total, zero redirects.
pub fn build_http_client() -> Result<reqwest::Client, GelyanError> {
    build(reqwest::Client::builder())
}

/// Same client for a loopback test origin. It ignores `HTTP_PROXY`, so nothing leaves the machine.
pub fn build_loopback_http_client() -> Result<reqwest::Client, GelyanError> {
    build(reqwest::Client::builder().no_proxy())
}

fn build(builder: reqwest::ClientBuilder) -> Result<reqwest::Client, GelyanError> {
    builder
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("Gelyan/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| carrier_error(CarrierErrorCategory::Unavailable))
}

/// Map an HTTP status that is not a success to a sanitized category.
///
/// `401`/`403` are credential or authorization refusals; other `4xx` (except `408` and `429`,
/// which are transient) are explicit refusals of the request. Only redirects, `5xx`, `408` and
/// `429` count as a transient outage.
#[must_use]
pub fn classify_http_status(status: u16) -> CarrierErrorCategory {
    match status {
        401 | 403 => CarrierErrorCategory::Misconfigured,
        408 | 429 => CarrierErrorCategory::Unavailable,
        400..=499 => CarrierErrorCategory::Rejected,
        _ => CarrierErrorCategory::Unavailable,
    }
}

/// Validate a test-only endpoint whose host is a literal loopback IP address.
///
/// Every other host is refused so merchant credentials can never be redirected off the machine.
/// `env_name` only feeds the configuration error message; `default_path` completes a bare origin.
pub fn parse_loopback_endpoint(
    raw: &str,
    env_name: &str,
    error_code: &str,
    default_path: &str,
) -> Result<String, GelyanError> {
    let trimmed = raw.trim().trim_end_matches('/');
    let invalid = |problem: &str| GelyanError::Validation {
        code: error_code.to_owned(),
        message: format!("{env_name} {problem}"),
        fields: Default::default(),
    };
    let parsed = url::Url::parse(trimmed).map_err(|_| invalid("must be a valid loopback URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(invalid("must use http or https"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid("must not contain credentials"));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(invalid("must not contain a query or a fragment"));
    }
    const NOT_LOOPBACK: &str = "host must be a literal loopback IP (127.0.0.1 or ::1)";
    let host_ip: IpAddr = parsed
        .host_str()
        .ok_or_else(|| invalid("must specify a loopback IP"))?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse()
        .map_err(|_| invalid(NOT_LOOPBACK))?;
    if !host_ip.is_loopback() {
        return Err(invalid(NOT_LOOPBACK));
    }
    if parsed.path() == "/" || parsed.path().is_empty() {
        Ok(format!("{trimmed}{default_path}"))
    } else {
        Ok(trimmed.to_owned())
    }
}

/// HTTP status and bounded body of a SOAP reply.
pub struct SoapReply {
    pub status: u16,
    pub body: Vec<u8>,
}

impl SoapReply {
    #[must_use]
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Execute one bounded SOAP 1.1 POST within `timeout`, body included. No retry, no redirect.
///
/// `service` is a fixed label for the logs. The request, the response and the endpoint are never
/// logged: they carry credentials or the searched postcode. A body that cannot be read in full is
/// `Unavailable` on success, and empty on an HTTP error so the status keeps deciding the category.
///
/// `read_error_body` says whether the carrier explains an HTTP error in its body (a SOAP fault).
/// When it does not, an error reply returns at once with an empty body instead of waiting for a
/// body nobody reads (P14C-030).
pub async fn post_soap(
    client: &reqwest::Client,
    endpoint: &str,
    soap_action: &str,
    envelope: String,
    timeout: Duration,
    service: &'static str,
    read_error_body: bool,
) -> Result<SoapReply, GelyanError> {
    let mut response = client
        .post(endpoint)
        .timeout(timeout)
        .header(reqwest::header::CONTENT_TYPE, "text/xml; charset=utf-8")
        .header("SOAPAction", format!("\"{soap_action}\""))
        .body(envelope)
        .send()
        .await
        .map_err(|err| {
            tracing::warn!(
                timeout = err.is_timeout(),
                connect = err.is_connect(),
                "{service} request failed"
            );
            carrier_error(CarrierErrorCategory::Unavailable)
        })?;

    let status = response.status().as_u16();
    let success = response.status().is_success();
    if !success {
        tracing::warn!(status, "{service} error status");
        if !read_error_body {
            return Ok(SoapReply {
                status,
                body: Vec::new(),
            });
        }
    }
    match read_bounded(&mut response).await {
        Some(body) => Ok(SoapReply { status, body }),
        None if success => {
            tracing::warn!("{service} response unreadable or too large");
            Err(carrier_error(CarrierErrorCategory::Unavailable))
        }
        None => Ok(SoapReply {
            status,
            body: Vec::new(),
        }),
    }
}

async fn read_bounded(response: &mut reqwest::Response) -> Option<Vec<u8>> {
    read_bounded_with_max(response, MAX_RESPONSE_BYTES).await
}

async fn read_bounded_with_max(
    response: &mut reqwest::Response,
    max_bytes: usize,
) -> Option<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|len| !usize::try_from(len).is_ok_and(|n| n <= max_bytes))
    {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}

/// Why a bounded label HTTP call produced no usable reply.
///
/// The distinction between [`Self::BeforeSend`] and [`Self::Ambiguous`] is the only retry gate of
/// the label flow: only a failure that provably happened before any request byte reached the
/// carrier may be retried automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundedHttpFailure {
    /// The endpoint or URL was refused locally (invalid URL or non-http(s) scheme).
    Refused,
    /// The request never reached the carrier: DNS, TCP, TLS, connection refused or connect timeout.
    BeforeSend,
    /// The request may have reached the carrier: timeout after sending, body read failure,
    /// oversized response or an unknown transport error.
    Ambiguous,
}

/// HTTP status and bounded body of a label carrier reply.
pub struct HttpReply {
    pub status: u16,
    pub body: Vec<u8>,
}

impl HttpReply {
    #[must_use]
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Extract the origin (`scheme://host[:port]`) of a loopback test endpoint, or `None`.
///
/// Carrier crates use it to derive the sibling API2/shipping/tracking paths of the same local mock
/// without letting a merchant-supplied value choose an origin.
#[must_use]
pub fn origin_of(endpoint: &str) -> Option<String> {
    let parsed = Url::parse(endpoint.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return None;
    }
    Some(parsed.origin().ascii_serialization())
}

fn classify_transport_failure(err: &reqwest::Error, service: &'static str) -> BoundedHttpFailure {
    let connect = err.is_connect();
    let timeout = err.is_timeout();
    tracing::warn!(
        timeout,
        connect,
        "{service} label request failed before a usable answer"
    );
    if connect {
        BoundedHttpFailure::BeforeSend
    } else {
        BoundedHttpFailure::Ambiguous
    }
}

/// Parameters of one bounded label POST (see [`post_xml_bounded`]).
pub struct XmlPostRequest<'a> {
    pub endpoint: &'a str,
    pub body: String,
    pub timeout: Duration,
    pub max_bytes: usize,
    pub service: &'static str,
    /// `Some("")` adds the SOAP 1.1 `SOAPAction` header; `None` is for Mondial Relay's REST API2.
    pub soap_action: Option<&'a str>,
    /// Whether a non-success status body is read (SOAP faults); `false` returns at once.
    pub read_error_body: bool,
}

/// Execute one bounded label POST with `Content-Type: text/xml`.
///
/// The URL scheme is checked locally (http/https only), redirects are never followed by the
/// carrier clients, and the body is read up to `max_bytes`. `soap_action` adds the SOAP 1.1
/// `SOAPAction` header when present (empty string included) and is `None` for Mondial Relay's
/// REST API2. `read_error_body` mirrors [`post_soap`]: when `false`, a non-success status returns
/// at once with an empty body so the status alone classifies the failure and a slow error body is
/// never awaited.
///
/// No request, response, credential or endpoint is logged; only the fixed `service` label and the
/// timeout/connect flags are traced.
pub async fn post_xml_bounded(
    client: &reqwest::Client,
    request: XmlPostRequest<'_>,
) -> Result<HttpReply, BoundedHttpFailure> {
    let XmlPostRequest {
        endpoint,
        body,
        timeout,
        max_bytes,
        service,
        soap_action,
        read_error_body,
    } = request;
    let parsed = Url::parse(endpoint.trim()).map_err(|_| BoundedHttpFailure::Refused)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(BoundedHttpFailure::Refused);
    }
    let accept = if soap_action.is_some() {
        "text/xml"
    } else {
        "application/xml"
    };
    let mut request = client
        .post(endpoint)
        .timeout(timeout)
        .header(reqwest::header::CONTENT_TYPE, "text/xml; charset=utf-8")
        .header(reqwest::header::ACCEPT, accept)
        .body(body);
    if let Some(action) = soap_action {
        request = request.header("SOAPAction", format!("\"{action}\""));
    }
    let mut response = request
        .send()
        .await
        .map_err(|err| classify_transport_failure(&err, service))?;
    let status = response.status().as_u16();
    let success = response.status().is_success();
    if !success {
        tracing::warn!(status, "{service} label request returned an error status");
        if !read_error_body {
            return Ok(HttpReply {
                status,
                body: Vec::new(),
            });
        }
    }
    match read_bounded_with_max(&mut response, max_bytes).await {
        Some(body) => Ok(HttpReply { status, body }),
        None => {
            tracing::warn!(
                status,
                "{service} label response unreadable or above the size bound"
            );
            if success {
                Err(BoundedHttpFailure::Ambiguous)
            } else {
                Ok(HttpReply {
                    status,
                    body: Vec::new(),
                })
            }
        }
    }
}

/// Download a bounded label PDF from an already allowlisted URL.
///
/// Only `http`/`https` URLs are accepted. Redirects are never followed by the carrier clients; a
/// 3xx is returned as its status for the caller to classify. The caller must pass the loopback
/// no-proxy client when the URL targets a loopback test origin. No URL (which may carry a signed
/// query), body or credential is logged.
pub async fn get_bounded_bytes(
    client: &reqwest::Client,
    url: &str,
    timeout: Duration,
    max_bytes: usize,
    service: &'static str,
) -> Result<HttpReply, BoundedHttpFailure> {
    let parsed = Url::parse(url.trim()).map_err(|_| BoundedHttpFailure::Refused)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(BoundedHttpFailure::Refused);
    }
    let mut response = client
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .map_err(|err| classify_transport_failure(&err, service))?;
    let status = response.status().as_u16();
    let success = response.status().is_success();
    if !success {
        tracing::warn!(status, "{service} PDF download returned an error status");
        return Ok(HttpReply {
            status,
            body: Vec::new(),
        });
    }
    match read_bounded_with_max(&mut response, max_bytes).await {
        Some(body) => Ok(HttpReply { status, body }),
        None => {
            tracing::warn!("{service} PDF response unreadable or above the size bound");
            Err(BoundedHttpFailure::Ambiguous)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(raw: &str) -> Result<String, GelyanError> {
        parse_loopback_endpoint(raw, "GELYAN_X_TEST_ORIGIN", "invalid_x", "/svc")
    }

    #[test]
    fn only_literal_loopback_origins_are_accepted() {
        assert_eq!(
            check("http://127.0.0.1:9").unwrap(),
            "http://127.0.0.1:9/svc"
        );
        assert_eq!(check("http://[::1]:9/").unwrap(), "http://[::1]:9/svc");
        assert_eq!(
            check("http://127.0.0.1:9/a").unwrap(),
            "http://127.0.0.1:9/a"
        );
        for refused in [
            "https://ws.example.com",
            "http://localhost:9",
            "http://127.0.0.1.nip.io:9",
            "http://u:p@127.0.0.1:9",
            "http://127.0.0.1:9/?x=1",
            "ftp://127.0.0.1",
            "http://192.168.1.2",
            "",
        ] {
            assert!(check(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn http_statuses_are_classified() {
        use CarrierErrorCategory::{Misconfigured, Rejected, Unavailable};
        for (status, expected) in [
            (302, Unavailable),
            (400, Rejected),
            (401, Misconfigured),
            (403, Misconfigured),
            (404, Rejected),
            (408, Unavailable),
            (429, Unavailable),
            (500, Unavailable),
            (503, Unavailable),
        ] {
            assert_eq!(classify_http_status(status), expected, "{status}");
        }
    }

    /// Serves one raw answer per connection, written in `chunks` with `pause` between them.
    fn serve_raw(
        chunks: Vec<String>,
        pause: Duration,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = calls.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = stream.read(&mut [0_u8; 4096]);
                for chunk in &chunks {
                    if stream.write_all(chunk.as_bytes()).is_err() {
                        break;
                    }
                    std::thread::sleep(pause);
                }
            }
        });
        (origin, calls)
    }

    async fn post(origin: &str, timeout: Duration) -> Result<SoapReply, GelyanError> {
        let client = build_loopback_http_client().unwrap();
        post_soap(
            &client,
            origin,
            "",
            "<x/>".to_owned(),
            timeout,
            "test",
            true,
        )
        .await
    }

    #[tokio::test]
    async fn redirects_are_not_followed_and_nothing_is_retried() {
        let (target, target_calls) = serve_raw(vec![], Duration::ZERO);
        let (origin, calls) = serve_raw(
            vec![format!(
                "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )],
            Duration::ZERO,
        );
        assert_eq!(post(&origin, REQUEST_TIMEOUT).await.unwrap().status, 302);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(target_calls.load(std::sync::atomic::Ordering::SeqCst), 0);

        let (origin, calls) = serve_raw(vec![], Duration::ZERO);
        assert!(post(&origin, REQUEST_TIMEOUT).await.is_err());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_time_limit_covers_a_dripping_body() {
        let mut chunks = vec!["HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".to_owned()];
        chunks.extend(std::iter::repeat_n("x".to_owned(), 60));
        let (origin, _) = serve_raw(chunks, Duration::from_millis(50));
        let started = std::time::Instant::now();
        assert!(post(&origin, Duration::from_millis(400)).await.is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    /// P14C-030: a carrier that reads no error body does not wait for a slow one.
    #[tokio::test]
    async fn an_unread_error_body_is_not_awaited() {
        let mut chunks = vec!["HTTP/1.1 503 Busy\r\nContent-Length: 1000\r\n\r\n".to_owned()];
        chunks.extend(std::iter::repeat_n("x".to_owned(), 60));
        let (origin, _) = serve_raw(chunks.clone(), Duration::from_millis(50));
        let client = build_loopback_http_client().unwrap();
        let started = std::time::Instant::now();
        let reply = post_soap(
            &client,
            &origin,
            "",
            "<x/>".to_owned(),
            REQUEST_TIMEOUT,
            "test",
            false,
        )
        .await
        .unwrap();
        assert_eq!((reply.status, reply.body.len()), (503, 0));
        assert!(started.elapsed() < Duration::from_secs(1));

        // A carrier that reads its faults still gets the status within its time limit.
        let (origin, _) = serve_raw(chunks, Duration::from_millis(50));
        let reply = post(&origin, Duration::from_millis(400)).await.unwrap();
        assert_eq!((reply.status, reply.body.len()), (503, 0));
    }

    #[tokio::test]
    async fn oversized_bodies_are_refused_with_or_without_a_length() {
        let big = "x".repeat(MAX_RESPONSE_BYTES + 1);
        for head in [
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", big.len()),
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_owned(),
        ] {
            let (origin, _) = serve_raw(vec![head, big.clone()], Duration::ZERO);
            assert!(post(&origin, REQUEST_TIMEOUT).await.is_err());
        }
    }

    #[test]
    fn origins_are_derived_only_from_http_endpoints() {
        assert_eq!(
            origin_of("http://127.0.0.1:12113/Web_Services.asmx").as_deref(),
            Some("http://127.0.0.1:12113")
        );
        assert_eq!(
            origin_of("http://[::1]:12113/").as_deref(),
            Some("http://[::1]:12113")
        );
        assert_eq!(
            origin_of("https://ws.chronopost.fr/shipping-cxf/ShippingServiceWS").as_deref(),
            Some("https://ws.chronopost.fr")
        );
        assert_eq!(origin_of("ftp://127.0.0.1/x"), None);
        assert_eq!(origin_of("not a url"), None);
    }

    /// Serves one raw answer and records the request head.
    fn serve_capture(response: String) -> (String, std::sync::Arc<std::sync::Mutex<String>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let seen_thread = seen.clone();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut raw = Vec::new();
            let mut buf = [0_u8; 4096];
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).into_owned();
                if text.contains("\r\n\r\n") && (n == 0 || text.contains("</x>")) {
                    break;
                }
                if n == 0 {
                    break;
                }
            }
            *seen_thread.lock().unwrap() = String::from_utf8_lossy(&raw).into_owned();
            let _ = stream.write_all(response.as_bytes());
        });
        (origin, seen)
    }

    fn xml_post<'a>(service: &'static str, soap_action: Option<&'a str>) -> XmlPostRequest<'a> {
        XmlPostRequest {
            endpoint: "",
            body: "<x>1</x>".to_owned(),
            timeout: REQUEST_TIMEOUT,
            max_bytes: 1024,
            service,
            soap_action,
            read_error_body: false,
        }
    }

    #[tokio::test]
    async fn bounded_xml_post_sends_content_type_and_optional_soap_action() {
        let ok = "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: 9\r\nConnection: close\r\n\r\n<a>ok</a>";
        let (origin, seen) = serve_capture(ok.to_owned());
        let client = build_loopback_http_client().unwrap();
        let mut request = xml_post("test", None);
        request.endpoint = &origin;
        let reply = post_xml_bounded(&client, request).await.unwrap();
        assert_eq!(
            (reply.status, reply.body.as_slice()),
            (200, b"<a>ok</a>".as_slice())
        );
        let head = seen.lock().unwrap().clone();
        assert!(
            head.to_ascii_lowercase()
                .contains("content-type: text/xml; charset=utf-8")
        );
        assert!(
            head.to_ascii_lowercase()
                .contains("accept: application/xml")
        );
        assert!(!head.contains("SOAPAction"));

        let (origin, seen) = serve_capture(ok.to_owned());
        let mut request = xml_post("test", Some(""));
        request.endpoint = &origin;
        let reply = post_xml_bounded(&client, request).await.unwrap();
        assert_eq!(reply.status, 200);
        let head = seen.lock().unwrap().clone();
        assert!(
            head.to_ascii_lowercase().contains("soapaction: \"\""),
            "{head}"
        );
        assert!(head.to_ascii_lowercase().contains("accept: text/xml"));
    }

    #[tokio::test]
    async fn bounded_xml_post_classifies_transport_and_size_failures() {
        let client = build_loopback_http_client().unwrap();

        // Connection refused before any byte was sent -> BeforeSend.
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed = format!("http://{}", probe.local_addr().unwrap());
        drop(probe);
        let mut request = xml_post("test", None);
        request.endpoint = &closed;
        assert_eq!(
            post_xml_bounded(&client, request).await.err(),
            Some(BoundedHttpFailure::BeforeSend)
        );

        // Unsupported or malformed endpoint -> Refused, never a request.
        let mut request = xml_post("test", None);
        request.endpoint = "ftp://127.0.0.1:9/x";
        assert_eq!(
            post_xml_bounded(&client, request).await.err(),
            Some(BoundedHttpFailure::Refused)
        );

        // Oversized successful body -> Ambiguous (the carrier may have processed the request).
        let big = "x".repeat(2048);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            big.len(),
            big
        );
        let (origin, _) = serve_raw(vec![resp], Duration::ZERO);
        let mut request = xml_post("test", None);
        request.endpoint = &origin;
        request.max_bytes = 1024;
        assert_eq!(
            post_xml_bounded(&client, request).await.err(),
            Some(BoundedHttpFailure::Ambiguous)
        );

        // A dripping body past the total timeout -> Ambiguous.
        let mut chunks = vec!["HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".to_owned()];
        chunks.extend(std::iter::repeat_n("x".to_owned(), 60));
        let (origin, _) = serve_raw(chunks, Duration::from_millis(50));
        let mut request = xml_post("test", None);
        request.endpoint = &origin;
        request.timeout = Duration::from_millis(300);
        assert_eq!(
            post_xml_bounded(&client, request).await.err(),
            Some(BoundedHttpFailure::Ambiguous)
        );
    }

    #[tokio::test]
    async fn bounded_get_returns_status_and_refuses_other_schemes() {
        let client = build_loopback_http_client().unwrap();
        let pdf = b"%PDF-1.4\nfake fixture\n%%EOF\n";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/pdf\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            pdf.len(),
            String::from_utf8_lossy(pdf)
        );
        let (origin, calls) = serve_raw(vec![resp], Duration::ZERO);
        let url = format!("{origin}/etiquette/1.pdf");
        let reply = get_bounded_bytes(&client, &url, REQUEST_TIMEOUT, 1024, "test")
            .await
            .unwrap();
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body, pdf);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        // A redirect is returned, never followed (the client has no redirect policy).
        let target = "http://127.0.0.1:1/never";
        let redirect = format!(
            "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let (origin, _) = serve_raw(vec![redirect], Duration::ZERO);
        let reply = get_bounded_bytes(
            &client,
            &format!("{origin}/etiquette/1.pdf"),
            REQUEST_TIMEOUT,
            1024,
            "test",
        )
        .await
        .unwrap();
        assert_eq!(reply.status, 302);
        assert!(reply.body.is_empty());

        assert_eq!(
            get_bounded_bytes(&client, "file:///etc/passwd", REQUEST_TIMEOUT, 1024, "test")
                .await
                .err(),
            Some(BoundedHttpFailure::Refused)
        );
    }
}
