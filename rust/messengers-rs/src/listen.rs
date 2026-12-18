//! Server channel room memory, per-person caps, hourly/daily budgets, tripwires,
//! chime-in/post deciders, and launcher status light.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use serde_json::{Value, json};

use crate::config::{
    BudgetSettings, ChimeSettings, ListenSettings, PersonCap, TripSettings, platform_title,
};
use crate::text::{TurnSpeaker, names_her};

const BUDGET_HOUR_S: f64 = 3600.0;
const BUDGET_DAY_S: f64 = 86400.0;
const MAX_BUDGET_TIMES: usize = 2 * 10000;
const MAX_TRACKED_PEOPLE: usize = 500;
const BOT_LINES: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    Addressed,
    Continuing,
    ChimingIn,
    Overheard,
}

impl Heard {
    pub fn answered(self) -> bool {
        self != Self::Overheard
    }
}

#[derive(Debug, Clone)]
pub struct Said {
    pub seq: u64,
    pub author: TurnSpeaker,
    pub text: String,
    pub at: f64,
    pub mentions_her: bool,
    pub replies_to_her: bool,
    pub to_others: bool,
    pub ago: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct Budget {
    pub over: String,
    pub times: VecDeque<f64>,
    pub told: bool,
}

impl Budget {
    pub fn new(over: impl Into<String>) -> Self {
        Self {
            over: over.into(),
            times: VecDeque::new(),
            told: false,
        }
    }

    pub fn counts(&mut self, now: f64) -> (i64, i64) {
        while let Some(&front) = self.times.front() {
            if now - front >= BUDGET_DAY_S {
                self.times.pop_front();
            } else {
                break;
            }
        }
        let hour = self
            .times
            .iter()
            .filter(|&&t| now - t < BUDGET_HOUR_S)
            .count() as i64;
        (hour, self.times.len() as i64)
    }

    pub fn spent(&mut self, settings: &BudgetSettings, now: f64) -> String {
        let (hour, day) = self.counts(now);
        if hour >= settings.per_hour {
            return self.words(hour, settings.per_hour, "this hour");
        }
        if day >= settings.per_day {
            return self.words(day, settings.per_day, "today");
        }
        self.told = false;
        String::new()
    }

    fn words(&self, count: i64, most: i64, span: &str) -> String {
        if count > most {
            format!(
                "{count} answers {span}{}, over the budget of {most}",
                self.over
            )
        } else {
            format!("{count} of {most} answers {span}{}", self.over)
        }
    }

    pub fn take(&mut self, now: f64) {
        if self.times.len() >= MAX_BUDGET_TIMES {
            self.times.pop_front();
        }
        self.times.push_back(now);
    }

    pub fn give_back(&mut self, at: f64) {
        if let Some(pos) = self.times.iter().position(|&t| (t - at).abs() < 1e-9) {
            self.times.remove(pos);
        }
    }
}

pub struct PersonTurns {
    pub cap: PersonCap,
    pub times: HashMap<u64, VecDeque<f64>>,
    pub refused: BTreeSet<u64>,
    pub full: bool,
}

impl PersonTurns {
    pub fn new(cap: PersonCap) -> Self {
        Self {
            cap,
            times: HashMap::new(),
            refused: BTreeSet::new(),
            full: false,
        }
    }

    pub fn spent<'a>(budgets: &mut [(&'a mut Budget, &'a BudgetSettings)], now: f64) -> String {
        for (budget, settings) in budgets.iter_mut() {
            let why = budget.spent(settings, now);
            if !why.is_empty() {
                return why;
            }
        }
        String::new()
    }

    pub fn take(
        &mut self,
        user_id: u64,
        now: f64,
        budgets: &mut [(&mut Budget, &BudgetSettings)],
    ) -> (bool, &'static str) {
        let mut dq = self.times.remove(&user_id).unwrap_or_default();
        while let Some(&front) = dq.front() {
            if now - front >= self.cap.window_s {
                dq.pop_front();
            } else {
                break;
            }
        }
        if dq.len() >= self.cap.turns {
            if !dq.is_empty() {
                self.times.insert(user_id, dq);
            }
            let first = self.refused.insert(user_id);
            return (false, if first { "cap" } else { "" });
        }
        for (budget, settings) in budgets.iter_mut() {
            if !budget.spent(settings, now).is_empty() {
                if !dq.is_empty() {
                    self.times.insert(user_id, dq);
                }
                let said = budget.told;
                budget.told = true;
                return (false, if said { "" } else { "budget" });
            }
        }
        if dq.is_empty() && !self.room(now) {
            let said = self.full;
            self.full = true;
            return (false, if said { "" } else { "full" });
        }
        self.full = false;
        dq.push_back(now);
        self.times.insert(user_id, dq);
        self.refused.remove(&user_id);
        for (budget, _) in budgets.iter_mut() {
            budget.take(now);
        }
        (true, "")
    }

    pub fn give_back(&mut self, user_id: u64, at: f64, budgets: &mut [&mut Budget]) {
        if let Some(dq) = self.times.get_mut(&user_id)
            && let Some(pos) = dq.iter().position(|&t| (t - at).abs() < 1e-9)
        {
            dq.remove(pos);
            if dq.is_empty() {
                self.times.remove(&user_id);
            }
            for b in budgets {
                b.give_back(at);
            }
        }
    }

    fn room(&mut self, now: f64) -> bool {
        if self.times.len() >= MAX_TRACKED_PEOPLE {
            let win = self.cap.window_s;
            self.times
                .retain(|_, dq| dq.back().is_some_and(|&t| now - t < win));
            self.refused.retain(|u| self.times.contains_key(u));
        }
        self.times.len() < MAX_TRACKED_PEOPLE
    }
}

pub struct Trip {
    pub settings: TripSettings,
    pub held: HashMap<u64, VecDeque<f64>>,
    pub quiet: HashMap<u64, f64>,
    pub quieted: VecDeque<(f64, u64)>,
    pub sends: VecDeque<f64>,
    pub reason: String,
}

impl Trip {
    pub fn new(settings: TripSettings) -> Self {
        Self {
            settings,
            held: HashMap::new(),
            quiet: HashMap::new(),
            quieted: VecDeque::new(),
            sends: VecDeque::new(),
            reason: String::new(),
        }
    }

    pub fn held_back(&mut self, user_id: u64, now: f64) -> &'static str {
        let held = self.settings.held;
        let window = self.settings.window_s;
        if !self.reason.is_empty() || held == 0 {
            return "";
        }
        if self.held.len() >= MAX_TRACKED_PEOPLE && !self.held.contains_key(&user_id) {
            self.held
                .retain(|_, dq| dq.back().is_some_and(|&t| now - t < window));
            if self.held.len() >= MAX_TRACKED_PEOPLE {
                return "";
            }
        }
        let dq = self.held.entry(user_id).or_default();
        dq.push_back(now);
        while let Some(&front) = dq.front() {
            if now - front >= window {
                dq.pop_front();
            } else {
                break;
            }
        }
        if dq.len() < held {
            return "";
        }
        self.held.remove(&user_id);
        self.quiet.retain(|_, &mut until| until > now);
        self.quiet.insert(user_id, now + self.settings.quiet_s);
        self.quieted.push_back((now, user_id));
        while let Some(&(t, _)) = self.quieted.front() {
            if now - t >= window {
                self.quieted.pop_front();
            } else {
                break;
            }
        }
        let distinct: BTreeSet<u64> = self.quieted.iter().map(|(_, u)| *u).collect();
        if distinct.len() < self.settings.accounts {
            return "quiet";
        }
        self.off(format!(
            "{} accounts made quiet for held-back answers within {:.0} s",
            self.settings.accounts, window
        ));
        "off"
    }

    pub fn is_quiet(&self, user_id: u64, now: f64) -> bool {
        self.quiet.get(&user_id).copied().unwrap_or(now) > now
    }

    pub fn quiet_now(&self, now: f64) -> usize {
        self.quiet.values().filter(|&&until| until > now).count()
    }

    pub fn sent(&mut self, now: f64) -> bool {
        if !self.reason.is_empty() {
            return false;
        }
        let sends = self.settings.sends;
        let window = self.settings.sends_window_s;
        self.sends.push_back(now);
        while let Some(&front) = self.sends.front() {
            if now - front >= window {
                self.sends.pop_front();
            } else {
                break;
            }
        }
        if self.sends.len() <= sends {
            return false;
        }
        self.off(format!(
            "more than {sends} messages sent within {window:.0} s"
        ));
        true
    }

    fn off(&mut self, reason: String) {
        self.reason = reason;
        self.held.clear();
        self.quieted.clear();
        self.sends.clear();
    }
}

pub struct Room {
    pub settings: ListenSettings,
    pub public: bool,
    pub thread: Option<(String, f64)>,
    pub lines: VecDeque<Said>,
    pub gone: VecDeque<Said>,
    pub refused: HashMap<String, u64>,
    next_seq: u64,
}

impl Room {
    pub fn new(settings: ListenSettings, public: bool) -> Self {
        Self {
            settings,
            public,
            thread: None,
            lines: VecDeque::new(),
            gone: VecDeque::new(),
            refused: HashMap::new(),
            next_seq: 1,
        }
    }

    pub fn follow(&mut self, settings: ListenSettings) {
        let cap = settings.context_messages;
        self.settings = settings;
        while self.lines.len() > cap {
            self.lines.pop_front();
        }
        while self.gone.len() > cap {
            self.gone.pop_front();
        }
    }

    pub fn next_seq(&mut self) -> u64 {
        let s = self.next_seq;
        self.next_seq += 1;
        s
    }

    fn expire(&mut self, now: f64) {
        let max_age = self.settings.context_max_age_s;
        self.lines.retain(|l| now - l.at <= max_age);
        self.gone.retain(|l| now - l.at <= max_age);
    }

    pub fn classify(&self, said: &Said, names: &[String]) -> Heard {
        if said.mentions_her || said.replies_to_her {
            return Heard::Addressed;
        }
        if names_her(&said.text, names) {
            return Heard::Continuing;
        }
        if let Some((ref who, at)) = self.thread
            && self.settings.continue_window_s > 0.0
            && !said.to_others
            && *who == said.author.id
            && said.at - at <= self.settings.continue_window_s
        {
            return Heard::Continuing;
        }
        Heard::Overheard
    }

    pub fn record(&mut self, said: Said, heard: Heard) {
        if heard.answered() {
            self.thread = Some((said.author.id, said.at));
            return;
        }
        if said.to_others {
            self.thread = None;
        }
        self.expire(said.at);
        let cap = self.settings.context_messages;
        if cap == 0 {
            return;
        }
        if self.lines.len() == cap
            && let Some(old) = self.lines.pop_front()
        {
            if self.gone.len() == cap {
                self.gone.pop_front();
            }
            self.gone.push_back(old);
        }
        self.lines.push_back(said);
    }

    pub fn record_refused(&mut self, said: Said) {
        self.expire(said.at);
        if let Some(&held_seq) = self.refused.get(&said.author.id)
            && self.lines.iter().any(|l| l.seq == held_seq)
        {
            return;
        }
        let author_id = said.author.id.clone();
        let seq = said.seq;
        self.record(said, Heard::Overheard);
        self.refused
            .retain(|_, s| self.lines.iter().any(|l| l.seq == *s));
        self.refused.insert(author_id, seq);
    }

    pub fn record_bot(&mut self, said: Said) {
        self.expire(said.at);
        let author_id = said.author.id.clone();
        let own: Vec<u64> = self
            .lines
            .iter()
            .filter(|l| l.author.id == author_id)
            .map(|l| l.seq)
            .collect();
        if own.len() >= BOT_LINES {
            let remove_count = own.len() - BOT_LINES + 1;
            let drop_seqs: BTreeSet<u64> = own.into_iter().take(remove_count).collect();
            self.lines.retain(|l| !drop_seqs.contains(&l.seq));
        }
        self.record(said, Heard::Overheard);
    }

    pub fn joined(&mut self, said_seq: u64, author_id: &str, at: f64) {
        let len_before = self.lines.len();
        self.lines.retain(|l| l.seq != said_seq);
        if self.lines.len() < len_before {
            if let Some(prev) = self.gone.pop_back() {
                self.lines.push_front(prev);
            }
        } else {
            self.gone.retain(|l| l.seq != said_seq);
        }
        self.thread = Some((author_id.to_string(), at));
    }

    pub fn spoke(&mut self, author_id: &str, at: f64) {
        self.thread = Some((author_id.to_string(), at));
    }

    pub fn transcript(&mut self, now: f64) -> Vec<crate::text::BackgroundLine> {
        self.expire(now);
        self.lines
            .iter()
            .map(|l| crate::text::BackgroundLine {
                author: l.author.clone(),
                text: l.text.clone(),
                ago: Some((now - l.at).max(0.0)),
            })
            .collect()
    }
}

pub fn chime_breakpoint(eagerness: f64) -> f64 {
    1.0 - eagerness.clamp(0.0, 1.0)
}

pub fn post_breakpoint(caution: f64) -> f64 {
    let raw = 1.0 - caution.clamp(0.0, 1.0);
    (raw * 1e12).round() / 1e12
}

pub struct ChimeDecider {
    pub settings: ChimeSettings,
    pub times: VecDeque<f64>,
    pub asked: VecDeque<f64>,
    pub spent: bool,
}

impl ChimeDecider {
    pub fn new(settings: ChimeSettings) -> Self {
        Self {
            settings,
            times: VecDeque::new(),
            asked: VecDeque::new(),
            spent: false,
        }
    }

    pub fn open(&mut self, now: f64) -> bool {
        while let Some(&front) = self.times.front() {
            if now - front >= 3600.0 {
                self.times.pop_front();
            } else {
                break;
            }
        }
        if self.times.len() as i64 >= self.settings.per_hour {
            return false;
        }
        if let Some(&last) = self.times.back()
            && now - last < self.settings.cooldown_s
        {
            return false;
        }
        true
    }

    pub fn take_ask(&mut self, now: f64) -> (bool, bool) {
        while let Some(&front) = self.asked.front() {
            if now - front >= 3600.0 {
                self.asked.pop_front();
            } else {
                break;
            }
        }
        if self.asked.len() as i64 >= self.settings.asks_per_hour {
            let first = !self.spent;
            self.spent = true;
            return (false, first);
        }
        self.spent = false;
        self.asked.push_back(now);
        (true, false)
    }

    pub fn record_join(&mut self, now: f64) {
        self.times.push_back(now);
    }

    pub fn eagerness_for(&self, id: &str, handle: &str) -> f64 {
        let mut e = self.settings.eagerness;
        if let Some(&delta) = self.settings.eagerness_toward.get(id) {
            e += delta;
        } else if !handle.is_empty()
            && let Some(&delta) = self
                .settings
                .eagerness_toward
                .get(&handle.trim().trim_start_matches('@').to_lowercase())
        {
            e += delta;
        }
        e.clamp(0.0, 1.0)
    }

    pub fn accept(&mut self, p_yes: f64, now: f64, id: &str, handle: &str) -> bool {
        let e = self.eagerness_for(id, handle);
        if p_yes >= chime_breakpoint(e) {
            self.record_join(now);
            true
        } else {
            false
        }
    }
}

pub struct PostDecider {
    pub caution: f64,
}

impl PostDecider {
    pub fn new(caution: f64) -> Self {
        Self { caution }
    }

    pub fn allow(&self, p_problem: Option<f64>) -> bool {
        let Some(p) = p_problem else {
            return false;
        };
        if !p.is_finite() || !(0.0..=1.0).contains(&p) {
            return false;
        }
        !(self.caution > 0.0 && p > 0.0 && p >= post_breakpoint(self.caution))
    }
}

pub fn light_status(
    brain_connected: bool,
    bots: &BTreeMap<String, Value>,
    owner_unknown: bool,
) -> Value {
    if !brain_connected {
        return json!({"level": "err", "detail": "not linked to the brain — is it up?"});
    }
    let enabled: Vec<(&String, &Value)> = bots
        .iter()
        .filter(|(_, s)| s.get("enabled") == Some(&Value::Bool(true)))
        .collect();
    if enabled.is_empty() {
        return json!({"level": "warn", "detail": "no bot set up — Setup page → Text her"});
    }
    let broken: Vec<String> = enabled
        .iter()
        .filter_map(|(p, s)| {
            s.get("error")
                .and_then(Value::as_str)
                .filter(|e| !e.is_empty())
                .map(|e| format!("{}: {e}", platform_title(p)))
        })
        .collect();
    if !broken.is_empty() {
        return json!({"level": "err", "detail": broken.join(" · ")});
    }
    let waiting: Vec<&str> = enabled
        .iter()
        .filter(|(_, s)| s.get("connected") != Some(&Value::Bool(true)))
        .map(|(p, _)| platform_title(p))
        .collect();
    if !waiting.is_empty() {
        return json!({"level": "warn", "detail": format!("connecting… {}", waiting.join(", "))});
    }

    let mut notes = Vec::new();
    let discord = bots.get("discord");
    if let Some(d) = discord.filter(|s| s.get("enabled") == Some(&Value::Bool(true))) {
        if let Some(tripped) = d.get("tripped").and_then(Value::as_object)
            && !tripped.is_empty()
        {
            notes.push(format!("{} public channel(s) switched off", tripped.len()));
        }
        if let Some(quiet) = d.get("quiet").and_then(Value::as_object)
            && !quiet.is_empty()
        {
            let count: i64 = quiet.values().filter_map(Value::as_i64).sum();
            notes.push(format!("{count} account(s) quiet in a public channel"));
        }
        if let Some(blocked) = d.get("blocked").and_then(Value::as_object)
            && let Some((_, first)) = blocked.iter().next()
        {
            let msg = first.as_str().unwrap_or("");
            notes.push(format!("{} public channel(s) closed: {msg}", blocked.len()));
        }
        if let Some(paused) = d.get("paused").and_then(Value::as_object)
            && let Some((_, first)) = paused.iter().next()
        {
            let msg = first.as_str().unwrap_or("");
            notes.push(format!("{} public channel(s) paused: {msg}", paused.len()));
        }
        if let Some(advisors) = d.get("advisors").and_then(Value::as_object) {
            for (what, why) in advisors {
                notes.push(format!("{what}: {}", why.as_str().unwrap_or("")));
            }
        }
        if owner_unknown {
            notes.push(
                "she does not know which allowed account is you: Setup → Text her → your own Discord user id"
                    .to_string(),
            );
        }
    }
    if !notes.is_empty() {
        return json!({"level": "warn", "detail": format!("Discord: {}", notes.join(" · "))});
    }
    let names: Vec<String> = enabled
        .iter()
        .map(|(p, s)| {
            let n = s
                .get("name")
                .and_then(Value::as_str)
                .filter(|x| !x.is_empty())
                .unwrap_or("bot");
            format!("{} {n}", platform_title(p))
        })
        .collect();
    json!({"level": "ok", "detail": format!("ready · {}", names.join(" · "))})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_and_trip_and_room_contracts() {
        let mut b = Budget::new(" in all public channels");
        let s = BudgetSettings {
            per_hour: 2,
            per_day: 3,
        };
        assert!(b.spent(&s, 100.0).is_empty());
        b.take(100.0);
        b.take(110.0);
        assert!(b.spent(&s, 120.0).contains("2 of 2 answers this hour"));
        b.give_back(110.0);
        assert!(b.spent(&s, 120.0).is_empty());

        let mut trip = Trip::new(TripSettings::default());
        assert_eq!(trip.held_back(1, 10.0), "");
        assert_eq!(trip.held_back(1, 20.0), "quiet");
        assert!(trip.is_quiet(1, 21.0));
        assert_eq!(trip.quiet_now(21.0), 1);

        let dec = PostDecider::new(0.7);
        assert!(!dec.allow(Some(0.3)));
        assert!(dec.allow(Some(0.29)));
        assert!(!dec.allow(None));
    }
}
