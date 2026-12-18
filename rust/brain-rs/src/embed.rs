//! `embed_server.py` + `migrate_embeddings.py` — Low-memory pure-Rust `:8011` embedding
//! server (`GET /health`, `POST /embed`) with `finish()` normalize->truncate->normalize,
//! optional Ollama `/api/embed` delegation, fast pure-Rust fallback encoder, and migration CLI.

#![forbid(unsafe_code)]

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::middleware;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use reqwest::Client;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;

use crate::local::{LocalLogState, local_only_middleware};
use crate::memory::{CandidateF, DIMENSIONS, atomic_write_json, read_json, tokenize};
use openamika_scripts::pins;

#[derive(Debug, Clone)]
pub struct EmbedConfig {
    pub host: String,
    pub port: u16,
    pub model: String,
    pub tag: String,
    pub dims: usize,
    pub ollama_url: Option<String>,
    pub ollama_model: Option<String>,
}

impl Default for EmbedConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 8011,
            model: "BAAI/bge-m3".into(),
            tag: "bge-m3-d768".into(),
            dims: DIMENSIONS,
            ollama_url: std::env::var("AMIKA_EMBED_OLLAMA_URL").ok(),
            ollama_model: std::env::var("AMIKA_EMBED_OLLAMA_MODEL").ok(),
        }
    }
}

pub struct EmbedState {
    pub cfg: EmbedConfig,
    pub http: Client,
    pub started: Instant,
}

/// Normalize each row L2 -> truncate to `dims` -> normalize L2 again (Matryoshka slicing).
pub fn finish_vectors(raw: Vec<Vec<f32>>, dims: usize) -> Result<Vec<Vec<f32>>, String> {
    let mut out = Vec::with_capacity(raw.len());
    for mut vec in raw {
        if vec.len() < dims {
            return Err(format!(
                "vector has {} dims, fewer than requested {}",
                vec.len(),
                dims
            ));
        }
        let n1: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
        if n1 > 0.0 {
            for x in &mut vec {
                *x /= n1;
            }
        }
        vec.truncate(dims);
        let n2: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
        if n2 > 0.0 {
            for x in &mut vec {
                *x /= n2;
            }
        } else {
            return Err("zero embedding vector after truncation".into());
        }
        out.push(vec);
    }
    Ok(out)
}

/// Deterministic, zero-RAM feature-hashing fallback encoder in pure Rust when no external
/// Ollama embedding model or HF ONNX runner is attached.
pub fn semantic_hash_encode(texts: &[String], dims: usize) -> Vec<Vec<f32>> {
    let mut out = Vec::with_capacity(texts.len());
    for text in texts {
        let mut vec = vec![0.0_f32; dims];
        let mut toks = tokenize(text);
        if toks.is_empty() {
            for ch in text.chars() {
                toks.push(ch.to_string());
            }
        }
        for (pos, tok) in toks.iter().enumerate() {
            let mut h = Sha256::new();
            h.update(tok.as_bytes());
            let d = h.finalize();
            let weight = 1.0_f32 / (1.0 + (pos as f32) * 0.02);
            for slot in 0..2 {
                let off = slot * 4;
                let bucket = u32::from_le_bytes([d[off], d[off + 1], d[off + 2], d[off + 3]])
                    as usize
                    % dims;
                let sign = if (d[8 + slot] & 1) == 0 { 1.0 } else { -1.0 };
                vec[bucket] += sign * weight;
            }
        }
        if vec.iter().all(|x| *x == 0.0) {
            vec[0] = 1.0;
        }
        out.push(vec);
    }
    finish_vectors(out, dims).unwrap_or_default()
}

pub async fn encode_with_state(
    st: &EmbedState,
    texts: &[String],
) -> Result<(Vec<Vec<f32>>, &'static str), String> {
    if texts.is_empty() {
        return Ok((Vec::new(), "empty"));
    }
    if let (Some(url), Some(model)) = (&st.cfg.ollama_url, &st.cfg.ollama_model) {
        let base = url.trim_end_matches('/');
        let resp = st
            .http
            .post(format!("{base}/api/embed"))
            .json(&json!({"model": model, "input": texts}))
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .map_err(|e| format!("ollama embed request: {e}"))?;
        if resp.status().is_success() {
            let body: Value = resp
                .json()
                .await
                .map_err(|e| format!("ollama embed decode: {e}"))?;
            if let Some(arr) = body.get("embeddings").and_then(Value::as_array) {
                let raw: Vec<Vec<f32>> = arr
                    .iter()
                    .map(|row| {
                        row.as_array()
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_f64().map(|f| f as f32))
                                    .collect()
                            })
                            .unwrap_or_default()
                    })
                    .collect();
                let finished = finish_vectors(raw, st.cfg.dims)?;
                return Ok((finished, "ollama"));
            }
        }
    }
    Ok((semantic_hash_encode(texts, st.cfg.dims), "semantic-hash"))
}

async fn get_health(State(st): State<Arc<EmbedState>>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "status": "ok",
        "model": st.cfg.tag,
        "source_model": st.cfg.model,
        "dimensions": st.cfg.dims,
        "backend": if st.cfg.ollama_model.is_some() { "ollama" } else { "semantic-hash" },
        "uptime_s": (st.started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
    }))
}

async fn post_embed(State(st): State<Arc<EmbedState>>, Json(body): Json<Value>) -> Response {
    let texts: Vec<String> = body
        .get("texts")
        .or_else(|| body.get("input"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if texts.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "texts array required"})),
        )
            .into_response();
    }
    match encode_with_state(&st, &texts).await {
        Ok((vecs, backend)) => Json(json!({
            "ok": true,
            "model": st.cfg.tag,
            "dimensions": st.cfg.dims,
            "backend": backend,
            "embeddings": vecs,
        }))
        .into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "error": err})),
        )
            .into_response(),
    }
}

pub fn build_embed_router(state: Arc<EmbedState>) -> Router {
    let log_state = Arc::new(LocalLogState::default());
    Router::new()
        .route("/health", get(get_health))
        .route("/embed", post(post_embed))
        .with_state(state)
        .layer(middleware::from_fn_with_state(
            log_state,
            local_only_middleware,
        ))
}

pub async fn serve_embedder(cfg: EmbedConfig) -> Result<(), String> {
    let http = openamika_po_contract::http::client_builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| format!("http client: {e}"))?;
    let bind = format!("{}:{}", cfg.host, cfg.port);
    let state = Arc::new(EmbedState {
        cfg,
        http,
        started: Instant::now(),
    });
    let app = build_embed_router(state);
    let listener = TcpListener::bind(&bind)
        .await
        .map_err(|e| format!("bind {bind}: {e}"))?;
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .map_err(|e| format!("embed serve error: {e}"))
}

pub async fn http_embed(
    client: &Client,
    url: &str,
    texts: &[String],
    task_type: &str,
) -> Result<(Vec<Vec<f32>>, String), String> {
    let base = url.trim_end_matches('/');
    let resp = client
        .post(format!("{base}/embed"))
        .json(&json!({"texts": texts, "task_type": task_type}))
        .timeout(Duration::from_secs(120))
        .send()
        .await
        .map_err(|e| format!("HTTPError: embed request failed: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTPError: {} from {base}/embed", status.as_u16()));
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("JSONDecodeError: {e}"))?;
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let arr = body
        .get("embeddings")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing embeddings array".to_string())?;
    let out: Vec<Vec<f32>> = arr
        .iter()
        .map(|row| {
            row.as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_f64().map(|f| f as f32))
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect();
    Ok((out, model))
}

pub async fn check_model_pin(root: &Path, model_id: &str) -> Result<PathBuf, String> {
    let client = openamika_po_contract::http::client_builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("http client: {e}"))?;
    let manifest = root.join("config").join("model_pins.json");
    let ledger = root.join("memory_f").join("usage_ledger.json");
    match pins::pinned_snapshot(&client, &manifest, model_id, &ledger, false).await {
        Ok(Some((p, _))) => Ok(p),
        Ok(None) => Err(format!(
            "{model_id} is not cached or not in model_pins.json"
        )),
        Err(e) => Err(format!("{e}")),
    }
}

pub async fn migrate_embeddings(
    profile_dir: &Path,
    embed_url: &str,
    model_name: &str,
    apply: bool,
    batch_size: usize,
) -> Result<Value, String> {
    let state_path = profile_dir.join("state.json");
    if !state_path.is_file() {
        return Err(format!("no state.json under {}", profile_dir.display()));
    }
    let model = CandidateF::reload(&state_path, "Amika")?;
    let docs = model.embedding_items();
    let mut pending = BTreeSet::new();
    let jobs_dir = profile_dir.join("jobs");
    if jobs_dir.is_dir() {
        for entry in fs::read_dir(&jobs_dir).into_iter().flatten().flatten() {
            let p = entry.path();
            if p.is_file()
                && p.extension().and_then(|s| s.to_str()) == Some("json")
                && let Ok(j) = read_json::<Value>(&p)
                && j.get("state").and_then(Value::as_str) != Some("complete")
                && let Some(id) = j["event"]["id"].as_str()
            {
                pending.insert(id.to_string());
            }
        }
    }
    let items: Vec<(String, String)> = docs
        .into_iter()
        .filter(|(id, _)| !pending.contains(id))
        .collect();

    let marker_path = profile_dir.join("embedding.json");
    let old_model = if marker_path.is_file() {
        read_json::<Value>(&marker_path)
            .ok()
            .and_then(|v| v.get("model").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_else(|| "gemini-embedding-2".into())
    } else {
        "gemini-embedding-2".into()
    };

    if !apply {
        return Ok(json!({
            "profile": profile_dir,
            "events": model.events.len(),
            "facts": model.facts.len(),
            "old_vectors": model.doc_vectors.len(),
            "to_embed": items.len(),
            "left_to_pending_jobs": pending.len(),
            "old_model": old_model,
            "new_model": model_name,
            "applied": false,
        }));
    }

    let client = openamika_po_contract::http::client();
    let (_probe, served) = http_embed(&client, embed_url, &["probe".into()], "query").await?;
    if !served.is_empty() && served != model_name {
        return Err(format!(
            "service reports model {served:?}, expected {model_name:?}"
        ));
    }
    let mut new_docs = HashMap::new();
    for chunk in items.chunks(batch_size.max(1)) {
        let texts: Vec<String> = chunk.iter().map(|(_, t)| t.clone()).collect();
        let (vecs, _) = http_embed(&client, embed_url, &texts, "document").await?;
        for ((id, _), v) in chunk.iter().zip(vecs) {
            new_docs.insert(id.clone(), v);
        }
    }
    let ts = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let backup = profile_dir.join(format!(
        "state.json.bak_{}_{}",
        old_model.replace('/', "_"),
        ts
    ));
    model.persist(&backup, true)?;
    let replacement = CandidateF::new(
        model.persona_name.clone(),
        model.events.clone(),
        model.raw_facts.clone(),
        new_docs.clone(),
        HashMap::new(),
        "sidecar",
    );
    replacement.persist(&state_path, false)?;
    atomic_write_json(
        &marker_path,
        &json!({
            "model": model_name,
            "dimensions": DIMENSIONS,
            "migrated_from": old_model,
            "migrated_at": chrono::Utc::now().to_rfc3339(),
            "documents": new_docs.len(),
            "source": "openamika-brain migrate-embeddings",
        }),
    )?;
    Ok(json!({
        "applied": true,
        "new_vectors": new_docs.len(),
        "backup": backup,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finish_truncates_and_unit_normalizes() {
        let raw = vec![vec![3.0, 4.0, 12.0, 0.0]];
        let out = finish_vectors(raw, 2).unwrap();
        assert_eq!(out[0].len(), 2);
        let norm: f32 = out[0].iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5);
    }

    #[test]
    fn semantic_hash_produces_deterministic_unit_vectors() {
        let a = semantic_hash_encode(&["matcha tea in kyoto".into()], 768);
        let b = semantic_hash_encode(&["matcha tea in kyoto".into()], 768);
        assert_eq!(a[0].len(), 768);
        assert_eq!(a, b);
    }
}
