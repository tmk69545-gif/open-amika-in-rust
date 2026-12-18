//! Shared single-turn output contract (`po_contract`), unifying `brain/po_contract.py` and `speech/po_contract.py`.

pub mod deep;
pub mod emotion;
pub mod http;
pub mod lang;
pub mod repeat;
pub mod surface;
pub mod template;
pub mod time_phrase;

pub use deep::{
    DeepExtraction, SpeechSegment, extract_deep, extract_deep_contract, normalize_deep_raw,
    sanitize_speech, section_label, unrepeated,
};
pub use emotion::{
    CONTRACT_VERSION, DEFAULT_EMOTION, REGISTERS, SFX_NAMES, VALID_EMOTIONS, canonical_sfx,
    emotion_vocab_lines, register_emotions, resolve_emotion, resolve_emotion_with_default,
    strip_controls, strip_sfx,
};
pub use lang::{
    detect_lang, explicit_switch, is_kanji_only, lang_counts, language_line, reply_lang,
};
pub use repeat::{
    could_be_json_reply, cut_echo, dedupe_blurt, dedupe_echo_only, dedupe_whole_sentences,
    echo_cut, echo_remainder, match_blurt_prefix, near_copy_cut, opening_repeats, repeat_filter_on,
    similarity, whole_repeat,
};
pub use surface::{SurfaceTurn, norm_mode, norm_status, parse_surface};
pub use template::{
    check_template, check_template_dir, leftover_placeholders, read_text_bom, split_static,
};
pub use time_phrase::{
    parse_when, perceived_ago, perceived_span, speaker_name, time_of_day, when_phrase,
};

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;

    use super::*;

    #[test]
    fn has_69_valid_emotions() {
        assert_eq!(VALID_EMOTIONS.len(), 69);
        assert!(VALID_EMOTIONS.contains("whisper_sleepy"));
    }

    #[test]
    fn resolves_emotions_like_python() {
        let cases = [
            (Some("casual_happy"), "casual_happy"),
            (Some("[casual_happy]"), "casual_happy"),
            (Some("casual-happy"), "casual_happy"),
            (Some("Casual Happy"), "casual_happy"),
            (Some("casual_shy 0.4"), "casual_shy"),
            (Some("casual_very_shy"), "casual_shy"),
            (Some("whisper_playful"), "whisper_smile"),
            (Some("serious_caring"), "serious_protective"),
            (Some("casual_curious"), "casual_smile"),
            (Some("happy"), "casual_happy"),
            (Some("excited"), "casual_very_happy"),
            (Some("totally_made_up"), "casual_neutral"),
            (Some(""), "casual_neutral"),
            (None, "casual_neutral"),
            (Some("casual_embarassed"), "casual_embarrassed"),
            (Some("intimate_angry"), "intimate_mumbling"),
            (Some("casual_shy,firm"), "casual_shy"),
            (Some("formal_happy"), "polite_happy"),
            (Some("whisper"), "whisper_neutral"),
        ];
        for (input, want) in cases {
            assert_eq!(resolve_emotion(input), want, "input={input:?}");
        }
    }

    #[test]
    fn every_register_suffix_stays_in_register() {
        let suffixes: HashSet<&str> = REGISTERS
            .iter()
            .flat_map(|r| register_emotions(r).iter().copied())
            .collect();
        for &r in &REGISTERS {
            for &e in &suffixes {
                let res = resolve_emotion(Some(&format!("{r}_{e}")));
                assert!(VALID_EMOTIONS.contains(&res), "{res}");
                assert!(res.starts_with(&format!("{r}_")), "{r}_{e} -> {res}");
            }
        }
    }

    #[test]
    fn resolves_and_strips_sfx() {
        assert_eq!(canonical_sfx(Some("laugh")), Some("Laugh"));
        assert_eq!(
            canonical_sfx(Some("Can_t_help_laughing")),
            Some("Can_t_help_laughing")
        );
        assert_eq!(canonical_sfx(Some("throat clear")), Some("Throat_clear"));
        assert_eq!(canonical_sfx(Some("声效名")), None);
        assert_eq!(canonical_sfx(Some("register_emotion")), None);
        assert_eq!(
            strip_sfx("哈哈【Laugh】不行了【声效名】").trim(),
            "哈哈 不行了"
        );
        assert_eq!(strip_sfx("想一下【想想】"), "想一下【想想】");
        assert_eq!(strip_controls("想一下【想想】"), "想一下");
    }

    #[test]
    fn deep_extraction_handles_quotes_thought_sanitiser_and_blurt() {
        let raw = "[casual_happy]\"哈哈，太好笑了。【Laugh】不行我缓缓。\"[casual_shy]\"才、才没有。\"\n我心想：他又在逗我。我转了转杯子。【想想】";
        let r = extract_deep(raw, None, None);
        assert_eq!(
            r.segments
                .iter()
                .map(|s| s.tone.as_str())
                .collect::<Vec<_>>(),
            vec!["casual_happy", "casual_shy"]
        );
        assert_eq!(r.segments[0].text, "哈哈，太好笑了。【Laugh】不行我缓缓。");
        assert_eq!(r.speech, "哈哈，太好笑了。 不行我缓缓。 才、才没有。");
        assert_eq!(r.thought, "他又在逗我。我转了转杯子。");
        assert!(r.needs_help);
        assert!(!r.wants_continue);

        let r_untagged = extract_deep(
            "我说：\"Sure, I can hear you.\"\n我心想：\"Unlike some loner I know.\" 他又提到别人了。",
            None,
            None,
        );
        assert_eq!(r_untagged.segments.len(), 1);
        assert_eq!(r_untagged.segments[0].text, "Sure, I can hear you.");
        assert_eq!(r_untagged.segments[0].tone, "casual_neutral");
        assert!(r_untagged.thought.contains("Unlike some loner I know"));

        let r_blurt = extract_deep(
            "[casual_neutral]\"Booking every minute, huh… That sounds exhausting.\"\n我心想：嗯。",
            Some("Booking every minute, huh…"),
            Some(true),
        );
        assert_eq!(r_blurt.segments[0].text, "That sounds exhausting.");
    }

    #[test]
    fn surface_parser_matches_contract() {
        let s = parse_surface(
            "status: ok\ntone: casual_neutral\nmode: say+think\nreply: My plan, huh…\nrecall: 计划",
        );
        assert_eq!(s.mode, "say+think");
        assert_eq!(s.reply, "My plan, huh…");
        assert!(s.speak_filler);

        let s2 = parse_surface("status: ok\ntone: casual_neutral\nmode: say\nreply:");
        assert_eq!(s2.mode, "think");
        assert!(!s2.speak_filler);

        let s3 = parse_surface("status: not-for-me\ntone: casual_neutral\nmode: say\nreply:");
        assert_eq!(s3.mode, "say");
    }

    #[test]
    fn language_and_time_and_templates_pass() {
        assert_eq!(detect_lang("I told Raowin I prefer to decide"), Some("en"));
        assert_eq!(detect_lang("你还记得上次我们聊的那首歌吗"), Some("zh"));
        assert_eq!(detect_lang("ちょっと怒ってる演技してみて"), Some("ja"));
        assert_eq!(detect_lang("東京 駅"), Some("zh"));
        assert_eq!(detect_lang("... 123"), None);
        assert_eq!(
            reply_lang("How do I say hello in Japanese?", Some("en")),
            (Some("ja"), "switch")
        );

        assert_eq!(
            when_phrase("2026-06-27 10:44:37", "2026-09-27 15:00:00", "zh", false),
            "三个月前的上午"
        );
        assert_eq!(
            when_phrase("2026-06-27 10:44:37", "2026-09-27 15:00:00", "en", false),
            "three months ago in the morning"
        );
        assert_eq!(
            when_phrase("2026-06-27", "2026-09-27 15:00:00", "zh", true),
            "三个月前"
        );

        let brain_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("brain");
        let report = check_template_dir(&brain_dir);
        for (name, problems) in report {
            assert!(problems.is_empty(), "{name}: {problems:?}");
        }
    }
}
