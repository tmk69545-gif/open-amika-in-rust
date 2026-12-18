//! Job bookkeeping and event timeline (`servers/openamika-agents/openamika_agents/jobs.py`).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

pub const TERMINAL: &[&str] = &["done", "failed", "stopped"];
pub const STATES: &[&str] = &[
    "running",
    "waiting_approval",
    "waiting_question",
    "done",
    "failed",
    "stopped",
];

fn now_secs_rounded() -> f64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    (secs * 1000.0).round() / 1000.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobUsage {
    pub provider: String,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub runs: u64,
}

#[derive(Debug)]
pub struct JobInner {
    pub id: String,
    pub agent: String,
    pub task: String,
    pub context: String,
    pub state: String,
    pub step: String,
    pub result: Option<String>,
    pub error: Option<String>,
    pub events: Vec<Value>,
    pub pending: Option<Value>,
    pub handle: Map<String, Value>,
    pub usage: Option<JobUsage>,
    pub created: f64,
    pub updated: f64,
}

#[derive(Clone)]
pub struct Job {
    inner: Arc<Mutex<JobInner>>,
}

impl Job {
    pub fn new(agent: &str, task: &str, context: &str) -> Self {
        let now = now_secs_rounded();
        let id: String = Uuid::new_v4()
            .simple()
            .to_string()
            .chars()
            .take(8)
            .collect();
        Self {
            inner: Arc::new(Mutex::new(JobInner {
                id,
                agent: agent.to_string(),
                task: task.to_string(),
                context: context.to_string(),
                state: "running".into(),
                step: String::new(),
                result: None,
                error: None,
                events: Vec::new(),
                pending: None,
                handle: Map::new(),
                usage: None,
                created: now,
                updated: now,
            })),
        }
    }

    pub fn id(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .id
            .clone()
    }

    pub fn agent(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .agent
            .clone()
    }

    pub fn task_and_context(&self) -> (String, String) {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (g.task.clone(), g.context.clone())
    }

    pub fn is_terminal(&self) -> bool {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        TERMINAL.contains(&g.state.as_str())
    }

    pub fn state(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state
            .clone()
    }

    pub fn pending(&self) -> Option<Value> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .clone()
    }

    pub fn handle_get_str(&self, key: &str) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .handle
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
    }

    pub fn handle_set(&self, key: &str, value: Value) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.handle.insert(key.to_string(), value);
    }

    pub fn fold_usage(&self, provider: &str, model: &str, in_tok: u64, out_tok: u64) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let acc = g.usage.get_or_insert_with(|| JobUsage {
            provider: provider.into(),
            model: model.into(),
            input_tokens: 0,
            output_tokens: 0,
            runs: 0,
        });
        acc.input_tokens += in_tok;
        acc.output_tokens += out_tok;
        acc.runs += 1;
    }

    pub fn has_browser_tool_event(&self, pat: &regex::Regex) -> bool {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.events.iter().any(|e| {
            e.get("tool")
                .and_then(Value::as_str)
                .is_some_and(|t| pat.is_match(t))
        })
    }

    pub fn clear_outcome(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.result = None;
        g.error = None;
    }

    pub fn add(&self, kind: &str, text: &str, extra: Option<Map<String, Value>>) -> Value {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let idx = g.events.len() + 1;
        let now = now_secs_rounded();
        let clipped_text: String = text.chars().take(2000).collect();
        let mut obj = Map::new();
        obj.insert("i".into(), json!(idx));
        obj.insert("ts".into(), json!(now));
        obj.insert("kind".into(), json!(kind));
        obj.insert("text".into(), json!(clipped_text));
        if let Some(ext) = extra {
            for (k, v) in ext {
                if !v.is_null() {
                    obj.insert(k, v);
                }
            }
        }
        let val = Value::Object(obj);
        g.events.push(val.clone());
        g.updated = now;
        if kind == "progress" && !text.is_empty() {
            g.step = text.chars().take(160).collect();
        }
        val
    }

    pub fn note(&self, text: &str, extra: Option<Map<String, Value>>) -> Value {
        let mut m = extra.unwrap_or_default();
        m.insert("internal".into(), json!(true));
        self.add("progress", text, Some(m))
    }

    pub fn set_pending(
        &self,
        kind: &str,
        ident: &str,
        text: &str,
        extra: Option<Map<String, Value>>,
    ) {
        let clipped: String = text.chars().take(1500).collect();
        let mut p = Map::new();
        p.insert("kind".into(), json!(kind));
        p.insert("id".into(), json!(ident));
        p.insert("text".into(), json!(clipped));
        if let Some(ext) = extra {
            for (k, v) in ext {
                if !v.is_null() {
                    p.insert(k, v);
                }
            }
        }
        let now = now_secs_rounded();
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.pending = Some(Value::Object(p));
            g.state = if kind == "approval" {
                "waiting_approval".into()
            } else {
                "waiting_question".into()
            };
            g.updated = now;
        }
        let mut ev_extra = Map::new();
        ev_extra.insert("id".into(), json!(ident));
        self.add(kind, text, Some(ev_extra));
    }

    pub fn clear_pending(&self, note: &str) {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.pending = None;
            if !TERMINAL.contains(&g.state.as_str()) {
                g.state = "running".into();
            }
            g.updated = now_secs_rounded();
        }
        if !note.is_empty() {
            self.note(note, None);
        }
    }

    pub fn set_state(&self, state: &str, result: Option<String>, error: Option<String>) {
        if !STATES.contains(&state) {
            return;
        }
        let ev_text = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.state = state.into();
            g.updated = now_secs_rounded();
            if let Some(r) = result {
                g.result = Some(r);
            }
            if let Some(e) = error {
                g.error = Some(e);
            }
            if TERMINAL.contains(&state) {
                g.pending = None;
                Some(if state == "done" {
                    g.result.clone().unwrap_or_default()
                } else {
                    g.error.clone().unwrap_or_default()
                })
            } else {
                None
            }
        };
        if let Some(txt) = ev_text {
            self.add(state, &txt, None);
        }
    }

    pub fn snapshot(&self, cursor: usize, limit: usize) -> Value {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let events: Vec<Value> = g
            .events
            .iter()
            .filter(|e| e.get("i").and_then(Value::as_u64).unwrap_or(0) > cursor as u64)
            .take(limit)
            .cloned()
            .collect();
        let new_cursor = events
            .last()
            .and_then(|e| e.get("i").and_then(Value::as_u64))
            .map_or_else(|| cursor.max(g.events.len()), |v| v as usize);
        let task_short: String = g.task.chars().take(300).collect();
        let mut doc = json!({
            "job": g.id,
            "agent": g.agent,
            "task": task_short,
            "state": g.state,
            "step": g.step,
            "pending": g.pending,
            "events": events,
            "cursor": new_cursor,
            "started": g.created,
            "updated": g.updated,
        });
        if let Some(map) = doc.as_object_mut() {
            if let Some(ref res) = g.result {
                map.insert("result".into(), json!(res));
            }
            if let Some(ref err) = g.error {
                map.insert("error".into(), json!(err));
            }
            if let Some(ref usage) = g.usage {
                map.insert("usage".into(), json!(usage));
            }
        }
        doc
    }

    pub fn brief(&self) -> Value {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let task_short: String = g.task.chars().take(120).collect();
        json!({
            "job": g.id,
            "agent": g.agent,
            "task": task_short,
            "state": g.state,
            "step": g.step,
            "pending": g.pending,
            "updated": g.updated,
        })
    }
}

type JobTable = (HashMap<String, Job>, VecDeque<String>);

#[derive(Clone)]
pub struct JobStore {
    keep: usize,
    inner: Arc<Mutex<JobTable>>,
}

impl Default for JobStore {
    fn default() -> Self {
        Self::new(50)
    }
}

impl JobStore {
    pub fn new(keep: usize) -> Self {
        Self {
            keep,
            inner: Arc::new(Mutex::new((HashMap::new(), VecDeque::new()))),
        }
    }

    pub fn create(&self, agent: &str, task: &str, context: &str) -> Job {
        let job = Job::new(agent, task, context);
        let id = job.id();
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.0.insert(id.clone(), job.clone());
        g.1.push_back(id);
        let max_len = self.keep;
        while g.1.len() > max_len {
            let Some(old) = g.1.pop_front() else {
                break;
            };
            let is_term = g.0.get(&old).is_some_and(Job::is_terminal);
            if is_term {
                g.0.remove(&old);
            } else {
                g.1.push_back(old);
                break;
            }
        }
        job
    }

    pub fn get(&self, job_id: &str) -> Option<Job> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .get(job_id)
            .cloned()
    }

    pub fn all(&self) -> Vec<Job> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.1.iter().filter_map(|id| g.0.get(id).cloned()).collect()
    }
}
