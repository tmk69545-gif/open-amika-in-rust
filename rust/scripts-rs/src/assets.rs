//! Installer and verifier for Amika's voice, Live2D model, and helper paper
//! doll (`scripts/setup_tts.py`, `scripts/MekaHime_Amika.manifest.json`).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::verify::{
    FetchOptions, Verified, build_http_client, fetch, hf_endpoint, hf_token, sha256_file,
    token_goes_to,
};

pub const VOICE_REPO: &str = "MekaHime/MekaHime_Amika";
pub const VOICE_ID: &str = "MekaHime_Amika";
pub const VOICE_REV: &str = "a3934e5a83dcb0192901f69536c66b837414e822";
pub const PAPER_DOLL_REV: &str = "b3ffaf59f4d5f192155cffd79539e9911b610f5a";
pub const AVATAR_ID: &str = "Amika";
pub const AVATAR_PATH: &str = "live2d/Amika";
pub const PAPER_DOLL_ID: &str = "Host";
pub const PAPER_DOLL_PATH: &str = "live2d/Host";

/// The 67 flat V1 emotion-reference IDs shipped by `MekaHime_Amika` and checked
/// at the TTS boundary (`speech/voice_adapter.py`).
pub const V1_IDS: &[&str; 67] = &[
    "neutral1",
    "happy1",
    "happy2",
    "happy3",
    "sad1",
    "sad2",
    "sad3",
    "angry1",
    "angry2",
    "angry3",
    "angry4",
    "fear1",
    "fear2",
    "fear3",
    "fear4",
    "surprise1",
    "surprise2",
    "awe1",
    "shy1",
    "shy2",
    "shy3",
    "embarrassed1",
    "lonely1",
    "jealous1",
    "jealous2",
    "jealous3",
    "tsun1",
    "tsun2",
    "tsun3",
    "awkwardness1",
    "caring1",
    "caring2",
    "caring3",
    "protective1",
    "relieved1",
    "relieved2",
    "worried1",
    "worried2",
    "anxiety1",
    "annoyed1",
    "annoyed2",
    "annoyed3",
    "annoyed4",
    "frustrated1",
    "disappointed1",
    "sarcastic1",
    "playful1",
    "playful2",
    "playful3",
    "proud1",
    "pout1",
    "cold1",
    "cold2",
    "cold3",
    "sexual_desire1",
    "sexual_desire2",
    "sexual_desire3",
    "whisper1",
    "whisper2",
    "whisper3",
    "tired1",
    "tired2",
    "sleepy1",
    "breathy1",
    "monotone1",
    "firm1",
    "mumbling1",
];

#[derive(Debug, Clone)]
pub struct AssetManifest {
    pub repo: String,
    pub revision: String,
    pub files: BTreeMap<String, (u64, String)>,
    pub paper_doll: BTreeMap<String, (u64, String)>,
}

#[derive(Deserialize)]
struct ManifestRaw {
    repo: String,
    revision: String,
    files: BTreeMap<String, (u64, String)>,
    #[serde(default)]
    paper_doll: Option<PaperDollRaw>,
}

#[derive(Deserialize)]
struct PaperDollRaw {
    #[serde(default)]
    files: BTreeMap<String, (u64, String)>,
}

#[derive(Debug, Default, Clone)]
pub struct InstallStats {
    pub present: usize,
    pub fetched: usize,
    pub kept: usize,
    pub bad: Vec<String>,
}

pub fn load_manifest(path: &Path) -> Result<AssetManifest, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let raw: ManifestRaw = serde_json::from_str(&text)
        .map_err(|e| format!("{}: invalid JSON: {e}", path.display()))?;
    if raw.repo != VOICE_REPO || raw.revision != VOICE_REV {
        return Err(format!(
            "{} lists {}@{}, expected {VOICE_REPO}@{VOICE_REV}",
            path.display(),
            raw.repo,
            raw.revision
        ));
    }
    let files = raw
        .files
        .into_iter()
        .map(|(k, (s, h))| (k, (s, h.to_ascii_lowercase())))
        .collect();
    let doll = raw
        .paper_doll
        .map(|d| d.files)
        .unwrap_or_default()
        .into_iter()
        .map(|(k, (s, h))| (k, (s, h.to_ascii_lowercase())))
        .collect::<BTreeMap<String, (u64, String)>>();
    if let Some(bad) = doll
        .keys()
        .find(|p| !p.starts_with(&format!("{PAPER_DOLL_PATH}/")))
    {
        return Err(format!(
            "{}: paper_doll entry {bad} is outside {PAPER_DOLL_PATH}/",
            path.display()
        ));
    }
    Ok(AssetManifest {
        repo: raw.repo,
        revision: raw.revision,
        files,
        paper_doll: doll,
    })
}

pub type AssetEntry = (String, String, u64, String);

/// Filter `files` to entries under `<prefix>/`, stripped of the prefix, in install
/// order (`*.model3.json` last so partial downloads never look complete).
pub fn model_files(files: &BTreeMap<String, (u64, String)>, prefix: &str) -> Vec<AssetEntry> {
    let slash_prefix = format!("{prefix}/");
    let mut entries: Vec<AssetEntry> = files
        .iter()
        .filter_map(|(full, (size, sha))| {
            full.strip_prefix(&slash_prefix)
                .map(|rel| (rel.to_string(), full.clone(), *size, sha.clone()))
        })
        .collect();
    entries.sort_by_key(|(rel, _, _, _)| (rel.ends_with(".model3.json"), rel.clone()));
    entries
}

/// `(voice_entries, avatar_entries)` where each item is `(dest_rel, repo_path, size, sha256)`.
pub fn split_assets(files: &BTreeMap<String, (u64, String)>) -> (Vec<AssetEntry>, Vec<AssetEntry>) {
    let mut voice: Vec<AssetEntry> = files
        .iter()
        .filter(|(p, _)| !p.starts_with("live2d/") && p.as_str() != ".gitattributes")
        .map(|(p, (s, h))| (p.clone(), p.clone(), *s, h.clone()))
        .collect();
    voice.sort_by_key(|(rel, _, _, _)| (rel == "character.json", rel.clone()));
    let avatar = model_files(files, AVATAR_PATH);
    (voice, avatar)
}

fn copy_pinned(
    src: &Path,
    dest: &Path,
    size: u64,
    sha: &str,
    ver: &mut Verified,
) -> Result<(), String> {
    if !src.is_file() {
        return Err(format!("{} is missing", src.display()));
    }
    let meta = fs::metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
    if meta.len() != size {
        return Err(format!(
            "{} has {} bytes; pinned file has {size}",
            src.display(),
            meta.len()
        ));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let part = crate::verify::part_path(dest);
    fs::copy(src, &part).map_err(|e| format!("copy {}: {e}", src.display()))?;
    let got = sha256_file(&part).map_err(|e| format!("hash {}: {e}", part.display()))?;
    if got != sha {
        let _ = fs::remove_file(&part);
        return Err(format!(
            "{}: SHA-256 {got} does not match pinned {sha}",
            src.display()
        ));
    }
    fs::rename(&part, dest).map_err(|e| format!("rename {}: {e}", dest.display()))?;
    ver.record(dest, size, sha);
    Ok(())
}

pub struct InstallRequest<'a> {
    pub what: &'a str,
    pub entries: &'a [(String, String, u64, String)],
    pub dest: &'a Path,
    pub revision: &'a str,
    pub verify_only: bool,
    pub force: bool,
    pub from_dir: Option<&'a Path>,
    pub keep_rel: &'a [&'a str],
}

pub async fn install_files(
    req: InstallRequest<'_>,
    ver: &mut Verified,
) -> Result<InstallStats, String> {
    let client = build_http_client(60).map_err(|e| e.to_string())?;
    let (token, _) = hf_token(None);
    let hf = hf_endpoint();
    let mut stats = InstallStats::default();

    for (rel, repo_path, size, sha) in req.entries {
        let mut target = req.dest.to_path_buf();
        for seg in rel.split('/') {
            target.push(seg);
        }
        let is_keep = req.keep_rel.contains(&rel.as_str());
        let as_pinned = ver.ok(&target, *size, sha);
        if as_pinned && (!req.force || is_keep) {
            stats.present += 1;
            continue;
        }
        if is_keep && target.is_file() && !ver.as_installed(&target) {
            stats.kept += 1;
            continue;
        }
        if req.verify_only {
            stats.bad.push(rel.clone());
            continue;
        }
        if let Some(local_root) = req.from_dir {
            let mut src = local_root.to_path_buf();
            for seg in repo_path.split('/') {
                src.push(seg);
            }
            copy_pinned(&src, &target, *size, sha, ver)?;
        } else {
            let encoded = repo_path
                .split('/')
                .map(|seg| url::form_urlencoded::byte_serialize(seg.as_bytes()).collect::<String>())
                .collect::<Vec<_>>()
                .join("/");
            let url = format!("{hf}/{VOICE_REPO}/resolve/{}/{encoded}", req.revision);
            let auth = token.as_deref().filter(|_| token_goes_to(&url));
            fetch(
                &client,
                FetchOptions {
                    url: &url,
                    dest: &target,
                    size: Some(*size),
                    sha: Some(sha),
                    label: Some(rel),
                    resume: true,
                    retries: 4,
                    auth,
                },
                None,
            )
            .await
            .map_err(|e| e.to_string())?;
            ver.record(&target, *size, sha);
        }
        if is_keep {
            let _ = ver.installed(&target);
        }
        stats.fetched += 1;
    }
    Ok(stats)
}

/// Check voice directory metadata, weights, emotion clips, and V1 tag coverage.
pub fn check_voice(dir: &Path) -> Result<String, String> {
    let char_raw = fs::read_to_string(dir.join("character.json"))
        .map_err(|_| "character.json missing".to_string())?;
    let meta: serde_json::Value = serde_json::from_str(char_raw.trim_start_matches('\u{feff}'))
        .map_err(|_| "character.json invalid JSON".to_string())?;
    let cid = meta
        .get("character_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dir.file_name().and_then(|n| n.to_str()).unwrap_or(VOICE_ID));
    for (key, default_name) in [
        ("llm_model", format!("{cid}.ckpt")),
        ("vocoder_model", format!("{cid}.pth")),
    ] {
        let weight = meta
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&default_name);
        if !dir.join(weight).is_file() {
            return Err(format!("{weight} missing"));
        }
    }

    let emo_raw = fs::read_to_string(dir.join("references").join("emotions.json"))
        .map_err(|_| "references/emotions.json missing".to_string())?;
    let table: BTreeMap<String, serde_json::Value> =
        serde_json::from_str(emo_raw.trim_start_matches('\u{feff}'))
            .map_err(|_| "references/emotions.json invalid JSON".to_string())?;
    let mut tag_count = 0usize;
    let mut with_clip = BTreeSet::new();
    for (k, v) in table {
        if k.starts_with('_') {
            continue;
        }
        if let Some(obj) = v.as_object() {
            tag_count += 1;
            if let Some(audio) = obj.get("audio").and_then(|a| a.as_str())
                && dir.join("references").join(audio).is_file()
            {
                with_clip.insert(k.trim().to_ascii_lowercase());
            }
        }
    }
    if with_clip.is_empty() {
        return Err("no reference clips".into());
    }
    let missing = V1_IDS.iter().filter(|&&id| !with_clip.contains(id)).count();
    Ok(format!(
        "{}/{} emotion tags with a clip ({} V1 tags mapped)",
        with_clip.len(),
        tag_count,
        V1_IDS.len().saturating_sub(missing)
    ))
}

/// Check a Live2D model directory has its `.model3.json` and referenced assets.
pub fn check_avatar(dir: &Path) -> Result<String, String> {
    if !dir.is_dir() {
        return Err("directory missing".into());
    }
    let mut models: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".model3.json"))
        })
        .collect();
    models.sort();
    let Some(model_path) = models.first() else {
        return Err("no .model3.json".into());
    };
    let raw = fs::read_to_string(model_path)
        .map_err(|e| format!("{} cannot be read: {e}", model_path.display()))?;
    let doc: serde_json::Value = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("{} invalid JSON: {e}", model_path.display()))?;
    let Some(refs) = doc.get("FileReferences").and_then(|v| v.as_object()) else {
        return Err("missing FileReferences".into());
    };

    let mut needed = Vec::new();
    for k in ["Moc", "Physics"] {
        if let Some(s) = refs.get(k).and_then(|v| v.as_str()) {
            needed.push(s.to_string());
        }
    }
    if let Some(tex) = refs.get("Textures").and_then(|v| v.as_array()) {
        for item in tex {
            if let Some(s) = item.as_str() {
                needed.push(s.to_string());
            }
        }
    }
    if let Some(exps) = refs.get("Expressions").and_then(|v| v.as_array()) {
        for item in exps {
            if let Some(s) = item.get("File").and_then(|v| v.as_str()) {
                needed.push(s.to_string());
            }
        }
    }
    if let Some(motions) = refs.get("Motions").and_then(|v| v.as_object()) {
        for group in motions.values() {
            if let Some(arr) = group.as_array() {
                for m in arr {
                    if let Some(s) = m.get("File").and_then(|v| v.as_str()) {
                        needed.push(s.to_string());
                    }
                }
            }
        }
    }

    let missing: Vec<String> = needed
        .into_iter()
        .filter(|rel| !rel.is_empty() && !dir.join(rel).is_file())
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "{} referenced file(s) missing ({})",
            missing.len(),
            missing.into_iter().take(4).collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(format!(
        "{}",
        model_path.file_name().unwrap_or_default().to_string_lossy()
    ))
}

/// Same as `check_avatar`, plus requires `"role": "agent"` in `banks.json`.
pub fn check_paper_doll(dir: &Path) -> Result<String, String> {
    let base = check_avatar(dir)?;
    let raw = fs::read_to_string(dir.join("banks.json"))
        .map_err(|_| format!("{base}; banks.json missing"))?;
    let val: serde_json::Value = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|_| format!("{base}; banks.json invalid JSON"))?;
    let role = val
        .get("config")
        .and_then(|c| c.get("role"))
        .and_then(|r| r.as_str());
    if role != Some("agent") {
        return Err(format!("{base}; banks.json missing \"role\": \"agent\""));
    }
    Ok(base)
}

pub async fn run_setup_tts(
    root: &Path,
    verify_only: bool,
    assets_only: bool,
    accept_license: bool,
    from_dir: Option<&Path>,
) -> Result<(), String> {
    if !verify_only && !accept_license {
        return Err(
            "pass --accept-voice-license to confirm MekaHime personal-use license (or --verify)"
                .into(),
        );
    }
    let manifest = load_manifest(&root.join("scripts").join("MekaHime_Amika.manifest.json"))?;
    let (voice_entries, avatar_entries) = split_assets(&manifest.files);
    let doll_entries = model_files(&manifest.paper_doll, PAPER_DOLL_PATH);

    let ledger = root
        .join("vendor")
        .join("tts-engine")
        .join("openamika-verified.json");
    let mut ver = Verified::load(ledger, !verify_only);

    let voice_dir = root
        .join("vendor")
        .join("tts-engine")
        .join("Speakers")
        .join(VOICE_ID);
    let mut bad_total = 0usize;
    if !assets_only {
        let v_stats = install_files(
            InstallRequest {
                what: "her voice",
                entries: &voice_entries,
                dest: &voice_dir,
                revision: VOICE_REV,
                verify_only,
                force: false,
                from_dir,
                keep_rel: &[],
            },
            &mut ver,
        )
        .await?;
        bad_total += v_stats.bad.len();
    }

    let avatar_dir = root.join("avatar").join("models").join(AVATAR_ID);
    let a_stats = install_files(
        InstallRequest {
            what: "her Live2D model",
            entries: &avatar_entries,
            dest: &avatar_dir,
            revision: VOICE_REV,
            verify_only,
            force: false,
            from_dir,
            keep_rel: &["banks.json"],
        },
        &mut ver,
    )
    .await?;

    let doll_dir = root.join("avatar").join("models").join(PAPER_DOLL_ID);
    let d_stats = install_files(
        InstallRequest {
            what: "the paper doll",
            entries: &doll_entries,
            dest: &doll_dir,
            revision: PAPER_DOLL_REV,
            verify_only,
            force: false,
            from_dir,
            keep_rel: &["banks.json"],
        },
        &mut ver,
    )
    .await?;

    if verify_only && (bad_total > 0 || !a_stats.bad.is_empty() || !d_stats.bad.is_empty()) {
        return Err(format!(
            "missing/mismatch: voice={}, avatar={}, paper_doll={}",
            bad_total,
            a_stats.bad.len(),
            d_stats.bad.len()
        ));
    }

    if !assets_only {
        let voice_msg = check_voice(&voice_dir)?;
        println!("[setup] voice: {voice_msg}");
    }
    let avatar_msg = check_avatar(&avatar_dir)?;
    let doll_msg = check_paper_doll(&doll_dir)?;
    println!("[setup] avatar: {avatar_msg}");
    println!("[setup] paper doll: {doll_msg}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn check_avatar_and_paper_doll_validate_model3_and_role() {
        let tmp = tempdir().unwrap();
        let doll = tmp.path().join("Host");
        fs::create_dir_all(&doll).unwrap();
        fs::write(doll.join("host.moc3"), b"moc").unwrap();
        fs::write(
            doll.join("host.model3.json"),
            r#"{"FileReferences":{"Moc":"host.moc3","Textures":[],"Expressions":[],"Motions":{}}}"#,
        )
        .unwrap();
        fs::write(doll.join("banks.json"), r#"{"config":{"role":"agent"}}"#).unwrap();
        assert!(check_paper_doll(&doll).is_ok());

        fs::write(doll.join("banks.json"), r#"{"config":{"role":"other"}}"#).unwrap();
        assert!(check_paper_doll(&doll).is_err());
    }
}
