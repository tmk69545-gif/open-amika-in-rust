//! Deep reply parsing, speech sanitization, section labels, and repeat-filter integration (`po_contract.py:199-1140`).

use std::sync::LazyLock;

use fancy_regex::Regex as FancyRegex;
use regex::Regex;
use unicode_general_category::{GeneralCategory, get_general_category};

use crate::emotion::{
    ANY_SFX_LIKE_RE, CONTINUE_RE, DEFAULT_EMOTION, HELP_RE, resolve_emotion, strip_controls,
    strip_sfx,
};
use crate::lang::lang_counts;
use crate::repeat::{
    FENCE_RE, SENTENCE_DONE_RE, cut_echo, dedupe_echo_only, echo_remainder, lead_tags_len,
    repeat_filter_on, whole_repeat,
};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SpeechSegment {
    pub text: String,
    pub tone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DeepExtraction {
    pub segments: Vec<SpeechSegment>,
    pub speech: String,
    pub thought: String,
    pub needs_help: bool,
    pub wants_continue: bool,
}

static TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[\s*([A-Za-z][A-Za-z_\- ,]*?)\s*(?:\d+(?:\.\d+)?\s*)?\]").unwrap()
});
static TAGGED_QUOTE_RE: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegex::new(
        r#"(?s)\[\s*([A-Za-z][A-Za-z_\- ,]*?)\s*(?:\d+(?:\.\d+)?\s*)?\]\s*[:：]?\s*(?:[“"](?P<b1>.*?)(?:[”"]|(?=\s*\[[A-Za-z][A-Za-z_\- ,]*?\s*(?:\d+(?:\.\d+)?\s*)?\])|\z)|「(?P<b2>.*?)(?:」|(?=\s*\[[A-Za-z][A-Za-z_\- ,]*?\s*(?:\d+(?:\.\d+)?\s*)?\])|\z)|『(?P<b3>.*?)(?:』|(?=\s*\[[A-Za-z][A-Za-z_\- ,]*?\s*(?:\d+(?:\.\d+)?\s*)?\])|\z))"#,
    )
    .unwrap()
});
static TAGGED_BARE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[\s*([A-Za-z][A-Za-z_\- ,]*?)\s*(?:\d+(?:\.\d+)?\s*)?\][ \t]*[:：]?[ \t]*([^\n“\x22「『\[【（(][^\n]*)").unwrap()
});
pub static THINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"我(?:心想|反思|思考)[:：]").unwrap());
static SAY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"我(?:接着)?[说說][:：]").unwrap());
static LANG_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*[（(]\s*(?:中文|日本語|日语|English|英文|英语)\s*[）)]\s*").unwrap()
});
static MD_SPAN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[*＊]{1,2}([^*＊\n]{1,120})[*＊]{1,2}").unwrap());
static LITERAL_NL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\n").unwrap());
static QUOTE_STRIP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[“”"「」『』]"#).unwrap());
static SEPARATOR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\s\-—–_=~·]*$").unwrap());
static PUNCT_ONLY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\s,，.。、!！?？…—\-~～:：;；]*$").unwrap());
static SPOKEN_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\[[^\]\n]+\]\s*["“]"#).unwrap());

const OPEN_QUOTES: &str = "“\"「『";
const LABEL_WRAP: &[char] = &[
    ' ', '\t', '(', ')', '（', '）', '<', '>', '＜', '＞', '《', '》', '〈', '〉', '[', ']', '［',
    '］', '*', '＊', '_', '＿', '#', '＃', '-', '—', '–', '=', '|', '｜', '·', '•', '\'', '‘', '’',
    '"', '“', '”', '「', '」', '『', '』',
];

fn quote_close_chars(open: char) -> &'static [char] {
    match open {
        '“' | '"' => &['”', '"'],
        '「' => &['」'],
        '『' => &['』'],
        _ => &[],
    }
}

pub fn norm_for_match(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|&ch| {
            !matches!(
                get_general_category(ch),
                GeneralCategory::ConnectorPunctuation
                    | GeneralCategory::DashPunctuation
                    | GeneralCategory::OpenPunctuation
                    | GeneralCategory::ClosePunctuation
                    | GeneralCategory::InitialPunctuation
                    | GeneralCategory::FinalPunctuation
                    | GeneralCategory::OtherPunctuation
                    | GeneralCategory::MathSymbol
                    | GeneralCategory::CurrencySymbol
                    | GeneralCategory::ModifierSymbol
                    | GeneralCategory::OtherSymbol
                    | GeneralCategory::SpaceSeparator
                    | GeneralCategory::LineSeparator
                    | GeneralCategory::ParagraphSeparator
            )
        })
        .collect()
}

pub fn sanitize_speech(text: &str) -> String {
    let mut t = LANG_TAG_RE.replace(text, "").into_owned();
    t = strip_controls(&t);
    t = MD_SPAN_RE
        .replace_all(&t, |caps: &regex::Captures<'_>| {
            let inner = caps[1].trim();
            let (han, _, latin) = lang_counts(inner);
            if han > 0 && latin == 0 && inner.chars().count() <= 12 {
                " ".to_string()
            } else {
                inner.to_string()
            }
        })
        .into_owned();
    t = LITERAL_NL_RE.replace_all(&t, " ").into_owned();
    t = TAG_RE.replace_all(&t, " ").into_owned();
    t = QUOTE_STRIP_RE.replace_all(&t, "").into_owned();
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_combining_mark(ch: char) -> bool {
    matches!(
        get_general_category(ch),
        GeneralCategory::NonspacingMark
            | GeneralCategory::SpacingMark
            | GeneralCategory::EnclosingMark
    )
}

fn only_words(text: &str) -> bool {
    text.chars()
        .all(|ch| ch.is_alphabetic() || ch.is_whitespace() || is_combining_mark(ch))
}

fn section_label_kind(norm: &str) -> Option<(&'static str, bool)> {
    match norm {
        "speech" | "dialogue" | "spoken" | "说的话" | "台词" | "对白" => {
            Some(("speech", true))
        }
        "say" | "says" | "reply" | "说话" | "回复" => Some(("speech", false)),
        "thought" | "thoughts" | "think" | "thinking" | "innerthought" | "innerspeech"
        | "innermonologue" | "心想" | "我心想" | "想法" | "内心" | "心理" | "内心独白" | "思考" => {
            Some(("thought", false))
        }
        "action" | "actions" | "stagedirection" | "stagedirections" | "narration" | "动作"
        | "旁白" | "神态" | "表情" => Some(("action", false)),
        _ => None,
    }
}

pub fn section_label(text: &str) -> Option<(&'static str, bool)> {
    let mut t = text.trim_matches(LABEL_WRAP);
    let colon = t.ends_with([':', '：']);
    if colon {
        t = t[..t.len() - t.chars().last().map_or(0, char::len_utf8)].trim_matches(LABEL_WRAP);
    }
    if t.is_empty() || !only_words(t) {
        return None;
    }
    let norm = norm_for_match(t);
    section_label_kind(&norm).map(|(kind, lone)| (kind, colon || lone))
}

pub fn settled(speech: &str) -> &str {
    const UNSETTLED: &[(&str, Option<&str>, usize)] = &[
        ("【", Some("】"), 32),
        ("[", Some("]"), 32),
        ("(", Some(")"), 32),
        ("（", Some("）"), 32),
        ("*", None, 122),
        ("＊", None, 122),
    ];
    let mut cut = speech.len();
    for &(opener, closer, reach) in UNSETTLED {
        if let Some(k) = speech.rfind(opener)
            && speech[k..].chars().count() <= reach
            && closer.is_none_or(|c| !speech[k..].contains(c))
        {
            cut = cut.min(k);
        }
    }
    &speech[..cut]
}

fn json_section_kind(norm: &str) -> Option<&'static str> {
    match norm {
        "speech" | "dialogue" | "say" | "reply" | "说的话" | "台词" | "对白" => {
            Some("speech")
        }
        "thought" | "thoughts" | "innerthought" | "innerspeech" | "心想" | "想法" | "内心" => {
            Some("thought")
        }
        "action" | "actions" | "stagedirection" | "动作" | "神态" => Some("action"),
        _ => None,
    }
}

pub fn normalize_deep_raw(raw: &str) -> String {
    let stripped = raw.trim();
    let body = FENCE_RE.replace_all(stripped, "");
    let body = body.trim();
    if !body.starts_with('{') {
        return raw.to_string();
    }
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(body) else {
        return raw.to_string();
    };
    let mut speech_parts = Vec::new();
    let mut thought_parts = Vec::new();
    let mut action_parts = Vec::new();
    for (k, v) in map {
        if let Some(kind) = json_section_kind(&norm_for_match(&k))
            && let Some(s) = v.as_str()
            && !s.trim().is_empty()
        {
            match kind {
                "speech" => speech_parts.push(s.trim().to_string()),
                "thought" => thought_parts.push(s.trim().to_string()),
                _ => action_parts.push(s.trim().to_string()),
            }
        }
    }
    if speech_parts.is_empty() && thought_parts.is_empty() && action_parts.is_empty() {
        return raw.to_string();
    }
    let mut speech = speech_parts.join("\n");
    if !speech.is_empty() && !SPOKEN_TAG_RE.is_match(&speech) {
        speech = format!("[{DEFAULT_EMOTION}]\"{speech}\"");
    }
    thought_parts.extend(action_parts);
    let thought = thought_parts.join("");
    if thought.is_empty() {
        speech
    } else if speech.is_empty() {
        format!("我心想：{thought}")
    } else {
        format!("{speech}\n\n我心想：{thought}")
    }
}

fn line_prefix_is_clear(masked: &str, line_start: usize, i: usize) -> bool {
    let p = &masked[line_start..i];
    let p = SAY_RE.replace_all(p, "");
    let p = ANY_SFX_LIKE_RE.replace_all(&p, "");
    PUNCT_ONLY_RE.is_match(&p)
}

fn mask_span(bytes: &mut [u8], start: usize, end: usize) {
    for b in &mut bytes[start..end] {
        if *b != b'\n' {
            *b = b' ';
        }
    }
}

#[derive(Clone)]
struct FoundSeg {
    start: usize,
    text: String,
    tone: String,
}

pub fn extract_deep(raw: &str, blurt: Option<&str>, repeat_filter: Option<bool>) -> DeepExtraction {
    extract_deep_contract(&normalize_deep_raw(raw), blurt, repeat_filter, None)
}

pub fn extract_deep_contract(
    raw: &str,
    blurt: Option<&str>,
    repeat_filter: Option<bool>,
    mut cuts_out: Option<&mut Vec<(String, String)>>,
) -> DeepExtraction {
    let think_match = THINK_RE.find(raw);
    let mut think_pos = think_match.map_or(raw.len(), |m| m.start());
    if let Some(hm) = HELP_RE.find(raw)
        && hm.start() < think_pos
        && !raw[hm.end()..].trim().is_empty()
    {
        think_pos = hm.start();
    }

    let mut found: Vec<FoundSeg> = Vec::new();
    let mut mask = raw.as_bytes().to_vec();

    if let Ok(mut iter) = TAGGED_QUOTE_RE
        .captures_iter(raw)
        .collect::<Result<Vec<_>, _>>()
    {
        for caps in iter.drain(..) {
            let full = caps.get(0).unwrap();
            let body = caps
                .name("b1")
                .or_else(|| caps.name("b2"))
                .or_else(|| caps.name("b3"))
                .map_or("", |m| m.as_str());
            found.push(FoundSeg {
                start: full.start(),
                text: sanitize_speech(body),
                tone: resolve_emotion(caps.get(1).map(|m| m.as_str())),
            });
            mask_span(&mut mask, full.start(), full.end());
        }
    }

    let masked_str = String::from_utf8_lossy(&mask).into_owned();
    for caps in TAGGED_BARE_RE.captures_iter(&masked_str) {
        let full = caps.get(0).unwrap();
        let body = caps.get(2).map_or("", |m| m.as_str());
        if THINK_RE.is_match(body) || body.trim().is_empty() {
            continue;
        }
        found.push(FoundSeg {
            start: full.start(),
            text: sanitize_speech(body),
            tone: resolve_emotion(caps.get(1).map(|m| m.as_str())),
        });
        mask_span(&mut mask, full.start(), full.end());
    }

    let mut masked = String::from_utf8_lossy(&mask).into_owned();
    let mut i = 0usize;
    let mut line_start = 0usize;
    while i < think_pos && i < masked.len() {
        let ch = masked[i..].chars().next().unwrap();
        if ch == '\n' {
            line_start = i + 1;
            i += 1;
            continue;
        }
        if OPEN_QUOTES.contains(ch) && line_prefix_is_clear(&masked, line_start, i) {
            let closers = quote_close_chars(ch);
            let search_from = i + ch.len_utf8();
            if let Some((rel_close, close_ch)) = masked[search_from..]
                .char_indices()
                .find(|&(_, c)| closers.contains(&c))
            {
                let close = search_from + rel_close;
                if close <= think_pos {
                    let after_close = close + close_ch.len_utf8();
                    let nl2 = masked[after_close..]
                        .find('\n')
                        .map_or(masked.len(), |p| after_close + p);
                    let tail_cleaned = ANY_SFX_LIKE_RE.replace_all(&masked[after_close..nl2], "");
                    let tail = tail_cleaned.trim_start();
                    if PUNCT_ONLY_RE.is_match(tail)
                        || tail.chars().next().is_some_and(|c| OPEN_QUOTES.contains(c))
                        || tail.starts_with('[')
                    {
                        let last_tone = found
                            .iter()
                            .filter(|f| f.start < i)
                            .max_by_key(|f| f.start)
                            .map_or_else(|| DEFAULT_EMOTION.to_string(), |f| f.tone.clone());
                        found.push(FoundSeg {
                            start: i,
                            text: sanitize_speech(&masked[search_from..close]),
                            tone: last_tone,
                        });
                        mask_span(&mut mask, i, after_close);
                        masked = String::from_utf8_lossy(&mask).into_owned();
                        i = after_close;
                        continue;
                    }
                }
            }
        }
        i += ch.len_utf8();
    }

    found.sort_by_key(|x| x.start);
    let labels: Vec<Option<(&'static str, bool)>> =
        found.iter().map(|f| section_label(&f.text)).collect();
    let layout = labels.iter().filter(|l| l.is_some()).count() > 1;
    let on = blurt.is_some_and(|b| !b.is_empty()) && repeat_filter.unwrap_or_else(repeat_filter_on);

    let mut segments = Vec::new();
    let mut moved = Vec::new();
    let mut section: Option<&'static str> = None;
    let mut fresh = true;
    let mut first = true;
    let mut rest_of_blurt: Option<String> = None;
    let mut prev = 0usize;

    for (f, label) in found.into_iter().zip(labels) {
        let mut text = f.text;
        if prev <= f.start && THINK_RE.is_match(&masked[prev..f.start]) {
            fresh = true;
        }
        prev = f.start;
        if let Some((kind, alone)) = label
            && (alone || layout)
        {
            section = Some(kind);
            continue;
        }
        if matches!(section, Some("thought" | "action")) {
            section = None;
            fresh = true;
            moved.push(strip_sfx(&text).trim().to_string());
            continue;
        }
        section = None;
        let mut said = text.clone();
        let kept;
        if on {
            let (against, mode) = if fresh {
                (blurt.unwrap_or(""), "full")
            } else if let Some(ref rem) = rest_of_blurt {
                (rem.as_str(), "full")
            } else {
                (blurt.unwrap_or(""), "whole")
            };
            let (tags, kept_body) = cut_echo(&text, Some(against), mode, true)
                .unwrap_or_else(|| (String::new(), text.clone()));
            kept = kept_body.clone();
            rest_of_blurt = if mode == "full" && kept.is_empty() {
                echo_remainder(&text, Some(against)).filter(|r| !r.is_empty())
            } else {
                None
            };
            if kept != text {
                said = text[lead_tags_len(&text)..].to_string();
            }
            text = format!("{tags}{kept}");
        } else {
            if let Some(b) = blurt
                && !b.is_empty()
                && first
            {
                text = dedupe_echo_only(&text, Some(b));
            }
            kept = text.clone();
        }
        fresh = false;
        first = false;
        if let Some(ref mut cuts) = cuts_out {
            cuts.push((said, kept));
        }
        if !text.is_empty() {
            segments.push(SpeechSegment { text, tone: f.tone });
        }
    }

    let speech = segments
        .iter()
        .map(|s| strip_sfx(&s.text).trim().to_string())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    let after = if let Some(m) = think_match {
        &masked[m.end()..]
    } else {
        masked.as_str()
    };
    let mut thought_lines: Vec<String> = moved.into_iter().filter(|m| !m.is_empty()).collect();
    for raw_ln in after.lines() {
        let ln = SAY_RE.replace_all(raw_ln, "");
        let ln = TAG_RE.replace_all(&ln, "");
        let ln = strip_sfx(&strip_controls(&ln));
        let ln = ln.trim().trim_start_matches(['，', '。', '、', ' ']);
        if !ln.is_empty() && !SEPARATOR_RE.is_match(ln) {
            thought_lines.push(ln.to_string());
        }
    }
    let thought = thought_lines.join("\n").trim().to_string();

    DeepExtraction {
        segments,
        speech,
        thought,
        needs_help: HELP_RE.is_match(raw),
        wants_continue: CONTINUE_RE.is_match(raw),
    }
}

pub fn unrepeated(raw: &str, said: &[String]) -> (Option<String>, String) {
    let speech = extract_deep(raw, None, Some(true)).speech;
    for line in said {
        if whole_repeat(&speech, line) {
            return (Some(line.clone()), String::new());
        }
    }
    let mut best: (Option<String>, String) = (None, speech.clone());
    let normalized = normalize_deep_raw(raw);
    for line in said {
        let mut cuts = Vec::new();
        let rest =
            extract_deep_contract(&normalized, Some(line), Some(true), Some(&mut cuts)).speech;
        let mid_cut = cuts.iter().any(|(orig, kept)| {
            !kept.is_empty()
                && kept != orig
                && !SENTENCE_DONE_RE.is_match(&orig[..orig.len() - kept.len()])
        });
        if rest == speech || mid_cut {
            continue;
        }
        if rest.len() < best.1.len() {
            best = (Some(line.clone()), rest);
        }
    }
    best
}
