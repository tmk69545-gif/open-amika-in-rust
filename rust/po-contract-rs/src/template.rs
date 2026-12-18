//! Template placeholder and vocabulary validation (`po_contract.py:1426-1542`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::emotion::{REGISTERS, SFX_NAMES, register_emotions};

pub const DYNAMIC_START: &str = "daily_context";
pub const TSUNDERE_EXAMPLE: &str = r#"[casual_shy]"才、才没有在意你说的话。""#;

const DEEP_REQUIRED: &[&str] = &[
    "recent_mood",
    "current_action",
    "relationship_context",
    "communication_style",
    "daily_context",
    "current_scene",
    "current_time",
    "memories_block",
    "conversation_history",
    "pending_mind",
    "blurt_block",
    "say_marker",
    "deep_instruction",
    "language_line",
];
const DEEP_OPTIONAL: &[&str] = &["danmaku_picks", "video_view", "user_name", "city"];
const SURFACE_REQUIRED: &[&str] = &[
    "recent_mood",
    "current_action",
    "relationship_context",
    "communication_style",
    "daily_context",
    "current_scene",
    "current_time",
    "memories_block",
    "conversation_history",
    "detected_lang",
];
const SURFACE_OPTIONAL: &[&str] = &["video_view", "user_name", "city"];
const THINKING_REQUIRED: &[&str] = &[
    "recent_mood",
    "current_action",
    "relationship_context",
    "communication_style",
    "daily_context",
    "current_scene",
    "current_time",
    "memories_block",
    "thinking_history",
    "deep_request",
];
const THINKING_OPTIONAL: &[&str] = &["user_name", "city"];

static PLACEHOLDER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([a-z_]+)\}").unwrap());
static VOCAB_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*(polite|casual|serious|intimate|whisper)\s*[:：]\s*([a-z_ ]+?)\s*$")
        .unwrap()
});
static RECALL_WORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\brecall\b").unwrap());

static KNOWN_PLACEHOLDERS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    let mut set = HashSet::new();
    for s in DEEP_REQUIRED
        .iter()
        .chain(DEEP_OPTIONAL)
        .chain(SURFACE_REQUIRED)
        .chain(SURFACE_OPTIONAL)
        .chain(THINKING_REQUIRED)
        .chain(&["weekday", "weekday_yesterday", "local_time"])
    {
        set.insert(*s);
    }
    set
});

fn order_pairs(kind: &str) -> Vec<(&'static str, &'static str)> {
    let mut out = vec![
        ("recent_mood", "daily_context"),
        ("current_action", "daily_context"),
        ("relationship_context", "daily_context"),
        ("communication_style", "daily_context"),
        ("daily_context", "current_scene"),
        ("current_scene", "current_time"),
    ];
    match kind {
        "deep" => out.extend([
            ("current_time", "conversation_history"),
            ("conversation_history", "memories_block"),
            ("memories_block", "pending_mind"),
            ("pending_mind", "blurt_block"),
            ("blurt_block", "say_marker"),
            ("say_marker", "deep_instruction"),
            ("deep_instruction", "language_line"),
        ]),
        "surface" => out.extend([
            ("current_time", "conversation_history"),
            ("conversation_history", "memories_block"),
            ("memories_block", "detected_lang"),
        ]),
        "thinking" => out.extend([
            ("current_time", "thinking_history"),
            ("thinking_history", "memories_block"),
            ("memories_block", "deep_request"),
        ]),
        _ => {}
    }
    out
}

pub fn check_template(kind: &str, text: &str) -> Vec<String> {
    let (req, opt): (&[&str], &[&str]) = match kind {
        "deep" => (DEEP_REQUIRED, DEEP_OPTIONAL),
        "surface" => (SURFACE_REQUIRED, SURFACE_OPTIONAL),
        "thinking" => (THINKING_REQUIRED, THINKING_OPTIONAL),
        _ => return vec![format!("unknown template kind: {kind}")],
    };
    let mut problems = Vec::new();
    if text.starts_with('\u{feff}') {
        problems.push("file starts with a UTF-8 BOM".into());
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    for caps in PLACEHOLDER_RE.captures_iter(text) {
        *counts.entry(caps[1].to_string()).or_insert(0) += 1;
    }
    for &n in req {
        match counts.get(n).copied().unwrap_or(0) {
            0 => problems.push(format!("missing placeholder {{{n}}}")),
            1 => {}
            c => problems.push(format!("placeholder {{{n}}} appears {c} times")),
        }
    }
    for n in counts.keys() {
        if !req.contains(&n.as_str()) && !opt.contains(&n.as_str()) {
            problems.push(format!("unknown placeholder {{{n}}}"));
        }
    }
    let pos: HashMap<&str, usize> = counts
        .keys()
        .filter_map(|n| text.find(&format!("{{{n}}}")).map(|idx| (n.as_str(), idx)))
        .collect();
    for (a, b) in order_pairs(kind) {
        if let (Some(&pa), Some(&pb)) = (pos.get(a), pos.get(b))
            && pa > pb
        {
            problems.push(format!("{{{a}}} must come before {{{b}}}"));
        }
    }
    if matches!(kind, "deep" | "surface") {
        let mut vocab: HashMap<String, BTreeSet<String>> = HashMap::new();
        for caps in VOCAB_LINE_RE.captures_iter(text) {
            let set = caps[2].split_whitespace().map(str::to_string).collect();
            vocab.insert(caps[1].to_string(), set);
        }
        for &r in &REGISTERS {
            let expected: BTreeSet<String> =
                register_emotions(r).iter().map(|s| (*s).into()).collect();
            match vocab.get(r) {
                None => problems.push(format!(
                    "no emotion vocabulary line for register {r} (expected `{r}: ...`)"
                )),
                Some(got) if got != &expected => {
                    let extra: Vec<String> = got.difference(&expected).cloned().collect();
                    let missing: Vec<String> = expected.difference(got).cloned().collect();
                    problems.push(format!(
                        "emotion vocabulary for {r} differs: extra={extra:?} missing={missing:?}"
                    ));
                }
                _ => {}
            }
        }
        for &n in &SFX_NAMES {
            if !text.contains(n) {
                problems.push(format!("sound effect {n} not listed"));
            }
        }
    }
    if kind == "deep" && !text.contains(TSUNDERE_EXAMPLE) {
        problems.push("tsundere format example missing (must stay as in the original)".into());
    }
    if kind == "surface" && RECALL_WORD_RE.is_match(text) {
        problems.push("surface template still mentions recall".into());
    }
    if kind == "deep" && text.contains("[模版]") {
        problems.push(
            "deep template still contains a literal [模版] line (use {deep_instruction})".into(),
        );
    }
    problems
}

pub fn leftover_placeholders(filled: &str) -> Vec<String> {
    let mut set = BTreeSet::new();
    for caps in PLACEHOLDER_RE.captures_iter(filled) {
        let name = &caps[1];
        if KNOWN_PLACEHOLDERS.contains(name) {
            set.insert(name.to_string());
        }
    }
    set.into_iter().collect()
}

pub fn split_static(template: &str) -> (&str, &str) {
    let needle = format!("{{{DYNAMIC_START}}}");
    match template.find(&needle) {
        Some(idx) => (&template[..idx], &template[idx..]),
        None => (template, ""),
    }
}

pub fn read_text_bom(path: &Path) -> std::io::Result<String> {
    let s = fs::read_to_string(path)?;
    Ok(s.strip_prefix('\u{feff}').unwrap_or(&s).to_string())
}

pub fn check_template_dir(folder: &Path) -> HashMap<String, Vec<String>> {
    let mut out = HashMap::new();
    for (kind, name) in [
        ("deep", "例子.txt"),
        ("surface", "表层.txt"),
        ("thinking", "思考.txt"),
    ] {
        let p = folder.join(name);
        match fs::read_to_string(&p) {
            Ok(text) => out.insert(name.into(), check_template(kind, &text)),
            Err(_) => out.insert(name.into(), vec![format!("missing file {}", p.display())]),
        };
    }
    out
}
