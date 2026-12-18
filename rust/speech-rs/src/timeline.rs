//! Per-round latency & cost timeline aggregator (`TimelineBook`, TELEMETRY_SPEC §1.2).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

pub const MAX_ROUNDS: usize = 200;
pub const MAX_PARKED_TIDS: usize = 400;
pub const MAX_SPEC_MARKS: usize = 64;

const SEGMENT_ORDER: [&str; 8] = [
    "reflection_llm",
    "stt",
    "embedding",
    "surface_llm",
    "surface_tts",
    "deep_llm",
    "deep_tts",
    "writer_llm",
];

const LLM_PHASES: [&str; 3] = ["surface", "deep", "memory_write"];

#[derive(Debug, Clone, Default)]
pub struct RoundMarks {
    pub speech_start_ms: Option<i64>,
    pub speech_end_ms: Option<i64>,
    pub transcript_ms: Option<i64>,
    pub commit_ms: Option<i64>,
    pub first_audio_ms: Option<i64>,
    pub last_audio_end_ms: Option<i64>,
    pub interrupted_ms: Option<i64>,
    pub ai_end_ms: Option<i64>,
}

#[derive(Debug, Clone, Default)]
struct TtsItem {
    kind: Option<String>,
    sfx: bool,
    sent_ms: Option<i64>,
    received_ms: Option<i64>,
    duration_ms: Option<i64>,
    played_ms: Option<i64>,
    finished_ms: Option<i64>,
    failed: bool,
}

#[derive(Debug, Clone)]
struct RoundRecord {
    round: usize,
    origin: String,
    input: String,
    final_done: bool,
    status: String,
    forced: bool,
    marks: RoundMarks,
    receipts: Vec<Value>,
    reflection: Option<Value>,
    phases: BTreeSet<String>,
    tts: BTreeMap<usize, TtsItem>,
    origin_info: Option<Value>,
    begin_ms: Option<i64>,
    seq: usize,
    emitted: bool,
}

pub struct TimelineBook {
    max_rounds: usize,
    rounds_order: Vec<String>,
    rounds: BTreeMap<String, RoundRecord>,
    round_seq: usize,
    parked_order: Vec<String>,
    parked: BTreeMap<String, Vec<Value>>,
    reflections: BTreeMap<String, Value>,
    reflection_recent: Vec<Value>,
    spec_marks_order: Vec<String>,
    spec_marks: BTreeMap<String, RoundMarks>,
    dirty: BTreeSet<String>,
    out_notices: Vec<Value>,
}

impl Default for TimelineBook {
    fn default() -> Self {
        Self::new(MAX_ROUNDS)
    }
}

#[derive(Debug, Clone)]
pub struct OpenRound<'a> {
    pub origin: &'a str,
    pub input_kind: &'a str,
    pub marks: RoundMarks,
    pub origin_info: Option<Value>,
    pub forced: bool,
    pub begin_ms: Option<i64>,
}

impl TimelineBook {
    pub fn new(max_rounds: usize) -> Self {
        Self {
            max_rounds: max_rounds.max(1),
            rounds_order: Vec::new(),
            rounds: BTreeMap::new(),
            round_seq: 0,
            parked_order: Vec::new(),
            parked: BTreeMap::new(),
            reflections: BTreeMap::new(),
            reflection_recent: Vec::new(),
            spec_marks_order: Vec::new(),
            spec_marks: BTreeMap::new(),
            dirty: BTreeSet::new(),
            out_notices: Vec::new(),
        }
    }

    pub fn reset(&mut self) {
        self.rounds_order.clear();
        self.rounds.clear();
        self.round_seq = 0;
        self.parked_order.clear();
        self.parked.clear();
        self.reflections.clear();
        self.reflection_recent.clear();
        self.dirty.clear();
        self.out_notices.clear();
    }

    pub fn has_round(&self, tid: &str) -> bool {
        self.rounds.contains_key(tid)
    }

    pub fn has_pending(&self) -> bool {
        !self.dirty.is_empty() || !self.out_notices.is_empty()
    }

    pub fn note_speculative(&mut self, tid: &str, marks: RoundMarks) {
        if tid.is_empty() {
            return;
        }
        if !self.spec_marks.contains_key(tid) {
            self.spec_marks_order.push(tid.to_string());
        }
        self.spec_marks.insert(tid.to_string(), marks);
        while self.spec_marks_order.len() > MAX_SPEC_MARKS {
            let old = self.spec_marks_order.remove(0);
            self.spec_marks.remove(&old);
        }
    }

    pub fn marks_for(&self, tid: &str) -> RoundMarks {
        self.spec_marks.get(tid).cloned().unwrap_or_default()
    }

    pub fn open_round(&mut self, tid: &str, opts: OpenRound<'_>) {
        if tid.is_empty() || self.rounds.contains_key(tid) {
            return;
        }
        self.round_seq += 1;
        let mut rd = RoundRecord {
            round: self.round_seq,
            origin: if opts.origin == "reflection" {
                "reflection".into()
            } else {
                "user".into()
            },
            input: opts.input_kind.to_string(),
            final_done: false,
            status: "open".into(),
            forced: opts.forced,
            marks: opts.marks,
            receipts: Vec::new(),
            reflection: None,
            phases: BTreeSet::new(),
            tts: BTreeMap::new(),
            origin_info: opts.origin_info.clone(),
            begin_ms: opts.begin_ms,
            seq: 0,
            emitted: false,
        };
        if let Some(idx) = self.parked_order.iter().position(|x| x == tid) {
            self.parked_order.remove(idx);
        }
        if let Some(parked) = self.parked.remove(tid) {
            for r in parked {
                attach_receipt(&mut rd.receipts, r);
            }
        }
        let refl = self.reflections.remove(tid).or_else(|| {
            opts.origin_info
                .as_ref()
                .and_then(|info| self.match_origin_reflection(info))
        });
        if rd.origin == "reflection" {
            rd.reflection = refl;
        }
        self.rounds_order.push(tid.to_string());
        self.rounds.insert(tid.to_string(), rd);
        self.dirty.insert(tid.to_string());
        while self.rounds_order.len() > self.max_rounds {
            let old = self.rounds_order.remove(0);
            self.rounds.remove(&old);
            self.dirty.remove(&old);
        }
    }

    fn match_origin_reflection(&self, info: &Value) -> Option<Value> {
        let rid = info.get("receipt_turn_id").and_then(Value::as_str);
        let rstart = info.get("receipt_started_ms").and_then(Value::as_i64);
        if rid.is_none() && rstart.is_none() {
            return None;
        }
        for r in self.reflection_recent.iter().rev() {
            if let Some(id) = rid
                && r.get("turn_id").and_then(Value::as_str) != Some(id)
            {
                continue;
            }
            if let Some(st) = rstart
                && r.get("started_ms").and_then(Value::as_i64) != Some(st)
            {
                continue;
            }
            return Some(r.clone());
        }
        None
    }

    pub fn void_round(&mut self, tid: &str) -> bool {
        let Some(rd) = self.rounds.remove(tid) else {
            return false;
        };
        if let Some(pos) = self.rounds_order.iter().position(|x| x == tid) {
            self.rounds_order.remove(pos);
        }
        self.dirty.remove(tid);
        if rd.round == self.round_seq && self.round_seq > 0 {
            self.round_seq -= 1;
        }
        if rd.emitted {
            self.out_notices
                .push(json!({"type": "ai_timeline_void", "turn_id": tid, "round": rd.round}));
        }
        true
    }

    pub fn supersede(
        &mut self,
        tid: &str,
        now_ms: i64,
        protected: bool,
        speaking: bool,
    ) -> Option<&'static str> {
        let is_final = self.rounds.get(tid)?.final_done;
        if is_final {
            return None;
        }
        if !protected {
            self.void_round(tid);
            return Some("void");
        }
        if speaking
            && let Some(rd) = self.rounds.get_mut(tid)
            && rd.status != "error"
        {
            rd.marks.interrupted_ms = Some(now_ms);
            rd.status = "interrupted".into();
            self.finalize(tid);
            return Some("interrupted");
        }
        self.finalize(tid);
        Some("final")
    }

    pub fn finalize(&mut self, tid: &str) {
        if let Some(rd) = self.rounds.get_mut(tid)
            && !rd.final_done
        {
            rd.final_done = true;
            if rd.status == "open" {
                rd.status = "done".into();
            }
            self.dirty.insert(tid.to_string());
        }
    }

    pub fn mark_commit(&mut self, tid: &str, commit_ms: i64, ai_end_ms: Option<i64>) {
        if let Some(rd) = self.rounds.get_mut(tid) {
            rd.marks.commit_ms = Some(commit_ms);
            if let Some(ae) = ai_end_ms {
                rd.marks.ai_end_ms = Some(ae);
            }
            self.dirty.insert(tid.to_string());
        }
    }

    pub fn mark_ai_end(&mut self, tid: &str, now_ms: i64) {
        if let Some(rd) = self.rounds.get_mut(tid) {
            rd.marks.ai_end_ms.get_or_insert(now_ms);
            self.dirty.insert(tid.to_string());
        }
    }

    pub fn note_phase(&mut self, tid: &str, phase: &str) {
        if let Some(rd) = self.rounds.get_mut(tid)
            && rd.phases.insert(phase.to_string())
        {
            self.dirty.insert(tid.to_string());
        }
    }

    pub fn note_error(&mut self, tid: &str) {
        if let Some(rd) = self.rounds.get_mut(tid) {
            rd.status = "error".into();
            self.dirty.insert(tid.to_string());
        }
    }

    pub fn add_receipt(&mut self, data: Value) {
        let Some(phase) = data.get("phase").and_then(Value::as_str).map(String::from) else {
            return;
        };
        if phase == "reflection" {
            if let Some(open_tid) = data
                .get("open_turn_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
            {
                if let Some(rd) = self.rounds.get_mut(&open_tid) {
                    rd.reflection = Some(data);
                    self.dirty.insert(open_tid);
                } else {
                    self.reflections.insert(open_tid, data);
                }
            } else {
                self.reflection_recent.push(data);
                if self.reflection_recent.len() > 20 {
                    let drop_n = self.reflection_recent.len() - 20;
                    self.reflection_recent.drain(..drop_n);
                }
            }
            return;
        }
        let Some(tid) = data
            .get("turn_id")
            .and_then(Value::as_str)
            .map(String::from)
        else {
            return;
        };
        if let Some(rd) = self.rounds.get_mut(&tid) {
            attach_receipt(&mut rd.receipts, data);
            self.dirty.insert(tid);
        } else {
            if !self.parked.contains_key(&tid) {
                self.parked_order.push(tid.clone());
            }
            self.parked.entry(tid).or_default().push(data);
            while self.parked_order.len() > MAX_PARKED_TIDS {
                let old = self.parked_order.remove(0);
                self.parked.remove(&old);
            }
        }
    }

    pub fn note_tts_request(&mut self, tid: &str, idx: usize, kind: Option<&str>, sent_ms: i64) {
        if let Some(rd) = self.rounds.get_mut(tid) {
            let it = rd.tts.entry(idx).or_default();
            it.kind = Some(match kind {
                Some("surface") => "surface".into(),
                _ => "deep".into(),
            });
            it.sent_ms = Some(sent_ms);
            self.dirty.insert(tid.to_string());
        }
    }

    pub fn note_tts_audio(&mut self, tid: &str, idx: usize, received_ms: i64, duration_s: f64) {
        if let Some(rd) = self.rounds.get_mut(tid)
            && let Some(it) = rd.tts.get_mut(&idx)
        {
            it.received_ms = Some(received_ms);
            it.duration_ms = (duration_s > 0.0).then_some((duration_s * 1000.0).round() as i64);
            self.dirty.insert(tid.to_string());
        }
    }

    pub fn note_tts_failed(&mut self, tid: &str, idx: usize) {
        if let Some(rd) = self.rounds.get_mut(tid)
            && let Some(it) = rd.tts.get_mut(&idx)
            && it.received_ms.is_none()
        {
            it.failed = true;
            self.dirty.insert(tid.to_string());
        }
    }

    pub fn note_sfx(&mut self, tid: &str, idx: usize, kind: Option<&str>, dispatched_ms: i64) {
        if let Some(rd) = self.rounds.get_mut(tid) {
            let it = rd.tts.entry(idx).or_default();
            it.kind = kind.map(String::from);
            it.sfx = true;
            it.sent_ms = Some(dispatched_ms);
            it.received_ms = Some(dispatched_ms);
            self.dirty.insert(tid.to_string());
        }
    }

    pub fn note_played(&mut self, tid: &str, idx: usize, ms: i64) {
        if let Some(rd) = self.rounds.get_mut(tid)
            && let Some(it) = rd.tts.get_mut(&idx)
            && it.played_ms.is_none()
        {
            it.played_ms = Some(ms);
            self.dirty.insert(tid.to_string());
        }
    }

    pub fn note_finished(&mut self, tid: &str, idx: usize, ms: i64) {
        if let Some(rd) = self.rounds.get_mut(tid)
            && let Some(it) = rd.tts.get_mut(&idx)
            && it.finished_ms.is_none()
        {
            it.finished_ms = Some(ms);
            self.dirty.insert(tid.to_string());
        }
    }

    pub fn pop_messages(&mut self) -> Vec<Value> {
        let mut out = std::mem::take(&mut self.out_notices);
        let dirty: Vec<String> = self.dirty.iter().cloned().collect();
        self.dirty.clear();
        for tid in dirty {
            if let Some(snap) = self.snapshot(&tid) {
                out.push(snap);
            }
        }
        out
    }

    pub fn all_messages(&mut self) -> Vec<Value> {
        self.dirty.clear();
        self.out_notices.clear();
        let tids = self.rounds_order.clone();
        tids.iter().filter_map(|t| self.snapshot(t)).collect()
    }

    pub fn snapshot(&mut self, tid: &str) -> Option<Value> {
        let rd = self.rounds.get_mut(tid)?;
        let (first_audio, last_end, kinds) = build_audio_bars(rd);
        let mut marks = rd.marks.clone();
        marks.first_audio_ms = first_audio;
        marks.last_audio_end_ms = last_end;

        let mut by_phase: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for r in &rd.receipts {
            if let Some(p) = r.get("phase").and_then(Value::as_str) {
                by_phase.entry(p.to_string()).or_default().push(r.clone());
            }
        }
        let mut seg_map: BTreeMap<&str, Value> = BTreeMap::new();
        if rd.origin == "reflection" {
            if let Some(refl) = &rd.reflection {
                seg_map.insert(
                    "reflection_llm",
                    llm_segment("reflection_llm", std::slice::from_ref(refl)),
                );
            } else if !rd.final_done && rd.origin_info.is_some() {
                seg_map.insert("reflection_llm", pending_segment("reflection_llm"));
            }
        }
        if let (Some(se), Some(tr)) = (marks.speech_end_ms, marks.transcript_ms) {
            seg_map.insert(
                "stt",
                json!({"key":"stt","solid":[se,tr],"stripe":null,"tokens":null,"cost_usd":null,"status":"complete"}),
            );
        }
        if let Some(rs) = by_phase.get("query_embedding") {
            let starts: Vec<i64> = rs
                .iter()
                .filter_map(|r| r.get("started_ms").and_then(Value::as_i64))
                .collect();
            let ends: Vec<i64> = rs
                .iter()
                .filter_map(|r| r.get("last_token_ms").and_then(Value::as_i64))
                .collect();
            let solid = match (starts.iter().min(), ends.iter().max()) {
                (Some(&s), Some(&e)) => json!([s, e]),
                _ => Value::Null,
            };
            seg_map.insert(
                "embedding",
                json!({"key":"embedding","solid":solid,"stripe":null,"tokens":tokens_summary(rs),"cost_usd":cost_sum(rs),"status":status_summary(rs)}),
            );
        }
        for (phase, key) in [
            ("surface", "surface_llm"),
            ("deep", "deep_llm"),
            ("memory_write", "writer_llm"),
        ] {
            if let Some(rs) = by_phase.get(phase) {
                seg_map.insert(key, llm_segment(key, rs));
            } else if rd.phases.contains(phase) {
                seg_map.insert(key, pending_segment(key));
            }
        }
        let mut s_end = None;
        let mut d_first = None;
        for kind in ["surface", "deep"] {
            if let Some(bar) = kinds.get(kind) {
                if kind == "surface" {
                    s_end = bar.last_end_ms;
                } else {
                    d_first = bar.first_received_ms;
                }
                let key = if kind == "surface" {
                    "surface_tts"
                } else {
                    "deep_tts"
                };
                seg_map.insert(key, bar.json.clone());
            }
        }

        let segments: Vec<Value> = SEGMENT_ORDER
            .iter()
            .filter_map(|k| seg_map.remove(k))
            .collect();

        let latency = match (marks.first_audio_ms, marks.speech_end_ms) {
            (Some(fa), Some(se)) => Some(fa - se),
            _ => None,
        };
        let gap = match (s_end, d_first) {
            (Some(se), Some(df)) => Some(df - se),
            _ => None,
        };
        let mut llm: Vec<Value> = rd
            .receipts
            .iter()
            .filter(|r| {
                r.get("phase")
                    .and_then(Value::as_str)
                    .is_some_and(|p| LLM_PHASES.contains(&p))
            })
            .cloned()
            .collect();
        if rd.origin == "reflection"
            && let Some(refl) = &rd.reflection
        {
            llm.push(refl.clone());
        }
        let total_in = sum_i64(
            llm.iter()
                .filter_map(|r| r.get("input_tokens").and_then(Value::as_i64)),
        );
        let reporting: Vec<&Value> = llm
            .iter()
            .filter(|r| {
                r.get("input_tokens").and_then(Value::as_i64).is_some()
                    && r.get("cached_tokens").and_then(Value::as_i64).is_some()
            })
            .collect();
        let cached = sum_i64(
            reporting
                .iter()
                .filter_map(|r| r.get("cached_tokens").and_then(Value::as_i64)),
        );
        let cache_in = sum_i64(
            reporting
                .iter()
                .filter_map(|r| r.get("input_tokens").and_then(Value::as_i64)),
        );
        let cached_pct = match (cached, cache_in) {
            (Some(c), Some(ci)) if ci > 0 => {
                Some(((100.0 * c as f64 / ci as f64) * 10.0).round() / 10.0)
            }
            _ => None,
        };
        let mut every = rd.receipts.clone();
        if rd.origin == "reflection"
            && let Some(refl) = &rd.reflection
        {
            every.push(refl.clone());
        }
        let cost = if every.is_empty() {
            Value::Null
        } else {
            cost_sum(&every)
        };
        let t0 = round_start(rd, &marks);
        let end_ms = marks.interrupted_ms.or(marks.last_audio_end_ms);
        let d0 = if rd.origin == "reflection" {
            t0
        } else {
            marks.speech_start_ms
        };
        let duration = match (end_ms, d0) {
            (Some(e), Some(s)) => Some(e - s),
            _ => None,
        };
        rd.seq += 1;
        rd.emitted = true;

        Some(json!({
            "type": "ai_timeline",
            "turn_id": tid,
            "round": rd.round,
            "origin": rd.origin,
            "final": rd.final_done,
            "marks": {
                "speech_start_ms": marks.speech_start_ms,
                "speech_end_ms": marks.speech_end_ms,
                "transcript_ms": marks.transcript_ms,
                "commit_ms": marks.commit_ms,
                "first_audio_ms": marks.first_audio_ms,
                "last_audio_end_ms": marks.last_audio_end_ms,
                "interrupted_ms": marks.interrupted_ms,
                "ai_end_ms": marks.ai_end_ms,
            },
            "segments": segments,
            "round_summary": {
                "latency_to_surface_ms": latency,
                "surface_to_deep_gap_ms": gap,
                "total_input_tokens": total_in,
                "cached_pct": cached_pct,
                "cost_usd": cost,
                "round_duration_ms": duration,
                "cached_tokens": if cache_in.is_some_and(|v| v > 0) { cached } else { None },
                "cache_input_tokens": cache_in,
            },
            "input": rd.input,
            "status": rd.status,
            "forced": rd.forced,
            "t0_ms": t0,
            "seq": rd.seq,
        }))
    }
}

struct TtsBar {
    json: Value,
    first_received_ms: Option<i64>,
    last_end_ms: Option<i64>,
}

fn build_audio_bars(
    rd: &RoundRecord,
) -> (Option<i64>, Option<i64>, BTreeMap<&'static str, TtsBar>) {
    let items: Vec<(&usize, &TtsItem)> = rd.tts.iter().collect();
    let first_played = items.iter().filter_map(|(_, it)| it.played_ms).min();
    let first_recv = items
        .iter()
        .filter(|(_, it)| !it.sfx)
        .filter_map(|(_, it)| it.received_ms)
        .min();
    let first_audio = first_played.or(first_recv);

    let mut cursor: Option<i64> = None;
    let mut last_end: Option<i64> = None;
    for (_, it) in &items {
        if it.received_ms.is_none() && it.played_ms.is_none() {
            continue;
        }
        let Some(start) = it
            .played_ms
            .or_else(|| it.received_ms.map(|r| cursor.map_or(r, |c| c.max(r))))
        else {
            continue;
        };
        let end = it
            .finished_ms
            .unwrap_or(start + it.duration_ms.unwrap_or(0));
        cursor = Some(end);
        last_end = Some(last_end.map_or(end, |le| le.max(end)));
    }
    if let (Some(intr), Some(le)) = (rd.marks.interrupted_ms, last_end) {
        last_end = Some(le.min(intr));
    }

    let mut kinds = BTreeMap::new();
    for kind in ["surface", "deep"] {
        let ks: Vec<&TtsItem> = items
            .iter()
            .filter(|(_, it)| it.kind.as_deref() == Some(kind) && !it.sfx && it.sent_ms.is_some())
            .map(|(_, it)| *it)
            .collect();
        if ks.is_empty() {
            continue;
        }
        let first_req = ks.iter().filter_map(|it| it.sent_ms).min().unwrap_or(0);
        let recv: Vec<&TtsItem> = ks
            .iter()
            .copied()
            .filter(|it| it.received_ms.is_some())
            .collect();
        let first_r = recv.iter().filter_map(|it| it.received_ms).min();
        let last_it = recv
            .iter()
            .copied()
            .max_by_key(|it| it.received_ms.unwrap_or(0));
        let outstanding = ks.iter().any(|it| it.received_ms.is_none() && !it.failed);
        let failed = ks.iter().any(|it| it.failed);
        let status = if rd.marks.interrupted_ms.is_some() && outstanding {
            "interrupted"
        } else if outstanding && !rd.final_done {
            "pending"
        } else if failed || outstanding {
            if recv.is_empty() { "failed" } else { "partial" }
        } else {
            "complete"
        };
        let solid = first_r.map_or(Value::Null, |fr| json!([first_req, fr]));
        let stripe = match (first_r, last_it.and_then(|it| it.received_ms)) {
            (Some(fr), Some(lr)) => json!([fr, lr]),
            _ => Value::Null,
        };
        let audio_ms = sum_i64(recv.iter().filter_map(|it| it.duration_ms));
        let last_end_ms =
            last_it.and_then(|it| it.received_ms.map(|r| r + it.duration_ms.unwrap_or(0)));
        kinds.insert(
            kind,
            TtsBar {
                json: json!({
                    "key": format!("{kind}_tts"),
                    "solid": solid,
                    "stripe": stripe,
                    "tokens": null,
                    "cost_usd": null,
                    "status": status,
                    "sentences": ks.len(),
                    "audio_ms": audio_ms,
                }),
                first_received_ms: first_r,
                last_end_ms,
            },
        );
    }
    (first_audio, last_end, kinds)
}

fn attach_receipt(list: &mut Vec<Value>, r: Value) {
    let key = receipt_key(&r);
    if !list.iter().any(|x| receipt_key(x) == key) {
        list.push(r);
    }
}

fn receipt_key(r: &Value) -> (Option<&str>, Option<&str>, Option<i64>, Option<&str>) {
    (
        r.get("phase").and_then(Value::as_str),
        r.get("request_id").and_then(Value::as_str),
        r.get("started_ms").and_then(Value::as_i64),
        r.get("status").and_then(Value::as_str),
    )
}

fn llm_segment(key: &str, rs: &[Value]) -> Value {
    let mut sorted = rs.to_vec();
    sorted.sort_by_key(|r| {
        (
            r.get("started_ms").and_then(Value::as_i64).is_none(),
            r.get("started_ms").and_then(Value::as_i64).unwrap_or(0),
        )
    });
    let start = sorted
        .first()
        .and_then(|r| r.get("started_ms").and_then(Value::as_i64));
    let first = sorted
        .iter()
        .filter_map(|r| r.get("first_token_ms").and_then(Value::as_i64))
        .min();
    let last = sorted
        .iter()
        .filter_map(|r| r.get("last_token_ms").and_then(Value::as_i64))
        .max();
    let (solid, stripe) = match (start, first, last) {
        (Some(s), Some(f), Some(l)) if l >= f => (json!([s, f]), json!([f, l])),
        (Some(s), Some(f), _) => (json!([s, f]), Value::Null),
        (Some(s), None, Some(l)) => (json!([s, l]), Value::Null),
        _ => (Value::Null, Value::Null),
    };
    json!({
        "key": key,
        "solid": solid,
        "stripe": stripe,
        "tokens": tokens_summary(&sorted),
        "cost_usd": cost_sum(&sorted),
        "status": status_summary(&sorted),
    })
}

fn pending_segment(key: &str) -> Value {
    json!({
        "key": key,
        "solid": null,
        "stripe": null,
        "tokens": null,
        "cost_usd": null,
        "status": "pending",
    })
}

fn tokens_summary(rs: &[Value]) -> Value {
    let inp = sum_i64(
        rs.iter()
            .filter_map(|r| r.get("input_tokens").and_then(Value::as_i64)),
    );
    let cached = sum_i64(
        rs.iter()
            .filter_map(|r| r.get("cached_tokens").and_then(Value::as_i64)),
    );
    let out = sum_i64(
        rs.iter()
            .filter_map(|r| r.get("output_tokens").and_then(Value::as_i64)),
    );
    if inp.is_none() && cached.is_none() && out.is_none() {
        return Value::Null;
    }
    let cache_input = sum_i64(rs.iter().filter_map(|r| {
        (r.get("cached_tokens").and_then(Value::as_i64).is_some())
            .then(|| r.get("input_tokens").and_then(Value::as_i64))
            .flatten()
    }));
    let mut obj = Map::new();
    obj.insert("input".into(), inp.map_or(Value::Null, Value::from));
    obj.insert("cached".into(), cached.map_or(Value::Null, Value::from));
    obj.insert("output".into(), out.map_or(Value::Null, Value::from));
    obj.insert(
        "cache_input".into(),
        cache_input.map_or(Value::Null, Value::from),
    );
    Value::Object(obj)
}

fn cost_sum(rs: &[Value]) -> Value {
    let mut total = 0.0f64;
    let mut any = false;
    for r in rs {
        if let Some(c) = r.get("cost_usd").and_then(Value::as_f64) {
            total += c;
            any = true;
        }
    }
    if any {
        Value::from((total * 1e8).round() / 1e8)
    } else {
        Value::Null
    }
}

fn status_summary(rs: &[Value]) -> String {
    for r in rs {
        let s = r.get("status").and_then(Value::as_str).unwrap_or("unknown");
        if s != "complete" {
            return s.to_string();
        }
    }
    "complete".into()
}

fn sum_i64<I: Iterator<Item = i64>>(it: I) -> Option<i64> {
    let mut acc = 0i64;
    let mut any = false;
    for v in it {
        acc = acc.saturating_add(v);
        any = true;
    }
    any.then_some(acc)
}

fn round_start(rd: &RoundRecord, marks: &RoundMarks) -> Option<i64> {
    if marks.speech_start_ms.is_some() {
        return marks.speech_start_ms;
    }
    if rd.origin == "reflection" {
        if let Some(s) = rd
            .reflection
            .as_ref()
            .and_then(|r| r.get("started_ms").and_then(Value::as_i64))
        {
            return Some(s);
        }
        if let Some(s) = rd
            .origin_info
            .as_ref()
            .and_then(|i| i.get("receipt_started_ms").and_then(Value::as_i64))
        {
            return Some(s);
        }
        return rd.begin_ms;
    }
    marks.commit_ms.or(rd.begin_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_lifecycle_and_void_on_unprotected_supersede() {
        let mut book = TimelineBook::new(10);
        book.open_round(
            "t1",
            OpenRound {
                origin: "user",
                input_kind: "text",
                marks: RoundMarks {
                    commit_ms: Some(100),
                    ..Default::default()
                },
                origin_info: None,
                forced: false,
                begin_ms: Some(100),
            },
        );
        book.note_tts_request("t1", 0, Some("surface"), 120);
        book.note_tts_audio("t1", 0, 180, 1.2);
        let msgs = book.pop_messages();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["round"], 1);
        assert_eq!(book.supersede("t1", 200, false, false), Some("void"));
        let voids = book.pop_messages();
        assert_eq!(voids[0]["type"], "ai_timeline_void");
    }
}
