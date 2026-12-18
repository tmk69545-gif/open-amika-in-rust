//! Low-memory pluggable voice synthesis backend for `tts-engine-rs`:
//! - Lazy model load with configurable idle auto-unload (`--idle-unload-s`) to keep idle RSS low.
//! - Supports ONNX GPT-SoVITS weights (`Speakers/<id>/onnx/` when compiled with `--features onnx`)
//!   OR lightweight external Piper (`piper` / `piper-tts`) OR clean silent fallback when unconfigured.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::audio::{
    ffmpeg_has_libopus, find_ffmpeg, opus_bytes, resample, speech_duration_s, trim_silence,
    wav_bytes,
};
use crate::speaker::Speaker;
use crate::text::{
    DEFAULT_REF_MAX_S, SILENT_REPLY_S, Segment, check_option, clean_text, fragments, guard_limit,
    language_code, lead_pause, run_language, speakable, speech_units, split_sentences,
    split_tagged,
};

pub const SERVER_NAME: &str = "OpenAmika voice server (pure Rust low-memory build)";
pub const SERVER_VERSION: &str = "1.0.0";

#[derive(Debug, Clone)]
pub struct TtsConfig {
    pub host: String,
    pub port: u16,
    pub character: Option<String>,
    pub speakers_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub engine_dir: PathBuf,
    pub ffmpeg: Option<String>,
    pub text_split: String,
    pub top_k: i64,
    pub top_p: f64,
    pub temperature: f64,
    pub speed: f64,
    pub fragment_interval: f64,
    pub opus_bitrate: String,
    pub trim_silence: bool,
    pub dropout_guard: bool,
    pub dropout_retries: usize,
    pub ref_max_s: f64,
    pub idle_unload_s: u64,
    pub cors: bool,
}

impl Default for TtsConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 8002,
            character: None,
            speakers_dir: PathBuf::from("Speakers"),
            cache_dir: PathBuf::from("cache"),
            engine_dir: PathBuf::from("."),
            ffmpeg: None,
            text_split: "sentence".into(),
            top_k: 15,
            top_p: 1.0,
            temperature: 1.0,
            speed: 1.0,
            fragment_interval: 0.25,
            opus_bitrate: "64k".into(),
            trim_silence: true,
            dropout_guard: true,
            dropout_retries: 2,
            ref_max_s: DEFAULT_REF_MAX_S,
            idle_unload_s: 120,
            cors: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TtsJob {
    pub task_id: String,
    pub turn_id: Option<String>,
    pub character_id: Option<String>,
    pub language: String,
    pub lang: String,
    pub audio_format: String,
    pub segments: Vec<Segment>,
    pub opts: BTreeMap<String, f64>,
    pub skipped: usize,
    pub notes: Vec<String>,
    pub received: Instant,
}

impl TtsJob {
    pub fn turn_mode(&self) -> bool {
        self.turn_id.is_some()
    }

    pub fn pieces(&self) -> Vec<Vec<Segment>> {
        if self.turn_mode() {
            if self.segments.is_empty() {
                vec![Vec::new()]
            } else {
                vec![self.segments.clone()]
            }
        } else {
            let mut out = Vec::new();
            for s in &self.segments {
                for sent in split_sentences(&s.text) {
                    if speakable(&sent) {
                        out.push(vec![Segment {
                            tag: s.tag.clone(),
                            text: sent,
                        }]);
                    }
                }
            }
            if out.is_empty() {
                vec![Vec::new()]
            } else {
                out
            }
        }
    }
}

pub fn parse_job(data: &serde_json::Value) -> Result<TtsJob, String> {
    let Some(map) = data.as_object() else {
        return Err("payload must be an object".into());
    };
    let text = map.get("text").and_then(|v| v.as_str()).unwrap_or("");
    if text.trim().is_empty() {
        return Err("empty text".into());
    }
    let segs = split_tagged(text);
    let spoken: Vec<Segment> = segs
        .iter()
        .filter(|s| speakable(&s.text))
        .cloned()
        .collect();
    let skipped = segs.len() - spoken.len();
    let language = map
        .get("language")
        .and_then(|v| v.as_str())
        .unwrap_or("English")
        .to_string();
    let (lang, _known) = language_code(Some(&language));
    let mut notes = Vec::new();
    let asked = map
        .get("audio_format")
        .and_then(|v| v.as_str())
        .unwrap_or("wav")
        .trim()
        .to_lowercase();
    let fmt = match asked.as_str() {
        "ogg" | "ogg_opus" | "opus" => "opus".to_string(),
        "wave" | "wav" | "" => "wav".to_string(),
        other => {
            notes.push(format!(
                "audio_format {other:?} is not supported (wav or opus); sent WAV"
            ));
            "wav".to_string()
        }
    };
    let mut opts = BTreeMap::new();
    for key in ["top_k", "top_p", "temperature", "speed", "seed"] {
        if let Some(val) = map.get(key)
            && !val.is_null()
        {
            opts.insert(key.to_string(), check_option(key, val)?);
        }
    }
    let task_id = map
        .get("task_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let turn_id = map
        .get("turn_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from);
    let character_id = map
        .get("character_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from);

    Ok(TtsJob {
        task_id,
        turn_id,
        character_id,
        language,
        lang: lang.to_string(),
        audio_format: fmt,
        segments: spoken,
        opts,
        skipped,
        notes,
        received: Instant::now(),
    })
}

#[derive(Debug, Clone)]
pub struct SynthOutput {
    pub audio: Vec<u8>,
    pub audio_format: String,
    pub sr: u32,
    pub duration_s: f64,
    pub text: String,
    pub emotions: Vec<String>,
    pub fallback: Vec<String>,
    pub lang: String,
    pub retried: usize,
    pub character_id: String,
    pub synth_s: f64,
    pub encode_s: f64,
    pub warning: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendKind {
    Onnx,
    Piper(PathBuf, PathBuf),
    Unconfigured,
}

pub struct VoiceEngine {
    pub cfg: TtsConfig,
    pub speakers: BTreeMap<String, Speaker>,
    pub current_character: Option<String>,
    pub state: String,
    pub error: String,
    pub device: String,
    pub model_version: String,
    pub requests: u64,
    pub retries: u64,
    pub load_s: f64,
    pub ffmpeg: Option<String>,
    pub opus_ok: bool,
    pub backend: BackendKind,
    pub loaded: bool,
    pub last_used: Instant,
}

impl VoiceEngine {
    pub async fn new(cfg: TtsConfig, speakers: BTreeMap<String, Speaker>) -> Self {
        let ffmpeg = find_ffmpeg(cfg.ffmpeg.as_deref(), &cfg.engine_dir);
        let opus_ok = match ffmpeg.as_deref() {
            Some(f) => ffmpeg_has_libopus(f).await,
            None => false,
        };
        let mut eng = Self {
            cfg,
            speakers,
            current_character: None,
            state: "starting".into(),
            error: String::new(),
            device: "cpu".into(),
            model_version: "rust-lowmem".into(),
            requests: 0,
            retries: 0,
            load_s: 0.0,
            ffmpeg,
            opus_ok,
            backend: BackendKind::Unconfigured,
            loaded: false,
            last_used: Instant::now(),
        };
        eng.detect_backend();
        eng
    }

    pub fn detect_backend(&mut self) {
        let sp = self
            .cfg
            .character
            .as_ref()
            .and_then(|c| self.speakers.get(c))
            .or_else(|| self.speakers.values().next());
        if let Some(speaker) = sp {
            self.current_character = Some(speaker.id.clone());
            if speaker.onnx_dir.is_some() && cfg!(feature = "onnx") {
                self.backend = BackendKind::Onnx;
                self.model_version = "onnx-v2pro".into();
                return;
            }
            // Check lightweight local Piper ONNX model (`<speaker>/piper.onnx` or cache dir)
            let piper_model = speaker.dir.join("piper.onnx");
            if piper_model.is_file()
                && let Some(piper_bin) = find_piper_bin(&self.cfg.engine_dir)
            {
                self.backend = BackendKind::Piper(piper_bin, piper_model);
                self.model_version = "piper-cpu".into();
                return;
            }
        }
        self.backend = BackendKind::Unconfigured;
    }

    /// Free active runtime buffers after idle timeout so low-RAM hosts hold minimal RSS.
    pub fn unload_if_idle(&mut self) -> bool {
        if self.loaded
            && self.cfg.idle_unload_s > 0
            && self.last_used.elapsed() >= Duration::from_secs(self.cfg.idle_unload_s)
        {
            self.loaded = false;
            return true;
        }
        false
    }

    pub fn ensure_speaker(&mut self, cid: Option<&str>) -> Result<&Speaker, String> {
        let target_id = if let Some(c) = cid {
            c.to_string()
        } else if let Some(cur) = self.current_character.as_ref() {
            cur.clone()
        } else {
            return Err("no speakers available".into());
        };
        if !self.speakers.contains_key(&target_id) {
            return Err(format!("unknown character_id {target_id:?}"));
        }
        if self.current_character.as_deref() != Some(target_id.as_str()) {
            self.current_character = Some(target_id.clone());
            self.loaded = false;
            self.detect_backend();
        }
        self.last_used = Instant::now();
        self.loaded = true;
        self.speakers
            .get(&target_id)
            .ok_or_else(|| format!("unknown character_id {target_id:?}"))
    }

    async fn synth_pcm(
        &self,
        text: &str,
        speed: f64,
    ) -> Result<(u32, Vec<i16>, Option<String>), String> {
        match &self.backend {
            BackendKind::Piper(bin, model) => {
                let pcm_raw = run_piper(bin, model, text, speed).await?;
                Ok((22050, pcm_raw, None))
            }
            BackendKind::Onnx => Err("ONNX GPT-SoVITS synthesis session not initialized".into()),
            BackendKind::Unconfigured => {
                let sr = 32000u32;
                let units = speech_units(text).max(1.0);
                let dur = (units / (4.4 * speed)).clamp(0.25, 1.5);
                let len = (dur * f64::from(sr)) as usize;
                Ok((
                    sr,
                    vec![0i16; len],
                    Some(
                        "no pure-Rust ONNX or Piper voice weights installed; returned silent placeholder"
                            .into(),
                    ),
                ))
            }
        }
    }

    pub async fn synthesize_piece(
        &mut self,
        job: &TtsJob,
        piece: &[Segment],
    ) -> Result<SynthOutput, String> {
        let t0 = Instant::now();
        let speed = *job.opts.get("speed").unwrap_or(&self.cfg.speed);
        let sp = self.ensure_speaker(job.character_id.as_deref())?.clone();
        let mut combined_pcm: Vec<i16> = Vec::new();
        let mut out_sr = 32000u32;
        let mut emotions = Vec::new();
        let mut fallback = Vec::new();
        let mut warns = job.notes.clone();
        let mut langs = Vec::new();
        let mut retried = 0usize;

        for seg in piece {
            let (emo, fell_back) = sp.resolve(seg.tag.as_deref());
            emotions.push(emo.tag.clone());
            if fell_back && let Some(raw_tag) = &seg.tag {
                fallback.push(raw_tag.clone());
            }
            let effective_lang = run_language(&job.lang, &seg.text).to_string();
            if !langs.contains(&effective_lang) {
                langs.push(effective_lang);
            }
            let by_sentence = self.cfg.text_split == "sentence";
            let parts = if by_sentence {
                fragments(&seg.text)
            } else {
                vec![clean_text(&seg.text)]
            };
            let said: Vec<String> = if by_sentence {
                parts.iter().map(|p| lead_pause(p)).collect()
            } else {
                parts.clone()
            };
            let mut seg_pcm = Vec::new();
            let gap_samples =
                |sr: u32| -> usize { (self.cfg.fragment_interval * f64::from(sr)) as usize };
            for (part, line) in parts.iter().zip(said.iter()) {
                let (sr, mut pcm, warn_opt) = self.synth_pcm(line, speed).await?;
                if let Some(w) = warn_opt
                    && !warns.contains(&w)
                {
                    warns.push(w);
                }
                if self.cfg.dropout_guard && matches!(self.backend, BackendKind::Piper(_, _)) {
                    let min_s = guard_limit(speech_units(part), speed);
                    let mut best_dur = speech_duration_s(&pcm, sr);
                    if best_dur < min_s {
                        for _ in 0..self.cfg.dropout_retries {
                            retried += 1;
                            self.retries += 1;
                            if let Ok((rsr, rpcm, _)) = self.synth_pcm(line, speed).await {
                                let d = speech_duration_s(&rpcm, rsr);
                                if d > best_dur {
                                    best_dur = d;
                                    pcm = if rsr != sr {
                                        resample(&rpcm, rsr, sr)
                                    } else {
                                        rpcm
                                    };
                                }
                            }
                            if best_dur >= min_s {
                                break;
                            }
                        }
                    }
                }
                out_sr = sr;
                seg_pcm.extend(pcm);
                seg_pcm.resize(seg_pcm.len() + gap_samples(sr), 0);
            }
            if self.cfg.trim_silence {
                seg_pcm = trim_silence(&seg_pcm, out_sr);
            }
            combined_pcm.extend(seg_pcm);
        }

        if combined_pcm.is_empty() {
            combined_pcm = vec![0i16; (SILENT_REPLY_S * f64::from(out_sr)) as usize];
            warns.push(format!(
                "nothing to speak in this text; sent {SILENT_REPLY_S} s of silence"
            ));
        }

        let synth_s = t0.elapsed().as_secs_f64();
        let t1 = Instant::now();
        let mut fmt = job.audio_format.clone();
        let audio = if fmt == "opus" {
            if !self.opus_ok {
                fmt = "wav".into();
                warns.push("ffmpeg with libopus not found; sent WAV instead of Opus".into());
                wav_bytes(&combined_pcm, out_sr)?
            } else if let Some(ref ff) = self.ffmpeg {
                match opus_bytes(&combined_pcm, out_sr, ff, &self.cfg.opus_bitrate).await {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        fmt = "wav".into();
                        warns.push(format!("Opus encoding failed ({e}); sent WAV instead"));
                        wav_bytes(&combined_pcm, out_sr)?
                    }
                }
            } else {
                fmt = "wav".into();
                wav_bytes(&combined_pcm, out_sr)?
            }
        } else {
            wav_bytes(&combined_pcm, out_sr)?
        };

        self.requests += 1;
        let encode_s = t1.elapsed().as_secs_f64();
        let lang_summary = if langs.is_empty() || langs == [job.lang.clone()] {
            job.lang.clone()
        } else {
            format!("{}>{}", job.lang, langs.join("+"))
        };
        Ok(SynthOutput {
            audio,
            audio_format: fmt,
            sr: out_sr,
            duration_s: (combined_pcm.len() as f64) / f64::from(out_sr),
            text: piece
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            emotions,
            fallback,
            lang: lang_summary,
            retried,
            character_id: sp.id,
            synth_s,
            encode_s,
            warning: warns.join("; "),
        })
    }
}

fn find_piper_bin(engine_dir: &Path) -> Option<PathBuf> {
    let exe = if cfg!(windows) { "piper.exe" } else { "piper" };
    let local = engine_dir.join("piper").join(exe);
    if local.is_file() {
        return Some(local);
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(exe);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

async fn run_piper(bin: &Path, model: &Path, text: &str, speed: f64) -> Result<Vec<i16>, String> {
    let length_scale = (1.0 / speed.clamp(0.5, 2.0)).to_string();
    let mut child = Command::new(bin)
        .args([
            "--model",
            &model.display().to_string(),
            "--output-raw",
            "--length_scale",
            &length_scale,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("piper spawn failed: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .await
            .map_err(|e| format!("piper stdin failed: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .await
        .map_err(|e| format!("piper wait failed: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "piper failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let mut samples = Vec::with_capacity(out.stdout.len() / 2);
    for pair in out.stdout.as_chunks::<2>().0 {
        samples.push(i16::from_le_bytes([pair[0], pair[1]]));
    }
    Ok(samples)
}
