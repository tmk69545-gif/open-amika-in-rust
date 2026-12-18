//! `f_openrouter.py` + `f_ollama.py` + `f_compat.py` + `f_roles.py` — Pinned metered transports
//! (OpenRouter, Alibaba Model Studio, Ollama, OpenAI-compatible w/ SSRF local guard & ThinkFilter),
//! StreamDrainer, and RoleManager (`config/llm_roles.json`, presets, model discovery routes).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::{IpAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use url::Url;

use crate::memory::{atomic_write_json, now_iso_utc, read_json};
use crate::usage::{FinishInfo, UsageMeter};

pub const ROLES: &[&str] = &["surface", "deep", "reflection", "memory_write"];
pub const PROVIDERS: &[&str] = &["openrouter", "alibaba", "ollama", "openai_compat"];
pub const OPENROUTER_CHAT_URL: &str = "https://openrouter.ai/api/v1/chat/completions";
pub const OLLAMA_DEFAULT_URL: &str = "http://127.0.0.1:11434";
pub const COMPAT_DEFAULT_URL: &str = "http://127.0.0.1:1234/v1";
pub const DEFAULT_NUM_CTX: usize = 16384;
pub const MIN_NUM_CTX: usize = 8192;
pub const MAX_OUTPUT_TOKENS: usize = 8192;
pub const KEEP_ALIVE: &str = "30m";

enum PollRace<T> {
    Ready(T),
    TimedOut,
    Cancelled,
}

async fn race_timeout_cancel<F: std::future::Future>(
    fut: F,
    timeout: Duration,
    cancel: &AtomicBool,
    abort_flag: &AtomicBool,
) -> PollRace<F::Output> {
    if cancel.load(Ordering::SeqCst) || abort_flag.load(Ordering::SeqCst) {
        return PollRace::Cancelled;
    }
    tokio::pin!(fut);
    let sleep = tokio::time::sleep(timeout);
    tokio::pin!(sleep);
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        if cancel.load(Ordering::SeqCst) || abort_flag.load(Ordering::SeqCst) {
            return PollRace::Cancelled;
        }
        tokio::select! {
            biased;
            res = &mut fut => return PollRace::Ready(res),
            _ = &mut sleep => return PollRace::TimedOut,
            _ = tick.tick() => {}
        }
    }
}

pub fn answer_tokens_for_role(role: &str) -> usize {
    match role {
        "surface" => 400,
        "deep" => 1500,
        "reflection" => 3000,
        "memory_write" => 6000,
        _ => 1024,
    }
}

pub fn first_line(text: &str, limit: usize) -> String {
    for line in text.lines() {
        let collapsed: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !collapsed.is_empty() {
            if collapsed.chars().count() <= limit {
                return collapsed;
            }
            let cut: String = collapsed.chars().take(limit.saturating_sub(1)).collect();
            return format!("{}…", cut.trim_end());
        }
    }
    String::new()
}

pub fn ledger_name(name: &str) -> String {
    if name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b':'))
        && !name.is_empty()
        && name.len() <= 160
    {
        return name.to_string();
    }
    let clean: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(40)
        .collect();
    if clean.is_empty() {
        "local-model".into()
    } else {
        clean
    }
}

// ---------------- OpenAI-compatible SSRF guard + ThinkFilter ---------------- //

pub fn compat_base_url(raw: Option<&str>) -> Result<String, String> {
    let trimmed = raw.unwrap_or("").trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(COMPAT_DEFAULT_URL.into());
    }
    let stripped = trimmed
        .strip_suffix("/chat/completions")
        .or_else(|| trimmed.strip_suffix("/models"))
        .unwrap_or(trimmed);
    let url = Url::parse(stripped).map_err(|_| {
        "The server address must look like http://127.0.0.1:1234/v1 or https://host/v1, with no credentials"
            .to_string()
    })?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.host_str().is_none()
    {
        return Err(
            "The server address must look like http://127.0.0.1:1234/v1 or https://host/v1, with no credentials"
                .into(),
        );
    }
    if url.path().is_empty() || url.path() == "/" {
        Ok(format!("{stripped}/v1"))
    } else {
        Ok(stripped.to_string())
    }
}

fn ip_is_local_or_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified()
        }
        IpAddr::V6(v6) => {
            if let Some(m) = v6.to_ipv4_mapped() {
                m.is_loopback() || m.is_private() || m.is_link_local()
            } else {
                v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
            }
        }
    }
}

pub fn check_local_address_if_http(base_url: &str) -> Result<bool, String> {
    let url = Url::parse(base_url).map_err(|_| "Invalid server URL".to_string())?;
    if url.scheme() == "https" {
        return Ok(false);
    }
    let host = url
        .host_str()
        .ok_or_else(|| "Missing host".to_string())?
        .trim_matches(|c| c == '[' || c == ']');
    if host.eq_ignore_ascii_case("localhost") {
        return Ok(true);
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if ip_is_local_or_private(ip) {
            return Ok(true);
        }
        return Err(
            "plain http is for local servers only: use https for a server outside your own network"
                .into(),
        );
    }
    let port = url.port_or_known_default().unwrap_or(80);
    let Ok(addrs) = (host, port).to_socket_addrs() else {
        return Err("plain http is for local servers only: could not resolve host locally".into());
    };
    let mut any = false;
    for a in addrs {
        any = true;
        if !ip_is_local_or_private(a.ip()) {
            return Err("plain http is for local servers only: use https for a server outside your own network".into());
        }
    }
    if !any {
        return Err("plain http is for local servers only".into());
    }
    Ok(true)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ThinkState {
    Start,
    Thinking,
    Held,
    Trim,
    Body,
}

#[derive(Debug, Clone)]
pub struct ThinkFilter {
    starts: Vec<&'static str>,
    state: ThinkState,
    buffer: String,
}

impl ThinkFilter {
    pub fn new(role: &str) -> Self {
        let starts = match role {
            "surface" => vec!["status"],
            "deep" => vec!["[", "我说", "我接着说", "我心想"],
            _ => Vec::new(),
        };
        Self {
            starts,
            state: ThinkState::Start,
            buffer: String::new(),
        }
    }

    pub fn feed(&mut self, text: &str, is_final: bool) -> String {
        match self.state {
            ThinkState::Body => return text.to_string(),
            ThinkState::Trim => {
                let t = text.trim_start();
                if !t.is_empty() {
                    self.state = ThinkState::Body;
                }
                return t.to_string();
            }
            _ => {}
        }
        self.buffer.push_str(text);
        let mut out = self.advance();
        if is_final && matches!(self.state, ThinkState::Start | ThinkState::Held) {
            out = std::mem::take(&mut self.buffer).trim_start().to_string();
            self.state = ThinkState::Body;
        }
        out
    }

    fn advance(&mut self) -> String {
        let open_tags = ["<think>", "<thinking>", "<reasoning>"];
        if self.state == ThinkState::Start {
            let head = self.buffer.trim_start();
            let low = head.to_lowercase();
            if head.is_empty() {
                return String::new();
            }
            if let Some(tag) = open_tags.iter().find(|t| low.starts_with(*t)) {
                self.buffer = head[tag.len()..].to_string();
                self.state = ThinkState::Thinking;
            } else if self.starts.iter().any(|s| low.starts_with(s)) {
                self.state = ThinkState::Body;
                let out = head.to_string();
                self.buffer.clear();
                return out;
            } else if open_tags
                .iter()
                .chain(self.starts.iter())
                .any(|t| t.starts_with(&low))
            {
                return String::new();
            } else {
                self.state = ThinkState::Held;
            }
        }
        let close_re = Regex::new(r"(?i)</(?:think|thinking|reasoning)>").ok();
        if let Some(re) = close_re
            && let Some(m) = re.find(&self.buffer)
        {
            let rest = self.buffer[m.end()..].trim_start().to_string();
            self.buffer.clear();
            self.state = if rest.is_empty() {
                ThinkState::Trim
            } else {
                ThinkState::Body
            };
            return rest;
        }
        String::new()
    }
}

pub fn ollama_base_url(raw: Option<&str>) -> Result<String, String> {
    let u = raw.unwrap_or("").trim().trim_end_matches('/');
    if u.is_empty() {
        return Ok(OLLAMA_DEFAULT_URL.into());
    }
    let re = Regex::new(r"^https?://[A-Za-z0-9._\-\[\]]+(?::\d{1,5})?$").ok();
    if re.is_some_and(|r| r.is_match(u)) {
        Ok(u.to_string())
    } else {
        Err("The Ollama address must look like http://127.0.0.1:11434".into())
    }
}

// ---------------- Role & Config Types ---------------- //

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OllamaModelRow {
    pub name: String,
    #[serde(default)]
    pub family: String,
    #[serde(default)]
    pub parameter_size: String,
    #[serde(default)]
    pub quantization: String,
    pub size_gb: Option<f64>,
    pub context_length: Option<usize>,
    #[serde(default)]
    pub thinking: bool,
    #[serde(default)]
    pub vision: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OllamaConfig {
    pub base_url: String,
    pub num_ctx: usize,
    pub keep_alive: String,
    pub models: Vec<OllamaModelRow>,
    pub detected_at: Option<String>,
    pub version: Option<String>,
}

impl Default for OllamaConfig {
    fn default() -> Self {
        Self {
            base_url: OLLAMA_DEFAULT_URL.into(),
            num_ctx: DEFAULT_NUM_CTX,
            keep_alive: KEEP_ALIVE.into(),
            models: Vec::new(),
            detected_at: None,
            version: None,
        }
    }
}

pub fn load_ollama_config(root: &Path) -> OllamaConfig {
    let p = root.join("config").join("ollama.json");
    let Ok(val) = read_json::<Value>(&p) else {
        return OllamaConfig::default();
    };
    let base = ollama_base_url(val.get("base_url").and_then(Value::as_str))
        .unwrap_or_else(|_| OLLAMA_DEFAULT_URL.into());
    let num_ctx = val
        .get("num_ctx")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .filter(|&n| n >= MIN_NUM_CTX)
        .unwrap_or(DEFAULT_NUM_CTX);
    let models = val
        .get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|r| serde_json::from_value::<OllamaModelRow>(r.clone()).ok())
                .filter(|m| !m.name.trim().is_empty())
                .collect()
        })
        .unwrap_or_default();
    OllamaConfig {
        base_url: base,
        num_ctx,
        keep_alive: val
            .get("keep_alive")
            .and_then(Value::as_str)
            .unwrap_or(KEEP_ALIVE)
            .to_string(),
        models,
        detected_at: val
            .get("detected_at")
            .and_then(Value::as_str)
            .map(str::to_string),
        version: val
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompatConfig {
    pub base_url: String,
    pub key_base_url: Option<String>,
    pub models: Vec<Value>,
    pub detected_at: Option<String>,
}

impl Default for CompatConfig {
    fn default() -> Self {
        Self {
            base_url: COMPAT_DEFAULT_URL.into(),
            key_base_url: None,
            models: Vec::new(),
            detected_at: None,
        }
    }
}

pub fn load_compat_config(root: &Path) -> CompatConfig {
    let p = root.join("config").join("openai_compat.json");
    let Ok(val) = read_json::<Value>(&p) else {
        return CompatConfig::default();
    };
    let base = compat_base_url(val.get("base_url").and_then(Value::as_str))
        .unwrap_or_else(|_| COMPAT_DEFAULT_URL.into());
    CompatConfig {
        base_url: base,
        key_base_url: val
            .get("key_base_url")
            .and_then(Value::as_str)
            .map(str::to_string),
        models: val
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        detected_at: val
            .get("detected_at")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenRouterFreeModel {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub context_length: usize,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub reasoning: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenRouterFreeConfig {
    pub models: Vec<OpenRouterFreeModel>,
    pub detected_at: Option<String>,
}

pub fn default_openrouter_free_models() -> Vec<OpenRouterFreeModel> {
    vec![
        OpenRouterFreeModel {
            id: "google/gemma-4-31b-it:free".into(),
            name: "Google Gemma 4 31B (free · chat + vision)".into(),
            description: "OpenRouter $0/M · 30.7B dense multimodal (262K ctx). Strong Deep / Reflection / Vision.".into(),
            context_length: 262_144,
            vision: true,
            reasoning: false,
        },
        OpenRouterFreeModel {
            id: "google/gemma-4-26b-a4b-it:free".into(),
            name: "Google Gemma 4 26B A4B MoE (free · fast)".into(),
            description: "OpenRouter $0/M · 25.2B MoE (3.8B active, 262K ctx). Fast Surface / Deep / Vision.".into(),
            context_length: 262_144,
            vision: true,
            reasoning: false,
        },
        OpenRouterFreeModel {
            id: "nvidia/nemotron-3.5-super-vl:free".into(),
            name: "NVIDIA Nemotron 3.5 Super VL (free · vision)".into(),
            description: "OpenRouter $0/M · 12B active / 120B MoE multimodal (1M ctx). Great for Vision + Deep.".into(),
            context_length: 1_000_000,
            vision: true,
            reasoning: false,
        },
        OpenRouterFreeModel {
            id: "z-ai/glm-5.3:free".into(),
            name: "Z.AI GLM 5.3 (free · 1M ctx)".into(),
            description: "OpenRouter $0/M · Strong structured writer & dialogue model (1M ctx).".into(),
            context_length: 1_048_576,
            vision: false,
            reasoning: false,
        },
        OpenRouterFreeModel {
            id: "nvidia/nemotron-3-ultra-550b-a55b:free".into(),
            name: "NVIDIA Nemotron 3 Ultra 550B A55B (free · reasoning)".into(),
            description: "OpenRouter $0/M · 55B active / 550B MoE (1M ctx). Best for deep reasoning / reflection.".into(),
            context_length: 1_000_000,
            vision: false,
            reasoning: true,
        },
        OpenRouterFreeModel {
            id: "nvidia/nemotron-3.5-lightning:free".into(),
            name: "NVIDIA Nemotron 3.5 Lightning (free · 3B active)".into(),
            description: "OpenRouter $0/M · High-throughput 3B active MoE (1M ctx). Fast Surface / Memory.".into(),
            context_length: 1_000_000,
            vision: false,
            reasoning: false,
        },
        OpenRouterFreeModel {
            id: "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free".into(),
            name: "NVIDIA Nemotron 3 Nano Omni 30B (free · multimodal)".into(),
            description: "OpenRouter $0/M · 30B A3B multimodal omni model (256K ctx).".into(),
            context_length: 256_000,
            vision: true,
            reasoning: true,
        },
        OpenRouterFreeModel {
            id: "recursive/flint-v1.1:free".into(),
            name: "Recursive Flint 1.1 (free · coding)".into(),
            description: "OpenRouter $0/M · 39.8B MoE tuned for coding & agent tasks (262K ctx).".into(),
            context_length: 262_144,
            vision: false,
            reasoning: false,
        },
        OpenRouterFreeModel {
            id: "openrouter/free".into(),
            name: "OpenRouter Free Auto-Router".into(),
            description: "OpenRouter $0/M · Automatically routes to any currently available :free model.".into(),
            context_length: 200_000,
            vision: true,
            reasoning: false,
        },
    ]
}

pub fn load_openrouter_free_config(root: &Path) -> OpenRouterFreeConfig {
    let p = root.join("config").join("openrouter_free.json");
    if let Ok(cfg) = read_json::<OpenRouterFreeConfig>(&p)
        && !cfg.models.is_empty()
    {
        return cfg;
    }
    OpenRouterFreeConfig {
        models: default_openrouter_free_models(),
        detected_at: None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleOption {
    pub key: String,
    pub name: String,
    pub description: String,
    pub transport: String,
    pub model_id: String,
    pub api_model: String,
    pub provider_tag: String,
    pub base_url: String,
    pub max_tokens: usize,
    pub num_ctx: usize,
    pub keep_alive: String,
    pub reasoning_enabled: bool,
    pub mandatory_reasoning: bool,
    pub think_supported: bool,
    pub reasoning: Option<Value>,
    pub routing: Option<Value>,
    pub structured_outputs_advertised: bool,
    pub json_mode: Option<String>,
    pub disabled: bool,
    pub disabled_reason: Option<String>,
    pub canonical_slug: Option<String>,
    pub max_price: Value,
    pub reservation_input_rate: f64,
    pub role: String,
}

#[derive(Debug, Clone)]
pub struct CallReceipt {
    pub ledger_id: String,
    pub turn_id: String,
    pub phase: String,
    pub status: String,
    pub transport: String,
    pub requested_model: String,
    pub actual_model: Option<String>,
    pub actual_provider: Option<String>,
    pub requested_provider_tag: String,
    pub request_id: Option<String>,
    pub started_at: String,
    pub started_ms: i64,
    pub first_token_ms: Option<i64>,
    pub last_token_ms: Option<i64>,
    pub raw_usage: Option<Value>,
    pub cost_usd: Option<f64>,
    pub error_type: Option<String>,
}

pub type ReceiptSink = Arc<dyn Fn(CallReceipt) + Send + Sync>;

pub struct ChatRequest<'a> {
    pub http: &'a Client,
    pub opt: &'a RoleOption,
    pub messages: Vec<Value>,
    pub phase: &'a str,
    pub turn_id: &'a str,
    pub stream: bool,
    pub json_mode: bool,
    pub timeout: Duration,
    pub cancel: Arc<AtomicBool>,
    pub chunk_tx: Option<mpsc::UnboundedSender<String>>,
}

type CompatProbeEntry = (Instant, String, bool, Option<String>);

pub struct RoleManager {
    pub root: PathBuf,
    pub path: PathBuf,
    pub document: RwLock<Value>,
    pub selections: RwLock<BTreeMap<String, String>>,
    pub options: RwLock<BTreeMap<String, BTreeMap<String, RoleOption>>>,
    pub disabled_providers: RwLock<BTreeMap<String, String>>,
    pub ollama: RwLock<OllamaConfig>,
    pub compat: RwLock<CompatConfig>,
    pub openrouter_free: RwLock<OpenRouterFreeConfig>,
    pub catalog: BTreeMap<String, Value>,
    pub alibaba_catalog: Option<Value>,
    pub switch_lock: Mutex<()>,
    pub meter: Arc<UsageMeter>,
    pub receipts_sink: RwLock<Option<ReceiptSink>>,
    pub openrouter_key_override: RwLock<Option<String>>,
    compat_probe_cache: Mutex<Option<CompatProbeEntry>>,
    active_abort: Mutex<BTreeMap<String, Arc<AtomicBool>>>,
    abort_seq: AtomicU64,
}

impl RoleManager {
    pub fn load(root: &Path, meter: Arc<UsageMeter>) -> Result<Arc<Self>, String> {
        let path = root.join("config").join("llm_roles.json");
        let doc: Value = read_json(&path)?;
        let or_path = root.join("config").join("openrouter_models.json");
        let mut catalog = BTreeMap::new();
        if or_path.is_file()
            && let Ok(v) = read_json::<Value>(&or_path)
            && let Some(cands) = v.get("candidates").and_then(Value::as_array)
        {
            for c in cands {
                if let Some(id) = c.get("model_id").and_then(Value::as_str) {
                    catalog.insert(id.to_string(), c.clone());
                }
            }
        }
        let alibaba_path = root.join("config").join("alibaba_models.json");
        let alibaba_catalog = if alibaba_path.is_file() {
            read_json(&alibaba_path).ok()
        } else {
            None
        };
        let mut disabled_map = BTreeMap::new();
        if let Some(dp) = doc.get("disabled_providers").and_then(Value::as_object) {
            for (k, v) in dp {
                disabled_map.insert(
                    k.to_lowercase(),
                    v.as_str().unwrap_or("Disabled").to_string(),
                );
            }
        }
        let ollama = load_ollama_config(root);
        let compat = load_compat_config(root);
        let openrouter_free = load_openrouter_free_config(root);
        let mgr = Arc::new(Self {
            root: root.to_path_buf(),
            path,
            document: RwLock::new(doc),
            selections: RwLock::new(BTreeMap::new()),
            options: RwLock::new(BTreeMap::new()),
            disabled_providers: RwLock::new(disabled_map),
            ollama: RwLock::new(ollama),
            compat: RwLock::new(compat),
            openrouter_free: RwLock::new(openrouter_free),
            catalog,
            alibaba_catalog,
            switch_lock: Mutex::new(()),
            meter,
            receipts_sink: RwLock::new(None),
            openrouter_key_override: RwLock::new(None),
            compat_probe_cache: Mutex::new(None),
            active_abort: Mutex::new(BTreeMap::new()),
            abort_seq: AtomicU64::new(1),
        });
        mgr.rebuild_options()?;
        Ok(mgr)
    }

    pub fn compat_api_key(&self) -> Option<String> {
        std::env::var("OPENAI_COMPAT_API_KEY")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                read_env_var(
                    &self.root.join("brain").join(".env"),
                    "OPENAI_COMPAT_API_KEY",
                )
            })
    }

    pub fn set_receipt_sink(&self, sink: ReceiptSink) {
        if let Ok(mut g) = self.receipts_sink.write() {
            *g = Some(sink);
        }
    }

    pub fn rebuild_options(&self) -> Result<(), String> {
        let doc = self
            .document
            .read()
            .map_err(|_| "doc lock".to_string())?
            .clone();
        let disabled_prov = self
            .disabled_providers
            .read()
            .map_err(|_| "disabled lock".to_string())?
            .clone();
        let ollama = self
            .ollama
            .read()
            .map_err(|_| "ollama lock".to_string())?
            .clone();
        let compat = self
            .compat
            .read()
            .map_err(|_| "compat lock".to_string())?
            .clone();
        let or_free = self
            .openrouter_free
            .read()
            .map_err(|_| "openrouter_free lock".to_string())?
            .clone();

        let mut opts_map: BTreeMap<String, BTreeMap<String, RoleOption>> = BTreeMap::new();
        for &role in ROLES {
            let mut role_opts = BTreeMap::new();
            if let Some(rows) = doc
                .pointer(&format!("/options/{role}"))
                .and_then(Value::as_array)
            {
                for row in rows {
                    if let Some(opt) = self.parse_static_option(role, row, &disabled_prov) {
                        self.register_price(&opt);
                        role_opts.insert(opt.key.clone(), opt);
                    }
                }
            }
            for om in &ollama.models {
                let key = format!("{role}:ollama:{}", om.name);
                if role_opts.contains_key(&key) {
                    continue;
                }
                let reasoning = om.thinking && role == "reflection";
                let num_ctx = om
                    .context_length
                    .map(|c| ollama.num_ctx.min(c).max(MIN_NUM_CTX))
                    .unwrap_or(ollama.num_ctx);
                let opt = RoleOption {
                    key: key.clone(),
                    name: format!("{} (Ollama · local)", om.name),
                    description: format!("Local Ollama model {} ({} ctx).", om.name, num_ctx),
                    transport: "ollama".into(),
                    model_id: om.name.clone(),
                    api_model: om.name.clone(),
                    provider_tag: "ollama".into(),
                    base_url: ollama.base_url.clone(),
                    max_tokens: answer_tokens_for_role(role),
                    num_ctx,
                    keep_alive: ollama.keep_alive.clone(),
                    reasoning_enabled: reasoning,
                    mandatory_reasoning: false,
                    think_supported: om.thinking,
                    reasoning: None,
                    routing: None,
                    structured_outputs_advertised: false,
                    json_mode: Some("json_object".into()),
                    disabled: false,
                    disabled_reason: None,
                    canonical_slug: Some(om.name.clone()),
                    max_price: json!({"prompt": 0.0, "completion": 0.0, "request": 0.0}),
                    reservation_input_rate: 0.0,
                    role: role.into(),
                };
                self.register_price(&opt);
                role_opts.insert(key, opt);
            }
            for cm in &compat.models {
                let Some(name) = cm.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let key = format!("{role}:compat:{name}");
                if role_opts.contains_key(&key) {
                    continue;
                }
                let base = cm
                    .get("base_url")
                    .and_then(Value::as_str)
                    .unwrap_or(&compat.base_url)
                    .to_string();
                let served = cm
                    .get("served_name")
                    .and_then(Value::as_str)
                    .unwrap_or(name)
                    .to_string();
                let opt = RoleOption {
                    key: key.clone(),
                    name: format!("{name} (OpenAI-compatible)"),
                    description: format!("OpenAI-compatible server at {base}."),
                    transport: "openai_compat".into(),
                    model_id: name.to_string(),
                    api_model: served,
                    provider_tag: "openai_compat".into(),
                    base_url: base,
                    max_tokens: answer_tokens_for_role(role),
                    num_ctx: DEFAULT_NUM_CTX,
                    keep_alive: KEEP_ALIVE.into(),
                    reasoning_enabled: false,
                    mandatory_reasoning: false,
                    think_supported: false,
                    reasoning: None,
                    routing: None,
                    structured_outputs_advertised: false,
                    json_mode: None,
                    disabled: false,
                    disabled_reason: None,
                    canonical_slug: Some(name.to_string()),
                    max_price: json!({"prompt": 0.0, "completion": 0.0, "request": 0.0}),
                    reservation_input_rate: 0.0,
                    role: role.into(),
                };
                self.register_price(&opt);
                role_opts.insert(key, opt);
            }
            for fm in &or_free.models {
                let key = format!("{role}:openrouter:{}", fm.id);
                if role_opts.contains_key(&key) {
                    continue;
                }
                let reasoning = fm.reasoning && matches!(role, "deep" | "reflection");
                let opt = RoleOption {
                    key: key.clone(),
                    name: if fm.name.contains("(free") {
                        fm.name.clone()
                    } else {
                        format!("{} (OpenRouter :free)", fm.name)
                    },
                    description: if fm.description.is_empty() {
                        format!("OpenRouter $0/M free tier ({}).", fm.id)
                    } else {
                        fm.description.clone()
                    },
                    transport: "openrouter".into(),
                    model_id: fm.id.clone(),
                    api_model: fm.id.clone(),
                    provider_tag: "openrouter".into(),
                    base_url: OPENROUTER_CHAT_URL.into(),
                    max_tokens: answer_tokens_for_role(role),
                    num_ctx: fm.context_length.clamp(MIN_NUM_CTX, DEFAULT_NUM_CTX),
                    keep_alive: KEEP_ALIVE.into(),
                    reasoning_enabled: reasoning,
                    mandatory_reasoning: false,
                    think_supported: fm.reasoning,
                    reasoning: if !reasoning {
                        Some(json!({"enabled": false, "exclude": true}))
                    } else {
                        Some(json!({"effort": "low", "exclude": true}))
                    },
                    routing: None,
                    structured_outputs_advertised: false,
                    json_mode: if role == "memory_write" {
                        Some("json_object".into())
                    } else {
                        None
                    },
                    disabled: false,
                    disabled_reason: None,
                    canonical_slug: Some(fm.id.clone()),
                    max_price: json!({"prompt": 0.0, "completion": 0.0, "request": 0.0}),
                    reservation_input_rate: 0.0,
                    role: role.into(),
                };
                self.register_price(&opt);
                role_opts.insert(key, opt);
            }
            opts_map.insert(role.into(), role_opts);
        }

        let mut next_sel = BTreeMap::new();
        let saved_sel = doc.get("selections").and_then(Value::as_object);
        for &role in ROLES {
            let role_map = &opts_map[role];
            let wanted = saved_sel
                .and_then(|m| m.get(role))
                .and_then(Value::as_str)
                .map(str::to_string);
            let valid = wanted
                .as_ref()
                .and_then(|k| role_map.get(k))
                .filter(|o| !o.disabled)
                .map(|o| o.key.clone());
            let picked = valid.unwrap_or_else(|| {
                role_map
                    .values()
                    .find(|o| !o.disabled)
                    .map(|o| o.key.clone())
                    .unwrap_or_default()
            });
            next_sel.insert(role.into(), picked);
        }

        if let Ok(mut g) = self.options.write() {
            *g = opts_map;
        }
        if let Ok(mut g) = self.selections.write() {
            *g = next_sel;
        }
        Ok(())
    }

    fn parse_static_option(
        &self,
        role: &str,
        row: &Value,
        disabled_prov: &BTreeMap<String, String>,
    ) -> Option<RoleOption> {
        let key = row.get("key")?.as_str()?.to_string();
        let name = row
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&key)
            .to_string();
        let description = row
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut disabled = row
            .get("disabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut disabled_reason = row
            .get("disabled_reason")
            .and_then(Value::as_str)
            .map(str::to_string);

        if let Some(nk) = row.get("native_key").and_then(Value::as_str) {
            let np = if nk.contains("claude") {
                "anthropic"
            } else {
                "xai"
            };
            if let Some(r) = disabled_prov.get(np) {
                disabled = true;
                disabled_reason = disabled_reason.or_else(|| Some(r.clone()));
            }
            return Some(RoleOption {
                key,
                name,
                description,
                transport: "native".into(),
                model_id: nk.into(),
                api_model: nk.into(),
                provider_tag: "native".into(),
                base_url: String::new(),
                max_tokens: 1024,
                num_ctx: DEFAULT_NUM_CTX,
                keep_alive: KEEP_ALIVE.into(),
                reasoning_enabled: false,
                mandatory_reasoning: false,
                think_supported: false,
                reasoning: None,
                routing: None,
                structured_outputs_advertised: false,
                json_mode: None,
                disabled,
                disabled_reason,
                canonical_slug: None,
                max_price: json!({"prompt": 0.0, "completion": 0.0}),
                reservation_input_rate: 0.0,
                role: role.into(),
            });
        }

        let transport = row
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("openrouter")
            .to_string();
        let model_id = row
            .get("model_id")
            .and_then(Value::as_str)
            .unwrap_or(&key)
            .to_string();
        let cat = self.catalog.get(&model_id);
        let provider_tag = cat
            .and_then(|c| c.get("provider_tag"))
            .and_then(Value::as_str)
            .unwrap_or(&transport)
            .to_string();
        let slug = cat
            .and_then(|c| c.get("canonical_slug"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let structured = cat
            .and_then(|c| c.get("structured_outputs_advertised"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let usd = cat.and_then(|c| c.get("usd_per_million_tokens"));
        let p_rate = usd
            .and_then(|u| u.get("prompt"))
            .and_then(Value::as_f64)
            .unwrap_or(1.0);
        let c_rate = usd
            .and_then(|u| u.get("completion"))
            .and_then(Value::as_f64)
            .unwrap_or(2.0);
        let r_en = row
            .get("reasoning_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(matches!(role, "deep" | "reflection"));
        let max_tokens = row
            .get("max_tokens")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or_else(|| if role == "surface" { 1024 } else { 4096 });
        let base_url = if transport == "alibaba" {
            std::env::var("DASHSCOPE_BASE_URL").unwrap_or_else(|_| {
                self.alibaba_catalog
                    .as_ref()
                    .and_then(|a| a.pointer("/endpoint/base_url"))
                    .and_then(Value::as_str)
                    .unwrap_or("https://dashscope-intl.aliyuncs.com/compatible-mode/v1")
                    .to_string()
            })
        } else {
            OPENROUTER_CHAT_URL.into()
        };
        let reasoning_json = if transport == "openrouter" {
            Some(if !r_en {
                json!({"enabled": false, "exclude": true})
            } else {
                json!({"effort": "low", "exclude": true})
            })
        } else {
            None
        };
        let routing_json = if transport == "openrouter" {
            Some(json!({
                "only": [provider_tag],
                "order": [provider_tag],
                "allow_fallbacks": false,
                "max_price": {"prompt": p_rate, "completion": c_rate, "request": 0.0}
            }))
        } else {
            None
        };
        Some(RoleOption {
            key,
            name,
            description,
            transport,
            model_id: model_id.clone(),
            api_model: model_id,
            provider_tag,
            base_url,
            max_tokens,
            num_ctx: DEFAULT_NUM_CTX,
            keep_alive: KEEP_ALIVE.into(),
            reasoning_enabled: r_en,
            mandatory_reasoning: false,
            think_supported: r_en,
            reasoning: reasoning_json,
            routing: routing_json,
            structured_outputs_advertised: structured,
            json_mode: if role == "memory_write" {
                Some("json_object".into())
            } else {
                None
            },
            disabled,
            disabled_reason,
            canonical_slug: slug,
            max_price: json!({"prompt": p_rate, "completion": c_rate, "request": 0.0}),
            reservation_input_rate: p_rate,
            role: role.into(),
        })
    }

    fn register_price(&self, opt: &RoleOption) {
        let model_key = if opt.transport == "openai_compat" {
            ledger_name(&opt.model_id)
        } else {
            opt.model_id.clone()
        };
        let full = format!("{}:{model_key}", opt.transport);
        let rates = match opt.transport.as_str() {
            "ollama" | "openai_compat" => json!({"input": 0.0, "output": 0.0, "cache_read": 0.0}),
            _ => json!({
                "input": opt.reservation_input_rate,
                "output": opt.max_price.get("completion").and_then(Value::as_f64).unwrap_or(2.0),
                "cache_read": opt.reservation_input_rate,
            }),
        };
        self.meter.set_model_price(&full, rates);
    }

    pub fn selected(&self, role: &str) -> Result<RoleOption, String> {
        let sel = self
            .selections
            .read()
            .map_err(|_| "selections lock".to_string())?;
        let key = sel
            .get(role)
            .ok_or_else(|| format!("No model selected for role {role}"))?;
        let opts = self
            .options
            .read()
            .map_err(|_| "options lock".to_string())?;
        opts.get(role)
            .and_then(|m| m.get(key))
            .cloned()
            .ok_or_else(|| format!("Option {key} missing for role {role}"))
    }

    pub fn option_by_key(&self, role: &str, key: &str) -> Option<RoleOption> {
        let opts = self.options.read().ok()?;
        let opt = opts.get(role)?.get(key)?.clone();
        (!opt.disabled).then_some(opt)
    }

    pub fn set_selections(&self, next: BTreeMap<String, String>) -> Result<Value, String> {
        if next.len() != ROLES.len() || ROLES.iter().any(|r| !next.contains_key(*r)) {
            return Err("Select all four model roles".into());
        }
        {
            let opts = self.options.read().map_err(|_| "opts lock".to_string())?;
            for (role, key) in &next {
                let Some(opt) = opts.get(role.as_str()).and_then(|m| m.get(key)) else {
                    return Err("Select only the tested model options shown for each role".into());
                };
                if opt.disabled {
                    return Err(format!(
                        "{} is disabled: {}",
                        opt.name,
                        opt.disabled_reason.as_deref().unwrap_or("disabled")
                    ));
                }
            }
        }
        let mut doc = self
            .document
            .read()
            .map_err(|_| "doc lock".to_string())?
            .clone();
        if let Some(obj) = doc.as_object_mut() {
            obj.insert("selections".into(), json!(next));
        }
        atomic_write_json(&self.path, &doc)?;
        if let Ok(mut g) = self.document.write() {
            *g = doc;
        }
        if let Ok(mut g) = self.selections.write() {
            *g = next;
        }
        Ok(self.get_view())
    }

    pub fn apply_preset(
        &self,
        preset_name: Option<&str>,
        provider: Option<&str>,
    ) -> Result<Value, String> {
        let doc = self
            .document
            .read()
            .map_err(|_| "doc lock".to_string())?
            .clone();
        let presets = doc
            .get("presets")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let picked = presets.into_iter().find(|p| {
            let Some(obj) = p.as_object() else {
                return false;
            };
            if let Some(name) = preset_name {
                obj.get("name").and_then(Value::as_str) == Some(name)
            } else if let Some(prov) = provider {
                obj.get("provider").and_then(Value::as_str) == Some(prov)
            } else {
                false
            }
        });
        let Some(preset) = picked else {
            return Err("No validated preset matched request".into());
        };
        let sel: BTreeMap<String, String> = serde_json::from_value(preset["selections"].clone())
            .map_err(|e| format!("invalid preset selections: {e}"))?;
        let mut res = self.set_selections(sel)?;
        if let Some(obj) = res.as_object_mut() {
            obj.insert("applied_preset".into(), preset["name"].clone());
        }
        Ok(res)
    }

    pub fn is_small_local_ollama(&self, opt: &RoleOption) -> bool {
        if opt.transport != "ollama" {
            return false;
        }
        if let Ok(cfg) = self.ollama.read()
            && let Some(row) = cfg.models.iter().find(|m| m.name == opt.api_model)
        {
            if let Some(gb) = row.size_gb
                && gb <= 12.0
            {
                return true;
            }
            if !row.parameter_size.trim().is_empty()
                && let Some(b) = parse_param_billions(&row.parameter_size)
            {
                return b < 20.0;
            }
        }
        parse_param_billions(&opt.api_model).is_some_and(|b| b < 20.0)
    }

    pub fn uses_compact_prompt(&self, opt: &RoleOption) -> bool {
        self.is_small_local_ollama(opt) || is_groq_compat(opt)
    }

    pub fn transport_of(&self) -> String {
        let Ok(sel) = self.selections.read() else {
            return "mixed".into();
        };
        let Ok(opts) = self.options.read() else {
            return "mixed".into();
        };
        let mut kinds = BTreeSet::new();
        for &r in ROLES {
            if let Some(k) = sel.get(r)
                && let Some(opt) = opts.get(r).and_then(|m| m.get(k))
            {
                kinds.insert(opt.transport.as_str());
            }
        }
        if kinds.len() == 1 {
            kinds.into_iter().next().unwrap_or("mixed").to_string()
        } else {
            "mixed".into()
        }
    }

    pub fn get_view(&self) -> Value {
        let sel = self
            .selections
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        let ollama = self
            .ollama
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        let or_free = self
            .openrouter_free
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_else(|| OpenRouterFreeConfig {
                models: default_openrouter_free_models(),
                detected_at: None,
            });
        let disabled = self
            .disabled_providers
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        let presets = self
            .document
            .read()
            .ok()
            .and_then(|d| d.get("presets").cloned())
            .unwrap_or_else(|| json!([]));
        let mut options_out = serde_json::Map::new();
        if let Ok(opts) = self.options.read() {
            for &r in ROLES {
                let mut rows = Vec::new();
                if let Some(m) = opts.get(r) {
                    for opt in m.values() {
                        rows.push(json!({
                            "key": opt.key,
                            "name": opt.name,
                            "description": opt.description,
                            "transport": opt.transport,
                            "model": opt.model_id,
                            "provider": opt.provider_tag,
                            "max_tokens": opt.max_tokens,
                            "reasoning": opt.reasoning,
                            "disabled": opt.disabled,
                            "disabled_reason": opt.disabled_reason,
                        }));
                    }
                }
                options_out.insert(r.into(), Value::Array(rows));
            }
        }
        json!({
            "ok": true,
            "selections": sel,
            "options": options_out,
            "presets": presets,
            "transport": self.transport_of(),
            "selection_fallback": {},
            "disabled_providers": disabled,
            "ollama": {
                "base_url": ollama.base_url,
                "num_ctx": ollama.num_ctx,
                "detected_at": ollama.detected_at,
                "version": ollama.version,
                "models": ollama.models.iter().map(|m| &m.name).collect::<Vec<_>>(),
            },
            "openrouter_free": or_free.models,
            "embedding": "local bge-m3-d768",
        })
    }

    pub fn abort_all_streams(&self) -> usize {
        let mut n = 0usize;
        if let Ok(g) = self.active_abort.lock() {
            for flag in g.values() {
                if !flag.swap(true, Ordering::SeqCst) {
                    n += 1;
                }
            }
        }
        n
    }

    fn register_abort(&self) -> (String, Arc<AtomicBool>) {
        let seq = self.abort_seq.fetch_add(1, Ordering::SeqCst);
        let key = format!("s{seq}");
        let flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut g) = self.active_abort.lock() {
            g.insert(key.clone(), Arc::clone(&flag));
        }
        (key, flag)
    }

    fn unregister_abort(&self, key: &str) {
        if let Ok(mut g) = self.active_abort.lock() {
            g.remove(key);
        }
    }

    pub fn set_openrouter_key(&self, key: Option<String>) {
        if let Ok(mut g) = self.openrouter_key_override.write() {
            *g = key;
        }
    }

    pub fn resolve_openrouter_key(&self) -> Option<String> {
        if let Ok(g) = self.openrouter_key_override.read()
            && let Some(ref k) = *g
            && !k.is_empty()
            && !k.ends_with("your-key-here")
        {
            return Some(k.clone());
        }
        std::env::var("OPENROUTER_API_KEY")
            .ok()
            .filter(|s| !s.is_empty() && !s.ends_with("your-key-here"))
            .or_else(|| {
                read_env_var(&self.root.join("brain").join(".env"), "OPENROUTER_API_KEY")
                    .filter(|s| !s.ends_with("your-key-here"))
            })
    }

    pub async fn complete(&self, req: ChatRequest<'_>) -> Result<(String, CallReceipt), String> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let receipt = self
            .execute_chat_with_fallback(ChatRequest {
                stream: false,
                chunk_tx: Some(tx),
                ..req
            })
            .await?;
        let mut full = String::new();
        while let Some(chunk) = rx.recv().await {
            full.push_str(&chunk);
        }
        Ok((full, receipt))
    }

    pub fn fallback_candidates(&self, role: &str, failed: &RoleOption) -> Vec<RoleOption> {
        let Some(opts) = self.options.read().ok() else {
            return Vec::new();
        };
        let Some(role_map) = opts.get(role) else {
            return Vec::new();
        };
        let mut out: Vec<RoleOption> = Vec::new();

        // 1. Reachable OpenAI-compatible (e.g. Groq / Google Gemini OpenAI) excluding the failed model and non-JSON `allam` when needed.
        let compat_reachable = self.compat.read().ok().is_some_and(|c| {
            !c.base_url.trim().is_empty()
                && (self.compat_api_key().is_some()
                    || c.base_url.contains("127.0.0.1")
                    || c.base_url.contains("localhost"))
        });
        if compat_reachable {
            let mut compat_cands: Vec<&RoleOption> = role_map
                .values()
                .filter(|o| {
                    !o.disabled
                        && o.key != failed.key
                        && o.transport == "openai_compat"
                        && is_chat_compat_model(&o.api_model)
                        && (role != "memory_write"
                            || !o.api_model.to_ascii_lowercase().contains("allam"))
                })
                .collect();
            compat_cands.sort_by_key(|o| rank_compat_for_role(role, &o.api_model));
            // Pick at most one fallback on the same compat transport if orig was compat, otherwise up to 2.
            let limit = if failed.transport == "openai_compat" {
                1
            } else {
                2
            };
            for pick in compat_cands.into_iter().take(limit) {
                if role == "memory_write"
                    && pick.api_model.to_ascii_lowercase().contains("gpt-oss-120b")
                    && pick.base_url.to_ascii_lowercase().contains("api.groq.com")
                    && !out.is_empty()
                {
                    continue;
                }
                out.push(pick.clone());
            }
        }

        // 2. Local Ollama (always free, 0 quota dependency).
        if failed.transport != "ollama" {
            let ollama_configured = self
                .ollama
                .read()
                .ok()
                .is_some_and(|o| !o.base_url.trim().is_empty() && !o.models.is_empty());
            if ollama_configured {
                let mut ol_cands: Vec<&RoleOption> = role_map
                    .values()
                    .filter(|o| !o.disabled && o.key != failed.key && o.transport == "ollama")
                    .collect();
                ol_cands.sort_by_key(|o| {
                    let b = parse_param_billions(&o.api_model).unwrap_or(3.0);
                    let small_penalty = if b < 2.0 { 100 } else { 0 };
                    (small_penalty, o.api_model.clone())
                });
                if let Some(pick) = ol_cands.first() {
                    out.push((*pick).clone());
                }
            }
        }

        // 3. Free OpenRouter (:free) if an OpenRouter key is configured.
        if failed.transport != "openrouter" && self.resolve_openrouter_key().is_some() {
            let mut or_cands: Vec<&RoleOption> = role_map
                .values()
                .filter(|o| {
                    !o.disabled
                        && o.key != failed.key
                        && o.transport == "openrouter"
                        && is_free_openrouter_model(&o.api_model)
                })
                .collect();
            or_cands.sort_by_key(|o| o.api_model.clone());
            if let Some(pick) = or_cands.first() {
                out.push((*pick).clone());
            }
        }

        out
    }

    pub fn fallback_option_on_rate_limit(
        &self,
        role: &str,
        failed: &RoleOption,
    ) -> Option<RoleOption> {
        self.fallback_candidates(role, failed).into_iter().next()
    }

    pub async fn execute_chat_with_fallback(
        &self,
        req: ChatRequest<'_>,
    ) -> Result<CallReceipt, String> {
        let orig_opt = req.opt.clone();
        let http = req.http;
        let messages = req.messages.clone();
        let phase = req.phase;
        let turn_id = req.turn_id;
        let stream = req.stream;
        let json_mode = req.json_mode;
        let timeout = req.timeout;
        let cancel = Arc::clone(&req.cancel);
        let chunk_tx = req.chunk_tx.clone();
        match self.execute_chat(req).await {
            Ok(rcpt) => Ok(rcpt),
            Err(err) => {
                if cancel.load(Ordering::SeqCst)
                    || !is_recoverable_provider_error(&err, &orig_opt.transport)
                {
                    return Err(err);
                }
                let candidates = self.fallback_candidates(phase, &orig_opt);
                let mut last_err = err;
                for fb_opt in candidates
                    .into_iter()
                    .filter(|o| !json_mode || !o.api_model.to_ascii_lowercase().contains("allam"))
                    .take(2)
                {
                    eprintln!(
                        "[brain] {phase} recoverable error on {} ({}) -> auto-fallback to {}",
                        orig_opt.key,
                        last_err.chars().take(120).collect::<String>(),
                        fb_opt.key
                    );
                    let fb_timeout = match fb_opt.transport.as_str() {
                        "ollama" => timeout.clamp(Duration::from_secs(45), Duration::from_secs(90)),
                        "openai_compat" => timeout.max(Duration::from_secs(60)),
                        _ => timeout,
                    };
                    match self
                        .execute_chat(ChatRequest {
                            http,
                            opt: &fb_opt,
                            messages: messages.clone(),
                            phase,
                            turn_id,
                            stream,
                            json_mode,
                            timeout: fb_timeout,
                            cancel: Arc::clone(&cancel),
                            chunk_tx: chunk_tx.clone(),
                        })
                        .await
                    {
                        Ok(rcpt) => return Ok(rcpt),
                        Err(next_err) => {
                            if cancel.load(Ordering::SeqCst)
                                || !is_recoverable_provider_error(&next_err, &fb_opt.transport)
                            {
                                return Err(next_err);
                            }
                            last_err = next_err;
                        }
                    }
                }
                Err(last_err)
            }
        }
    }

    pub async fn execute_chat(&self, req: ChatRequest<'_>) -> Result<CallReceipt, String> {
        let ChatRequest {
            http,
            opt,
            messages,
            phase,
            turn_id,
            stream,
            json_mode,
            timeout,
            cancel,
            chunk_tx,
        } = req;
        if opt.disabled || opt.transport == "native" {
            return Err(format!("{} is disabled or native-only", opt.name));
        }
        let ledger_model = if opt.transport == "openai_compat" {
            ledger_name(&opt.model_id)
        } else {
            opt.model_id.clone()
        };
        let handle = self
            .meter
            .begin(&opt.transport, &ledger_model, phase, turn_id, 0.01)?;
        let (abort_id, abort_flag) = self.register_abort();
        let started_at = now_iso_utc();
        let started_ms = chrono::Utc::now().timestamp_millis();
        let t0 = Instant::now();

        let (url, auth_key, body) = match opt.transport.as_str() {
            "ollama" => {
                let mut ollama_opts =
                    json!({"num_ctx": opt.num_ctx, "num_predict": opt.max_tokens});
                if matches!(phase, "memory_write" | "reflection") {
                    let cpus = std::thread::available_parallelism()
                        .map(|n| n.get())
                        .unwrap_or(4);
                    ollama_opts["num_thread"] = json!((cpus / 2).clamp(1, 2));
                    ollama_opts["num_ctx"] = json!(opt.num_ctx.min(4096));
                }
                let mut b = json!({
                    "model": opt.api_model,
                    "messages": messages,
                    "stream": stream,
                    "keep_alive": opt.keep_alive,
                    "options": ollama_opts,
                });
                if opt.think_supported
                    && let Some(obj) = b.as_object_mut()
                {
                    obj.insert("think".into(), json!(opt.reasoning_enabled));
                }
                if json_mode && let Some(obj) = b.as_object_mut() {
                    obj.insert("format".into(), json!("json"));
                }
                (
                    format!("{}/api/chat", opt.base_url.trim_end_matches('/')),
                    None,
                    b,
                )
            }
            "openai_compat" => {
                check_local_address_if_http(&opt.base_url)?;
                let mut b = json!({
                    "model": opt.api_model,
                    "messages": messages,
                    "stream": stream,
                    "max_tokens": opt.max_tokens,
                });
                if stream && let Some(obj) = b.as_object_mut() {
                    obj.insert("stream_options".into(), json!({"include_usage": true}));
                }
                if is_groq_compat(opt)
                    && opt.api_model.contains("gpt-oss")
                    && let Some(obj) = b.as_object_mut()
                {
                    obj.insert("reasoning_effort".into(), json!("low"));
                }
                let k = self.compat_api_key();
                let chat_url = format!("{}/chat/completions", opt.base_url.trim_end_matches('/'));
                (chat_url, k, b)
            }
            "alibaba" => {
                let k = std::env::var("DASHSCOPE_API_KEY")
                    .ok()
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        read_env_var(&self.root.join("brain").join(".env"), "DASHSCOPE_API_KEY")
                    })
                    .ok_or_else(|| "DASHSCOPE_API_KEY is not set".to_string())?;
                let mut b = json!({
                    "model": opt.api_model,
                    "messages": messages,
                    "stream": stream,
                    "max_tokens": opt.max_tokens,
                });
                if stream && let Some(obj) = b.as_object_mut() {
                    obj.insert("stream_options".into(), json!({"include_usage": true}));
                }
                let chat_url = format!("{}/chat/completions", opt.base_url.trim_end_matches('/'));
                (chat_url, Some(k), b)
            }
            _ => {
                let k = self
                    .resolve_openrouter_key()
                    .ok_or_else(|| "OPENROUTER_API_KEY is not set".to_string())?;
                let mut b = json!({
                    "model": opt.model_id,
                    "messages": messages,
                    "stream": stream,
                    "max_tokens": opt.max_tokens,
                });
                if let Some(ref routing) = opt.routing
                    && let Some(obj) = b.as_object_mut()
                {
                    obj.insert("provider".into(), routing.clone());
                }
                if let Some(ref r) = opt.reasoning
                    && let Some(obj) = b.as_object_mut()
                {
                    obj.insert("reasoning".into(), r.clone());
                }
                if stream && let Some(obj) = b.as_object_mut() {
                    obj.insert("stream_options".into(), json!({"include_usage": true}));
                }
                (OPENROUTER_CHAT_URL.into(), Some(k), b)
            }
        };

        let mut req = http.post(&url).json(&body);
        if !stream {
            req = req.timeout(timeout);
        }
        if let Some(ref key) = auth_key {
            req = req.bearer_auth(key);
        }
        let resp = match race_timeout_cancel(req.send(), timeout, &cancel, &abort_flag).await {
            PollRace::Ready(Ok(r)) => r,
            PollRace::Ready(Err(e)) => {
                self.unregister_abort(&abort_id);
                let kind = if e.is_timeout() {
                    "TimeoutError"
                } else {
                    "ConnectionError"
                };
                self.meter.finish(FinishInfo {
                    request_id: &handle,
                    status: "failed",
                    error: Some(kind),
                    ..FinishInfo::default()
                });
                return Err(format!("{kind}: {e}"));
            }
            PollRace::TimedOut => {
                self.unregister_abort(&abort_id);
                self.meter.finish(FinishInfo {
                    request_id: &handle,
                    status: "failed",
                    error: Some("TimeoutError"),
                    ..FinishInfo::default()
                });
                return Err(format!(
                    "TimeoutError: request timed out after {}s",
                    timeout.as_secs()
                ));
            }
            PollRace::Cancelled => {
                self.unregister_abort(&abort_id);
                self.meter.finish(FinishInfo {
                    request_id: &handle,
                    status: "cancelled",
                    ..FinishInfo::default()
                });
                return Ok(CallReceipt {
                    ledger_id: handle,
                    turn_id: turn_id.to_string(),
                    phase: phase.to_string(),
                    status: "cancelled".into(),
                    transport: opt.transport.clone(),
                    requested_model: opt.model_id.clone(),
                    actual_model: None,
                    actual_provider: None,
                    requested_provider_tag: opt.provider_tag.clone(),
                    request_id: None,
                    started_at,
                    started_ms,
                    first_token_ms: None,
                    last_token_ms: Some(started_ms + t0.elapsed().as_millis() as i64),
                    raw_usage: None,
                    cost_usd: (opt.transport == "ollama").then_some(0.0),
                    error_type: None,
                });
            }
        };

        let http_status = resp.status();
        if !http_status.is_success() {
            let txt = resp.text().await.unwrap_or_default();
            self.unregister_abort(&abort_id);
            let msg = format!(
                "{} (HTTP {}): {}",
                opt.provider_tag,
                http_status.as_u16(),
                first_line(&txt, 200)
            );
            let err_tag = format!("HTTPError {}", http_status.as_u16());
            self.meter.finish(FinishInfo {
                request_id: &handle,
                status: "failed",
                error: Some(&err_tag),
                ..FinishInfo::default()
            });
            return Err(format!("HTTPError: {} {msg}", http_status.as_u16()));
        }

        let mut first_token_ms: Option<i64> = None;
        let mut last_token_ms: Option<i64> = None;
        let mut raw_usage: Option<Value> = None;
        let mut req_id: Option<String> = None;
        let mut actual_model: Option<String> = None;
        let mut actual_provider: Option<String> = None;
        let mut reported_cost: Option<f64> = None;
        let mut final_status = "complete";

        if !stream {
            let parsed: Value = resp
                .json()
                .await
                .map_err(|e| format!("JSONDecodeError: {e}"))?;
            req_id = parsed.get("id").and_then(Value::as_str).map(str::to_string);
            actual_model = parsed
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string);
            actual_provider = parsed
                .get("provider")
                .and_then(Value::as_str)
                .map(str::to_string);
            if opt.transport == "ollama" {
                let txt = parsed
                    .pointer("/message/content")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !txt.is_empty() {
                    let now_ms = started_ms + t0.elapsed().as_millis() as i64;
                    first_token_ms = Some(now_ms);
                    last_token_ms = Some(now_ms);
                    if let Some(ref tx) = chunk_tx {
                        let _ = tx.send(txt.to_string());
                    }
                }
                raw_usage = Some(parsed.clone());
                reported_cost = Some(0.0);
            } else {
                let txt = parsed
                    .pointer("/choices/0/message/content")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !txt.is_empty() {
                    let now_ms = started_ms + t0.elapsed().as_millis() as i64;
                    first_token_ms = Some(now_ms);
                    last_token_ms = Some(now_ms);
                    if let Some(ref tx) = chunk_tx {
                        let _ = tx.send(txt.to_string());
                    }
                }
                raw_usage = parsed.get("usage").cloned();
                reported_cost = raw_usage
                    .as_ref()
                    .and_then(|u| u.get("cost"))
                    .and_then(Value::as_f64);
            }
        } else {
            let mut byte_stream = std::pin::pin!(resp.bytes_stream());
            let mut buf = Vec::<u8>::new();
            let mut think_filter = (opt.transport == "openai_compat"
                || is_free_openrouter_model(&opt.model_id))
            .then(|| ThinkFilter::new(phase));
            let mut done = false;
            loop {
                let bytes =
                    match race_timeout_cancel(byte_stream.next(), timeout, &cancel, &abort_flag)
                        .await
                    {
                        PollRace::Cancelled => {
                            final_status = "cancelled";
                            break;
                        }
                        PollRace::TimedOut => {
                            self.unregister_abort(&abort_id);
                            self.meter.finish(FinishInfo {
                                request_id: &handle,
                                status: "failed",
                                error: Some("TimeoutError"),
                                ..FinishInfo::default()
                            });
                            return Err(format!(
                                "TimeoutError: stream idle after {}s",
                                timeout.as_secs()
                            ));
                        }
                        PollRace::Ready(Some(Ok(bytes))) => bytes,
                        PollRace::Ready(Some(Err(_)) | None) => break,
                    };
                buf.extend_from_slice(&bytes);
                while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
                    let line = String::from_utf8_lossy(&line_bytes).trim().to_string();
                    if line.is_empty() {
                        continue;
                    }
                    if opt.transport == "ollama" {
                        if let Ok(ev) = serde_json::from_str::<Value>(&line) {
                            if let Some(c) = ev.pointer("/message/content").and_then(Value::as_str)
                                && !c.is_empty()
                            {
                                let now_ms = started_ms + t0.elapsed().as_millis() as i64;
                                if first_token_ms.is_none() {
                                    first_token_ms = Some(now_ms);
                                }
                                last_token_ms = Some(now_ms);
                                if let Some(ref tx) = chunk_tx {
                                    let _ = tx.send(c.to_string());
                                }
                            }
                            if ev.get("done").and_then(Value::as_bool) == Some(true) {
                                raw_usage = Some(ev);
                                reported_cost = Some(0.0);
                                done = true;
                                break;
                            }
                        }
                    } else if let Some(raw_data) = line.strip_prefix("data:") {
                        let data_s = raw_data.trim();
                        if data_s == "[DONE]" {
                            done = true;
                            break;
                        }
                        if let Ok(ev) = serde_json::from_str::<Value>(data_s) {
                            if req_id.is_none() {
                                req_id = ev.get("id").and_then(Value::as_str).map(str::to_string);
                            }
                            if actual_model.is_none() {
                                actual_model =
                                    ev.get("model").and_then(Value::as_str).map(str::to_string);
                            }
                            if actual_provider.is_none() {
                                actual_provider = ev
                                    .get("provider")
                                    .and_then(Value::as_str)
                                    .map(str::to_string);
                            }
                            if let Some(u) = ev.get("usage")
                                && !u.is_null()
                            {
                                raw_usage = Some(u.clone());
                                if let Some(c) = u.get("cost").and_then(Value::as_f64) {
                                    reported_cost = Some(c);
                                }
                            }
                            if let Some(c) = ev
                                .pointer("/choices/0/delta/content")
                                .and_then(Value::as_str)
                                && !c.is_empty()
                            {
                                let emitted = if let Some(ref mut tf) = think_filter {
                                    tf.feed(c, false)
                                } else {
                                    c.to_string()
                                };
                                if !emitted.is_empty() {
                                    let now_ms = started_ms + t0.elapsed().as_millis() as i64;
                                    if first_token_ms.is_none() {
                                        first_token_ms = Some(now_ms);
                                    }
                                    last_token_ms = Some(now_ms);
                                    if let Some(ref tx) = chunk_tx {
                                        let _ = tx.send(emitted);
                                    }
                                }
                            }
                        }
                    }
                }
                if done {
                    break;
                }
            }
            if let Some(ref mut tf) = think_filter {
                let tail = tf.feed("", true);
                if !tail.is_empty()
                    && let Some(ref tx) = chunk_tx
                {
                    let _ = tx.send(tail);
                }
            }
            if !done && final_status == "complete" {
                final_status = "cancelled";
            }
        }

        self.unregister_abort(&abort_id);
        let final_cost = if opt.transport == "ollama" {
            Some(0.0)
        } else {
            reported_cost
        };
        self.meter.finish(FinishInfo {
            request_id: &handle,
            raw_usage: raw_usage.as_ref(),
            status: final_status,
            actual_model: actual_model.as_deref(),
            actual_provider: actual_provider.as_deref(),
            provider_request_id: req_id.as_deref(),
            reported_cost_usd: final_cost,
            ..FinishInfo::default()
        });
        let receipt = CallReceipt {
            ledger_id: handle,
            turn_id: turn_id.to_string(),
            phase: phase.to_string(),
            status: final_status.into(),
            transport: opt.transport.clone(),
            requested_model: opt.model_id.clone(),
            actual_model,
            actual_provider,
            requested_provider_tag: opt.provider_tag.clone(),
            request_id: req_id,
            started_at,
            started_ms,
            first_token_ms,
            last_token_ms: last_token_ms.or(Some(started_ms + t0.elapsed().as_millis() as i64)),
            raw_usage,
            cost_usd: final_cost,
            error_type: None,
        };
        if let Ok(Some(sink)) = self.receipts_sink.read().map(|g| g.clone()) {
            sink(receipt.clone());
        }
        Ok(receipt)
    }

    pub async fn discover_ollama(
        &self,
        http: &Client,
        base_url: &str,
        num_ctx: Option<usize>,
    ) -> Result<Value, String> {
        let base = ollama_base_url(Some(base_url))?;
        let ver_val: Value = http
            .get(format!("{base}/api/version"))
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .map_err(|e| format!("Ollama unreachable: {e}"))?
            .json()
            .await
            .unwrap_or_else(|_| json!({}));
        let version = ver_val
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let tags_val: Value = http
            .get(format!("{base}/api/tags"))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|e| format!("Ollama /api/tags failed: {e}"))?
            .json()
            .await
            .map_err(|e| format!("Invalid /api/tags JSON: {e}"))?;
        let mut models = Vec::new();
        for row in tags_val
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(name) = row
                .get("name")
                .or_else(|| row.get("model"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let details = row.get("details").and_then(Value::as_object);
            let size_gb = row
                .get("size")
                .and_then(Value::as_u64)
                .map(|b| ((b as f64 / 1e9) * 10.0).round() / 10.0);
            let mut item = OllamaModelRow {
                name: name.to_string(),
                family: details
                    .and_then(|d| d.get("family"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                parameter_size: details
                    .and_then(|d| d.get("parameter_size"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                quantization: details
                    .and_then(|d| d.get("quantization_level"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                size_gb,
                context_length: None,
                thinking: false,
                vision: false,
            };
            if let Ok(resp) = http
                .post(format!("{base}/api/show"))
                .json(&json!({"model": item.name}))
                .timeout(Duration::from_secs(5))
                .send()
                .await
                && let Ok(info) = resp.json::<Value>().await
            {
                if let Some(caps) = info.get("capabilities").and_then(Value::as_array) {
                    item.thinking = caps.iter().any(|c| c.as_str() == Some("thinking"));
                    item.vision = caps.iter().any(|c| c.as_str() == Some("vision"));
                }
                if let Some(mi) = info.get("model_info").and_then(Value::as_object) {
                    for (k, v) in mi {
                        if k.ends_with(".context_length")
                            && let Some(ctx) = v.as_u64()
                        {
                            item.context_length = Some(ctx as usize);
                            break;
                        }
                    }
                }
            }
            models.push(item);
        }
        models.sort_by(|a, b| a.name.cmp(&b.name));
        let cur = self.ollama.read().map(|g| g.clone()).unwrap_or_default();
        let next = OllamaConfig {
            base_url: base,
            num_ctx: num_ctx.unwrap_or(cur.num_ctx).clamp(MIN_NUM_CTX, 131072),
            keep_alive: cur.keep_alive,
            models,
            detected_at: Some(now_iso_utc()),
            version: Some(version.clone()),
        };
        atomic_write_json(&self.root.join("config").join("ollama.json"), &next)?;
        if let Ok(mut g) = self.ollama.write() {
            *g = next;
        }
        self.rebuild_options()?;
        Ok(self.ollama_status(http, false).await)
    }

    pub async fn ollama_status(&self, http: &Client, probe: bool) -> Value {
        let cfg = self.ollama.read().map(|g| g.clone()).unwrap_or_default();
        let mut reachable: Option<bool> = None;
        let mut live_version: Option<String> = None;
        let mut error: Option<String> = None;
        if probe {
            match http
                .get(format!("{}/api/version", cfg.base_url))
                .timeout(Duration::from_secs(2))
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => {
                    reachable = Some(true);
                    if let Ok(v) = r.json::<Value>().await {
                        live_version = v.get("version").and_then(Value::as_str).map(str::to_string);
                    }
                }
                Ok(r) => {
                    reachable = Some(false);
                    error = Some(format!("HTTP {}", r.status().as_u16()));
                }
                Err(e) => {
                    reachable = Some(false);
                    error = Some(e.to_string().chars().take(160).collect());
                }
            }
        }
        let mut in_use = BTreeMap::new();
        for &r in ROLES {
            if let Ok(opt) = self.selected(r)
                && opt.transport == "ollama"
            {
                in_use.insert(r, opt.model_id);
            }
        }
        json!({
            "ok": true,
            "base_url": cfg.base_url,
            "num_ctx": cfg.num_ctx,
            "keep_alive": cfg.keep_alive,
            "detected_at": cfg.detected_at,
            "version": cfg.version,
            "models": cfg.models,
            "reachable": reachable,
            "live_version": live_version,
            "error": error,
            "in_use": in_use,
        })
    }

    pub async fn compat_status(&self, http: Option<&Client>, probe: bool) -> Value {
        let cfg = self.compat.read().map(|g| g.clone()).unwrap_or_default();
        let key = self.compat_api_key();
        let mut reachable: Option<bool> = None;
        let mut error: Option<String> = None;
        if let Ok(g) = self.compat_probe_cache.lock()
            && let Some((at, cached_url, ok, cached_err)) = &*g
            && cached_url == &cfg.base_url
            && at.elapsed() < Duration::from_secs(15)
        {
            reachable = Some(*ok);
            error = cached_err.clone();
        }
        if reachable.is_none()
            && probe
            && !cfg.base_url.trim().is_empty()
            && let Some(client) = http
        {
            if let Err(err_msg) = check_local_address_if_http(&cfg.base_url) {
                reachable = Some(false);
                error = Some(err_msg);
            } else {
                let models_url = format!("{}/models", cfg.base_url.trim_end_matches('/'));
                let mut req = client.get(&models_url).timeout(Duration::from_secs(3));
                if let Some(ref k) = key {
                    req = req.bearer_auth(k);
                }
                match req.send().await {
                    Ok(r) if r.status().is_success() => {
                        reachable = Some(true);
                    }
                    Ok(r) => {
                        reachable = Some(false);
                        error = Some(format!("HTTP {}", r.status().as_u16()));
                    }
                    Err(e) => {
                        reachable = Some(false);
                        error = Some(e.to_string().chars().take(160).collect());
                    }
                }
            }
            if let Ok(mut g) = self.compat_probe_cache.lock() {
                *g = Some((
                    Instant::now(),
                    cfg.base_url.clone(),
                    reachable.unwrap_or(false),
                    error.clone(),
                ));
            }
        }
        let mut in_use = BTreeMap::new();
        for &r in ROLES {
            if let Ok(opt) = self.selected(r)
                && opt.transport == "openai_compat"
            {
                in_use.insert(r, opt.model_id);
            }
        }
        json!({
            "ok": true,
            "base_url": cfg.base_url,
            "models": cfg.models,
            "detected_at": cfg.detected_at,
            "key_saved": key.is_some(),
            "reachable": reachable,
            "error": error,
            "in_use": in_use,
        })
    }

    pub async fn discover_compat(
        &self,
        http: &Client,
        base_raw: Option<&str>,
        new_key: Option<&str>,
    ) -> Result<Value, String> {
        let base = compat_base_url(base_raw)?;
        check_local_address_if_http(&base)?;
        let models_url = format!("{}/models", base.trim_end_matches('/'));
        let effective_key = new_key
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.compat_api_key());
        let mut req = http.get(&models_url).timeout(Duration::from_secs(10));
        if let Some(ref k) = effective_key {
            req = req.bearer_auth(k);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("Compat server unreachable: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {} from {models_url}", resp.status().as_u16()));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("Invalid /models JSON: {e}"))?;
        let mut models = Vec::new();
        for row in body
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(id) = row.get("id").and_then(Value::as_str) {
                models.push(json!({"name": id, "base_url": base}));
            }
        }
        if let Some(k) = new_key.map(str::trim).filter(|s| !s.is_empty()) {
            save_env_key(
                &self.root.join("brain").join(".env"),
                "OPENAI_COMPAT_API_KEY",
                k,
            )?;
        }
        let next = CompatConfig {
            base_url: base.clone(),
            key_base_url: effective_key.as_ref().map(|_| base.clone()),
            models,
            detected_at: Some(now_iso_utc()),
        };
        atomic_write_json(&self.root.join("config").join("openai_compat.json"), &next)?;
        if let Ok(mut g) = self.compat.write() {
            *g = next;
        }
        if let Ok(mut g) = self.compat_probe_cache.lock() {
            *g = Some((Instant::now(), base, true, None));
        }
        self.rebuild_options()?;
        Ok(self.compat_status(None, false).await)
    }

    pub async fn openrouter_free_status(&self) -> Value {
        let cfg = self
            .openrouter_free
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| OpenRouterFreeConfig {
                models: default_openrouter_free_models(),
                detected_at: None,
            });
        let mut in_use = BTreeMap::new();
        for &r in ROLES {
            if let Ok(opt) = self.selected(r)
                && opt.transport == "openrouter"
                && is_free_openrouter_model(&opt.model_id)
            {
                in_use.insert(r, opt.model_id);
            }
        }
        json!({
            "ok": true,
            "models": cfg.models,
            "detected_at": cfg.detected_at,
            "in_use": in_use,
        })
    }

    pub async fn discover_openrouter_free(&self, http: &Client) -> Result<Value, String> {
        let resp = http
            .get("https://openrouter.ai/api/v1/models")
            .timeout(Duration::from_secs(12))
            .send()
            .await
            .map_err(|e| format!("OpenRouter models API unreachable: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "HTTP {} from OpenRouter /models",
                resp.status().as_u16()
            ));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("Invalid OpenRouter /models JSON: {e}"))?;
        let mut models = Vec::new();
        for row in body
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(id) = row.get("id").and_then(Value::as_str) else {
                continue;
            };
            let price_prompt = row.pointer("/pricing/prompt").and_then(Value::as_str) == Some("0");
            let price_comp =
                row.pointer("/pricing/completion").and_then(Value::as_str) == Some("0");
            if !(id.ends_with(":free") || id == "openrouter/free" || (price_prompt && price_comp)) {
                continue;
            }
            let lower = id.to_ascii_lowercase();
            // Skip non-dialogue music, constrained toolcall-only, classifier/decider, and tiny <3B models.
            if lower.starts_with('~')
                || lower.contains("lyria")
                || lower.contains("decider")
                || lower.contains("span-")
                || lower.contains("toolcall")
                || lower.contains("lfm-3-1.7b")
            {
                continue;
            }
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_string();
            let desc = row
                .get("description")
                .and_then(Value::as_str)
                .map(|s| first_line(s, 140))
                .unwrap_or_default();
            let ctx = row
                .get("context_length")
                .and_then(Value::as_u64)
                .unwrap_or(131_072) as usize;
            let in_mods: Vec<&str> = row
                .pointer("/architecture/input_modalities")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let vision = in_mods.iter().any(|m| *m == "image" || *m == "video");
            let supported_params: Vec<&str> = row
                .get("supported_parameters")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let reasoning = lower.contains("reasoning")
                || lower.contains("ultra")
                || supported_params.contains(&"reasoning");
            models.push(OpenRouterFreeModel {
                id: id.to_string(),
                name,
                description: desc,
                context_length: ctx,
                vision,
                reasoning,
            });
        }
        if models.is_empty() {
            models = default_openrouter_free_models();
        } else {
            models.sort_by(|a, b| a.id.cmp(&b.id));
        }
        let next = OpenRouterFreeConfig {
            models,
            detected_at: Some(now_iso_utc()),
        };
        atomic_write_json(
            &self.root.join("config").join("openrouter_free.json"),
            &next,
        )?;
        if let Ok(mut g) = self.openrouter_free.write() {
            *g = next;
        }
        self.rebuild_options()?;
        Ok(self.openrouter_free_status().await)
    }

    pub fn use_openrouter_free(&self, model: &str, mode: &str) -> Result<Value, String> {
        let model = model.trim();
        if model.is_empty() {
            return Err("Specify an OpenRouter :free model id.".into());
        }
        let mut sel = BTreeMap::new();
        if mode == "triad" {
            let opts = self.options.read().map_err(|_| "opts lock".to_string())?;
            let compat_pick = |role: &str, prefer_fast: bool| -> Option<String> {
                let role_map = opts.get(role)?;
                let mut candidates: Vec<&RoleOption> = role_map
                    .values()
                    .filter(|o| {
                        !o.disabled
                            && o.transport == "openai_compat"
                            && is_chat_compat_model(&o.api_model)
                    })
                    .collect();
                candidates.sort_by_key(|o| {
                    rank_compat_for_role(if prefer_fast { "surface" } else { "deep" }, &o.api_model)
                });
                candidates.first().map(|o| o.key.clone())
            };
            let ollama_pick = |role: &str| -> Option<String> {
                let role_map = opts.get(role)?;
                let mut candidates: Vec<&RoleOption> = role_map
                    .values()
                    .filter(|o| !o.disabled && o.transport == "ollama")
                    .collect();
                candidates.sort_by_key(|o| {
                    let b = parse_param_billions(&o.api_model).unwrap_or(3.0);
                    let small_penalty = if b < 2.0 { 100 } else { 0 };
                    (small_penalty, o.api_model.clone())
                });
                candidates.first().map(|o| o.key.clone())
            };
            let surface = compat_pick("surface", true)
                .or_else(|| ollama_pick("surface"))
                .unwrap_or_else(|| format!("surface:openrouter:{model}"));
            let deep = format!("deep:openrouter:{model}");
            let reflection = compat_pick("reflection", false)
                .or_else(|| ollama_pick("reflection"))
                .unwrap_or_else(|| format!("reflection:openrouter:{model}"));
            let memory_compat_pick = opts.get("memory_write").and_then(|rm| {
                let mut cands: Vec<&RoleOption> = rm
                    .values()
                    .filter(|o| {
                        !o.disabled
                            && o.transport == "openai_compat"
                            && is_chat_compat_model(&o.api_model)
                            && !o.api_model.to_ascii_lowercase().contains("allam")
                    })
                    .collect();
                cands.sort_by_key(|o| rank_compat_for_role("memory_write", &o.api_model));
                cands.first().map(|o| o.key.clone())
            });
            let memory_write = ollama_pick("memory_write")
                .or(memory_compat_pick)
                .unwrap_or_else(|| format!("memory_write:openrouter:{model}"));
            sel.insert("surface".into(), surface);
            sel.insert("deep".into(), deep);
            sel.insert("reflection".into(), reflection);
            sel.insert("memory_write".into(), memory_write);
            return self.set_selections(sel);
        }
        let current_surface = self.selected("surface").ok();
        let keep_fast_surface = mode == "split"
            && current_surface
                .as_ref()
                .is_some_and(|o| !o.disabled && o.transport == "openai_compat");
        for &r in ROLES {
            if r == "surface"
                && keep_fast_surface
                && let Some(ref surf) = current_surface
            {
                sel.insert(r.to_string(), surf.key.clone());
            } else {
                sel.insert(r.to_string(), format!("{r}:openrouter:{model}"));
            }
        }
        self.set_selections(sel)
    }
}

fn is_chat_compat_model(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    ![
        "whisper",
        "orpheus",
        "prompt-guard",
        "tts",
        "embed",
        "moderation",
        "safeguard",
        "guard",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn has_size_tag(lower: &str, tag: &str) -> bool {
    lower.match_indices(tag).any(|(idx, _)| {
        let prev_ok = idx == 0 || !lower.as_bytes()[idx - 1].is_ascii_alphanumeric();
        let end = idx + tag.len();
        let next_ok = end == lower.len() || !lower.as_bytes()[end].is_ascii_alphanumeric();
        prev_ok && next_ok
    })
}

fn is_recoverable_provider_error(err: &str, failed_transport: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    if lower == "cancelled" || lower.contains("aborted by user") {
        return false;
    }
    lower.contains(" 429 ")
        || lower.contains("http 429")
        || lower.contains("rate limit")
        || lower.contains("free-models-per-day")
        || lower.contains("timeouterror")
        || lower.contains("connectionerror")
        || lower.contains("http 404")
        || lower.contains("http 500")
        || lower.contains("http 502")
        || lower.contains("http 503")
        || lower.contains("http 504")
        || lower.contains("no allowed providers")
        || lower.contains("provider returned error")
        || (failed_transport == "openrouter" && lower.contains("http 402"))
}

fn rank_compat_for_role<'a>(role: &str, id: &'a str) -> (u8, &'a str) {
    let lower = id.to_ascii_lowercase();
    if lower.contains("allam") {
        return (5, id);
    }
    if role == "memory_write" {
        let is_reasoning_oss = lower.contains("gpt-oss");
        let tier = if !is_reasoning_oss
            && (has_size_tag(&lower, "27b")
                || has_size_tag(&lower, "32b")
                || has_size_tag(&lower, "70b")
                || lower.contains("qwen"))
        {
            0
        } else if has_size_tag(&lower, "20b") || has_size_tag(&lower, "llama-3.1-8b-instant") {
            1
        } else if !is_reasoning_oss {
            2
        } else {
            // gpt-oss-120b on Groq has an 8000 TPM limit, risky for multi-job memory bursts.
            4
        };
        return (tier, id);
    }
    compat_rank(id, role == "surface")
}

fn compat_rank(id: &str, prefer_fast: bool) -> (u8, &str) {
    let lower = id.to_ascii_lowercase();
    let is_reasoning_oss = lower.contains("gpt-oss");
    let tier = if lower.contains("allam") {
        5
    } else if prefer_fast {
        if has_size_tag(&lower, "llama-3.1-8b-instant") {
            0
        } else if !is_reasoning_oss
            && (has_size_tag(&lower, "8b")
                || has_size_tag(&lower, "27b")
                || has_size_tag(&lower, "32b")
                || has_size_tag(&lower, "70b"))
        {
            1
        } else if is_reasoning_oss && has_size_tag(&lower, "20b") {
            2
        } else if is_reasoning_oss {
            3
        } else {
            4
        }
    } else if !is_reasoning_oss
        && (has_size_tag(&lower, "70b")
            || has_size_tag(&lower, "27b")
            || has_size_tag(&lower, "32b"))
    {
        0
    } else if has_size_tag(&lower, "120b") {
        1
    } else if has_size_tag(&lower, "20b") {
        2
    } else {
        3
    };
    (tier, id)
}

fn is_free_openrouter_model(id: &str) -> bool {
    id.ends_with(":free") || id == "openrouter/free"
}

fn is_groq_compat(opt: &RoleOption) -> bool {
    opt.transport == "openai_compat" && opt.base_url.to_ascii_lowercase().contains("api.groq.com")
}

fn parse_param_billions(raw: &str) -> Option<f64> {
    let re = Regex::new(r"(?i)(\d+(?:\.\d+)?)\s*([bm])\b").ok()?;
    let caps = re.captures(raw)?;
    let val: f64 = caps.get(1)?.as_str().parse().ok()?;
    let unit = caps.get(2)?.as_str().to_ascii_lowercase();
    Some(if unit == "m" { val / 1000.0 } else { val })
}

pub fn read_env_var(env_path: &Path, var_name: &str) -> Option<String> {
    let raw = fs::read_to_string(env_path).ok()?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim() == var_name
        {
            let val = v.trim().trim_matches('"').trim_matches('\'').trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

pub fn save_env_key(env_path: &Path, var_name: &str, value: &str) -> Result<(), String> {
    let mut lines: Vec<String> = if env_path.is_file() {
        fs::read_to_string(env_path)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    } else {
        Vec::new()
    };
    let prefix = format!("{var_name}=");
    let entry = format!("{var_name}={value}");
    let mut replaced = false;
    for l in &mut lines {
        if l.trim_start().starts_with(&prefix) {
            *l = entry.clone();
            replaced = true;
            break;
        }
    }
    if !replaced {
        lines.push(entry);
    }
    let content = lines.join("\n") + "\n";
    let parent = env_path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("mkdir .env parent: {e}"))?;
    let tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    fs::write(tmp.path(), content.as_bytes()).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o600));
    }
    tmp.persist(env_path).map_err(|e| e.error.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn think_filter_strips_think_tags_and_holds_until_close() {
        let mut f = ThinkFilter::new("surface");
        assert_eq!(f.feed("<think>internal ", false), "");
        assert_eq!(f.feed("thoughts</think>\nstatus: ok", false), "status: ok");
        assert_eq!(f.feed("\nmode: say", false), "\nmode: say");
    }

    #[test]
    fn compat_ssrf_blocks_public_plain_http() {
        assert!(check_local_address_if_http("http://127.0.0.1:1234/v1").is_ok());
        assert!(check_local_address_if_http("https://example.com/v1").is_ok());
        assert!(check_local_address_if_http("http://8.8.8.8:1234/v1").is_err());
    }

    #[test]
    fn parse_param_billions_parses_sizes() {
        assert_eq!(parse_param_billions("3.1B"), Some(3.1));
        assert_eq!(parse_param_billions("qwen2.5:3b"), Some(3.0));
        assert_eq!(parse_param_billions("500M"), Some(0.5));
        assert_eq!(parse_param_billions("gemma3:27b"), Some(27.0));
    }

    #[test]
    fn groq_compat_detection_matches_api_host() {
        let mut opt = RoleOption {
            key: "surface:compat:qwen/qwen3.8-27b".into(),
            name: "qwen3.8-27b".into(),
            description: String::new(),
            transport: "openai_compat".into(),
            model_id: "qwen/qwen3.8-27b".into(),
            api_model: "qwen/qwen3.8-27b".into(),
            provider_tag: "openai_compat".into(),
            base_url: "https://api.groq.com/openai/v1".into(),
            max_tokens: 400,
            num_ctx: DEFAULT_NUM_CTX,
            keep_alive: KEEP_ALIVE.into(),
            reasoning_enabled: false,
            mandatory_reasoning: false,
            think_supported: false,
            reasoning: None,
            routing: None,
            structured_outputs_advertised: false,
            json_mode: None,
            disabled: false,
            disabled_reason: None,
            canonical_slug: None,
            max_price: json!({"prompt": 0.0, "completion": 0.0}),
            reservation_input_rate: 0.0,
            role: "surface".into(),
        };
        assert!(is_groq_compat(&opt));
        opt.base_url = "https://openrouter.ai/api/v1".into();
        assert!(!is_groq_compat(&opt));
    }

    #[tokio::test]
    async fn race_timeout_cancel_aborts_pending_future() {
        let cancel = Arc::new(AtomicBool::new(false));
        let abort_flag = AtomicBool::new(false);
        let c2 = Arc::clone(&cancel);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            c2.store(true, Ordering::SeqCst);
        });
        let outcome = race_timeout_cancel(
            tokio::time::sleep(Duration::from_secs(10)),
            Duration::from_secs(10),
            &cancel,
            &abort_flag,
        )
        .await;
        assert!(matches!(outcome, PollRace::Cancelled));
    }

    #[test]
    fn openrouter_free_models_register_zero_price_and_support_hybrid_split() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("config")).unwrap();
        fs::write(
            tmp.path().join("config").join("openai_compat.json"),
            r#"{"base_url":"https://api.groq.com/openai/v1","models":[{"name":"llama-3.1-8b-instant"}]}"#,
        )
        .unwrap();
        fs::write(
            tmp.path().join("config").join("llm_roles.json"),
            r#"{"options":{"surface":[],"deep":[],"reflection":[],"memory_write":[]},"presets":[],"selections":{"surface":"surface:compat:llama-3.1-8b-instant","deep":"deep:compat:llama-3.1-8b-instant","reflection":"reflection:compat:llama-3.1-8b-instant","memory_write":"memory_write:compat:llama-3.1-8b-instant"}}"#,
        )
        .unwrap();
        let meter = UsageMeter::open(tmp.path().join("usage.db"), json!({}), None, None).unwrap();
        let rm = RoleManager::load(tmp.path(), meter).unwrap();
        let deep_free = rm
            .option_by_key("deep", "deep:openrouter:google/gemma-4-31b-it:free")
            .expect("seeded :free option present");
        assert_eq!(deep_free.reservation_input_rate, 0.0);
        assert!(deep_free.routing.is_none());

        rm.use_openrouter_free("google/gemma-4-31b-it:free", "split")
            .unwrap();
        assert_eq!(
            rm.selected("surface").unwrap().key,
            "surface:compat:llama-3.1-8b-instant"
        );
        assert_eq!(
            rm.selected("deep").unwrap().key,
            "deep:openrouter:google/gemma-4-31b-it:free"
        );
        assert_eq!(
            rm.selected("reflection").unwrap().key,
            "reflection:openrouter:google/gemma-4-31b-it:free"
        );
        assert_eq!(
            rm.selected("memory_write").unwrap().key,
            "memory_write:openrouter:google/gemma-4-31b-it:free"
        );
    }

    #[test]
    fn openrouter_free_triad_splits_groq_openrouter_and_local_ollama_memory() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("config")).unwrap();
        fs::write(
            tmp.path().join("config").join("openai_compat.json"),
            r#"{"base_url":"https://api.groq.com/openai/v1","models":[{"name":"whisper-large-v3"},{"name":"openai/gpt-oss-20b"},{"name":"openai/gpt-oss-120b"}]}"#,
        )
        .unwrap();
        fs::write(
            tmp.path().join("config").join("ollama.json"),
            r#"{"base_url":"http://127.0.0.1:11434","models":[{"name":"qwen2.5:3b"}]}"#,
        )
        .unwrap();
        fs::write(
            tmp.path().join("config").join("llm_roles.json"),
            r#"{"options":{"surface":[],"deep":[],"reflection":[],"memory_write":[]},"presets":[],"selections":{"surface":"surface:compat:openai/gpt-oss-20b","deep":"deep:compat:openai/gpt-oss-20b","reflection":"reflection:compat:openai/gpt-oss-20b","memory_write":"memory_write:compat:openai/gpt-oss-20b"}}"#,
        )
        .unwrap();
        let meter = UsageMeter::open(tmp.path().join("usage.db"), json!({}), None, None).unwrap();
        let rm = RoleManager::load(tmp.path(), meter).unwrap();

        rm.use_openrouter_free("google/gemma-4-31b-it:free", "triad")
            .unwrap();
        assert_eq!(
            rm.selected("surface").unwrap().key,
            "surface:compat:openai/gpt-oss-20b"
        );
        assert_eq!(
            rm.selected("deep").unwrap().key,
            "deep:openrouter:google/gemma-4-31b-it:free"
        );
        assert_eq!(
            rm.selected("reflection").unwrap().key,
            "reflection:compat:openai/gpt-oss-120b"
        );
        assert_eq!(
            rm.selected("memory_write").unwrap().key,
            "memory_write:ollama:qwen2.5:3b"
        );
    }

    #[tokio::test]
    async fn compat_status_probes_server_and_caches_reachability() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let body = r#"{"data":[{"id":"demo-model"}]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("config")).unwrap();
        fs::create_dir_all(tmp.path().join("brain")).unwrap();
        fs::write(
            tmp.path().join("brain/.env"),
            "OPENAI_COMPAT_API_KEY=gsk_demo\n",
        )
        .unwrap();
        fs::write(
            tmp.path().join("config").join("openai_compat.json"),
            format!(r#"{{"base_url":"http://{addr}/v1","models":[{{"name":"demo-model"}}]}}"#),
        )
        .unwrap();
        fs::write(
            tmp.path().join("config").join("llm_roles.json"),
            r#"{"options":{"surface":[],"deep":[],"reflection":[],"memory_write":[]},"presets":[],"selections":{"surface":"surface:compat:demo-model","deep":"deep:compat:demo-model","reflection":"reflection:compat:demo-model","memory_write":"memory_write:compat:demo-model"}}"#,
        )
        .unwrap();
        let meter = UsageMeter::open(tmp.path().join("usage.db"), json!({}), None, None).unwrap();
        let rm = RoleManager::load(tmp.path(), meter).unwrap();
        let http = Client::new();

        let status = rm.compat_status(Some(&http), true).await;
        assert_eq!(status["reachable"], true);
        assert_eq!(status["key_saved"], true);
        assert_eq!(status["error"], Value::Null);
        let _ = srv.await;
    }

    #[test]
    fn compat_rank_and_rate_limit_fallback_prefer_non_reasoning_surface() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("config")).unwrap();
        fs::create_dir_all(tmp.path().join("brain")).unwrap();
        fs::write(
            tmp.path().join("brain/.env"),
            "OPENAI_COMPAT_API_KEY=gsk_demo\n",
        )
        .unwrap();
        fs::write(
            tmp.path().join("config").join("openai_compat.json"),
            r#"{"base_url":"https://api.groq.com/openai/v1","models":[{"name":"openai/gpt-oss-20b"},{"name":"qwen/qwen3.8-27b"}]}"#,
        )
        .unwrap();
        fs::write(
            tmp.path().join("config").join("ollama.json"),
            r#"{"base_url":"http://127.0.0.1:11434","models":[{"name":"qwen2.5:3b"}]}"#,
        )
        .unwrap();
        fs::write(
            tmp.path().join("config").join("llm_roles.json"),
            r#"{"options":{"surface":[],"deep":[],"reflection":[],"memory_write":[]},"presets":[],"selections":{"surface":"surface:openrouter:google/gemma-4-31b-it:free","deep":"deep:openrouter:google/gemma-4-31b-it:free","reflection":"reflection:openrouter:google/gemma-4-31b-it:free","memory_write":"memory_write:ollama:qwen2.5:3b"}}"#,
        )
        .unwrap();
        let meter = UsageMeter::open(tmp.path().join("usage.db"), json!({}), None, None).unwrap();
        let rm = RoleManager::load(tmp.path(), meter).unwrap();
        let failed = rm.selected("surface").unwrap();
        let fb = rm
            .fallback_option_on_rate_limit("surface", &failed)
            .expect("should pick Groq qwen/qwen3.8-27b fallback");
        assert_eq!(fb.key, "surface:compat:qwen/qwen3.8-27b");
    }

    #[test]
    fn memory_write_fallback_skips_allam_and_gpt_oss_120b_before_qwen() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("config")).unwrap();
        fs::create_dir_all(tmp.path().join("brain")).unwrap();
        fs::write(
            tmp.path().join("brain/.env"),
            "OPENAI_COMPAT_API_KEY=gsk_demo\n",
        )
        .unwrap();
        fs::write(
            tmp.path().join("config").join("openai_compat.json"),
            r#"{"base_url":"https://api.groq.com/openai/v1","models":[{"name":"allam-2-7b"},{"name":"openai/gpt-oss-120b"},{"name":"openai/gpt-oss-20b"},{"name":"qwen/qwen3.8-27b"}]}"#,
        )
        .unwrap();
        fs::write(
            tmp.path().join("config").join("ollama.json"),
            r#"{"base_url":"http://127.0.0.1:11434","models":[{"name":"qwen2.5:3b"}]}"#,
        )
        .unwrap();
        fs::write(
            tmp.path().join("config").join("llm_roles.json"),
            r#"{"options":{"surface":[],"deep":[],"reflection":[],"memory_write":[]},"presets":[],"selections":{"surface":"surface:compat:qwen/qwen3.8-27b","deep":"deep:compat:qwen/qwen3.8-27b","reflection":"reflection:compat:qwen/qwen3.8-27b","memory_write":"memory_write:ollama:qwen2.5:3b"}}"#,
        )
        .unwrap();
        let meter = UsageMeter::open(tmp.path().join("usage.db"), json!({}), None, None).unwrap();
        let rm = RoleManager::load(tmp.path(), meter).unwrap();
        let failed = rm.selected("memory_write").unwrap();
        let fb = rm
            .fallback_option_on_rate_limit("memory_write", &failed)
            .expect("should pick Groq qwen/qwen3.8-27b for memory_write fallback");
        assert_eq!(fb.key, "memory_write:compat:qwen/qwen3.8-27b");
    }
}
