//! `f_persona.py` + `webui.py` prompt builders (`例子.txt`, `表层.txt`, `思考.txt`, `scenes.json`),
//! timezone/period clock, template validation via `openamika-po-contract`, and `/api/build_f/persona*`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{Datelike, Duration as ChronoDuration, Timelike};
use jiff::tz::TimeZone as JiffTz;
use openamika_po_contract::lang::language_line;
use openamika_po_contract::template::{
    check_template, leftover_placeholders, read_text_bom, split_static,
};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::engine::BrainState;
use crate::local::check_action_headers;
use crate::memory::atomic_write_bytes;
use crate::origin::OWNER;
use crate::providers::save_env_key;
use crate::usage::fetch_openrouter_credits;

pub const DEFAULT_TIMEZONE: &str = "Asia/Tokyo";
pub const SESSION_BOUNDARY_HOUR: u32 = 3;
pub const MAX_PERSONA_BYTES: usize = 262_144;
pub const ROOM_USER_NAME: &str = "他本人";
pub const ROOM_CITY: &str = "那里";
pub const ROOM_SCENE: &str = "你正在聊天频道里看消息，旁边还有别人。";

const WEEKDAYS_ZH: &[&str] = &[
    "星期一",
    "星期二",
    "星期三",
    "星期四",
    "星期五",
    "星期六",
    "星期日",
];

pub const DEEP_SAY_MARKER: &str = "我说：\n我心想：";
pub const DEEP_SAY_MARKER_BLURT: &str = "我接着说：\n我心想：";

pub const DEEP_INST_NORMAL: &str =
    "直接顺着对方刚才这句话自然往下接（只用几句短短的台词说完）。别写太长。";
pub const DEEP_INST_NORMAL_BLURT: &str =
    "你刚脱口而出了一句，现在顺着它（或者轻轻转个弯）把真正想说的说完，别重复脱口而出的话。";
pub const DEEP_INST_INTERRUPT: &str =
    "刚才说到一半被打断了，直接顺着对方插进来的话接着聊，别重复前面已说过的内容。";
pub const DEEP_INST_INTERRUPT_BLURT: &str = "刚才被打断后你先脱口而出了一句，现在顺着它自然接上。";
pub const USER_CONTENT_NORMAL: &str = "现在，请顺着上面的对话直接回答我。";
pub const USER_CONTENT_NORMAL_BLURT: &str = "请接着你刚刚脱口而出的话继续往下说。";
pub const USER_CONTENT_INTERRUPT: &str = "刚才被打断了，请直接顺着刚才最后一句接上。";
pub const USER_CONTENT_INTERRUPT_BLURT: &str = "被打断后你已经先应了一句，现在接着把话说完。";
pub const VOICE_REPLY_NOTE: &str = "（这段话会用声音说出来，写短一点、自然口语，不要书面语或太长。Keep spoken replies light, natural, casual, and concise (1-2 short lively sentences in Amika's crisp everyday 18-year-old voice — never formal, stiff, lecture-like, or wordy).）\n";
pub const CHAT_SPEECH_RULE: &str =
    "（对方正在看手机文字，可以直接自然发消息回复，不必念成语音语气）\n";

pub fn get_period(hour: u32) -> &'static str {
    match hour % 24 {
        5..=7 => "清晨",
        8..=11 => "上午",
        12..=13 => "中午",
        14..=16 => "下午",
        17..=18 => "傍晚",
        19..=21 => "晚上",
        22..=23 | 0 => "深夜",
        _ => "凌晨",
    }
}

pub fn zoned_now(tz_name: &str) -> (u32, u32, usize, String) {
    if let Ok(tz) = JiffTz::get(tz_name) {
        let zdt = jiff::Timestamp::now().to_zoned_datetime(tz);
        let hour = zdt.hour() as u32;
        let weekday0 = zdt.weekday().to_monday_zero_offset() as usize;
        let date_str = zdt.date().to_string();
        return (hour, zdt.minute() as u32, weekday0, date_str);
    }
    let dt = chrono::Local::now();
    (
        dt.hour(),
        dt.minute(),
        dt.weekday().num_days_from_monday() as usize,
        dt.format("%Y-%m-%d").to_string(),
    )
}

pub fn clock_info(tz_name: &str) -> Option<Value> {
    let tz = JiffTz::get(tz_name).ok()?;
    let zdt = jiff::Timestamp::now().to_zoned_datetime(tz);
    let wk = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        [zdt.weekday().to_monday_zero_offset() as usize];
    Some(json!({
        "timezone": tz_name,
        "local": format!("{wk} {:02}:{:02}", zdt.hour(), zdt.minute()),
        "abbrev": "",
        "offset": zdt.offset().to_string(),
    }))
}

pub fn pick_daily_option(options: &Value, logical_date: &str, key: &str) -> String {
    if let Some(s) = options.as_str() {
        return s.to_string();
    }
    let arr: Vec<String> = options
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if arr.is_empty() {
        return String::new();
    }
    let mut h = Sha256::new();
    h.update(format!("{logical_date}|{key}").as_bytes());
    let digest = h.finalize();
    let seed = u64::from_le_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ]);
    let mut rng = StdRng::seed_from_u64(seed);
    let idx = rng.random_range(0..arr.len());
    arr[idx].clone()
}

#[derive(Clone)]
pub struct PromptTemplates {
    pub deep: String,
    pub surface: String,
    pub thinking: String,
    pub scenes_raw: String,
    pub check_report: BTreeMap<String, Vec<String>>,
}

impl PromptTemplates {
    pub fn load(brain_dir: &Path) -> Result<Self, String> {
        let mut check_report = BTreeMap::new();
        let mut read_tpl = |kind: &str, fname: &str| -> Result<String, String> {
            let p = brain_dir.join(fname);
            let raw = read_text_bom(&p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
            let probs = check_template(kind, &raw);
            check_report.insert(fname.to_string(), probs);
            Ok(raw.trim().to_string())
        };
        let deep = read_tpl("deep", "例子.txt")?;
        let surface = read_tpl("surface", "表层.txt")?;
        let thinking = read_tpl("thinking", "思考.txt")?;
        let scenes_p = brain_dir.join("scenes.json");
        let scenes_raw =
            read_text_bom(&scenes_p).map_err(|e| format!("cannot read scenes.json: {e}"))?;
        Ok(Self {
            deep,
            surface,
            thinking,
            scenes_raw,
            check_report,
        })
    }
}

pub fn fill_placeholders(template: &str, values: &BTreeMap<String, String>) -> String {
    let re = Regex::new(r"\{([A-Za-z_][A-Za-z0-9_]*)\}").ok();
    let Some(re) = re else {
        return template.to_string();
    };
    re.replace_all(template, |caps: &regex::Captures<'_>| {
        let key = &caps[1];
        values
            .get(key)
            .cloned()
            .unwrap_or_else(|| caps[0].to_string())
    })
    .into_owned()
}

pub struct PromptPartsArgs<'a> {
    pub template: &'a str,
    pub scenes_raw: &'a str,
    pub tz_name: &'a str,
    pub user_name: &'a str,
    pub city: &'a str,
    pub audience: &'a str,
    pub memories_block: &'a str,
    pub history_block: &'a str,
    pub extra_slots: &'a BTreeMap<String, String>,
    pub user_content: &'a str,
}

pub struct SurfacePromptArgs<'a> {
    pub tz_name: &'a str,
    pub user_name: &'a str,
    pub city: &'a str,
    pub audience: &'a str,
    pub memories_block: &'a str,
    pub history_block: &'a str,
    pub detected_lang: &'a str,
    pub user_clean: &'a str,
}

pub struct DeepPromptArgs<'a> {
    pub tz_name: &'a str,
    pub user_name: &'a str,
    pub city: &'a str,
    pub audience: &'a str,
    pub memories_block: &'a str,
    pub history_block: &'a str,
    pub user_field: &'a str,
    pub blurted_reply: Option<&'a str>,
    pub reply_lang: Option<&'a str>,
    pub reply_lang_reason: &'a str,
    pub pending_mind_block: &'a str,
    pub is_text_channel: bool,
    pub voice_out: bool,
}

pub fn build_prompt_parts(args: PromptPartsArgs<'_>) -> Value {
    let PromptPartsArgs {
        template,
        scenes_raw,
        tz_name,
        user_name,
        city,
        audience,
        memories_block,
        history_block,
        extra_slots,
        user_content,
    } = args;
    let owner_mode = audience == OWNER;
    let (eff_user, eff_city) = if owner_mode {
        (
            if user_name.is_empty() {
                "User"
            } else {
                user_name
            },
            city,
        )
    } else {
        (ROOM_USER_NAME, ROOM_CITY)
    };
    let u_lit = serde_json::to_string(eff_user)
        .unwrap_or_else(|_| "\"User\"".into())
        .trim_matches('"')
        .to_string();
    let c_lit = serde_json::to_string(eff_city)
        .unwrap_or_else(|_| "\"\"".into())
        .trim_matches('"')
        .to_string();
    let substituted_scenes = scenes_raw
        .replace("{user_name}", &u_lit)
        .replace("{city}", &c_lit);
    let scenes: Value = serde_json::from_str(&substituted_scenes).unwrap_or_else(|_| json!({}));

    let (hour, _min, wk_today, date_str) = zoned_now(tz_name);
    let period = get_period(hour);
    let (logical_wk, logical_date) = if hour < SESSION_BOUNDARY_HOUR {
        let prev_wk = (wk_today + 6) % 7;
        let prev_date = chrono::NaiveDate::parse_from_str(&date_str, "%Y-%m-%d")
            .ok()
            .and_then(|d| d.checked_sub_signed(ChronoDuration::days(1)))
            .map(|d| d.format("%Y-%m-%d").to_string())
            .unwrap_or(date_str.clone());
        (prev_wk, prev_date)
    } else {
        (wk_today, date_str)
    };
    let day_type = if logical_wk >= 5 {
        "weekend"
    } else {
        "weekday"
    };
    let key = format!("{day_type}/{period}");
    let weekday = WEEKDAYS_ZH[logical_wk];
    let weekday_yesterday = WEEKDAYS_ZH[(logical_wk + 6) % 7];

    let mut static_vals: BTreeMap<String, String> = BTreeMap::new();
    if let Some(st_map) = scenes.pointer("/deep/static").and_then(Value::as_object) {
        for (k, v) in st_map {
            if k.starts_with('_') {
                continue;
            }
            if k == "relationship_stages"
                && let Some(stages) = v.as_array()
                && !stages.is_empty()
            {
                let content = stages[0]
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                static_vals.insert("relationship_context".into(), content.to_string());
                continue;
            }
            if let Some(s) = v.as_str() {
                static_vals.insert(k.clone(), s.to_string());
            }
        }
    }
    static_vals.insert("user_name".into(), eff_user.to_string());
    static_vals.insert("city".into(), eff_city.to_string());
    static_vals.insert("danmaku_picks".into(), String::new());
    static_vals.insert("video_view".into(), String::new());
    for (k, v) in extra_slots {
        if k == "relationship_context" {
            static_vals.insert(k.clone(), v.clone());
        }
    }

    let (static_tpl, dynamic_tpl) = split_static(template);
    let static_prefix = fill_placeholders(static_tpl, &static_vals);

    let (time_str, mut daily_ctx, scene_str) = if owner_mode {
        let tstr = if hour < SESSION_BOUNDARY_HOUR {
            format!(
                "现在是{weekday}{period}{hour}点（或者说应该算是{}了，不知不觉熬过了12点，日期变成第二天了）。",
                WEEKDAYS_ZH[wk_today]
            )
        } else {
            format!("现在是{weekday}{period}{hour}点。")
        };
        let d_opts = scenes
            .pointer(&format!("/deep/daily_context/{key}"))
            .or_else(|| scenes.pointer("/deep/daily_context/weekday/晚上"))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new()));
        let sc = scenes
            .pointer(&format!("/deep/current_scene/{key}"))
            .or_else(|| scenes.pointer("/deep/current_scene/weekday/晚上"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        (tstr, pick_daily_option(&d_opts, &logical_date, &key), sc)
    } else {
        (String::new(), String::new(), ROOM_SCENE.to_string())
    };
    let weekday_note = if hour < SESSION_BOUNDARY_HOUR {
        format!(
            "{weekday}（或者说应该算是{}了，不知不觉熬过了12点，日期变成第二天了）",
            WEEKDAYS_ZH[wk_today]
        )
    } else {
        weekday.to_string()
    };
    daily_ctx = daily_ctx
        .replace("{weekday}", &weekday_note)
        .replace("{weekday_yesterday}", weekday_yesterday);

    let mut dyn_vals = static_vals;
    dyn_vals.insert("daily_context".into(), daily_ctx);
    dyn_vals.insert("current_time".into(), time_str);
    dyn_vals.insert("current_scene".into(), scene_str);
    dyn_vals.insert("memories_block".into(), memories_block.to_string());
    dyn_vals.insert("conversation_history".into(), history_block.to_string());
    for (k, v) in extra_slots {
        dyn_vals.insert(k.clone(), v.clone());
    }
    let mut dynamic_filled = fill_placeholders(dynamic_tpl, &dyn_vals);
    if let Ok(re_nl) = Regex::new(r"\n{3,}") {
        dynamic_filled = re_nl.replace_all(&dynamic_filled, "\n\n").into_owned();
    }
    let _leftover = leftover_placeholders(&(static_prefix.clone() + &dynamic_filled));
    json!({
        "system_static": static_prefix,
        "system_dynamic": dynamic_filled,
        "system": format!("{}{}", static_prefix, dynamic_filled),
        "user_content": user_content,
        "_history_text": history_block,
        "_surface_context": scenes.pointer("/surface/context").and_then(Value::as_str).unwrap_or(""),
    })
}

pub fn build_surface_prompt(templates: &PromptTemplates, args: SurfacePromptArgs<'_>) -> Value {
    let SurfacePromptArgs {
        tz_name,
        user_name,
        city,
        audience,
        memories_block,
        history_block,
        detected_lang,
        user_clean,
    } = args;
    let mut extra = BTreeMap::new();
    let lang_name = match detected_lang {
        "zh" => "CHINESE",
        "en" => "ENGLISH",
        "ja" => "JAPANESE",
        "mixed" => "MIXED (follow the user's style)",
        _ => "CHINESE",
    };
    extra.insert("detected_lang".into(), lang_name.into());
    if let Ok(sc) = serde_json::from_str::<Value>(&templates.scenes_raw)
        && let Some(ctx) = sc.pointer("/surface/context").and_then(Value::as_str)
    {
        extra.insert("relationship_context".into(), ctx.to_string());
    }
    build_prompt_parts(PromptPartsArgs {
        template: &templates.surface,
        scenes_raw: &templates.scenes_raw,
        tz_name,
        user_name,
        city,
        audience,
        memories_block,
        history_block,
        extra_slots: &extra,
        user_content: user_clean,
    })
}

pub fn build_deep_prompt(templates: &PromptTemplates, args: DeepPromptArgs<'_>) -> Value {
    let DeepPromptArgs {
        tz_name,
        user_name,
        city,
        audience,
        memories_block,
        history_block,
        user_field,
        blurted_reply,
        reply_lang,
        reply_lang_reason,
        pending_mind_block,
        is_text_channel,
        voice_out,
    } = args;
    let is_interrupt = user_field.starts_with('&');
    let has_blurt = blurted_reply.is_some_and(|s| !s.is_empty());
    let (inst, user_content) = match (is_interrupt, has_blurt) {
        (true, true) => (DEEP_INST_INTERRUPT_BLURT, USER_CONTENT_INTERRUPT_BLURT),
        (true, false) => (DEEP_INST_INTERRUPT, USER_CONTENT_INTERRUPT),
        (false, true) => (DEEP_INST_NORMAL_BLURT, USER_CONTENT_NORMAL_BLURT),
        (false, false) => (DEEP_INST_NORMAL, USER_CONTENT_NORMAL),
    };
    let mut full_inst = String::new();
    if is_text_channel {
        full_inst.push_str(CHAT_SPEECH_RULE);
    } else if voice_out {
        full_inst.push_str(VOICE_REPLY_NOTE);
    }
    full_inst.push_str(inst);

    let blurt_block = match blurted_reply {
        Some(b) if !b.is_empty() => format!(
            "我脱口而出\"{b}\"（只是刚刚的第一反应，不一定对，也许可以继续顺着说，但也有可能需要想一想然后重新调整对话方向。你脱口而出的内容是你已经说出口的，没必要重复了）"
        ),
        _ => String::new(),
    };
    let mut extra = BTreeMap::new();
    extra.insert("pending_mind".into(), pending_mind_block.to_string());
    extra.insert("blurt_block".into(), blurt_block);
    extra.insert(
        "say_marker".into(),
        if has_blurt {
            DEEP_SAY_MARKER_BLURT
        } else {
            DEEP_SAY_MARKER
        }
        .into(),
    );
    extra.insert("deep_instruction".into(), full_inst);
    extra.insert(
        "language_line".into(),
        language_line(reply_lang, reply_lang_reason),
    );
    build_prompt_parts(PromptPartsArgs {
        template: &templates.deep,
        scenes_raw: &templates.scenes_raw,
        tz_name,
        user_name,
        city,
        audience,
        memories_block,
        history_block,
        extra_slots: &extra,
        user_content,
    })
}

#[derive(Debug, Clone, Default)]
pub struct ParsedThinking {
    pub analysis: String,
    pub channels: Vec<String>,
    pub hint: String,
    pub plan: String,
    pub open: String,
}

pub fn clean_hint_piece(s: &str) -> String {
    let trimmed = s.trim();
    if matches!(
        trimmed,
        "" | "（无）" | "(无)" | "无" | "none" | "n/a" | "-" | "—" | "……" | "省略"
    ) {
        String::new()
    } else {
        trimmed.to_string()
    }
}

pub fn parse_thinking_response(raw: &str) -> ParsedThinking {
    let norm = raw
        .replace("【分析】", "[分析]")
        .replace("＜提示＞", "<提示>")
        .replace("＜/提示＞", "</提示>")
        .replace("＜计划＞", "<计划>")
        .replace("＜/计划＞", "</计划>")
        .replace("＜开口＞", "<开口>")
        .replace("＜/开口＞", "</开口>");

    let extract_tag = |tag: &str| -> String {
        let open_s = format!("<{tag}>");
        let close_s = format!("</{tag}>");
        if let Some(s) = norm.find(&open_s) {
            let after = &norm[s + open_s.len()..];
            if let Some(e) = after.find(&close_s) {
                return after[..e].trim().to_string();
            }
            return after.trim().to_string();
        }
        String::new()
    };

    let hint = extract_tag("提示");
    let plan = extract_tag("计划");
    let open = extract_tag("开口");
    let analysis = norm
        .rfind("[分析]")
        .map(|idx| norm[idx + "[分析]".len()..].trim().to_string())
        .unwrap_or_default();

    let mut channels = Vec::new();
    for (name, val) in [("提示", &hint), ("计划", &plan), ("开口", &open)] {
        if !clean_hint_piece(val).is_empty() {
            channels.push(name.to_string());
        }
    }
    ParsedThinking {
        analysis,
        channels,
        hint,
        plan,
        open,
    }
}

pub fn inject_block_near_history(parts: &Value, block: &str, before_history: bool) -> Value {
    if block.trim().is_empty() {
        return parts.clone();
    }
    let mut out = parts.clone();
    let dyn_s = parts
        .get("system_dynamic")
        .and_then(Value::as_str)
        .unwrap_or("");
    let static_s = parts
        .get("system_static")
        .and_then(Value::as_str)
        .unwrap_or("");
    let anchor = parts
        .get("_history_text")
        .and_then(Value::as_str)
        .unwrap_or("");
    let next_dyn = if !anchor.is_empty()
        && let Some(idx) = dyn_s.rfind(anchor)
    {
        if before_history {
            format!("{}{block}\n\n{}", &dyn_s[..idx], &dyn_s[idx..])
        } else {
            let cut = idx + anchor.len();
            format!("{}\n\n{block}{}", &dyn_s[..cut], &dyn_s[cut..])
        }
    } else {
        format!("{dyn_s}\n\n{block}\n")
    };
    if let Some(obj) = out.as_object_mut() {
        obj.insert(
            "system".into(),
            Value::String(format!("{static_s}{next_dyn}")),
        );
        obj.insert("system_dynamic".into(), Value::String(next_dyn));
    }
    out
}

// ---------------- HTTP Persona Routes ---------------- //

pub async fn get_persona(State(st): State<Arc<BrainState>>) -> Json<Value> {
    let tpl = st.templates.read().ok().map(|t| t.clone());
    let cfg = st
        .build_cfg
        .read()
        .ok()
        .map(|c| c.clone())
        .unwrap_or_else(|| json!({}));
    let tz = cfg
        .get("timezone")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_TIMEZONE)
        .to_string();
    let mut files = serde_json::Map::new();
    for (k, fname) in [
        ("scenes", "scenes.json"),
        ("deep", "例子.txt"),
        ("surface", "表层.txt"),
        ("thinking", "思考.txt"),
    ] {
        let content = read_text_bom(&st.brain_dir.join(fname)).unwrap_or_default();
        files.insert(k.into(), Value::String(content));
    }
    Json(json!({
        "ok": true,
        "user_name": cfg.get("user_name").and_then(Value::as_str).unwrap_or("User"),
        "persona_name": cfg.get("persona_name").and_then(Value::as_str).unwrap_or("Amika"),
        "timezone": tz,
        "city": cfg.get("city").and_then(Value::as_str).unwrap_or(""),
        "onboarded": cfg.get("onboarded").and_then(Value::as_bool).unwrap_or(false),
        "clock": clock_info(&tz),
        "files": files,
        "template_check": tpl.map(|t| json!(t.check_report)).unwrap_or_else(|| json!({})),
    }))
}

pub async fn post_persona_save(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(e) = check_action_headers(&headers, "persona-save") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response();
    }
    let target = body.get("target").and_then(Value::as_str).unwrap_or("");
    let content = body.get("content").and_then(Value::as_str).unwrap_or("");
    let spec = match target {
        "scenes" => ("scenes.json", None),
        "deep" => ("例子.txt", Some("deep")),
        "surface" => ("表层.txt", Some("surface")),
        "thinking" => ("思考.txt", Some("thinking")),
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "Send {target: scenes|deep|surface|thinking, content}"})),
            )
                .into_response();
        }
    };
    if content.trim().is_empty() || content.len() > MAX_PERSONA_BYTES {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Invalid persona content size."})),
        )
            .into_response();
    }
    let problems = if let Some(kind) = spec.1 {
        check_template(kind, content)
    } else {
        if serde_json::from_str::<Value>(content)
            .ok()
            .and_then(|v| v.as_object().map(|_| ()))
            .is_none()
        {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "scenes.json must be a valid JSON object"})),
            )
                .into_response();
        }
        Vec::new()
    };
    if let Err(e) = atomic_write_bytes(&st.brain_dir.join(spec.0), content.as_bytes()) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response();
    }
    let _ = st.reload_templates();
    let report = st
        .templates
        .read()
        .ok()
        .map(|t| json!(t.check_report))
        .unwrap_or_else(|| json!({}));
    Json(json!({"ok": true, "target": target, "problems": problems, "template_check": report}))
        .into_response()
}

pub async fn get_openrouter_key(
    State(st): State<Arc<BrainState>>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    let key = read_saved_or_key(&st.brain_dir.join(".env"));
    let present = key
        .as_deref()
        .is_some_and(|k| !k.is_empty() && !k.ends_with("your-key-here"));
    let hint = key
        .as_ref()
        .filter(|k| present && k.len() > 16)
        .map(|k| format!("{}…{}", &k[..9], &k[k.len() - 4..]));
    let mut out = json!({"ok": true, "present": present, "hint": hint});
    if present
        && q.get("credits").map(String::as_str) == Some("1")
        && let Some(ref k) = key
    {
        let creds = fetch_openrouter_credits(&st.http, k).await;
        if let Some(obj) = out.as_object_mut() {
            obj.insert("credits".into(), creds);
        }
    }
    Json(out)
}

pub async fn post_openrouter_key(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(e) = check_action_headers(&headers, "openrouter-key") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response();
    }
    let key = body
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let ok_re = Regex::new(r"^sk-or-[A-Za-z0-9_\-]{20,200}$").ok();
    if !ok_re.is_some_and(|r| r.is_match(&key)) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "That doesn't look like an OpenRouter key (expected sk-or-…)."})),
        )
            .into_response();
    }
    if let Err(e) = save_env_key(&st.brain_dir.join(".env"), "OPENROUTER_API_KEY", &key) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response();
    }
    // Note: in Rust multithreaded runtime, update process env safely? No! `set_var` is unsafe in edition 2024.
    // Instead store live key in BrainState::openrouter_key_override and read it in RoleManager / Settler!
    if let Ok(mut g) = st.openrouter_key_override.write() {
        *g = Some(key.clone());
    }
    if let Some(ref roles) = st.roles {
        roles.set_openrouter_key(Some(key.clone()));
    }
    let credits = fetch_openrouter_credits(&st.http, &key).await;
    let hint = format!("{}…{}", &key[..9], &key[key.len() - 4..]);
    let note = if credits.get("refused").and_then(Value::as_bool) == Some(true) {
        "Saved, but OpenRouter refused this key: check your key on openrouter.ai.".to_string()
    } else if credits.get("empty").and_then(Value::as_bool) == Some(true) {
        "Key saved ($0 paid balance — works on OpenRouter :free models & Fish Audio S3 Pro Speech, up to 50 req/day!).".to_string()
    } else {
        "Saved and working — she uses it from her next reply.".to_string()
    };
    Json(json!({
        "ok": true,
        "present": true,
        "hint": hint,
        "note": note,
        "credits": credits,
    }))
    .into_response()
}

pub async fn post_persona_identity(
    State(st): State<Arc<BrainState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(e) = check_action_headers(&headers, "persona-identity") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response();
    }
    let Some(obj) = body.as_object() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "JSON object required"})),
        )
            .into_response();
    };
    if obj.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "No identity fields supplied"})),
        )
            .into_response();
    }
    let cfg_path = st.root.join("config").join("build_f.json");
    let mut cfg = st
        .build_cfg
        .read()
        .ok()
        .map(|g| g.clone())
        .unwrap_or_else(|| json!({}));
    if let Some(m) = cfg.as_object_mut() {
        for (k, v) in obj {
            match k.as_str() {
                "user_name" | "persona_name" => {
                    let Some(s) = v
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && s.len() <= 40)
                    else {
                        return (StatusCode::BAD_REQUEST, Json(json!({"ok": false, "error": format!("{k} must be short non-empty string")}))).into_response();
                    };
                    m.insert(k.clone(), json!(s));
                }
                "timezone" => {
                    let valid_iana = |s: &str| {
                        JiffTz::get(s).is_ok()
                            || s == "UTC"
                            || (s.len() <= 64
                                && s.contains('/')
                                && !s.starts_with('/')
                                && !s.ends_with('/')
                                && !s.contains("..")
                                && s.bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+')))
                    };
                    let Some(tz) = v.as_str().map(str::trim).filter(|s| valid_iana(s))
                    else {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"ok": false, "error": "Invalid IANA timezone"})),
                        )
                            .into_response();
                    };
                    m.insert(k.clone(), json!(tz));
                }
                "city" => {
                    let s = v
                        .as_str()
                        .unwrap_or("")
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    m.insert(k.clone(), json!(s));
                }
                "onboarded" => {
                    let Some(b) = v.as_bool() else {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"ok": false, "error": "onboarded must be boolean"})),
                        )
                            .into_response();
                    };
                    m.insert(k.clone(), json!(b));
                }
                _ => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"ok": false, "error": format!("Unknown identity key {k}")})),
                    )
                        .into_response();
                }
            }
        }
    }
    if let Err(e) = crate::memory::atomic_write_json(&cfg_path, &cfg) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response();
    }
    if let Ok(mut g) = st.build_cfg.write() {
        *g = cfg.clone();
    }
    if let Some(p) = cfg.get("persona_name").and_then(Value::as_str)
        && let Some(ref mem) = st.memory
    {
        mem.set_persona(p);
    }
    let tz = cfg
        .get("timezone")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_TIMEZONE);
    Json(json!({
        "ok": true,
        "user_name": cfg.get("user_name"),
        "persona_name": cfg.get("persona_name"),
        "timezone": tz,
        "clock": clock_info(tz),
        "city": cfg.get("city").and_then(Value::as_str).unwrap_or(""),
        "onboarded": cfg.get("onboarded").and_then(Value::as_bool).unwrap_or(false),
    }))
    .into_response()
}

pub fn read_saved_or_key(env_path: &Path) -> Option<String> {
    if let Ok(raw) = fs::read_to_string(env_path) {
        for line in raw.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("OPENROUTER_API_KEY=") {
                return Some(rest.trim().trim_matches('"').trim_matches('\'').to_string());
            }
        }
    }
    std::env::var("OPENROUTER_API_KEY").ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_thinking_handles_cjk_tags_and_brackets() {
        let raw = "[指导方式]\n通道: 提示\n＜提示＞ask him about dinner＜/提示＞\n[分析]\nkeeping it warm";
        let p = parse_thinking_response(raw);
        assert_eq!(p.channels, vec!["提示"]);
        assert_eq!(p.hint, "ask him about dinner");
        assert!(p.analysis.contains("warm"));
    }

    #[test]
    fn daily_pick_is_deterministic_per_date_and_slot() {
        let opts = json!(["a", "b", "c", "d", "e"]);
        let p1 = pick_daily_option(&opts, "2026-10-15", "weekday/上午");
        let p2 = pick_daily_option(&opts, "2026-10-15", "weekday/上午");
        assert_eq!(p1, p2);
    }
}
