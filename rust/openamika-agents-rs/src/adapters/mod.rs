//! Shared adapter utilities (`servers/openamika-agents/openamika_agents/adapters/base.py`).

pub mod hermes;
pub mod nanomuse;

use std::time::Duration;

use reqwest::{Client, header::HeaderMap};
use serde_json::Value;
use url::Url;

use crate::jobs::Job;

pub fn shown_url(raw: &str) -> String {
    let Ok(parts) = Url::parse(raw) else {
        return "its configured address".into();
    };
    let Some(host) = parts.host_str() else {
        return "its configured address".into();
    };
    let formatted_host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    match parts.port() {
        Some(p) => format!("{}://{}:{p}", parts.scheme(), formatted_host),
        None => format!("{}://{}", parts.scheme(), formatted_host),
    }
}

pub enum ProbeOutcome {
    Ok(reqwest::Response),
    Failed {
        reason: &'static str,
        detail: String,
    },
}

pub async fn probe(
    client: &Client,
    url: &str,
    headers: Option<HeaderMap>,
    timeout_s: f64,
) -> ProbeOutcome {
    let where_str = shown_url(url);
    let mut req = client.get(url).timeout(Duration::from_secs_f64(timeout_s));
    if let Some(h) = headers {
        req = req.headers(h);
    }
    match req.send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            if status == 401 || status == 403 {
                ProbeOutcome::Failed {
                    reason: "unauthorized",
                    detail: format!("{where_str} rejected our credentials (HTTP {status})"),
                }
            } else if status >= 400 {
                ProbeOutcome::Failed {
                    reason: "http_error",
                    detail: format!("{where_str} answered HTTP {status}"),
                }
            } else {
                ProbeOutcome::Ok(resp)
            }
        }
        Err(err) if err.is_timeout() => ProbeOutcome::Failed {
            reason: "timeout",
            detail: format!("no reply from {where_str} within {timeout_s}s"),
        },
        Err(err) if err.is_connect() => {
            let cleaned: String = err
                .to_string()
                .replace(url, &where_str)
                .chars()
                .take(80)
                .collect();
            ProbeOutcome::Failed {
                reason: "unreachable",
                detail: format!("nothing answers at {where_str} ({cleaned})"),
            }
        }
        Err(err) => {
            let cleaned: String = err
                .to_string()
                .replace(url, &where_str)
                .chars()
                .take(120)
                .collect();
            ProbeOutcome::Failed {
                reason: "error",
                detail: format!("RequestError: {cleaned}"),
            }
        }
    }
}

pub fn first_text(doc: &Value, keys: &[&str], default: &str) -> String {
    let Some(map) = doc.as_object() else {
        return default.to_string();
    };
    for &key in keys {
        if let Some(val) = map.get(key) {
            if let Some(s) = val.as_str() {
                let t = s.trim();
                if !t.is_empty() {
                    return t.to_string();
                }
            } else if val.is_object() {
                let nested = first_text(val, keys, "");
                if !nested.is_empty() {
                    return nested;
                }
            }
        }
    }
    default.to_string()
}

pub trait AgentAdapter: Send + Sync {
    fn name(&self) -> &'static str;
    fn base_url(&self) -> &str;
    fn start_job(&self, job: Job);
    fn answer(
        &self,
        job: &Job,
        text: &str,
        approval_id: &str,
        approved: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send + '_>>;
    fn stop(
        &self,
        job: &Job,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send + '_>>;
    fn health(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send + '_>>;
}
