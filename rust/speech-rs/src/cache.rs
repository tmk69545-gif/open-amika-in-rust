//! UI HTML version stamping, static/SFX mounts, Live2D avatar registry/banks,
//! dropped-file headers (`avatar_cache.py`), and stage backdrop upload (`/api/stage*`).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::time::UNIX_EPOCH;

use axum::body::Body;
use axum::extract::{Multipart, Path as AxumPath, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Json, Redirect, Response};
use openamika_po_contract::emotion::{REGISTERS, register_emotions};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::guard::same_origin_ok;
use crate::server::AppState;

static UI_ASSET_REF_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(href|src)=(?:"(/(?:ui|static)/[^"'?]+)"|'(/(?:ui|static)/[^'?]+)')"#)
        .unwrap_or_else(|_| unreachable!("static regex is valid"))
});

pub const STAGE_MAX_BYTES: usize = 25 * 1024 * 1024;
const AVATAR_EDITABLE_KEYS: &[&str] = &[
    "display_name",
    "mouth_open_param",
    "mouth_form_param",
    "scale",
];
const AVATAR_STAGE_KEYS: &[&str] = &["scale", "nx", "ny", "head_y"];

pub fn plain_relative_path(rel: &str) -> bool {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.ends_with('/')
        || rel.contains('\\')
        || rel.contains(':')
        || rel.contains('\0')
        || rel.chars().any(char::is_control)
    {
        return false;
    }
    let p = Path::new(rel);
    p.components().all(|c| matches!(c, Component::Normal(_)))
}

pub fn avatar_media_type(ext_lower: &str) -> Option<&'static str> {
    match ext_lower {
        ".json" => Some("application/json; charset=utf-8"),
        ".moc3" => Some("application/octet-stream"),
        ".png" => Some("image/png"),
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".webp" => Some("image/webp"),
        ".gif" => Some("image/gif"),
        ".wav" => Some("audio/wav"),
        ".ogg" => Some("audio/ogg"),
        ".mp3" => Some("audio/mpeg"),
        _ => None,
    }
}

pub fn static_media_type(ext_lower: &str) -> &'static str {
    match ext_lower {
        ".html" => "text/html; charset=utf-8",
        ".js" | ".mjs" => "application/javascript; charset=utf-8",
        ".css" => "text/css; charset=utf-8",
        ".json" => "application/json; charset=utf-8",
        ".svg" => "image/svg+xml",
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".webp" => "image/webp",
        ".gif" => "image/gif",
        ".ico" => "image/x-icon",
        ".woff2" => "font/woff2",
        ".woff" => "font/woff",
        ".ttf" => "font/ttf",
        ".wav" => "audio/wav",
        ".mp3" => "audio/mpeg",
        ".ogg" => "audio/ogg",
        ".opus" => "audio/opus",
        _ => "application/octet-stream",
    }
}

pub fn asset_version(path: &Path) -> Option<(u64, String)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let len = meta.len();
    Some((len, format!("{mtime:x}-{len:x}")))
}

fn resolve_under(base: &Path, rel: &str) -> Result<PathBuf, StatusCode> {
    if !plain_relative_path(rel) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let canon_base = fs::canonicalize(base).map_err(|_| StatusCode::NOT_FOUND)?;
    let joined = canon_base.join(rel);
    let canon = fs::canonicalize(&joined).map_err(|_| StatusCode::NOT_FOUND)?;
    if !canon.starts_with(&canon_base) {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(canon)
}

fn with_dropped_headers(headers: &mut HeaderMap) {
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static("sandbox allow-same-origin"),
    );
}

fn serve_conditional_file(
    path: &Path,
    media_type: &'static str,
    query_v: Option<&str>,
    req_headers: &HeaderMap,
    dropped: bool,
) -> Response {
    let Some((_, ver)) = asset_version(path) else {
        return (
            StatusCode::NOT_FOUND,
            [(CACHE_CONTROL, HeaderValue::from_static("no-store"))],
            "File not found.",
        )
            .into_response();
    };
    let etag = format!("\"{ver}\"");
    let cache = if query_v == Some(ver.as_str()) {
        "private, max-age=31536000, immutable"
    } else {
        "private, no-cache"
    };

    if req_headers
        .get(IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|inm| inm.trim() == etag || inm.trim() == "*")
    {
        let mut resp = Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(ETAG, &etag)
            .header(CACHE_CONTROL, cache)
            .body(Body::empty())
            .unwrap_or_default();
        if dropped {
            with_dropped_headers(resp.headers_mut());
        }
        return resp;
    }

    let Ok(bytes) = fs::read(path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, media_type)
        .header(ETAG, &etag)
        .header(CACHE_CONTROL, cache)
        .body(Body::from(bytes))
        .unwrap_or_default();
    if dropped {
        with_dropped_headers(resp.headers_mut());
    }
    resp
}

// ---------------- UI pages (`use`, `setup`, `tools`, `about`, `flow`) ---------------- //

fn render_versioned_page(path: &Path, ui_dir: &Path, static_dir: &Path) -> Option<Response> {
    let html = fs::read_to_string(path).ok()?;
    let stamped = UI_ASSET_REF_RE
        .replace_all(&html, |caps: &regex::Captures<'_>| {
            let attr = &caps[1];
            let (quote, url_path) = if let Some(m) = caps.get(2) {
                ("\"", m.as_str())
            } else if let Some(m) = caps.get(3) {
                ("'", m.as_str())
            } else {
                return caps[0].to_string();
            };
            let full = if let Some(rel) = url_path.strip_prefix("/ui/") {
                ui_dir.join(rel)
            } else {
                static_dir.join(url_path.trim_start_matches("/static/"))
            };
            let ver = asset_version(&full).map(|(_, v)| v);
            match ver {
                Some(v) => format!("{attr}={quote}{url_path}?v={v}{quote}"),
                None => caps[0].to_string(),
            }
        })
        .into_owned();
    let resp = (
        StatusCode::OK,
        [
            (CONTENT_TYPE, "text/html; charset=utf-8"),
            (CACHE_CONTROL, "no-cache, no-store, must-revalidate"),
        ],
        Html(stamped),
    )
        .into_response();
    Some(resp)
}

pub fn first_time_guide_pending(root: &Path) -> bool {
    let cfg_path = root.join("config").join("build_f.json");
    let Ok(raw) = fs::read_to_string(&cfg_path) else {
        return true;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return true;
    };
    match val.get("guide_done").and_then(Value::as_bool) {
        Some(done) => !done,
        None => val.get("onboarded").and_then(Value::as_bool) != Some(true),
    }
}

pub async fn get_root(State(st): State<AppState>) -> Response {
    if first_time_guide_pending(&st.paths.root) && st.paths.ui_dir.join("guide.html").is_file() {
        return Redirect::temporary("/guide").into_response();
    }
    if st.paths.ui_dir.join("use.html").is_file() {
        Redirect::temporary("/use").into_response()
    } else {
        Html("<h1>OpenAmika</h1><p>ui/use.html not found</p>").into_response()
    }
}

pub async fn get_ui_guide(State(st): State<AppState>) -> Response {
    serve_ui_file(
        &st.paths.ui_dir.join("guide.html"),
        &st.paths.ui_dir,
        &st.paths.static_dir,
        "ui/guide.html",
    )
}

pub async fn get_ui_use(State(st): State<AppState>) -> Response {
    serve_ui_file(
        &st.paths.ui_dir.join("use.html"),
        &st.paths.ui_dir,
        &st.paths.static_dir,
        "ui/use.html",
    )
}

pub async fn get_ui_setup(State(st): State<AppState>) -> Response {
    serve_ui_file(
        &st.paths.ui_dir.join("setup.html"),
        &st.paths.ui_dir,
        &st.paths.static_dir,
        "ui/setup.html",
    )
}

pub async fn get_ui_tools(State(st): State<AppState>) -> Response {
    serve_ui_file(
        &st.paths.ui_dir.join("tools.html"),
        &st.paths.ui_dir,
        &st.paths.static_dir,
        "ui/tools.html",
    )
}

pub async fn get_ui_about(State(st): State<AppState>) -> Response {
    serve_ui_file(
        &st.paths.ui_dir.join("about.html"),
        &st.paths.ui_dir,
        &st.paths.static_dir,
        "ui/about.html",
    )
}

pub async fn get_flow(State(st): State<AppState>) -> Response {
    serve_ui_file(
        &st.paths.static_dir.join("flow.html"),
        &st.paths.ui_dir,
        &st.paths.static_dir,
        "static/flow.html",
    )
}

fn serve_ui_file(page_path: &Path, ui_dir: &Path, static_dir: &Path, missing: &str) -> Response {
    render_versioned_page(page_path, ui_dir, static_dir).unwrap_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({"detail": format!("{missing} not found")})),
        )
            .into_response()
    })
}

fn serve_mounted_file(
    base_dir: &Path,
    file_path: &str,
    query_v: Option<&str>,
    headers: &HeaderMap,
    dropped: bool,
) -> Response {
    let Ok(full) = resolve_under(base_dir, file_path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !full.is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let ext = full
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();
    serve_conditional_file(&full, static_media_type(&ext), query_v, headers, dropped)
}

pub async fn get_ui_asset(
    State(st): State<AppState>,
    AxumPath(file_path): AxumPath<String>,
    Query(q): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    serve_mounted_file(
        &st.paths.ui_dir,
        &file_path,
        q.get("v").map(String::as_str),
        &headers,
        false,
    )
}

pub async fn get_static(
    State(st): State<AppState>,
    AxumPath(file_path): AxumPath<String>,
    Query(q): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let is_sfx = file_path.starts_with("sfx/");
    serve_mounted_file(
        &st.paths.static_dir,
        &file_path,
        q.get("v").map(String::as_str),
        &headers,
        is_sfx,
    )
}

pub async fn get_sfx_manifest(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "dir": "/static/sfx/",
        "files": st.sfx.list_files(),
    }))
}

// ---------------- Live2D avatars (`avatar/models/<id>`) ---------------- //

fn all_v2_keys() -> Vec<String> {
    let mut keys = Vec::with_capacity(69);
    for reg in REGISTERS {
        for emo in register_emotions(reg) {
            keys.push(format!("{reg}_{emo}"));
        }
    }
    keys
}

fn collect_ext_files(dir: &Path, root: &Path, suffix: &str, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_ext_files(&p, root, suffix, out);
        } else if p
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.ends_with(suffix))
        {
            out.push(p);
        }
    }
    let _ = root;
}

fn find_model3(model_dir: &Path) -> Option<PathBuf> {
    let mut hits = Vec::new();
    if let Ok(rd) = fs::read_dir(model_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file()
                && p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.ends_with(".model3.json"))
            {
                hits.push(p);
            }
        }
    }
    if hits.is_empty() {
        collect_ext_files(model_dir, model_dir, ".model3.json", &mut hits);
    }
    hits.sort();
    hits.into_iter().next()
}

fn avatar_banks_doc(model_dir: &Path) -> Value {
    let mut config = serde_json::Map::new();
    let mut banks = serde_json::Map::new();
    if let Ok(raw) = fs::read_to_string(model_dir.join("banks.json"))
        && let Ok(val) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}'))
        && let Some(obj) = val.as_object()
    {
        if let Some(c) = obj.get("config").and_then(Value::as_object) {
            config = c.clone();
        }
        if let Some(b) = obj.get("banks").and_then(Value::as_object) {
            banks = b.clone();
        }
    }

    let mut motion_files = Vec::new();
    collect_ext_files(model_dir, model_dir, ".motion3.json", &mut motion_files);
    motion_files.sort();
    let stems: Vec<String> = motion_files
        .iter()
        .filter_map(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .and_then(|n| n.strip_suffix(".motion3.json"))
                .map(String::from)
        })
        .collect();

    for key in all_v2_keys() {
        if !banks.get(&key).is_some_and(Value::is_object) {
            let prefix = format!("{key}.");
            let moves: Vec<Value> = stems
                .iter()
                .filter(|s| *s == &key || s.starts_with(&prefix))
                .map(|s| json!({"name": s, "likelihood": 100}))
                .collect();
            banks.insert(key, json!({"emotes": [], "movements": moves}));
        }
    }
    if !banks.get("__idle__").is_some_and(Value::is_object) {
        let idles: Vec<Value> = stems
            .iter()
            .filter(|s| s.to_ascii_lowercase().starts_with("idle"))
            .map(|s| json!({"name": s, "likelihood": 100}))
            .collect();
        if !idles.is_empty() {
            banks.insert("__idle__".into(), json!({"movements": idles}));
        }
    }
    json!({"config": config, "banks": banks})
}

pub async fn get_avatar_models(State(st): State<AppState>) -> Json<Value> {
    let mut models = Vec::new();
    if let Ok(rd) = fs::read_dir(&st.paths.avatar_models_dir) {
        let mut dirs: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for d in dirs {
            let Some(m3) = find_model3(&d) else {
                continue;
            };
            let Some(id) = d.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let rel = m3
                .strip_prefix(&d)
                .unwrap_or(&m3)
                .to_string_lossy()
                .replace('\\', "/");
            let doc = avatar_banks_doc(&d);
            let cfg = &doc["config"];
            let name = cfg
                .get("display_name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(id);
            let role = if cfg.get("role").and_then(Value::as_str) == Some("agent") {
                "agent"
            } else {
                "character"
            };
            let mut stage_cfg = serde_json::Map::new();
            for k in AVATAR_STAGE_KEYS {
                if let Some(v) = cfg.get(*k).and_then(Value::as_f64)
                    && (-2.0..=3.0).contains(&v)
                {
                    stage_cfg.insert((*k).to_string(), json!(v));
                }
            }
            if let Some(busy) = cfg
                .get("busy_expression")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                stage_cfg.insert("busy_expression".into(), json!(busy));
            }
            models.push(json!({
                "id": id,
                "name": name,
                "model3_url": format!("/avatar_models/{id}/{rel}"),
                "motions_url": format!("/api/avatar/models/{id}/motions"),
                "banks_url": format!("/api/avatar/models/{id}/banks"),
                "assets_prefix": format!("/avatar_models/{id}/"),
                "mouth_open_param": cfg.get("mouth_open_param").and_then(Value::as_str).unwrap_or("ParamMouthOpenY"),
                "mouth_form_param": cfg.get("mouth_form_param").and_then(Value::as_str).unwrap_or("ParamMouthForm"),
                "role": role,
                "stage": stage_cfg,
            }));
        }
    }
    Json(json!({"ok": true, "models": models, "emotions": all_v2_keys()}))
}

fn versioned_ref(rel: &str, base: &Path) -> String {
    if !plain_relative_path(rel) {
        return rel.to_string();
    }
    match asset_version(&base.join(rel)) {
        Some((_, v)) => format!("{rel}?v={v}"),
        None => rel.to_string(),
    }
}

pub async fn get_avatar_motions(
    State(st): State<AppState>,
    AxumPath(model_id): AxumPath<String>,
) -> Response {
    let Ok(d) = resolve_under(&st.paths.avatar_models_dir, &model_id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"detail":"Unknown avatar model."})),
        )
            .into_response();
    };
    let mut out = Vec::new();
    let mut motions = Vec::new();
    collect_ext_files(&d, &d, ".motion3.json", &mut motions);
    motions.sort();
    for p in motions {
        let rel = p
            .strip_prefix(&d)
            .unwrap_or(&p)
            .to_string_lossy()
            .replace('\\', "/");
        let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        out.push(json!({
            "type": "motion",
            "name": fname.strip_suffix(".motion3.json").unwrap_or(fname),
            "file": fname,
            "path": format!("/avatar_models/{model_id}/{}", versioned_ref(&rel, &d)),
        }));
    }
    let mut exps = Vec::new();
    collect_ext_files(&d, &d, ".exp3.json", &mut exps);
    exps.sort();
    for p in exps {
        let rel = p
            .strip_prefix(&d)
            .unwrap_or(&p)
            .to_string_lossy()
            .replace('\\', "/");
        let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        out.push(json!({
            "type": "expression",
            "name": fname.strip_suffix(".exp3.json").unwrap_or(fname),
            "file": fname,
            "path": format!("/avatar_models/{model_id}/{}", versioned_ref(&rel, &d)),
        }));
    }
    Json(Value::Array(out)).into_response()
}

pub async fn get_avatar_banks(
    State(st): State<AppState>,
    AxumPath(model_id): AxumPath<String>,
) -> Response {
    let Ok(d) = resolve_under(&st.paths.avatar_models_dir, &model_id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"detail":"Unknown avatar model."})),
        )
            .into_response();
    };
    Json(avatar_banks_doc(&d)).into_response()
}

pub async fn post_avatar_banks(
    State(st): State<AppState>,
    AxumPath(model_id): AxumPath<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !same_origin_ok(&headers, st.scheme_hint()) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"detail": "Avatar changes require the OpenAmika page."})),
        )
            .into_response();
    }
    let Ok(d) = resolve_under(&st.paths.avatar_models_dir, &model_id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"detail":"Unknown avatar model."})),
        )
            .into_response();
    };
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail":"Invalid JSON."})),
        )
            .into_response();
    };
    let config_in = payload.get("config").and_then(Value::as_object);
    let banks_in = payload.get("banks").and_then(Value::as_object);
    let mut config = serde_json::Map::new();
    if let Some(ci) = config_in {
        for k in ["display_name", "mouth_open_param", "mouth_form_param"] {
            if let Some(s) = ci
                .get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                config.insert(k.into(), json!(s));
            }
        }
        if let Some(scale) = ci.get("scale").and_then(Value::as_f64)
            && (0.05..=3.0).contains(&scale)
        {
            config.insert("scale".into(), json!(scale));
        }
    }
    let prev = avatar_banks_doc(&d);
    if let Some(prev_cfg) = prev.get("config").and_then(Value::as_object) {
        for (k, v) in prev_cfg {
            if !AVATAR_EDITABLE_KEYS.contains(&k.as_str()) && !config.contains_key(k) {
                config.insert(k.clone(), v.clone());
            }
        }
    }
    let valid_keys: std::collections::BTreeSet<String> = all_v2_keys()
        .into_iter()
        .chain(std::iter::once("__idle__".into()))
        .collect();
    let mut banks = serde_json::Map::new();
    if let Some(bi) = banks_in {
        for (k, v) in bi {
            if !valid_keys.contains(k) {
                continue;
            }
            if let Some(entry) = v.as_object() {
                banks.insert(
                    k.clone(),
                    json!({
                        "emotes": clean_bank_entries(entry.get("emotes")),
                        "movements": clean_bank_entries(entry.get("movements")),
                    }),
                );
            }
        }
    }
    let doc = json!({"config": config, "banks": banks});
    let Ok(tmp) = NamedTempFile::new_in(&d) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let text = serde_json::to_string_pretty(&doc).unwrap_or_default();
    if fs::write(tmp.path(), text).is_err() || tmp.persist(d.join("banks.json")).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    Json(json!({"ok": true})).into_response()
}

fn clean_bank_entries(val: Option<&Value>) -> Vec<Value> {
    let mut out = Vec::new();
    for item in val.and_then(Value::as_array).into_iter().flatten() {
        let Some(name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let lk = item
            .get("likelihood")
            .and_then(Value::as_i64)
            .unwrap_or(100)
            .clamp(0, 100);
        out.push(json!({"name": name, "likelihood": lk}));
    }
    out
}

fn inject_model3_document(target: &Path, model_dir: &Path) -> Option<Value> {
    let raw = fs::read_to_string(target).ok()?;
    let mut doc: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()?;
    let parent = target.parent().unwrap_or(model_dir);
    let refs = doc
        .as_object_mut()?
        .entry("FileReferences")
        .or_insert_with(|| json!({}))
        .as_object_mut()?;

    if refs
        .get("Motions")
        .is_none_or(|m| m.as_object().is_none_or(|o| o.is_empty()))
    {
        let mut motions = Vec::new();
        collect_ext_files(parent, parent, ".motion3.json", &mut motions);
        motions.sort();
        if !motions.is_empty() {
            let idle: Vec<Value> = motions
                .iter()
                .map(|p| {
                    let rel = p
                        .strip_prefix(parent)
                        .unwrap_or(p)
                        .to_string_lossy()
                        .replace('\\', "/");
                    json!({"File": rel, "FadeInTime": 0.5, "FadeOutTime": 0.5})
                })
                .collect();
            refs.insert("Motions".into(), json!({"Idle": idle}));
        }
    }
    if refs
        .get("Expressions")
        .is_none_or(|e| e.as_array().is_none_or(|a| a.is_empty()))
    {
        let mut exps = Vec::new();
        collect_ext_files(parent, parent, ".exp3.json", &mut exps);
        exps.sort();
        if !exps.is_empty() {
            let arr: Vec<Value> = exps
                .iter()
                .map(|p| {
                    let rel = p
                        .strip_prefix(parent)
                        .unwrap_or(p)
                        .to_string_lossy()
                        .replace('\\', "/");
                    let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                    json!({"Name": name, "File": rel})
                })
                .collect();
            refs.insert("Expressions".into(), json!(arr));
        }
    }

    if let Some(tex) = refs.get_mut("Textures").and_then(Value::as_array_mut) {
        for item in tex {
            if let Some(s) = item.as_str().map(String::from) {
                *item = json!(versioned_ref(&s, parent));
            }
        }
    }
    for k in ["Moc", "Physics", "DisplayInfo", "Pose", "UserData"] {
        if let Some(v) = refs.get_mut(k)
            && let Some(s) = v.as_str().map(String::from)
        {
            *v = json!(versioned_ref(&s, parent));
        }
    }
    if let Some(motions) = refs.get_mut("Motions").and_then(Value::as_object_mut) {
        for group in motions.values_mut() {
            if let Some(arr) = group.as_array_mut() {
                for m in arr {
                    if let Some(obj) = m.as_object_mut() {
                        for k in ["File", "Sound"] {
                            if let Some(v) = obj.get_mut(k)
                                && let Some(s) = v.as_str().map(String::from)
                            {
                                *v = json!(versioned_ref(&s, parent));
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some(exps) = refs.get_mut("Expressions").and_then(Value::as_array_mut) {
        for e in exps {
            if let Some(obj) = e.as_object_mut()
                && let Some(v) = obj.get_mut("File")
                && let Some(s) = v.as_str().map(String::from)
            {
                *v = json!(versioned_ref(&s, parent));
            }
        }
    }
    Some(doc)
}

pub async fn get_avatar_file(
    State(st): State<AppState>,
    AxumPath((model_id, file_path)): AxumPath<(String, String)>,
    Query(q): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let Ok(d) = resolve_under(&st.paths.avatar_models_dir, &model_id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(target) = resolve_under(&d, &file_path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let ext = target
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();
    let Some(media_type) = avatar_media_type(&ext) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !target.is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    if target
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.ends_with(".model3.json"))
        && let Some(doc) = inject_model3_document(&target, &d)
    {
        let body = serde_json::to_vec(&doc).unwrap_or_default();
        let digest = Sha256::digest(&body);
        let etag = format!("\"{}\"", openamika_scripts::verify::hex_lower(&digest));
        if headers
            .get(IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|inm| inm.trim() == etag || inm.trim() == "*")
        {
            return Response::builder()
                .status(StatusCode::NOT_MODIFIED)
                .header(ETAG, &etag)
                .header(CACHE_CONTROL, "private, no-cache")
                .body(Body::empty())
                .unwrap_or_default();
        }
        return Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, media_type)
            .header(ETAG, &etag)
            .header(CACHE_CONTROL, "private, no-cache")
            .body(Body::from(body))
            .unwrap_or_default();
    }
    serve_conditional_file(
        &target,
        media_type,
        q.get("v").map(String::as_str),
        &headers,
        false,
    )
}

// ---------------- Stage background & blur (`/api/stage*`) ---------------- //

fn stage_bg_path(stage_dir: &Path) -> Option<(PathBuf, &'static str)> {
    let rd = fs::read_dir(stage_dir).ok()?;
    let mut hits: Vec<(PathBuf, &'static str)> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .filter(|p| {
            p.file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s == "background")
        })
        .filter_map(|p| {
            let ext = p.extension()?.to_str()?.to_ascii_lowercase();
            let mime = match ext.as_str() {
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "webp" => "image/webp",
                "gif" => "image/gif",
                "avif" => "image/avif",
                _ => return None,
            };
            Some((p, mime))
        })
        .collect();
    hits.sort_by(|a, b| a.0.cmp(&b.0));
    hits.into_iter().next()
}

fn read_stage_state(stage_dir: &Path) -> Value {
    let conf: Value = fs::read_to_string(stage_dir.join("stage.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
    let blur = conf
        .get("blur")
        .and_then(Value::as_f64)
        .filter(|b| (0.0..=40.0).contains(b))
        .unwrap_or(12.0);
    let bg = stage_bg_path(stage_dir).and_then(|(p, _)| {
        let secs = fs::metadata(&p)
            .ok()?
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs();
        Some(format!("/api/stage/background?v={secs}"))
    });
    json!({"ok": true, "background": bg, "blur": (blur * 10.0).round() / 10.0})
}

pub async fn get_stage(State(st): State<AppState>) -> Json<Value> {
    Json(read_stage_state(&st.paths.stage_dir))
}

pub async fn get_stage_background(State(st): State<AppState>) -> Response {
    let Some((path, mime)) = stage_bg_path(&st.paths.stage_dir) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"detail": "No stage background set."})),
        )
            .into_response();
    };
    let Ok(bytes) = fs::read(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, mime)
        .header(CACHE_CONTROL, "no-cache")
        .body(Body::from(bytes))
        .unwrap_or_default();
    with_dropped_headers(resp.headers_mut());
    resp
}

pub async fn post_stage(
    State(st): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !same_origin_ok(&headers, st.scheme_hint()) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"detail": "Stage changes require the OpenAmika page."})),
        )
            .into_response();
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail":"Invalid JSON."})),
        )
            .into_response();
    };
    if let Some(blur_val) = payload.get("blur") {
        let Some(blur) = blur_val.as_f64().filter(|b| (0.0..=40.0).contains(b)) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"detail": "blur must be 0–40 (px)."})),
            )
                .into_response();
        };
        let _ = fs::create_dir_all(&st.paths.stage_dir);
        if let Ok(tmp) = NamedTempFile::new_in(&st.paths.stage_dir) {
            let rounded = (blur * 10.0).round() / 10.0;
            if fs::write(tmp.path(), format!("{}\n", json!({"blur": rounded}))).is_ok() {
                let _ = tmp.persist(st.paths.stage_dir.join("stage.json"));
            }
        }
    }
    if payload.get("clear_background").and_then(Value::as_bool) == Some(true)
        && let Ok(rd) = fs::read_dir(&st.paths.stage_dir)
    {
        for e in rd.flatten() {
            let p = e.path();
            if p.file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s == "background")
            {
                let _ = fs::remove_file(p);
            }
        }
    }
    Json(read_stage_state(&st.paths.stage_dir)).into_response()
}

pub async fn post_stage_background(
    State(st): State<AppState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    if !same_origin_ok(&headers, st.scheme_hint()) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"detail": "Stage changes require the OpenAmika page."})),
        )
            .into_response();
    }
    while let Ok(Some(field)) = multipart.next_field().await {
        if field.name() != Some("file") {
            continue;
        }
        let ct = field.content_type().unwrap_or("").to_ascii_lowercase();
        let fname = field.file_name().unwrap_or("").to_string();
        let ext = match ct.as_str() {
            "image/png" => Some(".png"),
            "image/jpeg" => Some(".jpg"),
            "image/webp" => Some(".webp"),
            "image/gif" => Some(".gif"),
            "image/avif" => Some(".avif"),
            _ => match Path::new(&fname)
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .as_deref()
            {
                Some("png") => Some(".png"),
                Some("jpg" | "jpeg") => Some(".jpg"),
                Some("webp") => Some(".webp"),
                Some("gif") => Some(".gif"),
                Some("avif") => Some(".avif"),
                _ => None,
            },
        };
        let Some(ext) = ext else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"detail": "Use a PNG, JPEG, WebP, GIF or AVIF image."})),
            )
                .into_response();
        };
        let Ok(data) = field.bytes().await else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        if data.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"detail": "Empty file."})),
            )
                .into_response();
        }
        if data.len() > STAGE_MAX_BYTES {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"detail": "Image is larger than 25 MB."})),
            )
                .into_response();
        }
        if fs::create_dir_all(&st.paths.stage_dir).is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        let Ok(tmp) = NamedTempFile::new_in(&st.paths.stage_dir) else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        if fs::write(tmp.path(), &data).is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        if let Ok(rd) = fs::read_dir(&st.paths.stage_dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.file_stem().and_then(|s| s.to_str()) == Some("background") {
                    let _ = fs::remove_file(p);
                }
            }
        }
        let dest = st.paths.stage_dir.join(format!("background{ext}"));
        if tmp.persist(&dest).is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        return Json(read_stage_state(&st.paths.stage_dir)).into_response();
    }
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"detail": "Missing file upload."})),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_relative_path_rejects_traversal_and_colons() {
        assert!(plain_relative_path("Amika/model.model3.json"));
        assert!(!plain_relative_path("../secret.json"));
        assert!(!plain_relative_path("C:drive.txt"));
        assert!(!plain_relative_path("a\\b"));
        assert!(!plain_relative_path("/abs/path"));
    }
}
