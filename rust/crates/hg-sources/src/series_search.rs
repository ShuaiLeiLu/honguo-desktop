//! Season title parsing, series season discovery and sequel search.

use crate::models::normalize_search_text;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

fn season_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(.*?)(?:(?:第)?([一二三四五六七八九十百零两0-9]+)[季部]|[（(](?:第)?([一二三四五六七八九十百零两0-9]+)(?:[季部])?[）)]|season([0-9]+))$")
            .unwrap()
    })
}

fn space_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").unwrap())
}

pub fn season_title(title: &str) -> Value {
    let nfkc: String = title.nfkc().collect();
    let text = space_re().replace_all(&nfkc, "").to_lowercase();
    let Some(caps) = season_re().captures(&text) else {
        return json!({"base": text, "season": 1, "explicit": false});
    };
    let group2 = caps.get(2).map(|m| m.as_str());
    let group3 = caps.get(3).map(|m| m.as_str());
    let group4 = caps.get(4).map(|m| m.as_str());
    let value = group2.or(group3).or(group4).unwrap_or("1");
    let parsed_ascii = if value.chars().all(|c| c.is_ascii_digit()) {
        value.parse::<i64>().ok()
    } else {
        None
    };
    let season: i64 = if let Some(v) = parsed_ascii {
        v
    } else {
        let digit_of = |c: char| -> i64 {
            match c {
                '零' => 0,
                '一' => 1,
                '二' => 2,
                '两' => 2,
                '三' => 3,
                '四' => 4,
                '五' => 5,
                '六' => 6,
                '七' => 7,
                '八' => 8,
                '九' => 9,
                _ => 0,
            }
        };
        let mut n = 0i64;
        let mut digit = 0i64;
        for ch in value.chars() {
            if ch == '十' || ch == '百' {
                n += (if digit != 0 { digit } else { 1 }) * if ch == '十' { 10 } else { 100 };
                digit = 0;
            } else {
                digit = digit_of(ch);
            }
        }
        if value.contains('十') || value.contains('百') {
            n + digit
        } else {
            let joined: String = value.chars().map(|c| digit_of(c).to_string()).collect();
            joined.parse::<i64>().unwrap_or(0)
        }
    };
    if group3.is_some() && season > 99 {
        return json!({"base": text, "season": 1, "explicit": false});
    }
    if season < 1 {
        return json!({"base": text, "season": 1, "explicit": false, "invalid": true});
    }
    json!({"base": caps.get(1).map(|m| m.as_str()).unwrap_or(""), "season": season, "explicit": true})
}

pub fn source_of(id: &str) -> Option<&'static str> {
    let hongguo = Regex::new(r"^\d{6,30}$").unwrap();
    if hongguo.is_match(id) {
        return Some("hongguo");
    }
    let xifan = Regex::new(r"^xifan:[a-zA-Z0-9_-]+:[a-zA-Z0-9_-]+$").unwrap();
    if xifan.is_match(id) {
        return Some("xifan");
    }
    let hema = Regex::new(r"^hema:\d+$").unwrap();
    if hema.is_match(id) {
        return Some("hema");
    }
    None
}

fn str_field<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn string_or_num(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

pub struct SeasonInfo {
    pub base: String,
    pub season: i64,
    pub explicit: bool,
    pub invalid: bool,
}

pub fn parse_season(title: &str) -> SeasonInfo {
    let v = season_title(title);
    SeasonInfo {
        base: v
            .get("base")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        season: v.get("season").and_then(Value::as_i64).unwrap_or(1),
        explicit: v.get("explicit").and_then(Value::as_bool).unwrap_or(false),
        invalid: v.get("invalid").and_then(Value::as_bool).unwrap_or(false),
    }
}

pub fn family_key(series: &Value) -> String {
    let parsed = parse_season(str_field(series, "series_title"));
    let source = source_of(&string_or_num(series.get("series_id")));
    match source {
        Some(src) if !parsed.base.is_empty() && !parsed.invalid => {
            format!("{src}\u{0}{}", parsed.base)
        }
        _ => String::new(),
    }
}

pub fn season_of(series: &Value) -> i64 {
    let parsed = parse_season(str_field(series, "series_title"));
    if parsed.invalid {
        0
    } else {
        parsed.season
    }
}

pub fn find_sequels(series: &Value, candidates: &[Value], after_season: i64) -> Vec<Value> {
    let current = parse_season(str_field(series, "series_title"));
    let source = source_of(&string_or_num(series.get("series_id")));
    let Some(source) = source else {
        return Vec::new();
    };
    if current.base.is_empty() || current.invalid {
        return Vec::new();
    }
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(string_or_num(series.get("series_id")));
    let mut matched: Vec<(i64, Value)> = Vec::new();
    for candidate in candidates {
        let id = string_or_num(candidate.get("series_id"));
        let next = parse_season(str_field(candidate, "series_title"));
        if seen.contains(&id)
            || source_of(&id) != Some(source)
            || !next.explicit
            || next.invalid
            || next.base != current.base
            || next.season <= current.season.max(after_season)
        {
            continue;
        }
        seen.insert(id);
        matched.push((
            next.season,
            json!({
                "series_id": string_or_num(candidate.get("series_id")),
                "series_title": string_or_num(candidate.get("series_title")),
            }),
        ));
    }
    // Stable sort by season ascending (JS Array.sort is stable in modern V8).
    matched.sort_by_key(|(season, _)| *season);
    matched.into_iter().take(10).map(|(_, item)| item).collect()
}

pub fn find_prequels(
    series: &Value,
    candidates: &[Value],
    before_season: Option<i64>,
) -> Vec<Value> {
    let current = parse_season(str_field(series, "series_title"));
    let source = source_of(&string_or_num(series.get("series_id")));
    let Some(source) = source else {
        return Vec::new();
    };
    let upper = current.season.min(before_season.unwrap_or(i64::MAX));
    if current.base.is_empty() || current.invalid || upper <= 1 {
        return Vec::new();
    }
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(string_or_num(series.get("series_id")));
    let mut matched: Vec<Value> = Vec::new();
    for candidate in candidates {
        let id = string_or_num(candidate.get("series_id"));
        let prev = parse_season(str_field(candidate, "series_title"));
        if seen.contains(&id)
            || source_of(&id) != Some(source)
            || prev.invalid
            || prev.base != current.base
            || prev.season >= upper
        {
            continue;
        }
        seen.insert(id.clone());
        matched.push(json!({
            "series_id": id,
            "series_title": string_or_num(candidate.get("series_title")),
        }));
    }
    // JS comparator returns b.season - a.season; stable sort preserves first-seen order for equal seasons.
    matched.sort_by(|a, b| {
        let sa = parse_season(str_field(a, "series_title")).season;
        let sb = parse_season(str_field(b, "series_title")).season;
        sb.cmp(&sa)
    });
    matched.into_iter().take(10).collect()
}

pub fn find_series_seasons(series: &Value, candidates: &[Value]) -> Vec<Value> {
    let current_id = string_or_num(series.get("series_id"));
    let current = parse_season(str_field(series, "series_title"));
    let Some(source) = source_of(&current_id) else {
        return Vec::new();
    };
    if current.base.is_empty() || current.invalid {
        return Vec::new();
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut list: Vec<Value> = Vec::new();
    let mut all: Vec<&Value> = vec![series];
    all.extend(candidates.iter());
    for candidate in all {
        let id = string_or_num(candidate.get("series_id"));
        let title = str_field(candidate, "series_title").trim().to_string();
        if id.is_empty() || title.is_empty() || seen.contains(&id) || source_of(&id) != Some(source)
        {
            continue;
        }
        let parsed = parse_season(&title);
        if parsed.invalid || parsed.base != current.base {
            continue;
        }
        seen.insert(id.clone());
        list.push(json!({
            "series_id": id,
            "series_title": title,
            "season": parsed.season,
            "current": id == current_id,
        }));
    }
    list.sort_by(|a, b| {
        let sa = a["season"].as_i64().unwrap_or(0);
        let sb = b["season"].as_i64().unwrap_or(0);
        if sa != sb {
            return sa.cmp(&sb);
        }
        match (
            a["current"].as_bool().unwrap_or(false),
            b["current"].as_bool().unwrap_or(false),
        ) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => std::cmp::Ordering::Equal,
        }
    });
    list.into_iter().take(20).collect()
}

pub fn sequel_keyword(series: &Value) -> String {
    parse_season(str_field(series, "series_title")).base
}

fn similar_titles(left: &str, right: &str) -> bool {
    let a: Vec<char> = left.chars().collect();
    let b: Vec<char> = right.chars().collect();
    let length = a.len().max(b.len());
    let limit = (length / 5).min(2);
    if a.len().min(b.len()) < 4 || length > 200 || a.len().abs_diff(b.len()) > limit {
        return false;
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut current = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            current[j] = (current[j - 1] + 1)
                .min(previous[j] + 1)
                .min(previous[j - 1] + cost);
        }
        if current.iter().min().copied().unwrap_or(usize::MAX) > limit {
            return false;
        }
        previous = current;
    }
    previous[b.len()] <= limit
}

fn normalize_similar(title: &str) -> String {
    let punct = Regex::new(r"[\p{P}\p{S}]").unwrap();
    let nums = Regex::new(r"[零〇一二三四五六七八九十百两0-9]+").unwrap();
    let a = punct.replace_all(title, "");
    nums.replace_all(&a, "#").to_string()
}

pub fn find_similar_series(series: &Value, candidates: &[Value]) -> Vec<Value> {
    let current = parse_season(str_field(series, "series_title"));
    let family = family_key(series);
    if family.is_empty() {
        return Vec::new();
    }
    let title = normalize_similar(&current.base);
    let source = source_of(&string_or_num(series.get("series_id")));
    let current_id = string_or_num(series.get("series_id"));
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(current_id);
    let mut results = Vec::new();
    // Latest map keyed by candidate id; JS Map keeps last value at first insertion order.
    let mut latest: HashMap<String, &Value> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for candidate in candidates {
        let id = string_or_num(candidate.get("series_id"));
        if !latest.contains_key(&id) {
            order.push(id.clone());
        }
        latest.insert(id, candidate);
    }
    for key in order {
        let Some(candidate) = latest.get(&key).copied() else {
            continue;
        };
        let id = string_or_num(candidate.get("series_id"));
        let next = parse_season(str_field(candidate, "series_title"));
        if seen.contains(&id)
            || source_of(&id) != source
            || next.invalid
            || family_key(candidate) == family
        {
            continue;
        }
        if !similar_titles(&title, &normalize_similar(&next.base)) {
            continue;
        }
        seen.insert(id.clone());
        results.push(json!({
            "series_id": id,
            "series_title": string_or_num(candidate.get("series_title")),
        }));
        if results.len() == 5 {
            break;
        }
    }
    results
}

fn ranked_unique(results: &[Value], keyword: &str) -> Vec<Value> {
    let normalized = normalize_search_text(keyword);
    let score = |title: &str| -> i32 {
        if normalized.is_empty() {
            2
        } else if title == normalized {
            0
        } else if title.contains(&normalized) {
            1
        } else {
            2
        }
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut filtered: Vec<Value> = Vec::new();
    for item in results {
        let sid = string_or_num(item.get("series_id"));
        let title = item
            .get("series_title")
            .and_then(Value::as_str)
            .unwrap_or("");
        if sid.is_empty() || title.is_empty() || seen.contains(&sid) {
            continue;
        }
        seen.insert(sid);
        filtered.push(item.clone());
    }
    filtered.sort_by_key(|item| score(&normalize_search_text(str_field(item, "series_title"))));
    filtered
}

fn chinese_season_number(season: i64) -> String {
    let digits = ['零', '一', '二', '三', '四', '五', '六', '七', '八', '九'];
    if season < 10 {
        digits[season as usize].to_string()
    } else {
        let tens = if season < 20 {
            String::new()
        } else {
            digits[(season / 10) as usize].to_string()
        };
        let ones = if season % 10 != 0 {
            digits[(season % 10) as usize].to_string()
        } else {
            String::new()
        };
        format!("{tens}十{ones}")
    }
}

pub fn season_queries(base: &str, season: i64, unit: &str) -> Vec<String> {
    if base.is_empty() || !(1..=99).contains(&season) {
        return Vec::new();
    }
    let suffix = if unit == "部" { "部" } else { "季" };
    vec![
        format!("{base}第{} {suffix}", chinese_season_number(season)).replace(' ', ""),
        format!("{base}第{season}{suffix}"),
    ]
}

pub struct SearchOptions {
    pub fuzzy: bool,
    pub deadline: u64,
}

pub fn search_series<F>(
    keyword: &str,
    mut search: F,
    known_series: &[Value],
    after_season: i64,
    before_season: i64,
    season_unit: &str,
    deadline: u64,
    now_ms: impl Fn() -> u64,
) -> Value
where
    F: FnMut(&str, &SearchOptions) -> Value,
{
    let kw = keyword.trim();
    if kw.is_empty() || kw.chars().count() > 200 {
        return json!({"success": false, "results": [], "error": "请输入 1 至 200 字的搜索词"});
    }
    let primary = search(
        kw,
        &SearchOptions {
            fuzzy: true,
            deadline,
        },
    );
    if primary.get("success").and_then(Value::as_bool) != Some(true) {
        if primary.is_object() && primary.get("success").is_some() {
            return primary;
        }
        return json!({"success": false, "results": [], "error": "搜索暂不可用"});
    }
    let mut results: Vec<Value> = primary
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let parsed = parse_season(kw);
    let mut queries: Vec<String> = Vec::new();
    if !parsed.base.is_empty() && !parsed.invalid && parsed.season <= 99 {
        if parsed.explicit {
            let kw_norm = normalize_search_text(kw);
            let exact = results
                .iter()
                .any(|item| normalize_search_text(str_field(item, "series_title")) == kw_norm);
            if !exact {
                queries.push(parsed.base.clone());
            }
        } else {
            let mut seasons: Vec<i64> = Vec::new();
            for item in results.iter().chain(known_series.iter()) {
                let parsed_item = parse_season(str_field(item, "series_title"));
                if parsed_item.base == parsed.base && !parsed_item.invalid {
                    seasons.push(parsed_item.season);
                }
            }
            if !seasons.is_empty() {
                let known: HashSet<i64> = seasons.into_iter().collect();
                if before_season > 1 {
                    let mut prev = (before_season - 1).min(99);
                    while prev >= 1 && known.contains(&prev) {
                        prev -= 1;
                    }
                    queries = season_queries(&parsed.base, prev, season_unit);
                } else {
                    let mut next = after_season + 1;
                    while next <= 99 && known.contains(&next) {
                        next += 1;
                    }
                    if next >= 2 {
                        queries = season_queries(&parsed.base, next, season_unit);
                    }
                }
            }
        }
    }
    let mut errors: Vec<String> = Vec::new();
    for query in &queries {
        if deadline != 0 && now_ms() >= deadline {
            errors.push("搜索时间预算已用完".to_string());
            break;
        }
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            search(
                query,
                &SearchOptions {
                    fuzzy: false,
                    deadline,
                },
            )
        })) {
            Ok(response) => {
                if response.get("success").and_then(Value::as_bool) == Some(true) {
                    if let Some(items) = response.get("results").and_then(Value::as_array) {
                        results.extend(items.iter().cloned());
                    }
                } else {
                    let msg = response
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("来源未返回结果")
                        .to_string();
                    errors.push(msg);
                }
            }
            Err(_) => errors.push("来源未返回结果".to_string()),
        }
    }
    let supplement_error = if errors.is_empty() {
        String::new()
    } else {
        let mut uniq = Vec::new();
        for e in errors {
            if !uniq.contains(&e) {
                uniq.push(e);
            }
        }
        format!("补充搜索未完成：{}", uniq.join("；"))
    };
    let primary_error = primary
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let partial_errors: Vec<String> = [primary_error, supplement_error]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    let mut out = primary.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.insert("results".into(), Value::Array(ranked_unique(&results, kw)));
        if !partial_errors.is_empty() {
            obj.insert("partial".into(), Value::Bool(true));
            obj.insert("error".into(), Value::String(partial_errors.join("；")));
        }
    }
    out
}

pub fn find_series_sequels<F>(
    series: &Value,
    local_candidates: &[Value],
    mut search: F,
    local_only: bool,
    direction: &str,
    deadline: u64,
    now_ms: impl Fn() -> u64,
) -> Value
where
    F: FnMut(&str, &SearchOptions) -> Value,
{
    let is_all = direction == "all";
    let is_prev = direction == "prev";
    let parsed = parse_season(str_field(series, "series_title"));
    let source = source_of(&string_or_num(series.get("series_id")));
    let Some(_source) = source else {
        let label = if is_all {
            "查找同系列多季"
        } else if is_prev {
            "查找上一季"
        } else {
            "查找下一季"
        };
        return json!({
            "success": false,
            "results": [],
            "error": format!("此来源暂不支持{label}，请按完整剧名搜索。"),
        });
    };
    if parsed.base.is_empty() || parsed.invalid || parsed.season > 99 {
        return json!({"success": false, "results": [], "error": "剧名或季数无法识别，请按完整剧名搜索。"});
    }
    if is_prev && parsed.season <= 1 {
        return json!({"success": true, "results": [], "candidates": [], "atFirstSeason": true});
    }
    let match_candidates = |candidates: &[Value]| -> Vec<Value> {
        if is_all {
            find_series_seasons(series, candidates)
        } else if is_prev {
            find_prequels(series, candidates, None)
        } else {
            find_sequels(series, candidates, 0)
        }
    };
    let local = match_candidates(local_candidates);
    if local_only {
        return json!({"success": true, "results": local, "candidates": local});
    }
    let title = str_field(series, "series_title").trim();
    let season_unit = if title.ends_with('部') || title.ends_with("部）") || title.ends_with("部)")
    {
        "部"
    } else {
        "季"
    };
    let mut known: Vec<Value> = vec![series.clone()];
    known.extend(local.iter().cloned());
    let response = search_series(
        &parsed.base,
        &mut search,
        &known,
        if is_prev { 1 } else { parsed.season },
        if is_prev { parsed.season } else { 0 },
        season_unit,
        deadline,
        now_ms,
    );
    if response.get("success").and_then(Value::as_bool) != Some(true) {
        let err = response
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("来源搜索失败");
        let suffix = if local.is_empty() {
            "；可稍后重试。"
        } else {
            "；已保留本机候选。"
        };
        return json!({
            "success": !local.is_empty(),
            "results": local,
            "candidates": local,
            "partial": true,
            "error": format!("联网查找未完成：{err}{suffix}"),
        });
    }
    let mut candidates = local.clone();
    if let Some(items) = response.get("results").and_then(Value::as_array) {
        candidates.extend(items.iter().cloned());
    }
    let mut out = json!({
        "success": true,
        "results": match_candidates(&candidates),
        "candidates": candidates,
    });
    if response.get("partial").and_then(Value::as_bool) == Some(true) {
        out["partial"] = json!(true);
        out["error"] = response.get("error").cloned().unwrap_or(Value::Null);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chinese_and_arabic_season_titles() {
        assert_eq!(
            season_title("春日来信"),
            json!({"base": "春日来信", "season": 1, "explicit": false})
        );
        assert_eq!(season_title("春日来信第二季")["season"], 2);
        assert_eq!(
            season_title("春日来信第2季"),
            json!({"base": "春日来信", "season": 2, "explicit": true})
        );
        assert_eq!(season_title("春日来信（二）")["season"], 2);
        assert_eq!(season_title("春日来信 Season 3")["season"], 3);
        assert_eq!(season_title("春日来信第十季")["season"], 10);
        assert_eq!(season_title("春日来信第二十一季")["season"], 21);
        assert_eq!(
            season_title("某某（2024）"),
            json!({"base": "某某(2024)", "season": 1, "explicit": false})
        );
        assert_eq!(season_title("某剧第零季")["invalid"], true);
        assert_eq!(source_of("7412345678901234567"), Some("hongguo"));
        assert_eq!(source_of("xifan:a:b"), Some("xifan"));
        assert_eq!(source_of("hema:123"), Some("hema"));
    }

    #[test]
    fn fits_series_seasons_and_sequels() {
        let current = json!({"series_id": "7000000000000000002", "series_title": "春日来信第二季"});
        let candidates = vec![
            json!({"series_id": "7000000000000000003", "series_title": "春日来信第三季"}),
            json!({"series_id": "7000000000000000001", "series_title": "春日来信"}),
            json!({"series_id": "7000000000000000099", "series_title": "别的剧第二季"}),
            json!({"series_id": "hema:123", "series_title": "春日来信第一季"}),
        ];
        let seasons = find_series_seasons(&current, &candidates);
        assert_eq!(
            seasons,
            vec![
                json!({"series_id": "7000000000000000001", "series_title": "春日来信", "season": 1, "current": false}),
                json!({"series_id": "7000000000000000002", "series_title": "春日来信第二季", "season": 2, "current": true}),
                json!({"series_id": "7000000000000000003", "series_title": "春日来信第三季", "season": 3, "current": false}),
            ]
        );
        assert_eq!(find_sequels(&current, &candidates, 0).len(), 1);
        assert_eq!(find_prequels(&current, &candidates, None).len(), 1);

        let first = json!({"series_id": "7000000000000000001", "series_title": "春日来信"});
        let res = find_series_sequels(
            &first,
            &[],
            |kw, _| {
                if kw == "春日来信" {
                    json!({"success": true, "results": [
                        {"series_id": "7000000000000000001", "series_title": "春日来信"},
                        {"series_id": "7000000000000000002", "series_title": "春日来信第二季"},
                        {"series_id": "7000000000000000003", "series_title": "春日来信第三季"}
                    ]})
                } else {
                    json!({"success": true, "results": []})
                }
            },
            false,
            "all",
            0,
            || 0,
        );
        assert_eq!(res["success"], true);
        let results = res["results"].as_array().unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0]["series_id"], "7000000000000000001");
        assert_eq!(results[0]["current"], true);
        assert_eq!(results[2]["season"], 3);
    }

    #[test]
    fn search_series_supplements_next_season_once() {
        let calls = std::cell::RefCell::new(Vec::new());
        let res = search_series(
            "春日来信",
            |kw, opts| {
                calls.borrow_mut().push(format!("{kw}:{}", opts.fuzzy));
                if kw == "春日来信" {
                    json!({"success": true, "results": [
                        {"series_id": "1", "series_title": "春日来信"},
                        {"series_id": "2", "series_title": "春日来信第二季"}
                    ]})
                } else if kw == "春日来信第三季" {
                    json!({"success": true, "results": [
                        {"series_id": "3", "series_title": "春日来信第三季"}
                    ]})
                } else {
                    json!({"success": true, "results": []})
                }
            },
            &[],
            1,
            0,
            "季",
            0,
            || 0,
        );
        assert_eq!(res["success"], true);
        assert_eq!(res["results"].as_array().unwrap().len(), 3);
        assert_eq!(
            *calls.borrow(),
            vec![
                "春日来信:true",
                "春日来信第三季:false",
                "春日来信第3季:false"
            ]
        );
    }
}
