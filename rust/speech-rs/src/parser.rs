//! Streaming sentence splitter (`sentence_splitter.py`) and surface/deep
//! Hane output extractors (`hane_parser.py`), reusing `openamika-po-contract`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::LazyLock;

use fancy_regex::Regex as FancyRegex;
use openamika_po_contract::deep::{
    THINK_RE, extract_deep, normalize_deep_raw, sanitize_speech, section_label,
};
use openamika_po_contract::emotion::{CONTROL_RE, DEFAULT_EMOTION, HELP_RE, resolve_emotion};
use openamika_po_contract::repeat::{
    could_be_json_reply, cut_echo, dedupe_echo_only, echo_remainder, match_blurt_prefix,
    repeat_filter_on,
};
use regex::Regex;

use crate::voice::{SfxEvent, SfxScanner, make_sfx_delta};

pub type SpeechPart = (String, String);

const ABBREV_PH: char = '\u{2027}';

static RE_ABBREV: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:Mr|Mrs|Ms|Mx|Dr|Prof|Sr|Jr|St|Ave|Blvd|Rd|vs|etc|cf|Co|Corp|Inc|Ltd|Gov|Gen|Rev|Hon|Capt|Sgt|Lt|a\.m|p\.m|A\.M|P\.M|e\.g|i\.e|E\.g|I\.e|U\.S\.A|U\.S|U\.K|E\.U|U\.N|N\.Y\.C|N\.Y|L\.A|D\.C|Ph\.D|M\.D|B\.A|M\.A|B\.S|M\.S)\.",
    )
    .unwrap()
});
static RE_DECIMAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d)\.(\d)").unwrap());
static RE_APOSTROPHE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([a-zA-Z])\u{2019}([a-zA-Z])").unwrap());
static RE_SPLIT_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(——|[。！？.!?…—，,、；;：:\n])+").unwrap());

const SPLITTING_PUNCTS: &[char] = &[
    '。', '！', '？', '.', '!', '?', '…', '—', '，', ',', '、', '；', ';', '：', ':', '\n',
];
const END_CHARS: &[char] = &['。', '！', '？', '.', '!', '?', '…', '\n'];
const DECORATIVE_CHARS: &[char] = &[
    '\u{2018}', '（', '(', '【', '[', '《', '\u{300c}', '\u{300e}', '\u{301c}', '\u{ff5e}', '→',
    '←', '↑', '↓',
];

fn map_punct(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\u{2018}' | '（' | '(' | '【' | '[' | '《' | '\u{300c}' | '\u{300e}' => {}
            '\u{301c}' | '\u{ff5e}' | '→' | '←' | '↑' | '↓' => out.push('，'),
            other => out.push(other),
        }
    }
    out
}

/// Streaming sentence splitter converting incremental reply text into
/// naturally sized TTS sentences (`first_min_len=2`, `min_len=10`, `max_len=28`).
#[derive(Debug, Clone)]
pub struct StreamingSplitter {
    pub first_min_len: usize,
    pub min_len: usize,
    pub max_len: usize,
    buffer: String,
    first_emitted: bool,
}

impl Default for StreamingSplitter {
    fn default() -> Self {
        Self::new(2, 10, 28)
    }
}

impl StreamingSplitter {
    pub fn new(first_min_len: usize, min_len: usize, max_len: usize) -> Self {
        Self {
            first_min_len,
            min_len,
            max_len,
            buffer: String::new(),
            first_emitted: false,
        }
    }

    pub fn reset(&mut self) {
        self.buffer.clear();
        self.first_emitted = false;
    }

    pub fn feed(&mut self, text: &str) -> Vec<String> {
        if text.is_empty() {
            return Vec::new();
        }
        self.buffer.push_str(text);
        self.drain(false)
    }

    pub fn flush(&mut self) -> Vec<String> {
        self.drain(true)
    }

    fn eff_len(s: &str) -> usize {
        s.chars()
            .filter(|ch| {
                *ch != ABBREV_PH && !SPLITTING_PUNCTS.contains(ch) && !DECORATIVE_CHARS.contains(ch)
            })
            .map(|ch| if ch.is_ascii() { 1 } else { 2 })
            .sum()
    }

    fn is_terminator_block(block: &str) -> bool {
        block.chars().any(|ch| END_CHARS.contains(&ch))
    }

    fn preprocess(&self, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        let ph_str = ABBREV_PH.to_string();
        let mut s = RE_ABBREV
            .replace_all(text, |caps: &regex::Captures<'_>| {
                caps[0].replace('.', &ph_str)
            })
            .into_owned();
        s = RE_DECIMAL
            .replace_all(&s, format!("$1{ph_str}$2").as_str())
            .into_owned();
        s = map_punct(&s);
        s = RE_SPLIT_RUN
            .replace_all(&s, |caps: &regex::Captures<'_>| {
                caps[0]
                    .chars()
                    .next()
                    .map(|c| c.to_string())
                    .unwrap_or_default()
            })
            .into_owned();
        if !self.first_emitted {
            let trimmed = s.trim_start();
            let mut stripped = trimmed;
            while let Some(m) = RE_SPLIT_RUN.find(stripped)
                && m.start() == 0
            {
                stripped = &stripped[m.end()..];
            }
            return stripped.to_string();
        }
        s
    }

    fn postprocess(sent: &str) -> String {
        let restored = sent.replace(ABBREV_PH, ".");
        RE_APOSTROPHE.replace_all(&restored, "$1'$2").into_owned()
    }

    fn drain(&mut self, final_flush: bool) -> Vec<String> {
        if self.buffer.is_empty() {
            return Vec::new();
        }
        let work = self.preprocess(&self.buffer);
        if work.is_empty() {
            self.buffer.clear();
            return Vec::new();
        }

        let mut segments = Vec::new();
        let mut last = 0usize;
        for m in RE_SPLIT_RUN.find_iter(&work) {
            if m.start() > last {
                segments.push((false, &work[last..m.start()]));
            }
            segments.push((true, m.as_str()));
            last = m.end();
        }
        if last < work.len() {
            segments.push((false, &work[last..]));
        }

        let mut out = Vec::new();
        let mut cur = String::new();
        for (is_punct, seg) in segments {
            cur.push_str(seg);
            if is_punct {
                let eff = Self::eff_len(&cur);
                let thr = if !self.first_emitted {
                    self.first_min_len
                } else if Self::is_terminator_block(seg) {
                    self.min_len
                } else {
                    self.max_len
                };
                if eff >= thr {
                    let trimmed = cur.trim();
                    if !trimmed.is_empty() {
                        out.push(Self::postprocess(trimmed));
                    }
                    cur.clear();
                    self.first_emitted = true;
                }
            }
        }

        if final_flush && !cur.is_empty() {
            let trimmed = cur.trim();
            if Self::eff_len(trimmed) > 0 {
                out.push(Self::postprocess(trimmed));
            }
            cur.clear();
        }
        self.buffer = cur;
        out
    }
}

// ---------------- Streaming speech sanitizer (`_StreamSanitizer`) ---------------- //

static LANG_TAG_HEAD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*[（(]\s*(?:中文|日本語|日语|English|英文|英语)\s*[）)]\s*").unwrap()
});
static MD_SPAN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[*＊]{1,2}([^*＊\n]{1,120})[*＊]{1,2}").unwrap());
static LITERAL_NL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\n").unwrap());
static TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[\s*([A-Za-z][A-Za-z_\- ,]*?)\s*(?:\d+(?:\.\d+)?\s*)?\]").unwrap()
});
static TAG_PARTIAL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\[\s*[A-Za-z][A-Za-z_\- ,0-9.\s]*$").unwrap());
static QUOTE_STRIP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[“”"「」『』]"#).unwrap());

#[derive(Default, Clone)]
pub struct StreamSanitizer {
    buf: String,
    first_chunk: bool,
    ws_pending: bool,
    any_emitted: bool,
}

impl StreamSanitizer {
    pub fn new() -> Self {
        Self {
            buf: String::new(),
            first_chunk: true,
            ws_pending: false,
            any_emitted: false,
        }
    }

    pub fn feed(&mut self, text: &str) -> String {
        if !text.is_empty() {
            self.buf.push_str(text);
        }
        if self.buf.is_empty() {
            return String::new();
        }
        let c = self.safe_cut(&self.buf);
        if c == 0 {
            return String::new();
        }
        let piece = self.buf[..c].to_string();
        self.buf = self.buf[c..].to_string();
        self.apply(&piece)
    }

    pub fn flush(&mut self) -> String {
        if self.buf.is_empty() {
            return String::new();
        }
        let piece = std::mem::take(&mut self.buf);
        self.apply(&piece)
    }

    fn safe_cut(&self, b: &str) -> usize {
        if self.first_chunk {
            let trimmed = b.trim_start();
            if trimmed.is_empty() {
                return 0;
            }
            if (trimmed.starts_with('（') || trimmed.starts_with('('))
                && !trimmed.contains('）')
                && !trimmed.contains(')')
                && trimmed.chars().count() < 16
            {
                return 0;
            }
        }
        let mut c = b.len();
        if b.ends_with('\\') {
            c = c.min(b.len() - 1);
        }
        if let Some(i) = b.rfind('[')
            && TAG_PARTIAL_RE.is_match(&b[i..])
        {
            c = c.min(i);
        }
        if let Some(i) = b.rfind('【')
            && !b[i..].contains('】')
            && b[i..].chars().count() <= 24
        {
            c = c.min(i);
        }
        let ls = b.rfind('\n').map_or(0, |p| p + 1);
        if let Some(q) = b[ls..].find(['*', '＊']).map(|p| ls + p)
            && !b[q + b[q..].chars().next().map_or(1, char::len_utf8)..].contains(['*', '＊'])
            && b[q..].chars().count() < 120
        {
            c = c.min(q);
        }
        c
    }

    fn apply(&mut self, piece: &str) -> String {
        let mut s = piece.to_string();
        if self.first_chunk {
            s = LANG_TAG_HEAD_RE.replace(&s, "").into_owned();
            self.first_chunk = false;
        }
        s = CONTROL_RE.replace_all(&s, "").into_owned();
        s = MD_SPAN_RE
            .replace_all(&s, |caps: &regex::Captures<'_>| {
                let inner = caps[1].trim();
                let cjk = inner
                    .chars()
                    .filter(|&c| ('\u{4e00}'..='\u{9fff}').contains(&c))
                    .count();
                let ascii = inner.chars().filter(|c| c.is_ascii_alphabetic()).count();
                if cjk > 0 && ascii == 0 && inner.chars().count() <= 12 {
                    " ".to_string()
                } else {
                    inner.to_string()
                }
            })
            .into_owned();
        s = LITERAL_NL_RE.replace_all(&s, " ").into_owned();
        s = TAG_RE.replace_all(&s, " ").into_owned();
        s = QUOTE_STRIP_RE.replace_all(&s, "").into_owned();
        self.collapse(&s)
    }

    fn collapse(&mut self, t: &str) -> String {
        if t.is_empty() {
            return String::new();
        }
        let words: Vec<&str> = t.split_whitespace().collect();
        if words.is_empty() {
            self.ws_pending = true;
            return String::new();
        }
        let lead_ws = t.chars().next().is_some_and(char::is_whitespace);
        let trail_ws = t.chars().last().is_some_and(char::is_whitespace);
        let mut out = String::new();
        if self.any_emitted && (self.ws_pending || lead_ws) {
            out.push(' ');
        }
        out.push_str(&words.join(" "));
        self.any_emitted = true;
        self.ws_pending = trail_ws;
        out
    }
}

// ---------------- SurfaceSpeechExtractor ---------------- //

static FIELD_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(status|tone|mode|reply|recall)\s*[:：][ \t]*(.*?)\s*$").unwrap()
});
static REPLY_HEAD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*reply\s*[:：][ \t]*").unwrap());

#[derive(Default)]
pub struct SurfaceSpeechExtractor {
    raw: String,
    line_start: usize,
    fields: BTreeMap<String, String>,
    free_line: Option<String>,
    reply_fed: Option<usize>,
    reply_done: bool,
    san: StreamSanitizer,
    sfx: SfxScanner,
    reply_parts: String,
    reply_tone: Option<String>,
    finished: bool,
}

impl SurfaceSpeechExtractor {
    pub fn reset(&mut self) {
        *self = Self {
            san: StreamSanitizer::new(),
            ..Self::default()
        };
    }

    pub fn current_emotion_key(&self) -> String {
        self.reply_tone
            .clone()
            .unwrap_or_else(|| resolve_emotion(self.fields.get("tone").map(String::as_str)))
    }

    pub fn reply_text(&self) -> &str {
        &self.reply_parts
    }

    pub fn feed(&mut self, chunk: &str) -> Vec<SpeechPart> {
        if chunk.is_empty() || self.finished {
            return Vec::new();
        }
        self.raw.push_str(chunk);
        let mut out = Vec::new();
        while let Some(rel) = self.raw[self.line_start..].find('\n') {
            let line_end = self.line_start + rel;
            let trimmed_end =
                if line_end > self.line_start && self.raw.as_bytes()[line_end - 1] == b'\r' {
                    line_end - 1
                } else {
                    line_end
                };
            self.complete_line(self.line_start, trimmed_end, &mut out);
            self.line_start = line_end + 1;
        }
        self.partial_line(&mut out);
        out
    }

    pub fn flush(&mut self) -> Vec<SpeechPart> {
        if self.finished {
            return Vec::new();
        }
        let mut out = Vec::new();
        if self.line_start < self.raw.len() {
            self.complete_line(self.line_start, self.raw.len(), &mut out);
            self.line_start = self.raw.len();
        }
        if !self.fields.contains_key("reply")
            && let Some(free) = self.free_line.clone()
        {
            self.reply_tone = Some(self.current_emotion_key());
            self.speak(&sanitize_speech(&free), &mut out);
        }
        let tail_ev = self.sfx.flush();
        self.emit_sfx(tail_ev, &mut out);
        self.finished = true;
        out
    }

    fn complete_line(&mut self, start: usize, end: usize, out: &mut Vec<SpeechPart>) {
        let line = self.raw[start..end].to_string();
        if let Some(caps) = FIELD_LINE_RE.captures(&line) {
            let key = caps[1].to_ascii_lowercase();
            if self.fields.contains_key(&key) {
                return;
            }
            self.fields.insert(key.clone(), caps[2].trim().to_string());
            if key == "reply" {
                if self.reply_fed.is_none() {
                    let head_len = REPLY_HEAD_RE.find(&line).map_or(0, |m| m.end());
                    self.reply_fed = Some(start + head_len);
                    self.reply_tone = Some(self.current_emotion_key());
                }
                let fed = self.reply_fed.unwrap_or(end);
                let delta_raw = &self.raw[fed..end];
                let mut clean = self.san.feed(delta_raw);
                clean.push_str(&self.san.flush());
                self.reply_fed = Some(end);
                self.reply_done = true;
                self.speak(&clean, out);
                let evs = self.sfx.flush();
                self.emit_sfx(evs, out);
            }
        } else {
            let t = line.trim();
            let full_tag = TAG_RE
                .find(t)
                .is_some_and(|m| m.start() == 0 && m.end() == t.len());
            if self.free_line.is_none() && !t.is_empty() && !full_tag {
                self.free_line = Some(t.to_string());
            }
        }
    }

    fn partial_line(&mut self, out: &mut Vec<SpeechPart>) {
        if self.reply_done || self.fields.contains_key("reply") {
            return;
        }
        if self.reply_fed.is_none() {
            let rest = &self.raw[self.line_start..];
            let Some(m) = REPLY_HEAD_RE.find(rest) else {
                return;
            };
            self.reply_fed = Some(self.line_start + m.end());
            self.reply_tone = Some(self.current_emotion_key());
        }
        let fed = self.reply_fed.unwrap_or(self.raw.len());
        let text = self.raw[fed..].to_string();
        self.reply_fed = Some(self.raw.len());
        let clean = self.san.feed(&text);
        self.speak(&clean, out);
    }

    fn speak(&mut self, text: &str, out: &mut Vec<SpeechPart>) {
        if text.is_empty() {
            return;
        }
        self.reply_parts.push_str(text);
        let evs = self.sfx.feed(text);
        self.emit_sfx(evs, out);
    }

    fn emit_sfx(&self, events: Vec<SfxEvent>, out: &mut Vec<SpeechPart>) {
        let emo = self.current_emotion_key();
        for ev in events {
            match ev {
                SfxEvent::Text(s) => out.push((emo.clone(), s)),
                SfxEvent::Sfx(name) => out.push((emo.clone(), make_sfx_delta(name))),
            }
        }
    }
}

// ---------------- DeepSpeechExtractor ---------------- //

static TAGGED_QUOTE_FANCY_RE: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegex::new(
        r#"(?s)\[\s*([A-Za-z][A-Za-z_\- ,]*?)\s*(?:\d+(?:\.\d+)?\s*)?\]\s*[:：]?\s*(?:[“"](?P<b1>.*?)(?:[”"]|(?=\s*\[[A-Za-z][A-Za-z_\- ,]*?\s*(?:\d+(?:\.\d+)?\s*)?\])|\z)|「(?P<b2>.*?)(?:」|(?=\s*\[[A-Za-z][A-Za-z_\- ,]*?\s*(?:\d+(?:\.\d+)?\s*)?\])|\z)|『(?P<b3>.*?)(?:』|(?=\s*\[[A-Za-z][A-Za-z_\- ,]*?\s*(?:\d+(?:\.\d+)?\s*)?\])|\z))"#,
    )
    .unwrap()
});
static AHEAD_PARTIAL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\[\s*[A-Za-z][A-Za-z_\- ,0-9.\s]*\]?\s*$").unwrap());

const ECHO_TAIL_CHARS: &[char] = &[
    ' ', '\t', ',', '，', '.', '。', '…', '、', ';', '；', ':', '：', '!', '！', '?', '？', '-',
    '—', '–', '\'', '"', '’', '”', '」', '』', ')', '）',
];

#[derive(Clone)]
enum GateKind {
    Full {
        blurt: String,
        mode: &'static str,
        buf: String,
        open: bool,
        echo_only: bool,
    },
    Main {
        blurt: String,
        buf: String,
        open: bool,
    },
}

impl GateKind {
    fn feed(&mut self, s: &str) -> String {
        match self {
            Self::Full {
                blurt,
                mode,
                buf,
                open,
                ..
            } => {
                if *open || s.is_empty() {
                    return s.to_string();
                }
                buf.push_str(s);
                let Some((tags, rest)) = cut_echo(buf, Some(blurt), mode, false) else {
                    return String::new();
                };
                *open = true;
                format!("{tags}{rest}")
            }
            Self::Main { blurt, buf, open } => {
                if *open || s.is_empty() {
                    return s.to_string();
                }
                buf.push_str(s);
                let (state, cut, _, _, _) = match_blurt_prefix(buf, Some(blurt));
                if state == "pending" {
                    return String::new();
                }
                if state == "strip" {
                    let rest = buf[cut..].trim_start_matches(ECHO_TAIL_CHARS).to_string();
                    if rest.is_empty() {
                        return String::new();
                    }
                    *open = true;
                    buf.clear();
                    return rest;
                }
                *open = true;
                std::mem::take(buf)
            }
        }
    }

    fn flush(&mut self) -> (String, Option<String>) {
        match self {
            Self::Full {
                blurt,
                mode,
                buf,
                open,
                echo_only,
            } => {
                if *open {
                    return (String::new(), None);
                }
                *open = true;
                let (tags, rest) =
                    cut_echo(buf, Some(blurt), mode, true).unwrap_or((String::new(), buf.clone()));
                *echo_only = rest.is_empty();
                let rem = if *mode == "full" && *echo_only {
                    echo_remainder(buf, Some(blurt))
                } else {
                    None
                };
                (format!("{tags}{rest}"), rem)
            }
            Self::Main { blurt, buf, open } => {
                if *open {
                    return (String::new(), None);
                }
                *open = true;
                let out = dedupe_echo_only(buf, Some(blurt));
                buf.clear();
                (out, None)
            }
        }
    }
}

pub struct DeepSpeechExtractor {
    raw: String,
    json_hold: bool,
    emitted_open_seg_start: Option<usize>,
    emitted_open_fed: usize,
    emitted_segments_done: usize,
    open_san: StreamSanitizer,
    open_sfx: SfxScanner,
    open_gate: Option<GateKind>,
    open_tone: String,
    open_after_thought: bool,
    first_seg: bool,
    fresh: bool,
    rest_of_blurt: Option<String>,
    blurt: Option<String>,
    filter_on: bool,
    first_claimed: bool,
    last_emotion_key: Option<String>,
    finished: bool,
    segments_out: Vec<(String, String)>,
}

impl Default for DeepSpeechExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl DeepSpeechExtractor {
    pub fn new() -> Self {
        Self {
            raw: String::new(),
            json_hold: true,
            emitted_open_seg_start: None,
            emitted_open_fed: 0,
            emitted_segments_done: 0,
            open_san: StreamSanitizer::new(),
            open_sfx: SfxScanner::default(),
            open_gate: None,
            open_tone: DEFAULT_EMOTION.to_string(),
            open_after_thought: false,
            first_seg: true,
            fresh: true,
            rest_of_blurt: None,
            blurt: None,
            filter_on: repeat_filter_on(),
            first_claimed: false,
            last_emotion_key: None,
            finished: false,
            segments_out: Vec::new(),
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn current_emotion_key(&self) -> Option<String> {
        self.last_emotion_key.clone()
    }

    pub fn set_blurt(&mut self, blurt: Option<&str>) -> bool {
        if self.first_claimed {
            return false;
        }
        self.blurt = blurt
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        self.filter_on = repeat_filter_on();
        true
    }

    pub fn segments(&self) -> &[(String, String)] {
        &self.segments_out
    }

    pub fn feed(&mut self, chunk: &str) -> Vec<SpeechPart> {
        if chunk.is_empty() || self.finished {
            return Vec::new();
        }
        self.raw.push_str(chunk);
        if self.json_hold {
            if could_be_json_reply(&self.raw) {
                return Vec::new();
            }
            self.json_hold = false;
        }
        self.stream_advance()
    }

    pub fn flush(&mut self) -> Vec<SpeechPart> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        if self.json_hold {
            self.json_hold = false;
            let shaped = normalize_deep_raw(&self.raw);
            if shaped != self.raw {
                self.raw = shaped;
            }
        }
        let mut out = self.stream_advance();
        // Flush any remaining open tagged segment
        if self.emitted_open_seg_start.is_some() {
            let san_tail = self.open_san.flush();
            self.push_gated_text(&san_tail, &mut out);
            if let Some(mut gate) = self.open_gate.take() {
                let (rest, _) = gate.flush();
                if !rest.is_empty() {
                    self.emit_sfx_text(&rest, &mut out);
                }
            }
            let sfx_tail = self.open_sfx.flush();
            emit_deep_sfx(&self.open_tone, sfx_tail, &mut out);
            out.push((self.open_tone.clone(), "\n".to_string()));
            self.emitted_open_seg_start = None;
            self.emitted_segments_done += 1;
        }
        // Any remaining segments extracted by the contract extractor that weren't streamed via
        // layer-1 open tagged quote (e.g. untagged quotes, bare `[tag]` lines)
        let full = extract_deep(&self.raw, self.blurt.as_deref(), Some(self.filter_on));
        for seg in full.segments.iter().skip(self.emitted_segments_done) {
            self.last_emotion_key = Some(seg.tone.clone());
            let mut sfx = SfxScanner::default();
            let mut evs = sfx.feed(&seg.text);
            evs.extend(sfx.flush());
            emit_deep_sfx(&seg.tone, evs, &mut out);
            out.push((seg.tone.clone(), "\n".to_string()));
        }
        self.segments_out = full
            .segments
            .into_iter()
            .map(|s| (s.tone, s.text))
            .collect();
        out
    }

    fn stream_advance(&mut self) -> Vec<SpeechPart> {
        let mut out = Vec::new();
        // Only stream layer-1 open tagged quotes safely when no thought/action section precedes `我心想`.
        let think_pos = THINK_RE
            .find(&self.raw)
            .into_iter()
            .chain(HELP_RE.find(&self.raw))
            .map(|m| m.start())
            .min()
            .unwrap_or(self.raw.len());
        struct MatchInfo {
            full_start: usize,
            body_start: usize,
            body_end: usize,
            tone_raw: Option<String>,
            raw_body: String,
        }
        let matches: Vec<MatchInfo> = match TAGGED_QUOTE_FANCY_RE
            .captures_iter(&self.raw[..think_pos])
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(list) => list
                .into_iter()
                .filter_map(|caps| {
                    let m_full = caps.get(0)?;
                    let bm = caps
                        .name("b1")
                        .or_else(|| caps.name("b2"))
                        .or_else(|| caps.name("b3"))?;
                    Some(MatchInfo {
                        full_start: m_full.start(),
                        body_start: bm.start(),
                        body_end: bm.end(),
                        tone_raw: caps.get(1).map(|m| m.as_str().to_string()),
                        raw_body: bm.as_str().to_string(),
                    })
                })
                .collect(),
            Err(_) => return out,
        };

        for (idx, m) in matches.into_iter().enumerate() {
            if idx < self.emitted_segments_done {
                continue;
            }
            let body_start = m.body_start;
            let body_end = m.body_end;
            let is_open_at_end = body_end == think_pos;

            if self.emitted_open_seg_start != Some(m.full_start) {
                // Skip section-label prefixes like `[tone]"Speech:"` while uncertain
                if is_open_at_end
                    && m.raw_body.chars().count() < 24
                    && section_label(&m.raw_body).is_some()
                {
                    break;
                }
                self.first_claimed = true;
                let tone = resolve_emotion(m.tone_raw.as_deref());
                self.open_tone = tone.clone();
                self.last_emotion_key = Some(tone);
                self.open_emitted_init(body_start);
                self.emitted_open_seg_start = Some(m.full_start);
            }

            let safe_end = if is_open_at_end {
                trim_unsafe_tail(&self.raw, body_start, body_end)
            } else {
                body_end
            };
            if safe_end > self.emitted_open_fed {
                let delta = self.raw[self.emitted_open_fed..safe_end].to_string();
                let clean = self.open_san.feed(&delta);
                self.push_gated_text(&clean, &mut out);
                self.emitted_open_fed = safe_end;
            }

            if is_open_at_end {
                break;
            }

            let san_tail = self.open_san.flush();
            self.push_gated_text(&san_tail, &mut out);
            if let Some(mut gate) = self.open_gate.take() {
                let (rest, rem) = gate.flush();
                if !rest.is_empty() {
                    self.emit_sfx_text(&rest, &mut out);
                }
                self.rest_of_blurt = rem;
            }
            let sfx_tail = self.open_sfx.flush();
            emit_deep_sfx(&self.open_tone, sfx_tail, &mut out);
            out.push((self.open_tone.clone(), "\n".to_string()));
            self.emitted_open_seg_start = None;
            self.emitted_segments_done += 1;
        }
        out
    }

    fn open_emitted_init(&mut self, body_start: usize) {
        self.open_san = StreamSanitizer::new();
        self.open_sfx = SfxScanner::default();
        self.open_fed_reset(body_start);
        self.open_gate = self.make_gate();
    }

    fn open_fed_reset(&mut self, body_start: usize) {
        self.emitted_open_fed = body_start;
        self.open_after_thought = false;
    }

    fn make_gate(&mut self) -> Option<GateKind> {
        let first = self.first_seg;
        let fresh = self.fresh;
        let rest_of_blurt = self.rest_of_blurt.take();
        self.first_seg = false;
        self.fresh = false;
        let blurt = self.blurt.as_deref()?.to_string();
        if !self.filter_on {
            return first.then_some(GateKind::Main {
                blurt,
                buf: String::new(),
                open: false,
            });
        }
        if fresh {
            return Some(GateKind::Full {
                blurt,
                mode: "full",
                buf: String::new(),
                open: false,
                echo_only: false,
            });
        }
        if let Some(rem) = rest_of_blurt {
            return Some(GateKind::Full {
                blurt: rem,
                mode: "full",
                buf: String::new(),
                open: false,
                echo_only: false,
            });
        }
        Some(GateKind::Full {
            blurt,
            mode: "whole",
            buf: String::new(),
            open: false,
            echo_only: false,
        })
    }

    fn push_gated_text(&mut self, text: &str, out: &mut Vec<SpeechPart>) {
        if text.is_empty() {
            return;
        }
        let gated = match self.open_gate.as_mut() {
            Some(g) => g.feed(text),
            None => text.to_string(),
        };
        if !gated.is_empty() {
            self.emit_sfx_text(&gated, out);
        }
    }

    fn emit_sfx_text(&mut self, text: &str, out: &mut Vec<SpeechPart>) {
        let evs = self.open_sfx.feed(text);
        emit_deep_sfx(&self.open_tone, evs, out);
    }
}

fn trim_unsafe_tail(raw: &str, start: usize, end: usize) -> usize {
    let slice = &raw[start..end];
    let mut j = end;
    if let Some(rel) = slice.rfind('[')
        && AHEAD_PARTIAL_RE.is_match(&slice[rel..])
    {
        j = start + rel;
    }
    while j > start
        && raw[start..j]
            .chars()
            .last()
            .is_some_and(char::is_whitespace)
    {
        let last_len = raw[start..j].chars().last().map_or(1, char::len_utf8);
        j -= last_len;
    }
    j
}

fn emit_deep_sfx(tone: &str, events: Vec<SfxEvent>, out: &mut Vec<SpeechPart>) {
    for ev in events {
        match ev {
            SfxEvent::Text(s) => out.push((tone.to_string(), s)),
            SfxEvent::Sfx(name) => out.push((tone.to_string(), make_sfx_delta(name))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitter_abbreviations_and_streaming() {
        let mut sp = StreamingSplitter::default();
        let mut all = sp.feed("Dr. Smith visited the U.S.A. ");
        all.extend(sp.feed("today, paying $3.14 for tea. 你好呀！"));
        all.extend(sp.flush());
        assert!(all.iter().any(|s| s.contains("Dr. Smith")));
        assert!(all.iter().any(|s| s.contains("U.S.A.")));
        assert!(all.iter().any(|s| s.contains("$3.14")));
        assert!(all.iter().any(|s| s.contains("你好呀")));
    }

    #[test]
    fn surface_and_deep_extractors_stream_sfx_and_tones() {
        let mut sf = SurfaceSpeechExtractor::default();
        let mut p = sf.feed("status: ok\ntone: casual_happy\nmode: say\nreply: 你好【La");
        p.extend(sf.feed("ugh】吗\n"));
        p.extend(sf.flush());
        assert!(p.iter().any(|(t, _)| t == "casual_happy"));
        assert!(p.iter().any(|(_, d)| d.contains("SFX:Laugh")));

        let mut dp = DeepSpeechExtractor::new();
        let mut d_parts = dp.feed("[casual_shy]\"才、才");
        d_parts.extend(dp.feed("没有！\"\n我心想：嗯。"));
        d_parts.extend(dp.flush());
        let joined: String = d_parts
            .iter()
            .filter(|(_, s)| s != "\n")
            .map(|(_, s)| s.as_str())
            .collect();
        assert_eq!(joined, "才、才没有！");
    }
}
