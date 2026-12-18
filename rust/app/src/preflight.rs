//! `launch.py` preflight & `Report` (`logs/preflight.json`, Setup page health badges, and `--check`).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::{IpAddr, TcpListener, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

use openamika_brain::memory::{atomic_write_json, now_iso_utc, read_json};
use openamika_brain::persona::{DEFAULT_TIMEZONE, clock_info};
use openamika_brain::providers::{compat_base_url, ollama_base_url, read_env_var};
use openamika_brain::tools::{IOT_REQUIRED_CODE, iot_accepted_version, turns_on_iot};
use openamika_iot::disclaimer::IOT_DISCLAIMER_VERSION;
use openamika_po_contract::template::check_template_dir;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::setup::has_real_openrouter_key;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckItem {
    pub level: String, // "ok" | "warn" | "err"
    pub name: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parts: Option<Vec<CheckItem>>,
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub checks: Vec<CheckItem>,
}

impl Report {
    pub fn add(&mut self, level: &str, name: impl Into<String>, detail: impl Into<String>) {
        self.checks.push(CheckItem {
            level: level.to_string(),
            name: name.into(),
            detail: detail.into(),
            parts: None,
        });
    }

    pub fn count(&self, level: &str) -> usize {
        self.checks.iter().filter(|c| c.level == level).count()
    }

    pub fn save(&self, root: &Path) -> Result<(), String> {
        let p = root.join("logs").join("preflight.json");
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir logs: {e}"))?;
        }
        let doc = json!({
            "at": now_iso_utc(),
            "checks": self.checks,
            "summary": {
                "ok": self.count("ok"),
                "warn": self.count("warn"),
                "err": self.count("err"),
            }
        });
        atomic_write_json(&p, &doc)
    }

    pub fn print_plain(&self) {
        for c in &self.checks {
            let tag = match c.level.as_str() {
                "ok" => "OK",
                "warn" => "--",
                _ => "!!",
            };
            println!("  {tag} {:<20} {}", c.name, c.detail);
        }
        let errs = self.count("err");
        let warns = self.count("warn");
        if errs > 0 {
            println!("result: {errs} problem(s), {warns} warning(s)");
        } else if warns > 0 {
            println!("result: ready ({warns} warning(s))");
        } else {
            println!("result: ready");
        }
    }
}

pub fn load_settings(root: &Path) -> Option<Value> {
    let p = root.join("settings.json");
    if !p.is_file() {
        return None;
    }
    read_json::<Value>(&p).ok().filter(|v| v.is_object())
}

pub fn roles_all_local(root: &Path) -> bool {
    let Ok(doc) = read_json::<Value>(&root.join("config").join("llm_roles.json")) else {
        return false;
    };
    let Some(sel) = doc.get("selections").and_then(Value::as_object) else {
        return false;
    };
    !sel.is_empty()
        && sel.values().all(|v| {
            v.as_str()
                .is_some_and(|k| k.contains(":ollama:") || k.contains(":compat:"))
        })
}

pub fn ollama_roles(root: &Path) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Ok(doc) = read_json::<Value>(&root.join("config").join("llm_roles.json")) else {
        return out;
    };
    let Some(sel) = doc.get("selections").and_then(Value::as_object) else {
        return out;
    };
    for (role, v) in sel {
        if let Some(k) = v.as_str()
            && let Some((_, model)) = k.split_once(":ollama:")
        {
            out.entry(model.to_string()).or_default().push(role.clone());
        }
    }
    out
}

pub fn compat_roles(root: &Path) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Ok(doc) = read_json::<Value>(&root.join("config").join("llm_roles.json")) else {
        return out;
    };
    let Some(sel) = doc.get("selections").and_then(Value::as_object) else {
        return out;
    };
    for (role, v) in sel {
        if let Some(k) = v.as_str()
            && let Some((_, model)) = k.split_once(":compat:")
        {
            out.entry(model.to_string()).or_default().push(role.clone());
        }
    }
    out
}

pub fn configured_ports(settings: Option<&Value>) -> BTreeMap<String, u16> {
    let get_u16 = |ptr: &str, def: u16| -> u16 {
        settings
            .and_then(|s| s.pointer(ptr))
            .and_then(Value::as_u64)
            .and_then(|n| u16::try_from(n).ok())
            .filter(|&p| p > 0)
            .unwrap_or(def)
    };
    let mut m = BTreeMap::new();
    m.insert("brain".into(), get_u16("/brain_port", 5202));
    m.insert("speech".into(), get_u16("/chat_port", 53000));
    m.insert("messengers".into(), get_u16("/messengers_port", 5215));
    m.insert("embedder".into(), get_u16("/embedder/port", 8011));
    if settings
        .and_then(|s| s.pointer("/vision/enabled"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        m.insert("vision".into(), get_u16("/vision/port", 8014));
    }
    if settings
        .and_then(|s| s.pointer("/services/tts/enabled"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        let tts_port = settings
            .and_then(|s| s.get("tts_url"))
            .and_then(Value::as_str)
            .and_then(|u| Url::parse(u).ok())
            .and_then(|u| u.port())
            .unwrap_or(8002);
        m.insert("tts".into(), tts_port);
    }
    m
}

pub fn port_is_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

pub fn read_mem_info_mb() -> Option<(u64, u64)> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let raw = fs::read_to_string("/proc/meminfo").ok()?;
        let mut total_kb = 0u64;
        let mut avail_kb = 0u64;
        for line in raw.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                total_kb = rest
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                avail_kb = rest
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
            }
        }
        (total_kb > 0).then_some((total_kb / 1024, avail_kb / 1024))
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()?;
        let bytes: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
        let total_mb = bytes / (1024 * 1024);
        Some((total_mb, total_mb / 2))
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
    {
        None
    }
}

fn is_global_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !v4.is_private() && !v4.is_loopback() && !v4.is_link_local() && !v4.is_unspecified()
        }
        IpAddr::V6(v6) => !v6.is_loopback() && !v6.is_unspecified(),
    }
}

pub async fn run_preflight(root: &Path, check_ports: bool) -> Report {
    let mut report = Report::default();
    let settings = load_settings(root);
    match &settings {
        Some(_) => report.add("ok", "settings.json", "valid JSON configuration"),
        None => report.add(
            "warn",
            "settings.json",
            "missing — run `openamika setup` (or launch to auto-create CPU low-RAM defaults)",
        ),
    }

    if let Some((total_mb, avail_mb)) = read_mem_info_mb() {
        let lvl = if avail_mb < 1024 { "warn" } else { "ok" };
        report.add(
            lvl,
            "system memory",
            format!("{avail_mb} MB available of {total_mb} MB total"),
        );
    }

    // Template integrity
    let tpl_probs = check_template_dir(&root.join("brain"));
    let total_probs: usize = tpl_probs.values().map(Vec::len).sum();
    if tpl_probs.is_empty() || total_probs > 0 {
        report.add(
            "warn",
            "templates",
            format!("{total_probs} warning(s) across brain templates"),
        );
    } else {
        report.add("ok", "templates", "例子 / 表层 / 思考 verified");
    }

    // Clock / timezone
    let tz = read_json::<Value>(&root.join("config").join("build_f.json"))
        .ok()
        .and_then(|v| {
            v.get("timezone")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| DEFAULT_TIMEZONE.to_string());
    match clock_info(&tz) {
        Some(ci) => report.add(
            "ok",
            "her clock",
            format!(
                "{tz} · {}",
                ci.get("local").and_then(Value::as_str).unwrap_or("")
            ),
        ),
        None => report.add(
            "warn",
            "her clock",
            format!("timezone {tz:?} invalid — fallback Asia/Tokyo"),
        ),
    }

    let client = openamika_po_contract::http::client_builder()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap_or_else(|_| openamika_po_contract::http::client());

    // LLM providers / keys / Ollama / Compat checks
    let ol_models = ollama_roles(root);
    let cm_models = compat_roles(root);
    if !roles_all_local(root) {
        if has_real_openrouter_key(root) {
            report.add("ok", "OpenRouter key", "saved in brain/.env or environment");
        } else {
            report.add(
                "warn",
                "OpenRouter key",
                "not set — configure Ollama (`openamika setup`) or add OPENROUTER_API_KEY",
            );
        }
    } else {
        report.add("ok", "OpenRouter key", "not needed (all roles run locally)");
    }

    if !ol_models.is_empty() {
        let base = read_json::<Value>(&root.join("config").join("ollama.json"))
            .ok()
            .and_then(|v| {
                v.get("base_url")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .and_then(|u| ollama_base_url(Some(&u)).ok())
            .unwrap_or_else(|| "http://127.0.0.1:11434".into());
        match client.get(format!("{base}/api/version")).send().await {
            Ok(vr) if vr.status().is_success() => {
                let ver = vr
                    .json::<Value>()
                    .await
                    .ok()
                    .and_then(|v| v.get("version").and_then(Value::as_str).map(str::to_string))
                    .unwrap_or_else(|| "?".into());
                report.add("ok", "Ollama", format!("{ver} at {base}"));
                let pulled: BTreeSet<String> =
                    match client.get(format!("{base}/api/tags")).send().await {
                        Ok(tr) => tr
                            .json::<Value>()
                            .await
                            .ok()
                            .and_then(|v| v.get("models").and_then(Value::as_array).cloned())
                            .unwrap_or_default()
                            .into_iter()
                            .filter_map(|m| {
                                m.get("name")
                                    .or_else(|| m.get("model"))
                                    .and_then(Value::as_str)
                                    .map(str::to_string)
                            })
                            .collect(),
                        Err(_) => BTreeSet::new(),
                    };
                for (model, roles) in &ol_models {
                    if pulled.contains(model) {
                        report.add(
                            "ok",
                            format!("Ollama {model}"),
                            format!("pulled · {}", roles.join(", ")),
                        );
                    } else {
                        report.add(
                            "err",
                            format!("Ollama {model}"),
                            format!(
                                "not pulled — run `ollama pull {model}` ({})",
                                roles.join(", ")
                            ),
                        );
                    }
                }
            }
            _ => report.add(
                "err",
                "Ollama",
                format!("not answering at {base} — start Ollama service"),
            ),
        }
    }

    if !cm_models.is_empty() {
        let doc = read_json::<Value>(&root.join("config").join("openai_compat.json"))
            .unwrap_or_else(|_| json!({}));
        let base_raw = doc.get("base_url").and_then(Value::as_str);
        match compat_base_url(base_raw) {
            Ok(base) => {
                let mut is_public_plain = false;
                if let Ok(u) = Url::parse(&base)
                    && u.scheme() == "http"
                    && let Some(h) = u.host_str()
                    && let Ok(addrs) =
                        (h, u.port_or_known_default().unwrap_or(80)).to_socket_addrs()
                    && addrs.into_iter().any(|sa| is_global_ip(sa.ip()))
                {
                    is_public_plain = true;
                }
                if is_public_plain {
                    report.add(
                        "err",
                        "LLM server",
                        format!("{base} uses plain HTTP on public IP"),
                    );
                } else {
                    match client.get(format!("{base}/models")).send().await {
                        Ok(r) if r.status().is_success() => {
                            report.add("ok", "LLM server", format!("answers at {base}"));
                        }
                        Ok(r) if matches!(r.status().as_u16(), 401 | 403) => {
                            if read_env_var(
                                &root.join("brain").join(".env"),
                                "OPENAI_COMPAT_API_KEY",
                            )
                            .is_some()
                            {
                                report.add(
                                    "ok",
                                    "LLM server",
                                    format!("answers at {base} (auth configured)"),
                                );
                            } else {
                                report.add(
                                    "err",
                                    "LLM server",
                                    format!("{base} asks for key (HTTP {})", r.status().as_u16()),
                                );
                            }
                        }
                        _ => report.add("err", "LLM server", format!("not answering at {base}")),
                    }
                }
            }
            Err(e) => report.add("err", "LLM server", e),
        }
    }

    // Ports check
    if check_ports {
        let ports = configured_ports(settings.as_ref());
        for (svc, port) in ports {
            if port_is_free(port) {
                report.add("ok", format!("port {port}"), format!("{svc} ready"));
            } else {
                report.add(
                    "warn",
                    format!("port {port}"),
                    format!("already in use ({svc} may already be running)"),
                );
            }
        }
    }

    // Tools & IoT safety statement
    let tools_path = root.join("config").join("tools.json");
    if tools_path.is_file()
        && let Ok(tdoc) = read_json::<Value>(&tools_path)
    {
        if turns_on_iot(&tdoc) && iot_accepted_version(&tdoc).is_none() {
            report.add(
                "warn",
                "IoT safety statement",
                format!(
                    "{IOT_REQUIRED_CODE}: version {IOT_DISCLAIMER_VERSION} not accepted on Tools page"
                ),
            );
        } else {
            let enabled = tdoc.get("enabled").and_then(Value::as_bool) == Some(true);
            report.add(
                "ok",
                "tools",
                if enabled {
                    "enabled"
                } else {
                    "tool layer disabled"
                },
            );
        }
    } else {
        report.add("ok", "tools", "tool layer off (no config/tools.json yet)");
    }

    // Low-RAM optional services status
    let tts_on = settings
        .as_ref()
        .and_then(|s| s.pointer("/services/tts/enabled"))
        .and_then(Value::as_bool)
        == Some(true);
    let vis_on = settings
        .as_ref()
        .and_then(|s| s.pointer("/vision/enabled"))
        .and_then(Value::as_bool)
        == Some(true);
    let tts_remote = settings
        .as_ref()
        .and_then(|s| s.get("tts_url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| {
            !u.is_empty()
                && !u.starts_with("http://127.0.0.1")
                && !u.starts_with("http://localhost")
        })
        .map(str::to_string);
    let browser_tts = settings
        .as_ref()
        .and_then(|s| s.get("browser_tts"))
        .and_then(Value::as_bool)
        == Some(true);
    let openrouter_tts = settings
        .as_ref()
        .and_then(|s| s.get("openrouter_tts"))
        .and_then(Value::as_bool)
        == Some(true)
        && has_real_openrouter_key(root);
    let openrouter_tts_model = settings
        .as_ref()
        .and_then(|s| s.get("openrouter_tts_model"))
        .and_then(Value::as_str)
        .unwrap_or("fish-audio/s3-pro:free");
    let tts_label = if tts_on {
        let ext_ok = settings
            .as_ref()
            .and_then(|s| s.pointer("/services/tts/command/0"))
            .and_then(Value::as_str)
            .is_some_and(|p| Path::new(p).is_file() || root.join(p).is_file());
        if ext_ok {
            "enabled (MekaHime GPT-SoVITS :8002)".to_string()
        } else {
            "enabled (openamika-tts :8002)".to_string()
        }
    } else if let Some(ref remote) = tts_remote {
        if openrouter_tts {
            format!("remote MekaHime GPU ({remote}) + OpenRouter {openrouter_tts_model} fallback")
        } else if browser_tts {
            format!("remote MekaHime GPU ({remote}) + instant browser fallback")
        } else {
            format!("remote MekaHime GPU ({remote})")
        }
    } else if openrouter_tts && browser_tts {
        format!("enabled (OpenRouter {openrouter_tts_model} + Zero-GPU instant fallback)")
    } else if openrouter_tts {
        format!("enabled (OpenRouter {openrouter_tts_model})")
    } else if browser_tts {
        "enabled (Zero-GPU Instant Browser Voice · <0.2s · unlimited)".to_string()
    } else {
        "disabled (low-RAM text + Live2D mode)".to_string()
    };
    let native_groq_asr = crate::orchestrator::detect_groq_asr(root).is_some();
    let asr_on = native_groq_asr
        || settings
            .as_ref()
            .and_then(|s| s.pointer("/services/asr/enabled"))
            .and_then(Value::as_bool)
            == Some(true)
        || settings
            .as_ref()
            .and_then(|s| s.get("asr_url"))
            .and_then(Value::as_str)
            .is_some_and(|u| !u.trim().is_empty());
    report.add(
        "ok",
        "ASR (mic)",
        if native_groq_asr {
            "enabled (Groq whisper-large-v3-turbo · pure Rust)"
        } else if asr_on {
            "enabled (:8012)"
        } else {
            "disabled (text chat only)"
        },
    );
    report.add("ok", "TTS (voice)", tts_label);
    let vis_model = settings
        .as_ref()
        .and_then(|s| s.pointer("/vision/model"))
        .and_then(Value::as_str)
        .unwrap_or("vision");
    let vis_mode = settings
        .as_ref()
        .and_then(|s| s.pointer("/vision/mode"))
        .and_then(Value::as_str)
        .unwrap_or("live");
    report.add(
        "ok",
        "Vision",
        if vis_on {
            format!("enabled (openamika-vision :8014 · {vis_model} · {vis_mode})")
        } else {
            "disabled (low-RAM CPU profile)".to_string()
        },
    );

    report
}
