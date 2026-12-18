//! Pure-Rust HTTP/NDJSON proxy implementing Ollama's API in front of a local
//! OpenAI-compatible model server (port of the HTTP server half of `contrib/ollama-bridge/`).

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::StreamExt;
use serde_json::{Map, Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use url::Url;

use crate::port::{self, count, error_text, failed, local_addresses};

pub const VERSION: &str = "0.1.0";
pub const DEFAULT_LISTEN: &str = "127.0.0.1:11435";
pub const CONNECT_TIMEOUT_S: u64 = 10;
pub const READ_TIMEOUT_S: u64 = 600;
pub const IDLE_TIMEOUT_S: u64 = 60;
pub const MAX_BODY: usize = 8 << 20;

const THINKING_FIELDS: &[&str] = &["reasoning_content", "reasoning"];

/// Error carrying HTTP status and Ollama-shaped JSON error text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeError {
    pub status: u16,
    pub message: String,
}

impl BridgeError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn from_port(status: u16, raw: String) -> Self {
        let msg = raw
            .strip_prefix("ollama_bridge.BridgeError: ")
            .unwrap_or(&raw)
            .to_string();
        Self::new(status, msg)
    }
}

impl std::fmt::Display for BridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BridgeError {}

impl IntoResponse for BridgeError {
    fn into_response(self) -> Response {
        json_response(
            StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            &json!({ "error": self.message }),
        )
    }
}

fn json_response(status: StatusCode, value: &Value) -> Response {
    let bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    resp
}

fn format_utc_now() -> String {
    if let Ok(tag_val) = port::tag(json!({ "id": "" }))
        && let Some(ts) = tag_val.get("modified_at").and_then(Value::as_str)
    {
        return ts.to_string();
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format!("{secs}Z")
}

fn error_text_str(raw: Value) -> String {
    error_text(raw)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default()
}

fn count_i64(val: Value) -> i64 {
    count(val).ok().and_then(|v| v.as_i64()).unwrap_or(0)
}

fn is_failed(val: &Value) -> bool {
    failed(val.clone())
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// Local OpenAI-compatible backend client (plaintext HTTP, re-verified local every call, no key).
#[derive(Clone)]
pub struct Backend {
    pub host: Arc<Mutex<String>>,
    pub port: u16,
    pub prefix: String,
    pub url: String,
    answered_at: Arc<Mutex<Option<String>>>,
}

impl Backend {
    /// Validate and construct a backend pointing at a local OpenAI-compatible base URL.
    pub fn new(raw_url: &str) -> Result<Self, String> {
        let trimmed = raw_url.trim();
        let parsed = Url::parse(trimmed).map_err(|_| {
            "The backend must look like http://127.0.0.1:8000/v1: plain http, no credentials"
                .to_string()
        })?;
        let port = parsed.port().unwrap_or(80);
        if parsed.scheme() != "http"
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(
                "The backend must look like http://127.0.0.1:8000/v1: plain http, no credentials"
                    .to_string(),
            );
        }
        let host = parsed
            .host_str()
            .unwrap_or_default()
            .trim_matches(['[', ']'])
            .to_string();
        let path_trimmed = parsed.path().trim_end_matches('/');
        let prefix = if path_trimmed.is_empty() {
            "/v1".to_string()
        } else {
            path_trimmed.to_string()
        };
        let authority = match parsed.port() {
            Some(p) => format!("{}:{}", parsed.host_str().unwrap_or_default(), p),
            None => parsed.host_str().unwrap_or_default().to_string(),
        };
        let url = format!("http://{authority}{prefix}");

        local_addresses(Value::String(host.clone()), Value::from(port))
            .map_err(|e| BridgeError::from_port(502, e).message)?;

        Ok(Self {
            host: Arc::new(Mutex::new(host)),
            port,
            prefix,
            url,
            answered_at: Arc::new(Mutex::new(None)),
        })
    }

    fn current_host(&self) -> String {
        self.host
            .lock()
            .map_or_else(|poison| poison.into_inner().clone(), |guard| guard.clone())
    }

    /// Resolve local addresses dynamically (re-checked every call) and sort preferred first.
    fn sorted_addresses(&self) -> Result<Vec<IpAddr>, BridgeError> {
        let host = self.current_host();
        let raw = local_addresses(Value::String(host), Value::from(self.port))
            .map_err(|e| BridgeError::from_port(502, e))?;
        let mut seen = HashSet::new();
        let mut unique = Vec::new();
        if let Some(arr) = raw.as_array() {
            for item in arr {
                if let Some(addr_str) = item.as_str() {
                    let clean = addr_str.split('%').next().unwrap_or(addr_str).to_string();
                    if seen.insert(clean.clone())
                        && let Ok(ip) = clean.parse::<IpAddr>()
                    {
                        unique.push((clean, ip));
                    }
                }
            }
        }
        let answered = self.answered_at.lock().map_or(None, |guard| guard.clone());
        unique.sort_by_key(|(s, ip)| (answered.as_deref() != Some(s.as_str()), ip.is_ipv6()));
        Ok(unique.into_iter().map(|(_, ip)| ip).collect())
    }

    /// Send one HTTP request to the local backend, connecting via verified local IPs only.
    pub async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<reqwest::Response, BridgeError> {
        let addrs = self.sorted_addresses()?;
        let host = self.current_host();
        let target_url = format!("http://{host}:{}{}{}", self.port, self.prefix, path);
        let mut last_err = String::from("no addresses resolved");

        for ip in addrs {
            let sock = SocketAddr::new(ip, self.port);
            let client = reqwest::Client::builder()
                .no_proxy()
                .pool_max_idle_per_host(0)
                .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_S))
                .read_timeout(Duration::from_secs(READ_TIMEOUT_S))
                .resolve(&host, sock)
                .build()
                .map_err(|e| {
                    BridgeError::new(
                        502,
                        format!("The model server at {} is not answering: {e}", self.url),
                    )
                })?;

            let mut builder = client
                .request(method.clone(), &target_url)
                .header(reqwest::header::ACCEPT, "application/json");
            if let Some(payload) = body {
                builder = builder.json(payload);
            }
            match builder.send().await {
                Ok(resp) => {
                    if let Ok(mut guard) = self.answered_at.lock() {
                        *guard = Some(ip.to_string());
                    }
                    let status = resp.status();
                    if status.as_u16() >= 400 {
                        let bytes = resp.bytes().await.unwrap_or_default();
                        let truncated = &bytes[..bytes.len().min(4096)];
                        let raw_str = String::from_utf8_lossy(truncated).into_owned();
                        let detail = error_text_str(Value::String(raw_str));
                        let msg = if detail.is_empty() {
                            format!("The model server answered HTTP {}", status.as_u16())
                        } else {
                            detail
                        };
                        return Err(BridgeError::new(status.as_u16(), msg));
                    }
                    return Ok(resp);
                }
                Err(err) => {
                    last_err = err.to_string();
                }
            }
        }

        Err(BridgeError::new(
            502,
            format!(
                "The model server at {} is not answering: {last_err}",
                self.url
            ),
        ))
    }

    /// Fetch model rows from `GET /models`.
    pub async fn models(&self) -> Result<Vec<Value>, BridgeError> {
        let resp = self.request(reqwest::Method::GET, "/models", None).await?;
        let text = resp
            .text()
            .await
            .map_err(|_| BridgeError::new(502, "The model server's model list is not JSON"))?;
        let data: Value = serde_json::from_str(&text)
            .map_err(|_| BridgeError::new(502, "The model server's model list is not JSON"))?;
        let Some(rows) = data.get("data").and_then(Value::as_array) else {
            return Ok(Vec::new());
        };
        Ok(rows
            .iter()
            .filter(|row| {
                row.as_object()
                    .and_then(|m| m.get("id"))
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
            })
            .cloned()
            .collect())
    }
}

/// Stateful accumulator for translating one OpenAI chat stream or response to Ollama JSON lines.
pub struct Reply {
    pub model: String,
    started: Instant,
    pub finish: Option<String>,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub answered: bool,
}

impl Reply {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            started: Instant::now(),
            finish: None,
            prompt_tokens: 0,
            completion_tokens: 0,
            answered: false,
        }
    }

    pub fn take(&mut self, chunk: &Value) -> (String, String) {
        let Some(map) = chunk.as_object() else {
            return (String::new(), String::new());
        };
        if let Some(usage) = map.get("usage").and_then(Value::as_object) {
            self.prompt_tokens =
                count_i64(usage.get("prompt_tokens").cloned().unwrap_or(Value::Null));
            self.completion_tokens = count_i64(
                usage
                    .get("completion_tokens")
                    .cloned()
                    .unwrap_or(Value::Null),
            );
        }
        let choice = map
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_object);
        if let Some(c) = choice {
            if !c.is_empty() {
                self.answered = true;
            }
            if let Some(reason) = c.get("finish_reason").and_then(Value::as_str)
                && !reason.is_empty()
            {
                self.finish = Some(reason.to_string());
            }
            let part = c
                .get("delta")
                .and_then(Value::as_object)
                .filter(|m| !m.is_empty())
                .or_else(|| c.get("message").and_then(Value::as_object));
            if let Some(p) = part {
                let content = p
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let thinking = THINKING_FIELDS
                    .iter()
                    .find_map(|field| p.get(*field).and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string();
                return (content, thinking);
            }
        }
        (String::new(), String::new())
    }

    pub fn line(&self, content: &str, thinking: &str, done: bool) -> Value {
        let mut msg = Map::new();
        msg.insert("role".into(), Value::String("assistant".into()));
        msg.insert("content".into(), Value::String(content.to_string()));
        if !thinking.is_empty() {
            msg.insert("thinking".into(), Value::String(thinking.to_string()));
        }
        let mut out = Map::new();
        out.insert("model".into(), Value::String(self.model.clone()));
        out.insert("created_at".into(), Value::String(format_utc_now()));
        out.insert("message".into(), Value::Object(msg));
        out.insert("done".into(), Value::Bool(done));
        if done {
            out.insert(
                "done_reason".into(),
                Value::String(self.finish.clone().unwrap_or_else(|| "stop".into())),
            );
            out.insert("prompt_eval_count".into(), Value::from(self.prompt_tokens));
            out.insert("eval_count".into(), Value::from(self.completion_tokens));
            let nanos = self.started.elapsed().as_nanos().min(i64::MAX as u128) as i64;
            out.insert("total_duration".into(), Value::from(nanos));
        }
        Value::Object(out)
    }
}

/// Shared runtime state of the Ollama-compatible HTTP bridge.
#[derive(Clone)]
pub struct BridgeState {
    pub backend: Backend,
    pub loopback_only: bool,
    pub think_switch: bool,
    pub verbose: bool,
}

fn is_loopback_host_header(raw: Option<&str>) -> bool {
    let Some(header_val) = raw else {
        return false;
    };
    let trimmed = header_val.trim();
    if trimmed.is_empty() || trimmed.contains(['/', '\\', '@', '?', '#']) {
        return false;
    }
    let host_only = if trimmed.starts_with('[') {
        let Some(end) = trimmed.find(']') else {
            return false;
        };
        let rest = &trimmed[end + 1..];
        if !rest.is_empty() {
            let Some(port_str) = rest.strip_prefix(':') else {
                return false;
            };
            if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
        }
        &trimmed[1..end]
    } else if let Some((h, p)) = trimmed.split_once(':') {
        if h.is_empty() || p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        h
    } else {
        trimmed
    };

    if host_only.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host_only.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

async fn guard_middleware(
    State(state): State<Arc<BridgeState>>,
    req: Request,
    next: Next,
) -> Response {
    if req.method() == Method::OPTIONS {
        return StatusCode::NOT_IMPLEMENTED.into_response();
    }
    let headers: &HeaderMap = req.headers();
    if headers.get(header::ORIGIN).is_some_and(|v| !v.is_empty()) {
        return BridgeError::new(403, "Requests from web pages are refused").into_response();
    }
    if state.loopback_only {
        let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
        if !is_loopback_host_header(host) {
            return BridgeError::new(400, "This bridge listens on this machine only")
                .into_response();
        }
    }
    next.run(req).await
}

async fn parse_json_body(body: axum::body::Body) -> Result<Value, BridgeError> {
    let bytes = axum::body::to_bytes(body, MAX_BODY)
        .await
        .map_err(|_| BridgeError::new(400, "A JSON body is required"))?;
    if bytes.is_empty() {
        return Err(BridgeError::new(400, "A JSON body is required"));
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| BridgeError::new(400, "The request body is not JSON"))
}

fn log_error(state: &BridgeState, path: &str, err: &BridgeError) {
    if err.status >= 500 || state.verbose {
        eprintln!("ollama-bridge: {path} -> {} {}", err.status, err.message);
    }
}

async fn handle_root(method: Method) -> Response {
    let mut resp = Response::new(if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from("Ollama is running")
    });
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp
}

async fn handle_version(State(state): State<Arc<BridgeState>>) -> Response {
    match state.backend.models().await {
        Ok(_) => json_response(
            StatusCode::OK,
            &json!({ "version": format!("{VERSION} (ollama-bridge)") }),
        ),
        Err(err) => {
            log_error(&state, "/api/version", &err);
            err.into_response()
        }
    }
}

async fn handle_tags(State(state): State<Arc<BridgeState>>) -> Response {
    match state.backend.models().await {
        Ok(rows) => {
            let mut models = Vec::with_capacity(rows.len());
            for row in rows {
                if let Ok(t) = port::tag(row) {
                    models.push(t);
                }
            }
            json_response(StatusCode::OK, &json!({ "models": models }))
        }
        Err(err) => {
            log_error(&state, "/api/tags", &err);
            err.into_response()
        }
    }
}

async fn handle_show(State(state): State<Arc<BridgeState>>, body: Body) -> Response {
    let doc = match parse_json_body(body).await {
        Ok(v) => v,
        Err(err) => {
            log_error(&state, "/api/show", &err);
            return err.into_response();
        }
    };
    let name = doc
        .as_object()
        .and_then(|m| m.get("model").or_else(|| m.get("name")))
        .and_then(Value::as_str);
    let rows = match state.backend.models().await {
        Ok(r) => r,
        Err(err) => {
            log_error(&state, "/api/show", &err);
            return err.into_response();
        }
    };
    if let Some(target_name) = name {
        for row in rows {
            if row.get("id").and_then(Value::as_str) == Some(target_name) {
                match port::show(row, Value::Bool(state.think_switch)) {
                    Ok(shown) => return json_response(StatusCode::OK, &shown),
                    Err(e) => {
                        let err = BridgeError::from_port(502, e);
                        log_error(&state, "/api/show", &err);
                        return err.into_response();
                    }
                }
            }
        }
    }
    let display = name.unwrap_or("None");
    let err = BridgeError::new(404, format!("model '{display}' not found"));
    log_error(&state, "/api/show", &err);
    err.into_response()
}

fn ndjson_line(value: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    bytes.push(b'\n');
    bytes
}

async fn handle_chat(State(state): State<Arc<BridgeState>>, body: Body) -> Response {
    let doc = match parse_json_body(body).await {
        Ok(v) => v,
        Err(err) => {
            log_error(&state, "/api/chat", &err);
            return err.into_response();
        }
    };
    let mapped = match port::chat_request(doc, state.think_switch) {
        Ok(req) => req,
        Err(e) => {
            let err = BridgeError::from_port(400, e);
            log_error(&state, "/api/chat", &err);
            return err.into_response();
        }
    };
    let model_name = mapped
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let streaming = mapped.get("stream").and_then(Value::as_bool) != Some(false);
    let mut reply = Reply::new(model_name);

    let resp = match state
        .backend
        .request(reqwest::Method::POST, "/chat/completions", Some(&mapped))
        .await
    {
        Ok(r) => r,
        Err(err) => {
            log_error(&state, "/api/chat", &err);
            return err.into_response();
        }
    };

    if !streaming {
        let text = match resp.text().await {
            Ok(t) => t,
            Err(_) => {
                let err = BridgeError::new(502, "The model server's answer is not JSON");
                log_error(&state, "/api/chat", &err);
                return err.into_response();
            }
        };
        let whole: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => {
                let err = BridgeError::new(502, "The model server's answer is not JSON");
                log_error(&state, "/api/chat", &err);
                return err.into_response();
            }
        };
        if is_failed(&whole) {
            let msg = error_text_str(whole);
            let err = BridgeError::new(
                502,
                if msg.is_empty() {
                    "The model server reported an error".to_string()
                } else {
                    msg
                },
            );
            log_error(&state, "/api/chat", &err);
            return err.into_response();
        }
        let (content, thinking) = reply.take(&whole);
        if !reply.answered {
            let err = BridgeError::new(502, "The model server's answer has no reply in it");
            log_error(&state, "/api/chat", &err);
            return err.into_response();
        }
        return json_response(StatusCode::OK, &reply.line(&content, &thinking, true));
    }

    // Stream SSE chunks into Ollama-compatible NDJSON frames; dropping this stream drops the
    // upstream reqwest response immediately, halting generation when the caller hangs up.
    struct StreamState {
        bytes: futures_util::stream::BoxStream<'static, Result<axum::body::Bytes, reqwest::Error>>,
        buf: Vec<u8>,
        reply: Reply,
        ended: bool,
        finished: bool,
        state: Arc<BridgeState>,
    }

    let initial = StreamState {
        bytes: Box::pin(resp.bytes_stream()),
        buf: Vec::new(),
        reply,
        ended: false,
        finished: false,
        state,
    };

    let out_stream = futures_util::stream::unfold(initial, |mut st| async move {
        if st.finished {
            return None;
        }
        loop {
            if let Some(pos) = st.buf.iter().position(|&b| b == b'\n') {
                let line_bytes: Vec<u8> = st.buf.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line_bytes);
                let trimmed = line.trim();
                let Some(rest) = trimmed.strip_prefix("data:") else {
                    continue;
                };
                let payload = rest.trim();
                if payload == "[DONE]" {
                    st.ended = true;
                    st.finished = true;
                    if !st.reply.answered {
                        let err =
                            BridgeError::new(502, "The model server's answer has no reply in it");
                        log_error(&st.state, "/api/chat", &err);
                        return Some((
                            Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(
                                ndjson_line(&json!({ "error": err.message })),
                            )),
                            st,
                        ));
                    }
                    return Some((
                        Ok(axum::body::Bytes::from(ndjson_line(
                            &st.reply.line("", "", true),
                        ))),
                        st,
                    ));
                }
                let Ok(event) = serde_json::from_str::<Value>(payload) else {
                    continue;
                };
                if is_failed(&event) {
                    let msg = error_text_str(event);
                    let err = BridgeError::new(
                        502,
                        if msg.is_empty() {
                            "The model server reported an error".to_string()
                        } else {
                            msg
                        },
                    );
                    log_error(&st.state, "/api/chat", &err);
                    st.finished = true;
                    return Some((
                        Ok(axum::body::Bytes::from(ndjson_line(
                            &json!({ "error": err.message }),
                        ))),
                        st,
                    ));
                }
                let (content, thinking) = st.reply.take(&event);
                if !content.is_empty() || !thinking.is_empty() {
                    return Some((
                        Ok(axum::body::Bytes::from(ndjson_line(
                            &st.reply.line(&content, &thinking, false),
                        ))),
                        st,
                    ));
                }
                continue;
            }

            match st.bytes.next().await {
                Some(Ok(chunk)) => {
                    st.buf.extend_from_slice(&chunk);
                }
                Some(Err(err)) => {
                    st.finished = true;
                    let bridge_err =
                        BridgeError::new(502, format!("The model server stopped answering: {err}"));
                    log_error(&st.state, "/api/chat", &bridge_err);
                    return Some((
                        Ok(axum::body::Bytes::from(ndjson_line(
                            &json!({ "error": bridge_err.message }),
                        ))),
                        st,
                    ));
                }
                None => {
                    st.finished = true;
                    if !st.ended && st.reply.finish.is_none() {
                        let err = BridgeError::new(
                            502,
                            "The model server ended the answer before it was finished",
                        );
                        log_error(&st.state, "/api/chat", &err);
                        return Some((
                            Ok(axum::body::Bytes::from(ndjson_line(
                                &json!({ "error": err.message }),
                            ))),
                            st,
                        ));
                    }
                    if !st.reply.answered {
                        let err =
                            BridgeError::new(502, "The model server's answer has no reply in it");
                        log_error(&st.state, "/api/chat", &err);
                        return Some((
                            Ok(axum::body::Bytes::from(ndjson_line(
                                &json!({ "error": err.message }),
                            ))),
                            st,
                        ));
                    }
                    return Some((
                        Ok(axum::body::Bytes::from(ndjson_line(
                            &st.reply.line("", "", true),
                        ))),
                        st,
                    ));
                }
            }
        }
    });

    let mut out_resp = Response::new(Body::from_stream(out_stream));
    *out_resp.status_mut() = StatusCode::OK;
    out_resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    out_resp
}

async fn handle_fallback(State(state): State<Arc<BridgeState>>, req: Request) -> Response {
    let err = BridgeError::new(404, "The bridge does not answer this part of Ollama's API");
    log_error(&state, req.uri().path(), &err);
    err.into_response()
}

/// Build the Axum router for `state`.
pub fn router(state: Arc<BridgeState>) -> Router {
    Router::new()
        .route("/", get(handle_root).head(handle_root))
        .route("/api/version", get(handle_version))
        .route("/api/tags", get(handle_tags))
        .route("/api/ps", get(handle_tags))
        .route("/api/show", post(handle_show))
        .route("/api/chat", post(handle_chat))
        .fallback(handle_fallback)
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            guard_middleware,
        ))
        .with_state(state)
}

/// Parse `--listen host:port` into socket string and whether the bind address is loopback.
pub fn parse_listen(listen: &str) -> Result<(String, bool), String> {
    let (raw_host, raw_port) = listen
        .rsplit_once(':')
        .ok_or_else(|| format!("invalid --listen address {listen:?}"))?;
    let port: u16 = raw_port
        .parse()
        .map_err(|_| format!("invalid --listen port {raw_port:?}"))?;
    let host_clean = if raw_host.is_empty() {
        "127.0.0.1"
    } else {
        raw_host.trim_matches(['[', ']'])
    };
    let loopback_only = host_clean
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback());
    let bind_addr = if host_clean.contains(':') {
        format!("[{host_clean}]:{port}")
    } else {
        format!("{host_clean}:{port}")
    };
    Ok((bind_addr, loopback_only))
}

/// Running bridge handle for clean embedded spawning and shutdown.
pub struct BridgeServer {
    pub state: Arc<BridgeState>,
    pub local_addr: SocketAddr,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl BridgeServer {
    /// Start the HTTP bridge in a background Tokio task.
    pub async fn start(
        backend_url: &str,
        listen: &str,
        think_switch: bool,
        verbose: bool,
    ) -> Result<Self, String> {
        let backend = Backend::new(backend_url)?;
        let (bind_addr, loopback_only) = parse_listen(listen)?;
        let listener = TcpListener::bind(&bind_addr)
            .await
            .map_err(|e| format!("failed to bind {bind_addr}: {e}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| format!("failed to inspect socket address: {e}"))?;
        let effective_loopback = loopback_only || local_addr.ip().is_loopback();
        let state = Arc::new(BridgeState {
            backend,
            loopback_only: effective_loopback,
            think_switch,
            verbose,
        });
        let app = router(Arc::clone(&state));
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await;
        });
        Ok(Self {
            state,
            local_addr,
            shutdown: Some(tx),
            task,
        })
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.local_addr)
    }

    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        let _ = self.task.await;
    }
}

/// Run the bridge CLI (`ollama-bridge --backend ... [--listen ...] [--no-think-switch] [--verbose]`).
pub async fn run_cli(
    backend_url: &str,
    listen: &str,
    think_switch: bool,
    verbose: bool,
) -> Result<(), String> {
    let server = BridgeServer::start(backend_url, listen, think_switch, verbose).await?;
    println!(
        "ollama-bridge {VERSION}: http://{} -> {}",
        server.local_addr, server.state.backend.url
    );
    match server.state.backend.models().await {
        Ok(rows) => {
            let names: Vec<&str> = rows
                .iter()
                .filter_map(|r| r.get("id").and_then(Value::as_str))
                .collect();
            println!(
                "  serving: {}",
                if names.is_empty() {
                    "no models listed".to_string()
                } else {
                    names.join(", ")
                }
            );
        }
        Err(err) => {
            println!(
                "  the model server is not answering yet ({}); the bridge waits for it",
                err.message
            );
        }
    }
    println!(
        "  on OpenAmika's Setup page: Brain -> Ollama -> Ollama server: http://{} -> Detect models",
        server.local_addr
    );
    let _ = tokio::signal::ctrl_c().await;
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method;

    #[test]
    fn backend_rejects_public_and_non_http_urls() {
        for bad in [
            "http://8.8.8.8:8000/v1",
            "https://127.0.0.1:8000/v1",
            "http://user:secret@127.0.0.1:8000/v1",
            "http://127.0.0.1:8000/v1?api_key=secret",
            "127.0.0.1:8000",
            "",
            "http://127.0.0.1:notaport/v1",
        ] {
            assert!(Backend::new(bad).is_err(), "expected Err for {bad}");
        }
        assert_eq!(
            Backend::new("http://localhost:8000").expect("local ok").url,
            "http://localhost:8000/v1"
        );
        assert_eq!(
            Backend::new("http://192.168.1.20:8000/v1/")
                .expect("rfc1918 ok")
                .url,
            "http://192.168.1.20:8000/v1"
        );
    }

    #[test]
    fn loopback_host_header_blocks_dns_rebinding() {
        for good in [
            Some("localhost:11435"),
            Some("LocalHost:11435"),
            Some("127.0.0.1:11435"),
            Some("127.0.0.1"),
            Some("[::1]:11435"),
        ] {
            assert!(
                is_loopback_host_header(good),
                "expected loopback for {good:?}"
            );
        }
        for bad in [
            None,
            Some(""),
            Some("its-own-name.example.com:11435"),
            Some("127.0.0.1.nip.io:11435"),
            Some("localhost.:11435"),
            Some("[::1"),
        ] {
            assert!(!is_loopback_host_header(bad), "expected reject for {bad:?}");
        }
    }

    #[tokio::test]
    async fn proxy_end_to_end_streaming_guards_and_errors() {
        use axum::Json;
        use std::sync::atomic::{AtomicBool, Ordering};

        let mid_error = Arc::new(AtomicBool::new(false));
        let mid_error_srv = Arc::clone(&mid_error);

        let mock_app = Router::new()
            .route(
                "/v1/models",
                get(|| async {
                    Json(json!({
                        "data": [{"id": "qwen-test", "max_model_len": 24576}]
                    }))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(move |Json(req): Json<Value>| {
                    let mid = Arc::clone(&mid_error_srv);
                    async move {
                        if req.get("stream").and_then(Value::as_bool) == Some(false) {
                            return Json(json!({
                                "model": "qwen-test",
                                "choices": [{"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": "{\"facts\":[]}"}}],
                                "usage": {"prompt_tokens": 10, "completion_tokens": 4}
                            }))
                            .into_response();
                        }
                        let mut chunks = vec![
                            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hm\"}}]}\n\n".to_string(),
                            "data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n".to_string(),
                        ];
                        if mid.load(Ordering::SeqCst) {
                            chunks.push(
                                "data: {\"object\":\"error\",\"message\":\"CUDA out of memory\"}\n\n"
                                    .to_string(),
                            );
                        } else {
                            chunks.push(
                                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n"
                                    .to_string(),
                            );
                            chunks.push(
                                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":2}}\n\n"
                                    .to_string(),
                            );
                        }
                        chunks.push("data: [DONE]\n\n".to_string());
                        let s = futures_util::stream::iter(
                            chunks
                                .into_iter()
                                .map(|c| Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(c))),
                        );
                        let mut r = Response::new(Body::from_stream(s));
                        r.headers_mut()
                            .insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
                        r
                    }
                }),
            );

        let mock_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
        let mock_addr = mock_listener.local_addr().expect("mock addr");
        let mock_task = tokio::spawn(async move {
            let _ = axum::serve(mock_listener, mock_app).await;
        });

        let bridge = BridgeServer::start(
            &format!("http://{mock_addr}/v1"),
            "127.0.0.1:0",
            true,
            false,
        )
        .await
        .expect("bridge start");
        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("client");
        let base = bridge.url();

        assert_eq!(
            client
                .get(format!("{base}/"))
                .send()
                .await
                .expect("root")
                .text()
                .await
                .expect("text"),
            "Ollama is running"
        );
        let tags: Value = client
            .get(format!("{base}/api/tags"))
            .send()
            .await
            .expect("tags")
            .json()
            .await
            .expect("tags json");
        assert_eq!(tags["models"][0]["name"], "qwen-test");

        let shown: Value = client
            .post(format!("{base}/api/show"))
            .json(&json!({"model": "qwen-test"}))
            .send()
            .await
            .expect("show")
            .json()
            .await
            .expect("show json");
        assert_eq!(shown["capabilities"], json!(["completion", "thinking"]));
        assert_eq!(shown["model_info"]["openai.context_length"], 24576);

        let origin_refused = client
            .get(format!("{base}/api/tags"))
            .header("Origin", "https://example.com")
            .send()
            .await
            .expect("origin refused");
        assert_eq!(origin_refused.status(), 403);
        assert!(
            origin_refused
                .headers()
                .keys()
                .all(|k| !k.as_str().to_lowercase().starts_with("access-control-"))
        );

        let options = client
            .request(Method::OPTIONS, format!("{base}/api/chat"))
            .header("Origin", "https://example.com")
            .send()
            .await
            .expect("options");
        assert_eq!(options.status(), 501);

        let streamed = client
            .post(format!("{base}/api/chat"))
            .json(&json!({
                "model": "qwen-test",
                "messages": [{"role": "user", "content": "u"}]
            }))
            .send()
            .await
            .expect("stream chat")
            .text()
            .await
            .expect("ndjson");
        let lines: Vec<Value> = streamed
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).expect("valid ndjson line"))
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["message"]["thinking"], "hm");
        assert_eq!(lines[1]["message"]["content"], "Hi");
        assert_eq!(lines[2]["done"], true);
        assert_eq!(lines[2]["prompt_eval_count"], 7);
        assert_eq!(lines[2]["eval_count"], 2);

        mid_error.store(true, Ordering::SeqCst);
        let err_stream = client
            .post(format!("{base}/api/chat"))
            .json(&json!({
                "model": "qwen-test",
                "messages": [{"role": "user", "content": "u"}]
            }))
            .send()
            .await
            .expect("err stream")
            .text()
            .await
            .expect("ndjson err");
        let err_lines: Vec<Value> = err_stream
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).expect("valid err ndjson line"))
            .collect();
        assert_eq!(
            err_lines.last().expect("err")["error"],
            "CUDA out of memory"
        );
        assert!(
            !err_lines
                .iter()
                .any(|l| l.get("done") == Some(&Value::Bool(true)))
        );

        bridge.shutdown().await;
        mock_task.abort();
    }
}
