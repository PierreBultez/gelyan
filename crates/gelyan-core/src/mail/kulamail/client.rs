//! Bounded HTTP client for the published KulaMail API.
//!
//! The production origin is a constant. Redirects are refused, so a credential never leaves
//! that origin. Errors carry fixed codes only: provider text can quote an address.

use std::net::IpAddr;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use gelyan_ext::{EmailMessage, EmailReceiptOutcome};
use gelyan_types::GelyanError;
use reqwest::{Method, RequestBuilder, StatusCode, header, redirect};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use time::OffsetDateTime;
use uuid::Uuid;

use super::Mode;

pub const KULAMAIL_ORIGIN: &str = "https://api.kulamail.com";
/// Provider tag that carries the random correlation id of a request.
pub const CORRELATION_TAG: &str = "gelyan_delivery";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RESPONSE_BYTES: usize = 512 * 1024;
const MAX_REQUEST_BYTES: usize = 20_000_000;
const MAX_CONTENT_BYTES: usize = 1_000_000;
const MAX_ATTACHMENT_BYTES: usize = 10_000_000;
const MAX_ATTACHMENTS: usize = 20;
const MAX_SUBJECT_CHARS: usize = 500;
/// The daily limit resets at midnight UTC, so no valid hint exceeds a day.
const MAX_RETRY_AFTER_SECONDS: u32 = 86_400;

/// What a failed call proves about the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallOutcome {
    /// The provider cannot have processed it.
    NotProcessed,
    /// The provider refused it, and may accept it later.
    Limited,
    /// The provider refused it.
    Refused,
    /// The provider may have processed it.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallError {
    pub outcome: CallOutcome,
    pub code: &'static str,
    pub status: Option<u16>,
    pub retry_after_seconds: Option<u32>,
}

impl CallError {
    const fn new(outcome: CallOutcome, code: &'static str) -> Self {
        Self {
            outcome,
            code,
            status: None,
            retry_after_seconds: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Permission {
    #[serde(rename = "SENDING_ACCESS")]
    Sending,
    #[serde(rename = "FULL_ACCESS")]
    Full,
}

#[derive(Debug, Clone, Deserialize)]
pub struct KeyInfo {
    pub permission: Permission,
    pub test: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SpaceInfo {
    pub id: String,
    pub name: String,
    pub test: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Identity {
    pub key: KeyInfo,
    /// Absent with an account-wide key, which Gelyan does not accept.
    pub space: Option<SpaceInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    pub id: String,
    pub outcome: EmailReceiptOutcome,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Domain {
    pub id: String,
    pub domain: String,
    pub status: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WebhookEndpoint {
    pub id: String,
    pub url: String,
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct RegisteredWebhook {
    pub endpoint: WebhookEndpoint,
    pub secret: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusEvent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(with = "time::serde::rfc3339")]
    pub occurred_at: OffsetDateTime,
}

/// The address, subject and provider detail present in the answer are never deserialized.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageState {
    pub id: String,
    pub stream: String,
    pub status: String,
    pub bounce_type: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub sent_at: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub delivered_at: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub bounced_at: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub complained_at: Option<OffsetDateTime>,
}

#[derive(Debug, Deserialize)]
pub struct MessageDetail {
    pub message: MessageState,
    #[serde(default)]
    pub tags: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub events: Vec<StatusEvent>,
}

/// One request, ready to be sent or replayed unchanged.
pub struct PreparedSend {
    body: Vec<u8>,
    idempotency_key: String,
    recipient: String,
}

impl PreparedSend {
    /// Serialize the message and enforce the published limits before any network access.
    pub fn new(
        message: &EmailMessage,
        idempotency_key: &str,
        correlation_id: Uuid,
    ) -> Result<Self, &'static str> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Attachment<'a> {
            filename: &'a str,
            content: String,
            content_type: &'a str,
        }
        #[derive(Serialize)]
        struct Track {
            opens: bool,
            clicks: bool,
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            from: String,
            to: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            reply_to: Option<&'a str>,
            subject: &'a str,
            text: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            html: Option<&'a str>,
            tags: std::collections::BTreeMap<&'static str, String>,
            track: Track,
            attachments: Vec<Attachment<'a>>,
        }

        let html = message.html_body.as_deref();
        if message.subject.chars().count() > MAX_SUBJECT_CHARS
            || message.text_body.len() + html.map_or(0, str::len) > MAX_CONTENT_BYTES
        {
            return Err("kulamail_content_too_large");
        }
        if message.attachments.len() > MAX_ATTACHMENTS
            || message
                .attachments
                .iter()
                .map(|a| a.bytes().len())
                .sum::<usize>()
                > MAX_ATTACHMENT_BYTES
        {
            return Err("kulamail_attachment_too_large");
        }
        if message
            .attachments
            .iter()
            .any(|a| !matches!(a.content_type().as_str(), "application/pdf" | "text/plain"))
        {
            return Err("kulamail_attachment_refused");
        }
        let body = serde_json::to_vec(&Body {
            from: plain_from(&message.from),
            to: &message.to,
            reply_to: message.reply_to.as_deref(),
            subject: &message.subject,
            text: &message.text_body,
            html,
            tags: [(CORRELATION_TAG, correlation_id.to_string())].into(),
            track: Track {
                opens: false,
                clicks: false,
            },
            attachments: message
                .attachments
                .iter()
                .map(|a| Attachment {
                    filename: a.filename(),
                    content: STANDARD.encode(a.bytes()),
                    content_type: a.content_type().as_str(),
                })
                .collect(),
        })
        .map_err(|_| "invalid_message")?;
        if body.len() > MAX_REQUEST_BYTES {
            return Err("kulamail_attachment_too_large");
        }
        Ok(Self {
            body,
            idempotency_key: idempotency_key.to_owned(),
            recipient: message.to.clone(),
        })
    }

    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }
}

#[derive(Clone)]
pub struct KulamailClient {
    http: reqwest::Client,
    origin: String,
}

fn build(origin: &str, https_only: bool) -> Result<KulamailClient, GelyanError> {
    let http = reqwest::Client::builder()
        .https_only(https_only)
        .redirect(redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .user_agent("Gelyan")
        .build()
        .map_err(|_| GelyanError::Internal {
            message: "the KulaMail HTTP client could not be built".to_owned(),
        })?;
    Ok(KulamailClient {
        http,
        origin: origin.to_owned(),
    })
}

impl KulamailClient {
    /// Client bound to the official origin.
    pub fn official() -> Result<Self, GelyanError> {
        build(KULAMAIL_ORIGIN, true)
    }

    /// Client for a local stub. Only a literal loopback address is accepted, so this can never
    /// redirect a merchant's credentials to another host.
    pub fn loopback_stub(origin: &str) -> Result<Self, GelyanError> {
        let invalid = || GelyanError::Validation {
            code: "invalid_kulamail_stub".to_owned(),
            message: "the KulaMail stub must be http://<loopback IP>:<port>".to_owned(),
            fields: Default::default(),
        };
        let url = url::Url::parse(origin.trim()).map_err(|_| invalid())?;
        let loopback = match url.host() {
            Some(url::Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
            Some(url::Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
            _ => false,
        };
        if url.scheme() != "http" || !loopback || url.path() != "/" || url.query().is_some() {
            return Err(invalid());
        }
        build(&url.origin().ascii_serialization(), false)
    }

    /// Whether this client talks to the real provider.
    #[must_use]
    pub fn is_official(&self) -> bool {
        self.origin == KULAMAIL_ORIGIN
    }

    fn request(&self, method: Method, path: &str, key: &str) -> RequestBuilder {
        self.http
            .request(method, format!("{}/v1{path}", self.origin))
            .bearer_auth(key)
            .header(header::ACCEPT, "application/json")
    }

    async fn json<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, CallError> {
        let (_, bytes) = execute(request).await?;
        serde_json::from_slice(&bytes)
            .map_err(|_| CallError::new(CallOutcome::Unknown, "kulamail_unreadable_response"))
    }

    pub async fn identity(&self, key: &str) -> Result<Identity, CallError> {
        self.json(self.request(Method::GET, "/me", key)).await
    }

    pub async fn send(&self, key: &str, send: &PreparedSend) -> Result<Accepted, CallError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Response {
            id: String,
            status: String,
            to: String,
            #[serde(with = "time::serde::rfc3339")]
            created_at: OffsetDateTime,
        }
        let response: Response = self
            .json(
                self.request(Method::POST, "/emails", key)
                    .header("Idempotency-Key", &send.idempotency_key)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(send.body.clone()),
            )
            .await?;
        // A replay returns the first message. It must be the one this request describes.
        if !valid_id(&response.id) || !response.to.trim().eq_ignore_ascii_case(&send.recipient) {
            return Err(CallError::new(
                CallOutcome::Unknown,
                "kulamail_response_mismatch",
            ));
        }
        let outcome = match response.status.as_str() {
            "SUPPRESSED" => EmailReceiptOutcome::Suppressed,
            "DELIVERED" => EmailReceiptOutcome::Delivered,
            "BOUNCED" => EmailReceiptOutcome::Bounced,
            "COMPLAINED" => EmailReceiptOutcome::Complained,
            "FAILED" => EmailReceiptOutcome::Failed,
            "CANCELLED" => EmailReceiptOutcome::Cancelled,
            "QUEUED" | "SENDING" | "SENT" => EmailReceiptOutcome::Accepted,
            // The id proves the provider holds the message. Dropping it would invite a duplicate;
            // callbacks or the unconfirmed alert settle the rest.
            _ => {
                tracing::warn!("KulaMail returned an undocumented message status");
                EmailReceiptOutcome::Accepted
            }
        };
        Ok(Accepted {
            id: response.id,
            outcome,
            created_at: response.created_at,
        })
    }

    pub async fn message(&self, key: &str, id: &str) -> Result<MessageDetail, CallError> {
        if !valid_id(id) {
            return Err(CallError::new(CallOutcome::Refused, "kulamail_not_found"));
        }
        self.json(self.request(Method::GET, &format!("/emails/{id}"), key))
            .await
    }

    /// Ids of the transactional messages that carry exactly this correlation tag (at most two:
    /// more than one is already ambiguous).
    pub async fn find_by_correlation(
        &self,
        key: &str,
        correlation_id: Uuid,
    ) -> Result<Vec<String>, CallError> {
        #[derive(Deserialize)]
        struct Item {
            id: String,
        }
        #[derive(Deserialize)]
        struct Page {
            items: Vec<Item>,
        }
        let tag = format!("{CORRELATION_TAG}:{correlation_id}");
        let page: Page = self
            .json(self.request(Method::GET, "/emails", key).query(&[
                ("tag", tag.as_str()),
                ("stream", "TRANSACTIONAL"),
                ("size", "2"),
            ]))
            .await?;
        Ok(page.items.into_iter().map(|item| item.id).collect())
    }

    pub async fn domains(&self, key: &str) -> Result<Vec<Domain>, CallError> {
        self.json(self.request(Method::GET, "/domains", key)).await
    }

    pub async fn verify_domain(&self, key: &str, id: &str) -> Result<Domain, CallError> {
        if !valid_id(id) {
            return Err(CallError::new(CallOutcome::Refused, "kulamail_not_found"));
        }
        self.json(self.request(Method::POST, &format!("/domains/{id}/verify"), key))
            .await
    }

    pub async fn webhooks(&self, key: &str) -> Result<Vec<WebhookEndpoint>, CallError> {
        self.json(self.request(Method::GET, "/webhooks", key)).await
    }

    pub async fn register_webhook(
        &self,
        key: &str,
        url: &str,
    ) -> Result<RegisteredWebhook, CallError> {
        self.json(
            self.request(Method::POST, "/webhooks", key)
                .json(&serde_json::json!({
                    "url": url,
                    "description": "Gelyan",
                    "eventTypes": super::feedback::WEBHOOK_EVENT_TYPES,
                })),
        )
        .await
    }

    pub async fn enable_webhook(&self, key: &str, id: &str) -> Result<WebhookEndpoint, CallError> {
        if !valid_id(id) {
            return Err(CallError::new(CallOutcome::Refused, "kulamail_not_found"));
        }
        self.json(
            self.request(Method::PATCH, &format!("/webhooks/{id}"), key)
                .json(&serde_json::json!({
                    "enabled": true,
                    "eventTypes": super::feedback::WEBHOOK_EVENT_TYPES,
                })),
        )
        .await
    }

    pub async fn delete_webhook(&self, key: &str, id: &str) -> Result<(), CallError> {
        if !valid_id(id) {
            return Err(CallError::new(CallOutcome::Refused, "kulamail_not_found"));
        }
        execute(self.request(Method::DELETE, &format!("/webhooks/{id}"), key))
            .await
            .map(|_| ())
    }
}

/// The API documents `Name <address>` without any quoting rule, so characters that would need
/// quotes are dropped from the name instead of making the address ambiguous.
fn plain_from(from: &str) -> String {
    let Some((name, address)) = from.rsplit_once('<') else {
        return from.to_owned();
    };
    let name: String = name
        .chars()
        .map(|c| {
            if matches!(
                c,
                '"' | '\\' | ',' | ';' | ':' | '<' | '>' | '@' | '(' | ')' | '[' | ']'
            ) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        address.trim_end_matches('>').to_owned()
    } else {
        format!("{name} <{address}")
    }
}

/// Provider identifiers are opaque and bounded (they are used in URL paths).
#[must_use]
pub fn valid_id(id: &str) -> bool {
    (1..=100).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

async fn execute(request: RequestBuilder) -> Result<(StatusCode, Vec<u8>), CallError> {
    let mut response = request.send().await.map_err(|err| {
        if err.is_connect() || err.is_builder() {
            CallError::new(CallOutcome::NotProcessed, "kulamail_connect_failed")
        } else if err.is_timeout() {
            CallError::new(CallOutcome::Unknown, "kulamail_timeout")
        } else {
            CallError::new(CallOutcome::Unknown, "kulamail_connection_lost")
        }
    })?;
    let status = response.status();
    let retry_after = response
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_retry_after);
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| CallError::new(CallOutcome::Unknown, "kulamail_connection_lost"))?
    {
        if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(CallError::new(
                CallOutcome::Unknown,
                "kulamail_unreadable_response",
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    if status.is_success() {
        return Ok((status, bytes));
    }
    let (outcome, code) = classify(status, &bytes);
    Err(CallError {
        outcome,
        code,
        status: Some(status.as_u16()),
        retry_after_seconds: retry_after,
    })
}

/// `Retry-After` in whole seconds. Anything else is ignored and the normal backoff applies.
fn parse_retry_after(raw: &str) -> Option<u32> {
    raw.trim()
        .parse::<u32>()
        .ok()
        .filter(|s| (1..=MAX_RETRY_AFTER_SECONDS).contains(s))
}

fn classify(status: StatusCode, body: &[u8]) -> (CallOutcome, &'static str) {
    #[derive(Deserialize)]
    struct ErrorBody {
        error: String,
    }
    let error = serde_json::from_slice::<ErrorBody>(body)
        .map(|b| b.error)
        .unwrap_or_default();
    let code = match (status.as_u16(), error.as_str()) {
        (401, _) => "kulamail_invalid_key",
        (402, _) => "kulamail_quota_exceeded",
        (403, "account_suspended") => "kulamail_account_suspended",
        (403, "domain_not_verified") | (400, "domain_not_verified") => {
            "kulamail_domain_not_verified"
        }
        (403, _) => "kulamail_forbidden",
        (404, _) => "kulamail_not_found",
        (400, "invalid_to") => "kulamail_invalid_recipient",
        (400, "invalid_from") => "kulamail_invalid_sender",
        (413, _) | (400, "attachments_too_large") => "kulamail_attachment_too_large",
        (400, "invalid_attachment" | "blocked_attachment") => "kulamail_attachment_refused",
        (429, _) => return (CallOutcome::Limited, "kulamail_rate_limited"),
        (400..=499, _) => "kulamail_rejected",
        // A server error after the request was received proves nothing.
        _ => return (CallOutcome::Unknown, "kulamail_server_error"),
    };
    (CallOutcome::Refused, code)
}

impl SpaceInfo {
    #[must_use]
    pub const fn mode(&self) -> Mode {
        if self.test { Mode::Test } else { Mode::Live }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stub_accepts_a_literal_loopback_address_only() {
        assert!(KulamailClient::loopback_stub("http://127.0.0.1:4010").is_ok());
        for refused in [
            "https://api.kulamail.com",
            "http://localhost:4010",
            "http://10.0.0.1:80",
            "http://127.0.0.1:4010/v1",
            "http://127.evil.example",
        ] {
            assert!(KulamailClient::loopback_stub(refused).is_err(), "{refused}");
        }
        assert!(KulamailClient::official().expect("client").is_official());
    }

    #[test]
    fn a_sender_name_never_makes_the_address_ambiguous() {
        for (from, expected) in [
            ("\"Dupont, Fils\" <a@b.test>", "Dupont Fils <a@b.test>"),
            ("\"Léa; L'Atelier\" <a@b.test>", "Léa L'Atelier <a@b.test>"),
            ("\",\" <a@b.test>", "a@b.test"),
            ("a@b.test", "a@b.test"),
        ] {
            assert_eq!(plain_from(from), expected);
        }
    }

    #[test]
    fn answers_are_classified_by_what_they_prove() {
        let of = |status: u16, body: &str| {
            classify(
                StatusCode::from_u16(status).expect("status"),
                body.as_bytes(),
            )
        };
        assert_eq!(
            of(400, r#"{"error":"domain_not_verified"}"#),
            (CallOutcome::Refused, "kulamail_domain_not_verified")
        );
        assert_eq!(of(402, "").1, "kulamail_quota_exceeded");
        assert_eq!(of(429, "").0, CallOutcome::Limited);
        assert_eq!(of(500, "").0, CallOutcome::Unknown);
        assert_eq!(of(503, "").0, CallOutcome::Unknown);
        // A redirect is never followed, and never proves acceptance.
        assert_eq!(of(302, "").0, CallOutcome::Unknown);
        assert_eq!(parse_retry_after("120"), Some(120));
        assert_eq!(parse_retry_after("0"), None);
        assert_eq!(parse_retry_after("999999"), None);
        assert_eq!(parse_retry_after("Wed, 21 Oct 2026 07:28:00 GMT"), None);
    }
}
