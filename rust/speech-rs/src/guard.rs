//! Local Host / Origin / Sec-Fetch guard (`speech/local_guard.py`).

#![forbid(unsafe_code)]

use std::env;
use std::net::IpAddr;
use std::sync::{LazyLock, Mutex};

use axum::extract::{ConnectInfo, State};
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE, HOST, ORIGIN};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use regex::Regex;
use url::Url;

pub const ALLOWED_HOSTS_ENV: &str = "OPENAMIKA_ALLOWED_HOSTS";
pub const LOCAL_NAMES: [&str; 3] = ["127.0.0.1", "localhost", "::1"];
pub const TAILSCALE_SUFFIX: &str = ".ts.net";
pub const OWN_FETCH_SITES: [&str; 2] = ["same-origin", "none"];
pub const MAX_BODY_BYTES: usize = 26 * 1024 * 1024;

static HOST_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\*\.)?[a-z0-9-]+(\.[a-z0-9-]+)*\.?$").unwrap());

#[derive(Debug, Clone)]
pub struct LocalGuardConfig {
    pub extra_hosts: Vec<String>,
    pub unusable_hosts: Vec<(String, String)>,
    pub listening_port: u16,
    pub max_body: usize,
    pub assume_tls: bool,
    proxy_noted: ArcBool,
}

type ArcBool = std::sync::Arc<std::sync::atomic::AtomicBool>;

impl LocalGuardConfig {
    pub fn from_env(listening_port: u16) -> Self {
        let raw = env::var(ALLOWED_HOSTS_ENV).unwrap_or_default();
        Self::new(&raw, listening_port)
    }

    pub fn new(allowed_hosts_raw: &str, listening_port: u16) -> Self {
        let (extra_hosts, unusable_hosts) = read_allowed_hosts(allowed_hosts_raw);
        for (entry, advice) in &unusable_hosts {
            eprintln!("[local_guard] {ALLOWED_HOSTS_ENV}: \"{entry}\" is not used: {advice}.");
        }
        Self {
            extra_hosts,
            unusable_hosts,
            listening_port,
            max_body: MAX_BODY_BYTES,
            assume_tls: false,
            proxy_noted: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    pub fn wrong_host(&self, name: Option<&str>) -> &'static str {
        if let Some(n) = name {
            if listed(n, &self.extra_hosts) {
                return "Host header does not match listening port or proxy configuration.";
            }
            if n.ends_with(TAILSCALE_SUFFIX) {
                return "Tailscale Serve name is only accepted through a HTTPS proxy.";
            }
        }
        "This gateway only accepts requests for localhost, 127.0.0.1, ::1, or OPENAMIKA_ALLOWED_HOSTS."
    }

    fn note_proxy(&self, name: Option<&str>, origin: Option<&str>) {
        if self.proxy_noted.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let (Some(n), Some(orig)) = (name, origin) else {
            return;
        };
        if !LOCAL_NAMES.contains(&n) {
            return;
        }
        if let Some((_, oh, _)) = origin_key(orig)
            && !LOCAL_NAMES.contains(&oh.as_str())
        {
            self.proxy_noted
                .store(true, std::sync::atomic::Ordering::Relaxed);
            eprintln!(
                "[local_guard] request for local name carried foreign Origin from reverse proxy"
            );
        }
    }
}

pub fn host_name(host: Option<&str>) -> Option<String> {
    let h = host?.trim();
    if h.is_empty() {
        return None;
    }
    let parsed = Url::parse(&format!("http://{h}")).ok()?;
    parsed.host_str().map(|s| s.to_ascii_lowercase())
}

pub fn host_port(host: Option<&str>) -> Option<u16> {
    let h = host?.trim();
    if h.is_empty() {
        return None;
    }
    Url::parse(&format!("http://{h}")).ok()?.port()
}

pub fn is_address(name: &str) -> bool {
    name.trim_matches(['[', ']']).parse::<IpAddr>().is_ok()
}

pub fn through_a_proxy(host: Option<&str>, listening_port: u16) -> bool {
    let port = host_port(host);
    match port {
        None => listening_port != 80 && listening_port != 443,
        Some(p) => p != listening_port,
    }
}

fn allowed_entry(entry: &str) -> Result<String, String> {
    if entry.contains("://") {
        let name = Url::parse(entry)
            .ok()
            .and_then(|u| u.host_str().map(String::from));
        return Err(match name {
            Some(n) => format!("write the name only: {n}"),
            None => "write a host name, not an address of a page".into(),
        });
    }
    if entry.contains(';') {
        let parts: Vec<&str> = entry
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        return Err(format!(
            "separate the names with commas: {}",
            parts.join(", ")
        ));
    }
    if entry.contains('/') {
        let name = host_name(entry.split('/').next());
        return Err(match name {
            Some(n) => format!("write the name only: {n}"),
            None => "write a host name, not a path".into(),
        });
    }
    if entry.contains('@') {
        let name = host_name(entry.rsplit('@').next());
        return Err(match name {
            Some(n) => format!("write the name only: {n}"),
            None => "write a host name, *.example.org or an IP address".into(),
        });
    }

    let candidate = if is_address(entry) {
        Some(entry.trim_matches(['[', ']']).to_string())
    } else {
        host_name(Some(entry))
    };

    if let Some(mut name) = candidate {
        if let Ok(ip) = name.trim_matches(['[', ']']).parse::<IpAddr>() {
            return Ok(ip.to_string());
        }
        if !name.is_ascii() {
            match idna::domain_to_ascii(&name) {
                Ok(ascii) => {
                    let (back, res) = idna::domain_to_unicode(&ascii);
                    if res.is_err() || back != name {
                        return Err(
                            "write the name in its xn-- form, as the browser sends it".into()
                        );
                    }
                    name = ascii;
                }
                Err(_) => {
                    return Err("write the name in its xn-- form, as the browser sends it".into());
                }
            }
        }
        if HOST_NAME_RE.is_match(&name) {
            return Ok(name);
        }
    }

    if entry.starts_with('*') || entry.starts_with('.') {
        return Err("write *.example.org for every name under example.org".into());
    }
    Err("write a host name, *.example.org or an IP address".into())
}

pub fn read_allowed_hosts(value: &str) -> (Vec<String>, Vec<(String, String)>) {
    let mut names = Vec::new();
    let mut unusable = Vec::new();
    for entry in value.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        match allowed_entry(entry) {
            Ok(name) => names.push(name),
            Err(advice) => unusable.push((entry.to_string(), advice)),
        }
    }
    (names, unusable)
}

pub fn listed(name: &str, extra: &[String]) -> bool {
    if name.is_empty() {
        return false;
    }
    if let Ok(ip) = name.trim_matches(['[', ']']).parse::<IpAddr>() {
        let s = ip.to_string();
        return extra.iter().any(|e| e == &s);
    }
    extra.iter().any(|entry| {
        if let Some(suffix) = entry.strip_prefix('*') {
            name.ends_with(suffix)
        } else {
            name == entry
        }
    })
}

pub fn host_allowed(name: Option<&str>, extra: &[String], secure: bool, proxied: bool) -> bool {
    let Some(n) = name else {
        return false;
    };
    if LOCAL_NAMES.contains(&n) || (is_address(n) && listed(n, extra)) {
        return true;
    }
    proxied && (listed(n, extra) || (secure && n.ends_with(TAILSCALE_SUFFIX)))
}

pub fn origin_key(origin: &str) -> Option<(String, String, u16)> {
    let parsed = Url::parse(origin.trim()).ok()?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") || !parsed.username().is_empty() {
        return None;
    }
    if (!parsed.path().is_empty() && parsed.path() != "/")
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let default_port = if scheme == "https" { 443 } else { 80 };
    let port = parsed.port().unwrap_or(default_port);
    Some((scheme, host, port))
}

pub fn without_default_port(host: &str, scheme: &str) -> String {
    let suffix = match scheme {
        "https" | "wss" => ":443",
        "http" | "ws" => ":80",
        _ => return host.to_string(),
    };
    host.strip_suffix(suffix).unwrap_or(host).to_string()
}

pub fn other_site_fetch(headers: &HeaderMap) -> bool {
    let site = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_ascii_lowercase());
    if let Some(ref s) = site
        && !OWN_FETCH_SITES.contains(&s.as_str())
    {
        return true;
    }
    let prefetch = headers.contains_key("sec-purpose") || headers.contains_key("purpose");
    prefetch && site.as_deref() != Some("same-origin")
}

/// Checks whether a request originated directly from this PC (loopback IP and
/// loopback Host header without a proxy forwarding mismatch).
pub fn is_local_request(peer: Option<IpAddr>, headers: &HeaderMap) -> bool {
    if let Some(ip) = peer
        && !ip.is_loopback()
    {
        return false;
    }
    let host = host_name(headers.get(HOST).and_then(|v| v.to_str().ok()));
    host.is_some_and(|h| LOCAL_NAMES.contains(&h.trim_matches(['[', ']'])))
}

pub fn same_origin_ok(headers: &HeaderMap, scheme_hint: &str) -> bool {
    let Some(host) = headers.get(HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let bare = without_default_port(host, scheme_hint);
    let own = format!("{scheme_hint}://{bare}");
    headers
        .get(ORIGIN)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|orig| origin_key(orig) == origin_key(&own))
}

fn plain_text_error(status: StatusCode, msg: &str) -> Response {
    (
        status,
        [(
            CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        )],
        msg.to_string(),
    )
        .into_response()
}

fn json_error(status: StatusCode, detail: &str) -> Response {
    (status, axum::Json(serde_json::json!({"detail": detail}))).into_response()
}

/// Axum middleware enforcing `LocalGuard` Host, Origin, `Sec-Fetch-*`, body size
/// cap, and clickjacking `FRAME_HEADERS` on HTML/304 responses.
pub async fn local_guard_middleware(
    State(cfg): State<LocalGuardConfig>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let headers = req.headers();
    let host_raw = headers
        .get(HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let origin_raw = headers
        .get(ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let is_ws = headers
        .get("upgrade")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let scheme = if cfg.assume_tls
        || headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|p| p.eq_ignore_ascii_case("https"))
    {
        "https"
    } else {
        "http"
    };
    let name = host_name(Some(&host_raw));
    let proxied = through_a_proxy(Some(&host_raw), cfg.listening_port);

    if !host_allowed(
        name.as_deref(),
        &cfg.extra_hosts,
        scheme == "https",
        proxied,
    ) {
        return if is_ws {
            StatusCode::FORBIDDEN.into_response()
        } else {
            plain_text_error(StatusCode::BAD_REQUEST, cfg.wrong_host(name.as_deref()))
        };
    }

    cfg.note_proxy(name.as_deref(), origin_raw.as_deref());
    let bare = without_default_port(&host_raw, scheme);
    let own = format!("{scheme}://{bare}");
    let foreign = origin_raw
        .as_deref()
        .is_some_and(|orig| origin_key(orig) != origin_key(&own));

    if is_ws {
        if foreign {
            return StatusCode::FORBIDDEN.into_response();
        }
        return next.run(req).await;
    }

    let reading = matches!(*req.method(), Method::GET | Method::HEAD);
    if foreign && !reading {
        return json_error(
            StatusCode::FORBIDDEN,
            "Cross-origin state-changing requests are refused.",
        );
    }
    if reading && req.uri().path().starts_with("/api/") && (foreign || other_site_fetch(headers)) {
        return json_error(
            StatusCode::FORBIDDEN,
            "Foreign or prefetched reads on /api/ are refused.",
        );
    }
    if let Some(len) = headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<usize>().ok())
        && len > cfg.max_body
    {
        return json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body exceeds gateway size limit.",
        );
    }

    let mut resp = next.run(req).await;
    let is_html = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("text/html"));
    if is_html || resp.status() == StatusCode::NOT_MODIFIED {
        let rh = resp.headers_mut();
        let csp = HeaderName::from_static("content-security-policy");
        let xfo = HeaderName::from_static("x-frame-options");
        rh.entry(csp)
            .or_insert_with(|| HeaderValue::from_static("frame-ancestors 'self'"));
        rh.entry(xfo)
            .or_insert_with(|| HeaderValue::from_static("SAMEORIGIN"));
    }
    resp
}

pub fn peer_ip(ci: Option<&ConnectInfo<std::net::SocketAddr>>) -> Option<IpAddr> {
    ci.map(|c| c.0.ip())
}

// Keep `Mutex` warning-free when tests aren't checking static locks.
pub static GUARD_INIT: LazyLock<Mutex<bool>> = LazyLock::new(|| Mutex::new(true));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowed_hosts_and_origin_validation() {
        let (extra, bad) = read_allowed_hosts("*.home.arpa, 192.168.1.5, http://bad.local");
        assert_eq!(extra, vec!["*.home.arpa", "192.168.1.5"]);
        assert_eq!(bad.len(), 1);
        assert!(host_allowed(Some("amika.home.arpa"), &extra, false, true));
        assert!(!host_allowed(Some("home.arpa"), &extra, false, true));
        assert!(!host_allowed(Some("evil.ts.net"), &extra, false, true));
        assert!(host_allowed(Some("box.ts.net"), &extra, true, true));
        assert_eq!(
            origin_key("https://example.org:443"),
            origin_key("https://example.org")
        );
    }
}
