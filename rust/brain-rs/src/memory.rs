//! `methods.py` + `f_method.py` + `f_memory.py` — CandidateF hybrid retrieval (BM25 + RRF +
//! ndarray cosine sidecars), provenance/correction components, atomic JSON/f32 storage,
//! durable job queue, query cache, automatic bounded retry, speaker forget, and fenced wipe.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use jiff::tz::TimeZone as JiffTz;
use ndarray::{Array1, Array2};
use openamika_po_contract::time_phrase::{speaker_name as contract_speaker_name, when_phrase};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::extract::{FactRecord, MemoryEvent};
use crate::origin::{self, OWNER};

pub const DIMENSIONS: usize = 768;
pub const EMBEDDING_MODEL: &str = "gemini-embedding-2";
pub const VECTOR_TOLERANCE: f64 = 1e-6;
pub const RESTART_ERROR: &str = "RuntimeError: Interrupted by process restart during dispatch";

const REJECTED_SOURCES: &[&str] = &[
    "operator",
    "operator_cue",
    "cue",
    "injection",
    "inject",
    "context_inject",
    "context_injection",
    "reflection",
    "thinking",
    "speculation",
    "system",
    "system_prompt",
    "recalled_memory",
    "memory",
    "persona",
    "canon",
];
const REJECTED_FACT_TYPES: &[&str] = &[
    "operator",
    "operator_cue",
    "cue",
    "injection",
    "inject",
    "context_inject",
    "context_injection",
    "reflection",
    "thinking",
    "speculation",
    "system",
    "system_prompt",
    "recalled_memory",
    "memory",
    "persona",
    "canon",
    "hypothesis",
    "assistant_speculation",
    "fiction",
    "character_canon",
];
const INACTIVE_STATUSES: &[&str] = &[
    "superseded",
    "retracted",
    "uncertain",
    "invalid",
    "deleted",
    "rejected",
];
const UNUSABLE_STATUSES: &[&str] = &["invalid", "deleted", "rejected"];
const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "been", "by", "did", "do", "does", "for", "from",
    "had", "has", "have", "how", "i", "in", "is", "it", "me", "my", "of", "on", "or", "s", "that",
    "the", "their", "this", "to", "was", "were", "what", "when", "where", "which", "who", "with",
    "you", "your", "remember", "recall", "tell", "about", "we", "our", "said",
];

fn now_epoch_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn now_iso_utc() -> String {
    Utc::now().to_rfc3339()
}

pub fn epoch_from_iso(raw: Option<&str>) -> f64 {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return 0.0;
    };
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return dt.timestamp() as f64 + (dt.timestamp_subsec_nanos() as f64 / 1e9);
    }
    if let Ok(dt) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Utc.from_utc_datetime(&dt).timestamp() as f64;
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
        && let Some(dt) = d.and_hms_opt(0, 0, 0)
    {
        return Utc.from_utc_datetime(&dt).timestamp() as f64;
    }
    0.0
}

fn kind_norm(s: &str) -> String {
    s.to_lowercase().replace(['-', ' '], "_")
}

fn contains_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
    )
}

pub fn tokenize(text: &str) -> Vec<String> {
    let lowered = text.to_lowercase();
    let word_re = Regex::new(r"[a-z0-9]+(?:'[a-z]+)?").ok();
    let mut tokens = Vec::new();
    if let Some(re) = word_re {
        for m in re.find_iter(&lowered) {
            let w = m.as_str();
            if !STOP_WORDS.contains(&w) {
                tokens.push(w.to_string());
            }
        }
    }
    let mut cjk_run: Vec<char> = Vec::new();
    let flush_run = |run: &mut Vec<char>, out: &mut Vec<String>| {
        if run.is_empty() {
            return;
        }
        for &c in run.iter() {
            out.push(c.to_string());
        }
        for w in run.windows(2) {
            let mut bigram = String::with_capacity(6);
            bigram.push(w[0]);
            bigram.push(w[1]);
            out.push(bigram);
        }
        run.clear();
    };
    for ch in lowered.chars() {
        if contains_cjk_char(ch) {
            cjk_run.push(ch);
        } else {
            flush_run(&mut cjk_run, &mut tokens);
        }
    }
    flush_run(&mut cjk_run, &mut tokens);
    tokens
}

pub fn atomic_write_bytes(target: &Path, data: &[u8]) -> Result<(), String> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    let mut tmp = NamedTempFile::new_in(parent).map_err(|e| format!("temp file failed: {e}"))?;
    tmp.write_all(data)
        .map_err(|e| format!("write temp failed: {e}"))?;
    tmp.flush().map_err(|e| format!("flush failed: {e}"))?;
    let _ = tmp.as_file().sync_all();
    tmp.persist(target)
        .map_err(|e| format!("atomic replace failed: {}", e.error))?;
    Ok(())
}

pub fn atomic_write_json(target: &Path, val: &impl Serialize) -> Result<(), String> {
    let text = serde_json::to_string_pretty(val).map_err(|e| format!("json encode: {e}"))?;
    atomic_write_bytes(target, text.as_bytes())
}

pub fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    serde_json::from_str(stripped).map_err(|e| format!("json {}: {e}", path.display()))
}

// ---------------- Vector sidecar & ndarray index ---------------- //

#[derive(Debug, Clone)]
pub struct VectorBlob {
    pub dims: usize,
    pub ids: Vec<String>,
    pub index: HashMap<String, usize>,
    pub buf: Vec<u8>,
}

impl VectorBlob {
    pub fn new(dims: usize) -> Self {
        Self {
            dims,
            ids: Vec::new(),
            index: HashMap::new(),
            buf: Vec::new(),
        }
    }

    pub fn from_bytes(dims: usize, ids: Vec<String>, data: Vec<u8>) -> Result<Self, String> {
        let expected = ids.len().saturating_mul(dims).saturating_mul(4);
        if data.len() != expected {
            return Err("vector file size does not match its id list".into());
        }
        let mut index = HashMap::with_capacity(ids.len());
        for (row, id) in ids.iter().enumerate() {
            if index.insert(id.clone(), row).is_some() {
                return Err(format!("duplicate id in vector file: {id}"));
            }
        }
        Ok(Self {
            dims,
            ids,
            index,
            buf: data,
        })
    }

    pub fn append(&mut self, id: &str, vec: &[f32]) -> Result<(), String> {
        if self.index.contains_key(id) {
            return Err(format!("vector already stored: {id}"));
        }
        if vec.len() != self.dims {
            return Err(format!(
                "vector of {} dimensions in a {}-dimensional store",
                vec.len(),
                self.dims
            ));
        }
        let row = self.ids.len();
        self.ids.push(id.to_string());
        self.index.insert(id.to_string(), row);
        for &x in vec {
            self.buf.extend_from_slice(&x.to_le_bytes());
        }
        Ok(())
    }

    pub fn sha256_prefix(&self) -> String {
        let mut h = Sha256::new();
        h.update(&self.buf);
        let digest = h.finalize();
        digest[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    }

    pub fn to_f32_rows(&self) -> Vec<f32> {
        self.buf
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| f32::from_le_bytes(*chunk))
            .collect()
    }
}

pub fn sidecar_files(state_path: &Path) -> Vec<PathBuf> {
    let Some(parent) = state_path.parent() else {
        return Vec::new();
    };
    let stem = state_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("state");
    let prefix = format!("{stem}.vectors-");
    let mut found = Vec::new();
    if let Ok(entries) = fs::read_dir(parent) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(name) = p.file_name().and_then(|s| s.to_str())
                && name.starts_with(&prefix)
                && name.ends_with(".f32")
            {
                found.push(p);
            }
        }
    }
    found.sort();
    found
}

// ---------------- CandidateF Hybrid Engine ---------------- //

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Packet {
    pub id: String,
    pub member_ids: Vec<String>,
    pub kind: String,
    pub date: String,
    pub source_ids: Vec<String>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetrieveResult {
    pub text: String,
    pub source_ids: Vec<String>,
    pub packets_events: Vec<Packet>,
    pub packets_facts: Vec<Packet>,
    pub diagnostics: Value,
}

#[derive(Debug, Clone)]
pub struct CandidateRetrieveOpts<'a> {
    pub query: &'a str,
    pub query_vector: Option<&'a [f32]>,
    pub budget_chars: usize,
    pub fact_packets_limit: usize,
    pub event_candidates_limit: usize,
    pub exclude_ids: &'a BTreeSet<String>,
    pub now_local: Option<&'a str>,
    pub user_name: &'a str,
    pub lang: &'a str,
    pub audience: &'a str,
}

#[derive(Debug, Clone)]
pub struct RuntimeRetrieveOpts<'a> {
    pub query: &'a str,
    pub exclude_ids: &'a BTreeSet<String>,
    pub now_local: Option<&'a str>,
    pub user_name: &'a str,
    pub lang: &'a str,
    pub audience: &'a str,
    pub speakers: &'a [String],
}

struct EventPacketCtx<'a> {
    query: &'a str,
    now_local: Option<&'a str>,
    user_name: &'a str,
    lang: &'a str,
    audience: &'a str,
    clock: bool,
}

#[derive(Debug, Clone)]
pub struct CandidateF {
    pub persona_name: String,
    pub events: Vec<MemoryEvent>,
    pub event_by_id: HashMap<String, MemoryEvent>,
    pub safe_events: Vec<MemoryEvent>,
    pub safe_event_ids: BTreeSet<String>,
    pub raw_facts: Vec<FactRecord>,
    pub facts: Vec<FactRecord>,
    pub fact_by_id: HashMap<String, FactRecord>,
    pub excluded_records: Vec<Value>,
    pub doc_vectors: HashMap<String, Vec<f32>>,
    pub query_vectors: HashMap<String, Vec<f32>>,
    pub loaded_layout: String,
    pub numpy_recall: bool,
    positions: HashMap<String, usize>,
    older: HashMap<String, BTreeSet<String>>,
    newer: HashMap<String, BTreeSet<String>>,
    ambiguous: HashMap<String, BTreeSet<String>>,
}

impl CandidateF {
    pub fn empty(persona_name: impl Into<String>) -> Self {
        Self::new(
            persona_name.into(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            HashMap::new(),
            "sidecar",
        )
    }

    pub fn new(
        persona_name: String,
        events: Vec<MemoryEvent>,
        facts_in: Vec<FactRecord>,
        doc_vectors: HashMap<String, Vec<f32>>,
        query_vectors: HashMap<String, Vec<f32>>,
        layout: &str,
    ) -> Self {
        let mut event_by_id = HashMap::with_capacity(events.len());
        let mut positions = HashMap::with_capacity(events.len());
        let mut safe_events = Vec::new();
        let mut safe_event_ids = BTreeSet::new();
        for (idx, ev) in events.iter().enumerate() {
            event_by_id.insert(ev.id.clone(), ev.clone());
            positions.insert(ev.id.clone(), idx);
            if !REJECTED_SOURCES.contains(&kind_norm(&ev.source_kind).as_str()) {
                safe_event_ids.insert(ev.id.clone());
                safe_events.push(ev.clone());
            }
        }

        let mut excluded_records = Vec::new();
        let mut facts = Vec::new();
        let mut seen_ids: BTreeSet<String> = event_by_id.keys().cloned().collect();
        for fact in &facts_in {
            if seen_ids.contains(&fact.id) {
                continue;
            }
            seen_ids.insert(fact.id.clone());
            if let Some(reason) = provenance_error(fact, &event_by_id, &safe_event_ids) {
                excluded_records.push(json!({"id": fact.id, "reason": reason}));
            } else {
                facts.push(fact.clone());
            }
        }
        let fact_by_id: HashMap<String, FactRecord> =
            facts.iter().map(|f| (f.id.clone(), f.clone())).collect();

        let mut store = Self {
            persona_name,
            events,
            event_by_id,
            safe_events,
            safe_event_ids,
            raw_facts: facts_in,
            facts,
            fact_by_id,
            excluded_records,
            doc_vectors,
            query_vectors,
            loaded_layout: layout.to_string(),
            numpy_recall: true,
            positions,
            older: HashMap::new(),
            newer: HashMap::new(),
            ambiguous: HashMap::new(),
        };
        store.build_corrections();
        store
    }

    fn event_of_fact(&self, fact: &FactRecord) -> Option<&MemoryEvent> {
        fact.source_ids
            .iter()
            .find_map(|id| self.event_by_id.get(id))
    }

    fn order_of_fact(&self, fact: &FactRecord) -> (i64, isize, i64) {
        let mut max_ts_ms: i64 = 0;
        let mut max_pos: isize = -1;
        for sid in &fact.source_ids {
            if let Some(ev) = self.event_by_id.get(sid) {
                max_ts_ms = max_ts_ms.max((epoch_from_iso(Some(&ev.time)) * 1000.0) as i64);
            }
            if let Some(&pos) = self.positions.get(sid) {
                max_pos = max_pos.max(pos as isize);
            }
        }
        let d_ms = (epoch_from_iso(Some(&fact.date)) * 1000.0) as i64;
        (max_ts_ms, max_pos, d_ms)
    }

    fn speaker_key(&self, fact: &FactRecord) -> String {
        let Some(ev) = self.event_of_fact(fact) else {
            return String::new();
        };
        match ev.origin.as_ref() {
            None => String::new(),
            Some(o) if o.speaker.owner && o.audience == OWNER => String::new(),
            Some(o) if !o.speaker.id.is_empty() => format!("acct:{}", o.speaker.id),
            Some(_) => format!("event:{}", ev.id),
        }
    }

    fn relation(&self, fact: &FactRecord) -> (String, String, String) {
        (
            fact.subject.trim().to_lowercase(),
            kind_norm(&fact.predicate),
            self.speaker_key(fact),
        )
    }

    fn link(&mut self, older: &FactRecord, newer: &FactRecord) {
        if older.id == newer.id || self.relation(older) != self.relation(newer) {
            return;
        }
        if self.order_of_fact(older) > self.order_of_fact(newer) {
            return;
        }
        self.older
            .entry(newer.id.clone())
            .or_default()
            .insert(older.id.clone());
        self.newer
            .entry(older.id.clone())
            .or_default()
            .insert(newer.id.clone());
    }

    fn build_corrections(&mut self) {
        let mut ordered = self.facts.clone();
        ordered.sort_by(|a, b| {
            self.order_of_fact(a)
                .cmp(&self.order_of_fact(b))
                .then_with(|| a.id.cmp(&b.id))
        });
        let mut prior: HashMap<(String, String, String), Vec<FactRecord>> = HashMap::new();
        for fact in ordered {
            for sup_id in &fact.supersedes {
                if let Some(old) = self.fact_by_id.get(sup_id).cloned() {
                    self.link(&old, &fact);
                }
            }
            let rel = self.relation(&fact);
            let self_subj = matches!(rel.0.as_str(), "user" | "assistant" | "amika");
            if fact.replaces_prior && self_subj {
                if let Some(prev) = prior.get(&rel).cloned() {
                    for old in prev {
                        if self.order_of_fact(&old) < self.order_of_fact(&fact) {
                            self.link(&old, &fact);
                        }
                    }
                }
            } else if fact.replaces_prior
                && self.older.get(&fact.id).is_none_or(BTreeSet::is_empty)
                && let Some(prev) = prior.get(&rel)
            {
                for old in prev {
                    if self.order_of_fact(old) < self.order_of_fact(&fact) {
                        self.ambiguous
                            .entry(fact.id.clone())
                            .or_default()
                            .insert(old.id.clone());
                        self.ambiguous
                            .entry(old.id.clone())
                            .or_default()
                            .insert(fact.id.clone());
                    }
                }
            }
            prior.entry(rel).or_default().push(fact);
        }
    }

    fn evidence_ids(&self, seed_id: &str) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut pending = vec![seed_id.to_string()];
        while let Some(cur) = pending.pop() {
            if !seen.insert(cur.clone()) {
                continue;
            }
            for map in [&self.older, &self.newer, &self.ambiguous] {
                if let Some(neighbors) = map.get(&cur) {
                    for n in neighbors {
                        if !seen.contains(n) {
                            pending.push(n.clone());
                        }
                    }
                }
            }
        }
        seen
    }

    pub fn embedding_items(&self) -> Vec<(String, String)> {
        let mut items = Vec::with_capacity(self.safe_events.len() + self.facts.len());
        for ev in &self.safe_events {
            items.push((ev.id.clone(), event_document(ev, &self.persona_name)));
        }
        for fact in &self.facts {
            items.push((fact.id.clone(), record_document(fact)));
        }
        items
    }

    pub fn ingest(
        &mut self,
        new_events: Vec<MemoryEvent>,
        new_facts: Vec<FactRecord>,
        new_doc_vectors: HashMap<String, Vec<f32>>,
        new_query_vectors: HashMap<String, Vec<f32>>,
    ) -> Result<(usize, usize), String> {
        let mut merged_events = self.events.clone();
        let mut added_ev = 0usize;
        for ev in new_events {
            if ev.id.is_empty() {
                return Err("event needs a nonempty id".into());
            }
            if let Some(existing) = self.event_by_id.get(&ev.id) {
                if existing != &ev {
                    return Err(format!("Conflicting event id: {}", ev.id));
                }
                continue;
            }
            merged_events.push(ev);
            added_ev += 1;
        }

        let mut merged_facts = self.raw_facts.clone();
        let existing_facts: HashMap<&str, &FactRecord> =
            self.raw_facts.iter().map(|f| (f.id.as_str(), f)).collect();
        let mut added_fact = 0usize;
        for fact in new_facts {
            if fact.id.is_empty() {
                return Err("fact needs a nonempty id".into());
            }
            if let Some(existing) = existing_facts.get(fact.id.as_str()) {
                if *existing != &fact {
                    return Err(format!("Conflicting fact id: {}", fact.id));
                }
                continue;
            }
            merged_facts.push(fact);
            added_fact += 1;
        }

        let mut docs = self.doc_vectors.clone();
        for (id, vec) in new_doc_vectors {
            if let Some(old) = docs.get(&id) {
                if !same_vector(old, &vec) {
                    return Err(format!("Conflicting vector for {id}"));
                }
                continue;
            }
            docs.insert(id, vec);
        }
        let mut queries = self.query_vectors.clone();
        for (q, vec) in new_query_vectors {
            queries.entry(q).or_insert(vec);
        }

        let mut next = Self::new(
            self.persona_name.clone(),
            merged_events,
            merged_facts,
            docs,
            queries,
            &self.loaded_layout,
        );
        next.numpy_recall = self.numpy_recall;
        *self = next;
        Ok((added_ev, added_fact))
    }

    pub fn without(&self, gone_events: &BTreeSet<String>) -> Self {
        let kept_events: Vec<MemoryEvent> = self
            .events
            .iter()
            .filter(|e| !gone_events.contains(&e.id))
            .cloned()
            .collect();
        let kept_facts: Vec<FactRecord> = self
            .raw_facts
            .iter()
            .filter(|f| !f.source_ids.iter().any(|sid| gone_events.contains(sid)))
            .cloned()
            .collect();
        let mut kept_ids: BTreeSet<String> = kept_events.iter().map(|e| e.id.clone()).collect();
        for f in &kept_facts {
            kept_ids.insert(f.id.clone());
        }
        let kept_docs: HashMap<String, Vec<f32>> = self
            .doc_vectors
            .iter()
            .filter(|(k, _)| kept_ids.contains(*k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut out = Self::new(
            self.persona_name.clone(),
            kept_events,
            kept_facts,
            kept_docs,
            HashMap::new(),
            &self.loaded_layout,
        );
        out.numpy_recall = self.numpy_recall;
        out
    }

    pub fn persist(&self, state_path: &Path, inline: bool) -> Result<(), String> {
        let mut sorted_doc_ids: Vec<String> = self.doc_vectors.keys().cloned().collect();
        sorted_doc_ids.sort();
        if inline || sorted_doc_ids.is_empty() {
            let mut docs_map = serde_json::Map::new();
            for id in &sorted_doc_ids {
                if let Some(vec) = self.doc_vectors.get(id) {
                    docs_map.insert(id.clone(), json!(vec));
                }
            }
            let payload = json!({
                "format_version": 1,
                "method_id": "F",
                "events": self.events,
                "records": {"facts": self.raw_facts, "episodes": []},
                "vectors": {"documents": docs_map, "queries": {}}
            });
            atomic_write_json(state_path, &payload)?;
            return Ok(());
        }

        let dims = self
            .doc_vectors
            .get(&sorted_doc_ids[0])
            .map(|v| v.len())
            .unwrap_or(DIMENSIONS);
        let mut blob = VectorBlob::new(dims);
        for id in &sorted_doc_ids {
            if let Some(vec) = self.doc_vectors.get(id) {
                blob.append(id, vec)?;
            }
        }
        let stem = state_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("state");
        let digest = blob.sha256_prefix();
        let sidecar_name = format!("{stem}.vectors-{digest}.f32");
        let sidecar_path = state_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(&sidecar_name);
        if !sidecar_path.is_file() {
            atomic_write_bytes(&sidecar_path, &blob.buf)?;
        }
        let payload = json!({
            "format_version": 1,
            "method_id": "F",
            "events": self.events,
            "records": {"facts": self.raw_facts, "episodes": []},
            "vector_file": {
                "file": sidecar_name,
                "dims": dims,
                "ids": blob.ids,
                "sha256": digest,
            }
        });
        atomic_write_json(state_path, &payload)?;
        for stale in sidecar_files(state_path) {
            if stale != sidecar_path {
                let _ = fs::remove_file(stale);
            }
        }
        Ok(())
    }

    pub fn reload(state_path: &Path, persona_name: &str) -> Result<Self, String> {
        let val: Value = read_json(state_path)?;
        let events: Vec<MemoryEvent> = val
            .get("events")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| format!("events decode: {e}"))?
            .unwrap_or_default();
        let facts: Vec<FactRecord> = val
            .get("records")
            .and_then(|r| r.get("facts"))
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| format!("facts decode: {e}"))?
            .unwrap_or_default();

        let (doc_vectors, layout) =
            if let Some(vf) = val.get("vector_file").and_then(Value::as_object) {
                let fname = vf
                    .get("file")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "vector_file missing file".to_string())?;
                let dims = vf
                    .get("dims")
                    .and_then(Value::as_u64)
                    .unwrap_or(DIMENSIONS as u64) as usize;
                let ids: Vec<String> = vf
                    .get("ids")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let sidecar_path = state_path
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join(fname);
                let bytes = fs::read(&sidecar_path)
                    .map_err(|e| format!("read vector sidecar {}: {e}", sidecar_path.display()))?;
                let blob = VectorBlob::from_bytes(dims, ids, bytes)?;
                let floats = blob.to_f32_rows();
                let mut docs = HashMap::with_capacity(blob.ids.len());
                for (idx, id) in blob.ids.into_iter().enumerate() {
                    let row = floats[idx * dims..(idx + 1) * dims].to_vec();
                    docs.insert(id, row);
                }
                (docs, "sidecar")
            } else {
                let mut docs = HashMap::new();
                if let Some(raw_docs) = val
                    .get("vectors")
                    .and_then(|v| v.get("documents").or_else(|| v.get("vectors")))
                    .and_then(Value::as_object)
                {
                    for (id, arr) in raw_docs {
                        if let Some(vec_vals) = arr.as_array() {
                            let row: Vec<f32> = vec_vals
                                .iter()
                                .filter_map(|v| v.as_f64().map(|f| f as f32))
                                .collect();
                            docs.insert(id.clone(), row);
                        }
                    }
                }
                (docs, "inline")
            };

        Ok(Self::new(
            persona_name.to_string(),
            events,
            facts,
            doc_vectors,
            HashMap::new(),
            layout,
        ))
    }

    pub fn render(
        packets_events: &[Packet],
        packets_facts: &[Packet],
        budget_chars: usize,
    ) -> Value {
        let (mut text, mut sources, mut selected, mut skipped) =
            pack_complete(packets_events, budget_chars / 2);
        let selected_set: BTreeSet<String> = selected.iter().cloned().collect();
        let novel_facts: Vec<Packet> = packets_facts
            .iter()
            .filter(|p| !p.member_ids.iter().all(|m| selected_set.contains(m)))
            .cloned()
            .collect();
        let fact_group_count = novel_facts.len();

        append_slice(
            &novel_facts,
            budget_chars,
            &mut text,
            &mut sources,
            &mut selected,
            &mut skipped,
        );
        let sel_after: BTreeSet<String> = selected.iter().cloned().collect();
        let rem_events: Vec<Packet> = packets_events
            .iter()
            .filter(|p| !sel_after.contains(&p.id))
            .cloned()
            .collect();
        append_slice(
            &rem_events,
            budget_chars,
            &mut text,
            &mut sources,
            &mut selected,
            &mut skipped,
        );

        let final_sel: BTreeSet<String> = selected.iter().cloned().collect();
        let mut dedup_skipped = Vec::new();
        for s in skipped {
            if !final_sel.contains(&s) && !dedup_skipped.contains(&s) {
                dedup_skipped.push(s);
            }
        }
        let returned_chars = text.chars().count();
        json!({
            "text": text,
            "source_ids": sources,
            "selected_record_ids": selected,
            "skipped_oversize_packet_ids": dedup_skipped,
            "fact_group_count": fact_group_count,
            "budget_chars": budget_chars,
            "returned_chars": returned_chars,
        })
    }

    pub fn retrieve(&self, opts: CandidateRetrieveOpts<'_>) -> RetrieveResult {
        let CandidateRetrieveOpts {
            query,
            query_vector,
            budget_chars,
            fact_packets_limit,
            event_candidates_limit,
            exclude_ids,
            now_local,
            user_name,
            lang,
            audience,
        } = opts;
        let lang_norm = if lang.to_lowercase().starts_with("en") {
            "en"
        } else {
            "zh"
        };
        let clock = audience == OWNER;

        let visible_facts: Vec<&FactRecord> = self
            .facts
            .iter()
            .filter(|f| {
                let ev = self.event_of_fact(f);
                origin::recallable(ev.and_then(|e| e.origin.as_ref()), audience)
            })
            .collect();
        let visible_events: Vec<&MemoryEvent> = self
            .safe_events
            .iter()
            .filter(|e| origin::recallable(e.origin.as_ref(), audience))
            .collect();

        let fact_docs: Vec<(&str, String)> = visible_facts
            .iter()
            .map(|f| {
                let mut entities = f.entities.clone();
                if !f.subject.trim().is_empty() {
                    entities.push(f.subject.trim().to_lowercase());
                }
                if !f.value.trim().is_empty() {
                    entities.push(f.value.trim().to_lowercase());
                }
                (f.id.as_str(), format!("{} {}", f.text, entities.join(" ")))
            })
            .collect();

        let event_docs: Vec<(&str, String)> = visible_events
            .iter()
            .map(|e| {
                let mut body = format!("User: {}", e.user.trim());
                if !e.assistant.trim().is_empty() {
                    body.push_str("\nAssistant: ");
                    body.push_str(e.assistant.trim());
                }
                (e.id.as_str(), body)
            })
            .collect();

        let (ranked_facts, sem_backend) = self.rank_items(&fact_docs, query, query_vector);
        let (ranked_events, _) = self.rank_items(&event_docs, query, query_vector);

        let mut packets_facts = Vec::new();
        let mut seen_fact_members = BTreeSet::new();
        if fact_packets_limit > 0 {
            for (fid, _) in ranked_facts {
                if seen_fact_members.contains(&fid) {
                    continue;
                }
                let group_ids = self.evidence_ids(&fid);
                let mut group: Vec<&FactRecord> = group_ids
                    .iter()
                    .filter_map(|id| self.fact_by_id.get(id))
                    .filter(|f| {
                        let ev = self.event_of_fact(f);
                        origin::recallable(ev.and_then(|e| e.origin.as_ref()), audience)
                    })
                    .collect();
                group.sort_by(|a, b| {
                    self.order_of_fact(a)
                        .cmp(&self.order_of_fact(b))
                        .then_with(|| a.id.cmp(&b.id))
                });
                let mut sources = Vec::new();
                let mut member_ids = Vec::new();
                let mut lines = Vec::new();
                for f in &group {
                    seen_fact_members.insert(f.id.clone());
                    member_ids.push(f.id.clone());
                    for s in &f.source_ids {
                        if !sources.contains(s) {
                            sources.push(s.clone());
                        }
                    }
                    lines.extend(self.format_fact_lines(f, now_local, user_name, lang_norm, clock));
                }
                let date = self
                    .fact_by_id
                    .get(&fid)
                    .map(|f| f.date.clone())
                    .unwrap_or_default();
                packets_facts.push(Packet {
                    id: fid,
                    member_ids,
                    kind: "quoted_fact_evidence".into(),
                    date,
                    source_ids: sources,
                    text: lines.join("\n"),
                });
                if packets_facts.len() >= fact_packets_limit {
                    break;
                }
            }
        }

        let mut excluded_in_window = Vec::new();
        let mut packets_events = Vec::new();
        for (eid, _) in ranked_events.into_iter().take(event_candidates_limit) {
            if exclude_ids.contains(&eid) {
                excluded_in_window.push(eid);
                continue;
            }
            if let Some(ev) = self.event_by_id.get(&eid) {
                packets_events.push(self.format_event_packet(
                    ev,
                    &EventPacketCtx {
                        query,
                        now_local,
                        user_name,
                        lang: lang_norm,
                        audience,
                        clock,
                    },
                ));
            }
        }

        let rendered = Self::render(&packets_events, &packets_facts, budget_chars);
        let source_ids: Vec<String> = rendered
            .get("source_ids")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let other_speakers = source_ids.iter().any(|sid| {
            self.event_by_id
                .get(sid)
                .is_some_and(|e| !origin::by_owner(e.origin.as_ref()))
        });

        let text = rendered
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let diag = json!({
            "method_id": "F",
            "method_name": "Source-backed facts plus hybrid original-event retrieval",
            "budget_chars": budget_chars,
            "returned_chars": text.chars().count(),
            "selected_record_ids": rendered["selected_record_ids"],
            "skipped_oversize_packet_ids": rendered["skipped_oversize_packet_ids"],
            "event_count": self.safe_events.len(),
            "excluded_event_count": self.events.len().saturating_sub(self.safe_events.len()),
            "facts_available": self.facts.len(),
            "excluded_records": self.excluded_records,
            "semantic_query_available": query_vector.is_some(),
            "retrieval_mode": if query_vector.is_some() { "BM25+vector_RRF" } else { "BM25" },
            "semantic_backend": if query_vector.is_some() { Value::String(sem_backend.into()) } else { Value::Null },
            "fact_group_count": packets_facts.len(),
            "original_event_candidates": packets_events.len(),
            "excluded_in_window_event_ids": excluded_in_window,
            "other_speakers": other_speakers,
        });

        RetrieveResult {
            text,
            source_ids,
            packets_events,
            packets_facts,
            diagnostics: diag,
        }
    }

    fn rank_items(
        &self,
        items: &[(&str, String)],
        query: &str,
        query_vec: Option<&[f32]>,
    ) -> (Vec<(String, f64)>, &'static str) {
        if items.is_empty() {
            return (Vec::new(), "python");
        }
        let mut counts: Vec<HashMap<String, usize>> = Vec::with_capacity(items.len());
        let mut df: HashMap<String, usize> = HashMap::new();
        let mut total_len: usize = 0;
        for (_, text) in items {
            let mut tf: HashMap<String, usize> = HashMap::new();
            for tok in tokenize(text) {
                *tf.entry(tok).or_insert(0) += 1;
            }
            for k in tf.keys() {
                *df.entry(k.clone()).or_insert(0) += 1;
            }
            total_len += tf.values().sum::<usize>();
            counts.push(tf);
        }
        let avg_len = ((total_len as f64) / (items.len() as f64)).max(1.0);
        let q_terms: BTreeSet<String> = tokenize(query).into_iter().collect();
        let mut lexical: HashMap<String, f64> = HashMap::new();
        for ((id, _), tf) in items.iter().zip(counts.iter()) {
            let doc_len: usize = tf.values().sum();
            let mut score = 0.0;
            for term in &q_terms {
                let Some(&c) = tf.get(term) else {
                    continue;
                };
                let doc_freq = df.get(term).copied().unwrap_or(0) as f64;
                let idf = (1.0 + ((items.len() as f64) - doc_freq + 0.5) / (doc_freq + 0.5)).ln();
                let num = (c as f64) * 2.2;
                let den = (c as f64) + 1.2 * (0.25 + 0.75 * (doc_len as f64) / avg_len);
                score += idf * num / den;
            }
            if score > 0.0 {
                lexical.insert((*id).to_string(), score);
            }
        }

        let Some(qv) = query_vec else {
            let mut out: Vec<(String, f64)> = lexical.into_iter().collect();
            out.sort_by(|a, b| {
                b.1.partial_cmp(&a.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.0.cmp(&b.0))
            });
            return (out, "python");
        };

        let mut semantic: HashMap<String, f64> = HashMap::new();
        let backend: &'static str;
        if self.numpy_recall && !qv.is_empty() {
            let dims = qv.len();
            let mut row_ids = Vec::new();
            let mut flat = Vec::new();
            for (id, _) in items {
                if let Some(dv) = self.doc_vectors.get(*id)
                    && dv.len() == dims
                {
                    row_ids.push((*id).to_string());
                    flat.extend_from_slice(dv);
                }
            }
            if !row_ids.is_empty()
                && let Ok(mat) = Array2::from_shape_vec((row_ids.len(), dims), flat)
            {
                let q_arr = Array1::from_vec(qv.to_vec());
                let scores = mat.dot(&q_arr);
                for (idx, id) in row_ids.into_iter().enumerate() {
                    let s = scores[idx] as f64;
                    if s > 0.0 {
                        semantic.insert(id, s);
                    }
                }
            }
            backend = "numpy";
        } else {
            backend = "python";
            for (id, _) in items {
                if let Some(dv) = self.doc_vectors.get(*id) {
                    let s = cosine_sim(dv, qv);
                    if s > 0.0 {
                        semantic.insert((*id).to_string(), s);
                    }
                }
            }
        }

        let mut fused: HashMap<String, f64> = HashMap::new();
        for scores in [&lexical, &semantic] {
            let mut sorted: Vec<(&String, &f64)> = scores.iter().collect();
            sorted.sort_by(|a, b| {
                b.1.partial_cmp(a.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.0.cmp(b.0))
            });
            for (rank, (id, _)) in sorted.into_iter().enumerate() {
                *fused.entry(id.clone()).or_insert(0.0) += 1.0 / (60.0 + ((rank + 1) as f64));
            }
        }
        let mut out: Vec<(String, f64)> = fused.into_iter().filter(|(_, s)| *s > 0.0).collect();
        out.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        (out, backend)
    }

    fn format_fact_lines(
        &self,
        fact: &FactRecord,
        now_local: Option<&str>,
        user_name: &str,
        lang: &str,
        clock: bool,
    ) -> Vec<String> {
        let zh = lang == "zh";
        let first_ev = fact
            .quotes
            .first()
            .and_then(|q| self.event_by_id.get(&q.source_id));
        let ts = first_ev
            .map(|e| e.time.as_str())
            .unwrap_or(fact.date.as_str());
        let when = when_phrase(
            ts,
            now_local.unwrap_or(""),
            lang,
            ts.chars().count() <= 10 || !clock,
        );
        let sep = if zh { "、" } else { ", " };
        let heard: Vec<String> = fact
            .quotes
            .iter()
            .filter(|q| q.speaker == "user")
            .map(|q| format!("\"{}\"", q.quote.trim()))
            .collect();
        let mine: Vec<String> = fact
            .quotes
            .iter()
            .filter(|q| q.speaker == "assistant")
            .map(|q| format!("\"{}\"", q.quote.trim()))
            .collect();

        let fact_ev = self.event_of_fact(fact);
        let fallback_name = contract_speaker_name("user", user_name, lang);
        let spk_name = match fact_ev {
            Some(ev) if ev.origin.is_some() => {
                origin::speaker_name(ev.origin.as_ref(), user_name, &self.persona_name)
            }
            _ => fallback_name,
        };
        let gist = if !fact.text.trim().is_empty() {
            fact.text.trim().to_string()
        } else {
            format!("{} | {} | {}", fact.subject, fact.predicate, fact.value)
        };

        let head = if !heard.is_empty() {
            let mut h = if zh {
                format!("{when}，{spk_name}说过：{}", heard.join(sep))
            } else {
                format!("{when}, {spk_name} said: {}", heard.join(sep))
            };
            if !mine.is_empty() {
                h.push_str(if zh { "；我说过：" } else { "; I said: " });
                h.push_str(&mine.join(sep));
            }
            Some(h)
        } else if !mine.is_empty() {
            Some(if zh {
                format!(
                    "{when}，我自己说过：{}（这是我说的，不代表他的事实）",
                    mine.join(sep)
                )
            } else {
                format!(
                    "{when}, I said myself: {} (my own words, not a fact about him)",
                    mine.join(sep)
                )
            })
        } else {
            None
        };

        let mut lines = match head {
            None => vec![if zh {
                format!("{when}，记下的要点：{gist}")
            } else {
                format!("{when}, noted: {gist}")
            }],
            Some(h) => vec![
                h,
                if zh {
                    format!("\u{3000}（要点：{gist}）")
                } else {
                    format!("  (gist: {gist})")
                },
            ],
        };
        if !heard.is_empty()
            && !origin::by_owner(fact_ev.and_then(|e| e.origin.as_ref()))
            && let Some(last) = lines.last_mut()
        {
            if zh {
                last.push_str(&format!(
                    "（这是{spk_name}说的，只代表{spk_name}自己这么说）"
                ));
            } else {
                last.push_str(&format!(" ({spk_name}'s own words, not a fact about him)"));
            }
        }
        let note = self.fact_state_note(fact, zh);
        if !note.is_empty()
            && let Some(last) = lines.last_mut()
        {
            last.push_str(note);
        }
        lines
    }

    fn fact_state_note(&self, fact: &FactRecord, zh: bool) -> &'static str {
        if self.newer.get(&fact.id).is_some_and(|s| !s.is_empty()) {
            return if zh {
                "（这条后来被更正了，现在的说法见下）"
            } else {
                " (later corrected; the current version follows)"
            };
        }
        if self.ambiguous.get(&fact.id).is_some_and(|s| !s.is_empty()) {
            return if zh {
                "（有一条可能是更正，还没确认）"
            } else {
                " (one of these may be a correction; not confirmed)"
            };
        }
        let status = kind_norm(&fact.status);
        if status != "active" {
            return match (status.as_str(), zh) {
                ("retracted", true) => "（这条后来被收回了，不算数）",
                ("retracted", false) => " (later taken back; it does not count)",
                ("uncertain", true) => "（这条当时就说得不确定）",
                ("uncertain", false) => " (uncertain even then)",
                ("superseded", true) => "（这条后来被更正了）",
                ("superseded", false) => " (later corrected)",
                (_, true) => "（这条已经不算数了）",
                (_, false) => " (no longer counts)",
            };
        }
        if fact.valid_to.is_some() {
            return if zh {
                "（当时的情况，现在可能已经变了）"
            } else {
                " (how it was then; it may have changed)"
            };
        }
        ""
    }

    fn format_event_packet(&self, ev: &MemoryEvent, ctx: &EventPacketCtx<'_>) -> Packet {
        let EventPacketCtx {
            query,
            now_local,
            user_name,
            lang,
            audience,
            clock,
        } = *ctx;
        let zh = lang == "zh";
        let marker = if zh { "[节选]" } else { "[excerpt]" };
        let when = when_phrase(
            &ev.time,
            now_local.unwrap_or(""),
            lang,
            ev.time.chars().count() <= 10 || !clock,
        );
        let fallback_name = contract_speaker_name("user", user_name, lang);
        let spk_name = if ev.origin.is_some() {
            origin::speaker_name(ev.origin.as_ref(), user_name, &self.persona_name)
        } else {
            fallback_name
        };
        let heard = ev.user.trim().trim_start_matches('&');
        let said = ev.assistant.trim();
        let mut lines = Vec::new();
        if !heard.is_empty() {
            let ex = excerpt_text(heard, query, 1000, marker);
            lines.push(if zh {
                format!("{when}，{spk_name}说：\"{ex}\"")
            } else {
                format!("{when}, {spk_name} said: \"{ex}\"")
            });
            if !said.is_empty() {
                let his = ev.origin.is_none()
                    || (origin::by_owner(ev.origin.as_ref())
                        && origin::audience_of_origin(ev.origin.as_ref()) == OWNER);
                let ex_said = excerpt_text(said, query, 1000, marker);
                let lead = if zh {
                    if his { "我回他：" } else { "我回：" }
                } else {
                    "I replied: "
                };
                lines.push(format!("{lead}\"{ex_said}\""));
            }
        } else if !said.is_empty() {
            let ex_said = excerpt_text(said, query, 1000, marker);
            lines.push(if zh {
                format!("{when}，我说：\"{ex_said}\"")
            } else {
                format!("{when}, I said: \"{ex_said}\"")
            });
        }

        let mut correction_ids = BTreeSet::new();
        for f in &self.facts {
            let has_corr = self.newer.get(&f.id).is_some_and(|s| !s.is_empty())
                || self.ambiguous.get(&f.id).is_some_and(|s| !s.is_empty());
            if has_corr && f.source_ids.iter().any(|s| s == &ev.id) {
                for cid in self.evidence_ids(&f.id) {
                    if let Some(cf) = self.fact_by_id.get(&cid) {
                        let cev = self.event_of_fact(cf);
                        if origin::recallable(cev.and_then(|e| e.origin.as_ref()), audience) {
                            correction_ids.insert(cid);
                        }
                    }
                }
            }
        }
        let mut corr_facts: Vec<&FactRecord> = correction_ids
            .iter()
            .filter_map(|id| self.fact_by_id.get(id))
            .collect();
        corr_facts.sort_by(|a, b| {
            self.order_of_fact(a)
                .cmp(&self.order_of_fact(b))
                .then_with(|| a.id.cmp(&b.id))
        });
        let mut sources = vec![ev.id.clone()];
        let mut member_ids = vec![ev.id.clone()];
        for cf in corr_facts {
            member_ids.push(cf.id.clone());
            for s in &cf.source_ids {
                if !sources.contains(s) {
                    sources.push(s.clone());
                }
            }
            lines.extend(self.format_fact_lines(cf, now_local, user_name, lang, clock));
        }
        Packet {
            id: ev.id.clone(),
            member_ids,
            kind: "original_event".into(),
            date: ev.time.clone(),
            source_ids: sources,
            text: lines.join("\n"),
        }
    }
}

fn provenance_error(
    fact: &FactRecord,
    event_by_id: &HashMap<String, MemoryEvent>,
    safe_event_ids: &BTreeSet<String>,
) -> Option<&'static str> {
    if fact.source_ids.is_empty()
        || fact
            .source_ids
            .iter()
            .any(|id| !safe_event_ids.contains(id))
    {
        return Some("missing, unknown, or excluded source evidence");
    }
    if REJECTED_SOURCES.contains(&kind_norm(&fact.source_kind).as_str()) {
        return Some("excluded source kind");
    }
    if REJECTED_FACT_TYPES.contains(&kind_norm(&fact.fact_type).as_str()) {
        return Some("speculation, persona, or operator cue is not an observed fact");
    }
    if fact.quotes.is_empty() {
        return Some("F requires literal speaker-attributed quotation evidence");
    }
    let mut speakers = BTreeSet::new();
    for q in &fact.quotes {
        if !fact.source_ids.contains(&q.source_id)
            || !matches!(q.speaker.as_str(), "user" | "assistant")
        {
            return Some("unknown or non-dialogue quote provenance");
        }
        let Some(src) = event_by_id.get(&q.source_id) else {
            return Some("unknown source event");
        };
        let hay = if q.speaker == "user" {
            src.user.trim()
        } else {
            src.assistant.trim()
        };
        if q.quote.trim().is_empty() || !hay.contains(q.quote.as_str()) {
            return Some("quote is not literal text from the attributed source speaker");
        }
        speakers.insert(q.speaker.as_str());
    }
    let ft = kind_norm(&fact.fact_type);
    if ft == "user_fact"
        && (!speakers.contains("user") || !matches!(fact.source_kind.as_str(), "user" | "mixed"))
    {
        return Some("an assistant assertion cannot establish a user fact");
    }
    if ft == "assistant_commitment" && !speakers.contains("assistant") {
        return Some("assistant commitment lacks assistant speech evidence");
    }
    if UNUSABLE_STATUSES.contains(&kind_norm(&fact.status).as_str()) {
        return Some("invalid or deleted fact");
    }
    if fact.subject.trim().is_empty()
        || fact.predicate.trim().is_empty()
        || fact.value.trim().is_empty()
    {
        return Some("missing structured fact field");
    }
    let _ = INACTIVE_STATUSES;
    None
}

fn append_slice(
    cands: &[Packet],
    budget_chars: usize,
    text: &mut String,
    sources: &mut Vec<String>,
    selected: &mut Vec<String>,
    skipped: &mut Vec<String>,
) {
    let cur_chars = text.chars().count();
    let sep = if cur_chars > 0 { 2 } else { 0 };
    let available = budget_chars.saturating_sub(cur_chars + sep);
    let (extra, new_src, new_sel, new_skip) = pack_complete(cands, available);
    if !extra.is_empty() {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&extra);
    }
    for s in new_src {
        if !sources.contains(&s) {
            sources.push(s);
        }
    }
    for s in new_sel {
        if !selected.contains(&s) {
            selected.push(s);
        }
    }
    skipped.extend(new_skip);
}

fn pack_complete(
    packets: &[Packet],
    budget_chars: usize,
) -> (String, Vec<String>, Vec<String>, Vec<String>) {
    let mut chunks = String::new();
    let mut sources = Vec::new();
    let mut selected = Vec::new();
    let mut skipped = Vec::new();
    let mut remaining = budget_chars;
    for p in packets {
        let sep_len = if chunks.is_empty() { 0 } else { 2 };
        let plen = sep_len + p.text.chars().count();
        if plen > remaining {
            skipped.push(p.id.clone());
            continue;
        }
        if !chunks.is_empty() {
            chunks.push_str("\n\n");
        }
        chunks.push_str(&p.text);
        remaining -= plen;
        for s in &p.source_ids {
            if !sources.contains(s) {
                sources.push(s.clone());
            }
        }
        for m in &p.member_ids {
            if !selected.contains(m) {
                selected.push(m.clone());
            }
        }
    }
    (chunks, sources, selected, skipped)
}

pub fn event_document(ev: &MemoryEvent, persona_name: &str) -> String {
    let mut pieces = vec![format!("Date: {}", ev.time)];
    if !ev.user.is_empty() {
        pieces.push(format!("User: {}", ev.user));
    }
    if !ev.assistant.is_empty() {
        pieces.push(format!("{persona_name}: {}", ev.assistant));
    }
    if !ev.cue.is_empty() {
        pieces.push(format!("Operator cue (not user speech): {}", ev.cue));
    }
    pieces.join("\n")
}

pub fn record_document(rec: &FactRecord) -> String {
    format!(
        "Date: {}\nSource speakers: {}\n{}\nEntities: {}",
        rec.date,
        rec.source_kind,
        rec.text,
        rec.entities.join(", ")
    )
}

fn cosine_sim(a: &[f32], b: &[f32]) -> f64 {
    let mut dot = 0.0_f64;
    let mut na = 0.0_f64;
    let mut nb = 0.0_f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xf = x as f64;
        let yf = y as f64;
        dot += xf * yf;
        na += xf * xf;
        nb += yf * yf;
    }
    let den = (na * nb).sqrt();
    if den > 0.0 { dot / den } else { 0.0 }
}

fn same_vector(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(&x, &y)| ((x as f64) - (y as f64)).abs() <= VECTOR_TOLERANCE)
}

fn excerpt_text(text: &str, query: &str, limit: usize, marker: &str) -> String {
    let trimmed = text.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= limit {
        return trimmed.to_string();
    }
    let q_terms: BTreeSet<String> = tokenize(query).into_iter().collect();
    let mut starts = vec![0usize];
    for (idx, &ch) in chars.iter().enumerate() {
        if matches!(ch, '\n' | '。' | '！' | '？' | '.' | '!' | '?') && idx + 1 < chars.len() {
            starts.push(idx + 1);
        }
    }
    let mut best_start = 0usize;
    let mut best_score = 0usize;
    for &st in &starts {
        let end = (st + limit).min(chars.len());
        let frag: String = chars[st..end].iter().collect();
        let score = tokenize(&frag)
            .into_iter()
            .filter(|t| q_terms.contains(t))
            .collect::<BTreeSet<_>>()
            .len();
        if score > best_score {
            best_score = score;
            best_start = st;
        }
    }
    let best_end = (best_start + limit).min(chars.len());
    let body: String = chars[best_start..best_end].iter().collect();
    format!(
        "{}{}{}",
        if best_start > 0 { marker } else { "" },
        body,
        if best_end < chars.len() { marker } else { "" }
    )
}

// ---------------- Durable MemoryRuntime ---------------- //

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoRetryPolicy {
    pub enabled: bool,
    pub max_attempts: usize,
    pub backoff_s: Vec<f64>,
}

impl Default for AutoRetryPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            max_attempts: 4,
            backoff_s: vec![60.0, 300.0, 900.0, 3600.0],
        }
    }
}

pub fn parse_auto_retry_policy(val: Option<&Value>) -> AutoRetryPolicy {
    let base = AutoRetryPolicy {
        enabled: true,
        max_attempts: 4,
        backoff_s: vec![60.0, 300.0, 900.0, 3600.0],
    };
    match val {
        None | Some(Value::Bool(false)) => AutoRetryPolicy {
            enabled: false,
            ..base
        },
        Some(Value::Bool(true)) => base,
        Some(Value::Object(map)) => {
            let enabled = map.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let max_attempts = map
                .get("max_attempts")
                .and_then(Value::as_u64)
                .map(|n| n.min(10) as usize)
                .unwrap_or(4);
            let backoff_s = map
                .get("backoff_s")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_f64)
                        .filter(|v| v.is_finite() && (1.0..=86400.0).contains(v))
                        .collect::<Vec<_>>()
                })
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| base.backoff_s.clone());
            AutoRetryPolicy {
                enabled: enabled && max_attempts > 0,
                max_attempts,
                backoff_s,
            }
        }
        _ => AutoRetryPolicy::default(),
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JobTotals {
    #[serde(default)]
    pub complete: usize,
    #[serde(default)]
    pub quarantined_facts: usize,
    #[serde(default)]
    pub attempts: usize,
    #[serde(default)]
    pub recovered: usize,
    #[serde(default)]
    pub exhausted: usize,
}

pub type ExtractCallback = Arc<
    dyn Fn(&[MemoryEvent], &str) -> Result<(Vec<FactRecord>, Vec<Value>), String> + Send + Sync,
>;
pub type EmbedCallback =
    Arc<dyn Fn(&[String], &str) -> Result<Vec<Vec<f32>>, String> + Send + Sync>;

pub struct MemoryRuntime {
    pub folder: PathBuf,
    pub jobs_dir: PathBuf,
    pub done_dir: PathBuf,
    pub totals_path: PathBuf,
    pub queries_dir: PathBuf,
    pub state_path: PathBuf,
    pub reset_path: PathBuf,
    pub marker_path: PathBuf,
    pub quarantine_dir: PathBuf,
    pub budget_chars: usize,
    pub fact_packets: usize,
    pub event_candidates: usize,
    pub max_jobs_per_flush: usize,
    pub embedding_model: String,
    pub auto_retry: AutoRetryPolicy,
    pub persist_delay_s: f64,
    pub startup_notes: Vec<String>,
    pub model: RwLock<CandidateF>,
    pub state_lock: Mutex<()>,
    pub worker_lock: Mutex<()>,
    pub query_lock: Mutex<()>,
    pub closed: AtomicBool,
    pub reset_pending: AtomicBool,
    pub active_retrievals: AtomicUsize,
    pub wipes: AtomicU64,
    pub last_degraded: AtomicBool,
    pub last_error: Mutex<Option<String>>,
    pub ingested_jobs: Mutex<Vec<(PathBuf, Value)>>,
    pub dirty_since: Mutex<Option<f64>>,
    pub totals: Mutex<JobTotals>,
    pub query_blocked: Mutex<BTreeSet<String>>,
    pub retry_due: Mutex<BTreeMap<String, f64>>,
    pub forgotten_events: Mutex<BTreeSet<String>>,
    pub auto_retry_dispatched: AtomicUsize,
    pub extract_fn: RwLock<Option<ExtractCallback>>,
    pub embed_fn: RwLock<Option<EmbedCallback>>,
    pub persist_gate: RwLock<Option<Arc<dyn Fn() -> bool + Send + Sync>>>,
    pub retry_gate: RwLock<Option<Arc<dyn Fn() -> bool + Send + Sync>>>,
    pub on_auto_retry: RwLock<Option<Arc<dyn Fn() + Send + Sync>>>,
}

#[derive(Debug, Clone)]
pub struct MemoryConfig {
    pub folder: PathBuf,
    pub seed_path: Option<PathBuf>,
    pub persona_name: String,
    pub budget_chars: usize,
    pub fact_packets: usize,
    pub event_candidates: usize,
    pub max_jobs_per_flush: usize,
    pub embedding_model: String,
    pub auto_retry: AutoRetryPolicy,
    pub persist_delay_s: f64,
    pub numpy_recall: bool,
}

impl MemoryRuntime {
    pub fn open(cfg: MemoryConfig) -> Result<Arc<Self>, String> {
        fs::create_dir_all(&cfg.folder).map_err(|e| format!("create memory dir failed: {e}"))?;
        let jobs_dir = cfg.folder.join("jobs");
        let done_dir = jobs_dir.join("completed");
        let totals_path = done_dir.join("totals.json");
        let queries_dir = cfg.folder.join("query_cache");
        let state_path = cfg.folder.join("state.json");
        let reset_path = cfg.folder.join("reset.json");
        let marker_path = cfg.folder.join("embedding.json");
        let quarantine_dir = cfg.folder.join("quarantine");
        fs::create_dir_all(&jobs_dir).map_err(|e| format!("mkdir jobs: {e}"))?;
        fs::create_dir_all(&done_dir).map_err(|e| format!("mkdir completed: {e}"))?;
        fs::create_dir_all(&queries_dir).map_err(|e| format!("mkdir queries: {e}"))?;
        fs::create_dir_all(&quarantine_dir).map_err(|e| format!("mkdir quarantine: {e}"))?;

        let mut startup_notes = Vec::new();
        let mut model = if state_path.is_file() {
            let m = CandidateF::reload(&state_path, &cfg.persona_name)?;
            if m.loaded_layout == "inline" && !m.doc_vectors.is_empty() {
                let ts = chrono::Local::now().format("%Y%m%d-%H%M%S");
                let backup = cfg.folder.join(format!("state.json.bak_inline_{ts}"));
                if !backup.exists()
                    && let Ok(bytes) = fs::read(&state_path)
                {
                    let _ = fs::write(&backup, bytes);
                }
                m.persist(&state_path, false)?;
                startup_notes.push(format!(
                    "snapshot converted to JSON + vector sidecar (original backed up at {})",
                    backup.display()
                ));
            }
            m
        } else if cfg.seed_path.as_ref().is_some_and(|p| p.is_file()) {
            let seed = cfg.seed_path.as_ref().unwrap_or(&state_path);
            let m = CandidateF::reload(seed, &cfg.persona_name)?;
            m.persist(&state_path, false)?;
            m
        } else {
            let m = CandidateF::empty(&cfg.persona_name);
            m.persist(&state_path, false)?;
            m
        };
        model.numpy_recall = cfg.numpy_recall;

        // Check / create embedding marker if profile has no doc vectors yet
        if marker_path.is_file() {
            if let Ok(marker) = read_json::<Value>(&marker_path)
                && let Some(recorded) = marker.get("model").and_then(Value::as_str)
                && recorded != cfg.embedding_model
            {
                return Err(format!(
                    "Memory profile uses embedding model {recorded:?}, configured is {:?}; run migrate-embeddings first",
                    cfg.embedding_model
                ));
            }
        } else if model.doc_vectors.is_empty() {
            let marker = json!({
                "model": cfg.embedding_model,
                "dimensions": DIMENSIONS,
                "created_at": now_iso_utc(),
                "source": "openamika-brain"
            });
            let _ = atomic_write_json(&marker_path, &marker);
        }

        let totals: JobTotals = if totals_path.is_file() {
            read_json(&totals_path).unwrap_or_default()
        } else {
            JobTotals::default()
        };

        let rt = Arc::new(Self {
            folder: cfg.folder,
            jobs_dir,
            done_dir,
            totals_path,
            queries_dir,
            state_path,
            reset_path,
            marker_path,
            quarantine_dir,
            budget_chars: cfg.budget_chars,
            fact_packets: cfg.fact_packets,
            event_candidates: cfg.event_candidates,
            max_jobs_per_flush: cfg.max_jobs_per_flush.max(1),
            embedding_model: cfg.embedding_model,
            auto_retry: cfg.auto_retry,
            persist_delay_s: cfg.persist_delay_s.max(0.0),
            startup_notes,
            model: RwLock::new(model),
            state_lock: Mutex::new(()),
            worker_lock: Mutex::new(()),
            query_lock: Mutex::new(()),
            closed: AtomicBool::new(false),
            reset_pending: AtomicBool::new(false),
            active_retrievals: AtomicUsize::new(0),
            wipes: AtomicU64::new(0),
            last_degraded: AtomicBool::new(false),
            last_error: Mutex::new(None),
            ingested_jobs: Mutex::new(Vec::new()),
            dirty_since: Mutex::new(None),
            totals: Mutex::new(totals),
            query_blocked: Mutex::new(BTreeSet::new()),
            retry_due: Mutex::new(BTreeMap::new()),
            forgotten_events: Mutex::new(BTreeSet::new()),
            auto_retry_dispatched: AtomicUsize::new(0),
            extract_fn: RwLock::new(None),
            embed_fn: RwLock::new(None),
            persist_gate: RwLock::new(None),
            retry_gate: RwLock::new(None),
            on_auto_retry: RwLock::new(None),
        });
        rt.recover_jobs_on_boot()?;
        Ok(rt)
    }

    pub fn set_callbacks(
        &self,
        extract_fn: Option<ExtractCallback>,
        embed_fn: Option<EmbedCallback>,
    ) {
        if let Ok(mut g) = self.extract_fn.write() {
            *g = extract_fn;
        }
        if let Ok(mut g) = self.embed_fn.write() {
            *g = embed_fn;
        }
    }

    pub fn set_persona(&self, persona_name: &str) {
        if let Ok(mut m) = self.model.write() {
            m.persona_name = persona_name.to_string();
        }
    }

    pub fn set_gates(
        &self,
        persist_gate: Arc<dyn Fn() -> bool + Send + Sync>,
        retry_gate: Arc<dyn Fn() -> bool + Send + Sync>,
        on_auto_retry: Arc<dyn Fn() + Send + Sync>,
    ) {
        if let Ok(mut g) = self.persist_gate.write() {
            *g = Some(persist_gate);
        }
        if let Ok(mut g) = self.retry_gate.write() {
            *g = Some(retry_gate);
        }
        if let Ok(mut g) = self.on_auto_retry.write() {
            *g = Some(on_auto_retry);
        }
    }

    fn recover_jobs_on_boot(&self) -> Result<(), String> {
        let mut changed = false;
        let mut archived = 0usize;
        for entry in fs::read_dir(&self.jobs_dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Ok(mut job) = read_json::<Value>(&path) else {
                continue;
            };
            let st = job.get("state").and_then(Value::as_str).unwrap_or("");
            if matches!(st, "extracting" | "embedding") {
                if !self.schedule_retry_in_job(&path, &mut job, RESTART_ERROR)
                    && let Some(obj) = job.as_object_mut()
                {
                    obj.insert("state".into(), json!("blocked"));
                    obj.insert("error".into(), json!(RESTART_ERROR));
                    obj.insert("blocked_at".into(), json!(now_iso_utc()));
                }
                let _ = atomic_write_json(&path, &job);
            } else if st == "retry_wait" {
                let fname = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                let due = job
                    .get("auto_retry")
                    .and_then(|a| a.get("next_due_at"))
                    .and_then(Value::as_str);
                if self.auto_retry.enabled {
                    if let Ok(mut rd) = self.retry_due.lock() {
                        rd.insert(fname, epoch_from_iso(due));
                    }
                } else if let Some(obj) = job.as_object_mut() {
                    obj.insert("state".into(), json!("blocked"));
                    obj.insert("blocked_at".into(), json!(now_iso_utc()));
                    let _ = atomic_write_json(&path, &job);
                }
            }
            if let Some(ev_val) = job.get("event")
                && let Ok(ev) = serde_json::from_value::<MemoryEvent>(ev_val.clone())
                && let Ok(mut m) = self.model.write()
                && !m.event_by_id.contains_key(&ev.id)
                && m.ingest(vec![ev], Vec::new(), HashMap::new(), HashMap::new())
                    .is_ok()
            {
                changed = true;
            }
            if job.get("state").and_then(Value::as_str) == Some("complete") {
                let _ = self.archive_completed_job(&path, &job);
                archived += 1;
            }
        }
        if changed && let Ok(m) = self.model.read() {
            m.persist(&self.state_path, false)?;
        }
        let _ = archived;
        Ok(())
    }

    pub fn archive(&self, event: MemoryEvent, epoch: Option<u64>) -> Result<bool, String> {
        let _guard = self
            .state_lock
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        if self.closed.load(Ordering::SeqCst) || self.reset_pending.load(Ordering::SeqCst) {
            return Err("MemoryRuntime is closed or reset pending".into());
        }
        if let Some(ep) = epoch
            && ep != self.wipes.load(Ordering::SeqCst)
        {
            return Ok(false);
        }
        if self
            .forgotten_events
            .lock()
            .map(|g| g.contains(&event.id))
            .unwrap_or(false)
        {
            return Ok(false);
        }
        let mut m = self
            .model
            .write()
            .map_err(|_| "model lock poisoned".to_string())?;
        if m.event_by_id.contains_key(&event.id) {
            return Ok(false);
        }
        let ev_id = event.id.clone();
        m.ingest(
            vec![event.clone()],
            Vec::new(),
            HashMap::new(),
            HashMap::new(),
        )?;
        m.persist(&self.state_path, false)?;
        drop(m);

        let safe = ev_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .take(80)
            .collect::<String>();
        let job_path = self.jobs_dir.join(format!("job_{safe}.json"));
        let job = json!({
            "id": ev_id,
            "state": "queued",
            "created_at": now_iso_utc(),
            "event": event,
            "facts": [],
            "quarantined": [],
        });
        atomic_write_json(&job_path, &job)?;
        Ok(true)
    }

    pub fn recover_orphans(&self) -> usize {
        let Ok(_worker) = self.worker_lock.try_lock() else {
            return 0;
        };
        let Ok(_state) = self.state_lock.lock() else {
            return 0;
        };
        if self.closed.load(Ordering::SeqCst) || self.reset_pending.load(Ordering::SeqCst) {
            return 0;
        }
        let mut count = 0usize;
        for entry in fs::read_dir(&self.jobs_dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Ok(mut job) = read_json::<Value>(&path) else {
                continue;
            };
            let st = job.get("state").and_then(Value::as_str).unwrap_or("");
            if !matches!(st, "extracting" | "embedding") {
                continue;
            }
            if !self.schedule_retry_in_job(&path, &mut job, RESTART_ERROR)
                && let Some(obj) = job.as_object_mut()
            {
                obj.insert("state".into(), json!("blocked"));
                obj.insert("error".into(), json!(RESTART_ERROR));
                obj.insert("blocked_at".into(), json!(now_iso_utc()));
            }
            if atomic_write_json(&path, &job).is_ok() {
                count += 1;
            }
        }
        count
    }

    pub fn requeue_blocked(&self, force: bool, max_jobs: Option<usize>) -> Value {
        let mut requeued = Vec::new();
        let mut skipped = Vec::new();
        let Ok(_state) = self.state_lock.lock() else {
            return json!({"count": 0, "requeued": [], "skipped": []});
        };
        let mut paths: Vec<PathBuf> = fs::read_dir(&self.jobs_dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("json"))
            .collect();
        paths.sort();

        for path in paths {
            if max_jobs.is_some_and(|m| requeued.len() >= m) {
                break;
            }
            let Ok(mut job) = read_json::<Value>(&path) else {
                continue;
            };
            if job.get("state").and_then(Value::as_str) != Some("blocked") {
                continue;
            }
            let err = job
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let rejected_4xx = err.starts_with("HTTPError: 4");
            if !force && !rejected_4xx {
                let eid = job["event"]["id"].as_str().unwrap_or("").to_string();
                skipped.push(json!({"event_id": eid, "error": err}));
                continue;
            }
            let next_st = resume_state_for_job(&job);
            let mut hist = job
                .get("requeue_history")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            hist.push(json!({
                "error": err,
                "blocked_at": job.get("blocked_at"),
                "requeued_at": now_iso_utc(),
                "resumed_state": next_st,
                "forced": force,
            }));
            if let Some(obj) = job.as_object_mut() {
                obj.insert("state".into(), json!(next_st));
                obj.insert("error".into(), Value::Null);
                obj.remove("blocked_at");
                obj.insert("requeue_history".into(), Value::Array(hist));
            }
            let _ = atomic_write_json(&path, &job);
            requeued.push(json!({
                "event_id": job["event"]["id"],
                "resumed_state": next_st,
            }));
        }
        json!({"count": requeued.len(), "requeued": requeued, "skipped": skipped})
    }

    pub fn flush_pending(&self, max_jobs: Option<usize>) -> Value {
        let limit = max_jobs.unwrap_or(self.max_jobs_per_flush);
        let Ok(_worker) = self.worker_lock.try_lock() else {
            return json!({"busy": true, "attempted": 0, "completed": 0});
        };
        if self.closed.load(Ordering::SeqCst) || self.reset_pending.load(Ordering::SeqCst) {
            return json!({"closed": true, "attempted": 0, "completed": 0});
        }
        let retry_allowed = self.auto_retry.enabled
            && self
                .retry_gate
                .read()
                .ok()
                .and_then(|g| g.as_ref().map(|f| f()))
                .unwrap_or(true);

        let mut job_files: Vec<(PathBuf, Value)> = Vec::new();
        for entry in fs::read_dir(&self.jobs_dir).into_iter().flatten().flatten() {
            let p = entry.path();
            if p.is_file()
                && p.extension().and_then(|s| s.to_str()) == Some("json")
                && let Ok(j) = read_json::<Value>(&p)
            {
                job_files.push((p, j));
            }
        }
        job_files.sort_by(|a, b| {
            let ca = a.1["created_at"].as_str().unwrap_or("");
            let cb = b.1["created_at"].as_str().unwrap_or("");
            ca.cmp(cb).then_with(|| a.0.cmp(&b.0))
        });

        let retried = self.start_due_retries(&mut job_files, limit, retry_allowed);
        let ingested_names: BTreeSet<String> = self
            .ingested_jobs
            .lock()
            .map(|v| {
                v.iter()
                    .filter_map(|(p, _)| p.file_name().and_then(|s| s.to_str()).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let epoch = self.wipes.load(Ordering::SeqCst);
        let mut attempted = 0usize;
        let mut completed = 0usize;
        for (path, job) in &job_files {
            if attempted >= limit || epoch != self.wipes.load(Ordering::SeqCst) {
                break;
            }
            let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let st = job.get("state").and_then(Value::as_str).unwrap_or("");
            if ingested_names.contains(fname)
                || !matches!(
                    st,
                    "queued"
                        | "extraction_received"
                        | "facts_ready"
                        | "embedding_received"
                        | "vectors_ready"
                )
            {
                continue;
            }
            attempted += 1;
            if self.process_job(path, epoch) {
                completed += 1;
            }
        }
        let settled = self.settle(false);
        json!({
            "busy": false,
            "attempted": attempted,
            "completed": completed,
            "retried": retried,
            "settled": settled,
        })
    }

    fn start_due_retries(
        &self,
        jobs: &mut [(PathBuf, Value)],
        limit: usize,
        allowed: bool,
    ) -> usize {
        let now = now_epoch_f64();
        let mut due_map = BTreeMap::new();
        let mut started = 0usize;
        for (path, job) in jobs.iter_mut() {
            if job.get("state").and_then(Value::as_str) != Some("retry_wait") {
                continue;
            }
            let fname = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let due_iso = job
                .get("auto_retry")
                .and_then(|a| a.get("next_due_at"))
                .and_then(Value::as_str);
            let due = epoch_from_iso(due_iso);
            if !allowed || due > now || started >= limit {
                due_map.insert(fname, due);
                continue;
            }
            let next_st = resume_state_for_job(job);
            if let Some(obj) = job.as_object_mut() {
                obj.insert("state".into(), json!(next_st));
                obj.insert("error".into(), Value::Null);
                if let Some(ar) = obj.get_mut("auto_retry").and_then(Value::as_object_mut) {
                    ar.insert("active".into(), json!(true));
                    ar.remove("next_due_at");
                }
            }
            let _ = atomic_write_json(path, job);
            started += 1;
            self.auto_retry_dispatched.fetch_add(1, Ordering::SeqCst);
        }
        if let Ok(mut guard) = self.retry_due.lock() {
            *guard = due_map;
        }
        started
    }

    fn schedule_retry_in_job(&self, _path: &Path, job: &mut Value, err: &str) -> bool {
        if !self.auto_retry.enabled {
            return false;
        }
        let used = job
            .get("auto_retry")
            .and_then(|a| a.get("used"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        if used >= self.auto_retry.max_attempts {
            return false;
        }
        let delay = self
            .auto_retry
            .backoff_s
            .get(used)
            .copied()
            .or_else(|| self.auto_retry.backoff_s.last().copied())
            .unwrap_or(60.0);
        let due_ts = SystemTime::now() + std::time::Duration::from_secs_f64(delay);
        let due_dt: DateTime<Utc> = due_ts.into();
        let due_str = due_dt.to_rfc3339();
        if let Some(obj) = job.as_object_mut() {
            obj.insert("state".into(), json!("retry_wait"));
            obj.insert("error".into(), json!(err));
            obj.insert(
                "auto_retry".into(),
                json!({
                    "active": true,
                    "used": used + 1,
                    "next_due_at": due_str,
                }),
            );
        }
        if let Some(f) = self.on_auto_retry.read().ok().and_then(|g| g.clone()) {
            f();
        }
        true
    }

    fn process_job(&self, path: &Path, epoch: u64) -> bool {
        let Ok(mut job) = read_json::<Value>(path) else {
            return false;
        };
        let job_ev_id = job["event"]["id"].as_str().unwrap_or("").to_string();
        let is_fenced = || {
            self.wipes.load(Ordering::SeqCst) != epoch
                || self.reset_pending.load(Ordering::SeqCst)
                || self
                    .forgotten_events
                    .lock()
                    .map(|g| g.contains(&job_ev_id))
                    .unwrap_or(false)
        };
        if is_fenced() {
            return false;
        }

        let Some(ev) = serde_json::from_value::<MemoryEvent>(job["event"].clone()).ok() else {
            return false;
        };
        let extract_opt = self.extract_fn.read().ok().and_then(|g| g.clone());
        let embed_opt = self.embed_fn.read().ok().and_then(|g| g.clone());
        let (Some(extract_cb), Some(embed_cb)) = (extract_opt, embed_opt) else {
            return false;
        };

        let mut st = job
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if st == "queued" {
            if let Some(obj) = job.as_object_mut() {
                obj.insert("state".into(), json!("extracting"));
            }
            let _ = atomic_write_json(path, &job);
            match extract_cb(std::slice::from_ref(&ev), &ev.id) {
                Ok((facts, rejected)) => {
                    if is_fenced() {
                        return false;
                    }
                    if let Some(obj) = job.as_object_mut() {
                        obj.insert("state".into(), json!("facts_ready"));
                        obj.insert("facts".into(), json!(facts));
                        obj.insert("quarantined".into(), json!(rejected));
                    }
                    let _ = atomic_write_json(path, &job);
                    st = "facts_ready".into();
                }
                Err(err) => {
                    self.block_or_retry_job(path, &mut job, &err);
                    return false;
                }
            }
        }

        if st == "facts_ready" || st == "extraction_received" {
            let facts: Vec<FactRecord> =
                serde_json::from_value(job["facts"].clone()).unwrap_or_default();
            let persona = self
                .model
                .read()
                .map(|m| m.persona_name.clone())
                .unwrap_or_else(|_| "Amika".into());
            let mut items = vec![(ev.id.clone(), event_document(&ev, &persona))];
            for f in &facts {
                items.push((f.id.clone(), record_document(f)));
            }
            let ids: Vec<String> = items.iter().map(|(id, _)| id.clone()).collect();
            let texts: Vec<String> = items.into_iter().map(|(_, t)| t).collect();
            if let Some(obj) = job.as_object_mut() {
                obj.insert("state".into(), json!("embedding"));
                obj.insert("embedding_ids".into(), json!(ids));
            }
            let _ = atomic_write_json(path, &job);
            match embed_cb(&texts, "document") {
                Ok(raw_vecs) => {
                    if is_fenced() {
                        return false;
                    }
                    if raw_vecs.len() != ids.len() {
                        self.block_or_retry_job(path, &mut job, "Embedding result count mismatch");
                        return false;
                    }
                    let mut vec_map = serde_json::Map::new();
                    for (id, v) in ids.into_iter().zip(raw_vecs) {
                        let norm = norm_vec(&v);
                        vec_map.insert(id, json!(norm));
                    }
                    if let Some(obj) = job.as_object_mut() {
                        obj.insert("vectors".into(), Value::Object(vec_map));
                        obj.insert("state".into(), json!("vectors_ready"));
                    }
                    let _ = atomic_write_json(path, &job);
                    st = "vectors_ready".into();
                }
                Err(err) => {
                    self.block_or_retry_job(path, &mut job, &err);
                    return false;
                }
            }
        }

        if st == "vectors_ready" || st == "embedding_received" {
            let facts: Vec<FactRecord> =
                serde_json::from_value(job["facts"].clone()).unwrap_or_default();
            let mut docs = HashMap::new();
            if let Some(vmap) = job.get("vectors").and_then(Value::as_object) {
                for (id, v) in vmap {
                    if let Some(arr) = v.as_array() {
                        let vec_f32: Vec<f32> = arr
                            .iter()
                            .filter_map(|x| x.as_f64().map(|f| f as f32))
                            .collect();
                        docs.insert(id.clone(), vec_f32);
                    }
                }
            }
            let Ok(_sguard) = self.state_lock.lock() else {
                return false;
            };
            if is_fenced() {
                return false;
            }
            if let Ok(mut m) = self.model.write()
                && m.ingest(vec![ev], facts, docs, HashMap::new()).is_ok()
            {
                if let Ok(mut ing) = self.ingested_jobs.lock() {
                    ing.push((path.to_path_buf(), job));
                }
                if let Ok(mut ds) = self.dirty_since.lock()
                    && ds.is_none()
                {
                    *ds = Some(now_epoch_f64());
                }
                return true;
            }
        }
        false
    }

    fn block_or_retry_job(&self, path: &Path, job: &mut Value, err: &str) {
        if let Ok(mut le) = self.last_error.lock() {
            *le = Some(err.chars().take(500).collect());
        }
        let transient = err.starts_with("HTTPError: 5")
            || err.starts_with("HTTPError: 429")
            || err.contains("Timeout")
            || err.contains("Connection");
        if transient && self.schedule_retry_in_job(path, job, err) {
            let _ = atomic_write_json(path, job);
            return;
        }
        if let Some(obj) = job.as_object_mut() {
            obj.insert("state".into(), json!("blocked"));
            obj.insert(
                "error".into(),
                json!(err.chars().take(500).collect::<String>()),
            );
            obj.insert("blocked_at".into(), json!(now_iso_utc()));
        }
        let _ = atomic_write_json(path, job);
    }

    pub fn settle(&self, force: bool) -> bool {
        let Ok(_sguard) = self.state_lock.lock() else {
            return false;
        };
        let dirty_opt = self.dirty_since.lock().ok().and_then(|g| *g);
        let Some(since) = dirty_opt else {
            return true;
        };
        if !force {
            let gate_ok = self
                .persist_gate
                .read()
                .ok()
                .and_then(|g| g.as_ref().map(|f| f()))
                .unwrap_or(true);
            if !gate_ok && (now_epoch_f64() - since) < self.persist_delay_s {
                return false;
            }
        }
        if let Ok(m) = self.model.read()
            && m.persist(&self.state_path, false).is_err()
        {
            return false;
        }
        let batch = if let Ok(mut ing) = self.ingested_jobs.lock() {
            std::mem::take(&mut *ing)
        } else {
            Vec::new()
        };
        if let Ok(mut ds) = self.dirty_since.lock() {
            *ds = None;
        }
        for (path, mut job) in batch {
            if let Some(obj) = job.as_object_mut() {
                obj.insert("state".into(), json!("complete"));
                obj.insert("completed_at".into(), json!(now_iso_utc()));
            }
            let _ = atomic_write_json(&path, &job);
            let _ = self.archive_completed_job(&path, &job);
        }
        if let Ok(totals) = self.totals.lock() {
            let _ = atomic_write_json(&self.totals_path, &*totals);
        }
        true
    }

    fn archive_completed_job(&self, path: &Path, job: &Value) -> Result<(), String> {
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| "invalid job path".to_string())?;
        let dest = self.done_dir.join(fname);
        if dest != path {
            let _ = atomic_write_json(&dest, job);
            let _ = fs::remove_file(path);
        }
        if let Ok(mut totals) = self.totals.lock() {
            totals.complete += 1;
            totals.quarantined_facts += job
                .get("quarantined")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
        }
        Ok(())
    }

    pub fn next_auto_retry_at(&self) -> Option<f64> {
        if !self.auto_retry.enabled || self.closed.load(Ordering::SeqCst) {
            return None;
        }
        self.retry_due
            .lock()
            .ok()
            .and_then(|g| g.values().copied().reduce(f64::min))
    }

    pub fn query_vector(&self, query: &str, epoch: u64, speakers: &[String]) -> Option<Vec<f32>> {
        if query.trim().is_empty() {
            return None;
        }
        let embed_opt = self.embed_fn.read().ok().and_then(|g| g.clone())?;
        let mut h = Sha256::new();
        h.update(query.as_bytes());
        h.update(self.embedding_model.as_bytes());
        let key: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        let path = self.queries_dir.join(format!("{key}.json"));
        let _qguard = self.query_lock.lock().ok()?;
        if epoch != self.wipes.load(Ordering::SeqCst) {
            return None;
        }
        if path.is_file()
            && let Ok(mut cached) = read_json::<Value>(&path)
            && let Some(arr) = cached.get("vector").and_then(Value::as_array)
            && cached.get("state").and_then(Value::as_str) == Some("complete")
        {
            let vec_f32: Vec<f32> = arr
                .iter()
                .filter_map(|v| v.as_f64().map(|f| f as f32))
                .collect();
            let mut cur_sp: BTreeSet<String> = cached
                .get("speakers")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let prev_len = cur_sp.len();
            for s in speakers {
                cur_sp.insert(s.clone());
            }
            if cur_sp.len() != prev_len
                && let Some(obj) = cached.as_object_mut()
            {
                obj.insert(
                    "speakers".into(),
                    json!(cur_sp.into_iter().collect::<Vec<_>>()),
                );
                let _ = atomic_write_json(&path, &cached);
            }
            if vec_f32.len() == DIMENSIONS {
                return Some(vec_f32);
            }
        }
        let mut sp_vec: Vec<String> = speakers.to_vec();
        sp_vec.sort();
        sp_vec.dedup();
        let mut item = json!({
            "state": "dispatching",
            "query": query,
            "started_at": now_iso_utc(),
            "model": self.embedding_model,
            "dimensions": DIMENSIONS,
        });
        if !sp_vec.is_empty()
            && let Some(obj) = item.as_object_mut()
        {
            obj.insert("speakers".into(), json!(sp_vec));
        }
        let _ = atomic_write_json(&path, &item);
        match embed_cb_run(&*embed_opt, &[query.to_string()], "query") {
            Ok(mut rows) if rows.len() == 1 && rows[0].len() == DIMENSIONS => {
                let norm = norm_vec(&rows.remove(0));
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("state".into(), json!("complete"));
                    obj.insert("vector".into(), json!(norm));
                    obj.insert("completed_at".into(), json!(now_iso_utc()));
                }
                let _ = atomic_write_json(&path, &item);
                if let Ok(mut qb) = self.query_blocked.lock() {
                    qb.remove(&format!("{key}.json"));
                }
                Some(norm)
            }
            Ok(_) => {
                self.mark_query_blocked(&path, &key, &mut item, "Invalid embedding dimensions");
                None
            }
            Err(err) => {
                self.mark_query_blocked(&path, &key, &mut item, &err);
                None
            }
        }
    }

    fn mark_query_blocked(&self, path: &Path, key: &str, item: &mut Value, err: &str) {
        let short: String = err.chars().take(500).collect();
        if let Some(obj) = item.as_object_mut() {
            obj.insert("state".into(), json!("blocked"));
            obj.insert("error".into(), json!(short));
        }
        let _ = atomic_write_json(path, item);
        if let Ok(mut qb) = self.query_blocked.lock() {
            qb.insert(format!("{key}.json"));
        }
        if let Ok(mut le) = self.last_error.lock() {
            *le = Some(short);
        }
    }

    pub fn retrieve(&self, opts: RuntimeRetrieveOpts<'_>) -> Result<RetrieveResult, String> {
        let RuntimeRetrieveOpts {
            query,
            exclude_ids,
            now_local,
            user_name,
            lang,
            audience,
            speakers,
        } = opts;
        let (empty, epoch) = {
            let _guard = self.state_lock.lock().map_err(|_| "lock poisoned")?;
            if self.closed.load(Ordering::SeqCst) || self.reset_pending.load(Ordering::SeqCst) {
                return Err("MemoryRuntime unavailable".into());
            }
            let empty = self
                .model
                .read()
                .map(|m| m.safe_events.is_empty())
                .unwrap_or(true);
            self.active_retrievals.fetch_add(1, Ordering::SeqCst);
            (empty, self.wipes.load(Ordering::SeqCst))
        };
        let qvec = if empty {
            None
        } else {
            self.query_vector(query, epoch, speakers)
        };
        let res = {
            let m = self.model.read().map_err(|_| "model read lock")?;
            m.retrieve(CandidateRetrieveOpts {
                query,
                query_vector: qvec.as_deref(),
                budget_chars: self.budget_chars,
                fact_packets_limit: self.fact_packets,
                event_candidates_limit: self.event_candidates,
                exclude_ids,
                now_local,
                user_name,
                lang,
                audience,
            })
        };
        self.active_retrievals.fetch_sub(1, Ordering::SeqCst);
        let degraded = !empty && qvec.is_none();
        self.last_degraded.store(degraded, Ordering::SeqCst);
        Ok(res)
    }

    pub fn forget_speaker(&self, account: &str, event_ids: &[String]) -> Result<Value, String> {
        let _worker = self
            .worker_lock
            .try_lock()
            .map_err(|_| "MemoryBusyError: worker active".to_string())?;
        let _qguard = self
            .query_lock
            .try_lock()
            .map_err(|_| "MemoryBusyError: query active".to_string())?;
        let _sguard = self
            .state_lock
            .lock()
            .map_err(|_| "state lock".to_string())?;
        if self.active_retrievals.load(Ordering::SeqCst) > 0 {
            return Err("MemoryBusyError: retrieval in flight".into());
        }
        let _ = self.settle(true);
        let mut gone_events: BTreeSet<String> = event_ids.iter().cloned().collect();
        if let Ok(m) = self.model.read() {
            for ev in &m.events {
                if ev.origin.as_ref().is_some_and(|o| o.speaker.id == account) {
                    gone_events.insert(ev.id.clone());
                }
            }
        }
        if let Ok(mut fg) = self.forgotten_events.lock() {
            for id in &gone_events {
                fg.insert(id.clone());
            }
        }
        let updated = {
            let m = self.model.read().map_err(|_| "model read")?;
            m.without(&gone_events)
        };
        let events_before = self.model.read().map(|m| m.events.len()).unwrap_or(0);
        let facts_before = self.model.read().map(|m| m.facts.len()).unwrap_or(0);
        let facts_after = updated.facts.len();
        let events_after = updated.events.len();
        updated.persist(&self.state_path, false)?;
        if let Ok(mut m) = self.model.write() {
            *m = updated;
        }

        let mut removed_jobs = 0usize;
        for dir in [&self.jobs_dir, &self.done_dir] {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let p = entry.path();
                if p.is_file()
                    && p.extension().and_then(|s| s.to_str()) == Some("json")
                    && p != self.totals_path
                    && let Ok(j) = read_json::<Value>(&p)
                    && let Some(eid) = j["event"]["id"].as_str()
                    && gone_events.contains(eid)
                    && fs::remove_file(&p).is_ok()
                {
                    removed_jobs += 1;
                }
            }
        }

        let mut removed_queries = 0usize;
        for entry in fs::read_dir(&self.queries_dir)
            .into_iter()
            .flatten()
            .flatten()
        {
            let p = entry.path();
            if p.is_file()
                && let Ok(q) = read_json::<Value>(&p)
                && q.get("speakers")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(account)))
                && fs::remove_file(&p).is_ok()
            {
                removed_queries += 1;
            }
        }

        Ok(json!({
            "ok": true,
            "account": account,
            "event_ids": gone_events.into_iter().collect::<Vec<_>>(),
            "events_removed": events_before.saturating_sub(events_after),
            "facts_removed": facts_before.saturating_sub(facts_after),
            "jobs_removed": removed_jobs,
            "query_cache_removed": removed_queries,
        }))
    }

    pub fn wipe(&self, backup_dir: &Path) -> Result<(), String> {
        let _worker = self
            .worker_lock
            .try_lock()
            .map_err(|_| "MemoryBusyError: worker active".to_string())?;
        let _qguard = self
            .query_lock
            .try_lock()
            .map_err(|_| "MemoryBusyError: query active".to_string())?;
        let _sguard = self
            .state_lock
            .lock()
            .map_err(|_| "state lock".to_string())?;
        if self.active_retrievals.load(Ordering::SeqCst) > 0 {
            return Err("MemoryBusyError: retrieval active".into());
        }
        self.wipes.fetch_add(1, Ordering::SeqCst);
        fs::create_dir_all(backup_dir).map_err(|e| format!("mkdir backup: {e}"))?;
        if self.state_path.is_file() {
            let _ = fs::copy(&self.state_path, backup_dir.join("state.json"));
        }
        for sf in sidecar_files(&self.state_path) {
            if let Some(name) = sf.file_name() {
                let _ = fs::copy(&sf, backup_dir.join(name));
            }
            let _ = fs::remove_file(&sf);
        }
        for dir in [&self.jobs_dir, &self.queries_dir, &self.quarantine_dir] {
            if dir.is_dir() {
                for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                    let p = entry.path();
                    if p.is_file() {
                        let _ = fs::remove_file(p);
                    }
                }
            }
        }
        if self.done_dir.is_dir() {
            for entry in fs::read_dir(&self.done_dir).into_iter().flatten().flatten() {
                let p = entry.path();
                if p.is_file() {
                    let _ = fs::remove_file(p);
                }
            }
        }
        let empty = CandidateF::empty(
            self.model
                .read()
                .map(|m| m.persona_name.clone())
                .unwrap_or_else(|_| "Amika".into()),
        );
        empty.persist(&self.state_path, false)?;
        if let Ok(mut m) = self.model.write() {
            *m = empty;
        }
        if let Ok(mut ing) = self.ingested_jobs.lock() {
            ing.clear();
        }
        if let Ok(mut ds) = self.dirty_since.lock() {
            *ds = None;
        }
        if let Ok(mut t) = self.totals.lock() {
            *t = JobTotals::default();
        }
        if let Ok(mut qb) = self.query_blocked.lock() {
            qb.clear();
        }
        if let Ok(mut rd) = self.retry_due.lock() {
            rd.clear();
        }
        Ok(())
    }

    pub fn status(&self) -> Value {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        let complete = self.totals.lock().map(|t| t.complete).unwrap_or(0);
        if complete > 0 {
            counts.insert("complete".into(), complete);
        }
        let ingested_names: BTreeSet<String> = self
            .ingested_jobs
            .lock()
            .map(|v| {
                v.iter()
                    .filter_map(|(p, _)| p.file_name().and_then(|s| s.to_str()).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let mut blocked = Vec::new();
        let mut retrying = Vec::new();
        for entry in fs::read_dir(&self.jobs_dir).into_iter().flatten().flatten() {
            let p = entry.path();
            if !p.is_file() || p.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Ok(job) = read_json::<Value>(&p) {
                let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                let st = if ingested_names.contains(fname) {
                    "ingested"
                } else {
                    job.get("state").and_then(Value::as_str).unwrap_or("queued")
                };
                *counts.entry(st.to_string()).or_insert(0) += 1;
                if st == "blocked" {
                    blocked.push(json!({
                        "event_id": job["event"]["id"],
                        "error": job.get("error"),
                    }));
                } else if st == "retry_wait" {
                    retrying.push(json!({
                        "event_id": job["event"]["id"],
                        "state": st,
                        "next_due_at": job["auto_retry"]["next_due_at"],
                    }));
                }
            }
        }
        let pending: usize = counts
            .iter()
            .filter(|(k, _)| {
                !matches!(
                    k.as_str(),
                    "complete" | "blocked" | "retry_wait" | "ingested"
                )
            })
            .map(|(_, v)| *v)
            .sum();
        let (events, facts) = self
            .model
            .read()
            .map(|m| (m.safe_events.len(), m.facts.len()))
            .unwrap_or((0, 0));
        let query_blocked = self.query_blocked.lock().map(|q| q.len()).unwrap_or(0);
        let extract_set = self.extract_fn.read().map(|g| g.is_some()).unwrap_or(false);
        let embed_set = self.embed_fn.read().map(|g| g.is_some()).unwrap_or(false);
        let last_err = self.last_error.lock().ok().and_then(|e| e.clone());

        json!({
            "method": "F",
            "events": events,
            "facts": facts,
            "job_states": counts,
            "pending": pending,
            "unsettled": ingested_names.len(),
            "blocked": blocked.len(),
            "blocked_jobs": blocked.into_iter().rev().take(10).collect::<Vec<_>>(),
            "retrying": retrying.len(),
            "retrying_jobs": retrying.into_iter().rev().take(10).collect::<Vec<_>>(),
            "query_embeddings_blocked": query_blocked,
            "degraded": self.reset_pending.load(Ordering::SeqCst)
                || has_blocked_jobs(&counts)
                || query_blocked > 0
                || self.last_degraded.load(Ordering::SeqCst)
                || !extract_set
                || !embed_set,
            "last_error": last_err,
            "embedding_model": self.embedding_model,
            "dimensions": DIMENSIONS,
            "budget_chars": self.budget_chars,
            "fact_packets": self.fact_packets,
            "event_candidates": self.event_candidates,
            "closed": self.closed.load(Ordering::SeqCst),
        })
    }

    pub fn close(&self) {
        let _ = self.settle(true);
        self.closed.store(true, Ordering::SeqCst);
    }
}

fn has_blocked_jobs(counts: &BTreeMap<String, usize>) -> bool {
    counts.get("blocked").copied().unwrap_or(0) > 0
}

fn resume_state_for_job(job: &Value) -> &'static str {
    if job
        .get("vectors")
        .and_then(Value::as_object)
        .is_some_and(|m| !m.is_empty())
    {
        return "vectors_ready";
    }
    if job
        .get("facts")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return "facts_ready";
    }
    "queued"
}

fn norm_vec(raw: &[f32]) -> Vec<f32> {
    let n: f32 = raw.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        raw.iter().map(|x| x / n).collect()
    } else {
        raw.to_vec()
    }
}

type RawEmbedFn<'a> = dyn Fn(&[String], &str) -> Result<Vec<Vec<f32>>, String> + Send + Sync + 'a;

fn embed_cb_run(
    cb: &RawEmbedFn<'_>,
    texts: &[String],
    kind: &str,
) -> Result<Vec<Vec<f32>>, String> {
    cb(texts, kind)
}

pub fn local_now_string(tz_name: &str) -> String {
    if let Ok(tz) = JiffTz::get(tz_name) {
        let zdt = jiff::Timestamp::now().to_zoned_datetime(tz);
        return zdt.strftime("%Y-%m-%d %H:%M:%S").to_string();
    }
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::QuoteEvidence;
    use tempfile::tempdir;

    #[test]
    fn candidate_f_hybrid_recall_and_sidecar_roundtrip() {
        let dir = tempdir().unwrap();
        let state_path = dir.path().join("state.json");
        let ev1 = MemoryEvent {
            id: "live-1".into(),
            time: "2026-10-01T10:00:00+09:00".into(),
            user: "Remember that I always drink matcha in the morning.".into(),
            assistant: "I will remember you like matcha.".into(),
            source_kind: "conversation".into(),
            cue: String::new(),
            origin: None,
        };
        let f1 = FactRecord {
            id: "fact-1-001".into(),
            text: "User always drinks matcha in the morning".into(),
            source_ids: vec!["live-1".into()],
            quotes: vec![QuoteEvidence {
                source_id: "live-1".into(),
                speaker: "user".into(),
                quote: "always drink matcha".into(),
            }],
            date: "2026-10-01".into(),
            conversation_date: None,
            source_kind: "user".into(),
            entities: vec!["matcha".into()],
            subject: "user".into(),
            predicate: "drinks_in_morning".into(),
            value: "matcha".into(),
            status: "active".into(),
            valid_from: None,
            valid_to: None,
            supersedes: vec![],
            replaces_prior: false,
            fact_type: "user_fact".into(),
            chunk_id: None,
        };
        let mut docs = HashMap::new();
        let mut v = vec![0.0_f32; DIMENSIONS];
        v[0] = 1.0;
        docs.insert("live-1".into(), v.clone());
        docs.insert("fact-1-001".into(), v.clone());

        let cf = CandidateF::new(
            "Amika".into(),
            vec![ev1],
            vec![f1],
            docs,
            HashMap::new(),
            "sidecar",
        );
        cf.persist(&state_path, false).unwrap();
        assert!(!sidecar_files(&state_path).is_empty());

        let loaded = CandidateF::reload(&state_path, "Amika").unwrap();
        assert_eq!(loaded.doc_vectors.len(), 2);
        let res = loaded.retrieve(CandidateRetrieveOpts {
            query: "matcha",
            query_vector: Some(&v),
            budget_chars: 2000,
            fact_packets_limit: 4,
            event_candidates_limit: 5,
            exclude_ids: &BTreeSet::new(),
            now_local: Some("2026-10-02 10:00:00"),
            user_name: "User",
            lang: "zh",
            audience: OWNER,
        });
        assert!(res.text.contains("matcha"));
        assert!(!res.source_ids.is_empty());
    }

    #[test]
    fn has_blocked_jobs_only_flags_when_blocked_nonzero() {
        assert!(!has_blocked_jobs(&BTreeMap::new()));
        assert!(!has_blocked_jobs(&BTreeMap::from([("done".into(), 2)])));
        assert!(has_blocked_jobs(&BTreeMap::from([("blocked".into(), 1)])));
    }
}
