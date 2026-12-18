//! Voice-pack speaker discovery & metadata (`Speakers/<id>/character.json` and `references/emotions.json`).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::text::{DEFAULT_TAG, language_code};

#[derive(Debug, Clone)]
pub struct Emotion {
    pub tag: String,
    pub audio: PathBuf,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Speaker {
    pub id: String,
    pub dir: PathBuf,
    pub name: String,
    pub language: String,
    pub gpt_path: PathBuf,
    pub sovits_path: PathBuf,
    pub onnx_dir: Option<PathBuf>,
    pub emotions: BTreeMap<String, Emotion>,
    pub no_clip: BTreeSet<String>,
}

impl Speaker {
    pub fn prompt_lang(&self) -> &'static str {
        language_code(Some(&self.language)).0
    }

    pub fn load(dir: &Path) -> Result<Self, String> {
        let char_file = dir.join("character.json");
        let raw = fs::read_to_string(&char_file)
            .map_err(|e| format!("failed to read {}: {e}", char_file.display()))?;
        let cleaned = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        let meta: Value = serde_json::from_str(cleaned)
            .map_err(|e| format!("invalid JSON in {}: {e}", char_file.display()))?;
        let cid = meta
            .get("character_id")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| {
                dir.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("speaker")
                    .to_string()
            });
        let gpt_name = meta
            .get("llm_model")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| format!("{cid}.ckpt"));
        let sovits_name = meta
            .get("vocoder_model")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| format!("{cid}.pth"));
        let gpt_path = dir.join(&gpt_name);
        let sovits_path = dir.join(&sovits_name);
        let onnx_candidate = dir.join("onnx");
        let onnx_dir = if onnx_candidate.is_dir() {
            Some(onnx_candidate)
        } else {
            None
        };
        if onnx_dir.is_none() && (!gpt_path.is_file() || !sovits_path.is_file()) {
            return Err(format!(
                "speaker {cid}: missing weight files ({gpt_name}, {sovits_name}) and no onnx/ export"
            ));
        }

        let mut emotions = BTreeMap::new();
        let mut no_clip = BTreeSet::new();
        let ref_dir = dir.join("references");
        let emo_file = ref_dir.join("emotions.json");
        if emo_file.is_file()
            && let Ok(eraw) = fs::read_to_string(&emo_file)
        {
            let eclean = eraw.strip_prefix('\u{feff}').unwrap_or(&eraw);
            if let Ok(Value::Object(table)) = serde_json::from_str::<Value>(eclean) {
                for (tag, entry) in table {
                    if tag.starts_with('_') {
                        continue;
                    }
                    let Some(audio_rel) = entry.get("audio").and_then(Value::as_str) else {
                        continue;
                    };
                    let key = tag.trim().to_lowercase();
                    let audio = ref_dir.join(audio_rel);
                    if !audio.is_file() {
                        no_clip.insert(key);
                        continue;
                    }
                    emotions.insert(
                        key.clone(),
                        Emotion {
                            tag: key,
                            audio,
                            text: entry
                                .get("text")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        },
                    );
                }
            }
        }
        if emotions.is_empty() {
            return Err(format!(
                "speaker {cid}: no usable reference clips in {}",
                emo_file.display()
            ));
        }
        Ok(Self {
            id: cid.clone(),
            dir: dir.to_path_buf(),
            name: meta
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(&cid)
                .to_string(),
            language: meta
                .get("language")
                .and_then(Value::as_str)
                .unwrap_or("Chinese")
                .to_string(),
            gpt_path,
            sovits_path,
            onnx_dir,
            emotions,
            no_clip,
        })
    }

    pub fn resolve(&self, tag: Option<&str>) -> (&Emotion, bool) {
        let key = tag.unwrap_or("").trim().to_lowercase();
        if let Some(hit) = self.emotions.get(&key) {
            return (hit, false);
        }
        let fallback = self
            .emotions
            .get(DEFAULT_TAG)
            .or_else(|| self.emotions.values().next())
            .expect("speaker always has >= 1 emotion");
        let fell_back = !key.is_empty() && key != fallback.tag;
        (fallback, fell_back)
    }
}

pub fn discover_speakers(root: &Path) -> BTreeMap<String, Speaker> {
    let mut out = BTreeMap::new();
    let Ok(entries) = fs::read_dir(root) else {
        return out;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join("character.json").is_file())
        .collect();
    dirs.sort();
    for dir in dirs {
        if let Ok(raw) = fs::read_to_string(dir.join("character.json")) {
            let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
            if let Ok(meta) = serde_json::from_str::<Value>(trimmed)
                && meta.get("enabled") == Some(&Value::Bool(false))
            {
                continue;
            }
        }
        match Speaker::load(&dir) {
            Ok(sp) => {
                out.insert(sp.id.clone(), sp);
            }
            Err(err) => {
                eprintln!("tts: skipping speaker {}: {err}", dir.display());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn speaker_loads_and_falls_back_to_neutral1() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sp_dir = tmp.path().join("Amika");
        fs::create_dir_all(sp_dir.join("references")).expect("mkdir");
        fs::create_dir_all(sp_dir.join("onnx")).expect("onnx");
        fs::write(
            sp_dir.join("character.json"),
            json!({"character_id": "Amika", "name": "Amika", "language": "English"}).to_string(),
        )
        .expect("char");
        fs::write(sp_dir.join("references").join("n.wav"), b"RIFF").expect("wav");
        fs::write(
            sp_dir.join("references").join("emotions.json"),
            json!({"neutral1": {"audio": "n.wav", "text": "hello"}, "missing": {"audio": "no.wav", "text": "x"}}).to_string(),
        )
        .expect("emos");

        let found = discover_speakers(tmp.path());
        let sp = found.get("Amika").expect("found");
        let (emo, fb) = sp.resolve(Some("happy"));
        assert_eq!(emo.tag, "neutral1");
        assert!(fb);
        assert!(sp.no_clip.contains("missing"));
    }
}
