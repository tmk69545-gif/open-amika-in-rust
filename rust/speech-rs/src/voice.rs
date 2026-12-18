//! Emotion prefixing, post-sentence pauses (`tts_pause.py`), SFX extraction &
//! resolution (`tts_sfx.py`), V2->V1 voice adapter (`voice_adapter.py`), word
//! replacement (`word_replace.json`), and continuation carry (`stt_carry.py`).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use openamika_po_contract::emotion::{ANY_SFX_LIKE_RE, REGISTERS, SFX_NAMES, canonical_sfx};
use openamika_scripts::assets::{V1_IDS, VOICE_ID};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tempfile::NamedTempFile;
use unicode_normalization::UnicodeNormalization;

pub const DEFAULT_PAUSE_S: f64 = 0.2;
pub const SFX_DELTA_PREFIX: &str = "\x00SFX:";
pub const DEFAULT_VOICE: &str = VOICE_ID;
pub const DEFAULT_ADAPTER_ENABLED: bool = true;

pub fn pause_after(emotion_key: Option<&str>, lang: &str) -> f64 {
    let key = emotion_key.unwrap_or("").trim();
    if key.is_empty() {
        return DEFAULT_PAUSE_S;
    }
    let _ = lang.to_ascii_uppercase();
    // All 69 discrete emotions in `tts_pause.PAUSE_TABLE` currently specify (0.2, 0.2, 0.2).
    DEFAULT_PAUSE_S
}

pub fn prefix_emotion(emotion_key: Option<&str>, text: &str) -> String {
    match emotion_key.map(str::trim).filter(|s| !s.is_empty()) {
        Some(k) => format!("【{k}】{text}"),
        None => text.to_string(),
    }
}

/// Clean text handed to TTS: strip zero-width/control characters, normalize
/// Unicode width compatibility quirks lightly, and collapse ASCII whitespace.
pub fn voice_text(raw: &str) -> String {
    let normalized: String = raw.nfc().filter(|&c| !c.is_control() || c == ' ').collect();
    normalized.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------- SFX library & scanner (`tts_sfx.py`) ---------------- //

const SFX_ALIASES: &[(&str, &str)] = &[
    ("laugh", "笑う"),
    ("can_t_help_laughing", "思わず笑う"),
    ("soft_hmph", "小さくふん"),
    ("sigh", "ため息"),
    ("deep_breath", "深呼吸"),
    ("yawn", "あくび"),
    ("sniff", "鼻をすする"),
    ("light_cough", "軽く咳払い"),
    ("throat_clear", "咳払い"),
];

fn register_priority(reg: &str) -> &'static [&'static str] {
    match reg {
        "serious" => &["serious", "polite", "casual", "intimate", "whisper"],
        "polite" => &["polite", "serious", "casual", "intimate", "whisper"],
        "intimate" => &["intimate", "casual", "whisper", "polite", "serious"],
        "whisper" => &["whisper", "intimate", "casual", "polite", "serious"],
        _ => &["casual", "intimate", "polite", "whisper", "serious"],
    }
}

static SFX_FNAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^([A-Za-z]+)_(.+)_SFX(?:_[A-Za-z0-9]+)?\.wav$").unwrap());
static SFX_FNAME_FREE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(.+)_SFX(?:_[A-Za-z0-9]+)?\.wav$").unwrap());
static RNG_COUNTER: Mutex<u64> = Mutex::new(0);

#[derive(Debug, Clone, Default)]
pub struct SfxLibrary {
    available: BTreeMap<(String, String), Vec<String>>,
    canon: BTreeMap<String, String>,
    files: Vec<String>,
}

impl SfxLibrary {
    pub fn scan_dir(sfx_dir: &Path) -> Self {
        let mut available: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
        let mut canon: BTreeMap<String, String> = BTreeMap::new();
        let mut files = Vec::new();
        let Ok(rd) = fs::read_dir(sfx_dir) else {
            return Self::default();
        };
        let mut paths: Vec<PathBuf> = rd
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
            })
            .collect();
        paths.sort();

        for path in paths {
            let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let (reg, name) = if let Some(caps) = SFX_FNAME_RE.captures(fname)
                && REGISTERS.contains(&caps[1].to_ascii_lowercase().as_str())
            {
                (caps[1].to_ascii_lowercase(), caps[2].to_string())
            } else if let Some(caps) = SFX_FNAME_FREE_RE.captures(fname) {
                ("*".to_string(), caps[1].to_string())
            } else {
                continue;
            };
            let key = name.to_ascii_lowercase();
            available
                .entry((reg, key.clone()))
                .or_default()
                .push(fname.to_string());
            canon.entry(key).or_insert(name);
            files.push(fname.to_string());
        }
        Self {
            available,
            canon,
            files,
        }
    }

    pub fn list_files(&self) -> &[String] {
        &self.files
    }

    pub fn resolve_sfx(&self, name: Option<&str>, emotion_key: Option<&str>) -> Option<String> {
        let canon_name = canonical_sfx(name)?;
        let mut key = canon_name.to_ascii_lowercase();
        if !self.canon.contains_key(&key) {
            if let Some((_, ja)) = SFX_ALIASES.iter().find(|(en, _)| *en == key) {
                let ja_l = ja.to_ascii_lowercase();
                if self.canon.contains_key(&ja_l) {
                    key = ja_l;
                } else {
                    return None;
                }
            } else {
                return None;
            }
        }
        let register = emotion_key
            .and_then(|e| e.split('_').next())
            .map(str::to_ascii_lowercase)
            .filter(|r| REGISTERS.contains(&r.as_str()))
            .unwrap_or_else(|| "casual".to_string());

        for reg in register_priority(&register) {
            if let Some(variants) = self.available.get(&((*reg).to_string(), key.clone()))
                && !variants.is_empty()
            {
                return Some(pick_variant(variants));
            }
        }
        self.available
            .get(&("*".to_string(), key))
            .filter(|v| !v.is_empty())
            .map(|v| pick_variant(v))
    }
}

fn pick_variant(variants: &[String]) -> String {
    if variants.len() == 1 {
        return variants[0].clone();
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    let idx = if let Ok(mut g) = RNG_COUNTER.lock() {
        *g = g.wrapping_add(1);
        (*g ^ nanos) as usize % variants.len()
    } else {
        0
    };
    variants[idx].clone()
}

pub fn make_sfx_delta(name: &str) -> String {
    format!("{SFX_DELTA_PREFIX}{name}")
}

pub fn parse_sfx_delta(delta: &str) -> Option<&str> {
    delta.strip_prefix(SFX_DELTA_PREFIX)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SfxEvent {
    Text(String),
    Sfx(&'static str),
}

/// Streaming scanner extracting `【SfxName】` tags from speech chunks.
#[derive(Debug, Default, Clone)]
pub struct SfxScanner {
    buf: String,
}

impl SfxScanner {
    pub fn reset(&mut self) {
        self.buf.clear();
    }

    pub fn feed(&mut self, text: &str) -> Vec<SfxEvent> {
        if text.is_empty() {
            return Vec::new();
        }
        self.buf.push_str(text);
        self.drain(false)
    }

    pub fn flush(&mut self) -> Vec<SfxEvent> {
        self.drain(true)
    }

    fn drain(&mut self, final_flush: bool) -> Vec<SfxEvent> {
        let mut out = Vec::new();
        let buf = std::mem::take(&mut self.buf);
        let mut pos = 0usize;
        let mut text_start = 0usize;

        while let Some(rel) = buf[pos..].find('【') {
            let i = pos + rel;
            if let Some(m) = ANY_SFX_LIKE_RE.find(&buf[i..])
                && m.start() == 0
            {
                if i > text_start {
                    out.push(SfxEvent::Text(buf[text_start..i].to_string()));
                }
                let full_end = i + m.end();
                let inner = ANY_SFX_LIKE_RE
                    .captures(&buf[i..full_end])
                    .and_then(|c| c.get(1).map(|g| g.as_str()));
                if let Some(canon) = canonical_sfx(inner) {
                    out.push(SfxEvent::Sfx(canon));
                } else {
                    out.push(SfxEvent::Text(" ".to_string()));
                }
                pos = full_end;
                text_start = full_end;
                continue;
            }
            if !final_flush && !buf[i..].contains('】') {
                let with_close = format!("{}】", &buf[i..]);
                let with_char_close = format!("{}x】", &buf[i..]);
                if ANY_SFX_LIKE_RE.is_match(&with_close)
                    || ANY_SFX_LIKE_RE.is_match(&with_char_close)
                {
                    if i > text_start {
                        out.push(SfxEvent::Text(buf[text_start..i].to_string()));
                    }
                    self.buf = buf[i..].to_string();
                    return out;
                }
            }
            pos = i + '【'.len_utf8();
        }
        if text_start < buf.len() {
            out.push(SfxEvent::Text(buf[text_start..].to_string()));
        }
        out
    }
}

// ---------------- Voice Adapter (`voice_adapter.py`) ---------------- //

pub const DEFAULT_VOICE_PAIRS: [(&str, &str); 69] = [
    ("polite_neutral", "neutral1"),
    ("polite_smile", "happy1"),
    ("polite_happy", "happy1"),
    ("polite_caring", "caring1"),
    ("polite_sad", "sad1"),
    ("polite_worried", "worried1"),
    ("polite_cold", "cold1"),
    ("polite_angry", "annoyed1"),
    ("polite_embarrassed", "embarrassed1"),
    ("polite_surprise", "surprise1"),
    ("polite_fear", "fear1"),
    ("casual_neutral", "neutral1"),
    ("casual_smile", "happy1"),
    ("casual_happy", "happy2"),
    ("casual_very_happy", "happy3"),
    ("casual_laughing", "playful3"),
    ("casual_playful", "playful2"),
    ("casual_caring", "caring2"),
    ("casual_relieved", "relieved1"),
    ("casual_shy", "shy2"),
    ("casual_sad", "sad2"),
    ("casual_worried", "worried1"),
    ("casual_frustrated", "frustrated1"),
    ("casual_angry", "angry2"),
    ("casual_jealous", "jealous2"),
    ("casual_embarrassed", "embarrassed1"),
    ("casual_surprise", "surprise1"),
    ("casual_fear", "fear2"),
    ("casual_tired", "tired1"),
    ("casual_mumbling", "mumbling1"),
    ("serious_neutral", "firm1"),
    ("serious_protective", "protective1"),
    ("serious_cold", "cold3"),
    ("serious_worried", "worried2"),
    ("serious_anxious", "anxiety1"),
    ("serious_disappointed", "disappointed1"),
    ("serious_sad", "sad2"),
    ("serious_angry", "angry3"),
    ("serious_very_angry", "angry4"),
    ("serious_fear", "fear3"),
    ("serious_surprise", "surprise2"),
    ("intimate_neutral", "neutral1"),
    ("intimate_smile", "happy1"),
    ("intimate_happy", "happy2"),
    ("intimate_very_happy", "happy3"),
    ("intimate_caring", "caring3"),
    ("intimate_very_caring", "caring3"),
    ("intimate_playful", "playful1"),
    ("intimate_shy", "shy2"),
    ("intimate_very_shy", "shy3"),
    ("intimate_relieved", "relieved2"),
    ("intimate_sad", "sad2"),
    ("intimate_very_sad", "sad3"),
    ("intimate_tearful", "sad3"),
    ("intimate_worried", "worried1"),
    ("intimate_jealous", "jealous1"),
    ("intimate_tired", "tired2"),
    ("intimate_sleepy", "sleepy1"),
    ("intimate_mumbling", "mumbling1"),
    ("whisper_neutral", "whisper1"),
    ("whisper_smile", "whisper2"),
    ("whisper_happy", "happy1"),
    ("whisper_caring", "caring1"),
    ("whisper_relieved", "relieved2"),
    ("whisper_shy", "shy1"),
    ("whisper_sad", "sad1"),
    ("whisper_tearful", "sad1"),
    ("whisper_worried", "worried1"),
    ("whisper_sleepy", "sleepy1"),
];

pub fn default_voice_map() -> BTreeMap<String, String> {
    DEFAULT_VOICE_PAIRS
        .iter()
        .map(|&(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

pub fn merge_voice_map(partial: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut full = default_voice_map();
    let v2_set: BTreeSet<&str> = DEFAULT_VOICE_PAIRS.iter().map(|(k, _)| *k).collect();
    let v1_set: BTreeSet<&str> = V1_IDS.iter().copied().collect();
    for (k, v) in partial {
        if v2_set.contains(k.as_str()) && v1_set.contains(v.as_str()) {
            full.insert(k.clone(), v.clone());
        }
    }
    full
}

static LEAD_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^\s*【([^】]+)】(.*)$").unwrap());

pub fn remap_leading_tag(text: &str, full_map: &BTreeMap<String, String>) -> String {
    if text.is_empty() {
        return String::new();
    }
    let Some(caps) = LEAD_TAG_RE.captures(text) else {
        return format!("【neutral1】{text}");
    };
    let key = caps[1].trim();
    let v1 = if V1_IDS.contains(&key) {
        key
    } else if let Some(mapped) = full_map.get(key) {
        mapped.as_str()
    } else if let Some((_, def)) = DEFAULT_VOICE_PAIRS.iter().find(|(k, _)| *k == key) {
        *def
    } else {
        "neutral1"
    };
    format!("【{v1}】{}", &caps[2])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceAdapterState {
    pub enabled: bool,
    pub voice: String,
    pub map: BTreeMap<String, String>,
}

impl Default for VoiceAdapterState {
    fn default() -> Self {
        Self {
            enabled: DEFAULT_ADAPTER_ENABLED,
            voice: DEFAULT_VOICE.to_string(),
            map: default_voice_map(),
        }
    }
}

pub struct VoiceAdapterStore {
    pub path: PathBuf,
    last_sig: Mutex<Option<(SystemTime, u64)>>,
    cached: Mutex<VoiceAdapterState>,
}

impl VoiceAdapterStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            last_sig: Mutex::new(None),
            cached: Mutex::new(VoiceAdapterState::default()),
        }
    }

    pub fn live_state(&self) -> VoiceAdapterState {
        let Ok(meta) = fs::metadata(&self.path) else {
            if let Ok(mut sig) = self.last_sig.lock() {
                *sig = None;
            }
            let def = VoiceAdapterState::default();
            if let Ok(mut c) = self.cached.lock() {
                *c = def.clone();
            }
            return def;
        };
        let sig_now = (meta.modified().unwrap_or(UNIX_EPOCH), meta.len());
        if let Ok(sig) = self.last_sig.lock()
            && *sig == Some(sig_now)
            && let Ok(c) = self.cached.lock()
        {
            return c.clone();
        }
        if let Ok(raw) = fs::read_to_string(&self.path)
            && let Ok(val) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}'))
        {
            let enabled = val
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(DEFAULT_ADAPTER_ENABLED);
            let voice = val
                .get("voice")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_VOICE)
                .to_string();
            let partial: BTreeMap<String, String> = val
                .get("map")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let state = VoiceAdapterState {
                enabled,
                voice,
                map: merge_voice_map(&partial),
            };
            if let Ok(mut sig) = self.last_sig.lock() {
                *sig = Some(sig_now);
            }
            if let Ok(mut c) = self.cached.lock() {
                *c = state.clone();
            }
            return state;
        }
        self.cached.lock().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn save_state(
        &self,
        enabled: bool,
        voice: Option<&str>,
        partial: Option<&BTreeMap<String, String>>,
    ) -> Result<VoiceAdapterState, String> {
        let picked_voice = voice
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_VOICE)
            .to_string();
        let v2_set: BTreeSet<&str> = DEFAULT_VOICE_PAIRS.iter().map(|(k, _)| *k).collect();
        let v1_set: BTreeSet<&str> = V1_IDS.iter().copied().collect();
        let mut clean_partial = BTreeMap::new();
        if let Some(m) = partial {
            for (k, v) in m {
                if v2_set.contains(k.as_str()) && v1_set.contains(v.as_str()) {
                    clean_partial.insert(k.clone(), v.clone());
                }
            }
        }
        let doc = json!({
            "enabled": enabled,
            "voice": picked_voice,
            "map": clean_partial,
        });
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = NamedTempFile::new_in(self.path.parent().unwrap_or_else(|| Path::new(".")))
            .map_err(|e| e.to_string())?;
        fs::write(
            tmp.path(),
            serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        tmp.persist(&self.path).map_err(|e| e.error.to_string())?;
        Ok(self.live_state())
    }

    pub fn reset_state(&self) {
        let _ = fs::remove_file(&self.path);
        if let Ok(mut sig) = self.last_sig.lock() {
            *sig = None;
        }
        if let Ok(mut c) = self.cached.lock() {
            *c = VoiceAdapterState::default();
        }
    }
}

// ---------------- WordMap (`word_replace.json`) ---------------- //

#[derive(Clone)]
struct CompiledRule {
    pat: fancy_regex::Regex,
    to: String,
}

#[derive(Default)]
struct WordMapCache {
    mtime: Option<SystemTime>,
    stt: Vec<CompiledRule>,
    tts: Vec<CompiledRule>,
}

pub struct WordMapStore {
    pub path: PathBuf,
    inner: Mutex<WordMapCache>,
}

impl WordMapStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            inner: Mutex::new(WordMapCache::default()),
        }
    }

    pub fn invalidate(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.mtime = None;
        }
    }

    pub fn apply(&self, text: &str, kind: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        let Ok(mut g) = self.inner.lock() else {
            return text.to_string();
        };
        let mt = fs::metadata(&self.path)
            .ok()
            .and_then(|m| m.modified().ok());
        if mt != g.mtime {
            match mt.and_then(|_| fs::read_to_string(&self.path).ok()) {
                Some(raw) if !raw.is_empty() => {
                    if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                        g.stt = compile_word_rules(val.get("stt_to_llm"));
                        g.tts = compile_word_rules(val.get("llm_to_tts"));
                    }
                }
                _ => {
                    g.stt.clear();
                    g.tts.clear();
                }
            }
            g.mtime = mt;
        }
        let rules = if kind == "stt" { &g.stt } else { &g.tts };
        let mut out = text.to_string();
        for rule in rules {
            out = rule.pat.replace_all(&out, rule.to.as_str()).into_owned();
        }
        out
    }

    pub fn read_doc(&self) -> Value {
        let mut val = fs::read_to_string(&self.path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or_else(|| json!({}));
        if !val.is_object() {
            val = json!({});
        }
        if let Some(obj) = val.as_object_mut() {
            for key in ["stt_to_llm", "llm_to_tts"] {
                if !obj.get(key).is_some_and(Value::is_array) {
                    obj.insert(key.into(), json!([]));
                }
            }
        }
        val
    }

    pub fn name_pronunciation_get(&self) -> (String, String) {
        let doc = self.read_doc();
        for row in doc["llm_to_tts"].as_array().into_iter().flatten() {
            if row.get("role").and_then(Value::as_str) == Some("user_name") {
                return (
                    row.get("from").and_then(Value::as_str).unwrap_or("").into(),
                    row.get("to").and_then(Value::as_str).unwrap_or("").into(),
                );
            }
        }
        (String::new(), String::new())
    }

    pub fn name_pronunciation_set(
        &self,
        name: &str,
        say_as: &str,
    ) -> Result<(String, String), String> {
        let mut doc = self.read_doc();
        let keep = !say_as.is_empty() && !say_as.eq_ignore_ascii_case(name);
        let mut rows: Vec<Value> = doc["llm_to_tts"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.get("role").and_then(Value::as_str) != Some("user_name"))
            .collect();
        if keep {
            rows.insert(
                0,
                json!({"from": name, "to": say_as, "ci": true, "role": "user_name"}),
            );
        }
        doc["llm_to_tts"] = Value::Array(rows);
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = NamedTempFile::new_in(self.path.parent().unwrap_or_else(|| Path::new(".")))
            .map_err(|e| e.to_string())?;
        let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())? + "\n";
        fs::write(tmp.path(), text).map_err(|e| e.to_string())?;
        tmp.persist(&self.path).map_err(|e| e.error.to_string())?;
        self.invalidate();
        Ok((
            name.to_string(),
            if keep {
                say_as.to_string()
            } else {
                String::new()
            },
        ))
    }
}

fn compile_word_rules(arr: Option<&Value>) -> Vec<CompiledRule> {
    let mut tmp: Vec<(usize, CompiledRule)> = Vec::new();
    for item in arr.and_then(Value::as_array).into_iter().flatten() {
        let Some(frm) = item.get("from").and_then(Value::as_str) else {
            continue;
        };
        if frm.is_empty() {
            continue;
        }
        let to = item
            .get("to")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ci = item.get("ci").and_then(Value::as_bool).unwrap_or(false);
        let first_ascii_alnum = frm
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let last_ascii_alnum = frm
            .chars()
            .last()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let left = if first_ascii_alnum {
            "(?<![A-Za-z0-9_])"
        } else {
            ""
        };
        let right = if last_ascii_alnum {
            "(?![A-Za-z0-9_])"
        } else {
            ""
        };
        let esc = regex::escape(frm);
        let pattern = if ci {
            format!("(?i){left}{esc}{right}")
        } else {
            format!("{left}{esc}{right}")
        };
        if let Ok(pat) = fancy_regex::Regex::new(&pattern) {
            tmp.push((frm.len(), CompiledRule { pat, to }));
        }
    }
    tmp.sort_by_key(|a| std::cmp::Reverse(a.0));
    tmp.into_iter().map(|(_, r)| r).collect()
}

// Keep unused-import-free `RegexBuilder` & `SFX_NAMES` references if exported later.
pub fn sfx_names() -> &'static [&'static str; 9] {
    &SFX_NAMES
}

pub fn ci_regex(pat: &str) -> Result<Regex, regex::Error> {
    RegexBuilder::new(pat).case_insensitive(true).build()
}

// ---------------- STT carry (`stt_carry.py`) ---------------- //

pub const CARRY_MAX_CHARS: usize = 4000;

pub fn with_carry(carry: &str, text: &str) -> String {
    let left = carry.trim();
    let right = text.trim();
    if left.is_empty() {
        return right.to_string();
    }
    if right.is_empty() {
        return left.to_string();
    }
    format!("{left} {right}")
}

pub fn note_force_commit(carry: &str, committed: &str, durable: bool) -> String {
    if durable {
        return carry.to_string();
    }
    let clean = committed.trim();
    if clean.is_empty() {
        return carry.to_string();
    }
    let combined = with_carry(carry, clean);
    let chars: Vec<char> = combined.chars().collect();
    if chars.len() <= CARRY_MAX_CHARS {
        combined
    } else {
        chars[chars.len() - CARRY_MAX_CHARS..].iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn voice_adapter_remap_and_sfx_scanner() {
        let map = default_voice_map();
        assert_eq!(map.len(), 69);
        assert_eq!(
            remap_leading_tag("【casual_happy】你好", &map),
            "【happy2】你好"
        );
        assert_eq!(remap_leading_tag("no tag", &map), "【neutral1】no tag");
        assert_eq!(remap_leading_tag("【happy1】ok", &map), "【happy1】ok");

        let mut sc = SfxScanner::default();
        let mut events = sc.feed("哈哈【Can_t_help_");
        events.extend(sc.feed("laughing】好【unknown】嗯"));
        events.extend(sc.flush());
        assert_eq!(
            events,
            vec![
                SfxEvent::Text("哈哈".into()),
                SfxEvent::Sfx("Can_t_help_laughing"),
                SfxEvent::Text("好".into()),
                SfxEvent::Text(" ".into()),
                SfxEvent::Text("嗯".into()),
            ]
        );
    }

    #[test]
    fn wordmap_boundary_and_name_save() {
        let tmp = tempdir().unwrap();
        let store = WordMapStore::new(tmp.path().join("word_replace.json"));
        store.name_pronunciation_set("Amika", "Ameeka").unwrap();
        assert_eq!(
            store.apply("Amika met another amika_bot", "tts"),
            "Ameeka met another amika_bot"
        );
    }
}
