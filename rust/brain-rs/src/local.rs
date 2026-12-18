//! `f_local.py` — Loopback-only, no-`Origin`, no-Fetch-Metadata middleware and action header guard.

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::header::{HOST, ORIGIN};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use url::Url;

const LOGGED_MAX: usize = 50;

#[derive(Default)]
pub struct LocalLogState {
    seen: Mutex<HashSet<String>>,
}

impl LocalLogState {
    fn log_once(&self, path: &str, why: &str, what: &str) {
        if let Ok(mut guard) = self.seen.lock()
            && !guard.contains(what)
            && guard.len() < LOGGED_MAX
        {
            guard.insert(what.to_string());
            let clean_path: String = path.chars().take(80).collect();
            eprintln!("[brain] refused a request for {clean_path:?} ({what}): {why}");
        }
    }
}

pub fn host_is_local(host: Option<&str>) -> bool {
    let Some(raw) = host else {
        return false;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Ok(parsed) = Url::parse(&format!("http://{trimmed}")) else {
        return false;
    };
    matches!(
        parsed.host_str().map(|s| s.to_ascii_lowercase()).as_deref(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
    )
}

pub fn peer_is_local(ip: Option<IpAddr>) -> bool {
    let Some(addr) = ip else {
        return false;
    };
    match addr {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                mapped.is_loopback()
            } else {
                v6.is_loopback()
            }
        }
    }
}

fn header_ascii(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

pub fn typed_address(method: &Method, path: &str, headers: &HeaderMap) -> bool {
    if method != Method::GET || path != "/" {
        return false;
    }
    let site = header_ascii(headers, "sec-fetch-site")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let has_purpose = headers.contains_key("sec-purpose") || headers.contains_key("purpose");
    site == "none" && !has_purpose
}

pub fn refusal(
    method: &Method,
    path: &str,
    peer: Option<IpAddr>,
    headers: &HeaderMap,
) -> Option<(String, String)> {
    let host = header_ascii(headers, HOST.as_str());
    if !host_is_local(host.as_deref()) {
        let what = match host {
            Some(h) => format!("Host {:?}", h.chars().take(80).collect::<String>()),
            None => "no Host header".into(),
        };
        return Some((
            "The brain answers only requests addressed to this PC (localhost, 127.0.0.1 or [::1])."
                .into(),
            what,
        ));
    }
    if !peer_is_local(peer) {
        let what = match peer {
            Some(p) => format!("from {p}"),
            None => "no peer address".into(),
        };
        return Some((
            "The brain answers only programs on this PC (the request came from another address)."
                .into(),
            what,
        ));
    }
    if let Some(origin) = header_ascii(headers, ORIGIN.as_str()) {
        return Some((
            "The brain answers only OpenAmika's own programs, not web pages (the request carries an Origin header)."
                .into(),
            format!("Origin {:?}", origin.chars().take(80).collect::<String>()),
        ));
    }
    let mut browser_marks = Vec::new();
    for (k, _) in headers {
        let lower = k.as_str().to_ascii_lowercase();
        if lower.starts_with("sec-fetch-") || lower == "sec-purpose" || lower == "purpose" {
            browser_marks.push(lower);
        }
    }
    if !browser_marks.is_empty() && !typed_address(method, path, headers) {
        let priority = ["sec-purpose", "purpose", "sec-fetch-site"];
        let key = priority
            .iter()
            .find(|p| browser_marks.iter().any(|m| m == **p))
            .map(|s| (*s).to_string())
            .unwrap_or_else(|| {
                browser_marks.sort();
                browser_marks[0].clone()
            });
        let val = header_ascii(headers, &key).unwrap_or_default();
        return Some((
            "The brain answers only OpenAmika's own programs, not web pages (a browser sent this request)."
                .into(),
            format!(
                "{key} {:?}",
                val.chars().take(40).collect::<String>()
            ),
        ));
    }
    None
}

pub async fn local_only_middleware(
    State(log_state): State<Arc<LocalLogState>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip());
    if let Some((why, what)) = refusal(req.method(), req.uri().path(), peer, req.headers()) {
        log_state.log_once(req.uri().path(), &why, &what);
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": why})),
        )
            .into_response();
    }
    next.run(req).await
}

pub fn check_action_headers(headers: &HeaderMap, expected_action: &str) -> Result<(), String> {
    if headers.contains_key(ORIGIN)
        || headers
            .get("x-build-f-action")
            .and_then(|v| v.to_str().ok())
            != Some(expected_action)
    {
        return Err("Use the OpenAmika page for this action.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn host_and_peer_loopback_validation() {
        assert!(host_is_local(Some("localhost:5202")));
        assert!(host_is_local(Some("127.0.0.1:5202")));
        assert!(host_is_local(Some("[::1]:5202")));
        assert!(!host_is_local(Some("evil.localhost")));
        assert!(!host_is_local(Some("192.168.1.5:5202")));
        assert!(peer_is_local(Some("127.0.0.1".parse().unwrap())));
        assert!(peer_is_local(Some("::ffff:127.0.0.1".parse().unwrap())));
        assert!(!peer_is_local(Some("8.8.8.8".parse().unwrap())));
    }

    #[test]
    fn browser_origin_and_fetch_metadata_refused_except_typed_root() {
        let mut h = HeaderMap::new();
        h.insert(HOST, HeaderValue::from_static("127.0.0.1:5202"));
        let loop_ip = Some("127.0.0.1".parse().unwrap());
        assert!(refusal(&Method::GET, "/api/evo/health", loop_ip, &h).is_none());

        h.insert(ORIGIN, HeaderValue::from_static("http://evil.example"));
        assert!(refusal(&Method::GET, "/api/evo/health", loop_ip, &h).is_some());

        h.remove(ORIGIN);
        h.insert("sec-fetch-site", HeaderValue::from_static("none"));
        assert!(refusal(&Method::GET, "/", loop_ip, &h).is_none());
        assert!(refusal(&Method::GET, "/api/evo/health", loop_ip, &h).is_some());
    }
}
