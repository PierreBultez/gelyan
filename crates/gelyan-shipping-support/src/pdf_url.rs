//! Allowlisted resolution of the Mondial Relay API2 label PDF URL.
//!
//! The carrier returns an absolute URL in `Label/Output`. Downloading whatever URL a response
//! contains would let a compromised or misconfigured answer point Gelyan at an arbitrary host.
//! This module accepts only the official Mondial Relay hosts (upgrading `http` to `https`), or the
//! exact loopback origin used by the local test mock. Userinfo, fragments, non-http(s) schemes,
//! non-default ports and other hosts are refused; redirects are never followed by the HTTP client.

use std::net::IpAddr;

use url::Url;

/// Official Mondial Relay hosts allowed to serve a generated label PDF.
pub const MONDIAL_RELAY_PDF_HOSTS: [&str; 3] = [
    "connect-api.mondialrelay.com",
    "connect-api-sandbox.mondialrelay.com",
    "connect.mondialrelay.com",
];

/// Why a PDF URL returned by Mondial Relay was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfUrlRejection {
    Empty,
    Invalid,
    UnsupportedScheme,
    Credentials,
    Fragment,
    HostNotAllowed,
    BadPort,
}

fn is_loopback_host(host: &str) -> bool {
    let raw = host.trim_start_matches('[').trim_end_matches(']');
    raw.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Resolve the API2 PDF URL to the only URL Gelyan will download.
///
/// * Official allowlisted hosts are always upgraded to `https` (and their default port normalised).
/// * In test mode (`loopback_origin` = the validated test origin, e.g. `http://127.0.0.1:12113`),
///   an URL on exactly that scheme, host and port is accepted unchanged (loopback stays `http`).
/// * Every other absolute URL is refused. A relative URL is refused (`Invalid`).
pub fn resolve_mondial_relay_pdf_url(
    raw: &str,
    loopback_origin: Option<&str>,
) -> Result<String, PdfUrlRejection> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(PdfUrlRejection::Empty);
    }
    let mut url = Url::parse(trimmed).map_err(|_| PdfUrlRejection::Invalid)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(PdfUrlRejection::UnsupportedScheme);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(PdfUrlRejection::Credentials);
    }
    if url.fragment().is_some() {
        return Err(PdfUrlRejection::Fragment);
    }
    let host = url
        .host_str()
        .ok_or(PdfUrlRejection::Invalid)?
        .to_ascii_lowercase();

    if let Some(origin) = loopback_origin {
        let origin_url = Url::parse(origin.trim()).map_err(|_| PdfUrlRejection::HostNotAllowed)?;
        let origin_host = origin_url
            .host_str()
            .ok_or(PdfUrlRejection::HostNotAllowed)?;
        let exact_origin = matches!(origin_url.scheme(), "http" | "https")
            && is_loopback_host(origin_host)
            && origin_url.scheme() == url.scheme()
            && origin_host.eq_ignore_ascii_case(&host)
            && origin_url.port_or_known_default() == url.port_or_known_default();
        if exact_origin {
            return Ok(url.to_string());
        }
    }

    if !MONDIAL_RELAY_PDF_HOSTS.contains(&host.as_str()) {
        return Err(PdfUrlRejection::HostNotAllowed);
    }
    let default_port = if url.scheme() == "http" { 80 } else { 443 };
    if url.port().is_some_and(|port| port != default_port) {
        return Err(PdfUrlRejection::BadPort);
    }
    if url.scheme() == "http" {
        url.set_scheme("https")
            .map_err(|_| PdfUrlRejection::Invalid)?;
        url.set_port(None).map_err(|_| PdfUrlRejection::Invalid)?;
    } else if url.port() == Some(443) {
        url.set_port(None).map_err(|_| PdfUrlRejection::Invalid)?;
    }
    Ok(url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn official_hosts_are_upgraded_to_https_and_keep_path_and_query() {
        for host in MONDIAL_RELAY_PDF_HOSTS {
            let http = format!("http://{host}//BDTEST/etiquette/label.pdf?ens=BD&exp=1&crc=ABC");
            let resolved = resolve_mondial_relay_pdf_url(&http, None).unwrap();
            assert!(
                resolved.starts_with(&format!("https://{host}//")),
                "{resolved}"
            );
            assert!(resolved.contains("?ens=BD&exp=1&crc=ABC"), "{resolved}");
            let https = format!("https://{host}/label.pdf");
            assert_eq!(
                resolve_mondial_relay_pdf_url(&https, None).unwrap(),
                format!("https://{host}/label.pdf")
            );
        }
        // Default ports are normalised; non-default ports are refused.
        assert_eq!(
            resolve_mondial_relay_pdf_url("http://connect.mondialrelay.com:80/x.pdf", None)
                .unwrap(),
            "https://connect.mondialrelay.com/x.pdf"
        );
        assert_eq!(
            resolve_mondial_relay_pdf_url("https://connect.mondialrelay.com:443/x.pdf", None)
                .unwrap(),
            "https://connect.mondialrelay.com/x.pdf"
        );
        for bad in [
            "http://connect.mondialrelay.com:8080/x.pdf",
            "https://connect.mondialrelay.com:8443/x.pdf",
        ] {
            assert_eq!(
                resolve_mondial_relay_pdf_url(bad, None),
                Err(PdfUrlRejection::BadPort),
                "{bad}"
            );
        }
    }

    #[test]
    fn unsafe_urls_are_refused() {
        for (raw, expected) in [
            ("", PdfUrlRejection::Empty),
            ("/etiquette/label.pdf", PdfUrlRejection::Invalid),
            ("javascript:alert(1)", PdfUrlRejection::UnsupportedScheme),
            ("file:///etc/passwd", PdfUrlRejection::UnsupportedScheme),
            (
                "ftp://connect.mondialrelay.com/x.pdf",
                PdfUrlRejection::UnsupportedScheme,
            ),
            (
                "http://user:pass@connect.mondialrelay.com/x.pdf",
                PdfUrlRejection::Credentials,
            ),
            (
                "http://user@connect.mondialrelay.com/x.pdf",
                PdfUrlRejection::Credentials,
            ),
            (
                "https://connect.mondialrelay.com/x.pdf#frag",
                PdfUrlRejection::Fragment,
            ),
            (
                "https://evil.example.com/x.pdf",
                PdfUrlRejection::HostNotAllowed,
            ),
            (
                "https://connect.mondialrelay.com.evil.example/x.pdf",
                PdfUrlRejection::HostNotAllowed,
            ),
            (
                "https://connect.mondialrelay.com@evil.example/x.pdf",
                PdfUrlRejection::Credentials,
            ),
            (
                "http://127.0.0.1:12113/etiquette/x.pdf",
                PdfUrlRejection::HostNotAllowed,
            ),
            (
                "http://localhost:12113/etiquette/x.pdf",
                PdfUrlRejection::HostNotAllowed,
            ),
        ] {
            assert_eq!(
                resolve_mondial_relay_pdf_url(raw, None),
                Err(expected),
                "{raw}"
            );
        }
    }

    #[test]
    fn loopback_is_allowed_only_on_the_exact_test_origin() {
        let origin = "http://127.0.0.1:12113";
        assert_eq!(
            resolve_mondial_relay_pdf_url(
                "http://127.0.0.1:12113/etiquette/90000001.pdf?x=1",
                Some(origin)
            )
            .unwrap(),
            "http://127.0.0.1:12113/etiquette/90000001.pdf?x=1"
        );
        // A path on the configured origin is not part of the origin comparison.
        assert!(
            resolve_mondial_relay_pdf_url(
                "http://127.0.0.1:12113/etiquette/90000001.pdf",
                Some("http://127.0.0.1:12113/Web_Services.asmx")
            )
            .is_ok()
        );
        for bad in [
            "http://127.0.0.1:12114/etiquette/90000001.pdf",
            "https://127.0.0.1:12113/etiquette/90000001.pdf",
            "http://127.0.0.2:12113/etiquette/90000001.pdf",
            "http://localhost:12113/etiquette/90000001.pdf",
            "http://user@127.0.0.1:12113/etiquette/90000001.pdf",
            "http://127.0.0.1:12113/etiquette/90000001.pdf#frag",
        ] {
            assert!(
                resolve_mondial_relay_pdf_url(bad, Some(origin)).is_err(),
                "{bad}"
            );
        }
        // IPv6 loopback test origin.
        assert_eq!(
            resolve_mondial_relay_pdf_url(
                "http://[::1]:12113/etiquette/x.pdf",
                Some("http://[::1]:12113")
            )
            .unwrap(),
            "http://[::1]:12113/etiquette/x.pdf"
        );
        // Official hosts still work in test mode.
        assert_eq!(
            resolve_mondial_relay_pdf_url("http://connect.mondialrelay.com/x.pdf", Some(origin))
                .unwrap(),
            "https://connect.mondialrelay.com/x.pdf"
        );
    }

    proptest! {
        #[test]
        fn arbitrary_urls_never_panic_and_never_escape_the_allowlist(
            raw in ".{0,160}",
            origin in prop::option::of("[a-z:0-9./\\[\\]]{0,40}"),
        ) {
            let result = resolve_mondial_relay_pdf_url(&raw, origin.as_deref());
            if let Ok(resolved) = result {
                let url = Url::parse(&resolved).unwrap();
                let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
                let is_official = MONDIAL_RELAY_PDF_HOSTS.contains(&host.as_str())
                    && url.scheme() == "https"
                    && url.port().is_none()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.fragment().is_none();
                let is_loopback = origin.as_deref().is_some_and(|raw_origin| {
                    Url::parse(raw_origin).ok().is_some_and(|o| {
                        matches!(o.scheme(), "http" | "https")
                            && is_loopback_host(o.host_str().unwrap_or_default())
                            && o.scheme() == url.scheme()
                            && o.host_str()
                                .is_some_and(|h| h.eq_ignore_ascii_case(&host))
                            && o.port_or_known_default() == url.port_or_known_default()
                    })
                });
                prop_assert!(is_official || is_loopback, "escaped allowlist: {resolved}");
            }
        }
    }
}
