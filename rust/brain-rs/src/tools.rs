//! `f_tools.py` — Pure-Rust MCP tool hub (`rmcp` stdio + Streamable HTTP),
//! IoT disclaimer enforcement, secret masking/restoration (`__OPENAMIKA_KEEP_SECRET__`),
//! capability block injection, post-speech clerk, and agent job tracking/relay.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use regex::Regex;
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ContentBlock, JsonObject};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::child_process::TokioChildProcess;
use rmcp::transport::child_process::process_wrap::tokio::CommandWrap;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex as AsyncMutex, Notify};

use openamika_iot::disclaimer::{
    ENV_VAR as IOT_ENV_VAR, IOT_DISCLAIMER_VERSION, STATEMENT as IOT_STATEMENT,
};

use crate::engine::BrainState;
use crate::local::check_action_headers;
use crate::memory::{atomic_write_bytes, now_iso_utc, read_json};
use crate::providers::{ChatRequest, read_env_var};

pub const KEEP_SECRET: &str = "__OPENAMIKA_KEEP_SECRET__";
pub const IOT_RECORD_KEY: &str = "iot_disclaimer";
pub const IOT_REQUIRED_CODE: &str = "iot_disclaimer_required";
pub const IOT_DOC_NAME: &str = "docs/IOT_DISCLAIMER.md";
pub const IOT_BLOCKED: &str = "iot_disclaimer";

const AGENT_TOOLS: &[&str] = &["ask", "status", "answer", "stop"];
const AGENT_SYSTEM_TOOLS: &[&str] = &["status", "health", "answer", "stop"];
const TERMINAL_STATES: &[&str] = &["done", "failed", "cancelled", "stopped", "timeout"];
const TOP_FIELDS: &[&str] = &["enabled", "clerk_role", "limits", IOT_RECORD_KEY];
const POLICIES: &[&str] = &["auto", "confirm", "deny"];
const HEALTH_TTL_S: f64 = 45.0;
const AUTOSTART_GRACE_S: f64 = 35.0;
const AUTOSTART_MAX_ATTEMPTS: usize = 3;
const AUTOSTART_MIN_GAP_S: f64 = 30.0;
const ASK_START_WAIT_S: f64 = 18.0;
const FAIL_COOLDOWN_S: f64 = 30.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingCall {
    pub id: String,
    pub ts: f64,
    pub turn_id: String,
    pub server: String,
    pub source_turn: String,
    pub tool: String,
    pub arguments: Value,
    pub quote: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRecord {
    pub job: String,
    pub server: String,
    pub task: String,
    pub context: String,
    pub state: String,
    pub step: String,
    pub cursor: i64,
    pub pending: Option<Value>,
    pub result: Option<String>,
    pub error: Option<String>,
    pub turn_id: String,
    pub source_turn: String,
    pub reply_lang: Option<String>,
    pub quote: Option<String>,
    pub created: f64,
    pub updated: f64,
    pub poll_errors: usize,
    pub notice: JobNotice,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JobNotice {
    pub queued: bool,
    pub delivered: bool,
    pub turn_id: Option<String>,
    pub kind: String,
    pub attempts: usize,
    pub next_retry: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayNotice {
    pub note: String,
    pub context: String,
    pub reply_lang: Option<String>,
    pub job_id: Option<String>,
    pub kind: String,
    pub created: f64,
    pub attempts: usize,
}

struct AutostartRecord {
    attempts: usize,
    last: f64,
    started_at: f64,
    shown: String,
    error: Option<String>,
    child: Option<tokio::process::Child>,
}

pub struct AfterTurnArgs<'a> {
    pub turn_id: &'a str,
    pub user_text: &'a str,
    pub spoken: &'a str,
    pub thought: &'a str,
    pub reply_lang: Option<&'a str>,
    pub source_turn_id: Option<&'a str>,
    pub user_name: &'a str,
    pub prev_user_text: Option<&'a str>,
    pub recent_results: &'a [String],
}

pub struct ToolsHub {
    pub root: PathBuf,
    pub config_path: PathBuf,
    sessions: AsyncMutex<HashMap<String, Arc<RunningService<RoleClient, ()>>>>,
    pub tools_cache: RwLock<HashMap<String, Vec<ToolSpec>>>,
    pub server_status: RwLock<HashMap<String, String>>,
    pub health: RwLock<HashMap<String, Value>>,
    pub iot_snapshots: RwLock<HashMap<String, BTreeMap<String, Value>>>,
    pub jobs: RwLock<HashMap<String, JobRecord>>,
    pub pending: RwLock<HashMap<String, PendingCall>>,
    pub log: RwLock<VecDeque<Value>>,
    pub dialogue: RwLock<VecDeque<Value>>,
    pub relay_queue: RwLock<VecDeque<RelayNotice>>,
    dispatched_turns: RwLock<BTreeSet<String>>,
    connect_fail_until: RwLock<HashMap<String, f64>>,
    autostart: Mutex<HashMap<String, AutostartRecord>>,
    health_wake: Notify,
}

impl ToolsHub {
    pub fn new(root: &Path) -> Arc<Self> {
        Arc::new(Self {
            root: root.to_path_buf(),
            config_path: root.join("config").join("tools.json"),
            sessions: AsyncMutex::new(HashMap::new()),
            tools_cache: RwLock::new(HashMap::new()),
            server_status: RwLock::new(HashMap::new()),
            health: RwLock::new(HashMap::new()),
            iot_snapshots: RwLock::new(HashMap::new()),
            jobs: RwLock::new(HashMap::new()),
            pending: RwLock::new(HashMap::new()),
            log: RwLock::new(VecDeque::with_capacity(200)),
            dialogue: RwLock::new(VecDeque::with_capacity(200)),
            relay_queue: RwLock::new(VecDeque::with_capacity(64)),
            dispatched_turns: RwLock::new(BTreeSet::new()),
            connect_fail_until: RwLock::new(HashMap::new()),
            autostart: Mutex::new(HashMap::new()),
            health_wake: Notify::new(),
        })
    }

    pub fn load_config(&self) -> Value {
        let mut default = json!({
            "enabled": false,
            "clerk_role": "surface",
            "limits": {},
            "mcpServers": {}
        });
        if !self.config_path.is_file() {
            return default;
        }
        if let Ok(mut raw) = read_json::<Value>(&self.config_path)
            && let Some(obj) = raw.as_object_mut()
        {
            obj.entry("enabled").or_insert(json!(false));
            obj.entry("clerk_role").or_insert(json!("surface"));
            obj.entry("limits").or_insert(json!({}));
            obj.entry("mcpServers").or_insert(json!({}));
            return raw;
        }
        default
            .as_object_mut()
            .map(|o| o.clone())
            .map(Value::Object)
            .unwrap_or(default)
    }

    pub fn save_config(&self, doc: &Value) -> Result<(), String> {
        let text =
            serde_json::to_string_pretty(doc).map_err(|e| format!("serialize tools.json: {e}"))?;
        if let Some(parent) = self.config_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir config: {e}"))?;
        }
        atomic_write_bytes(&self.config_path, text.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.config_path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn limits(&self) -> (usize, f64, f64) {
        let cfg = self.load_config();
        let lim = cfg.get("limits").and_then(Value::as_object);
        let max_calls = lim
            .and_then(|m| m.get("max_calls_per_turn"))
            .and_then(Value::as_f64)
            .unwrap_or(3.0)
            .clamp(1.0, 10.0) as usize;
        let call_timeout = lim
            .and_then(|m| m.get("call_timeout_s"))
            .and_then(Value::as_f64)
            .unwrap_or(20.0)
            .clamp(2.0, 120.0);
        let poll_interval = lim
            .and_then(|m| m.get("poll_interval_s"))
            .and_then(Value::as_f64)
            .unwrap_or(2.5)
            .clamp(1.0, 30.0);
        (max_calls, call_timeout, poll_interval)
    }

    pub fn push_log(&self, entry: Value) {
        if let Ok(mut g) = self.log.write() {
            if g.len() >= 200 {
                g.pop_front();
            }
            g.push_back(entry);
        }
    }

    pub fn push_dialogue(&self, entry: Value) {
        if let Ok(mut g) = self.dialogue.write() {
            if g.len() >= 200 {
                g.pop_front();
            }
            g.push_back(entry);
        }
    }

    pub fn queue_relay(&self, notice: RelayNotice) {
        if let Ok(mut g) = self.relay_queue.write() {
            if g.len() >= 64 {
                g.pop_front();
            }
            g.push_back(notice);
        }
    }

    pub fn pop_relay(&self) -> Option<RelayNotice> {
        self.relay_queue.write().ok()?.pop_front()
    }

    pub async fn disconnect(&self, name: &str) {
        let removed = {
            let mut g = self.sessions.lock().await;
            g.remove(name)
        };
        if let Some(svc) = removed {
            match Arc::try_unwrap(svc) {
                Ok(inner) => {
                    let _ = inner.cancel().await;
                }
                Err(still_shared) => {
                    still_shared.cancellation_token().cancel();
                }
            }
        }
        if let Ok(mut st) = self.server_status.write() {
            st.remove(name);
        }
        if let Ok(mut tc) = self.tools_cache.write() {
            tc.remove(name);
        }
    }

    pub async fn disconnect_all(&self) {
        let drained: Vec<(String, Arc<RunningService<RoleClient, ()>>)> = {
            let mut g = self.sessions.lock().await;
            g.drain().collect()
        };
        for (_, svc) in drained {
            match Arc::try_unwrap(svc) {
                Ok(inner) => {
                    let _ = inner.cancel().await;
                }
                Err(still_shared) => {
                    still_shared.cancellation_token().cancel();
                }
            }
        }
        if let Ok(mut st) = self.server_status.write() {
            st.clear();
        }
    }

    pub async fn connect(&self, name: &str, scfg: &Value) -> Result<Vec<ToolSpec>, String> {
        let cfg = self.load_config();
        if iot_held(name, scfg, &cfg) {
            self.disconnect(name).await;
            if let Ok(mut st) = self.server_status.write() {
                st.insert(name.into(), format!("blocked:{IOT_BLOCKED}"));
            }
            return Err(iot_required_message());
        }
        self.disconnect(name).await;

        let url = scfg
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let service = if let Some(uri) = url {
            let mut hdrs = std::collections::HashMap::new();
            if let Some(hmap) = scfg.get("headers").and_then(Value::as_object) {
                for (k, v) in hmap {
                    if let (Ok(hn), Some(sv)) = (
                        reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                        v.as_str(),
                    ) && let Ok(hv) = reqwest::header::HeaderValue::from_str(sv)
                    {
                        hdrs.insert(hn, hv);
                    }
                }
            }
            let client = openamika_po_contract::http::client_builder()
                .timeout(Duration::from_secs(20))
                .build()
                .map_err(|e| format!("http client: {e}"))?;
            let config = StreamableHttpClientTransportConfig::with_uri(uri).custom_headers(hdrs);
            let transport = StreamableHttpClientTransport::with_client(client, config);
            tokio::time::timeout(Duration::from_secs(25), ().serve(transport))
                .await
                .map_err(|_| format!("connect timeout on {name}"))?
                .map_err(|e| format!("mcp connect failed on {name}: {e}"))?
        } else {
            let raw_cmd = scfg
                .get("command")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("server {name} has no command or url"))?;
            let resolved_cmd = launch_path(&self.root, raw_cmd, true);
            let args: Vec<String> = scfg
                .get("args")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(|a| expand_env_vars(&self.root, a))
                        .collect()
                })
                .unwrap_or_default();
            let env_map = self.server_env(name, scfg);
            let cwd = scfg
                .get("cwd")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|c| launch_path(&self.root, c, false));

            let command = CommandWrap::with_new(&resolved_cmd, |cmd| {
                cmd.args(&args);
                cmd.envs(&env_map);
                if let Some(ref dir) = cwd {
                    let p = Path::new(dir);
                    if p.is_dir() {
                        cmd.current_dir(p);
                    }
                }
            });
            let (transport, _stderr) = TokioChildProcess::builder(command)
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("spawn {name} ({resolved_cmd}): {e}"))?;
            tokio::time::timeout(Duration::from_secs(25), ().serve(transport))
                .await
                .map_err(|_| format!("handshake timeout on {name}"))?
                .map_err(|e| format!("mcp handshake failed on {name}: {e}"))?
        };

        let listed = tokio::time::timeout(Duration::from_secs(15), service.list_all_tools())
            .await
            .map_err(|_| format!("list_tools timeout on {name}"))?
            .map_err(|e| format!("list_tools failed on {name}: {e}"))?;

        let specs: Vec<ToolSpec> = listed
            .into_iter()
            .map(|t| {
                let schema = t.schema_as_json_value();
                ToolSpec {
                    name: t.name.into_owned(),
                    description: t.description.map(|d| d.into_owned()).unwrap_or_default(),
                    schema,
                }
            })
            .collect();

        let arc_svc = Arc::new(service);
        {
            let mut g = self.sessions.lock().await;
            g.insert(name.to_string(), arc_svc);
        }
        if let Ok(mut tc) = self.tools_cache.write() {
            tc.insert(name.to_string(), specs.clone());
        }
        if let Ok(mut st) = self.server_status.write() {
            st.insert(name.to_string(), "ok".into());
        }
        Ok(specs)
    }

    pub async fn ensure_connected(
        &self,
        name: &str,
        scfg: &Value,
    ) -> Result<Vec<ToolSpec>, String> {
        let cfg = self.load_config();
        if iot_held(name, scfg, &cfg) {
            self.disconnect(name).await;
            return Err(iot_required_message());
        }
        let has_session = {
            let g = self.sessions.lock().await;
            g.contains_key(name)
        };
        if has_session
            && let Ok(tc) = self.tools_cache.read()
            && let Some(cached) = tc.get(name)
        {
            return Ok(cached.clone());
        }
        self.connect(name, scfg).await
    }

    pub async fn call(
        &self,
        name: &str,
        tool: &str,
        arguments: &Value,
        timeout_s: f64,
    ) -> Result<(String, bool), String> {
        let svc = {
            let g = self.sessions.lock().await;
            g.get(name).cloned()
        }
        .ok_or_else(|| format!("server {name} is not connected"))?;

        let mut params = CallToolRequestParams::new(tool.to_string());
        if let Some(obj) = arguments.as_object() {
            let cloned: JsonObject = obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            params = params.with_arguments(cloned);
        }
        let res = tokio::time::timeout(
            Duration::from_secs_f64(timeout_s.max(2.0)),
            svc.call_tool(params),
        )
        .await
        .map_err(|_| format!("tool call {name}__{tool} timed out after {timeout_s}s"))?
        .map_err(|e| format!("tool call {name}__{tool} error: {e}"))?;

        let is_err = res.is_error.unwrap_or(false);
        let mut parts = Vec::new();
        for block in res.content {
            match block {
                ContentBlock::Text(tc) => parts.push(tc.text),
                ContentBlock::Resource(emb) => {
                    if let Ok(s) = serde_json::to_string(&emb) {
                        parts.push(s);
                    }
                }
                other => {
                    if let Ok(s) = serde_json::to_string(&other) {
                        parts.push(s);
                    }
                }
            }
        }
        if parts.is_empty()
            && let Some(ref sc) = res.structured_content
            && let Ok(s) = serde_json::to_string(sc)
        {
            parts.push(s);
        }
        Ok((parts.join("\n"), is_err))
    }

    pub fn server_env(&self, name: &str, scfg: &Value) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        let brain_env = self.root.join("brain").join(".env");
        if let Ok(raw) = fs::read_to_string(&brain_env) {
            for line in raw.lines() {
                let t = line.trim();
                if t.is_empty() || t.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = t.split_once('=') {
                    out.insert(
                        k.trim().to_string(),
                        v.trim().trim_matches('"').trim_matches('\'').to_string(),
                    );
                }
            }
        }
        if let Some(env_obj) = scfg.get("env").and_then(Value::as_object) {
            for (k, v) in env_obj {
                if let Some(s) = v.as_str() {
                    out.insert(k.clone(), expand_env_vars(&self.root, s));
                }
            }
        }
        let cfg = self.load_config();
        if is_smart_home(name, scfg)
            && let Some(ver) = iot_accepted_version(&cfg)
        {
            out.insert(IOT_ENV_VAR.to_string(), ver);
        }
        out
    }

    pub async fn active_tools(&self) -> Vec<(String, Value, ToolSpec, String)> {
        let cfg = self.load_config();
        if cfg.get("enabled").and_then(Value::as_bool) != Some(true) {
            return Vec::new();
        }
        let Some(servers) = cfg.get("mcpServers").and_then(Value::as_object) else {
            return Vec::new();
        };
        let now = epoch_now();
        let mut out = Vec::new();
        for (server, scfg) in servers {
            if scfg.get("enabled").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            if iot_held(server, scfg, &cfg) {
                let _ = self.disconnect(server).await;
                continue;
            }
            if self
                .connect_fail_until
                .read()
                .ok()
                .and_then(|m| m.get(server).copied())
                .is_some_and(|until| now < until)
            {
                continue;
            }
            let tools = match self.ensure_connected(server, scfg).await {
                Ok(t) => t,
                Err(e) => {
                    if let Ok(mut f) = self.connect_fail_until.write() {
                        f.insert(server.clone(), now + FAIL_COOLDOWN_S);
                    }
                    if let Ok(mut st) = self.server_status.write() {
                        st.insert(server.clone(), format!("error:{}", &e[..e.len().min(140)]));
                    }
                    continue;
                }
            };
            for tool in tools {
                let policy = resolve_policy(
                    scfg,
                    &tool.name,
                    &self
                        .tools_cache
                        .read()
                        .ok()
                        .and_then(|m| m.get(server).cloned())
                        .unwrap_or_default(),
                );
                if policy == "deny" {
                    continue;
                }
                out.push((server.clone(), scfg.clone(), tool, policy));
            }
        }
        out
    }

    pub async fn probe_health(&self, name: &str, scfg: Option<&Value>, force: bool) -> Value {
        let cfg = self.load_config();
        let scfg_owned;
        let scfg = match scfg {
            Some(v) => v,
            None => {
                scfg_owned = cfg
                    .pointer(&format!("/mcpServers/{name}"))
                    .cloned()
                    .unwrap_or(Value::Null);
                &scfg_owned
            }
        };
        if !scfg.is_object() {
            return json!({"ok": false, "reason": "unknown_server", "detail": "server not configured"});
        }
        if iot_held(name, scfg, &cfg) {
            return json!({"ok": false, "reason": IOT_BLOCKED, "detail": iot_required_message()});
        }
        let now = epoch_now();
        if !force
            && let Ok(h) = self.health.read()
            && let Some(prev) = h.get(name)
            && prev
                .get("at")
                .and_then(Value::as_f64)
                .is_some_and(|at| now - at < HEALTH_TTL_S)
        {
            return prev.clone();
        }
        let tools = match self.ensure_connected(name, scfg).await {
            Ok(t) => t,
            Err(e) => {
                let rec = json!({"ok": false, "reason": "connect_error", "at": now, "detail": e});
                if let Ok(mut h) = self.health.write() {
                    h.insert(name.into(), rec.clone());
                }
                return rec;
            }
        };
        let has_health = tools.iter().any(|t| t.name == "health");
        if !has_health && !is_agent_server(scfg, &tools) && !is_iot_server(name, scfg) {
            let rec = json!({"ok": true, "reason": "ok", "at": now, "detail": format!("{} tools ready", tools.len())});
            if let Ok(mut h) = self.health.write() {
                h.insert(name.into(), rec.clone());
            }
            return rec;
        }
        let rec = if has_health {
            match self.call(name, "health", &json!({}), 8.0).await {
                Ok((txt, false)) => {
                    if let Some(doc) = parse_llm_json(&txt) {
                        let ok = doc.get("ok").and_then(Value::as_bool).unwrap_or(true);
                        let mut out = doc;
                        if let Some(m) = out.as_object_mut() {
                            m.insert("ok".into(), json!(ok));
                            m.insert("at".into(), json!(now));
                        }
                        out
                    } else {
                        json!({"ok": true, "reason": "ok", "at": now, "detail": txt.chars().take(160).collect::<String>()})
                    }
                }
                Ok((txt, true)) | Err(txt) => {
                    json!({"ok": false, "reason": "unreachable", "at": now, "detail": txt.chars().take(200).collect::<String>()})
                }
            }
        } else {
            json!({"ok": true, "reason": "ok", "at": now, "detail": format!("{} tools ready", tools.len())})
        };
        let final_rec = if rec.get("ok").and_then(Value::as_bool) == Some(false) {
            self.after_unreachable(name, scfg, rec)
        } else {
            rec
        };
        if let Ok(mut h) = self.health.write() {
            h.insert(name.into(), final_rec.clone());
        }
        final_rec
    }

    pub fn start_agent(&self, name: &str, scfg: &Value, force: bool) -> Option<Value> {
        let auto = autostart_config(scfg)?;
        let cfg = self.load_config();
        if iot_held(name, scfg, &cfg) {
            return None;
        }
        let now = epoch_now();
        let mut g = self.autostart.lock().ok()?;
        let rec = g
            .entry(name.to_string())
            .or_insert_with(|| AutostartRecord {
                attempts: 0,
                last: 0.0,
                started_at: 0.0,
                shown: String::new(),
                error: None,
                child: None,
            });
        if force {
            rec.attempts = 0;
        } else {
            if let Some(ref mut child) = rec.child
                && matches!(child.try_wait(), Ok(None))
                && now - rec.started_at < AUTOSTART_GRACE_S
            {
                return Some(json!({
                    "ok": false,
                    "reason": "starting",
                    "at": now,
                    "started": true,
                    "detail": format!("starting {name}: {}", rec.shown)
                }));
            }
            if rec.attempts >= AUTOSTART_MAX_ATTEMPTS || now - rec.last < AUTOSTART_MIN_GAP_S {
                return None;
            }
        }
        let resolved = launch_path(&self.root, &auto.command, true);
        let args: Vec<String> = auto
            .args
            .iter()
            .map(|a| expand_env_vars(&self.root, a))
            .collect();
        let mut cmd = tokio::process::Command::new(&resolved);
        cmd.args(&args);
        if let Some(ref cwd) = auto.cwd {
            let p = PathBuf::from(launch_path(&self.root, cwd, false));
            if p.is_dir() {
                cmd.current_dir(p);
            }
        }
        let mut envs = self.server_env(name, scfg);
        for (k, v) in &auto.env {
            envs.insert(k.clone(), expand_env_vars(&self.root, v));
        }
        cmd.envs(&envs);
        cmd.stdin(Stdio::null());
        let log_dir = self.root.join("logs");
        let _ = fs::create_dir_all(&log_dir);
        if let Ok(file) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_dir.join(format!("agent-{name}.log")))
        {
            let file2 = file.try_clone().ok();
            cmd.stdout(Stdio::from(file));
            if let Some(f2) = file2 {
                cmd.stderr(Stdio::from(f2));
            } else {
                cmd.stderr(Stdio::null());
            }
        } else {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        }
        rec.attempts += 1;
        rec.last = now;
        rec.started_at = now;
        rec.shown = if auto.args.is_empty() {
            auto.command.clone()
        } else {
            format!("{} {}", auto.command, auto.args.join(" "))
        };
        let mut started = false;
        match cmd.spawn() {
            Ok(child) => {
                rec.child = Some(child);
                rec.error = None;
                started = true;
            }
            Err(e) => {
                rec.child = None;
                rec.error = Some(format!("{e}"));
            }
        }
        let h = json!({
            "ok": false,
            "reason": if rec.error.is_some() { "start_failed" } else { "starting" },
            "at": now,
            "started": started,
            "detail": rec.error.clone().unwrap_or_else(|| format!("starting {name}: {}", rec.shown)),
        });
        if let Ok(mut hm) = self.health.write() {
            hm.insert(name.into(), h.clone());
        }
        Some(h)
    }

    fn after_unreachable(&self, name: &str, scfg: &Value, record: Value) -> Value {
        if autostart_config(scfg).is_none() {
            return record;
        }
        if let Some(started) = self.start_agent(name, scfg, false) {
            return started;
        }
        if let Ok(g) = self.autostart.lock()
            && let Some(rec) = g.get(name)
            && rec.attempts >= AUTOSTART_MAX_ATTEMPTS
        {
            return json!({
                "ok": false,
                "reason": "start_failed",
                "at": epoch_now(),
                "detail": format!("{name} did not come up after {} start attempts ({}) — see logs/agent-{name}.log; press Start to try again", rec.attempts, rec.shown)
            });
        }
        record
    }

    pub fn iot_device_lines(&self, name: &str, third: bool) -> Vec<String> {
        let Ok(snaps) = self.iot_snapshots.read() else {
            return Vec::new();
        };
        let Some(map) = snaps.get(name) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (fname, info) in map {
            if fname == "ok" || fname == "error" {
                continue;
            }
            let Some(obj) = info.as_object() else {
                continue;
            };
            let nick = obj
                .get("nickname")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let note = obj.get("note").and_then(Value::as_str).unwrap_or("").trim();
            let state = obj
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let label = if nick.is_empty() {
                fname.clone()
            } else if third {
                format!("{nick} ({fname})")
            } else {
                format!("{nick}（{fname}）")
            };
            let desc = if note.is_empty() {
                format!("{label}：{state}")
            } else {
                format!("{label} [{note}]：{state}")
            };
            out.push(desc);
        }
        out
    }

    pub async fn capability_block(&self, voice: &str, user_name: &str) -> Option<String> {
        let tools = self.active_tools().await;
        if tools.is_empty() {
            return None;
        }
        let user = if user_name.trim().is_empty() {
            "用户"
        } else {
            user_name.trim()
        };
        let third = voice == "third";
        let she = if third { "她" } else { "你" };
        let mut by_server: BTreeMap<String, (Value, Vec<ToolSpec>)> = BTreeMap::new();
        for (server, scfg, tool, _pol) in tools {
            by_server
                .entry(server)
                .or_insert_with(|| (scfg, Vec::new()))
                .1
                .push(tool);
        }

        let mut lines = vec![
            if third {
                "[她手边的工具]"
            } else {
                "[你手边的工具]"
            }
            .to_string(),
            format!("{she}最近多了几样能替{user}办事的东西："),
        ];
        let health_snap = self
            .health
            .read()
            .ok()
            .map(|m| m.clone())
            .unwrap_or_default();

        for (server, (scfg, stools)) in &by_server {
            let note = scfg
                .get("persona_note")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .replace("{user_name}", user);
            if is_agent_server(scfg, stools) {
                let default_note = format!(
                    "一个会替{she}跑腿的助手程序：能上网查东西、看{user}那边的电脑屏幕、读他的邮件和写邮件草稿、网上下单订外卖之类——把要办的事交代给它，它办完会回来报告。"
                );
                let mut line = format!(
                    "- {server}：{}",
                    if note.is_empty() {
                        &default_note
                    } else {
                        &note
                    }
                );
                if let Some(h) = health_snap.get(server)
                    && h.get("ok").and_then(Value::as_bool) == Some(false)
                {
                    let detail = health_zh(h);
                    line.push_str(&format!(
                        "（注意：它现在联系不上——{detail}。{she}不能答应用它办事，直接告诉{user}它现在用不了、让他去看看）"
                    ));
                }
                lines.push(line);
            } else {
                let names: Vec<&str> = stools.iter().take(8).map(|t| t.name.as_str()).collect();
                lines.push(format!(
                    "- {server}：{}（{}）",
                    if note.is_empty() {
                        "一组能直接用的小工具"
                    } else {
                        &note
                    },
                    names.join("、")
                ));
                if is_iot_server(server, scfg) {
                    let devices = self.iot_device_lines(server, third);
                    if !devices.is_empty() {
                        lines.push(format!(
                            "  家里的设备（名字、{user}告诉{she}的用途、现在的状态）：{}",
                            devices.join("；")
                        ));
                    }
                    lines.push(format!(
                        "  开关它们：{she}答应了，系统会在{she}说完后替{she}按开关，再把结果原样告诉{she}（DONE = 办好了，NO CHANGE = 本来就是这样，NOT DONE = 没办成、后面写着原因）。结果来之前{she}只能说\"我来关/我来开\"，不能说\"关好了/开了/好了\"；结果来了照实说，没办成就说没办成。{she}看得到上面这份设备清单，不用假装去\"找\"。"
                    ));
                }
            }
        }

        if third {
            lines.push(format!(
                "规矩：只有{user}明确开口要她办某件事、她也愿意的时候才会用。她说出口答应之后，事情才由系统替她交办出去，所以她不能说\"已经做好了\"。帮不帮是她的自由：可以拒绝、拖着、嫌麻烦、讨价还价；他没开口要的事她不能自作主张。"
            ));
            lines.push(
                "工具的结果只会以[工具执行记录]的形式送到她面前；没收到记录就是还没有结果——指导她时绝不能替她编造查到的内容，不能让她说\"查到了/发给你了/已经办好了\"，也不能替工具回答它问他的问题。".into(),
            );
        } else {
            lines.push(format!(
                "怎么用：只有{user}这一轮明确开口要你做某件事、而你也愿意的时候才会用。你说出口答应了，说完之后事情才真的开始跑（系统替你交办），所以别说\"已经做好了\"——先应下来就行；结果回来时会有人提醒你，到时再告诉他。要不要帮是你的自由：可以拒绝、拖着、嫌麻烦、讨价还价。他没开口要的事，你不能自作主张去做。"
            ));
            lines.push(
                "工具的结果只会以[工具执行记录]的形式送到你面前；没收到记录就是还没有结果——不许编造查到的内容，不许说\"查到了/发给你了/已经办好了\"，也不要替它回答它问他的问题。等他答了、记录来了再说。".into(),
            );
        }

        let now = epoch_now();
        let jobs_snap: Vec<JobRecord> = self
            .jobs
            .read()
            .ok()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        let running: Vec<&JobRecord> = jobs_snap
            .iter()
            .filter(|j| !is_terminal(&j.state))
            .collect();
        let recent_all: Vec<&JobRecord> = jobs_snap
            .iter()
            .filter(|j| is_terminal(&j.state) && now - j.updated < 900.0)
            .collect();
        if !running.is_empty() {
            lines.push(format!(
                "正在替他办的事（结果一个都还没回来——他问起只能说还在办；店名、地址、评分、数字一个都不能报，报了就是{she}编的）："
            ));
            for j in running.iter().rev().take(5).rev() {
                lines.push(job_line(j));
            }
        }
        let waiting: Vec<&&JobRecord> = running.iter().filter(|j| j.pending.is_some()).collect();
        if !waiting.is_empty() {
            lines.push(format!("它在等他回答（他答了{she}才能替它回）："));
            for j in waiting.iter().rev().take(5).rev() {
                if let Some(ref p) = j.pending {
                    let kind = if p.get("kind").and_then(Value::as_str) == Some("approval") {
                        "要他批准"
                    } else {
                        "问他"
                    };
                    let txt: String = p
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .chars()
                        .take(200)
                        .collect();
                    lines.push(format!("- {}：{kind}——{txt}", j.server));
                }
            }
        }
        let fresh: Vec<&JobRecord> = recent_all
            .iter()
            .copied()
            .filter(|j| j.notice.queued && !j.notice.delivered)
            .collect();
        let recent: Vec<&JobRecord> = recent_all
            .iter()
            .copied()
            .filter(|j| !(j.notice.queued && !j.notice.delivered))
            .collect();
        if !fresh.is_empty() {
            lines.push(format!(
                "刚送到、{user}还没听到的消息（这轮就用{she}自己的话把要点告诉他——他要是在说别的，先回他、再顺口说；别念原文、别报工具名）："
            ));
            for j in fresh.iter().rev().take(3).rev() {
                let body: String = j
                    .result
                    .as_deref()
                    .or(j.error.as_deref())
                    .unwrap_or("")
                    .trim()
                    .replace('\n', " ")
                    .chars()
                    .take(600)
                    .collect();
                let verdict = match j.state.as_str() {
                    "done" => "办完了",
                    "failed" => "没办成",
                    _ => "叫停了",
                };
                let task_snip: String = j.task.chars().take(80).collect();
                lines.push(format!(
                    "- {}：\"{task_snip}\" → {verdict}：{body}",
                    j.server
                ));
            }
        }
        if !recent.is_empty() {
            lines.push("刚结束的事（结果已经送到过）：".into());
            for j in recent.iter().rev().take(3).rev() {
                lines.push(job_line(j));
            }
        }
        if running.is_empty() && recent.is_empty() && fresh.is_empty() {
            lines.push(format!(
                "眼下没有任何事在替{user}办，也没有刚办完的——所以没有任何结果可报；要是{she}之前好像答应过什么、这里却没有，那件事就根本没交办出去。"
            ));
        }
        Some(lines.join("\n"))
    }

    pub async fn after_turn(&self, st: &BrainState, args: AfterTurnArgs<'_>) -> Value {
        let AfterTurnArgs {
            turn_id,
            user_text,
            spoken,
            thought,
            reply_lang,
            source_turn_id,
            user_name,
            prev_user_text,
            recent_results,
        } = args;
        let cfg = self.load_config();
        if cfg.get("enabled").and_then(Value::as_bool) != Some(true) {
            return json!({"ran": false, "reason": "disabled"});
        }
        if let Some(src) = source_turn_id {
            let mut g = match self.dispatched_turns.write() {
                Ok(g) => g,
                Err(_) => return json!({"ran": false}),
            };
            if g.contains(src) {
                return json!({"ran": false, "reason": "already_dispatched"});
            }
            g.insert(src.to_string());
        }
        let tools = self.active_tools().await;
        if tools.is_empty() {
            return json!({"ran": false, "reason": "no_tools"});
        }
        let Some(ref roles) = st.roles else {
            return json!({"ran": false, "reason": "no_roles"});
        };
        let clerk_role = cfg
            .get("clerk_role")
            .and_then(Value::as_str)
            .filter(|r| ["surface", "deep", "reflection", "memory_write"].contains(r))
            .unwrap_or("surface");
        let Ok(opt) = roles.selected(clerk_role) else {
            return json!({"ran": false, "reason": "no_clerk_model"});
        };

        let proactive = source_turn_id.is_some();
        let prompt = self.build_clerk_prompt(&tools, user_name, proactive);
        let mut user_msg =
            format!("【{user_name}这轮说的话】\n{user_text}\n\n【她这轮说出口的话】\n{spoken}");
        if !thought.trim().is_empty() {
            user_msg.push_str(&format!("\n\n【她的内心想法】\n{thought}"));
        }
        if let Some(prev) = prev_user_text.filter(|s| !s.trim().is_empty()) {
            user_msg.push_str(&format!("\n\n【{user_name}上一轮说的话】\n{prev}"));
        }
        if !recent_results.is_empty() {
            user_msg.push_str(&format!(
                "\n\n【最近的工具结果】\n{}",
                recent_results.join("\n")
            ));
        }

        let messages = vec![
            json!({"role": "system", "content": prompt}),
            json!({"role": "user", "content": user_msg}),
        ];
        let Ok((raw, _)) = roles
            .complete(ChatRequest {
                http: &st.http,
                opt: &opt,
                messages,
                phase: "tools",
                turn_id,
                stream: false,
                json_mode: true,
                timeout: Duration::from_secs(25),
                cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                chunk_tx: None,
            })
            .await
        else {
            return json!({"ran": false, "reason": "clerk_failed"});
        };
        let Some(doc) = parse_llm_json(&raw) else {
            return json!({"ran": false, "reason": "unreadable_clerk_json"});
        };

        let (max_calls, call_timeout, _) = self.limits();
        let mut quote_haystack = user_text.to_string();
        if let Some(prev) = prev_user_text {
            quote_haystack.push('\n');
            quote_haystack.push_str(prev);
        }

        let mut outcome_calls = 0usize;
        let mut rejected_quotes = 0usize;
        let mut device_results: BTreeMap<String, Vec<String>> = BTreeMap::new();

        if let Some(calls) = doc.get("calls").and_then(Value::as_array) {
            for call in calls.iter().take(max_calls) {
                let Some(full_tool) = call.get("tool").and_then(Value::as_str) else {
                    continue;
                };
                let Some((server, tool_name)) = full_tool.split_once("__") else {
                    continue;
                };
                let quote = call.get("quote").and_then(Value::as_str).unwrap_or("");
                if !quote_ok(quote, &quote_haystack) {
                    rejected_quotes += 1;
                    continue;
                }
                let Some((_, scfg, spec, policy)) = tools
                    .iter()
                    .find(|(s, _, t, _)| s == server && t.name == tool_name)
                    .cloned()
                else {
                    continue;
                };
                let args = call.get("arguments").cloned().unwrap_or_else(|| json!({}));
                if policy == "confirm" {
                    let pid = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
                    if let Ok(mut pm) = self.pending.write() {
                        pm.insert(
                            pid.clone(),
                            PendingCall {
                                id: pid,
                                ts: epoch_now(),
                                turn_id: turn_id.to_string(),
                                server: server.to_string(),
                                source_turn: source_turn_id.unwrap_or(turn_id).to_string(),
                                tool: spec.name.clone(),
                                arguments: args.clone(),
                                quote: Some(quote.to_string()),
                            },
                        );
                    }
                    self.push_log(json!({
                        "ts": epoch_now(),
                        "turn_id": turn_id,
                        "server": server,
                        "tool": spec.name,
                        "arguments": args,
                        "ok": Value::Null,
                        "result": "pending user confirmation (Tools page)",
                        "ms": 0,
                        "policy": "confirm"
                    }));
                    outcome_calls += 1;
                    continue;
                }

                let agent = is_agent_server(
                    &scfg,
                    &tools
                        .iter()
                        .filter(|(s, _, _, _)| s == server)
                        .map(|(_, _, t, _)| t.clone())
                        .collect::<Vec<_>>(),
                );
                if tool_name == "ask" && agent {
                    let mut health = self.probe_health(server, Some(&scfg), true).await;
                    if health.get("ok").and_then(Value::as_bool) == Some(false)
                        && matches!(
                            health.get("reason").and_then(Value::as_str),
                            Some("starting" | "unreachable" | "timeout")
                        )
                        && autostart_config(&scfg).is_some()
                    {
                        let deadline = Instant::now() + Duration::from_secs_f64(ASK_START_WAIT_S);
                        while Instant::now() < deadline
                            && health.get("ok").and_then(Value::as_bool) == Some(false)
                        {
                            tokio::time::sleep(Duration::from_secs(3)).await;
                            health = self.probe_health(server, Some(&scfg), true).await;
                        }
                    }
                    if health.get("ok").and_then(Value::as_bool) == Some(false) {
                        let task = args.get("task").and_then(Value::as_str).unwrap_or("");
                        let det = health
                            .get("detail")
                            .and_then(Value::as_str)
                            .unwrap_or("agent unreachable");
                        self.push_log(json!({
                            "ts": epoch_now(),
                            "turn_id": turn_id,
                            "server": server,
                            "tool": tool_name,
                            "arguments": args,
                            "ok": false,
                            "ms": 0,
                            "policy": "unreachable",
                            "result": format!("not sent: {det}"),
                            "quote": quote
                        }));
                        self.queue_relay(RelayNotice {
                            note: format!(
                                "（你刚答应把\"{}\"交给{server}去办，但现在联系不上它——{}。跟{user_name}说一声，让他看看{server}那边开没开）",
                                task.chars().take(80).collect::<String>(),
                                health_zh(&health)
                            ),
                            context: String::new(),
                            reply_lang: reply_lang.map(str::to_string),
                            job_id: None,
                            kind: "notice".into(),
                            created: epoch_now(),
                            attempts: 0,
                        });
                        continue;
                    }
                }

                outcome_calls += 1;
                let t0 = Instant::now();
                let (text, ok) = match self.call(server, tool_name, &args, call_timeout).await {
                    Ok((reply, is_err)) => (reply, !is_err),
                    Err(e) => (format!("调用失败：{e}"), false),
                };
                let ms = t0.elapsed().as_millis() as u64;
                let snip: String = if text.chars().count() <= 800 {
                    text.clone()
                } else {
                    format!("{}…", text.chars().take(800).collect::<String>())
                };
                let device_doc = if ok && is_iot_server(server, &scfg) {
                    parse_llm_json(&text)
                } else {
                    None
                };
                let feedback = device_doc
                    .as_ref()
                    .and_then(|d| d.get("feedback").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string();
                let final_ok = if !feedback.is_empty() {
                    device_doc
                        .as_ref()
                        .and_then(|d| d.get("ok").and_then(Value::as_bool))
                        .unwrap_or(ok)
                } else {
                    ok
                };
                self.push_log(json!({
                    "ts": epoch_now(),
                    "turn_id": turn_id,
                    "server": server,
                    "tool": tool_name,
                    "arguments": args,
                    "ok": final_ok,
                    "result": snip.chars().take(300).collect::<String>(),
                    "ms": ms,
                    "policy": "auto",
                    "quote": quote,
                    "feedback": if feedback.is_empty() { Value::Null } else { Value::String(feedback.clone()) }
                }));

                if !feedback.is_empty() {
                    device_results
                        .entry(server.to_string())
                        .or_default()
                        .push(format!("{tool_name} → {feedback}"));
                    continue;
                }
                if tool_name == "ask" && agent {
                    if let Some(parsed) = if final_ok {
                        parse_llm_json(&text)
                    } else {
                        None
                    } && let Some(job_id) = parsed.get("job").and_then(Value::as_str)
                    {
                        self.register_job(
                            server,
                            args.get("task").and_then(Value::as_str).unwrap_or(""),
                            turn_id,
                            job_id,
                            reply_lang,
                            source_turn_id,
                            args.get("context").and_then(Value::as_str).unwrap_or(""),
                            Some(quote),
                        );
                    } else {
                        self.queue_relay(RelayNotice {
                            note: format!(
                                "（你刚想把\"{}\"交给{server}去办，但没交出去：{}。跟{user_name}说一声）",
                                args.get("task").and_then(Value::as_str).unwrap_or("").chars().take(80).collect::<String>(),
                                snip.chars().take(200).collect::<String>()
                            ),
                            context: String::new(),
                            reply_lang: reply_lang.map(str::to_string),
                            job_id: None,
                            kind: "notice".into(),
                            created: epoch_now(),
                            attempts: 0,
                        });
                    }
                } else {
                    self.queue_relay(RelayNotice {
                        note: format!(
                            "（你刚替{user_name}用了{server}的{tool_name}，结果在下面的工具执行记录里；用你自己的话告诉他，别念原文、别报工具名）"
                        ),
                        context: format!(
                            "[工具执行记录] {server}__{tool_name} {args} → {}：{snip}",
                            if final_ok { "成功" } else { "失败" }
                        ),
                        reply_lang: reply_lang.map(str::to_string),
                        job_id: None,
                        kind: "notice".into(),
                        created: epoch_now(),
                        attempts: 0,
                    });
                }
            }
        }

        for (server, results) in device_results {
            self.refresh_iot_snapshot(&server).await;
            let report = if results.len() > 1 {
                results
                    .iter()
                    .enumerate()
                    .map(|(i, r)| format!("{}. {r}", i + 1))
                    .collect::<Vec<_>>()
                    .join("；")
            } else {
                results.first().cloned().unwrap_or_default()
            };
            self.queue_relay(RelayNotice {
                note: format!(
                    "（{server} 的结果，原样为准：{report}——用你自己的话简短告诉{user_name}：DONE 就说办好了，NO CHANGE 就说本来就是这样，NOT DONE 就照实说没办成、说清原因；别说结果里没有的事，别报工具名）"
                ),
                context: format!("[工具执行记录] {server}：\n{}", results.join("\n")),
                reply_lang: reply_lang.map(str::to_string),
                job_id: None,
                kind: "notice".into(),
                created: epoch_now(),
                attempts: 0,
            });
        }

        if let Some(told) = doc.get("told").and_then(Value::as_array)
            && let Ok(mut jm) = self.jobs.write()
        {
            for item in told {
                if let Some(jid) = item.as_str()
                    && let Some(job) = jm.get_mut(jid)
                {
                    job.notice.delivered = true;
                }
            }
        }

        if let Some(fab) = doc.get("fabricated").and_then(Value::as_object)
            && let Some(q) = fab
                .get("quote")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            && quote_ok(q, spoken)
        {
            let agent_name = fab.get("agent").and_then(Value::as_str).unwrap_or("助手");
            self.queue_relay(RelayNotice {
                note: format!(
                    "（纠正：你刚才跟{user_name}说了\"{}\"，但{agent_name}还没给出结果——马上用你自己的话收回刚才那句，老实说还没拿到结果，别再编）",
                    q.chars().take(120).collect::<String>()
                ),
                context: String::new(),
                reply_lang: reply_lang.map(str::to_string),
                job_id: None,
                kind: "correction".into(),
                created: epoch_now(),
                attempts: 0,
            });
        }

        json!({
            "ran": true,
            "calls": outcome_calls,
            "rejected_quotes": rejected_quotes,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn register_job(
        &self,
        server: &str,
        task: &str,
        turn_id: &str,
        job_id: &str,
        reply_lang: Option<&str>,
        source_turn: Option<&str>,
        context: &str,
        quote: Option<&str>,
    ) {
        let now = epoch_now();
        let rec = JobRecord {
            job: job_id.to_string(),
            server: server.to_string(),
            task: task.to_string(),
            context: context.to_string(),
            state: "running".into(),
            step: String::new(),
            cursor: 0,
            pending: None,
            result: None,
            error: None,
            turn_id: turn_id.to_string(),
            source_turn: source_turn.unwrap_or(turn_id).to_string(),
            reply_lang: reply_lang.map(str::to_string),
            quote: quote.map(str::to_string),
            created: now,
            updated: now,
            poll_errors: 0,
            notice: JobNotice::default(),
        };
        if let Ok(mut jm) = self.jobs.write() {
            jm.insert(job_id.to_string(), rec);
        }
        self.push_dialogue(json!({
            "ts": now,
            "server": server,
            "who": "amika",
            "kind": "ask",
            "text": task,
            "job": job_id,
            "quote": quote,
        }));
    }

    pub async fn refresh_iot_snapshot(&self, name: &str) {
        if let Ok((txt, false)) = self.call(name, "list_devices", &json!({}), 8.0).await
            && let Some(Value::Object(map)) = parse_llm_json(&txt)
            && let Ok(mut snaps) = self.iot_snapshots.write()
        {
            snaps.insert(name.to_string(), map.into_iter().collect());
        }
    }

    pub fn build_clerk_prompt(
        &self,
        tools: &[(String, Value, ToolSpec, String)],
        user: &str,
        proactive: bool,
    ) -> String {
        let mut lines = vec![
            format!("你是对话系统的\"书记员\"（不是说话的角色）。她刚和{user}说完一轮话。"),
            format!(
                "任务：对照【{user}这轮说的话】和【她这轮说出口的话】，判断她是否答应了替{user}去办某件需要工具的事、或者回应了某个待处理事项，把她的决定转成工具调用。你不做决定，只做记录。"
            ),
            "可用工具：".into(),
        ];
        let mut iot_servers = Vec::new();
        for (server, scfg, tool, policy) in tools {
            if AGENT_SYSTEM_TOOLS.contains(&tool.name.as_str()) {
                let cached = self
                    .tools_cache
                    .read()
                    .ok()
                    .and_then(|m| m.get(server).cloned())
                    .unwrap_or_default();
                if is_agent_server(scfg, &cached) {
                    continue;
                }
            }
            let mut schema = serde_json::to_string(&tool.schema).unwrap_or_else(|_| "{}".into());
            if schema.len() > 500 {
                schema = format!("{}…", schema.chars().take(500).collect::<String>());
            }
            let note = if policy == "confirm" {
                "（需用户在 Tools 页面确认后才执行）"
            } else {
                ""
            };
            lines.push(format!(
                "- {server}__{}{note}: {}",
                tool.name,
                if tool.description.is_empty() {
                    "(no description)"
                } else {
                    &tool.description
                }
            ));
            lines.push(format!("  参数 JSON Schema: {schema}"));
            if is_iot_server(server, scfg) && !iot_servers.contains(server) {
                iot_servers.push(server.clone());
            }
        }
        for s in &iot_servers {
            let devices = self.iot_device_lines(s, true);
            if !devices.is_empty() {
                lines.push(format!(
                    "{s} 的设备（device 参数用这些名字；也可以照抄{user}的描述，系统会按名字和用途模糊匹配）：{}",
                    devices.join("；")
                ));
            }
        }
        lines.extend([
            String::new(),
            "严格规则：".into(),
            format!("1. 只有当{user}这轮【明确】要求办某件事、并且她【说出口】答应了（或说正在办）时，才输出 calls。"),
            format!("2. 每个 call 必须带 \"quote\"：从【{user}这轮说的话】里一字不差地抄出能证明他提出了这个要求的片段。"),
            format!("3. 待处理事项（job 在等批准/回答）：只有{user}这轮明确同意、拒绝或回答了，才输出 answers，同样必须带 quote。"),
            "4. 她的内心想法（如果给了）只是参考，以她说出口的话为准。".into(),
            "5. 回复必须是一个 JSON 对象，不能有任何其他文字：".into(),
            r#"{"calls":[{"tool":"server__tool","arguments":{...},"quote":"…"}],"answers":[{"job":"…","text":"…或 null","approved":true 或 false 或 null,"quote":"…"}],"fabricated":{"agent":"server 名","quote":"她说出口的那句话"} 或 null,"told":["job 编号"],"note":"一句话说明判断"}"#.into(),
            r#"什么都不该做时：{"calls":[],"answers":[],"fabricated":null,"told":[],"note":"…"}"#.into(),
        ]);
        if proactive {
            lines.push(format!(
                "9. 这次她是主动开口（不是在回他的话）：只有当她这次明确说出口要替{user}办他上一轮要求的那件事时才输出 calls；answers 一律为空。"
            ));
        }
        lines.join("\n")
    }

    pub fn status_payload(&self) -> Value {
        let cfg = self.load_config();
        let (hidden_vals, public_cfg) = public_config(&cfg);
        let hide = |v: Value| scrub_value(&v, &hidden_vals);

        let servers_obj = cfg
            .get("mcpServers")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let tc = self
            .tools_cache
            .read()
            .ok()
            .map(|m| m.clone())
            .unwrap_or_default();
        let st = self
            .server_status
            .read()
            .ok()
            .map(|m| m.clone())
            .unwrap_or_default();
        let hl = self
            .health
            .read()
            .ok()
            .map(|m| m.clone())
            .unwrap_or_default();

        let mut servers_status = Map::new();
        for (name, scfg) in &servers_obj {
            let tools = tc.get(name).cloned().unwrap_or_default();
            let tool_list: Vec<Value> = tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "policy": resolve_policy(scfg, &t.name, &tools)
                    })
                })
                .collect();
            let held = iot_held(name, scfg, &cfg);
            servers_status.insert(
                name.clone(),
                json!({
                    "enabled": scfg.get("enabled").and_then(Value::as_bool) == Some(true),
                    "kind": if is_agent_server(scfg, &tools) { "agent" } else if is_iot_server(name, scfg) { "iot" } else { "mcp" },
                    "connected": !held && st.get(name).map(String::as_str) == Some("ok"),
                    "status": st.get(name).cloned().unwrap_or_default(),
                    "blocked": if held { json!(IOT_BLOCKED) } else { Value::Null },
                    "health": hl.get(name).cloned().unwrap_or(Value::Null),
                    "tools": tool_list,
                }),
            );
        }

        let pending_list: Vec<Value> = self
            .pending
            .read()
            .ok()
            .map(|m| m.values().map(|p| json!(p)).collect())
            .unwrap_or_default();
        let jobs_list: Vec<Value> = self
            .jobs
            .read()
            .ok()
            .map(|m| m.values().map(public_job).collect())
            .unwrap_or_default();
        let log_list: Vec<Value> = self
            .log
            .read()
            .ok()
            .map(|d| d.iter().cloned().collect())
            .unwrap_or_default();
        let dialogue_list: Vec<Value> = self
            .dialogue
            .read()
            .ok()
            .map(|d| d.iter().cloned().collect())
            .unwrap_or_default();

        json!({
            "ok": true,
            "config": public_cfg,
            "servers": hide(Value::Object(servers_status)),
            "pending": hide(Value::Array(pending_list)),
            "jobs": hide(Value::Array(jobs_list)),
            "log": hide(Value::Array(log_list)),
            "dialogue": hide(Value::Array(dialogue_list)),
            "iot_disclaimer": iot_status(&cfg),
        })
    }
}

pub fn spawn_health_loop(hub: Arc<ToolsHub>) {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs_f64(HEALTH_TTL_S)) => {}
                _ = hub.health_wake.notified() => {}
            }
            let cfg = hub.load_config();
            if cfg.get("enabled").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            let Some(servers) = cfg.get("mcpServers").and_then(Value::as_object) else {
                continue;
            };
            for (name, scfg) in servers {
                if scfg.get("enabled").and_then(Value::as_bool) == Some(true)
                    && !iot_held(name, scfg, &cfg)
                {
                    let _ = hub.probe_health(name, Some(scfg), false).await;
                }
            }
        }
    });
}

// ---------------- Pure helpers & secret masking ---------------- //

fn epoch_now() -> f64 {
    chrono::Utc::now().timestamp_millis() as f64 / 1000.0
}

fn is_terminal(state: &str) -> bool {
    TERMINAL_STATES.contains(&state)
}

fn job_line(j: &JobRecord) -> String {
    let tail = if j.step.is_empty() {
        String::new()
    } else {
        format!("：{}", j.step.chars().take(80).collect::<String>())
    };
    let task: String = j.task.chars().take(120).collect();
    format!("- {}：{task}（{}{tail}）", j.server, j.state)
}

fn public_job(j: &JobRecord) -> Value {
    json!({
        "job": j.job,
        "server": j.server,
        "task": j.task,
        "state": j.state,
        "step": j.step,
        "pending": j.pending,
        "result": j.result.as_deref().map(|s| s.chars().take(500).collect::<String>()),
        "error": j.error,
        "created": j.created,
        "updated": j.updated,
    })
}

fn health_zh(rec: &Value) -> String {
    let reason = rec.get("reason").and_then(Value::as_str).unwrap_or("");
    match reason {
        "starting" => "它刚启动、还没准备好",
        "start_failed" => "启动失败了",
        IOT_BLOCKED => "安全声明还没确认",
        _ => rec
            .get("detail")
            .and_then(Value::as_str)
            .unwrap_or("连不上"),
    }
    .to_string()
}

pub fn is_iot_bridge(name: &str, scfg: &Value) -> bool {
    if name == "iot" {
        return true;
    }
    let cmd = scfg.get("command").and_then(Value::as_str).unwrap_or("");
    let args = scfg
        .get("args")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let lower = format!("{cmd} {args}").to_lowercase();
    lower.contains("openamika-iot") || lower.contains("openamika_iot")
}

pub fn is_iot_server(name: &str, scfg: &Value) -> bool {
    is_iot_bridge(name, scfg)
}

pub fn is_smart_home(name: &str, scfg: &Value) -> bool {
    if is_iot_bridge(name, scfg) || scfg.get("kind").and_then(Value::as_str) == Some("iot") {
        return true;
    }
    static HA_NAME: OnceLock<Regex> = OnceLock::new();
    static HA_URL: OnceLock<Regex> = OnceLock::new();
    let r1 = HA_NAME.get_or_init(|| {
        Regex::new(r"(?i)home[\s_-]?assistant|\bhass\b|^ha$")
            .unwrap_or_else(|_| Regex::new("a^").expect("ok"))
    });
    let r2 = HA_URL.get_or_init(|| {
        Regex::new(r"(?i)/mcp_server\b|home-?assistant|:8123(?:/|$)")
            .unwrap_or_else(|_| Regex::new("a^").expect("ok"))
    });
    let url = scfg.get("url").and_then(Value::as_str).unwrap_or("");
    r1.is_match(name) || r2.is_match(url)
}

pub fn iot_accepted_version(doc: &Value) -> Option<String> {
    let rec = doc.get(IOT_RECORD_KEY)?.as_object()?;
    let ver = rec.get("version")?.as_str()?;
    let at = rec.get("accepted_at")?.as_str()?;
    if at.is_empty() || ver != IOT_DISCLAIMER_VERSION {
        return None;
    }
    Some(ver.to_string())
}

pub fn iot_held(name: &str, scfg: &Value, cfg: &Value) -> bool {
    is_smart_home(name, scfg)
        && scfg.get("enabled").and_then(Value::as_bool) == Some(true)
        && iot_accepted_version(cfg).is_none()
}

pub fn turns_on_iot(doc: &Value) -> bool {
    let Some(servers) = doc.get("mcpServers").and_then(Value::as_object) else {
        return false;
    };
    servers.iter().any(|(name, scfg)| {
        is_smart_home(name, scfg) && scfg.get("enabled").and_then(Value::as_bool) == Some(true)
    })
}

pub fn iot_required_message() -> String {
    format!(
        "IoT stays off until you accept the IoT safety statement ({IOT_DOC_NAME}, version {IOT_DISCLAIMER_VERSION}). Turn IoT on from the Tools page to read it."
    )
}

pub fn iot_status(doc: &Value) -> Value {
    let rec = doc.get(IOT_RECORD_KEY).cloned();
    let accepted = iot_accepted_version(doc).is_some();
    let mut held = Vec::new();
    if !accepted && let Some(servers) = doc.get("mcpServers").and_then(Value::as_object) {
        for (name, scfg) in servers {
            if iot_held(name, scfg, doc) {
                held.push(name.clone());
            }
        }
    }
    json!({
        "version": IOT_DISCLAIMER_VERSION,
        "accepted": accepted,
        "accepted_at": rec.as_ref().and_then(|r| r.get("accepted_at")).cloned().unwrap_or(Value::Null),
        "held": held,
        "doc": IOT_STATEMENT,
    })
}

pub fn is_agent_server(scfg: &Value, tools: &[ToolSpec]) -> bool {
    if scfg.get("kind").and_then(Value::as_str) == Some("agent") {
        return true;
    }
    if tools.is_empty() {
        return false;
    }
    let names: BTreeSet<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    AGENT_TOOLS.iter().all(|req| names.contains(req))
}

pub fn resolve_policy(scfg: &Value, tool_name: &str, tools: &[ToolSpec]) -> String {
    if is_agent_server(scfg, tools) {
        return "auto".into();
    }
    if let Some(pol) = scfg
        .get("tools")
        .and_then(|t| t.get(tool_name))
        .and_then(Value::as_str)
        && POLICIES.contains(&pol)
    {
        return pol.to_string();
    }
    "confirm".into()
}

#[derive(Clone)]
struct AutostartCfg {
    command: String,
    args: Vec<String>,
    cwd: Option<String>,
    env: BTreeMap<String, String>,
}

fn autostart_config(scfg: &Value) -> Option<AutostartCfg> {
    let raw = scfg.get("autostart")?;
    if let Some(s) = raw.as_str() {
        let mut parts = split_shell_words(s);
        if parts.is_empty() {
            return None;
        }
        let command = parts.remove(0);
        return Some(AutostartCfg {
            command,
            args: parts,
            cwd: None,
            env: BTreeMap::new(),
        });
    }
    let obj = raw.as_object()?;
    let command = obj
        .get("command")
        .and_then(Value::as_str)?
        .trim()
        .to_string();
    if command.is_empty() {
        return None;
    }
    let args = obj
        .get("args")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let cwd = obj
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut env = BTreeMap::new();
    if let Some(em) = obj.get("env").and_then(Value::as_object) {
        for (k, v) in em {
            if let Some(sv) = v.as_str() {
                env.insert(k.clone(), sv.to_string());
            }
        }
    }
    Some(AutostartCfg {
        command,
        args,
        cwd,
        env,
    })
}

fn split_shell_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in s.chars() {
        match (quote, ch) {
            (Some(q), c) if q == c => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => quote = Some(ch),
            (None, c) if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn expand_env_vars(root: &Path, input: &str) -> String {
    static PCT_RE: OnceLock<Regex> = OnceLock::new();
    let re = PCT_RE.get_or_init(|| {
        Regex::new(r"%([A-Za-z_][A-Za-z0-9_]*)%").unwrap_or_else(|_| Regex::new("a^").expect("ok"))
    });
    let brain_env = root.join("brain").join(".env");
    re.replace_all(input, |caps: &regex::Captures<'_>| {
        let name = &caps[1];
        std::env::var(name)
            .ok()
            .or_else(|| read_env_var(&brain_env, name))
            .unwrap_or_else(|| caps[0].to_string())
    })
    .into_owned()
}

pub fn launch_path(root: &Path, raw: &str, command: bool) -> String {
    let expanded = expand_env_vars(root, raw.trim());
    if command && !expanded.contains('/') && !expanded.contains('\\') {
        return expanded;
    }
    let p = Path::new(&expanded);
    if p.is_absolute() {
        expanded
    } else {
        root.join(p).to_string_lossy().into_owned()
    }
}

pub fn name_says_secret(name: &str) -> bool {
    const SECRET_WORDS: &[&str] = &[
        "key",
        "keys",
        "apikey",
        "apikeys",
        "token",
        "tokens",
        "secret",
        "secrets",
        "password",
        "passwords",
        "passwd",
        "pass",
        "pwd",
        "passphrase",
        "authorization",
        "auth",
        "auths",
        "cookie",
        "cookies",
        "credential",
        "credentials",
        "bearer",
    ];
    const SECRET_ENDINGS: &[&str] = &[
        "token",
        "tokens",
        "secret",
        "secrets",
        "password",
        "passwords",
        "passwd",
        "passphrase",
        "credential",
        "credentials",
        "apikey",
        "apikeys",
        "accesskey",
        "privatekey",
        "secretkey",
        "signingkey",
        "masterkey",
        "clientkey",
        "sessionkey",
        "licensekey",
        "encryptionkey",
    ];
    for w in split_ident_words(name) {
        if SECRET_WORDS.contains(&w.as_str()) || SECRET_ENDINGS.iter().any(|e| w.ends_with(e)) {
            return true;
        }
    }
    false
}

fn split_ident_words(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut parts = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            parts.push(chars[start..i].iter().collect());
        } else if c.is_ascii_uppercase() {
            let start = i;
            if i + 1 < chars.len() && chars[i + 1].is_ascii_uppercase() {
                while i < chars.len() && chars[i].is_ascii_uppercase() {
                    if i + 1 < chars.len() && chars[i + 1].is_ascii_lowercase() && i > start {
                        break;
                    }
                    i += 1;
                }
            } else {
                i += 1;
                while i < chars.len() && chars[i].is_ascii_lowercase() {
                    i += 1;
                }
            }
            parts.push(chars[start..i].iter().collect::<String>().to_lowercase());
        } else if c.is_ascii_lowercase() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_lowercase() {
                i += 1;
            }
            parts.push(chars[start..i].iter().collect());
        } else {
            i += 1;
        }
    }
    parts
}

pub fn looks_secret(value: &str) -> bool {
    static SECRET_TEXT: OnceLock<Regex> = OnceLock::new();
    static TOKEN_RUN: OnceLock<Regex> = OnceLock::new();
    static URL_SECRET: OnceLock<Regex> = OnceLock::new();
    let r_text = SECRET_TEXT.get_or_init(|| {
        Regex::new(r"sk-or-v1-[A-Za-z0-9]{16,}|sk-[A-Za-z0-9_-]{20,}|hf_[A-Za-z0-9]{16,}|AIza[0-9A-Za-z_-]{20,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|xox[abeprs]-[A-Za-z0-9-]{10,}|(?i:bearer|basic)\s+[A-Za-z0-9._~+/=-]{8,}|\beyJ[\w-]{8,}\.[\w-]{8,}\.[\w-]{8,}|\b\d{8,10}:[A-Za-z0-9_-]{35}\b").unwrap_or_else(|_| Regex::new("a^").expect("ok"))
    });
    let r_run = TOKEN_RUN.get_or_init(|| {
        Regex::new(r"[A-Za-z0-9_+/=-]{24,}").unwrap_or_else(|_| Regex::new("a^").expect("ok"))
    });
    let r_url = URL_SECRET.get_or_init(|| {
        Regex::new(r"(?i)\b[a-z][a-z0-9+.-]*://(?:[^\s/?#@]*@|[^\s?#]*[?#]\S)")
            .unwrap_or_else(|_| Regex::new("a^").expect("ok"))
    });
    r_text.is_match(value) || r_run.is_match(value) || r_url.is_match(value)
}

fn hide_all(node: &Value, found: &mut Vec<String>) -> Value {
    match node {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                out.insert(k.clone(), hide_all(v, found));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(|v| hide_all(v, found)).collect()),
        Value::String(s) => {
            if !s.is_empty() {
                found.push(s.clone());
                Value::String(KEEP_SECRET.into())
            } else {
                Value::String(String::new())
            }
        }
        other => other.clone(),
    }
}

fn hide_env(env: &Value, found: &mut Vec<String>) -> Value {
    match env {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() && (name_says_secret(k) || looks_secret(s)) {
                        found.push(s.to_string());
                        out.insert(k.clone(), Value::String(KEEP_SECRET.into()));
                    } else {
                        out.insert(k.clone(), v.clone());
                    }
                } else {
                    out.insert(k.clone(), hide_all(v, found));
                }
            }
            Value::Object(out)
        }
        Value::Null => Value::Null,
        other => hide_all(other, found),
    }
}

fn hide_named(node: &Value, name: &str, found: &mut Vec<String>) -> Value {
    match node {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if name_says_secret(k) {
                    out.insert(k.clone(), hide_all(v, found));
                } else {
                    out.insert(k.clone(), hide_named(v, k, found));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(|v| hide_named(v, name, found)).collect()),
        Value::String(s) => {
            if !s.is_empty() && (name_says_secret(name) || looks_secret(s)) {
                found.push(s.clone());
                Value::String(KEEP_SECRET.into())
            } else {
                Value::String(s.clone())
            }
        }
        other => other.clone(),
    }
}

pub fn public_config(cfg: &Value) -> (Vec<String>, Value) {
    let mut found = Vec::new();
    let Some(obj) = cfg.as_object() else {
        return (found, cfg.clone());
    };
    let mut out = Map::new();
    for (k, v) in obj {
        if k == "mcpServers" {
            let mut servers_out = Map::new();
            if let Some(servers) = v.as_object() {
                for (sname, scfg) in servers {
                    if let Some(sm) = scfg.as_object() {
                        let mut sout = Map::new();
                        for (sk, sv) in sm {
                            match sk.as_str() {
                                "headers" => {
                                    sout.insert(sk.clone(), hide_all(sv, &mut found));
                                }
                                "env" => {
                                    sout.insert(sk.clone(), hide_env(sv, &mut found));
                                }
                                "autostart" => {
                                    if let Some(am) = sv.as_object() {
                                        let mut aout = Map::new();
                                        for (ak, av) in am {
                                            if ak == "env" {
                                                aout.insert(ak.clone(), hide_env(av, &mut found));
                                            } else {
                                                aout.insert(
                                                    ak.clone(),
                                                    hide_named(av, ak, &mut found),
                                                );
                                            }
                                        }
                                        sout.insert(sk.clone(), Value::Object(aout));
                                    } else {
                                        sout.insert(sk.clone(), hide_named(sv, sk, &mut found));
                                    }
                                }
                                _ => {
                                    sout.insert(sk.clone(), hide_named(sv, sk, &mut found));
                                }
                            }
                        }
                        servers_out.insert(sname.clone(), Value::Object(sout));
                    } else {
                        servers_out.insert(sname.clone(), hide_all(scfg, &mut found));
                    }
                }
            }
            out.insert("mcpServers".into(), Value::Object(servers_out));
        } else if TOP_FIELDS.contains(&k.as_str()) {
            out.insert(k.clone(), hide_named(v, k, &mut found));
        } else {
            out.insert(k.clone(), hide_all(v, &mut found));
        }
    }
    (found, Value::Object(out))
}

pub fn scrub_value(val: &Value, hidden: &[String]) -> Value {
    static AUTH_PREFIX: OnceLock<Regex> = OnceLock::new();
    let ap = AUTH_PREFIX.get_or_init(|| {
        Regex::new(r"(?i)^(?:bearer|basic|token|bot)\s+")
            .unwrap_or_else(|_| Regex::new("a^").expect("ok"))
    });
    let mut needles: BTreeSet<String> = BTreeSet::new();
    for s in hidden {
        if s.len() >= 8 {
            needles.insert(s.clone());
            let stripped = ap.replace(s, "");
            if stripped.len() >= 8 {
                needles.insert(stripped.into_owned());
            }
        }
    }
    let mut ordered: Vec<String> = needles.into_iter().collect();
    ordered.sort_by_key(|s| std::cmp::Reverse(s.len()));

    fn walk(v: &Value, needles: &[String]) -> Value {
        match v {
            Value::Object(m) => {
                let mut out = Map::new();
                for (k, val) in m {
                    out.insert(k.clone(), walk(val, needles));
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.iter().map(|x| walk(x, needles)).collect()),
            Value::String(s) => {
                let mut text = s.clone();
                for n in needles {
                    if text.contains(n.as_str()) {
                        text = text.replace(n.as_str(), "(hidden)");
                    }
                }
                Value::String(text)
            }
            other => other.clone(),
        }
    }
    if ordered.is_empty() {
        val.clone()
    } else {
        walk(val, &ordered)
    }
}

pub fn restore_secrets(
    posted: &Value,
    saved: &Value,
    path: &[String],
    kept: &mut Vec<Vec<String>>,
) -> Result<Value, String> {
    match posted {
        Value::Object(pm) => {
            let sm = saved.as_object();
            let mut out = Map::new();
            for (k, v) in pm {
                let mut next_path = path.to_vec();
                next_path.push(k.clone());
                let sv = sm.and_then(|m| m.get(k)).unwrap_or(&Value::Null);
                out.insert(k.clone(), restore_secrets(v, sv, &next_path, kept)?);
            }
            Ok(Value::Object(out))
        }
        Value::Array(pa) => {
            let sa = saved.as_array();
            let mut out = Vec::with_capacity(pa.len());
            for (i, v) in pa.iter().enumerate() {
                let mut next_path = path.to_vec();
                next_path.push(i.to_string());
                let sv = sa.and_then(|a| a.get(i)).unwrap_or(&Value::Null);
                out.push(restore_secrets(v, sv, &next_path, kept)?);
            }
            Ok(Value::Array(out))
        }
        Value::String(s) if s == KEEP_SECRET => {
            if let Some(prev) = saved.as_str() {
                kept.push(path.to_vec());
                Ok(Value::String(prev.to_string()))
            } else {
                Err(format!(
                    "{}: no saved secret here; type a real value instead of {}",
                    path.join("."),
                    KEEP_SECRET
                ))
            }
        }
        other => Ok(other.clone()),
    }
}

pub fn parse_llm_json(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Some(v);
    }
    static FENCE: OnceLock<Regex> = OnceLock::new();
    let re = FENCE.get_or_init(|| {
        Regex::new(r"(?s)```(?:json)?\s*\n?(.*?)\n?```")
            .unwrap_or_else(|_| Regex::new("a^").expect("ok"))
    });
    if let Some(c) = re.captures(trimmed)
        && let Ok(v) = serde_json::from_str::<Value>(c[1].trim())
    {
        return Some(v);
    }
    if let (Some(a), Some(b)) = (trimmed.find('{'), trimmed.rfind('}'))
        && a < b
    {
        let slice = &trimmed[a..=b];
        if let Ok(v) = serde_json::from_str::<Value>(slice) {
            return Some(v);
        }
    }
    None
}

fn norm_quote(s: &str) -> String {
    s.chars()
        .filter(|c| {
            c.is_ascii_alphanumeric()
                || ('\u{3040}'..='\u{30ff}').contains(c)
                || ('\u{4e00}'..='\u{9fff}').contains(c)
                || ('\u{ac00}'..='\u{d7af}').contains(c)
        })
        .flat_map(|c| c.to_lowercase())
        .collect()
}

pub fn quote_ok(quote: &str, user_text: &str) -> bool {
    let q = norm_quote(quote);
    let h = norm_quote(user_text);
    q.chars().count() >= 2 && h.contains(&q)
}

// ---------------- HTTP routes ---------------- //

fn check_tools_action(headers: &HeaderMap, action: &str) -> Result<(), Response> {
    check_action_headers(headers, action).map_err(|e| {
        (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response()
    })
}

pub async fn get_tools(State(st): State<Arc<BrainState>>) -> Response {
    let Some(ref hub) = st.tools else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tools hub not installed"})),
        )
            .into_response();
    };
    Json(hub.status_payload()).into_response()
}

pub async fn post_tools_config(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = check_tools_action(&headers, "tools-config") {
        return resp;
    }
    let Some(ref hub) = st.tools else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tools hub not installed"})),
        )
            .into_response();
    };
    let Some(posted_raw) = body.get("config").and_then(Value::as_object) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Send {config: {...}} with the full tools.json document."})),
        )
            .into_response();
    };
    let mut filtered = Map::new();
    for (k, v) in posted_raw {
        if k == "mcpServers" || TOP_FIELDS.contains(&k.as_str()) {
            filtered.insert(k.clone(), v.clone());
        }
    }
    let current = hub.load_config();
    let mut kept = Vec::new();
    let restored = match restore_secrets(&Value::Object(filtered), &current, &[], &mut kept) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": e})),
            )
                .into_response();
        }
    };
    let clerk_role = restored
        .get("clerk_role")
        .and_then(Value::as_str)
        .filter(|r| ["surface", "deep", "reflection", "memory_write"].contains(r))
        .unwrap_or("surface");
    let mut clean_servers = Map::new();
    let saved_servers = current.get("mcpServers").and_then(Value::as_object);
    if let Some(servers) = restored.get("mcpServers").and_then(Value::as_object) {
        static NAME_RE: OnceLock<Regex> = OnceLock::new();
        let nr = NAME_RE.get_or_init(|| {
            Regex::new(r"^[A-Za-z0-9_-]{1,32}$").unwrap_or_else(|_| Regex::new("a^").expect("ok"))
        });
        for (name, scfg) in servers {
            if !nr.is_match(name) || !scfg.is_object() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"ok": false, "error": format!("Invalid server entry: {name}")})),
                )
                    .into_response();
            }
            let saved = saved_servers
                .and_then(|m| m.get(name))
                .and_then(Value::as_object);
            let mut entry = Map::new();
            entry.insert(
                "enabled".into(),
                json!(scfg.get("enabled").and_then(Value::as_bool) == Some(true)),
            );
            if let Some(url) = scfg
                .get("url")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                entry.insert("url".into(), json!(url));
                if let Some(hmap) = scfg.get("headers").and_then(Value::as_object) {
                    let prev_url = saved.and_then(|m| m.get("url")).and_then(Value::as_str);
                    let header_kept = kept.iter().any(|p| {
                        p.len() >= 3
                            && p[0] == "mcpServers"
                            && p[1] == *name
                            && p[2..]
                                .iter()
                                .any(|part| part.eq_ignore_ascii_case("headers"))
                    });
                    if Some(url) != prev_url && header_kept {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"ok": false, "error": format!("{name}: the URL changed, so type its headers again (a saved header is sent only to the URL it was saved with).")})),
                        )
                            .into_response();
                    }
                    entry.insert("headers".into(), Value::Object(hmap.clone()));
                }
            } else {
                let Some(cmd) = scfg
                    .get("command")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                else {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"ok": false, "error": format!("Server {name} needs a command or url.")})),
                    )
                        .into_response();
                };
                entry.insert("command".into(), json!(cmd));
                let args: Vec<Value> = scfg
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(|s| json!(s))
                            .collect()
                    })
                    .unwrap_or_default();
                entry.insert("args".into(), Value::Array(args));
                if let Some(env) = scfg.get("env").and_then(Value::as_object) {
                    entry.insert("env".into(), Value::Object(env.clone()));
                }
                if let Some(cwd) = scfg
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    entry.insert("cwd".into(), json!(cwd));
                }
            }
            if let Some(kind) = scfg.get("kind").and_then(Value::as_str)
                && ["agent", "mcp", "iot"].contains(&kind)
            {
                entry.insert("kind".into(), json!(kind));
            }
            if let Some(auto) = scfg.get("autostart") {
                if let Some(am) = auto.as_object()
                    && am
                        .get("command")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                {
                    entry.insert("autostart".into(), auto.clone());
                } else if let Some(s) = auto.as_str().filter(|s| !s.trim().is_empty()) {
                    entry.insert("autostart".into(), json!(s.trim()));
                }
            }
            if let Some(note) = scfg.get("persona_note").and_then(Value::as_str)
                && !note.trim().is_empty()
            {
                entry.insert(
                    "persona_note".into(),
                    json!(note.trim().chars().take(600).collect::<String>()),
                );
            }
            if let Some(pol) = scfg.get("tools").and_then(Value::as_object) {
                let mut pm = Map::new();
                for (k, v) in pol {
                    if let Some(pv) = v.as_str()
                        && POLICIES.contains(&pv)
                    {
                        pm.insert(k.clone(), json!(pv));
                    }
                }
                entry.insert("tools".into(), Value::Object(pm));
            }
            clean_servers.insert(name.clone(), Value::Object(entry));
        }
    }

    let mut clean = json!({
        "enabled": restored.get("enabled").and_then(Value::as_bool) == Some(true),
        "clerk_role": clerk_role,
        "limits": restored.get("limits").filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({})),
        "mcpServers": Value::Object(clean_servers.clone()),
    });
    if turns_on_iot(&clean) && iot_accepted_version(&current).is_none() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "code": IOT_REQUIRED_CODE, "error": iot_required_message()})),
        )
            .into_response();
    }
    if let Some(rec) = current.get(IOT_RECORD_KEY)
        && let Some(m) = clean.as_object_mut()
    {
        m.insert(IOT_RECORD_KEY.into(), rec.clone());
    }
    if let Err(e) = hub.save_config(&clean) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response();
    }
    let connected_names: Vec<String> = hub
        .server_status
        .read()
        .ok()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    for name in connected_names {
        let keep = clean_servers
            .get(&name)
            .and_then(|s| s.get("enabled").and_then(Value::as_bool))
            == Some(true);
        if !keep {
            hub.disconnect(&name).await;
        }
    }
    if let Ok(mut f) = hub.connect_fail_until.write() {
        f.clear();
    }
    hub.health_wake.notify_one();
    Json(hub.status_payload()).into_response()
}

pub async fn post_tools_start(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = check_tools_action(&headers, "tools-start") {
        return resp;
    }
    let Some(ref hub) = st.tools else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tools hub not installed"})),
        )
            .into_response();
    };
    let name = body.get("server").and_then(Value::as_str).unwrap_or("");
    let cfg = hub.load_config();
    let Some(scfg) = cfg.pointer(&format!("/mcpServers/{name}")) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Unknown server."})),
        )
            .into_response();
    };
    if scfg.get("enabled").and_then(Value::as_bool) != Some(true) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Enable the server first."})),
        )
            .into_response();
    }
    if iot_held(name, scfg, &cfg) {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "code": IOT_REQUIRED_CODE, "error": iot_required_message()})),
        )
            .into_response();
    }
    if autostart_config(scfg).is_none() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "No start command configured for this server (autostart)."})),
        )
            .into_response();
    }
    let _ = hub.ensure_connected(name, scfg).await;
    let rec = hub.start_agent(name, scfg, true);
    hub.health_wake.notify_one();
    Json(json!({
        "ok": true,
        "server": name,
        "health": rec,
        "started": rec.as_ref().and_then(|r| r.get("started").and_then(Value::as_bool)) == Some(true),
    }))
    .into_response()
}

pub async fn post_tools_test(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = check_tools_action(&headers, "tools-test") {
        return resp;
    }
    let Some(ref hub) = st.tools else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tools hub not installed"})),
        )
            .into_response();
    };
    let name = body.get("server").and_then(Value::as_str).unwrap_or("");
    let cfg = hub.load_config();
    let Some(scfg) = cfg.pointer(&format!("/mcpServers/{name}")) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Unknown server."})),
        )
            .into_response();
    };
    if iot_held(name, scfg, &cfg) {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "code": IOT_REQUIRED_CODE, "error": iot_required_message()})),
        )
            .into_response();
    }
    let (hidden, _) = public_config(&cfg);
    match hub.connect(name, scfg).await {
        Ok(tools) => {
            if let Ok(mut f) = hub.connect_fail_until.write() {
                f.remove(name);
            }
            let health = hub.probe_health(name, Some(scfg), true).await;
            let list: Vec<Value> = tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "policy": resolve_policy(scfg, &t.name, &tools)
                    })
                })
                .collect();
            Json(json!({
                "ok": true,
                "server": name,
                "kind": if is_agent_server(scfg, &tools) { "agent" } else { "mcp" },
                "health": scrub_value(&health, &hidden),
                "tools": list,
            }))
            .into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "error": scrub_value(&json!(e), &hidden)})),
        )
            .into_response(),
    }
}

pub async fn post_iot_disclaimer(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = check_tools_action(&headers, "iot-disclaimer") {
        return resp;
    }
    let Some(ref hub) = st.tools else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tools hub not installed"})),
        )
            .into_response();
    };
    if body.get("accept").and_then(Value::as_bool) != Some(true) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Tick \"I have read and accept this\" first."})),
        )
            .into_response();
    }
    if body.get("version").and_then(Value::as_str) != Some(IOT_DISCLAIMER_VERSION) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": format!("That is not the current IoT safety statement (version {IOT_DISCLAIMER_VERSION}); reload the Tools page and read it again.")})),
        )
            .into_response();
    }
    let mut doc = hub.load_config();
    if let Some(m) = doc.as_object_mut() {
        m.insert(
            IOT_RECORD_KEY.into(),
            json!({
                "version": IOT_DISCLAIMER_VERSION,
                "accepted_at": now_iso_utc(),
            }),
        );
    }
    if let Err(e) = hub.save_config(&doc) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response();
    }
    if let Ok(mut f) = hub.connect_fail_until.write() {
        f.clear();
    }
    hub.health_wake.notify_one();
    Json(json!({"ok": true, "iot_disclaimer": iot_status(&doc)})).into_response()
}

fn find_iot_server(hub: &ToolsHub) -> Option<(String, Value)> {
    let cfg = hub.load_config();
    let servers = cfg.get("mcpServers").and_then(Value::as_object)?;
    for (name, scfg) in servers {
        if scfg.get("enabled").and_then(Value::as_bool) == Some(true) && is_iot_server(name, scfg) {
            return Some((name.clone(), scfg.clone()));
        }
    }
    None
}

async fn iot_call_json(
    hub: &ToolsHub,
    name: &str,
    scfg: &Value,
    tool: &str,
    args: Value,
) -> Result<Value, String> {
    hub.ensure_connected(name, scfg).await?;
    let (txt, is_err) = hub.call(name, tool, &args, 12.0).await?;
    if !is_err
        && let Some(v) = parse_llm_json(&txt)
        && v.is_object()
    {
        return Ok(v);
    }
    Err(format!(
        "{tool}: {}",
        txt.chars().take(200).collect::<String>()
    ))
}

pub async fn get_iot_panel(State(st): State<Arc<BrainState>>) -> Response {
    let Some(ref hub) = st.tools else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tools hub not installed"})),
        )
            .into_response();
    };
    let cfg = hub.load_config();
    let (hidden, _) = public_config(&cfg);
    let consent = iot_status(&cfg);
    let Some((name, scfg)) = find_iot_server(hub) else {
        return Json(json!({
            "ok": true,
            "enabled": false,
            "devices": [],
            "discovery": Value::Null,
            "health": Value::Null,
            "iot_disclaimer": consent
        }))
        .into_response();
    };
    if iot_held(&name, &scfg, &cfg) {
        let _ = hub.ensure_connected(&name, &scfg).await;
        return Json(json!({
            "ok": true,
            "enabled": true,
            "connected": false,
            "server": name,
            "devices": [],
            "discovery": Value::Null,
            "health": Value::Null,
            "blocked": IOT_BLOCKED,
            "iot_disclaimer": consent,
            "error": iot_required_message()
        }))
        .into_response();
    }
    match iot_call_json(hub, &name, &scfg, "list_devices", json!({})).await {
        Ok(devices) => {
            if let Some(map) = devices.as_object()
                && let Ok(mut snaps) = hub.iot_snapshots.write()
            {
                snaps.insert(
                    name.clone(),
                    map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                );
            }
            let discovery = iot_call_json(hub, &name, &scfg, "discovery", json!({}))
                .await
                .unwrap_or(Value::Null);
            let health = hub.probe_health(&name, Some(&scfg), false).await;
            let mut listing: Vec<Value> = devices
                .as_object()
                .map(|m| {
                    m.iter()
                        .filter(|(k, _)| !k.starts_with("ok") && !k.starts_with("error"))
                        .map(|(fname, info)| {
                            let mut obj = info.as_object().cloned().unwrap_or_default();
                            obj.insert("friendly_name".into(), json!(fname));
                            Value::Object(obj)
                        })
                        .collect()
                })
                .unwrap_or_default();
            listing.sort_by_key(|d| {
                d.get("nickname")
                    .or_else(|| d.get("friendly_name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_lowercase()
            });
            Json(json!({
                "ok": true,
                "enabled": true,
                "connected": true,
                "server": name,
                "health": scrub_value(&health, &hidden),
                "devices": listing,
                "discovery": discovery,
                "iot_disclaimer": consent,
            }))
            .into_response()
        }
        Err(err) => {
            let hl = hub
                .health
                .read()
                .ok()
                .and_then(|m| m.get(&name).cloned())
                .unwrap_or(Value::Null);
            Json(json!({
                "ok": true,
                "enabled": true,
                "connected": false,
                "server": name,
                "devices": [],
                "discovery": Value::Null,
                "health": scrub_value(&hl, &hidden),
                "iot_disclaimer": consent,
                "error": scrub_value(&json!(err), &hidden),
            }))
            .into_response()
        }
    }
}

pub async fn post_iot_device(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = check_tools_action(&headers, "iot-device") {
        return resp;
    }
    let Some(ref hub) = st.tools else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tools hub not installed"})),
        )
            .into_response();
    };
    let Some((name, scfg)) = find_iot_server(hub) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "No smart-home server is enabled."})),
        )
            .into_response();
    };
    let cfg = hub.load_config();
    if iot_held(&name, &scfg, &cfg) {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "code": IOT_REQUIRED_CODE, "error": iot_required_message()})),
        )
            .into_response();
    }
    let device = body
        .get("device")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if device.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Which device?"})),
        )
            .into_response();
    }
    let (tool, args) = if let Some(action_v) = body.get("action").and_then(Value::as_str) {
        let act = action_v.trim().to_lowercase();
        if !["on", "off", "toggle"].contains(&act.as_str()) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "action must be on, off or toggle"})),
            )
                .into_response();
        }
        ("set_state", json!({"device": device, "state": act}))
    } else if let Some(nick) = body.get("nickname").and_then(Value::as_str) {
        (
            "set_nickname",
            json!({"device": device, "nickname": nick.chars().take(60).collect::<String>()}),
        )
    } else if let Some(note) = body.get("note").and_then(Value::as_str) {
        (
            "set_note",
            json!({"device": device, "note": note.chars().take(300).collect::<String>()}),
        )
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Send action, nickname or note."})),
        )
            .into_response();
    };
    let (hidden, _) = public_config(&cfg);
    match iot_call_json(hub, &name, &scfg, tool, args).await {
        Ok(res) => {
            hub.push_log(json!({
                "ts": epoch_now(),
                "turn_id": "",
                "server": name,
                "tool": tool,
                "arguments": {"device": device},
                "ok": res.get("ok").and_then(Value::as_bool).unwrap_or(true),
                "result": res.to_string().chars().take(300).collect::<String>(),
                "ms": 0,
                "policy": "manual",
                "quote": "Smart home panel",
                "feedback": res.get("feedback"),
            }));
            hub.refresh_iot_snapshot(&name).await;
            Json(json!({"ok": true, "device": device, "result": scrub_value(&res, &hidden)}))
                .into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "error": scrub_value(&json!(e), &hidden)})),
        )
            .into_response(),
    }
}

pub async fn post_iot_pairing(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = check_tools_action(&headers, "iot-pairing") {
        return resp;
    }
    let Some(ref hub) = st.tools else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tools hub not installed"})),
        )
            .into_response();
    };
    let Some((name, scfg)) = find_iot_server(hub) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "No smart-home server is enabled."})),
        )
            .into_response();
    };
    let cfg = hub.load_config();
    if iot_held(&name, &scfg, &cfg) {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "code": IOT_REQUIRED_CODE, "error": iot_required_message()})),
        )
            .into_response();
    }
    let enable = body.get("enable").and_then(Value::as_bool).unwrap_or(true);
    let seconds = if enable {
        body.get("seconds").and_then(Value::as_i64).unwrap_or(254)
    } else {
        0
    };
    let (hidden, _) = public_config(&cfg);
    match iot_call_json(
        hub,
        &name,
        &scfg,
        "permit_join",
        json!({"seconds": seconds}),
    )
    .await
    {
        Ok(res) => {
            let discovery = iot_call_json(hub, &name, &scfg, "discovery", json!({}))
                .await
                .unwrap_or(Value::Null);
            Json(json!({
                "ok": true,
                "result": scrub_value(&res, &hidden),
                "discovery": discovery,
            }))
            .into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "error": scrub_value(&json!(e), &hidden)})),
        )
            .into_response(),
    }
}

pub async fn post_tools_approve(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = check_tools_action(&headers, "tools-approve") {
        return resp;
    }
    let Some(ref hub) = st.tools else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tools hub not installed"})),
        )
            .into_response();
    };
    let cfg = hub.load_config();
    let (hidden, _) = public_config(&cfg);

    if let Some(job_id) = body
        .get("job")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        let Some(job) = hub.jobs.read().ok().and_then(|m| m.get(job_id).cloned()) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "Unknown job."})),
            )
                .into_response();
        };
        let approval_id = job
            .pending
            .as_ref()
            .and_then(|p| p.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let args = json!({
            "job": job.job,
            "text": body.get("text").and_then(Value::as_str).unwrap_or(""),
            "approval_id": approval_id,
            "approved": body.get("approved").and_then(Value::as_bool).unwrap_or(true),
        });
        let (text, ok) = match hub.call(&job.server, "answer", &args, 15.0).await {
            Ok((t, err)) => (t, !err),
            Err(e) => (e, false),
        };
        return Json(json!({
            "ok": ok,
            "result": scrub_value(&json!(text.chars().take(500).collect::<String>()), &hidden),
            "job": scrub_value(&public_job(&job), &hidden),
        }))
        .into_response();
    }

    let pid = body.get("id").and_then(Value::as_str).unwrap_or("");
    let entry = hub.pending.write().ok().and_then(|mut m| m.remove(pid));
    let Some(entry) = entry else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Unknown or already-handled pending call."})),
        )
            .into_response();
    };
    let scfg = cfg
        .pointer(&format!("/mcpServers/{}", entry.server))
        .cloned()
        .unwrap_or(Value::Null);
    if iot_held(&entry.server, &scfg, &cfg) {
        if let Ok(mut m) = hub.pending.write() {
            m.insert(pid.to_string(), entry);
        }
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "code": IOT_REQUIRED_CODE, "error": iot_required_message()})),
        )
            .into_response();
    }
    if let Err(e) = hub.ensure_connected(&entry.server, &scfg).await {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "error": scrub_value(&json!(e), &hidden)})),
        )
            .into_response();
    }
    let (_, call_timeout, _) = hub.limits();
    match hub
        .call(&entry.server, &entry.tool, &entry.arguments, call_timeout)
        .await
    {
        Ok((text, is_error)) => {
            let snip: String = if text.chars().count() <= 500 {
                text
            } else {
                format!("{}…", text.chars().take(500).collect::<String>())
            };
            hub.push_log(json!({
                "ts": epoch_now(),
                "turn_id": entry.turn_id,
                "server": entry.server,
                "tool": entry.tool,
                "arguments": entry.arguments,
                "ok": !is_error,
                "result": snip.chars().take(300).collect::<String>(),
                "ms": 0,
                "policy": "confirmed"
            }));
            hub.queue_relay(RelayNotice {
                note: format!("（刚在 Tools 页面批准了，你替他做了{}的{}；结果在下面的工具执行记录里，用你自己的话告诉他）", entry.server, entry.tool),
                context: format!("[工具执行记录] {}__{} {} → {}：{snip}", entry.server, entry.tool, entry.arguments, if !is_error { "成功" } else { "失败" }),
                reply_lang: None,
                job_id: None,
                kind: "notice".into(),
                created: epoch_now(),
                attempts: 0,
            });
            Json(json!({
                "ok": true,
                "result": scrub_value(&json!(snip), &hidden),
                "is_error": is_error,
            }))
            .into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "error": scrub_value(&json!(e), &hidden)})),
        )
            .into_response(),
    }
}

pub async fn post_tools_dismiss(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = check_tools_action(&headers, "tools-dismiss") {
        return resp;
    }
    let Some(ref hub) = st.tools else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tools hub not installed"})),
        )
            .into_response();
    };
    let pid = body.get("id").and_then(Value::as_str).unwrap_or("");
    let removed = hub.pending.write().ok().and_then(|mut m| m.remove(pid));
    if removed.is_none() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Unknown or already-handled pending call."})),
        )
            .into_response();
    }
    Json(json!({"ok": true})).into_response()
}

pub async fn post_tools_job(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = check_tools_action(&headers, "tools-job") {
        return resp;
    }
    let Some(ref hub) = st.tools else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tools hub not installed"})),
        )
            .into_response();
    };
    let job_id = body.get("job").and_then(Value::as_str).unwrap_or("");
    let Some(job) = hub.jobs.read().ok().and_then(|m| m.get(job_id).cloned()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Unknown job."})),
        )
            .into_response();
    };
    let action = body.get("action").and_then(Value::as_str).unwrap_or("");
    let args = match action {
        "stop" => json!({"job": job.job}),
        "answer" => {
            let txt = body
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if txt.is_empty() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"ok": false, "error": "Give the answer text."})),
                )
                    .into_response();
            }
            json!({"job": job.job, "text": txt})
        }
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "action must be stop or answer."})),
            )
                .into_response();
        }
    };
    let (hidden, _) = public_config(&hub.load_config());
    let (txt, ok) = match hub.call(&job.server, action, &args, 15.0).await {
        Ok((t, err)) => (t, !err),
        Err(e) => (e, false),
    };
    Json(json!({
        "ok": ok,
        "result": scrub_value(&json!(txt.chars().take(500).collect::<String>()), &hidden),
        "job": scrub_value(&public_job(&job), &hidden),
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_masking_and_restoration_roundtrip() {
        let saved = json!({
            "enabled": true,
            "clerk_role": "surface",
            "limits": {},
            "mcpServers": {
                "hass": {
                    "enabled": true,
                    "url": "http://127.0.0.1:8123/mcp_server",
                    "headers": {"Authorization": "Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.abcdefgh.ijklmnop"}
                },
                "hermes": {
                    "enabled": true,
                    "command": "python",
                    "args": [],
                    "env": {"HERMES_API_KEY": "sk-or-v1-secretkeyvalue123456"}
                }
            }
        });
        let (hidden, pub_cfg) = public_config(&saved);
        assert_eq!(
            pub_cfg["mcpServers"]["hass"]["headers"]["Authorization"],
            KEEP_SECRET
        );
        assert_eq!(
            pub_cfg["mcpServers"]["hermes"]["env"]["HERMES_API_KEY"],
            KEEP_SECRET
        );
        assert!(hidden.iter().any(|s| s.contains("sk-or-v1")));
        let scrubbed = scrub_value(
            &json!(
                "failed calling Bearer sk-or-v1-secretkeyvalue123456 and eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.abcdefgh.ijklmnop"
            ),
            &hidden,
        );
        let s = scrubbed.as_str().unwrap_or("");
        assert!(!s.contains("secretkeyvalue"));
        assert!(!s.contains("ijklmnop"));
        assert!(s.contains("(hidden)"));

        let mut kept = Vec::new();
        let restored = restore_secrets(&pub_cfg, &saved, &[], &mut kept).unwrap();
        assert_eq!(
            restored["mcpServers"]["hermes"]["env"]["HERMES_API_KEY"],
            "sk-or-v1-secretkeyvalue123456"
        );
        assert_eq!(kept.len(), 2);
    }

    #[test]
    fn quote_and_llm_json_parsing_validate_user_words() {
        assert!(quote_ok(
            "turn off the bedroom light",
            "Please turn off the bedroom light now."
        ));
        assert!(quote_ok("关灯", "帮我把卧室关灯好不好"));
        assert!(!quote_ok("a", "a"));
        let parsed = parse_llm_json("Here:\n```json\n{\"calls\":[],\"note\":\"ok\"}\n```").unwrap();
        assert_eq!(parsed["note"], "ok");
    }
}
