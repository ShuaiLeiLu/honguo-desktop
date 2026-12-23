//! Discovery extras: share links, suggestions parsing, share text generation.

use crate::cover::normalize_cover_url;
use crate::models::{filter_by_taste, normalize_tag_list};
use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;
use url::Url;

pub const SHARE_ALLOWED_HOSTS: [&str; 4] = [
    "novelquickapp.com",
    "hongguoduanju.com",
    "fqnovel.com",
    "snssdk.com",
];

pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub data: String,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> String {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.clone())
            .unwrap_or_default()
    }
}

fn share_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)https?://(?:(?:[a-z0-9-]+\.)?novelquickapp\.com/[^\s"'<>]+|(?:[a-z0-9-]+\.)?hongguoduanju\.com/[^\s"'<>]+)"#)
            .unwrap()
    })
}

fn strip_tags_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<[^>]*>").unwrap())
}

fn whitespace_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").unwrap())
}

pub fn clean_text(value: Option<&Value>, limit: usize) -> String {
    let raw = match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    };
    let no_tags = strip_tags_re().replace_all(&raw, "");
    let collapsed = whitespace_re().replace_all(&no_tags, " ");
    collapsed.trim().chars().take(limit).collect()
}

fn clean_str(value: &str, limit: usize) -> String {
    let cleaned = clean_text(Some(&Value::String(value.to_string())), limit);
    cleaned
}

pub fn is_allowed_share_host(hostname: &str) -> bool {
    let lower = hostname.to_lowercase();
    SHARE_ALLOWED_HOSTS
        .iter()
        .any(|domain| lower == *domain || lower.ends_with(&format!(".{domain}")))
}

fn digits_id(value: &str) -> bool {
    let n = value.len();
    (6..=30).contains(&n) && value.chars().all(|c| c.is_ascii_digit())
}

pub fn parse_share_series_from_url(raw_url: &str) -> Option<Value> {
    let parsed = Url::parse(raw_url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let default_port = if parsed.scheme() == "https" {
        "443"
    } else {
        "80"
    };
    if let Some(port) = parsed.port() {
        if port.to_string() != default_port {
            return None;
        }
    }
    if !is_allowed_share_host(parsed.host_str().unwrap_or("")) {
        return None;
    }
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let get_param = |key: &str| {
        pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.trim().to_string())
            .unwrap_or_default()
    };
    let mut series_id = String::new();
    for key in ["series_id", "book_id", "drama_id", "album_id", "id"] {
        let candidate = get_param(key);
        if digits_id(&candidate) {
            series_id = candidate;
            break;
        }
    }
    if series_id.is_empty() {
        let path = parsed.path();
        let re1 =
            Regex::new(r"(?i)/(?:video|series|short-play|detail|play)/(\d{6,30})(?:/|$)").unwrap();
        let re2 = Regex::new(r"(\d{15,24})").unwrap();
        if let Some(caps) = re1.captures(path).or_else(|| re2.captures(path)) {
            series_id = caps[1].to_string();
        }
    }
    if series_id.is_empty() {
        return None;
    }
    let ep_raw_text = {
        let first = get_param("episode");
        if first.is_empty() {
            let second = get_param("vid_index");
            if second.is_empty() {
                get_param("index")
            } else {
                second
            }
        } else {
            first
        }
    };
    let ep_raw: f64 = if ep_raw_text.is_empty() {
        0.0
    } else {
        ep_raw_text.parse::<f64>().unwrap_or(f64::NAN)
    };
    let vid_index =
        if ep_raw.is_finite() && ep_raw.fract() == 0.0 && ep_raw > 0.0 && ep_raw <= 10000.0 {
            ep_raw as i64
        } else {
            0
        };
    Some(json!({
        "seriesId": series_id,
        "vidIndex": vid_index,
        "resolvedUrl": parsed.as_str(),
    }))
}

pub fn resolve_share_link<F>(input: &str, mut http_request: F) -> Value
where
    F: FnMut(&str) -> Result<HttpResponse, String>,
{
    let text = input.trim();
    if text.is_empty() {
        return json!({"success": false, "error": "请输入或粘贴红果分享链接"});
    }
    if digits_id(text) {
        return json!({"success": true, "seriesId": text, "vidIndex": 0});
    }
    let Some(found) = share_url_re().find(text) else {
        return json!({"success": false, "error": "未识别到红果分享链接"});
    };
    let trailing = Regex::new(r#"[),.;，。！？]+$"#).unwrap();
    let mut current_url = trailing.replace(found.as_str(), "").to_string();
    if current_url.to_ascii_lowercase().starts_with("http://") {
        current_url = format!("https://{}", &current_url[7..]);
    }
    if let Some(hit) = parse_share_series_from_url(&current_url) {
        let mut out = json!({"success": true});
        if let (Some(obj), Some(src)) = (out.as_object_mut(), hit.as_object()) {
            for (k, v) in src {
                obj.insert(k.clone(), v.clone());
            }
        }
        return out;
    }
    for _hop in 0..5 {
        let Ok(parsed) = Url::parse(&current_url) else {
            return json!({"success": false, "error": "分享链接格式无效"});
        };
        let port_bad = parsed.port().map(|p| p != 443).unwrap_or(false);
        if parsed.scheme() != "https"
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || port_bad
            || !is_allowed_share_host(parsed.host_str().unwrap_or(""))
        {
            return json!({"success": false, "error": "分享链接指向了不受支持的域名"});
        }
        let response = match http_request(parsed.as_str()) {
            Ok(response) => response,
            Err(message) => {
                return json!({
                    "success": false,
                    "error": if message.is_empty() { "无法访问分享链接".to_string() } else { message },
                });
            }
        };
        let location = response.header("location");
        if matches!(response.status, 301 | 302 | 303 | 307 | 308) && !location.is_empty() {
            let Ok(next) = parsed.join(&location) else {
                return json!({"success": false, "error": "分享跳转地址无效"});
            };
            let next_url = next.to_string();
            if let Some(hit) = parse_share_series_from_url(&next_url) {
                let mut out = json!({"success": true});
                if let (Some(obj), Some(src)) = (out.as_object_mut(), hit.as_object()) {
                    for (k, v) in src {
                        obj.insert(k.clone(), v.clone());
                    }
                }
                return out;
            }
            current_url = if next_url.to_ascii_lowercase().starts_with("http://") {
                format!("https://{}", &next_url[7..])
            } else {
                next_url
            };
            continue;
        }
        let body_re =
            Regex::new(r#"(?i)(?:series_id|book_id)["']?\s*[:=]\s*["']?(\d{10,24})"#).unwrap();
        if let Some(caps) = body_re.captures(&response.data) {
            return json!({
                "success": true,
                "seriesId": caps[1].to_string(),
                "vidIndex": 0,
                "resolvedUrl": parsed.as_str(),
            });
        }
        break;
    }
    json!({"success": false, "error": "未能从该分享链接解析出剧集编号"})
}

fn as_string_or_num(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        _ => String::new(),
    }
}

pub fn parse_search_suggestions(payload: &Value) -> Vec<Value> {
    let data = payload
        .get("data")
        .filter(|v| v.is_object())
        .unwrap_or(payload);
    let rows = ["sug_list", "suggest_list", "data_list", "items"]
        .iter()
        .find_map(|key| data.get(*key).and_then(Value::as_array))
        .cloned()
        .unwrap_or_default();
    let mut items = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for row in rows {
        let Some(row_obj) = row.as_object() else {
            continue;
        };
        let book = row_obj
            .get("book_info")
            .or_else(|| row_obj.get("video_detail"))
            .or_else(|| row_obj.get("series_info"))
            .and_then(Value::as_object)
            .unwrap_or(row_obj);
        let sid_raw = [
            book.get("series_id_str"),
            book.get("series_id"),
            book.get("book_id_str"),
            book.get("book_id"),
            row_obj.get("series_id"),
            row_obj.get("book_id"),
        ]
        .into_iter()
        .flatten()
        .map(|v| as_string_or_num(Some(v)).trim().to_string())
        .find(|s| digits_id(s))
        .unwrap_or_default();
        let text = clean_text(
            row_obj
                .get("content")
                .or_else(|| row_obj.get("word"))
                .or_else(|| row_obj.get("query"))
                .or_else(|| book.get("series_title"))
                .or_else(|| book.get("book_name"))
                .or_else(|| book.get("title")),
            80,
        );
        if text.is_empty() {
            continue;
        }
        let key = format!("{sid_raw}:{text}");
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let cover_raw = [
            book.get("series_cover"),
            book.get("thumb_url"),
            book.get("cover"),
            row_obj.get("cover"),
        ]
        .into_iter()
        .flatten()
        .find_map(|v| v.as_str())
        .unwrap_or("");
        let cover = normalize_cover_url(cover_raw);
        let subtitle = clean_text(
            row_obj
                .get("sub_title")
                .or_else(|| row_obj.get("tag"))
                .or_else(|| book.get("category"))
                .or_else(|| book.get("tags_text")),
            60,
        );
        items.push(json!({
            "text": text,
            "seriesId": sid_raw,
            "cover": cover,
            "subtitle": subtitle,
            "kind": if sid_raw.is_empty() { "keyword" } else { "series" },
        }));
        if items.len() >= 12 {
            break;
        }
    }
    items
}

pub fn share_link_fallback(series_id: &str, series_title: &str, vid_index: &Value) -> Value {
    let sid = series_id.trim();
    if !digits_id(sid) {
        return json!({"success": false, "error": "剧集编号无效，无法生成分享链接"});
    }
    let ep_num = match vid_index {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    };
    let ep = if ep_num > 0.0 {
        ep_num.floor() as i64
    } else {
        0
    };
    let short_url = format!("https://hongguoduanju.com/video/{sid}");
    build_share_result(sid, series_title, ep, &short_url)
}

fn build_share_result(sid: &str, series_title: &str, ep: i64, short_url: &str) -> Value {
    let _ = sid;
    let title_part = clean_str(series_title, 80);
    let label = [
        if title_part.is_empty() {
            String::new()
        } else {
            format!("《{title_part}》")
        },
        if ep > 0 {
            format!("第{ep}集")
        } else {
            String::new()
        },
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("");
    let prefix = if label.is_empty() {
        String::new()
    } else {
        format!("{label} - ")
    };
    json!({
        "success": true,
        "url": short_url,
        "text": format!("{prefix}免费好剧，尽在红果 {short_url} 复制后打开「红果短剧」即可观看"),
    })
}

pub fn build_share_long_url(sid: &str, ep: i64) -> String {
    format!(
        "https://novelquickapp.com/hongguo/ug/pages/short-play?series_id={sid}{}",
        if ep > 0 {
            format!("&vid_index={ep}")
        } else {
            String::new()
        }
    )
}

pub fn is_allowed_candidate_share_url(candidate: &str) -> bool {
    if candidate.is_empty() || candidate.len() > 512 {
        return false;
    }
    if candidate
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let re =
        Regex::new(r"(?i)^https://(?:[a-z0-9-]+\.)?(?:novelquickapp\.com|hongguoduanju\.com)/\S+$")
            .unwrap();
    re.is_match(candidate)
}

pub fn finalize_share_result(sid: &str, title: &str, ep: i64, candidate: &str) -> Value {
    let short = if is_allowed_candidate_share_url(candidate) {
        candidate.to_string()
    } else {
        format!("https://hongguoduanju.com/video/{sid}")
    };
    build_share_result(sid, title, ep, &short)
}

pub fn normalize_tags(value: Option<&Value>) -> Vec<String> {
    normalize_tag_list(value)
}

pub fn filter_taste(
    items: &[Value],
    prefer: Option<&Value>,
    block: Option<&Value>,
    disliked: Option<&Value>,
) -> Vec<Value> {
    filter_by_taste(items, prefer, block, disliked)
}

pub fn generate_share_link_fallback(
    series_id: &str,
    series_title: &str,
    vid_index: &Value,
) -> Value {
    share_link_fallback(series_id, series_title, vid_index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_official_share_urls_and_blocks_untrusted_hosts() {
        let hit = parse_share_series_from_url(
            "https://hongguoduanju.com/detail?series_id=7412345678901234567&episode=12",
        )
        .unwrap();
        assert_eq!(hit["seriesId"], "7412345678901234567");
        assert_eq!(hit["vidIndex"], 12);
        assert_eq!(
            hit["resolvedUrl"],
            "https://hongguoduanju.com/detail?series_id=7412345678901234567&episode=12"
        );
        assert!(parse_share_series_from_url(
            "https://evil.example.com/detail?series_id=7412345678901234567"
        )
        .is_none());
    }

    #[test]
    fn resolves_redirects_and_blocks_disallowed_targets() {
        let ok = resolve_share_link(
            "免费看剧 https://novelquickapp.com/s/abc12345/ 复制打开",
            |url| {
                assert_eq!(url, "https://novelquickapp.com/s/abc12345/");
                Ok(HttpResponse {
                    status: 302,
                    headers: vec![(
                        "location".into(),
                        "https://hongguoduanju.com/video/7412345678901234567?vid_index=3".into(),
                    )],
                    data: String::new(),
                })
            },
        );
        assert_eq!(ok["success"], true);
        assert_eq!(ok["seriesId"], "7412345678901234567");
        assert_eq!(ok["vidIndex"], 3);

        let blocked = resolve_share_link("https://novelquickapp.com/s/badhop", |_| {
            Ok(HttpResponse {
                status: 302,
                headers: vec![(
                    "location".into(),
                    "https://malicious.invalid/redirect".into(),
                )],
                data: String::new(),
            })
        });
        assert_eq!(blocked["success"], false);
        assert!(blocked["error"]
            .as_str()
            .unwrap()
            .contains("不受支持的域名"));
    }

    #[test]
    fn parses_suggestions_and_builds_share_text() {
        let items = parse_search_suggestions(&json!({
            "data": {"sug_list": [
                {"content": "<b>甜宠</b>短剧", "book_info": {"series_id_str": "7412345678901234567", "series_title": "甜宠短剧", "category": "甜宠"}},
                {"word": "甜宠合集"}
            ]}
        }));
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["kind"], "series");
        assert_eq!(items[0]["seriesId"], "7412345678901234567");
        assert_eq!(items[0]["text"], "甜宠短剧");
        assert_eq!(items[1]["kind"], "keyword");
        assert_eq!(items[1]["text"], "甜宠合集");

        let share = finalize_share_result(
            "7412345678901234567",
            "好剧测试",
            2,
            "https://novelquickapp.com/s/xyz999/",
        );
        assert_eq!(share["success"], true);
        assert_eq!(share["url"], "https://novelquickapp.com/s/xyz999/");
        assert!(share["text"]
            .as_str()
            .unwrap()
            .contains("《好剧测试》第2集"));
        let fallback = finalize_share_result("7412345678901234567", "回退剧", 0, "http://bad");
        assert_eq!(
            fallback["url"],
            "https://hongguoduanju.com/video/7412345678901234567"
        );
    }
}

// ===================== live suggestions and share short link =====================

use crate::app_runtime::{request_json_with_now, signed_account_request, Identity};
use crate::transport::HttpTransport;
use std::time::{SystemTime, UNIX_EPOCH};

fn live_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn share_clean_text(value: &str, limit: usize) -> String {
    clean_text(Some(&Value::String(value.to_string())), limit)
}

pub fn fetch_search_suggest_with<T: HttpTransport>(
    transport: &T,
    keyword: &str,
    identity: &Identity,
    now: i64,
) -> Value {
    let query = share_clean_text(keyword, 60);
    if query.is_empty() {
        return json!({"success": true, "items": []});
    }
    let values = vec![
        ("search_source".to_string(), "1".to_string()),
        ("tab_name".to_string(), "feed".to_string()),
        ("bookstore_tab".to_string(), "16".to_string()),
        ("bookshelf_search_plan".to_string(), "4".to_string()),
        ("need_preload".to_string(), "true".to_string()),
        ("count".to_string(), "10".to_string()),
        ("q".to_string(), query),
    ];
    let signed = match signed_account_request(
        "/reading/bookapi/search/suggest/v",
        &values,
        identity,
        None,
        "api5-normal-lq.fqnovel.com",
        now,
    ) {
        Ok(request) => request,
        Err(error) => return json!({"success": false, "error": error}),
    };
    match request_json_with_now(transport, &signed, now + 6000, 2 * 1024 * 1024, now) {
        Ok(payload) => json!({"success": true, "items": parse_search_suggestions(&payload)}),
        Err(error) => json!({"success": false, "error": error.message}),
    }
}

pub fn fetch_search_suggest(keyword: &str) -> Value {
    let transport = crate::transport::GuardedTransport::default();
    let identity = Identity::random_ids(0);
    fetch_search_suggest_with(&transport, keyword, &identity, live_now_ms())
}

pub fn generate_share_link_with<T: HttpTransport>(
    transport: &T,
    series_id: &str,
    series_title: &str,
    vid_index: i64,
    identity: &Identity,
    now: i64,
) -> Value {
    let sid = series_id.trim();
    if !digits_id(sid) {
        return json!({"success": false, "error": "剧集编号无效，无法生成分享链接"});
    }
    let ep = if vid_index > 0 { vid_index } else { 0 };
    let fallback_url = format!("https://hongguoduanju.com/video/{sid}");
    let long_url = build_share_long_url(sid, ep);
    let mut short_url = fallback_url;
    if let Ok(signed) = signed_account_request(
        "/reading/user/share/short_url/",
        &[
            ("url".to_string(), long_url),
            ("series_id".to_string(), sid.to_string()),
        ],
        identity,
        None,
        "api5-normal-lq.fqnovel.com",
        now,
    ) {
        if let Ok(payload) =
            request_json_with_now(transport, &signed, now + 8000, 2 * 1024 * 1024, now)
        {
            let candidate = match payload.get("data") {
                Some(Value::String(s)) => s.trim().to_string(),
                Some(data) => data
                    .get("short_url")
                    .or_else(|| data.get("url"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                None => String::new(),
            };
            if is_allowed_candidate_share_url(&candidate) {
                short_url = candidate;
            }
        }
    }
    let title_part = share_clean_text(series_title, 80);
    let label_parts: Vec<String> = [
        if title_part.is_empty() {
            String::new()
        } else {
            format!("《{}》", title_part)
        },
        if ep > 0 {
            format!("第{}集", ep)
        } else {
            String::new()
        },
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect();
    let label = label_parts.join("");
    let share_text = format!(
        "{}{}免费好剧，尽在红果 {} 复制后打开「红果短剧」即可观看",
        if label.is_empty() {
            String::new()
        } else {
            format!("{label} - ")
        },
        "",
        short_url
    );
    json!({"success": true, "url": short_url, "text": share_text})
}

pub fn generate_share_link(series_id: &str, series_title: &str, vid_index: i64) -> Value {
    let transport = crate::transport::GuardedTransport::default();
    let identity = Identity::random_ids(0);
    generate_share_link_with(
        &transport,
        series_id,
        series_title,
        vid_index,
        &identity,
        live_now_ms(),
    )
}

#[cfg(test)]
mod live_tests {
    use super::*;
    use hg_net::http::{HttpRequest, HttpResponse};
    use std::sync::Mutex;

    struct Mock(Mutex<Vec<(u16, String)>>);
    impl HttpTransport for Mock {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
            let mut list = self.0.lock().unwrap();
            let (status, body) = if list.len() > 1 {
                list.remove(0)
            } else {
                list[0].clone()
            };
            Ok(HttpResponse {
                status,
                headers: Default::default(),
                body: body.into_bytes(),
                final_url: request.url.clone(),
            })
        }
    }

    #[test]
    fn live_suggest_and_share_fallback_contract() {
        let payload = json!({"data": {"sug_list": [
            {"content": "<b>好剧</b>", "book_info": {"series_id": "7412345678901234567", "series_cover": "https://p3-novel.byteimg.com/a.heic"}},
            {"word": "关键词"}
        ]}});
        let identity = Identity::test_default();
        let mock = Mock(Mutex::new(vec![(200, payload.to_string())]));
        let got = fetch_search_suggest_with(&mock, "好", &identity, 1_700_000_000_000);
        assert_eq!(got["success"], true, "{}", got);
        assert_eq!(got["items"][0]["kind"], "series");
        assert_eq!(got["items"][1]["kind"], "keyword");
        assert_eq!(
            fetch_search_suggest_with(&mock, "  ", &identity, 0)["items"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        let short = Mock(Mutex::new(vec![(
            200,
            json!({"data": {"short_url": "https://novelquickapp.com/s/abc"}}).to_string(),
        )]));
        let share = generate_share_link_with(
            &short,
            "7412345678901234567",
            "好剧",
            3,
            &identity,
            1_700_000_000_000,
        );
        assert_eq!(share["url"], "https://novelquickapp.com/s/abc");
        assert_eq!(share["text"], "《好剧》第3集 - 免费好剧，尽在红果 https://novelquickapp.com/s/abc 复制后打开「红果短剧」即可观看");

        let failing = Mock(Mutex::new(vec![(500, String::new())]));
        let fallback = generate_share_link_with(
            &failing,
            "7412345678901234567",
            "好剧",
            0,
            &identity,
            1_700_000_000_000,
        );
        assert_eq!(
            fallback["url"],
            "https://hongguoduanju.com/video/7412345678901234567"
        );
        assert_eq!(
            generate_share_link_with(&failing, "bad", "", 0, &identity, 0)["success"],
            false
        );
    }
}
