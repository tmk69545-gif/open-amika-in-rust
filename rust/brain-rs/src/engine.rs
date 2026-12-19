//! `webui.py` + `f_bridge.py` — Unified pure-Rust OpenAmika Brain server:
//! Axum HTTP/REST + `LocalOnly` middleware + Socket.IO v5 (:5202),
//! Surface + Deep prompt & turn streaming pipeline, MemoryRuntime callbacks,
//! MCP Tools integration, and background idle/memory worker.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router, middleware};
use serde_json::{Value, json};
use socketioxide::SocketIo;
use socketioxide::extract::{AckSender, SocketRef, TryData};
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc};

use openamika_po_contract::deep::{extract_deep, sanitize_speech};
use openamika_po_contract::emotion::{DEFAULT_EMOTION, HELP_RE, strip_controls};
use openamika_po_contract::lang::{detect_lang, reply_lang};
use openamika_po_contract::repeat::{dedupe_blurt, opening_repeats, repeat_filter_on};
use openamika_po_contract::surface::parse_surface;

use crate::advise::{AdviseCeiling, PER_HOUR_DEFAULT, post_advise};
use crate::controls::{
    CatalogCache, embedding_model, get_conversation, get_models, get_openrouter_catalog,
    get_preset, get_status, post_conversation, post_forget, post_meter_reset, post_models,
    post_preset, post_requeue, post_reset_all, post_unlock, post_wipe, silence_remarks_value,
};
use crate::embed::http_embed;
use crate::extract::{MemoryEvent, attribute_guest_facts, extraction_rows, parse_isolated_facts};
use crate::local::{LocalLogState, check_action_headers, local_only_middleware};
use crate::memory::{
    MemoryConfig, MemoryRuntime, RuntimeRetrieveOpts, atomic_write_json, local_now_string,
    now_iso_utc, parse_auto_retry_policy, read_json,
};
use crate::origin::{
    OWNER, OriginInfo, audience_of_origin, parse_origin, remembered, speaker_name,
};
use crate::persona::{
    DEFAULT_TIMEZONE, DeepPromptArgs, PromptTemplates, SurfacePromptArgs, build_deep_prompt,
    build_surface_prompt, get_openrouter_key, get_persona, inject_block_near_history,
    post_openrouter_key, post_persona_identity, post_persona_save,
};
use crate::providers::{ChatRequest, RoleManager, ollama_base_url, read_env_var};
use crate::tools::{
    AfterTurnArgs, ToolsHub, get_iot_panel, get_tools, post_iot_device, post_iot_disclaimer,
    post_iot_pairing, post_tools_approve, post_tools_config, post_tools_dismiss, post_tools_job,
    post_tools_start, post_tools_test, spawn_health_loop,
};
use crate::usage::{LedgerRow, UsageMeter};

#[derive(Debug, Clone)]
pub struct BrainConfig {
    pub root: PathBuf,
    pub brain_dir: PathBuf,
    pub host: String,
    pub port: u16,
    pub embed_url: String,
    pub embedding_provider: String,
    pub embedding_model: String,
    pub profile: String,
}

impl BrainConfig {
    pub fn from_root(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref().to_path_buf();
        let brain_dir = root.join("brain");
        let cfg = read_json::<Value>(&root.join("config").join("build_f.json"))
            .unwrap_or_else(|_| json!({}));
        let emb_prov = std::env::var("AMIKA_EMBEDDING_PROVIDER")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                cfg.get("embedding_provider")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "local".into());
        let emb_model = std::env::var("AMIKA_EMBEDDING_MODEL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| embedding_model(&cfg));
        let profile = cfg
            .get("memory_profile")
            .and_then(Value::as_str)
            .filter(|p| matches!(*p, "live" | "validation"))
            .unwrap_or("live")
            .to_string();
        let host = std::env::var("AMIKA_BRAIN_HOST").unwrap_or_else(|_| "127.0.0.1".into());
        let port = std::env::var("AMIKA_BRAIN_PORT")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(5202);
        let embed_url =
            std::env::var("AMIKA_EMBED_URL").unwrap_or_else(|_| "http://127.0.0.1:8011".into());
        Self {
            root,
            brain_dir,
            host,
            port,
            embed_url,
            embedding_provider: emb_prov,
            embedding_model: emb_model,
            profile,
        }
    }
}

#[derive(Clone)]
pub struct ActiveTurn {
    pub turn_id: String,
    pub sid: String,
    pub cancel: Arc<AtomicBool>,
    pub protected: Arc<AtomicBool>,
    pub committed: Arc<AtomicBool>,
    pub speculative: bool,
    pub reason: Arc<RwLock<Option<String>>>,
}

pub struct BrainState {
    pub cfg: BrainConfig,
    pub root: PathBuf,
    pub brain_dir: PathBuf,
    pub build_cfg: RwLock<Value>,
    pub templates: RwLock<PromptTemplates>,
    pub memory: Option<Arc<MemoryRuntime>>,
    pub meter: Arc<UsageMeter>,
    pub roles: Option<Arc<RoleManager>>,
    pub tools: Option<Arc<ToolsHub>>,
    pub advise_ceiling: Arc<AdviseCeiling>,
    pub catalog_cache: Arc<CatalogCache>,
    pub http: reqwest::Client,
    pub openrouter_key_override: RwLock<Option<String>>,
    pub silence_remarks: RwLock<String>,
    pub idle_trigger_seconds: i64,
    pub history: Mutex<Vec<Value>>,
    pub consolidated: Mutex<Vec<Value>>,
    pub thinking_log: Mutex<Vec<Value>>,
    pub active_turns: Mutex<HashMap<String, ActiveTurn>>,
    pub last_sid: RwLock<Option<String>>,
    pub client_channels: RwLock<HashMap<String, (String, bool)>>,
    pub pending_think: RwLock<Option<Value>>,
    pub pending_seq: AtomicU64,
    pub thinking_inflight: AtomicUsize,
    pub work_epoch: AtomicU64,
    pub io_handle: RwLock<Option<SocketIo>>,
    pub local_log: Mutex<LocalLogState>,
    turn_seq: AtomicU64,
    last_activity: Mutex<Instant>,
    memory_flush_notify: Notify,
    worker_lock: AsyncMutex<()>,
}

impl BrainState {
    pub fn open(cfg: BrainConfig) -> Result<Arc<Self>, String> {
        let env_or_key = read_env_var(&cfg.brain_dir.join(".env"), "OPENROUTER_API_KEY")
            .filter(|s| !s.ends_with("your-key-here"));
        let build_path = cfg.root.join("config").join("build_f.json");
        let build_val: Value = if build_path.is_file() {
            read_json(&build_path).unwrap_or_else(|_| json!({}))
        } else {
            json!({})
        };
        let templates = PromptTemplates::load(&cfg.brain_dir)?;

        let storage = cfg.root.join("memory_f");
        fs::create_dir_all(&storage).map_err(|e| format!("mkdir memory_f: {e}"))?;
        let pricing_path = cfg.root.join("config").join("pricing.json");
        let pricing_val = if pricing_path.is_file() {
            read_json::<Value>(&pricing_path).unwrap_or_else(|_| json!({"models": {}}))
        } else {
            json!({"models": {}})
        };
        let meter = UsageMeter::open(storage.join("usage_ledger.json"), pricing_val, None, None)?;
        let _ = meter.retire_dead();

        let roles = RoleManager::load(&cfg.root, Arc::clone(&meter)).ok();
        let mem_cfg = MemoryConfig {
            folder: storage.join(&cfg.profile),
            seed_path: Some(cfg.root.join("config").join("seed.json")),
            persona_name: build_val
                .get("persona_name")
                .and_then(Value::as_str)
                .unwrap_or("Amika")
                .to_string(),
            budget_chars: 2800,
            fact_packets: 12,
            event_candidates: 8,
            max_jobs_per_flush: 6,
            embedding_model: cfg.embedding_model.clone(),
            auto_retry: parse_auto_retry_policy(build_val.get("memory_auto_retry")),
            persist_delay_s: 2.0,
            numpy_recall: true,
        };
        let memory = MemoryRuntime::open(mem_cfg).ok();
        let tools = Some(ToolsHub::new(&cfg.root));
        let advise_per_hour = build_val
            .get("advise_per_hour")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(PER_HOUR_DEFAULT);
        let advise_ceiling = Arc::new(AdviseCeiling::new(advise_per_hour));
        let http = openamika_po_contract::http::client_builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| format!("build http client: {e}"))?;

        let silence =
            silence_remarks_value(build_val.get("silence_remarks").and_then(Value::as_str));
        let idle_s = build_val
            .get("idle_trigger_seconds")
            .and_then(Value::as_i64)
            .unwrap_or(30)
            .max(5);

        let history = load_array_file(
            &cfg.brain_dir.join("memories").join("conversations.json"),
            "turns",
        );
        let consolidated = load_array_file(
            &cfg.brain_dir.join("memories").join("consolidated.json"),
            "memories",
        );
        let thinking_log = load_array_file(
            &cfg.brain_dir.join("memories").join("thinking_log.json"),
            "entries",
        );

        let st = Arc::new(Self {
            root: cfg.root.clone(),
            brain_dir: cfg.brain_dir.clone(),
            cfg,
            build_cfg: RwLock::new(build_val),
            templates: RwLock::new(templates),
            memory,
            meter: Arc::clone(&meter),
            roles,
            tools,
            advise_ceiling,
            catalog_cache: Arc::new(CatalogCache::new()),
            http,
            openrouter_key_override: RwLock::new(env_or_key),
            silence_remarks: RwLock::new(silence.to_string()),
            idle_trigger_seconds: idle_s,
            history: Mutex::new(history),
            consolidated: Mutex::new(consolidated),
            thinking_log: Mutex::new(thinking_log),
            active_turns: Mutex::new(HashMap::new()),
            last_sid: RwLock::new(None),
            client_channels: RwLock::new(HashMap::new()),
            pending_think: RwLock::new(None),
            pending_seq: AtomicU64::new(0),
            thinking_inflight: AtomicUsize::new(0),
            work_epoch: AtomicU64::new(0),
            io_handle: RwLock::new(None),
            local_log: Mutex::new(LocalLogState::default()),
            turn_seq: AtomicU64::new(1),
            last_activity: Mutex::new(Instant::now()),
            memory_flush_notify: Notify::new(),
            worker_lock: AsyncMutex::new(()),
        });

        st.wire_callbacks();
        Ok(st)
    }

    fn wire_callbacks(self: &Arc<Self>) {
        // Wire usage receipt broadcast to connected Socket.IO clients
        let st_rcpt = Arc::downgrade(self);
        self.meter
            .add_finish_listener(Arc::new(move |row: &LedgerRow| {
                if let Some(st) = st_rcpt.upgrade()
                    && let Ok(g) = st.io_handle.read()
                    && let Some(ref io) = *g
                {
                    let payload = json!({
                        "id": row.id,
                        "provider": row.provider,
                        "model": row.model,
                        "phase": row.phase,
                        "turn_id": row.turn_id,
                        "status": row.status,
                        "cost_usd": row.cost_usd,
                        "tokens": row.tokens,
                    });
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        let io_c = io.clone();
                        handle.spawn(async move {
                            let _ = io_c.emit("call_receipt", &payload).await;
                        });
                    }
                }
            }));

        // Wire MemoryRuntime extraction & embedding callbacks
        if let Some(ref mem) = self.memory {
            let st_ext = Arc::downgrade(self);
            let extract_cb = Arc::new(move |events: &[MemoryEvent], _persona_name: &str| {
                let Some(st) = st_ext.upgrade() else {
                    return Err("brain shutting down".into());
                };
                let Some(ref roles) = st.roles else {
                    return Err("roles unavailable for extraction".into());
                };
                let opt = roles.selected("memory_write")?;
                let rows = extraction_rows(events);
                let payload_json = serde_json::to_string_pretty(&rows)
                    .map_err(|e| format!("serialize extract rows: {e}"))?;
                let msgs = vec![
                    json!({"role": "system", "content": crate::extract::SYSTEM_PROMPT}),
                    json!({"role": "user", "content": format!("{}\n\nTurns:\n{}", crate::extract::FACT_INSTRUCTION, payload_json)}),
                ];
                let handle = tokio::runtime::Handle::try_current()
                    .map_err(|_| "no tokio runtime".to_string())?;
                let chunk_id = events.first().map(|e| e.id.as_str()).unwrap_or("chunk-0");
                let mem_timeout = match opt.transport.as_str() {
                    "ollama" => Duration::from_secs(45),
                    "openai_compat" => Duration::from_secs(60),
                    _ => Duration::from_secs(60),
                };
                let (raw, _) = tokio::task::block_in_place(|| {
                    handle.block_on(roles.complete(ChatRequest {
                        http: &st.http,
                        opt: &opt,
                        messages: msgs,
                        phase: "memory_write",
                        turn_id: chunk_id,
                        stream: false,
                        json_mode: true,
                        timeout: mem_timeout,
                        cancel: Arc::new(AtomicBool::new(false)),
                        chunk_tx: None,
                    }))
                })?;
                let (mut facts, quarantined) = parse_isolated_facts(&raw, chunk_id, &rows)?;
                attribute_guest_facts(&mut facts, &rows);
                let rej_vals: Vec<Value> = quarantined.into_iter().map(|q| json!(q)).collect();
                Ok((facts, rej_vals))
            });

            let st_emb = Arc::downgrade(self);
            let embed_cb = Arc::new(move |texts: &[String], purpose: &str| {
                let Some(st) = st_emb.upgrade() else {
                    return Err("brain shutting down".into());
                };
                let handle = tokio::runtime::Handle::try_current()
                    .map_err(|_| "no tokio runtime".to_string())?;
                let task_type = if purpose.contains("query") {
                    "RETRIEVAL_QUERY"
                } else {
                    "RETRIEVAL_DOCUMENT"
                };
                tokio::task::block_in_place(|| {
                    handle
                        .block_on(http_embed(&st.http, &st.cfg.embed_url, texts, task_type))
                        .map(|(vecs, _model)| vecs)
                })
            });
            mem.set_callbacks(Some(extract_cb), Some(embed_cb));
        }
    }

    pub fn reload_templates(&self) -> Result<(), String> {
        let next = PromptTemplates::load(&self.brain_dir)?;
        if let Ok(mut g) = self.templates.write() {
            *g = next;
        }
        Ok(())
    }

    pub fn abort_all_active(&self, reason: &str) -> usize {
        let mut n = 0usize;
        if let Ok(g) = self.active_turns.lock() {
            for entry in g.values() {
                if !entry.cancel.swap(true, Ordering::SeqCst) {
                    n += 1;
                }
                if let Ok(mut r) = entry.reason.write()
                    && r.is_none()
                {
                    *r = Some(reason.to_string());
                }
            }
        }
        n
    }

    pub fn clear_runtime_history(&self) {
        self.work_epoch.fetch_add(1, Ordering::SeqCst);
        let mem_dir = self.brain_dir.join("memories");
        let _ = atomic_write_json(&mem_dir.join("conversations.json"), &json!({"turns": []}));
        let _ = atomic_write_json(&mem_dir.join("consolidated.json"), &json!({"memories": []}));
        let _ = atomic_write_json(&mem_dir.join("thinking_log.json"), &json!({"entries": []}));
        if let Ok(mut h) = self.history.lock() {
            h.clear();
        }
        if let Ok(mut c) = self.consolidated.lock() {
            c.clear();
        }
        if let Ok(mut t) = self.thinking_log.lock() {
            t.clear();
        }
        if let Ok(mut pt) = self.pending_think.write() {
            *pt = None;
        }
        self.pending_seq.fetch_add(1, Ordering::SeqCst);
    }

    pub fn prune_speaker_history(&self, account: &str) -> Vec<String> {
        let mut removed_ids = Vec::new();
        if let Ok(mut h) = self.history.lock() {
            let mut kept = Vec::with_capacity(h.len());
            for item in h.drain(..) {
                let matches =
                    item.pointer("/origin/speaker/id").and_then(Value::as_str) == Some(account);
                if matches {
                    if let Some(id) = item.get("turn_id").and_then(Value::as_str) {
                        removed_ids.push(id.to_string());
                    }
                } else {
                    kept.push(item);
                }
            }
            *h = kept;
            let _ = atomic_write_json(
                &self.brain_dir.join("memories").join("conversations.json"),
                &json!({"turns": *h}),
            );
        }
        removed_ids
    }

    pub fn trigger_memory_flush(&self) {
        self.memory_flush_notify.notify_one();
    }

    pub fn touch_activity(&self) {
        if let Ok(mut g) = self.last_activity.lock() {
            *g = Instant::now();
        }
    }

    fn save_history(&self) {
        if let Ok(h) = self.history.lock() {
            let _ = atomic_write_json(
                &self.brain_dir.join("memories").join("conversations.json"),
                &json!({"turns": *h}),
            );
        }
    }

    fn recent_history_block(&self, user_name: &str, max_turns: usize) -> String {
        let Ok(h) = self.history.lock() else {
            return String::new();
        };
        let slice_start = h.len().saturating_sub(max_turns);
        let mut lines = Vec::new();
        for t in &h[slice_start..] {
            let user_raw = t.get("user").and_then(Value::as_str).unwrap_or("");
            let spk = t
                .get("origin")
                .map(|o| {
                    let parsed = parse_origin(Some(o));
                    speaker_name(parsed.as_ref(), user_name, "Amika")
                })
                .unwrap_or_else(|| user_name.to_string());
            if !user_raw.is_empty() {
                lines.push(format!("{spk}：{user_raw}"));
            }
            let surf = t.get("surface").and_then(Value::as_str).unwrap_or("");
            let deep = t.get("deep_speech").and_then(Value::as_str).unwrap_or("");
            let spoken = if !surf.is_empty() && !deep.is_empty() {
                format!("{surf} {deep}")
            } else if !deep.is_empty() {
                deep.to_string()
            } else {
                surf.to_string()
            };
            if !spoken.trim().is_empty() {
                lines.push(format!("我：{}", spoken.trim()));
            }
        }
        lines.join("\n")
    }
}

pub fn spawn_background_workers(st: Arc<BrainState>) {
    if let Some(ref hub) = st.tools {
        spawn_health_loop(Arc::clone(hub));
    }
    let st_mem = Arc::clone(&st);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(12)) => {}
                _ = st_mem.memory_flush_notify.notified() => {}
            }
            // Defer CPU-heavy local Ollama memory extraction while the user is actively chatting
            // so embedder/TTS/browser never compete with llama-server for CPU & RAM.
            let recent_chat = st_mem
                .last_activity
                .lock()
                .ok()
                .is_some_and(|t| t.elapsed() < Duration::from_secs(45));
            let busy_turns = st_mem
                .active_turns
                .lock()
                .ok()
                .is_some_and(|m| !m.is_empty());
            let mem_on_cpu_ollama = st_mem
                .roles
                .as_ref()
                .and_then(|r| r.selected("memory_write").ok())
                .is_some_and(|opt| opt.transport == "ollama");
            if mem_on_cpu_ollama && (busy_turns || recent_chat) {
                continue;
            }
            let _guard = st_mem.worker_lock.lock().await;
            let cap = mem_on_cpu_ollama.then_some(1);
            if let Some(ref mem) = st_mem.memory {
                let mem_c = Arc::clone(mem);
                let _ = tokio::task::spawn_blocking(move || {
                    mem_c.flush_pending(cap);
                    mem_c.settle(false);
                })
                .await;
            }
        }
    });
}

// ---------------- Turn Execution Pipeline ---------------- //

struct TurnRequest {
    sid: String,
    text: String,
    my_partial: String,
    turn_id: String,
    context: String,
    speculative: bool,
    origin: OriginInfo,
    channel: String,
    voice: bool,
    proactive: bool,
}

async fn emit_to_sid(st: &BrainState, sid: &str, event: &str, payload: &Value) {
    let io_opt = st.io_handle.read().ok().and_then(|g| g.clone());
    if let Some(io) = io_opt {
        if let Some(sock) = io.of("/").and_then(|ns| {
            let sid_parsed = sid.parse().ok()?;
            ns.get_socket(sid_parsed)
        }) {
            let _ = sock.emit(event, payload);
        } else {
            let _ = io.emit(event, payload).await;
        }
    }
}

async fn run_turn(st: Arc<BrainState>, req: TurnRequest) {
    let cancel = Arc::new(AtomicBool::new(false));
    let protected = Arc::new(AtomicBool::new(false));
    let committed = Arc::new(AtomicBool::new(!req.speculative));
    let reason = Arc::new(RwLock::new(None::<String>));

    let is_dup = {
        let Ok(mut active) = st.active_turns.lock() else {
            return;
        };
        if active.contains_key(&req.turn_id) {
            true
        } else {
            // Interrupt previous unprotected turns of same sid
            for entry in active.values() {
                if entry.sid == req.sid && !entry.protected.load(Ordering::SeqCst) {
                    entry.cancel.store(true, Ordering::SeqCst);
                }
            }
            active.insert(
                req.turn_id.clone(),
                ActiveTurn {
                    turn_id: req.turn_id.clone(),
                    sid: req.sid.clone(),
                    cancel: Arc::clone(&cancel),
                    protected: Arc::clone(&protected),
                    committed: Arc::clone(&committed),
                    speculative: req.speculative,
                    reason: Arc::clone(&reason),
                },
            );
            false
        }
    };
    if is_dup {
        emit_to_sid(&st, &req.sid, "busy", &json!({"turn_id": req.turn_id})).await;
        return;
    }

    let origin_val = serde_json::to_value(&req.origin).unwrap_or(Value::Null);
    emit_to_sid(
        &st,
        &req.sid,
        "begin",
        &json!({"turn_id": req.turn_id, "origin": origin_val, "proactive": req.proactive}),
    )
    .await;

    let result = execute_turn_stages(&st, &req, &cancel, &committed, &origin_val).await;

    {
        if let Ok(mut active) = st.active_turns.lock() {
            active.remove(&req.turn_id);
        }
    }

    if cancel.load(Ordering::SeqCst) {
        emit_to_sid(
            &st,
            &req.sid,
            "dropped",
            &json!({"turn_id": req.turn_id, "origin": origin_val}),
        )
        .await;
        return;
    }

    if let Err(err_msg) = result {
        emit_to_sid(
            &st,
            &req.sid,
            "error",
            &json!({"turn_id": req.turn_id, "message": err_msg, "origin": origin_val}),
        )
        .await;
        emit_to_sid(
            &st,
            &req.sid,
            "end",
            &json!({"turn_id": req.turn_id, "origin": origin_val, "proactive": req.proactive}),
        )
        .await;
        return;
    }

    emit_to_sid(
        &st,
        &req.sid,
        "end",
        &json!({"turn_id": req.turn_id, "origin": origin_val, "proactive": req.proactive}),
    )
    .await;
}

async fn execute_turn_stages(
    st: &Arc<BrainState>,
    req: &TurnRequest,
    cancel: &Arc<AtomicBool>,
    committed: &Arc<AtomicBool>,
    origin_val: &Value,
) -> Result<(), String> {
    let Some(ref roles) = st.roles else {
        return Err("No model roles loaded.".into());
    };
    let build_cfg = st
        .build_cfg
        .read()
        .ok()
        .map(|g| g.clone())
        .unwrap_or_else(|| json!({}));
    let user_name = build_cfg
        .get("user_name")
        .and_then(Value::as_str)
        .unwrap_or("User")
        .to_string();
    let city = build_cfg
        .get("city")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let persona_name = build_cfg
        .get("persona_name")
        .and_then(Value::as_str)
        .unwrap_or("Amika")
        .to_string();
    let tz_name = build_cfg
        .get("timezone")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_TIMEZONE)
        .to_string();
    let audience = audience_of_origin(Some(&req.origin)).to_string();
    let templates = st
        .templates
        .read()
        .map(|t| t.clone())
        .map_err(|_| "templates lock".to_string())?;

    let is_text_channel = !req.channel.is_empty();
    let voice_out = req.voice && !is_text_channel;
    let detected = detect_lang(&req.text).unwrap_or("zh");
    let now_local = local_now_string(&tz_name);

    // Retrieve memory block if remembered/recallable
    let mem_block = if let Some(ref mem) = st.memory {
        let m_c = Arc::clone(mem);
        let q = req.text.clone();
        let now_l = now_local.clone();
        let uname = user_name.clone();
        let dlang = detected.to_string();
        let aud = audience.clone();
        let spks = vec![req.origin.speaker.id.clone()];
        tokio::task::spawn_blocking(move || {
            m_c.retrieve(RuntimeRetrieveOpts {
                query: &q,
                exclude_ids: &BTreeSet::new(),
                now_local: Some(&now_l),
                user_name: &uname,
                lang: &dlang,
                audience: &aud,
                speakers: &spks,
            })
            .map(|r| r.text)
            .unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    } else {
        String::new()
    };

    let cap_third = if let Some(ref hub) = st.tools {
        hub.capability_block("third", &user_name).await
    } else {
        None
    };
    let cap_self = if let Some(ref hub) = st.tools {
        hub.capability_block("self", &user_name).await
    } else {
        None
    };

    let history_block = st.recent_history_block(&user_name, 16);
    let mut user_clean = req.text.clone();
    if !req.my_partial.trim().is_empty() {
        user_clean.push_str(&format!("\n[刚才我说到一半被打断：{0}]", req.my_partial));
    }

    // 1. Surface phase
    let surface_opt = roles.selected("surface")?;
    let full_prompt_override = build_cfg.get("full_prompt").and_then(Value::as_bool) == Some(true);
    let use_compact_cpu = roles.uses_compact_prompt(&surface_opt) && !full_prompt_override;
    let surf_msgs = if use_compact_cpu {
        let hist_short = st.recent_history_block(&user_name, 6);
        compact_cpu_surface_messages(CompactSurfaceArgs {
            persona_name: &persona_name,
            user_name: &user_name,
            city: &city,
            now_local: &now_local,
            memories_block: &mem_block,
            history_block: &hist_short,
            cap_block: cap_self.as_deref().unwrap_or(""),
            extra_context: req.context.trim(),
            user_clean: &user_clean,
        })
    } else {
        let mut surf_parts = build_surface_prompt(
            &templates,
            SurfacePromptArgs {
                tz_name: &tz_name,
                user_name: &user_name,
                city: &city,
                audience: &audience,
                memories_block: &mem_block,
                history_block: &history_block,
                detected_lang: detected,
                user_clean: &user_clean,
            },
        );
        if let Some(ref cap) = cap_self {
            surf_parts = inject_block_near_history(&surf_parts, cap, false);
        }
        if !req.context.trim().is_empty() {
            surf_parts = inject_block_near_history(&surf_parts, &req.context, false);
        }
        parts_to_messages(&surf_parts)
    };
    let surf_timeout = if matches!(surface_opt.transport.as_str(), "ollama" | "openai_compat") {
        Duration::from_secs(180)
    } else {
        Duration::from_secs(45)
    };

    let (stx, mut srx) = mpsc::unbounded_channel::<String>();
    let sid_c = req.sid.clone();
    let tid_c = req.turn_id.clone();
    let st_c = Arc::clone(st);
    let stream_task = tokio::spawn(async move {
        let mut raw = String::new();
        while let Some(chunk) = srx.recv().await {
            raw.push_str(&chunk);
            emit_to_sid(
                &st_c,
                &sid_c,
                "surface_chunk",
                &json!({"turn_id": tid_c, "text": chunk}),
            )
            .await;
        }
        raw
    });

    let surf_rcpt = roles
        .execute_chat_with_fallback(ChatRequest {
            http: &st.http,
            opt: &surface_opt,
            messages: surf_msgs,
            phase: "surface",
            turn_id: &req.turn_id,
            stream: true,
            json_mode: false,
            timeout: surf_timeout,
            cancel: Arc::clone(cancel),
            chunk_tx: Some(stx),
        })
        .await?;

    let surface_raw = stream_task.await.unwrap_or_default();
    if cancel.load(Ordering::SeqCst) || surf_rcpt.status == "cancelled" {
        return Ok(());
    }

    let surf_parsed = parse_surface(&surface_raw);
    let surf_clean = strip_controls(&surf_parsed.reply);
    let (lang_code, lang_reason) = reply_lang(&surf_parsed.reply, Some(&req.text));
    let surf_mode = if surf_parsed.mode.is_empty() {
        "say+think"
    } else {
        surf_parsed.mode.as_str()
    };
    let tone = if surf_parsed.tone.is_empty() {
        DEFAULT_EMOTION
    } else {
        surf_parsed.tone.as_str()
    };

    emit_to_sid(
        st,
        &req.sid,
        "surface_done",
        &json!({
            "turn_id": req.turn_id,
            "reply": surf_clean,
            "mode": surf_mode,
            "tone": tone,
            "status": surf_parsed.status,
            "reply_lang": lang_code,
            "origin": origin_val,
        }),
    )
    .await;

    // Wait for commit if speculative
    if req.speculative {
        let wait_deadline = Instant::now() + Duration::from_secs(10);
        while !committed.load(Ordering::SeqCst) && !cancel.load(Ordering::SeqCst) {
            if Instant::now() >= wait_deadline {
                cancel.store(true, Ordering::SeqCst);
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    if cancel.load(Ordering::SeqCst) {
        return Ok(());
    }

    // 2. Deep phase (if mode isn't pure "say")
    let mut deep_speech = String::new();
    let mut deep_thought = String::new();
    let mut deep_tone = tone.to_string();

    if surf_mode != "say" {
        let deep_opt = roles.selected("deep")?;
        let blurt = if surf_clean.is_empty() {
            None
        } else {
            Some(surf_clean.as_str())
        };
        let deep_msgs = if roles.uses_compact_prompt(&deep_opt) && !full_prompt_override {
            let hist_short = st.recent_history_block(&user_name, 8);
            let cap_block = cap_third.as_deref().or(cap_self.as_deref()).unwrap_or("");
            compact_deep_messages(CompactDeepArgs {
                persona_name: &persona_name,
                user_name: &user_name,
                city: &city,
                now_local: &now_local,
                memories_block: &mem_block,
                history_block: &hist_short,
                cap_block,
                extra_context: req.context.trim(),
                user_clean: &user_clean,
                blurt,
                reply_lang: lang_code.unwrap_or(detected),
            })
        } else {
            let mut deep_parts = build_deep_prompt(
                &templates,
                DeepPromptArgs {
                    tz_name: &tz_name,
                    user_name: &user_name,
                    city: &city,
                    audience: &audience,
                    memories_block: &mem_block,
                    history_block: &history_block,
                    user_field: &user_clean,
                    blurted_reply: blurt,
                    reply_lang: lang_code,
                    reply_lang_reason: lang_reason,
                    pending_mind_block: "",
                    is_text_channel,
                    voice_out,
                },
            );
            if let Some(ref cap) = cap_third.or(cap_self) {
                deep_parts = inject_block_near_history(&deep_parts, cap, false);
            }
            if !req.context.trim().is_empty() {
                deep_parts = inject_block_near_history(&deep_parts, &req.context, false);
            }
            parts_to_messages(&deep_parts)
        };

        let (dtx, mut drx) = mpsc::unbounded_channel::<String>();
        let sid_d = req.sid.clone();
        let tid_d = req.turn_id.clone();
        let st_d = Arc::clone(st);
        let deep_stream_task = tokio::spawn(async move {
            let mut raw = String::new();
            while let Some(chunk) = drx.recv().await {
                raw.push_str(&chunk);
                emit_to_sid(
                    &st_d,
                    &sid_d,
                    "deep_chunk",
                    &json!({"turn_id": tid_d, "text": chunk}),
                )
                .await;
            }
            raw
        });

        let deep_timeout = if matches!(deep_opt.transport.as_str(), "ollama" | "openai_compat") {
            Duration::from_secs(300)
        } else {
            Duration::from_secs(90)
        };
        let deep_rcpt = roles
            .execute_chat_with_fallback(ChatRequest {
                http: &st.http,
                opt: &deep_opt,
                messages: deep_msgs,
                phase: "deep",
                turn_id: &req.turn_id,
                stream: true,
                json_mode: false,
                timeout: deep_timeout,
                cancel: Arc::clone(cancel),
                chunk_tx: Some(dtx),
            })
            .await?;

        let deep_raw = deep_stream_task.await.unwrap_or_default();
        if cancel.load(Ordering::SeqCst) || deep_rcpt.status == "cancelled" {
            return Ok(());
        }

        let repeat_on = repeat_filter_on();
        let blurt_opt = if surf_clean.is_empty() {
            None
        } else {
            Some(surf_clean.as_str())
        };
        let extracted = extract_deep(&deep_raw, blurt_opt, Some(repeat_on));
        let needs_help = HELP_RE.is_match(&deep_raw);
        let mut speech_clean = sanitize_speech(&extracted.speech);
        let said_vec = vec![surf_clean.clone()];
        if repeat_on
            && !surf_clean.is_empty()
            && opening_repeats(&speech_clean, &said_vec) == Some(true)
        {
            speech_clean = dedupe_blurt(&speech_clean, blurt_opt, Some(repeat_on));
        }
        deep_speech = strip_controls(&speech_clean);
        deep_thought = extracted.thought;
        if let Some(last_seg) = extracted.segments.last()
            && !last_seg.tone.is_empty()
        {
            deep_tone = last_seg.tone.clone();
        }

        emit_to_sid(
            st,
            &req.sid,
            "deep_done",
            &json!({
                "turn_id": req.turn_id,
                "speech": deep_speech,
                "thought": deep_thought,
                "tone": deep_tone,
                "continue": false,
                "help": needs_help,
                "reply_lang": lang_code,
                "origin": origin_val,
            }),
        )
        .await;
    }

    // 3. Persist conversation turn
    {
        if let Ok(mut h) = st.history.lock() {
            h.push(json!({
                "turn_id": req.turn_id,
                "ts": now_iso_utc(),
                "user": req.text,
                "surface": surf_clean,
                "deep_speech": deep_speech,
                "deep_thought": deep_thought,
                "tone": deep_tone,
                "origin": origin_val,
            }));
            if h.len() > 200 {
                let drop_n = h.len() - 200;
                h.drain(0..drop_n);
            }
        }
        st.save_history();
    }

    let combined_spoken = if !surf_clean.is_empty() && !deep_speech.is_empty() {
        format!("{surf_clean} {deep_speech}")
    } else if !deep_speech.is_empty() {
        deep_speech.clone()
    } else {
        surf_clean.clone()
    };

    // 4. Archive to evidence memory if allowed by origin policy
    if remembered(Some(&req.origin))
        && let Some(ref mem) = st.memory
    {
        let ev = MemoryEvent {
            id: req.turn_id.clone(),
            time: now_iso_utc(),
            user: req.text.clone(),
            assistant: combined_spoken.clone(),
            source_kind: "conversation".into(),
            cue: String::new(),
            origin: Some(req.origin.clone()),
        };
        let _spk_display = speaker_name(Some(&req.origin), &user_name, &persona_name);
        let epoch = st.work_epoch.load(Ordering::SeqCst);
        let mem_c = Arc::clone(mem);
        let _ = tokio::task::spawn_blocking(move || mem_c.archive(ev, Some(epoch))).await;
        st.trigger_memory_flush();
    }

    // 5. Post-speech tools clerk (fire-and-forget on completed turn)
    if let Some(ref hub) = st.tools {
        let st_t = Arc::clone(st);
        let hub_t = Arc::clone(hub);
        let tid_t = req.turn_id.clone();
        let ut_t = req.text.clone();
        let sp_t = combined_spoken;
        let th_t = deep_thought;
        let rl_t = lang_code.map(str::to_string);
        let uname_t = user_name;
        tokio::spawn(async move {
            let _ = hub_t
                .after_turn(
                    &st_t,
                    AfterTurnArgs {
                        turn_id: &tid_t,
                        user_text: &ut_t,
                        spoken: &sp_t,
                        thought: &th_t,
                        reply_lang: rl_t.as_deref(),
                        source_turn_id: None,
                        user_name: &uname_t,
                        prev_user_text: None,
                        recent_results: &[],
                    },
                )
                .await;
        });
    }

    Ok(())
}

struct CompactSurfaceArgs<'a> {
    persona_name: &'a str,
    user_name: &'a str,
    city: &'a str,
    now_local: &'a str,
    memories_block: &'a str,
    history_block: &'a str,
    cap_block: &'a str,
    extra_context: &'a str,
    user_clean: &'a str,
}

struct CompactDeepArgs<'a> {
    persona_name: &'a str,
    user_name: &'a str,
    city: &'a str,
    now_local: &'a str,
    memories_block: &'a str,
    history_block: &'a str,
    cap_block: &'a str,
    extra_context: &'a str,
    user_clean: &'a str,
    blurt: Option<&'a str>,
    reply_lang: &'a str,
}

fn append_compact_context(
    sys: &mut String,
    memories_block: &str,
    history_block: &str,
    cap_block: &str,
    extra_context: &str,
) {
    if !memories_block.trim().is_empty() {
        let mem_trim: String = memories_block.chars().take(900).collect();
        sys.push_str("\n\nMemories:\n");
        sys.push_str(&mem_trim);
    }
    if !history_block.trim().is_empty() {
        let hist_trim: String = history_block.chars().take(900).collect();
        sys.push_str("\n\nRecent conversation:\n");
        sys.push_str(&hist_trim);
    }
    if !cap_block.trim().is_empty() {
        let cap_trim: String = cap_block.chars().take(400).collect();
        sys.push_str("\n\nTools:\n");
        sys.push_str(&cap_trim);
    }
    if !extra_context.is_empty() {
        let ctx_trim: String = extra_context.chars().take(400).collect();
        sys.push_str("\n\nContext:\n");
        sys.push_str(&ctx_trim);
    }
}

fn compact_cpu_surface_messages(args: CompactSurfaceArgs<'_>) -> Vec<Value> {
    let place = if args.city.trim().is_empty() {
        "home"
    } else {
        args.city.trim()
    };
    let mut sys = format!(
        "You are {persona}, an affectionate, witty, lively anime shrine-maiden companion talking with {user} at {place} (local time: {now}).\n\
         Stay in character as {persona}: warm, natural, playful, attentive, never stiff or robotic.\n\
         Reply in 1 short spoken sentence (under 20 words) matching {user}'s language.\n\
         If the message appends a camera visual note like '(on the video call you can see: ...)' or '（你在视频中看到：...）', that IS your live webcam view—you CAN see them, so react naturally to what you see without ever saying you cannot see the video.\n\
         If {user} speaks Hindi (Devanagari or Hinglish), understand Hindi completely and reply warmly in Romanized Hinglish or simple English using Latin letters ONLY (never Devanagari script, so TTS voice pronounces cleanly).\n\
         If the question needs deeper thought, still give a quick natural reaction and set mode: say+think (otherwise mode: say).\n\
         Always output EXACTLY these 4 lines (no markdown, no extra text):\n\
         status: ok\n\
         mode: say\n\
         tone: <casual_happy|casual_smile|casual_shy|casual_teasing|casual_worried|casual_neutral|intimate_caring>\n\
         reply: <your spoken line>\n\
         Example:\n\
         status: ok\n\
         mode: say\n\
         tone: casual_happy\n\
         reply: Oh hey there! I'm doing great—what are you up to?",
        persona = args.persona_name,
        user = args.user_name,
        now = args.now_local,
    );
    append_compact_context(
        &mut sys,
        args.memories_block,
        args.history_block,
        args.cap_block,
        args.extra_context,
    );
    vec![
        json!({"role": "system", "content": sys}),
        json!({"role": "user", "content": args.user_clean}),
    ]
}

fn compact_deep_messages(args: CompactDeepArgs<'_>) -> Vec<Value> {
    let place = if args.city.trim().is_empty() {
        "home"
    } else {
        args.city.trim()
    };
    let say_tag = if args.blurt.is_some() {
        "我接着说："
    } else {
        "我说："
    };
    let mut sys = format!(
        "You are {persona}, an affectionate, witty, lively anime shrine-maiden companion talking with {user} at {place} (local time: {now}).\n\
         Respond naturally in spoken language matching {lang} (no markdown, 1-2 crisp spoken sentences).\n\
         If the message appends '(on the video call you can see: ...)' or '（你在视频中看到：...）', that IS your live webcam view—react to what you see directly rather than saying you cannot see the camera.\n\
         If {user} speaks Hindi or Hinglish (lang=hi), understand Hindi fully and answer in natural Romanized Hinglish or simple English using Latin letters ONLY (never Devanagari script).\n\
         Format strictly as:\n\
         我心想：<brief 1-sentence inner thought>\n\
         {say_tag}【casual_happy】<your spoken continuation to {user}>",
        persona = args.persona_name,
        user = args.user_name,
        now = args.now_local,
        lang = args.reply_lang,
    );
    if let Some(b) = args.blurt {
        sys.push_str("\nAlready said aloud:\n");
        sys.push_str(b);
    }
    append_compact_context(
        &mut sys,
        args.memories_block,
        args.history_block,
        args.cap_block,
        args.extra_context,
    );
    vec![
        json!({"role": "system", "content": sys}),
        json!({"role": "user", "content": args.user_clean}),
    ]
}

fn parts_to_messages(parts: &Value) -> Vec<Value> {
    let mut msgs = Vec::new();
    let sys = parts
        .get("system")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let static_p = parts
                .get("system_static")
                .or_else(|| parts.get("static_prefix"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let dyn_p = parts
                .get("system_dynamic")
                .or_else(|| parts.get("dynamic_suffix"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if static_p.is_empty() {
                dyn_p.to_string()
            } else if dyn_p.is_empty() {
                static_p.to_string()
            } else {
                format!("{static_p}{dyn_p}")
            }
        });
    if !sys.trim().is_empty() {
        msgs.push(json!({"role": "system", "content": sys}));
    }
    let uc = parts
        .get("user_content")
        .and_then(Value::as_str)
        .unwrap_or("");
    msgs.push(json!({"role": "user", "content": uc}));
    msgs
}

// ---------------- HTTP routes & Router ---------------- //

async fn handle_index() -> Redirect {
    let target =
        std::env::var("AMIKA_CHAT_URL").unwrap_or_else(|_| "http://localhost:52000".into());
    Redirect::temporary(&target)
}

async fn handle_evo_health() -> Json<Value> {
    Json(json!({
        "app": "OpenAmika",
        "component": "brain",
        "status": "ok",
        "features": ["origin"],
    }))
}

async fn handle_models(State(st): State<Arc<BrainState>>) -> Response {
    get_models(State(st)).await
}

async fn handle_consolidate() -> (StatusCode, Json<Value>) {
    (
        StatusCode::CONFLICT,
        Json(
            json!({"error": "Legacy consolidation is disabled; F evidence memory is written per turn."}),
        ),
    )
}

async fn handle_clear_memory() -> (StatusCode, Json<Value>) {
    (
        StatusCode::CONFLICT,
        Json(json!({"ok": false, "error": "Use the confirmed Build F wipe control."})),
    )
}

async fn get_persona_simple(State(st): State<Arc<BrainState>>) -> Json<Value> {
    let cfg = st
        .build_cfg
        .read()
        .ok()
        .map(|g| g.clone())
        .unwrap_or_else(|| json!({}));
    Json(json!({
        "ok": true,
        "user_name": cfg.get("user_name").and_then(Value::as_str).unwrap_or("User"),
        "persona_name": cfg.get("persona_name").and_then(Value::as_str).unwrap_or("Amika"),
        "timezone": cfg.get("timezone").and_then(Value::as_str).unwrap_or(DEFAULT_TIMEZONE),
        "city": cfg.get("city").and_then(Value::as_str).unwrap_or(""),
        "onboarded": cfg.get("onboarded").and_then(Value::as_bool).unwrap_or(false),
    }))
}

async fn post_persona_simple(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    post_persona_identity(State(st), headers, Json(body)).await
}

async fn get_ollama_status(State(st): State<Arc<BrainState>>) -> Response {
    let Some(ref roles) = st.roles else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tested model choices are not installed yet."})),
        )
            .into_response();
    };
    Json(roles.ollama_status(&st.http, true).await).into_response()
}

async fn post_ollama_detect(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(e) = check_action_headers(&headers, "ollama-detect") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response();
    }
    let Some(ref roles) = st.roles else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tested model choices are not installed yet."})),
        )
            .into_response();
    };
    let base = body
        .get("base_url")
        .and_then(Value::as_str)
        .unwrap_or("http://127.0.0.1:11434");
    let num_ctx = body
        .get("num_ctx")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    match roles.discover_ollama(&st.http, base, num_ctx).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response(),
    }
}

async fn post_ollama_use(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(e) = check_action_headers(&headers, "ollama-use") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response();
    }
    let Some(ref roles) = st.roles else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tested model choices are not installed yet."})),
        )
            .into_response();
    };
    if body.get("base_url").is_some() {
        let base_str = body.get("base_url").and_then(Value::as_str);
        if let Err(e) = ollama_base_url(base_str) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": e})),
            )
                .into_response();
        }
    }
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if model.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Specify model name."})),
        )
            .into_response();
    }
    let mut sel = BTreeMap::new();
    for &r in crate::providers::ROLES {
        sel.insert(r.to_string(), format!("{r}:ollama:{model}"));
    }
    match roles.set_selections(sel) {
        Ok(v) => Json(v).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response(),
    }
}

async fn get_compat_status(State(st): State<Arc<BrainState>>) -> Response {
    let Some(ref roles) = st.roles else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tested model choices are not installed yet."})),
        )
            .into_response();
    };
    Json(roles.compat_status(Some(&st.http), true).await).into_response()
}

async fn post_compat_detect(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(e) = check_action_headers(&headers, "compat-detect") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response();
    }
    let Some(ref roles) = st.roles else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tested model choices are not installed yet."})),
        )
            .into_response();
    };
    let base = body.get("base_url").and_then(Value::as_str);
    let key = body.get("api_key").and_then(Value::as_str);
    match roles.discover_compat(&st.http, base, key).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response(),
    }
}

async fn post_compat_use(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(e) = check_action_headers(&headers, "compat-use") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response();
    }
    let Some(ref roles) = st.roles else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tested model choices are not installed yet."})),
        )
            .into_response();
    };
    let mut sel = BTreeMap::new();
    if let Some(custom) = body.get("selections").and_then(Value::as_object) {
        for &r in crate::providers::ROLES {
            if let Some(raw) = custom.get(r).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                let key = if raw.contains(':') && raw.starts_with(&format!("{r}:")) {
                    raw.to_string()
                } else {
                    format!("{r}:compat:{raw}")
                };
                sel.insert(r.to_string(), key);
            }
        }
        if sel.len() != crate::providers::ROLES.len() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "Provide a model for each role: surface, deep, reflection, memory_write."})),
            )
                .into_response();
        }
    } else if body.get("mode").and_then(Value::as_str) == Some("split") {
        let status = roles.compat_status(None, false).await;
        let chat_models: Vec<String> = status
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| m.get("name").and_then(Value::as_str))
            .filter(|id| {
                let l = id.to_ascii_lowercase();
                !["whisper", "orpheus", "prompt-guard", "tts", "embed", "moderation", "safeguard", "guard"]
                    .iter()
                    .any(|kw| l.contains(kw))
            })
            .map(str::to_string)
            .collect();
        if chat_models.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "Detect chat models first."})),
            )
                .into_response();
        }
        let mut used = std::collections::HashSet::new();
        let pick = |prefs: &[&str], used: &mut std::collections::HashSet<String>| -> String {
            for p in prefs {
                if let Some(m) = chat_models.iter().find(|m| m.to_ascii_lowercase().contains(p) && !used.contains(*m)) {
                    used.insert(m.clone());
                    return m.clone();
                }
            }
            if let Some(m) = chat_models.iter().find(|m| !used.contains(*m)) {
                used.insert(m.clone());
                return m.clone();
            }
            chat_models[0].clone()
        };
        let deep = pick(&["qwen3.8-27b", "llama-3.3-70b", "qwen", "gemini-2.5-pro", "gemini-2.5-flash", "gpt-oss-120b"], &mut used);
        let memory_write = pick(&["llama-3.1-8b-instant", "gpt-oss-20b", "gemini-2.5-flash-lite", "qwen", "3b", "1.5b"], &mut used);
        let reflection = pick(&["gpt-oss-120b", "llama-3.3-70b", "qwen", "gemini-2.5-flash"], &mut used);
        let surface = pick(&["llama-3.1-8b-instant", "allam", "flash-lite", "flash", "8b", "7b", "0.5b", "gpt-oss-20b"], &mut used);
        sel.insert("deep".to_string(), format!("deep:compat:{deep}"));
        sel.insert("surface".to_string(), format!("surface:compat:{surface}"));
        sel.insert("reflection".to_string(), format!("reflection:compat:{reflection}"));
        sel.insert("memory_write".to_string(), format!("memory_write:compat:{memory_write}"));
    } else {
        let model = body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if model.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "Specify model id, mode=split, or selections map."})),
            )
                .into_response();
        }
        for &r in crate::providers::ROLES {
            sel.insert(r.to_string(), format!("{r}:compat:{model}"));
        }
    }
    match roles.set_selections(sel) {
        Ok(v) => Json(v).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response(),
    }
}

async fn get_openrouter_free_status(State(st): State<Arc<BrainState>>) -> Response {
    let Some(ref roles) = st.roles else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tested model choices are not installed yet."})),
        )
            .into_response();
    };
    Json(roles.openrouter_free_status().await).into_response()
}

async fn post_openrouter_free_detect(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = check_action_headers(&headers, "openrouter-free-detect") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response();
    }
    let Some(ref roles) = st.roles else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tested model choices are not installed yet."})),
        )
            .into_response();
    };
    match roles.discover_openrouter_free(&st.http).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response(),
    }
}

async fn post_openrouter_free_use(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(e) = check_action_headers(&headers, "openrouter-free-use") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response();
    }
    let Some(ref roles) = st.roles else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tested model choices are not installed yet."})),
        )
            .into_response();
    };
    let model = body.get("model").and_then(Value::as_str).unwrap_or("");
    let mode = body.get("mode").and_then(Value::as_str).unwrap_or("all");
    match roles.use_openrouter_free(model, mode) {
        Ok(v) => Json(v).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response(),
    }
}

pub fn build_router(st: Arc<BrainState>) -> Router {
    let (sio_layer, io) = SocketIo::builder()
        .max_payload(8 * 1024 * 1024)
        .build_layer();

    if let Ok(mut g) = st.io_handle.write() {
        *g = Some(io.clone());
    }

    let st_sio = Arc::clone(&st);
    io.ns("/", move |socket: SocketRef| {
        let st = Arc::clone(&st_sio);
        async move {
            let sid = socket.id.to_string();
            if let Ok(mut g) = st.last_sid.write() {
                *g = Some(sid.clone());
            }
            st.touch_activity();

            let st_disc = Arc::clone(&st);
            let sid_disc = sid.clone();
            socket.on_disconnect(move |_: SocketRef| {
                let st = Arc::clone(&st_disc);
                let sid = sid_disc.clone();
                async move {
                    if let Ok(mut g) = st.last_sid.write()
                        && g.as_deref() == Some(&sid)
                    {
                        *g = None;
                    }
                    if let Ok(g) = st.active_turns.lock() {
                        for entry in g.values() {
                            if entry.sid == sid {
                                entry.cancel.store(true, Ordering::SeqCst);
                                if let Ok(mut r) = entry.reason.write()
                                    && r.is_none()
                                {
                                    *r = Some("discard".into());
                                }
                            }
                        }
                    }
                }
            });

            let st_msg = Arc::clone(&st);
            socket.on(
                "message",
                async move |sock: SocketRef, TryData::<Value>(data_res)| {
                    let st = Arc::clone(&st_msg);
                    let sid = sock.id.to_string();
                    let data = data_res.unwrap_or(Value::Null);
                    let origin =
                        parse_origin(data.get("origin")).unwrap_or_else(OriginInfo::unknown);
                    let channel = data
                        .get("channel")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_lowercase();
                    let voice = data.get("voice").and_then(Value::as_bool) != Some(false);
                    if audience_of_origin(Some(&origin)) == OWNER {
                        if let Ok(mut g) = st.last_sid.write() {
                            *g = Some(sid.clone());
                        }
                        if let Ok(mut m) = st.client_channels.write() {
                            if m.len() >= 64
                                && let Some(first_k) = m.keys().next().cloned()
                            {
                                m.remove(&first_k);
                            }
                            m.insert(sid.clone(), (channel.clone(), voice));
                        }
                        st.touch_activity();
                    }
                    let text = data
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let tid = data
                        .get("turn_id")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| {
                            format!("t-{}", st.turn_seq.fetch_add(1, Ordering::SeqCst))
                        });
                    if text.is_empty() {
                        let _ =
                            sock.emit("error", &json!({"message": "text 必填", "turn_id": tid}));
                        return;
                    }
                    let my_partial = data
                        .get("my_partial")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let req = TurnRequest {
                        sid,
                        text,
                        my_partial,
                        turn_id: tid,
                        context: data
                            .get("context")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        speculative: data.get("speculative").and_then(Value::as_bool) == Some(true),
                        origin,
                        channel,
                        voice,
                        proactive: false,
                    };
                    tokio::spawn(run_turn(st, req));
                },
            );

            let st_inj = Arc::clone(&st);
            socket.on(
                "inject",
                async move |sock: SocketRef, TryData::<Value>(data_res), ack: AckSender| {
                    let st = Arc::clone(&st_inj);
                    let sid = sock.id.to_string();
                    if let Ok(mut g) = st.last_sid.write() {
                        *g = Some(sid.clone());
                    }
                    st.touch_activity();
                    let data = data_res.unwrap_or(Value::Null);
                    let note = data
                        .get("text")
                        .or_else(|| data.get("note"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if note.is_empty() {
                        let _ = ack.send(&json!({"ok": false}));
                        return;
                    }
                    let tid = data
                        .get("turn_id")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| {
                            format!("inj-{}", st.turn_seq.fetch_add(1, Ordering::SeqCst))
                        });
                    let tid_ret = tid.clone();
                    let req = TurnRequest {
                        sid,
                        text: note,
                        my_partial: String::new(),
                        turn_id: tid,
                        context: data
                            .get("context")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        speculative: false,
                        origin: OriginInfo::unknown(),
                        channel: String::new(),
                        voice: true,
                        proactive: true,
                    };
                    tokio::spawn(run_turn(st, req));
                    let _ = ack.send(&json!({"ok": true, "turn_id": tid_ret}));
                },
            );

            let st_prot = Arc::clone(&st);
            socket.on(
                "protect",
                async move |sock: SocketRef, _data: TryData<Value>, ack: AckSender| {
                    let sid = sock.id.to_string();
                    let mut protected_any = false;
                    if let Ok(g) = st_prot.active_turns.lock() {
                        for entry in g.values() {
                            if entry.sid == sid {
                                entry.protected.store(true, Ordering::SeqCst);
                                protected_any = true;
                            }
                        }
                    }
                    let _ = ack.send(&json!({"ok": protected_any}));
                },
            );

            let st_com = Arc::clone(&st);
            socket.on(
                "commit",
                async move |_: SocketRef, TryData::<Value>(data_res), ack: AckSender| {
                    let data = data_res.unwrap_or(Value::Null);
                    let tid = data
                        .get("turn_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    let mut ok = false;
                    if !tid.is_empty()
                        && let Ok(g) = st_com.active_turns.lock()
                        && let Some(entry) = g.get(tid)
                    {
                        entry.committed.store(true, Ordering::SeqCst);
                        ok = true;
                    }
                    let _ = ack.send(&json!({"ok": ok}));
                },
            );

            socket.on(
                "speech_done",
                async move |_: SocketRef, _data: TryData<Value>, ack: AckSender| {
                    let _ = ack.send(&json!({"ok": true}));
                },
            );
        }
    });

    Router::new()
        .route("/", get(handle_index))
        .route("/api/evo/health", get(handle_evo_health))
        .route("/api/models", get(handle_models))
        .route("/api/consolidate", post(handle_consolidate))
        .route("/api/clear_memory", post(handle_clear_memory))
        .route("/api/build_f/advise", post(post_advise))
        .route("/api/build_f/persona", get(get_persona))
        .route("/api/build_f/persona/save", post(post_persona_save))
        .route(
            "/api/build_f/persona/simple",
            get(get_persona_simple).post(post_persona_simple),
        )
        .route("/api/build_f/persona/identity", post(post_persona_identity))
        .route(
            "/api/build_f/openrouter_key",
            get(get_openrouter_key).post(post_openrouter_key),
        )
        .route("/api/build_f/ollama", get(get_ollama_status))
        .route("/api/build_f/ollama/detect", post(post_ollama_detect))
        .route("/api/build_f/ollama/use", post(post_ollama_use))
        .route("/api/build_f/compat", get(get_compat_status))
        .route("/api/build_f/compat/detect", post(post_compat_detect))
        .route("/api/build_f/compat/use", post(post_compat_use))
        .route("/api/build_f/meter/reset", post(post_meter_reset))
        .route("/api/build_f/models", get(get_models).post(post_models))
        .route("/api/build_f/preset", get(get_preset).post(post_preset))
        .route("/api/build_f/unlock", post(post_unlock))
        .route(
            "/api/build_f/conversation",
            get(get_conversation).post(post_conversation),
        )
        .route("/api/build_f/memory/requeue", post(post_requeue))
        .route(
            "/api/build_f/openrouter/catalog",
            get(get_openrouter_catalog),
        )
        .route(
            "/api/build_f/openrouter/free",
            get(get_openrouter_free_status),
        )
        .route(
            "/api/build_f/openrouter/free/detect",
            post(post_openrouter_free_detect),
        )
        .route(
            "/api/build_f/openrouter/free/use",
            post(post_openrouter_free_use),
        )
        .route("/api/build_f/wipe", post(post_wipe))
        .route("/api/build_f/forget", post(post_forget))
        .route("/api/build_f/reset", post(post_reset_all))
        .route("/api/build_f/status", get(get_status))
        .route("/api/build_f/tools", get(get_tools))
        .route("/api/build_f/tools/config", post(post_tools_config))
        .route("/api/build_f/tools/start", post(post_tools_start))
        .route("/api/build_f/tools/test", post(post_tools_test))
        .route("/api/build_f/iot/disclaimer", post(post_iot_disclaimer))
        .route("/api/build_f/iot", get(get_iot_panel))
        .route("/api/build_f/iot/device", post(post_iot_device))
        .route("/api/build_f/iot/pairing", post(post_iot_pairing))
        .route("/api/build_f/tools/approve", post(post_tools_approve))
        .route("/api/build_f/tools/dismiss", post(post_tools_dismiss))
        .route("/api/build_f/tools/job", post(post_tools_job))
        .with_state(Arc::clone(&st))
        .layer(sio_layer)
        .layer(middleware::from_fn_with_state(
            Arc::new(LocalLogState::default()),
            local_only_middleware,
        ))
}

pub struct BrainServer;

pub async fn serve(cfg: BrainConfig) -> Result<(), String> {
    let addr: SocketAddr = format!("{}:{}", cfg.host, cfg.port)
        .parse()
        .map_err(|e| format!("invalid listen addr: {e}"))?;
    let state = BrainState::open(cfg)?;
    spawn_background_workers(Arc::clone(&state));
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("bind {addr}: {e}"))?;
    println!("[brain] listening on http://{addr}");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .map_err(|e| format!("axum serve error: {e}"))
}

fn load_array_file(path: &Path, key: &str) -> Vec<Value> {
    if !path.is_file() {
        return Vec::new();
    }
    read_json::<Value>(path)
        .ok()
        .and_then(|v| v.get(key).and_then(Value::as_array).cloned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn brain_router_health_and_local_guard_work() {
        let dir = tempfile::tempdir().unwrap();
        let brain_dir = dir.path().join("brain");
        fs::create_dir_all(brain_dir.join("memories")).unwrap();
        fs::create_dir_all(dir.path().join("config")).unwrap();
        fs::write(
            dir.path().join("config").join("build_f.json"),
            r#"{"persona_name":"Amika","user_name":"Owner","embedding_provider":"local"}"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("config").join("pricing.json"),
            r#"{"models":{}}"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("config").join("llm_roles.json"),
            r#"{"selections":{"surface":"ollama:qwen","deep":"ollama:qwen","reflection":"ollama:qwen","memory_write":"ollama:qwen"},"presets":[]}"#,
        )
        .unwrap();
        fs::write(brain_dir.join("例子.txt"), "{{time}}\n{{user_name}}\n").unwrap();
        fs::write(brain_dir.join("表层.txt"), "{{user_clean}}\n").unwrap();
        fs::write(brain_dir.join("思考.txt"), "{{thinking}}\n").unwrap();
        fs::write(brain_dir.join("scenes.json"), r#"{"deep":{},"surface":{}}"#).unwrap();

        let cfg = BrainConfig::from_root(dir.path());
        let st = BrainState::open(cfg).unwrap();
        let app = build_router(st);

        let mut req = Request::builder()
            .uri("/api/evo/health")
            .header("host", "127.0.0.1:5202")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(axum::extract::ConnectInfo(
            "127.0.0.1:45123".parse::<SocketAddr>().unwrap(),
        ));
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 8192).await.unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["status"], "ok");
        assert_eq!(v["features"], json!(["origin"]));

        // Non-local Host must be blocked by LocalOnlyMiddleware with 400
        let mut req_bad = Request::builder()
            .uri("/api/build_f/status")
            .header("host", "evil.example.com:5202")
            .body(Body::empty())
            .unwrap();
        req_bad.extensions_mut().insert(axum::extract::ConnectInfo(
            "127.0.0.1:45123".parse::<SocketAddr>().unwrap(),
        ));
        let resp_bad = app.oneshot(req_bad).await.unwrap();
        assert_eq!(resp_bad.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn parts_to_messages_and_compact_cpu_prompt_include_system() {
        let built = json!({
            "system_static": "Persona ",
            "system_dynamic": "Context",
            "system": "Persona Context",
            "user_content": "hi"
        });
        let msgs = parts_to_messages(&built);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[0]["content"], "Persona Context");
        assert_eq!(msgs[1]["content"], "hi");

        let compact = compact_cpu_surface_messages(CompactSurfaceArgs {
            persona_name: "Amika",
            user_name: "Alex",
            city: "Tokyo",
            now_local: "Thu 22:00",
            memories_block: "likes tea",
            history_block: "User: hey",
            cap_block: "",
            extra_context: "",
            user_clean: "hello",
        });
        assert_eq!(compact.len(), 2);
        let sys_txt = compact[0]["content"].as_str().unwrap_or("");
        assert!(sys_txt.contains("Amika"));
        assert!(sys_txt.contains("Alex"));
        assert!(sys_txt.contains("reply:"));

        let deep = compact_deep_messages(CompactDeepArgs {
            persona_name: "Amika",
            user_name: "Alex",
            city: "Tokyo",
            now_local: "Thu 22:00",
            memories_block: "likes tea",
            history_block: "User: hey",
            cap_block: "",
            extra_context: "",
            user_clean: "why is the sky blue?",
            blurt: Some("Ooh, good question!"),
            reply_lang: "en",
        });
        assert_eq!(deep.len(), 2);
        let deep_sys = deep[0]["content"].as_str().unwrap_or("");
        assert!(deep_sys.contains("我接着说："));
        assert!(deep_sys.contains("Ooh, good question!"));
    }
}
