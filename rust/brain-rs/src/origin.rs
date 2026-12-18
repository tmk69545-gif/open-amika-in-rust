//! `f_origin.py` — Speaker provenance and audience isolation (`owner`, `public:*`, `room:*`, `dm:*`).

#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use unicode_general_category::{GeneralCategory, get_general_category};
use unicode_normalization::UnicodeNormalization;

pub const OWNER: &str = "owner";
pub const UNKNOWN: &str = "unknown";
pub const NAME_CHARS: usize = 32;
pub const HIMSELF: &str = "他本人";

const PROMPT_LABELS: &[&str] = &[
    "她",
    "我",
    "我心想",
    "我说",
    "我准备说",
    "他",
    "他本人",
    "某人",
    "user",
    "the user",
    "用户",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakerInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub owner: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OriginInfo {
    #[serde(default)]
    pub platform: String,
    pub audience: String,
    pub speaker: SpeakerInfo,
    #[serde(default, skip_serializing_if = "is_false")]
    pub remember: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl OriginInfo {
    pub fn unknown() -> Self {
        Self {
            platform: String::new(),
            audience: UNKNOWN.into(),
            speaker: SpeakerInfo {
                id: String::new(),
                name: String::new(),
                owner: false,
            },
            remember: false,
        }
    }

    pub fn to_value(&self) -> Value {
        let mut obj = json!({
            "platform": self.platform,
            "audience": self.audience,
            "speaker": {
                "id": self.speaker.id,
                "name": self.speaker.name,
                "owner": self.speaker.owner,
            }
        });
        if self.remember
            && let Some(m) = obj.as_object_mut()
        {
            m.insert("remember".into(), json!(true));
        }
        obj
    }
}

pub fn parse_origin(raw: Option<&Value>) -> Option<OriginInfo> {
    let raw = raw?;
    if raw.is_null() {
        return None;
    }
    let obj = raw.as_object();
    let audience = obj
        .and_then(|m| m.get("audience"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let speaker_obj = obj
        .and_then(|m| m.get("speaker"))
        .and_then(Value::as_object);
    let ident = speaker_obj.and_then(|s| match s.get("id") {
        Some(Value::String(v)) => {
            let t = v.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    });
    let (Some(audience_s), Some(ident_s)) = (audience, ident) else {
        return Some(OriginInfo::unknown());
    };
    let name_raw = speaker_obj
        .and_then(|s| s.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let platform = obj
        .and_then(|m| m.get("platform"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .chars()
        .take(32)
        .collect();
    let owner = speaker_obj
        .and_then(|s| s.get("owner"))
        .and_then(Value::as_bool)
        == Some(true);
    let remember = obj.and_then(|m| m.get("remember")).and_then(Value::as_bool) == Some(true);

    let ws_colon = Regex::new(r"[\s\[\]:：]+").ok();
    let clean_name = match ws_colon {
        Some(re) => re.replace_all(name_raw, " ").trim().to_string(),
        None => name_raw.trim().to_string(),
    };
    Some(OriginInfo {
        platform,
        audience: audience_s.chars().take(200).collect(),
        speaker: SpeakerInfo {
            id: ident_s.chars().take(64).collect(),
            name: clean_name.chars().take(64).collect(),
            owner,
        },
        remember,
    })
}

pub fn audience_of_origin(origin: Option<&OriginInfo>) -> &str {
    origin
        .map(|o| o.audience.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(OWNER)
}

pub fn audience_of_value(turn: Option<&Value>) -> String {
    turn.and_then(|t| t.get("origin"))
        .and_then(|o| o.get("audience"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(OWNER)
        .to_string()
}

pub fn is_public(aud: &str) -> bool {
    aud.starts_with("public:")
}

pub fn is_room(aud: &str) -> bool {
    aud.starts_with("room:")
}

pub fn visible(turn_audience: &str, viewer: &str) -> bool {
    viewer != UNKNOWN && turn_audience == viewer
}

pub fn remembered(origin: Option<&OriginInfo>) -> bool {
    let place = audience_of_origin(origin);
    if place == UNKNOWN {
        return false;
    }
    if is_public(place) || is_room(place) {
        return origin.is_some_and(|o| o.remember);
    }
    true
}

pub fn recallable(event_origin: Option<&OriginInfo>, viewer: &str) -> bool {
    if viewer != OWNER {
        return visible(audience_of_origin(event_origin), viewer);
    }
    let place = audience_of_origin(event_origin);
    place != UNKNOWN && !is_public(place) && !is_room(place)
}

pub fn by_owner(origin: Option<&OriginInfo>) -> bool {
    match origin {
        None => true,
        Some(o) => o.speaker.owner,
    }
}

fn lookalike_fold_char(ch: char) -> char {
    match ch {
        'А' => 'A',
        'В' => 'B',
        'Е' => 'E',
        'К' => 'K',
        'М' => 'M',
        'Н' => 'H',
        'О' => 'O',
        'Р' => 'P',
        'С' => 'C',
        'Т' => 'T',
        'Х' => 'X',
        'а' => 'a',
        'е' => 'e',
        'о' => 'o',
        'р' => 'p',
        'с' => 'c',
        'у' => 'y',
        'х' => 'x',
        'і' => 'i',
        'ј' => 'j',
        'ѕ' => 's',
        'ԁ' => 'd',
        'ԛ' => 'q',
        'ԝ' => 'w',
        'І' => 'I',
        'Ј' => 'J',
        'Ѕ' => 'S',
        'Α' => 'A',
        'Β' => 'B',
        'Ε' => 'E',
        'Ζ' => 'Z',
        'Η' => 'H',
        'Ι' => 'I',
        'Κ' => 'K',
        'Μ' => 'M',
        'Ν' => 'N',
        'Ο' => 'O',
        'Ρ' => 'P',
        'Τ' => 'T',
        'Υ' => 'Y',
        'Χ' => 'X',
        'α' => 'a',
        'ο' => 'o',
        'ι' => 'i',
        'ν' => 'v',
        other => other,
    }
}

fn is_control_cat(cat: GeneralCategory) -> bool {
    matches!(
        cat,
        GeneralCategory::Control
            | GeneralCategory::Format
            | GeneralCategory::Surrogate
            | GeneralCategory::PrivateUse
            | GeneralCategory::Unassigned
    )
}

fn is_ignored_fold_cat(cat: GeneralCategory) -> bool {
    is_control_cat(cat)
        || matches!(
            cat,
            GeneralCategory::NonspacingMark
                | GeneralCategory::SpacingMark
                | GeneralCategory::EnclosingMark
                | GeneralCategory::ConnectorPunctuation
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
}

pub fn shown_name(raw: &str) -> String {
    let quotes = ['「', '」', '『', '』', '[', ']'];
    let mapped: String = raw
        .chars()
        .map(|ch| {
            if is_control_cat(get_general_category(ch)) || quotes.contains(&ch) {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let collapsed: String = mapped.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .chars()
        .take(NAME_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn folded_name(raw: &str) -> String {
    let nfkd: String = raw.nfkd().map(lookalike_fold_char).collect();
    nfkd.chars()
        .filter(|&ch| !is_ignored_fold_cat(get_general_category(ch)))
        .collect::<String>()
        .to_lowercase()
}

pub fn passes_for_someone(name: &str, owner_name: &str, persona_name: &str) -> bool {
    let key = folded_name(name);
    if key.is_empty() {
        return false;
    }
    let mut blocked: BTreeSet<String> = PROMPT_LABELS.iter().map(|s| folded_name(s)).collect();
    blocked.insert(folded_name(owner_name));
    blocked.insert(folded_name(persona_name));
    blocked.contains(&key)
}

pub fn speaker_name(origin: Option<&OriginInfo>, owner_name: &str, persona_name: &str) -> String {
    match origin {
        None => owner_name.to_string(),
        Some(o) if o.speaker.owner && o.audience == OWNER => owner_name.to_string(),
        Some(o) if o.speaker.owner => HIMSELF.to_string(),
        Some(o) => {
            let name = shown_name(&o.speaker.name);
            if name.is_empty() {
                "某人（另一个人）".into()
            } else if passes_for_someone(&name, owner_name, persona_name) {
                format!("「{name}」（另一个人）")
            } else {
                format!("「{name}」")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_and_dm_isolation_and_lookalike_detection() {
        assert!(parse_origin(None).is_none());
        let bad = parse_origin(Some(&json!({"audience": "public:dc:1"}))).unwrap();
        assert_eq!(bad.audience, UNKNOWN);

        let guest = parse_origin(Some(&json!({
            "platform": "discord",
            "audience": "public:dc:1",
            "speaker": {"id": "42", "name": "Ｓａｍ", "owner": false},
            "remember": false
        })))
        .unwrap();
        assert!(!remembered(Some(&guest)));
        assert!(!recallable(Some(&guest), OWNER));
        assert!(recallable(Some(&guest), "public:dc:1"));
        assert_eq!(
            speaker_name(Some(&guest), "Sam", "Amika"),
            "「Ｓａｍ」（另一个人）"
        );
    }
}
