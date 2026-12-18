//! `f_usage.py` + `f_settle.py` — Pure-Rust persistent request-level usage ledger
//! (`memory_f/usage_ledger.json`), display window reset, budget reservation guard, and
//! OpenRouter cost settlement / credit snapshot helpers.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::thread;

use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::memory::{atomic_write_json, now_iso_utc, read_json};

pub const CACHE_REPORTING_PROVIDERS: &[&str] = &[
    "anthropic",
    "openai",
    "xai",
    "groq",
    "openrouter",
    "deepseek",
    "alibaba",
    "gemini",
];
pub const EMBEDDING_PHASES: &[&str] = &["query_embedding", "memory_embedding"];
pub const PRICE_TABLE_PROVIDERS: &[&str] = &["alibaba"];
pub const SERVER_REPORTED_PROVIDERS: &[&str] = &["openai_compat"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DisplayWindow {
    #[serde(default)]
    pub after_rowid: usize,
    #[serde(default)]
    pub reset_at: Option<String>,
    #[serde(default)]
    pub reset_count: usize,
    #[serde(default)]
    pub reset_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyUsageSnapshot {
    pub at: String,
    pub key_usage: Option<f64>,
    pub key_usage_daily: Option<f64>,
    pub credits_total_usage: Option<f64>,
    pub reason: Option<String>,
    pub reset_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenCounts {
    #[serde(default)]
    pub input_uncached_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default)]
    pub cache_read_tokens: i64,
    #[serde(default)]
    pub cache_write_5m_tokens: i64,
    #[serde(default)]
    pub cache_write_1h_tokens: i64,
    #[serde(default)]
    pub cache_write_unknown_tokens: i64,
    #[serde(default)]
    pub total_input_tokens: i64,
    #[serde(default)]
    pub total_tokens: i64,
    #[serde(default)]
    pub reasoning_tokens: i64,
    #[serde(default)]
    pub has_usage: bool,
    #[serde(default)]
    pub cache_reported: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerRow {
    pub rowid: usize,
    pub id: String,
    pub provider: String,
    pub model: String,
    pub phase: String,
    pub turn_id: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub status: String,
    pub tokens: Option<TokenCounts>,
    pub usage_complete: bool,
    pub pricing_status: String,
    pub cost_usd: Option<f64>,
    pub pricing: Value,
    pub issues: Vec<String>,
    pub error_code: Option<String>,
    pub budget_scope: Option<String>,
    pub reservation_usd: f64,
    pub estimated_cost_usd: Option<f64>,
    pub cost_source: Option<String>,
    pub actual_model: Option<String>,
    pub actual_provider: Option<String>,
    pub provider_request_id: Option<String>,
    pub discarded: bool,
    pub cache_reported: Option<bool>,
    pub settlement_status: Option<String>,
    pub settled_cost_usd: Option<f64>,
    pub settled_prompt_tokens: Option<i64>,
    pub settled_completion_tokens: Option<i64>,
    pub settled_cached_tokens: Option<i64>,
    pub settled_cancelled: Option<bool>,
    pub settled_at: Option<String>,
    #[serde(default)]
    pub settle_attempts: usize,
    pub settle_retry_after: Option<f64>,
    pub settle_error: Option<String>,
    pub estimated_unrecorded_usd: Option<f64>,
    pub estimate_input_tokens: Option<f64>,
    pub estimate_basis: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct LedgerFile {
    #[serde(default)]
    next_rowid: usize,
    #[serde(default)]
    rows: Vec<LedgerRow>,
    #[serde(default)]
    budgets: BTreeMap<String, f64>,
    #[serde(default)]
    display_window: DisplayWindow,
    #[serde(default)]
    snapshots: Vec<KeyUsageSnapshot>,
}

pub type FinishListener = Arc<dyn Fn(&LedgerRow) + Send + Sync>;

pub fn normalize_provider_name(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "google" | "google-genai" => "gemini".into(),
        "grok" => "xai".into(),
        other => other.into(),
    }
}

pub fn row_cache_reported(row: &LedgerRow) -> bool {
    if let Some(flag) = row.cache_reported {
        return flag;
    }
    let model = row.model.to_lowercase();
    CACHE_REPORTING_PROVIDERS.contains(&row.provider.as_str())
        && !EMBEDDING_PHASES.contains(&row.phase.as_str())
        && !row.phase.starts_with("agent:")
        && !model.contains("embed")
}

pub fn normalize_usage(raw: Option<&Value>, provider: &str) -> TokenCounts {
    let mut out = TokenCounts::default();
    let Some(obj) = raw
        .and_then(|v| {
            v.get("usageMetadata")
                .or_else(|| v.get("usage"))
                .or(Some(v))
        })
        .and_then(Value::as_object)
    else {
        return out;
    };
    if obj.is_empty() {
        return out;
    }
    out.has_usage = true;
    let p = normalize_provider_name(provider);
    if p == "anthropic" {
        let base = obj.get("input_tokens").and_then(Value::as_i64).unwrap_or(0);
        let cache_r = obj
            .get("cache_read_input_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let cache_w = obj
            .get("cache_creation_input_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        out.input_uncached_tokens = base;
        out.cache_read_tokens = cache_r;
        out.cache_write_unknown_tokens = cache_w;
        out.output_tokens = obj
            .get("output_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        out.total_input_tokens = base + cache_r + cache_w;
        out.total_tokens = out.total_input_tokens + out.output_tokens;
        out.cache_reported = obj.contains_key("cache_read_input_tokens");
    } else if p == "gemini" || p == "gemini_embedding" {
        let total_in = obj
            .get("promptTokenCount")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let cache_r = obj
            .get("cachedContentTokenCount")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let cand = obj
            .get("candidatesTokenCount")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let thoughts = obj
            .get("thoughtsTokenCount")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        out.total_input_tokens = total_in;
        out.cache_read_tokens = cache_r;
        out.input_uncached_tokens = (total_in - cache_r).max(0);
        out.output_tokens = cand + thoughts;
        out.reasoning_tokens = thoughts;
        out.total_tokens = total_in + out.output_tokens;
        out.cache_reported = p == "gemini";
    } else {
        let prompt = obj
            .get("prompt_tokens")
            .or_else(|| obj.get("prompt_eval_count"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let completion = obj
            .get("completion_tokens")
            .or_else(|| obj.get("eval_count"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let details = obj.get("prompt_tokens_details").and_then(Value::as_object);
        let cache_r = details
            .and_then(|d| d.get("cached_tokens"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let reasoning = obj
            .get("completion_tokens_details")
            .and_then(|d| d.get("reasoning_tokens"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        out.cache_reported = details.is_some_and(|d| d.contains_key("cached_tokens"));
        out.total_input_tokens = prompt;
        out.cache_read_tokens = cache_r;
        out.input_uncached_tokens = (prompt - cache_r).max(0);
        out.output_tokens = completion;
        out.reasoning_tokens = reasoning;
        out.total_tokens = obj
            .get("total_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(prompt + completion);
    }
    out
}

#[derive(Debug, Clone, Default)]
pub struct FinishInfo<'a> {
    pub request_id: &'a str,
    pub raw_usage: Option<&'a Value>,
    pub status: &'a str,
    pub actual_model: Option<&'a str>,
    pub actual_provider: Option<&'a str>,
    pub provider_request_id: Option<&'a str>,
    pub error: Option<&'a str>,
    pub reported_cost_usd: Option<f64>,
}

pub struct UsageMeter {
    pub path: PathBuf,
    pub pricing: RwLock<Value>,
    pub budget_scope: Option<String>,
    pub budget_usd: Option<f64>,
    state: Mutex<LedgerFile>,
    open_threads: Mutex<BTreeMap<String, thread::ThreadId>>,
    listeners: RwLock<Vec<FinishListener>>,
}

impl UsageMeter {
    pub fn open(
        path: PathBuf,
        pricing: Value,
        budget_usd: Option<f64>,
        budget_scope: Option<&str>,
    ) -> Result<Arc<Self>, String> {
        let mut file: LedgerFile = if path.is_file() {
            read_json(&path).unwrap_or_default()
        } else {
            LedgerFile::default()
        };
        if let (Some(limit), Some(scope)) = (budget_usd, budget_scope) {
            if !limit.is_finite() || limit <= 0.0 {
                return Err("Budget must be a finite positive USD amount".into());
            }
            if let Some(&existing) = file.budgets.get(scope)
                && (existing - limit).abs() > 1e-9
            {
                return Err("Existing budget scope has a different limit".into());
            }
            file.budgets.entry(scope.to_string()).or_insert(limit);
        }
        let _ = atomic_write_json(&path, &file);
        Ok(Arc::new(Self {
            path,
            pricing: RwLock::new(pricing),
            budget_scope: budget_scope.map(str::to_string),
            budget_usd,
            state: Mutex::new(file),
            open_threads: Mutex::new(BTreeMap::new()),
            listeners: RwLock::new(Vec::new()),
        }))
    }

    pub fn add_finish_listener(&self, cb: FinishListener) {
        if let Ok(mut g) = self.listeners.write() {
            g.push(cb);
        }
    }

    pub fn set_model_price(&self, key: &str, rates: Value) {
        if let Ok(mut p) = self.pricing.write() {
            if p.get("models").and_then(Value::as_object).is_none()
                && let Some(obj) = p.as_object_mut()
            {
                obj.insert("models".into(), json!({}));
            }
            if let Some(models) = p.get_mut("models").and_then(Value::as_object_mut) {
                models.insert(key.to_string(), rates);
            }
        }
    }

    fn model_rates(&self, provider: &str, model: &str) -> Option<Value> {
        let p = self.pricing.read().ok()?;
        let models = p.get("models").and_then(Value::as_object)?;
        let full = format!("{}:{model}", normalize_provider_name(provider));
        models.get(&full).or_else(|| models.get(model)).cloned()
    }

    pub fn estimate_reservation(
        &self,
        provider: &str,
        model: &str,
        input_bound: usize,
        output_bound: usize,
    ) -> Result<f64, String> {
        let rates = self.model_rates(provider, model).ok_or_else(|| {
            format!("BudgetExceeded: Cannot reserve unpriced model {provider}:{model}")
        })?;
        let inp = rates.get("input").and_then(Value::as_f64).unwrap_or(0.0);
        let out = rates.get("output").and_then(Value::as_f64).unwrap_or(0.0);
        let cr = rates
            .get("cache_read")
            .and_then(Value::as_f64)
            .unwrap_or(inp);
        let worst_in = inp.max(cr);
        Ok(((input_bound as f64) * worst_in + (output_bound as f64) * out) / 1_000_000.0)
    }

    pub fn begin(
        &self,
        provider: &str,
        model: &str,
        phase: &str,
        turn_id: &str,
        estimated_max_usd: f64,
    ) -> Result<String, String> {
        let prov = normalize_provider_name(provider);
        let rates = self
            .model_rates(&prov, model)
            .unwrap_or_else(|| json!({"input": 0.0, "output": 0.0}));
        let mut st = self.state.lock().map_err(|_| "ledger lock".to_string())?;
        if let (Some(scope), Some(limit)) = (&self.budget_scope, self.budget_usd) {
            let committed_or_reserved: f64 = st
                .rows
                .iter()
                .filter(|r| r.budget_scope.as_deref() == Some(scope.as_str()))
                .map(|r| {
                    if r.status == "started" {
                        r.reservation_usd
                    } else if let Some(s) = r.settled_cost_usd {
                        s
                    } else {
                        r.cost_usd.unwrap_or(r.reservation_usd)
                    }
                })
                .sum();
            if committed_or_reserved + estimated_max_usd > limit {
                return Err(format!("BudgetExceeded: test budget ${limit:.4} exceeded"));
            }
        }
        st.next_rowid += 1;
        let id = Uuid::new_v4().simple().to_string();
        let row = LedgerRow {
            rowid: st.next_rowid,
            id: id.clone(),
            provider: prov,
            model: model.to_string(),
            phase: phase.to_string(),
            turn_id: turn_id.to_string(),
            started_at: now_iso_utc(),
            finished_at: None,
            status: "started".into(),
            tokens: None,
            usage_complete: false,
            pricing_status: "reserved".into(),
            cost_usd: None,
            pricing: rates,
            issues: Vec::new(),
            error_code: None,
            budget_scope: self.budget_scope.clone(),
            reservation_usd: estimated_max_usd,
            estimated_cost_usd: None,
            cost_source: None,
            actual_model: None,
            actual_provider: None,
            provider_request_id: None,
            discarded: false,
            cache_reported: None,
            settlement_status: None,
            settled_cost_usd: None,
            settled_prompt_tokens: None,
            settled_completion_tokens: None,
            settled_cached_tokens: None,
            settled_cancelled: None,
            settled_at: None,
            settle_attempts: 0,
            settle_retry_after: None,
            settle_error: None,
            estimated_unrecorded_usd: None,
            estimate_input_tokens: None,
            estimate_basis: None,
        };
        st.rows.push(row);
        if st.rows.len() > 2000 {
            let excess = st.rows.len() - 2000;
            st.rows.drain(..excess);
        }
        let _ = atomic_write_json(&self.path, &*st);
        if let Ok(mut ot) = self.open_threads.lock() {
            ot.insert(id.clone(), thread::current().id());
        }
        Ok(id)
    }

    pub fn finish(&self, info: FinishInfo<'_>) -> Option<LedgerRow> {
        let FinishInfo {
            request_id,
            raw_usage,
            status,
            actual_model,
            actual_provider,
            provider_request_id,
            error,
            reported_cost_usd,
        } = info;
        let mut updated_row = None;
        {
            let Ok(mut st) = self.state.lock() else {
                return None;
            };
            if let Some(row) = st.rows.iter_mut().find(|r| r.id == request_id) {
                let norm = normalize_usage(raw_usage, &row.provider);
                let in_rate = row
                    .pricing
                    .get("input")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let out_rate = row
                    .pricing
                    .get("output")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let cache_rate = row
                    .pricing
                    .get("cache_read")
                    .and_then(Value::as_f64)
                    .unwrap_or(in_rate);
                let computed_cost = ((norm.input_uncached_tokens as f64) * in_rate
                    + (norm.cache_read_tokens as f64) * cache_rate
                    + (norm.output_tokens as f64) * out_rate)
                    / 1_000_000.0;

                let is_openrouter = row.provider == "openrouter";
                let (cost, source, p_status) = if is_openrouter {
                    if let Some(rep) = reported_cost_usd.filter(|v| v.is_finite() && *v >= 0.0) {
                        (
                            Some(rep),
                            "provider_reported",
                            if norm.has_usage { "priced" } else { "partial" },
                        )
                    } else {
                        (
                            None,
                            "unavailable",
                            if norm.has_usage {
                                "estimated"
                            } else {
                                "unpriced"
                            },
                        )
                    }
                } else if PRICE_TABLE_PROVIDERS.contains(&row.provider.as_str())
                    || SERVER_REPORTED_PROVIDERS.contains(&row.provider.as_str())
                {
                    if let Some(rep) = reported_cost_usd.filter(|v| v.is_finite() && *v >= 0.0) {
                        (
                            Some(rep),
                            if row.provider == "alibaba" {
                                "price_table"
                            } else {
                                "provider_reported"
                            },
                            if norm.has_usage { "priced" } else { "partial" },
                        )
                    } else {
                        (
                            Some(computed_cost),
                            "snapshot_rates",
                            if norm.has_usage {
                                "priced"
                            } else {
                                "missing_usage"
                            },
                        )
                    }
                } else {
                    (
                        Some(computed_cost),
                        "snapshot_rates",
                        if norm.has_usage {
                            "priced"
                        } else {
                            "missing_usage"
                        },
                    )
                };

                row.finished_at = Some(now_iso_utc());
                row.status = status.to_string();
                row.usage_complete = norm.has_usage;
                row.cache_reported = if norm.has_usage {
                    Some(norm.cache_reported)
                } else {
                    None
                };
                row.tokens = norm.has_usage.then_some(norm);
                row.cost_usd = cost;
                row.estimated_cost_usd = Some(computed_cost);
                row.cost_source = Some(source.into());
                row.pricing_status = p_status.into();
                row.discarded = status == "drained";
                if let Some(m) = actual_model {
                    row.actual_model = Some(m.to_string());
                }
                if let Some(p) = actual_provider {
                    row.actual_provider = Some(p.to_string());
                }
                if let Some(pid) = provider_request_id {
                    row.provider_request_id = Some(pid.to_string());
                }
                if let Some(e) = error {
                    row.error_code = Some(e.chars().take(160).collect());
                }
                if is_openrouter
                    && row.provider_request_id.is_some()
                    && row.pricing_status != "priced"
                {
                    row.settlement_status = Some("pending".into());
                }
                updated_row = Some(row.clone());
            }
            let _ = atomic_write_json(&self.path, &*st);
        }
        if let Ok(mut ot) = self.open_threads.lock() {
            ot.remove(request_id);
        }
        if let Some(ref r) = updated_row
            && let Ok(ls) = self.listeners.read()
        {
            for cb in &*ls {
                cb(r);
            }
        }
        updated_row
    }

    pub fn active_requests(&self) -> Vec<LedgerRow> {
        self.state
            .lock()
            .map(|st| {
                st.rows
                    .iter()
                    .filter(|r| r.status == "started")
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn retire_dead(&self) -> Vec<String> {
        let open_ids: BTreeSet<String> = self
            .open_threads
            .lock()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default();
        let dead: Vec<String> = self
            .active_requests()
            .into_iter()
            .filter(|r| !open_ids.contains(&r.id))
            .map(|r| r.id)
            .collect();
        for id in &dead {
            self.finish(FinishInfo {
                request_id: id,
                status: "unknown",
                error: Some("stale: previous process exited"),
                ..FinishInfo::default()
            });
        }
        dead
    }

    pub fn retire_all(&self) -> Vec<String> {
        let active: Vec<String> = self.active_requests().into_iter().map(|r| r.id).collect();
        for id in &active {
            self.finish(FinishInfo {
                request_id: id,
                status: "cancelled",
                error: Some("retired by unlock/wipe"),
                ..FinishInfo::default()
            });
        }
        active
    }

    pub fn sweep_stale(&self, max_age_s: f64) -> Vec<String> {
        let now = Utc::now().timestamp() as f64;
        let stale: Vec<String> = self
            .active_requests()
            .into_iter()
            .filter(|r| {
                DateTime::parse_from_rfc3339(&r.started_at)
                    .map(|dt| (now - (dt.timestamp() as f64)) > max_age_s)
                    .unwrap_or(true)
            })
            .map(|r| r.id)
            .collect();
        for id in &stale {
            self.finish(FinishInfo {
                request_id: id,
                status: "unknown",
                error: Some("stale: no completion was recorded"),
                ..FinishInfo::default()
            });
        }
        stale
    }

    pub fn reset_display(&self) -> Result<DisplayWindow, String> {
        let mut st = self.state.lock().map_err(|_| "lock poisoned".to_string())?;
        if st.rows.iter().any(|r| r.status == "started") {
            return Err("DisplayResetBusy: Wait for active requests".into());
        }
        let max_rowid = st.rows.iter().map(|r| r.rowid).max().unwrap_or(0);
        st.display_window = DisplayWindow {
            after_rowid: max_rowid,
            reset_at: Some(now_iso_utc()),
            reset_count: st.display_window.reset_count + 1,
            reset_id: Some(Uuid::new_v4().simple().to_string()),
        };
        atomic_write_json(&self.path, &*st)?;
        Ok(st.display_window.clone())
    }

    pub fn summary(&self, recent_limit: usize) -> Value {
        let Ok(st) = self.state.lock() else {
            return json!({});
        };
        let rows: Vec<&LedgerRow> = st.rows.iter().rev().collect();
        let after = st.display_window.after_rowid;
        let display_rows: Vec<&LedgerRow> =
            rows.iter().copied().filter(|r| r.rowid > after).collect();

        let lifetime = summarize_group(&rows, recent_limit);
        let display = summarize_group(&display_rows, recent_limit);
        let active_n = st.rows.iter().filter(|r| r.status == "started").count();
        let mut out = lifetime.as_object().cloned().unwrap_or_default();
        out.insert("display".into(), display);
        out.insert("display_window".into(), json!(st.display_window));
        out.insert("can_reset_display".into(), json!(active_n == 0));
        out.insert(
            "settlement_worker".into(),
            json!({"enabled": true, "running": false}),
        );
        out.insert("drain_worker".into(), json!({"enabled": true}));
        Value::Object(out)
    }

    pub fn record_snapshot(
        &self,
        key_usage: Option<f64>,
        key_usage_daily: Option<f64>,
        credits_total_usage: Option<f64>,
        reason: &str,
    ) {
        if let Ok(mut st) = self.state.lock() {
            let rid = st.display_window.reset_id.clone();
            st.snapshots.push(KeyUsageSnapshot {
                at: now_iso_utc(),
                key_usage,
                key_usage_daily,
                credits_total_usage,
                reason: Some(reason.to_string()),
                reset_id: rid,
            });
            if st.snapshots.len() > 200 {
                let drop_n = st.snapshots.len() - 200;
                st.snapshots.drain(..drop_n);
            }
            let _ = atomic_write_json(&self.path, &*st);
        }
    }
}

fn summarize_group(rows: &[&LedgerRow], recent_limit: usize) -> Value {
    let mut priced_known = 0.0_f64;
    let mut settled_extra = 0.0_f64;
    let mut est_unrecorded = 0.0_f64;
    let mut active = 0usize;
    let mut cache_in = 0_i64;
    let mut cache_read = 0_i64;
    let mut amika_cost = 0.0_f64;
    let mut amika_reqs = 0usize;
    let mut amika_turns = BTreeSet::new();
    let mut agent_cost = 0.0_f64;
    let mut agent_reqs = 0usize;
    let mut drained_calls = 0usize;

    for r in rows {
        if r.status == "started" {
            active += 1;
        }
        if r.status == "drained" {
            drained_calls += 1;
        }
        let known = r.cost_usd.unwrap_or(0.0);
        priced_known += known;
        if let Some(sc) = r.settled_cost_usd {
            settled_extra += (sc - known).max(0.0);
        }
        if let Some(eu) = r.estimated_unrecorded_usd {
            est_unrecorded += eu;
        }
        if r.phase.starts_with("agent:") {
            agent_reqs += 1;
            agent_cost += r.settled_cost_usd.unwrap_or(known);
        } else {
            amika_reqs += 1;
            amika_cost += r.settled_cost_usd.unwrap_or(known);
            if matches!(r.phase.as_str(), "surface" | "deep") && !r.turn_id.is_empty() {
                amika_turns.insert(r.turn_id.as_str());
            }
        }
        if let Some(toks) = &r.tokens
            && r.pricing_status != "missing_usage"
            && row_cache_reported(r)
        {
            cache_in += toks.total_input_tokens;
            cache_read += toks.cache_read_tokens;
        }
    }
    let total_est = priced_known + settled_extra + est_unrecorded;
    let cache_pct = if cache_in > 0 {
        Some(100.0 * (cache_read as f64) / (cache_in as f64))
    } else {
        None
    };
    let recent: Vec<&LedgerRow> = rows.iter().copied().take(recent_limit.min(200)).collect();
    json!({
        "total_requests": rows.len(),
        "active_requests": active,
        "priced_known_usd": priced_known,
        "total_estimated_usd": total_est,
        "drained_calls": drained_calls,
        "cache_hit_pct": cache_pct,
        "amika": {
            "cost_usd": amika_cost,
            "requests": amika_reqs,
            "dialogues": amika_turns.len(),
            "cache_hit_pct": cache_pct,
            "cache_read_tokens": cache_read,
            "cache_input_tokens": cache_in,
        },
        "agents": {
            "cost_usd": agent_cost,
            "requests": agent_reqs,
        },
        "recent_requests": recent,
    })
}

pub async fn fetch_openrouter_credits(http: &Client, key: &str) -> Value {
    let key_resp = http
        .get("https://openrouter.ai/api/v1/auth/key")
        .bearer_auth(key)
        .timeout(std::time::Duration::from_secs(6))
        .send()
        .await;
    let cred_resp = http
        .get("https://openrouter.ai/api/v1/credits")
        .bearer_auth(key)
        .timeout(std::time::Duration::from_secs(6))
        .send()
        .await;
    let mut refused = false;
    let mut total_credits: Option<f64> = None;
    let mut total_usage: Option<f64> = None;
    if let Ok(r) = cred_resp {
        if r.status().as_u16() == 401 || r.status().as_u16() == 403 {
            refused = true;
        } else if r.status().is_success()
            && let Ok(v) = r.json::<Value>().await
        {
            total_credits = v.pointer("/data/total_credits").and_then(Value::as_f64);
            total_usage = v.pointer("/data/total_usage").and_then(Value::as_f64);
        }
    }
    if let Ok(r) = key_resp
        && (r.status().as_u16() == 401 || r.status().as_u16() == 403)
    {
        refused = true;
    }
    let left = match (total_credits, total_usage) {
        (Some(c), Some(u)) => Some((c - u).max(0.0)),
        _ => None,
    };
    json!({
        "ok": !refused && left.is_some(),
        "refused": refused,
        "empty": left.is_some_and(|l| l <= 0.0),
        "left": left,
        "total_credits": total_credits,
        "total_usage": total_usage,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn ledger_begin_finish_and_display_reset() {
        let dir = tempdir().unwrap();
        let meter = UsageMeter::open(
            dir.path().join("usage_ledger.json"),
            json!({"models": {"openrouter:demo/m": {"input": 1.0, "output": 2.0}}}),
            Some(5.0),
            Some("test"),
        )
        .unwrap();
        let id = meter
            .begin("openrouter", "demo/m", "deep", "t1", 0.01)
            .unwrap();
        assert_eq!(meter.active_requests().len(), 1);
        meter.finish(FinishInfo {
            request_id: &id,
            raw_usage: Some(&json!({"prompt_tokens": 1000, "completion_tokens": 100})),
            status: "complete",
            actual_model: Some("demo/m"),
            actual_provider: Some("DeepInfra"),
            provider_request_id: Some("gen-1"),
            reported_cost_usd: Some(0.002),
            ..FinishInfo::default()
        });
        assert!(meter.active_requests().is_empty());
        let win = meter.reset_display().unwrap();
        assert_eq!(win.reset_count, 1);
        let sum = meter.summary(10);
        assert_eq!(sum["total_requests"], 1);
        assert_eq!(sum["display"]["total_requests"], 0);
    }
}
