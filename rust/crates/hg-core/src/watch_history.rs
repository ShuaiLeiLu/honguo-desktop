use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

fn num(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn total_episodes(series: &Value) -> f64 {
    let total = num(series.get("total"));
    let eps = series
        .get("episodes")
        .and_then(|e| e.as_array())
        .map(|a| a.len() as f64)
        .unwrap_or(0.0);
    total.max(eps)
}

fn is_watched(record: Option<&Value>) -> bool {
    let Some(r) = record else {
        return false;
    };
    let watched = r.get("watched") == Some(&Value::Bool(true)) || num(r.get("currentTime")) > 0.0;
    let updated = r
        .get("updatedAt")
        .and_then(|v| v.as_f64())
        .map(|n| n.is_finite())
        .unwrap_or(false);
    let idx = r.get("vid_index").and_then(|v| v.as_f64()).unwrap_or(0.0);
    watched && updated && idx.fract() == 0.0 && idx > 0.0
}

pub fn normalize_cover_url(value: &str) -> String {
    let raw = value.trim();
    let text = if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        raw.to_string()
    };
    if !(text.to_lowercase().starts_with("http://") || text.to_lowercase().starts_with("https://"))
    {
        return String::new();
    }
    let mut parsed = match url::Url::parse(&text) {
        Ok(u) => u,
        Err(_) => return String::new(),
    };
    parsed.set_username("").ok();
    parsed.set_password(None).ok();
    let safe = parsed.to_string();
    if !is_public_image_url(&parsed) {
        return String::new();
    }
    let path = parsed.path();
    let is_heic = path.to_lowercase().ends_with(".heic");
    let host = parsed.host_str().unwrap_or("").to_lowercase();
    let known_host = host == "fqnovelpic.com"
        || host.ends_with(".fqnovelpic.com")
        || host == "byteimg.com"
        || host.ends_with(".byteimg.com");
    let novel_pic = known_host && path.starts_with("/novel-pic/") && path.contains('~');
    let signed = host.ends_with("-reading-sign.fqnovelpic.com");
    if novel_pic && (is_heic || signed) {
        let prefix = path.split('~').next().unwrap_or(path);
        return format!("https://p3-novel.byteimg.com{prefix}~tplv-shrink:640:0.image");
    }
    if is_heic {
        return String::new();
    }
    safe
}

fn is_public_image_url(url: &url::Url) -> bool {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    let host = url
        .host_str()
        .unwrap_or("")
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_lowercase();
    if host.is_empty() || host == "localhost" || host.ends_with(".localhost") {
        return false;
    }
    if host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".lan")
        || host.ends_with(".home")
    {
        return false;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        let o = ip.octets();
        let private = o[0] == 0
            || o[0] == 10
            || o[0] == 127
            || o[0] >= 224
            || (o[0] == 169 && o[1] == 254)
            || (o[0] == 172 && (16..=31).contains(&o[1]))
            || (o[0] == 192 && o[1] == 168)
            || (o[0] == 192 && o[1] == 0 && (o[2] == 0 || o[2] == 2))
            || (o[0] == 100 && (64..=127).contains(&o[1]))
            || (o[0] == 198 && (o[1] == 18 || o[1] == 19 || (o[1] == 51 && o[2] == 100)))
            || (o[0] == 203 && o[1] == 0 && o[2] == 113);
        return !private;
    }
    if host.contains(':') {
        return false;
    }
    host.contains('.')
}

pub fn season_title(title: &str) -> Value {
    let normalized: String = title
        .nfkc_ish()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"^(.*?)(?:(?:第)?([一二三四五六七八九十百零两\d]+)[季部]|[（(](?:第)?([一二三四五六七八九十百零两\d]+)(?:[季部])?[）)]|season(\d+))$").unwrap());
    let Some(caps) = re.captures(&normalized) else {
        return json!({"base": normalized, "season": 1, "explicit": false});
    };
    let value = caps
        .get(2)
        .or_else(|| caps.get(3))
        .or_else(|| caps.get(4))
        .map(|m| m.as_str())
        .unwrap_or("1");
    let season_opt = parse_season_num(value);
    if caps.get(3).is_some() {
        if let Some(s) = season_opt {
            if s > 99.0 {
                return json!({"base": normalized, "season": 1, "explicit": false});
            }
        }
    }
    match season_opt {
        Some(s) if s >= 1.0 && s <= 9007199254740991.0 => {
            json!({"base": caps.get(1).unwrap().as_str(), "season": s as i64, "explicit": true})
        }
        _ => json!({"base": normalized, "season": 1, "explicit": false, "invalid": true}),
    }
}

trait Nfkc {
    fn nfkc_ish(&self) -> String;
}
impl Nfkc for str {
    fn nfkc_ish(&self) -> String {
        use unicode_normalization::UnicodeNormalization;
        self.nfkc().collect()
    }
}

fn parse_season_num(value: &str) -> Option<f64> {
    if let Ok(n) = value.parse::<f64>() {
        if n.is_finite() {
            return Some(n);
        }
    }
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
    let mut n = 0.0;
    let mut digit = 0.0;
    for ch in value.chars() {
        if ch == '十' || ch == '百' {
            n += (if digit == 0.0 { 1.0 } else { digit }) * if ch == '十' { 10.0 } else { 100.0 };
            digit = 0.0;
        } else if let Some(d) = digits(ch) {
            digit = d as f64;
        } else if ch.is_ascii_digit() {
            digit = ch.to_digit(10).unwrap() as f64;
        }
    }
    if value.contains('十') || value.contains('百') {
        Some(n + digit)
    } else {
        if value.chars().all(|c| digits(c).is_some()) {
            Some(
                value
                    .chars()
                    .filter_map(digits)
                    .fold(0.0, |acc, d| acc * 10.0 + d as f64),
            )
        } else if value.parse::<f64>().is_ok() {
            value.parse::<f64>().ok()
        } else {
            None
        }
    }
}

pub fn source_of(id: &str) -> Option<&'static str> {
    let digits =
        !id.is_empty() && id.len() >= 6 && id.len() <= 30 && id.bytes().all(|b| b.is_ascii_digit());
    if digits {
        return Some("hongguo");
    }
    static RE_X: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    if RE_X
        .get_or_init(|| regex::Regex::new(r"^xifan:[a-zA-Z0-9_-]+:[a-zA-Z0-9_-]+$").unwrap())
        .is_match(id)
    {
        return Some("xifan");
    }
    static RE_H: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    if RE_H
        .get_or_init(|| regex::Regex::new(r"^hema:\d+$").unwrap())
        .is_match(id)
    {
        return Some("hema");
    }
    None
}

pub fn family_key(series: &Value) -> String {
    let parsed = season_title(
        series
            .get("series_title")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );
    let source = source_of(
        series
            .get("series_id")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );
    let base = parsed.get("base").and_then(|v| v.as_str()).unwrap_or("");
    if source.is_none()
        || base.is_empty()
        || parsed
            .get("invalid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    {
        return String::new();
    }
    format!("{}\0{}", source.unwrap(), base)
}

pub fn season_of(series: &Value) -> i64 {
    let parsed = season_title(
        series
            .get("series_title")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );
    if parsed
        .get("invalid")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        0
    } else {
        parsed.get("season").and_then(|v| v.as_i64()).unwrap_or(1)
    }
}

pub fn find_sequels(series: &Value, candidates: &[Value], after_season: i64) -> Vec<Value> {
    let current = season_title(
        series
            .get("series_title")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );
    let sid = series
        .get("series_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let source = source_of(sid);
    let base = current.get("base").and_then(|v| v.as_str()).unwrap_or("");
    if base.is_empty()
        || current
            .get("invalid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        || source.is_none()
    {
        return Vec::new();
    }
    let cur_season = current.get("season").and_then(|v| v.as_i64()).unwrap_or(1);
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(sid.to_string());
    let mut rows: Vec<(i64, Value)> = Vec::new();
    for c in candidates {
        let id = c
            .get("series_id")
            .map(|v| match v {
                Value::String(s) => s.clone(),
                _ => v.to_string(),
            })
            .unwrap_or_default();
        let title = c.get("series_title").and_then(|v| v.as_str()).unwrap_or("");
        let next = season_title(title);
        let explicit = next
            .get("explicit")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let invalid = next
            .get("invalid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let next_base = next.get("base").and_then(|v| v.as_str()).unwrap_or("");
        let season = next.get("season").and_then(|v| v.as_i64()).unwrap_or(1);
        if seen.contains(&id)
            || source_of(&id) != source
            || !explicit
            || invalid
            || next_base != base
            || season <= cur_season.max(after_season)
        {
            continue;
        }
        seen.insert(id.clone());
        rows.push((season, json!({"series_id": id, "series_title": title})));
    }
    rows.sort_by_key(|(s, _)| *s);
    rows.into_iter().take(10).map(|(_, v)| v).collect()
}

pub fn find_prequels(
    series: &Value,
    candidates: &[Value],
    before_season: Option<i64>,
) -> Vec<Value> {
    let current = season_title(
        series
            .get("series_title")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );
    let sid = series
        .get("series_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let source = source_of(sid);
    let base = current.get("base").and_then(|v| v.as_str()).unwrap_or("");
    let cur_season = current.get("season").and_then(|v| v.as_i64()).unwrap_or(1);
    let upper = before_season
        .map(|b| cur_season.min(b))
        .unwrap_or(cur_season);
    if base.is_empty()
        || current
            .get("invalid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        || source.is_none()
        || upper <= 1
    {
        return Vec::new();
    }
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(sid.to_string());
    let mut rows: Vec<(i64, Value)> = Vec::new();
    for c in candidates {
        let id = c
            .get("series_id")
            .map(|v| match v {
                Value::String(s) => s.clone(),
                _ => v.to_string(),
            })
            .unwrap_or_default();
        let title = c.get("series_title").and_then(|v| v.as_str()).unwrap_or("");
        let prev = season_title(title);
        let invalid = prev
            .get("invalid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let prev_base = prev.get("base").and_then(|v| v.as_str()).unwrap_or("");
        let season = prev.get("season").and_then(|v| v.as_i64()).unwrap_or(1);
        if seen.contains(&id)
            || source_of(&id) != source
            || invalid
            || prev_base != base
            || season >= upper
        {
            continue;
        }
        seen.insert(id.clone());
        rows.push((season, json!({"series_id": id, "series_title": title})));
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    rows.into_iter().take(10).map(|(_, v)| v).collect()
}

pub fn find_series_seasons(series: &Value, candidates: &[Value]) -> Vec<Value> {
    let current_id = series
        .get("series_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let current = season_title(
        series
            .get("series_title")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );
    let source = source_of(current_id);
    let base = current.get("base").and_then(|v| v.as_str()).unwrap_or("");
    if base.is_empty()
        || current
            .get("invalid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        || source.is_none()
    {
        return Vec::new();
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut list: Vec<(i64, bool, Value)> = Vec::new();
    let all = std::iter::once(series).chain(candidates.iter());
    for c in all {
        let id = c
            .get("series_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let title = c
            .get("series_title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if id.is_empty() || title.is_empty() || seen.contains(&id) || source_of(&id) != source {
            continue;
        }
        let parsed = season_title(&title);
        if parsed
            .get("invalid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || parsed.get("base").and_then(|v| v.as_str()).unwrap_or("") != base
        {
            continue;
        }
        seen.insert(id.clone());
        let season = parsed.get("season").and_then(|v| v.as_i64()).unwrap_or(1);
        list.push((season, id == current_id, json!({"series_id": id, "series_title": title, "season": season, "current": id == current_id})));
    }
    list.sort_by(|a, b| {
        a.0.cmp(&b.0).then_with(|| {
            if a.1 == b.1 {
                std::cmp::Ordering::Equal
            } else if a.1 {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            }
        })
    });
    list.into_iter().take(20).map(|(_, _, v)| v).collect()
}

pub fn sequel_keyword(series: &Value) -> String {
    season_title(
        series
            .get("series_title")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    )
    .get("base")
    .and_then(|v| v.as_str())
    .unwrap_or("")
    .to_string()
}

fn similar_titles(left: &str, right: &str) -> bool {
    let a: Vec<char> = left.chars().collect();
    let b: Vec<char> = right.chars().collect();
    let length = a.len().max(b.len());
    let limit = 2usize.min(length / 5);
    if a.len().min(b.len()) < 4 || length > 200 || a.len().abs_diff(b.len()) > limit {
        return false;
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut current = vec![i];
        for j in 1..=b.len() {
            let v = (current[j - 1] + 1)
                .min(previous[j] + 1)
                .min(previous[j - 1] + if a[i - 1] == b[j - 1] { 0 } else { 1 });
            current.push(v);
        }
        if current.iter().min().copied().unwrap_or(0) > limit {
            return false;
        }
        previous = current;
    }
    previous[b.len()] <= limit
}

fn normalize_title(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let is_num = |c: char| {
        c.is_ascii_digit()
            || matches!(
                c,
                '零' | '〇'
                    | '一'
                    | '二'
                    | '三'
                    | '四'
                    | '五'
                    | '六'
                    | '七'
                    | '八'
                    | '九'
                    | '十'
                    | '百'
                    | '两'
            )
    };
    let mut in_num = false;
    for ch in title.chars() {
        if ch.is_alphabetic() {
            if is_num(ch) {
                if !in_num {
                    out.push('#');
                    in_num = true;
                }
            } else {
                in_num = false;
                out.push(ch);
            }
        } else if ch.is_numeric() {
            if !in_num {
                out.push('#');
                in_num = true;
            }
        } else {
            in_num = false;
            if ch.is_alphanumeric() {
                out.push(ch);
            }
        }
    }
    out
}

pub fn find_similar_series(series: &Value, candidates: &[Value]) -> Vec<Value> {
    let current = season_title(
        series
            .get("series_title")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );
    let family = family_key(series);
    if family.is_empty() {
        return Vec::new();
    }
    let sid = series
        .get("series_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let source = source_of(sid);
    let normalize = normalize_title;
    let title = normalize(current.get("base").and_then(|v| v.as_str()).unwrap_or(""));
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(sid.to_string());
    let mut results = Vec::new();
    let mut latest: Vec<&Value> = Vec::new();
    let mut ids: HashSet<String> = HashSet::new();
    for c in candidates {
        let id = c
            .get("series_id")
            .map(|v| match v {
                Value::String(s) => s.clone(),
                _ => v.to_string(),
            })
            .unwrap_or_default();
        if ids.contains(&id) {
            latest.retain(|x| {
                x.get("series_id")
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        _ => v.to_string(),
                    })
                    .unwrap_or_default()
                    != id
            });
        }
        ids.insert(id.clone());
        latest.push(c);
    }
    for c in latest {
        let id = c
            .get("series_id")
            .map(|v| match v {
                Value::String(s) => s.clone(),
                _ => v.to_string(),
            })
            .unwrap_or_default();
        let next = season_title(c.get("series_title").and_then(|v| v.as_str()).unwrap_or(""));
        if seen.contains(&id)
            || source_of(&id) != source
            || next
                .get("invalid")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            || family_key(c) == family
        {
            continue;
        }
        if !similar_titles(
            &title,
            &normalize(next.get("base").and_then(|v| v.as_str()).unwrap_or("")),
        ) {
            continue;
        }
        seen.insert(id.clone());
        results.push(json!({"series_id": id, "series_title": c.get("series_title").cloned().unwrap_or(json!(""))}));
        if results.len() == 5 {
            break;
        }
    }
    results
}

pub fn record_playback(
    previous: Option<&Value>,
    series: &Value,
    index: i64,
    time: f64,
    now: f64,
    duration: Option<f64>,
    ended: bool,
) -> Result<Value, String> {
    if index < 1 || !time.is_finite() || time < 0.0 {
        return Err("无效的播放进度".into());
    }
    let mut base = previous
        .and_then(|p| p.as_object())
        .cloned()
        .unwrap_or_default();
    let baseline = previous
        .and_then(|p| p.get("knownTotal"))
        .map(|v| match v {
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            _ => 0.0,
        })
        .unwrap_or_else(|| total_episodes(series));
    let completed = ended
        && duration
            .map(|d| {
                d.is_finite()
                    && d > 0.0
                    && time >= d - 1.0_f64.min(d * 0.01)
                    && time <= d + 1.0
                    && index as f64 == total_episodes(series).max(baseline)
            })
            .unwrap_or(false);
    base.insert("vid_index".into(), json!(index));
    base.insert("currentTime".into(), json!(time));
    base.insert("updatedAt".into(), json!(now));
    base.insert("watched".into(), json!(true));
    if completed {
        let prev_completed = previous
            .and_then(|p| p.get("completedEpisode"))
            .map(|v| match v {
                Value::Number(n) => n.as_i64().unwrap_or(0),
                _ => 0,
            })
            .unwrap_or(0);
        base.insert("completedEpisode".into(), json!(prev_completed.max(index)));
    }
    base.insert("knownTotal".into(), json!(baseline));
    let ack = previous
        .and_then(|p| p.get("acknowledgedTotal"))
        .cloned()
        .unwrap_or(json!(baseline));
    base.insert("acknowledgedTotal".into(), ack);
    Ok(Value::Object(base))
}

pub fn apply_episode_update(
    record: &Value,
    old_series: &Value,
    fresh_series: &Value,
    now: f64,
) -> Value {
    let mut base = record.as_object().cloned().unwrap_or_default();
    let baseline = num(record.get("knownTotal")).max(total_episodes(old_series));
    let known_total = baseline.max(total_episodes(fresh_series));
    let ack = record
        .get("acknowledgedTotal")
        .map(|v| match v {
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            _ => 0.0,
        })
        .unwrap_or(baseline);
    base.insert("knownTotal".into(), json!(known_total));
    base.insert("acknowledgedTotal".into(), json!(ack));
    base.insert("unreadEpisodes".into(), json!((known_total - ack).max(0.0)));
    base.insert("lastCheckedAt".into(), json!(now));
    base.insert("lastEpisodeCheckError".into(), json!(""));
    let sequel_err = record
        .get("lastSequelCheckError")
        .cloned()
        .unwrap_or(json!(""));
    base.insert("lastCheckError".into(), sequel_err);
    Value::Object(base)
}

pub fn acknowledge(record: &Value, snapshot: Option<&Value>) -> Value {
    let mut base = record.as_object().cloned().unwrap_or_default();
    let known_total = num(record.get("knownTotal"));
    let visible_total = snapshot.map(|s| num(s.get("total"))).unwrap_or(known_total);
    let prev_ack = num(record.get("acknowledgedTotal"));
    let ack = prev_ack.max(known_total.min(visible_total));
    let known_ids: Vec<String> = record
        .get("sequels")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    x.get("series_id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    let known_set: HashSet<String> = known_ids.iter().cloned().collect();
    let visible_ids: Vec<String> = match snapshot {
        Some(s) => s
            .get("sequelIds")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default(),
        None => known_ids.clone(),
    };
    let mut seen: Vec<String> = record
        .get("seenSequelIds")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let mut seen_set: HashSet<String> = seen.iter().cloned().collect();
    for id in visible_ids {
        if known_set.contains(&id) && seen_set.insert(id.clone()) {
            seen.push(id);
        }
    }
    base.insert("acknowledgedTotal".into(), json!(ack));
    base.insert("unreadEpisodes".into(), json!((known_total - ack).max(0.0)));
    base.insert("seenSequelIds".into(), json!(seen));
    Value::Object(base)
}

#[derive(Clone)]
struct PreparedSeries {
    id: String,
    title: String,
    source: Option<&'static str>,
    family: String,
    normalized: String,
    invalid: bool,
    season: i64,
}

fn prepare_similar(series: &Value) -> PreparedSeries {
    let id = series
        .get("series_id")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            _ => v.to_string(),
        })
        .unwrap_or_default();
    let title = series
        .get("series_title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let parsed = season_title(&title);
    let invalid = parsed
        .get("invalid")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let base = parsed.get("base").and_then(|v| v.as_str()).unwrap_or("");
    let source = source_of(&id);
    let family = if source.is_none() || base.is_empty() || invalid {
        String::new()
    } else {
        format!("{}\0{}", source.unwrap(), base)
    };
    let season = if invalid {
        0
    } else {
        parsed.get("season").and_then(|v| v.as_i64()).unwrap_or(1)
    };
    PreparedSeries {
        id,
        title,
        source,
        family,
        normalized: normalize_title(base),
        invalid,
        season,
    }
}

fn find_similar_prepared(
    current_id: &str,
    current_family: &str,
    current_norm: &str,
    current_source: Option<&'static str>,
    watched: &[PreparedSeries],
    extra: &[PreparedSeries],
) -> Vec<Value> {
    if current_family.is_empty() {
        return Vec::new();
    }
    let mut result_ids: Vec<&str> = Vec::with_capacity(6);
    result_ids.push(current_id);
    let mut results = Vec::with_capacity(5);
    for c in watched.iter().chain(extra.iter()) {
        if c.source != current_source || c.invalid || c.family == current_family {
            continue;
        }
        let cid = c.id.as_str();
        if result_ids.iter().any(|x| *x == cid) {
            continue;
        }
        if !similar_titles(current_norm, &c.normalized) {
            continue;
        }
        result_ids.push(cid);
        results.push(json!({"series_id": c.id, "series_title": c.title}));
        if results.len() == 5 {
            break;
        }
    }
    results
}

pub fn list_history(series: &[Value], playback: &Value, show_sequels: bool) -> Vec<Value> {
    let watched: Vec<&Value> = series
        .iter()
        .filter(|item| {
            let sid = item.get("series_id").and_then(|v| v.as_str()).unwrap_or("");
            is_watched(playback.get(sid))
        })
        .collect();
    let mut latest_by_family: HashMap<String, i64> = HashMap::new();
    for item in &watched {
        let key = family_key(item);
        if !key.is_empty() {
            let s = season_of(item);
            let e = latest_by_family.entry(key).or_insert(0);
            if s > *e {
                *e = s;
            }
        }
    }
    let prepared_watched: Vec<PreparedSeries> =
        watched.iter().map(|x| prepare_similar(x)).collect();
    let mut rows: Vec<Value> = watched
        .iter()
        .enumerate()
        .map(|(watch_idx, item)| {
            let prepared = &prepared_watched[watch_idx];
            let sid = item.get("series_id").and_then(|v| v.as_str()).unwrap_or("");
            let record = playback.get(sid).cloned().unwrap_or(json!({}));
            let sequels = if show_sequels {
                match record.get("sequels").and_then(|v| v.as_array()) {
                    Some(cands) => find_sequels(
                        item,
                        cands,
                        *latest_by_family.get(&family_key(item)).unwrap_or(&0),
                    ),
                    None => Vec::new(),
                }
            } else {
                Vec::new()
            };
            let confirmed: HashSet<String> = sequels
                .iter()
                .filter_map(|c| {
                    c.get("series_id").map(|v| match v {
                        Value::String(s) => s.clone(),
                        _ => v.to_string(),
                    })
                })
                .collect();
            let seen: HashSet<String> = record
                .get("seenSequelIds")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| match x {
                            Value::String(s) => Some(s.clone()),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let unread_sequel_ids: Vec<String> = sequels
                .iter()
                .filter_map(|c| {
                    let id = c
                        .get("series_id")
                        .map(|v| match v {
                            Value::String(s) => s.clone(),
                            _ => v.to_string(),
                        })
                        .unwrap_or_default();
                    if seen.contains(&id) {
                        None
                    } else {
                        Some(id)
                    }
                })
                .collect();
            let total = total_episodes(item).max(num(record.get("knownTotal")));
            let family = prepared.family.clone();
            let season = prepared.season;
            let latest = *latest_by_family.get(&family).unwrap_or(&0);
            let completed_ep = record
                .get("completedEpisode")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let completed = total > 0.0 && completed_ep.fract() == 0.0 && completed_ep >= total;
            let similar: Vec<Value> = if show_sequels {
                let mut extra_prepared: Vec<PreparedSeries> = Vec::new();
                if let Some(extra) = record.get("similarSeries").and_then(|v| v.as_array()) {
                    for x in extra {
                        extra_prepared.push(prepare_similar(x));
                    }
                }
                let resolved = find_similar_prepared(
                    &prepared.id,
                    &prepared.family,
                    &prepared.normalized,
                    prepared.source,
                    &prepared_watched,
                    &extra_prepared,
                );
                resolved
                    .into_iter()
                    .filter(|c| {
                        let id = c
                            .get("series_id")
                            .map(|v| match v {
                                Value::String(s) => s.clone(),
                                _ => v.to_string(),
                            })
                            .unwrap_or_default();
                        !confirmed.contains(&id)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let unread = num(record.get("unreadEpisodes"));
            let mut o = Map::new();
            o.insert(
                "series_id".into(),
                item.get("series_id").cloned().unwrap_or(json!("")),
            );
            o.insert(
                "series_title".into(),
                item.get("series_title").cloned().unwrap_or(json!("")),
            );
            o.insert(
                "cover".into(),
                json!(normalize_cover_url(
                    item.get("cover").and_then(|v| v.as_str()).unwrap_or("")
                )),
            );
            o.insert("total".into(), json!(total));
            o.insert("completed".into(), json!(completed));
            o.insert(
                "vid_index".into(),
                record.get("vid_index").cloned().unwrap_or(json!(0)),
            );
            o.insert(
                "currentTime".into(),
                record.get("currentTime").cloned().unwrap_or(json!(0)),
            );
            o.insert(
                "updatedAt".into(),
                record.get("updatedAt").cloned().unwrap_or(json!(0)),
            );
            o.insert("unreadEpisodes".into(), json!(unread));
            o.insert("sequels".into(), Value::Array(sequels));
            o.insert("unreadSequelIds".into(), json!(unread_sequel_ids));
            o.insert("similarSeries".into(), Value::Array(similar));
            o.insert(
                "hasUpdates".into(),
                json!(unread > 0.0 || !unread_sequel_ids.is_empty()),
            );
            o.insert("family".into(), json!(family));
            o.insert("season".into(), json!(season));
            o.insert(
                "isLatestSeason".into(),
                json!(!family.is_empty() && season == latest),
            );
            o.insert(
                "hasHigherSeason".into(),
                json!(!family.is_empty() && season < latest),
            );
            o.insert(
                "lastCheckedAt".into(),
                record.get("lastCheckedAt").cloned().unwrap_or(json!(0)),
            );
            o.insert(
                "lastCheckError".into(),
                json!(record
                    .get("lastCheckError")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")),
            );
            o.insert(
                "lastEpisodeCheckError".into(),
                json!(record
                    .get("lastEpisodeCheckError")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")),
            );
            o.insert(
                "lastSequelCheckError".into(),
                json!(record
                    .get("lastSequelCheckError")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")),
            );
            Value::Object(o)
        })
        .collect();
    rows.sort_by(|a, b| {
        num(b.get("updatedAt"))
            .partial_cmp(&num(a.get("updatedAt")))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_and_completion_thresholds() {
        let series = json!({"series_id":"123456","series_title":"剧","total":10});
        let rec = record_playback(None, &series, 3, 12.5, 1000.0, None, false).unwrap();
        assert_eq!(rec["vid_index"], 3);
        assert_eq!(rec["knownTotal"], 10.0);
        assert!(rec.get("completedEpisode").is_none());
        let rec2 =
            record_playback(Some(&rec), &series, 10, 99.5, 2000.0, Some(100.0), true).unwrap();
        assert_eq!(rec2["completedEpisode"], 10);
        assert!(record_playback(None, &series, 0, 0.0, 0.0, None, false).is_err());
        assert!(record_playback(None, &series, 1, -1.0, 0.0, None, false).is_err());
    }

    #[test]
    fn update_never_rolls_back_and_acknowledge_clamps() {
        let old = json!({"total":10});
        let fresh = json!({"total":8});
        let rec = json!({"knownTotal":10,"acknowledgedTotal":4,"sequels":[{"series_id":"2"}],"seenSequelIds":[]});
        let upd = apply_episode_update(&rec, &old, &fresh, 50.0);
        assert_eq!(upd["knownTotal"], 10.0);
        assert_eq!(upd["unreadEpisodes"], 6.0);
        let ack = acknowledge(&upd, Some(&json!({"total":7,"sequelIds":["2","9"]})));
        assert_eq!(ack["acknowledgedTotal"], 7.0);
        assert_eq!(ack["unreadEpisodes"], 3.0);
        assert_eq!(ack["seenSequelIds"], json!(["2"]));
        let ack_all = acknowledge(&upd, None);
        assert_eq!(ack_all["acknowledgedTotal"], 10.0);
        assert_eq!(ack_all["seenSequelIds"], json!(["2"]));
    }

    #[test]
    fn list_history_sorts_and_groups_sequels() {
        let series = vec![
            json!({"series_id":"100001","series_title":"春日来信第二季","total":20,"cover":"//p3-novel.byteimg.com/a.jpg"}),
            json!({"series_id":"100002","series_title":"别的剧","total":10}),
        ];
        let playback = json!({
            "100001":{"watched":true,"vid_index":2,"currentTime":10,"updatedAt":200,"knownTotal":20,"sequels":[{"series_id":"100003","series_title":"春日来信第三季"}]},
            "100002":{"watched":true,"vid_index":1,"currentTime":5,"updatedAt":300,"unreadEpisodes":1}
        });
        let rows = list_history(&series, &playback, true);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["series_id"], "100002");
        assert_eq!(rows[1]["family"], "hongguo\0春日来信");
        assert_eq!(rows[1]["season"], 2);
        assert_eq!(rows[1]["sequels"][0]["series_id"], "100003");
        assert_eq!(rows[1]["unreadSequelIds"][0], "100003");
        assert_eq!(rows[1]["hasUpdates"], true);
        assert_eq!(rows[1]["cover"], "https://p3-novel.byteimg.com/a.jpg");
    }
}
