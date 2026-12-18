//! `launch.py --diagnose` — Privacy-scrubbed diagnostics zip (`logs/diagnose-YYYYMMDD-HHMMSS.zip`)
//! using pure-Rust DEFLATE (`flate2` + `crc32fast`) PKZIP writer.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use chrono::Local;
use flate2::Compression;
use flate2::write::DeflateEncoder;
use openamika_brain::memory::read_json;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::preflight::{load_settings, read_mem_info_mb, run_preflight};

fn secret_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(key|token|secret|password|passwd|auth|cookie|credential)")
            .unwrap_or_else(|_| Regex::new("a^").expect("ok"))
    })
}

fn secret_text_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"sk-or-v1-[A-Za-z0-9]{16,}|sk-[A-Za-z0-9_-]{20,}|hf_[A-Za-z0-9]{16,}|AIza[0-9A-Za-z_-]{20,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|xox[abeprs]-[A-Za-z0-9-]{10,}|(?i:bearer|basic)\s+[A-Za-z0-9._~+/=-]{8,}|\beyJ[\w-]{8,}\.[\w-]{8,}\.[\w-]{8,}|\b\d{8,10}:[A-Za-z0-9_-]{35}\b")
            .unwrap_or_else(|_| Regex::new("a^").expect("ok"))
    })
}

pub fn known_secrets(root: &Path) -> Vec<String> {
    let mut vals: BTreeSet<String> = BTreeSet::new();
    if let Ok(raw) = fs::read_to_string(root.join("brain").join(".env")) {
        for line in raw.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            if let Some((_, v)) = t.split_once('=') {
                let clean = v.trim().trim_matches('"').trim_matches('\'').trim();
                if clean.len() >= 8 {
                    vals.insert(clean.to_string());
                }
            }
        }
    }

    fn walk(node: &Value, name: &str, out: &mut BTreeSet<String>) {
        match node {
            Value::Object(m) => {
                for (k, v) in m {
                    walk(v, k, out);
                }
            }
            Value::Array(arr) => {
                for v in arr {
                    walk(v, name, out);
                }
            }
            Value::String(s) if s.len() >= 8 && secret_name_re().is_match(name) => {
                out.insert(s.clone());
            }
            _ => {}
        }
    }

    for rel in ["config/messengers.json", "config/tools.json"] {
        if let Ok(val) = read_json::<Value>(&root.join(rel)) {
            walk(&val, "", &mut vals);
            if rel == "config/messengers.json"
                && let Some(entries) = val
                    .pointer("/discord/listen/never_say")
                    .and_then(Value::as_array)
            {
                for e in entries {
                    if let Some(s) = e.as_str().map(str::trim)
                        && s.chars().count() >= 4
                    {
                        vals.insert(s.to_string());
                    }
                }
            }
        }
    }

    for k in ["HF_TOKEN", "OPENROUTER_API_KEY", "API_SERVER_KEY"] {
        if let Ok(v) = std::env::var(k)
            && v.len() >= 8
        {
            vals.insert(v);
        }
    }

    let snapshot: Vec<String> = vals.iter().cloned().collect();
    for v in snapshot {
        let lower = v.trim().to_ascii_lowercase();
        for pfx in ["bearer ", "basic ", "token ", "bot "] {
            if lower.starts_with(pfx) {
                let bare = v.trim()[pfx.len()..].trim();
                if bare.len() >= 8 {
                    vals.insert(bare.to_string());
                }
            }
        }
    }

    let mut ordered: Vec<String> = vals.into_iter().collect();
    ordered.sort_by_key(|s| std::cmp::Reverse(s.len()));
    ordered
}

pub fn redact(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for s in secrets {
        if out.contains(s.as_str()) {
            out = out.replace(s.as_str(), "<removed>");
        }
    }
    secret_text_re().replace_all(&out, "<removed>").into_owned()
}

pub fn scrub_json(val: &Value) -> Value {
    match val {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, v) in m {
                if secret_name_re().is_match(k)
                    && (v.is_string() || v.is_number())
                    && v.as_str() != Some("")
                {
                    out.insert(k.clone(), json!("<removed>"));
                } else {
                    out.insert(k.clone(), scrub_json(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(scrub_json).collect()),
        other => other.clone(),
    }
}

fn scrub_log_line(line: &str) -> String {
    static SPEECH_QUOTED: OnceLock<Regex> = OnceLock::new();
    let re = SPEECH_QUOTED.get_or_init(|| {
        Regex::new(
            r#"(?i)(→ her: |commit[^:]*: |partial #\d+[^:]*: |tts request[^:]*: )(['"].*['"])$"#,
        )
        .unwrap_or_else(|_| Regex::new("a^").expect("ok"))
    });
    re.replace(line, |caps: &regex::Captures<'_>| {
        format!(
            "{}<{} chars left out>",
            &caps[1],
            caps[2].chars().count().saturating_sub(2)
        )
    })
    .into_owned()
}

fn tail_log_for_zip(path: &Path, count: usize) -> String {
    let Ok(bytes) = fs::read(path) else {
        return String::new();
    };
    let tail_slice = if bytes.len() > 1_048_576 {
        &bytes[bytes.len() - 1_048_576..]
    } else {
        &bytes[..]
    };
    let txt = String::from_utf8_lossy(tail_slice);
    let lines: Vec<&str> = txt.lines().collect();
    let start = lines.len().saturating_sub(count);
    let scrubbed: Vec<String> = lines[start..].iter().map(|l| scrub_log_line(l)).collect();
    scrubbed.join("\n") + "\n"
}

pub fn write_zip_bundle(path: &Path, entries: &[(&str, &[u8])]) -> Result<(), String> {
    struct CdEntry {
        name: Vec<u8>,
        crc: u32,
        comp_size: u32,
        uncomp_size: u32,
        offset: u32,
    }
    let mut buf: Vec<u8> = Vec::new();
    let mut cds: Vec<CdEntry> = Vec::with_capacity(entries.len());

    for (name_s, raw) in entries {
        let name = name_s.as_bytes().to_vec();
        let crc = crc32fast::hash(raw);
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(raw)
            .map_err(|e| format!("deflate write: {e}"))?;
        let comp = enc.finish().map_err(|e| format!("deflate finish: {e}"))?;

        let offset = u32::try_from(buf.len()).map_err(|_| "zip too large".to_string())?;
        let comp_size = u32::try_from(comp.len()).map_err(|_| "entry too large".to_string())?;
        let uncomp_size = u32::try_from(raw.len()).map_err(|_| "entry too large".to_string())?;
        let name_len = u16::try_from(name.len()).map_err(|_| "name too long".to_string())?;

        // Local file header
        buf.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        buf.extend_from_slice(&20u16.to_le_bytes());
        buf.extend_from_slice(&0x0800u16.to_le_bytes());
        buf.extend_from_slice(&8u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&crc.to_le_bytes());
        buf.extend_from_slice(&comp_size.to_le_bytes());
        buf.extend_from_slice(&uncomp_size.to_le_bytes());
        buf.extend_from_slice(&name_len.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&name);
        buf.extend_from_slice(&comp);

        cds.push(CdEntry {
            name,
            crc,
            comp_size,
            uncomp_size,
            offset,
        });
    }

    let cd_offset = u32::try_from(buf.len()).map_err(|_| "zip too large".to_string())?;
    for cd in &cds {
        let name_len = cd.name.len() as u16;
        buf.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        buf.extend_from_slice(&20u16.to_le_bytes());
        buf.extend_from_slice(&20u16.to_le_bytes());
        buf.extend_from_slice(&0x0800u16.to_le_bytes());
        buf.extend_from_slice(&8u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&cd.crc.to_le_bytes());
        buf.extend_from_slice(&cd.comp_size.to_le_bytes());
        buf.extend_from_slice(&cd.uncomp_size.to_le_bytes());
        buf.extend_from_slice(&name_len.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&cd.offset.to_le_bytes());
        buf.extend_from_slice(&cd.name);
    }

    let cd_size =
        u32::try_from(buf.len() - cd_offset as usize).map_err(|_| "cd too large".to_string())?;
    let count = u16::try_from(cds.len()).map_err(|_| "too many entries".to_string())?;
    buf.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&count.to_le_bytes());
    buf.extend_from_slice(&count.to_le_bytes());
    buf.extend_from_slice(&cd_size.to_le_bytes());
    buf.extend_from_slice(&cd_offset.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir zip parent: {e}"))?;
    }
    fs::write(path, buf).map_err(|e| format!("write diagnose zip: {e}"))
}

async fn system_report_text(root: &Path) -> String {
    let mut lines = vec![
        format!(
            "OpenAmika Rust diagnose {}",
            Local::now().format("%Y-%m-%d %H:%M:%S")
        ),
        format!("folder: {}", root.display()),
        format!("os: {} {}", std::env::consts::OS, std::env::consts::ARCH),
    ];
    if let Some((total_mb, avail_mb)) = read_mem_info_mb() {
        lines.push(format!(
            "ram: {avail_mb} MB available / {total_mb} MB total"
        ));
    }
    if let Ok(sel_doc) = read_json::<Value>(&root.join("config").join("llm_roles.json"))
        && let Some(sel) = sel_doc.get("selections").and_then(Value::as_object)
    {
        let picks: Vec<String> = sel
            .iter()
            .map(|(k, v)| format!("{k} {}", v.as_str().unwrap_or("?")))
            .collect();
        lines.push(format!("models: {}", picks.join(", ")));
    }
    let client = openamika_po_contract::http::client_builder()
        .timeout(Duration::from_secs(2))
        .build()
        .ok();
    if let Some(c) = client
        && let Ok(r) = c.get("http://127.0.0.1:11434/api/ps").send().await
        && r.status().is_success()
        && let Ok(v) = r.json::<Value>().await
    {
        let rows = v
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if rows.is_empty() {
            lines.push("ollama loaded: none".into());
        } else {
            let s: Vec<String> = rows
                .iter()
                .filter_map(|m| {
                    let n = m.get("name").and_then(Value::as_str)?;
                    let gb = m.get("size").and_then(Value::as_f64).unwrap_or(0.0) / 1e9;
                    Some(format!("{n} ({gb:.1} GB)"))
                })
                .collect();
            lines.push(format!("ollama loaded: {}", s.join(", ")));
        }
    }
    lines.join("\n") + "\n"
}

pub async fn run_diagnose(root: &Path) -> Result<PathBuf, String> {
    let logs = root.join("logs");
    fs::create_dir_all(&logs).map_err(|e| format!("mkdir logs: {e}"))?;
    let zip_path = logs.join(format!(
        "diagnose-{}.zip",
        Local::now().format("%Y%m%d-%H%M%S")
    ));
    let secrets = known_secrets(root);
    println!("OpenAmika: collecting a diagnose zip...");

    let report = run_preflight(root, true).await;
    let preflight_now = serde_json::to_string_pretty(&json!({
        "checks": report.checks,
        "summary": {"ok": report.count("ok"), "warn": report.count("warn"), "err": report.count("err")}
    }))
    .unwrap_or_else(|_| "{}".into());

    let preflight_last = read_json::<Value>(&logs.join("preflight.json"))
        .map(|v| serde_json::to_string_pretty(&v).unwrap_or_default())
        .unwrap_or_else(|_| "not present\n".into());

    let settings_scrubbed = load_settings(root)
        .map(|v| serde_json::to_string_pretty(&scrub_json(&v)).unwrap_or_default())
        .unwrap_or_else(|| "settings.json not found\n".into());

    let sys_txt = system_report_text(root).await;

    let readme = "OpenAmika diagnose bundle (openamika --diagnose).\n\
                  brain/.env is omitted and known secrets are replaced with <removed>.\n";

    let mut owned_entries: Vec<(String, Vec<u8>)> = vec![
        ("README.txt".into(), readme.as_bytes().to_vec()),
        (
            "preflight-now.json".into(),
            redact(&preflight_now, &secrets).into_bytes(),
        ),
        (
            "preflight-last-start.json".into(),
            redact(&preflight_last, &secrets).into_bytes(),
        ),
        (
            "settings.json".into(),
            redact(&settings_scrubbed, &secrets).into_bytes(),
        ),
        ("system.txt".into(), redact(&sys_txt, &secrets).into_bytes()),
    ];

    if let Ok(rd) = fs::read_dir(&logs) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.is_file()
                && p.extension().and_then(|s| s.to_str()) == Some("log")
                && let Some(fname) = p.file_name().and_then(|s| s.to_str())
            {
                let content = redact(&tail_log_for_zip(&p, 200), &secrets);
                owned_entries.push((format!("logs/{fname}"), content.into_bytes()));
            }
        }
    }

    let refs: Vec<(&str, &[u8])> = owned_entries
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    write_zip_bundle(&zip_path, &refs)?;
    Ok(zip_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn redact_and_zip_writer_work() {
        let dir = tempdir().unwrap();
        let brain = dir.path().join("brain");
        fs::create_dir_all(&brain).unwrap();
        fs::write(
            brain.join(".env"),
            "OPENROUTER_API_KEY=sk-or-v1-secret9876543210abc\n",
        )
        .unwrap();

        let secrets = known_secrets(dir.path());
        assert!(secrets.iter().any(|s| s.contains("sk-or-v1-")));
        let cleaned = redact(
            "header Authorization: sk-or-v1-secret9876543210abc failed",
            &secrets,
        );
        assert!(!cleaned.contains("secret9876543210abc"));
        assert!(cleaned.contains("<removed>"));

        let zp = dir.path().join("test.zip");
        write_zip_bundle(&zp, &[("hello.txt", b"hello openamika")]).unwrap();
        let bytes = fs::read(&zp).unwrap();
        assert_eq!(&bytes[0..4], &0x0403_4b50u32.to_le_bytes());
    }
}
