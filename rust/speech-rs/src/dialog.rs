//! Socket.IO v5 Brain/TTS clients (with binary audio attachment parsing),
//! `/ws/camera` + `/ws/vlm_feed` vision relay, and the `/ws/dialog` state machine.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::ws::{Message as WsMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as TgMsg;
use uuid::Uuid;

use crate::guard::is_local_request;
use crate::parser::{DeepSpeechExtractor, StreamingSplitter, SurfaceSpeechExtractor};
use crate::server::AppState;
use crate::timeline::{OpenRound, RoundMarks};
use crate::vad_asr::{
    FRAME_SAMPLES, TARGET_FS, VadDetector, contains_devanagari, detect_lang, is_trivial_utterance,
    transliterate_devanagari_to_roman,
};
use crate::voice::{
    VoiceAdapterStore, note_force_commit, parse_sfx_delta, pause_after, prefix_emotion,
    remap_leading_tag, with_carry,
};

pub const SAMPLE_RATE: u32 = TARGET_FS;
const FRAME_BYTES: usize = FRAME_SAMPLES * 2;
const FRAME_MS: f64 = (FRAME_SAMPLES as f64) * 1000.0 / (SAMPLE_RATE as f64);
const VAD_POS_THRESHOLD: f32 = 0.60;
const VAD_NEG_THRESHOLD: f32 = 0.45;
const REDEMPTION_FRAMES: usize = 4;
const MIN_VOICED_FRAMES: usize = 5;
const LONG_PAUSE_MS: f64 = 500.0;
const OFFLINE_PAUSE_MS: f64 = 900.0;
const PRE_SPEECH_PAD_MS: f64 = 200.0;
const MAX_UTTERANCE_SEC: f64 = 30.0;
const INTERRUPT_GATE_LOCK_MS: i64 = 400;
const INTERRUPT_GATE_UNLOCK_END_MS: i64 = 600;
const DUPLICATE_COMMIT_S: f64 = 5.0;
const TTS_FIRST_AUDIO_TIMEOUT_MS: u64 = 2000;
const TTS_INFLIGHT_TIMEOUT_MS: u64 = 10000;

pub fn read_tts_timeouts_ms(root: &Path) -> (u64, u64) {
    let p = root.join("config").join("build_f.json");
    let Ok(raw) = fs::read_to_string(p) else {
        return (TTS_FIRST_AUDIO_TIMEOUT_MS, TTS_INFLIGHT_TIMEOUT_MS);
    };
    let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
        return (TTS_FIRST_AUDIO_TIMEOUT_MS, TTS_INFLIGHT_TIMEOUT_MS);
    };
    let pick = |key: &str, default: u64| -> u64 {
        doc.get(key)
            .and_then(Value::as_u64)
            .filter(|v| (500..=120_000).contains(v))
            .unwrap_or(default)
    };
    (
        pick("tts_first_audio_timeout_ms", TTS_FIRST_AUDIO_TIMEOUT_MS),
        pick("tts_sentence_timeout_ms", TTS_INFLIGHT_TIMEOUT_MS),
    )
}
const VISION_EXPIRE_SEC: f64 = 20.0;
const VISION_STALE_GRACE_SEC: f64 = 2.5;

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn now_epoch_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

// ---------------- Vision Relay (/ws/camera, /ws/vlm_feed, /api/vision) ---------------- //

#[derive(Clone)]
pub enum VisionFeedItem {
    Text(String),
    Frame(Vec<u8>),
}

pub struct VisionRelay {
    pub vlm_url: String,
    inner: Mutex<VisionInner>,
    poller_started: AtomicBool,
}

struct VisionInner {
    desc: String,
    desc_ts: f64,
    stale: String,
    her_line: String,
    lang: String,
    camera_clients: usize,
    camera_since: Option<Instant>,
    subscribers: Vec<mpsc::Sender<VisionFeedItem>>,
}

impl VisionRelay {
    pub fn new(vlm_url: String) -> Arc<Self> {
        Arc::new(Self {
            vlm_url: vlm_url.trim_end_matches('/').to_string(),
            inner: Mutex::new(VisionInner {
                desc: String::new(),
                desc_ts: 0.0,
                stale: String::new(),
                her_line: String::new(),
                lang: "CHINESE".into(),
                camera_clients: 0,
                camera_since: None,
                subscribers: Vec::new(),
            }),
            poller_started: AtomicBool::new(false),
        })
    }

    pub fn ensure_poller(self: &Arc<Self>, http: reqwest::Client) {
        if self.vlm_url.is_empty()
            || self
                .poller_started
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            return;
        }
        let relay = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let url = format!("{}/api/latest", relay.vlm_url);
                if let Ok(resp) = http.get(&url).timeout(Duration::from_secs(2)).send().await
                    && let Ok(data) = resp.json::<Value>().await
                    && data.get("ok").and_then(Value::as_bool) == Some(true)
                    && let Some(desc) = data.get("description").and_then(Value::as_str)
                {
                    let trimmed = desc.trim();
                    if !trimmed.is_empty() {
                        relay.take_desc(trimmed);
                    }
                }
                tokio::time::sleep(Duration::from_millis(700)).await;
            }
        });
    }

    fn take_desc(&self, desc: &str) {
        if let Ok(mut g) = self.inner.lock() {
            if g.camera_clients == 0 {
                g.stale = desc.to_string();
                return;
            }
            if desc == g.stale
                && g.camera_since
                    .is_some_and(|t| t.elapsed().as_secs_f64() < VISION_STALE_GRACE_SEC)
            {
                return;
            }
            g.stale.clear();
            g.desc = desc.to_string();
            g.desc_ts = now_epoch_f64();
        }
    }

    pub fn camera_joined(&self) {
        if let Ok(mut g) = self.inner.lock() {
            if g.camera_clients == 0 {
                g.camera_since = Some(Instant::now());
            }
            g.camera_clients += 1;
        }
    }

    pub fn camera_left(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.camera_clients = g.camera_clients.saturating_sub(1);
            if g.camera_clients == 0 {
                if !g.desc.is_empty() {
                    g.stale = g.desc.clone();
                }
                g.desc.clear();
                g.desc_ts = 0.0;
            }
        }
    }

    pub fn broadcast_frame(&self, bytes: Vec<u8>) {
        if let Ok(mut g) = self.inner.lock() {
            g.subscribers.retain(
                |tx| match tx.try_send(VisionFeedItem::Frame(bytes.clone())) {
                    Ok(()) => true,
                    Err(mpsc::error::TrySendError::Full(_)) => true,
                    Err(mpsc::error::TrySendError::Closed(_)) => false,
                },
            );
        }
    }

    pub fn prompt_message(&self) -> String {
        let (lang, ctx) = self
            .inner
            .lock()
            .map(|g| (g.lang.clone(), g.her_line.clone()))
            .unwrap_or_else(|_| ("CHINESE".into(), String::new()));
        let context = if ctx.is_empty() {
            "(nothing yet)"
        } else {
            ctx.as_str()
        };
        let prompt = match lang.as_str() {
            "ENGLISH" => format!(
                "You are on a video call with someone. Describe what you see in two concise sentences. Output only the description itself — no preamble, no restating these instructions. For context, you just said: \"{context}\""
            ),
            "JAPANESE" => format!(
                "あなたは誰かとビデオ通話中です。見えているものを簡潔に2文で描写してください。描写だけを出力し、前置きやこの指示の復唱はしないでください。文脈として、あなたは先ほどこう言いました：「{context}」"
            ),
            _ => format!(
                "你正在与别人进行视频通话。用两句简洁的话描述你看到的内容。只输出描述本身，不要开场白，不要复述这段指令。作为上下文参考，你刚才说了：\"{context}\""
            ),
        };
        json!({"type": "prompt_update", "prompt": prompt, "language": lang}).to_string()
    }

    pub fn note_her_speech(&self, sentence: &str) {
        if self.vlm_url.is_empty() {
            return;
        }
        let clean = sentence.trim();
        if clean.is_empty() {
            return;
        }
        let changed = if let Ok(mut g) = self.inner.lock() {
            if g.her_line == clean {
                false
            } else {
                g.her_line = clean.to_string();
                true
            }
        } else {
            false
        };
        if changed {
            let msg = self.prompt_message();
            if let Ok(mut g) = self.inner.lock() {
                g.subscribers.retain(|tx| {
                    !matches!(
                        tx.try_send(VisionFeedItem::Text(msg.clone())),
                        Err(mpsc::error::TrySendError::Closed(_))
                    )
                });
            }
        }
    }

    pub fn note_user_lang(&self, lang: &str) {
        if self.vlm_url.is_empty() {
            return;
        }
        let mapped = match lang {
            "MIXED" => "CHINESE",
            "HINDI" => "ENGLISH",
            other => other,
        };
        if !matches!(mapped, "CHINESE" | "ENGLISH" | "JAPANESE") {
            return;
        }
        let changed = if let Ok(mut g) = self.inner.lock() {
            if g.lang == mapped {
                false
            } else {
                g.lang = mapped.to_string();
                true
            }
        } else {
            false
        };
        if changed {
            let msg = self.prompt_message();
            if let Ok(mut g) = self.inner.lock() {
                g.subscribers.retain(|tx| {
                    !matches!(
                        tx.try_send(VisionFeedItem::Text(msg.clone())),
                        Err(mpsc::error::TrySendError::Closed(_))
                    )
                });
            }
        }
    }

    pub fn suffix_for(&self, text: &str) -> String {
        if self.vlm_url.is_empty() || text.is_empty() {
            return String::new();
        }
        let (desc, lang) = if let Ok(g) = self.inner.lock() {
            let fresh = if g.camera_clients > 0
                && !g.desc.is_empty()
                && (now_epoch_f64() - g.desc_ts) <= VISION_EXPIRE_SEC
            {
                g.desc.clone()
            } else {
                String::new()
            };
            (fresh, g.lang.clone())
        } else {
            return String::new();
        };
        if desc.is_empty() {
            return String::new();
        }
        match lang.as_str() {
            "ENGLISH" => format!("（on the video call you can see: {desc}）"),
            "JAPANESE" => format!("（ビデオ通話で見えているのは：{desc}）"),
            _ => format!("（你在视频中看到：{desc}）"),
        }
    }

    /// Ask `openamika-vision` to describe the latest camera frame on-demand right when a user
    /// turn commits, avoiding idle background API calls when nobody is speaking.
    pub async fn refresh_for_turn(&self, http: &reqwest::Client) {
        if self.vlm_url.is_empty() {
            return;
        }
        let active_cam = self.inner.lock().ok().is_some_and(|g| g.camera_clients > 0);
        if !active_cam {
            return;
        }
        let prompt_val = serde_json::from_str::<Value>(&self.prompt_message())
            .ok()
            .and_then(|v| v.get("prompt").and_then(Value::as_str).map(String::from));
        let url = format!("{}/api/describe", self.vlm_url);
        let body = json!({ "prompt": prompt_val });
        if let Ok(resp) = http
            .post(&url)
            .json(&body)
            .timeout(Duration::from_secs(7))
            .send()
            .await
            && let Ok(data) = resp.json::<Value>().await
            && data.get("ok").and_then(Value::as_bool) == Some(true)
            && let Some(desc) = data.get("description").and_then(Value::as_str)
        {
            let trimmed = desc.trim();
            if !trimmed.is_empty() {
                self.take_desc(trimmed);
            }
        }
    }

    pub async fn status_json(&self, http: &reqwest::Client) -> Value {
        let service = if self.vlm_url.is_empty() {
            Value::Null
        } else {
            let url = format!("{}/api/health", self.vlm_url);
            match http.get(&url).timeout(Duration::from_secs(2)).send().await {
                Ok(r) => r.json::<Value>().await.unwrap_or(Value::Null),
                Err(_) => Value::Null,
            }
        };
        let (camera_clients, stale, desc, desc_ts, lang) = if let Ok(g) = self.inner.lock() {
            (
                g.camera_clients,
                g.stale.clone(),
                g.desc.clone(),
                g.desc_ts,
                g.lang.clone(),
            )
        } else {
            (0, String::new(), String::new(), 0.0, "CHINESE".into())
        };
        let _ = stale;
        let active_desc = if camera_clients > 0
            && !desc.is_empty()
            && (now_epoch_f64() - desc_ts) <= VISION_EXPIRE_SEC
        {
            Value::String(desc)
        } else {
            Value::Null
        };
        json!({
            "ok": true,
            "enabled": !self.vlm_url.is_empty(),
            "camera_clients": camera_clients,
            "description": active_desc,
            "language": lang,
            "service": service,
        })
    }
}

pub async fn ws_camera(State(st): State<AppState>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |mut socket| async move {
        st.vision.ensure_poller(st.http.clone());
        st.vision.camera_joined();
        while let Some(Ok(msg)) = socket.next().await {
            match msg {
                WsMsg::Binary(bytes) if !bytes.is_empty() => {
                    st.vision.broadcast_frame(bytes.to_vec());
                }
                WsMsg::Close(_) => break,
                _ => {}
            }
        }
        st.vision.camera_left();
    })
}

pub async fn ws_vlm_feed(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !is_local_request(Some(addr.ip()), &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.on_upgrade(move |mut socket| async move {
        st.vision.ensure_poller(st.http.clone());
        let (tx, mut rx) = mpsc::channel::<VisionFeedItem>(4);
        if let Ok(mut g) = st.vision.inner.lock() {
            g.subscribers.push(tx);
        }
        let init = st.vision.prompt_message();
        if socket.send(WsMsg::Text(init.into())).await.is_err() {
            return;
        }
        loop {
            tokio::select! {
                item = tokio::time::timeout(Duration::from_secs(15), rx.recv()) => {
                    match item {
                        Ok(Some(VisionFeedItem::Text(t))) => {
                            if socket.send(WsMsg::Text(t.into())).await.is_err() {
                                break;
                            }
                        }
                        Ok(Some(VisionFeedItem::Frame(b))) => {
                            if socket.send(WsMsg::Binary(b.into())).await.is_err() {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(_) => {
                            let refresh = st.vision.prompt_message();
                            if socket.send(WsMsg::Text(refresh.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                }
                incoming = socket.next() => {
                    if !matches!(incoming, Some(Ok(WsMsg::Ping(_))) | Some(Ok(WsMsg::Pong(_)))) {
                        break;
                    }
                }
            }
        }
    })
}

// ---------------- Socket.IO v5 Clients (Brain & TTS) ---------------- //

fn is_loopback_url(http_url: &str) -> bool {
    url::Url::parse(http_url.trim())
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .is_some_and(|h| matches!(h.as_str(), "127.0.0.1" | "localhost" | "[::1]" | "::1"))
}

fn to_ws_sio_url(http_url: &str) -> String {
    let base = http_url
        .trim_end_matches('/')
        .replacen("http://", "ws://", 1)
        .replacen("https://", "wss://", 1);
    format!("{base}/socket.io/?EIO=4&transport=websocket")
}

fn parse_sio_array(json_str: &str) -> Option<(String, Value)> {
    let arr = serde_json::from_str::<Value>(json_str)
        .ok()?
        .as_array()?
        .clone();
    let event = arr.first()?.as_str()?.to_string();
    let data = arr.get(1).cloned().unwrap_or(Value::Null);
    Some((event, data))
}

fn parse_sio_ack(rest: &str) -> Option<(u64, Value)> {
    let idx = rest.find('[')?;
    let id = rest[..idx].parse::<u64>().ok()?;
    let arr = serde_json::from_str::<Value>(&rest[idx..])
        .ok()?
        .as_array()?
        .clone();
    Some((id, arr.into_iter().next().unwrap_or(Value::Null)))
}

fn inject_binary_placeholders(val: &mut Value, attachments: &[Vec<u8>]) {
    match val {
        Value::Object(map) => {
            if map.get("_placeholder").and_then(Value::as_bool) == Some(true)
                && let Some(num) = map.get("num").and_then(Value::as_u64)
                && let Some(bytes) = attachments.get(num as usize)
            {
                *val = Value::String(STANDARD.encode(bytes));
                return;
            }
            for child in map.values_mut() {
                inject_binary_placeholders(child, attachments);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                inject_binary_placeholders(child, attachments);
            }
        }
        _ => {}
    }
}

#[derive(Debug, Clone)]
pub enum DialogInternalMsg {
    BrainEvent { event: String, data: Value },
    BrainLost,
    TtsEvent { event: String, data: Value },
    TtsStatus(bool),
    FirstAudioProtect(String),
    InflightTimeout { task_id: String, turn_id: String },
    TimelineTick,
}

#[derive(Clone)]
pub struct SioBridgeClient {
    out_tx: Arc<AsyncMutex<Option<mpsc::UnboundedSender<String>>>>,
    connected: Arc<AtomicBool>,
    ack_seq: Arc<AtomicU64>,
    acks: Arc<AsyncMutex<BTreeMap<u64, oneshot::Sender<Value>>>>,
    task_handle: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

impl Default for SioBridgeClient {
    fn default() -> Self {
        Self::new()
    }
}

impl SioBridgeClient {
    pub fn new() -> Self {
        Self {
            out_tx: Arc::new(AsyncMutex::new(None)),
            connected: Arc::new(AtomicBool::new(false)),
            ack_seq: Arc::new(AtomicU64::new(1)),
            acks: Arc::new(AsyncMutex::new(BTreeMap::new())),
            task_handle: Arc::new(Mutex::new(None)),
        }
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    pub async fn connect_and_run(
        &self,
        http_url: String,
        is_tts: bool,
        ev_tx: mpsc::UnboundedSender<DialogInternalMsg>,
    ) -> bool {
        if http_url.trim().is_empty() {
            return false;
        }
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let ws_url = to_ws_sio_url(&http_url);
        let Ok((ws_stream, _)) =
            tokio::time::timeout(Duration::from_secs(4), connect_async(&ws_url))
                .await
                .ok()
                .and_then(Result::ok)
                .ok_or(())
        else {
            return false;
        };
        let (mut write, mut read) = ws_stream.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        *self.out_tx.lock().await = Some(tx.clone());

        let (ready_tx, ready_rx) = oneshot::channel::<bool>();
        let mut ready_opt = Some(ready_tx);
        let client_clone = self.clone();
        let handle = tokio::spawn(async move {
            let writer = tokio::spawn(async move {
                while let Some(msg) = rx.recv().await {
                    if write.send(TgMsg::Text(msg.into())).await.is_err() {
                        break;
                    }
                }
            });

            let mut pending_bin_count = 0usize;
            let mut pending_bin_event: Option<(String, Value)> = None;
            let mut pending_bin_bufs: Vec<Vec<u8>> = Vec::new();

            while let Some(frame) = read.next().await {
                match frame {
                    Ok(TgMsg::Binary(bytes)) => {
                        if pending_bin_count > 0 {
                            pending_bin_bufs.push(bytes.to_vec());
                            if pending_bin_bufs.len() >= pending_bin_count
                                && let Some((event, mut data)) = pending_bin_event.take()
                            {
                                inject_binary_placeholders(&mut data, &pending_bin_bufs);
                                let _ = ev_tx.send(if is_tts {
                                    DialogInternalMsg::TtsEvent { event, data }
                                } else {
                                    DialogInternalMsg::BrainEvent { event, data }
                                });
                                pending_bin_count = 0;
                                pending_bin_bufs.clear();
                            }
                        }
                    }
                    Ok(TgMsg::Text(t)) => {
                        let msg = t.to_string();
                        if msg == "2" {
                            let _ = tx.send("3".to_string());
                        } else if msg.starts_with('0') {
                            let _ = tx.send("40".to_string());
                        } else if msg.starts_with("40") {
                            client_clone.connected.store(true, Ordering::SeqCst);
                            if let Some(r) = ready_opt.take() {
                                let _ = r.send(true);
                            }
                        } else if let Some(rest) = msg.strip_prefix("42") {
                            if let Some((event, data)) = parse_sio_array(rest) {
                                let _ = ev_tx.send(if is_tts {
                                    DialogInternalMsg::TtsEvent { event, data }
                                } else {
                                    DialogInternalMsg::BrainEvent { event, data }
                                });
                            }
                        } else if let Some(rest) = msg.strip_prefix("45") {
                            if let Some((n_str, json_part)) = rest.split_once('-')
                                && let Ok(n) = n_str.parse::<usize>()
                                && let Some((event, data)) = parse_sio_array(json_part)
                            {
                                if n == 0 {
                                    let _ = ev_tx.send(if is_tts {
                                        DialogInternalMsg::TtsEvent { event, data }
                                    } else {
                                        DialogInternalMsg::BrainEvent { event, data }
                                    });
                                } else {
                                    pending_bin_count = n;
                                    pending_bin_event = Some((event, data));
                                    pending_bin_bufs.clear();
                                }
                            }
                        } else if let Some(rest) = msg.strip_prefix("43")
                            && let Some((id, payload)) = parse_sio_ack(rest)
                            && let Some(waiter) = client_clone.acks.lock().await.remove(&id)
                        {
                            let _ = waiter.send(payload);
                        }
                    }
                    Ok(TgMsg::Close(_)) | Err(_) => break,
                    _ => {}
                }
            }
            writer.abort();
            let was_connected = client_clone.connected.swap(false, Ordering::SeqCst);
            *client_clone.out_tx.lock().await = None;
            client_clone.acks.lock().await.clear();
            if let Some(r) = ready_opt.take() {
                let _ = r.send(false);
            }
            if !is_tts && was_connected {
                let _ = ev_tx.send(DialogInternalMsg::BrainLost);
            }
        });
        if let Ok(mut guard) = self.task_handle.lock() {
            *guard = Some(handle);
        }
        tokio::time::timeout(Duration::from_secs(3), ready_rx)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false)
    }

    pub fn emit(&self, event: &str, payload: &Value) {
        if !self.is_connected() {
            return;
        }
        let body = format!("42{}", json!([event, payload]));
        if let Ok(guard) = self.out_tx.try_lock()
            && let Some(tx) = guard.as_ref()
        {
            let _ = tx.send(body);
        }
    }

    pub async fn call_ack(&self, event: &str, payload: &Value, timeout_s: u64) -> Option<Value> {
        if !self.is_connected() {
            return None;
        }
        let id = self.ack_seq.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.acks.lock().await.insert(id, tx);
        let packet = format!("42{id}{}", json!([event, payload]));
        let sent = {
            let guard = self.out_tx.lock().await;
            guard.as_ref().is_some_and(|out| out.send(packet).is_ok())
        };
        if !sent {
            self.acks.lock().await.remove(&id);
            return None;
        }
        match tokio::time::timeout(Duration::from_secs(timeout_s), rx).await {
            Ok(Ok(val)) => Some(val),
            _ => {
                self.acks.lock().await.remove(&id);
                None
            }
        }
    }

    pub fn disconnect(&self) {
        self.connected.store(false, Ordering::SeqCst);
        if let Ok(mut guard) = self.task_handle.lock()
            && let Some(h) = guard.take()
        {
            h.abort();
        }
    }
}

/// Public Fish Audio library voice IDs matched to Amika's light, youthful anime register
/// (zero MekaHime assets ever leave the user's device).
pub const AMIKA_ANIME_DEFAULT_VOICE_ID: &str = "538a415a77d6468fa4d91d8cd54fd5bd";
pub const AMIKA_SOFT_VOICE_ID: &str = "722ba878f96e4b9e9563a6a662ce38dc";
pub const AMIKA_JP_VOICE_ID: &str = "5353395edd3e4d3385d62e064c5e23d0";

pub fn resolve_openrouter_tts_voice(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    match trimmed {
        "" | "amika_anime" | "amika" => Some(AMIKA_ANIME_DEFAULT_VOICE_ID),
        "amika_soft" | "soft" => Some(AMIKA_SOFT_VOICE_ID),
        "amika_jp" | "jp" => Some(AMIKA_JP_VOICE_ID),
        "auto" | "random" | "default" | "none" => None,
        other
            if other.len() <= 80
                && other
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) =>
        {
            Some(other)
        }
        _ => Some(AMIKA_ANIME_DEFAULT_VOICE_ID),
    }
}

fn fish_audio_prosody(emotion: Option<&str>) -> (&'static str, f64) {
    let emo = emotion.unwrap_or("casual_neutral").to_ascii_lowercase();
    if emo.starts_with("whisper") {
        ("[whispering] ", 0.98)
    } else if emo.contains("very_happy") || emo.contains("laughing") || emo.contains("playful") {
        ("[excited] ", 1.02)
    } else if emo.contains("happy") || emo.contains("excited") || emo.contains("surprise") {
        ("[happy] ", 1.01)
    } else if emo.contains("shy")
        || emo.contains("embarrassed")
        || emo.contains("blush")
        || emo.contains("caring")
        || emo.contains("smile")
        || emo.contains("relieved")
    {
        ("[calm] ", 1.00)
    } else if emo.contains("angry")
        || emo.contains("frustrated")
        || emo.contains("jealous")
        || emo.contains("cold")
    {
        ("[angry] ", 1.01)
    } else if emo.contains("sad")
        || emo.contains("tearful")
        || emo.contains("worried")
        || emo.contains("fear")
        || emo.contains("sleepy")
        || emo.contains("tired")
    {
        ("[sad] ", 0.97)
    } else {
        ("[happy] ", 1.00)
    }
}

/// Synthesize a line through OpenRouter Speech API (`POST /api/v1/audio/speech`),
/// e.g. `fish-audio/s3-pro:free`, using curated public anime voice IDs & canonical
/// prosody tags only (no uploading or cloning of MekaHime audio assets).
pub async fn openrouter_tts_say(
    http: &reqwest::Client,
    api_key: &str,
    model: &str,
    voice_pref: Option<&str>,
    spoken_text: &str,
    emotion: Option<&str>,
) -> Result<Value, String> {
    let clean = strip_bracket_tags(spoken_text);
    if clean.is_empty() {
        return Err("Empty TTS line".into());
    }
    let emo = emotion.unwrap_or("casual_neutral").to_ascii_lowercase();
    let mood_hint = if emo.contains("happy") || emo.contains("playful") || emo.contains("excited") {
        "bright, light, cheerful, lively 18-year-old anime companion girl voice"
    } else if emo.contains("shy") || emo.contains("embarrassed") || emo.contains("blush") {
        "soft, airy, gentle, slightly shy anime companion girl voice"
    } else if emo.contains("sad") || emo.contains("worried") || emo.contains("hurt") {
        "soft, light, caring, empathetic anime companion girl voice"
    } else {
        "sweet, light, bright expressive 18-year-old anime companion girl voice, crisp natural conversational pacing"
    };
    let is_fish = model.starts_with("fish-audio/");
    let (fish_tags, speed) = fish_audio_prosody(emotion);
    let tagged_input = if is_fish && !clean.starts_with('[') && clean.chars().count() >= 14 {
        format!("{fish_tags}{clean}")
    } else {
        clean.clone()
    };
    let mut body = json!({
        "model": model,
        "input": tagged_input,
        "response_format": "mp3",
    });
    if is_fish && let Some(obj) = body.as_object_mut() {
        if let Some(vid) = resolve_openrouter_tts_voice(voice_pref.unwrap_or("amika_anime")) {
            obj.insert("voice".into(), json!(vid));
        }
        obj.insert("speed".into(), json!(speed));
        obj.insert("provider".into(), json!({"only": ["fish-audio"]}));
    } else if let Some(obj) = body.as_object_mut() {
        obj.insert(
            "instructions".into(),
            json!(format!("Speak naturally as Amika with a {mood_hint}.")),
        );
    }
    let resp = http
        .post("https://openrouter.ai/api/v1/audio/speech")
        .bearer_auth(api_key)
        .json(&body)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("OpenRouter Speech request failed: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        let snippet: String = resp
            .text()
            .await
            .unwrap_or_default()
            .chars()
            .take(180)
            .collect();
        return Err(format!(
            "OpenRouter Speech HTTP {}: {}",
            status.as_u16(),
            snippet
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("OpenRouter Speech audio read error: {e}"))?;
    if bytes.is_empty() {
        return Err("OpenRouter Speech returned empty audio".into());
    }
    let audio_b64 = STANDARD.encode(&bytes);
    let est_dur = ((clean.chars().count().max(4) as f64) / 13.5).clamp(0.7, 20.0);
    Ok(json!({
        "audio": audio_b64,
        "audio_format": "mp3",
        "audio_duration": est_dur,
    }))
}

fn strip_bracket_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_bracket = false;
    for ch in raw.chars() {
        match ch {
            '[' => in_bracket = true,
            ']' => in_bracket = false,
            _ if !in_bracket => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One-shot TTS synthesis for `/api/tts_say`.
pub async fn tts_say_once(
    tts_url: &str,
    default_char: &str,
    audio_format: &str,
    adapter: &VoiceAdapterStore,
    raw_tts_text: &str,
    language: Option<&str>,
    timeout_ms: u64,
) -> Result<Value, String> {
    let client = SioBridgeClient::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    if !client.connect_and_run(tts_url.to_string(), true, tx).await {
        return Err("TTS server unavailable".into());
    }
    let task_id = Uuid::new_v4().to_string();
    let va = adapter.live_state();
    let (final_text, final_char) = if va.enabled {
        (remap_leading_tag(raw_tts_text, &va.map), va.voice)
    } else {
        (raw_tts_text.to_string(), default_char.to_string())
    };
    let mut payload = json!({
        "task_id": task_id,
        "turn_id": format!("say-{}", &task_id[..8]),
        "text": final_text,
        "character_id": final_char,
        "audio_format": audio_format,
    });
    if let Some(lang) = language
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("language".into(), json!(lang));
    }
    client.emit("tts_request_gateway", &payload);

    let wait_ms = timeout_ms.max(25_000);
    let result = tokio::time::timeout(Duration::from_millis(wait_ms), async {
        while let Some(msg) = rx.recv().await {
            if let DialogInternalMsg::TtsEvent { event, data } = msg
                && data.get("task_id").and_then(Value::as_str) == Some(task_id.as_str())
            {
                if event == "audio_ready" {
                    return Ok(data);
                }
                if event == "error" {
                    return Err(data
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("TTS error")
                        .to_string());
                }
            }
        }
        Err("TTS connection closed".into())
    })
    .await;
    client.disconnect();
    match result {
        Ok(r) => r,
        Err(_) => Err("timeout".into()),
    }
}

// ---------------- DialogSession Registry & Control Helpers ---------------- //

pub struct DialogSessionHandle {
    pub id: u64,
    pub from_pet: bool,
    pub busy: AtomicBool,
    pub retired: AtomicBool,
    pub cmd_tx: mpsc::UnboundedSender<SessionControlCmd>,
}

pub enum SessionControlCmd {
    Retire(Option<String>),
    StopHer,
}

pub struct DialogRegistry {
    next_id: AtomicU64,
    inner: Mutex<DialogRegInner>,
}

#[derive(Default)]
struct DialogRegInner {
    active_owner: Option<&'static str>,
    sessions: BTreeMap<u64, Arc<DialogSessionHandle>>,
}

impl Default for DialogRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl DialogRegistry {
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            inner: Mutex::new(DialogRegInner::default()),
        }
    }

    pub fn try_claim(&self, from_pet: bool) -> Result<u64, &'static str> {
        let Ok(mut g) = self.inner.lock() else {
            return Err("busy");
        };
        if let Some(owner) = g.active_owner {
            return Err(owner);
        }
        let owner = if from_pet { "pet" } else { "page" };
        g.active_owner = Some(owner);
        Ok(self.next_id.fetch_add(1, Ordering::SeqCst))
    }

    pub fn insert(&self, handle: Arc<DialogSessionHandle>) {
        if let Ok(mut g) = self.inner.lock() {
            g.sessions.insert(handle.id, handle);
        }
    }

    pub fn remove(&self, id: u64) {
        if let Ok(mut g) = self.inner.lock() {
            g.sessions.remove(&id);
            if g.sessions.is_empty() {
                g.active_owner = None;
            }
        }
    }

    pub fn pet_status(&self) -> (bool, Option<&'static str>) {
        self.inner
            .lock()
            .map(|g| (g.active_owner.is_some(), g.active_owner))
            .unwrap_or((false, None))
    }

    pub fn any_busy(&self) -> bool {
        self.inner
            .lock()
            .map(|g| {
                g.sessions
                    .values()
                    .any(|s| !s.retired.load(Ordering::Relaxed) && s.busy.load(Ordering::Relaxed))
            })
            .unwrap_or(false)
    }

    pub async fn wait_idle(&self, wait_s: f64) -> bool {
        let deadline = Instant::now() + Duration::from_secs_f64(wait_s.max(0.0));
        loop {
            if !self.any_busy() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    pub fn retire_all(&self, backup_id: Option<String>) {
        if let Ok(g) = self.inner.lock() {
            for s in g.sessions.values() {
                s.retired.store(true, Ordering::SeqCst);
                let _ = s.cmd_tx.send(SessionControlCmd::Retire(backup_id.clone()));
            }
        }
    }

    pub fn stop_her_all(&self) {
        if let Ok(g) = self.inner.lock() {
            for s in g.sessions.values() {
                let _ = s.cmd_tx.send(SessionControlCmd::StopHer);
            }
        }
    }
}

// ---------------- DialogSession State Machine ---------------- //

#[derive(Clone, Copy, PartialEq, Eq)]
enum VadState {
    Idle,
    Speaking,
    ShortPause,
    PostCommit,
}

#[derive(Clone)]
struct InflightTts {
    task_id: String,
    tts_turn_id: String,
    idx: usize,
    sentence: String,
    emotion: String,
    kind: String,
    provider: String,
}

#[derive(Clone)]
struct QueuedTts {
    emotion: String,
    sentence: Option<String>,
    sfx_name: Option<String>,
    kind: String,
}

#[derive(Clone)]
struct SentenceMeta {
    text: String,
    duration: f64,
    is_sfx: bool,
}

#[derive(Clone)]
struct PlayingMeta {
    idx: usize,
    text: String,
    duration: f64,
    start_ms: i64,
    is_sfx: bool,
}

struct DialogMachine {
    st: AppState,
    handle: Arc<DialogSessionHandle>,
    ws_tx: mpsc::UnboundedSender<Value>,
    internal_tx: mpsc::UnboundedSender<DialogInternalMsg>,
    hane: SioBridgeClient,
    tts: SioBridgeClient,
    vad: Box<dyn VadDetector>,
    voice_output: bool,

    state: VadState,
    leftover: Vec<u8>,
    speech_frames: Vec<Vec<f32>>,
    pre_buffer: VecDeque<Vec<f32>>,
    silence_frames: usize,
    voiced_frames: usize,
    probe_start_ms: Option<i64>,
    probe_frames: Vec<Vec<f32>>,

    turn_seq: u64,
    last_partial: String,
    last_partial_raw: String,
    current_sent_id: Option<String>,
    committed_turn_id: Option<String>,
    pending_chunks: Vec<(String, Value)>,
    buffered_proactive: Vec<(String, Vec<(String, Value)>)>,

    surface_ext: SurfaceSpeechExtractor,
    deep_ext: DeepSpeechExtractor,
    splitter: StreamingSplitter,
    tts_kind: String,
    tts_queue: VecDeque<QueuedTts>,
    tts_inflight: Option<InflightTts>,
    tts_next_idx: usize,
    tts_first_audio_sent: bool,
    protected: bool,
    ai_end_received: bool,
    speech_done_sent: bool,
    tts_by_idx: BTreeMap<usize, SentenceMeta>,
    tts_playing: Option<PlayingMeta>,
    tts_last_finished: Option<(String, f64)>,
    tts_pending_play: BTreeSet<usize>,

    my_partial_pending: Option<String>,
    my_partial_lang: Option<&'static str>,
    carry_text: String,
    last_commit_text: String,
    last_commit_at: Option<Instant>,
    last_commit_key: Option<(String, Instant)>,
    carry_turn_ids: BTreeSet<String>,
    carry_error_turns: BTreeSet<String>,
    protect_inflight: Option<String>,
    carry_snapshot: Option<(String, String)>,

    pending_context: String,
    context_rev: u64,
    contexts_sent: BTreeMap<String, (u64, String)>,
    turn_reply_lang: Option<String>,
    utt_speech_start_ms: Option<i64>,
    last_trigger_ms: Option<i64>,
    timeline_tick_armed: bool,
}

impl DialogMachine {
    fn new(
        st: AppState,
        handle: Arc<DialogSessionHandle>,
        ws_tx: mpsc::UnboundedSender<Value>,
        internal_tx: mpsc::UnboundedSender<DialogInternalMsg>,
        hane: SioBridgeClient,
        tts: SioBridgeClient,
    ) -> Self {
        Self {
            vad: (st.vad_factory)(),
            st,
            handle,
            ws_tx,
            internal_tx,
            hane,
            tts,
            voice_output: true,
            state: VadState::Idle,
            leftover: Vec::new(),
            speech_frames: Vec::new(),
            pre_buffer: VecDeque::with_capacity(((PRE_SPEECH_PAD_MS / FRAME_MS) as usize).max(1)),
            silence_frames: 0,
            voiced_frames: 0,
            probe_start_ms: None,
            probe_frames: Vec::new(),
            turn_seq: 0,
            last_partial: String::new(),
            last_partial_raw: String::new(),
            current_sent_id: None,
            committed_turn_id: None,
            pending_chunks: Vec::new(),
            buffered_proactive: Vec::new(),
            surface_ext: SurfaceSpeechExtractor::default(),
            deep_ext: DeepSpeechExtractor::new(),
            splitter: StreamingSplitter::default(),
            tts_kind: "surface".into(),
            tts_queue: VecDeque::new(),
            tts_inflight: None,
            tts_next_idx: 0,
            tts_first_audio_sent: false,
            protected: false,
            ai_end_received: false,
            speech_done_sent: false,
            tts_by_idx: BTreeMap::new(),
            tts_playing: None,
            tts_last_finished: None,
            tts_pending_play: BTreeSet::new(),
            my_partial_pending: None,
            my_partial_lang: None,
            carry_text: String::new(),
            last_commit_text: String::new(),
            last_commit_at: None,
            last_commit_key: None,
            carry_turn_ids: BTreeSet::new(),
            carry_error_turns: BTreeSet::new(),
            protect_inflight: None,
            carry_snapshot: None,
            pending_context: String::new(),
            context_rev: 0,
            contexts_sent: BTreeMap::new(),
            turn_reply_lang: None,
            utt_speech_start_ms: None,
            last_trigger_ms: None,
            timeline_tick_armed: false,
        }
    }

    fn send_ws(&self, val: Value) {
        let _ = self.ws_tx.send(val);
    }

    fn sync_busy_flag(&self) {
        let busy = !self.handle.retired.load(Ordering::Relaxed)
            && (matches!(self.state, VadState::Speaking | VadState::ShortPause)
                || (self.committed_turn_id.is_some() && !self.ai_end_received)
                || self.tts_playing.is_some()
                || self.tts_inflight.is_some()
                || !self.tts_queue.is_empty()
                || !self.tts_pending_play.is_empty());
        self.handle.busy.store(busy, Ordering::Relaxed);
    }

    fn next_turn_id(&mut self) -> String {
        self.turn_seq += 1;
        let ts = chrono::Local::now().format("%Y%m%d-%H%M%S");
        format!("{ts}-{}", self.turn_seq)
    }

    fn reset_tts_for_new_turn(&mut self) {
        self.surface_ext.reset();
        self.deep_ext.reset();
        self.splitter.reset();
        self.tts_queue.clear();
        self.tts_inflight = None;
        self.tts_next_idx = 0;
        self.tts_first_audio_sent = false;
        self.protected = false;
        self.tts_by_idx.clear();
        self.tts_playing = None;
        self.tts_last_finished = None;
        self.tts_pending_play.clear();
        self.ai_end_received = false;
        self.speech_done_sent = false;
        self.turn_reply_lang = None;
        self.tts_kind = "surface".into();
        self.probe_start_ms = None;
        self.probe_frames.clear();
    }

    fn reset_utterance(&mut self) {
        self.speech_frames.clear();
        self.silence_frames = 0;
        self.voiced_frames = 0;
        self.state = VadState::Idle;
        self.last_partial.clear();
        self.last_partial_raw.clear();
        self.last_commit_at = None;
        self.pre_buffer.clear();
        self.vad.reset();
        self.my_partial_pending = None;
        self.my_partial_lang = None;
        self.probe_start_ms = None;
        self.probe_frames.clear();
    }

    fn long_pause_frames(&self) -> usize {
        let ms = if self.hane.is_connected() {
            LONG_PAUSE_MS
        } else {
            OFFLINE_PAUSE_MS
        };
        ((ms / FRAME_MS) as usize).max(1)
    }

    fn is_ai_speaking_now(&self) -> bool {
        self.tts_playing.is_some()
            || self.tts_inflight.is_some()
            || !self.tts_queue.is_empty()
            || !self.tts_pending_play.is_empty()
            || (self.committed_turn_id.is_some() && !self.ai_end_received)
    }

    fn gate_handle_probe(&mut self, frame: &[f32]) -> bool {
        let now = now_ms();
        let Some(start) = self.probe_start_ms else {
            self.probe_start_ms = Some(now);
            self.probe_frames = vec![frame.to_vec()];
            return false;
        };
        let elapsed = now - start;
        if elapsed < INTERRUPT_GATE_LOCK_MS {
            self.probe_frames.push(frame.to_vec());
            return false;
        }
        if elapsed <= INTERRUPT_GATE_UNLOCK_END_MS {
            return true;
        }
        self.probe_start_ms = Some(now);
        self.probe_frames = vec![frame.to_vec()];
        false
    }

    fn compute_my_partial(&mut self) -> Option<String> {
        if let Some(playing) = &self.tts_playing
            && playing.duration > 0.0
            && !playing.text.is_empty()
        {
            let lang = detect_lang(&playing.text);
            let win = if lang == "JAPANESE" { 6 } else { 4 };
            let elapsed = (now_ms() - playing.start_ms) as f64 / 1000.0;
            let ratio = (elapsed / playing.duration).clamp(0.0, 1.0);
            if lang == "ENGLISH" {
                let words: Vec<&str> = playing.text.split_whitespace().collect();
                if !words.is_empty() {
                    self.my_partial_lang = Some(lang);
                    let k = (ratio * words.len() as f64).round() as usize;
                    let start = k.saturating_sub(win);
                    let end = if k < win {
                        words.len().min(start + win)
                    } else {
                        k
                    };
                    return Some(words[start..end].join(" "));
                }
            } else {
                let chars: Vec<char> = playing
                    .text
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect();
                if !chars.is_empty() {
                    self.my_partial_lang = Some(lang);
                    let k = (ratio * chars.len() as f64).round() as usize;
                    let start = k.saturating_sub(win);
                    let end = if k < win {
                        chars.len().min(start + win)
                    } else {
                        k
                    };
                    return Some(chars[start..end].iter().collect());
                }
            }
        }
        if let Some((text, _)) = &self.tts_last_finished
            && !text.is_empty()
        {
            let lang = detect_lang(text);
            let win = if lang == "JAPANESE" { 6 } else { 4 };
            self.my_partial_lang = Some(lang);
            if lang == "ENGLISH" {
                let words: Vec<&str> = text.split_whitespace().collect();
                let start = words.len().saturating_sub(win);
                return Some(words[start..].join(" "));
            } else {
                let chars: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
                let start = chars.len().saturating_sub(win);
                return Some(chars[start..].iter().collect());
            }
        }
        None
    }

    async fn feed_pcm(&mut self, bytes: &[u8]) {
        self.leftover.extend_from_slice(bytes);
        while self.leftover.len() >= FRAME_BYTES {
            let chunk: Vec<u8> = self.leftover.drain(..FRAME_BYTES).collect();
            let mut frame = Vec::with_capacity(FRAME_SAMPLES);
            for pair in chunk.as_chunks::<2>().0 {
                let s = i16::from_le_bytes([pair[0], pair[1]]);
                frame.push(s as f32 / 32768.0);
            }
            self.on_frame(frame).await;
        }
    }

    async fn on_frame(&mut self, frame: Vec<f32>) {
        let prob = self.vad.speech_prob(&frame);
        let is_speech = if self.state == VadState::Idle {
            prob >= VAD_POS_THRESHOLD
        } else {
            prob >= VAD_NEG_THRESHOLD
        };

        if is_speech {
            match self.state {
                VadState::Idle => {
                    if self.protected
                        && self.is_ai_speaking_now()
                        && !self.gate_handle_probe(&frame)
                    {
                        return;
                    }
                    if self.protected && self.is_ai_speaking_now() {
                        self.my_partial_pending = self.compute_my_partial();
                    }
                    let stashed_probe = std::mem::take(&mut self.probe_frames);
                    let probe_start = self.probe_start_ms.take();
                    self.state = VadState::Speaking;
                    self.voiced_frames = 0;
                    let ts = now_ms();
                    self.utt_speech_start_ms = Some(probe_start.unwrap_or(ts));
                    self.last_trigger_ms = None;
                    if let Some(tid) = self.committed_turn_id.clone() {
                        let waiting_reply = !self.ai_end_received
                            && !self.tts_first_audio_sent
                            && self.tts_playing.is_none()
                            && self.tts_inflight.is_none();
                        if !waiting_reply {
                            self.tl_supersede(&tid, ts, self.protected, self.is_ai_speaking_now());
                            self.committed_turn_id = None;
                            self.reset_tts_for_new_turn();
                            self.buffered_proactive.clear();
                        }
                    } else {
                        self.reset_tts_for_new_turn();
                        self.buffered_proactive.clear();
                    }
                    while let Some(pf) = self.pre_buffer.pop_front() {
                        self.speech_frames.push(pf);
                    }
                    self.speech_frames.extend(stashed_probe);
                    self.send_ws(json!({"type": "speech_start", "ts": ts}));
                }
                VadState::ShortPause => {
                    self.state = VadState::Speaking;
                    self.last_partial.clear();
                    self.last_partial_raw.clear();
                    self.current_sent_id = None;
                    self.pending_chunks.clear();
                    self.send_ws(json!({"type": "cancel", "ts": now_ms()}));
                }
                VadState::PostCommit => {
                    let was_protected = self.protected;
                    let ts = now_ms();
                    let waiting_reply = self.committed_turn_id.is_some()
                        && !self.ai_end_received
                        && !self.tts_first_audio_sent
                        && self.tts_playing.is_none()
                        && self.tts_inflight.is_none();
                    if let Some(tid) = self.committed_turn_id.clone()
                        && !waiting_reply
                    {
                        self.tl_supersede(&tid, ts, was_protected, self.is_ai_speaking_now());
                    }
                    let clear_prev = was_protected
                        || self.ai_end_received
                        || self.tts_first_audio_sent
                        || self.committed_turn_id.is_none()
                        || self
                            .last_commit_at
                            .is_some_and(|t| t.elapsed() > Duration::from_millis(1200))
                        || (self.speech_frames.len() as f64) * FRAME_MS / 1000.0 > 8.0;
                    if clear_prev {
                        self.utt_speech_start_ms = Some(ts);
                        self.last_trigger_ms = None;
                        if was_protected && self.is_ai_speaking_now() {
                            self.my_partial_pending = self.compute_my_partial();
                        }
                        self.speech_frames.clear();
                        self.voiced_frames = 0;
                        self.vad.reset();
                        while let Some(pf) = self.pre_buffer.pop_front() {
                            self.speech_frames.push(pf);
                        }
                    } else {
                        self.pre_buffer.clear();
                    }
                    if !waiting_reply {
                        self.committed_turn_id = None;
                        self.reset_tts_for_new_turn();
                        self.buffered_proactive.clear();
                        self.pending_chunks.clear();
                    }
                    self.last_partial.clear();
                    self.last_partial_raw.clear();
                    self.state = VadState::Speaking;
                    self.send_ws(json!({
                        "type": "speech_start",
                        "ts": ts,
                        "continuation": !clear_prev,
                    }));
                }
                VadState::Speaking => {}
            }
            self.silence_frames = 0;
            self.voiced_frames += 1;
            self.speech_frames.push(frame);
        } else {
            match self.state {
                VadState::Idle => {
                    let max_pad = ((PRE_SPEECH_PAD_MS / FRAME_MS) as usize).max(1);
                    if self.pre_buffer.len() >= max_pad {
                        self.pre_buffer.pop_front();
                    }
                    self.pre_buffer.push_back(frame);
                    self.probe_start_ms = None;
                    self.probe_frames.clear();
                }
                VadState::Speaking => {
                    self.speech_frames.push(frame);
                    self.silence_frames += 1;
                    if self.silence_frames >= REDEMPTION_FRAMES {
                        self.state = VadState::ShortPause;
                        let trig = now_ms();
                        self.last_trigger_ms = Some(trig);
                        if self.voiced_frames >= MIN_VOICED_FRAMES {
                            self.do_partial(trig).await;
                        }
                    }
                }
                VadState::ShortPause => {
                    self.speech_frames.push(frame);
                    self.silence_frames += 1;
                    if self.silence_frames >= self.long_pause_frames() {
                        let online = self.hane.is_connected();
                        let committed = self.do_commit(None).await;
                        if online && committed {
                            self.state = VadState::PostCommit;
                        } else {
                            self.reset_utterance();
                        }
                    }
                }
                VadState::PostCommit => {
                    self.speech_frames.push(frame);
                    self.silence_frames += 1;
                }
            }
        }

        if (self.speech_frames.len() as f64) * FRAME_MS / 1000.0 > MAX_UTTERANCE_SEC {
            if self.state != VadState::PostCommit {
                if self.state == VadState::Speaking {
                    self.last_partial.clear();
                    self.last_partial_raw.clear();
                }
                let cut = (self.state == VadState::Speaking).then(now_ms);
                self.do_commit(cut).await;
            }
            let committed_text = if self.last_commit_text.is_empty() {
                self.last_partial.clone()
            } else {
                self.last_commit_text.clone()
            };
            let substituted =
                self.my_partial_pending.is_some() && is_trivial_utterance(&committed_text);
            let durable = self.protected
                || (self.protect_inflight.is_some()
                    && self.protect_inflight == self.committed_turn_id);
            if self.hane.is_connected() && !substituted {
                let updated = note_force_commit(&self.carry_text, &committed_text, durable);
                if updated != self.carry_text {
                    self.carry_text = updated;
                    if let Some(tid) = self.committed_turn_id.clone() {
                        self.carry_turn_ids.insert(tid);
                    }
                }
            }
            self.reset_utterance();
        }
        self.sync_busy_flag();
    }

    async fn run_asr(&self) -> (String, String, i64, Option<String>) {
        if self.voiced_frames < MIN_VOICED_FRAMES {
            return (String::new(), String::new(), 0, None);
        }
        // Keep trailing pause padding compact (~200 ms) so ASR never transcribes long dead air.
        let trim_tail = self.silence_frames.saturating_sub(6);
        let active_len = self.speech_frames.len().saturating_sub(trim_tail);
        if active_len < 6 {
            return (String::new(), String::new(), 0, None);
        }
        let mut flat = Vec::with_capacity(active_len * FRAME_SAMPLES);
        for f in &self.speech_frames[..active_len] {
            flat.extend_from_slice(f);
        }
        let t0 = Instant::now();
        match self.st.asr.transcribe(&flat, "auto").await {
            Ok((clean, raw)) => (clean, raw, t0.elapsed().as_millis() as i64, None),
            Err(err) => {
                eprintln!("[speech] ASR transcribe failed: {err}");
                (
                    String::new(),
                    String::new(),
                    t0.elapsed().as_millis() as i64,
                    Some(err),
                )
            }
        }
    }

    async fn do_partial(&mut self, trigger_ms: i64) {
        if self.speech_frames.is_empty() {
            return;
        }
        // Lightweight non-blocking partial indicator: keeps the WebSocket audio loop
        // responsive and avoids burning ASR quota on mid-sentence pauses.
        if !matches!(self.state, VadState::ShortPause | VadState::Speaking) {
            return;
        }
        self.send_ws(json!({
            "type": "partial",
            "text": "…",
            "raw": "",
            "ts": now_ms(),
            "trigger_ms": trigger_ms,
            "asr_ms": 0,
        }));
    }

    fn duplicate_commit(&mut self, text: &str) -> bool {
        let key: String = text
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect();
        if key.is_empty() {
            return false;
        }
        let now = Instant::now();
        if let Some((prev, at)) = &self.last_commit_key
            && prev == &key
            && now.duration_since(*at).as_secs_f64() <= DUPLICATE_COMMIT_S
        {
            return true;
        }
        self.last_commit_key = Some((key, now));
        false
    }

    async fn do_commit(&mut self, cut_ms: Option<i64>) -> bool {
        if self.speech_frames.is_empty() {
            return false;
        }
        let mut text = self.last_partial.clone();
        let mut raw = self.last_partial_raw.clone();
        let reuse_id = self.current_sent_id.clone();
        self.last_commit_text = text.clone();

        if !text.is_empty() && reuse_id.is_some() && self.duplicate_commit(&text) {
            self.send_ws(json!({"type": "commit", "text": "", "raw": raw, "ts": now_ms()}));
            return false;
        }
        if !text.is_empty()
            && let Some(rid) = reuse_id
        {
            self.committed_turn_id = Some(rid.clone());
            self.consume_context(&rid);
            self.hane.emit("commit", &json!({"turn_id": rid}));
            self.reset_tts_for_new_turn();
            let cms = now_ms();
            self.tl_open_voice_round(&rid, cms, true, cut_ms, None);
            self.send_ws(
                json!({"type": "commit", "text": text, "raw": raw, "turn_id": rid, "ts": cms}),
            );
            let pending = std::mem::take(&mut self.pending_chunks);
            for (ev, data) in pending {
                self.handle_committed_event(&ev, &rid, data).await;
            }
            return true;
        }

        let mut fresh_ms = None;
        let mut asr_err = None;
        if text.is_empty() {
            let (t, r, _, err) = self.run_asr().await;
            fresh_ms = Some(now_ms());
            text = t;
            raw = r;
            asr_err = err;
            self.last_commit_text = text.clone();
        }
        if is_trivial_utterance(&text) && self.my_partial_pending.is_none() {
            text.clear();
        }
        if !text.is_empty() && self.duplicate_commit(&text) {
            text.clear();
        }
        if !text.is_empty() {
            let cms = now_ms();
            if let Some(prev_tid) = self.committed_turn_id.clone() {
                self.tl_supersede(&prev_tid, cms, false, self.is_ai_speaking_now());
            }
            let tid = self.next_turn_id();
            self.committed_turn_id = Some(tid.clone());
            self.current_sent_id = Some(tid.clone());
            self.last_commit_at = Some(Instant::now());
            self.pending_chunks.clear();
            self.reset_tts_for_new_turn();
            self.tl_open_voice_round(&tid, cms, false, cut_ms, fresh_ms);
            self.send_ws(
                json!({"type": "commit", "text": text, "raw": raw, "turn_id": tid, "ts": cms}),
            );
            let mut for_hane = self.maybe_substitute_noise(&text);
            if for_hane == text && !self.carry_text.is_empty() {
                for_hane = with_carry(&self.carry_text, &text);
                self.carry_turn_ids.insert(tid.clone());
            }
            self.send_hane_message(&for_hane, &tid, true, false, false)
                .await;
            true
        } else {
            if let Some(err) = asr_err {
                self.send_ws(json!({
                    "type": "ai_error",
                    "message": format!("Mic transcription error: {err}")
                }));
            }
            self.send_ws(json!({"type": "commit", "text": "", "raw": raw, "ts": now_ms()}));
            false
        }
    }

    fn maybe_substitute_noise(&self, text: &str) -> String {
        if self.my_partial_pending.is_some() && is_trivial_utterance(text) {
            match self.my_partial_lang.unwrap_or("CHINESE") {
                "ENGLISH" => "(Some noise interrupted you.)".into(),
                "JAPANESE" => "（雑音が入って遮ってしまいました）".into(),
                _ => "（有一些噪音打断你了）".into(),
            }
        } else {
            text.to_string()
        }
    }

    async fn send_hane_message(
        &mut self,
        raw_text: &str,
        turn_id: &str,
        apply_stt_map: bool,
        deep_only: bool,
        speculative: bool,
    ) {
        if !self.hane.is_connected() {
            return;
        }
        let mut text = if apply_stt_map {
            self.st.wordmap.apply(raw_text, "stt")
        } else {
            raw_text.to_string()
        };
        if !deep_only && !text.is_empty() {
            self.st.vision.note_user_lang(detect_lang(&text));
            self.st.vision.refresh_for_turn(&self.st.http).await;
            let suffix = self.st.vision.suffix_for(&text);
            if !suffix.is_empty() {
                text.push_str(&suffix);
            }
        }
        let mut payload = json!({
            "text": text,
            "turn_id": turn_id,
            "context": self.pending_context,
            "origin": {
                "platform": "web",
                "audience": "owner",
                "speaker": {"id": "owner", "name": "", "owner": true},
                "remember": true,
            },
        });
        if let Some(obj) = payload.as_object_mut() {
            if speculative {
                obj.insert("speculative".into(), json!(true));
            }
            if !self.voice_output {
                obj.insert("voice".into(), json!(false));
            }
            if let Some(mp) = &self.my_partial_pending {
                obj.insert("my_partial".into(), json!(mp));
            }
        }
        self.contexts_sent.insert(
            turn_id.to_string(),
            (self.context_rev, self.pending_context.clone()),
        );
        while self.contexts_sent.len() > 100 {
            if let Some(first) = self.contexts_sent.keys().next().cloned() {
                self.contexts_sent.remove(&first);
            }
        }
        self.hane
            .emit(if deep_only { "inject" } else { "message" }, &payload);
        if self.committed_turn_id.as_deref() == Some(turn_id) {
            self.consume_context(turn_id);
        }
    }

    fn consume_context(&mut self, turn_id: &str) {
        if let Some((rev, ctx)) = self.contexts_sent.remove(turn_id)
            && rev == self.context_rev
            && !ctx.is_empty()
        {
            self.pending_context.clear();
            self.send_ws(json!({"type": "context_status", "queued": false, "turn_id": turn_id}));
        }
    }

    async fn handle_text(&mut self, data: Value) {
        let kind = data.get("type").and_then(Value::as_str).unwrap_or("text");
        let text = data
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if text.is_empty() {
            return;
        }
        if text.chars().count() > 12000 {
            self.send_ws(
                json!({"type": "ai_error", "message": "Message exceeds 12,000 characters."}),
            );
            return;
        }
        if !self.hane.is_connected() {
            self.send_ws(
                json!({"type": "ai_error", "message": "Brain disconnected. Reconnect the chat."}),
            );
            return;
        }
        let speaking = self.is_ai_speaking_now();
        let partial = if speaking {
            self.compute_my_partial()
        } else {
            None
        };
        if let Some(cid) = self.committed_turn_id.clone() {
            self.tl_supersede(&cid, now_ms(), self.protected, speaking);
        }
        self.reset_utterance();
        self.leftover.clear();
        self.reset_tts_for_new_turn();
        self.buffered_proactive.clear();
        self.my_partial_pending = partial;
        let tid = self.next_turn_id();
        self.committed_turn_id = Some(tid.clone());
        self.current_sent_id = Some(tid.clone());
        self.pending_chunks.clear();
        let cms = now_ms();
        if let Ok(mut tl) = self.st.timeline.lock() {
            tl.open_round(
                &tid,
                OpenRound {
                    origin: "user",
                    input_kind: if kind == "inject" { "inject" } else { "text" },
                    marks: RoundMarks {
                        commit_ms: Some(cms),
                        ..Default::default()
                    },
                    origin_info: None,
                    forced: false,
                    begin_ms: None,
                },
            );
        }
        self.arm_timeline_tick();
        self.send_ws(
            json!({"type":"commit","text":text,"raw":text,"turn_id":tid,"ts":cms,"input":kind}),
        );
        let mut text_for_hane = text.clone();
        if kind != "inject" && !self.carry_text.is_empty() {
            let mapped = self.st.wordmap.apply(&self.carry_text, "stt");
            text_for_hane = with_carry(&mapped, &text);
            self.carry_turn_ids.insert(tid.clone());
        }
        self.send_hane_message(&text_for_hane, &tid, false, kind == "inject", false)
            .await;
        self.sync_busy_flag();
    }

    async fn on_brain_event(&mut self, event: String, data: Value) {
        let Some(turn_id) = data
            .get("turn_id")
            .and_then(Value::as_str)
            .map(String::from)
        else {
            if event == "call_receipt" {
                if let Ok(mut tl) = self.st.timeline.lock() {
                    tl.add_receipt(data);
                }
                self.arm_timeline_tick();
            } else if event == "error" {
                let mut d = data;
                if let Some(obj) = d.as_object_mut() {
                    obj.insert("type".into(), json!("ai_error"));
                }
                self.send_ws(d);
            }
            return;
        };
        if event == "call_receipt" {
            if let Ok(mut tl) = self.st.timeline.lock() {
                tl.add_receipt(data);
            }
            self.arm_timeline_tick();
            return;
        }
        if self.committed_turn_id.as_deref() == Some(turn_id.as_str()) {
            self.handle_committed_event(&event, &turn_id, data).await;
        } else if self.current_sent_id.as_deref() == Some(turn_id.as_str()) {
            self.pending_chunks.push((event, data));
        } else if let Some((_, list)) = self
            .buffered_proactive
            .iter_mut()
            .find(|(id, _)| id == &turn_id)
        {
            list.push((event, data));
        } else if event == "begin" && data.get("proactive").and_then(Value::as_bool) == Some(true) {
            if self.tts_playing.is_some()
                || self.tts_inflight.is_some()
                || !self.tts_queue.is_empty()
            {
                self.buffered_proactive
                    .push((turn_id, vec![("begin".into(), data)]));
                return;
            }
            if let Some(prev) = self.committed_turn_id.clone()
                && let Ok(mut tl) = self.st.timeline.lock()
            {
                tl.finalize(&prev);
            }
            self.committed_turn_id = Some(turn_id.clone());
            self.current_sent_id = None;
            self.pending_chunks.clear();
            self.reset_tts_for_new_turn();
            self.handle_committed_event("begin", &turn_id, data).await;
        }
        self.sync_busy_flag();
    }

    async fn handle_committed_event(&mut self, event: &str, turn_id: &str, data: Value) {
        if event == "error" {
            self.carry_error_turns.insert(turn_id.to_string());
            if let Some((snap_tid, snap_text)) = self.carry_snapshot.take()
                && snap_tid == turn_id
            {
                self.carry_text = with_carry(&snap_text, &self.carry_text);
            }
            if let Ok(mut tl) = self.st.timeline.lock() {
                tl.note_error(turn_id);
            }
            self.arm_timeline_tick();
        } else if event == "end"
            && self
                .carry_snapshot
                .as_ref()
                .is_some_and(|(t, _)| t == turn_id)
            && !self.carry_error_turns.contains(turn_id)
        {
            self.carry_snapshot = None;
        }

        match event {
            "surface_chunk" => {
                if let Ok(mut tl) = self.st.timeline.lock() {
                    tl.note_phase(turn_id, "surface");
                }
                let text = data.get("text").and_then(Value::as_str).unwrap_or("");
                let parts = self.surface_ext.feed(text);
                if self.emit_speech_parts("surface", turn_id, parts) {
                    self.pump_tts_queue();
                }
            }
            "deep_chunk" => {
                if let Ok(mut tl) = self.st.timeline.lock() {
                    tl.note_phase(turn_id, "deep");
                }
                self.tts_kind = "deep".into();
                let text = data.get("text").and_then(Value::as_str).unwrap_or("");
                let parts = self.deep_ext.feed(text);
                if self.emit_speech_parts("deep", turn_id, parts) {
                    self.pump_tts_queue();
                }
            }
            "surface_done" => {
                let tail = self.surface_ext.flush();
                let mut produced = self.emit_speech_parts("surface", turn_id, tail);
                let emo = self.surface_ext.current_emotion_key();
                if self.flush_splitter_with_tone(&emo) {
                    produced = true;
                }
                self.tts_kind = "deep".into();
                if produced {
                    self.pump_tts_queue();
                }
                self.note_reply_lang(&data);
                self.arm_deep_blurt(&data);
                let mut out = data;
                if let Some(obj) = out.as_object_mut() {
                    obj.remove("recall");
                    obj.insert("type".into(), json!("ai_surface_done"));
                    obj.insert(
                        "surface_tts_done".into(),
                        json!(!self.surface_tts_pending()),
                    );
                }
                self.send_ws(out);
            }
            "deep_done" => {
                self.tts_kind = "deep".into();
                let tail = self.deep_ext.flush();
                let mut produced = self.emit_speech_parts("deep", turn_id, tail);
                let emo = self
                    .deep_ext
                    .current_emotion_key()
                    .unwrap_or_else(|| "casual_neutral".into());
                if self.flush_splitter_with_tone(&emo) {
                    produced = true;
                }
                if produced {
                    self.pump_tts_queue();
                }
                let deep_tts_pending = self.tts_inflight.as_ref().is_some_and(|i| i.kind == "deep")
                    || self.tts_queue.iter().any(|q| q.kind == "deep");
                let mut out = data;
                if let Some(obj) = out.as_object_mut() {
                    obj.insert("type".into(), json!("ai_deep_done"));
                    obj.insert("deep_tts_done".into(), json!(!deep_tts_pending));
                }
                self.send_ws(out);
            }
            "end" => {
                let s_tail = self.surface_ext.flush();
                if !s_tail.is_empty() {
                    self.emit_speech_parts("surface", turn_id, s_tail);
                }
                let d_tail = self.deep_ext.flush();
                if !d_tail.is_empty() {
                    self.emit_speech_parts("deep", turn_id, d_tail);
                }
                let res_tone = self
                    .deep_ext
                    .current_emotion_key()
                    .unwrap_or_else(|| self.surface_ext.current_emotion_key());
                self.flush_splitter_with_tone(&res_tone);
                self.ai_end_received = true;
                if let Ok(mut tl) = self.st.timeline.lock() {
                    tl.mark_ai_end(turn_id, now_ms());
                }
                self.arm_timeline_tick();
                if !self.protected {
                    self.protect_turn(turn_id).await;
                }
                let mut out = data;
                if let Some(obj) = out.as_object_mut() {
                    obj.insert("type".into(), json!("ai_end"));
                }
                self.send_ws(out);
                self.pump_tts_queue();
                self.maybe_send_speech_done().await;
            }
            other => {
                if other == "begin" {
                    self.note_reply_lang(&data);
                    if let Ok(mut tl) = self.st.timeline.lock()
                        && !tl.has_round(turn_id)
                    {
                        tl.open_round(
                            turn_id,
                            OpenRound {
                                origin: data
                                    .get("origin")
                                    .and_then(Value::as_str)
                                    .unwrap_or("reflection"),
                                input_kind: if data.get("proactive").and_then(Value::as_bool)
                                    == Some(true)
                                {
                                    "proactive"
                                } else {
                                    "text"
                                },
                                marks: RoundMarks::default(),
                                origin_info: data.get("origin_info").cloned(),
                                forced: false,
                                begin_ms: Some(now_ms()),
                            },
                        );
                    }
                    self.arm_timeline_tick();
                }
                let mut out = data;
                if let Some(obj) = out.as_object_mut() {
                    obj.insert("type".into(), json!(format!("ai_{other}")));
                }
                self.send_ws(out);
            }
        }
    }

    fn note_reply_lang(&mut self, data: &Value) {
        if let Some(l) = data.get("reply_lang").and_then(Value::as_str)
            && matches!(l, "zh" | "en" | "ja" | "hi")
        {
            self.turn_reply_lang = Some(l.to_string());
        }
    }

    fn arm_deep_blurt(&mut self, data: &Value) {
        let mode = data.get("mode").and_then(Value::as_str).unwrap_or("");
        let reply = data
            .get("reply")
            .and_then(Value::as_str)
            .unwrap_or_else(|| self.surface_ext.reply_text())
            .trim();
        if matches!(mode, "say+think" | "think") && !reply.is_empty() {
            let _ = self.deep_ext.set_blurt(Some(reply));
        }
    }

    fn surface_tts_pending(&self) -> bool {
        self.tts_inflight
            .as_ref()
            .is_some_and(|i| i.kind == "surface")
            || self.tts_queue.iter().any(|q| q.kind == "surface")
    }

    fn surface_last_item(&self, kind: &str) -> bool {
        kind == "surface"
            && self.tts_kind == "deep"
            && !self.tts_queue.iter().any(|q| q.kind == "surface")
    }

    fn emit_speech_parts(
        &mut self,
        kind: &str,
        turn_id: &str,
        parts: Vec<(String, String)>,
    ) -> bool {
        let mut produced = false;
        for (emotion_key, delta) in parts {
            if delta.is_empty() {
                continue;
            }
            if let Some(sfx_name) = parse_sfx_delta(&delta) {
                for s in self.splitter.flush() {
                    self.tts_queue.push_back(QueuedTts {
                        emotion: emotion_key.clone(),
                        sentence: Some(s),
                        sfx_name: None,
                        kind: self.tts_kind.clone(),
                    });
                }
                self.tts_queue.push_back(QueuedTts {
                    emotion: emotion_key,
                    sentence: None,
                    sfx_name: Some(sfx_name.to_string()),
                    kind: self.tts_kind.clone(),
                });
                produced = true;
                continue;
            }
            self.send_ws(json!({
                "type": format!("ai_{kind}_chunk"),
                "turn_id": turn_id,
                "text": delta,
                "emotion": emotion_key,
            }));
            for s in self.splitter.feed(&delta) {
                self.tts_queue.push_back(QueuedTts {
                    emotion: emotion_key.clone(),
                    sentence: Some(s),
                    sfx_name: None,
                    kind: self.tts_kind.clone(),
                });
                produced = true;
            }
            if delta == "\n" {
                for s in self.splitter.flush() {
                    self.tts_queue.push_back(QueuedTts {
                        emotion: emotion_key.clone(),
                        sentence: Some(s),
                        sfx_name: None,
                        kind: self.tts_kind.clone(),
                    });
                    produced = true;
                }
            }
        }
        produced
    }

    fn flush_splitter_with_tone(&mut self, tone_key: &str) -> bool {
        let residue = self.splitter.flush();
        if residue.is_empty() {
            return false;
        }
        for s in residue {
            self.tts_queue.push_back(QueuedTts {
                emotion: tone_key.to_string(),
                sentence: Some(s),
                sfx_name: None,
                kind: self.tts_kind.clone(),
            });
        }
        true
    }

    fn pump_tts_queue(&mut self) {
        loop {
            if self.tts_inflight.is_some() {
                return;
            }
            let Some(tid) = self.committed_turn_id.clone() else {
                self.tts_queue.clear();
                return;
            };
            let use_native_sio = self.tts.is_connected();
            let (or_on, or_model, _) = self.st.openrouter_tts_config();
            let or_key = (!use_native_sio && or_on)
                .then(|| self.st.openrouter_api_key())
                .flatten();
            let use_openrouter = !use_native_sio && or_key.is_some();
            if !self.voice_output || (!use_native_sio && !use_openrouter) {
                self.tts_queue.clear();
                return;
            }
            let Some(item) = pop_next_tts_item(&mut self.tts_queue, use_openrouter, 220) else {
                return;
            };
            if let Some(sfx_name) = item.sfx_name {
                self.dispatch_sfx(&tid, &sfx_name, &item.emotion, &item.kind);
                continue;
            }
            let sentence = item.sentence.unwrap_or_default();
            if !sentence.chars().any(|c| c.is_alphanumeric()) {
                continue;
            }
            let spoken_mapped = self.st.wordmap.apply(&sentence, "tts");
            let detected_chunk_lang = detect_lang(&spoken_mapped);
            let spoken = if use_native_sio && contains_devanagari(&spoken_mapped) {
                transliterate_devanagari_to_roman(&spoken_mapped)
            } else {
                spoken_mapped
            };
            let idx = self.tts_next_idx;
            self.tts_next_idx += 1;
            let tts_turn_id = format!("{tid}-{idx}");
            let task_id = Uuid::new_v4().to_string();
            let sent_ms = now_ms();
            let emo_for_req = item.emotion.clone();
            let inflight = InflightTts {
                task_id: task_id.clone(),
                tts_turn_id: tts_turn_id.clone(),
                idx,
                sentence,
                emotion: item.emotion,
                kind: item.kind.clone(),
                provider: if use_native_sio {
                    "sio".into()
                } else {
                    "openrouter".into()
                },
            };
            self.tts_inflight = Some(inflight);
            if let Ok(mut tl) = self.st.timeline.lock() {
                tl.note_tts_request(&tid, idx, Some(&item.kind), sent_ms);
            }
            self.arm_timeline_tick();
            if use_native_sio {
                let raw_tts_text = prefix_emotion(Some(&emo_for_req), &format!(".{spoken}"));
                let va = self.st.voice_adapter.live_state();
                let (tts_text, char_id) = if va.enabled {
                    (remap_leading_tag(&raw_tts_text, &va.map), va.voice)
                } else {
                    (raw_tts_text, self.st.tts_character_id.clone())
                };
                let lang_opt = match detected_chunk_lang {
                    "ENGLISH" | "HINDI" => Some("English"),
                    "JAPANESE" => Some("Japanese"),
                    "CHINESE" => Some("Chinese"),
                    _ => match self.turn_reply_lang.as_deref() {
                        Some("zh") => Some("Chinese"),
                        Some("en") | Some("hi") => Some("English"),
                        Some("ja") => Some("Japanese"),
                        _ => None,
                    },
                };
                let mut payload = json!({
                    "task_id": task_id,
                    "turn_id": tts_turn_id,
                    "text": tts_text,
                    "character_id": char_id,
                    "audio_format": self.st.tts_audio_format,
                });
                if let Some(l) = lang_opt
                    && let Some(obj) = payload.as_object_mut()
                {
                    obj.insert("language".into(), json!(l));
                }
                self.tts.emit("tts_request_gateway", &payload);
            } else if let Some(api_key) = or_key {
                let http = self.st.http.clone();
                let tx_or = self.internal_tx.clone();
                let tid_task = task_id.clone();
                let model = or_model;
                let or_voice = self.st.openrouter_tts_voice();
                let spoken_clean = spoken;
                tokio::spawn(async move {
                    let ev = match openrouter_tts_say(
                        &http,
                        &api_key,
                        &model,
                        Some(&or_voice),
                        &spoken_clean,
                        Some(&emo_for_req),
                    )
                    .await
                    {
                        Ok(mut data) => {
                            if let Some(obj) = data.as_object_mut() {
                                obj.insert("task_id".into(), json!(tid_task));
                            }
                            DialogInternalMsg::TtsEvent {
                                event: "audio_ready".into(),
                                data,
                            }
                        }
                        Err(err) => DialogInternalMsg::TtsEvent {
                            event: "error".into(),
                            data: json!({"task_id": tid_task, "error": err}),
                        },
                    };
                    let _ = tx_or.send(ev);
                });
            }

            let (mut first_audio_ms, mut sentence_ms) = read_tts_timeouts_ms(&self.st.paths.root);
            if use_native_sio && is_loopback_url(&self.st.current_tts_url()) {
                first_audio_ms = first_audio_ms.max(4_000);
                sentence_ms = sentence_ms.max(75_000);
            }
            let tx = self.internal_tx.clone();
            let tid_copy = tid.clone();
            let task_copy = task_id.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(sentence_ms)).await;
                let _ = tx.send(DialogInternalMsg::InflightTimeout {
                    task_id: task_copy,
                    turn_id: tid_copy,
                });
            });
            if !self.tts_first_audio_sent {
                let tx2 = self.internal_tx.clone();
                let tid_copy2 = tid;
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(first_audio_ms)).await;
                    let _ = tx2.send(DialogInternalMsg::FirstAudioProtect(tid_copy2));
                });
            }
            return;
        }
    }

    fn dispatch_sfx(&mut self, tid: &str, name: &str, emotion: &str, kind: &str) {
        let Some(filename) = self.st.sfx.resolve_sfx(Some(name), Some(emotion)) else {
            return;
        };
        let idx = self.tts_next_idx;
        self.tts_next_idx += 1;
        let tts_turn_id = format!("{tid}-{idx}");
        self.tts_by_idx.insert(
            idx,
            SentenceMeta {
                text: String::new(),
                duration: 0.0,
                is_sfx: true,
            },
        );
        self.tts_pending_play.insert(idx);
        if let Ok(mut tl) = self.st.timeline.lock() {
            tl.note_sfx(tid, idx, Some(kind), now_ms());
        }
        self.arm_timeline_tick();
        self.send_ws(json!({
            "type": "tts_sfx",
            "turn_id": tts_turn_id,
            "idx": idx,
            "file": filename,
            "kind": kind,
            "surface_last": self.surface_last_item(kind),
            "pause_after": 0.0,
        }));
        if !self.tts_first_audio_sent {
            self.tts_first_audio_sent = true;
            let tx = self.internal_tx.clone();
            let tid_c = tid.to_string();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(400)).await;
                let _ = tx.send(DialogInternalMsg::FirstAudioProtect(tid_c));
            });
        }
    }

    async fn on_tts_event(&mut self, event: String, data: Value) {
        let task_id = data.get("task_id").and_then(Value::as_str).unwrap_or("");
        let Some(inflight) = self.tts_inflight.as_ref() else {
            return;
        };
        if inflight.task_id != task_id {
            return;
        }
        if event == "task_queued" {
            return;
        }
        let inflight = match self.tts_inflight.take() {
            Some(i) => i,
            None => return,
        };
        let hane_tid = inflight
            .tts_turn_id
            .rsplit_once('-')
            .map_or(inflight.tts_turn_id.as_str(), |(h, _)| h)
            .to_string();
        let is_current = self.committed_turn_id.as_deref() == Some(hane_tid.as_str());

        if event == "error" {
            if let Ok(mut tl) = self.st.timeline.lock() {
                tl.note_tts_failed(&hane_tid, inflight.idx);
            }
            self.arm_timeline_tick();
            if is_current {
                let err = data
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                self.send_ws(json!({
                    "type": "tts_error",
                    "turn_id": inflight.tts_turn_id,
                    "idx": inflight.idx,
                    "error": err,
                    "kind": inflight.kind,
                    "surface_last": self.surface_last_item(&inflight.kind),
                }));
            }
            self.pump_tts_queue();
            return;
        }

        if !is_current {
            self.pump_tts_queue();
            return;
        }
        let Some(audio_b64) = data.get("audio").and_then(Value::as_str) else {
            self.pump_tts_queue();
            return;
        };
        let dur = data
            .get("audio_duration")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let recv_ms = now_ms();
        if let Ok(mut tl) = self.st.timeline.lock() {
            tl.note_tts_audio(&hane_tid, inflight.idx, recv_ms, dur);
        }
        self.arm_timeline_tick();
        self.tts_pending_play.insert(inflight.idx);
        self.tts_by_idx.insert(
            inflight.idx,
            SentenceMeta {
                text: inflight.sentence.clone(),
                duration: dur,
                is_sfx: false,
            },
        );
        self.st.vision.note_her_speech(&inflight.sentence);
        let pause = pause_after(Some(&inflight.emotion), detect_lang(&inflight.sentence));
        self.send_ws(json!({
            "type": "tts_audio",
            "turn_id": inflight.tts_turn_id,
            "idx": inflight.idx,
            "text": inflight.sentence,
            "emotion": inflight.emotion,
            "kind": inflight.kind,
            "provider": inflight.provider,
            "surface_last": self.surface_last_item(&inflight.kind),
            "pause_after": pause,
            "audio_format": data.get("audio_format").and_then(Value::as_str).unwrap_or(&self.st.tts_audio_format),
            "audio_duration": dur,
            "audio_b64": audio_b64,
        }));
        if !self.tts_first_audio_sent {
            self.tts_first_audio_sent = true;
            let tx = self.internal_tx.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(400)).await;
                let _ = tx.send(DialogInternalMsg::FirstAudioProtect(hane_tid));
            });
        }
        self.pump_tts_queue();
    }

    async fn protect_turn(&mut self, turn_id: &str) {
        if self.committed_turn_id.as_deref() != Some(turn_id) {
            return;
        }
        self.protected = true;
        let mut carried = String::new();
        if self.carry_turn_ids.contains(turn_id) && !self.carry_error_turns.contains(turn_id) {
            carried = std::mem::take(&mut self.carry_text);
            self.carry_turn_ids.clear();
            self.carry_error_turns.clear();
        }
        self.protect_inflight = Some(turn_id.to_string());
        let ack = self
            .hane
            .call_ack("protect", &json!({}), 5)
            .await
            .is_some_and(|v| v.get("ok").and_then(Value::as_bool) != Some(false));
        self.protect_inflight = None;
        if !carried.is_empty() {
            if ack {
                self.carry_snapshot = Some((turn_id.to_string(), carried));
            } else {
                self.carry_text = with_carry(&carried, &self.carry_text);
                self.carry_turn_ids.insert(turn_id.to_string());
            }
        }
        self.protected = true;
        self.my_partial_pending = None;
        self.my_partial_lang = None;
        if self.state == VadState::PostCommit {
            self.speech_frames.clear();
            self.silence_frames = 0;
            self.state = VadState::Idle;
            self.last_partial.clear();
            self.last_partial_raw.clear();
            self.pre_buffer.clear();
            self.vad.reset();
        }
    }

    async fn maybe_send_speech_done(&mut self) {
        if self.speech_done_sent || !self.ai_end_received {
            return;
        }
        let Some(tid) = self.committed_turn_id.clone() else {
            return;
        };
        if !self.tts_queue.is_empty()
            || self.tts_inflight.is_some()
            || self.tts_playing.is_some()
            || !self.tts_pending_play.is_empty()
        {
            return;
        }
        self.speech_done_sent = true;
        if let Ok(mut tl) = self.st.timeline.lock() {
            tl.finalize(&tid);
        }
        self.arm_timeline_tick();
        self.hane.emit("speech_done", &json!({"turn_id": tid}));
        if !self.buffered_proactive.is_empty() {
            let (next_tid, events) = self.buffered_proactive.remove(0);
            self.committed_turn_id = Some(next_tid.clone());
            self.current_sent_id = None;
            self.pending_chunks.clear();
            self.reset_tts_for_new_turn();
            for (ev, d) in events {
                Box::pin(self.handle_committed_event(&ev, &next_tid, d)).await;
            }
        }
    }

    fn tl_open_voice_round(
        &mut self,
        tid: &str,
        commit_ms: i64,
        reuse: bool,
        cut_ms: Option<i64>,
        fresh_transcript_ms: Option<i64>,
    ) {
        if let Ok(mut tl) = self.st.timeline.lock() {
            let mut marks = if reuse {
                tl.marks_for(tid)
            } else {
                RoundMarks::default()
            };
            if marks.speech_start_ms.is_none() {
                marks.speech_start_ms = self.utt_speech_start_ms;
            }
            if !reuse {
                if let Some(tr) = fresh_transcript_ms {
                    marks.transcript_ms = Some(tr);
                }
                if marks.speech_end_ms.is_none() {
                    marks.speech_end_ms = self.last_trigger_ms.or(cut_ms);
                }
            }
            marks.commit_ms = Some(commit_ms);
            tl.open_round(
                tid,
                OpenRound {
                    origin: "user",
                    input_kind: "voice",
                    marks,
                    origin_info: None,
                    forced: cut_ms.is_some(),
                    begin_ms: None,
                },
            );
        }
        self.arm_timeline_tick();
    }

    fn tl_supersede(&mut self, tid: &str, now: i64, protected: bool, speaking: bool) {
        if let Ok(mut tl) = self.st.timeline.lock() {
            tl.supersede(tid, now, protected, speaking);
        }
        self.arm_timeline_tick();
    }

    fn arm_timeline_tick(&mut self) {
        if self.timeline_tick_armed {
            return;
        }
        self.timeline_tick_armed = true;
        let tx = self.internal_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let _ = tx.send(DialogInternalMsg::TimelineTick);
        });
    }
}

pub async fn ws_dialog(
    State(st): State<AppState>,
    Query(q): Query<BTreeMap<String, String>>,
    ws: WebSocketUpgrade,
) -> Response {
    let from_pet = q.get("pet").is_some_and(|v| !v.is_empty());
    ws.on_upgrade(move |socket| run_ws_dialog(st, from_pet, socket))
}

async fn run_ws_dialog(st: AppState, from_pet: bool, mut socket: WebSocket) {
    if st.wipe_in_progress() {
        let _ = socket
            .send(WsMsg::Text(
                json!({"type":"ai_error","message":"A service control is in progress. Reconnect when it finishes."})
                    .to_string()
                    .into(),
            ))
            .await;
        return;
    }
    let session_id = match st.dialog_reg.try_claim(from_pet) {
        Ok(id) => id,
        Err(owner) => {
            let msg = if owner == "pet" && !from_pet {
                json!({"type":"ai_error","code":"pet_session","message":"Amika is in her desktop window now. Press \"Bring her back here\" on the Use page, or close her window, first."})
            } else {
                json!({"type":"ai_error","message":"OpenAmika is open in another tab. Disconnect it first."})
            };
            let _ = socket.send(WsMsg::Text(msg.to_string().into())).await;
            return;
        }
    };

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let handle = Arc::new(DialogSessionHandle {
        id: session_id,
        from_pet,
        busy: AtomicBool::new(false),
        retired: AtomicBool::new(false),
        cmd_tx,
    });
    st.dialog_reg.insert(Arc::clone(&handle));

    let (ws_tx, mut ws_rx) = mpsc::unbounded_channel::<Value>();
    let (internal_tx, mut internal_rx) = mpsc::unbounded_channel::<DialogInternalMsg>();
    let hane = SioBridgeClient::new();
    let tts = SioBridgeClient::new();
    let tts_target = st.current_tts_url();
    let (hane_ok, tts_ok) = tokio::join!(
        hane.connect_and_run(st.hane_url.clone(), false, internal_tx.clone()),
        tts.connect_and_run(tts_target.clone(), true, internal_tx.clone()),
    );
    let tts_reconn_stop = Arc::new(AtomicBool::new(false));
    {
        let stop_flag = Arc::clone(&tts_reconn_stop);
        let st_bg = Arc::clone(&st);
        let tts_bg = tts.clone();
        let itx_bg = internal_tx.clone();
        tokio::spawn(async move {
            let mut active_target = tts_target;
            let mut was_conn = tts_ok;
            while !stop_flag.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                let desired = st_bg.current_tts_url();
                if desired != active_target {
                    tts_bg.disconnect();
                    active_target = desired;
                    if was_conn {
                        was_conn = false;
                        let _ = itx_bg.send(DialogInternalMsg::TtsStatus(false));
                    }
                }
                let now_conn = tts_bg.is_connected();
                if now_conn != was_conn {
                    was_conn = now_conn;
                    let _ = itx_bg.send(DialogInternalMsg::TtsStatus(now_conn));
                }
                if !now_conn && !active_target.trim().is_empty() {
                    let ok = tts_bg
                        .connect_and_run(active_target.clone(), true, itx_bg.clone())
                        .await;
                    if ok != was_conn {
                        was_conn = ok;
                        let _ = itx_bg.send(DialogInternalMsg::TtsStatus(ok));
                    }
                }
            }
        });
    }

    let (mut ws_sink, mut ws_stream) = socket.split();
    let writer_handle = tokio::spawn(async move {
        while let Some(v) = ws_rx.recv().await {
            if ws_sink
                .send(WsMsg::Text(v.to_string().into()))
                .await
                .is_err()
            {
                break;
            }
        }
    });

    let mut machine = DialogMachine::new(
        st.clone(),
        Arc::clone(&handle),
        ws_tx,
        internal_tx,
        hane.clone(),
        tts.clone(),
    );
    machine.send_ws(json!({
        "type": "ready",
        "sample_rate": SAMPLE_RATE,
        "frame_samples": FRAME_SAMPLES,
        "format": "pcm_s16le_mono",
        "brain": hane_ok,
        "tts": tts_ok,
    }));
    if let Ok(mut tl) = st.timeline.lock() {
        for m in tl.all_messages() {
            machine.send_ws(m);
        }
    }

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(SessionControlCmd::Retire(backup_id)) => {
                        machine.reset_utterance();
                        machine.reset_tts_for_new_turn();
                        machine.carry_text.clear();
                        let msg = if let Some(bid) = backup_id {
                            json!({"type": "memory_wiped", "backup_id": bid})
                        } else {
                            json!({"type": "memory_reset_uncertain"})
                        };
                        machine.send_ws(msg);
                        break;
                    }
                    Some(SessionControlCmd::StopHer) => {
                        let tid = machine.committed_turn_id.clone();
                        let ended = tid.is_some() && !machine.ai_end_received;
                        machine.ai_end_received = true;
                        machine.tts_queue.clear();
                        machine.tts_inflight = None;
                        machine.tts_playing = None;
                        machine.tts_pending_play.clear();
                        machine.send_ws(json!({"type": "stop_audio"}));
                        if ended && let Some(t) = tid {
                            machine.send_ws(json!({"type": "ai_end", "turn_id": t}));
                        }
                        machine.sync_busy_flag();
                    }
                    None => break,
                }
            }
            ev = internal_rx.recv() => {
                match ev {
                    Some(DialogInternalMsg::BrainEvent { event, data }) => machine.on_brain_event(event, data).await,
                    Some(DialogInternalMsg::BrainLost) => {
                        if let Some(tid) = machine.committed_turn_id.clone() && !machine.ai_end_received {
                            machine.ai_end_received = true;
                            machine.send_ws(json!({"type":"ai_error","turn_id":tid,"message":"Her brain stopped while answering. Say it again in a moment."}));
                            machine.send_ws(json!({"type":"ai_end","turn_id":tid}));
                            machine.sync_busy_flag();
                        }
                    }
                    Some(DialogInternalMsg::TtsEvent { event, data }) => machine.on_tts_event(event, data).await,
                    Some(DialogInternalMsg::TtsStatus(connected)) => {
                        machine.send_ws(json!({"type": "tts_status", "connected": connected}));
                    }
                    Some(DialogInternalMsg::FirstAudioProtect(tid)) => {
                        machine.tts_first_audio_sent = true;
                        machine.protect_turn(&tid).await;
                        machine.sync_busy_flag();
                    }
                    Some(DialogInternalMsg::InflightTimeout { task_id, turn_id }) => {
                        if machine.tts_inflight.as_ref().is_some_and(|i| i.task_id == task_id) {
                            let stale = machine.tts_inflight.take();
                            let idx = stale.as_ref().map(|i| i.idx).unwrap_or(0);
                            if let Ok(mut tl) = machine.st.timeline.lock() {
                                tl.note_tts_failed(&turn_id, idx);
                            }
                            machine.arm_timeline_tick();
                            if let Some(s) = stale
                                && machine.committed_turn_id.as_deref() == Some(turn_id.as_str())
                            {
                                machine.send_ws(json!({
                                    "type": "tts_error",
                                    "turn_id": s.tts_turn_id,
                                    "idx": s.idx,
                                    "error": "TTS sentence timed out",
                                    "kind": s.kind,
                                    "surface_last": machine.surface_last_item(&s.kind),
                                }));
                            }
                            machine.pump_tts_queue();
                            machine.maybe_send_speech_done().await;
                            machine.sync_busy_flag();
                        }
                    }
                    Some(DialogInternalMsg::TimelineTick) => {
                        machine.timeline_tick_armed = false;
                        let msgs = machine.st.timeline.lock().map(|mut tl| tl.pop_messages()).unwrap_or_default();
                        for m in msgs {
                            machine.send_ws(m);
                        }
                    }
                    None => break,
                }
            }
            ws_msg = ws_stream.next() => {
                match ws_msg {
                    Some(Ok(WsMsg::Text(txt))) => {
                        let Ok(val) = serde_json::from_str::<Value>(&txt) else { continue; };
                        let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
                        if st.wipe_in_progress() && !matches!(kind, "tts_playing" | "tts_finished") {
                            machine.send_ws(json!({"type":"ai_error","message":"A service control is in progress. This input was not sent; try again when it finishes."}));
                            continue;
                        }
                        match kind {
                            "text" | "inject" => machine.handle_text(val).await,
                            "context_inject" => {
                                let t = val.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();
                                if t.chars().count() > 12000 {
                                    machine.send_ws(json!({"type":"ai_error","message":"Context exceeds 12,000 characters."}));
                                } else {
                                    machine.context_rev += 1;
                                    machine.pending_context = t.clone();
                                    machine.send_ws(json!({"type":"context_status","queued":!t.is_empty()}));
                                }
                            }
                            "settings" => {
                                machine.voice_output = val.get("voice_output").and_then(Value::as_bool).unwrap_or(true);
                            }
                            "reset" => machine.reset_utterance(),
                            "stop" => {
                                if !machine.speech_frames.is_empty() && matches!(machine.state, VadState::Speaking | VadState::ShortPause) {
                                    let cut = (machine.state == VadState::Speaking).then(now_ms);
                                    machine.do_commit(cut).await;
                                }
                                machine.reset_utterance();
                            }
                            "tts_playing" => {
                                let turn_id = val.get("turn_id").and_then(Value::as_str).unwrap_or("");
                                let idx = val.get("idx").and_then(Value::as_u64).unwrap_or(0) as usize;
                                let hane_tid = turn_id.rsplit_once('-').map_or(turn_id, |(h, _)| h);
                                if machine.committed_turn_id.as_deref() == Some(hane_tid)
                                    && let Some(info) = machine.tts_by_idx.get(&idx).cloned()
                                {
                                    let sms = now_ms();
                                    if let Ok(mut tl) = machine.st.timeline.lock() {
                                        tl.note_played(hane_tid, idx, sms);
                                    }
                                    machine.arm_timeline_tick();
                                    machine.tts_playing = Some(PlayingMeta {
                                        idx,
                                        text: info.text,
                                        duration: info.duration,
                                        start_ms: sms,
                                        is_sfx: info.is_sfx,
                                    });
                                }
                            }
                            "tts_finished" => {
                                let turn_id = val.get("turn_id").and_then(Value::as_str).unwrap_or("");
                                let idx = val.get("idx").and_then(Value::as_u64).unwrap_or(0) as usize;
                                let hane_tid = turn_id.rsplit_once('-').map_or(turn_id, |(h, _)| h);
                                if machine.committed_turn_id.as_deref() == Some(hane_tid) {
                                    if let Ok(mut tl) = machine.st.timeline.lock() {
                                        tl.note_finished(hane_tid, idx, now_ms());
                                    }
                                    machine.arm_timeline_tick();
                                    machine.tts_pending_play.remove(&idx);
                                    if let Some(p) = machine.tts_playing.as_ref().filter(|p| p.idx == idx).cloned() {
                                        if !p.is_sfx {
                                            machine.tts_last_finished = Some((p.text, p.duration));
                                        }
                                        machine.tts_playing = None;
                                    }
                                    machine.maybe_send_speech_done().await;
                                }
                            }
                            "timeline_reset" => {
                                if let Ok(mut tl) = machine.st.timeline.lock() {
                                    tl.reset();
                                }
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(WsMsg::Binary(bytes))) => {
                        machine.feed_pcm(&bytes).await;
                    }
                    Some(Ok(WsMsg::Close(_))) | Some(Err(_)) | None => break,
                    _ => {}
                }
                machine.sync_busy_flag();
            }
        }
    }

    tts_reconn_stop.store(true, Ordering::Relaxed);
    hane.disconnect();
    tts.disconnect();
    st.dialog_reg.remove(session_id);
    writer_handle.abort();
}

fn pop_next_tts_item(
    queue: &mut VecDeque<QueuedTts>,
    combine_same_kind: bool,
    max_chars: usize,
) -> Option<QueuedTts> {
    let mut first = queue.pop_front()?;
    if !combine_same_kind || first.sfx_name.is_some() {
        return Some(first);
    }
    let Some(mut text) = first.sentence.take() else {
        return Some(first);
    };
    while let Some(front) = queue.front() {
        if front.sfx_name.is_some() || front.kind != first.kind {
            break;
        }
        let next_len = front
            .sentence
            .as_ref()
            .map(|s| s.chars().count())
            .unwrap_or(0);
        if text.chars().count() + 1 + next_len > max_chars {
            break;
        }
        if let Some(next_item) = queue.pop_front()
            && let Some(next_s) = next_item.sentence
            && !next_s.trim().is_empty()
        {
            if !text.trim().is_empty() {
                text.push(' ');
            }
            text.push_str(next_s.trim());
        }
    }
    first.sentence = Some(text);
    Some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_attachment_placeholder_injection_decodes_base64() {
        let mut payload = json!({"task_id": "t1", "audio": {"_placeholder": true, "num": 0}});
        inject_binary_placeholders(&mut payload, &[vec![1, 2, 3, 4]]);
        assert_eq!(payload["audio"], "AQIDBA==");
    }

    #[test]
    fn read_tts_timeouts_ms_reads_config_overrides() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(read_tts_timeouts_ms(tmp.path()), (2000, 10000));
        fs::create_dir_all(tmp.path().join("config")).unwrap();
        fs::write(
            tmp.path().join("config/build_f.json"),
            r#"{"tts_first_audio_timeout_ms":45000,"tts_sentence_timeout_ms":60000}"#,
        )
        .unwrap();
        assert_eq!(read_tts_timeouts_ms(tmp.path()), (45000, 60000));
    }

    #[test]
    fn resolve_openrouter_voice_and_prosody_map_to_amika_defaults() {
        assert_eq!(
            resolve_openrouter_tts_voice("amika_anime"),
            Some(AMIKA_ANIME_DEFAULT_VOICE_ID)
        );
        assert_eq!(
            resolve_openrouter_tts_voice(""),
            Some(AMIKA_ANIME_DEFAULT_VOICE_ID)
        );
        assert_eq!(
            resolve_openrouter_tts_voice("amika_soft"),
            Some(AMIKA_SOFT_VOICE_ID)
        );
        assert_eq!(
            resolve_openrouter_tts_voice("amika_jp"),
            Some(AMIKA_JP_VOICE_ID)
        );
        assert_eq!(resolve_openrouter_tts_voice("auto"), None);
        let (tags, speed) = fish_audio_prosody(Some("casual_happy"));
        assert_eq!(tags, "[happy] ");
        assert!((0.97..=1.02).contains(&speed));
        let (w_tags, w_speed) = fish_audio_prosody(Some("whisper_caring"));
        assert_eq!(w_tags, "[whispering] ");
        assert!(w_speed < 1.0);
    }

    #[test]
    fn coalesce_openrouter_tts_sentences_batches_same_kind_and_stops_at_sfx() {
        let mut q = VecDeque::from(vec![
            QueuedTts {
                emotion: "casual_happy".into(),
                sentence: Some("Hey there!".into()),
                sfx_name: None,
                kind: "surface".into(),
            },
            QueuedTts {
                emotion: "casual_happy".into(),
                sentence: Some("How was your day?".into()),
                sfx_name: None,
                kind: "surface".into(),
            },
            QueuedTts {
                emotion: "casual_happy".into(),
                sentence: None,
                sfx_name: Some("giggle".into()),
                kind: "surface".into(),
            },
            QueuedTts {
                emotion: "deep".into(),
                sentence: Some("Let me check that for you.".into()),
                sfx_name: None,
                kind: "deep".into(),
            },
        ]);
        let batch = pop_next_tts_item(&mut q, true, 220).unwrap();
        assert_eq!(
            batch.sentence.as_deref(),
            Some("Hey there! How was your day?")
        );
        assert_eq!(q.len(), 2);
        let sfx = pop_next_tts_item(&mut q, true, 220).unwrap();
        assert_eq!(sfx.sfx_name.as_deref(), Some("giggle"));
    }

    #[test]
    fn loopback_url_detection_matches_local_hosts() {
        assert!(is_loopback_url("http://127.0.0.1:8002"));
        assert!(is_loopback_url("http://localhost:8002"));
        assert!(!is_loopback_url("https://demo.trycloudflare.com"));
        assert!(!is_loopback_url(""));
    }

    #[tokio::test]
    async fn wss_client_tls_config_initializes_without_panic() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            if let Ok((sock, _)) = listener.accept().await {
                drop(sock);
            }
        });
        let url = to_ws_sio_url(&format!("https://{addr}"));
        let res = tokio_tungstenite::connect_async(&url).await;
        assert!(res.is_err());
        let _ = server.await;
    }
}
