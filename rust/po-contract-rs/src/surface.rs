//! Surface turn field parser (`po_contract.py:1141-1198`).

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::deep::sanitize_speech;
use crate::emotion::resolve_emotion;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SurfaceTurn {
    pub status: String,
    pub tone_raw: String,
    pub tone: String,
    pub mode: String,
    pub reply: String,
    pub speak_filler: bool,
}

static FIELD_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(status|tone|mode|reply|recall)\s*[:：][ \t]*(.*?)\s*$").unwrap()
});
static TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[\s*([A-Za-z][A-Za-z_\- ,]*?)\s*(?:\d+(?:\.\d+)?\s*)?\]").unwrap()
});
static WHITESPACE_UNDER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\s_]+").unwrap());

pub fn norm_status(s: &str) -> String {
    let t = s.trim().to_lowercase();
    if t.is_empty() {
        return "ok".into();
    }
    if t.contains("unfin") || t.contains("没说完") || t.contains("half") {
        return "unfinished".into();
    }
    if (t.contains("not") && t.contains("me"))
        || t.contains("不是")
        || t.contains("别人")
        || t.contains("杂音")
    {
        return "not-for-me".into();
    }
    "ok".into()
}

pub fn norm_mode(s: &str, reply: &str, status: &str) -> String {
    let t = WHITESPACE_UNDER_RE
        .replace_all(&s.to_lowercase(), "")
        .into_owned();
    let mut mode = if t.contains("think") && t.contains("say") {
        "say+think"
    } else if t.contains("think") {
        "think"
    } else if t.contains("say") || !reply.is_empty() {
        "say"
    } else if status == "ok" {
        "think"
    } else {
        "say"
    };
    if mode == "say" && reply.is_empty() && status == "ok" {
        mode = "think";
    }
    mode.to_string()
}

pub fn parse_surface(raw: &str) -> SurfaceTurn {
    let mut fields: HashMap<String, String> = HashMap::new();
    let mut first_free_line = String::new();
    for line in raw.lines() {
        if let Some(caps) = FIELD_LINE_RE.captures(line) {
            let key = caps[1].to_lowercase();
            fields
                .entry(key)
                .or_insert_with(|| caps[2].trim().to_string());
        } else {
            let trimmed = line.trim();
            let full_tag = TAG_RE
                .find(trimmed)
                .is_some_and(|m| m.start() == 0 && m.end() == trimmed.len());
            if first_free_line.is_empty() && !trimmed.is_empty() && !full_tag {
                first_free_line = trimmed.to_string();
            }
        }
    }
    let reply_raw = fields
        .get("reply")
        .cloned()
        .unwrap_or_else(|| first_free_line.clone());
    let reply = sanitize_speech(&reply_raw);
    let tone_raw = fields.get("tone").cloned().unwrap_or_default();
    let status = norm_status(fields.get("status").map_or("", String::as_str));
    let mode = norm_mode(
        fields.get("mode").map_or("", String::as_str),
        &reply,
        &status,
    );
    let speak_filler = !reply.is_empty();
    SurfaceTurn {
        status,
        tone: resolve_emotion(Some(&tone_raw)),
        tone_raw,
        mode,
        reply,
        speak_filler,
    }
}
