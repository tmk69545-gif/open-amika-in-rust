//! Multimodal VLM backends (Ollama `/api/chat`, OpenAI-compatible vision, or
//! disabled safe mode) plus pinned HF snapshot verification (`--check`/`--download`).

#![forbid(unsafe_code)]

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use openamika_scripts::pins::{VISION_MODEL_DEFAULT, pinned_snapshot};
use openamika_scripts::verify::build_http_client;
use reqwest::Client;
use serde_json::{Value, json};

pub const DEFAULT_PROMPT: &str = "Describe what you see concisely in one or two natural sentences.";

pub fn known_vision_repo(model_key: &str) -> Option<&'static str> {
    match model_key.trim() {
        "qwen3-vl-2b" => Some("Qwen/Qwen3-VL-2B-Instruct"),
        "qwen3-vl-4b" => Some("Qwen/Qwen3-VL-4B-Instruct"),
        "qwen2.5-vl-3b" => Some("Qwen/Qwen2.5-VL-3B-Instruct"),
        "smolvlm2-2.2b" => Some("HuggingFaceTB/SmolVLM2-2.2B-Instruct"),
        "smolvlm2-500m" => Some("HuggingFaceTB/SmolVLM2-500M-Video-Instruct"),
        _ => None,
    }
}

pub type VlmFuture<'a> = Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;

pub trait VisionBackend: Send + Sync {
    fn backend_name(&self) -> &'static str;
    fn model_name(&self) -> &str;
    fn is_ready(&self) -> bool;
    fn describe<'a>(&'a self, jpeg_bytes: &'a [u8], prompt: &'a str) -> VlmFuture<'a>;
}

/// Local Ollama multimodal chat endpoint (`http://127.0.0.1:11434`).
pub struct OllamaVisionBackend {
    pub base_url: String,
    pub model: String,
    pub max_tokens: u32,
    client: Client,
}

impl OllamaVisionBackend {
    pub fn new(
        base_url: impl Into<String>,
        model: impl Into<String>,
        max_tokens: u32,
    ) -> Result<Self, String> {
        let client = openamika_po_contract::http::client_builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            model: model.into(),
            max_tokens,
            client,
        })
    }
}

impl VisionBackend for OllamaVisionBackend {
    fn backend_name(&self) -> &'static str {
        "ollama"
    }

    fn model_name(&self) -> &str {
        &self.model
    }

    fn is_ready(&self) -> bool {
        !self.model.is_empty()
    }

    fn describe<'a>(&'a self, jpeg_bytes: &'a [u8], prompt: &'a str) -> VlmFuture<'a> {
        Box::pin(async move {
            let encoded = STANDARD.encode(jpeg_bytes);
            let url = format!("{}/api/chat", self.base_url);
            let body = json!({
                "model": self.model,
                "stream": false,
                "options": {"num_predict": self.max_tokens},
                "messages": [{
                    "role": "user",
                    "content": prompt,
                    "images": [encoded]
                }]
            });
            let resp = self
                .client
                .post(&url)
                .json(&body)
                .send()
                .await
                .map_err(|e| format!("ollama vision request failed: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("ollama returned HTTP {}", resp.status()));
            }
            let data: Value = resp.json().await.map_err(|e| e.to_string())?;
            let text = data["message"]["content"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            Ok(text)
        })
    }
}

/// OpenAI-compatible vision chat completions (`/v1/chat/completions`).
pub struct OpenAiVisionBackend {
    pub endpoint_url: String,
    pub api_key: String,
    pub model: String,
    pub max_tokens: u32,
    client: Client,
}

impl OpenAiVisionBackend {
    pub fn new(
        endpoint_url: impl Into<String>,
        api_key: impl Into<String>,
        model: impl Into<String>,
        max_tokens: u32,
    ) -> Result<Self, String> {
        let client = openamika_po_contract::http::client_builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            endpoint_url: endpoint_url.into(),
            api_key: api_key.into(),
            model: model.into(),
            max_tokens,
            client,
        })
    }
}

impl VisionBackend for OpenAiVisionBackend {
    fn backend_name(&self) -> &'static str {
        "openai"
    }

    fn model_name(&self) -> &str {
        &self.model
    }

    fn is_ready(&self) -> bool {
        !self.model.is_empty() && !self.endpoint_url.is_empty()
    }

    fn describe<'a>(&'a self, jpeg_bytes: &'a [u8], prompt: &'a str) -> VlmFuture<'a> {
        Box::pin(async move {
            let encoded = STANDARD.encode(jpeg_bytes);
            let data_url = format!("data:image/jpeg;base64,{encoded}");
            let body = json!({
                "model": self.model,
                "max_tokens": self.max_tokens,
                "stream": false,
                "messages": [{
                    "role": "user",
                    "content": [
                        {"type": "image_url", "image_url": {"url": data_url}},
                        {"type": "text", "text": prompt}
                    ]
                }]
            });
            let mut req = self.client.post(&self.endpoint_url).json(&body);
            if !self.api_key.is_empty() {
                req = req.bearer_auth(&self.api_key);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| format!("openai vision request failed: {e}"))?;
            if !resp.status().is_success() {
                let status = resp.status();
                let err_text = resp.text().await.unwrap_or_default();
                let short: String = err_text.chars().take(240).collect();
                return Err(format!("vision upstream HTTP {status}: {short}"));
            }
            let data: Value = resp.json().await.map_err(|e| e.to_string())?;
            let text = data["choices"][0]["message"]["content"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            Ok(text)
        })
    }
}

/// Safe idle backend when vision is disabled or unconfigured.
pub struct DisabledVisionBackend {
    pub model: String,
}

impl VisionBackend for DisabledVisionBackend {
    fn backend_name(&self) -> &'static str {
        "disabled"
    }

    fn model_name(&self) -> &str {
        &self.model
    }

    fn is_ready(&self) -> bool {
        false
    }

    fn describe<'a>(&'a self, _jpeg_bytes: &'a [u8], _prompt: &'a str) -> VlmFuture<'a> {
        Box::pin(async { Ok(String::new()) })
    }
}

/// Verify or fetch the pinned local VLM snapshot (`Qwen/Qwen3-VL-2B-Instruct`).
pub async fn check_or_download_pinned(
    root: &Path,
    model_key: &str,
    fetch: bool,
) -> Result<String, String> {
    let repo = known_vision_repo(model_key)
        .unwrap_or_else(|| known_vision_repo(VISION_MODEL_DEFAULT).unwrap_or(model_key));
    let manifest = root.join("scripts").join("default_models.manifest.json");
    let ledger = root.join("rust").join(".openamika-vision-verified.json");
    let client = build_http_client(60).map_err(|e| e.to_string())?;
    match pinned_snapshot(&client, &manifest, repo, &ledger, fetch).await {
        Ok(Some((snap, downloaded))) => Ok(format!(
            "{repo} snapshot ready at {} ({downloaded} downloaded)",
            snap.display()
        )),
        Ok(None) => Ok(format!("{repo} (unpinned custom model)")),
        Err(e) => Err(format!("{repo} verification failed: {e}")),
    }
}
