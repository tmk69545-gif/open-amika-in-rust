//! Pinned Hugging Face model snapshot verification and `openamika-set-aside`
//! quarantine (`scripts/setup_core.py`, `scripts/default_models.manifest.json`).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use regex::Regex;
use reqwest::Client;
use serde::Deserialize;
use url::Url;

use crate::verify::{
    FetchError, Verified, amount, build_http_client, fetch, hf_endpoint, hf_token, hub_cache,
    part_path, token_goes_to,
};

pub const SET_ASIDE: &str = "openamika-set-aside";
pub const EMBED_MODEL_DEFAULT: &str = "BAAI/bge-m3";
pub const VISION_MODEL_DEFAULT: &str = "qwen3-vl-2b";
const OS_FILES: &[&str] = &[".ds_store", "thumbs.db", "desktop.ini"];

#[derive(Debug, Clone)]
pub struct ModelPin {
    pub repo: String,
    pub revision: String,
    pub files: BTreeMap<String, (u64, String)>,
    pub unread: BTreeSet<String>,
}

#[derive(Debug, Clone)]
pub enum SnapshotError {
    NotSetAside(String),
    NotAsPinned {
        message: String,
        brief: String,
        missing_folder: bool,
    },
    Setup(String),
    Fetch(FetchError),
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotSetAside(m) | Self::Setup(m) => f.write_str(m),
            Self::NotAsPinned { message, .. } => f.write_str(message),
            Self::Fetch(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for SnapshotError {}

#[derive(Deserialize)]
struct ManifestRaw {
    models: BTreeMap<String, ManifestModelRaw>,
}

#[derive(Deserialize)]
struct ManifestModelRaw {
    revision: String,
    files: BTreeMap<String, (u64, String)>,
    #[serde(default)]
    unread: Vec<String>,
}

fn valid_rel_posix(p: &str, re: &Regex) -> bool {
    re.is_match(p) && !p.split('/').any(|seg| seg == "..")
}

/// Load and validate pinned models from `scripts/default_models.manifest.json`.
pub fn load_model_pins(path: &Path) -> Result<BTreeMap<String, ModelPin>, SnapshotError> {
    let raw_text = fs::read_to_string(path).map_err(|e| {
        SnapshotError::Setup(format!(
            "{} cannot be read ({e}); restore scripts/ and run again",
            path.display()
        ))
    })?;
    let parsed: ManifestRaw = serde_json::from_str(&raw_text).map_err(|e| {
        SnapshotError::Setup(format!(
            "{} cannot be parsed ({e}); restore scripts/ and run again",
            path.display()
        ))
    })?;

    let commit_re =
        Regex::new(r"^[0-9a-f]{40}$").map_err(|e| SnapshotError::Setup(e.to_string()))?;
    let sha_re = Regex::new(r"^[0-9a-f]{64}$").map_err(|e| SnapshotError::Setup(e.to_string()))?;
    let path_re =
        Regex::new(r"^[\w.-]+(/[\w.-]+)*$").map_err(|e| SnapshotError::Setup(e.to_string()))?;

    let mut out = BTreeMap::new();
    for (repo, model) in parsed.models {
        if !commit_re.is_match(&model.revision) || model.files.is_empty() {
            return Err(SnapshotError::Setup(format!(
                "{}: pin of {repo} needs a 40-char commit and at least one file",
                path.display()
            )));
        }
        let mut files = BTreeMap::new();
        for (p, (size, sha)) in model.files {
            let lower = sha.to_ascii_lowercase();
            if !valid_rel_posix(&p, &path_re) || !sha_re.is_match(&lower) {
                return Err(SnapshotError::Setup(format!(
                    "{}: invalid pinned file entry {p} for {repo}",
                    path.display()
                )));
            }
            files.insert(p, (size, lower));
        }
        let mut unread = BTreeSet::new();
        for p in model.unread {
            if files.contains_key(&p) || !valid_rel_posix(&p, &path_re) {
                return Err(SnapshotError::Setup(format!(
                    "{}: invalid unread entry {p} for {repo}",
                    path.display()
                )));
            }
            unread.insert(p);
        }
        out.insert(
            repo.clone(),
            ModelPin {
                repo,
                revision: model.revision,
                files,
                unread,
            },
        );
    }
    Ok(out)
}

pub fn repo_key(repo: &str) -> String {
    repo.trim().trim_matches('/').trim().to_ascii_lowercase()
}

pub fn pinned_repo<'a>(repo: &str, pins: &'a BTreeMap<String, ModelPin>) -> Option<&'a ModelPin> {
    let want = repo_key(repo);
    pins.values().find(|pin| repo_key(&pin.repo) == want)
}

/// List unexpected files, directories, or symlinks inside a pinned snapshot folder.
pub fn foreign_paths(snap: &Path, pin: &ModelPin) -> Result<Vec<String>, std::io::Error> {
    if !snap.is_dir() {
        return Ok(Vec::new());
    }
    let mut known: BTreeSet<String> = BTreeSet::new();
    let mut folders: BTreeSet<String> = BTreeSet::new();
    for p in pin.files.keys().chain(pin.unread.iter()) {
        known.insert(p.clone());
        for (idx, ch) in p.char_indices() {
            if ch == '/' {
                folders.insert(p[..idx].to_string());
            }
        }
    }
    for p in pin.files.keys() {
        known.insert(format!("{p}.part"));
    }

    let mut found = Vec::new();
    walk_foreign(snap, "", &known, &folders, &mut found)?;
    found.sort();
    Ok(found)
}

fn walk_foreign(
    dir: &Path,
    prefix: &str,
    known: &BTreeSet<String>,
    folders: &BTreeSet<String>,
    found: &mut Vec<String>,
) -> Result<(), std::io::Error> {
    for entry_res in fs::read_dir(dir)? {
        let entry = entry_res?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = format!("{prefix}{name}");
        let meta = fs::symlink_metadata(entry.path())?;
        if meta.file_type().is_dir() {
            if folders.contains(&rel) {
                walk_foreign(&entry.path(), &format!("{rel}/"), known, folders, found)?;
            } else {
                found.push(format!("{rel}/"));
            }
        } else if !known.contains(&rel) && !OS_FILES.contains(&name.to_ascii_lowercase().as_str()) {
            found.push(rel);
        }
    }
    Ok(())
}

fn plain_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_dir())
}

fn held_bytes(root: &Path) -> Option<u64> {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(here) = stack.pop() {
        let meta = fs::symlink_metadata(&here).ok()?;
        if meta.file_type().is_dir() {
            for entry in fs::read_dir(&here).ok()? {
                stack.push(entry.ok()?.path());
            }
        } else {
            total = total.saturating_add(meta.len());
        }
    }
    Some(total)
}

/// Move an unexpected relative path from `snap` into `folder/openamika-set-aside/<commit>/`,
/// preserving symlinks as symlinks and deduplicating colliding destination names.
pub fn set_aside(
    folder: &Path,
    commit: &str,
    snap: &Path,
    rel: &str,
) -> Result<PathBuf, std::io::Error> {
    let trimmed = rel.trim_end_matches('/');
    let parts: Vec<&str> = trimmed.split('/').collect();
    let aside = folder.join(SET_ASIDE).join(commit);

    let mut cur_dir = aside.clone();
    for part in &parts[..parts.len().saturating_sub(1)] {
        let mut taken = (*part).to_string();
        let mut count = 1usize;
        loop {
            let cand = cur_dir.join(&taken);
            if fs::symlink_metadata(&cand).is_ok() && !plain_folder(&cand) {
                count += 1;
                taken = format!("{part} ({count})");
            } else {
                break;
            }
        }
        cur_dir = cur_dir.join(taken);
    }
    fs::create_dir_all(&cur_dir)?;

    let leaf = parts.last().copied().unwrap_or("");
    let mut taken = leaf.to_string();
    let mut count = 1usize;
    while fs::symlink_metadata(cur_dir.join(&taken)).is_ok() {
        count += 1;
        taken = format!("{leaf} ({count})");
    }

    let mut src = snap.to_path_buf();
    for part in &parts {
        src = src.join(part);
    }
    let dest = cur_dir.join(taken);
    fs::rename(&src, &dest)?;
    Ok(dest)
}

/// Check (and optionally fetch) a pinned model snapshot in `hub_cache_dir`.
/// Returns `Ok(None)` when `repo` has no pin in `pins`.
pub async fn pinned_snapshot_in_hub(
    client: &Client,
    hub_cache_dir: &Path,
    repo: &str,
    ledger_path: &Path,
    fetch_missing: bool,
    pins: &BTreeMap<String, ModelPin>,
) -> Result<Option<(PathBuf, usize)>, SnapshotError> {
    let Some(pin) = pinned_repo(repo, pins) else {
        return Ok(None);
    };
    let folder = hub_cache_dir.join(format!("models--{}", pin.repo.replace('/', "--")));
    let snap = folder.join("snapshots").join(&pin.revision);

    check_or_set_aside(&folder, &snap, pin, fetch_missing)?;

    let mut ver = Verified::load(ledger_path.to_path_buf(), fetch_missing);
    let mut order: Vec<(&String, &(u64, String))> = pin.files.iter().collect();
    order.sort_by_key(|(path, (size, _))| (*path == "config.json", *size));

    let mut todo: Vec<(&str, u64, &str)> = Vec::new();
    for (p, (size, sha)) in order {
        let mut dest = snap.clone();
        for seg in p.split('/') {
            dest.push(seg);
        }
        if !ver.ok(&dest, *size, sha) {
            todo.push((p.as_str(), *size, sha.as_str()));
        }
    }

    if !todo.is_empty() && !fetch_missing {
        let names = todo
            .iter()
            .take(3)
            .map(|(p, _, _)| *p)
            .collect::<Vec<_>>()
            .join(", ")
            + if todo.len() > 3 { ", ..." } else { "" };
        let which = format!(
            "{} of its {} pinned files {} missing or not the pinned one",
            todo.len(),
            pin.files.len(),
            if todo.len() == 1 { "is" } else { "are" }
        );
        let bytes: u64 = todo.iter().map(|(_, s, _)| *s).sum();
        return Err(SnapshotError::NotAsPinned {
            message: format!("{which} ({names}) in {}", snap.display()),
            brief: format!("{which} ({names}; {} to download)", amount(bytes)),
            missing_folder: !snap.is_dir(),
        });
    }

    if !todo.is_empty() {
        let (token, _) = hf_token(None);
        let hf = hf_endpoint();
        let bytes: u64 = todo.iter().map(|(_, s, _)| *s).sum();
        eprintln!(
            "[setup] downloading {} of the {} files of {} at {} ({})",
            todo.len(),
            pin.files.len(),
            pin.repo,
            &pin.revision[..12],
            amount(bytes)
        );
        for (p, size, sha) in &todo {
            let mut dest = snap.clone();
            for seg in p.split('/') {
                dest.push(seg);
            }
            if fs::symlink_metadata(&dest).is_ok() {
                let _ = fs::remove_file(&dest);
            }
            let encoded = p
                .split('/')
                .map(|seg| url::form_urlencoded::byte_serialize(seg.as_bytes()).collect::<String>())
                .collect::<Vec<_>>()
                .join("/");
            let url = format!("{hf}/{}/resolve/{}/{encoded}", pin.repo, pin.revision);
            let auth = token.as_deref().filter(|_| token_goes_to(&url));
            let label = format!("{}: {p}", pin.repo);
            let outcome = fetch(
                client,
                crate::verify::FetchOptions {
                    url: &url,
                    dest: &dest,
                    size: Some(*size),
                    sha: Some(sha),
                    label: if *size > 50_000_000 {
                        Some(&label)
                    } else {
                        None
                    },
                    resume: true,
                    retries: 4,
                    auth,
                },
                Some(&mut ver),
            )
            .await
            .map_err(SnapshotError::Fetch)?;
            let _ = outcome;
        }
    }

    check_or_set_aside(&folder, &snap, pin, fetch_missing)?;
    if fetch_missing {
        let ref_main = folder.join("refs").join("main");
        if !ref_main.is_file() {
            if let Some(parent) = ref_main.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(&ref_main, &pin.revision);
        }
    }
    Ok(Some((snap, todo.len())))
}

pub async fn pinned_snapshot(
    client: &Client,
    manifest_path: &Path,
    repo: &str,
    ledger_path: &Path,
    fetch_missing: bool,
) -> Result<Option<(PathBuf, usize)>, SnapshotError> {
    let pins = load_model_pins(manifest_path)?;
    pinned_snapshot_in_hub(
        client,
        &hub_cache(),
        repo,
        ledger_path,
        fetch_missing,
        &pins,
    )
    .await
}

fn check_or_set_aside(
    folder: &Path,
    snap: &Path,
    pin: &ModelPin,
    fetch_missing: bool,
) -> Result<(), SnapshotError> {
    let extra = foreign_paths(snap, pin).map_err(|e| SnapshotError::Setup(e.to_string()))?;
    if extra.is_empty() {
        return Ok(());
    }
    if !fetch_missing {
        let one = extra.len() == 1;
        let has_dir = extra.iter().any(|r| r.ends_with('/'));
        let has_file = extra.iter().any(|r| !r.ends_with('/'));
        let what = match (one, has_dir, has_file) {
            (true, true, _) => "a folder".to_string(),
            (true, false, _) => "a file".to_string(),
            (false, true, true) => format!("{} files and folders", extra.len()),
            (false, true, false) => format!("{} folders", extra.len()),
            (false, false, _) => format!("{} files", extra.len()),
        };
        let names = extra.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
            + if extra.len() > 3 { ", ..." } else { "" };
        return Err(SnapshotError::NotAsPinned {
            message: format!(
                "{} holds {what} that {} does not have at its pinned commit ({names})",
                snap.display(),
                pin.repo
            ),
            brief: format!(
                "its snapshot folder holds {what} that the pinned commit does not have ({names})"
            ),
            missing_folder: false,
        });
    }
    for rel in &extra {
        let mut p = snap.to_path_buf();
        for seg in rel.trim_end_matches('/').split('/') {
            p.push(seg);
        }
        let size = held_bytes(&p);
        let went = set_aside(folder, &pin.revision, snap, rel).map_err(|e| {
            SnapshotError::NotSetAside(format!(
                "{} holds {rel} that could not be moved out to {}: {e}",
                snap.display(),
                folder.join(SET_ASIDE).join(&pin.revision).display()
            ))
        })?;
        let said = size.map(amount).unwrap_or_else(|| "size unknown".into());
        eprintln!(
            "[setup] moved {rel} out of {} to {} ({said})",
            snap.display(),
            went.display()
        );
    }
    Ok(())
}

/// Ensure `settings.json` exists from `settings.example.json`, tuned for CPU/low-memory
/// when `cpu_low_mem` is true, without overwriting an existing `settings.json`.
pub fn ensure_settings(root: &Path, cpu_low_mem: bool, check_only: bool) -> Result<String, String> {
    let dest = root.join("settings.json");
    if dest.is_file() {
        let text = fs::read_to_string(&dest).map_err(|e| format!("settings.json: {e}"))?;
        let val: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("settings.json invalid JSON: {e}"))?;
        if !val.is_object() {
            return Err("settings.json is not a JSON object".into());
        }
        return Ok("existing, not changed".into());
    }
    if check_only {
        return Err("settings.json is not created yet: run setup without --check".into());
    }
    let example = root.join("settings.example.json");
    let raw = fs::read_to_string(&example)
        .map_err(|e| format!("cannot read {}: {e}", example.display()))?;
    let mut cfg: serde_json::Value = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("settings.example.json invalid JSON: {e}"))?;

    if let Some(obj) = cfg.as_object_mut() {
        obj.insert(
            "brain_python".into(),
            serde_json::Value::String("openamika".into()),
        );
        obj.insert(
            "speech_python".into(),
            serde_json::Value::String("openamika".into()),
        );
        if cpu_low_mem {
            obj.insert(
                "speech_device".into(),
                serde_json::Value::String("cpu".into()),
            );
            if let Some(emb) = obj.get_mut("embedder").and_then(|v| v.as_object_mut()) {
                emb.insert("device".into(), serde_json::Value::String("cpu".into()));
                emb.insert("dtype".into(), serde_json::Value::String("fp32".into()));
                emb.insert(
                    "python".into(),
                    serde_json::Value::String("openamika".into()),
                );
            }
            if let Some(vis) = obj.get_mut("vision").and_then(|v| v.as_object_mut()) {
                vis.insert("enabled".into(), serde_json::Value::Bool(false));
                vis.insert("device".into(), serde_json::Value::String("cpu".into()));
                vis.insert(
                    "python".into(),
                    serde_json::Value::String("openamika".into()),
                );
            }
            if let Some(tts) = obj
                .get_mut("services")
                .and_then(|v| v.get_mut("tts"))
                .and_then(|v| v.as_object_mut())
            {
                tts.insert("enabled".into(), serde_json::Value::Bool(false));
            }
            if obj.get("tts_url").and_then(|v| v.as_str()) == Some("http://127.0.0.1:8002") {
                obj.insert("tts_url".into(), serde_json::Value::String(String::new()));
            }
            obj.entry("browser_tts")
                .or_insert(serde_json::Value::Bool(true));
        }
    }
    let rendered = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())? + "\n";
    let tmp = part_path(&dest);
    fs::write(&tmp, rendered).map_err(|e| format!("writing {}: {e}", dest.display()))?;
    fs::rename(&tmp, &dest).map_err(|e| format!("renaming {}: {e}", dest.display()))?;
    Ok(if cpu_low_mem {
        "created from settings.example.json (CPU low-memory Rust profile)"
    } else {
        "created from settings.example.json"
    }
    .into())
}

/// Ensure `brain/.env` exists from `.env.example` (mode `0600` on Unix).
pub fn ensure_env_file(root: &Path, check_only: bool) -> Result<String, String> {
    let dest = root.join("brain").join(".env");
    let mut created = false;
    if !dest.is_file() {
        if check_only {
            return Ok("not created yet (will copy from .env.example)".into());
        }
        let example = root.join(".env.example");
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::copy(&example, &dest).map_err(|e| format!("copy .env.example: {e}"))?;
        #[cfg(unix)]
        {
            fs::set_permissions(&dest, fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("chmod 0600 brain/.env: {e}"))?;
        }
        created = true;
    }
    let content = fs::read_to_string(&dest).unwrap_or_default();
    let mut key = String::new();
    for line in content.lines() {
        if let Some(rest) = line.trim().strip_prefix("OPENROUTER_API_KEY=") {
            key = rest.trim().trim_matches('"').trim_matches('\'').to_string();
        }
    }
    let prefix = if created {
        "created from .env.example; "
    } else {
        ""
    };
    if !key.is_empty() && !key.starts_with("sk-or-v1-your") {
        let suffix: String = key
            .chars()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        Ok(format!("{prefix}OpenRouter key set (...{suffix})"))
    } else {
        Ok(format!(
            "{prefix}no OpenRouter key yet (local Ollama works without one)"
        ))
    }
}

pub fn valid_http_url(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
}

pub async fn run_setup_core(
    root: &Path,
    check_only: bool,
    fetch_hf_embedder: bool,
    cpu_low_mem: bool,
) -> Result<(), String> {
    let client = build_http_client(60).map_err(|e| e.to_string())?;
    let sv_dir = root.join("speech").join("models");
    let sv_ok = crate::sensevoice::run(&sv_dir, check_only).await?;
    println!(
        "[setup] speech model: {}",
        if sv_ok { "ready" } else { "missing" }
    );

    let settings_msg = ensure_settings(root, cpu_low_mem, check_only)?;
    println!("[setup] settings.json: {settings_msg}");

    let env_msg = ensure_env_file(root, check_only)?;
    println!("[setup] brain/.env: {env_msg}");

    if fetch_hf_embedder {
        let manifest = root.join("scripts").join("default_models.manifest.json");
        let ledger = root.join("rust").join(".openamika-embed-verified.json");
        match pinned_snapshot(
            &client,
            &manifest,
            EMBED_MODEL_DEFAULT,
            &ledger,
            !check_only,
        )
        .await
        {
            Ok(Some((snap, downloaded))) => {
                println!(
                    "[setup] embedder model: {} ({downloaded} downloaded)",
                    snap.display()
                );
            }
            Ok(None) => println!("[setup] embedder model: custom (unpinned)"),
            Err(e) => return Err(format!("embedder model check failed: {e}")),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn foreign_paths_and_set_aside_preserve_and_dedupe() {
        let tmp = tempdir().unwrap();
        let folder = tmp.path().join("models--org--m");
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let snap = folder.join("snapshots").join(commit);
        fs::create_dir_all(snap.join("1_Pooling")).unwrap();
        fs::create_dir_all(snap.join("extra_dir")).unwrap();
        fs::write(snap.join("config.json"), b"{}").unwrap();
        fs::write(snap.join("1_Pooling/config.json"), b"{}").unwrap();
        fs::write(snap.join(".DS_Store"), b"mac").unwrap();
        fs::write(snap.join("config.json.part"), b"partial").unwrap();
        fs::write(snap.join("rogue.safetensors"), b"bad").unwrap();
        fs::write(snap.join("extra_dir/file.bin"), b"inner").unwrap();

        let mut files = BTreeMap::new();
        files.insert("config.json".into(), (2, "0".repeat(64)));
        files.insert("1_Pooling/config.json".into(), (2, "0".repeat(64)));
        let pin = ModelPin {
            repo: "org/m".into(),
            revision: commit.into(),
            files,
            unread: BTreeSet::new(),
        };

        let foreign = foreign_paths(&snap, &pin).unwrap();
        assert_eq!(foreign, vec!["extra_dir/", "rogue.safetensors"]);

        let first = set_aside(&folder, commit, &snap, "rogue.safetensors").unwrap();
        assert!(first.ends_with("rogue.safetensors"));
        fs::write(snap.join("rogue.safetensors"), b"bad2").unwrap();
        let second = set_aside(&folder, commit, &snap, "rogue.safetensors").unwrap();
        assert!(second.ends_with("rogue.safetensors (2)"));
    }

    #[test]
    fn settings_and_env_created_safely() {
        let tmp = tempdir().unwrap();
        fs::write(
            tmp.path().join("settings.example.json"),
            r#"{"speech_device":"cuda:0","embedder":{"device":"cuda","dtype":"fp16"},"vision":{"enabled":true,"device":"cuda"},"services":{"tts":{"enabled":true}}}"#,
        )
        .unwrap();
        fs::write(
            tmp.path().join(".env.example"),
            "OPENROUTER_API_KEY=sk-or-v1-your-key\n",
        )
        .unwrap();

        let msg = ensure_settings(tmp.path(), true, false).unwrap();
        assert!(msg.contains("low-memory"));
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(tmp.path().join("settings.json")).unwrap())
                .unwrap();
        assert_eq!(saved["speech_device"], "cpu");
        assert_eq!(saved["services"]["tts"]["enabled"], false);
        assert_eq!(saved["vision"]["enabled"], false);
        assert_eq!(saved["browser_tts"], true);

        let env_msg = ensure_env_file(tmp.path(), false).unwrap();
        assert!(env_msg.contains("no OpenRouter key"));
        assert!(tmp.path().join("brain/.env").is_file());
    }
}
