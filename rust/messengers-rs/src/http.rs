//! Axum HTTP service on `127.0.0.1:5215` with `local_callers_only` DNS-rebinding & CSRF guards.

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::config::{apply_save, limits_discord_telegram};
use crate::outbox::{LocalChat, TURN_TIMEOUT_S};
use crate::service::Service;
use crate::text::incoming_text;

pub const MAX_BODY: usize = 64 * 1024;
pub const SETTLE_S: f64 = 1.5;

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

fn is_local_host(host: Option<&str>) -> bool {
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
    matches!(name, "localhost" | "127.0.0.1" | "::1")
}

async fn local_callers_only(req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok());
    if !is_local_host(host) {
        return json_resp(
            StatusCode::BAD_REQUEST,
            json!({"ok": false, "error": "This service answers only to this PC's own names (localhost, 127.0.0.1)."}),
        );
    }
    if req.headers().contains_key(header::ORIGIN) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({"ok": false, "error": "Requests from web pages are refused: the Setup page goes through the speech gateway."}),
        );
    }
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        let action = req
            .headers()
            .get("x-build-f-action")
            .and_then(|v| v.to_str().ok());
        if action != Some("messengers") {
            return json_resp(
                StatusCode::FORBIDDEN,
                json!({"ok": false, "error": "Send the header X-Build-F-Action: messengers (docs/MESSENGERS.md)."}),
            );
        }
        let ct = req
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if ct != "application/json" {
            return json_resp(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                json!({"ok": false, "error": "JSON is required (Content-Type: application/json)."}),
            );
        }
    }
    next.run(req).await
}

async fn read_json_body(body: Body) -> Result<Value, Response> {
    let bytes = axum::body::to_bytes(body, MAX_BODY + 1)
        .await
        .map_err(|_| {
            json_resp(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"ok": false, "error": format!("A request to this service is at most {MAX_BODY} bytes.")}),
            )
        })?;
    if bytes.len() > MAX_BODY {
        return Err(json_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"ok": false, "error": format!("A request to this service is at most {MAX_BODY} bytes.")}),
        ));
    }
    serde_json::from_slice(&bytes).map_err(|_| {
        json_resp(
            StatusCode::BAD_REQUEST,
            json!({"ok": false, "error": "Invalid JSON."}),
        )
    })
}

async fn handle_health(State(svc): State<Arc<Service>>) -> Response {
    json_resp(StatusCode::OK, svc.health().await)
}

async fn handle_status(State(svc): State<Arc<Service>>) -> Response {
    json_resp(StatusCode::OK, svc.status().await)
}

async fn handle_config(State(svc): State<Arc<Service>>, body: Body) -> Response {
    let doc = match read_json_body(body).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if !doc.is_object() {
        return json_resp(
            StatusCode::BAD_REQUEST,
            json!({"ok": false, "error": "A JSON object is required."}),
        );
    }
    let known = svc.known_bots().await;
    let saved = {
        let cur = svc.cfg.read().await;
        match apply_save(&cur, &doc, &known) {
            Ok(s) => s,
            Err(refused) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    json!({"ok": false, "code": refused.code, "error": refused.error}),
                );
            }
        }
    };
    let before = {
        let mut cur = svc.cfg.write().await;
        let prev = cur.clone();
        *cur = saved.cfg;
        prev
    };
    if svc.save().await.is_err() {
        *svc.cfg.write().await = before;
        return json_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"ok": false, "error": "config/messengers.json could not be written, so nothing was changed."}),
        );
    }
    let reopened = if !saved.reopen.is_empty() {
        svc.reopen(&saved.reopen).await
    } else {
        Vec::new()
    };
    if saved.reconnect {
        svc.reconnect("discord").await;
    }
    let restarted = svc.apply().await;
    if !restarted.is_empty() {
        tokio::time::sleep(Duration::from_secs_f64(SETTLE_S)).await;
    }
    let mut answer = svc.status().await;
    if let Some(m) = answer.as_object_mut() {
        m.insert(
            "saved".into(),
            json!({
                "restarted": restarted,
                "reopened": reopened,
                "unread": saved.unread,
                "changed": saved.changed,
                "never_say": saved.never_say,
            }),
        );
    }
    json_resp(StatusCode::OK, answer)
}

async fn handle_channels(State(svc): State<Arc<Service>>) -> Response {
    json_resp(StatusCode::OK, svc.discord.channel_listing().await)
}

async fn handle_advisor_test(State(svc): State<Arc<Service>>, body: Body) -> Response {
    let doc = match read_json_body(body).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let use_kind = doc.get("use").and_then(Value::as_str).unwrap_or("");
    if !matches!(use_kind, "chime" | "post") {
        return json_resp(
            StatusCode::BAD_REQUEST,
            json!({"ok": false, "code": "use", "error": "use is chime or post."}),
        );
    }
    json_resp(StatusCode::OK, svc.advisor_test(use_kind).await)
}

async fn handle_text(State(svc): State<Arc<Service>>, body: Body) -> Response {
    let doc = match read_json_body(body).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let raw_text = doc
        .as_object()
        .and_then(|m| m.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let message = incoming_text(raw_text);
    if message.is_empty() {
        return json_resp(
            StatusCode::BAD_REQUEST,
            json!({"ok": false, "error": "text is required"}),
        );
    }
    let chat = Arc::new(LocalChat::new());
    let _ = limits_discord_telegram("local");
    svc.outbox.put(chat.clone(), message, "local".into()).await;
    if !chat.done_flag.load(std::sync::atomic::Ordering::SeqCst) {
        let _ = tokio::time::timeout(
            Duration::from_secs(2 * TURN_TIMEOUT_S),
            chat.finished.notified(),
        )
        .await;
    }
    let replies = chat.replies.lock().await.clone();
    let finished = chat.done_flag.load(std::sync::atomic::Ordering::SeqCst);
    json_resp(
        StatusCode::OK,
        json!({"ok": true, "replies": replies, "finished": finished}),
    )
}

pub fn build_router(svc: Arc<Service>) -> Router {
    Router::new()
        .route("/health", get(handle_health))
        .route("/api/status", get(handle_status))
        .route("/api/config", post(handle_config))
        .route("/api/channels", get(handle_channels))
        .route("/api/advisor_test", post(handle_advisor_test))
        .route("/api/text", post(handle_text))
        .layer(middleware::from_fn(local_callers_only))
        .with_state(svc)
}

pub async fn serve(svc: Arc<Service>, listen_addr: &str) -> Result<(), String> {
    svc.spawn_background();
    svc.apply().await;
    let listener = TcpListener::bind(listen_addr)
        .await
        .map_err(|e| format!("failed to bind {listen_addr}: {e}"))?;
    eprintln!(
        "messengers on http://{listen_addr} · brain {} · config {}",
        svc.hane_url,
        svc.config_path.display()
    );
    let app = build_router(svc.clone());
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|e| format!("messengers HTTP error: {e}"))?;
    svc.discord.stop().await;
    svc.telegram.stop().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn http_api_enforces_local_guards_and_saves_config() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cfg_path = tmp.path().join("messengers.json");
        let svc = Service::new(cfg_path.clone(), "http://127.0.0.1:1".into());
        let app = build_router(svc);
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

        let health: Value = client
            .get(format!("{base}/health"))
            .send()
            .await
            .expect("health")
            .json()
            .await
            .expect("json");
        assert_eq!(health["component"], "messengers");
        assert_eq!(health["ok"], true);

        let origin_refused = client
            .get(format!("{base}/api/status"))
            .header("Origin", "https://evil.example")
            .send()
            .await
            .expect("origin");
        assert_eq!(origin_refused.status(), 403);

        let no_action = client
            .post(format!("{base}/api/config"))
            .json(&json!({"sfx_emoji": true}))
            .send()
            .await
            .expect("no action");
        assert_eq!(no_action.status(), 403);

        let saved: Value = client
            .post(format!("{base}/api/config"))
            .header("X-Build-F-Action", "messengers")
            .json(&json!({"sfx_emoji": true, "telegram": {"allowed_users": "123, 456"}}))
            .send()
            .await
            .expect("save")
            .json()
            .await
            .expect("saved json");
        assert_eq!(saved["ok"], true);
        assert_eq!(saved["sfx_emoji"], true);
        assert_eq!(saved["telegram"]["allowed_users"], json!(["123", "456"]));
        assert!(cfg_path.exists());

        srv.abort();
    }
}
