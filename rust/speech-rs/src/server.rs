//! Axum speech gateway router (`speech/api.py`), control proxies to Brain &
//! Messengers, `/api/tts_*`, `/api/voice_map*`, `/api/name_pronunciation`, `/api/pet*`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE, HOST};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use openamika_po_contract::emotion::{REGISTERS, VALID_EMOTIONS, register_emotions};
use openamika_scripts::assets::V1_IDS;
use reqwest::Client;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::cache::{
    first_time_guide_pending, get_avatar_banks, get_avatar_file, get_avatar_models,
    get_avatar_motions, get_flow, get_root, get_sfx_manifest, get_stage, get_stage_background,
    get_static, get_ui_about, get_ui_asset, get_ui_guide, get_ui_setup, get_ui_tools, get_ui_use,
    post_avatar_banks, post_stage, post_stage_background,
};
use crate::dialog::{
    DialogRegistry, VisionRelay, read_tts_timeouts_ms, tts_say_once, ws_camera, ws_dialog,
    ws_vlm_feed,
};
use crate::guard::{LocalGuardConfig, is_local_request, local_guard_middleware, same_origin_ok};
use crate::timeline::TimelineBook;
use crate::vad_asr::{
    AdaptiveEnergyVad, AsrBackend, IdleAsrBackend, VadDetector, detect_lang, post_asr,
};
use crate::voice::{
    SfxLibrary, VoiceAdapterStore, WordMapStore, default_voice_map, prefix_emotion, voice_text,
};

const APP_NAME: &str = "OpenAmika";

#[derive(Debug, Clone)]
pub struct SpeechPaths {
    pub root: PathBuf,
    pub ui_dir: PathBuf,
    pub static_dir: PathBuf,
    pub avatar_models_dir: PathBuf,
    pub stage_dir: PathBuf,
    pub wordmap_path: PathBuf,
    pub voice_map_path: PathBuf,
    pub preflight_path: PathBuf,
    pub tools_config_path: PathBuf,
}

impl SpeechPaths {
    pub fn from_root(root: PathBuf) -> Self {
        let speech_dir = root.join("speech");
        let avatar_dir = root.join("avatar");
        let config_dir = root.join("config");
        Self {
            ui_dir: root.join("ui"),
            static_dir: speech_dir.join("static"),
            avatar_models_dir: avatar_dir.join("models"),
            stage_dir: avatar_dir.join("stage"),
            wordmap_path: config_dir.join("word_replace.json"),
            voice_map_path: config_dir.join("voice_map.json"),
            preflight_path: root.join("logs").join("preflight.json"),
            tools_config_path: config_dir.join("tools.json"),
            root,
        }
    }
}

pub type VadFactory = Arc<dyn Fn() -> Box<dyn VadDetector> + Send + Sync>;

pub struct SpeechState {
    pub paths: SpeechPaths,
    pub hane_url: String,
    pub tts_url: String,
    pub tts_url_live: RwLock<String>,
    pub messengers_url: String,
    pub vlm_url: String,
    pub tts_character_id: String,
    pub tts_audio_format: String,
    pub http: Client,
    pub vad_factory: VadFactory,
    pub asr: Arc<dyn AsrBackend>,
    pub sfx: SfxLibrary,
    pub voice_adapter: VoiceAdapterStore,
    pub wordmap: WordMapStore,
    pub timeline: Mutex<TimelineBook>,
    pub vision: Arc<VisionRelay>,
    pub dialog_reg: DialogRegistry,
    pub wipe_lock: AtomicBool,
    pub messengers_lock: AtomicBool,
    pub assume_tls: bool,
    pub pet_exe: Option<PathBuf>,
    pub local_tts_child: Mutex<Option<std::process::Child>>,
}

pub type AppState = Arc<SpeechState>;

impl SpeechState {
    pub fn new(
        paths: SpeechPaths,
        hane_url: impl Into<String>,
        tts_url: impl Into<String>,
        messengers_url: impl Into<String>,
        vlm_url: impl Into<String>,
        asr: Arc<dyn AsrBackend>,
    ) -> Result<AppState, String> {
        let http = openamika_po_contract::http::client_builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        let vlm = vlm_url.into();
        let tts = tts_url.into().trim_end_matches('/').to_string();
        let sfx = SfxLibrary::scan_dir(&paths.static_dir.join("sfx"));
        let voice_adapter = VoiceAdapterStore::new(paths.voice_map_path.clone());
        let wordmap = WordMapStore::new(paths.wordmap_path.clone());
        Ok(Arc::new(Self {
            paths,
            hane_url: hane_url.into().trim_end_matches('/').to_string(),
            tts_url: tts.clone(),
            tts_url_live: RwLock::new(tts),
            messengers_url: messengers_url.into().trim_end_matches('/').to_string(),
            vlm_url: vlm.clone(),
            tts_character_id: "MekaHime_Amika".into(),
            tts_audio_format: "wav".into(),
            http,
            vad_factory: Arc::new(|| Box::new(AdaptiveEnergyVad::new())),
            asr,
            sfx,
            voice_adapter,
            wordmap,
            timeline: Mutex::new(TimelineBook::default()),
            vision: VisionRelay::new(vlm),
            dialog_reg: DialogRegistry::new(),
            wipe_lock: AtomicBool::new(false),
            messengers_lock: AtomicBool::new(false),
            assume_tls: false,
            pet_exe: None,
            local_tts_child: Mutex::new(None),
        }))
    }

    pub fn new_default(root: PathBuf) -> Result<AppState, String> {
        Self::new(
            SpeechPaths::from_root(root),
            "http://127.0.0.1:5202",
            "http://127.0.0.1:8002",
            "http://127.0.0.1:5215",
            "",
            Arc::new(IdleAsrBackend),
        )
    }

    pub fn current_tts_url(&self) -> String {
        self.tts_url_live
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| self.tts_url.clone())
    }

    pub fn set_tts_url(&self, next: &str) {
        if let Ok(mut g) = self.tts_url_live.write() {
            *g = next.trim().trim_end_matches('/').to_string();
        }
    }

    pub fn openrouter_api_key(&self) -> Option<String> {
        read_real_env_key(
            &self.paths.root.join("brain").join(".env"),
            "OPENROUTER_API_KEY",
        )
    }

    pub fn openrouter_tts_config(&self) -> (bool, String, bool) {
        let settings = read_json_file_or_empty(&self.paths.root.join("settings.json"));
        let enabled = openrouter_tts_enabled(&settings);
        let model = openrouter_tts_model(&settings);
        let has_key = self.openrouter_api_key().is_some();
        (enabled, model, has_key)
    }

    pub fn openrouter_tts_voice(&self) -> String {
        let settings = read_json_file_or_empty(&self.paths.root.join("settings.json"));
        openrouter_tts_voice(&settings)
    }

    pub fn voice_tone_preset(&self) -> String {
        let settings = read_json_file_or_empty(&self.paths.root.join("settings.json"));
        voice_tone_preset(&settings)
    }

    pub fn stop_local_tts(&self) {
        if let Ok(mut g) = self.local_tts_child.lock()
            && let Some(mut ch) = g.take()
        {
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }

    pub async fn ensure_local_tts_started(&self) -> Result<bool, String> {
        // Already reachable or warming up on :8002 -> leave running
        if let Ok(resp) = self
            .http
            .get("http://127.0.0.1:8002/ping")
            .timeout(Duration::from_millis(350))
            .send()
            .await
            && (resp.status() == StatusCode::OK || resp.status() == StatusCode::SERVICE_UNAVAILABLE)
        {
            return Ok(resp.status() == StatusCode::OK);
        }
        let settings = read_json_file_or_empty(&self.paths.root.join("settings.json"));
        let Some((py_exe, engine_dir)) = detect_local_mekahime_tts(&self.paths.root, &settings)
        else {
            return Err("Local MekaHime_Amika engine not found on disk.".into());
        };
        let logs_dir = self.paths.root.join("logs");
        let _ = std::fs::create_dir_all(&logs_dir);
        let log_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs_dir.join("tts.log"))
            .map_err(|e| format!("Cannot open logs/tts.log: {e}"))?;
        let err_file = log_file
            .try_clone()
            .map_err(|e| format!("Cannot clone log file: {e}"))?;
        let mut cmd = std::process::Command::new(&py_exe);
        cmd.args([
            "main.py",
            "--port",
            "8002",
            "--host",
            "127.0.0.1",
            "--character",
            "MekaHime_Amika",
            "--batch-size",
            "1",
            "--no-dropout-guard",
        ])
        .current_dir(&engine_dir)
        .env("MPLBACKEND", "Agg")
        .env("OMP_NUM_THREADS", "4")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(log_file))
        .stderr(std::process::Stdio::from(err_file));
        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed to start local MekaHime_Amika: {e}"))?;
        if let Ok(mut g) = self.local_tts_child.lock() {
            if let Some(mut old) = g.take() {
                let _ = old.kill();
                let _ = old.wait();
            }
            *g = Some(child);
        }
        Ok(false)
    }

    pub fn wipe_in_progress(&self) -> bool {
        self.wipe_lock.load(Ordering::SeqCst)
    }

    pub fn scheme_hint(&self) -> &'static str {
        if self.assume_tls { "https" } else { "http" }
    }

    pub fn with_pet_exe(mut state: Arc<Self>, pet_exe: Option<PathBuf>) -> Arc<Self> {
        if let Some(inner) = Arc::get_mut(&mut state) {
            inner.pet_exe = pet_exe;
        }
        state
    }
}

impl Drop for SpeechState {
    fn drop(&mut self) {
        self.stop_local_tts();
    }
}

pub fn build_router(state: AppState, guard_cfg: LocalGuardConfig) -> Router {
    Router::new()
        .route("/", get(get_root))
        .route("/use", get(get_ui_use))
        .route("/setup", get(get_ui_setup))
        .route("/guide", get(get_ui_guide))
        .route("/tools", get(get_ui_tools))
        .route("/about", get(get_ui_about))
        .route("/flow", get(get_flow))
        .route("/sfx_manifest", get(get_sfx_manifest))
        .route("/health", get(get_health))
        .route("/ui/{*file_path}", get(get_ui_asset))
        .route("/static/{*file_path}", get(get_static))
        .route(
            "/avatar_models/{model_id}/{*file_path}",
            get(get_avatar_file).head(get_avatar_file),
        )
        .route("/api/avatar/models", get(get_avatar_models))
        .route(
            "/api/avatar/models/{model_id}/motions",
            get(get_avatar_motions),
        )
        .route(
            "/api/avatar/models/{model_id}/banks",
            get(get_avatar_banks).post(post_avatar_banks),
        )
        .route("/api/stage", get(get_stage).post(post_stage))
        .route(
            "/api/stage/background",
            get(get_stage_background).post(post_stage_background),
        )
        .route("/api/voice_map", get(get_voice_map).post(post_voice_map))
        .route("/api/voice_map/reset", post(post_voice_map_reset))
        .route(
            "/api/name_pronunciation",
            get(get_name_pronunciation).post(post_name_pronunciation),
        )
        .route("/api/preflight", get(get_preflight))
        .route("/api/guide/status", get(get_guide_status))
        .route("/api/guide/save", post(post_guide_save))
        .route("/api/guide/colab-notebook", get(get_guide_colab_notebook))
        .route("/api/vision", get(get_vision))
        .route("/api/tts_probe", get(get_tts_probe))
        .route("/api/tts_say", post(post_tts_say))
        .route("/api/v1/asr", post(post_asr))
        .route("/api/pet", get(get_pet))
        .route("/api/pet/open", post(post_pet_open))
        .route("/api/pet/close", post(post_pet_close))
        .route("/api/pet/install", post(post_pet_install))
        .route("/api/build_f/status", get(get_build_f_status))
        .route(
            "/api/build_f/models",
            get(get_build_f_models).post(post_build_f_models),
        )
        .route("/api/build_f/ollama", get(get_build_f_ollama))
        .route(
            "/api/build_f/ollama/detect",
            post(post_build_f_ollama_detect),
        )
        .route("/api/build_f/ollama/use", post(post_build_f_ollama_use))
        .route("/api/build_f/compat", get(get_build_f_compat))
        .route(
            "/api/build_f/compat/detect",
            post(post_build_f_compat_detect),
        )
        .route("/api/build_f/compat/use", post(post_build_f_compat_use))
        .route("/api/build_f/preset", post(post_build_f_preset))
        .route("/api/build_f/unlock", post(post_build_f_unlock))
        .route(
            "/api/build_f/conversation",
            get(get_build_f_conversation).post(post_build_f_conversation),
        )
        .route("/api/build_f/meter/reset", post(post_build_f_meter_reset))
        .route(
            "/api/build_f/memory/requeue",
            post(post_build_f_memory_requeue),
        )
        .route("/api/build_f/wipe", post(post_build_f_wipe))
        .route("/api/build_f/reset", post(post_build_f_reset))
        .route("/api/build_f/forget", post(post_build_f_forget))
        .route("/api/build_f/tools", get(get_build_f_tools))
        .route("/api/build_f/tools/config", post(post_build_f_tools_config))
        .route("/api/build_f/tools/test", post(post_build_f_tools_test))
        .route(
            "/api/build_f/tools/approve",
            post(post_build_f_tools_approve),
        )
        .route("/api/build_f/tools/start", post(post_build_f_tools_start))
        .route("/api/build_f/tools/job", post(post_build_f_tools_job))
        .route(
            "/api/build_f/tools/dismiss",
            post(post_build_f_tools_dismiss),
        )
        .route("/api/build_f/persona", get(get_build_f_persona))
        .route("/api/build_f/persona/save", post(post_build_f_persona_save))
        .route(
            "/api/build_f/persona/identity",
            post(post_build_f_persona_identity),
        )
        .route(
            "/api/build_f/persona/simple",
            get(get_build_f_persona_simple).post(post_build_f_persona_simple),
        )
        .route(
            "/api/build_f/openrouter_key",
            get(get_build_f_openrouter_key).post(post_build_f_openrouter_key),
        )
        .route(
            "/api/build_f/openrouter/catalog",
            get(get_build_f_openrouter_catalog),
        )
        .route(
            "/api/build_f/openrouter/free",
            get(get_build_f_openrouter_free),
        )
        .route(
            "/api/build_f/openrouter/free/detect",
            post(post_build_f_openrouter_free_detect),
        )
        .route(
            "/api/build_f/openrouter/free/use",
            post(post_build_f_openrouter_free_use),
        )
        .route("/api/build_f/iot", get(get_build_f_iot))
        .route("/api/build_f/iot/device", post(post_build_f_iot_device))
        .route("/api/build_f/iot/pairing", post(post_build_f_iot_pairing))
        .route(
            "/api/build_f/iot/disclaimer",
            get(get_build_f_iot_disclaimer).post(post_build_f_iot_disclaimer),
        )
        .route(
            "/api/build_f/messengers",
            get(get_build_f_messengers).post(post_build_f_messengers),
        )
        .route(
            "/api/build_f/messengers/channels",
            get(get_build_f_messengers_channels),
        )
        .route(
            "/api/build_f/messengers/advisor_test",
            post(post_build_f_messengers_advisor_test),
        )
        .route("/ws/dialog", get(ws_dialog))
        .route("/ws/camera", get(ws_camera))
        .route("/ws/vlm_feed", get(ws_vlm_feed))
        .layer(middleware::from_fn_with_state(
            guard_cfg,
            local_guard_middleware,
        ))
        .with_state(state)
}

async fn get_health(State(st): State<AppState>) -> Json<Value> {
    let (asr_mode, asr_label) = st.asr.status_label();
    Json(json!({
        "status": "ok",
        "asr_mode": asr_mode,
        "asr_label": asr_label,
        "asr_ready": asr_mode != "idle",
    }))
}

async fn get_preflight(State(st): State<AppState>) -> Json<Value> {
    let parsed = fs::read_to_string(&st.paths.preflight_path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({"at": null, "checks": [], "summary": {}}));
    Json(parsed)
}

async fn get_vision(State(st): State<AppState>) -> Json<Value> {
    st.vision.ensure_poller(st.http.clone());
    Json(st.vision.status_json(&st.http).await)
}

fn read_json_file_or_empty(path: &std::path::Path) -> Value {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({}))
}

fn write_json_atomic(path: &std::path::Path, doc: &Value) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("missing parent directory for {}", path.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    let tmp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| format!("create temp file in {}: {e}", parent.display()))?;
    let text = serde_json::to_string_pretty(doc).map_err(|e| e.to_string())? + "\n";
    fs::write(tmp.path(), text).map_err(|e| format!("write temp file: {e}"))?;
    tmp.persist(path)
        .map_err(|e| format!("persist {}: {}", path.display(), e.error))?;
    Ok(())
}

fn read_real_env_key(env_path: &std::path::Path, key_name: &str) -> Option<String> {
    let parse_real = |raw: &str| -> Option<String> {
        let v = raw.trim().trim_matches('"').trim_matches('\'');
        if !v.is_empty() && !v.ends_with("your-key-here") && !v.starts_with("sk-or-v1-your") {
            Some(v.to_string())
        } else {
            None
        }
    };
    if let Ok(v) = std::env::var(key_name)
        && let Some(clean) = parse_real(&v)
    {
        return Some(clean);
    }
    let text = fs::read_to_string(env_path).ok()?;
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t
            .strip_prefix(key_name)
            .and_then(|r| r.trim_start().strip_prefix('='))
            && let Some(clean) = parse_real(rest)
        {
            return Some(clean);
        }
    }
    None
}

fn env_has_real_key(env_path: &std::path::Path, key_name: &str) -> bool {
    read_real_env_key(env_path, key_name).is_some()
}

fn count_avatar_models(models_dir: &std::path::Path) -> usize {
    let Ok(rd) = fs::read_dir(models_dir) else {
        return 0;
    };
    rd.flatten()
        .filter(|e| e.path().is_dir())
        .filter(|e| {
            fs::read_dir(e.path()).ok().is_some_and(|files| {
                files.flatten().any(|f| {
                    f.file_name()
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .ends_with(".model3.json")
                })
            })
        })
        .count()
}

fn browser_tts_enabled(settings: &Value) -> bool {
    settings
        .get("browser_tts")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn openrouter_tts_enabled(settings: &Value) -> bool {
    settings
        .get("openrouter_tts")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn openrouter_tts_model(settings: &Value) -> String {
    settings
        .get("openrouter_tts_model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("fish-audio/s3-pro:free")
        .to_string()
}

fn openrouter_tts_voice(settings: &Value) -> String {
    settings
        .get("openrouter_tts_voice")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("amika_anime")
        .to_string()
}

fn voice_tone_preset(settings: &Value) -> String {
    match settings
        .get("voice_tone_preset")
        .and_then(Value::as_str)
        .map(str::trim)
    {
        Some("soft") => "soft".to_string(),
        Some("raw") => "raw".to_string(),
        _ => "amika".to_string(),
    }
}

fn validate_http_url_opt(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/').to_string();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let parsed = url::Url::parse(&trimmed).map_err(|e| format!("Invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("URL must start with http:// or https://".into());
    }
    Ok(trimmed)
}

fn check_mekahime_dir(engine_dir: &Path, explicit_py: Option<&Path>) -> Option<(PathBuf, PathBuf)> {
    let main_py = engine_dir.join("main.py");
    let ckpt = engine_dir
        .join("Speakers")
        .join("MekaHime_Amika")
        .join("MekaHime_Amika.ckpt");
    if !main_py.is_file() || !ckpt.is_file() {
        return None;
    }
    let candidates = [
        explicit_py.map(PathBuf::from),
        Some(engine_dir.join(".venv").join("bin").join("python")),
        Some(engine_dir.join(".venv").join("Scripts").join("python.exe")),
    ];
    for py in candidates.into_iter().flatten() {
        if py.is_file() {
            return Some((py, engine_dir.to_path_buf()));
        }
    }
    None
}

fn detect_local_mekahime_tts(root: &Path, settings: &Value) -> Option<(PathBuf, PathBuf)> {
    if let Some(cmd0) = settings
        .pointer("/services/tts/command/0")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        let py = PathBuf::from(cmd0);
        let py_abs = if py.is_absolute() { py } else { root.join(py) };
        let cwd_opt = settings
            .pointer("/services/tts/cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(|c| {
                let p = PathBuf::from(c);
                if p.is_absolute() { p } else { root.join(p) }
            });
        if let Some(dir) = cwd_opt
            && let Some(hit) = check_mekahime_dir(&dir, Some(&py_abs))
        {
            return Some(hit);
        }
    }
    let local_vendor = root.join("vendor").join("tts-engine");
    if let Some(hit) = check_mekahime_dir(&local_vendor, None) {
        return Some(hit);
    }
    if let Ok(home) = std::env::var("HOME") {
        let scratch_vendor = PathBuf::from(home)
            .join(".gemini")
            .join("antigravity")
            .join("scratch")
            .join("OpenAmika")
            .join("vendor")
            .join("tts-engine");
        if let Some(hit) = check_mekahime_dir(&scratch_vendor, None) {
            return Some(hit);
        }
    }
    None
}

async fn get_guide_status(State(st): State<AppState>) -> Json<Value> {
    let root = &st.paths.root;
    let settings = read_json_file_or_empty(&root.join("settings.json"));
    let build_f = read_json_file_or_empty(&root.join("config").join("build_f.json"));
    let compat = read_json_file_or_empty(&root.join("config").join("openai_compat.json"));
    let ollama = read_json_file_or_empty(&root.join("config").join("ollama.json"));
    let env_path = root.join("brain").join(".env");

    let vision = settings.get("vision").cloned().unwrap_or_else(|| json!({}));
    let onboarded = build_f
        .get("onboarded")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let guide_done = build_f
        .get("guide_done")
        .and_then(Value::as_bool)
        .unwrap_or(onboarded);
    let compat_key_saved = env_has_real_key(&env_path, "OPENAI_COMPAT_API_KEY");
    let openrouter_key_saved = env_has_real_key(&env_path, "OPENROUTER_API_KEY");
    let vision_key_saved = vision
        .get("api_key")
        .and_then(Value::as_str)
        .is_some_and(|k| !k.trim().is_empty())
        || compat_key_saved
        || openrouter_key_saved;
    let ollama_models = ollama
        .get("models")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let avatar_count = count_avatar_models(&st.paths.avatar_models_dir);
    let pet_installed = st.pet_exe.as_ref().is_some_and(|p| p.is_file())
        || openamika_pet::window::find_browser().is_some();
    let local_tts_installed = detect_local_mekahime_tts(root, &settings).is_some();
    let local_tts_enabled = settings
        .pointer("/services/tts/enabled")
        .and_then(Value::as_bool)
        == Some(true);
    let local_tts_state = if !local_tts_installed {
        "missing"
    } else {
        match st
            .http
            .get("http://127.0.0.1:8002/ping")
            .timeout(Duration::from_millis(250))
            .send()
            .await
        {
            Ok(r) if r.status() == StatusCode::OK => "ready",
            Ok(r) if r.status() == StatusCode::SERVICE_UNAVAILABLE => "loading",
            _ => "stopped",
        }
    };

    Json(json!({
        "ok": true,
        "first_time": first_time_guide_pending(root),
        "guide_done": guide_done,
        "onboarded": onboarded,
        "tts_url": st.current_tts_url(),
        "local_tts_installed": local_tts_installed,
        "local_tts_enabled": local_tts_enabled,
        "local_tts_state": local_tts_state,
        "browser_tts": browser_tts_enabled(&settings),
        "openrouter_tts": openrouter_tts_enabled(&settings),
        "openrouter_tts_model": openrouter_tts_model(&settings),
        "openrouter_tts_voice": openrouter_tts_voice(&settings),
        "openrouter_tts_ready": openrouter_tts_enabled(&settings) && openrouter_key_saved,
        "voice_tone_preset": voice_tone_preset(&settings),
        "compat_base_url": compat.get("base_url").and_then(Value::as_str).unwrap_or(""),
        "compat_key_saved": compat_key_saved,
        "openrouter_key_saved": openrouter_key_saved,
        "ollama_models": ollama_models,
        "vision_enabled": vision.get("enabled").and_then(Value::as_bool).unwrap_or(false),
        "vision_backend": vision.get("backend").and_then(Value::as_str).unwrap_or("disabled"),
        "vision_model": vision.get("model").and_then(Value::as_str).unwrap_or(""),
        "vision_mode": vision.get("mode").and_then(Value::as_str).unwrap_or("turn"),
        "vision_endpoint_url": vision.get("endpoint_url").and_then(Value::as_str).unwrap_or(""),
        "vision_key_saved": vision_key_saved,
        "avatar_count": avatar_count,
        "pet_installed": pet_installed,
    }))
}

async fn post_guide_save(
    State(st): State<AppState>,
    peer: Option<axum::extract::Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let peer_ip = peer.map(|axum::extract::Extension(ConnectInfo(a))| a.ip());
    if !is_local_request(peer_ip, &headers)
        || !same_origin_ok(&headers, st.scheme_hint())
        || headers
            .get("x-build-f-action")
            .and_then(|v| v.to_str().ok())
            != Some("guide-save")
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"detail":"Guide settings can only be changed from the local OpenAmika page."})),
        )
            .into_response();
    }
    if body.len() > 16384 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail":"Payload too large."})),
        )
            .into_response();
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail":"Invalid JSON."})),
        )
            .into_response();
    };

    let root = &st.paths.root;
    let settings_path = root.join("settings.json");
    let mut settings = read_json_file_or_empty(&settings_path);
    let mut settings_dirty = false;
    let mut needs_restart = false;

    if let Some(raw_tts) = payload.get("tts_url").and_then(Value::as_str) {
        let clean = match validate_http_url_opt(raw_tts) {
            Ok(u) => u,
            Err(err) => {
                return (StatusCode::BAD_REQUEST, Json(json!({"detail": err}))).into_response();
            }
        };
        if let Some(obj) = settings.as_object_mut() {
            obj.insert("tts_url".into(), json!(clean));
            settings_dirty = true;
        }
        st.set_tts_url(&clean);
    }

    if let Some(browser_tts) = payload.get("browser_tts").and_then(Value::as_bool)
        && let Some(obj) = settings.as_object_mut()
    {
        obj.insert("browser_tts".into(), json!(browser_tts));
        settings_dirty = true;
    }

    if let Some(or_tts) = payload.get("openrouter_tts").and_then(Value::as_bool)
        && let Some(obj) = settings.as_object_mut()
    {
        obj.insert("openrouter_tts".into(), json!(or_tts));
        settings_dirty = true;
    }

    if let Some(or_model) = payload.get("openrouter_tts_model").and_then(Value::as_str) {
        let clean = or_model.trim();
        if !clean.is_empty()
            && clean.len() <= 120
            && let Some(obj) = settings.as_object_mut()
        {
            obj.insert("openrouter_tts_model".into(), json!(clean));
            settings_dirty = true;
        }
    }

    if let Some(or_voice) = payload.get("openrouter_tts_voice").and_then(Value::as_str) {
        let clean = or_voice.trim();
        if !clean.is_empty()
            && clean.len() <= 80
            && clean
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            && let Some(obj) = settings.as_object_mut()
        {
            obj.insert("openrouter_tts_voice".into(), json!(clean));
            settings_dirty = true;
        }
    }

    if let Some(tone_preset) = payload.get("voice_tone_preset").and_then(Value::as_str) {
        let clean = match tone_preset.trim() {
            "soft" => "soft",
            "raw" => "raw",
            _ => "amika",
        };
        if let Some(obj) = settings.as_object_mut() {
            obj.insert("voice_tone_preset".into(), json!(clean));
            settings_dirty = true;
        }
    }

    let mut local_tts_started = false;
    if let Some(local_on) = payload.get("local_tts").and_then(Value::as_bool) {
        if local_on {
            let Some((py_exe, engine_dir)) = detect_local_mekahime_tts(root, &settings) else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"detail": "Local MekaHime_Amika weights/venv not found on disk."})),
                )
                    .into_response();
            };
            if !settings.get("services").is_some_and(Value::is_object)
                && let Some(obj) = settings.as_object_mut()
            {
                obj.insert("services".into(), json!({}));
            }
            if let Some(services) = settings.get_mut("services").and_then(Value::as_object_mut) {
                if !services.get("tts").is_some_and(Value::is_object) {
                    services.insert("tts".into(), json!({}));
                }
                if let Some(tts_obj) = services.get_mut("tts").and_then(Value::as_object_mut) {
                    tts_obj.insert("enabled".into(), json!(true));
                    tts_obj.entry("command").or_insert_with(|| {
                        json!([
                            py_exe.to_string_lossy(),
                            "main.py",
                            "--port",
                            "8002",
                            "--host",
                            "127.0.0.1",
                            "--character",
                            "MekaHime_Amika",
                            "--batch-size",
                            "1",
                            "--no-dropout-guard"
                        ])
                    });
                    tts_obj
                        .entry("cwd")
                        .or_insert_with(|| json!(engine_dir.to_string_lossy()));
                    tts_obj
                        .entry("health")
                        .or_insert_with(|| json!("http://127.0.0.1:8002/ping"));
                    tts_obj.entry("timeout_s").or_insert_with(|| json!(240));
                }
            }
            if let Some(obj) = settings.as_object_mut() {
                obj.insert("tts_url".into(), json!("http://127.0.0.1:8002"));
            }
            st.set_tts_url("http://127.0.0.1:8002");
            settings_dirty = true;
            if let Err(err) = st.ensure_local_tts_started().await {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"detail": err})),
                )
                    .into_response();
            }
            local_tts_started = true;
        } else {
            if let Some(tts_obj) = settings
                .pointer_mut("/services/tts")
                .and_then(Value::as_object_mut)
            {
                tts_obj.insert("enabled".into(), json!(false));
                settings_dirty = true;
            }
            st.stop_local_tts();
        }
    }

    let has_vision_update = [
        "vision_enabled",
        "vision_backend",
        "vision_model",
        "vision_mode",
        "vision_endpoint_url",
        "vision_api_key",
    ]
    .iter()
    .any(|k| payload.get(*k).is_some());

    if has_vision_update {
        if !settings.get("vision").is_some_and(Value::is_object)
            && let Some(obj) = settings.as_object_mut()
        {
            obj.insert("vision".into(), json!({}));
        }
        if let Some(vis) = settings.get_mut("vision").and_then(Value::as_object_mut) {
            if let Some(en) = payload.get("vision_enabled").and_then(Value::as_bool) {
                vis.insert("enabled".into(), json!(en));
                if en {
                    vis.entry("port").or_insert_with(|| json!(8014));
                    vis.entry("python").or_insert_with(|| json!("openamika"));
                    vis.entry("max_tokens").or_insert_with(|| json!(60));
                    vis.entry("max_dps").or_insert_with(|| json!(0.2));
                    vis.entry("change_threshold").or_insert_with(|| json!(12.0));
                    vis.entry("max_w").or_insert_with(|| json!(480));
                    vis.entry("max_h").or_insert_with(|| json!(360));
                    vis.entry("device").or_insert_with(|| json!("cloud"));
                }
                settings_dirty = true;
                needs_restart = true;
            }
            if let Some(b) = payload.get("vision_backend").and_then(Value::as_str) {
                let clean = b.trim().to_ascii_lowercase();
                if matches!(clean.as_str(), "openai" | "compat" | "ollama" | "disabled") {
                    vis.insert("backend".into(), json!(clean));
                    settings_dirty = true;
                    needs_restart = true;
                }
            }
            if let Some(m) = payload.get("vision_model").and_then(Value::as_str) {
                let clean = m.trim();
                if !clean.is_empty() {
                    vis.insert("model".into(), json!(clean));
                    settings_dirty = true;
                    needs_restart = true;
                }
            }
            if let Some(mode) = payload.get("vision_mode").and_then(Value::as_str) {
                let clean = mode.trim().to_ascii_lowercase();
                if matches!(clean.as_str(), "turn" | "live") {
                    vis.insert("mode".into(), json!(clean));
                    settings_dirty = true;
                    needs_restart = true;
                }
            }
            if let Some(ep) = payload.get("vision_endpoint_url").and_then(Value::as_str) {
                let clean = match validate_http_url_opt(ep) {
                    Ok(u) => u,
                    Err(err) => {
                        return (StatusCode::BAD_REQUEST, Json(json!({"detail": err})))
                            .into_response();
                    }
                };
                if clean.is_empty() {
                    vis.remove("endpoint_url");
                } else {
                    vis.insert("endpoint_url".into(), json!(clean));
                }
                settings_dirty = true;
                needs_restart = true;
            }
            if let Some(k) = payload.get("vision_api_key").and_then(Value::as_str)
                && !k.trim().is_empty()
            {
                vis.insert("api_key".into(), json!(k.trim()));
                settings_dirty = true;
                needs_restart = true;
            }
        }
    }

    if settings_dirty && let Err(err) = write_json_atomic(&settings_path, &settings) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "detail": err})),
        )
            .into_response();
    }

    if let Some(done) = payload.get("guide_done").and_then(Value::as_bool) {
        let bf_path = root.join("config").join("build_f.json");
        let mut bf = read_json_file_or_empty(&bf_path);
        if let Some(obj) = bf.as_object_mut() {
            obj.insert("guide_done".into(), json!(done));
        }
        if let Err(err) = write_json_atomic(&bf_path, &bf) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "detail": err})),
            )
                .into_response();
        }
    }

    Json(json!({
        "ok": true,
        "tts_url": st.current_tts_url(),
        "local_tts_started": local_tts_started,
        "browser_tts": browser_tts_enabled(&settings),
        "openrouter_tts": openrouter_tts_enabled(&settings),
        "openrouter_tts_model": openrouter_tts_model(&settings),
        "needs_restart": needs_restart,
    }))
    .into_response()
}

async fn get_guide_colab_notebook(State(st): State<AppState>) -> Response {
    let nb_path = st
        .paths
        .root
        .join("scripts")
        .join("OpenAmika_Free_GPU_Voice.ipynb");
    let Ok(bytes) = fs::read(&nb_path) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"detail": "scripts/OpenAmika_Free_GPU_Voice.ipynb not found"})),
        )
            .into_response();
    };
    (
        StatusCode::OK,
        [
            (CONTENT_TYPE, "application/x-ipynb+json; charset=utf-8"),
            (
                CONTENT_DISPOSITION,
                "attachment; filename=\"OpenAmika_Free_GPU_Voice.ipynb\"",
            ),
        ],
        bytes,
    )
        .into_response()
}

// ---------------- Voice map, name pronunciation, TTS probe/say ---------------- //

async fn get_voice_map(State(st): State<AppState>) -> Json<Value> {
    let va = st.voice_adapter.live_state();
    let v2_grouped: BTreeMap<&str, &[&str]> = REGISTERS
        .iter()
        .map(|&r| (r, register_emotions(r)))
        .collect();
    Json(json!({
        "ok": true,
        "enabled": va.enabled,
        "voice": va.voice,
        "map": va.map,
        "defaults": default_voice_map(),
        "v1_ids": &V1_IDS[..],
        "v1_voices": ["MekaHime_Amika"],
        "v2_grouped": v2_grouped,
        "native_character": st.tts_character_id,
    }))
}

async fn post_voice_map(State(st): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if !same_origin_ok(&headers, st.scheme_hint()) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"detail":"Voice changes require the OpenAmika page."})),
        )
            .into_response();
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail":"Invalid JSON."})),
        )
            .into_response();
    };
    let voice = payload.get("voice").and_then(Value::as_str);
    if voice.is_some_and(|v| v.trim().chars().count() > 100) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail":"voice must be at most 100 characters."})),
        )
            .into_response();
    }
    let enabled = payload
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let partial: Option<BTreeMap<String, String>> = payload
        .get("map")
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    match st
        .voice_adapter
        .save_state(enabled, voice, partial.as_ref())
    {
        Ok(va) => {
            Json(json!({"ok": true, "enabled": va.enabled, "voice": va.voice, "map": va.map}))
                .into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"detail": err})),
        )
            .into_response(),
    }
}

async fn post_voice_map_reset(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if !same_origin_ok(&headers, st.scheme_hint()) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"detail":"Voice changes require the OpenAmika page."})),
        )
            .into_response();
    }
    st.voice_adapter.reset_state();
    let va = st.voice_adapter.live_state();
    Json(json!({"ok": true, "enabled": va.enabled, "voice": va.voice, "map": va.map}))
        .into_response()
}

async fn get_name_pronunciation(State(st): State<AppState>) -> Json<Value> {
    let (name, say_as) = st.wordmap.name_pronunciation_get();
    Json(json!({"ok": true, "name": name, "say_as": say_as}))
}

async fn post_name_pronunciation(
    State(st): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !same_origin_ok(&headers, st.scheme_hint())
        || headers
            .get("x-build-f-action")
            .and_then(|v| v.to_str().ok())
            != Some("name-pronunciation")
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"detail":"Use the OpenAmika page for this action."})),
        )
            .into_response();
    }
    if body.len() > 2048 {
        return (StatusCode::BAD_REQUEST, Json(json!({"detail":"Too long."}))).into_response();
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail":"Invalid JSON."})),
        )
            .into_response();
    };
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let say_as = payload
        .get("say_as")
        .and_then(Value::as_str)
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if name.is_empty() || name.chars().count() > 40 || say_as.chars().count() > 80 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail":"name (1-40) and say_as (0-80 characters) are required."})),
        )
            .into_response();
    }
    match st.wordmap.name_pronunciation_set(&name, &say_as) {
        Ok((n, s)) => Json(json!({"ok": true, "name": n, "say_as": s})).into_response(),
        Err(err) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail": err})),
        )
            .into_response(),
    }
}

async fn get_tts_probe(State(st): State<AppState>) -> Json<Value> {
    let cur = st.current_tts_url();
    let (or_on, or_model, or_key) = st.openrouter_tts_config();
    let or_ready = or_on && or_key;
    if cur.trim().is_empty() {
        return Json(json!({
            "url": "",
            "character": st.tts_character_id,
            "ok": or_ready,
            "remote_ok": false,
            "openrouter_tts": or_on,
            "openrouter_tts_model": or_model,
            "openrouter_tts_voice": st.openrouter_tts_voice(),
            "openrouter_tts_ready": or_ready,
            "voice_tone_preset": st.voice_tone_preset(),
            "error": if or_ready { Value::Null } else { json!("No TTS URL configured") },
        }));
    }
    let url = format!("{cur}/ping");
    match st
        .http
        .get(&url)
        .timeout(Duration::from_secs(3))
        .send()
        .await
    {
        Ok(resp) => {
            let remote_ok = resp.status() == StatusCode::OK;
            Json(json!({
                "url": cur,
                "character": st.tts_character_id,
                "ok": remote_ok || or_ready,
                "remote_ok": remote_ok,
                "openrouter_tts": or_on,
                "openrouter_tts_model": or_model,
                "openrouter_tts_voice": st.openrouter_tts_voice(),
                "openrouter_tts_ready": or_ready,
                "voice_tone_preset": st.voice_tone_preset(),
                "status": resp.status().as_u16(),
            }))
        }
        Err(err) => Json(json!({
            "url": cur,
            "character": st.tts_character_id,
            "ok": or_ready,
            "remote_ok": false,
            "openrouter_tts": or_on,
            "openrouter_tts_model": or_model,
            "openrouter_tts_voice": st.openrouter_tts_voice(),
            "openrouter_tts_ready": or_ready,
            "voice_tone_preset": st.voice_tone_preset(),
            "error": err.to_string(),
        })),
    }
}

async fn post_tts_say(State(st): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if !same_origin_ok(&headers, st.scheme_hint()) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"detail":"Use the OpenAmika page for this action."})),
        )
            .into_response();
    }
    if body.len() > 4096 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail":"The line is too long."})),
        )
            .into_response();
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail":"Invalid JSON."})),
        )
            .into_response();
    };
    let text = voice_text(
        &payload
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    );
    if text.is_empty() || text.chars().count() > 400 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail":"text must be 1 to 400 characters."})),
        )
            .into_response();
    }
    let raw_emo = payload
        .get("emotion")
        .and_then(Value::as_str)
        .unwrap_or("casual_happy")
        .trim();
    let emotion = if VALID_EMOTIONS.contains(raw_emo) {
        raw_emo
    } else {
        "casual_happy"
    };
    let spoken = if payload.get("raw").and_then(Value::as_bool) == Some(true) {
        text
    } else {
        st.wordmap.apply(&text, "tts")
    };
    let voice_ovr = payload
        .get("voice")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let voice_tag = if V1_IDS.contains(&voice_ovr) {
        voice_ovr
    } else {
        emotion
    };
    let tts_text = prefix_emotion(Some(voice_tag), &format!(".{spoken}"));
    let lang = match detect_lang(&spoken) {
        "CHINESE" => Some("Chinese"),
        "JAPANESE" => Some("Japanese"),
        "ENGLISH" => Some("English"),
        _ => None,
    };
    let cur_tts = st.current_tts_url();
    let local_timeout = if cur_tts.contains("127.0.0.1") || cur_tts.contains("localhost") {
        read_tts_timeouts_ms(&st.paths.root).1.max(75_000)
    } else {
        read_tts_timeouts_ms(&st.paths.root).1
    };
    let remote_res = if cur_tts.trim().is_empty() {
        Err("TTS server unavailable".to_string())
    } else {
        tts_say_once(
            &cur_tts,
            &st.tts_character_id,
            &st.tts_audio_format,
            &st.voice_adapter,
            &tts_text,
            lang,
            local_timeout,
        )
        .await
    };
    let final_res = match remote_res {
        Ok(data) => Ok((data, st.tts_audio_format.clone(), "sio")),
        Err(remote_err) => {
            let (or_on, or_model, _) = st.openrouter_tts_config();
            let or_voice = payload
                .get("or_voice")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| st.openrouter_tts_voice());
            let or_model_ovr = payload
                .get("or_model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or(or_model);
            if or_on && let Some(or_key) = st.openrouter_api_key() {
                crate::dialog::openrouter_tts_say(
                    &st.http,
                    &or_key,
                    &or_model_ovr,
                    Some(&or_voice),
                    &spoken,
                    Some(emotion),
                )
                .await
                .map(|d| (d, "mp3".to_string(), "openrouter"))
            } else {
                Err(remote_err)
            }
        }
    };
    match final_res {
        Ok((data, default_fmt, provider_name)) => {
            let Some(audio) = data.get("audio").and_then(Value::as_str) else {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({"detail":"The TTS server returned no audio."})),
                )
                    .into_response();
            };
            Json(json!({
                "ok": true,
                "audio": audio,
                "audio_format": data.get("audio_format").and_then(Value::as_str).unwrap_or(&default_fmt),
                "duration": data.get("audio_duration"),
                "spoken": spoken,
                "emotion": emotion,
                "voice_tag": voice_tag,
                "language": lang,
                "provider": provider_name,
                "voice_tone_preset": st.voice_tone_preset(),
            })).into_response()
        }
        Err(e) if e == "timeout" => (
            StatusCode::GATEWAY_TIMEOUT,
            Json(json!({"detail":"The TTS server did not answer in time."})),
        )
            .into_response(),
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail": format!("Her voice is unavailable: {e}")})),
        )
            .into_response(),
    }
}

// ---------------- Desktop pet (/api/pet*) ---------------- //

async fn get_pet(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Json<Value> {
    if !is_local_request(Some(addr.ip()), &headers) {
        return Json(json!({"supported": true, "local": false}));
    }
    let pet_name = openamika_pet::ipc::instance_name(&st.paths.root);
    let running = openamika_pet::ipc::is_running(&st.paths.root, &pet_name);
    let (_, owner) = st.dialog_reg.pet_status();
    let installed = st.pet_exe.as_ref().is_some_and(|p| p.is_file())
        || openamika_pet::window::find_browser().is_some();
    Json(json!({
        "supported": true,
        "local": true,
        "installed": installed,
        "running": running,
        "session": owner,
    }))
}

async fn post_pet_open(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let action = headers
        .get("x-build-f-action")
        .and_then(|v| v.to_str().ok());
    if !is_local_request(Some(addr.ip()), &headers)
        || !same_origin_ok(&headers, st.scheme_hint())
        || !matches!(action, Some("open-pet" | "pet-open"))
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"detail":"Her desktop window can only be opened from this PC."})),
        )
            .into_response();
    }
    let payload: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    let power = payload.get("power").and_then(Value::as_bool) == Some(true);
    let mic = payload.get("mic").and_then(Value::as_bool) == Some(true);
    let camera = payload.get("camera").and_then(Value::as_bool) == Some(true);
    let voice_opt = payload.get("voice_output").and_then(Value::as_bool);

    let pet_name = openamika_pet::ipc::instance_name(&st.paths.root);
    if openamika_pet::ipc::is_running(&st.paths.root, &pet_name) {
        return Json(json!({"ok": true, "already_running": true})).into_response();
    }
    if power {
        for _ in 0..20 {
            if !st.dialog_reg.pet_status().0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let host = headers
        .get(HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("127.0.0.1:53000");
    let base_url = format!("{}://{host}", st.scheme_hint());
    let pet_bin = st
        .pet_exe
        .clone()
        .unwrap_or_else(|| PathBuf::from("openamika-pet"));
    let mut cmd = tokio::process::Command::new(pet_bin);
    cmd.arg("--root")
        .arg(&st.paths.root)
        .arg("--url")
        .arg(base_url)
        .arg("--close-with")
        .arg(std::process::id().to_string());
    if power {
        cmd.arg("--power");
    }
    if mic {
        cmd.arg("--mic");
    }
    if camera {
        cmd.arg("--camera");
    }
    match voice_opt {
        Some(true) => {
            cmd.arg("--voice-output");
        }
        Some(false) => {
            cmd.arg("--no-voice-output");
        }
        None => {}
    }
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
            cmd.env("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
        if std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
            && std::env::var_os("GDK_BACKEND").is_none()
        {
            cmd.env("GDK_BACKEND", "x11");
        }
    }
    match cmd.spawn() {
        Ok(mut child) => {
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
            for _ in 0..25 {
                if openamika_pet::ipc::is_running(&st.paths.root, &pet_name) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Json(json!({"ok": true})).into_response()
        }
        Err(err) => Json(json!({"ok": false, "code": "spawn_failed", "reason": err.to_string()}))
            .into_response(),
    }
}

async fn post_pet_close(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let action = headers
        .get("x-build-f-action")
        .and_then(|v| v.to_str().ok());
    if !is_local_request(Some(addr.ip()), &headers)
        || !same_origin_ok(&headers, st.scheme_hint())
        || !matches!(action, Some("close-pet" | "pet-close"))
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"detail":"Her desktop window can only be closed from this PC."})),
        )
            .into_response();
    }
    let (active, owner) = st.dialog_reg.pet_status();
    let had_session = active && owner == Some("pet");
    let pet_name = openamika_pet::ipc::instance_name(&st.paths.root);
    match openamika_pet::ipc::request_close(&st.paths.root, &pet_name, Duration::from_secs(3)) {
        Ok(closed) => {
            if closed && had_session {
                for _ in 0..25 {
                    if !st.dialog_reg.pet_status().0 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            Json(json!({"ok": closed, "had_session": had_session})).into_response()
        }
        Err(err) => {
            Json(json!({"ok": false, "code": "close_failed", "reason": err})).into_response()
        }
    }
}

async fn post_pet_install(headers: HeaderMap, State(st): State<AppState>) -> Response {
    let action = headers
        .get("x-build-f-action")
        .and_then(|v| v.to_str().ok());
    if !same_origin_ok(&headers, st.scheme_hint())
        || action.is_some_and(|a| !matches!(a, "install-pet" | "pet-install"))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    Json(json!({"ok": true, "installed": true, "note": "Pure-Rust openamika-pet ready."}))
        .into_response()
}

// ---------------- Proxy routes to Brain (:5202) & Messengers (:5215) ---------------- //

fn pick_fields(src: &Value, fields: &[&str]) -> Value {
    let mut out = serde_json::Map::new();
    if let Some(obj) = src.as_object() {
        for &f in fields {
            out.insert(f.to_string(), obj.get(f).cloned().unwrap_or(Value::Null));
        }
    }
    Value::Object(out)
}

async fn proxy_get(
    st: &AppState,
    base: &str,
    route: &str,
    fields: &[&str],
    timeout_s: u64,
    require_app_name: bool,
    err_msg: &str,
) -> Response {
    let url = format!("{}{route}", base.trim_end_matches('/'));
    let Ok(resp) = st
        .http
        .get(&url)
        .timeout(Duration::from_secs(timeout_s))
        .send()
        .await
    else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail": err_msg})),
        )
            .into_response();
    };
    if resp.status() != StatusCode::OK {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail": err_msg})),
        )
            .into_response();
    }
    let Ok(payload) = resp.json::<Value>().await else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail": err_msg})),
        )
            .into_response();
    };
    if require_app_name {
        if payload.get("app").and_then(Value::as_str) != Some(APP_NAME) {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({"detail": "Unexpected Build F status response"})),
            )
                .into_response();
        }
    } else if payload.get("ok").and_then(Value::as_bool) != Some(true) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail": err_msg})),
        )
            .into_response();
    }
    Json(pick_fields(&payload, fields)).into_response()
}

struct ControlSpec<'a> {
    base: &'a str,
    route: &'a str,
    action: &'a str,
    fields: &'a [&'a str],
    max_body: usize,
    check_busy: bool,
    timeout_s: u64,
    use_messengers_lock: bool,
}

async fn proxy_control(
    st: &AppState,
    headers: &HeaderMap,
    body: Bytes,
    spec: ControlSpec<'_>,
) -> Response {
    if !same_origin_ok(headers, st.scheme_hint())
        || headers
            .get("x-build-f-action")
            .and_then(|v| v.to_str().ok())
            != Some(spec.action)
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"detail":"Use the OpenAmika page for this action."})),
        )
            .into_response();
    }
    let ct = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if ct != "application/json" {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Json(json!({"detail":"JSON is required."})),
        )
            .into_response();
    }
    let forced = headers.get("x-build-f-force").and_then(|v| v.to_str().ok()) == Some("1");
    let lock = if spec.use_messengers_lock {
        &st.messengers_lock
    } else {
        &st.wipe_lock
    };
    if lock
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return (StatusCode::CONFLICT, Json(json!({"detail":{"code":"busy","message":"Another control action is in progress."}}))).into_response();
    }
    if spec.check_busy && !forced && st.dialog_reg.any_busy() {
        lock.store(false, Ordering::SeqCst);
        return (StatusCode::CONFLICT, Json(json!({"detail":{"code":"busy","message":"Wait for Amika to finish speaking, or press Unlock."}}))).into_response();
    }

    let res = async {
        if body.len() > spec.max_body {
            return (StatusCode::BAD_REQUEST, Json(json!({"detail":"Control request is too large."}))).into_response();
        }
        let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
            return (StatusCode::BAD_REQUEST, Json(json!({"detail":"Invalid JSON."}))).into_response();
        };
        if !payload.is_object() {
            return (StatusCode::BAD_REQUEST, Json(json!({"detail":"A JSON object is required."}))).into_response();
        }
        let url = format!("{}{}", spec.base.trim_end_matches('/'), spec.route);
        let resp = st
            .http
            .post(&url)
            .header("X-Build-F-Action", spec.action)
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .timeout(Duration::from_secs(spec.timeout_s))
            .send()
            .await;
        let Ok(resp) = resp else {
            return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"detail":"The action's result is unconfirmed. Refresh status before retrying."}))).into_response();
        };
        let status = resp.status();
        let Ok(val) = resp.json::<Value>().await else {
            return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"detail":"The action's result is unconfirmed."}))).into_response();
        };
        if matches!(status.as_u16(), 400 | 403 | 409 | 500 | 502 | 503 | 504) {
            let msg = val.get("error").and_then(Value::as_str).unwrap_or("Action was refused.");
            if let Some(code) = val.get("code").and_then(Value::as_str) {
                return (status, Json(json!({"detail":{"code":code,"message":msg}}))).into_response();
            }
            return (status, Json(json!({"detail": msg}))).into_response();
        }
        if status != StatusCode::OK || val.get("ok").and_then(Value::as_bool) != Some(true) {
            return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"detail":"Control result is unconfirmed"}))).into_response();
        }
        Json(pick_fields(&val, spec.fields)).into_response()
    }
    .await;

    lock.store(false, Ordering::SeqCst);
    res
}

async fn get_build_f_status(State(st): State<AppState>) -> Response {
    proxy_get(
        &st,
        &st.hane_url,
        "/api/build_f/status",
        &["app", "usage", "memory", "pricing", "template_check"],
        4,
        true,
        "Build F status unavailable",
    )
    .await
}
async fn get_build_f_models(State(st): State<AppState>) -> Response {
    proxy_get(
        &st,
        &st.hane_url,
        "/api/build_f/models",
        &[
            "ok",
            "selections",
            "options",
            "presets",
            "benchmark",
            "transport",
            "ollama",
            "openrouter_free",
            "selection_fallback",
        ],
        5,
        false,
        "Model choices are unavailable.",
    )
    .await
}
async fn post_build_f_models(State(st): State<AppState>, h: HeaderMap, b: Bytes) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/models",
            action: "select-models",
            fields: &[
                "ok",
                "selections",
                "options",
                "presets",
                "benchmark",
                "transport",
                "ollama",
                "openrouter_free",
                "selection_fallback",
            ],
            max_body: 8192,
            check_busy: true,
            timeout_s: 10,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn get_build_f_openrouter_free(State(st): State<AppState>) -> Response {
    proxy_get(
        &st,
        &st.hane_url,
        "/api/build_f/openrouter/free",
        &["ok", "models", "detected_at", "in_use"],
        6,
        false,
        "OpenRouter free catalog unavailable.",
    )
    .await
}
async fn post_build_f_openrouter_free_detect(
    State(st): State<AppState>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/openrouter/free/detect",
            action: "openrouter-free-detect",
            fields: &["ok", "models", "detected_at", "in_use"],
            max_body: 4096,
            check_busy: false,
            timeout_s: 20,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn post_build_f_openrouter_free_use(
    State(st): State<AppState>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/openrouter/free/use",
            action: "openrouter-free-use",
            fields: &["ok", "selections", "transport", "openrouter_free"],
            max_body: 8192,
            check_busy: true,
            timeout_s: 10,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn get_build_f_ollama(State(st): State<AppState>) -> Response {
    proxy_get(
        &st,
        &st.hane_url,
        "/api/build_f/ollama",
        &[
            "ok",
            "base_url",
            "num_ctx",
            "keep_alive",
            "detected_at",
            "version",
            "live_version",
            "models",
            "reachable",
            "error",
            "in_use",
        ],
        8,
        false,
        "Ollama status is unavailable.",
    )
    .await
}
async fn post_build_f_ollama_detect(
    State(st): State<AppState>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/ollama/detect",
            action: "ollama-detect",
            fields: &[
                "ok",
                "base_url",
                "num_ctx",
                "keep_alive",
                "detected_at",
                "version",
                "live_version",
                "models",
                "reachable",
                "error",
                "in_use",
            ],
            max_body: 8192,
            check_busy: false,
            timeout_s: 60,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn post_build_f_ollama_use(State(st): State<AppState>, h: HeaderMap, b: Bytes) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/ollama/use",
            action: "ollama-use",
            fields: &["ok", "selections", "transport", "in_use"],
            max_body: 8192,
            check_busy: true,
            timeout_s: 10,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn get_build_f_compat(State(st): State<AppState>) -> Response {
    proxy_get(
        &st,
        &st.hane_url,
        "/api/build_f/compat",
        &[
            "ok",
            "base_url",
            "models",
            "detected_at",
            "key_saved",
            "reachable",
            "error",
            "in_use",
            "servers",
        ],
        8,
        false,
        "Server status is unavailable.",
    )
    .await
}
async fn post_build_f_compat_detect(
    State(st): State<AppState>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/compat/detect",
            action: "compat-detect",
            fields: &[
                "ok",
                "base_url",
                "models",
                "detected_at",
                "key_saved",
                "reachable",
                "error",
                "in_use",
                "servers",
            ],
            max_body: 8192,
            check_busy: false,
            timeout_s: 60,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn post_build_f_compat_use(State(st): State<AppState>, h: HeaderMap, b: Bytes) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/compat/use",
            action: "compat-use",
            fields: &["ok", "selections", "transport", "in_use"],
            max_body: 8192,
            check_busy: true,
            timeout_s: 10,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn post_build_f_preset(State(st): State<AppState>, h: HeaderMap, b: Bytes) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/preset",
            action: "apply-preset",
            fields: &[
                "ok",
                "selections",
                "options",
                "presets",
                "benchmark",
                "transport",
                "ollama",
                "openrouter_free",
                "selection_fallback",
                "applied_preset",
            ],
            max_body: 8192,
            check_busy: true,
            timeout_s: 10,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn post_build_f_unlock(State(st): State<AppState>, h: HeaderMap, b: Bytes) -> Response {
    let resp = proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/unlock",
            action: "unlock",
            fields: &[
                "ok",
                "retired_requests",
                "recovered_jobs",
                "stopped",
                "still_running",
            ],
            max_body: 8192,
            check_busy: false,
            timeout_s: 20,
            use_messengers_lock: false,
        },
    )
    .await;
    if resp.status() == StatusCode::OK {
        st.dialog_reg.stop_her_all();
    }
    resp
}
async fn get_build_f_conversation(State(st): State<AppState>) -> Response {
    proxy_get(
        &st,
        &st.hane_url,
        "/api/build_f/conversation",
        &[
            "ok",
            "silence_remarks",
            "choices",
            "interval_s",
            "repeat_filter",
            "tts_first_audio_timeout_ms",
            "tts_sentence_timeout_ms",
        ],
        5,
        false,
        "Conversation settings are unavailable.",
    )
    .await
}
async fn post_build_f_conversation(State(st): State<AppState>, h: HeaderMap, b: Bytes) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/conversation",
            action: "conversation",
            fields: &[
                "ok",
                "silence_remarks",
                "choices",
                "interval_s",
                "repeat_filter",
                "tts_first_audio_timeout_ms",
                "tts_sentence_timeout_ms",
            ],
            max_body: 8192,
            check_busy: false,
            timeout_s: 10,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn post_build_f_meter_reset(State(st): State<AppState>, h: HeaderMap, b: Bytes) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/meter/reset",
            action: "reset-meter",
            fields: &["ok", "usage", "display_window"],
            max_body: 8192,
            check_busy: true,
            timeout_s: 10,
            use_messengers_lock: false,
        },
    )
    .await
}

async fn post_build_f_memory_requeue(
    State(st): State<AppState>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/memory/requeue",
            action: "requeue-memory",
            fields: &[
                "ok",
                "count",
                "requeued",
                "skipped",
                "flush_started",
                "memory",
            ],
            max_body: 4096,
            check_busy: true,
            timeout_s: 15,
            use_messengers_lock: false,
        },
    )
    .await
}

async fn post_build_f_wipe_or_reset(
    st: AppState,
    headers: HeaderMap,
    body: Bytes,
    is_full_reset: bool,
) -> Response {
    let action = if is_full_reset {
        "reset-all"
    } else {
        "wipe-memory"
    };
    let confirm_word = if is_full_reset { "RESET" } else { "WIPE" };
    let route = if is_full_reset {
        "/api/build_f/reset"
    } else {
        "/api/build_f/wipe"
    };
    if !same_origin_ok(&headers, st.scheme_hint())
        || headers
            .get("x-build-f-action")
            .and_then(|v| v.to_str().ok())
            != Some(action)
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"detail":"Confirmation header missing or foreign origin."})),
        )
            .into_response();
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail":"Invalid request JSON."})),
        )
            .into_response();
    };
    if payload.get("confirmation").and_then(Value::as_str) != Some(confirm_word) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail": format!("Type {confirm_word} to confirm.")})),
        )
            .into_response();
    }
    let force = payload
        .get("force")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let wait_s = payload
        .get("wait_s")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .clamp(0.0, 20.0);
    if !force && wait_s > 0.0 {
        st.dialog_reg.wait_idle(wait_s).await;
    }
    if st
        .wipe_lock
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
        || (!force && st.dialog_reg.any_busy())
    {
        st.wipe_lock.store(false, Ordering::SeqCst);
        return (
            StatusCode::CONFLICT,
            Json(json!({"detail":{"code":"busy","message":"Amika is busy."}})),
        )
            .into_response();
    }
    let url = format!("{}{route}", st.hane_url);
    let resp = st
        .http
        .post(&url)
        .header("X-Build-F-Action", action)
        .body(body)
        .timeout(Duration::from_secs(90))
        .send()
        .await;
    let out = match resp {
        Ok(r) if r.status() == StatusCode::OK => match r.json::<Value>().await {
            Ok(v) if v.get("ok").and_then(Value::as_bool) == Some(true) => {
                let bid = v.get("backup_id").and_then(Value::as_str).map(String::from);
                st.dialog_reg.retire_all(bid);
                let fields: &[&str] = if is_full_reset {
                    &[
                        "ok",
                        "backup_id",
                        "restored",
                        "user_name",
                        "persona_name",
                        "timezone",
                        "city",
                        "onboarded",
                        "memory",
                        "usage",
                    ]
                } else {
                    &["ok", "backup_id", "memory", "usage"]
                };
                Json(pick_fields(&v, fields)).into_response()
            }
            _ => {
                st.dialog_reg.retire_all(None);
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({"detail":"Reset outcome unconfirmed."})),
                )
                    .into_response()
            }
        },
        Ok(r) => (
            r.status(),
            Json(json!({"detail":"Reset refused by brain."})),
        )
            .into_response(),
        Err(_) => {
            st.dialog_reg.retire_all(None);
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"detail":"Reset outcome unconfirmed."})),
            )
                .into_response()
        }
    };
    st.wipe_lock.store(false, Ordering::SeqCst);
    out
}

async fn post_build_f_wipe(State(st): State<AppState>, h: HeaderMap, b: Bytes) -> Response {
    post_build_f_wipe_or_reset(st, h, b, false).await
}
async fn post_build_f_reset(State(st): State<AppState>, h: HeaderMap, b: Bytes) -> Response {
    post_build_f_wipe_or_reset(st, h, b, true).await
}
async fn post_build_f_forget(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    if !is_local_request(Some(addr.ip()), &h) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"detail":"Forgetting a person works only on this PC."})),
        )
            .into_response();
    }
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/forget",
            action: "forget-person",
            fields: &[
                "ok",
                "events",
                "facts",
                "files",
                "query_embeddings",
                "turns",
                "reflection_notes",
                "recalled_in",
                "provider_responses",
            ],
            max_body: 1024,
            check_busy: true,
            timeout_s: 30,
            use_messengers_lock: false,
        },
    )
    .await
}

const TOOLS_FIELDS: &[&str] = &[
    "ok",
    "enabled",
    "clerk_role",
    "limits",
    "servers",
    "pending",
    "jobs",
    "relay_queue",
    "log",
    "config",
    "dialogue",
    "iot_disclaimer",
];

async fn get_build_f_tools(State(st): State<AppState>) -> Response {
    proxy_get(
        &st,
        &st.hane_url,
        "/api/build_f/tools",
        TOOLS_FIELDS,
        30,
        false,
        "Tool status is unavailable.",
    )
    .await
}
async fn post_build_f_tools_config(
    State(st): State<AppState>,
    ConnectInfo(a): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    if !is_local_request(Some(a.ip()), &h) {
        return StatusCode::FORBIDDEN.into_response();
    }
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/tools/config",
            action: "tools-config",
            fields: TOOLS_FIELDS,
            max_body: 65536,
            check_busy: true,
            timeout_s: 10,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn post_build_f_tools_test(
    State(st): State<AppState>,
    ConnectInfo(a): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    if !is_local_request(Some(a.ip()), &h) {
        return StatusCode::FORBIDDEN.into_response();
    }
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/tools/test",
            action: "tools-test",
            fields: &["ok", "server", "kind", "tools", "health"],
            max_body: 8192,
            check_busy: true,
            timeout_s: 15,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn post_build_f_tools_approve(
    State(st): State<AppState>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/tools/approve",
            action: "tools-approve",
            fields: &["ok", "result", "is_error", "job"],
            max_body: 8192,
            check_busy: true,
            timeout_s: 10,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn post_build_f_tools_start(
    State(st): State<AppState>,
    ConnectInfo(a): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    if !is_local_request(Some(a.ip()), &h) {
        return StatusCode::FORBIDDEN.into_response();
    }
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/tools/start",
            action: "tools-start",
            fields: &["ok", "server", "health", "started"],
            max_body: 8192,
            check_busy: true,
            timeout_s: 20,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn post_build_f_tools_job(State(st): State<AppState>, h: HeaderMap, b: Bytes) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/tools/job",
            action: "tools-job",
            fields: &["ok", "result", "job"],
            max_body: 8192,
            check_busy: true,
            timeout_s: 10,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn post_build_f_tools_dismiss(
    State(st): State<AppState>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/tools/dismiss",
            action: "tools-dismiss",
            fields: &["ok"],
            max_body: 8192,
            check_busy: true,
            timeout_s: 10,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn get_build_f_persona(State(st): State<AppState>) -> Response {
    proxy_get(
        &st,
        &st.hane_url,
        "/api/build_f/persona",
        &[
            "ok",
            "user_name",
            "persona_name",
            "timezone",
            "city",
            "onboarded",
            "clock",
            "timezones",
            "files",
            "template_check",
        ],
        8,
        false,
        "Personality data is unavailable.",
    )
    .await
}
async fn post_build_f_persona_save(State(st): State<AppState>, h: HeaderMap, b: Bytes) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/persona/save",
            action: "persona-save",
            fields: &["ok", "target", "problems", "note", "template_check"],
            max_body: 300_000,
            check_busy: true,
            timeout_s: 10,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn post_build_f_persona_identity(
    State(st): State<AppState>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/persona/identity",
            action: "persona-identity",
            fields: &[
                "ok",
                "user_name",
                "persona_name",
                "timezone",
                "city",
                "onboarded",
                "clock",
                "note",
            ],
            max_body: 8192,
            check_busy: true,
            timeout_s: 10,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn get_build_f_persona_simple(State(st): State<AppState>) -> Response {
    proxy_get(
        &st,
        &st.hane_url,
        "/api/build_f/persona/simple",
        &["ok", "user_name", "persona_name", "story", "days", "about"],
        8,
        false,
        "Persona builder data is unavailable.",
    )
    .await
}
async fn post_build_f_persona_simple(
    State(st): State<AppState>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/persona/simple",
            action: "persona-simple",
            fields: &["ok", "touched", "problems"],
            max_body: 200_000,
            check_busy: true,
            timeout_s: 10,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn get_build_f_openrouter_key(
    State(st): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<BTreeMap<String, String>>,
) -> Response {
    let want = q.get("credits").is_some_and(|v| v == "1");
    let suffix = if want {
        "/api/build_f/openrouter_key?credits=1"
    } else {
        "/api/build_f/openrouter_key"
    };
    proxy_get(
        &st,
        &st.hane_url,
        suffix,
        &["ok", "present", "hint", "credits"],
        if want { 15 } else { 5 },
        false,
        "Key status unavailable.",
    )
    .await
}
async fn post_build_f_openrouter_key(
    State(st): State<AppState>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/openrouter_key",
            action: "openrouter-key",
            fields: &["ok", "present", "hint", "note", "credits"],
            max_body: 8192,
            check_busy: true,
            timeout_s: 25,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn get_build_f_openrouter_catalog(
    State(st): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<BTreeMap<String, String>>,
) -> Response {
    let suffix = if q.get("refresh").is_some_and(|v| v == "1") {
        "/api/build_f/openrouter/catalog?refresh=1"
    } else {
        "/api/build_f/openrouter/catalog"
    };
    proxy_get(
        &st,
        &st.hane_url,
        suffix,
        &[
            "ok",
            "checked",
            "checked_at",
            "missing",
            "preset",
            "preset_missing",
            "error",
            "note",
        ],
        30,
        false,
        "Model check unavailable.",
    )
    .await
}
async fn get_build_f_iot(State(st): State<AppState>) -> Response {
    proxy_get(
        &st,
        &st.hane_url,
        "/api/build_f/iot",
        &[
            "ok",
            "enabled",
            "connected",
            "server",
            "health",
            "devices",
            "discovery",
            "error",
            "blocked",
            "iot_disclaimer",
        ],
        20,
        false,
        "Smart home data is unavailable.",
    )
    .await
}
async fn post_build_f_iot_device(State(st): State<AppState>, h: HeaderMap, b: Bytes) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/iot/device",
            action: "iot-device",
            fields: &["ok", "device", "result", "error"],
            max_body: 8192,
            check_busy: false,
            timeout_s: 15,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn post_build_f_iot_pairing(State(st): State<AppState>, h: HeaderMap, b: Bytes) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/iot/pairing",
            action: "iot-pairing",
            fields: &["ok", "result", "discovery", "error"],
            max_body: 8192,
            check_busy: false,
            timeout_s: 15,
            use_messengers_lock: false,
        },
    )
    .await
}
async fn get_build_f_iot_disclaimer(State(st): State<AppState>) -> Response {
    proxy_get(
        &st,
        &st.hane_url,
        "/api/build_f/iot/disclaimer",
        &[
            "ok",
            "accepted",
            "required",
            "version",
            "accepted_version",
            "accepted_at",
            "statement",
        ],
        5,
        false,
        "IoT disclaimer status unavailable.",
    )
    .await
}
async fn post_build_f_iot_disclaimer(
    State(st): State<AppState>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.hane_url,
            route: "/api/build_f/iot/disclaimer",
            action: "iot-disclaimer",
            fields: &["ok", "iot_disclaimer"],
            max_body: 8192,
            check_busy: false,
            timeout_s: 10,
            use_messengers_lock: false,
        },
    )
    .await
}

const MESSENGER_FIELDS: &[&str] = &[
    "ok",
    "sfx_emoji",
    "limits",
    "discord",
    "telegram",
    "last_chat",
    "live",
    "brain",
    "light",
    "discord_library",
    "config_path",
];

async fn get_build_f_messengers(State(st): State<AppState>) -> Response {
    proxy_get(
        &st,
        &st.messengers_url,
        "/api/status",
        MESSENGER_FIELDS,
        5,
        false,
        "The messengers service is not answering.",
    )
    .await
}
async fn post_build_f_messengers(State(st): State<AppState>, h: HeaderMap, b: Bytes) -> Response {
    let mut fields = MESSENGER_FIELDS.to_vec();
    fields.push("saved");
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.messengers_url,
            route: "/api/config",
            action: "messengers",
            fields: &fields,
            max_body: 65536,
            check_busy: false,
            timeout_s: 10,
            use_messengers_lock: true,
        },
    )
    .await
}
async fn get_build_f_messengers_channels(State(st): State<AppState>) -> Response {
    proxy_get(
        &st,
        &st.messengers_url,
        "/api/channels",
        &["ok", "connected", "servers"],
        5,
        false,
        "Her bot's channels cannot be listed now.",
    )
    .await
}
async fn post_build_f_messengers_advisor_test(
    State(st): State<AppState>,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    proxy_control(
        &st,
        &h,
        b,
        ControlSpec {
            base: &st.messengers_url,
            route: "/api/advisor_test",
            action: "messengers",
            fields: &["ok", "use", "advisor", "model", "answered", "ms", "why"],
            max_body: 8192,
            check_busy: false,
            timeout_s: 35,
            use_messengers_lock: true,
        },
    )
    .await
}

pub async fn serve(
    state: AppState,
    host: &str,
    port: u16,
    shutdown_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .map_err(|e| format!("invalid bind addr {host}:{port}: {e}"))?;
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| format!("bind {addr}: {e}"))?;
    let guard_cfg = LocalGuardConfig::from_env(port);
    let app = build_router(state, guard_cfg);
    let mut stop_rx = shutdown_rx;
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        let _ = stop_rx.changed().await;
    })
    .await
    .map_err(|e| format!("speech gateway error: {e}"))
}

pub fn unused_ip_ref(_ip: IpAddr) {}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tempfile::tempdir;
    use tower::ServiceExt;

    #[tokio::test]
    async fn health_voice_map_stage_and_guards_work() {
        let tmp = tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("ui")).unwrap();
        fs::create_dir_all(tmp.path().join("speech/static/sfx")).unwrap();
        fs::create_dir_all(tmp.path().join("avatar/models/Amika")).unwrap();
        fs::write(
            tmp.path().join("ui/use.html"),
            "<html><link rel=\"stylesheet\" href=\"/ui/app.css\"><script src=\"/static/app.js\"></script></html>",
        )
        .unwrap();
        fs::write(tmp.path().join("ui/app.css"), "body { color: #fff; }").unwrap();
        fs::write(
            tmp.path().join("speech/static/app.js"),
            "console.log('hi');",
        )
        .unwrap();

        let st = SpeechState::new_default(tmp.path().to_path_buf()).unwrap();
        let app = build_router(st.clone(), LocalGuardConfig::new("", 53000));

        let health = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .header(HOST, "127.0.0.1:53000")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(health.status(), StatusCode::OK);

        let page = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/use")
                    .header(HOST, "127.0.0.1:53000")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(page.headers().get("x-frame-options").unwrap(), "SAMEORIGIN");
        let html =
            String::from_utf8_lossy(&axum::body::to_bytes(page.into_body(), 4096).await.unwrap())
                .to_string();
        assert!(html.contains("/static/app.js?v="));
        assert!(html.contains("/ui/app.css?v="));

        let css = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/ui/app.css")
                    .header(HOST, "127.0.0.1:53000")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(css.status(), StatusCode::OK);
        assert_eq!(
            css.headers().get(CONTENT_TYPE).unwrap(),
            "text/css; charset=utf-8"
        );

        let bad_host = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .header(HOST, "evil.example:53000")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_host.status(), StatusCode::BAD_REQUEST);

        // First-run root redirect -> /setup + legacy /guide redirect + /api/guide/status + /api/guide/save
        fs::create_dir_all(tmp.path().join("config")).unwrap();
        fs::create_dir_all(tmp.path().join("scripts")).unwrap();
        fs::write(tmp.path().join("ui/setup.html"), "<html>Setup</html>").unwrap();
        fs::write(
            tmp.path().join("scripts/OpenAmika_Free_GPU_Voice.ipynb"),
            r#"{"cells":[]}"#,
        )
        .unwrap();
        fs::write(tmp.path().join("settings.json"), r#"{"tts_url":""}"#).unwrap();

        let root_redir = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(HOST, "127.0.0.1:53000")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(root_redir.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(root_redir.headers().get("location").unwrap(), "/setup");

        let legacy_guide = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/guide")
                    .header(HOST, "127.0.0.1:53000")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(legacy_guide.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(legacy_guide.headers().get("location").unwrap(), "/setup");

        let save_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/guide/save")
                    .header(HOST, "127.0.0.1:53000")
                    .header("origin", "http://127.0.0.1:53000")
                    .header("x-build-f-action", "guide-save")
                    .body(Body::from(
                        r#"{"tts_url":"https://demo.trycloudflare.com","browser_tts":true,"openrouter_tts":true,"openrouter_tts_model":"fish-audio/s3-pro:free","openrouter_tts_voice":"amika_anime","voice_tone_preset":"amika","guide_done":true}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_resp.status(), StatusCode::OK);

        let status_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/guide/status")
                    .header(HOST, "127.0.0.1:53000")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(status_resp.status(), StatusCode::OK);
        let status_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(status_resp.into_body(), 8192)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(status_json["tts_url"], "https://demo.trycloudflare.com");
        assert_eq!(status_json["browser_tts"], true);
        assert_eq!(status_json["openrouter_tts"], true);
        assert_eq!(
            status_json["openrouter_tts_model"],
            "fish-audio/s3-pro:free"
        );
        assert_eq!(status_json["openrouter_tts_voice"], "amika_anime");
        assert_eq!(status_json["voice_tone_preset"], "amika");
        assert_eq!(status_json["guide_done"], true);

        let root_after = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(HOST, "127.0.0.1:53000")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(root_after.headers().get("location").unwrap(), "/use");

        let nb_resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/guide/colab-notebook")
                    .header(HOST, "127.0.0.1:53000")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(nb_resp.status(), StatusCode::OK);
        assert_eq!(st.tts_audio_format, "wav");

        let eng = tmp.path().join("vendor").join("tts-engine");
        fs::create_dir_all(eng.join("Speakers").join("MekaHime_Amika")).unwrap();
        fs::create_dir_all(eng.join(".venv").join("bin")).unwrap();
        fs::write(eng.join("main.py"), "").unwrap();
        fs::write(
            eng.join("Speakers")
                .join("MekaHime_Amika")
                .join("MekaHime_Amika.ckpt"),
            "",
        )
        .unwrap();
        fs::write(eng.join(".venv").join("bin").join("python"), "").unwrap();
        assert!(check_mekahime_dir(&eng, None).is_some());
    }
}
