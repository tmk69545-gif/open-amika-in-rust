//! Integrity ledger (`Verified`/`Ledger`), SHA-256 hashing, Hugging Face
//! paths/token handling, and resumable HTTP downloads (`SameHostAuthRedirect`).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use futures_util::StreamExt;
use reqwest::header::{AUTHORIZATION, CONTENT_LENGTH, CONTENT_RANGE, LOCATION, RANGE, USER_AGENT};
use reqwest::redirect::Policy;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use url::Url;

pub const HF_SITE: &str = "https://huggingface.co";
pub const TOKEN_HOSTS: &[&str] = &["huggingface.co"];
pub const SETUP_UA: &str = "OpenAmika-setup/1.0";
const HASH_CHUNK: usize = 8 << 20;
const RETRY_HTTP: &[u16] = &[408, 425, 429, 500, 502, 503, 504];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchOutcome {
    Present,
    Downloaded,
}

#[derive(Debug, Clone)]
pub enum FetchError {
    Integrity(String),
    HttpStatus {
        url: String,
        code: u16,
        reason: String,
        error_code: String,
    },
    Setup(String),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Integrity(msg) | Self::Setup(msg) => f.write_str(msg),
            Self::HttpStatus {
                url,
                code,
                reason,
                error_code,
            } => {
                if error_code.is_empty() {
                    write!(f, "{url}: HTTP {code} {reason}")
                } else {
                    write!(f, "{url}: HTTP {code} {reason} ({error_code})")
                }
            }
        }
    }
}

impl std::error::Error for FetchError {}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileStamp {
    pub sha256: String,
    pub size: u64,
    pub mtime_ns: u128,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LedgerData {
    #[serde(flatten)]
    pub files: BTreeMap<String, serde_json::Value>,
}

/// Remembers file hashes by size and modification time so re-runs do not
/// re-hash multi-gigabyte artifacts unnecessarily.
#[derive(Debug, Clone)]
pub struct Verified {
    pub path: PathBuf,
    pub keep: bool,
    pub unwritable: bool,
    files: BTreeMap<String, FileStamp>,
    installed: BTreeMap<String, String>,
}

impl Verified {
    /// Load an existing verification ledger or start an empty one.
    pub fn load(path: PathBuf, keep: bool) -> Self {
        let mut files = BTreeMap::new();
        let mut installed = BTreeMap::new();
        if let Ok(raw) = fs::read_to_string(&path)
            && let Ok(mut map) = serde_json::from_str::<BTreeMap<String, serde_json::Value>>(&raw)
        {
            if let Some(inst) = map
                .remove("_installed")
                .and_then(|v| v.as_object().cloned())
            {
                for (k, v) in inst {
                    if let Some(s) = v.as_str() {
                        installed.insert(k, s.to_string());
                    }
                }
            }
            for (k, v) in map {
                if let Ok(stamp) = serde_json::from_value::<FileStamp>(v) {
                    files.insert(k, stamp);
                }
            }
        }
        Self {
            path,
            keep,
            unwritable: false,
            files,
            installed,
        }
    }

    pub fn ok(&mut self, path: &Path, size: u64, sha: &str) -> bool {
        let Ok(meta) = fs::metadata(path) else {
            return false;
        };
        if !meta.is_file() || meta.len() != size {
            return false;
        }
        self.sha256(path).is_ok_and(|got| got == sha)
    }

    pub fn sha256(&mut self, path: &Path) -> Result<String, std::io::Error> {
        let meta = fs::metadata(path)?;
        let mtime = mtime_ns(&meta);
        let key = path.to_string_lossy().into_owned();
        if let Some(rec) = self.files.get(&key)
            && rec.mtime_ns == mtime
            && rec.size == meta.len()
            && !rec.sha256.is_empty()
        {
            return Ok(rec.sha256.clone());
        }
        let got = sha256_file(path)?;
        self.record(path, meta.len(), &got);
        Ok(got)
    }

    pub fn record(&mut self, path: &Path, size: u64, sha: &str) {
        let mtime = fs::metadata(path).map(|m| mtime_ns(&m)).unwrap_or(0);
        let key = path.to_string_lossy().into_owned();
        self.files.insert(
            key,
            FileStamp {
                sha256: sha.to_string(),
                size,
                mtime_ns: mtime,
            },
        );
        self.save();
    }

    pub fn installed(&mut self, path: &Path) -> Result<(), std::io::Error> {
        let digest = self.sha256(path)?;
        let key = path.to_string_lossy().into_owned();
        self.installed.insert(key, digest);
        self.save();
        Ok(())
    }

    pub fn as_installed(&mut self, path: &Path) -> bool {
        let key = path.to_string_lossy().into_owned();
        let Some(want) = self.installed.get(&key).cloned() else {
            return false;
        };
        if !path.is_file() {
            return false;
        }
        self.sha256(path).is_ok_and(|got| got == want)
    }

    pub fn save(&mut self) {
        if !self.keep || self.unwritable {
            return;
        }
        let mut root = BTreeMap::new();
        for (k, v) in &self.files {
            if let Ok(val) = serde_json::to_value(v) {
                root.insert(k.clone(), val);
            }
        }
        if !self.installed.is_empty()
            && let Ok(val) = serde_json::to_value(&self.installed)
        {
            root.insert("_installed".to_string(), val);
        }
        let write_result = (|| -> std::io::Result<()> {
            if let Some(parent) = self.path.parent() {
                fs::create_dir_all(parent)?;
            }
            let json = serde_json::to_string_pretty(&root).map_err(std::io::Error::other)?;
            fs::write(&self.path, json)
        })();
        if let Err(err) = write_result {
            self.unwritable = true;
            eprintln!(
                "[setup] the hashes of the files just checked could not be remembered in {} ({err}): the next start hashes them again",
                self.path.display()
            );
        }
    }
}

fn mtime_ns(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

pub fn sha256_file(path: &Path) -> Result<String, std::io::Error> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_CHUNK];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn amount(size: u64) -> String {
    if size < 1_000_000 {
        format!("{size} bytes")
    } else if size < 1_000_000_000 {
        format!("{} MB", (size as f64 / 1e6).round() as u64)
    } else {
        format!("{:.1} GB", size as f64 / 1e9)
    }
}

pub fn progress_line(name: &str, done: u64, total: u64, rate: f64) -> String {
    let speed = if rate >= 1e5 {
        format!("{:.1} MB/s", rate / 1e6)
    } else {
        format!("{:.0} KB/s", rate / 1e3)
    };
    if total == 0 {
        return format!(
            "{name}: {} MB so far, {speed}",
            (done as f64 / 1e6).round() as u64
        );
    }
    let left = total.saturating_sub(done);
    let left_text = if left >= 1_000_000_000 {
        format!("{:.1} GB", left as f64 / 1e9)
    } else {
        format!("{} MB", (left as f64 / 1e6).round() as u64)
    };
    let when = if rate > 0.0 && left > 0 {
        let eta = left as f64 / rate;
        if eta >= 5400.0 {
            format!(", about {:.1} h", eta / 3600.0)
        } else {
            format!(", about {} min", ((eta / 60.0).round() as u64).max(1))
        }
    } else {
        String::new()
    };
    let pct = done.saturating_mul(100) / total;
    format!(
        "{name}: {} / {} MB ({pct}%), {speed}, {left_text} left{when}",
        (done as f64 / 1e6).round() as u64,
        (total as f64 / 1e6).round() as u64
    )
}

pub fn hf_endpoint() -> String {
    env::var("HF_ENDPOINT")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| HF_SITE.to_string())
}

pub fn hf_home() -> PathBuf {
    if let Ok(home) = env::var("HF_HOME")
        && !home.trim().is_empty()
    {
        return expand_home(home.trim());
    }
    let cache = env::var("XDG_CACHE_HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|s| expand_home(s.trim()))
        .unwrap_or_else(|| user_home().join(".cache"));
    cache.join("huggingface")
}

pub fn hf_token_file() -> PathBuf {
    if let Ok(path) = env::var("HF_TOKEN_PATH")
        && !path.trim().is_empty()
    {
        return expand_home(path.trim());
    }
    hf_home().join("token")
}

pub fn hub_cache() -> PathBuf {
    if let Ok(hub) = env::var("HF_HUB_CACHE")
        && !hub.trim().is_empty()
    {
        return expand_home(hub.trim());
    }
    if let Ok(hub) = env::var("HUGGINGFACE_HUB_CACHE")
        && !hub.trim().is_empty()
    {
        return expand_home(hub.trim());
    }
    hf_home().join("hub")
}

pub fn hf_token(explicit: Option<&str>) -> (Option<String>, &'static str) {
    if let Some(tok) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return (Some(tok.to_string()), "--hf-token");
    }
    for (var, label) in [
        ("HF_TOKEN", "HF_TOKEN"),
        ("HUGGING_FACE_HUB_TOKEN", "HUGGING_FACE_HUB_TOKEN"),
    ] {
        if let Ok(tok) = env::var(var)
            && !tok.trim().is_empty()
        {
            return (Some(tok.trim().to_string()), label);
        }
    }
    if let Ok(disabled) = env::var("HF_HUB_DISABLE_IMPLICIT_TOKEN")
        && matches!(
            disabled.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    {
        return (None, "");
    }
    if let Ok(saved) = fs::read_to_string(hf_token_file()) {
        let trimmed = saved.trim();
        if !trimmed.is_empty() {
            return (Some(trimmed.to_string()), "`hf auth login`");
        }
    }
    (None, "")
}

pub fn token_goes_to(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    let Some(host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    TOKEN_HOSTS
        .iter()
        .any(|&h| host == h || host.ends_with(&format!(".{h}")))
}

fn user_home() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn expand_home(raw: &str) -> PathBuf {
    if raw == "~" {
        return user_home();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return user_home().join(rest);
    }
    PathBuf::from(raw)
}

#[derive(Debug, Clone)]
pub struct FetchOptions<'a> {
    pub url: &'a str,
    pub dest: &'a Path,
    pub size: Option<u64>,
    pub sha: Option<&'a str>,
    pub label: Option<&'a str>,
    pub resume: bool,
    pub retries: usize,
    pub auth: Option<&'a str>,
}

/// Build an HTTP client that disables automatic redirects so `fetch` controls
/// `SameHostAuthRedirect` manually.
pub fn build_http_client(timeout_s: u64) -> Result<Client, FetchError> {
    openamika_po_contract::http::client_builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(timeout_s))
        .build()
        .map_err(|e| FetchError::Setup(format!("cannot create HTTP client: {e}")))
}

pub fn remote_size_from_headers(
    status: StatusCode,
    headers: &reqwest::header::HeaderMap,
    have: u64,
) -> Option<u64> {
    if status == StatusCode::PARTIAL_CONTENT
        && let Some(cr) = headers.get(CONTENT_RANGE).and_then(|v| v.to_str().ok())
        && let Some((_, total_str)) = cr.rsplit_once('/')
        && let Ok(total) = total_str.trim().parse::<u64>()
    {
        return Some(total);
    }
    if let Some(cl) = headers.get(CONTENT_LENGTH).and_then(|v| v.to_str().ok())
        && let Ok(len) = cl.trim().parse::<u64>()
    {
        return Some(
            len + if status == StatusCode::PARTIAL_CONTENT {
                have
            } else {
                0
            },
        );
    }
    None
}

async fn open_following_same_host_auth(
    client: &Client,
    url: &str,
    range_start: Option<u64>,
    auth: Option<&str>,
    ua: &str,
) -> Result<reqwest::Response, FetchError> {
    let mut current = Url::parse(url)
        .map_err(|e| FetchError::Setup(format!("invalid download url {url}: {e}")))?;
    let initial_netloc = netloc_string(&current);

    for _hop in 0..10 {
        let mut req = client.get(current.clone()).header(USER_AGENT, ua);
        if let Some(tok) = auth
            && netloc_string(&current) == initial_netloc
            && token_goes_to(current.as_str())
        {
            req = req.header(AUTHORIZATION, format!("Bearer {tok}"));
        }
        if let Some(have) = range_start {
            req = req.header(RANGE, format!("bytes={have}-"));
        }
        let resp = req
            .send()
            .await
            .map_err(|e| FetchError::Setup(format!("{current}: {e}")))?;
        if resp.status().is_redirection()
            && let Some(loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok())
        {
            current = current
                .join(loc)
                .map_err(|e| FetchError::Setup(format!("bad redirect {loc}: {e}")))?;
            continue;
        }
        return Ok(resp);
    }
    Err(FetchError::Setup(format!("{url}: too many redirects")))
}

fn netloc_string(url: &Url) -> String {
    match url.port() {
        Some(p) => format!("{}:{p}", url.host_str().unwrap_or("")),
        None => url.host_str().unwrap_or("").to_string(),
    }
}

/// Download `opts.url` into `opts.dest` through a `.part` file, verifying expected
/// byte count and SHA-256 before moving into place.
pub async fn fetch(
    client: &Client,
    opts: FetchOptions<'_>,
    mut ver: Option<&mut Verified>,
) -> Result<FetchOutcome, FetchError> {
    if let (Some(sha), Some(size), Some(v)) = (opts.sha, opts.size, ver.as_deref_mut())
        && v.ok(opts.dest, size, sha)
    {
        return Ok(FetchOutcome::Present);
    }
    if opts.label.is_some() || opts.size.is_some_and(|s| s > 50_000_000) {
        let name = opts.label.map(ToString::to_string).unwrap_or_else(|| {
            opts.dest
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        });
        let suffix = opts
            .size
            .map(|s| format!(" ({})", amount(s)))
            .unwrap_or_default();
        eprintln!("[setup] downloading {name}{suffix}");
    }

    if let Some(parent) = opts.dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| FetchError::Setup(format!("mkdir {}: {e}", parent.display())))?;
    }
    let part = part_path(opts.dest);
    let mut fresh_start_left = true;
    let mut attempt = 0usize;

    loop {
        attempt += 1;
        match try_fetch_once(client, &opts, &part, &mut fresh_start_left, &mut attempt).await {
            Ok(()) => {
                tokio::fs::rename(&part, opts.dest).await.map_err(|e| {
                    FetchError::Setup(format!("rename {}: {e}", opts.dest.display()))
                })?;
                if let (Some(sha), Some(size), Some(v)) = (opts.sha, opts.size, ver.as_deref_mut())
                {
                    v.record(opts.dest, size, sha);
                }
                return Ok(FetchOutcome::Downloaded);
            }
            Err(TryFetchOutcome::Retry(err)) => {
                if attempt >= opts.retries.max(1) {
                    return Err(FetchError::Setup(format!(
                        "download failed after {} tries: {}: {err}",
                        opts.retries.max(1),
                        opts.url
                    )));
                }
                eprintln!(
                    "[setup]   {}: {err} (retrying in {} s)",
                    opts.dest.file_name().unwrap_or_default().to_string_lossy(),
                    3 * attempt
                );
                tokio::time::sleep(Duration::from_secs((3 * attempt) as u64)).await;
            }
            Err(TryFetchOutcome::RetryImmediate) => continue,
            Err(TryFetchOutcome::Fatal(err)) => return Err(err),
        }
    }
}

enum TryFetchOutcome {
    Retry(String),
    RetryImmediate,
    Fatal(FetchError),
}

async fn try_fetch_once(
    client: &Client,
    opts: &FetchOptions<'_>,
    part: &Path,
    fresh_start_left: &mut bool,
    attempt: &mut usize,
) -> Result<(), TryFetchOutcome> {
    if !opts.resume {
        let _ = tokio::fs::remove_file(part).await;
    }
    let mut have = tokio::fs::metadata(part)
        .await
        .map(|m| m.len())
        .unwrap_or(0);
    if let Some(size) = opts.size
        && have > size
    {
        let _ = tokio::fs::remove_file(part).await;
        have = 0;
    }
    let mut resumed = have > 0;

    if !opts.size.is_some_and(|size| have == size) {
        let range = if have > 0 { Some(have) } else { None };
        let resp = open_following_same_host_auth(client, opts.url, range, opts.auth, SETUP_UA)
            .await
            .map_err(|e| TryFetchOutcome::Retry(e.to_string()))?;

        let status = resp.status();
        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            let _ = tokio::fs::remove_file(part).await;
            return Err(TryFetchOutcome::Retry(format!("HTTP {status}")));
        }
        if !status.is_success() {
            let code = status.as_u16();
            let err_code = resp
                .headers()
                .get("x-error-code")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let msg = FetchError::HttpStatus {
                url: opts.url.to_string(),
                code,
                reason: status.canonical_reason().unwrap_or("").to_string(),
                error_code: err_code,
            };
            if RETRY_HTTP.contains(&code) {
                return Err(TryFetchOutcome::Retry(msg.to_string()));
            }
            return Err(TryFetchOutcome::Fatal(msg));
        }

        if have > 0 && status != StatusCode::PARTIAL_CONTENT {
            have = 0;
            resumed = false;
        }
        let announced = remote_size_from_headers(status, resp.headers(), have);
        if let (Some(size), Some(ann)) = (opts.size, announced)
            && ann != size
        {
            let _ = tokio::fs::remove_file(part).await;
            return Err(TryFetchOutcome::Fatal(FetchError::Integrity(format!(
                "{}: {} serves {ann} bytes, pinned file has {size}",
                opts.dest.file_name().unwrap_or_default().to_string_lossy(),
                opts.url
            ))));
        }

        let total = opts.size.or(announced).unwrap_or(0);
        let mut out = if have > 0 {
            tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(part)
                .await
        } else {
            tokio::fs::File::create(part).await
        }
        .map_err(|e| TryFetchOutcome::Retry(e.to_string()))?;

        let mut done = have;
        let mut done_last = have;
        let mut t_last = Instant::now();
        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let block = chunk_res.map_err(|e| TryFetchOutcome::Retry(e.to_string()))?;
            if let Some(size) = opts.size
                && done + (block.len() as u64) > size
            {
                let _ = tokio::fs::remove_file(part).await;
                return Err(TryFetchOutcome::Fatal(FetchError::Integrity(format!(
                    "{}: {} sends more than the {size} bytes the pinned file has",
                    opts.dest.file_name().unwrap_or_default().to_string_lossy(),
                    opts.url
                ))));
            }
            out.write_all(&block)
                .await
                .map_err(|e| TryFetchOutcome::Retry(e.to_string()))?;
            done += block.len() as u64;
            if t_last.elapsed() >= Duration::from_secs(10) {
                let rate = (done - done_last) as f64 / t_last.elapsed().as_secs_f64().max(1e-6);
                let name = opts.dest.file_name().unwrap_or_default().to_string_lossy();
                eprintln!("[setup]   {}", progress_line(&name, done, total, rate));
                t_last = Instant::now();
                done_last = done;
            }
        }
        out.flush()
            .await
            .map_err(|e| TryFetchOutcome::Retry(e.to_string()))?;
    }

    let got_size = tokio::fs::metadata(part)
        .await
        .map(|m| m.len())
        .map_err(|e| TryFetchOutcome::Retry(e.to_string()))?;
    if let Some(size) = opts.size {
        if got_size < size {
            return Err(TryFetchOutcome::Retry(format!(
                "got {got_size} of {size} bytes"
            )));
        }
        if got_size > size {
            let _ = tokio::fs::remove_file(part).await;
            return Err(TryFetchOutcome::Fatal(FetchError::Integrity(format!(
                "{}: got {got_size} bytes from {}, pinned has {size}",
                opts.dest.file_name().unwrap_or_default().to_string_lossy(),
                opts.url
            ))));
        }
    }

    if let Some(expected_sha) = opts.sha {
        let part_owned = part.to_path_buf();
        let got = tokio::task::spawn_blocking(move || sha256_file(&part_owned))
            .await
            .map_err(|e| TryFetchOutcome::Retry(e.to_string()))?
            .map_err(|e| TryFetchOutcome::Retry(e.to_string()))?;
        if got != expected_sha {
            let _ = tokio::fs::remove_file(part).await;
            if resumed && *fresh_start_left {
                *fresh_start_left = false;
                *attempt = attempt.saturating_sub(1);
                return Err(TryFetchOutcome::RetryImmediate);
            }
            return Err(TryFetchOutcome::Fatal(FetchError::Integrity(format!(
                "{}: SHA-256 mismatch (got {}, expected {}) for {}",
                opts.dest.file_name().unwrap_or_default().to_string_lossy(),
                got,
                expected_sha,
                opts.url
            ))));
        }
    }
    Ok(())
}

pub fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}
