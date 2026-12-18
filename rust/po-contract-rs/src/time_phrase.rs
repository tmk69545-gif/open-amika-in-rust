//! Perceived relative time rendering (`po_contract.py:1299-1424`).

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, Timelike};

pub const PERSONA_NAME: &str = "Amika";

const REL_BUCKETS: &[(f64, &str, &str)] = &[
    (20.0, "几分钟前", "a few minutes ago"),
    (45.0, "半小时前", "half an hour ago"),
    (90.0, "一小时前", "an hour ago"),
    (150.0, "两小时前", "two hours ago"),
    (210.0, "三小时前", "three hours ago"),
    (510.0, "几小时前", "a few hours ago"),
    (990.0, "半天前", "half a day ago"),
    (36.0 * 60.0, "一天前", "a day ago"),
    (60.0 * 60.0, "两天前", "two days ago"),
    (84.0 * 60.0, "三天前", "three days ago"),
    (6.5 * 24.0 * 60.0, "几天前", "a few days ago"),
    (10.5 * 24.0 * 60.0, "一周前", "a week ago"),
    (17.5 * 24.0 * 60.0, "两周前", "two weeks ago"),
    (22.0 * 24.0 * 60.0, "三周前", "three weeks ago"),
    (27.0 * 24.0 * 60.0, "几周前", "a few weeks ago"),
    (45.0 * 24.0 * 60.0, "一个月前", "a month ago"),
    (75.0 * 24.0 * 60.0, "两个月前", "two months ago"),
    (105.0 * 24.0 * 60.0, "三个月前", "three months ago"),
    (150.0 * 24.0 * 60.0, "几个月前", "a few months ago"),
    (270.0 * 24.0 * 60.0, "半年前", "half a year ago"),
    (450.0 * 24.0 * 60.0, "一年前", "a year ago"),
];

const PERIOD_FROM_MINUTES: f64 = 90.0;

pub fn parse_when(value: &str) -> Option<NaiveDateTime> {
    let s = value.trim();
    if s.is_empty() {
        return None;
    }
    for fmt in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some(dt);
        }
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return d.and_hms_opt(0, 0, 0);
    }
    let normalized = s.replace('Z', "+00:00");
    if let Ok(dt) = DateTime::<FixedOffset>::parse_from_rfc3339(&normalized) {
        return Some(dt.naive_local());
    }
    NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S"))
        .ok()
}

pub fn time_of_day(dt: Option<NaiveDateTime>, lang: &str) -> &'static str {
    let Some(dt) = dt else {
        return "";
    };
    let h = dt.hour();
    let zh = lang == "zh";
    match h {
        5..=7 => {
            if zh {
                "清晨"
            } else {
                "early morning"
            }
        }
        8..=11 => {
            if zh {
                "上午"
            } else {
                "morning"
            }
        }
        12..=13 => {
            if zh {
                "中午"
            } else {
                "noon"
            }
        }
        14..=16 => {
            if zh {
                "下午"
            } else {
                "afternoon"
            }
        }
        17..=18 => {
            if zh {
                "傍晚"
            } else {
                "evening"
            }
        }
        19..=21 => {
            if zh {
                "晚上"
            } else {
                "night"
            }
        }
        _ => {
            if zh {
                "深夜"
            } else {
                "late night"
            }
        }
    }
}

pub fn perceived_ago_dt(
    when: Option<NaiveDateTime>,
    now: Option<NaiveDateTime>,
    lang: &str,
) -> &'static str {
    let (Some(dt), Some(now_dt)) = (when, now) else {
        return if lang == "zh" {
            "之前"
        } else {
            "a while back"
        };
    };
    let minutes = (now_dt - dt).num_milliseconds() as f64 / 60_000.0;
    if minutes < -5.0 {
        return if lang == "zh" { "刚刚" } else { "just now" };
    }
    for &(bound, zh, en) in REL_BUCKETS {
        if minutes < bound {
            return if lang == "zh" { zh } else { en };
        }
    }
    if lang == "zh" {
        "一年多前"
    } else {
        "more than a year ago"
    }
}

pub fn perceived_ago(when: &str, now: &str, lang: &str) -> &'static str {
    perceived_ago_dt(parse_when(when), parse_when(now), lang)
}

pub fn perceived_span(minutes: Option<f64>, lang: &str) -> &'static str {
    let zh = lang == "zh";
    let Some(v) = minutes.filter(|x| x.is_finite() && *x >= 0.0) else {
        return if zh { "一段时间" } else { "a while" };
    };
    for &(bound, zh_text, en_text) in REL_BUCKETS {
        if v < bound {
            return if zh {
                zh_text.strip_suffix('前').unwrap_or(zh_text)
            } else {
                en_text.strip_suffix(" ago").unwrap_or(en_text)
            };
        }
    }
    if zh { "一年多" } else { "more than a year" }
}

pub fn when_phrase(when: &str, now: &str, lang: &str, date_only: bool) -> String {
    let dt = parse_when(when);
    let now_dt = parse_when(now);
    let ago = perceived_ago_dt(dt, now_dt, lang);
    let (Some(dt_val), false) = (dt, date_only) else {
        return ago.to_string();
    };
    let minutes = now_dt.map_or(0.0, |n| (n - dt_val).num_milliseconds() as f64 / 60_000.0);
    if minutes < PERIOD_FROM_MINUTES {
        return ago.to_string();
    }
    let period = time_of_day(Some(dt_val), lang);
    if lang == "zh" {
        format!("{ago}的{period}")
    } else {
        format!("{ago} in the {period}")
    }
}

pub fn speaker_name(speaker: &str, user_name: &str, lang: &str) -> String {
    let s = speaker.trim().to_lowercase();
    if s == "user" || s == "human" {
        return user_name.to_string();
    }
    if matches!(s.as_str(), "assistant" | "amika" | "ai" | "me") || s == PERSONA_NAME.to_lowercase()
    {
        return if lang == "zh" { "我" } else { "I" }.to_string();
    }
    if speaker.is_empty() {
        user_name.to_string()
    } else {
        speaker.to_string()
    }
}
