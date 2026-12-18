//! Emotion tag vocabulary, SFX normalization, and strip helpers (`po_contract.py:30-198`).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

pub const CONTRACT_VERSION: &str = "po-3";
pub const DEFAULT_EMOTION: &str = "casual_neutral";
const DEFAULT_REGISTER: &str = "casual";

pub const REGISTERS: [&str; 5] = ["polite", "casual", "serious", "intimate", "whisper"];

pub fn register_emotions(register: &str) -> &'static [&'static str] {
    match register {
        "polite" => &[
            "neutral",
            "smile",
            "happy",
            "caring",
            "sad",
            "worried",
            "cold",
            "angry",
            "embarrassed",
            "surprise",
            "fear",
        ],
        "casual" => &[
            "neutral",
            "smile",
            "happy",
            "very_happy",
            "playful",
            "laughing",
            "relieved",
            "shy",
            "embarrassed",
            "mumbling",
            "jealous",
            "caring",
            "surprise",
            "angry",
            "frustrated",
            "sad",
            "tired",
            "fear",
            "worried",
        ],
        "serious" => &[
            "neutral",
            "cold",
            "disappointed",
            "surprise",
            "angry",
            "very_angry",
            "protective",
            "worried",
            "anxious",
            "sad",
            "fear",
        ],
        "intimate" => &[
            "neutral",
            "happy",
            "very_happy",
            "smile",
            "playful",
            "shy",
            "very_shy",
            "caring",
            "very_caring",
            "jealous",
            "mumbling",
            "relieved",
            "tearful",
            "sad",
            "very_sad",
            "sleepy",
            "tired",
            "worried",
        ],
        "whisper" => &[
            "neutral", "happy", "smile", "caring", "relieved", "shy", "sad", "worried", "tearful",
            "sleepy",
        ],
        _ => &[],
    }
}

pub static VALID_EMOTIONS: LazyLock<HashSet<String>> = LazyLock::new(|| {
    let mut set = HashSet::new();
    for r in REGISTERS {
        for e in register_emotions(r) {
            set.insert(format!("{r}_{e}"));
        }
    }
    set
});

static EMOTION_ALIASES: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    HashMap::from([
        ("curious", "smile"),
        ("friendly", "smile"),
        ("warm", "caring"),
        ("gentle", "caring"),
        ("soft", "caring"),
        ("tender", "caring"),
        ("excited", "very_happy"),
        ("amused", "laughing"),
        ("teasing", "playful"),
        ("mischievous", "playful"),
        ("proud", "smile"),
        ("grateful", "smile"),
        ("thankful", "smile"),
        ("calm", "relieved"),
        ("annoyed", "frustrated"),
        ("irritated", "frustrated"),
        ("pout", "frustrated"),
        ("sulky", "frustrated"),
        ("grumpy", "frustrated"),
        ("nervous", "anxious"),
        ("scared", "fear"),
        ("afraid", "fear"),
        ("confused", "surprise"),
        ("shocked", "surprise"),
        ("surprised", "surprise"),
        ("delighted", "very_happy"),
        ("furious", "angry"),
        ("mad", "angry"),
        ("flustered", "embarrassed"),
        ("thoughtful", "neutral"),
        ("serious", "neutral"),
        ("lonely", "sad"),
        ("hurt", "sad"),
        ("upset", "sad"),
        ("bored", "tired"),
        ("sleepy", "sleepy"),
        ("sigh", "tired"),
        ("giggle", "laughing"),
        ("giggling", "laughing"),
        ("laugh", "laughing"),
        ("smiling", "smile"),
        ("crying", "tearful"),
        ("cry", "tearful"),
        ("anger", "angry"),
        ("fearful", "fear"),
        ("embarrased", "embarrassed"),
        ("embarassed", "embarrassed"),
        ("suprise", "surprise"),
        ("surprize", "surprise"),
        ("worry", "worried"),
        ("happiness", "happy"),
        ("joy", "happy"),
        ("joyful", "happy"),
        ("sadness", "sad"),
        ("relief", "relieved"),
        ("tease", "playful"),
        ("shyness", "shy"),
        ("jealousy", "jealous"),
        ("mumble", "mumbling"),
        ("protect", "protective"),
        ("disappoint", "disappointed"),
        ("disapointed", "disappointed"),
        ("anxiety", "anxious"),
    ])
});

static REGISTER_ALIASES: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    HashMap::from([
        ("formal", "polite"),
        ("public", "polite"),
        ("friendly", "casual"),
        ("normal", "casual"),
        ("relaxed", "casual"),
        ("stern", "serious"),
        ("firm", "serious"),
        ("close", "intimate"),
        ("soft", "intimate"),
        ("private", "intimate"),
        ("quiet", "whisper"),
        ("whispering", "whisper"),
        ("whispered", "whisper"),
        ("hushed", "whisper"),
    ])
});

fn fallback_emotion(register: &str, emotion: &str) -> Option<&'static str> {
    match (register, emotion) {
        ("polite", "anxious") => Some("worried"),
        ("polite", "disappointed") | ("polite", "tearful") => Some("sad"),
        ("polite", "protective") => Some("caring"),
        ("polite", "laughing") => Some("happy"),
        ("polite", "frustrated") | ("polite", "jealous") => Some("cold"),
        ("polite", "shy") | ("polite", "mumbling") => Some("embarrassed"),
        ("polite", "relieved") | ("polite", "playful") => Some("smile"),
        ("polite", "tired") | ("polite", "sleepy") => Some("neutral"),

        ("casual", "anxious") => Some("worried"),
        ("casual", "disappointed") | ("casual", "tearful") => Some("sad"),
        ("casual", "cold") => Some("frustrated"),
        ("casual", "protective") => Some("caring"),
        ("casual", "sleepy") => Some("tired"),

        ("serious", "caring") => Some("protective"),
        ("serious", "frustrated") | ("serious", "jealous") => Some("cold"),
        ("serious", "tearful") => Some("sad"),
        ("serious", "embarrassed") | ("serious", "tired") => Some("neutral"),

        ("intimate", "anxious") | ("intimate", "fear") => Some("worried"),
        ("intimate", "angry") | ("intimate", "frustrated") => Some("mumbling"),
        ("intimate", "disappointed") | ("intimate", "cold") => Some("sad"),
        ("intimate", "protective") => Some("caring"),
        ("intimate", "embarrassed") => Some("shy"),
        ("intimate", "laughing") => Some("happy"),

        ("whisper", "anxious")
        | ("whisper", "fear")
        | ("whisper", "angry")
        | ("whisper", "frustrated")
        | ("whisper", "jealous") => Some("worried"),
        ("whisper", "disappointed") | ("whisper", "cold") => Some("sad"),
        ("whisper", "protective") => Some("caring"),
        ("whisper", "embarrassed") | ("whisper", "mumbling") => Some("shy"),
        ("whisper", "laughing") | ("whisper", "playful") => Some("smile"),
        ("whisper", "tired") => Some("sleepy"),
        ("whisper", "very_happy") => Some("happy"),

        _ => None,
    }
}

static INTENSITY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"_?\d+(?:_\d+)?$").unwrap());
static MULTI_UNDER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"_+").unwrap());

pub fn normalize_tag(raw: Option<&str>) -> String {
    let mut t = raw
        .unwrap_or("")
        .trim()
        .to_lowercase()
        .trim_matches(|c: char| matches!(c, '[' | ']' | '【' | '】' | ' ' | '\t'))
        .to_string();
    t = t.replace(['-', ' ', '/', '.'], "_");
    if let Some((head, _)) = t.split_once(',') {
        t = head.to_string();
    }
    if let Some((head, _)) = t.split_once('，') {
        t = head.to_string();
    }
    t = INTENSITY_RE.replace(&t, "").into_owned();
    t = MULTI_UNDER_RE
        .replace_all(&t, "_")
        .trim_matches('_')
        .to_string();
    t
}

fn canon_emotion(emotion: &str) -> String {
    if let Some(&mapped) = EMOTION_ALIASES.get(emotion) {
        return mapped.to_string();
    }
    if let Some(base) = emotion.strip_prefix("very_")
        && let Some(&mapped) = EMOTION_ALIASES.get(base)
    {
        return format!("very_{mapped}");
    }
    emotion.to_string()
}

fn split_register(tag: &str) -> (Option<&'static str>, String) {
    for &r in &REGISTERS {
        if let Some(rest) = tag.strip_prefix(&format!("{r}_")) {
            return (Some(r), rest.to_string());
        }
        if tag == r {
            return (Some(r), "neutral".to_string());
        }
    }
    if let Some((head, rest)) = tag.split_once('_')
        && !rest.is_empty()
        && let Some(&mapped) = REGISTER_ALIASES.get(head)
    {
        return (Some(mapped), rest.to_string());
    }
    (None, tag.to_string())
}

pub fn resolve_emotion(tag: Option<&str>) -> String {
    resolve_emotion_with_default(tag, DEFAULT_EMOTION)
}

pub fn resolve_emotion_with_default(tag: Option<&str>, default: &str) -> String {
    let t = normalize_tag(tag);
    if t.is_empty() {
        return default.to_string();
    }
    let (reg_opt, mut emotion) = split_register(&t);
    let register = reg_opt.unwrap_or(DEFAULT_REGISTER);
    let avail = register_emotions(register);
    emotion = canon_emotion(&emotion);
    if avail.contains(&emotion.as_str()) {
        return format!("{register}_{emotion}");
    }
    if let Some(base) = emotion.strip_prefix("very_") {
        if avail.contains(&base) {
            return format!("{register}_{base}");
        }
        emotion = base.to_string();
    }
    if let Some(sub) = fallback_emotion(register, &emotion)
        && avail.contains(&sub)
    {
        return format!("{register}_{sub}");
    }
    format!("{register}_neutral")
}

pub fn emotion_vocab_lines() -> Vec<String> {
    REGISTERS
        .iter()
        .map(|&r| format!("{r}: {}", register_emotions(r).join(" ")))
        .collect()
}

pub const SFX_NAMES: [&str; 9] = [
    "Laugh",
    "Can_t_help_laughing",
    "Soft_hmph",
    "Sigh",
    "Deep_breath",
    "Yawn",
    "Sniff",
    "Light_cough",
    "Throat_clear",
];

static SFX_ALIAS: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    HashMap::from([
        ("laughs", "Laugh"),
        ("laughing", "Laugh"),
        ("chuckle", "Laugh"),
        ("giggle", "Laugh"),
        ("cant_help_laughing", "Can_t_help_laughing"),
        ("can_t_help_laugh", "Can_t_help_laughing"),
        ("hmph", "Soft_hmph"),
        ("soft_humph", "Soft_hmph"),
        ("sighs", "Sigh"),
        ("sigh_", "Sigh"),
        ("breath", "Deep_breath"),
        ("deep_breathe", "Deep_breath"),
        ("yawns", "Yawn"),
        ("sniffle", "Sniff"),
        ("sniffs", "Sniff"),
        ("cough", "Light_cough"),
        ("coughs", "Light_cough"),
        ("clear_throat", "Throat_clear"),
        ("throat_clearing", "Throat_clear"),
        ("ahem", "Throat_clear"),
    ])
});

static SFX_PLACEHOLDERS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "声效名",
        "声效",
        "sfx",
        "sfx_name",
        "register_emotion",
        "tag",
        "emotion",
        "语气",
        "语气标签",
        "name",
        "声效标签",
    ])
});

pub static SFX_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"【\s*([A-Za-z][A-Za-z_ \-]*)\s*】").unwrap());
pub static CONTROL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"【\s*(?:想想|接着说)\s*】").unwrap());
pub static HELP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"【\s*想想\s*】").unwrap());
pub static CONTINUE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"【\s*接着说\s*】").unwrap());
pub static ANY_SFX_LIKE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"【\s*([^】\n]{1,24})\s*】").unwrap());
static MULTI_SPACE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t]{2,}").unwrap());

pub fn canonical_sfx(name: Option<&str>) -> Option<&'static str> {
    let n = name
        .unwrap_or("")
        .trim()
        .to_lowercase()
        .replace([' ', '-'], "_");
    if n.is_empty() || SFX_PLACEHOLDERS.contains(n.as_str()) {
        return None;
    }
    for &canonical in &SFX_NAMES {
        if canonical.to_lowercase() == n {
            return Some(canonical);
        }
    }
    SFX_ALIAS.get(n.as_str()).copied()
}

pub fn strip_sfx(text: &str) -> String {
    let out = ANY_SFX_LIKE_RE.replace_all(text, |caps: &regex::Captures<'_>| {
        let inner = caps.get(1).map_or("", |m| m.as_str()).trim();
        if inner == "想想" || inner == "接着说" {
            caps[0].to_string()
        } else {
            " ".to_string()
        }
    });
    MULTI_SPACE_RE.replace_all(&out, " ").into_owned()
}

pub fn strip_controls(text: &str) -> String {
    CONTROL_RE.replace_all(text, "").into_owned()
}
