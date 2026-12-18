//! Pure-Rust low-memory CPU setup bootstrap (`settings.json`, `brain/.env`, `config/build_f.json`,
//! `config/ollama.json`, and `config/llm_roles.json`).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use openamika_brain::memory::{atomic_write_json, now_iso_utc, read_json};
use openamika_brain::providers::{
    MIN_NUM_CTX, OLLAMA_DEFAULT_URL, OllamaConfig, OllamaModelRow, ROLES, RoleManager,
    ollama_base_url, read_env_var, save_env_key,
};
use openamika_brain::usage::UsageMeter;
use openamika_scripts::assets::run_setup_tts;
use openamika_scripts::pins::{ensure_env_file, ensure_settings, valid_http_url};
use reqwest::Client;
use serde_json::{Value, json};

use crate::preflight::{read_mem_info_mb, run_preflight};

#[derive(Debug, Clone)]
pub struct SetupSummary {
    pub settings_msg: String,
    pub env_msg: String,
    pub embed_msg: String,
    pub ollama_msg: String,
}

pub fn is_first_launch_guide(root: &Path) -> bool {
    let cfg_path = root.join("config").join("build_f.json");
    let Ok(val) = read_json::<Value>(&cfg_path) else {
        return true;
    };
    match val.get("guide_done").and_then(Value::as_bool) {
        Some(done) => !done,
        None => val.get("onboarded").and_then(Value::as_bool) != Some(true),
    }
}

pub fn has_real_openrouter_key(root: &Path) -> bool {
    let check = |k: &str| !k.trim().is_empty() && !k.trim().ends_with("your-key-here");
    if let Ok(v) = std::env::var("OPENROUTER_API_KEY")
        && check(&v)
    {
        return true;
    }
    read_env_var(&root.join("brain").join(".env"), "OPENROUTER_API_KEY").is_some_and(|v| check(&v))
}

pub fn ensure_local_embedder_config(root: &Path) -> Result<String, String> {
    let path = root.join("config").join("build_f.json");
    let is_fresh = !path.is_file();
    let mut cfg: Value = if !is_fresh {
        read_json(&path).unwrap_or_else(|_| json!({}))
    } else {
        json!({
            "onboarded": false,
            "guide_done": false
        })
    };
    let cur_prov = cfg
        .get("embedding_provider")
        .and_then(Value::as_str)
        .unwrap_or("");
    let has_google_key = std::env::var("GEMINI_API_KEY")
        .ok()
        .is_some_and(|s| !s.trim().is_empty())
        || read_env_var(&root.join("brain").join(".env"), "GEMINI_API_KEY").is_some();

    if cur_prov == "local" {
        return Ok("local bge-m3-d768 (low-RAM CPU profile)".into());
    }
    if !has_google_key || cur_prov.is_empty() {
        if let Some(obj) = cfg.as_object_mut() {
            obj.insert("embedding_provider".into(), json!("local"));
            obj.insert("embedding_model".into(), json!("bge-m3-d768"));
        }
        atomic_write_json(&path, &cfg)?;
        return Ok("configured local bge-m3-d768 (no Gemini API key required)".into());
    }
    Ok(format!("keeping configured embedding_provider={cur_prov}"))
}

pub async fn detect_and_configure_ollama(
    root: &Path,
    force_select: bool,
) -> Result<String, String> {
    let base = read_json::<Value>(&root.join("config").join("ollama.json"))
        .ok()
        .and_then(|v| {
            v.get("base_url")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| OLLAMA_DEFAULT_URL.to_string());
    let base = ollama_base_url(Some(&base))?;

    let client = openamika_po_contract::http::client_builder()
        .timeout(Duration::from_secs(4))
        .build()
        .map_err(|e| format!("http client: {e}"))?;

    let ver_resp = client.get(format!("{base}/api/version")).send().await;
    let Ok(vr) = ver_resp else {
        return Ok(format!(
            "Ollama not answering at {base} (skipped auto-config)"
        ));
    };
    if !vr.status().is_success() {
        return Ok(format!(
            "Ollama returned HTTP {} at {base} (skipped auto-config)",
            vr.status().as_u16()
        ));
    }
    let version = vr
        .json::<Value>()
        .await
        .ok()
        .and_then(|v| v.get("version").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| "?".into());

    let tags_val: Value = client
        .get(format!("{base}/api/tags"))
        .send()
        .await
        .map_err(|e| format!("Ollama /api/tags: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Ollama /api/tags JSON: {e}"))?;

    let mut models = Vec::new();
    for m in tags_val
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = m
            .get("name")
            .or_else(|| m.get("model"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if name.is_empty() {
            continue;
        }
        let size_bytes = m.get("size").and_then(Value::as_f64).unwrap_or(0.0);
        let size_gb = (size_bytes / 1e9 * 100.0).round() / 100.0;
        let details = m.get("details");
        let family = details
            .and_then(|d| d.get("family"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let parameter_size = details
            .and_then(|d| d.get("parameter_size"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let quantization = details
            .and_then(|d| d.get("quantization_level"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut info = OllamaModelRow {
            name: name.clone(),
            family,
            parameter_size,
            quantization,
            size_gb: Some(size_gb),
            thinking: false,
            vision: false,
            context_length: None,
        };
        if let Ok(sr) = client
            .post(format!("{base}/api/show"))
            .json(&json!({"model": name}))
            .send()
            .await
            && sr.status().is_success()
            && let Ok(sval) = sr.json::<Value>().await
        {
            if let Some(caps) = sval.get("capabilities").and_then(Value::as_array) {
                info.thinking = caps.iter().any(|c| c.as_str() == Some("thinking"));
                info.vision = caps.iter().any(|c| c.as_str() == Some("vision"));
            }
            if let Some(mi) = sval.get("model_info").and_then(Value::as_object) {
                for (k, v) in mi {
                    if k.ends_with(".context_length")
                        && let Some(ctx) = v.as_u64()
                    {
                        info.context_length = Some(ctx as usize);
                        break;
                    }
                }
            }
        }
        models.push(info);
    }
    models.sort_by(|a, b| {
        a.size_gb
            .unwrap_or(0.0)
            .partial_cmp(&b.size_gb.unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.name.cmp(&b.name))
    });

    if models.is_empty() {
        return Ok(format!(
            "Ollama {version} up at {base}, but 0 models pulled (run `ollama pull qwen2.5:3b`)"
        ));
    }

    // Low-RAM CPU default: num_ctx 8192 + keep_alive "10m"
    let ollama_cfg = OllamaConfig {
        base_url: base.clone(),
        num_ctx: MIN_NUM_CTX,
        keep_alive: "10m".into(),
        models: models.clone(),
        detected_at: Some(now_iso_utc()),
        version: Some(version.clone()),
    };
    let ollama_path = root.join("config").join("ollama.json");
    atomic_write_json(&ollama_path, &ollama_cfg)?;

    let preferred = models
        .iter()
        .find(|m| !m.vision && m.size_gb.is_none_or(|g| g <= 4.5))
        .or_else(|| models.first())
        .map(|m| m.name.clone())
        .unwrap_or_default();

    let roles_path = root.join("config").join("llm_roles.json");
    let mut roles_doc: Value = if roles_path.is_file() {
        read_json(&roles_path).unwrap_or_else(|_| json!({}))
    } else {
        json!({})
    };
    let cur_all_openrouter = roles_doc
        .get("selections")
        .and_then(Value::as_object)
        .is_some_and(|m| {
            !m.is_empty()
                && m.values()
                    .filter_map(Value::as_str)
                    .all(|v| v.contains(":openrouter:") || v.starts_with("openrouter:"))
        });
    let already_local = roles_doc
        .get("selections")
        .and_then(Value::as_object)
        .is_some_and(|m| {
            !m.is_empty()
                && m.values()
                    .filter_map(Value::as_str)
                    .all(|v| v.contains(":ollama:") || v.contains(":compat:"))
        });

    let should_switch =
        force_select || (!has_real_openrouter_key(root) && (cur_all_openrouter || !already_local));
    if should_switch && !preferred.is_empty() {
        let mut next_sel = serde_json::Map::new();
        for &r in ROLES {
            next_sel.insert(r.to_string(), json!(format!("{r}:ollama:{preferred}")));
        }
        if let Some(obj) = roles_doc.as_object_mut() {
            obj.insert("selections".into(), Value::Object(next_sel));
        }
        atomic_write_json(&roles_path, &roles_doc)?;
        return Ok(format!(
            "Ollama {version} at {base}: configured {preferred} (low-RAM num_ctx={MIN_NUM_CTX})"
        ));
    }

    Ok(format!(
        "Ollama {version} at {base}: detected {} model(s), roles unchanged",
        models.len()
    ))
}

pub async fn run_setup(root: &Path, force_select: bool) -> Result<SetupSummary, String> {
    fs::create_dir_all(root.join("logs")).map_err(|e| format!("mkdir logs: {e}"))?;
    fs::create_dir_all(root.join("config")).map_err(|e| format!("mkdir config: {e}"))?;

    let settings_msg = ensure_settings(root, true, false)?;
    let env_msg = ensure_env_file(root, false)?;
    let embed_msg = ensure_local_embedder_config(root)?;
    let ollama_msg = detect_and_configure_ollama(root, force_select).await?;

    Ok(SetupSummary {
        settings_msg,
        env_msg,
        embed_msg,
        ollama_msg,
    })
}

pub async fn ensure_first_run_bootstrap(root: &Path) -> Result<(), String> {
    let needs_settings = !root.join("settings.json").is_file();
    let needs_ollama = !root.join("config").join("ollama.json").is_file();
    if needs_settings || needs_ollama {
        let _ = run_setup(root, false).await?;
    }
    Ok(())
}

pub fn has_live2d_model(root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(root.join("avatar").join("models")) else {
        return false;
    };
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir()
            && let Ok(sub) = fs::read_dir(p)
            && sub
                .flatten()
                .any(|f| f.file_name().to_string_lossy().ends_with(".model3.json"))
        {
            return true;
        }
    }
    false
}

fn prompt_line(label: &str) -> String {
    print!("{label}");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().lock().read_line(&mut line);
    line.trim().to_string()
}

fn prompt_yes_no(label: &str, default_yes: bool) -> bool {
    let ans = prompt_line(label);
    if ans.is_empty() {
        return default_yes;
    }
    let ch = ans.chars().next().unwrap_or('n').to_ascii_lowercase();
    if default_yes { ch != 'n' } else { ch == 'y' }
}

fn ollama_bin() -> std::path::PathBuf {
    // Check PATH first, then known install directories so a newly installed Ollama runs immediately.
    if Command::new("ollama")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
    {
        return std::path::PathBuf::from("ollama");
    }
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let p = Path::new(&local)
                .join("Programs")
                .join("Ollama")
                .join("ollama.exe");
            if p.is_file() {
                return p;
            }
        }
        if let Ok(pf) = std::env::var("ProgramFiles") {
            let p = Path::new(&pf).join("Ollama").join("ollama.exe");
            if p.is_file() {
                return p;
            }
        }
    }
    #[cfg(target_os = "macos")]
    for cand in [
        "/opt/homebrew/bin/ollama",
        "/usr/local/bin/ollama",
        "/Applications/Ollama.app/Contents/Resources/ollama",
    ] {
        let p = Path::new(cand);
        if p.is_file() {
            return p.to_path_buf();
        }
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    for cand in [
        "/data/data/com.termux/files/usr/bin/ollama",
        "/usr/local/bin/ollama",
        "/usr/bin/ollama",
    ] {
        let p = Path::new(cand);
        if p.is_file() {
            return p.to_path_buf();
        }
    }
    std::path::PathBuf::from("ollama")
}

fn has_ollama_cli() -> bool {
    Command::new(ollama_bin())
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

pub fn pick_recommended_qwen_for_mem(mem: Option<(u64, u64)>, is_android: bool) -> &'static str {
    match mem {
        Some((total_mb, avail_mb)) => {
            if total_mb <= 5500 || (is_android && (total_mb <= 8500 || avail_mb < 4000)) {
                "qwen2.5:1.5b"
            } else if total_mb <= 20000 {
                "qwen2.5:3b"
            } else {
                "qwen2.5:7b"
            }
        }
        None if is_android => "qwen2.5:1.5b",
        None => "qwen2.5:3b",
    }
}

pub fn recommended_qwen_for_ram() -> &'static str {
    let is_android = cfg!(target_os = "android")
        || std::env::var_os("TERMUX_VERSION").is_some()
        || Path::new("/data/data/com.termux/files/usr").is_dir();
    pick_recommended_qwen_for_mem(read_mem_info_mb(), is_android)
}

async fn ollama_reachable(client: &Client, base: &str) -> bool {
    client
        .get(format!("{base}/api/version"))
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .is_ok_and(|r| r.status().is_success())
}

fn install_ollama_cli() -> bool {
    #[cfg(target_os = "linux")]
    {
        if !Command::new("curl")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            eprintln!(
                "  curl is required to install Ollama automatically: https://ollama.com/download"
            );
            return false;
        }
        println!("  Installing Ollama (https://ollama.com/install.sh)...");
        Command::new("sh")
            .args(["-c", "curl -fsSL https://ollama.com/install.sh | sh"])
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(target_os = "macos")]
    {
        if Command::new("brew")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            println!("  Installing Ollama via Homebrew...");
            if Command::new("brew")
                .args(["install", "ollama"])
                .status()
                .is_ok_and(|s| s.success())
            {
                return true;
            }
        }
        eprintln!("  Download Ollama for macOS from https://ollama.com/download");
        false
    }
    #[cfg(target_os = "windows")]
    {
        println!("  Installing Ollama via winget...");
        let ok = Command::new("winget")
            .args([
                "install",
                "--id",
                "Ollama.Ollama",
                "-e",
                "--accept-source-agreements",
                "--accept-package-agreements",
            ])
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            eprintln!("  Download Ollama for Windows from https://ollama.com/download");
        }
        ok
    }
    #[cfg(target_os = "android")]
    {
        let _ = Command::new("termux-wake-lock").status();
        println!("  Installing Ollama on Termux (`pkg install` + TUR repo if needed)...");
        let try_pkg = || {
            Command::new("pkg")
                .args(["install", "-y", "ollama"])
                .status()
                .is_ok_and(|s| s.success())
        };
        let mut ok = try_pkg() || has_ollama_cli();
        if !ok {
            let _ = Command::new("pkg")
                .args(["install", "-y", "tur-repo"])
                .status();
            let _ = Command::new("pkg").args(["update", "-y"]).status();
            ok = try_pkg() || has_ollama_cli();
        }
        if !ok {
            eprintln!("  [warn] Automatic Termux Ollama install failed.");
            eprintln!("  Make sure you use F-Droid/GitHub Termux (not Play Store), then run:");
            eprintln!("    pkg update -y && pkg install -y tur-repo && pkg install -y ollama");
        }
        ok
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "windows",
        target_os = "android"
    )))]
    {
        eprintln!("  Download Ollama from https://ollama.com/download");
        false
    }
}

pub fn pick_preferred_compat_chat_model(models: &[String]) -> Option<String> {
    let is_chat = |name: &str| {
        let lower = name.to_ascii_lowercase();
        !lower.contains("whisper") && !lower.contains("guard") && !lower.contains("orpheus")
    };
    let chat: Vec<&String> = models.iter().filter(|m| is_chat(m)).collect();
    for needle in [
        "gpt-oss-20b",
        "gemini-2.5-flash",
        "gpt-oss-120b",
        "llama-3.3-70b",
        "llama-3.1-8b",
        "qwen",
    ] {
        if let Some(hit) = chat
            .iter()
            .find(|m| m.to_ascii_lowercase().contains(needle))
        {
            return Some((*hit).clone());
        }
    }
    chat.first().map(|m| (*m).clone())
}

fn load_role_manager(root: &Path) -> Result<std::sync::Arc<RoleManager>, String> {
    let pricing_path = root.join("config").join("pricing.json");
    let pricing = if pricing_path.is_file() {
        read_json::<Value>(&pricing_path).unwrap_or_else(|_| json!({"models": {}}))
    } else {
        json!({"models": {}})
    };
    let meter = UsageMeter::open(
        root.join("memory_f").join("usage_ledger.json"),
        pricing,
        None,
        None,
    )?;
    RoleManager::load(root, meter)
}

fn apply_compat_and_hybrid_roles(
    root: &Path,
    rm: &RoleManager,
    models: &[String],
    ollama_model: Option<&str>,
) -> Result<String, String> {
    let Some(surface_model) = pick_preferred_compat_chat_model(models) else {
        return Err("No chat models returned by provider.".into());
    };
    let deep_model = models
        .iter()
        .find(|m| m.to_ascii_lowercase().contains("gpt-oss-120b"))
        .or_else(|| {
            models
                .iter()
                .find(|m| m.to_ascii_lowercase().contains("gemini-2.5-flash"))
        })
        .cloned()
        .unwrap_or_else(|| surface_model.clone());

    let _ = rm.rebuild_options();
    let mut sel = BTreeMap::new();
    let local_ok = ollama_model
        .map(|m| format!("reflection:ollama:{m}"))
        .filter(|k| rm.option_by_key("reflection", k).is_some());
    sel.insert(
        "surface".to_string(),
        format!("surface:compat:{surface_model}"),
    );
    sel.insert("deep".to_string(), format!("deep:compat:{deep_model}"));
    if let Some(local_refl) = local_ok
        && let Some(m) = ollama_model
        && rm
            .option_by_key("memory_write", &format!("memory_write:ollama:{m}"))
            .is_some()
    {
        sel.insert("reflection".to_string(), local_refl);
        sel.insert(
            "memory_write".to_string(),
            format!("memory_write:ollama:{m}"),
        );
    } else {
        sel.insert(
            "reflection".to_string(),
            format!("reflection:compat:{surface_model}"),
        );
        sel.insert(
            "memory_write".to_string(),
            format!("memory_write:compat:{surface_model}"),
        );
    }
    rm.set_selections(sel)?;
    let _ = root;
    Ok(surface_model)
}

pub async fn run_setup_wizard(
    root: &Path,
    force_select: bool,
    accept_license: bool,
    auto_local: bool,
) -> Result<(), String> {
    let interactive = io::stdin().is_terminal();
    if !interactive && !auto_local {
        let sum = run_setup(root, force_select).await?;
        println!("OpenAmika non-interactive setup complete:");
        println!("  settings.json : {}", sum.settings_msg);
        println!("  brain/.env    : {}", sum.env_msg);
        println!("  embedder      : {}", sum.embed_msg);
        println!("  ollama        : {}", sum.ollama_msg);
        return Ok(());
    }

    println!("\n==============================================================");
    println!("  OpenAmika Pure-Rust All-in-One Setup Wizard");
    println!(
        "  OS: {} ({}) | Folder: {}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        root.display()
    );
    if let Some((total_mb, avail_mb)) = read_mem_info_mb() {
        println!("  RAM: {avail_mb} MB available / {total_mb} MB total");
    }
    println!("==============================================================");

    println!("\n[Step 1/5] Initializing low-RAM base configs & memory embedder...");
    let sum = run_setup(root, force_select).await?;
    println!("  settings.json : {}", sum.settings_msg);
    println!("  brain/.env    : {}", sum.env_msg);
    println!("  embedder      : {}", sum.embed_msg);
    println!("  ollama        : {}", sum.ollama_msg);

    println!("\n[Step 2/5] Live2D Avatar Model (~90 MB, MekaHime personal hobby license 18+)");
    if has_live2d_model(root) {
        println!("  OK: Live2D avatar already installed in avatar/models/.");
    } else if accept_license
        || (interactive
            && prompt_yes_no(
                "  Accept MekaHime personal 18+ license and download Live2D avatar now? [Y/n]: ",
                true,
            ))
    {
        if let Err(err) = run_setup_tts(root, false, true, true, None).await {
            eprintln!("  [warn] Live2D avatar download failed: {err}");
        }
    } else {
        println!(
            "  Skipped Live2D download (pass --accept-voice-license after accepting MekaHime 18+ license)."
        );
    }

    println!("\n[Step 3/5] Local Offline LLM (Ollama + Qwen Model)");
    println!("  Runs 100% offline with zero API keys.");
    let client = openamika_po_contract::http::client_builder()
        .timeout(Duration::from_secs(4))
        .build()
        .unwrap_or_else(|_| openamika_po_contract::http::client());
    let ollama_base = ollama_base_url(None).unwrap_or_else(|_| OLLAMA_DEFAULT_URL.to_string());
    let mut have_ollama = has_ollama_cli() || ollama_reachable(&client, &ollama_base).await;
    if !have_ollama
        && (auto_local
            || (interactive
                && prompt_yes_no(
                    "  Ollama is not installed yet. Install Ollama automatically now? [Y/n]: ",
                    true,
                )))
    {
        have_ollama = install_ollama_cli() || has_ollama_cli();
    }

    let mut pulled_local_model: Option<String> = None;
    let default_qwen = recommended_qwen_for_ram();
    if have_ollama {
        if !ollama_reachable(&client, &ollama_base).await && has_ollama_cli() {
            println!("  Starting Ollama service in background...");
            let _ = Command::new(ollama_bin())
                .arg("serve")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            for _ in 0..30 {
                if ollama_reachable(&client, &ollama_base).await {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
        if ollama_reachable(&client, &ollama_base).await {
            let _ = detect_and_configure_ollama(root, force_select).await;
            let cfg = openamika_brain::providers::load_ollama_config(root);
            let model_to_pull = if !cfg.models.is_empty() && auto_local && !force_select {
                let names: Vec<String> = cfg.models.iter().map(|m| m.name.clone()).collect();
                println!("  Already pulled in Ollama: {}", names.join(", "));
                pulled_local_model = names.first().cloned();
                None
            } else if auto_local {
                println!(
                    "  Auto-selecting recommended local Qwen model for this device: `{default_qwen}`"
                );
                Some(default_qwen.to_string())
            } else {
                if !cfg.models.is_empty() {
                    let names: Vec<String> = cfg.models.iter().map(|m| m.name.clone()).collect();
                    println!("  Already pulled in Ollama: {}", names.join(", "));
                    pulled_local_model = names.first().cloned();
                }
                println!("  Choose a local model to download (via `ollama pull`):");
                println!(
                    "    [1] qwen2.5:3b   (~1.9 GB — recommended for 6-16 GB RAM / CPU laptops)"
                );
                println!(
                    "    [2] qwen2.5:7b   (~4.7 GB — better Hindi/English/JP on 16-32 GB RAM)"
                );
                println!("    [3] qwen2.5:1.5b (~1.0 GB — lightweight 4-8 GB phones & laptops)");
                println!("    [4] gemma3:27b   (~17 GB  — full quality for 32 GB VRAM GPU)");
                println!("    [5] Enter a custom Ollama model tag (e.g. qwen3:8b)");
                println!("    [0] Skip downloading another model");
                let prompt_hint = if cfg.models.is_empty() {
                    format!("  Select option [0-5] (Enter = auto `{default_qwen}`): ")
                } else {
                    "  Select option [0-5] (Enter = keep existing): ".to_string()
                };
                let choice = prompt_line(&prompt_hint);
                match choice.as_str() {
                    "" if cfg.models.is_empty() => Some(default_qwen.to_string()),
                    "1" => Some("qwen2.5:3b".to_string()),
                    "2" => Some("qwen2.5:7b".to_string()),
                    "3" => Some("qwen2.5:1.5b".to_string()),
                    "4" => Some("gemma3:27b".to_string()),
                    "5" => {
                        let custom = prompt_line("  Enter Ollama model tag: ");
                        (!custom.is_empty()).then_some(custom)
                    }
                    _ => None,
                }
            };
            if let Some(m) = model_to_pull {
                println!("  Downloading `{m}` (`ollama pull {m}`)...");
                let ok = Command::new(ollama_bin())
                    .args(["pull", &m])
                    .status()
                    .is_ok_and(|s| s.success());
                if ok {
                    pulled_local_model = Some(m);
                    let msg = detect_and_configure_ollama(root, force_select).await?;
                    println!("  OK: {msg}");
                } else {
                    eprintln!("  [warn] `ollama pull {m}` failed.");
                }
            } else {
                let msg = detect_and_configure_ollama(root, force_select).await?;
                println!("  OK: {msg}");
            }
        } else {
            println!(
                "  [note] Ollama daemon is not responding at {ollama_base}. Start `ollama serve` later or use a Free Cloud API."
            );
        }
    } else {
        println!("  Skipping local Ollama (free cloud APIs below work on 0 local GPU/4 GB RAM!).");
    }

    if auto_local {
        println!("\n[Step 4/5] Free Cloud APIs & Colab Voice (Optional Upgrades)");
        println!(
            "  Groq (fastest free) : https://console.groq.com/keys | Gemini: https://aistudio.google.com/apikey"
        );
        println!(
            "  OpenRouter (:free)  : https://openrouter.ai/keys  | Colab T4 Voice: https://colab.research.google.com"
        );
        println!(
            "  Paste any key later at http://localhost:53000/guide (skipping interactive prompt in --auto mode)."
        );
    } else {
        println!("\n[Step 4/5] Free API Keys & Voice (Step-by-Step)");
        println!("  Free API links (pick any 1 for instant replies without local GPU):");
        println!(
            "    [1] Groq Cloud (Fastest Free Brain + Mic Whisper + Vision): https://console.groq.com/keys"
        );
        println!(
            "    [2] Google AI Studio / Gemini (Free Multimodal)           : https://aistudio.google.com/apikey"
        );
        println!(
            "    [3] OpenRouter Free Tier (:free models, $0 credit)        : https://openrouter.ai/keys"
        );
        println!("    [4] Skip / Keep existing API configuration");
        let api_choice = prompt_line("  Select API provider to configure [1-4] (Enter = skip): ");
        match api_choice.as_str() {
            "1" | "2" => {
                let (label, url) = if api_choice == "1" {
                    ("Groq Cloud (gsk_...)", "https://api.groq.com/openai/v1")
                } else {
                    (
                        "Google AI Studio Gemini (AIza...)",
                        "https://generativelanguage.googleapis.com/v1beta/openai",
                    )
                };
                let key = prompt_line(&format!("  Paste {label} API key (Enter to cancel): "));
                if !key.is_empty() {
                    match load_role_manager(root) {
                        Ok(rm) => match rm.discover_compat(&client, Some(url), Some(&key)).await {
                            Ok(status) => {
                                let names: Vec<String> = status
                                    .get("models")
                                    .and_then(Value::as_array)
                                    .into_iter()
                                    .flatten()
                                    .filter_map(|m| {
                                        m.get("name").and_then(Value::as_str).map(str::to_string)
                                    })
                                    .collect();
                                match apply_compat_and_hybrid_roles(
                                    root,
                                    &rm,
                                    &names,
                                    pulled_local_model.as_deref(),
                                ) {
                                    Ok(active) => println!(
                                        "  OK: Connected {label} ({} models), active surface model: {active}",
                                        names.len()
                                    ),
                                    Err(err) => {
                                        eprintln!(
                                            "  [warn] Connected but role update failed: {err}"
                                        )
                                    }
                                }
                            }
                            Err(err) => eprintln!("  [warn] Provider verification failed: {err}"),
                        },
                        Err(err) => eprintln!("  [warn] Could not load roles config: {err}"),
                    }
                }
            }
            "3" => {
                let key = prompt_line("  Paste OpenRouter key (sk-or-v1-...): ");
                if !key.is_empty() {
                    save_env_key(&root.join("brain").join(".env"), "OPENROUTER_API_KEY", &key)?;
                    println!("  OK: Saved OPENROUTER_API_KEY to brain/.env.");
                }
            }
            _ => println!("  Keeping existing API settings."),
        }

        println!("\n  Voice Options (Zero-GPU Instant Voice is ready on Phone & PC by default!):");
        println!(
            "    - Instant Zero-GPU Voice (<0.2s, unlimited): already enabled in /guide & /use!"
        );
        println!("    - Authentic MekaHime_Amika Anime GPU Voice (optional):");
        println!(
            "      Open Kaggle (30h/wk T4 x2) or Colab -> upload scripts/OpenAmika_Free_GPU_Voice.ipynb -> Run all"
        );
        let tts_in =
            prompt_line("  Paste Colab/Kaggle TTS URL (or Enter for Zero-GPU Instant Voice): ");
        if !tts_in.is_empty() {
            if valid_http_url(&tts_in) {
                let sp = root.join("settings.json");
                if let Ok(mut sdoc) = read_json::<Value>(&sp)
                    && let Some(obj) = sdoc.as_object_mut()
                {
                    obj.insert("tts_url".into(), json!(tts_in));
                    if let Some(tts) = obj
                        .get_mut("services")
                        .and_then(|s| s.get_mut("tts"))
                        .and_then(Value::as_object_mut)
                    {
                        tts.insert("enabled".into(), json!(false));
                    }
                    atomic_write_json(&sp, &sdoc)?;
                    println!("  OK: Saved remote tts_url to settings.json.");
                }
            } else {
                eprintln!("  [warn] Ignored invalid URL (expected http:// or https://).");
            }
        } else {
            let sp = root.join("settings.json");
            if let Ok(mut sdoc) = read_json::<Value>(&sp)
                && let Some(obj) = sdoc.as_object_mut()
            {
                obj.insert("browser_tts".into(), json!(true));
                atomic_write_json(&sp, &sdoc)?;
            }
            println!(
                "  OK: Zero-GPU Instant Browser Voice enabled (<0.2s, Phone & PC, unlimited)."
            );
        }
    }

    println!("\n[Step 5/5] Running final pre-flight verification...");
    let report = run_preflight(root, true).await;
    report.print_plain();
    let _ = report.save(root);
    println!("\nSetup complete! Start OpenAmika anytime with:");
    #[cfg(target_os = "windows")]
    println!("  Double-click Start_OpenAmika.bat  (or Start_OpenAmika_Pet.bat for Desktop Pet)");
    #[cfg(target_os = "android")]
    println!("  ./run_android.sh  -> then open http://127.0.0.1:53000/guide in Android Chrome");
    #[cfg(not(any(target_os = "windows", target_os = "android")))]
    println!("  ./run.sh          (or `./run.sh --pet` for transparent Desktop Pet)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn ensure_local_embedder_writes_bge_m3_default() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("config")).unwrap();
        fs::create_dir_all(dir.path().join("brain")).unwrap();
        fs::write(dir.path().join("config").join("build_f.json"), r#"{}"#).unwrap();

        let msg = ensure_local_embedder_config(dir.path()).unwrap();
        assert!(msg.contains("bge-m3-d768"));
        let saved: Value = read_json(&dir.path().join("config").join("build_f.json")).unwrap();
        assert_eq!(saved["embedding_provider"], "local");
        assert_eq!(saved["embedding_model"], "bge-m3-d768");
    }

    #[test]
    fn first_launch_guide_tracks_guide_done_and_onboarded() {
        let dir = tempdir().unwrap();
        assert!(is_first_launch_guide(dir.path()));
        fs::create_dir_all(dir.path().join("config")).unwrap();
        fs::write(
            dir.path().join("config").join("build_f.json"),
            r#"{"onboarded": true}"#,
        )
        .unwrap();
        assert!(!is_first_launch_guide(dir.path()));
        fs::write(
            dir.path().join("config").join("build_f.json"),
            r#"{"onboarded": true, "guide_done": false}"#,
        )
        .unwrap();
        assert!(is_first_launch_guide(dir.path()));
        fs::write(
            dir.path().join("config").join("build_f.json"),
            r#"{"onboarded": false, "guide_done": true}"#,
        )
        .unwrap();
        assert!(!is_first_launch_guide(dir.path()));
    }

    #[test]
    fn live2d_detection_and_preferred_model_pick_work() {
        let dir = tempdir().unwrap();
        assert!(!has_live2d_model(dir.path()));
        let amika = dir.path().join("avatar").join("models").join("Amika");
        fs::create_dir_all(&amika).unwrap();
        fs::write(amika.join("Amika.model3.json"), "{}").unwrap();
        assert!(has_live2d_model(dir.path()));

        let models = vec![
            "whisper-large-v3-turbo".to_string(),
            "canopylabs/orpheus-v1-english".to_string(),
            "openai/gpt-oss-120b".to_string(),
            "openai/gpt-oss-20b".to_string(),
        ];
        assert_eq!(
            pick_preferred_compat_chat_model(&models).as_deref(),
            Some("openai/gpt-oss-20b")
        );
        assert_eq!(
            pick_recommended_qwen_for_mem(Some((8000, 3500)), true),
            "qwen2.5:1.5b"
        );
        assert_eq!(
            pick_recommended_qwen_for_mem(Some((14967, 10000)), false),
            "qwen2.5:3b"
        );
        assert_eq!(
            pick_recommended_qwen_for_mem(Some((32000, 24000)), false),
            "qwen2.5:7b"
        );
    }
}
