//! Echo deduplication, Gestalt similarity, and repeat detection (`po_contract.py:313-966`).

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use fancy_regex::Regex as FancyRegex;
use regex::Regex;
use unicode_general_category::{GeneralCategory, get_general_category};
use unicode_normalization::UnicodeNormalization;

use crate::deep::norm_for_match;

pub const BLURT_MIN_LATIN: usize = 6;
pub const BLURT_MIN_CJK: usize = 3;
pub const BLURT_MIN_SHARE: f64 = 0.7;
pub const BLURT_MAX_LEAD: usize = 12;
pub const BLURT_MIN_CLAUSE_SHARE: f64 = 0.65;
pub const REPEAT_SIMILARITY: f64 = 0.75;
pub const REPEAT_NEW_SHARE: f64 = 0.15;
pub const OPENING_CHECK_CHARS: usize = 600;
pub const OPENING_WINDOW_LATIN: usize = 40;
pub const OPENING_WINDOW_CJK: usize = 20;
pub const OPENING_LEAD_LATIN: usize = 8;
pub const OPENING_LEAD_CJK: usize = 4;

static CJK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"[\u{3040}-\u{30ff}\u{3400}-\u{4dbf}\u{4e00}-\u{9fff}\u{f900}-\u{faff}\u{ff66}-\u{ff9f}]",
    )
    .unwrap()
});
static CLAUSE_PUNCT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[.!?。！？…]").unwrap());
static LEAD_BOUNDARY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[,，、;；:：.!?。！？…—–\-]").unwrap());
pub static SENTENCE_DONE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[.!?。！？…][^\w]*$").unwrap());
static SENTENCE_END_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[.!?。！？…]+").unwrap());
static WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\u{3040}-\u{30ff}\u{3400}-\u{4dbf}\u{4e00}-\u{9fff}\u{f900}-\u{faff}\u{ff66}-\u{ff9f}]|[^\W_]+")
        .unwrap()
});
static LEAD_TAGS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:\s*【\s*[^】\n]{1,24}\s*】)+").unwrap());
static FENCE_HEAD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^```[A-Za-z]*").unwrap());
pub static FENCE_RE: LazyLock<FancyRegex> =
    LazyLock::new(|| FancyRegex::new(r"(?:^```[A-Za-z]*\s*|\s*```$)").unwrap());

const ECHO_TAIL: &str = " \t,，.。…、;；:：!！?？-—–'\"’”」』)）";
const QUOTE_OPENERS: &str = "'\"‘“「『";

const BLURT_LEAD_WORDS: &[&str] = &[
    "wait",
    "hold",
    "on",
    "hang",
    "yeah",
    "yes",
    "yep",
    "yup",
    "no",
    "nope",
    "nah",
    "hmm",
    "hm",
    "mm",
    "mmm",
    "huh",
    "hah",
    "ha",
    "haha",
    "hahaha",
    "heh",
    "oh",
    "ah",
    "aw",
    "ooh",
    "okay",
    "ok",
    "well",
    "right",
    "so",
    "um",
    "uh",
    "hey",
    "wow",
    "whoa",
    "ugh",
    "oops",
    "see",
    "look",
    "geez",
    "god",
    "man",
    "dude",
    "honestly",
    "嗯",
    "哦",
    "啊",
    "呃",
    "诶",
    "欸",
    "呀",
    "哈",
    "哈哈",
    "等",
    "等等",
    "等一下",
    "等下",
    "好",
    "好吧",
    "好的",
    "是",
    "是的",
    "对",
    "对了",
    "行",
    "哇",
    "啧",
    "噢",
    "唔",
    "嘛",
    "那",
    "那个",
    "不",
    "不是",
    "え",
    "えっ",
    "ええ",
    "うん",
    "ううん",
    "ああ",
    "あ",
    "まあ",
    "はい",
    "いや",
    "ちょっと",
    "待って",
    "えー",
    "へえ",
    "ふーん",
];

const NEGATIONS: &[&str] = &[
    "not", "no", "never", "nothing", "nobody", "none", "nor", "neither", "cannot", "without", "不",
    "没", "沒", "别", "別", "非", "无", "無", "未", "莫", "勿",
];

pub fn is_p_s_z_c(ch: char) -> bool {
    matches!(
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
            | GeneralCategory::Control
            | GeneralCategory::Format
            | GeneralCategory::Surrogate
            | GeneralCategory::PrivateUse
            | GeneralCategory::Unassigned
    )
}

pub fn is_cjk_char(ch: char) -> bool {
    let mut buf = [0u8; 4];
    CJK_RE.is_match(ch.encode_utf8(&mut buf))
}

#[derive(Debug, Clone)]
pub struct MatchUnit {
    pub ch: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub boundary: bool,
}

pub fn match_units(s: &str, reply: bool) -> Vec<MatchUnit> {
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let n = chars.len();
    let mut units = Vec::new();
    for idx in 0..n {
        let (byte_i, ch) = chars[idx];
        if ch.is_whitespace() || is_p_s_z_c(ch) {
            continue;
        }
        let nxt = if idx + 1 < n {
            Some(chars[idx + 1].1)
        } else {
            None
        };
        let nxt2 = if idx + 2 < n {
            Some(chars[idx + 2].1)
        } else {
            None
        };
        let boundary = if reply {
            let base = nxt.is_none_or(|c| c.is_whitespace() || is_p_s_z_c(c));
            let inner_apos = nxt.is_some_and(|c| c == '\'' || c == '’')
                && nxt2.is_some_and(|c| c.is_alphabetic());
            base && !inner_apos
        } else {
            nxt.is_none_or(|c| c.is_whitespace() || is_p_s_z_c(c) || is_cjk_char(c))
                || is_cjk_char(ch)
        };
        let nfkc: String = ch.nfkc().collect();
        let chosen = if nfkc.chars().count() == 1 {
            nfkc.to_lowercase()
        } else {
            ch.to_lowercase().to_string()
        };
        units.push(MatchUnit {
            ch: chosen,
            start_byte: byte_i,
            end_byte: byte_i + ch.len_utf8(),
            boundary,
        });
    }
    units
}

pub fn blurt_threshold(blurt: Option<&str>) -> usize {
    let units = match_units(blurt.unwrap_or(""), false);
    if units.is_empty() {
        return 0;
    }
    let cjk = units
        .iter()
        .filter(|u| u.ch.chars().next().is_some_and(is_cjk_char))
        .count();
    if cjk * 2 > units.len() {
        BLURT_MIN_CJK
    } else {
        BLURT_MIN_LATIN
    }
}

fn repeat_counts(blurt: &str, bu: &[MatchUnit], matched: usize) -> bool {
    if matched == 0 {
        return false;
    }
    if matched >= bu.len() {
        return true;
    }
    if (matched as f64) / (bu.len() as f64) >= BLURT_MIN_SHARE {
        return true;
    }
    let span = &blurt[bu[matched - 1].end_byte..bu[matched].start_byte];
    CLAUSE_PUNCT_RE.is_match(span)
}

fn is_lead_word(s: &str) -> bool {
    BLURT_LEAD_WORDS.contains(&s)
}

fn is_lead_in(letters: &str) -> bool {
    let chars: Vec<(usize, char)> = letters.char_indices().collect();
    let n = chars.len();
    if n == 0 {
        return true;
    }
    let mut byte_bounds: Vec<usize> = chars.iter().map(|&(i, _)| i).collect();
    byte_bounds.push(letters.len());
    let mut ok = vec![false; n + 1];
    ok[0] = true;
    for i in 1..=n {
        let lo = i.saturating_sub(8);
        ok[i] = (lo..i).any(|j| ok[j] && is_lead_word(&letters[byte_bounds[j]..byte_bounds[i]]));
    }
    ok[n]
}

fn could_be_lead_in(letters: &str) -> bool {
    let chars: Vec<(usize, char)> = letters.char_indices().collect();
    let n = chars.len();
    let mut byte_bounds: Vec<usize> = chars.iter().map(|&(i, _)| i).collect();
    byte_bounds.push(letters.len());
    let mut ok = vec![false; n + 1];
    ok[0] = true;
    for i in 1..=n {
        let lo = i.saturating_sub(8);
        ok[i] = (lo..i).any(|j| ok[j] && is_lead_word(&letters[byte_bounds[j]..byte_bounds[i]]));
    }
    let tail_lo = n.saturating_sub(8);
    (tail_lo..=n).any(|j| {
        if !ok[j] {
            return false;
        }
        let frag = &letters[byte_bounds[j]..byte_bounds[n]];
        BLURT_LEAD_WORDS.iter().any(|w| w.starts_with(frag))
    })
}

pub fn strip_echo_tail(rest: &str) -> &str {
    let chars: Vec<(usize, char)> = rest.char_indices().collect();
    let mut idx = 0usize;
    while idx < chars.len() {
        let (b, ch) = chars[idx];
        if !ECHO_TAIL.contains(ch) {
            break;
        }
        if QUOTE_OPENERS.contains(ch)
            && idx + 1 < chars.len()
            && chars[idx + 1].1.is_alphanumeric()
            && (idx == 0 || chars[idx - 1].1.is_whitespace())
        {
            return &rest[b..];
        }
        idx += 1;
    }
    if idx < chars.len() {
        &rest[chars[idx].0..]
    } else {
        ""
    }
}

fn run_counts(blurt: &str, bu: &[MatchUnit], start: usize, run: usize) -> bool {
    if run == 0 {
        return false;
    }
    if start == 0 {
        return repeat_counts(blurt, bu, run);
    }
    if (run as f64) / (bu.len() as f64) < BLURT_MIN_CLAUSE_SHARE {
        return false;
    }
    let between = &blurt[bu[start - 1].end_byte..bu[start].start_byte];
    if !LEAD_BOUNDARY_RE.is_match(between) {
        return false;
    }
    let end = start + run;
    if end >= bu.len() {
        return true;
    }
    let after = &blurt[bu[end - 1].end_byte..bu[end].start_byte];
    CLAUSE_PUNCT_RE.is_match(after)
}

fn align(tu: &[MatchUnit], bu: &[MatchUnit], ts: usize, bs: usize) -> (usize, usize, usize) {
    let mut i = 0usize;
    let mut last_boundary = 0usize;
    let mut cut = 0usize;
    let n = (tu.len() - ts).min(bu.len() - bs);
    while i < n && tu[ts + i].ch == bu[bs + i].ch {
        if tu[ts + i].boundary && bu[bs + i].boundary {
            last_boundary = i + 1;
            cut = tu[ts + i].end_byte;
        }
        i += 1;
    }
    (i, last_boundary, cut)
}

fn blurt_alignment(
    text: &str,
    blurt: Option<&str>,
) -> (&'static str, usize, usize, bool, usize, usize) {
    let b_str = blurt.unwrap_or("");
    let bu = match_units(b_str, false);
    let tu = match_units(text, false);
    let threshold = blurt_threshold(blurt);
    if bu.is_empty() {
        return ("no", 0, 0, false, 0, 0);
    }
    if tu.is_empty() {
        return ("pending", 0, 0, false, threshold, 0);
    }
    let mut blurt_starts = vec![0usize];
    for (k, u) in bu.iter().enumerate().take(bu.len().saturating_sub(1)) {
        if u.boundary {
            blurt_starts.push(k + 1);
        }
    }
    let mut text_starts = vec![0usize];
    for (k, u) in tu
        .iter()
        .enumerate()
        .take(tu.len().saturating_sub(1).min(BLURT_MAX_LEAD))
    {
        if u.boundary {
            let lead: String = tu[..=k].iter().map(|x| x.ch.as_str()).collect();
            if !is_lead_in(&lead) {
                break;
            }
            text_starts.push(k + 1);
        }
    }

    let mut best: Option<(usize, usize, bool, usize)> = None;
    let mut pending: Option<(usize, usize)> = None;
    for &ts in &text_starts {
        for &bs in &blurt_starts {
            let (i, last_boundary, cut) = align(&tu, &bu, ts, bs);
            if i == 0 {
                continue;
            }
            let whole = bs == 0 && i == bu.len() && last_boundary == i;
            if whole || (last_boundary >= threshold && run_counts(b_str, &bu, bs, last_boundary)) {
                if best.is_none_or(|b| cut > b.0) {
                    best = Some((cut, last_boundary, whole, bs));
                }
            } else if ts + i == tu.len()
                && bs + i < bu.len()
                && pending.is_none_or(|p| last_boundary > p.0)
            {
                pending = Some((last_boundary, bs));
            }
        }
    }
    if let Some((cut, matched, whole, bs)) = best {
        return ("strip", cut, matched, whole, threshold, bs);
    }
    if let Some((matched, bs)) = pending {
        return ("pending", 0, matched, false, threshold, bs);
    }
    ("no", 0, 0, false, threshold, 0)
}

pub fn match_blurt_prefix(
    text: &str,
    blurt: Option<&str>,
) -> (&'static str, usize, usize, bool, usize) {
    let (state, cut, matched, full, threshold, _) = blurt_alignment(text, blurt);
    (state, cut, matched, full, threshold)
}

pub fn dedupe_echo_only(text: &str, blurt: Option<&str>) -> String {
    let (state, cut, matched, _full, threshold, start) = blurt_alignment(text, blurt);
    if state == "strip" {
        return strip_echo_tail(&text[cut..]).to_string();
    }
    let b_str = blurt.unwrap_or("");
    if state == "pending"
        && matched >= threshold
        && run_counts(b_str, &match_units(b_str, false), start, matched)
    {
        return String::new();
    }
    text.to_string()
}

pub fn sequence_matching_blocks(a: &[char], b: &[char]) -> Vec<(usize, usize, usize)> {
    let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
    for (i, &elt) in b.iter().enumerate() {
        b2j.entry(elt).or_default().push(i);
    }

    fn find_longest_match(
        a: &[char],
        b: &[char],
        b2j: &HashMap<char, Vec<usize>>,
        alo: usize,
        ahi: usize,
        blo: usize,
        bhi: usize,
    ) -> (usize, usize, usize) {
        let mut besti = alo;
        let mut bestj = blo;
        let mut bestsize = 0usize;
        let mut j2len: HashMap<usize, usize> = HashMap::new();
        for (i, &ai) in a.iter().enumerate().take(ahi).skip(alo) {
            let mut newj2len: HashMap<usize, usize> = HashMap::new();
            if let Some(js) = b2j.get(&ai) {
                for &j in js {
                    if j < blo {
                        continue;
                    }
                    if j >= bhi {
                        break;
                    }
                    let k = j2len.get(&(j.wrapping_sub(1))).copied().unwrap_or(0) + 1;
                    newj2len.insert(j, k);
                    if k > bestsize {
                        besti = i + 1 - k;
                        bestj = j + 1 - k;
                        bestsize = k;
                    }
                }
            }
            j2len = newj2len;
        }
        while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
            besti -= 1;
            bestj -= 1;
            bestsize += 1;
        }
        while besti + bestsize < ahi
            && bestj + bestsize < bhi
            && a[besti + bestsize] == b[bestj + bestsize]
        {
            bestsize += 1;
        }
        (besti, bestj, bestsize)
    }

    let mut queue = vec![(0usize, a.len(), 0usize, b.len())];
    let mut matching_blocks = Vec::new();
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = find_longest_match(a, b, &b2j, alo, ahi, blo, bhi);
        if k > 0 {
            matching_blocks.push((i, j, k));
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    matching_blocks.sort_unstable();
    let mut non_adjacent = Vec::new();
    let (mut i1, mut j1, mut k1) = (0usize, 0usize, 0usize);
    for (i2, j2, k2) in matching_blocks {
        if i1 + k1 == i2 && j1 + k1 == j2 {
            k1 += k2;
        } else {
            if k1 > 0 {
                non_adjacent.push((i1, j1, k1));
            }
            (i1, j1, k1) = (i2, j2, k2);
        }
    }
    if k1 > 0 {
        non_adjacent.push((i1, j1, k1));
    }
    non_adjacent.push((a.len(), b.len(), 0));
    non_adjacent
}

pub fn difflib_ratio(a: &str, b: &str) -> f64 {
    let av: Vec<char> = a.chars().collect();
    let bv: Vec<char> = b.chars().collect();
    let total = av.len() + bv.len();
    if total == 0 {
        return 1.0;
    }
    let matches: usize = sequence_matching_blocks(&av, &bv).iter().map(|m| m.2).sum();
    (2.0 * matches as f64) / (total as f64)
}

pub fn similarity(a: &str, b: &str) -> f64 {
    let na = norm_for_match(a);
    let nb = norm_for_match(b);
    if na.is_empty() || nb.is_empty() {
        return 0.0;
    }
    difflib_ratio(&na, &nb)
}

type RepeatCache = Mutex<Option<((u128, u64), bool)>>;
type BestEcho = (usize, usize, bool, usize);
type PendingEcho = (usize, usize);

static REPEAT_CACHE: LazyLock<RepeatCache> = LazyLock::new(|| Mutex::new(None));

pub fn repeat_filter_on() -> bool {
    let path = Path::new("config/build_f.json");
    let Ok(meta) = fs::metadata(path) else {
        return true;
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let key = (mtime, meta.len());
    let mut guard = REPEAT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((seen_key, val)) = *guard
        && seen_key == key
    {
        return val;
    }
    let on = fs::read_to_string(path)
        .ok()
        .and_then(|raw| {
            let clean = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
            serde_json::from_str::<serde_json::Value>(clean).ok()
        })
        .is_none_or(|v| v.get("repeat_filter") != Some(&serde_json::Value::Bool(false)));
    *guard = Some((key, on));
    on
}

fn words_set(text: &str, is_final: bool) -> std::collections::HashSet<String> {
    let nfkc: String = text.nfkc().collect();
    let mut t = nfkc.to_lowercase().replace('’', "'");
    if !is_final {
        let chars: Vec<(usize, char)> = t.char_indices().collect();
        let mut end_idx = chars.len();
        while end_idx > 0 {
            let ch = chars[end_idx - 1].1;
            if ch == '\'' || (ch.is_alphanumeric() && !is_cjk_char(ch)) {
                end_idx -= 1;
            } else {
                break;
            }
        }
        let cutoff = if end_idx < chars.len() {
            chars[end_idx].0
        } else {
            t.len()
        };
        t.truncate(cutoff);
    }
    let normalized = t.replace("n't", " not");
    WORD_RE
        .find_iter(&normalized)
        .map(|m| m.as_str().to_string())
        .collect()
}

fn echo_alignment(
    text: &str,
    blurt: Option<&str>,
    closed: bool,
) -> (Option<BestEcho>, Option<PendingEcho>, bool) {
    let b_str = blurt.unwrap_or("");
    let bu = match_units(b_str, false);
    let tu = match_units(text, true);
    if bu.is_empty() {
        return (None, None, false);
    }
    if tu.is_empty() {
        return (None, None, true);
    }
    let mut blurt_starts = vec![0usize];
    for (k, u) in bu.iter().enumerate().take(bu.len().saturating_sub(1)) {
        if u.boundary {
            blurt_starts.push(k + 1);
        }
    }
    let mut text_starts = vec![0usize];
    let mut lead = tu.len() <= BLURT_MAX_LEAD;
    for (k, u) in tu
        .iter()
        .enumerate()
        .take(tu.len().saturating_sub(1).min(BLURT_MAX_LEAD))
    {
        if u.boundary {
            let prefix: String = tu[..=k].iter().map(|x| x.ch.as_str()).collect();
            if !is_lead_in(&prefix) {
                lead = false;
                break;
            }
            text_starts.push(k + 1);
        }
    }
    let full_letters: String = tu.iter().map(|x| x.ch.as_str()).collect();
    let mut is_open = lead && could_be_lead_in(&full_letters);
    let threshold = blurt_threshold(blurt);
    let mut best: Option<(usize, usize, bool, usize)> = None;
    let mut pending: Option<(usize, usize)> = None;
    for &ts in &text_starts {
        for &bs in &blurt_starts {
            let (i, last_boundary, cut) = align(&tu, &bu, ts, bs);
            if i == 0 {
                continue;
            }
            if ts + i == tu.len() {
                is_open = true;
            }
            let whole = bs == 0 && i == bu.len() && last_boundary == i;
            let counts =
                whole || (last_boundary >= threshold && run_counts(b_str, &bu, bs, last_boundary));
            if counts && !(closed && ts + i == tu.len()) {
                if best.is_none_or(|b| cut > b.0) {
                    best = Some((cut, last_boundary, whole, bs));
                }
            } else if !counts
                && ts + i == tu.len()
                && bs + i < bu.len()
                && pending.is_none_or(|p| last_boundary > p.0)
            {
                pending = Some((last_boundary, bs));
            }
        }
    }
    (best, pending, is_open)
}

fn pending_counts(blurt: Option<&str>, pending: Option<(usize, usize)>) -> bool {
    let b_str = blurt.unwrap_or("");
    pending.is_some_and(|p| {
        p.0 >= blurt_threshold(blurt) && run_counts(b_str, &match_units(b_str, false), p.1, p.0)
    })
}

fn exact_cut(text: &str, blurt: Option<&str>, is_final: bool) -> Option<usize> {
    let (best, pending, is_open) = echo_alignment(text, blurt, false);
    if !is_final && is_open {
        return None;
    }
    if let Some((cut, _, _, _)) = best {
        let rest = strip_echo_tail(&text[cut..]);
        if !is_final && rest.is_empty() {
            return None;
        }
        return Some(text.len() - rest.len());
    }
    if is_final && pending_counts(blurt, pending) {
        return Some(text.len());
    }
    Some(0)
}

fn near_cut(text: &str, said: Option<&str>, is_final: bool) -> Option<usize> {
    let said_str = said.unwrap_or("");
    let n_said = norm_for_match(said_str).chars().count();
    if n_said == 0 {
        return Some(0);
    }
    let longest = (n_said as f64) * (2.0 / REPEAT_SIMILARITY - 1.0);
    let allowed = words_set(said_str, true);
    let mut ends: Vec<usize> = SENTENCE_END_RE.find_iter(text).map(|m| m.end()).collect();
    if is_final {
        ends.push(text.len());
    }
    let mut best = REPEAT_SIMILARITY;
    let mut cut = 0usize;
    let neg_allowed: Vec<&str> = NEGATIONS
        .iter()
        .copied()
        .filter(|w| allowed.contains(*w))
        .collect();
    for end in ends {
        let head = &text[..end];
        let w = words_set(head, true);
        if (norm_for_match(head).chars().count() as f64) > longest || !w.is_subset(&allowed) {
            break;
        }
        let neg_head: Vec<&str> = NEGATIONS
            .iter()
            .copied()
            .filter(|n| w.contains(*n))
            .collect();
        if neg_head != neg_allowed {
            continue;
        }
        let score = similarity(head, said_str);
        if score >= best {
            best = score;
            cut = end;
        }
    }
    if !is_final
        && (norm_for_match(text).chars().count() as f64) <= longest
        && words_set(text, false).is_subset(&allowed)
    {
        return None;
    }
    Some(cut)
}

pub fn near_copy_cut(text: &str, said: Option<&str>, is_final: bool) -> (&'static str, usize) {
    match near_cut(text, said, is_final) {
        None => ("pending", 0),
        Some(0) => ("no", 0),
        Some(cut) => ("strip", cut),
    }
}

pub fn echo_cut(text: &str, blurt: Option<&str>, mode: &str, is_final: bool) -> Option<usize> {
    if blurt.unwrap_or("").trim().is_empty() {
        return Some(0);
    }
    let exact = exact_cut(text, blurt, is_final)?;
    let near = near_cut(text, blurt, is_final)?;
    let mut cuts = vec![exact];
    if near > 0 {
        let rest = strip_echo_tail(&text[near..]);
        if !is_final && rest.is_empty() {
            return None;
        }
        cuts.push(text.len() - rest.len());
    }
    if mode == "whole" {
        cuts.retain(|&c| c == text.len() || SENTENCE_DONE_RE.is_match(&text[..c]));
    }
    Some(cuts.into_iter().max().unwrap_or(0))
}

pub fn lead_tags_len(text: &str) -> usize {
    LEAD_TAGS_RE.find(text).map_or(0, |m| m.end())
}

fn tag_may_open(text: &str) -> bool {
    let t = text.trim_start();
    if let Some(after) = t.strip_prefix('【') {
        return !after.contains('】')
            && !after.contains('\n')
            && after.trim().chars().count() <= 24;
    }
    false
}

pub fn cut_echo(
    text: &str,
    blurt: Option<&str>,
    mode: &str,
    is_final: bool,
) -> Option<(String, String)> {
    let blurt_str = blurt.unwrap_or("");
    let k = lead_tags_len(text);
    let b = lead_tags_len(blurt_str);
    let (mut tags, body) = (&text[..k], &text[k..]);
    if !is_final && tag_may_open(body) {
        return None;
    }
    let cut = echo_cut(body, Some(&blurt_str[b..]), mode, is_final)?;
    if cut == 0 {
        return Some((String::new(), text.to_string()));
    }
    if b > 0 && norm_for_match(tags) == norm_for_match(&blurt_str[..b]) {
        tags = "";
    }
    Some((tags.to_string(), body[cut..].to_string()))
}

pub fn dedupe_blurt(text: &str, blurt: Option<&str>, repeat_filter: Option<bool>) -> String {
    if !repeat_filter.unwrap_or_else(repeat_filter_on) {
        return dedupe_echo_only(text, blurt);
    }
    cut_echo(text, blurt, "full", true)
        .map_or_else(|| text.to_string(), |(tags, body)| format!("{tags}{body}"))
}

pub fn dedupe_whole_sentences(text: &str, blurt: Option<&str>) -> String {
    cut_echo(text, blurt, "whole", true)
        .map_or_else(|| text.to_string(), |(tags, body)| format!("{tags}{body}"))
}

pub fn echo_remainder(text: &str, blurt: Option<&str>) -> Option<String> {
    let t_body = &text[lead_tags_len(text)..];
    let b_raw = blurt.unwrap_or("");
    let b_body = &b_raw[lead_tags_len(b_raw)..];
    if t_body.is_empty() || echo_cut(t_body, Some(b_body), "full", true) != Some(t_body.len()) {
        return None;
    }
    let bu = match_units(b_body, false);
    let (best, pending, _) = echo_alignment(t_body, Some(b_body), false);
    let end = if let Some((cut, matched, _, bs)) = best
        && strip_echo_tail(&t_body[cut..]).is_empty()
    {
        Some(bs + matched)
    } else if best.is_none() && pending_counts(Some(b_body), pending) {
        pending.map(|p| p.1 + p.0)
    } else {
        None
    };
    let Some(end_idx) = end.filter(|&e| e > 0 && e < bu.len()) else {
        return Some(String::new());
    };
    let rest = strip_echo_tail(&b_body[bu[end_idx - 1].end_byte..]);
    if match_units(rest, false).is_empty() {
        Some(String::new())
    } else {
        Some(rest.to_string())
    }
}

pub fn whole_repeat(speech: &str, line: &str) -> bool {
    if similarity(speech, line) < REPEAT_SIMILARITY {
        return false;
    }
    let a: Vec<char> = norm_for_match(speech).chars().collect();
    let b: Vec<char> = norm_for_match(line).chars().collect();
    let common: usize = sequence_matching_blocks(&a, &b).iter().map(|m| m.2).sum();
    (a.len() - common) as f64 <= REPEAT_NEW_SHARE * (a.len() as f64)
}

fn lcs_unmatched(a: &str, b: &str) -> usize {
    let av: Vec<char> = a.chars().collect();
    let bv: Vec<char> = b.chars().collect();
    if bv.is_empty() {
        return av.len();
    }
    let mut dp = vec![0usize; bv.len() + 1];
    for &ac in &av {
        let mut prev_diag = 0usize;
        for (j, &bc) in bv.iter().enumerate() {
            let temp = dp[j + 1];
            if ac == bc {
                dp[j + 1] = prev_diag + 1;
            } else if dp[j] > dp[j + 1] {
                dp[j + 1] = dp[j];
            }
            prev_diag = temp;
        }
    }
    av.len().saturating_sub(dp[bv.len()])
}

pub fn could_be_whole_repeat(letters: &str, line: &str) -> bool {
    let b = norm_for_match(line);
    if b.is_empty() {
        return false;
    }
    let n_a = letters.chars().count();
    let n_b = b.chars().count();
    let longest = (n_b as f64) / (1.0 - REPEAT_NEW_SHARE);
    if (n_a as f64) > longest || (lcs_unmatched(letters, &b) as f64) > REPEAT_NEW_SHARE * longest {
        return false;
    }
    if n_a < OPENING_WINDOW_CJK {
        return true;
    }
    let cjk = letters
        .chars()
        .take(OPENING_WINDOW_CJK)
        .filter(|&c| is_cjk_char(c))
        .count();
    let (window, lead) = if cjk * 2 > OPENING_WINDOW_CJK {
        (OPENING_WINDOW_CJK, OPENING_LEAD_CJK)
    } else {
        (OPENING_WINDOW_LATIN, OPENING_LEAD_LATIN)
    };
    if n_a < window {
        return true;
    }
    let head: Vec<char> = letters.chars().take(window).collect();
    let bv: Vec<char> = b.chars().collect();
    let common: usize = sequence_matching_blocks(&head, &bv)
        .iter()
        .map(|m| m.2)
        .sum();
    (window - common) as f64 <= (lead as f64) + REPEAT_NEW_SHARE * (window as f64)
}

pub fn could_be_json_reply(raw: &str) -> bool {
    let mut s = raw.trim_start();
    if "```".starts_with(s) {
        return true;
    }
    if s.starts_with("```") {
        let head_len = FENCE_HEAD_RE.find(s).map_or(3, |m| m.end());
        s = s[head_len..].trim_start();
        if s.is_empty() {
            return true;
        }
    }
    if !s.starts_with('{') {
        return false;
    }
    s = s[1..].trim_start();
    if s.is_empty() || s.starts_with('}') {
        return true;
    }
    if !s.starts_with('"') {
        return false;
    }
    let bytes = s.as_bytes();
    let mut i = 1usize;
    while i < bytes.len() && bytes[i] != b'"' {
        i += if bytes[i] == b'\\' { 2 } else { 1 };
    }
    if i >= bytes.len() {
        return true;
    }
    let tail = s[i + 1..].trim_start();
    tail.is_empty() || tail.starts_with(':')
}

pub fn opening_check(raw: &str, said: &[String], is_final: bool) -> Option<bool> {
    let deep = crate::deep::extract_deep(raw, None, Some(true));
    if !is_final
        && !deep.segments.is_empty()
        && crate::deep::section_label(&deep.segments[0].text).is_some()
    {
        return None;
    }
    let speech = if is_final {
        deep.speech.as_str()
    } else {
        crate::deep::settled(&deep.speech)
    };
    let head: String = speech.chars().take(OPENING_CHECK_CHARS).collect();
    let letters = norm_for_match(&head);
    if letters.is_empty() {
        return None;
    }
    let mut undecided = false;
    for line in said {
        if is_final && whole_repeat(speech, line) {
            return Some(true);
        }
        let (_, pending, is_open) = echo_alignment(&head, Some(line), !is_final);
        let best = echo_alignment(&head, Some(line), !is_final).0;
        let near = near_cut(&head, Some(line), is_final);
        if best.is_some()
            || near.is_some_and(|c| c > 0)
            || (is_final && pending_counts(Some(line), pending))
        {
            return Some(true);
        }
        if !is_final && (is_open || near.is_none() || could_be_whole_repeat(&letters, line)) {
            undecided = true;
        }
    }
    if !undecided {
        Some(false)
    } else if speech.chars().count() > OPENING_CHECK_CHARS {
        Some(true)
    } else {
        None
    }
}

pub fn opening_repeats(raw: &str, said: &[String]) -> Option<bool> {
    if could_be_json_reply(raw) {
        return None;
    }
    if let Some(m) = crate::deep::THINK_RE.find(raw) {
        let before = &raw[..m.start()];
        let ans = opening_check(before, said, false).or_else(|| opening_check(before, said, true));
        if ans.is_some() {
            return ans;
        }
    }
    opening_check(raw, said, false)
}
