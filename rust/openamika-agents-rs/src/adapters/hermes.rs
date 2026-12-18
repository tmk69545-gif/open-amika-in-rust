//! Hermes Agent adapter (`servers/openamika-agents/openamika_agents/adapters/hermes.py`).

use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use regex::Regex;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use reqwest::{Client, Response};
use serde_json::{Map, Value, json};

use crate::adapters::{AgentAdapter, ProbeOutcome, first_text, probe, shown_url};
use crate::jobs::Job;
use crate::sse::SseDecoder;

pub const REFUSAL_TTL_S: f64 = 600.0;
static BROWSER_TOOL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)browser").unwrap());
static HOST_SANITIZE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").unwrap());

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn terminal_state(status: &str) -> Option<&'static str> {
    match status {
        "completed" => Some("done"),
        "failed" | "interrupted" | "unknown" => Some("failed"),
        "cancelled" => Some("stopped"),
        _ => None,
    }
}

pub fn looks_like_question(text: &str) -> bool {
    text.lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .is_some_and(|l| l.ends_with(['?', '？']))
}

fn preview(doc: &Value) -> String {
    let val = doc.get("preview").unwrap_or(&Value::Null);
    let text = match val {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    };
    text.chars().take(200).collect()
}

#[derive(Debug, Clone)]
pub struct HermesHttpError {
    pub method: String,
    pub path: String,
    pub status: u16,
    pub code: Option<String>,
    pub message: String,
}

impl std::fmt::Display for HermesHttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = match &self.code {
            Some(c) if c != &self.message => format!("HTTP {} {c}", self.status),
            _ => format!("HTTP {}", self.status),
        };
        if self.message.is_empty() {
            write!(f, "Hermes refused {} {}: {what}", self.method, self.path)
        } else {
            write!(
                f,
                "Hermes refused {} {}: {what} — {}",
                self.method, self.path, self.message
            )
        }
    }
}

impl std::error::Error for HermesHttpError {}

async fn parse_checked(resp: Response, method: &str, path: &str) -> Result<Value, HermesHttpError> {
    let status = resp.status().as_u16();
    let bytes = resp.bytes().await.unwrap_or_default();
    if status >= 400 {
        let raw_text = String::from_utf8_lossy(&bytes);
        let mut code = None;
        let mut message: String = raw_text.chars().take(200).collect();
        if let Ok(doc) = serde_json::from_str::<Value>(&raw_text)
            && let Some(err) = doc.get("error")
        {
            if let Some(obj) = err.as_object() {
                code = obj
                    .get("code")
                    .and_then(Value::as_str)
                    .map(|s| s.chars().take(60).collect::<String>())
                    .filter(|s| !s.is_empty());
                let m = obj
                    .get("message")
                    .and_then(Value::as_str)
                    .or(code.as_deref())
                    .unwrap_or("");
                message = m.chars().take(200).collect();
            } else if let Some(s) = err.as_str() {
                code = Some(s.chars().take(60).collect());
                message = s.chars().take(200).collect();
            }
        }
        return Err(HermesHttpError {
            method: method.into(),
            path: path.into(),
            status,
            code,
            message,
        });
    }
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    Ok(serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({})))
}

#[derive(Default)]
struct HermesRuntime {
    session_id: String,
    session_note: Option<String>,
    last_refusal: Option<(f64, String)>,
    fallback_tried: bool,
}

#[derive(Clone)]
pub struct HermesAdapter {
    pub base: String,
    key: String,
    configured_session: String,
    instructions: String,
    timeout_s: f64,
    poll_s: f64,
    provider: String,
    model: String,
    client: Client,
    state: Arc<Mutex<HermesRuntime>>,
}

impl HermesAdapter {
    pub fn from_env(timeout_s: f64) -> Self {
        let base = std::env::var("HERMES_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:8642".into())
            .trim_end_matches('/')
            .to_string();
        let key = std::env::var("HERMES_API_KEY").unwrap_or_default();
        let session = std::env::var("HERMES_SESSION").unwrap_or_else(|_| "openamika".into());
        let instructions = std::env::var("HERMES_INSTRUCTIONS").unwrap_or_default();
        let provider = std::env::var("HERMES_PROVIDER")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "openrouter".into());
        let model = std::env::var("HERMES_MODEL")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        Self::new(
            base,
            key,
            session,
            instructions,
            provider,
            model,
            timeout_s,
            2.0,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        base_url: String,
        key: String,
        session_id: String,
        instructions: String,
        provider: String,
        model: String,
        timeout_s: f64,
        poll_s: f64,
    ) -> Self {
        let client = openamika_po_contract::http::client_builder()
            .timeout(Duration::from_secs(90))
            .connect_timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| openamika_po_contract::http::client());
        Self {
            base: base_url.trim_end_matches('/').to_string(),
            key,
            configured_session: session_id.clone(),
            instructions,
            timeout_s,
            poll_s,
            provider,
            model,
            client,
            state: Arc::new(Mutex::new(HermesRuntime {
                session_id,
                ..Default::default()
            })),
        }
    }

    fn headers(&self, accept_sse: bool) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if !self.key.is_empty()
            && let Ok(val) = HeaderValue::from_str(&format!("Bearer {}", self.key))
        {
            h.insert(AUTHORIZATION, val);
        }
        if accept_sse {
            h.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
        }
        h
    }

    fn said(&self, text: &str) -> String {
        text.replace(&self.base, &shown_url(&self.base))
    }

    fn fallback_session_id(&self) -> String {
        let host_raw = std::env::var("HOSTNAME").unwrap_or_else(|_| "local".into());
        let cleaned = HOST_SANITIZE_RE
            .replace_all(&host_raw.to_lowercase(), "-")
            .trim_matches('-')
            .chars()
            .take(24)
            .collect::<String>();
        let host = if cleaned.is_empty() {
            "local"
        } else {
            &cleaned
        };
        format!("{}-{host}", self.configured_session)
    }

    async fn post_json(&self, path: &str, body: &Value) -> Result<Value, String> {
        let url = format!("{}{path}", self.base);
        let resp = self
            .client
            .post(&url)
            .headers(self.headers(false))
            .json(body)
            .send()
            .await
            .map_err(|e| self.said(&e.to_string()))?;
        parse_checked(resp, "POST", path)
            .await
            .map_err(|e| e.to_string())
    }

    async fn post_checked(&self, path: &str, body: &Value) -> Result<Value, HermesHttpError> {
        let url = format!("{}{path}", self.base);
        let resp = self
            .client
            .post(&url)
            .headers(self.headers(false))
            .json(body)
            .send()
            .await
            .map_err(|e| HermesHttpError {
                method: "POST".into(),
                path: path.into(),
                status: 0,
                code: None,
                message: self.said(&e.to_string()),
            })?;
        parse_checked(resp, "POST", path).await
    }

    async fn get_json(&self, path: &str) -> Result<Value, String> {
        let url = format!("{}{path}", self.base);
        let resp = self
            .client
            .get(&url)
            .headers(self.headers(false))
            .send()
            .await
            .map_err(|e| self.said(&e.to_string()))?;
        parse_checked(resp, "GET", path)
            .await
            .map_err(|e| e.to_string())
    }

    async fn safe_run(&self, run_id: &str) -> Value {
        self.get_json(&format!("/v1/runs/{run_id}"))
            .await
            .unwrap_or_else(|_| json!({}))
    }

    fn account_usage(&self, job: &Job, run_doc: &Value) {
        let Some(usage) = run_doc.get("usage").and_then(Value::as_object) else {
            return;
        };
        let in_tok = usage
            .get("input_tokens")
            .or_else(|| usage.get("prompt_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let out_tok = usage
            .get("output_tokens")
            .or_else(|| usage.get("completion_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        job.fold_usage(&self.provider, &self.model, in_tok, out_tok);
    }

    async fn launch_run(&self, job: &Job, text: &str) {
        let session_id = {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .session_id
                .clone()
        };
        let mut body = json!({ "input": text, "session_id": session_id });
        if !self.instructions.is_empty()
            && let Some(m) = body.as_object_mut()
        {
            m.insert("instructions".into(), json!(self.instructions));
        }

        let res = match self.post_checked("/v1/runs", &body).await {
            Ok(doc) => Ok(doc),
            Err(err) if err.status == 409 && err.code.as_deref() == Some("profile_mismatch") => {
                let should_retry = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.fallback_tried {
                        false
                    } else {
                        st.fallback_tried = true;
                        let fb = self.fallback_session_id();
                        let note = format!(
                            "Hermes refused the configured session '{}' (profile_mismatch: it was created by another Hermes install); using session '{fb}' on this install instead",
                            self.configured_session
                        );
                        eprintln!("[openamika-agents] hermes: {note}");
                        job.note(&note, None);
                        st.session_note = Some(note);
                        st.session_id = fb.clone();
                        if let Some(m) = body.as_object_mut() {
                            m.insert("session_id".into(), json!(fb));
                        }
                        true
                    }
                };
                if should_retry {
                    self.post_checked("/v1/runs", &body).await
                } else {
                    Err(err)
                }
            }
            Err(err) => Err(err),
        };

        let doc = match res {
            Ok(doc) => {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .last_refusal = None;
                doc
            }
            Err(err) => {
                let msg: String = err.to_string().chars().take(300).collect();
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .last_refusal = Some((now_secs(), msg.clone()));
                job.set_state("failed", None, Some(msg));
                return;
            }
        };

        let run_id = doc
            .get("run_id")
            .or_else(|| doc.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_default();
        if run_id.is_empty() {
            job.set_state(
                "failed",
                None,
                Some(format!(
                    "Hermes returned no run_id: {}",
                    doc.to_string().chars().take(200).collect::<String>()
                )),
            );
            return;
        }
        job.handle_set("run_id", json!(run_id));
        let mut extra = Map::new();
        extra.insert("run_id".into(), json!(run_id));
        job.note("started", Some(extra));
        self.follow_run(job, &run_id).await;
    }

    async fn follow_run(&self, job: &Job, run_id: &str) {
        let deadline = now_secs() + self.timeout_s;
        let mut terminal = false;
        let stream_url = format!("{}/v1/runs/{run_id}/events", self.base);

        match self
            .client
            .get(&stream_url)
            .headers(self.headers(true))
            .send()
            .await
        {
            Ok(resp) if !resp.status().is_client_error() && !resp.status().is_server_error() => {
                let mut stream = resp.bytes_stream();
                let mut decoder = SseDecoder::default();
                let mut buf = String::new();
                while let Some(chunk_res) = stream.next().await {
                    let Ok(bytes) = chunk_res else {
                        break;
                    };
                    buf.push_str(&String::from_utf8_lossy(&bytes));
                    while let Some(pos) = buf.find('\n') {
                        let line: String = buf.drain(..=pos).collect();
                        if let Some((ev, data)) = decoder.feed_line(&line)
                            && self.handle_event(job, run_id, ev.as_deref(), &data).await
                        {
                            terminal = true;
                            break;
                        }
                    }
                    if terminal
                        || now_secs() > deadline
                        || job.handle_get_str("run_id").as_deref() != Some(run_id)
                    {
                        break;
                    }
                }
                if !terminal
                    && let Some((ev, data)) = decoder.finish()
                    && self.handle_event(job, run_id, ev.as_deref(), &data).await
                {
                    terminal = true;
                }
            }
            Ok(resp) => {
                let status = resp.status().as_u16();
                let msg = format!(
                    "event stream closed: Hermes refused GET /v1/runs/{run_id}/events: HTTP {status}"
                );
                job.note(&msg.chars().take(120).collect::<String>(), None);
            }
            Err(err) => {
                let msg = format!("event stream closed: {}", self.said(&err.to_string()));
                job.note(&msg.chars().take(120).collect::<String>(), None);
            }
        }

        if !terminal && job.handle_get_str("run_id").as_deref() == Some(run_id) {
            self.poll_run(job, run_id, deadline).await;
        }
    }

    async fn handle_event(&self, job: &Job, run_id: &str, name: Option<&str>, data: &str) -> bool {
        let doc: Value = if data.is_empty() {
            json!({})
        } else {
            serde_json::from_str(data).unwrap_or_else(|_| json!({ "text": data }))
        };
        let ev_name = name
            .or_else(|| doc.get("type").and_then(Value::as_str))
            .or_else(|| doc.get("event").and_then(Value::as_str))
            .unwrap_or("")
            .trim();

        match ev_name {
            "tool.started" => {
                let tool = doc.get("tool").and_then(Value::as_str).unwrap_or("tool");
                let label = format!("{tool}: {}", preview(&doc))
                    .trim_end_matches([':', ' '])
                    .to_string();
                let mut ex = Map::new();
                ex.insert("tool".into(), json!(doc.get("tool")));
                job.add("progress", &label, Some(ex));
            }
            "tool.completed" | "tool.failed" => {
                let tool = doc.get("tool").and_then(Value::as_str).unwrap_or("tool");
                let flag =
                    if doc.get("error").is_some_and(|v| !v.is_null()) || ev_name == "tool.failed" {
                        "error"
                    } else {
                        "ok"
                    };
                let label = format!("{tool} -> {flag}: {}", preview(&doc))
                    .trim_end_matches([':', ' '])
                    .to_string();
                let mut ex = Map::new();
                ex.insert("tool".into(), json!(doc.get("tool")));
                job.add("progress", &label, Some(ex));
            }
            "message.interim" | "assistant.commentary" => {
                let txt = first_text(&doc, &["text", "content"], "");
                if !txt.is_empty() {
                    job.add("text", &txt, None);
                }
            }
            "approval.request" => self.park(job, run_id, &doc, "approval").await,
            other if other.contains("clarif") => self.park(job, run_id, &doc, "question").await,
            "run.completed" => {
                let run_doc = self.safe_run(run_id).await;
                self.account_usage(job, &run_doc);
                let out = {
                    let from_ev = first_text(&doc, &["output", "result", "text", "content"], "");
                    if !from_ev.is_empty() {
                        from_ev
                    } else {
                        first_text(&run_doc, &["output"], "")
                    }
                };
                self.finish(job, run_id, &out);
                return true;
            }
            "run.failed" | "run.interrupted" => {
                let run_doc = self.safe_run(run_id).await;
                self.account_usage(job, &run_doc);
                let err = first_text(&doc, &["error", "message", "detail"], ev_name);
                job.set_state("failed", None, Some(err));
                return true;
            }
            "run.cancelled" => {
                let run_doc = self.safe_run(run_id).await;
                self.account_usage(job, &run_doc);
                job.set_state("stopped", None, None);
                return true;
            }
            _ => {}
        }
        false
    }

    fn finish(&self, job: &Job, run_id: &str, output: &str) {
        let out = if output.is_empty() {
            "(no output)"
        } else {
            output
        };
        if looks_like_question(out) {
            job.clear_outcome();
            let mut ex = Map::new();
            ex.insert("continuation".into(), json!(true));
            job.set_pending("question", &format!("final:{run_id}"), out, Some(ex));
            let _ = &*BROWSER_TOOL_RE;
            return;
        }
        job.set_state("done", Some(out.to_string()), None);
    }

    async fn park(&self, job: &Job, run_id: &str, doc: &Value, kind: &str) {
        let run_doc = self.safe_run(run_id).await;
        let control = match run_doc.get("pending_controls") {
            Some(Value::Array(arr)) => arr.first().cloned().unwrap_or_else(|| json!({})),
            Some(v @ Value::Object(_)) => v.clone(),
            _ => json!({}),
        };
        let mut ident = first_text(&control, &["prompt_id", "request_id", "id"], "");
        if ident.is_empty() {
            ident = first_text(doc, &["request_id", "prompt_id", "id"], run_id);
        }
        let generation = control
            .get("execution_generation")
            .cloned()
            .or_else(|| doc.get("execution_generation").cloned())
            .unwrap_or(Value::Null);
        let fallback_txt = if kind == "approval" {
            "needs your approval"
        } else {
            "has a question"
        };
        let mut text = first_text(
            &control,
            &["text", "prompt", "message", "preview", "summary"],
            "",
        );
        if text.is_empty() {
            text = first_text(
                doc,
                &["text", "prompt", "message", "preview", "summary", "tool"],
                fallback_txt,
            );
        }
        let mut ex = Map::new();
        ex.insert("generation".into(), generation);
        ex.insert(
            "tool".into(),
            doc.get("tool").cloned().unwrap_or(Value::Null),
        );
        job.set_pending(kind, &ident, &text, Some(ex));
    }

    async fn poll_run(&self, job: &Job, run_id: &str, deadline: f64) {
        while now_secs() < deadline && job.handle_get_str("run_id").as_deref() == Some(run_id) {
            let doc = self.safe_run(run_id).await;
            let status = doc.get("status").and_then(Value::as_str).unwrap_or("");
            if let Some(st) = terminal_state(status) {
                self.account_usage(job, &doc);
                match st {
                    "done" => {
                        self.finish(job, run_id, &first_text(&doc, &["output", "result"], ""))
                    }
                    "failed" => job.set_state(
                        "failed",
                        None,
                        Some(first_text(&doc, &["error", "message"], status)),
                    ),
                    _ => job.set_state("stopped", None, None),
                }
                return;
            }
            if status == "waiting_for_approval" && job.pending().is_none() {
                self.park(job, run_id, &doc, "approval").await;
            }
            tokio::time::sleep(Duration::from_secs_f64(self.poll_s)).await;
        }
        if !job.is_terminal() {
            job.set_state("failed", None, Some("timed out waiting for Hermes".into()));
        }
    }
}

impl AgentAdapter for HermesAdapter {
    fn name(&self) -> &'static str {
        "hermes"
    }

    fn base_url(&self) -> &str {
        &self.base
    }

    fn start_job(&self, job: Job) {
        let adapter = self.clone();
        tokio::spawn(async move {
            let (task, context) = job.task_and_context();
            let text = if context.is_empty() {
                task
            } else {
                format!("{task}\n\n(Context from the person asking: {context})")
            };
            adapter.launch_run(&job, &text).await;
        });
    }

    fn answer(
        &self,
        job: &Job,
        text: &str,
        approval_id: &str,
        approved: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send + '_>>
    {
        let job = job.clone();
        let text = text.to_string();
        let approval_id = approval_id.to_string();
        Box::pin(async move {
            let run_id = job.handle_get_str("run_id").unwrap_or_default();
            let pending = job.pending();
            if let Some(ref p) = pending
                && (p.get("kind").and_then(Value::as_str) == Some("approval")
                    || !approval_id.is_empty())
            {
                let req_id = if !approval_id.is_empty() {
                    approval_id
                } else {
                    p.get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                };
                let mut body = json!({
                    "request_id": req_id,
                    "choice": if approved { "once" } else { "deny" }
                });
                if let Some(generation) = p.get("generation").filter(|v| !v.is_null())
                    && let Some(m) = body.as_object_mut()
                {
                    m.insert("execution_generation".into(), generation.clone());
                }
                self.post_json(&format!("/v1/runs/{run_id}/approval"), &body)
                    .await?;
                job.clear_pending(if approved {
                    "approval granted"
                } else {
                    "approval denied"
                });
                return Ok("ok".into());
            }
            if let Some(ref p) = pending
                && p.get("kind").and_then(Value::as_str) == Some("question")
            {
                if text.is_empty() {
                    return Err(
                        "ValueError: the agent asked a question; give it an answer text".into(),
                    );
                }
                if p.get("continuation").and_then(Value::as_bool) == Some(true) {
                    job.clear_pending("answered");
                    job.clear_outcome();
                    let adapter = self.clone();
                    tokio::spawn(async move {
                        adapter.launch_run(&job, &text).await;
                    });
                    return Ok("continued".into());
                }
                let mut body = json!({
                    "request_id": p.get("id"),
                    "answer": text
                });
                if let Some(generation) = p.get("generation").filter(|v| !v.is_null())
                    && let Some(m) = body.as_object_mut()
                {
                    m.insert("execution_generation".into(), generation.clone());
                }
                self.post_json(&format!("/v1/runs/{run_id}/clarify"), &body)
                    .await?;
                job.clear_pending("answered");
                return Ok("ok".into());
            }
            if text.is_empty() {
                return Err(
                    "ValueError: nothing is pending on this job; give text to continue the conversation".into(),
                );
            }
            if !job.is_terminal() {
                return Err(
                    "RuntimeError: the job is still running; wait for it or stop it first".into(),
                );
            }
            job.clear_outcome();
            job.set_state("running", None, None);
            job.note("continuing", None);
            let adapter = self.clone();
            tokio::spawn(async move {
                adapter.launch_run(&job, &text).await;
            });
            Ok("continued".into())
        })
    }

    fn stop(
        &self,
        job: &Job,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send + '_>>
    {
        let job = job.clone();
        Box::pin(async move {
            let run_id = job.handle_get_str("run_id").unwrap_or_default();
            if !run_id.is_empty() && !job.is_terminal() {
                if let Err(err) = self
                    .post_json(&format!("/v1/runs/{run_id}/stop"), &json!({}))
                    .await
                {
                    let msg: String = self.said(&err).chars().take(120).collect();
                    job.note(&format!("stop failed: {msg}"), None);
                    return Err(err);
                }
                job.note("stop requested", None);
                return Ok("stopping".into());
            }
            Ok(job.state())
        })
    }

    fn health(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send + '_>> {
        Box::pin(async move {
            let url_shown = shown_url(&self.base);
            let mut version: Option<String> = None;
            match probe(&self.client, &format!("{}/health", self.base), None, 3.0).await {
                ProbeOutcome::Ok(resp) => {
                    if let Ok(doc) = resp.json::<Value>().await {
                        version = doc
                            .get("version")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                    }
                }
                ProbeOutcome::Failed { reason, detail } => {
                    let hint = if matches!(reason, "unreachable" | "timeout") {
                        " — is `hermes gateway` running, with an API_SERVER_KEY of 16 or more characters in its .env?"
                    } else {
                        ""
                    };
                    return json!({
                        "ok": false,
                        "reason": reason,
                        "detail": format!("Hermes: {detail}{hint}"),
                        "url": url_shown,
                        "version": version,
                    });
                }
            }
            if let ProbeOutcome::Failed {
                reason: "unauthorized",
                ..
            } = probe(
                &self.client,
                &format!("{}/health/detailed", self.base),
                Some(self.headers(false)),
                3.0,
            )
            .await
            {
                return json!({
                    "ok": false,
                    "reason": "unauthorized",
                    "url": url_shown,
                    "version": version,
                    "detail": "Hermes is running but rejects the API key (HERMES_API_KEY must match API_SERVER_KEY)",
                });
            }
            let label = version
                .as_ref()
                .map_or_else(|| "Hermes".into(), |v| format!("Hermes {v}"));
            let refusal = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.last_refusal
                    .as_ref()
                    .filter(|(at, _)| now_secs() - *at < REFUSAL_TTL_S)
                    .map(|(_, d)| d.clone())
            };
            if let Some(detail_txt) = refusal {
                return json!({
                    "ok": false,
                    "reason": "refused",
                    "url": url_shown,
                    "version": version,
                    "detail": format!("{label} is running but refused the last task ({detail_txt}); check the Hermes gateway and HERMES_SESSION"),
                });
            }
            let note = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .session_note
                .clone();
            let mut out = json!({
                "ok": true,
                "reason": "ok",
                "detail": format!("{label} online at {url_shown}"),
                "url": url_shown,
                "version": version,
            });
            if let Some(n) = note
                && let Some(m) = out.as_object_mut()
            {
                m.insert("note".into(), json!(n));
            }
            out
        })
    }
}
