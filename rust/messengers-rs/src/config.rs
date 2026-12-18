//! Config persistence (`config/messengers.json`, mode `0600`), validation, allow-list & places schemas.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use url::Url;

use crate::text::never_say_entries;

pub const PLATFORMS: [&str; 2] = ["discord", "telegram"];
pub const MAX_INCOMING: usize = 2000;
pub const PUBLIC_MAX_CHARS: usize = 600;
pub const PUBLIC_MAX_WAIT_S: f64 = 120.0;
pub const BOT_TURNS: usize = 3;
pub const MAX_PLACES: usize = 200;
pub const MAX_SERVERS: usize = 50;
pub const MAX_NICKNAMES: usize = 20;
pub const MAX_TOWARD: usize = 50;
pub const NEVER_SAY_MIN_CHARS: usize = 3;
pub const NEVER_SAY_MIN_CHARS_CJK: usize = 2;
pub const MAX_NEVER_SAY: usize = 100;
pub const ADVISORS: [&str; 3] = ["never", "brain", "decide"];
pub const PUBLIC_OWNER_NAMES: [&str; 2] = ["never", "display"];

const THIS_PC: [&str; 3] = ["localhost", "127.0.0.1", "::1"];
pub const ADDRESS_SHAPE: &str = "An address starts with http:// or https:// and names a host.";
pub const MODEL_REFUSED: &str =
    "A model is named by its key as the Brain card lists it, for example surface:ollama:gemma3:4b.";
pub const OWNER_REFUSED: &str = "Your own Discord user id is digits only, like 123456789012345678.";

/// Hard save refusal naming the dot-separated field `code` and user message `error`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub code: String,
    pub error: String,
}

impl Refused {
    pub fn new(code: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            error: error.into(),
        }
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.error)
    }
}

impl std::error::Error for Refused {}

pub fn limits_discord_telegram(platform: &str) -> usize {
    match platform {
        "telegram" => 4096,
        _ => 2000,
    }
}

pub fn platform_title(platform: &str) -> &str {
    match platform {
        "discord" => "Discord",
        "telegram" => "Telegram",
        other => other,
    }
}

/// Default `config/messengers.json` shape.
pub fn default_config() -> Value {
    json!({
        "discord": {"enabled": false, "token": "", "allowed_users": []},
        "telegram": {"enabled": false, "token": "", "allowed_users": []},
        "sfx_emoji": false,
        "state": {"last_chat": null}
    })
}

pub fn on_this_pc(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    parsed
        .host_str()
        .map(|h| h.trim_matches(['[', ']']))
        .is_some_and(|h| THIS_PC.iter().any(|p| p.eq_ignore_ascii_case(h)))
}

pub fn advisor_url_problem(url: &str) -> &'static str {
    if url.is_empty() {
        return "";
    }
    if url.chars().any(char::is_whitespace) {
        return ADDRESS_SHAPE;
    }
    let Ok(parsed) = Url::parse(url) else {
        return ADDRESS_SHAPE;
    };
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return ADDRESS_SHAPE;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return "Leave the user name and password out of the address.";
    }
    ""
}

pub fn advisor_timeout(advisor: &str, given: Option<f64>) -> f64 {
    given.unwrap_or(match advisor {
        "brain" => 8.0,
        _ => 2.0,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdvisorSettings {
    pub url: String,
    pub timeout_s: f64,
    pub model: String,
    pub remote: bool,
}

impl Default for AdvisorSettings {
    fn default() -> Self {
        Self {
            url: String::new(),
            timeout_s: 2.0,
            model: String::new(),
            remote: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChimeSettings {
    pub enabled: bool,
    pub advisor: String,
    pub cooldown_s: f64,
    pub per_hour: i64,
    pub advisor_url: String,
    pub advisor_timeout_s: Option<f64>,
    pub eagerness: f64,
    pub eagerness_toward: BTreeMap<String, f64>,
    pub advisor_model: String,
    pub advisor_remote: bool,
    pub asks_per_hour: i64,
}

impl Default for ChimeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            advisor: "never".into(),
            cooldown_s: 900.0,
            per_hour: 2,
            advisor_url: String::new(),
            advisor_timeout_s: None,
            eagerness: 0.5,
            eagerness_toward: BTreeMap::new(),
            advisor_model: String::new(),
            advisor_remote: false,
            asks_per_hour: 20,
        }
    }
}

impl ChimeSettings {
    pub fn advisor_settings(&self) -> AdvisorSettings {
        AdvisorSettings {
            url: self.advisor_url.clone(),
            timeout_s: advisor_timeout(&self.advisor, self.advisor_timeout_s),
            model: self.advisor_model.clone(),
            remote: self.advisor_remote,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PostCheckSettings {
    pub advisor: String,
    pub advisor_url: String,
    pub advisor_timeout_s: Option<f64>,
    pub caution: f64,
    pub advisor_model: String,
    pub advisor_remote: bool,
}

impl Default for PostCheckSettings {
    fn default() -> Self {
        Self {
            advisor: "brain".into(),
            advisor_url: String::new(),
            advisor_timeout_s: None,
            caution: 0.7,
            advisor_model: String::new(),
            advisor_remote: false,
        }
    }
}

impl PostCheckSettings {
    pub fn advisor_settings(&self) -> AdvisorSettings {
        AdvisorSettings {
            url: self.advisor_url.clone(),
            timeout_s: advisor_timeout(&self.advisor, self.advisor_timeout_s),
            model: self.advisor_model.clone(),
            remote: self.advisor_remote,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetSettings {
    pub per_hour: i64,
    pub per_day: i64,
}

impl Default for BudgetSettings {
    fn default() -> Self {
        Self {
            per_hour: 20,
            per_day: 100,
        }
    }
}

pub fn public_budget_default() -> BudgetSettings {
    BudgetSettings {
        per_hour: 40,
        per_day: 200,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonCap {
    pub turns: usize,
    pub window_s: f64,
}

impl Default for PersonCap {
    fn default() -> Self {
        Self {
            turns: 2,
            window_s: 60.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TripSettings {
    pub held: usize,
    pub window_s: f64,
    pub quiet_s: f64,
    pub accounts: usize,
    pub sends: usize,
    pub sends_window_s: f64,
}

impl Default for TripSettings {
    fn default() -> Self {
        Self {
            held: 2,
            window_s: 600.0,
            quiet_s: 1800.0,
            accounts: 3,
            sends: 40,
            sends_window_s: 60.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListenSettings {
    pub enabled: bool,
    pub continue_window_s: f64,
    pub context_messages: usize,
    pub nicknames: Vec<String>,
    pub chime: ChimeSettings,
    pub post_check: PostCheckSettings,
    pub never_say: Vec<String>,
    pub places: BTreeMap<String, Value>,
    pub servers: BTreeMap<String, Value>,
    pub context_max_age_s: f64,
    pub public_enabled: bool,
    pub public_owner_name: String,
    pub public_budget: BudgetSettings,
}

impl Default for ListenSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            continue_window_s: 180.0,
            context_messages: 8,
            nicknames: Vec::new(),
            chime: ChimeSettings::default(),
            post_check: PostCheckSettings::default(),
            never_say: Vec::new(),
            places: BTreeMap::new(),
            servers: BTreeMap::new(),
            context_max_age_s: 1800.0,
            public_enabled: false,
            public_owner_name: "never".into(),
            public_budget: public_budget_default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub listen: ListenSettings,
    pub listed: bool,
    pub hear: String,
    pub name_wake: bool,
    pub reply_to: bool,
    pub own_chime: bool,
    pub deaf: bool,
    pub muted: BTreeSet<u64>,
    pub per_person: Option<PersonCap>,
    pub max_chars: usize,
    pub max_wait_s: Option<f64>,
    pub post_caution: Option<f64>,
    pub trip: Option<TripSettings>,
    pub bot_turns: Option<usize>,
    pub answer_bots: bool,
    pub remember: bool,
    pub unchecked: bool,
    pub budget: Option<BudgetSettings>,
}

impl Place {
    pub fn is_public(&self) -> bool {
        self.hear == "humans"
    }

    pub fn note(&self) -> String {
        if !self.listed {
            return String::new();
        }
        format!(
            " (place: hear {}{}{}{})",
            self.hear,
            if self.name_wake { "" } else { ", no name wake" },
            if self.reply_to { ", replies" } else { "" },
            if self.answer_bots {
                ", answers bots"
            } else {
                ""
            }
        )
    }
}

#[derive(Debug, Clone)]
pub struct Saved {
    pub cfg: Value,
    pub unread: Vec<String>,
    pub changed: BTreeMap<String, Value>,
    pub never_say: Option<Value>,
    pub reopen: Vec<String>,
    pub reconnect: bool,
}

impl Saved {
    pub fn new(cfg: Value) -> Self {
        Self {
            cfg,
            unread: Vec::new(),
            changed: BTreeMap::new(),
            never_say: None,
            reopen: Vec::new(),
            reconnect: false,
        }
    }
}

pub fn parse_ids(val: Option<&Value>) -> Vec<u64> {
    let mut set = BTreeSet::new();
    match val {
        None | Some(Value::Null) => return Vec::new(),
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(id) = snowflake_u64(item) {
                    set.insert(id);
                }
            }
        }
        Some(Value::String(s)) => {
            for piece in s.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';')) {
                if let Some(id) = snowflake_str(piece).and_then(|d| d.parse::<u64>().ok()) {
                    set.insert(id);
                }
            }
        }
        Some(other) => {
            if let Some(id) = snowflake_u64(other) {
                set.insert(id);
            }
        }
    }
    set.into_iter().collect()
}

pub fn snowflake_str(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 20 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val: u64 = trimmed.parse().ok()?;
    if val == 0 {
        return None;
    }
    Some(val.to_string())
}

fn snowflake_u64(val: &Value) -> Option<u64> {
    match val {
        Value::Number(n) => n.as_u64().filter(|&x| x > 0),
        Value::String(s) => snowflake_str(s).and_then(|d| d.parse::<u64>().ok()),
        _ => None,
    }
}

fn snowflake_val(val: &Value) -> Option<String> {
    match val {
        Value::Bool(_) | Value::Null => None,
        Value::Number(n) => n.as_u64().filter(|&x| x > 0).map(|x| x.to_string()),
        Value::String(s) => snowflake_str(s),
        _ => None,
    }
}

fn bounded_f64(val: Option<&Value>, low: f64, high: f64) -> Option<f64> {
    let v = val?;
    let n = match v {
        Value::Bool(_) => return None,
        Value::Number(num) => num.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if !n.is_finite() {
        return None;
    }
    Some(n.clamp(low, high))
}

fn bounded_i64(val: Option<&Value>, low: i64, high: i64) -> Option<i64> {
    let v = val?;
    let n = match v {
        Value::Bool(_) => return None,
        Value::Number(num) => num.as_i64().or_else(|| {
            num.as_f64()
                .filter(|f| f.is_finite())
                .map(|f| f.trunc() as i64)
        })?,
        Value::String(s) => s.trim().parse::<i64>().ok()?,
        _ => return None,
    };
    Some(n.clamp(low, high))
}

fn number_changed(given: &Value, kept: &Value) -> bool {
    let g = match given {
        Value::Bool(_) => return true,
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => return true,
    };
    let k = kept.as_f64();
    match (g, k) {
        (Some(gv), Some(kv)) => (gv - kv).abs() > f64::EPSILON,
        _ => true,
    }
}

fn split_nicknames(raw: Option<&Value>, most: Option<usize>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let push_item = |s: &str, seen: &mut BTreeSet<String>, out: &mut Vec<String>| {
        let collapsed: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
        if !collapsed.is_empty() && seen.insert(collapsed.clone()) {
            out.push(collapsed);
        }
    };
    match raw {
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(s) = item.as_str() {
                    push_item(s, &mut seen, &mut out);
                }
            }
        }
        Some(Value::String(s)) => {
            for part in s.split([',', '，', ';', '；', '\n']) {
                push_item(part, &mut seen, &mut out);
            }
        }
        _ => {}
    }
    if let Some(limit) = most {
        out.truncate(limit);
    }
    out
}

fn toward_key(raw: &str) -> String {
    raw.trim().trim_start_matches('@').to_lowercase()
}

fn clean_eagerness_toward(raw: Option<&Value>) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    let Some(map) = raw.and_then(Value::as_object) else {
        return out;
    };
    for (k, v) in map {
        let tk = toward_key(k);
        if !tk.is_empty()
            && let Some(val) = bounded_f64(Some(v), -1.0, 1.0)
            && (out.contains_key(&tk) || out.len() < MAX_TOWARD)
        {
            out.insert(tk, val);
        }
    }
    out
}

fn unread_toward(map: &Map<String, Value>) -> Vec<usize> {
    let mut kept = BTreeSet::new();
    let mut out = Vec::new();
    for (idx, (k, v)) in map.iter().enumerate() {
        let tk = toward_key(k);
        if !tk.is_empty()
            && bounded_f64(Some(v), -1.0, 1.0).is_some()
            && (kept.contains(&tk) || kept.len() < MAX_TOWARD)
        {
            kept.insert(tk);
        } else {
            out.push(idx + 1);
        }
    }
    out
}

fn read_chime(raw: Option<&Value>) -> ChimeSettings {
    let Some(map) = raw.and_then(Value::as_object) else {
        return ChimeSettings::default();
    };
    let mut cfg = ChimeSettings {
        enabled: map.get("enabled") == Some(&Value::Bool(true)),
        advisor_remote: map.get("advisor_remote") == Some(&Value::Bool(true)),
        ..Default::default()
    };
    if let Some(s) = map.get("advisor").and_then(Value::as_str) {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            cfg.advisor = trimmed.to_string();
        }
    }
    if let Some(s) = map.get("advisor_url").and_then(Value::as_str) {
        cfg.advisor_url = s.trim().trim_end_matches('/').to_string();
    }
    if let Some(s) = map.get("advisor_model").and_then(Value::as_str) {
        cfg.advisor_model = s.trim().to_string();
    }
    if let Some(v) = bounded_f64(map.get("eagerness"), 0.0, 1.0) {
        cfg.eagerness = v;
    }
    if let Some(v) = bounded_f64(map.get("cooldown_s"), 0.0, 86400.0) {
        cfg.cooldown_s = v;
    }
    if let Some(v) = bounded_i64(map.get("per_hour"), 0, 60) {
        cfg.per_hour = v;
    }
    if let Some(v) = bounded_i64(map.get("asks_per_hour"), 0, 600) {
        cfg.asks_per_hour = v;
    }
    if let Some(v) = bounded_f64(map.get("advisor_timeout_s"), 0.1, 30.0) {
        cfg.advisor_timeout_s = Some(v);
    }
    cfg.eagerness_toward = clean_eagerness_toward(map.get("eagerness_toward"));
    cfg
}

fn read_post_check(raw: Option<&Value>) -> PostCheckSettings {
    let Some(map) = raw.and_then(Value::as_object) else {
        return PostCheckSettings::default();
    };
    let mut cfg = PostCheckSettings::default();
    if let Some(s) = map.get("advisor").and_then(Value::as_str) {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            cfg.advisor = trimmed.to_string();
        }
    }
    if let Some(s) = map.get("advisor_url").and_then(Value::as_str) {
        cfg.advisor_url = s.trim().trim_end_matches('/').to_string();
    }
    if let Some(s) = map.get("advisor_model").and_then(Value::as_str) {
        cfg.advisor_model = s.trim().to_string();
    }
    if let Some(v) = bounded_f64(map.get("caution"), 0.0, 1.0) {
        cfg.caution = v;
    }
    if let Some(v) = bounded_f64(map.get("advisor_timeout_s"), 0.1, 30.0) {
        cfg.advisor_timeout_s = Some(v);
    }
    cfg
}

pub fn stored_places(raw: Option<&Value>) -> BTreeMap<String, Value> {
    let mut places = BTreeMap::new();
    let Some(map) = raw.and_then(Value::as_object) else {
        return places;
    };
    for (raw_key, entry) in map {
        let Some(key) = snowflake_str(raw_key) else {
            continue;
        };
        let Some(emap) = entry.as_object() else {
            continue;
        };
        if places.contains_key(&key) || places.len() >= MAX_PLACES {
            continue;
        }
        let mut place = Map::new();
        if let Some(hear) = emap.get("hear").and_then(Value::as_str)
            && matches!(hear, "allowlist" | "humans")
        {
            place.insert("hear".into(), Value::String(hear.into()));
        }
        for flag in ["name_wake", "reply_to"] {
            if let Some(Value::Bool(b)) = emap.get(flag) {
                place.insert(flag.into(), Value::Bool(*b));
            }
        }
        let public = place.get("hear").and_then(Value::as_str) == Some("humans");
        if public {
            for flag in ["answer_bots", "remember", "unchecked"] {
                if let Some(Value::Bool(b)) = emap.get(flag) {
                    place.insert(flag.into(), Value::Bool(*b));
                }
            }
            if place.get("answer_bots") == Some(&Value::Bool(true))
                && let Some(bt) = bounded_i64(emap.get("bot_turns"), 1, 100)
            {
                place.insert("bot_turns".into(), Value::from(bt));
            }
            if let Some(mc) = bounded_i64(emap.get("max_chars"), 50, MAX_INCOMING as i64) {
                place.insert("max_chars".into(), Value::from(mc));
            }
            if let Some(mw) = bounded_f64(emap.get("max_wait_s"), 5.0, 3600.0) {
                place.insert("max_wait_s".into(), Value::from(mw));
            }
        }
        if let Some(cw) = bounded_f64(emap.get("continue_window_s"), 0.0, 3600.0) {
            place.insert("continue_window_s".into(), Value::from(cw));
        }
        if let Some(cm) = bounded_i64(emap.get("context_messages"), 0, 50) {
            place.insert("context_messages".into(), Value::from(cm));
        }
        if let Some(ca) = bounded_f64(emap.get("context_max_age_s"), 60.0, 86400.0) {
            place.insert("context_max_age_s".into(), Value::from(ca));
        }
        if let Some(Value::Array(_)) = emap.get("muted") {
            place.insert(
                "muted".into(),
                Value::Array(
                    parse_ids(emap.get("muted"))
                        .into_iter()
                        .map(Value::from)
                        .collect(),
                ),
            );
        }
        if public && let Some(pp) = emap.get("per_person").and_then(Value::as_object) {
            let mut m = Map::new();
            if let Some(t) = bounded_i64(pp.get("turns"), 1, 100) {
                m.insert("turns".into(), Value::from(t));
            }
            if let Some(w) = bounded_f64(pp.get("window_s"), 1.0, 86400.0) {
                m.insert("window_s".into(), Value::from(w));
            }
            if !m.is_empty() {
                place.insert("per_person".into(), Value::Object(m));
            }
        }
        if public && let Some(bg) = emap.get("budget").and_then(Value::as_object) {
            let mut m = Map::new();
            if let Some(h) = bounded_i64(bg.get("per_hour"), 1, 600) {
                m.insert("per_hour".into(), Value::from(h));
            }
            if let Some(d) = bounded_i64(bg.get("per_day"), 1, 5000) {
                m.insert("per_day".into(), Value::from(d));
            }
            if !m.is_empty() {
                place.insert("budget".into(), Value::Object(m));
            }
        }
        if let Some(ch) = emap.get("chime").and_then(Value::as_object) {
            let mut m = Map::new();
            if let Some(Value::Bool(b)) = ch.get("enabled") {
                m.insert("enabled".into(), Value::Bool(*b));
            }
            if let Some(v) = bounded_f64(ch.get("eagerness"), 0.0, 1.0) {
                m.insert("eagerness".into(), Value::from(v));
            }
            if let Some(v) = bounded_f64(ch.get("cooldown_s"), 0.0, 86400.0) {
                m.insert("cooldown_s".into(), Value::from(v));
            }
            if let Some(v) = bounded_i64(ch.get("per_hour"), 0, 60) {
                m.insert("per_hour".into(), Value::from(v));
            }
            if let Some(v) = bounded_i64(ch.get("asks_per_hour"), 0, 600) {
                m.insert("asks_per_hour".into(), Value::from(v));
            }
            if !m.is_empty() {
                place.insert("chime".into(), Value::Object(m));
            }
        }
        if public && let Some(pc) = emap.get("post_check").and_then(Value::as_object) {
            let mut m = Map::new();
            if let Some(Value::Bool(b)) = pc.get("enabled") {
                m.insert("enabled".into(), Value::Bool(*b));
            }
            if let Some(v) = bounded_f64(pc.get("caution"), 0.0, 1.0) {
                m.insert("caution".into(), Value::from(v));
            }
            if !m.is_empty() {
                place.insert("post_check".into(), Value::Object(m));
            }
        }
        if public && let Some(tr) = emap.get("trip").and_then(Value::as_object) {
            let mut m = Map::new();
            if let Some(Value::Bool(b)) = tr.get("enabled") {
                m.insert("enabled".into(), Value::Bool(*b));
            }
            if let Some(v) = bounded_i64(tr.get("held"), 0, 100) {
                m.insert("held".into(), Value::from(v));
            }
            if let Some(v) = bounded_f64(tr.get("window_s"), 10.0, 86400.0) {
                m.insert("window_s".into(), Value::from(v));
            }
            if let Some(v) = bounded_f64(tr.get("quiet_s"), 60.0, 86400.0) {
                m.insert("quiet_s".into(), Value::from(v));
            }
            if let Some(v) = bounded_i64(tr.get("accounts"), 2, 50) {
                m.insert("accounts".into(), Value::from(v));
            }
            if let Some(v) = bounded_i64(tr.get("sends"), 5, 1000) {
                m.insert("sends".into(), Value::from(v));
            }
            if let Some(v) = bounded_f64(tr.get("sends_window_s"), 10.0, 3600.0) {
                m.insert("sends_window_s".into(), Value::from(v));
            }
            if !m.is_empty() {
                place.insert("trip".into(), Value::Object(m));
            }
        }
        places.insert(key, Value::Object(place));
    }
    places
}

pub fn stored_servers(raw: Option<&Value>) -> BTreeMap<String, Value> {
    let mut servers = BTreeMap::new();
    let Some(map) = raw.and_then(Value::as_object) else {
        return servers;
    };
    for (raw_key, entry) in map {
        let Some(key) = snowflake_str(raw_key) else {
            continue;
        };
        let Some(emap) = entry.as_object() else {
            continue;
        };
        if servers.contains_key(&key) || servers.len() >= MAX_SERVERS {
            continue;
        }
        let mut s = Map::new();
        if let Some(Value::Bool(b)) = emap.get("only_places") {
            s.insert("only_places".into(), Value::Bool(*b));
        }
        servers.insert(key, Value::Object(s));
    }
    servers
}

pub fn listen_settings(raw: Option<&Value>) -> ListenSettings {
    let mut cfg = ListenSettings::default();
    let Some(map) = raw.and_then(Value::as_object) else {
        return cfg;
    };
    cfg.enabled = map.get("enabled") == Some(&Value::Bool(true));
    if let Some(v) = bounded_f64(map.get("continue_window_s"), 0.0, 3600.0) {
        cfg.continue_window_s = v;
    }
    if let Some(v) = bounded_i64(map.get("context_messages"), 0, 50) {
        cfg.context_messages = v as usize;
    }
    if let Some(v) = bounded_f64(map.get("context_max_age_s"), 60.0, 86400.0) {
        cfg.context_max_age_s = v;
    }
    cfg.nicknames = split_nicknames(map.get("nicknames"), Some(MAX_NICKNAMES));
    cfg.chime = read_chime(map.get("chime"));
    cfg.post_check = read_post_check(map.get("post_check"));
    cfg.never_say = never_say_entries(map.get("never_say"));
    cfg.places = stored_places(map.get("places"));
    cfg.servers = stored_servers(map.get("servers"));
    cfg.public_enabled = map.get("public_enabled") == Some(&Value::Bool(true));
    if let Some(owner_name) = map.get("public_owner_name").and_then(Value::as_str)
        && PUBLIC_OWNER_NAMES.contains(&owner_name)
    {
        cfg.public_owner_name = owner_name.to_string();
    }
    if let Some(bmap) = map.get("public_budget").and_then(Value::as_object) {
        if let Some(h) = bounded_i64(bmap.get("per_hour"), 1, 1200) {
            cfg.public_budget.per_hour = h;
        }
        if let Some(d) = bounded_i64(bmap.get("per_day"), 1, 10000) {
            cfg.public_budget.per_day = d;
        }
    }
    cfg
}

pub fn stored_listen(raw: Option<&Value>) -> Value {
    let settings = listen_settings(raw);
    let mut chime = serde_json::to_value(&settings.chime).unwrap_or_else(|_| json!({}));
    if settings.chime.advisor_timeout_s.is_none()
        && let Some(m) = chime.as_object_mut()
    {
        m.remove("advisor_timeout_s");
    }
    let mut post_check = serde_json::to_value(&settings.post_check).unwrap_or_else(|_| json!({}));
    if settings.post_check.advisor_timeout_s.is_none()
        && let Some(m) = post_check.as_object_mut()
    {
        m.remove("advisor_timeout_s");
    }
    let mut root = json!({
        "enabled": settings.enabled,
        "continue_window_s": settings.continue_window_s,
        "context_messages": settings.context_messages,
        "nicknames": settings.nicknames,
        "chime": chime,
        "context_max_age_s": settings.context_max_age_s,
        "public_enabled": settings.public_enabled,
        "public_owner_name": settings.public_owner_name,
        "public_budget": settings.public_budget,
    });
    if let Some(m) = root.as_object_mut() {
        if settings.post_check != PostCheckSettings::default() {
            m.insert("post_check".into(), post_check);
        }
        if !settings.places.is_empty() {
            m.insert(
                "places".into(),
                serde_json::to_value(&settings.places).unwrap_or_else(|_| json!({})),
            );
        }
        if !settings.servers.is_empty() {
            m.insert(
                "servers".into(),
                serde_json::to_value(&settings.servers).unwrap_or_else(|_| json!({})),
            );
        }
        if !settings.never_say.is_empty() {
            m.insert("never_say".into(), json!(settings.never_say));
        }
    }
    root
}

/// Resolve effective rules of channel `channel_id` (parented by optional thread `parent_id` in `guild_id`).
pub fn place_for(
    listen: &ListenSettings,
    channel_id: u64,
    guild_id: Option<u64>,
    parent_id: Option<u64>,
) -> Place {
    let ch_key = channel_id.to_string();
    let Some(entry) = listen.places.get(&ch_key).and_then(Value::as_object) else {
        let in_public = parent_id
            .and_then(|pid| listen.places.get(&pid.to_string()))
            .and_then(Value::as_object)
            .and_then(|p| p.get("hear"))
            .and_then(Value::as_str)
            == Some("humans");
        let server_only = guild_id
            .and_then(|gid| listen.servers.get(&gid.to_string()))
            .and_then(Value::as_object)
            .and_then(|s| s.get("only_places"))
            == Some(&Value::Bool(true));
        return Place {
            listen: listen.clone(),
            listed: false,
            hear: "allowlist".into(),
            name_wake: true,
            reply_to: false,
            own_chime: false,
            deaf: in_public || server_only,
            muted: BTreeSet::new(),
            per_person: None,
            max_chars: 0,
            max_wait_s: None,
            post_caution: None,
            trip: None,
            bot_turns: None,
            answer_bots: false,
            remember: false,
            unchecked: false,
            budget: None,
        };
    };

    let hear = entry
        .get("hear")
        .and_then(Value::as_str)
        .unwrap_or("allowlist")
        .to_string();
    let public = hear == "humans";
    let mut here = listen.clone();
    if let Some(ch_override) = entry.get("chime").and_then(Value::as_object) {
        if let Some(Value::Bool(b)) = ch_override.get("enabled") {
            here.chime.enabled = *b;
        }
        if let Some(v) = ch_override.get("eagerness").and_then(Value::as_f64) {
            here.chime.eagerness = v;
        }
        if let Some(v) = ch_override.get("cooldown_s").and_then(Value::as_f64) {
            here.chime.cooldown_s = v;
        }
        if let Some(v) = ch_override.get("per_hour").and_then(Value::as_i64) {
            here.chime.per_hour = v;
        }
        if let Some(v) = ch_override.get("asks_per_hour").and_then(Value::as_i64) {
            here.chime.asks_per_hour = v;
        }
    }
    if public {
        let ch_enabled = entry
            .get("chime")
            .and_then(Value::as_object)
            .and_then(|m| m.get("enabled"))
            == Some(&Value::Bool(true));
        if !ch_enabled {
            here.chime.enabled = false;
        }
        here.continue_window_s = entry
            .get("continue_window_s")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
    } else if let Some(v) = entry.get("continue_window_s").and_then(Value::as_f64) {
        here.continue_window_s = v;
    }
    if let Some(v) = entry.get("context_messages").and_then(Value::as_u64) {
        here.context_messages = v as usize;
    }
    if let Some(v) = entry.get("context_max_age_s").and_then(Value::as_f64) {
        here.context_max_age_s = v;
    }

    let check = entry.get("post_check").and_then(Value::as_object);
    let check_enabled = check
        .and_then(|m| m.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let checked = public && listen.post_check.advisor != "never" && check_enabled;
    let post_caution = if checked {
        Some(
            check
                .and_then(|m| m.get("caution"))
                .and_then(Value::as_f64)
                .unwrap_or(listen.post_check.caution),
        )
    } else {
        None
    };

    let muted: BTreeSet<u64> = parse_ids(entry.get("muted")).into_iter().collect();
    let per_person = if public {
        let pp = entry.get("per_person").and_then(Value::as_object);
        let mut cap = PersonCap::default();
        if let Some(m) = pp {
            if let Some(t) = m.get("turns").and_then(Value::as_u64) {
                cap.turns = t as usize;
            }
            if let Some(w) = m.get("window_s").and_then(Value::as_f64) {
                cap.window_s = w;
            }
        }
        Some(cap)
    } else {
        None
    };
    let budget = if public {
        let bg = entry.get("budget").and_then(Value::as_object);
        let mut b = BudgetSettings::default();
        if let Some(m) = bg {
            if let Some(h) = m.get("per_hour").and_then(Value::as_i64) {
                b.per_hour = h;
            }
            if let Some(d) = m.get("per_day").and_then(Value::as_i64) {
                b.per_day = d;
            }
        }
        Some(b)
    } else {
        None
    };
    let trip_obj = entry.get("trip").and_then(Value::as_object);
    let trip_enabled = trip_obj
        .and_then(|m| m.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let trip = if public && trip_enabled {
        let mut t = TripSettings::default();
        if let Some(m) = trip_obj {
            if let Some(v) = m.get("held").and_then(Value::as_u64) {
                t.held = v as usize;
            }
            if let Some(v) = m.get("window_s").and_then(Value::as_f64) {
                t.window_s = v;
            }
            if let Some(v) = m.get("quiet_s").and_then(Value::as_f64) {
                t.quiet_s = v;
            }
            if let Some(v) = m.get("accounts").and_then(Value::as_u64) {
                t.accounts = v as usize;
            }
            if let Some(v) = m.get("sends").and_then(Value::as_u64) {
                t.sends = v as usize;
            }
            if let Some(v) = m.get("sends_window_s").and_then(Value::as_f64) {
                t.sends_window_s = v;
            }
        }
        Some(t)
    } else {
        None
    };

    Place {
        listen: here,
        listed: true,
        hear,
        name_wake: entry
            .get("name_wake")
            .and_then(Value::as_bool)
            .unwrap_or(!public),
        reply_to: entry
            .get("reply_to")
            .and_then(Value::as_bool)
            .unwrap_or(public),
        own_chime: public || entry.contains_key("chime"),
        deaf: false,
        muted,
        per_person,
        max_chars: if public {
            entry
                .get("max_chars")
                .and_then(Value::as_u64)
                .map_or(PUBLIC_MAX_CHARS, |v| v as usize)
        } else {
            0
        },
        max_wait_s: if public {
            Some(
                entry
                    .get("max_wait_s")
                    .and_then(Value::as_f64)
                    .unwrap_or(PUBLIC_MAX_WAIT_S),
            )
        } else {
            None
        },
        post_caution,
        trip,
        bot_turns: if public {
            entry
                .get("bot_turns")
                .and_then(Value::as_u64)
                .map(|v| v as usize)
        } else {
            None
        },
        answer_bots: public && entry.get("answer_bots") == Some(&Value::Bool(true)),
        remember: public && entry.get("remember") == Some(&Value::Bool(true)),
        unchecked: public && entry.get("unchecked") == Some(&Value::Bool(true)),
        budget,
    }
}

pub fn load_config(path: &Path) -> Value {
    let mut cfg = default_config();
    let Ok(raw_text) = fs::read_to_string(path) else {
        return cfg;
    };
    let trimmed = raw_text.strip_prefix('\u{feff}').unwrap_or(&raw_text);
    let Ok(Value::Object(raw)) = serde_json::from_str::<Value>(trimmed) else {
        return cfg;
    };

    for platform in PLATFORMS {
        let Some(block) = raw.get(platform).and_then(Value::as_object) else {
            continue;
        };
        if let Some(target) = cfg.get_mut(platform).and_then(Value::as_object_mut) {
            if let Some(Value::Bool(b)) = block.get("enabled") {
                target.insert("enabled".into(), Value::Bool(*b));
            }
            if let Some(tok) = block.get("token").and_then(Value::as_str) {
                target.insert("token".into(), Value::String(tok.trim().to_string()));
            }
            target.insert(
                "allowed_users".into(),
                json!(parse_ids(block.get("allowed_users"))),
            );
            if platform == "discord" {
                if let Some(owner_val) = block.get("owner")
                    && let Some(owner) = snowflake_val(owner_val)
                {
                    target.insert("owner".into(), Value::String(owner));
                }
                if let Some(listen_val) = block.get("listen")
                    && listen_val.is_object()
                {
                    target.insert("listen".into(), stored_listen(Some(listen_val)));
                }
            }
        }
    }
    if let Some(Value::Bool(b)) = raw.get("sfx_emoji")
        && let Some(obj) = cfg.as_object_mut()
    {
        obj.insert("sfx_emoji".into(), Value::Bool(*b));
    }
    if let Some(state) = raw.get("state").and_then(Value::as_object)
        && let Some(last_chat) = state.get("last_chat")
        && last_chat.is_object()
        && let Some(cfg_state) = cfg.get_mut("state").and_then(Value::as_object_mut)
    {
        cfg_state.insert("last_chat".into(), last_chat.clone());
    }
    cfg
}

/// Atomically persist `cfg` into `path` with mode `0o600` on Unix.
pub fn save_config(cfg: &Value, path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut builder = tempfile::Builder::new();
    builder.prefix(".messengers-").suffix(".json");
    let mut named = builder
        .tempfile_in(dir)
        .map_err(|e| format!("failed to create temp config file: {e}"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        named
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("failed to chmod temp file: {e}"))?;
    }
    let serialized = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("failed to serialize config: {e}"))?;
    named
        .write_all(serialized.as_bytes())
        .and_then(|()| named.write_all(b"\n"))
        .and_then(|()| File::sync_all(named.as_file()))
        .map_err(|e| format!("failed to write temp config: {e}"))?;
    named
        .persist(path)
        .map_err(|e| format!("failed to persist {}: {}", path.display(), e.error))?;
    Ok(())
}

pub fn tools_enabled(path: &Path) -> Vec<String> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let Ok(doc) = serde_json::from_str::<Value>(trimmed) else {
        return Vec::new();
    };
    if doc.get("enabled") != Some(&Value::Bool(true)) {
        return Vec::new();
    }
    let Some(servers) = doc.get("mcpServers").and_then(Value::as_object) else {
        return Vec::new();
    };
    servers
        .iter()
        .filter(|(_, s)| s.get("enabled") == Some(&Value::Bool(true)))
        .map(|(name, _)| name.clone())
        .collect()
}

pub fn mask_token(token: &str) -> String {
    let chars: Vec<char> = token.chars().collect();
    if chars.len() >= 8 {
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("…{tail}")
    } else if token.is_empty() {
        String::new()
    } else {
        "set".into()
    }
}

pub fn owner_id(cfg: &Value, known_bots: &[u64]) -> String {
    let discord = cfg.get("discord").and_then(Value::as_object);
    if let Some(saved) = discord.and_then(|d| d.get("owner")).and_then(snowflake_val) {
        return saved;
    }
    let bot_set: BTreeSet<u64> = known_bots.iter().copied().collect();
    let people: Vec<u64> = discord
        .and_then(|d| d.get("allowed_users"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(snowflake_u64)
        .filter(|id| !bot_set.contains(id))
        .collect();
    if people.len() == 1 {
        people[0].to_string()
    } else {
        String::new()
    }
}

pub fn owner_state(cfg: &Value, known_bots: &[u64]) -> &'static str {
    if cfg
        .get("discord")
        .and_then(|d| d.get("owner"))
        .and_then(snowflake_val)
        .is_some()
    {
        return "set";
    }
    if owner_id(cfg, known_bots).is_empty() {
        "not set"
    } else {
        "the only allowed account"
    }
}

pub fn public_view(cfg: &Value, known_bots: &[u64]) -> Value {
    let mut view = json!({
        "sfx_emoji": cfg.get("sfx_emoji") == Some(&Value::Bool(true)),
        "limits": limits_json(),
        "last_chat": cfg.get("state").and_then(|s| s.get("last_chat")).cloned().unwrap_or(Value::Null),
    });
    for platform in PLATFORMS {
        let block = cfg.get(platform).and_then(Value::as_object);
        let tok = block
            .and_then(|b| b.get("token"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let ids: Vec<String> = parse_ids(block.and_then(|b| b.get("allowed_users")))
            .into_iter()
            .map(|id| id.to_string())
            .collect();
        let mut entry = json!({
            "enabled": block.and_then(|b| b.get("enabled")) == Some(&Value::Bool(true)),
            "token_present": !tok.is_empty(),
            "token_hint": mask_token(tok),
            "allowed_users": ids,
        });
        if platform == "discord" {
            let owner = block
                .and_then(|b| b.get("owner"))
                .and_then(snowflake_val)
                .unwrap_or_default();
            let mut listen = stored_listen(block.and_then(|b| b.get("listen")));
            if let Some(lm) = listen.as_object_mut() {
                if let Some(ns) = lm.get("never_say").and_then(Value::as_array) {
                    lm.insert("never_say".into(), Value::from(ns.len()));
                }
                if let Some(places) = lm.get_mut("places").and_then(Value::as_object_mut) {
                    for p in places.values_mut() {
                        if let Some(pm) = p.as_object_mut()
                            && let Some(muted) = pm.get("muted").and_then(Value::as_array)
                        {
                            let strs: Vec<Value> = muted
                                .iter()
                                .filter_map(snowflake_val)
                                .map(Value::String)
                                .collect();
                            pm.insert("muted".into(), Value::Array(strs));
                        }
                    }
                }
            }
            if let Some(em) = entry.as_object_mut() {
                em.insert("owner".into(), Value::String(owner));
                em.insert(
                    "owner_effective".into(),
                    Value::String(owner_id(cfg, known_bots)),
                );
                em.insert("listen".into(), listen);
            }
        }
        if let Some(vm) = view.as_object_mut() {
            vm.insert(platform.into(), entry);
        }
    }
    view
}

pub fn limits_json() -> Value {
    static CACHED: OnceLock<Value> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let timeouts = [0.1, 30.0];
            json!({
                "listen": {
                    "continue_window_s": [0, 3600, 180.0],
                    "context_messages": [0, 50, 8],
                    "context_max_age_s": [60, 86400, 1800.0],
                    "nicknames": MAX_NICKNAMES,
                },
                "chime": {
                    "eagerness": [0.0, 1.0, 0.5],
                    "cooldown_s": [0, 86400, 900.0],
                    "per_hour": [0, 60, 2],
                    "asks_per_hour": [0, 600, 20],
                    "advisor_timeout_s": [timeouts[0], timeouts[1], {"never": 2.0, "brain": 8.0, "decide": 2.0}],
                    "toward": [-1.0, 1.0],
                    "people": MAX_TOWARD,
                    "advisors": ADVISORS,
                },
                "post_check": {
                    "caution": [0.0, 1.0, 0.7],
                    "advisor_timeout_s": [timeouts[0], timeouts[1], {"never": 2.0, "brain": 8.0, "decide": 2.0}],
                    "advisors": ADVISORS,
                    "default_advisor": "brain",
                },
                "never_say": {
                    "entries": MAX_NEVER_SAY,
                    "min_chars": NEVER_SAY_MIN_CHARS,
                    "min_chars_cjk": NEVER_SAY_MIN_CHARS_CJK,
                },
                "public": {
                    "budget": {
                        "per_hour": [1, 1200, 40],
                        "per_day": [1, 10000, 200],
                    },
                    "owner_name": PUBLIC_OWNER_NAMES,
                },
                "place": {
                    "max_chars": [50, MAX_INCOMING, PUBLIC_MAX_CHARS],
                    "max_wait_s": [5, 3600, PUBLIC_MAX_WAIT_S],
                    "continue_window_s": [0, 3600, 0.0],
                    "per_person": {"turns": [1, 100, 2], "window_s": [1, 86400, 60.0]},
                    "bot_turns": [1, 100, BOT_TURNS],
                    "budget": {"per_hour": [1, 600, 20], "per_day": [1, 5000, 100]},
                    "trip": {
                        "held": [0, 100, 2],
                        "window_s": [10, 86400, 600.0],
                        "quiet_s": [60, 86400, 1800.0],
                        "accounts": [2, 50, 3],
                        "sends": [5, 1000, 40],
                        "sends_window_s": [10, 3600, 60.0],
                    },
                    "flags": {
                        "allowlist": {"name_wake": true, "reply_to": false},
                        "humans": {
                            "name_wake": false,
                            "reply_to": true,
                            "chime.enabled": false,
                            "post_check.enabled": true,
                            "trip.enabled": true,
                            "answer_bots": false,
                            "remember": false,
                            "unchecked": false,
                        },
                    },
                },
                "places": MAX_PLACES,
                "servers": MAX_SERVERS,
            })
        })
        .clone()
}

pub fn connect_settings(block: &Value) -> Option<(String, Vec<u64>, String)> {
    let m = block.as_object()?;
    if m.get("enabled") != Some(&Value::Bool(true)) {
        return None;
    }
    let tok = m.get("token").and_then(Value::as_str).unwrap_or("");
    if tok.is_empty() {
        return None;
    }
    let allowed = parse_ids(m.get("allowed_users"));
    let listen = stored_listen(m.get("listen"));
    let canonical = serde_json::to_string(&listen).unwrap_or_default();
    Some((tok.to_string(), allowed, canonical))
}

fn read_ids_with_junk(value: &Value) -> Option<(Vec<u64>, Vec<usize>)> {
    let items: Vec<Value> = match value {
        Value::String(s) => s
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';'))
            .filter(|p| !p.is_empty())
            .map(|p| Value::String(p.into()))
            .collect(),
        Value::Array(arr) => arr.clone(),
        _ => return None,
    };
    let mut ids = BTreeSet::new();
    let mut junk = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        if let Some(id) = snowflake_u64(item) {
            ids.insert(id);
        } else {
            junk.push(idx + 1);
        }
    }
    Some((ids.into_iter().collect(), junk))
}

fn model_key_valid(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.chars().count() <= 200
        && trimmed
            .chars()
            .all(|ch| ch == ' ' || (!ch.is_whitespace() && !ch.is_control()))
}

fn apply_listen_update(
    stored: Option<&Value>,
    given: &Map<String, Value>,
    saved: &mut Saved,
) -> Result<Value, Refused> {
    let mut block = stored_listen(stored);
    let path = "discord.listen";
    let listen_keys = [
        "enabled",
        "continue_window_s",
        "context_messages",
        "context_max_age_s",
        "nicknames",
        "chime",
        "post_check",
        "public_enabled",
        "public_owner_name",
        "public_budget",
        "never_say",
        "places",
        "servers",
        "never_say_add",
        "clear_never_say",
        "place",
        "server",
    ];
    for key in given.keys() {
        if !listen_keys.contains(&key.as_str()) {
            saved.unread.push(format!("{path}.{key}"));
        }
    }
    if let Some(obj) = block.as_object_mut() {
        for flag in ["enabled", "public_enabled"] {
            if let Some(v) = given.get(flag) {
                if let Some(b) = v.as_bool() {
                    obj.insert(flag.into(), Value::Bool(b));
                } else {
                    saved.unread.push(format!("{path}.{flag}"));
                }
            }
        }
        if let Some(v) = given.get("continue_window_s") {
            match bounded_f64(Some(v), 0.0, 3600.0) {
                Some(n) => {
                    let j = Value::from(n);
                    if number_changed(v, &j) {
                        saved
                            .changed
                            .insert(format!("{path}.continue_window_s"), j.clone());
                    }
                    obj.insert("continue_window_s".into(), j);
                }
                None => saved.unread.push(format!("{path}.continue_window_s")),
            }
        }
        if let Some(v) = given.get("context_messages") {
            match bounded_i64(Some(v), 0, 50) {
                Some(n) => {
                    let j = Value::from(n);
                    if number_changed(v, &j) {
                        saved
                            .changed
                            .insert(format!("{path}.context_messages"), j.clone());
                    }
                    obj.insert("context_messages".into(), j);
                }
                None => saved.unread.push(format!("{path}.context_messages")),
            }
        }
        if let Some(v) = given.get("context_max_age_s") {
            match bounded_f64(Some(v), 60.0, 86400.0) {
                Some(n) => {
                    let j = Value::from(n);
                    if number_changed(v, &j) {
                        saved
                            .changed
                            .insert(format!("{path}.context_max_age_s"), j.clone());
                    }
                    obj.insert("context_max_age_s".into(), j);
                }
                None => saved.unread.push(format!("{path}.context_max_age_s")),
            }
        }
        if let Some(names) = given.get("nicknames") {
            match names {
                Value::String(_) => {
                    obj.insert("nicknames".into(), names.clone());
                }
                Value::Array(arr) => {
                    for (idx, item) in arr.iter().enumerate() {
                        if !item.is_string() {
                            saved.unread.push(format!("{path}.nicknames.{}", idx + 1));
                        }
                    }
                    let all_kept = split_nicknames(Some(names), None);
                    if all_kept.len() > MAX_NICKNAMES {
                        saved.unread.push(format!(
                            "{path}.nicknames (only the first {MAX_NICKNAMES} are read)"
                        ));
                    }
                    obj.insert("nicknames".into(), json!(all_kept));
                }
                _ => saved.unread.push(format!("{path}.nicknames")),
            }
        }
        if let Some(on) = given.get("public_owner_name") {
            if let Some(s) = on.as_str()
                && PUBLIC_OWNER_NAMES.contains(&s)
            {
                obj.insert("public_owner_name".into(), Value::String(s.into()));
            } else {
                saved.unread.push(format!("{path}.public_owner_name"));
            }
        }
        if let Some(pb) = given.get("public_budget") {
            if let Some(pb_map) = pb.as_object() {
                let mut cur = obj
                    .get("public_budget")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                for k in pb_map.keys() {
                    if !matches!(k.as_str(), "per_hour" | "per_day") {
                        saved.unread.push(format!("{path}.public_budget.{k}"));
                    }
                }
                if let Some(v) = pb_map.get("per_hour") {
                    match bounded_i64(Some(v), 1, 1200) {
                        Some(n) => {
                            let j = Value::from(n);
                            if number_changed(v, &j) {
                                saved
                                    .changed
                                    .insert(format!("{path}.public_budget.per_hour"), j.clone());
                            }
                            cur.insert("per_hour".into(), j);
                        }
                        None => saved.unread.push(format!("{path}.public_budget.per_hour")),
                    }
                }
                if let Some(v) = pb_map.get("per_day") {
                    match bounded_i64(Some(v), 1, 10000) {
                        Some(n) => {
                            let j = Value::from(n);
                            if number_changed(v, &j) {
                                saved
                                    .changed
                                    .insert(format!("{path}.public_budget.per_day"), j.clone());
                            }
                            cur.insert("per_day".into(), j);
                        }
                        None => saved.unread.push(format!("{path}.public_budget.per_day")),
                    }
                }
                obj.insert("public_budget".into(), Value::Object(cur));
            } else {
                saved.unread.push(format!("{path}.public_budget"));
            }
        }
        for adv_name in ["chime", "post_check"] {
            if let Some(raw_adv) = given.get(adv_name) {
                let apath = format!("{path}.{adv_name}");
                let Some(amap) = raw_adv.as_object() else {
                    saved.unread.push(apath);
                    continue;
                };
                let mut cur = obj
                    .get(adv_name)
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_else(|| {
                        if adv_name == "chime" {
                            serde_json::to_value(ChimeSettings::default())
                                .ok()
                                .and_then(|v| v.as_object().cloned())
                                .unwrap_or_default()
                        } else {
                            serde_json::to_value(PostCheckSettings::default())
                                .ok()
                                .and_then(|v| v.as_object().cloned())
                                .unwrap_or_default()
                        }
                    });
                if let Some(v) = amap.get("advisor") {
                    let s = v.as_str().map(str::trim).unwrap_or("");
                    if !v.is_string() || !ADVISORS.contains(&s) {
                        return Err(Refused::new(
                            format!("{apath}.advisor"),
                            format!("Unknown advisor “{}”. Choose never, brain or decide.", s),
                        ));
                    }
                    cur.insert("advisor".into(), Value::String(s.into()));
                }
                if let Some(v) = amap.get("advisor_model") {
                    let Some(s) = v.as_str() else {
                        return Err(Refused::new(
                            format!("{apath}.advisor_model"),
                            MODEL_REFUSED,
                        ));
                    };
                    if !model_key_valid(s) {
                        return Err(Refused::new(
                            format!("{apath}.advisor_model"),
                            MODEL_REFUSED,
                        ));
                    }
                    cur.insert("advisor_model".into(), Value::String(s.trim().into()));
                }
                if let Some(v) = amap.get("advisor_url") {
                    let s = v.as_str().map(|x| x.trim().trim_end_matches('/'));
                    let problem = match s {
                        None => ADDRESS_SHAPE,
                        Some(u) => advisor_url_problem(u),
                    };
                    if !problem.is_empty() {
                        return Err(Refused::new(format!("{apath}.advisor_url"), problem));
                    }
                    cur.insert("advisor_url".into(), Value::String(s.unwrap_or("").into()));
                }
                if let Some(v) = amap.get("advisor_remote") {
                    if let Some(b) = v.as_bool() {
                        cur.insert("advisor_remote".into(), Value::Bool(b));
                    } else {
                        saved.unread.push(format!("{apath}.advisor_remote"));
                    }
                }
                if (amap.contains_key("advisor_url") || amap.contains_key("advisor_remote"))
                    && let Some(u) = cur.get("advisor_url").and_then(Value::as_str)
                    && !u.is_empty()
                    && !on_this_pc(u)
                    && cur.get("advisor_remote") != Some(&Value::Bool(true))
                {
                    let host = Url::parse(u)
                        .ok()
                        .and_then(|p| p.host_str().map(String::from))
                        .unwrap_or_default();
                    return Err(Refused::new(
                        format!("{apath}.advisor_url"),
                        format!(
                            "{host} is not this PC. Send advisor_remote: true with it to allow it."
                        ),
                    ));
                }
                if let Some(v) = amap.get("advisor_timeout_s") {
                    if v.is_null() {
                        cur.remove("advisor_timeout_s");
                    } else if let Some(n) = bounded_f64(Some(v), 0.1, 30.0) {
                        let j = Value::from(n);
                        if number_changed(v, &j) {
                            saved
                                .changed
                                .insert(format!("{apath}.advisor_timeout_s"), j.clone());
                        }
                        cur.insert("advisor_timeout_s".into(), j);
                    } else {
                        saved.unread.push(format!("{apath}.advisor_timeout_s"));
                    }
                }
                if adv_name == "chime" {
                    if let Some(v) = amap.get("enabled") {
                        if let Some(b) = v.as_bool() {
                            cur.insert("enabled".into(), Value::Bool(b));
                        } else {
                            saved.unread.push(format!("{apath}.enabled"));
                        }
                    }
                    if let Some(v) = amap.get("eagerness") {
                        match bounded_f64(Some(v), 0.0, 1.0) {
                            Some(n) => {
                                let j = Value::from(n);
                                if number_changed(v, &j) {
                                    saved
                                        .changed
                                        .insert(format!("{apath}.eagerness"), j.clone());
                                }
                                cur.insert("eagerness".into(), j);
                            }
                            None => saved.unread.push(format!("{apath}.eagerness")),
                        }
                    }
                    if let Some(v) = amap.get("cooldown_s") {
                        match bounded_f64(Some(v), 0.0, 86400.0) {
                            Some(n) => {
                                let j = Value::from(n);
                                if number_changed(v, &j) {
                                    saved
                                        .changed
                                        .insert(format!("{apath}.cooldown_s"), j.clone());
                                }
                                cur.insert("cooldown_s".into(), j);
                            }
                            None => saved.unread.push(format!("{apath}.cooldown_s")),
                        }
                    }
                    if let Some(v) = amap.get("per_hour") {
                        match bounded_i64(Some(v), 0, 60) {
                            Some(n) => {
                                let j = Value::from(n);
                                if number_changed(v, &j) {
                                    saved.changed.insert(format!("{apath}.per_hour"), j.clone());
                                }
                                cur.insert("per_hour".into(), j);
                            }
                            None => saved.unread.push(format!("{apath}.per_hour")),
                        }
                    }
                    if let Some(v) = amap.get("asks_per_hour") {
                        match bounded_i64(Some(v), 0, 600) {
                            Some(n) => {
                                let j = Value::from(n);
                                if number_changed(v, &j) {
                                    saved
                                        .changed
                                        .insert(format!("{apath}.asks_per_hour"), j.clone());
                                }
                                cur.insert("asks_per_hour".into(), j);
                            }
                            None => saved.unread.push(format!("{apath}.asks_per_hour")),
                        }
                    }
                    if let Some(tw) = amap.get("eagerness_toward") {
                        if let Some(tmap) = tw.as_object() {
                            for n in unread_toward(tmap) {
                                saved.unread.push(format!("{apath}.eagerness_toward.{n}"));
                            }
                            cur.insert(
                                "eagerness_toward".into(),
                                serde_json::to_value(clean_eagerness_toward(Some(tw)))
                                    .unwrap_or_else(|_| json!({})),
                            );
                        } else {
                            saved.unread.push(format!("{apath}.eagerness_toward"));
                        }
                    }
                } else if let Some(v) = amap.get("caution") {
                    match bounded_f64(Some(v), 0.0, 1.0) {
                        Some(n) => {
                            let j = Value::from(n);
                            if number_changed(v, &j) {
                                saved.changed.insert(format!("{apath}.caution"), j.clone());
                            }
                            cur.insert("caution".into(), j);
                        }
                        None => saved.unread.push(format!("{apath}.caution")),
                    }
                }
                obj.insert(adv_name.into(), Value::Object(cur));
            }
        }
        if given.contains_key("never_say")
            || given.contains_key("never_say_add")
            || given.contains_key("clear_never_say")
        {
            let mut entries: Vec<String> = obj
                .get("never_say")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect();
            let mut added_count = 0usize;
            let mut not_added = Vec::new();
            if let Some(clr) = given.get("clear_never_say") {
                if clr == &Value::Bool(true) {
                    entries.clear();
                } else if clr != &Value::Bool(false) {
                    saved.unread.push(format!("{path}.clear_never_say"));
                }
            }
            if let Some(whole) = given.get("never_say") {
                if let Some(arr) = whole.as_array() {
                    let kept = crate::text::never_say_entries(Some(whole));
                    if !arr.is_empty() && kept.is_empty() {
                        return Err(Refused::new(
                            format!("{path}.never_say"),
                            "None of the entries can be kept: too short.",
                        ));
                    }
                    for (idx, item) in arr.iter().enumerate() {
                        if crate::text::never_say_entry_check(item).is_empty() {
                            saved.unread.push(format!("{path}.never_say.{}", idx + 1));
                        }
                    }
                    added_count += kept.len();
                    entries = kept;
                } else {
                    saved.unread.push(format!("{path}.never_say"));
                }
            }
            if let Some(add_raw) = given.get("never_say_add") {
                if let Some(arr) = add_raw.as_array() {
                    let mut typed = Vec::new();
                    let mut short = Vec::new();
                    for (idx, item) in arr.iter().enumerate() {
                        if let Some(s) = item.as_str() {
                            if !s.trim().is_empty() {
                                let clean = crate::text::never_say_entry_str(s);
                                if clean.is_empty() {
                                    short.push(idx + 1);
                                } else {
                                    typed.push((idx + 1, clean));
                                }
                            }
                        } else {
                            saved
                                .unread
                                .push(format!("{path}.never_say_add.{}", idx + 1));
                        }
                    }
                    if !short.is_empty() {
                        return Err(Refused::new(
                            format!("{path}.never_say_add"),
                            format!(
                                "Line(s) too short: at least {NEVER_SAY_MIN_CHARS} characters ({NEVER_SAY_MIN_CHARS_CJK} in Chinese, Japanese or Korean)."
                            ),
                        ));
                    }
                    let mut keys: BTreeSet<String> =
                        entries.iter().map(|e| crate::text::said_key(e)).collect();
                    let mut to_append = Vec::new();
                    for (pos, line) in typed {
                        let k = crate::text::said_key(&line);
                        if keys.contains(&k) {
                            not_added.push(pos);
                            continue;
                        }
                        keys.insert(k);
                        to_append.push(line);
                    }
                    if entries.len() + to_append.len() > MAX_NEVER_SAY {
                        let room = MAX_NEVER_SAY.saturating_sub(entries.len());
                        return Err(Refused::new(
                            format!("{path}.never_say_add"),
                            format!(
                                "The list holds {MAX_NEVER_SAY} entries. {} saved, so {} fit.",
                                entries.len(),
                                room
                            ),
                        ));
                    }
                    added_count += to_append.len();
                    entries.extend(to_append);
                } else {
                    saved.unread.push(format!("{path}.never_say_add"));
                }
            }
            obj.insert("never_say".into(), json!(entries));
            saved.never_say = Some(json!({
                "added": added_count,
                "total": entries.len(),
                "not_added": not_added,
            }));
        }
        if let Some(whole_places) = given.get("places") {
            if whole_places.is_object() {
                let sp = stored_places(Some(whole_places));
                obj.insert(
                    "places".into(),
                    serde_json::to_value(sp).unwrap_or_else(|_| json!({})),
                );
            } else {
                saved.unread.push(format!("{path}.places"));
            }
        }
        if let Some(whole_servers) = given.get("servers") {
            if whole_servers.is_object() {
                let ss = stored_servers(Some(whole_servers));
                obj.insert(
                    "servers".into(),
                    serde_json::to_value(ss).unwrap_or_else(|_| json!({})),
                );
            } else {
                saved.unread.push(format!("{path}.servers"));
            }
        }
        for (verb, field, most, noun) in [
            ("place", "places", MAX_PLACES, "channel"),
            ("server", "servers", MAX_SERVERS, "server"),
        ] {
            if let Some(patch_val) = given.get(verb) {
                let Some(patch) = patch_val.as_object() else {
                    saved.unread.push(format!("{path}.{verb}"));
                    continue;
                };
                let mut current: BTreeMap<String, Value> = if field == "places" {
                    stored_places(obj.get(field))
                } else {
                    stored_servers(obj.get(field))
                };
                for (key, entry) in patch {
                    let Some(ident) = snowflake_str(key) else {
                        return Err(Refused::new(
                            format!("{path}.{verb}.{key}"),
                            format!("A {noun} id is digits only."),
                        ));
                    };
                    if entry.is_null() {
                        current.remove(&ident);
                        continue;
                    }
                    if !entry.is_object() {
                        saved.unread.push(format!("{path}.{verb}.{ident}"));
                        continue;
                    }
                    let one = json!({ &ident: entry });
                    let cleaned = if field == "places" {
                        stored_places(Some(&one))
                    } else {
                        stored_servers(Some(&one))
                    };
                    if let Some(val) = cleaned.get(&ident) {
                        current.insert(ident, val.clone());
                    }
                }
                if current.len() > most {
                    return Err(Refused::new(
                        format!("{path}.{verb}"),
                        format!("She keeps rules for at most {most} {noun}s."),
                    ));
                }
                obj.insert(
                    field.into(),
                    serde_json::to_value(current).unwrap_or_else(|_| json!({})),
                );
            }
        }
    }
    Ok(stored_listen(Some(&block)))
}

/// Apply a partial PATCH from Setup page or scripts atomically (`Err(Refused)` leaves everything unchanged).
pub fn apply_save(cfg: &Value, update: &Value, known_bots: &[u64]) -> Result<Saved, Refused> {
    let Some(upd_map) = update.as_object() else {
        return Err(Refused::new("", "A JSON object is required."));
    };
    let mut saved = Saved::new(cfg.clone());
    for key in upd_map.keys() {
        if !PLATFORMS.contains(&key.as_str()) && key != "sfx_emoji" {
            saved.unread.push(key.clone());
        }
    }
    if let Some(sfx) = upd_map.get("sfx_emoji") {
        if let Some(b) = sfx.as_bool() {
            if let Some(cm) = saved.cfg.as_object_mut() {
                cm.insert("sfx_emoji".into(), Value::Bool(b));
            }
        } else {
            saved.unread.push("sfx_emoji".into());
        }
    }
    for platform in PLATFORMS {
        let Some(raw_block) = upd_map.get(platform) else {
            continue;
        };
        let Some(block) = raw_block.as_object() else {
            saved.unread.push(platform.into());
            continue;
        };
        let allowed_keys: &[&str] = if platform == "discord" {
            &[
                "enabled",
                "token",
                "clear_token",
                "allowed_users",
                "owner",
                "listen",
                "reopen",
                "reconnect",
            ]
        } else {
            &["enabled", "token", "clear_token", "allowed_users"]
        };
        for k in block.keys() {
            if !allowed_keys.contains(&k.as_str()) {
                saved.unread.push(format!("{platform}.{k}"));
            }
        }
        let prev_owner = if platform == "discord" {
            owner_id(&saved.cfg, known_bots)
        } else {
            String::new()
        };

        let Some(mut target) = saved.cfg.get(platform).and_then(Value::as_object).cloned() else {
            continue;
        };
        if let Some(v) = block.get("enabled") {
            if let Some(b) = v.as_bool() {
                target.insert("enabled".into(), Value::Bool(b));
            } else {
                saved.unread.push(format!("{platform}.enabled"));
            }
        }
        if let Some(v) = block.get("allowed_users") {
            match read_ids_with_junk(v) {
                Some((ids, junk)) => {
                    target.insert("allowed_users".into(), json!(ids));
                    for j in junk {
                        saved.unread.push(format!("{platform}.allowed_users.{j}"));
                    }
                }
                None => saved.unread.push(format!("{platform}.allowed_users")),
            }
        }
        if let Some(tok_val) = block.get("token") {
            if let Some(s) = tok_val.as_str() {
                let t = s.trim();
                if !t.is_empty() {
                    target.insert("token".into(), Value::String(t.into()));
                }
            } else if !tok_val.is_null() {
                saved.unread.push(format!("{platform}.token"));
            }
        }
        if let Some(clr) = block.get("clear_token") {
            if clr == &Value::Bool(true) {
                target.insert("token".into(), Value::String(String::new()));
            } else if clr != &Value::Bool(false) {
                saved.unread.push(format!("{platform}.clear_token"));
            }
        }

        if platform == "discord" {
            if let Some(owner_raw) = block.get("owner") {
                if owner_raw.is_null() {
                    target.remove("owner");
                } else {
                    let s = match owner_raw {
                        Value::Bool(_) => None,
                        Value::String(x) => Some(x.trim().to_string()),
                        Value::Number(n) => n.as_u64().map(|u| u.to_string()),
                        _ => None,
                    };
                    match s {
                        None => return Err(Refused::new("discord.owner", OWNER_REFUSED)),
                        Some(ref text) if text.is_empty() => {
                            target.remove("owner");
                        }
                        Some(ref text) => {
                            let Some(norm) = snowflake_str(text) else {
                                return Err(Refused::new("discord.owner", OWNER_REFUSED));
                            };
                            target.insert("owner".into(), Value::String(norm));
                        }
                    }
                }
            } else if block.contains_key("allowed_users")
                && target.get("owner").is_none()
                && !prev_owner.is_empty()
                && let Ok(prev_u64) = prev_owner.parse::<u64>()
            {
                let cur_ids = parse_ids(target.get("allowed_users"));
                if cur_ids.contains(&prev_u64)
                    && owner_id(&json!({"discord": target}), known_bots) != prev_owner
                {
                    target.insert("owner".into(), Value::String(prev_owner));
                }
            }
            if let Some(o_str) = target
                .get("owner")
                .and_then(Value::as_str)
                .map(String::from)
                && let Ok(o_u64) = o_str.parse::<u64>()
                && (block.contains_key("owner") || block.contains_key("allowed_users"))
            {
                let mut ids: BTreeSet<u64> =
                    parse_ids(target.get("allowed_users")).into_iter().collect();
                ids.insert(o_u64);
                target.insert(
                    "allowed_users".into(),
                    json!(ids.into_iter().collect::<Vec<_>>()),
                );
            }
            if let Some(reopen_val) = block.get("reopen") {
                let Some(arr) = reopen_val.as_array() else {
                    return Err(Refused::new(
                        "discord.reopen",
                        "A channel id is digits only.",
                    ));
                };
                let mut seen = BTreeSet::new();
                let mut out = Vec::new();
                for item in arr {
                    let Some(id) = snowflake_val(item) else {
                        return Err(Refused::new(
                            "discord.reopen",
                            "A channel id is digits only.",
                        ));
                    };
                    if seen.insert(id.clone()) {
                        out.push(id);
                    }
                }
                saved.reopen = out;
            }
            if let Some(reconn) = block.get("reconnect") {
                if reconn == &Value::Bool(true) {
                    saved.reconnect = true;
                } else if reconn != &Value::Bool(false) {
                    saved.unread.push("discord.reconnect".into());
                }
            }
            if let Some(listen_val) = block.get("listen") {
                if let Some(lmap) = listen_val.as_object() {
                    let next_listen = apply_listen_update(target.get("listen"), lmap, &mut saved)?;
                    target.insert("listen".into(), next_listen);
                } else {
                    saved.unread.push("discord.listen".into());
                }
            }
        }
        if target
            .get("token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            target.insert("enabled".into(), Value::Bool(false));
        }
        if let Some(cfg_map) = saved.cfg.as_object_mut() {
            cfg_map.insert(platform.into(), Value::Object(target));
        }
    }
    Ok(saved)
}

pub fn apply_update(cfg: &Value, update: &Value, known_bots: &[u64]) -> Result<Value, Refused> {
    apply_save(cfg, update, known_bots).map(|s| s.cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_load_apply_and_atomic_save_0600() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("messengers.json");
        let empty = load_config(&path);
        assert_eq!(empty["discord"]["enabled"], false);

        let mut cfg = default_config();
        cfg["discord"]["token"] = Value::String("tok-saved-1234".into());
        cfg["discord"]["enabled"] = Value::Bool(true);
        cfg["discord"]["allowed_users"] = json!([1]);
        let updated = apply_update(
            &cfg,
            &json!({"discord": {"token": "", "allowed_users": "5, 6", "enabled": true}}),
            &[],
        )
        .expect("update");
        assert_eq!(updated["discord"]["token"], "tok-saved-1234");
        assert_eq!(updated["discord"]["allowed_users"], json!([5, 6]));

        let view = public_view(&updated, &[]);
        assert_eq!(view["discord"]["token_hint"], "…1234");
        assert!(!view.to_string().contains("tok-saved-1234"));

        save_config(&updated, &path).expect("save");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert_eq!(load_config(&path), updated);
    }
}
