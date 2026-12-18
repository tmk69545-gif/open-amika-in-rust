//! Unified in-process runtime orchestrator, child-service lifecycle, readiness polling, and
//! live wipe control for `openamika`.

#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use messengers_rs::http::serve as serve_messengers;
use messengers_rs::service::Service as MessengerService;
use openamika_brain::controls::wipe_offline;
use openamika_brain::embed::{EmbedConfig, serve_embedder};
use openamika_brain::engine::{BrainConfig, serve as serve_brain};
use openamika_brain::memory::read_json;
use openamika_brain::providers::{compat_base_url, read_env_var};
use openamika_iot::disclaimer::{IOT_DISCLAIMER_VERSION, refusal as iot_refusal};
use openamika_pet::geometry::{chat_url, pet_url};
use openamika_pet::ipc::{InstanceGuard, instance_name};
use openamika_pet::window::{open_url_in_browser, run_browser_pet};
use openamika_speech::server::{SpeechPaths, SpeechState, serve as serve_speech};
use openamika_speech::vad_asr::{
    AsrBackend, HttpAsrBackend, IdleAsrBackend, OpenAiCompatAsrBackend,
};
use openamika_vision::backend::{
    DisabledVisionBackend, OllamaVisionBackend, OpenAiVisionBackend, VisionBackend,
};
use openamika_vision::service::{VisionConfig, VisionState, serve as serve_vision};
use reqwest::Client;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tts_engine_rs::engine::TtsConfig;
use tts_engine_rs::server::serve as serve_tts;
use tts_engine_rs::speaker::discover_speakers;

use crate::preflight::{configured_ports, load_settings, run_preflight};
use crate::setup::{ensure_first_run_bootstrap, is_first_launch_guide};
use crate::stop::{
    TrackedProc, proc_stat, remove_instance_record, stop_stack, write_instance_record,
};

#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub root: PathBuf,
    pub no_browser: bool,
    pub pet: bool,
    pub guide: bool,
}

async fn wait_shutdown(mut rx: watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    let _ = rx.changed().await;
}

async fn wait_terminate_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        let ctrl_c = tokio::signal::ctrl_c();
        if let Some(ref mut term) = sigterm {
            tokio::select! {
                _ = ctrl_c => {}
                _ = term.recv() => {}
            }
        } else {
            let _ = ctrl_c.await;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn read_self_rss_mb() -> Option<f64> {
    let raw = fs::read_to_string("/proc/self/status").ok()?;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: f64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some((kb / 1024.0 * 10.0).round() / 10.0);
        }
    }
    None
}

fn iot_accepted(root: &Path) -> bool {
    if iot_refusal(None, None).is_none() {
        return true;
    }
    let tools: Value =
        read_json(&root.join("config").join("tools.json")).unwrap_or_else(|_| json!({}));
    let disc = tools.get("iot_disclaimer");
    let ver = disc
        .and_then(|d| d.get("version"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let at = disc
        .and_then(|d| d.get("accepted_at"))
        .and_then(Value::as_str)
        .unwrap_or("");
    ver == IOT_DISCLAIMER_VERSION && !at.is_empty()
}

fn is_iot_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "mqtt" | "zigbee2mqtt" | "iot" | "openamika-iot"
    )
}

fn resolve_rel(root: &Path, raw: &str) -> String {
    let p = Path::new(raw);
    if p.is_absolute() || !raw.contains(['/', '\\']) {
        raw.to_string()
    } else {
        root.join(p).to_string_lossy().into_owned()
    }
}

struct SpawnedExternal {
    name: String,
    child: Child,
}

fn program_runnable(prog: &str) -> bool {
    let p = Path::new(prog);
    if p.is_file() {
        return true;
    }
    if !prog.contains(['/', '\\'])
        && let Some(path_var) = std::env::var_os("PATH")
    {
        return std::env::split_paths(&path_var).any(|dir| dir.join(prog).is_file());
    }
    false
}

fn parse_service_cmd(root: &Path, cfg: &Value) -> Vec<String> {
    let mut cmd: Vec<String> = cfg
        .get("command")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if let Some(first) = cmd.first_mut() {
        *first = resolve_rel(root, first);
    }
    cmd
}

pub(crate) fn detect_groq_asr(root: &Path) -> Option<(String, String)> {
    let api_key = std::env::var("OPENAI_COMPAT_API_KEY")
        .ok()
        .map(|s| s.trim().trim_matches(['"', '\'']).to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            read_env_var(&root.join("brain").join(".env"), "OPENAI_COMPAT_API_KEY")
                .map(|s| s.trim().trim_matches(['"', '\'']).to_string())
                .filter(|s| !s.is_empty())
        })?;
    let cfg = read_json::<Value>(&root.join("config").join("openai_compat.json"))
        .unwrap_or_else(|_| json!({}));
    let base_raw = cfg
        .get("base_url")
        .or_else(|| cfg.get("key_base_url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://api.groq.com/openai/v1");
    let base = compat_base_url(Some(base_raw)).ok()?;
    if base.to_ascii_lowercase().contains("groq.com") || api_key.starts_with("gsk_") {
        Some((api_key, base))
    } else {
        None
    }
}

fn service_cwd(root: &Path, cfg: &Value) -> PathBuf {
    cfg.get("cwd")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| resolve_rel(root, s))
        .map(PathBuf::from)
        .unwrap_or_else(|| root.to_path_buf())
}

fn missing_python_script_arg(root: &Path, cwd: &Path, cmd: &[String]) -> bool {
    cmd.iter().skip(1).any(|arg| {
        arg.ends_with(".py")
            && !Path::new(arg).is_file()
            && !cwd.join(arg).is_file()
            && !root.join(arg).is_file()
    })
}

async fn spawn_external_helpers(
    root: &Path,
    settings: Option<&Value>,
    client: &Client,
) -> (Vec<SpawnedExternal>, bool) {
    let mut spawned = Vec::new();
    let mut external_tts_handled = false;
    let accepted = iot_accepted(root);
    let logs_dir = root.join("logs");
    let _ = fs::create_dir_all(&logs_dir);

    if let Some(services) = settings
        .and_then(|s| s.get("services"))
        .and_then(Value::as_object)
    {
        for (name, cfg) in services {
            if name.starts_with('_') {
                continue;
            }
            if cfg.get("enabled").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            if !accepted && is_iot_name(name) {
                continue;
            }
            let cmd = parse_service_cmd(root, cfg);
            let cwd = service_cwd(root, cfg);
            if matches!(name.as_str(), "tts" | "asr") {
                if name == "asr" && detect_groq_asr(root).is_some() {
                    continue;
                }
                if let Some(health_url) = cfg
                    .get("health")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    && poll_health(client, health_url, Duration::from_millis(300)).await
                {
                    if name == "tts" {
                        external_tts_handled = true;
                    }
                    continue;
                }
                if cmd.is_empty()
                    || !program_runnable(&cmd[0])
                    || missing_python_script_arg(root, &cwd, &cmd)
                {
                    continue;
                }
                if name == "tts" {
                    external_tts_handled = true;
                }
            } else if cmd.is_empty() {
                continue;
            }
            if let Some(child) = spawn_logged_child(root, &logs_dir, name, &cmd, cfg) {
                spawned.push(SpawnedExternal {
                    name: name.clone(),
                    child,
                });
            }
        }
    }

    let tools: Value =
        read_json(&root.join("config").join("tools.json")).unwrap_or_else(|_| json!({}));
    if tools.get("enabled").and_then(Value::as_bool) == Some(true)
        && let Some(servers) = tools.get("mcpServers").and_then(Value::as_object)
    {
        for (name, scfg) in servers {
            if scfg.get("enabled").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            if !accepted && is_iot_name(name) {
                continue;
            }
            let Some(auto) = scfg.get("autostart") else {
                continue;
            };
            let cmd = parse_autostart_cmd(root, auto);
            if cmd.is_empty() {
                continue;
            }
            if let Some(child) =
                spawn_logged_child(root, &logs_dir, &format!("agent-{name}"), &cmd, auto)
            {
                spawned.push(SpawnedExternal {
                    name: format!("agent-{name}"),
                    child,
                });
            }
        }
    }

    (spawned, external_tts_handled)
}

fn parse_autostart_cmd(root: &Path, auto: &Value) -> Vec<String> {
    if let Some(line) = auto.as_str() {
        let mut parts: Vec<String> = line.split_whitespace().map(str::to_string).collect();
        if let Some(first) = parts.first_mut() {
            *first = resolve_rel(root, first);
        }
        return parts;
    }
    if let Some(obj) = auto.as_object() {
        let prog = obj
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if prog.is_empty() {
            return Vec::new();
        }
        let mut out = vec![resolve_rel(root, prog)];
        if let Some(args) = obj.get("args").and_then(Value::as_array) {
            for a in args.iter().filter_map(Value::as_str) {
                out.push(a.to_string());
            }
        }
        return out;
    }
    Vec::new()
}

fn spawn_logged_child(
    root: &Path,
    logs_dir: &Path,
    name: &str,
    cmd: &[String],
    cfg: &Value,
) -> Option<Child> {
    let log_path = logs_dir.join(format!("{name}.log"));
    let log_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .ok()?;
    let log_err = log_file.try_clone().ok()?;
    let cwd = cfg
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| root.join(s))
        .unwrap_or_else(|| root.to_path_buf());

    let mut command = Command::new(&cmd[0]);
    command
        .args(&cmd[1..])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err));

    if let Some(env_map) = cfg.get("env").and_then(Value::as_object) {
        for (k, v) in env_map {
            if let Some(sv) = v.as_str() {
                command.env(k, sv);
            }
        }
    }

    match command.spawn() {
        Ok(child) => Some(child),
        Err(err) => {
            eprintln!("[launcher] failed to start optional service {name}: {err}");
            None
        }
    }
}

fn build_vision_backend(root: &Path, settings: Option<&Value>) -> Arc<dyn VisionBackend> {
    let backend = settings
        .and_then(|s| s.pointer("/vision/backend"))
        .and_then(Value::as_str)
        .unwrap_or("disabled")
        .trim()
        .to_ascii_lowercase();
    let model = settings
        .and_then(|s| s.pointer("/vision/model"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let max_tokens = settings
        .and_then(|s| s.pointer("/vision/max_tokens"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(160);

    if backend == "ollama" && !model.is_empty() {
        let ollama_cfg: Value =
            read_json(&root.join("config").join("ollama.json")).unwrap_or_else(|_| json!({}));
        let base_url = settings
            .and_then(|s| s.pointer("/vision/endpoint_url"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| ollama_cfg.get("base_url").and_then(Value::as_str))
            .unwrap_or("http://127.0.0.1:11434");
        if let Ok(b) = OllamaVisionBackend::new(base_url, &model, max_tokens) {
            return Arc::new(b);
        }
    }

    if (backend == "openai" || backend == "compat") && !model.is_empty() {
        let env_path = root.join("brain").join(".env");
        let explicit_ep = settings
            .and_then(|s| s.pointer("/vision/endpoint_url"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let endpoint = explicit_ep.unwrap_or_else(|| {
            let compat_cfg: Value = read_json(&root.join("config").join("openai_compat.json"))
                .unwrap_or_else(|_| json!({}));
            let raw_ep = compat_cfg
                .get("base_url")
                .or_else(|| compat_cfg.get("key_base_url"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| read_env_var(&env_path, "OPENAI_COMPAT_BASE_URL"));
            let base = compat_base_url(raw_ep.as_deref()).unwrap_or_default();
            if base.is_empty() {
                String::new()
            } else {
                format!("{}/chat/completions", base.trim_end_matches('/'))
            }
        });
        let explicit_key = settings
            .and_then(|s| s.pointer("/vision/api_key"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let api_key = explicit_key.unwrap_or_else(|| {
            let key_name = if endpoint.contains("openrouter.ai") {
                "OPENROUTER_API_KEY"
            } else {
                "OPENAI_COMPAT_API_KEY"
            };
            read_env_var(&env_path, key_name)
                .filter(|k| !k.is_empty() && !k.ends_with("your-key-here"))
                .unwrap_or_default()
        });
        if !endpoint.is_empty()
            && let Ok(b) = OpenAiVisionBackend::new(endpoint, api_key, &model, max_tokens)
        {
            return Arc::new(b);
        }
    }

    Arc::new(DisabledVisionBackend { model })
}

async fn poll_health(client: &Client, url: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(resp) = client
            .get(url)
            .timeout(Duration::from_millis(900))
            .send()
            .await
            && resp.status().is_success()
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

fn spawn_task_with_shutdown<F>(
    name: &'static str,
    shutdown_rx: watch::Receiver<bool>,
    fut: F,
) -> JoinHandle<()>
where
    F: std::future::Future<Output = Result<(), String>> + Send + 'static,
{
    tokio::spawn(async move {
        tokio::select! {
            res = fut => {
                if let Err(err) = res {
                    eprintln!("[{name}] exited with error: {err}");
                }
            }
            _ = wait_shutdown(shutdown_rx) => {}
        }
    })
}

fn sibling_pet_exe(root: &Path) -> Option<PathBuf> {
    let bin_name = format!("openamika-pet{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join(&bin_name)))
        .filter(|p| p.is_file())
        .or_else(|| {
            let fallback = root
                .join("rust")
                .join("target")
                .join("release")
                .join(&bin_name);
            fallback.is_file().then_some(fallback)
        })
}

fn open_ui(root: &Path, chat_port: u16, pet: bool, force_guide: bool) {
    let has_display = cfg!(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "android"
    )) || std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    if !has_display {
        return;
    }

    if pet {
        let root_buf = root.to_path_buf();
        let settings_path = root.join("settings.json");
        let base = chat_url(&settings_path);
        let target = pet_url(&base, false, false, None);
        let name = instance_name(&root_buf);
        let parent_pid = std::process::id();
        if let Some(pet_exe) = sibling_pet_exe(root) {
            let mut cmd = Command::new(pet_exe);
            cmd.args([
                "--root",
                &root_buf.to_string_lossy(),
                "--url",
                &base,
                "--close-with",
                &parent_pid.to_string(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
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
            if let Ok(mut child) = cmd.spawn() {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            return;
        }
        std::thread::spawn(move || match InstanceGuard::claim(&root_buf, &name) {
            Ok(Some(guard)) => {
                if let Err(err) =
                    run_browser_pet(&root_buf, &name, &base, &target, Some(parent_pid), guard)
                {
                    eprintln!("[pet] {err}");
                }
            }
            Ok(None) => {}
            Err(err) => eprintln!("[pet] {err}"),
        });
        return;
    }

    let url = if force_guide || is_first_launch_guide(root) {
        format!("http://localhost:{chat_port}/setup")
    } else {
        format!("http://localhost:{chat_port}")
    };
    open_url_in_browser(&url);
}

pub async fn launch_stack(opts: LaunchOptions) -> Result<(), String> {
    let root = opts
        .root
        .canonicalize()
        .unwrap_or_else(|_| opts.root.clone());

    ensure_first_run_bootstrap(&root).await?;

    let stopped = stop_stack(&root)?;
    if !stopped.is_empty() {
        println!(
            "OpenAmika: cleanly stopped previous instance PID(s) {:?}",
            stopped.keys().collect::<Vec<_>>()
        );
    }

    let started = Instant::now();
    let settings = load_settings(&root);
    let ports = configured_ports(settings.as_ref());
    let embedder_port = *ports.get("embedder").unwrap_or(&8011);
    let brain_port = *ports.get("brain").unwrap_or(&5202);
    let messengers_port = *ports.get("messengers").unwrap_or(&5215);
    let speech_port = *ports.get("speech").unwrap_or(&53000);
    let vision_port_opt = ports.get("vision").copied();
    let tts_port_opt = ports.get("tts").copied();

    let client = openamika_po_contract::http::client_builder()
        .timeout(Duration::from_secs(2))
        .build()
        .map_err(|e| format!("http client: {e}"))?;

    let (mut external_children, external_tts_handled) =
        spawn_external_helpers(&root, settings.as_ref(), &client).await;
    let tracked: Vec<TrackedProc> = external_children
        .iter()
        .map(|s| {
            let pid = s.child.id();
            let exe = fs::read_link(format!("/proc/{pid}/exe"))
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            TrackedProc {
                pid,
                name: s.name.clone(),
                exe,
                start_ticks: proc_stat(pid).map(|st| st.3),
            }
        })
        .collect();
    write_instance_record(&root, tracked);

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut handles: Vec<JoinHandle<()>> = Vec::new();

    let embed_cfg = EmbedConfig {
        port: embedder_port,
        ..EmbedConfig::default()
    };
    handles.push(spawn_task_with_shutdown(
        "embedder",
        shutdown_rx.clone(),
        serve_embedder(embed_cfg),
    ));
    let emb_ok = poll_health(
        &client,
        &format!("http://127.0.0.1:{embedder_port}/health"),
        Duration::from_secs(15),
    )
    .await;

    let mut brain_cfg = BrainConfig::from_root(&root);
    brain_cfg.port = brain_port;
    brain_cfg.embed_url = format!("http://127.0.0.1:{embedder_port}");
    handles.push(spawn_task_with_shutdown(
        "brain",
        shutdown_rx.clone(),
        serve_brain(brain_cfg),
    ));
    let brain_ok = poll_health(
        &client,
        &format!("http://127.0.0.1:{brain_port}/api/evo/health"),
        Duration::from_secs(30),
    )
    .await;

    let msg_svc = MessengerService::new(
        root.join("config").join("messengers.json"),
        format!("http://127.0.0.1:{brain_port}"),
    );
    let msg_listen = format!("127.0.0.1:{messengers_port}");
    handles.push(spawn_task_with_shutdown(
        "messengers",
        shutdown_rx.clone(),
        async move { serve_messengers(msg_svc, &msg_listen).await },
    ));

    let vlm_url = if let Some(vp) = vision_port_opt {
        let v_backend = build_vision_backend(&root, settings.as_ref());
        let v_repo = settings
            .as_ref()
            .and_then(|s| s.pointer("/vision/model"))
            .and_then(Value::as_str)
            .unwrap_or("disabled")
            .to_string();
        let v_device = settings
            .as_ref()
            .and_then(|s| s.pointer("/vision/device"))
            .and_then(Value::as_str)
            .unwrap_or("cpu")
            .to_string();
        let mut v_cfg = VisionConfig {
            port: vp,
            ws_url: format!("ws://127.0.0.1:{speech_port}/ws/vlm_feed"),
            ..VisionConfig::default()
        };
        if let Some(s) = settings.as_ref() {
            if let Some(dps) = s.pointer("/vision/max_dps").and_then(Value::as_f64)
                && dps > 0.0
            {
                v_cfg.max_dps = dps;
            }
            if let Some(ct) = s
                .pointer("/vision/change_threshold")
                .and_then(Value::as_f64)
                && ct >= 0.0
            {
                v_cfg.change_threshold = ct;
            }
            if let Some(mw) = s.pointer("/vision/max_w").and_then(Value::as_u64)
                && mw >= 64
            {
                v_cfg.max_w = mw as u32;
            }
            if let Some(mh) = s.pointer("/vision/max_h").and_then(Value::as_u64)
                && mh >= 64
            {
                v_cfg.max_h = mh as u32;
            }
            if let Some(mode) = s.pointer("/vision/mode").and_then(Value::as_str)
                && !mode.trim().is_empty()
            {
                v_cfg.mode = mode.trim().to_ascii_lowercase();
            }
            if let Some(cam) = s.pointer("/vision/native_webcam").and_then(Value::as_str)
                && !cam.trim().is_empty()
            {
                v_cfg.native_webcam = Some(cam.trim().to_string());
            }
        }
        let v_state = VisionState::with_config(v_backend, v_repo, v_device, v_cfg.clone());
        let rx = shutdown_rx.clone();
        handles.push(tokio::spawn(async move {
            if let Err(err) = serve_vision(v_state, v_cfg, rx).await {
                eprintln!("[vision] exited with error: {err}");
            }
        }));
        format!("http://127.0.0.1:{vp}")
    } else {
        String::new()
    };

    let tts_url = settings
        .as_ref()
        .and_then(|s| s.get("tts_url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            tts_port_opt
                .map(|tp| format!("http://127.0.0.1:{tp}"))
                .unwrap_or_default()
        });

    if let Some(tp) = tts_port_opt
        && !external_tts_handled
    {
        let speakers_dir = if root.join("Speakers").is_dir() {
            root.join("Speakers")
        } else {
            root.join("tts").join("Speakers")
        };
        let mut tts_cfg = TtsConfig {
            host: "127.0.0.1".into(),
            port: tp,
            character: settings
                .as_ref()
                .and_then(|s| s.get("character"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| Some("MekaHime_Amika".into())),
            speakers_dir: speakers_dir.clone(),
            cache_dir: root.join("cache").join("tts"),
            engine_dir: root.join("tts"),
            ..TtsConfig::default()
        };
        if let Some(ch) = tts_cfg.character.clone()
            && ch.trim().is_empty()
        {
            tts_cfg.character = None;
        }
        let speakers = discover_speakers(&speakers_dir);
        handles.push(spawn_task_with_shutdown(
            "tts",
            shutdown_rx.clone(),
            serve_tts(tts_cfg, speakers),
        ));
    }

    let native_groq_asr = detect_groq_asr(&root);
    let asr_url = std::env::var("AMIKA_ASR_URL").ok().or_else(|| {
        settings
            .as_ref()
            .and_then(|s| s.get("asr_url"))
            .and_then(Value::as_str)
            .map(str::to_string)
    });
    let asr: Arc<dyn AsrBackend> = if let Some((ref key, ref base)) = native_groq_asr {
        match OpenAiCompatAsrBackend::new(base, key, Some("whisper-large-v3-turbo")) {
            Ok(b) => Arc::new(b),
            Err(err) => {
                eprintln!("[speech] invalid Groq ASR config: {err}");
                Arc::new(IdleAsrBackend)
            }
        }
    } else {
        match asr_url.as_deref() {
            Some(u) if !u.trim().is_empty() => match HttpAsrBackend::new(u) {
                Ok(b) => Arc::new(b),
                Err(err) => {
                    eprintln!("[speech] invalid ASR url {u}: {err}");
                    Arc::new(IdleAsrBackend)
                }
            },
            _ => Arc::new(IdleAsrBackend),
        }
    };

    let pet_exe = sibling_pet_exe(&root);
    let speech_state = SpeechState::with_pet_exe(
        SpeechState::new(
            SpeechPaths::from_root(root.clone()),
            format!("http://127.0.0.1:{brain_port}"),
            tts_url,
            format!("http://127.0.0.1:{messengers_port}"),
            vlm_url,
            asr,
        )?,
        pet_exe,
    );
    let speech_rx = shutdown_rx.clone();
    handles.push(tokio::spawn(async move {
        if let Err(err) = serve_speech(speech_state, "127.0.0.1", speech_port, speech_rx).await {
            eprintln!("[speech] exited with error: {err}");
        }
    }));

    let msg_ok = poll_health(
        &client,
        &format!("http://127.0.0.1:{messengers_port}/health"),
        Duration::from_secs(15),
    )
    .await;
    let speech_ok = poll_health(
        &client,
        &format!("http://127.0.0.1:{speech_port}/health"),
        Duration::from_secs(30),
    )
    .await;

    let post_report = run_preflight(&root, false).await;
    let _ = post_report.save(&root);

    let elapsed_ms = started.elapsed().as_millis();
    let rss_str = read_self_rss_mb()
        .map(|mb| format!("{mb:.1} MiB RSS"))
        .unwrap_or_else(|| "n/a".into());
    println!("==============================================================");
    println!("OpenAmika (pure Rust) ready in {elapsed_ms} ms ({rss_str})");
    println!(
        "  embedder   : {:<6} http://127.0.0.1:{embedder_port}",
        if emb_ok { "ready" } else { "slow" }
    );
    println!(
        "  brain      : {:<6} http://127.0.0.1:{brain_port}",
        if brain_ok { "ready" } else { "slow" }
    );
    println!(
        "  messengers : {:<6} http://127.0.0.1:{messengers_port}",
        if msg_ok { "ready" } else { "slow" }
    );
    println!(
        "  speech/ui  : {:<6} http://localhost:{speech_port}",
        if speech_ok { "ready" } else { "slow" }
    );
    if opts.guide || is_first_launch_guide(&root) {
        println!("  setup page : http://localhost:{speech_port}/setup (first-time setup)");
    }
    if let Some(vp) = vision_port_opt {
        println!("  vision     : active http://127.0.0.1:{vp}");
    }
    if let Some(tp) = tts_port_opt {
        if external_tts_handled {
            let tts_ready = poll_health(
                &client,
                &format!("http://127.0.0.1:{tp}/ping"),
                Duration::from_millis(200),
            )
            .await;
            println!(
                "  tts        : {:<6} http://127.0.0.1:{tp} (MekaHime_Amika · logs/tts.log)",
                if tts_ready { "ready" } else { "warmup" }
            );
        } else {
            println!("  tts        : active http://127.0.0.1:{tp}");
        }
    }
    if native_groq_asr.is_some() {
        println!("  asr (mic)  : ready  Groq whisper-large-v3-turbo (pure Rust)");
    } else if let Some(ref u) = asr_url
        && !u.trim().is_empty()
    {
        let asr_ready = poll_health(
            &client,
            &u.replace("/api/v1/asr", "/health"),
            Duration::from_millis(200),
        )
        .await;
        println!(
            "  asr (mic)  : {:<6} {u}",
            if asr_ready { "ready" } else { "warmup" }
        );
    }
    println!(
        "  pre-flight : {} ok · {} warn · {} err (logs/preflight.json)",
        post_report.count("ok"),
        post_report.count("warn"),
        post_report.count("err")
    );
    println!("Press Ctrl+C or run `openamika --stop` to shut down cleanly.");
    println!("==============================================================");

    if !opts.no_browser {
        open_ui(&root, speech_port, opts.pet, opts.guide);
    }

    wait_terminate_signal().await;
    println!("\nOpenAmika: shutting down cleanly...");
    let _ = shutdown_tx.send(true);

    for ext in &mut external_children {
        let _ = ext.child.kill();
        let _ = ext.child.wait();
    }

    for h in handles {
        let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
    }

    remove_instance_record(&root);
    Ok(())
}

pub async fn wipe_memory(root: &Path, force: bool) -> Result<(), String> {
    if !force {
        if !io::stdin().is_terminal() {
            return Err("Refusing non-interactive wipe without --force.".into());
        }
        print!(
            "Wipe Amika's memory in {}? A backup will be kept first. Type WIPE to continue: ",
            root.display()
        );
        let _ = io::stdout().flush();
        let mut line = String::new();
        io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| format!("read confirmation: {e}"))?;
        if line.trim() != "WIPE" {
            return Err("Aborted.".into());
        }
    }

    let settings = load_settings(root);
    let ports = configured_ports(settings.as_ref());
    let brain_port = *ports.get("brain").unwrap_or(&5202);
    let base = format!("http://127.0.0.1:{brain_port}");
    let client = openamika_po_contract::http::client_builder()
        .timeout(Duration::from_secs(2))
        .build()
        .map_err(|e| format!("http client: {e}"))?;

    let is_live = client
        .get(format!("{base}/api/evo/health"))
        .send()
        .await
        .is_ok_and(|r| r.status().is_success());

    if is_live {
        let resp = client
            .post(format!("{base}/api/build_f/wipe"))
            .header("x-build-f-action", "wipe-memory")
            .json(&json!({"confirmation": "WIPE"}))
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| format!("live wipe request failed: {e}"))?;
        let val: Value = resp
            .json()
            .await
            .unwrap_or_else(|_| json!({"ok": false, "error": "invalid JSON"}));
        if val.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(format!(
                "Live wipe rejected: {}",
                val.get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
            ));
        }
        println!("Memory wiped cleanly through running brain instance.");
        return Ok(());
    }

    let res = wipe_offline(root, None)?;
    println!(
        "Memory wiped cleanly offline (backup: {}).",
        res.get("backup").and_then(Value::as_str).unwrap_or("saved")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iot_name_guard_covers_mqtt_and_z2m() {
        assert!(is_iot_name("mqtt"));
        assert!(is_iot_name("zigbee2mqtt"));
        assert!(is_iot_name("openamika-iot"));
        assert!(!is_iot_name("ollama"));
    }

    #[test]
    fn parse_autostart_handles_string_and_object() {
        let root = Path::new("/tmp/amika-test");
        let s = json!("bin/hermes serve --port 8080");
        let cmd = parse_autostart_cmd(root, &s);
        let expected_bin = root.join("bin/hermes").to_string_lossy().into_owned();
        assert_eq!(
            cmd,
            vec![expected_bin, "serve".into(), "--port".into(), "8080".into()]
        );

        let obj = json!({"command": "nanomuse", "args": ["--mcp"]});
        assert_eq!(parse_autostart_cmd(root, &obj), vec!["nanomuse", "--mcp"]);
    }

    #[test]
    fn parse_service_cmd_resolves_only_program() {
        let root = Path::new("/tmp/amika-test");
        let cfg = json!({"command": ["vendor/bin/python", "dir/main.py", "--port", "8002"]});
        let expected_prog = root
            .join("vendor/bin/python")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            parse_service_cmd(root, &cfg),
            vec![
                expected_prog,
                "dir/main.py".into(),
                "--port".into(),
                "8002".into()
            ]
        );

        let engine_dir = tempfile::tempdir().unwrap();
        std::fs::write(engine_dir.path().join("main.py"), "# ok").unwrap();
        assert!(!missing_python_script_arg(
            root,
            engine_dir.path(),
            &[
                "python".into(),
                "main.py".into(),
                "--port".into(),
                "8002".into()
            ]
        ));
    }
}
