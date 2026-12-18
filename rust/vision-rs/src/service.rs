//! Shared vision state, `/ws/vlm_feed` WebSocket subscriber, diff-gated
//! inference worker, and Axum loopback API server (`/api/latest`, `/api/health`).

#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode, header::HOST, header::ORIGIN};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

use crate::backend::{DEFAULT_PROMPT, VisionBackend};
use crate::frame::{GraySignature, PreparedFrame, capture_native_webcam_frame, prepare_frame};

#[derive(Debug, Clone)]
pub struct VisionConfig {
    pub host: String,
    pub port: u16,
    pub ws_url: String,
    pub max_dps: f64,
    pub change_threshold: f64,
    pub max_w: u32,
    pub max_h: u32,
    pub mode: String, // "live" (continuous diff-gated) or "turn" (on-demand per /api/describe)
    pub native_webcam: Option<String>,
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 8014,
            ws_url: "ws://127.0.0.1:53000/ws/vlm_feed".into(),
            max_dps: 1.0,
            change_threshold: 6.0,
            max_w: 640,
            max_h: 480,
            mode: "live".into(),
            native_webcam: None,
        }
    }
}

struct DescriptionInner {
    description: String,
    fps: f64,
    timestamps: VecDeque<Instant>,
    prompt: Option<String>,
    latest_frame: Option<(Arc<PreparedFrame>, Instant)>,
    last_infer: Option<(GraySignature, Instant)>,
    last_error: Option<String>,
    cfg: VisionConfig,
}

pub struct VisionState {
    inner: Mutex<DescriptionInner>,
    pub running: AtomicBool,
    pub feed_connected: AtomicBool,
    pub frames_seen: AtomicU64,
    pub backend: Arc<dyn VisionBackend>,
    pub model_repo: String,
    pub device: String,
}

impl VisionState {
    pub fn new(
        backend: Arc<dyn VisionBackend>,
        model_repo: impl Into<String>,
        device: impl Into<String>,
    ) -> Arc<Self> {
        Self::with_config(backend, model_repo, device, VisionConfig::default())
    }

    pub fn with_config(
        backend: Arc<dyn VisionBackend>,
        model_repo: impl Into<String>,
        device: impl Into<String>,
        cfg: VisionConfig,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(DescriptionInner {
                description: String::new(),
                fps: 0.0,
                timestamps: VecDeque::with_capacity(128),
                prompt: None,
                latest_frame: None,
                last_infer: None,
                last_error: None,
                cfg,
            }),
            running: AtomicBool::new(false),
            feed_connected: AtomicBool::new(false),
            frames_seen: AtomicU64::new(0),
            backend,
            model_repo: model_repo.into(),
            device: device.into(),
        })
    }

    pub fn note_latest_frame(&self, frame: Arc<PreparedFrame>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.latest_frame = Some((frame, Instant::now()));
        }
    }

    pub fn push_description(&self, description: String) {
        let now = Instant::now();
        if let Ok(mut guard) = self.inner.lock() {
            guard.description = description;
            guard.last_error = None;
            guard.timestamps.push_back(now);
            if guard.timestamps.len() > 120 {
                guard.timestamps.pop_front();
            }
            while let Some(&front) = guard.timestamps.front() {
                if now.duration_since(front) > Duration::from_secs(3) {
                    guard.timestamps.pop_front();
                } else {
                    break;
                }
            }
            let elapsed = guard
                .timestamps
                .front()
                .map(|first| now.duration_since(*first).as_secs_f64())
                .unwrap_or(0.0);
            guard.fps = if guard.timestamps.len() > 1 && elapsed > 0.0 {
                (guard.timestamps.len() - 1) as f64 / elapsed
            } else {
                0.0
            };
        }
    }

    pub fn set_prompt(&self, prompt: String) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.prompt = Some(prompt);
        }
    }

    pub fn prompt_or(&self, fallback: &str) -> String {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.prompt.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| fallback.to_string())
    }

    pub fn latest_json(&self) -> Value {
        let (description, fps) = self
            .inner
            .lock()
            .map(|g| (g.description.clone(), (g.fps * 10.0).round() / 10.0))
            .unwrap_or_default();
        json!({
            "ok": true,
            "description": description,
            "fps": fps,
            "running": self.running.load(Ordering::Relaxed),
            "feed_connected": self.feed_connected.load(Ordering::Relaxed),
            "frames_seen": self.frames_seen.load(Ordering::Relaxed),
        })
    }

    pub fn health_json(&self) -> Value {
        let (mode, native_webcam, last_error) = self
            .inner
            .lock()
            .map(|g| {
                (
                    g.cfg.mode.clone(),
                    g.cfg.native_webcam.clone(),
                    g.last_error.clone(),
                )
            })
            .unwrap_or_else(|_| ("live".into(), None, None));
        json!({
            "ok": true,
            "model": self.backend.model_name(),
            "model_id": self.model_repo,
            "loaded": self.backend.is_ready(),
            "backend": self.backend.backend_name(),
            "device": self.device,
            "mode": mode,
            "native_webcam": native_webcam,
            "last_error": last_error,
            "feed_connected": self.feed_connected.load(Ordering::Relaxed),
            "frames_seen": self.frames_seen.load(Ordering::Relaxed),
        })
    }
}

#[derive(Deserialize)]
struct FeedTextMsg {
    #[serde(rename = "type")]
    kind: Option<String>,
    prompt: Option<String>,
}

/// Connect to `/ws/vlm_feed`, decode binary image frames, track prompt updates,
/// and publish the latest frame on a size-1 `watch` channel (dropping stale frames).
pub async fn run_feed_subscriber(
    state: Arc<VisionState>,
    cfg: VisionConfig,
    frame_tx: watch::Sender<Option<Arc<PreparedFrame>>>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut backoff_ms = 500u64;
    loop {
        if *shutdown.borrow() {
            break;
        }
        let Ok((mut ws_stream, _)) = tokio_tungstenite::connect_async(&cfg.ws_url).await else {
            state.feed_connected.store(false, Ordering::Relaxed);
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {}
                _ = shutdown.changed() => break,
            }
            backoff_ms = (backoff_ms * 3 / 2).min(5000);
            continue;
        };

        backoff_ms = 500;
        state.feed_connected.store(true, Ordering::Relaxed);

        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    let _ = ws_stream.close(None).await;
                    state.feed_connected.store(false, Ordering::Relaxed);
                    return;
                }
                msg = ws_stream.next() => {
                    match msg {
                        Some(Ok(Message::Text(txt))) => {
                            if let Ok(parsed) = serde_json::from_str::<FeedTextMsg>(&txt)
                                && parsed.kind.as_deref() == Some("prompt_update")
                                && let Some(prompt) = parsed.prompt
                            {
                                state.set_prompt(prompt);
                            }
                        }
                        Some(Ok(Message::Binary(bytes))) => {
                            if !bytes.is_empty()
                                && let Ok(prep) = prepare_frame(&bytes, cfg.max_w, cfg.max_h)
                            {
                                let arc = Arc::new(prep);
                                state.frames_seen.fetch_add(1, Ordering::Relaxed);
                                state.note_latest_frame(Arc::clone(&arc));
                                let _ = frame_tx.send(Some(arc));
                            }
                        }
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                        _ => {}
                    }
                }
            }
        }
        state.feed_connected.store(false, Ordering::Relaxed);
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            _ = shutdown.changed() => break,
        }
    }
}

/// Diff-gated inference worker consuming latest frames from `frame_rx`.
pub async fn run_inference_loop(
    state: Arc<VisionState>,
    cfg: VisionConfig,
    mut frame_rx: watch::Receiver<Option<Arc<PreparedFrame>>>,
    mut shutdown: watch::Receiver<bool>,
) {
    state.running.store(true, Ordering::Relaxed);
    let min_interval = Duration::from_secs_f64(1.0 / cfg.max_dps.max(0.05));
    let mut last_sig: Option<GraySignature> = None;
    let mut last_infer: Option<Instant> = None;

    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            res = frame_rx.changed() => {
                if res.is_err() {
                    break;
                }
            }
        }
        let maybe_frame = frame_rx.borrow().clone();
        let Some(frame) = maybe_frame else {
            continue;
        };
        state.note_latest_frame(Arc::clone(&frame));
        if cfg.mode.eq_ignore_ascii_case("turn") {
            continue;
        }
        if !state.backend.is_ready() {
            continue;
        }
        if let Some(prev) = &last_sig
            && frame.signature.mean_abs_diff(prev) < cfg.change_threshold
        {
            continue;
        }
        if let Some(t) = last_infer {
            let elapsed = t.elapsed();
            if elapsed < min_interval {
                tokio::time::sleep(min_interval - elapsed).await;
            }
        }
        let prompt = state.prompt_or(DEFAULT_PROMPT);
        match state.backend.describe(&frame.jpeg_bytes, &prompt).await {
            Ok(desc) if !desc.is_empty() => {
                state.push_description(desc);
                last_sig = Some(frame.signature.clone());
                last_infer = Some(Instant::now());
            }
            Ok(_) => {
                last_sig = Some(frame.signature.clone());
                last_infer = Some(Instant::now());
            }
            Err(err) => {
                if let Ok(mut g) = state.inner.lock() {
                    g.last_error = Some(err.clone());
                }
                if err.contains("429") {
                    last_infer = Some(Instant::now() + Duration::from_secs(25));
                } else {
                    last_infer = Some(Instant::now());
                }
            }
        }
    }
    state.running.store(false, Ordering::Relaxed);
}

fn is_local_host(headers: &HeaderMap) -> bool {
    let Some(raw) = headers.get(HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let host_only = raw
        .trim()
        .strip_prefix('[')
        .and_then(|rest| rest.split(']').next())
        .unwrap_or_else(|| raw.trim().split(':').next().unwrap_or(""));
    if host_only.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host_only.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

async fn local_only_guard(req: Request<axum::body::Body>, next: Next) -> Response {
    let headers = req.headers();
    if headers.contains_key(ORIGIN) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": "Origin header rejected on internal vision API"})),
        )
            .into_response();
    }
    if !is_local_host(headers) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "loopback Host header required"})),
        )
            .into_response();
    }
    next.run(req).await
}

pub fn build_router(state: Arc<VisionState>) -> Router {
    Router::new()
        .route("/api/latest", get(get_latest))
        .route("/api/health", get(get_health))
        .route("/api/describe", post(post_describe))
        .layer(middleware::from_fn(local_only_guard))
        .with_state(state)
}

#[derive(Deserialize, Default)]
struct DescribeReq {
    prompt: Option<String>,
    force: Option<bool>,
}

async fn post_describe(
    State(state): State<Arc<VisionState>>,
    body: Option<Json<DescribeReq>>,
) -> Json<Value> {
    if !state.backend.is_ready() {
        return Json(json!({"ok": false, "error": "vision backend not configured"}));
    }
    let req = body.map(|Json(v)| v).unwrap_or_default();
    if let Some(p) = req.prompt.filter(|s| !s.trim().is_empty()) {
        state.set_prompt(p);
    }
    let force = req.force.unwrap_or(false);

    let (cached_frame, native_dev, max_w, max_h, change_thresh, last_infer, existing_desc) = {
        let Ok(g) = state.inner.lock() else {
            return Json(json!({"ok": false, "error": "vision state lock"}));
        };
        let fresh_feed = g
            .latest_frame
            .as_ref()
            .filter(|(_, ts)| ts.elapsed() < Duration::from_secs(6))
            .map(|(f, _)| Arc::clone(f));
        (
            fresh_feed,
            g.cfg.native_webcam.clone(),
            g.cfg.max_w,
            g.cfg.max_h,
            g.cfg.change_threshold,
            g.last_infer.clone(),
            g.description.clone(),
        )
    };

    let frame = if let Some(f) = cached_frame {
        f
    } else if let Some(dev) = native_dev {
        match tokio::task::spawn_blocking(move || capture_native_webcam_frame(&dev, max_w, max_h))
            .await
        {
            Ok(Ok(f)) => {
                let arc = Arc::new(f);
                state.frames_seen.fetch_add(1, Ordering::Relaxed);
                state.note_latest_frame(Arc::clone(&arc));
                arc
            }
            Ok(Err(err)) => {
                return Json(json!({"ok": false, "error": err}));
            }
            Err(err) => {
                return Json(json!({"ok": false, "error": format!("webcam task failed: {err}")}));
            }
        }
    } else {
        return Json(json!({"ok": false, "error": "no fresh webcam frame"}));
    };

    if !force
        && !existing_desc.is_empty()
        && let Some((prev_sig, prev_at)) = &last_infer
        && prev_at.elapsed() < Duration::from_secs(10)
        && frame.signature.mean_abs_diff(prev_sig) < change_thresh
    {
        return Json(json!({
            "ok": true,
            "description": existing_desc,
            "cached": true,
        }));
    }

    let prompt = state.prompt_or(DEFAULT_PROMPT);
    match state.backend.describe(&frame.jpeg_bytes, &prompt).await {
        Ok(desc) => {
            if !desc.is_empty() {
                state.push_description(desc.clone());
            }
            if let Ok(mut g) = state.inner.lock() {
                g.last_infer = Some((frame.signature.clone(), Instant::now()));
                g.last_error = None;
            }
            Json(json!({
                "ok": true,
                "description": desc,
                "cached": false,
            }))
        }
        Err(err) => {
            if let Ok(mut g) = state.inner.lock() {
                g.last_error = Some(err.clone());
            }
            Json(json!({"ok": false, "error": err}))
        }
    }
}

async fn get_latest(State(state): State<Arc<VisionState>>) -> Json<Value> {
    Json(state.latest_json())
}

async fn get_health(State(state): State<Arc<VisionState>>) -> Json<Value> {
    Json(state.health_json())
}

pub async fn serve(
    state: Arc<VisionState>,
    cfg: VisionConfig,
    shutdown_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    let addr: SocketAddr = format!("{}:{}", cfg.host, cfg.port)
        .parse()
        .map_err(|e| format!("invalid bind addr: {e}"))?;
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| format!("bind {addr}: {e}"))?;

    let (frame_tx, frame_rx) = watch::channel(None);
    let sub_handle = tokio::spawn(run_feed_subscriber(
        Arc::clone(&state),
        cfg.clone(),
        frame_tx,
        shutdown_rx.clone(),
    ));
    let inf_handle = tokio::spawn(run_inference_loop(
        Arc::clone(&state),
        cfg,
        frame_rx,
        shutdown_rx.clone(),
    ));

    let mut stop_rx = shutdown_rx;
    axum::serve(listener, build_router(state))
        .with_graceful_shutdown(async move {
            let _ = stop_rx.changed().await;
        })
        .await
        .map_err(|e| format!("vision server error: {e}"))?;

    sub_handle.abort();
    inf_handle.abort();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;

    use crate::backend::{DisabledVisionBackend, VlmFuture};

    struct MockBackend;

    impl VisionBackend for MockBackend {
        fn backend_name(&self) -> &'static str {
            "mock"
        }

        fn model_name(&self) -> &str {
            "mock-vlm"
        }

        fn is_ready(&self) -> bool {
            true
        }

        fn describe<'a>(&'a self, _jpeg_bytes: &'a [u8], prompt: &'a str) -> VlmFuture<'a> {
            Box::pin(async move { Ok(format!("saw frame ({prompt})")) })
        }
    }

    #[tokio::test]
    async fn health_latest_and_loopback_guards() {
        let state = VisionState::new(
            Arc::new(DisabledVisionBackend {
                model: "qwen3-vl-2b".into(),
            }),
            "Qwen/Qwen3-VL-2B-Instruct",
            "cpu",
        );
        state.push_description("a desk with a mug".into());
        let app = build_router(state);

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/latest")
                    .header(HOST, "127.0.0.1:8014")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["description"], "a desk with a mug");

        let bad_origin = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .header(HOST, "127.0.0.1:8014")
                    .header(ORIGIN, "https://evil.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

        let bad_host = app
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .header(HOST, "evil.example:8014")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_host.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn inference_loop_describes_new_frame() {
        let state = VisionState::new(Arc::new(MockBackend), "mock", "cpu");
        state.set_prompt("what is here".into());
        let cfg = VisionConfig::default();
        let (frame_tx, frame_rx) = watch::channel(None);
        let (stop_tx, stop_rx) = watch::channel(false);

        let h = tokio::spawn(run_inference_loop(
            Arc::clone(&state),
            cfg,
            frame_rx,
            stop_rx,
        ));
        let mut img = image::RgbImage::new(32, 32);
        img.put_pixel(0, 0, image::Rgb([180, 120, 90]));
        let mut raw = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut raw, image::ImageFormat::Jpeg)
            .unwrap();
        let prep = Arc::new(prepare_frame(&raw.into_inner(), 640, 480).unwrap());
        frame_tx.send(Some(prep)).unwrap();

        tokio::time::sleep(Duration::from_millis(60)).await;
        let _ = stop_tx.send(true);
        let _ = h.await;
        assert_eq!(
            state.latest_json()["description"],
            "saw frame (what is here)"
        );
    }

    #[tokio::test]
    async fn post_describe_uses_latest_frame_and_caches_static_scene() {
        let cfg = VisionConfig {
            mode: "turn".into(),
            ..VisionConfig::default()
        };
        let state = VisionState::with_config(Arc::new(MockBackend), "mock", "cpu", cfg);
        let mut img = image::RgbImage::new(32, 32);
        img.put_pixel(0, 0, image::Rgb([120, 140, 200]));
        let mut raw = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut raw, image::ImageFormat::Jpeg)
            .unwrap();
        let prep = Arc::new(prepare_frame(&raw.into_inner(), 640, 480).unwrap());
        state.note_latest_frame(prep);

        let app = build_router(state);
        let r1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/describe")
                    .header(HOST, "127.0.0.1:8014")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"prompt":"desk check"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::OK);
        let v1: Value =
            serde_json::from_slice(&axum::body::to_bytes(r1.into_body(), 4096).await.unwrap())
                .unwrap();
        assert_eq!(v1["ok"], true);
        assert_eq!(v1["cached"], false);
        assert_eq!(v1["description"], "saw frame (desk check)");

        let r2 = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/describe")
                    .header(HOST, "127.0.0.1:8014")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let v2: Value =
            serde_json::from_slice(&axum::body::to_bytes(r2.into_body(), 4096).await.unwrap())
                .unwrap();
        assert_eq!(v2["ok"], true);
        assert_eq!(v2["cached"], true);
    }
}
