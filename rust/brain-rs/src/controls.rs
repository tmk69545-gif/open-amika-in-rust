//! `f_controls.py` + `f_reset.py` — Runtime controls (`models`, `preset`, `unlock`, `conversation`,
//! `meter/reset`, `memory/requeue`, `openrouter/catalog`, `wipe`, `forget`, `reset`, `status`)
//! and offline `wipe_offline`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::engine::BrainState;
use crate::local::check_action_headers;
use crate::memory::{
    AutoRetryPolicy, MemoryConfig, MemoryRuntime, atomic_write_json, now_iso_utc, read_json,
};
use crate::providers::{ROLES, RoleManager};
use crate::usage::UsageMeter;

pub const SILENCE_REMARKS: &[&str] = &["off", "rare", "normal"];
pub const VOICE_TIMEOUT_LOW_MS: i64 = 500;
pub const VOICE_TIMEOUT_HIGH_MS: i64 = 120_000;
pub const DEFAULT_FIRST_AUDIO_MS: i64 = 2000;
pub const DEFAULT_SENTENCE_MS: i64 = 10_000;
pub const CATALOG_MAX_AGE_S: u64 = 1800;
pub const CONTEXT_FILES: &[&str] = &[
    "conversations.json",
    "consolidated.json",
    "thinking_log.json",
];

fn action_guard(headers: &HeaderMap, action: &str) -> Result<(), Response> {
    check_action_headers(headers, action).map_err(|e| {
        (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response()
    })
}

pub fn embedding_model(cfg: &Value) -> String {
    if let Some(m) = cfg
        .get("embedding_model")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return m.trim().to_string();
    }
    let provider = cfg
        .get("embedding_provider")
        .and_then(Value::as_str)
        .unwrap_or("gemini")
        .to_lowercase();
    if provider == "local" {
        "bge-m3-d768".into()
    } else {
        "gemini-embedding-2".into()
    }
}

pub fn silence_remarks_value(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).map(str::to_lowercase).as_deref() {
        Some("off") => "off",
        Some("rare") => "rare",
        Some("normal") => "normal",
        _ => "normal",
    }
}

fn read_build_cfg(root: &Path) -> Value {
    let p = root.join("config").join("build_f.json");
    if p.is_file() {
        read_json::<Value>(&p).unwrap_or_else(|_| json!({}))
    } else {
        json!({})
    }
}

pub fn voice_timeouts_from_doc(doc: &Value) -> (i64, i64) {
    let pick = |key: &str, default: i64| -> i64 {
        doc.get(key)
            .and_then(Value::as_i64)
            .filter(|v| (VOICE_TIMEOUT_LOW_MS..=VOICE_TIMEOUT_HIGH_MS).contains(v))
            .unwrap_or(default)
    };
    (
        pick("tts_first_audio_timeout_ms", DEFAULT_FIRST_AUDIO_MS),
        pick("tts_sentence_timeout_ms", DEFAULT_SENTENCE_MS),
    )
}

pub fn conversation_settings_from_state(st: &BrainState) -> Value {
    let cfg = read_build_cfg(&st.root);
    let silence = st
        .silence_remarks
        .read()
        .ok()
        .map(|s| silence_remarks_value(Some(&s)))
        .unwrap_or("normal");
    let factor = match silence {
        "off" => None,
        "rare" => Some(4),
        _ => Some(1),
    };
    let interval_s = factor.map(|f| st.idle_trigger_seconds * f);
    let repeat_filter = cfg.get("repeat_filter").and_then(Value::as_bool) != Some(false);
    let (first_ms, sent_ms) = voice_timeouts_from_doc(&cfg);
    json!({
        "ok": true,
        "silence_remarks": silence,
        "choices": SILENCE_REMARKS,
        "interval_s": interval_s,
        "repeat_filter": repeat_filter,
        "tts_first_audio_timeout_ms": first_ms,
        "tts_sentence_timeout_ms": sent_ms,
    })
}

pub async fn post_meter_reset(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = action_guard(&headers, "reset-meter") {
        return resp;
    }
    if body.get("action").and_then(Value::as_str) != Some("reset_display") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Explicit reset_display action required."})),
        )
            .into_response();
    }
    let _ = st.meter.retire_dead();
    match st.meter.reset_display() {
        Ok(win) => Json(json!({
            "ok": true,
            "display": win,
            "usage": st.meter.summary(12),
        }))
        .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response(),
    }
}

pub async fn get_models(State(st): State<Arc<BrainState>>) -> Response {
    let Some(ref roles) = st.roles else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tested model choices are not installed yet."})),
        )
            .into_response();
    };
    Json(roles.get_view()).into_response()
}

pub async fn post_models(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = action_guard(&headers, "select-models") {
        return resp;
    }
    let Some(ref roles) = st.roles else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tested model choices are not installed yet."})),
        )
            .into_response();
    };
    let force = body.get("force").and_then(Value::as_bool) == Some(true);
    let _ = st.meter.retire_dead();
    if force {
        let _ = st.meter.retire_all();
    } else if !st.meter.active_requests().is_empty() {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "busy": true,
                "active_requests": st.meter.active_requests(),
                "error": "A model call is currently in flight; wait a moment or confirm Unlock / force.",
            })),
        )
            .into_response();
    }
    let mut next = BTreeMap::new();
    let src = body.get("selections").unwrap_or(&body);
    let Some(obj) = src.as_object() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Model selections must be a JSON object."})),
        )
            .into_response();
    };
    for &r in ROLES {
        if let Some(val) = obj.get(r).and_then(Value::as_str) {
            next.insert(r.to_string(), val.to_string());
        }
    }
    match roles.set_selections(next) {
        Ok(view) => Json(view).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response(),
    }
}

pub async fn get_preset(State(st): State<Arc<BrainState>>) -> Response {
    let Some(ref roles) = st.roles else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tested model choices are not installed yet."})),
        )
            .into_response();
    };
    let doc = roles
        .document
        .read()
        .ok()
        .map(|d| d.clone())
        .unwrap_or_else(|| json!({}));
    Json(json!({
        "ok": true,
        "presets": doc.get("presets").cloned().unwrap_or_else(|| json!([])),
        "selections": roles.get_view().get("selections").cloned().unwrap_or_else(|| json!({})),
    }))
    .into_response()
}

pub async fn post_preset(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = action_guard(&headers, "apply-preset") {
        return resp;
    }
    let Some(ref roles) = st.roles else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Tested model choices are not installed yet."})),
        )
            .into_response();
    };
    let preset_name = body
        .get("preset")
        .or_else(|| body.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let provider = body
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if preset_name.is_none() && provider.is_none() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Send preset name or provider."})),
        )
            .into_response();
    }
    match roles.apply_preset(preset_name, provider) {
        Ok(view) => Json(view).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response(),
    }
}

pub async fn post_unlock(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = action_guard(&headers, "unlock") {
        return resp;
    }
    let force = body.get("force").and_then(Value::as_bool) == Some(true);
    let cancelled_turns = st.abort_all_active("unlock");
    let aborted_streams = st
        .roles
        .as_ref()
        .map(|r| r.abort_all_streams())
        .unwrap_or(0);
    let retired = if force {
        st.meter.retire_all()
    } else {
        st.meter.retire_dead()
    };
    let cleared_jobs = st
        .memory
        .as_ref()
        .map(|m| m.requeue_blocked(force, None))
        .unwrap_or_else(|| json!({"count": 0}));
    Json(json!({
        "ok": true,
        "cancelled_turns": cancelled_turns,
        "aborted_streams": aborted_streams,
        "retired_requests": retired.len(),
        "requeued": cleared_jobs,
    }))
    .into_response()
}

pub async fn get_conversation(State(st): State<Arc<BrainState>>) -> Json<Value> {
    Json(conversation_settings_from_state(&st))
}

pub async fn post_conversation(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = action_guard(&headers, "conversation") {
        return resp;
    }
    let Some(obj) = body.as_object() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "JSON object required"})),
        )
            .into_response();
    };
    let allowed = [
        "silence_remarks",
        "repeat_filter",
        "tts_first_audio_timeout_ms",
        "tts_sentence_timeout_ms",
    ];
    if obj.is_empty() || obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Only silence_remarks, repeat_filter, tts_first_audio_timeout_ms and tts_sentence_timeout_ms can be set here."})),
        )
            .into_response();
    }
    if let Some(sr) = obj.get("silence_remarks") {
        let Some(s) = sr.as_str().filter(|v| SILENCE_REMARKS.contains(v)) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "silence_remarks must be off, rare or normal."})),
            )
                .into_response();
        };
        if let Ok(mut g) = st.silence_remarks.write() {
            *g = s.to_string();
        }
    }
    if let Some(rf) = obj.get("repeat_filter")
        && !rf.is_boolean()
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "repeat_filter must be true or false."})),
        )
            .into_response();
    }
    for key in ["tts_first_audio_timeout_ms", "tts_sentence_timeout_ms"] {
        if let Some(val) = obj.get(key) {
            let valid = val
                .as_i64()
                .is_some_and(|n| (VOICE_TIMEOUT_LOW_MS..=VOICE_TIMEOUT_HIGH_MS).contains(&n));
            if !valid {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"ok": false, "error": format!("{key} must be a whole number of milliseconds from {VOICE_TIMEOUT_LOW_MS} to {VOICE_TIMEOUT_HIGH_MS}.")})),
                )
                    .into_response();
            }
        }
    }
    let cfg_path = st.root.join("config").join("build_f.json");
    let mut cfg = read_build_cfg(&st.root);
    if let Some(m) = cfg.as_object_mut() {
        for (k, v) in obj {
            m.insert(k.clone(), v.clone());
        }
    }
    let (first_ms, sent_ms) = voice_timeouts_from_doc(&cfg);
    if first_ms > sent_ms {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "tts_first_audio_timeout_ms cannot be longer than tts_sentence_timeout_ms."})),
        )
            .into_response();
    }
    if let Err(e) = atomic_write_json(&cfg_path, &cfg) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(
                json!({"ok": false, "error": format!("Could not write config/build_f.json: {e}")}),
            ),
        )
            .into_response();
    }
    if let Ok(mut g) = st.build_cfg.write() {
        *g = cfg;
    }
    Json(conversation_settings_from_state(&st)).into_response()
}

pub async fn post_requeue(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = action_guard(&headers, "requeue-memory") {
        return resp;
    }
    let Some(ref mem) = st.memory else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Memory runtime is not installed."})),
        )
            .into_response();
    };
    let force = body.get("force").and_then(Value::as_bool).unwrap_or(false);
    let max_jobs = body
        .get("max_jobs")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let res = mem.requeue_blocked(force, max_jobs);
    let count = res.get("count").and_then(Value::as_u64).unwrap_or(0);
    let started = count > 0;
    if started {
        st.trigger_memory_flush();
    }
    let mut out = res.as_object().cloned().unwrap_or_default();
    out.insert("ok".into(), json!(true));
    out.insert("flush_started".into(), json!(started));
    out.insert("memory".into(), mem.status());
    Json(Value::Object(out)).into_response()
}

type CatalogSnapshot = (
    Option<Instant>,
    Option<Vec<String>>,
    Option<String>,
    Option<String>,
);

pub struct CatalogCache {
    checked_at: Mutex<CatalogSnapshot>,
}

impl Default for CatalogCache {
    fn default() -> Self {
        Self::new()
    }
}

impl CatalogCache {
    pub fn new() -> Self {
        Self {
            checked_at: Mutex::new((None, None, None, None)),
        }
    }

    pub async fn status(&self, st: &BrainState, refresh: bool) -> Value {
        let Some(ref roles) = st.roles else {
            return json!({"ok": false, "error": "Tested model choices are not installed yet."});
        };
        let in_use = openrouter_models_in_use(roles);
        if in_use.is_empty() && !refresh {
            return json!({
                "ok": true,
                "checked": false,
                "missing": [],
                "preset": openrouter_preset_name(roles),
                "preset_missing": [],
                "error": Value::Null,
                "note": "no role runs on OpenRouter",
            });
        }
        let needs_fetch = {
            let g = self.checked_at.lock().ok();
            match g {
                Some(ref guard) => {
                    refresh
                        || guard.1.is_none()
                        || guard
                            .0
                            .is_none_or(|t| t.elapsed() > Duration::from_secs(CATALOG_MAX_AGE_S))
                }
                None => true,
            }
        };
        if needs_fetch {
            let res = fetch_openrouter_ids(&st.http).await;
            if let Ok(mut g) = self.checked_at.lock() {
                g.0 = Some(Instant::now());
                match res {
                    Ok(ids) => {
                        g.1 = Some(ids);
                        g.2 = None;
                        g.3 = Some(now_iso_utc());
                    }
                    Err(e) => {
                        g.2 = Some(e);
                    }
                }
            }
        }
        let (offered, err, checked_at) = {
            let Ok(g) = self.checked_at.lock() else {
                return json!({"ok": true, "checked": false, "missing": [], "error": "lock error"});
            };
            (g.1.clone(), g.2.clone(), g.3.clone())
        };
        let Some(ids) = offered else {
            return json!({
                "ok": true,
                "checked": false,
                "missing": [],
                "preset": openrouter_preset_name(roles),
                "preset_missing": [],
                "error": err,
            });
        };
        let missing: Vec<Value> = in_use
            .into_iter()
            .filter(|(_, m, slug)| {
                !ids.iter().any(|x| x == m)
                    && slug.as_ref().is_none_or(|s| !ids.iter().any(|x| x == s))
            })
            .map(|(role, model, _)| json!({"role": role, "model": model}))
            .collect();
        json!({
            "ok": true,
            "checked": true,
            "checked_at": checked_at,
            "missing": missing,
            "preset": openrouter_preset_name(roles),
            "preset_missing": [],
            "error": err,
        })
    }
}

fn openrouter_models_in_use(roles: &RoleManager) -> Vec<(String, String, Option<String>)> {
    let mut out = Vec::new();
    for &r in ROLES {
        if let Ok(opt) = roles.selected(r)
            && opt.transport == "openrouter"
        {
            out.push((r.to_string(), opt.model_id, None));
        }
    }
    out
}

fn openrouter_preset_name(roles: &RoleManager) -> Option<String> {
    let doc = roles.document.read().ok()?;
    let presets = doc.get("presets")?.as_array()?;
    presets.iter().find_map(|p| {
        if p.get("provider").and_then(Value::as_str) == Some("openrouter") {
            p.get("name").and_then(Value::as_str).map(str::to_string)
        } else {
            None
        }
    })
}

async fn fetch_openrouter_ids(http: &reqwest::Client) -> Result<Vec<String>, String> {
    let resp = http
        .get("https://openrouter.ai/api/v1/models")
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .map_err(|e| format!("OpenRouter catalog unavailable: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("catalog JSON: {e}"))?;
    Ok(body
        .get("data")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.get("id").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default())
}

pub async fn get_openrouter_catalog(
    State(st): State<Arc<BrainState>>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    let refresh = q.get("refresh").map(String::as_str) == Some("1");
    Json(st.catalog_cache.status(&st, refresh).await)
}

pub async fn post_wipe(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = action_guard(&headers, "wipe-memory") {
        return resp;
    }
    let conf = body
        .get("confirmation")
        .or_else(|| body.get("confirm"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if conf != "WIPE" {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Type WIPE to confirm."})),
        )
            .into_response();
    }
    let force = body.get("force").and_then(Value::as_bool).unwrap_or(false);
    let Some(ref mem) = st.memory else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Memory runtime is not installed."})),
        )
            .into_response();
    };
    if !force && !st.meter.active_requests().is_empty() {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "busy": true,
                "error": "Amika is currently answering or processing memory. Retry with force:true to stop work and wipe.",
                "active_requests": st.meter.active_requests(),
            })),
        )
            .into_response();
    }
    if force {
        st.abort_all_active("discard");
        if let Some(ref roles) = st.roles {
            roles.abort_all_streams();
        }
        let _ = st.meter.retire_all();
    }

    match perform_live_wipe(&st, mem) {
        Ok(res) => Json(res).into_response(),
        Err(e) => (StatusCode::CONFLICT, Json(json!({"ok": false, "error": e}))).into_response(),
    }
}

fn perform_live_wipe(st: &BrainState, mem: &MemoryRuntime) -> Result<Value, String> {
    let storage = st.root.join("memory_f");
    let backup_id = format!(
        "{}_{}",
        chrono::Utc::now().format("%Y%m%dT%H%M%SZ"),
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    );
    let backup_dir = storage.join("backups").join(&backup_id);
    fs::create_dir_all(backup_dir.join("brain_context"))
        .map_err(|e| format!("create backup dir: {e}"))?;
    let mem_dir = st.brain_dir.join("memories");
    for fname in CONTEXT_FILES {
        let src = mem_dir.join(fname);
        if src.is_file() {
            let _ = fs::copy(&src, backup_dir.join("brain_context").join(fname));
        }
    }
    mem.wipe(&backup_dir)?;
    st.clear_runtime_history();
    let _ = atomic_write_json(
        &backup_dir.join("reset_receipt.json"),
        &json!({
            "profile": mem.folder.file_name().and_then(|s| s.to_str()).unwrap_or("live"),
            "backup_id": backup_id,
            "phase": "complete",
            "confirmed_at": now_iso_utc(),
        }),
    );
    Ok(json!({
        "ok": true,
        "backup_id": backup_id,
        "memory": mem.status(),
        "usage": st.meter.summary(12),
    }))
}

pub async fn post_forget(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = action_guard(&headers, "forget-person") {
        return resp;
    }
    if body
        .get("confirmation")
        .or_else(|| body.get("confirm"))
        .and_then(Value::as_str)
        != Some("FORGET")
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Type FORGET to confirm."})),
        )
            .into_response();
    }
    let account = body
        .get("account")
        .or_else(|| body.get("speaker_account"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if account.is_empty() || !account.bytes().all(|b| b.is_ascii_digit()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Speaker account must be digits only."})),
        )
            .into_response();
    }
    let Some(ref mem) = st.memory else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "Memory runtime not installed."})),
        )
            .into_response();
    };
    let event_ids = st.prune_speaker_history(account);
    match mem.forget_speaker(account, &event_ids) {
        Ok(res) => {
            let mut out = res.as_object().cloned().unwrap_or_default();
            out.insert("ok".into(), json!(true));
            out.insert("memory".into(), mem.status());
            Json(Value::Object(out)).into_response()
        }
        Err(e) => (StatusCode::CONFLICT, Json(json!({"ok": false, "error": e}))).into_response(),
    }
}

pub async fn post_reset_all(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = action_guard(&headers, "reset-all") {
        return resp;
    }
    if body
        .get("confirmation")
        .or_else(|| body.get("confirm"))
        .and_then(Value::as_str)
        != Some("RESET")
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Type RESET to confirm."})),
        )
            .into_response();
    }
    let defaults_dir = st.brain_dir.join("defaults");
    if defaults_dir.is_dir() {
        for fname in ["scenes.json", "例子.txt", "表层.txt", "思考.txt"] {
            let src = defaults_dir.join(fname);
            if src.is_file() {
                let _ = fs::copy(&src, st.brain_dir.join(fname));
            }
        }
    }
    let _ = st.reload_templates();
    let cfg_path = st.root.join("config").join("build_f.json");
    let mut cfg = read_build_cfg(&st.root);
    if let Some(m) = cfg.as_object_mut() {
        m.insert("user_name".into(), json!("User"));
        m.insert("persona_name".into(), json!("Amika"));
        m.insert("city".into(), json!(""));
        m.insert("onboarded".into(), json!(false));
    }
    let _ = atomic_write_json(&cfg_path, &cfg);
    if let Ok(mut g) = st.build_cfg.write() {
        *g = cfg;
    }
    if let Some(ref mem) = st.memory {
        let _ = perform_live_wipe(&st, mem);
    } else {
        st.clear_runtime_history();
    }
    Json(json!({"ok": true, "reset": true})).into_response()
}

pub async fn get_status(State(st): State<Arc<BrainState>>) -> Response {
    let mem_status = st
        .memory
        .as_ref()
        .map(|m| m.status())
        .unwrap_or_else(|| json!({}));
    let models_view = st
        .roles
        .as_ref()
        .map(|r| r.get_view())
        .unwrap_or_else(|| json!({}));
    let ollama = match st.roles {
        Some(ref r) => r.ollama_status(&st.http, false).await,
        None => json!({}),
    };
    let compat = match st.roles {
        Some(ref r) => r.compat_status(Some(&st.http), false).await,
        None => json!({}),
    };
    let cfg = st
        .build_cfg
        .read()
        .ok()
        .map(|c| c.clone())
        .unwrap_or_else(|| json!({}));
    let tpl_report = st
        .templates
        .read()
        .ok()
        .map(|t| json!(t.check_report))
        .unwrap_or_else(|| json!({}));
    let or_present = st
        .roles
        .as_ref()
        .and_then(|r| r.resolve_openrouter_key())
        .is_some();

    let pricing = st
        .meter
        .pricing
        .read()
        .ok()
        .map(|p| p.clone())
        .unwrap_or_else(|| json!({}));

    Json(json!({
        "app": "OpenAmika",
        "ok": true,
        "memory": mem_status,
        "usage": st.meter.summary(12),
        "pricing": pricing,
        "models": models_view,
        "conversation": conversation_settings_from_state(&st),
        "ollama": ollama,
        "compat": compat,
        "tools": st.tools.as_ref().map(|t| t.status_payload()).unwrap_or_else(|| json!({})),
        "openrouter_key": {"present": or_present},
        "identity": {
            "user_name": cfg.get("user_name").cloned().unwrap_or(json!("User")),
            "persona_name": cfg.get("persona_name").cloned().unwrap_or(json!("Amika")),
            "timezone": cfg.get("timezone").cloned().unwrap_or(json!("UTC")),
            "city": cfg.get("city").cloned().unwrap_or(json!("")),
            "onboarded": cfg.get("onboarded").cloned().unwrap_or(json!(false)),
        },
        "template_check": tpl_report,
    }))
    .into_response()
}

pub fn wipe_offline(root: &Path, profile: Option<&str>) -> Result<Value, String> {
    let root = root.canonicalize().unwrap_or_else(|_| PathBuf::from(root));
    let storage = root.join("memory_f");
    let cfg = read_build_cfg(&root);
    let profile = profile
        .map(str::to_string)
        .or_else(|| {
            cfg.get("memory_profile")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "live".into());
    if !matches!(profile.as_str(), "live" | "validation") {
        return Err("Unexpected memory profile".into());
    }
    let pending = storage.join(format!("reset_pending_{profile}.json"));
    if pending.is_file() {
        return Err(format!(
            "an earlier wipe is unfinished ({}): start OpenAmika once, then run again",
            pending.display()
        ));
    }
    fs::create_dir_all(&storage).map_err(|e| format!("mkdir memory_f: {e}"))?;
    let emb = embedding_model(&cfg);
    let mem = MemoryRuntime::open(MemoryConfig {
        folder: storage.join(&profile),
        seed_path: Some(root.join("config").join("seed.json")),
        embedding_model: emb,
        persona_name: cfg
            .get("persona_name")
            .and_then(Value::as_str)
            .unwrap_or("Amika")
            .to_string(),
        budget_chars: 2800,
        fact_packets: 12,
        event_candidates: 8,
        max_jobs_per_flush: 6,
        auto_retry: AutoRetryPolicy::default(),
        persist_delay_s: 2.0,
        numpy_recall: true,
    })?;
    let backup_id = format!(
        "{}_{}",
        chrono::Utc::now().format("%Y%m%dT%H%M%SZ"),
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    );
    let backup = storage.join("backups").join(&backup_id);
    fs::create_dir_all(backup.join("brain_context")).map_err(|e| format!("mkdir backup: {e}"))?;
    let mem_dir = root.join("brain").join("memories");
    for fname in CONTEXT_FILES {
        let p = mem_dir.join(fname);
        if p.is_file() {
            let _ = fs::copy(&p, backup.join("brain_context").join(fname));
        }
    }
    let mut tx = json!({
        "profile": profile,
        "backup_id": backup_id,
        "phase": "prepared",
        "confirmed_at": now_iso_utc(),
        "offline": true,
    });
    atomic_write_json(&pending, &tx)?;
    mem.wipe(&backup)?;
    tx["phase"] = json!("memory_cleared");
    atomic_write_json(&pending, &tx)?;
    for fname in CONTEXT_FILES {
        let empty = match *fname {
            "conversations.json" => json!({"turns": []}),
            "thinking_log.json" => json!({"entries": []}),
            _ => json!({"memories": []}),
        };
        atomic_write_json(&mem_dir.join(fname), &empty)?;
    }
    tx["phase"] = json!("complete");
    atomic_write_json(&backup.join("reset_receipt.json"), &tx)?;
    let _ = fs::remove_file(&pending);
    let pricing_path = root.join("config").join("pricing.json");
    let pricing_val = if pricing_path.is_file() {
        read_json::<Value>(&pricing_path).unwrap_or_else(|_| json!({"models": {}}))
    } else {
        json!({"models": {}})
    };
    let retired = UsageMeter::open(storage.join("usage_ledger.json"), pricing_val, None, None)
        .map(|m| m.retire_dead())
        .unwrap_or_default();
    Ok(json!({
        "backup_id": backup_id,
        "backup_dir": backup.display().to_string(),
        "retired_requests": retired.len(),
    }))
}
