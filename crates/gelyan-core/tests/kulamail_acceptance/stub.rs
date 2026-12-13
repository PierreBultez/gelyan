//! Local stand-in for the published KulaMail API, on a loopback port.
//!
//! It keeps the documented behaviours that the recovery rules depend on: idempotent replays,
//! space-bound keys, one provider id per message, and answers that never reach the client.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

/// Scripted answer to the next `POST /v1/emails`.
#[derive(Debug, Clone)]
pub enum SendAnswer {
    /// Store the message, then close the connection without answering.
    AcceptThenLose,
    /// Store the message, then answer after this delay.
    AcceptSlowly(std::time::Duration),
    /// Store the message as blocked by the suppression list.
    Suppress,
    /// Refuse without storing anything.
    Refuse {
        status: u16,
        code: &'static str,
        retry_after: Option<&'static str>,
    },
    /// Redirect to another origin.
    Redirect(String),
    /// Announce a body that never arrives in full, after this status and `Retry-After`.
    Truncated {
        status: u16,
        retry_after: &'static str,
    },
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub bearer: String,
    pub idempotency_key: Option<String>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

#[derive(Debug, Clone)]
pub struct Message {
    pub id: String,
    pub space_id: String,
    pub body: Vec<u8>,
    pub status: String,
    pub created_at: OffsetDateTime,
    /// Extra fields of `message` in the status answer (`sentAt`, `bounceType`…).
    pub facts: BTreeMap<String, Value>,
    pub events: Vec<Value>,
}

impl Message {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("stored request")
    }
}

#[derive(Debug, Clone)]
struct Key {
    permission: &'static str,
    test: bool,
    /// `None` for an account-wide key.
    space: Option<(String, String, bool)>,
}

#[derive(Default)]
struct State {
    keys: BTreeMap<String, Key>,
    script: VecDeque<SendAnswer>,
    /// Idempotency key (per space) to message id.
    replays: BTreeMap<(String, String), String>,
    messages: BTreeMap<String, Message>,
    requests: Vec<Request>,
    domains: Vec<Value>,
    webhooks: Vec<Value>,
    /// Answer every request other than a send with this status.
    failing: Option<(u16, Option<&'static str>)>,
    /// Secret of the last created webhook.
    webhook_secret: String,
    refuse_next_webhook: bool,
    /// Delay before the answer of every status lookup.
    slow_lookups: Option<std::time::Duration>,
    /// Requests received when the answers were last held.
    held_from: usize,
}

pub struct Stub {
    pub origin: String,
    state: Arc<Mutex<State>>,
    gate: Arc<tokio::sync::Mutex<()>>,
}

impl Stub {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind stub");
        let origin = format!("http://{}", listener.local_addr().expect("address"));
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let held = gate.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (state, gate) = (shared.clone(), held.clone());
                tokio::spawn(async move {
                    let _ = serve(stream, state, gate).await;
                });
            }
        });
        Self {
            origin,
            state,
            gate,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("stub state")
    }

    pub fn add_key(&self, key: &str, permission: &'static str, space: &str, test: bool) {
        self.lock().keys.insert(
            key.to_owned(),
            Key {
                permission,
                test,
                space: Some((space.to_owned(), format!("Espace {space}"), test)),
            },
        );
    }

    pub fn add_account_key(&self, key: &str) {
        self.lock().keys.insert(
            key.to_owned(),
            Key {
                permission: "SENDING_ACCESS",
                test: false,
                space: None,
            },
        );
    }

    pub fn revoke_key(&self, key: &str) {
        self.lock().keys.remove(key);
    }

    pub fn script(&self, answer: SendAnswer) {
        self.lock().script.push_back(answer);
    }

    pub fn set_failing(&self, failing: Option<(u16, Option<&'static str>)>) {
        self.lock().failing = failing;
    }

    pub fn slow_lookups(&self, delay: Option<std::time::Duration>) {
        self.lock().slow_lookups = delay;
    }

    /// Status lookups received, search or detail.
    pub fn lookups(&self) -> Vec<Request> {
        let mut requests = self.requests();
        requests.retain(|r| r.method == "GET" && r.path.starts_with("/v1/emails"));
        requests
    }

    pub fn set_domains(&self, domains: Vec<Value>) {
        self.lock().domains = domains;
    }

    /// Hold every answer until the guard is dropped.
    pub fn hold(&self) -> tokio::sync::OwnedMutexGuard<()> {
        let guard = self.gate.clone().try_lock_owned().expect("not held");
        let mut state = self.lock();
        state.held_from = state.requests.len();
        guard
    }

    /// Wait until a request is held.
    pub async fn held(&self) {
        loop {
            {
                let state = self.lock();
                if state.requests.len() > state.held_from {
                    return;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    pub fn webhook_secret(&self) -> String {
        self.lock().webhook_secret.clone()
    }

    /// The secret is renewed in the provider's dashboard.
    pub fn renew_webhook_secret(&self) {
        self.lock().webhook_secret = format!("whsec_{}", Uuid::new_v4().simple());
    }

    pub fn refuse_webhook_creation(&self) {
        self.lock().refuse_next_webhook = true;
    }

    pub fn webhooks(&self) -> Vec<Value> {
        self.lock().webhooks.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.lock().requests.clone()
    }

    /// Requests that asked to send a message.
    pub fn sends(&self) -> Vec<Request> {
        let mut requests = self.requests();
        requests.retain(|r| r.method == "POST" && r.path == "/v1/emails");
        requests
    }

    /// Distinct messages held by the provider, oldest first.
    pub fn messages(&self) -> Vec<Message> {
        let mut messages: Vec<Message> = self.lock().messages.values().cloned().collect();
        messages.sort_by_key(|m| m.created_at);
        messages
    }

    pub fn message_to(&self, address: &str) -> Message {
        let mut found = self.messages();
        found.retain(|m| m.json()["to"] == address);
        assert_eq!(found.len(), 1, "exactly one message to {address}");
        found.remove(0)
    }

    pub fn edit(&self, id: &str, change: impl FnOnce(&mut Message)) {
        change(self.lock().messages.get_mut(id).expect("known message"));
    }

    /// Store a second message that carries the tags of an existing one.
    pub fn duplicate(&self, id: &str) {
        let mut state = self.lock();
        let mut copy = state.messages[id].clone();
        copy.id = format!("msg_{}", Uuid::new_v4().simple());
        state.messages.insert(copy.id.clone(), copy);
    }

    pub fn forget(&self, id: &str) {
        self.lock().messages.remove(id);
    }
}

/// Signed callback, as the provider builds it. Returns the header and the raw body.
pub fn callback(
    secret: &str,
    event_id: &str,
    kind: &str,
    (space_id, live): (&str, bool),
    message: &Message,
    at: OffsetDateTime,
    bounce_type: Option<&str>,
) -> (String, Vec<u8>) {
    let request = message.json();
    let body = serde_json::to_vec(&json!({
        "id": event_id, "type": kind, "created_at": at.format(&Rfc3339).expect("date"),
        "space_id": space_id, "livemode": live,
        "data": {
            "message_id": message.id, "to": request["to"], "subject": request["subject"],
            "tags": request["tags"], "bounce_type": bounce_type,
            "detail": "550 5.1.1 mailbox of the customer unavailable"
        }
    }))
    .expect("callback");
    (
        sign(secret, OffsetDateTime::now_utc().unix_timestamp(), &body),
        body,
    )
}

pub fn sign(secret: &str, unix: i64, body: &[u8]) -> String {
    let mut mac = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).expect("key");
    mac.update(format!("{unix}.").as_bytes());
    mac.update(body);
    format!("t={unix},v1={}", hex::encode(mac.finalize().into_bytes()))
}

async fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<Request>> {
    let mut raw = Vec::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    let head_end = loop {
        if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        let n = stream.read(&mut buffer).await?;
        if n == 0 {
            return Ok(None);
        }
        raw.extend_from_slice(&buffer[..n]);
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (method, path) = (
        first.next().unwrap_or_default().to_owned(),
        first.next().unwrap_or_default().to_owned(),
    );
    let headers: BTreeMap<String, String> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_owned()))
        .collect();
    let length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = raw[head_end + 4..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut buffer).await?;
        if n == 0 {
            return Ok(None);
        }
        body.extend_from_slice(&buffer[..n]);
    }
    Ok(Some(Request {
        method,
        path,
        bearer: headers
            .get("authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or_default()
            .to_owned(),
        idempotency_key: headers.get("idempotency-key").cloned(),
        body,
    }))
}

struct Answer {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Value,
}

fn answer(status: u16, body: Value) -> Option<Answer> {
    Some(Answer {
        status,
        headers: Vec::new(),
        body,
    })
}

fn error(status: u16, code: &str) -> Option<Answer> {
    // The text quotes an address on purpose: it must never reach a log or the database.
    answer(
        status,
        json!({"error": code, "message": "refused for private@example.invalid", "status": status}),
    )
}

async fn serve(
    mut stream: TcpStream,
    state: Arc<Mutex<State>>,
    gate: Arc<tokio::sync::Mutex<()>>,
) -> std::io::Result<()> {
    let Some(request) = read_request(&mut stream).await? else {
        return Ok(());
    };
    let (reply, delay, truncated) = {
        let mut state = state.lock().expect("stub state");
        state.requests.push(request.clone());
        let delay = match state.script.front() {
            Some(SendAnswer::AcceptSlowly(delay)) if request.method == "POST" => Some(*delay),
            _ if request.method == "GET" && request.path.starts_with("/v1/emails") => {
                state.slow_lookups
            }
            _ => None,
        };
        let truncated = match state.script.front() {
            Some(SendAnswer::Truncated {
                status,
                retry_after,
            }) if request.method == "POST" => Some(format!(
                "HTTP/1.1 {status} Status\r\ncontent-length: 900\r\nretry-after: {retry_after}\r\n\r\n{{\"error\""
            )),
            _ => None,
        };
        if truncated.is_some() {
            state.script.pop_front();
            (None, None, truncated)
        } else {
            (handle(&mut state, &request), delay, None)
        }
    };
    if let Some(head) = truncated {
        stream.write_all(head.as_bytes()).await?;
        return stream.shutdown().await;
    }
    drop(gate.lock().await);
    if let Some(delay) = delay {
        tokio::time::sleep(delay).await;
    }
    let Some(reply) = reply else {
        return stream.shutdown().await;
    };
    let body = reply.body.to_string();
    let mut head = format!(
        "HTTP/1.1 {} Status\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n",
        reply.status,
        body.len()
    );
    for (name, value) in reply.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    stream
        .write_all(format!("{head}\r\n{body}").as_bytes())
        .await?;
    stream.shutdown().await
}

/// `None` closes the connection without an answer.
fn handle(state: &mut State, request: &Request) -> Option<Answer> {
    let Some(key) = state.keys.get(&request.bearer).cloned() else {
        return error(401, "invalid_api_key");
    };
    let route = request.path.split('?').next().unwrap_or_default();
    if request.method == "POST" && route == "/v1/emails" {
        return send(state, &key, request);
    }
    if let Some((status, retry_after)) = state.failing {
        let mut reply = error(status, "unavailable")?;
        if let Some(value) = retry_after {
            reply.headers.push(("retry-after", value.to_owned()));
        }
        return Some(reply);
    }
    if route == "/v1/me" {
        return answer(
            200,
            json!({
                "account": {"id": "acc_1", "name": "Compte"},
                "key": {"name": "gelyan", "permission": key.permission, "prefix": "ml_", "test": key.test},
                "space": key.space.as_ref().map(|(id, name, test)| json!({"id": id, "name": name, "test": test})),
            }),
        );
    }
    if key.permission != "FULL_ACCESS" {
        return error(403, "insufficient_permission");
    }
    let space = key.space.map(|(id, ..)| id).unwrap_or_default();
    match (request.method.as_str(), route) {
        ("GET", "/v1/emails") => {
            let query = request.path.split_once('?').map_or("", |(_, q)| q);
            let wanted = url::form_urlencoded::parse(query.as_bytes())
                .find(|(k, _)| k == "tag")
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default();
            let items: Vec<Value> = state
                .messages
                .values()
                .filter(|m| {
                    m.space_id == space
                        && m.json()["tags"].as_object().is_some_and(|tags| {
                            tags.iter()
                                .any(|(k, v)| wanted == format!("{k}:{}", v.as_str().unwrap_or("")))
                        })
                })
                .map(|m| json!({"id": m.id, "status": m.status}))
                .collect();
            answer(
                200,
                json!({"items": items, "page": 0, "size": 2, "total": items.len()}),
            )
        }
        ("GET", "/v1/domains") => answer(200, json!(state.domains)),
        ("POST", path) if path.starts_with("/v1/domains/") => {
            let id = path.split('/').nth(3).unwrap_or_default().to_owned();
            let domain = state.domains.iter_mut().find(|d| d["id"] == id.as_str())?;
            domain["status"] = json!("VERIFIED");
            answer(200, domain.clone())
        }
        ("GET", "/v1/webhooks") => answer(200, json!(state.webhooks)),
        ("POST", "/v1/webhooks") if std::mem::take(&mut state.refuse_next_webhook) => {
            error(400, "invalid_url")
        }
        ("POST", "/v1/webhooks") => {
            state.webhook_secret = format!("whsec_{}", Uuid::new_v4().simple());
            let endpoint = json!({
                "id": format!("wh_{}", Uuid::new_v4().simple()), "url": request.json()["url"],
                "eventTypes": request.json()["eventTypes"], "enabled": true,
            });
            state.webhooks.push(endpoint.clone());
            answer(
                201,
                json!({"endpoint": endpoint, "secret": state.webhook_secret}),
            )
        }
        ("DELETE", path) if path.starts_with("/v1/webhooks/") => {
            let id = path.rsplit('/').next().unwrap_or_default().to_owned();
            state.webhooks.retain(|w| w["id"] != id.as_str());
            answer(204, Value::Null)
        }
        ("GET", path) if path.starts_with("/v1/emails/") => {
            let id = path.rsplit('/').next().unwrap_or_default();
            let Some(message) = state.messages.get(id).filter(|m| m.space_id == space) else {
                return error(404, "not_found");
            };
            let sent = message.json();
            let mut facts = json!({
                "id": message.id, "stream": "TRANSACTIONAL", "status": message.status,
                "to": sent["to"], "subject": sent["subject"],
                "createdAt": message.created_at.format(&Rfc3339).expect("date"),
            });
            for (name, value) in &message.facts {
                facts[name] = value.clone();
            }
            answer(
                200,
                json!({"message": facts, "tags": sent["tags"], "events": message.events}),
            )
        }
        _ => error(404, "not_found"),
    }
}

fn send(state: &mut State, key: &Key, request: &Request) -> Option<Answer> {
    let space = key.space.as_ref().map(|(id, ..)| id.clone())?;
    let replay_key = request.idempotency_key.clone().map(|k| (space.clone(), k));
    if let Some(id) = replay_key.as_ref().and_then(|k| state.replays.get(k)) {
        let message = &state.messages[id];
        // The contract documents no conflict: a replay always returns the first message. Tests
        // compare the bodies themselves.
        let mut reply = accepted(200, message)?;
        reply
            .headers
            .push(("idempotent-replayed", "true".to_owned()));
        return Some(reply);
    }
    let next = state.script.pop_front();
    match next {
        Some(SendAnswer::Refuse {
            status,
            code,
            retry_after,
        }) => {
            let mut reply = error(status, code)?;
            if let Some(value) = retry_after {
                reply.headers.push(("retry-after", value.to_owned()));
            }
            return Some(reply);
        }
        Some(SendAnswer::Redirect(to)) => {
            let mut reply = answer(307, Value::Null)?;
            reply.headers.push(("location", to));
            return Some(reply);
        }
        _ => {}
    }
    let message = Message {
        id: format!("msg_{}", Uuid::new_v4().simple()),
        space_id: space,
        body: request.body.clone(),
        status: if matches!(next, Some(SendAnswer::Suppress)) {
            "SUPPRESSED"
        } else {
            "QUEUED"
        }
        .to_owned(),
        created_at: OffsetDateTime::now_utc(),
        facts: BTreeMap::new(),
        events: Vec::new(),
    };
    if let Some(key) = replay_key {
        state.replays.insert(key, message.id.clone());
    }
    let reply = accepted(201, &message);
    state.messages.insert(message.id.clone(), message);
    if matches!(next, Some(SendAnswer::AcceptThenLose)) {
        return None;
    }
    reply
}

fn accepted(status: u16, message: &Message) -> Option<Answer> {
    answer(
        status,
        json!({
            "id": message.id, "status": message.status, "to": message.json()["to"],
            "createdAt": message.created_at.format(&Rfc3339).expect("date"),
        }),
    )
}
