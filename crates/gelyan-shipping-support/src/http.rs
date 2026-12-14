//! Bounded SOAP 1.1 over HTTPS client shared by carrier crates.

use std::net::IpAddr;
use std::time::Duration;

use gelyan_ext::{CarrierErrorCategory, carrier_error};
use gelyan_types::GelyanError;

/// Connect timeout (3 s) and total request timeout (6 s) per `docs/specs/pickup-point-carriers.md §3`.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(6);

/// Maximum accepted SOAP response size (512 KiB). Larger payloads are rejected as `Unavailable`.
pub const MAX_RESPONSE_BYTES: usize = 512 * 1024;

/// Build the carrier HTTP client: 3 s connect, 6 s total, zero redirects.
pub fn build_http_client() -> Result<reqwest::Client, GelyanError> {
    reqwest::Client::builder()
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

/// Execute one bounded SOAP 1.1 POST. No retry, no redirect.
///
/// `service` is a fixed label for the logs. The request, the response and the endpoint are never
/// logged: they carry credentials or the searched postcode. A body that cannot be read in full is
/// `Unavailable` on success, and empty on an HTTP error so the status keeps deciding the category.
pub async fn post_soap(
    client: &reqwest::Client,
    endpoint: &str,
    soap_action: &str,
    envelope: String,
    service: &'static str,
) -> Result<SoapReply, GelyanError> {
    let mut response = client
        .post(endpoint)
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
    if response
        .content_length()
        .is_some_and(|len| !usize::try_from(len).is_ok_and(|n| n <= MAX_RESPONSE_BYTES))
    {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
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
}
