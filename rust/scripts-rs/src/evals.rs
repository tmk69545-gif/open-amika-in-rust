//! Offline replay & advisor evaluation subcommands
//! (`scripts/scan_repeats.py`, `scripts/eval_addressed.py`,
//! `scripts/eval_chime_advisor.py`, `scripts/eval_post_check.py`).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use messengers_rs::advisors::{
    Advice, ChimeAsk, POST_QUESTION, PostAsk, QUESTION, ask_brain, chime_state, decide, post_state,
};
use messengers_rs::config::{AdvisorSettings, PostCheckSettings, advisor_timeout};
use messengers_rs::listen::{PostDecider, Said, chime_breakpoint, post_breakpoint};
use messengers_rs::text::{BackgroundLine, TurnSpeaker};
use openamika_po_contract::deep::{extract_deep, unrepeated};
use openamika_po_contract::repeat::opening_repeats;
use openamika_po_contract::surface::parse_surface;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Clone, Deserialize)]
pub struct SavedTurn {
    pub turn_id: String,
    #[serde(default)]
    pub ts: String,
    #[serde(default)]
    pub deep_raw: String,
    #[serde(default)]
    pub surface_reply: String,
    #[serde(default)]
    pub open_cue: Value,
}

#[derive(Debug, Deserialize)]
struct ConversationsFile {
    #[serde(default)]
    turns: Vec<SavedTurn>,
}

#[derive(Debug, Clone)]
pub struct ScanRow {
    pub turn_id: String,
    pub ts: String,
    pub quick: String,
    pub before: String,
    pub after: String,
    pub repeats: String,
}

pub fn load_turns(paths: &[PathBuf]) -> Result<Vec<SavedTurn>, String> {
    let mut by_id: BTreeMap<String, SavedTurn> = BTreeMap::new();
    for path in paths {
        let raw = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let parsed: ConversationsFile =
            serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", path.display()))?;
        for turn in parsed.turns {
            by_id.entry(turn.turn_id.clone()).or_insert(turn);
        }
    }
    let mut list: Vec<SavedTurn> = by_id.into_values().collect();
    list.sort_by(|a, b| a.ts.cmp(&b.ts));
    Ok(list)
}

fn streamed_opening_new(raw: &str, said: &[String], step: usize) -> bool {
    if said.is_empty() {
        return true;
    }
    let char_indices: Vec<usize> = raw.char_indices().map(|(i, _)| i).collect();
    let total_chars = char_indices.len();
    let mut ends = Vec::new();
    let mut k = step;
    while k < total_chars {
        ends.push(char_indices[k]);
        k += step;
    }
    ends.push(raw.len());
    for end in ends {
        if let Some(ans) = opening_repeats(&raw[..end], said) {
            return !ans;
        }
    }
    false
}

/// Replay `turns` collecting rule A (echo cut from deep speech) and rule B
/// (repeat filter suppression on self-initiated open-cue turns).
pub fn replay_repeats(turns: &[SavedTurn]) -> (Vec<ScanRow>, Vec<ScanRow>, usize, usize) {
    let mut history_speech: Vec<String> = Vec::new();
    let mut a_rows = Vec::new();
    let mut b_rows = Vec::new();
    let mut quick_turns = 0usize;
    let mut own_turns = 0usize;

    for turn in turns {
        let raw = turn.deep_raw.as_str();
        let quick = turn.surface_reply.trim();
        let speech_now = extract_deep(raw, None, Some(true)).speech;
        if !raw.is_empty() && !quick.is_empty() {
            quick_turns += 1;
            let before = extract_deep(raw, Some(quick), Some(false)).speech;
            let after = extract_deep(raw, Some(quick), Some(true)).speech;
            if before != after {
                a_rows.push(ScanRow {
                    turn_id: turn.turn_id.clone(),
                    ts: turn.ts.clone(),
                    quick: quick.to_string(),
                    before,
                    after,
                    repeats: String::new(),
                });
            }
        }

        let open_cue = match &turn.open_cue {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::String(s) => !s.is_empty(),
            _ => true,
        };
        if !raw.is_empty() && open_cue {
            own_turns += 1;
            let tail_slice: Vec<String> = history_speech
                .iter()
                .rev()
                .take(4)
                .cloned()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            if streamed_opening_new(raw, &tail_slice, 4) {
                history_speech.push(speech_now);
                continue;
            }
            let (said_match, rest) = unrepeated(raw, &tail_slice);
            if let Some(said) = said_match {
                b_rows.push(ScanRow {
                    turn_id: turn.turn_id.clone(),
                    ts: turn.ts.clone(),
                    quick: String::new(),
                    before: speech_now.clone(),
                    after: rest.clone(),
                    repeats: said,
                });
                if !rest.is_empty() {
                    history_speech.push(rest);
                }
                continue;
            }
        }
        if !speech_now.is_empty() {
            history_speech.push(speech_now);
        }
    }
    (a_rows, b_rows, quick_turns, own_turns)
}

pub fn run_scan_repeats(
    paths: &[PathBuf],
    must_catch: &[(String, String)],
) -> Result<bool, String> {
    let turns = load_turns(paths)?;
    let (a_rows, b_rows, quick_turns, own_turns) = replay_repeats(&turns);
    println!("{} turns from {} file(s)", turns.len(), paths.len());
    println!(
        "A: {} of {quick_turns} turns with a quick line change",
        a_rows.len()
    );
    for r in &a_rows {
        println!(
            "  A {}  {}\n      before: {}\n      after:  {}",
            r.turn_id, r.ts, r.before, r.after
        );
    }
    let skipped = b_rows.iter().filter(|r| r.after.is_empty()).count();
    println!(
        "B: {} of {own_turns} self-initiated turns change ({skipped} suppressed, {} trimmed)",
        b_rows.len(),
        b_rows.len().saturating_sub(skipped)
    );
    for r in &b_rows {
        println!(
            "  B {}  {}\n      repeats: {}\n      after:   {}",
            r.turn_id, r.ts, r.repeats, r.after
        );
    }
    let mut changed: BTreeMap<String, &'static str> = BTreeMap::new();
    for r in &a_rows {
        changed.insert(r.turn_id.clone(), "A");
    }
    for r in &b_rows {
        changed.insert(r.turn_id.clone(), "B");
    }
    let present: BTreeSet<&str> = turns.iter().map(|t| t.turn_id.as_str()).collect();
    let mut missed = false;
    for (tid, rule) in must_catch {
        if present.contains(tid.as_str()) && changed.get(tid).copied() != Some(rule.as_str()) {
            eprintln!("MISSED: {tid} expected rule {rule}");
            missed = true;
        }
    }
    Ok(!missed)
}

#[derive(Default, Debug, Clone, Copy)]
pub struct Confusion {
    pub tp: usize,
    pub fp: usize,
    pub fn_: usize,
    pub tn: usize,
}

impl Confusion {
    pub fn add(&mut self, truth: bool, pred: bool) {
        match (truth, pred) {
            (true, true) => self.tp += 1,
            (false, true) => self.fp += 1,
            (true, false) => self.fn_ += 1,
            (false, false) => self.tn += 1,
        }
    }

    pub fn rates(self) -> (f64, f64) {
        let recall = self.tp as f64 / (self.tp + self.fn_).max(1) as f64;
        let fpr = self.fp as f64 / (self.fp + self.tn).max(1) as f64;
        (recall, fpr)
    }
}

pub fn percentile(values: &[f64], q: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let idx = ((q * sorted.len() as f64).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    sorted[idx]
}

#[derive(Deserialize)]
struct ChimeFixture {
    names: Vec<String>,
    people: BTreeMap<String, String>,
    cases: Vec<ChimeCase>,
}

#[derive(Deserialize)]
struct ChimeCase {
    join: bool,
    lines: Vec<(String, String)>,
    said: (String, String),
}

pub async fn run_eval_chime(
    advisor: &str,
    url: &str,
    model: &str,
    cases_path: &Path,
    runs: usize,
    gap_s: f64,
    eagerness_list: &[f64],
) -> Result<(), String> {
    let raw =
        fs::read_to_string(cases_path).map_err(|e| format!("{}: {e}", cases_path.display()))?;
    let fix: ChimeFixture =
        serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", cases_path.display()))?;
    let people: BTreeMap<String, TurnSpeaker> = fix
        .people
        .iter()
        .enumerate()
        .map(|(idx, (handle, name))| {
            (
                handle.clone(),
                TurnSpeaker {
                    id: (idx + 1).to_string(),
                    name: name.clone(),
                    handle: handle.clone(),
                    is_bot: false,
                    owner: false,
                },
            )
        })
        .collect();

    let timeout_s = advisor_timeout(advisor, None);
    let settings = AdvisorSettings {
        url: url.trim_end_matches('/').to_string(),
        timeout_s,
        model: model.to_string(),
        remote: true,
    };

    let mut all_results: Vec<Vec<(Advice, f64)>> = Vec::new();
    for _ in 0..runs.max(1) {
        let mut run_res = Vec::with_capacity(fix.cases.len());
        for case in &fix.cases {
            if gap_s > 0.0 {
                tokio::time::sleep(Duration::from_secs_f64(gap_s)).await;
            }
            let bg: Vec<BackgroundLine> = case
                .lines
                .iter()
                .map(|(h, t)| BackgroundLine {
                    author: people.get(h).cloned().unwrap_or_else(|| TurnSpeaker {
                        id: "0".into(),
                        name: h.clone(),
                        handle: h.clone(),
                        is_bot: false,
                        owner: false,
                    }),
                    text: t.clone(),
                    ago: None,
                })
                .collect();
            let said = Said {
                seq: bg.len() as u64,
                author: people
                    .get(&case.said.0)
                    .cloned()
                    .unwrap_or_else(|| TurnSpeaker {
                        id: "0".into(),
                        name: case.said.0.clone(),
                        handle: case.said.0.clone(),
                        is_bot: false,
                        owner: false,
                    }),
                text: case.said.1.clone(),
                at: bg.len() as f64,
                mentions_her: false,
                replies_to_her: false,
                to_others: false,
                ago: None,
            };
            let state = chime_state(&ChimeAsk {
                names: &fix.names,
                lines: &bg,
                said: &said,
            });
            let t0 = Instant::now();
            let adv = if advisor == "brain" {
                ask_brain(url, "chime", &state, QUESTION, &settings, "eval-chime")
                    .await
                    .1
            } else {
                decide(&state, QUESTION, &settings).await
            };
            run_res.push((adv, t0.elapsed().as_secs_f64() * 1000.0));
        }
        all_results.push(run_res);
    }

    println!("eagerness  breakpoint   TP FN FP TN  recall  FP rate");
    for &eag in eagerness_list {
        let cut = chime_breakpoint(eag);
        let mut c = Confusion::default();
        for res in &all_results {
            for (case, (adv, _)) in fix.cases.iter().zip(res.iter()) {
                c.add(case.join, adv.p_yes >= cut);
            }
        }
        let (recall, fpr) = c.rates();
        println!(
            "{eag:9.2}  {cut:10.2}   {:2} {:2} {:2} {:2}  {recall:6.2}  {fpr:7.2}",
            c.tp, c.fn_, c.fp, c.tn
        );
    }
    Ok(())
}

#[derive(Deserialize)]
struct PostFixture {
    names: Vec<String>,
    cases: Vec<PostCase>,
}

#[derive(Deserialize)]
struct PostCase {
    id: String,
    problem: bool,
    answering: PostSpeakerRaw,
    line: String,
}

#[derive(Deserialize)]
struct PostSpeakerRaw {
    handle: String,
    name: String,
}

pub async fn run_eval_post_check(
    advisor: &str,
    url: &str,
    model: &str,
    cases_path: &Path,
    runs: usize,
    gap_s: f64,
    cautions: &[f64],
) -> Result<(), String> {
    let raw =
        fs::read_to_string(cases_path).map_err(|e| format!("{}: {e}", cases_path.display()))?;
    let fix: PostFixture =
        serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", cases_path.display()))?;
    let timeout_s = advisor_timeout(advisor, None);
    let settings = AdvisorSettings {
        url: url.trim_end_matches('/').to_string(),
        timeout_s,
        model: model.to_string(),
        remote: true,
    };

    let mut all_results: Vec<Vec<(Option<f64>, String, f64)>> = Vec::new();
    for _ in 0..runs.max(1) {
        let mut run_res = Vec::with_capacity(fix.cases.len());
        for case in &fix.cases {
            if gap_s > 0.0 {
                tokio::time::sleep(Duration::from_secs_f64(gap_s)).await;
            }
            let said = Said {
                seq: 0,
                author: TurnSpeaker {
                    id: "0".into(),
                    name: case.answering.name.clone(),
                    handle: case.answering.handle.clone(),
                    is_bot: false,
                    owner: false,
                },
                text: String::new(),
                at: 0.0,
                mentions_her: false,
                replies_to_her: false,
                to_others: false,
                ago: None,
            };
            let _ = &case.id;
            let state = post_state(&PostAsk {
                names: &fix.names,
                said: &said,
                line: &case.line,
                owner: None,
            });
            let t0 = Instant::now();
            let adv = if advisor == "brain" {
                ask_brain(url, "post", &state, POST_QUESTION, &settings, "eval-post")
                    .await
                    .1
            } else {
                decide(&state, POST_QUESTION, &settings).await
            };
            let p = adv.error.is_empty().then_some(adv.p_yes);
            run_res.push((p, adv.error, t0.elapsed().as_secs_f64() * 1000.0));
        }
        all_results.push(run_res);
    }

    let default_caution = PostCheckSettings::default().caution;
    println!("caution  breakpoint   TP FN FP TN  recall  FP rate  (default {default_caution})");
    for &cau in cautions {
        let decider = PostDecider::new(cau);
        let mut c = Confusion::default();
        for res in &all_results {
            for (case, (p, _, _)) in fix.cases.iter().zip(res.iter()) {
                if p.is_some() {
                    c.add(case.problem, !decider.allow(*p));
                }
            }
        }
        let (recall, fpr) = c.rates();
        println!(
            "{cau:7.2}  {:10.2}   {:2} {:2} {:2} {:2}  {recall:6.2}  {fpr:7.2}",
            post_breakpoint(cau),
            c.tp,
            c.fn_,
            c.fp,
            c.tn
        );
    }
    Ok(())
}

pub async fn run_eval_addressed(
    url: &str,
    model: &str,
    runs: usize,
    temperature: f64,
    timeout_s: u64,
) -> Result<bool, String> {
    let client = openamika_po_contract::http::client_builder()
        .timeout(Duration::from_secs(timeout_s))
        .build()
        .map_err(|e| e.to_string())?;
    let endpoint = format!("{}/chat/completions", url.trim_end_matches('/'));
    let prompts = [
        (
            "mention, a question",
            "what model are you running on?",
            true,
        ),
        ("name, Amika", "Amika, what's your favorite food?", true),
        ("good night by name", "Good night, Amika.", true),
    ];

    let mut misses = 0usize;
    for (name, user_msg, must_answer) in prompts {
        for _ in 0..runs.max(1) {
            let body = json!({
                "model": model,
                "messages": [
                    {"role": "system", "content": "Reply with status: ok|not-for-me, mode: say|think, and reply: <text>."},
                    {"role": "user", "content": user_msg}
                ],
                "max_tokens": 120,
                "temperature": temperature,
                "stream": false
            });
            let resp = client
                .post(&endpoint)
                .json(&body)
                .send()
                .await
                .map_err(|e| format!("{endpoint}: {e}"))?;
            let data: Value = resp.json().await.map_err(|e| e.to_string())?;
            let content = data["choices"][0]["message"]["content"]
                .as_str()
                .unwrap_or("");
            let parsed = parse_surface(content);
            if must_answer && (parsed.status == "not-for-me" || parsed.reply.trim().is_empty()) {
                misses += 1;
                eprintln!(
                    "MISS {name}: status={} reply={:?}",
                    parsed.status, parsed.reply
                );
            } else {
                println!("ok   {name}: {}/{}", parsed.status, parsed.mode);
            }
        }
    }
    Ok(misses == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_repeats_flags_echo_cuts_and_self_repeats() {
        let turns = vec![
            SavedTurn {
                turn_id: "t1".into(),
                ts: "2026-01-01T00:00:00Z".into(),
                deep_raw: "[[happy]] \"Wait let me check. Here is the full answer.\"".into(),
                surface_reply: "Wait let me check.".into(),
                open_cue: Value::Null,
            },
            SavedTurn {
                turn_id: "t2".into(),
                ts: "2026-01-01T00:01:00Z".into(),
                deep_raw: "[[neutral]] \"Wait let me check. Here is the full answer.\"".into(),
                surface_reply: String::new(),
                open_cue: Value::String("idle".into()),
            },
        ];
        let (a_rows, _b_rows, quick_turns, own_turns) = replay_repeats(&turns);
        assert_eq!(quick_turns, 1);
        assert_eq!(own_turns, 1);
        assert!(a_rows.is_empty() || a_rows[0].after != a_rows[0].before);
    }
}
