//! Axum HTTP + WebSocket-only Socket.IO voice server (`GET /ping`, `/api/characters`,
//! `/api/health`, Socket.IO `tts_request_gateway` / `task_queued` / `audio_ready` / `error`).

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::get;
use bytes::Bytes;
use serde::Serialize;
use serde_json::{Value, json};
use socketioxide::SocketIo;
use socketioxide::TransportType;
use socketioxide::extract::{Data, SocketRef};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

use crate::engine::{SERVER_NAME, SERVER_VERSION, TtsConfig, VoiceEngine, parse_job};
use crate::speaker::Speaker;
use crate::text::{CHUNK_BYTES, DEFAULT_TAG};

pub struct ServerState {
    pub cfg: TtsConfig,
    pub speakers: std::collections::BTreeMap<String, Speaker>,
    pub engine: Arc<Mutex<VoiceEngine>>,
    pub job_lock: Arc<Mutex<()>>,
    pub pending: Arc<AtomicUsize>,
    pub clients: Arc<Mutex<BTreeSet<String>>>,
    pub started: Instant,
    pub own_names_list: Option<Vec<String>>,
}

pub fn own_names(bind: &str) -> Option<Vec<String>> {
    let clean = bind.trim().to_lowercase();
    let base = vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "::1".to_string(),
    ];
    if let Ok(ip) = clean.parse::<IpAddr>() {
        if !ip.is_loopback() {
            return None;
        }
        let mut all = base;
        if !all.contains(&clean) {
            all.push(clean);
        }
        Some(all)
    } else {
        Some(base)
    }
}

pub fn local_name(host: Option<&str>, names: &[String]) -> bool {
    let Some(h) = host else {
        return false;
    };
    let trimmed = h.trim();
    if trimmed.is_empty() || trimmed.contains(['/', '\\', '@', '?', '#']) {
        return false;
    }
    let name = if trimmed.starts_with('[') {
        let Some(end) = trimmed.find(']') else {
            return false;
        };
        let rest = &trimmed[end + 1..];
        if !rest.is_empty() {
            let Some(p) = rest.strip_prefix(':') else {
                return false;
            };
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
        }
        &trimmed[1..end]
    } else if let Some((left, port)) = trimmed.split_once(':') {
        if left.is_empty() || port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        left
    } else {
        trimmed
    };
    let lower = name.to_lowercase();
    names.iter().any(|allowed| allowed == &lower)
}

async fn no_web_pages_middleware(
    State(state): State<Arc<ServerState>>,
    req: Request,
    next: Next,
) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok());
    if let Some(ref allowed_names) = state.own_names_list
        && !local_name(host, allowed_names)
    {
        let mut r = Response::new(Body::from(
            "This server answers only to this computer's own names (localhost, 127.0.0.1).\n",
        ));
        *r.status_mut() = StatusCode::BAD_REQUEST;
        return r;
    }
    if req.headers().contains_key(header::ORIGIN) && !state.cfg.cors {
        if state.own_names_list.is_none() {
            let mut r = Response::new(Body::from(
                "Requests from web pages are refused (--cors allows them).\n",
            ));
            *r.status_mut() = StatusCode::FORBIDDEN;
            return r;
        }
        // When bound to loopback and !cors, Socket.IO requests carrying foreign Origin are also refused
        if let Some(origin_str) = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            && req.uri().path().starts_with("/socket.io")
        {
            let allowed = url::Url::parse(origin_str)
                .ok()
                .and_then(|u| u.host_str().map(str::to_lowercase))
                .is_some_and(|h| {
                    state
                        .own_names_list
                        .as_ref()
                        .is_some_and(|ns| ns.contains(&h))
                });
            if !allowed {
                let mut r = Response::new(Body::from("Cross-origin Socket.IO refused\n"));
                *r.status_mut() = StatusCode::BAD_REQUEST;
                return r;
            }
        }
    }
    // Reject HTTP polling explicitly on /socket.io/ (WebSocket only)
    if req.uri().path().starts_with("/socket.io")
        && req
            .uri()
            .query()
            .is_some_and(|q| q.contains("transport=polling"))
    {
        let mut r = Response::new(Body::from("WebSocket transport only"));
        *r.status_mut() = StatusCode::BAD_REQUEST;
        return r;
    }
    next.run(req).await
}

fn json_resp(status: StatusCode, val: Value) -> Response {
    let body = serde_json::to_vec(&val).unwrap_or_else(|_| b"{}".to_vec());
    let mut r = Response::new(Body::from(body));
    *r.status_mut() = status;
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    r
}

async fn handle_index() -> Response {
    Response::new(Body::from(format!(
        "{SERVER_NAME} {SERVER_VERSION}: GET /ping, /api/characters, /api/health; Socket.IO event tts_request_gateway\n"
    )))
}

async fn handle_ping(State(state): State<Arc<ServerState>>) -> Response {
    let eng = state.engine.lock().await;
    if eng.state == "ready" {
        return Response::new(Body::from("ok"));
    }
    let st = if eng.state == "error" {
        StatusCode::INTERNAL_SERVER_ERROR
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let text = if eng.state == "error" {
        format!("error: {}", eng.error)
    } else {
        eng.state.clone()
    };
    let mut r = Response::new(Body::from(text));
    *r.status_mut() = st;
    r
}

async fn handle_characters(State(state): State<Arc<ServerState>>) -> Response {
    let eng = state.engine.lock().await;
    let cur = eng.current_character.clone();
    let mut chars_map = serde_json::Map::new();
    for (id, sp) in &state.speakers {
        let mut emos: Vec<String> = sp.emotions.keys().cloned().collect();
        emos.sort();
        let mut missing: Vec<String> = sp.no_clip.iter().cloned().collect();
        missing.sort();
        chars_map.insert(
            id.clone(),
            json!({
                "name": sp.name,
                "language": sp.language,
                "emotions": emos,
                "default_emotion": DEFAULT_TAG,
                "no_clip": missing,
                "loaded": cur.as_deref() == Some(id.as_str()),
            }),
        );
    }
    json_resp(
        StatusCode::OK,
        json!({"characters": Value::Object(chars_map), "current": cur}),
    )
}

async fn handle_health(State(state): State<Arc<ServerState>>) -> Response {
    let eng = state.engine.lock().await;
    let pending = state.pending.load(Ordering::SeqCst);
    let uptime_s = state.started.elapsed().as_secs();
    json_resp(
        StatusCode::OK,
        json!({
            "ok": eng.state == "ready",
            "status": eng.state,
            "error": eng.error,
            "server": SERVER_NAME,
            "version": SERVER_VERSION,
            "device": eng.device,
            "half": false,
            "model_version": eng.model_version,
            "character": eng.current_character,
            "load_s": eng.load_s,
            "warmup_s": 0.0,
            "uptime_s": uptime_s,
            "requests": eng.requests,
            "pending": pending,
            "ffmpeg": eng.ffmpeg,
            "opus": eng.opus_ok,
            "speed_needs_ffmpeg": false,
            "text_split": eng.cfg.text_split,
            "trim_silence": eng.cfg.trim_silence,
            "ref_max_s": eng.cfg.ref_max_s,
            "dropout_guard": eng.cfg.dropout_guard,
            "dropout_retries": eng.cfg.dropout_retries,
            "retries": eng.retries,
            "idle_unload_s": eng.cfg.idle_unload_s,
        }),
    )
}

#[derive(Serialize)]
struct AudioReadyPayload<'a> {
    task_id: &'a str,
    turn_id: Option<&'a str>,
    audio: Bytes,
    audio_format: &'a str,
    audio_duration: f64,
    sample_rate: u32,
    text: &'a str,
    character_id: &'a str,
    language: &'a str,
    emotions: &'a [String],
    elapsed_ms: u64,
    is_final: bool,
    chunk_index: usize,
    chunk_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    fallback_from: Vec<String>,
    #[serde(skip_serializing_if = "str::is_empty")]
    warning: &'a str,
}

async fn handle_tts_gateway(state: Arc<ServerState>, socket: SocketRef, payload: Value) {
    let job = match parse_job(&payload) {
        Ok(j) => j,
        Err(e) => {
            let tid = payload.get("task_id").and_then(Value::as_str).unwrap_or("");
            let _ = socket.emit(
                "error",
                &json!({"task_id": tid, "error": format!("bad request: {e}")}),
            );
            return;
        }
    };
    let pieces = job.pieces();
    let pos = state.pending.fetch_add(1, Ordering::SeqCst);
    let _ = socket.emit(
        "task_queued",
        &json!({
            "task_id": job.task_id,
            "turn_id": job.turn_id,
            "sentence_count": pieces.len(),
            "queue_position": pos,
        }),
    );

    let sid = socket.id.to_string();
    let _guard = state.job_lock.lock().await;
    for (idx, piece) in pieces.iter().enumerate() {
        let connected = state.clients.lock().await.contains(&sid);
        if !connected {
            break;
        }
        let synth_res = {
            let mut eng = state.engine.lock().await;
            eng.synthesize_piece(&job, piece).await
        };
        match synth_res {
            Ok(out) => {
                let chunks: Vec<&[u8]> = if out.audio.is_empty() {
                    vec![&[]]
                } else {
                    out.audio.chunks(CHUNK_BYTES).collect()
                };
                let chunk_count = chunks.len();
                let total_ms = job.received.elapsed().as_millis() as u64;
                let last_piece = idx + 1 == pieces.len();
                for (c_idx, chunk) in chunks.into_iter().enumerate() {
                    let msg = AudioReadyPayload {
                        task_id: &job.task_id,
                        turn_id: job.turn_id.as_deref(),
                        audio: Bytes::copy_from_slice(chunk),
                        audio_format: &out.audio_format,
                        audio_duration: (out.duration_s * 1000.0).round() / 1000.0,
                        sample_rate: if out.audio_format == "opus" {
                            48000
                        } else {
                            out.sr
                        },
                        text: &out.text,
                        character_id: &out.character_id,
                        language: &job.language,
                        emotions: &out.emotions,
                        elapsed_ms: total_ms,
                        is_final: last_piece && c_idx + 1 == chunk_count,
                        chunk_index: c_idx,
                        chunk_count,
                        fallback_from: out.fallback.clone(),
                        warning: &out.warning,
                    };
                    let _ = socket.emit("audio_ready", &msg);
                }
            }
            Err(err) => {
                let _ = socket.emit(
                    "error",
                    &json!({
                        "task_id": job.task_id,
                        "turn_id": job.turn_id,
                        "error": err,
                    }),
                );
                break;
            }
        }
    }
    state.pending.fetch_sub(1, Ordering::SeqCst);
}

pub fn build_app(state: Arc<ServerState>) -> Router {
    let (layer, io) = SocketIo::builder()
        .transports([TransportType::Websocket])
        .max_payload(16 * 1024 * 1024)
        .build_layer();

    let sio_state = Arc::clone(&state);
    io.ns("/", move |socket: SocketRef| {
        let st = Arc::clone(&sio_state);
        async move {
            let sid = socket.id.to_string();
            st.clients.lock().await.insert(sid.clone());
            let st_disc = Arc::clone(&st);
            let sid_disc = sid.clone();
            socket.on_disconnect(move |_: SocketRef| {
                let s = Arc::clone(&st_disc);
                let id = sid_disc.clone();
                async move {
                    s.clients.lock().await.remove(&id);
                }
            });
            let st_req = Arc::clone(&st);
            socket.on(
                "tts_request_gateway",
                async move |sock: SocketRef, Data::<Value>(data)| {
                    let s = Arc::clone(&st_req);
                    handle_tts_gateway(s, sock, data).await;
                },
            );
        }
    });

    Router::new()
        .route("/", get(handle_index))
        .route("/ping", get(handle_ping))
        .route("/api/characters", get(handle_characters))
        .route("/api/health", get(handle_health))
        .with_state(Arc::clone(&state))
        .layer(layer)
        .layer(middleware::from_fn_with_state(
            state,
            no_web_pages_middleware,
        ))
}

pub async fn serve(
    cfg: TtsConfig,
    speakers: std::collections::BTreeMap<String, Speaker>,
) -> Result<(), String> {
    let own = own_names(&cfg.host);
    let mut engine = VoiceEngine::new(cfg.clone(), speakers.clone()).await;
    engine.state = "ready".into();
    let engine_arc = Arc::new(Mutex::new(engine));

    let state = Arc::new(ServerState {
        cfg: cfg.clone(),
        speakers,
        engine: Arc::clone(&engine_arc),
        job_lock: Arc::new(Mutex::new(())),
        pending: Arc::new(AtomicUsize::new(0)),
        clients: Arc::new(Mutex::new(BTreeSet::new())),
        started: Instant::now(),
        own_names_list: own,
    });

    // Background idle auto-unloader keeping low RAM footprint between utterances
    let idle_eng = Arc::clone(&engine_arc);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(15)).await;
            idle_eng.lock().await.unload_if_idle();
        }
    });

    let bind = format!("{}:{}", cfg.host, cfg.port);
    let listener = TcpListener::bind(&bind)
        .await
        .map_err(|e| format!("cannot listen on {bind}: {e}"))?;
    let app = build_app(state);
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|e| format!("TTS HTTP error: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn host_and_own_names_checks_match_policy() {
        let local = own_names("127.0.0.1").expect("loopback");
        assert!(local_name(Some("localhost:8002"), &local));
        assert!(local_name(Some("127.0.0.1:8002"), &local));
        assert!(local_name(Some("[::1]:8002"), &local));
        assert!(!local_name(Some("localhost.:8002"), &local));
        assert!(!local_name(Some("evil.example:8002"), &local));
        assert!(own_names("0.0.0.0").is_none());
    }

    #[tokio::test]
    async fn ping_health_and_guards_work_end_to_end() {
        let cfg = TtsConfig::default();
        let eng = VoiceEngine::new(cfg.clone(), BTreeMap::new()).await;
        let state = Arc::new(ServerState {
            cfg,
            speakers: BTreeMap::new(),
            engine: Arc::new(Mutex::new(eng)),
            job_lock: Arc::new(Mutex::new(())),
            pending: Arc::new(AtomicUsize::new(0)),
            clients: Arc::new(Mutex::new(BTreeSet::new())),
            started: Instant::now(),
            own_names_list: own_names("127.0.0.1"),
        });

        let app = build_app(Arc::clone(&state));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = openamika_po_contract::http::client_builder()
            .no_proxy()
            .build()
            .expect("client");
        let base = format!("http://{addr}");

        assert_eq!(
            client
                .get(format!("{base}/ping"))
                .send()
                .await
                .expect("ping")
                .status(),
            503
        );
        state.engine.lock().await.state = "ready".into();
        assert_eq!(
            client
                .get(format!("{base}/ping"))
                .send()
                .await
                .expect("ping ready")
                .text()
                .await
                .expect("text"),
            "ok"
        );
        assert_eq!(
            client
                .get(format!("{base}/socket.io/?EIO=4&transport=polling"))
                .send()
                .await
                .expect("polling rejected")
                .status(),
            400
        );
        assert_eq!(
            client
                .get(format!("{base}/ping"))
                .header("Host", "rebound.example:8002")
                .send()
                .await
                .expect("rebound rejected")
                .status(),
            400
        );

        srv.abort();
    }
}
