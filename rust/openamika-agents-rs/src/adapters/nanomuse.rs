//! nanoMuse adapter (`servers/openamika-agents/openamika_agents/adapters/nanomuse.py`).

use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::Client;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde_json::{Map, Value, json};

use crate::adapters::{AgentAdapter, ProbeOutcome, first_text, probe, shown_url};
use crate::jobs::Job;

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn read_token_from_env() -> String {
    if let Ok(tok) = std::env::var("NANOMUSE_TOKEN")
        && !tok.is_empty()
    {
        return tok;
    }
    if let Ok(path) = std::env::var("NANOMUSE_TOKEN_FILE")
        && !path.is_empty()
        && let Ok(txt) = fs::read_to_string(path)
    {
        return txt.trim().to_string();
    }
    String::new()
}

#[derive(Clone)]
pub struct NanomuseAdapter {
    pub base: String,
    thread_title: String,
    language: String,
    timeout_s: f64,
    poll_s: f64,
    client: Client,
    token: Arc<Mutex<String>>,
    token_lazy: bool,
    thread_id: Arc<Mutex<Option<String>>>,
}

impl NanomuseAdapter {
    pub fn from_env(timeout_s: f64) -> Self {
        let base = std::env::var("NANOMUSE_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:8787".into())
            .trim_end_matches('/')
            .to_string();
        let thread = std::env::var("NANOMUSE_THREAD").unwrap_or_else(|_| "OpenAmika".into());
        let lang = std::env::var("NANOMUSE_LANGUAGE").unwrap_or_default();
        Self::new(base, None, thread, lang, timeout_s, 1.0)
    }

    pub fn new(
        base_url: String,
        token: Option<String>,
        thread_title: String,
        language: String,
        timeout_s: f64,
        poll_s: f64,
    ) -> Self {
        let client = openamika_po_contract::http::client_builder()
            .timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| openamika_po_contract::http::client());
        let token_lazy = token.is_none();
        let tok = token.unwrap_or_else(read_token_from_env);
        Self {
            base: base_url.trim_end_matches('/').to_string(),
            thread_title,
            language,
            timeout_s,
            poll_s,
            client,
            token: Arc::new(Mutex::new(tok)),
            token_lazy,
            thread_id: Arc::new(Mutex::new(None)),
        }
    }

    fn headers(&self) -> HeaderMap {
        let mut guard = self.token.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_empty() && self.token_lazy {
            *guard = read_token_from_env();
        }
        let mut h = HeaderMap::new();
        h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if !guard.is_empty()
            && let Ok(val) = HeaderValue::from_str(&format!("Bearer {}", *guard))
        {
            h.insert(AUTHORIZATION, val);
        }
        h
    }

    async fn req_json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), String> {
        let url = format!("{}{path}", self.base);
        let mut builder = self
            .client
            .request(method.clone(), &url)
            .headers(self.headers());
        if let Some(b) = body {
            builder = builder.json(b);
        }
        let resp = builder
            .send()
            .await
            .map_err(|e| e.to_string().replace(&self.base, &shown_url(&self.base)))?;
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.unwrap_or_default();
        if status >= 400 {
            return Err(format!(
                "nanoMuse answered {} {}{} with HTTP {status}",
                method,
                shown_url(&self.base),
                path
            ));
        }
        let doc = if bytes.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}))
        };
        Ok((status, doc))
    }

    async fn post_with_status(&self, path: &str, body: &Value) -> Result<Value, (u16, String)> {
        let url = format!("{}{path}", self.base);
        let resp = self
            .client
            .post(&url)
            .headers(self.headers())
            .json(body)
            .send()
            .await
            .map_err(|e| {
                (
                    0u16,
                    e.to_string().replace(&self.base, &shown_url(&self.base)),
                )
            })?;
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.unwrap_or_default();
        if status >= 400 {
            return Err((
                status,
                format!(
                    "nanoMuse answered POST {}{} with HTTP {status}",
                    shown_url(&self.base),
                    path
                ),
            ));
        }
        Ok(serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({})))
    }

    async fn ensure_thread_id(&self) -> Result<String, String> {
        if let Some(tid) = self
            .thread_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Ok(tid);
        }
        let (_, listing) = self
            .req_json(reqwest::Method::GET, "/api/threads", None)
            .await?;
        let arr = listing
            .get("threads")
            .and_then(Value::as_array)
            .or_else(|| listing.as_array());
        if let Some(threads) = arr {
            for t in threads {
                if t.get("title").and_then(Value::as_str) == Some(self.thread_title.as_str())
                    && let Some(id_val) = t.get("id")
                    && !id_val.is_null()
                {
                    let tid = id_val
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| id_val.to_string());
                    *self.thread_id.lock().unwrap_or_else(|e| e.into_inner()) = Some(tid.clone());
                    return Ok(tid);
                }
            }
        }
        let (_, created) = self
            .req_json(
                reqwest::Method::POST,
                "/api/threads",
                Some(&json!({ "title": self.thread_title })),
            )
            .await?;
        let ident = created
            .get("thread")
            .and_then(|t| t.get("id"))
            .or_else(|| created.get("id"))
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| (!v.is_null()).then(|| v.to_string()))
            })
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                format!(
                    "nanoMuse did not return a thread id: {}",
                    created.to_string().chars().take(200).collect::<String>()
                )
            })?;
        *self.thread_id.lock().unwrap_or_else(|e| e.into_inner()) = Some(ident.clone());
        Ok(ident)
    }

    async fn send_and_follow(&self, job: &Job, text: &str) {
        let mut tid = match self.ensure_thread_id().await {
            Ok(t) => t,
            Err(e) => {
                job.set_state("failed", None, Some(e));
                return;
            }
        };
        let mut body = json!({ "text": text });
        if !self.language.is_empty()
            && let Some(m) = body.as_object_mut()
        {
            m.insert("language".into(), json!(self.language));
        }
        let sent = match self
            .post_with_status(&format!("/api/threads/{tid}/send"), &body)
            .await
        {
            Ok(doc) => doc,
            Err((404, _)) => {
                *self.thread_id.lock().unwrap_or_else(|e| e.into_inner()) = None;
                tid = match self.ensure_thread_id().await {
                    Ok(t) => t,
                    Err(e) => {
                        job.set_state("failed", None, Some(e));
                        return;
                    }
                };
                match self
                    .post_with_status(&format!("/api/threads/{tid}/send"), &body)
                    .await
                {
                    Ok(doc) => doc,
                    Err((_, e)) => {
                        job.set_state("failed", None, Some(e));
                        return;
                    }
                }
            }
            Err((_, e)) => {
                job.set_state("failed", None, Some(e));
                return;
            }
        };
        let sent_id = sent
            .get("event")
            .and_then(|e| e.get("id"))
            .cloned()
            .unwrap_or(Value::Null);
        job.handle_set("thread_id", json!(tid));
        job.handle_set("sent_id", sent_id);
        job.note("sent", None);
        self.follow_events(job, &tid).await;
    }

    async fn follow_events(&self, job: &Job, tid: &str) {
        let sent_id = job.handle_get_str("sent_id");
        let mut seen: HashMap<String, String> = HashMap::new();
        let mut last_text = String::new();
        let mut failure = String::new();
        let mut notice = String::new();
        let mut saw_busy = false;
        let started = now_secs();
        let deadline = started + self.timeout_s;

        while now_secs() < deadline && job.handle_get_str("thread_id").as_deref() == Some(tid) {
            tokio::time::sleep(Duration::from_secs_f64(self.poll_s)).await;
            let doc = match self
                .req_json(
                    reqwest::Method::GET,
                    &format!("/api/threads/{tid}/events?limit=200"),
                    None,
                )
                .await
            {
                Ok((_, d)) => d,
                Err(err) => {
                    job.note(
                        &format!("poll failed: {}", err.chars().take(120).collect::<String>()),
                        None,
                    );
                    continue;
                }
            };
            let meta = doc.get("thread");
            let busy = meta
                .and_then(|m| m.get("busy"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let queued = meta
                .and_then(|m| m.get("queued"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            saw_busy = saw_busy || busy || queued > 0;
            let mut after = sent_id.is_none();

            if let Some(events) = doc.get("events").and_then(Value::as_array) {
                for ev in events {
                    if !ev.is_object() {
                        continue;
                    }
                    let ident = ev
                        .get("id")
                        .and_then(|v| {
                            v.as_str()
                                .map(str::to_string)
                                .or_else(|| (!v.is_null()).then(|| v.to_string()))
                        })
                        .unwrap_or_default();
                    if !after {
                        if Some(&ident) == sent_id.as_ref() {
                            after = true;
                        }
                        continue;
                    }
                    let kind = ev
                        .get("type")
                        .or_else(|| ev.get("kind"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let status = ev
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let previous = seen.get(&ident).cloned();
                    if previous.as_deref() == Some(status.as_str()) {
                        continue;
                    }
                    seen.insert(ident.clone(), status.clone());
                    if !notice.is_empty() {
                        job.add("progress", &notice, None);
                        notice.clear();
                    }
                    match kind {
                        "assistant" => {
                            let txt = first_text(ev, &["text", "content"], "");
                            if !txt.is_empty() && previous.is_none() {
                                last_text = txt.clone();
                                failure.clear();
                                job.add("text", &txt, None);
                            }
                        }
                        "tool" => {
                            let label = first_text(ev, &["summary", "name", "tool", "text"], "");
                            if !label.is_empty() && previous.is_none() {
                                job.add("progress", &label, None);
                            }
                        }
                        "approval" => {
                            if status == "pending" {
                                let summary = first_text(ev, &["summary", "tool", "text"], "");
                                let mut ex = Map::new();
                                ex.insert(
                                    "tool".into(),
                                    ev.get("tool").cloned().unwrap_or(Value::Null),
                                );
                                ex.insert(
                                    "risk".into(),
                                    ev.get("risk").cloned().unwrap_or(Value::Null),
                                );
                                ex.insert(
                                    "args".into(),
                                    ev.get("args").cloned().unwrap_or(Value::Null),
                                );
                                job.set_pending("approval", &ident, &summary, Some(ex));
                            } else if job
                                .pending()
                                .as_ref()
                                .and_then(|p| p.get("id").and_then(Value::as_str))
                                == Some(ident.as_str())
                            {
                                let st = if status.is_empty() {
                                    "closed"
                                } else {
                                    status.as_str()
                                };
                                job.clear_pending(&format!("approval {st}"));
                            }
                        }
                        "question" => {
                            if status == "pending" {
                                job.set_pending(
                                    "question",
                                    &ident,
                                    &first_text(ev, &["text"], ""),
                                    None,
                                );
                            } else if job
                                .pending()
                                .as_ref()
                                .and_then(|p| p.get("id").and_then(Value::as_str))
                                == Some(ident.as_str())
                            {
                                let st = if status.is_empty() {
                                    "closed"
                                } else {
                                    status.as_str()
                                };
                                job.clear_pending(&format!("question {st}"));
                            }
                        }
                        "notice" => {
                            let txt = first_text(ev, &["text"], "");
                            if !txt.is_empty() && previous.is_none() {
                                if ev.get("level").and_then(Value::as_str) == Some("error") {
                                    notice = txt.clone();
                                    let hint = if ev.get("code").and_then(Value::as_str)
                                        == Some("key")
                                    {
                                        " (nanoMuse's model key is missing or wrong: see docs/TOOLS.md)"
                                    } else {
                                        ""
                                    };
                                    failure = format!("{txt}{hint}");
                                } else {
                                    job.add("progress", &txt, None);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }

            if job.is_terminal() {
                return;
            }
            let idle = !busy && queued == 0 && job.pending().is_none();
            if idle && (saw_busy || now_secs() - started > 3.0 * self.poll_s + 1.0) {
                if !failure.is_empty() {
                    job.set_state("failed", None, Some(failure));
                } else {
                    let res = if last_text.is_empty() {
                        "(no reply)".into()
                    } else {
                        last_text
                    };
                    job.set_state("done", Some(res), None);
                }
                return;
            }
        }

        if !job.is_terminal() {
            if !notice.is_empty() {
                job.add("progress", &notice, None);
            }
            job.set_state(
                "failed",
                None,
                Some("timed out waiting for nanoMuse".into()),
            );
        }
    }

    async fn llm_ready(&self) -> Option<bool> {
        match probe(
            &self.client,
            &format!("{}/api/settings", self.base),
            Some(self.headers()),
            3.0,
        )
        .await
        {
            ProbeOutcome::Ok(resp) => resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|d| d.get("llm_ready").and_then(Value::as_bool)),
            ProbeOutcome::Failed { .. } => None,
        }
    }
}

impl AgentAdapter for NanomuseAdapter {
    fn name(&self) -> &'static str {
        "nanomuse"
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
                format!("{task}\n\n（提问者补充的背景：{context}）")
            };
            adapter.send_and_follow(&job, &text).await;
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
            let pending = job.pending();
            if let Some(ref p) = pending
                && (p.get("kind").and_then(Value::as_str) == Some("approval")
                    || !approval_id.is_empty())
            {
                let aid = if !approval_id.is_empty() {
                    approval_id
                } else {
                    p.get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                };
                self.req_json(
                    reqwest::Method::POST,
                    &format!("/api/approvals/{aid}"),
                    Some(&json!({ "approved": approved, "scope": "once", "reason": "" })),
                )
                .await?;
                job.clear_pending(if approved {
                    "approval granted"
                } else {
                    "approval denied"
                });
                return Ok("ok".into());
            }
            if text.is_empty() {
                return Err(
                    "ValueError: nothing is pending on this job; give text to continue the conversation".into(),
                );
            }
            let tid = match job.handle_get_str("thread_id") {
                Some(t) => t,
                None => self.ensure_thread_id().await?,
            };
            if let Some(ref p) = pending
                && p.get("kind").and_then(Value::as_str) == Some("question")
            {
                let mut body = json!({ "text": text });
                if !self.language.is_empty()
                    && let Some(m) = body.as_object_mut()
                {
                    m.insert("language".into(), json!(self.language));
                }
                self.req_json(
                    reqwest::Method::POST,
                    &format!("/api/threads/{tid}/send"),
                    Some(&body),
                )
                .await?;
                job.clear_pending("answered");
                return Ok("ok".into());
            }
            if !job.is_terminal() {
                return Err(
                    "RuntimeError: the job is still running; wait for it or stop it first".into(),
                );
            }
            job.clear_outcome();
            job.set_state("running", None, None);
            let adapter = self.clone();
            tokio::spawn(async move {
                adapter.send_and_follow(&job, &text).await;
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
            let tid = job.handle_get_str("thread_id").unwrap_or_default();
            if !tid.is_empty() && !job.is_terminal() {
                self.req_json(
                    reqwest::Method::POST,
                    &format!("/api/threads/{tid}/stop"),
                    None,
                )
                .await?;
                job.set_state("stopped", None, None);
                return Ok("stopped".into());
            }
            Ok(job.state())
        })
    }

    fn health(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send + '_>> {
        Box::pin(async move {
            let url_shown = shown_url(&self.base);
            let mut version: Option<String> = None;
            let mut doc = json!({});
            match probe(
                &self.client,
                &format!("{}/api/health", self.base),
                None,
                3.0,
            )
            .await
            {
                ProbeOutcome::Ok(resp) => {
                    if let Ok(d) = resp.json::<Value>().await {
                        doc = d;
                    }
                }
                ProbeOutcome::Failed { reason, detail } => {
                    let hint = if matches!(reason, "unreachable" | "timeout") {
                        " — is `nanomuse serve` running?"
                    } else {
                        ""
                    };
                    return json!({
                        "ok": false,
                        "reason": reason,
                        "detail": format!("nanoMuse: {detail}{hint}"),
                        "url": url_shown,
                        "version": version,
                    });
                }
            }
            if let Some(obj) = doc.as_object() {
                version = obj
                    .get("version")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if let Some(st) = obj.get("starting").filter(|v| {
                    matches!(v, Value::Bool(true)) || v.as_str().is_some_and(|s| !s.is_empty())
                }) {
                    return json!({
                        "ok": false,
                        "reason": "starting",
                        "detail": format!("nanoMuse is still starting ({st})"),
                        "url": url_shown,
                        "version": version,
                    });
                }
            }
            let auth_required = doc.get("auth").and_then(Value::as_bool).unwrap_or(true);
            if auth_required
                && let ProbeOutcome::Failed {
                    reason: "unauthorized",
                    ..
                } = probe(
                    &self.client,
                    &format!("{}/api/threads", self.base),
                    Some(self.headers()),
                    3.0,
                )
                .await
            {
                return json!({
                    "ok": false,
                    "reason": "unauthorized",
                    "url": url_shown,
                    "version": version,
                    "detail": "nanoMuse is running but rejects the token (NANOMUSE_TOKEN / NANOMUSE_TOKEN_FILE)",
                });
            }
            let label = version
                .as_ref()
                .map_or_else(|| "nanoMuse".into(), |v| format!("nanoMuse {v}"));
            if self.llm_ready().await == Some(false) {
                return json!({
                    "ok": false,
                    "reason": "no_model",
                    "url": url_shown,
                    "version": version,
                    "detail": format!("{label} is running but has no working model: its [llm] api_key is empty or unresolved"),
                });
            }
            json!({
                "ok": true,
                "reason": "ok",
                "detail": format!("{label} online at {url_shown}"),
                "url": url_shown,
                "version": version,
            })
        })
    }
}
