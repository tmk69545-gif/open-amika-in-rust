//! Text segmentation, emotion-tag extraction, syllable timing, and sampling option validation
//! (port of text/validation parts of `vendor/tts-engine/main.py`).

#![forbid(unsafe_code)]

use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

pub const DEFAULT_TAG: &str = "neutral1";
pub const SILENT_REPLY_S: f64 = 0.3;
pub const FRAGMENT_MIN_UNITS: f64 = 4.0;
pub const DROPOUT_RATE: f64 = 4.4;
pub const DROPOUT_FRACTION: f64 = 0.55;
pub const DROPOUT_MIN_UNITS: f64 = 6.0;
pub const SILENT_TAKE_S: f64 = 0.2;
pub const DEFAULT_REF_MAX_S: f64 = 15.0;
pub const UPSTREAM_REF_MAX_S: f64 = 10.0;
pub const REF_MIN_S: f64 = 3.0;
pub const SPEED_RANGE: (f64, f64) = (0.5, 2.0);
pub const CHUNK_BYTES: usize = 3 * 1024 * 1024;
pub const TEXT_SPLITS: [&str; 7] = ["sentence", "cut0", "cut1", "cut2", "cut3", "cut4", "cut5"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub tag: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Copy)]
pub struct OptionSpec {
    pub whole: bool,
    pub lo: f64,
    pub hi: f64,
    pub lo_ok: bool,
}

pub fn option_spec(name: &str) -> Option<OptionSpec> {
    match name {
        "top_k" => Some(OptionSpec {
            whole: true,
            lo: 1.0,
            hi: 100.0,
            lo_ok: true,
        }),
        "top_p" => Some(OptionSpec {
            whole: false,
            lo: 0.0,
            hi: 1.0,
            lo_ok: false,
        }),
        "temperature" => Some(OptionSpec {
            whole: false,
            lo: 0.0,
            hi: 2.0,
            lo_ok: false,
        }),
        "speed" => Some(OptionSpec {
            whole: false,
            lo: SPEED_RANGE.0,
            hi: SPEED_RANGE.1,
            lo_ok: true,
        }),
        "seed" => Some(OptionSpec {
            whole: true,
            lo: -1.0,
            hi: 4294967295.0,
            lo_ok: true,
        }),
        _ => None,
    }
}

pub fn check_option(name: &str, val: &serde_json::Value) -> Result<f64, String> {
    let Some(spec) = option_spec(name) else {
        return Err(format!("unknown option {name}"));
    };
    let what = if name == "speed" {
        format!("{name} must be between {} and {}", spec.lo, spec.hi)
    } else if spec.whole {
        let tail = if name == "seed" { " (-1: random)" } else { "" };
        format!(
            "{name} must be a whole number from {} to {}{tail}",
            spec.lo as i64, spec.hi as i64
        )
    } else {
        format!("{name} must be above {} and at most {}", spec.lo, spec.hi)
    };
    if val.is_boolean() {
        return Err(format!("{what} (got {val})"));
    }
    let Some(num) = val.as_f64().filter(|f| f.is_finite()) else {
        return Err(format!("{what} (got {val})"));
    };
    if spec.whole && num.fract() != 0.0 {
        return Err(format!("{what} (got {val})"));
    }
    let above_lo = if spec.lo_ok {
        spec.lo <= num
    } else {
        spec.lo < num
    };
    if !above_lo || num > spec.hi {
        return Err(format!("{what} (got {val})"));
    }
    Ok(num)
}

pub fn language_code(name: Option<&str>) -> (&'static str, bool) {
    let key = name
        .unwrap_or("English")
        .trim()
        .to_lowercase()
        .replace('-', "_");
    let map = |k: &str| -> Option<&'static str> {
        match k {
            "english" | "en" => Some("en"),
            "chinese" | "mandarin" | "zh" => Some("zh"),
            "japanese" | "ja" | "jp" => Some("ja"),
            "korean" | "ko" => Some("ko"),
            "cantonese" | "yue" => Some("yue"),
            "auto" | "multilingual" | "mixed" => Some("auto"),
            "auto_yue" => Some("auto_yue"),
            "all_zh" => Some("all_zh"),
            "all_ja" => Some("all_ja"),
            "all_ko" => Some("all_ko"),
            "all_yue" => Some("all_yue"),
            _ => None,
        }
    };
    if let Some(code) = map(&key) {
        return (code, true);
    }
    let prefix: String = key.chars().take(2).collect();
    if let Some(code) = map(&prefix) {
        return (code, true);
    }
    ("auto", false)
}

fn non_latin_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            "[\u{3041}-\u{3096}\u{309D}-\u{309F}\u{30A1}-\u{30FA}\u{30FC}-\u{30FF}\u{FF66}-\u{FF9D}",
            "\u{1100}-\u{11FF}\u{3130}-\u{318F}\u{AC00}-\u{D7AF}",
            "\u{3400}-\u{4DBF}\u{4E00}-\u{9FFF}\u{F900}-\u{FAFF}]"
        ))
        .expect("non_latin")
    })
}

pub fn run_language<'a>(lang: &'a str, text: &str) -> &'a str {
    if lang == "en" && non_latin_re().is_match(text) {
        "auto"
    } else {
        lang
    }
}

pub fn clean_text(text: &str) -> String {
    static EMOJI_RE: OnceLock<Regex> = OnceLock::new();
    static MULTI_WS: OnceLock<Regex> = OnceLock::new();
    let emo = EMOJI_RE.get_or_init(|| {
        Regex::new("[\u{1F000}-\u{1FAFF}\u{2600}-\u{27BF}\u{FE0F}\u{200D}]").expect("emoji")
    });
    let ws = MULTI_WS.get_or_init(|| Regex::new(r"\s{2,}").expect("ws"));
    let stripped = emo.replace_all(text, "");
    let flat = stripped.replace(['\r', '\n'], " ");
    ws.replace_all(&flat, " ").trim().to_string()
}

pub fn speakable(text: &str) -> bool {
    text.chars().any(|c| c.is_alphanumeric())
}

pub fn split_tagged(text: &str) -> Vec<Segment> {
    static TAG_RE: OnceLock<Regex> = OnceLock::new();
    let re = TAG_RE.get_or_init(|| Regex::new(r"【\s*([^】]*?)\s*】").expect("tag_re"));

    let mut segs = Vec::new();
    let mut cur_tag: Option<String> = None;
    let mut pos = 0usize;
    for caps in re.captures_iter(text) {
        let Some(m) = caps.get(0) else {
            continue;
        };
        let chunk = clean_text(&text[pos..m.start()]);
        if !chunk.is_empty() {
            segs.push(Segment {
                tag: cur_tag.clone(),
                text: chunk,
            });
        }
        cur_tag = caps.get(1).map(|g| g.as_str().to_string());
        pos = m.end();
    }
    let tail = clean_text(&text[pos..]);
    if !tail.is_empty() {
        segs.push(Segment {
            tag: cur_tag,
            text: tail,
        });
    }
    let mut merged: Vec<Segment> = Vec::new();
    for s in segs {
        if let Some(last) = merged.last_mut()
            && last.tag.as_deref().unwrap_or("") == s.tag.as_deref().unwrap_or("")
        {
            last.text.push(' ');
            last.text.push_str(&s.text);
        } else {
            merged.push(s);
        }
    }
    merged
}

pub fn split_sentences(text: &str) -> Vec<String> {
    const SENTENCE_END: &str = "。！？!?…";
    const CLOSERS: &str = "\"'”’）)」』】";

    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut i = 0;
    while i < n {
        let ch = chars[i];
        buf.push(ch);
        let is_decimal_dot = ch == '.'
            && i > 0
            && i + 1 < n
            && chars[i - 1].is_ascii_digit()
            && chars[i + 1].is_ascii_digit();
        let end = SENTENCE_END.contains(ch) || (ch == '.' && !is_decimal_dot);
        if end {
            while i + 1 < n {
                let next = chars[i + 1];
                if SENTENCE_END.contains(next) || next == '.' || CLOSERS.contains(next) {
                    i += 1;
                    buf.push(chars[i]);
                } else {
                    break;
                }
            }
            out.push(buf.trim().to_string());
            buf.clear();
        }
        i += 1;
    }
    out.push(buf.trim().to_string());

    let mut merged: Vec<String> = Vec::new();
    for part in out {
        if part.is_empty() {
            continue;
        }
        let has_word = part.chars().any(|c| c.is_alphanumeric() || c == '_');
        if let Some(last) = merged.last_mut()
            && !has_word
        {
            last.push_str(&part);
        } else {
            merged.push(part);
        }
    }
    if merged.is_empty() {
        vec![text.to_string()]
    } else {
        merged
    }
}

pub fn speech_units(text: &str) -> f64 {
    const SMALL_KANA: &str = "\u{3041}\u{3043}\u{3045}\u{3047}\u{3049}\u{3083}\u{3085}\u{3087}\u{308E}\u{30A1}\u{30A3}\u{30A5}\u{30A7}\u{30A9}\u{30E3}\u{30E5}\u{30E7}\u{30EE}";
    let mut n = 0.0f64;
    for ch in text.chars() {
        let code = ch as u32;
        if (0x3400..=0x4DBF).contains(&code) || (0x4E00..=0x9FFF).contains(&code) {
            n += 1.0;
        } else if !SMALL_KANA.contains(ch)
            && ((0x3041..=0x3096).contains(&code)
                || (0x30A1..=0x30FA).contains(&code)
                || code == 0x30FC)
        {
            n += 0.5;
        } else if (0xAC00..=0xD7A3).contains(&code) {
            n += 0.6;
        }
    }
    static WORD_RE: OnceLock<Regex> = OnceLock::new();
    static VOWEL_RE: OnceLock<Regex> = OnceLock::new();
    let word_re = WORD_RE.get_or_init(|| Regex::new(r"[a-z']+").expect("word"));
    let vowel_re = VOWEL_RE.get_or_init(|| Regex::new(r"[aeiouy]+").expect("vowel"));
    let lower = text.to_lowercase();
    for m in word_re.find_iter(&lower) {
        let w = m.as_str().replace('\'', "");
        if w.is_empty() {
            continue;
        }
        let mut k = vowel_re.find_iter(&w).count() as isize;
        if k > 1
            && w.ends_with('e')
            && !w.ends_with("le")
            && !w.ends_with("ee")
            && !w.ends_with("ye")
        {
            k -= 1;
        }
        n += k.max(1) as f64;
    }
    n
}

pub fn fragments(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut pending = String::new();
    for s in split_sentences(text) {
        let cand = if pending.is_empty() {
            s
        } else {
            format!("{pending} {s}")
        };
        if speech_units(&cand) < FRAGMENT_MIN_UNITS || !speakable(&cand) {
            pending = cand;
        } else {
            out.push(cand);
            pending.clear();
        }
    }
    if !pending.is_empty() {
        if let Some(last) = out.last_mut() {
            last.push(' ');
            last.push_str(&pending);
        } else {
            out.push(pending);
        }
    }
    out
}

pub fn lead_pause(text: &str) -> String {
    static RISKY_HEAD_RE: OnceLock<Regex> = OnceLock::new();
    static TINY_RE: OnceLock<Regex> = OnceLock::new();
    let risky = RISKY_HEAD_RE.get_or_init(|| {
        Regex::new(
            r#"^[\s"'“”‘’「」『』]*(?:[\u3040-\u30ff\u3400-\u9fff]{1,2}|[A-Za-z]{1,3})[,，、]"#,
        )
        .expect("risky")
    });
    let tiny = TINY_RE.get_or_init(|| {
        Regex::new(r#"^[\s"'“”‘’「」『』]*(?:[\u3040-\u30ff\u3400-\u9fff]{1,2}|[A-Za-z]{1,3})[\s。！？!?.…,，、~]*$"#)
            .expect("tiny")
    });
    let s = text.trim_start();
    if s.starts_with(['.', '…', '。', ',', '，']) || risky.is_match(s) || tiny.is_match(s) {
        text.to_string()
    } else {
        format!(".{text}")
    }
}

pub fn guard_limit(units: f64, speed: f64) -> f64 {
    let want = DROPOUT_FRACTION * units / (DROPOUT_RATE * speed);
    if units < DROPOUT_MIN_UNITS {
        want.min(SILENT_TAKE_S / speed)
    } else {
        want
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tagged_sentences_fragments_and_options() {
        let segs = split_tagged("【happy1】Hi there. 【happy1】How are you? 【sad1】Oh...");
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].tag.as_deref(), Some("happy1"));
        assert_eq!(segs[0].text, "Hi there. How are you?");
        assert_eq!(
            split_sentences("Version 3.5 is out! Really?!"),
            vec!["Version 3.5 is out!", "Really?!"]
        );
        assert_eq!(lead_pause("oh, wait"), "oh, wait");
        assert_eq!(lead_pause("Hello there"), ".Hello there");
        assert!(check_option("temperature", &json!(0.0)).is_err());
        assert_eq!(check_option("speed", &json!(1.25)).unwrap(), 1.25);
        assert_eq!(run_language("en", "Hello 朋友"), "auto");
        assert_eq!(run_language("en", "Hello friend"), "en");
    }
}
