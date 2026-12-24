//! Source registry, taste filter, search ranking and small UI source models.

use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

pub const BUILTIN_MEDIA_SOURCES: [(&str, &str); 5] = [
    ("hongguo", "红果短剧"),
    ("xifan", "西饭短剧"),
    ("hema", "河马短剧"),
    ("reelshort", "ReelShort（海外）"),
    ("dramabox", "DramaBox（海外）"),
];

fn custom_source_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^custom:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
            .unwrap()
    })
}

fn is_builtin_id(id: &str) -> bool {
    BUILTIN_MEDIA_SOURCES.iter().any(|(known, _)| *known == id)
}

pub fn get_media_sources(settings: &Value) -> Vec<Value> {
    let builtin = settings.get("builtin_sources").and_then(Value::as_object);
    let mut sources = Vec::new();
    for (id, _) in BUILTIN_MEDIA_SOURCES {
        let enabled = if matches!(id, "reelshort" | "dramabox") {
            builtin.and_then(|map| map.get(id)).and_then(Value::as_bool) == Some(true)
        } else {
            id == "hongguo"
                || builtin.and_then(|map| map.get(id)).and_then(Value::as_bool) != Some(false)
        };
        if enabled {
            let label = match id {
                "hongguo" => "红果",
                "xifan" => "西饭",
                "hema" => "河马",
                "reelshort" => "ReelShort（海外）",
                _ => "DramaBox（海外）",
            };
            sources.push(json!({"id": id, "label": label}));
        }
    }
    if let Some(custom) = settings.get("custom_sources").and_then(Value::as_array) {
        for source in custom {
            let enabled = source
                .get("enabled")
                .map(|v| match v {
                    Value::Bool(b) => *b,
                    Value::Null => false,
                    Value::Number(n) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
                    Value::String(s) => !s.is_empty(),
                    _ => true,
                })
                .unwrap_or(false);
            if enabled {
                if let Some(id) = source.get("id") {
                    let id_text = match id {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        _ => String::new(),
                    };
                    let name = source.get("name").cloned().unwrap_or(Value::Null);
                    sources.push(
                        json!({"id": format!("custom:{id_text}"), "label": name, "custom": true}),
                    );
                }
            }
        }
    }
    sources
}

pub fn set_builtin_source_enabled(
    settings: &Value,
    id: &str,
    enabled: &Value,
) -> Result<Value, String> {
    if id == "hongguo" {
        return Err("红果来源固定开启，不能关闭".to_string());
    }
    let Some(flag) = enabled.as_bool() else {
        return Err("来源开关无效".to_string());
    };
    if !["xifan", "hema", "reelshort", "dramabox"].contains(&id) {
        return Err("来源开关无效".to_string());
    }
    let mut next = settings.as_object().cloned().unwrap_or_default();
    let mut builtin = next
        .get("builtin_sources")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    builtin.insert(id.to_string(), Value::Bool(flag));
    next.insert("builtin_sources".to_string(), Value::Object(builtin));
    Ok(Value::Object(next))
}

pub fn normalize_media_sources(sources: Option<&Value>) -> Vec<Value> {
    let Some(Value::Array(items)) = sources else {
        return Vec::new();
    };
    let mut seen = Vec::new();
    let mut result = Vec::new();
    for source in items {
        let Some(obj) = source.as_object() else {
            continue;
        };
        if obj.get("enabled").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let label = obj
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if label.is_empty() {
            continue;
        }
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        let custom = custom_source_id_re().is_match(id);
        if !custom && !is_builtin_id(id) {
            continue;
        }
        if seen.contains(&id.to_string()) {
            continue;
        }
        seen.push(id.to_string());
        let mut item = json!({"id": id, "label": label});
        if custom {
            item["custom"] = json!(true);
        }
        result.push(item);
    }
    result
}

pub fn media_source_label(series_or_source: &str, sources: Option<&[Value]>) -> String {
    let id = series_or_source;
    let source = if id.starts_with("custom:") {
        id.split(':').take(2).collect::<Vec<_>>().join(":")
    } else if let Some(prefix) = ["xifan", "hema", "reelshort", "dramabox"]
        .iter()
        .find(|prefix| id.starts_with(&format!("{prefix}:")))
    {
        prefix.to_string()
    } else if id.chars().all(|c| c.is_ascii_digit()) && !id.is_empty() {
        "hongguo".to_string()
    } else {
        id.to_string()
    };
    let list = sources.unwrap_or(&[]);
    if let Some(label) = list
        .iter()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(source.as_str()))
        .and_then(|item| item.get("label"))
        .and_then(Value::as_str)
    {
        return label.to_string();
    }
    if let Some((_, label)) = BUILTIN_MEDIA_SOURCES
        .iter()
        .find(|(known, _)| *known == source)
    {
        return label.to_string();
    }
    if source.starts_with("custom:") {
        "自定义源（未启用或已移除）".to_string()
    } else {
        "未知来源".to_string()
    }
}

fn clean_text(value: &str, limit: usize) -> String {
    let re = Regex::new(r"<[^>]*>").unwrap();
    let no_tags = re.replace_all(value, "");
    let collapsed = no_tags.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(limit).collect()
}

pub fn normalize_tag_list(value: Option<&Value>) -> Vec<String> {
    let split_re = Regex::new(r"[,，、\n\r]+").unwrap();
    let raw: Vec<String> = match value {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => String::new(),
            })
            .collect(),
        Some(Value::String(text)) => split_re.split(text).map(ToString::to_string).collect(),
        _ => Vec::new(),
    };
    let mut out = Vec::new();
    for item in raw {
        let cleaned = clean_text(&item, 24);
        if !cleaned.is_empty() && !out.contains(&cleaned) {
            out.push(cleaned);
        }
        if out.len() >= 30 {
            break;
        }
    }
    out
}

fn item_tag_corpus(item: &Value) -> String {
    let read = |keys: &[&str]| -> String {
        keys.iter()
            .find_map(|key| item.get(*key).and_then(Value::as_str))
            .unwrap_or("")
            .to_string()
    };
    let mut parts = vec![
        read(&["series_title", "title"]),
        read(&["category"]),
        read(&["genre"]),
        read(&["intro", "series_intro", "description", "desc"]),
    ];
    if let Some(tags) = item.get("tags").and_then(Value::as_array) {
        for tag in tags {
            if let Some(text) = tag.as_str() {
                parts.push(text.to_string());
            }
        }
    }
    parts.join(" ").to_lowercase()
}

pub fn filter_by_taste(
    items: &[Value],
    prefer_tags: Option<&Value>,
    block_tags: Option<&Value>,
    disliked_ids: Option<&Value>,
) -> Vec<Value> {
    let blocked: Vec<String> = normalize_tag_list(block_tags)
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect();
    let preferred: Vec<String> = normalize_tag_list(prefer_tags)
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect();
    let disliked: Vec<String> = disliked_ids
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| match item {
                    Value::String(s) => s.trim().to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                })
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let kept: Vec<Value> = items
        .iter()
        .filter(|item| {
            if !item.is_object() {
                return false;
            }
            let sid = ["series_id", "book_id", "id"]
                .iter()
                .find_map(|key| item.get(*key))
                .map(|v| match v {
                    Value::String(s) => s.trim().to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                })
                .unwrap_or_default();
            if !sid.is_empty() && disliked.contains(&sid) {
                return false;
            }
            if blocked.is_empty() {
                return true;
            }
            let corpus = item_tag_corpus(item);
            !blocked.iter().any(|tag| corpus.contains(tag))
        })
        .cloned()
        .collect();
    if preferred.is_empty() {
        return kept;
    }
    let mut scored: Vec<(Value, usize, usize)> = kept
        .into_iter()
        .enumerate()
        .map(|(idx, item)| {
            let corpus = item_tag_corpus(&item);
            let hits = preferred.iter().filter(|tag| corpus.contains(*tag)).count();
            (item, hits, idx)
        })
        .collect();
    scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.cmp(&b.2)));
    scored.into_iter().map(|(item, _, _)| item).collect()
}

// ===== Search ranking (`searchRanking.mjs`) =====

fn normalize_search_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\s\p{P}\p{S}]+").unwrap())
}

pub fn normalize_search_text(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    // Fast path for pure ASCII alphanumerics and CJK ideographs, where NFKC is
    // identity (covers the overwhelming majority of drama titles/keywords).
    let simple_ascii_cjk = value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(&c));
    if simple_ascii_cjk {
        let mut out = String::with_capacity(value.len());
        for ch in value.chars() {
            if ch.is_ascii_uppercase() {
                out.push(ch.to_ascii_lowercase());
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    let mut out = String::with_capacity(value.len());
    for ch in value.nfkc() {
        for lower in ch.to_lowercase() {
            if lower.is_alphanumeric() {
                out.push(lower);
            }
        }
    }
    out
}

pub fn format_search_rating(value: Option<&Value>) -> String {
    let raw = match value {
        None | Some(Value::Null) => return String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => return String::new(),
    };
    let trimmed = raw.trim();
    let re = Regex::new(r"^(\d+(?:\.\d+)?)\s*分?$").unwrap();
    let Some(caps) = re.captures(trimmed) else {
        return String::new();
    };
    let Ok(num) = caps[1].parse::<f64>() else {
        return String::new();
    };
    if !num.is_finite() || num <= 0.0 || num > 10.0 {
        return String::new();
    }
    format!("{num:.1}分")
}

fn format_count(likes: f64, suffix: &str) -> String {
    let fmt = |value: f64| {
        let text = format!("{value:.1}");
        text.strip_suffix(".0").unwrap_or(&text).to_string()
    };
    if likes >= 1e8 {
        format!("{}亿{suffix}", fmt(likes / 1e8))
    } else if likes >= 1e4 {
        format!("{}万{suffix}", fmt(likes / 1e4))
    } else {
        format!("{}{}", likes.round() as i64, suffix)
    }
}

pub fn format_search_heat(item: Option<&Value>) -> String {
    let Some(Value::Object(obj)) = item else {
        return String::new();
    };
    if let Some(Value::String(heat)) = obj.get("heat") {
        let trimmed = heat.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let read_num = |key: &str| -> Option<f64> {
        match obj.get(key) {
            Some(Value::Number(n)) => n.as_f64(),
            Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
    };
    if let Some(likes) = read_num("like_count") {
        if likes.is_finite() && likes > 0.0 {
            return format_count(likes, "赞");
        }
    }
    if let Some(favs) = read_num("favorite_count") {
        if favs.is_finite() && favs > 0.0 {
            return format_count(favs, "收藏");
        }
    }
    String::new()
}

fn relevance(item: &Value, query: &str) -> i64 {
    let title = normalize_search_text(
        item.get("series_title")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let description = normalize_search_text(
        item.get("series_intro")
            .or_else(|| item.get("description"))
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let title_match = !query.is_empty() && title.contains(query);
    let reverse_match = item.get("new_release").and_then(Value::as_bool) == Some(true)
        && title.chars().count() >= 2
        && !query.is_empty()
        && query.contains(&title);
    let content_match = !query.is_empty() && description.contains(query);
    let relevance = if title == query {
        0
    } else if title_match || reverse_match {
        1
    } else if content_match {
        2
    } else {
        3
    };
    relevance
}

pub fn rank_search_results(results: Option<&Value>, keyword: &str) -> Vec<Value> {
    let query = normalize_search_text(keyword);
    let Some(Value::Array(items)) = results else {
        return Vec::new();
    };
    let mut seen: std::collections::HashSet<(&str, &str)> =
        std::collections::HashSet::with_capacity(items.len());
    let mut mapped: Vec<(Value, i64, bool)> = Vec::with_capacity(items.len());
    let query_chars = query.chars().count();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let series_id = obj.get("series_id").and_then(Value::as_str).unwrap_or("");
        let series_title = obj
            .get("series_title")
            .and_then(Value::as_str)
            .unwrap_or("");
        if series_id.is_empty() || series_title.is_empty() {
            continue;
        }
        let source = obj.get("source").and_then(|v| v.as_str()).unwrap_or("");
        if !seen.insert((source, series_id)) {
            continue;
        }
        let title = normalize_search_text(series_title);
        let description = normalize_search_text(
            obj.get("series_intro")
                .or_else(|| obj.get("description"))
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        let title_match = !query.is_empty() && title.contains(&query);
        let reverse_match = obj.get("new_release").and_then(Value::as_bool) == Some(true)
            && title.chars().count() >= 2
            && !query.is_empty()
            && query.contains(&title);
        let content_match = !query.is_empty() && description.contains(&query);
        let rel = if !query.is_empty() && title == query {
            0
        } else if title_match || reverse_match {
            1
        } else if content_match {
            2
        } else {
            3
        };
        let fuzzy = obj.get("fuzzy").and_then(Value::as_bool).unwrap_or(false);
        let mut out = obj.clone();
        out.insert("contentMatch".to_string(), Value::Bool(content_match));
        out.insert("relevance".to_string(), json!(rel));
        mapped.push((Value::Object(out), rel, fuzzy));
    }
    let _ = query_chars;
    mapped.sort_by(|a, b| {
        a.1.cmp(&b.1).then_with(|| {
            // JS: fuzzy=true sorts before fuzzy=false (a.fuzzy ? -1 : 1).
            match (a.2, b.2) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                _ => std::cmp::Ordering::Equal,
            }
        })
    });
    mapped.into_iter().map(|(item, _, _)| item).collect()
}

// ===== Random drama source identity (`randomDramaModel.mjs`) =====

fn source_id_patterns() -> &'static [(&'static str, Regex); 5] {
    static RE: OnceLock<[(&'static str, Regex); 5]> = OnceLock::new();
    RE.get_or_init(|| {
        [
            ("hongguo", Regex::new(r"^\d{6,30}$").unwrap()),
            (
                "xifan",
                Regex::new(r"^xifan:[a-zA-Z0-9_-]{1,200}:[a-zA-Z0-9_-]{1,200}$").unwrap(),
            ),
            ("hema", Regex::new(r"^hema:\d{1,30}$").unwrap()),
            ("dramabox", Regex::new(r"^dramabox:\d{1,24}$").unwrap()),
            (
                "reelshort",
                Regex::new(r"^reelshort:[a-zA-Z0-9_]{1,100}:[a-z0-9]+(?:-[a-z0-9]+)*$").unwrap(),
            ),
        ]
    })
}

pub fn valid_source_series_id(source: &str, id: &str) -> bool {
    if let Some((_, re)) = source_id_patterns()
        .iter()
        .find(|(name, _)| *name == source)
    {
        return re.is_match(id);
    }
    if custom_source_id_re().is_match(source) {
        if let Some(rest) = id.strip_prefix(&format!("{source}:")) {
            return !rest.is_empty()
                && rest.len() <= 30
                && rest.chars().all(|c| c.is_ascii_digit());
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_preferences_toggle_without_touching_custom_sources() {
        let settings = json!({
            "root": "/downloads",
            "custom_sources": [{"id": "test", "name": "片库", "enabled": true}]
        });
        let ids = |value: &Value| -> Vec<String> {
            get_media_sources(value)
                .iter()
                .map(|s| s["id"].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(
            ids(&settings),
            vec!["hongguo", "xifan", "hema", "custom:test"]
        );
        let disabled = set_builtin_source_enabled(&settings, "xifan", &json!(false)).unwrap();
        assert_eq!(ids(&disabled), vec!["hongguo", "hema", "custom:test"]);
        assert_eq!(disabled["root"], "/downloads");
        assert_eq!(disabled["custom_sources"], settings["custom_sources"]);
        let both = set_builtin_source_enabled(&disabled, "hema", &json!(false)).unwrap();
        assert_eq!(ids(&both), vec!["hongguo", "custom:test"]);
        let restored = set_builtin_source_enabled(&both, "xifan", &json!(true)).unwrap();
        assert_eq!(ids(&restored), vec!["hongguo", "xifan", "custom:test"]);
        assert_eq!(
            get_media_sources(&json!({"builtin_sources": {"hongguo": false}}))[0]["id"],
            "hongguo"
        );
        assert!(set_builtin_source_enabled(&settings, "hongguo", &json!(false)).is_err());
        assert!(set_builtin_source_enabled(&settings, "custom:test", &json!(false)).is_err());
        assert!(set_builtin_source_enabled(&settings, "xifan", &json!("false")).is_err());
    }

    #[test]
    fn taste_filter_prioritizes_preferred_and_drops_blocked_disliked() {
        assert_eq!(
            normalize_tag_list(Some(&json!("甜宠，悬疑, 甜宠"))),
            vec!["甜宠", "悬疑"]
        );
        let items = vec![
            json!({"series_id": "100001", "series_title": "普通都市剧", "tags": ["都市"]}),
            json!({"series_id": "100002", "series_title": "虐恋战神", "tags": ["虐恋", "战神"]}),
            json!({"series_id": "100003", "series_title": "古装甜宠记", "tags": ["古装", "甜宠"]}),
            json!({"series_id": "100004", "series_title": "不感兴趣的剧", "tags": ["甜宠"]}),
        ];
        let filtered = filter_by_taste(
            &items,
            Some(&json!(["甜宠", "古装"])),
            Some(&json!(["虐恋"])),
            Some(&json!(["100004"])),
        );
        let ids: Vec<&str> = filtered
            .iter()
            .map(|item| item["series_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["100003", "100001"]);
    }

    #[test]
    fn search_ranking_normalizes_ratings_heat_and_order() {
        assert_eq!(
            normalize_search_text("言出法随，诸天万界"),
            "言出法随诸天万界"
        );
        assert_eq!(format_search_rating(Some(&json!("8.5分"))), "8.5分");
        assert_eq!(format_search_rating(Some(&json!(9))), "9.0分");
        assert_eq!(format_search_rating(Some(&json!(0))), "");
        assert_eq!(format_search_rating(Some(&json!(11))), "");
        assert_eq!(
            format_search_heat(Some(&json!({"like_count": 123456}))),
            "12.3万赞"
        );
        assert_eq!(
            format_search_heat(Some(&json!({"like_count": 100000000}))),
            "1亿赞"
        );
        assert_eq!(
            format_search_heat(Some(&json!({"favorite_count": 500}))),
            "500收藏"
        );
        let results = json!([
            {"source": "hongguo", "series_id": "1", "series_title": "其他"},
            {"source": "hongguo", "series_id": "2", "series_title": "甜宠短剧"},
            {"source": "hongguo", "series_id": "3", "series_title": "普通简介", "series_intro": "甜宠"}
        ]);
        let ranked = rank_search_results(Some(&results), "甜宠");
        let ids: Vec<&str> = ranked
            .iter()
            .map(|i| i["series_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["2", "3", "1"]);
        assert_eq!(ranked[0]["relevance"], 1);
        assert_eq!(ranked[1]["relevance"], 2);
        assert_eq!(ranked[2]["relevance"], 3);
    }

    #[test]
    fn validates_source_ids_and_normalizes_source_models() {
        assert!(valid_source_series_id("hongguo", "7412345678901234567"));
        assert!(valid_source_series_id("xifan", "xifan:a:b"));
        assert!(valid_source_series_id("hema", "hema:123"));
        assert!(valid_source_series_id("dramabox", "dramabox:42000000481"));
        assert!(valid_source_series_id("reelshort", "reelshort:abc:my-slug"));
        assert!(!valid_source_series_id("hongguo", "xifan:a:b"));
        let normalized = normalize_media_sources(Some(&json!([
            {"id": "dramabox", "label": "DramaBox（海外）"},
            {"id": "bad", "label": "x"},
            {"id": "custom:11111111-1111-4111-8111-111111111111", "label": " 测试 "}
        ])));
        assert_eq!(normalized.len(), 2);
        assert_eq!(normalized[0]["id"], "dramabox");
        assert_eq!(normalized[1]["custom"], true);
        assert_eq!(
            media_source_label("dramabox:42000000481", None),
            "DramaBox（海外）"
        );
        assert_eq!(media_source_label("7412345678901234567", None), "红果短剧");
        assert_eq!(
            media_source_label("custom:unknown", None),
            "自定义源（未启用或已移除）"
        );
    }
}
