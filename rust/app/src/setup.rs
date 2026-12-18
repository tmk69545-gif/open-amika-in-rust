//! Pure-Rust low-memory CPU setup bootstrap (`settings.json`, `brain/.env`, `config/build_f.json`,
//! `config/ollama.json`, and `config/llm_roles.json`).

#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;
use std::time::Duration;

use openamika_brain::memory::{atomic_write_json, now_iso_utc, read_json};
use openamika_brain::providers::{
    MIN_NUM_CTX, OLLAMA_DEFAULT_URL, OllamaConfig, OllamaModelRow, ROLES, ollama_base_url,
    read_env_var,
};
use openamika_scripts::pins::{ensure_env_file, ensure_settings};
use reqwest::Client;
use serde_json::{Value, json};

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

    let client = Client::builder()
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
}
