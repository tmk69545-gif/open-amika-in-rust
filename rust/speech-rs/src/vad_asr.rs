//! Pure-Rust low-memory VAD (`AdaptiveEnergyVad`), pluggable ASR backend,
//! WAV 16 kHz mono decoder (`/api/v1/asr`), trivial utterance filter, and
//! CJK/Japanese/English language detector.

#![forbid(unsafe_code)]

use std::future::Future;
use std::io::Cursor;
use std::pin::Pin;
use std::time::Instant;

use axum::extract::{Multipart, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use regex::Regex;
use reqwest::Client;
use serde_json::{Value, json};
use std::sync::LazyLock;

use crate::server::AppState;

pub const TARGET_FS: u32 = 16_000;
pub const FRAME_SAMPLES: usize = 512;

pub trait VadDetector: Send + Sync {
    fn reset(&mut self);
    /// Return speech probability `[0.0, 1.0]` for one 512-sample 16 kHz mono frame.
    fn speech_prob(&mut self, frame: &[f32]) -> f32;
}

/// Zero-dependency low-memory CPU voice activity detector combining frame RMS
/// energy above adaptive noise floor with voice-band zero-crossing rate.
#[derive(Debug, Clone)]
pub struct AdaptiveEnergyVad {
    noise_rms: f32,
    smooth_prob: f32,
}

impl Default for AdaptiveEnergyVad {
    fn default() -> Self {
        Self::new()
    }
}

impl AdaptiveEnergyVad {
    pub fn new() -> Self {
        Self {
            noise_rms: 0.005,
            smooth_prob: 0.0,
        }
    }
}

impl VadDetector for AdaptiveEnergyVad {
    fn reset(&mut self) {
        self.noise_rms = 0.005;
        self.smooth_prob = 0.0;
    }

    fn speech_prob(&mut self, frame: &[f32]) -> f32 {
        if frame.is_empty() {
            return 0.0;
        }
        let sum_sq: f32 = frame.iter().map(|&s| s * s).sum();
        let rms = (sum_sq / frame.len() as f32).sqrt();
        let peak = frame.iter().fold(0.0f32, |m, &s| m.max(s.abs()));

        let mut zcr = 0usize;
        for pair in frame.windows(2) {
            if (pair[0] >= 0.0) != (pair[1] >= 0.0) {
                zcr += 1;
            }
        }
        let zcr_ratio = zcr as f32 / frame.len() as f32;
        let ratio = rms / self.noise_rms.max(0.003);
        let raw_score = if rms < 0.008 || peak < 0.026 || !(0.008..=0.48).contains(&zcr_ratio) {
            0.04
        } else {
            ((ratio - 1.8) / 1.8).clamp(0.0, 1.0)
        };
        if raw_score < 0.55 || rms < self.noise_rms * 2.2 {
            self.noise_rms = (self.noise_rms * 0.94 + rms * 0.06).clamp(0.0025, 0.05);
        }
        self.smooth_prob = self.smooth_prob * 0.35 + raw_score * 0.65;
        self.smooth_prob
    }
}

pub type AsrFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(String, String), String>> + Send + 'a>>;

pub trait AsrBackend: Send + Sync {
    fn transcribe<'a>(&'a self, audio_16k: &'a [f32], lang: &'a str) -> AsrFuture<'a>;
    fn status_label(&self) -> (&'static str, &'static str) {
        ("idle", "cpu")
    }
}

/// Optional HTTP ASR client forwarding 16 kHz WAV audio to an external local ASR
/// engine (`sherpa-onnx`, `whisper.cpp`, etc.) when configured.
pub struct HttpAsrBackend {
    pub endpoint_url: String,
    client: Client,
}

const COMPAT_ALWAYS_DROP_PHRASES: &[&str] = &[
    "",
    "a mika",
    "thanks for watching",
    "subtitles by the amara org community",
    "subtitles by the amara.org community",
    "mbc",
];

const COMPAT_QUIET_HALLUCINATIONS: &[&str] = &[
    "thank you",
    "thank you very much",
    "thank you so much",
    "thanks",
    "you",
    "bye",
    "bye bye",
    "goodbye",
    "amika",
    "mika",
    "ok",
    "okay",
    "oh",
    "hm",
    "hmm",
    "uh",
    "um",
    "ah",
    "so",
    "yeah",
    "music",
];

fn sample_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = samples.iter().map(|&s| s * s).sum();
    (sum_sq / samples.len() as f32).sqrt()
}

fn sample_peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |m, &s| m.max(s.abs()))
}

fn normalize_transcript_phrase(s: &str) -> String {
    let trimmed = s
        .trim()
        .trim_matches(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '.' | ',' | '!' | '?' | '。' | '，' | '！' | '？' | '…' | '"' | '\'' | '-'
                )
        })
        .to_ascii_lowercase();
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn filter_compat_asr_text(raw_text: &str, rms: f32, peak: f32) -> String {
    let cleaned = strip_sensevoice_tags(raw_text.trim());
    let lower = cleaned.to_ascii_lowercase();
    if cleaned.contains('♪')
        || lower.contains("[music]")
        || lower.contains("(music)")
        || lower.contains("[applause]")
        || lower.contains("[blank_audio]")
    {
        return String::new();
    }
    let norm = normalize_transcript_phrase(&cleaned);
    if norm.starts_with("subtitles by ") || COMPAT_ALWAYS_DROP_PHRASES.iter().any(|&p| norm == p) {
        return String::new();
    }
    if rms < 0.040 && peak < 0.16 && COMPAT_QUIET_HALLUCINATIONS.iter().any(|&p| norm == p) {
        return String::new();
    }
    cleaned
}

/// Pure-Rust OpenAI-compatible / Groq Whisper ASR backend (`whisper-large-v3-turbo`).
pub struct OpenAiCompatAsrBackend {
    pub endpoint_url: String,
    pub model: String,
    api_key: String,
    client: Client,
}

impl OpenAiCompatAsrBackend {
    pub fn new(base_url: &str, api_key: &str, model: Option<&str>) -> Result<Self, String> {
        let key = api_key.trim();
        if key.is_empty() {
            return Err("empty API key for OpenAI-compatible ASR".into());
        }
        let base = base_url.trim().trim_end_matches('/');
        if base.is_empty() {
            return Err("empty base_url for OpenAI-compatible ASR".into());
        }
        let endpoint_url = if base.ends_with("/audio/transcriptions") {
            base.to_string()
        } else {
            format!("{base}/audio/transcriptions")
        };
        let model = model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .unwrap_or("whisper-large-v3-turbo")
            .to_string();
        let client = openamika_po_contract::http::client_builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            endpoint_url,
            model,
            api_key: key.to_string(),
            client,
        })
    }
}

fn compat_asr_models(primary: &str, endpoint_url: &str) -> Vec<String> {
    let mut models = vec![primary.to_string()];
    if endpoint_url.to_ascii_lowercase().contains("api.groq.com") {
        let alt = if primary == "whisper-large-v3-turbo" {
            "whisper-large-v3"
        } else {
            "whisper-large-v3-turbo"
        };
        if alt != primary {
            models.push(alt.to_string());
        }
    }
    models
}

impl AsrBackend for OpenAiCompatAsrBackend {
    fn status_label(&self) -> (&'static str, &'static str) {
        ("cloud", "Groq whisper-large-v3-turbo · pure Rust")
    }

    fn transcribe<'a>(&'a self, audio_16k: &'a [f32], lang: &'a str) -> AsrFuture<'a> {
        Box::pin(async move {
            let rms = sample_rms(audio_16k);
            let peak = sample_peak(audio_16k);
            if audio_16k.len() < (TARGET_FS as usize / 4) || rms < 0.005 || peak < 0.018 {
                return Ok((String::new(), String::new()));
            }
            let wav = encode_pcm16_wav(audio_16k, TARGET_FS)?;
            let norm_lang = lang.trim().to_ascii_lowercase();
            let models = compat_asr_models(&self.model, &self.endpoint_url);
            let mut last_err = String::from("compat asr failed");
            for (idx, model_name) in models.iter().enumerate() {
                let part = reqwest::multipart::Part::bytes(wav.clone())
                    .file_name("audio.wav")
                    .mime_str("audio/wav")
                    .map_err(|e| e.to_string())?;
                let mut form = reqwest::multipart::Form::new()
                    .part("file", part)
                    .text("model", model_name.clone())
                    .text("response_format", "json")
                    .text("temperature", "0");
                if !matches!(norm_lang.as_str(), "" | "auto" | "mixed") {
                    form = form.text("language", norm_lang.clone());
                }
                let resp = self
                    .client
                    .post(&self.endpoint_url)
                    .bearer_auth(&self.api_key)
                    .multipart(form)
                    .send()
                    .await
                    .map_err(|e| format!("compat asr request: {e}"))?;
                if resp.status().is_success() {
                    let val: Value = resp.json().await.map_err(|e| e.to_string())?;
                    let text = val.get("text").and_then(Value::as_str).unwrap_or("");
                    let cleaned = filter_compat_asr_text(text, rms, peak);
                    return Ok((cleaned.clone(), cleaned));
                }
                let status = resp.status();
                let snippet = resp.text().await.unwrap_or_default();
                let short: String = snippet.chars().take(180).collect();
                last_err = format!("compat asr HTTP {status}: {short}");
                if status.as_u16() == 429 && idx + 1 < models.len() {
                    eprintln!(
                        "[speech] {model_name} hit HTTP 429; failing over to {}",
                        models[idx + 1]
                    );
                    continue;
                }
                return Err(last_err);
            }
            Err(last_err)
        })
    }
}

impl HttpAsrBackend {
    pub fn new(endpoint_url: impl Into<String>) -> Result<Self, String> {
        let client = openamika_po_contract::http::client_builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            endpoint_url: endpoint_url.into(),
            client,
        })
    }
}

impl AsrBackend for HttpAsrBackend {
    fn status_label(&self) -> (&'static str, &'static str) {
        ("http", "External ASR server")
    }

    fn transcribe<'a>(&'a self, audio_16k: &'a [f32], lang: &'a str) -> AsrFuture<'a> {
        Box::pin(async move {
            let wav = encode_pcm16_wav(audio_16k, TARGET_FS)?;
            let part = reqwest::multipart::Part::bytes(wav)
                .file_name("audio.wav")
                .mime_str("audio/wav")
                .map_err(|e| e.to_string())?;
            let form = reqwest::multipart::Form::new()
                .text("lang", lang.to_string())
                .part("files", part);
            let resp = self
                .client
                .post(&self.endpoint_url)
                .multipart(form)
                .send()
                .await
                .map_err(|e| format!("asr request: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("asr HTTP {}", resp.status()));
            }
            let val: Value = resp.json().await.map_err(|e| e.to_string())?;
            let first = val["result"].get(0);
            let raw = first
                .and_then(|v| v.get("raw_text").or_else(|| v.get("text")))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let clean_raw = first
                .and_then(|v| v.get("clean_text").or_else(|| v.get("text")))
                .and_then(Value::as_str)
                .unwrap_or(&raw);
            let clean = strip_sensevoice_tags(clean_raw);
            Ok((clean, raw))
        })
    }
}

/// Safe empty ASR backend for text-only / offline mode.
#[derive(Default)]
pub struct IdleAsrBackend;

impl AsrBackend for IdleAsrBackend {
    fn transcribe<'a>(&'a self, _audio_16k: &'a [f32], _lang: &'a str) -> AsrFuture<'a> {
        Box::pin(async { Ok((String::new(), String::new())) })
    }
}

static TRIVIAL_WORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z']+").unwrap());
static SENSEVOICE_TAG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<\|[^|]+\|>").unwrap());
static LEAD_EMO_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*【[^】]*】\s*").unwrap());

pub fn strip_sensevoice_tags(raw: &str) -> String {
    SENSEVOICE_TAG_RE.replace_all(raw, "").trim().to_string()
}

pub fn is_trivial_utterance(text: &str) -> bool {
    if text.is_empty() {
        return true;
    }
    let meaningful: Vec<char> = text.chars().filter(|c| c.is_alphanumeric()).collect();
    if meaningful.is_empty() {
        return true;
    }
    let cjk = meaningful
        .iter()
        .filter(|&&c| ('\u{4e00}'..='\u{9fff}').contains(&c))
        .count();
    let kana = meaningful.iter().filter(|&&c| is_kana(c)).count();
    let dev = meaningful.iter().filter(|&&c| is_devanagari(c)).count();
    let other = meaningful.len() - cjk - kana - dev;

    if dev > 0 && cjk == 0 && kana == 0 {
        let words = text.split_whitespace().count();
        return words <= 1 && dev <= 2;
    }
    if other > 0 && cjk == 0 && kana == 0 {
        let words: Vec<&str> = TRIVIAL_WORD_RE
            .find_iter(text)
            .map(|m| m.as_str())
            .collect();
        let letters_in_first = words
            .first()
            .map(|w| w.chars().filter(|&c| c != '\'').count())
            .unwrap_or(0);
        return words.len() == 1 && letters_in_first <= 4;
    }
    if other > 0 {
        return false;
    }
    if kana == 0 {
        return cjk <= 1;
    }
    if cjk == 0 {
        return kana <= 3;
    }
    (cjk + kana) <= 3
}

pub fn is_devanagari(c: char) -> bool {
    ('\u{0900}'..='\u{097f}').contains(&c)
}

pub fn contains_devanagari(text: &str) -> bool {
    text.chars().any(is_devanagari)
}

/// Lossy phonetic Devanagari -> Latin transliterator used ONLY as a safety net
/// before sending text to MekaHime_Amika (GPT-SoVITS does not pronounce Devanagari).
pub fn transliterate_devanagari_to_roman(text: &str) -> String {
    if !contains_devanagari(text) {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() * 2);
    let indep_vowel = |c: char| -> Option<&'static str> {
        match c {
            'अ' => Some("a"),
            'आ' => Some("aa"),
            'इ' => Some("i"),
            'ई' => Some("ee"),
            'उ' => Some("u"),
            'ऊ' => Some("oo"),
            'ऋ' => Some("ri"),
            'ए' => Some("e"),
            'ऐ' => Some("ai"),
            'ओ' => Some("o"),
            'औ' => Some("au"),
            'ऑ' => Some("o"),
            _ => None,
        }
    };
    let matra = |c: char| -> Option<&'static str> {
        match c {
            'ा' => Some("aa"),
            'ि' => Some("i"),
            'ी' => Some("ee"),
            'ु' => Some("u"),
            'ू' => Some("oo"),
            'ृ' => Some("ri"),
            'े' => Some("e"),
            'ै' => Some("ai"),
            'ो' => Some("o"),
            'ौ' => Some("au"),
            'ॉ' => Some("o"),
            _ => None,
        }
    };
    let consonant = |c: char| -> Option<&'static str> {
        match c {
            'क' | 'क़' => Some("k"),
            'ख' | 'ख़' => Some("kh"),
            'ग' | 'ग़' => Some("g"),
            'घ' => Some("gh"),
            'ङ' => Some("n"),
            'च' => Some("ch"),
            'छ' => Some("chh"),
            'ज' => Some("j"),
            'ज़' => Some("z"),
            'झ' => Some("jh"),
            'ञ' => Some("n"),
            'ट' => Some("t"),
            'ठ' => Some("th"),
            'ड' => Some("d"),
            'ड़' => Some("r"),
            'ढ' => Some("dh"),
            'ढ़' => Some("rh"),
            'ण' => Some("n"),
            'त' => Some("t"),
            'थ' => Some("th"),
            'द' => Some("d"),
            'ध' => Some("dh"),
            'न' => Some("n"),
            'प' => Some("p"),
            'फ' => Some("ph"),
            'फ़' => Some("f"),
            'ब' => Some("b"),
            'भ' => Some("bh"),
            'म' => Some("m"),
            'य' => Some("y"),
            'र' => Some("r"),
            'ल' => Some("l"),
            'व' => Some("v"),
            'श' | 'ष' => Some("sh"),
            'स' => Some("s"),
            'ह' => Some("h"),
            _ => None,
        }
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some(v) = indep_vowel(c) {
            out.push_str(v);
            i += 1;
            continue;
        }
        if let Some(con) = consonant(c) {
            out.push_str(con);
            let next = chars.get(i + 1).copied();
            if next == Some('्') {
                i += 2;
                continue;
            }
            if let Some(n) = next
                && let Some(mv) = matra(n)
            {
                out.push_str(mv);
                i += 2;
                continue;
            }
            let at_word_end = !matches!(next, Some(n) if is_devanagari(n));
            if !at_word_end {
                out.push('a');
            }
            i += 1;
            continue;
        }
        match c {
            'ं' | 'ँ' => out.push('n'),
            'ः' => out.push('h'),
            '।' | '॥' => out.push('.'),
            '०'..='९' => {
                let d = (c as u32 - '०' as u32) as u8;
                out.push((b'0' + d) as char);
            }
            _ if is_devanagari(c) => {}
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

pub fn detect_lang(text: &str) -> &'static str {
    let cleaned = LEAD_EMO_TAG_RE.replace(text, "");
    let mut cn = 0usize;
    let mut en = 0usize;
    let mut jp = 0usize;
    let mut hi = 0usize;
    for ch in cleaned.chars() {
        if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
            cn += 1;
        } else if ch.is_ascii_alphabetic() {
            en += 1;
        } else if is_kana(ch) {
            jp += 1;
        } else if is_devanagari(ch) {
            hi += 1;
        }
    }
    let total = cn + en + jp + hi;
    if total == 0 {
        return "CHINESE";
    }
    let r_cn = cn as f64 / total as f64;
    let r_en = en as f64 / total as f64;
    let r_jp = jp as f64 / total as f64;
    let r_hi = hi as f64 / total as f64;
    if hi > 0 && r_hi >= 0.25 {
        return "HINDI";
    }
    let (top, top_r) = if r_cn >= r_en && r_cn >= r_jp {
        ("cn", r_cn)
    } else if r_jp >= r_en {
        ("jp", r_jp)
    } else {
        ("en", r_en)
    };
    if top_r < 0.6 {
        return "MIXED";
    }
    if top == "jp" || r_jp > 0.3 {
        return "JAPANESE";
    }
    if top == "en" {
        return "ENGLISH";
    }
    "CHINESE"
}

fn is_kana(c: char) -> bool {
    ('\u{3040}'..='\u{30ff}').contains(&c)
        || ('\u{31f0}'..='\u{31ff}').contains(&c)
        || ('\u{ff66}'..='\u{ff9f}').contains(&c)
}

pub fn decode_wav_to_16k_mono(bytes: &[u8]) -> Result<Vec<f32>, String> {
    let mut reader = hound::WavReader::new(Cursor::new(bytes))
        .map_err(|e| format!("invalid WAV header: {e}"))?;
    let spec = reader.spec();
    let ch = (spec.channels as usize).max(1);
    let mono: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => {
            let samples: Vec<f32> = reader
                .samples::<f32>()
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            samples
                .chunks(ch)
                .map(|c| c.iter().sum::<f32>() / ch as f32)
                .collect()
        }
        hound::SampleFormat::Int => {
            let max_val = (1i64 << (spec.bits_per_sample.saturating_sub(1).min(31))) as f32;
            let samples: Vec<i32> = reader
                .samples::<i32>()
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            samples
                .chunks(ch)
                .map(|c| c.iter().map(|&s| s as f32 / max_val).sum::<f32>() / ch as f32)
                .collect()
        }
    };
    if spec.sample_rate == TARGET_FS || mono.is_empty() {
        return Ok(mono);
    }
    let ratio = spec.sample_rate as f64 / TARGET_FS as f64;
    let out_len = ((mono.len() as f64) / ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src_pos = (i as f64) * ratio;
        let idx = src_pos.floor() as usize;
        let frac = (src_pos - idx as f64) as f32;
        let s0 = mono.get(idx).copied().unwrap_or(0.0);
        let s1 = mono.get(idx + 1).copied().unwrap_or(s0);
        out.push(s0 + (s1 - s0) * frac);
    }
    Ok(out)
}

pub fn encode_pcm16_wav(samples: &[f32], sample_rate: u32) -> Result<Vec<u8>, String> {
    let mut buf = Cursor::new(Vec::new());
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::new(&mut buf, spec).map_err(|e| e.to_string())?;
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        writer.write_sample(v).map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())?;
    Ok(buf.into_inner())
}

pub async fn post_asr(State(st): State<AppState>, mut multipart: Multipart) -> Response {
    let req_start = Instant::now();
    let mut lang = "auto".to_string();
    let mut keys: Vec<String> = Vec::new();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();

    while let Ok(Some(field)) = multipart.next_field().await {
        match field.name() {
            Some("lang") => {
                if let Ok(t) = field.text().await
                    && !t.trim().is_empty()
                {
                    lang = t.trim().to_string();
                }
            }
            Some("keys") => {
                if let Ok(t) = field.text().await {
                    keys = t.split(',').map(|s| s.trim().to_string()).collect();
                }
            }
            Some("files") => {
                let name = field.file_name().unwrap_or("audio.wav").to_string();
                if let Ok(bytes) = field.bytes().await {
                    files.push((name, bytes.to_vec()));
                }
            }
            _ => {}
        }
    }

    if files.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail": "At least one audio file in 'files' is required."})),
        )
            .into_response();
    }

    let infer_start = Instant::now();
    let mut results = Vec::new();
    let mut total_dur = 0.0f64;

    for (idx, (fname, data)) in files.iter().enumerate() {
        let pcm = match decode_wav_to_16k_mono(data) {
            Ok(s) => s,
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"detail": format!("Could not read audio file {fname}: {err}")})),
                )
                    .into_response();
            }
        };
        total_dur += pcm.len() as f64 / TARGET_FS as f64;
        let (clean, raw) = match st.asr.transcribe(&pcm, &lang).await {
            Ok(pair) => pair,
            Err(err) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"detail": format!("Speech recognition failed: {err}")})),
                )
                    .into_response();
            }
        };
        let key = keys
            .get(idx)
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| fname.clone());
        let stripped = if clean.is_empty() {
            strip_sensevoice_tags(&raw)
        } else {
            clean
        };
        results.push(json!({
            "key": key,
            "raw_text": raw,
            "clean_text": stripped,
            "text": stripped,
        }));
    }

    let infer_s = (infer_start.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
    let total_s = (req_start.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
    Json(json!({
        "result": results,
        "meta": {
            "inference_time": infer_s,
            "total_time": total_s,
            "audio_duration": (total_dur * 100.0).round() / 100.0,
        }
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trivial_and_lang_classification() {
        assert!(is_trivial_utterance("嗯"));
        assert!(is_trivial_utterance("hi"));
        assert!(!is_trivial_utterance("hello world"));
        assert!(!is_trivial_utterance("OK 好的"));
        assert_eq!(
            strip_sensevoice_tags("<|en|><|EMO_UNKNOWN|><|Speech|><|withitn|>Yeah."),
            "Yeah."
        );
        assert!(is_trivial_utterance(&strip_sensevoice_tags(
            "<|en|><|EMO_UNKNOWN|><|Speech|><|withitn|>Yeah."
        )));
        assert!(!is_trivial_utterance(&strip_sensevoice_tags(
            "<|en|><|EMO_UNKNOWN|><|Speech|><|withitn|>Hi, can you hear me?"
        )));
        assert_eq!(detect_lang("【casual_happy】Hello there"), "ENGLISH");
        assert_eq!(detect_lang("こんにちは"), "JAPANESE");
        assert_eq!(detect_lang("今天天气不错"), "CHINESE");
        assert_eq!(detect_lang("नमस्ते अमिका"), "HINDI");
        assert!(is_trivial_utterance("अ"));
        assert!(!is_trivial_utterance("नमस्ते अमिका"));
        let rom = transliterate_devanagari_to_roman("हाँ अमिका, मैं ठीक हूँ।");
        assert!(!contains_devanagari(&rom));
        assert!(rom.contains("haan") && rom.contains("theek"));
    }

    #[test]
    fn vad_distinguishes_silence_from_voice_band() {
        let mut vad = AdaptiveEnergyVad::new();
        let silence = vec![0.001f32; FRAME_SAMPLES];
        let p_sil = vad.speech_prob(&silence);
        assert!(p_sil < 0.3);

        let voice: Vec<f32> = (0..FRAME_SAMPLES)
            .map(|i| 0.25 * ((i as f32 * 0.12).sin()))
            .collect();
        let mut p_voice = 0.0;
        for _ in 0..3 {
            p_voice = vad.speech_prob(&voice);
        }
        assert!(p_voice >= 0.6);

        let mut quiet_vad = AdaptiveEnergyVad::new();
        let room = vec![0.002f32; FRAME_SAMPLES];
        for _ in 0..20 {
            assert!(quiet_vad.speech_prob(&room) < 0.3);
        }
        let quiet_voice: Vec<f32> = (0..FRAME_SAMPLES)
            .map(|i| 0.036 * ((i as f32 * 0.14).sin()))
            .collect();
        let mut p_quiet = 0.0;
        for _ in 0..4 {
            p_quiet = quiet_vad.speech_prob(&quiet_voice);
        }
        assert!(
            p_quiet >= 0.6,
            "quiet laptop mic voice (peak 0.036) should trigger VAD, got {p_quiet}"
        );
    }

    #[test]
    fn vad_ignores_ambient_hum_and_single_clicks() {
        let mut vad = AdaptiveEnergyVad::new();
        let hum: Vec<f32> = (0..FRAME_SAMPLES)
            .map(|i| 0.025 * ((i as f32 * 0.04).sin()))
            .collect();
        for _ in 0..40 {
            assert!(vad.speech_prob(&hum) < 0.6);
        }
        let mut click = vec![0.002f32; FRAME_SAMPLES];
        click[10] = 0.09;
        click[11] = -0.07;
        assert!(vad.speech_prob(&click) < 0.6);
    }

    #[test]
    fn compat_asr_filters_silence_hallucinations() {
        assert_eq!(filter_compat_asr_text("Thank you.", 0.005, 0.02), "");
        assert_eq!(filter_compat_asr_text("Thank you.", 0.022, 0.08), "");
        assert_eq!(filter_compat_asr_text("A Mika.", 0.08, 0.4), "");
        assert_eq!(
            filter_compat_asr_text("Thank you.", 0.06, 0.28),
            "Thank you."
        );
        assert_eq!(
            filter_compat_asr_text("  Namaste Amika  ", 0.05, 0.25),
            "Namaste Amika"
        );
        let backend =
            OpenAiCompatAsrBackend::new("https://api.groq.com/openai/v1/", "gsk_test", None)
                .expect("valid backend");
        assert_eq!(
            backend.endpoint_url,
            "https://api.groq.com/openai/v1/audio/transcriptions"
        );
        assert_eq!(backend.model, "whisper-large-v3-turbo");
        assert_eq!(
            compat_asr_models(&backend.model, &backend.endpoint_url),
            vec![
                "whisper-large-v3-turbo".to_string(),
                "whisper-large-v3".to_string()
            ]
        );
    }
}
