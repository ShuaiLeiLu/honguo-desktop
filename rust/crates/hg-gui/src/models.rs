use regex::Regex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

pub fn parse_episode_range(value: &str, total: i64) -> Result<Vec<i64>, String> {
    // Use a compact bitset for normal episode counts; fall back to a set for very large totals.
    let use_bits = total > 0 && total <= 1_000_000;
    let mut bits: Vec<bool> = if use_bits {
        vec![false; total as usize + 1]
    } else {
        Vec::new()
    };
    let mut set: HashSet<i64> = HashSet::new();
    for part in value.trim().split(|c| c == ',' || c == '，') {
        let part = part.trim();
        let parse_num = |s: &str| -> Option<i64> {
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            s.parse::<i64>().ok()
        };
        let (a_str, b_opt) = if let Some(pos) = part.find(|c| c == '-' || c == '~' || c == '～') {
            let left = part[..pos].trim_end();
            let rest = &part[pos..];
            let mut consumed = 0usize;
            for ch in rest.chars() {
                if ch == '-' || ch == '~' || ch == '～' {
                    consumed += ch.len_utf8();
                } else {
                    break;
                }
            }
            let right = rest[consumed..].trim_start();
            if right.contains(|c| c == '-' || c == '~' || c == '～') {
                return Err("集数格式不正确，请输入 1-30 或 1，5，10；原选择已保留。".into());
            }
            (left, Some(right))
        } else {
            (part, None)
        };
        let Some(a) = parse_num(a_str) else {
            return Err("集数格式不正确，请输入 1-30 或 1，5，10；原选择已保留。".into());
        };
        let b = match b_opt {
            Some(bs) => match parse_num(bs) {
                Some(v) => v,
                None => {
                    return Err("集数格式不正确，请输入 1-30 或 1，5，10；原选择已保留。".into())
                }
            },
            None => a,
        };
        if a < 1 || b < 1 {
            return Err("集数必须是大于 0 的整数；原选择已保留。".into());
        }
        let lo = a.min(b).max(1);
        let hi = a.max(b).min(total);
        for n in lo..=hi {
            if use_bits {
                bits[n as usize] = true;
            } else {
                set.insert(n);
            }
        }
    }
    if use_bits {
        let mut out = Vec::new();
        for (n, b) in bits.into_iter().enumerate() {
            if b {
                out.push(n as i64);
            }
        }
        if out.is_empty() {
            return Err(format!("集数超出范围，请选择 1-{total} 集；原选择已保留。"));
        }
        Ok(out)
    } else {
        if set.is_empty() {
            return Err(format!("集数超出范围，请选择 1-{total} 集；原选择已保留。"));
        }
        let mut out: Vec<i64> = set.into_iter().collect();
        out.sort();
        Ok(out)
    }
}

pub fn is_submit_key(key: &str, composing: bool, native_composing: bool, key_code: i64) -> bool {
    key == "Enter" && !composing && !native_composing && key_code != 229
}

pub const ONLINE_QUALITY_OPTIONS: [&str; 6] = ["auto", "1080p", "720p", "540p", "360p", "compat"];
pub const DOWNLOAD_QUALITY_OPTIONS: [&str; 5] = ["auto", "1080p", "720p", "540p", "360p"];
pub fn normalize_online_quality(v: Option<&str>) -> &'static str {
    ONLINE_QUALITY_OPTIONS
        .iter()
        .copied()
        .find(|x| Some(*x) == v)
        .unwrap_or("auto")
}
pub fn normalize_saved_download_quality(v: Option<&str>) -> &'static str {
    DOWNLOAD_QUALITY_OPTIONS
        .iter()
        .copied()
        .find(|x| Some(*x) == v)
        .unwrap_or("auto")
}
pub fn download_quality_label(v: &str) -> String {
    if v == "auto" {
        "自动（兼容优先）".into()
    } else {
        v.to_uppercase()
    }
}
pub fn online_quality_label(v: &str, mobile: bool, compact: bool, supported: bool) -> String {
    if v == "auto" {
        return if compact {
            "自动".into()
        } else if supported {
            "自动（1080P优先）".into()
        } else {
            "由片源决定".into()
        };
    }
    if v == "compat" {
        if compact {
            return if mobile {
                "兼容".into()
            } else {
                "老电脑".into()
            };
        }
        return if mobile {
            "兼容片源（H.264优先）".into()
        } else {
            "老电脑（H.264优先）".into()
        };
    }
    v.to_uppercase()
}

pub fn valid_media_source_id(source: &str, id: &str) -> bool {
    let valid = match source {
        "hongguo" => Regex::new(r"^\d{6,30}$").unwrap().is_match(id),
        "xifan" => Regex::new(r"^xifan:[a-zA-Z0-9_-]{1,200}:[a-zA-Z0-9_-]{1,200}$")
            .unwrap()
            .is_match(id),
        "hema" => Regex::new(r"^hema:\d{1,30}$").unwrap().is_match(id),
        "dramabox" => Regex::new(r"^dramabox:\d{1,24}$").unwrap().is_match(id),
        "reelshort" => Regex::new(r"^reelshort:[a-zA-Z0-9_]{1,100}:[a-z0-9]+(?:-[a-z0-9]+)*$")
            .unwrap()
            .is_match(id),
        _ => false,
    };
    valid
        || (source.starts_with("custom:") && id.starts_with(&format!("{source}:")) && {
            let rest = &id[source.len() + 1..];
            !rest.is_empty() && rest.len() <= 30 && rest.bytes().all(|b| b.is_ascii_digit())
        })
}

pub fn pick_random_drama(
    items: &[Value],
    previous_id: Option<&str>,
    previous_title: Option<&str>,
    random_value: f64,
) -> Option<Value> {
    let candidates: Vec<&Value> = items
        .iter()
        .filter(|i| {
            let id = i.get("series_id").map(vstr).unwrap_or_default();
            let title = i.get("series_title").and_then(|v| v.as_str()).unwrap_or("");
            Some(id.as_str()) != previous_id
                && (previous_title.is_none() || Some(title) != previous_title)
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let r = random_value.clamp(0.0, 0.999999999);
    let idx = ((r * candidates.len() as f64).floor() as usize).min(candidates.len() - 1);
    Some(candidates[idx].clone())
}

fn vstr(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        _ => v.to_string(),
    }
}

pub const IMMERSIVE_TABS: [(&str, &str); 6] = [
    ("follow", "关注"),
    ("ranking", "排行榜"),
    ("hot-drama", "推荐"),
    ("comic-drama", "漫剧"),
    ("real-drama", "真人剧"),
    ("guess", "猜你喜欢"),
];

pub fn normalize_immersive_items(items: &[Value]) -> Vec<Value> {
    let mut seen = HashSet::new();
    let re = Regex::new(r"^\d{6,30}$").unwrap();
    let mut out = Vec::new();
    for item in items {
        let id = item.get("series_id").map(vstr).unwrap_or_default();
        let title = item
            .get("series_title")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !re.is_match(&id) || title.trim().is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let mut o = item.as_object().cloned().unwrap_or_default();
        o.insert("series_id".into(), json!(id));
        o.insert("series_title".into(), json!(title.trim()));
        out.push(Value::Object(o));
    }
    out
}

pub fn filter_hidden_items(items: &[Value], hidden: &[String]) -> Vec<Value> {
    let set: HashSet<&str> = hidden.iter().map(|s| s.as_str()).collect();
    items
        .iter()
        .filter(|i| !set.contains(i.get("series_id").map(vstr).unwrap_or_default().as_str()))
        .cloned()
        .collect()
}

pub fn step_feed_index(index: i64, length: i64, delta: i64) -> i64 {
    if length <= 0 {
        return 0;
    }
    (index + delta).clamp(0, length - 1)
}

pub fn wheel_feed_action(
    now: i64,
    delta_y: f64,
    last_event_at: i64,
    last_nav_at: i64,
    locked: bool,
) -> Value {
    let locked_after_gap = if now - last_event_at >= 180 {
        false
    } else {
        locked
    };
    if delta_y.abs() < 12.0 {
        return json!({"navigate": false, "preventDefault": false, "lastEventAt": now, "lastNavigationAt": last_nav_at, "locked": locked_after_gap});
    }
    if locked_after_gap || now - last_nav_at < 550 {
        return json!({"navigate": false, "preventDefault": true, "lastEventAt": now, "lastNavigationAt": last_nav_at, "locked": locked_after_gap});
    }
    json!({"navigate": true, "preventDefault": true, "lastEventAt": now, "lastNavigationAt": now, "locked": true})
}

pub fn random_feed_index(length: i64, current: i64, random_value: f64) -> i64 {
    if length <= 0 {
        return -1;
    }
    if length == 1 {
        return 0;
    }
    let clamped = random_value.clamp(0.0, 0.999999);
    let offset = 1 + ((clamped * (length - 1) as f64).floor() as i64).min(length - 2);
    (current + offset).rem_euclid(length)
}

pub fn select_feed_batch(
    items: &[Value],
    size: usize,
    previous_ids: &[String],
    randoms: &[f64],
) -> Vec<Value> {
    let src = items;
    let limit = src.len().min(size.max(1));
    let previous: HashSet<&str> = previous_ids.iter().map(|s| s.as_str()).collect();
    let mut shuffled: Vec<(f64, &Value)> = src
        .iter()
        .enumerate()
        .map(|(i, item)| (randoms.get(i).copied().unwrap_or(0.0), item))
        .collect();
    shuffled.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let shuffled: Vec<&Value> = shuffled.into_iter().map(|(_, v)| v).collect();
    let mut selected: Vec<Value> = shuffled
        .iter()
        .filter(|i| !previous.contains(i.get("series_id").map(vstr).unwrap_or_default().as_str()))
        .take(limit)
        .map(|v| (*v).clone())
        .collect();
    if selected.len() < limit {
        let ids: HashSet<String> = selected
            .iter()
            .map(|i| i.get("series_id").map(vstr).unwrap_or_default())
            .collect();
        for item in shuffled {
            if selected.len() >= limit {
                break;
            }
            if !ids.contains(&item.get("series_id").map(vstr).unwrap_or_default()) {
                selected.push(item.clone());
            }
        }
    }
    selected
}

pub fn official_share_url(series_id: &str) -> String {
    format!(
        "https://hongguoduanju.com/detail?series_id={}",
        urlencoding(&series_id.to_string())
    )
}
fn urlencoding(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
}

// stealth wake region
pub fn valid_wake_region(v: &Value) -> bool {
    let num = |k: &str| v.get(k).and_then(|x| x.as_f64());
    matches!((num("x"), num("y"), num("width"), num("height")), (Some(x), Some(y), Some(w), Some(h)) if x >= 0.0 && y >= 0.0 && w >= 0.05 && h >= 0.05 && x + w <= 1.0 && y + h <= 1.0)
}
pub fn wake_region_fields(v: Option<&Value>) -> Value {
    let default = json!({"x":0.0,"y":0.0,"width":1.0,"height":1.0});
    let region = match v {
        Some(r) if valid_wake_region(r) => r,
        _ => &default,
    };
    json!({
        "x": format!("{}", (region["x"].as_f64().unwrap() * 100.0 * 1e8).round() / 1e8),
        "y": format!("{}", (region["y"].as_f64().unwrap() * 100.0 * 1e8).round() / 1e8),
        "width": format!("{}", (region["width"].as_f64().unwrap() * 100.0 * 1e8).round() / 1e8),
        "height": format!("{}", (region["height"].as_f64().unwrap() * 100.0 * 1e8).round() / 1e8)
    })
}
pub fn wake_region_from_fields(fields: &Value) -> Option<Value> {
    let get = |k: &str| {
        fields
            .get(k)
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .and_then(|s| s.trim().parse::<f64>().ok())
    };
    let (x, y, w, h) = (get("x")?, get("y")?, get("width")?, get("height")?);
    if x < 0.0 || y < 0.0 || w < 5.0 || h < 5.0 || x + w > 100.0 || y + h > 100.0 {
        return None;
    }
    let (x, y, width, height) = (x / 100.0, y / 100.0, w / 100.0, h / 100.0);
    Some(
        json!({"x": x, "y": y, "width": if x + width > 1.0 { 1.0 - x } else { width }, "height": if y + height > 1.0 { 1.0 - y } else { height }}),
    )
}

// feed cache session-scoped
pub const FEED_CACHE_LIMIT: usize = 24;
#[derive(Debug, Default)]
pub struct FeedCache {
    entries: HashMap<String, (Vec<Value>, f64)>,
    order: Vec<String>,
}
impl FeedCache {
    pub fn key(revision: &str, source: &str, category: &str, catalog_channel: &str) -> String {
        let ch = if source == "hongguo" {
            catalog_channel
        } else {
            ""
        };
        format!("{revision}\0{source}\0{category}\0{ch}")
    }
    pub fn read(&self, key: &str) -> Option<&(Vec<Value>, f64)> {
        self.entries.get(key)
    }
    pub fn write(
        &mut self,
        key: &str,
        items: Vec<Value>,
        saved_at: f64,
    ) -> Option<&(Vec<Value>, f64)> {
        if key.is_empty() || items.is_empty() {
            return None;
        }
        if self.entries.contains_key(key) {
            self.order.retain(|k| k != key);
        }
        self.entries.insert(key.to_string(), (items, saved_at));
        self.order.push(key.to_string());
        while self.entries.len() > FEED_CACHE_LIMIT {
            if let Some(old) = self.order.first().cloned() {
                self.order.remove(0);
                self.entries.remove(&old);
            }
        }
        self.entries.get(key)
    }
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}

// official favorites view model
pub fn favorite_season_title(title: &str) -> Value {
    let text: String = title
        .nfkc()
        .collect::<String>()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^(.*?)(?:(?:第)?([一二三四五六七八九十百零两\d]+)[季部]|[（(](?:第)?([一二三四五六七八九十百零两\d]+)(?:[季部])?[）)]|season(\d+))$").unwrap());
    let Some(caps) = re.captures(&text) else {
        return json!({"base": text, "season": 1, "explicit": false});
    };
    let value = caps
        .get(2)
        .or_else(|| caps.get(3))
        .or_else(|| caps.get(4))
        .map(|m| m.as_str())
        .unwrap_or("1");
    let digits = |c: char| match c {
        '零' => Some(0),
        '一' => Some(1),
        '二' | '两' => Some(2),
        '三' => Some(3),
        '四' => Some(4),
        '五' => Some(5),
        '六' => Some(6),
        '七' => Some(7),
        '八' => Some(8),
        '九' => Some(9),
        _ => None,
    };
    let season: Option<i64> = if let Ok(n) = value.parse::<f64>() {
        Some(n as i64)
    } else {
        let mut total = 0i64;
        let mut digit = 0i64;
        for c in value.chars() {
            if c == '十' || c == '百' {
                total += digit.max(1) * if c == '十' { 10 } else { 100 };
                digit = 0;
            } else {
                digit = digits(c).unwrap_or(0);
            }
        }
        if value.contains('十') || value.contains('百') {
            Some(total + digit)
        } else {
            let mut acc: Option<i64> = Some(0);
            for c in value.chars() {
                acc = acc.and_then(|a| digits(c).map(|d| a * 10 + d as i64));
            }
            acc
        }
    };
    if caps.get(3).is_some() && season.map(|s| s > 99).unwrap_or(false) {
        return json!({"base": text, "season": 1, "explicit": false});
    }
    match season {
        Some(s) if s >= 1 => {
            json!({"base": caps.get(1).unwrap().as_str(), "season": s, "explicit": true})
        }
        _ => json!({"base": text, "season": 1, "explicit": false, "invalid": true}),
    }
}

fn favorite_folder_names(row: &Value) -> Vec<String> {
    let names: Vec<String> = row
        .get("folderNames")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    if !names.is_empty() {
        return names;
    }
    row.get("folderName")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| vec![s.to_string()])
        .unwrap_or_default()
}

pub fn filter_official_favorites(rows: &[Value], folder: &str, query: &str) -> Vec<Value> {
    let needle = query.trim().to_lowercase();
    let folder_id = folder.strip_prefix("folder:").unwrap_or("");
    rows.iter()
        .filter(|row| {
            let names = favorite_folder_names(row);
            let folder_ok = folder == "all"
                || (folder == "unfiled" && names.is_empty())
                || (!folder_id.is_empty() && {
                    row.get("folderIds")
                        .and_then(|v| v.as_array())
                        .map(|a| a.iter().any(|x| map_vstr(x) == folder_id))
                        .unwrap_or(false)
                })
                || (folder_id.is_empty() && names.iter().any(|n| n == folder));
            let hay = format!(
                "{} {}",
                row.get("series_title")
                    .and_then(|v| v.as_str())
                    .unwrap_or(""),
                row.get("intro").and_then(|v| v.as_str()).unwrap_or("")
            )
            .to_lowercase();
            folder_ok && (needle.is_empty() || hay.contains(&needle))
        })
        .cloned()
        .collect()
}
fn map_vstr(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

pub fn sort_official_favorites(rows: &[Value], mode: &str) -> Vec<Value> {
    let mut copy = rows.to_vec();
    let title = |v: &Value| {
        v.get("series_title")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_lowercase()
    };
    let collectors = |v: &Value| v.get("collectedAt").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let total = |v: &Value| v.get("total").and_then(|x| x.as_f64()).unwrap_or(0.0);
    match mode {
        "title" => copy.sort_by(|a, b| title(a).cmp(&title(b))),
        "folder" => copy.sort_by(|a, b| {
            let left = favorite_folder_names(a)
                .first()
                .cloned()
                .unwrap_or("~".into())
                .to_lowercase();
            let right = favorite_folder_names(b)
                .first()
                .cloned()
                .unwrap_or("~".into())
                .to_lowercase();
            left.cmp(&right).then_with(|| title(a).cmp(&title(b)))
        }),
        "episodes" => copy.sort_by(|a, b| {
            total(b)
                .partial_cmp(&total(a))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| title(a).cmp(&title(b)))
        }),
        _ => copy.sort_by(|a, b| {
            collectors(b)
                .partial_cmp(&collectors(a))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| title(a).cmp(&title(b)))
        }),
    }
    copy
}

/// Apply calc-like percentage formatting (no CSS dependency).
pub fn default_danmaku_source() -> &'static str {
    "official"
}
pub fn normalize_danmaku_source(v: Option<&str>) -> &'static str {
    match v {
        Some("official") => "official",
        Some("comments") => "comments",
        _ => "official",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn episode_range_and_submit_key() {
        assert_eq!(parse_episode_range("1-3,5", 10).unwrap(), vec![1, 2, 3, 5]);
        assert_eq!(parse_episode_range("8~2", 3).unwrap(), vec![2, 3]);
        assert!(parse_episode_range("x", 10).is_err());
        assert!(parse_episode_range("11", 10).is_err());
        assert!(parse_episode_range("0", 10).is_err());
        assert!(is_submit_key("Enter", false, false, 13));
        assert!(!is_submit_key("Enter", true, false, 13));
        assert!(!is_submit_key("Enter", false, true, 13));
        assert!(!is_submit_key("Enter", false, false, 229));
        assert!(!is_submit_key("a", false, false, 65));
    }

    #[test]
    fn quality_labels_and_sources() {
        assert_eq!(normalize_online_quality(Some("compat")), "compat");
        assert_eq!(normalize_online_quality(Some("4k")), "auto");
        assert_eq!(normalize_saved_download_quality(Some("compat")), "auto");
        assert_eq!(
            online_quality_label("auto", false, false, true),
            "自动（1080P优先）"
        );
        assert_eq!(
            online_quality_label("compat", false, false, true),
            "老电脑（H.264优先）"
        );
        assert_eq!(online_quality_label("compat", true, true, true), "兼容");
        assert_eq!(download_quality_label("1080p"), "1080P");
        assert!(valid_media_source_id("hongguo", "123456"));
        assert!(valid_media_source_id("hema", "hema:12"));
        assert!(valid_media_source_id(
            "custom:123e4567-e89b-12d3-a456-426614174000",
            "custom:123e4567-e89b-12d3-a456-426614174000:42"
        ));
        assert!(!valid_media_source_id("xifan", "hema:1"));
    }

    #[test]
    fn random_pick_and_feed_gestures() {
        let items = vec![
            json!({"series_id":"1","series_title":"甲"}),
            json!({"series_id":"2","series_title":"乙"}),
        ];
        assert_eq!(
            pick_random_drama(&items, Some("1"), Some("甲"), 0.1).unwrap()["series_id"],
            "2"
        );
        assert!(pick_random_drama(&items, Some("2"), Some("甲"), 0.9).is_none());
        let a = wheel_feed_action(1000, 30.0, 0, 0, false);
        assert_eq!(a["navigate"], true);
        let b = wheel_feed_action(1100, 30.0, 1000, 1000, true);
        assert_eq!(b["navigate"], false);
        assert_eq!(b["preventDefault"], true);
        assert_eq!(random_feed_index(4, 0, 0.0), 1);
        assert_eq!(random_feed_index(1, 5, 0.5), 0);
        assert_eq!(random_feed_index(0, 0, 0.5), -1);
        let batch = select_feed_batch(&items, 2, &["1".into()], &[0.1, 0.2]);
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0]["series_id"], "2");
        assert_eq!(step_feed_index(9, 3, 2), 2);
        assert_eq!(filter_hidden_items(&items, &["1".into()]).len(), 1);
        let immersive = normalize_immersive_items(&[
            json!({"series_id":"123456","series_title":" 甲 "}),
            json!({"series_id":"bad","series_title":"x"}),
        ]);
        assert_eq!(immersive.len(), 1);
        assert_eq!(immersive[0]["series_title"], "甲");
        assert_eq!(
            official_share_url("123"),
            "https://hongguoduanju.com/detail?series_id=123"
        );
    }

    #[test]
    fn favorites_filter_sort_and_seasons() {
        let rows = vec![
            json!({"series_id":"1","series_title":"春日来信","folderNames":["A"],"folderIds":["7"],"total":10,"collectedAt":100}),
            json!({"series_id":"2","series_title":"春日来信第二季","folderNames":["B"],"folderIds":["8"],"total":20,"collectedAt":200}),
            json!({"series_id":"3","series_title":"别的剧","folderNames":[],"total":5,"collectedAt":150}),
        ];
        assert_eq!(filter_official_favorites(&rows, "all", "").len(), 3);
        assert_eq!(filter_official_favorites(&rows, "unfiled", "").len(), 1);
        assert_eq!(filter_official_favorites(&rows, "folder:7", "").len(), 1);
        assert_eq!(filter_official_favorites(&rows, "B", "").len(), 1);
        assert_eq!(filter_official_favorites(&rows, "all", "第二季").len(), 1);
        assert_eq!(
            sort_official_favorites(&rows, "episodes")[0]["series_id"],
            "2"
        );
        assert_eq!(
            sort_official_favorites(&rows, "recent")[0]["series_id"],
            "2"
        );
        assert_eq!(favorite_season_title("春日来信第二季")["season"], 2);
        assert_eq!(favorite_season_title("春日来信第二季")["base"], "春日来信");
        assert_eq!(
            wake_region_fields(Some(&json!({"x":0.9,"y":0,"width":0.1,"height":1})))["x"],
            "90"
        );
        let r = wake_region_from_fields(&json!({"x":"90","y":"0","width":"10","height":"100"}))
            .unwrap();
        assert_eq!(r["width"], 0.1);
        assert!(
            wake_region_from_fields(&json!({"x":"95","y":"0","width":"10","height":"100"}))
                .is_none()
        );
        let mut cache = FeedCache::default();
        assert!(cache.write("", vec![json!(1)], 0.0).is_none());
        assert!(cache.write("k", vec![json!(1)], 5.0).is_some());
        assert_eq!(cache.read("k").unwrap().1, 5.0);
        cache.clear();
        assert!(cache.read("k").is_none());
    }
}
