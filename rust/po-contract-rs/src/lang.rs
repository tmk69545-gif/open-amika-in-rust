//! Per-turn language detection and prompt instruction line (`po_contract.py:1200-1293`).

use std::sync::LazyLock;

use regex::Regex;

static HAN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\u{4e00}-\u{9fff}\u{3400}-\u{4dbf}]").unwrap());
static KANA_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\u{3040}-\u{30ff}\u{31f0}-\u{31ff}]").unwrap());
static LATIN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z]").unwrap());
static DEVANAGARI_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\u{0900}-\u{097f}]").unwrap());

static SWITCH_EN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:in|into|speak|use|using|switch(?:ing)? to|try|answer in|reply in|say (?:it|this|that)? ?in)\s+(japanese|english|chinese|mandarin|cantonese|hindi)\b").unwrap()
});
static SWITCH_ZH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:用|说|講|讲|换成?|改用|试试|教我|来点|来句|说句)\s*(日语|日文|日本語|英语|英文|中文|汉语|国语|普通话|印地语)").unwrap()
});
static SWITCH_JA_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(日本語|英語|中国語|ヒンディー語)で").unwrap());

pub fn lang_name_zh(code: &str) -> Option<&'static str> {
    match code {
        "zh" => Some("中文"),
        "en" => Some("英语"),
        "ja" => Some("日语"),
        "hi" => Some("印地语（用拉丁字母拼写Hinglish或英语说出口，不用天城文）"),
        _ => None,
    }
}

pub fn lang_to_tts(code: &str) -> Option<&'static str> {
    match code {
        "zh" => Some("Chinese"),
        "en" | "hi" => Some("English"),
        "ja" => Some("Japanese"),
        _ => None,
    }
}

pub fn lang_counts(text: &str) -> (usize, usize, usize) {
    (
        HAN_RE.find_iter(text).count(),
        KANA_RE.find_iter(text).count(),
        LATIN_RE.find_iter(text).count(),
    )
}

pub fn detect_lang(text: &str) -> Option<&'static str> {
    let (han, kana, latin) = lang_counts(text);
    let deva = DEVANAGARI_RE.find_iter(text).count();
    let total = han + kana + latin + deva;
    if total == 0 {
        return None;
    }
    if deva > 0 && (deva as f64) / (total as f64) >= 0.20 {
        return Some("hi");
    }
    if kana > 0 && (kana as f64) / (total as f64) > 0.15 {
        return Some("ja");
    }
    if kana > 0 && han > 0 && latin == 0 {
        return Some("ja");
    }
    let ratios = [
        ("zh", han as f64 / total as f64),
        ("en", latin as f64 / total as f64),
        ("ja", kana as f64 / total as f64),
    ];
    let (top, top_ratio) = ratios
        .into_iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap_or(("zh", 0.0));
    if top_ratio < 0.6 {
        Some("mixed")
    } else {
        Some(top)
    }
}

pub fn is_kanji_only(text: &str) -> bool {
    let (han, kana, latin) = lang_counts(text);
    han > 0 && kana == 0 && latin == 0
}

fn lang_word_map(word: &str) -> Option<&'static str> {
    match word.to_lowercase().as_str() {
        "japanese" | "日语" | "日文" | "日本語" => Some("ja"),
        "english" | "英语" | "英文" | "英語" => Some("en"),
        "chinese" | "mandarin" | "cantonese" | "中文" | "汉语" | "国语" | "普通话" | "中国語" => {
            Some("zh")
        }
        "hindi" | "印地语" | "ヒンディー語" => Some("hi"),
        _ => None,
    }
}

pub fn explicit_switch(text: &str) -> Option<&'static str> {
    for pat in [&*SWITCH_EN_RE, &*SWITCH_ZH_RE, &*SWITCH_JA_RE] {
        if let Some(caps) = pat.captures(text)
            && let Some(word) = caps.get(1)
        {
            return lang_word_map(word.as_str());
        }
    }
    None
}

pub fn reply_lang(
    user_text: &str,
    prev_lang: Option<&str>,
) -> (Option<&'static str>, &'static str) {
    if let Some(sw) = explicit_switch(user_text) {
        return (Some(sw), "switch");
    }
    if let Some(d) = detect_lang(user_text)
        && matches!(d, "zh" | "en" | "ja" | "hi")
        && user_text.trim().chars().count() >= 2
    {
        return (Some(d), "detected");
    }
    if let Some(prev) = prev_lang
        && let Some(canonical) = match prev {
            "zh" => Some("zh"),
            "en" => Some("en"),
            "ja" => Some("ja"),
            "hi" => Some("hi"),
            _ => None,
        }
    {
        return (Some(canonical), "inherited");
    }
    (None, "unknown")
}

pub const EXCEPTION_CLAUSE: &str = "除非对方刚刚有特别的约定或要求（比如让我用日语回答、问我某句话用日语怎么说、让我翻译或者念一遍），那就照对方要的来。";
pub const GUARD_CLAUSE: &str = "系统给我的提示、括号里的反应、思考层的话都是中文写的，那是我自己看的，绝不能因此改用中文开口。";

pub fn language_line(lang: Option<&str>, reason: &str) -> String {
    if reason == "switch"
        && let Some(code) = lang
        && let Some(name) = lang_name_zh(code)
    {
        return format!(
            "对方刚刚要求这句用{name}说，那这一句我说出口的话就用{name}；下一句再照对方自己说的语言来。我心想照常用中文。"
        );
    }
    if let Some(code) = lang
        && let Some(name) = lang_name_zh(code)
    {
        let who = if reason == "detected" {
            format!("对方这句说的是{name}")
        } else {
            format!("对方这段对话一直在用{name}")
        };
        let style = format!(
            "点到为止的一两句外语可以有——告诉他某句话用日语或中文怎么讲、顺口翻译一句、或者一句撒娇式的日语短句（「ご主人様？」这种）——说完立刻回到{name}。"
        );
        return format!(
            "【语言】{who}，我说出口的每一句都用{name}，整段都是，不半路换语言。{EXCEPTION_CLAUSE}{style}{GUARD_CLAUSE}我心想照常用中文。"
        );
    }
    format!(
        "【语言】对方这句听不出是什么语言，我说出口的话就用对方最近在用的语言，整段都是；{EXCEPTION_CLAUSE}{GUARD_CLAUSE}我心想照常用中文。"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hindi_detection_and_tts_mapping_work() {
        assert_eq!(detect_lang("अमिका क्या तुम हिंदी समझ सकती हो"), Some("hi"));
        assert_eq!(lang_to_tts("hi"), Some("English"));
        assert_eq!(
            reply_lang("Amika kya tum Hindi mein baat karogi?", Some("en")),
            (Some("en"), "detected")
        );
        assert_eq!(
            reply_lang("Please reply in Hindi", Some("en")),
            (Some("hi"), "switch")
        );
    }
}
