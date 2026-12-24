//! Official Hongguo public API/search/catalog/web fallback live service.
//! Mirrors `hongguo.js`, `hongguo-search.js` and `catalog.js` with injectable
//! transports so the core contract is testable offline.

use crate::catalog::{parse_catalog, parse_ranking, read_router_data};
use crate::cover::normalize_cover_url;
use crate::transport::{GuardedTransport, HttpTransport, SystemTransport};
use crate::web_guard::is_public_media_url;
use hg_net::http::{HttpRequest, ProxyMode};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

pub const SITE_ORIGIN: &str = "https://hongguoduanju.com";
pub const PUBLIC_FALLBACK_PLAY_URL: &str =
    "https://hongguoduanju.com/api/video/protected/fallback-play-info";
pub const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36";
pub const WEB_REFERER: &str = "https://hongguoduanju.com/";
pub const SEARCH_ENDPOINT: &str = "https://hongguoduanju.com/api/search/result";
pub const API_HOSTS: [&str; 5] = [
    "api5-normal-sinfonlineb.fqnovel.com",
    "api5-normal-sinfonlinea.fqnovel.com",
    "api5-normal-sinfonlinec.fqnovel.com",
    "api5-normal-hl.fqnovel.com",
    "api5-normal-lf.fqnovel.com",
];
pub const API_UA: &str = "com.phoenix.read/71532 (Linux; U; Android 9; SM-N9860; Build/PQ3A.190705.10241111;tt-ok/3.12.13.20)";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn str_of(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
    }
}

fn trimmed(value: Option<&Value>) -> String {
    str_of(value).trim().to_string()
}

fn props_for(router: &Value, keys: &[&str]) -> Option<Value> {
    let loader = router.get("loaderData")?.as_object()?;
    for key in keys {
        if let Some(value) = loader.get(*key) {
            return Some(value.clone());
        }
    }
    None
}

fn player_data(router: &Value) -> Option<Value> {
    props_for(
        router,
        &[
            "player_(series_id)/page",
            "player_(series_id)/(vid)/page",
            "detail_page",
        ],
    )
}

fn is_plain_series_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 30 && value.bytes().all(|b| b.is_ascii_digit())
}

fn valid_vid(value: &str) -> bool {
    if is_plain_series_id(value) {
        return true;
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^v\d+_[A-Za-z0-9_-]{8,128}$").unwrap())
        .is_match(value)
}

pub fn parse_episode_list_html(html: &str, series_id: &str) -> Result<Value, String> {
    let router = read_router_data(html)?;
    let data = player_data(&router);
    let detail = data.as_ref().and_then(|d| d.get("seriesDetail"));
    let data_ok = data
        .as_ref()
        .map(|d| d.get("isSuccess") != Some(&Value::Bool(false)))
        .unwrap_or(false);
    let detail_sid = detail
        .map(|d| str_of(d.get("series_id")))
        .unwrap_or_default();
    let data_sid = data
        .as_ref()
        .and_then(|d| d.get("series_id"))
        .filter(|v| !v.is_null())
        .map(|v| str_of(Some(v)));
    if !data_ok
        || !is_plain_series_id(&detail_sid)
        || detail_sid != series_id
        || data_sid.as_deref().map(|s| s != series_id).unwrap_or(false)
        || detail.is_none()
    {
        return Err("官网返回的剧集与请求不一致或缺少剧集身份".to_string());
    }
    let detail = detail.unwrap();
    let Some(vid_list) = detail.get("vid_list").and_then(Value::as_array) else {
        return Err("官网页面未找到分集数据（vid_list）".to_string());
    };
    let vids: Vec<String> = vid_list.iter().map(|v| str_of(Some(v))).collect();
    let mut seen = std::collections::HashSet::new();
    if vids.iter().any(|v| !valid_vid(v)) || vids.iter().any(|v| !seen.insert(v.clone())) {
        return Err("官网分集数据异常".to_string());
    }
    if vids.is_empty() {
        return Err("官网分集列表为空".to_string());
    }
    let series_title = detail
        .get("series_name")
        .and_then(Value::as_str)
        .unwrap_or("未命名短剧")
        .to_string();
    let cover = normalize_cover_url(
        detail
            .get("series_cover")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let accessible = detail.get("accessible_episode_cnt");
    let web_accessible = accessible
        .filter(|v| !v.is_null())
        .map(|v| str_of(Some(v)))
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|v| v.parse::<usize>().ok())
        .map(|n| n.min(vids.len()));
    let ep_cnt = detail
        .get("episode_cnt")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v != 0.0)
        .or_else(|| {
            detail
                .get("series_episode_info")
                .and_then(|v| v.get("episode_cnt"))
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite() && *v != 0.0)
        });
    let episodes: Vec<Value> = vids
        .iter()
        .enumerate()
        .map(|(i, vid)| {
            json!({
                "vid": vid,
                "vid_index": (i + 1) as i64,
                "title": "",
                "series_id": series_id,
                "series_title": series_title,
                "cover": cover,
                "web_available": web_accessible.map(|n| i < n),
            })
        })
        .collect();
    Ok(json!({
        "series_id": series_id,
        "series_title": series_title,
        "cover": cover,
        "total": episodes.len(),
        "episode_count": ep_cnt.map(|v| v as i64),
        "complete": ep_cnt.map(|v| episodes.len() as f64 >= v).unwrap_or(true),
        "web_accessible_episodes": web_accessible,
        "episodes": episodes,
        "source": "web",
    }))
}

fn fetch_site_html_with<T: HttpTransport>(
    transport: &T,
    url: &str,
    timeout_ms: u64,
    trusted_official_dns: bool,
) -> Result<String, String> {
    let request = HttpRequest::get(url)
        .header("User-Agent", WEB_UA)
        .header("Accept", "text/html,application/xhtml+xml")
        .header("Referer", WEB_REFERER)
        .timeout_ms(timeout_ms)
        .max_redirects(0)
        .max_bytes(8 * 1024 * 1024);
    // 调用方负责注入经公网守卫包装的传输（GuardedTransport 或测试 Mock）。
    match transport.send_trusted(&request, trusted_official_dns) {
        Ok(response) if (200..300).contains(&response.status) => Ok(response.text()),
        Ok(response) => Err(format!("HTTP {}", response.status)),
        Err(error) => {
            let message =
                if error.contains("超时") || error.to_ascii_lowercase().contains("timeout") {
                    "加载超时或连接中断".to_string()
                } else {
                    error
                };
            Err(message)
        }
    }
}

/// Parse player page for a single episode. Mirrors the strict binding in
/// `fetchPlayUrlFromWeb`: never take a recommended video's URL.
pub fn parse_web_player_html(
    html: &str,
    vid: &str,
    sid: Option<&str>,
) -> Result<Value, (String, String)> {
    let router = read_router_data(html).map_err(|e| (e, "INVALID_RESPONSE".to_string()))?;
    let loader = router.get("loaderData").and_then(Value::as_object);
    let data = loader
        .and_then(|l| l.get("player_(series_id)/(vid)/page"))
        .cloned();
    let data = match data {
        Some(d) => d,
        None => return Err(("官网页面缺少当前播放数据".into(), "MISSING_MODEL".into())),
    };
    if data.get("isSuccess") == Some(&Value::Bool(false)) {
        return Err(("官网页面拒绝播放".into(), "BUSINESS_REJECTED".into()));
    }
    if data.get("publicVideoSeo").and_then(|v| v.get("available")) == Some(&Value::Bool(false)) {
        return Err(("官网未提供可播放片源".into(), "NO_PLAYABLE_SOURCE".into()));
    }
    let actual_sid = str_of(data.get("series_id"));
    let detail_sid = str_of(data.get("seriesDetail").and_then(|d| d.get("series_id")));
    let seo = data.get("publicVideoSeo");
    let seo_ok = seo.and_then(|v| v.get("available")) == Some(&Value::Bool(true))
        && str_of(seo.and_then(|v| v.get("itemId"))) == vid
        && str_of(seo.and_then(|v| v.get("seriesId"))) == actual_sid;
    if str_of(data.get("vid")) != vid
        || !is_plain_series_id(&actual_sid)
        || sid
            .filter(|s| !s.is_empty())
            .map(|s| s != actual_sid)
            .unwrap_or(false)
        || detail_sid != actual_sid
        || !seo_ok
    {
        return Err((
            "官网返回的播放页与请求不一致".into(),
            "INVALID_RESPONSE".into(),
        ));
    }
    if data.get("protectedPlayback") == Some(&Value::Bool(true)) {
        return Err(("官网仅提供试看片段".into(), "PREVIEW_ONLY".into()));
    }
    let re = Regex::new(r#"(?is)<script\b([^>]*)>([\s\S]*?)</script\s*>"#).unwrap();
    let video_type_ok = Regex::new(r#"(?i)\btype\s*=\s*["']application/ld\+json["']"#).unwrap();
    let mut last_err = (
        "官网未找到当前分集播放地址".to_string(),
        "NO_PLAYABLE_SOURCE".to_string(),
    );
    for caps in re.captures_iter(html) {
        if !video_type_ok.is_match(&caps[1]) {
            continue;
        }
        let Ok(video) = serde_json::from_str::<Value>(&caps[2]) else {
            continue;
        };
        if video.get("@type").and_then(Value::as_str) != Some("VideoObject") {
            continue;
        }
        let Some(content_url) = video.get("contentUrl").and_then(Value::as_str) else {
            continue;
        };
        let cleaned = normalize_video_url(content_url);
        let Ok(video_url) = Url::parse(&cleaned) else {
            continue;
        };
        let matches_player = |value: Option<&str>| -> bool {
            let Some(value) = value else { return false };
            let Ok(target) = Url::parse(&normalize_video_url(value)) else {
                return false;
            };
            let target_origin =
                format!("{}://{}", target.scheme(), target.host_str().unwrap_or(""));
            target_origin == SITE_ORIGIN
                && target.username().is_empty()
                && target.password().is_none()
                && (target.path() == format!("/player/{actual_sid}/{vid}")
                    || (target.path() == format!("/player/{actual_sid}")
                        && format!(
                            "{}://{}",
                            video_url.scheme(),
                            video_url.host_str().unwrap_or("")
                        ) == SITE_ORIGIN
                        && video_url
                            .path()
                            .starts_with(&format!("/video/public/{vid}/"))))
        };
        if !matches_player(video.get("url").and_then(Value::as_str))
            || video
                .get("@id")
                .and_then(Value::as_str)
                .map(|s| !matches_player(Some(s)))
                .unwrap_or(false)
        {
            continue;
        }
        if !is_public_media_url(&video_url.to_string()) {
            last_err = (
                "播放地址未通过公网安全校验".into(),
                "SECURITY_BLOCKED".into(),
            );
            continue;
        }
        let is_hls = video_url.path().to_ascii_lowercase().ends_with(".m3u8");
        return Ok(json!({
            "url": video_url.to_string(),
            "spadeA": null,
            "codec": "",
            "format": if is_hls { "hls" } else { "mp4" },
            "source": "web",
            "vid": vid,
            "userAgent": WEB_UA,
            "referer": WEB_REFERER,
        }));
    }
    Err(last_err)
}

fn normalize_video_url(raw: &str) -> String {
    raw.trim()
        .replace("\\/", "/")
        .replace("\\u0026", "&")
        .replace("&amp;", "&")
}

fn official_media_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "qznovelvod.com"
        || host.ends_with(".qznovelvod.com")
        || host == "fqnovelvod.com"
        || host.ends_with(".fqnovelvod.com")
        || host == "douyinvod.com"
        || host.ends_with(".douyinvod.com")
}

/// Parse the public fallback play info response (360p landing fallback).
pub fn parse_fallback_play_payload(
    payload: &Value,
    canonical_vid: &str,
    now_ms_value: i64,
) -> Option<Value> {
    let status = payload
        .get("base_resp")
        .and_then(|v| v.get("StatusCode"))
        .or_else(|| payload.get("code"))
        .map(|v| str_of(Some(v)).parse::<i64>().unwrap_or(-1))
        .unwrap_or(0);
    if status != 0 {
        return None;
    }
    let cleaned = normalize_video_url(
        payload
            .get("main_url")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let media = Url::parse(&cleaned).ok()?;
    if media.scheme() != "https"
        || !media.username().is_empty()
        || media.password().is_some()
        || !is_public_media_url(&media.to_string())
        || !official_media_host(media.host_str().unwrap_or(""))
    {
        return None;
    }
    let expires = payload
        .get("url_expire")
        .map(|v| str_of(Some(v)).parse::<f64>().unwrap_or(f64::NAN));
    if let Some(expires) = expires {
        if expires.is_finite() && expires > 0.0 && expires * 1000.0 <= (now_ms_value + 5000) as f64
        {
            return None;
        }
    }
    Some(json!({
        "url": media.to_string(),
        "spadeA": null,
        "contentKey": null,
        "codec": "h264",
        "source": "web",
        "vid": canonical_vid,
        "quality": "360p",
        "width": 360,
        "height": 640,
        "userAgent": WEB_UA,
        "referer": WEB_REFERER,
        "fallback": true,
        "notice": "当前仅获取到官网 360P 兜底片源，可能为低清晰度预览",
    }))
}

fn fallback_play_with<T: HttpTransport>(
    transport: &T,
    vid: &str,
    canonical_vid: &str,
    deadline_ms: Option<i64>,
) -> Result<Value, (String, String)> {
    if !valid_vid(vid) {
        return Ok(Value::Null);
    }
    let timeout = deadline_ms
        .map(|d| (d - now_ms()).clamp(1, 6000))
        .unwrap_or(6000) as u64;
    let body = serde_json::to_vec(&json!({"item_id": vid})).unwrap();
    let request = HttpRequest {
        method: "POST".to_string(),
        url: PUBLIC_FALLBACK_PLAY_URL.to_string(),
        headers: Default::default(),
        body: Some(body),
        timeout_ms: timeout,
        max_redirects: 0,
        max_bytes: 64 * 1024,
    }
    .header("User-Agent", WEB_UA)
    .header("Accept", "application/json")
    .header("Content-Type", "application/json")
    .header("Referer", WEB_REFERER);
    let response = transport
        .send_trusted(&request, true)
        .map_err(|e| (e, "NO_PLAYABLE_SOURCE".to_string()))?;
    let payload = response.json().unwrap_or(Value::Null);
    if response.status != 200 {
        let upstream = payload
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        return Err((
            "官网公开兜底接口未返回有效片源".to_string(),
            if upstream == "public_fallback_unavailable" {
                "PUBLIC_ACCESS_LIMITED".to_string()
            } else if response.status >= 400 {
                format!("HTTP_{}", response.status)
            } else {
                "NO_PLAYABLE_SOURCE".to_string()
            },
        ));
    }
    let status = payload
        .get("base_resp")
        .and_then(|v| v.get("StatusCode"))
        .or_else(|| payload.get("code"))
        .map(|v| str_of(Some(v)).parse::<i64>().unwrap_or(-1))
        .unwrap_or(0);
    if status != 0 {
        let upstream = payload
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        return Err((
            "官网公开兜底接口未返回有效片源".into(),
            if upstream == "public_fallback_unavailable" {
                "PUBLIC_ACCESS_LIMITED".into()
            } else {
                "NO_PLAYABLE_SOURCE".into()
            },
        ));
    }
    Ok(parse_fallback_play_payload(&payload, canonical_vid, now_ms()).unwrap_or(Value::Null))
}

/// Fetch a direct play URL from official web pages and public 360p fallback.
pub fn fetch_play_url_from_web_with<T: HttpTransport>(
    transport: &T,
    vid: &str,
    sid: Option<&str>,
    mut on_failure: impl FnMut(&Value),
) -> Value {
    match fallback_play_with(transport, vid, vid, None) {
        Ok(value) if !value.is_null() => return value,
        Ok(_) => {}
        Err((message, code)) => {
            if code == "PUBLIC_ACCESS_LIMITED" {
                on_failure(&json!({"code": code, "message": message}));
                return Value::Null;
            }
        }
    }
    let mut candidates = Vec::new();
    if let Some(sid) = sid.filter(|s| !s.is_empty()) {
        candidates.push(format!(
            "{SITE_ORIGIN}/player/{}/{}",
            encode_uri_component(sid),
            encode_uri_component(vid)
        ));
    }
    candidates.push(format!(
        "{SITE_ORIGIN}/player/_/{}",
        encode_uri_component(vid)
    ));
    let mut last_err: Option<(String, String)> = None;
    for url in candidates {
        match fetch_site_html_with(transport, &url, 4000, false) {
            Ok(html) => match parse_web_player_html(&html, vid, sid) {
                Ok(value) => return value,
                Err((message, code)) => last_err = Some((message, code)),
            },
            Err(message) => last_err = Some((message, "NO_PLAYABLE_SOURCE".into())),
        }
    }
    if let Some((message, code)) = last_err {
        on_failure(&json!({"code": code, "message": message}));
    }
    Value::Null
}

pub fn fetch_play_url_from_web(vid: &str, sid: Option<&str>) -> Value {
    let guarded = GuardedTransport {
        trusted_official_dns: false,
        proxy: ProxyMode::System,
    };
    fetch_play_url_from_web_with(&guarded, vid, sid, |_| {})
}

fn encode_uri_component(value: &str) -> String {
    let mut out = String::new();
    for b in value.as_bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(*b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn web_list_race<T: HttpTransport>(
    transport: &T,
    series_id: &str,
    timeout_ms: u64,
    deadline_ms: Option<i64>,
) -> Result<Value, String> {
    let mut budget = timeout_ms;
    if let Some(deadline) = deadline_ms {
        let remaining = deadline - now_ms();
        if remaining <= 0 {
            return Err("加载超时或连接中断".into());
        }
        budget = budget.min(remaining as u64).max(1);
    }
    let routes = [
        format!("{SITE_ORIGIN}/player/{}", encode_uri_component(series_id)),
        format!(
            "{SITE_ORIGIN}/detail?series_id={}",
            encode_uri_component(series_id)
        ),
    ];
    let (tx, rx) = std::sync::mpsc::channel::<Result<Value, String>>();
    std::thread::scope(|scope| {
        for url in &routes {
            let tx = tx.clone();
            scope.spawn(move || {
                let result = fetch_site_html_with(transport, url, budget, true)
                    .and_then(|html| parse_episode_list_html(&html, series_id));
                let _ = tx.send(result);
            });
        }
        drop(tx);
        let mut errors = Vec::new();
        for _ in 0..2 {
            match rx.recv() {
                Ok(Ok(value)) => return Ok(value),
                Ok(Err(error)) => errors.push(error),
                Err(_) => break,
            }
        }
        Err(errors
            .into_iter()
            .next()
            .unwrap_or_else(|| "加载失败".into()))
    })
}

/// Fetch episode list from official web page routes, racing `/player` and
/// `/detail` with a short 1.5s first attempt and a 3.5s hedge retry.
pub fn fetch_episode_list_from_web_with_deadline<T: HttpTransport>(
    transport: &T,
    series_id: &str,
    deadline_ms: Option<i64>,
) -> Result<Value, String> {
    if !is_plain_series_id(series_id) {
        return Err("官网剧集编号无效".into());
    }
    let first = web_list_race(transport, series_id, 1500, deadline_ms);
    if first.is_ok() {
        return first;
    }
    let second = web_list_race(transport, series_id, 3500, deadline_ms);
    match second {
        Ok(value) => Ok(value),
        Err(second_error) => Err(format!(
            "{}；重试失败：{}",
            first.err().unwrap_or_else(|| "加载失败".into()),
            second_error
        )),
    }
}

pub fn fetch_episode_list_from_web_with<T: HttpTransport>(
    transport: &T,
    series_id: &str,
) -> Result<Value, String> {
    fetch_episode_list_from_web_with_deadline(transport, series_id, None)
}

pub fn fetch_episode_list_from_web(series_id: &str) -> Result<Value, String> {
    let guarded = GuardedTransport {
        trusted_official_dns: true,
        proxy: ProxyMode::System,
    };
    fetch_episode_list_from_web_with(&guarded, series_id)
}

/// Public fallback preload API used when web/App routes fail.
pub fn parse_multi_video_preload(payload: &Value, series_id: &str) -> Result<Value, String> {
    if payload.get("code").and_then(|v| v.as_i64()) != Some(0) {
        return Err(format!(
            "detail API 失败: {}",
            payload.to_string().chars().take(200).collect::<String>()
        ));
    }
    let data = payload.get("data").and_then(Value::as_object);
    let sid = series_id;
    let entry = match data.and_then(|d| d.get(sid)) {
        Some(entry) if data.unwrap().contains_key(sid) => entry,
        _ => return Err("备用接口返回的剧集与请求不一致".into()),
    };
    let vd = entry
        .get("video_data")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let vd_sid = str_of(vd.get("series_id"));
    if !vd_sid.is_empty() && vd_sid != sid {
        return Err("备用接口返回的剧集与请求不一致".into());
    }
    let video_list = vd
        .get("video_list")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if video_list.iter().any(|item| {
        let item_sid = str_of(item.get("series_id"));
        !item_sid.is_empty() && item_sid != sid
    }) {
        return Err("备用接口返回了其他剧集的分集".into());
    }
    let mut seen_vid = std::collections::HashSet::new();
    let mut seen_idx = std::collections::HashSet::new();
    let mut eps = Vec::new();
    for (index, item) in video_list.iter().enumerate() {
        let vid = str_of(item.get("vid"));
        if !is_plain_series_id(&vid) {
            return Err("备用接口分集编号无效".into());
        }
        let parsed_index = item
            .get("vid_index")
            .and_then(|v| match v {
                Value::Number(n) => n.as_i64(),
                Value::String(s) => s.parse().ok(),
                _ => None,
            })
            .filter(|v| *v > 0)
            .unwrap_or((index + 1) as i64);
        if !seen_vid.insert(vid.clone()) || !seen_idx.insert(parsed_index) {
            return Err("备用接口分集编号重复".into());
        }
        let item_sid = str_of(item.get("series_id"));
        eps.push(json!({
            "vid": vid,
            "vid_index": parsed_index,
            "title": str_of(item.get("title")),
            "series_id": if item_sid.is_empty() { sid.to_string() } else { item_sid },
            "series_title": str_of(vd.get("series_title")),
            "cover": normalize_cover_url(vd.get("series_cover").or_else(|| vd.get("cover_url")).or_else(|| item.get("cover_url")).and_then(Value::as_str).unwrap_or("")),
        }));
    }
    if eps.is_empty() {
        return Err("备用接口分集列表为空".into());
    }
    eps.sort_by_key(|e| e["vid_index"].as_i64().unwrap_or(0));
    let cover = normalize_cover_url(
        vd.get("series_cover")
            .or_else(|| vd.get("cover_url"))
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let title = {
        let raw = str_of(vd.get("series_title"));
        if raw.is_empty() {
            "未命名短剧".into()
        } else {
            raw
        }
    };
    Ok(json!({
        "series_id": sid,
        "series_title": title,
        "cover": if cover.is_empty() { eps.first().and_then(|e| e["cover"].as_str()).unwrap_or("").to_string() } else { cover },
        "total": eps.len(),
        "episodes": eps,
    }))
}

// ===================== Search =====================

#[derive(Clone, Debug)]
pub struct SearchError {
    pub message: String,
    pub kind: &'static str,
    pub fallback: bool,
    pub no_retry: bool,
    pub code: Option<String>,
}

impl SearchError {
    fn new(message: &str, kind: &'static str, fallback: bool) -> Self {
        Self {
            message: message.to_string(),
            kind,
            fallback,
            no_retry: false,
            code: None,
        }
    }

    fn with_no_retry(mut self) -> Self {
        self.no_retry = true;
        self
    }
}

fn clean_search_text(value: &str) -> String {
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
        .trim()
        .to_string()
}

fn clean_search_url(value: &str) -> String {
    let re1 = Regex::new(r"(?i)\\u002F").unwrap();
    let re2 = Regex::new(r"(?i)\\u0026").unwrap();
    let step1 = re1
        .replace_all(value, "/")
        .replace("\\/", "/")
        .replace("&amp;", "&");
    re2.replace_all(&step1, "&").to_string()
}

fn episode_count_of(video: &Value) -> i64 {
    let count = video.get("episode_cnt").and_then(|v| match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    });
    if let Some(n) = count {
        if n.is_finite() && n.fract() == 0.0 && n > 0.0 {
            return n as i64;
        }
    }
    let right = str_of(video.get("episode_right_text"));
    Regex::new(r"(\d+)\s*集")
        .unwrap()
        .captures(&right)
        .and_then(|c| c[1].parse::<i64>().ok())
        .unwrap_or(0)
}

fn parse_rating(sources: &[&Value]) -> Option<f64> {
    for src in sources {
        if !src.is_object() {
            continue;
        }
        for key in [
            "rating",
            "score",
            "series_score",
            "book_score",
            "score_text",
        ] {
            let raw = src.get(key);
            if raw.is_none()
                || raw == Some(&Value::Null)
                || raw == Some(&Value::String(String::new()))
            {
                continue;
            }
            let text = str_of(raw);
            let text = text.trim();
            if let Some(caps) = Regex::new(r"^(\d+(?:\.\d+)?)\s*分?$")
                .unwrap()
                .captures(text)
            {
                if let Ok(num) = caps[1].parse::<f64>() {
                    if num.is_finite() && num > 0.0 && num <= 10.0 {
                        return Some((num * 10.0).round() / 10.0);
                    }
                }
            }
        }
    }
    None
}

fn format_heat_count(num: f64) -> String {
    if !num.is_finite() || num <= 0.0 {
        return String::new();
    }
    let format_unit = |value: f64| -> String {
        let s = format!("{value:.1}");
        s.strip_suffix(".0").unwrap_or(&s).to_string()
    };
    if num >= 1e8 {
        format!("{}亿热度", format_unit(num / 1e8))
    } else if num >= 1e4 {
        format!("{}万热度", format_unit(num / 1e4))
    } else {
        format!("{}热度", num.round() as i64)
    }
}

fn normalize_heat(value: Option<&Value>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    if value.is_null() {
        return String::new();
    }
    if let Some(n) = value.as_f64() {
        return format_heat_count(n);
    }
    let text = clean_search_text(&str_of(Some(value)));
    if text.is_empty() {
        return String::new();
    }
    if Regex::new(r"^\d+(?:\.\d+)?$").unwrap().is_match(&text) {
        if let Ok(n) = text.parse::<f64>() {
            return format_heat_count(n);
        }
        return String::new();
    }
    if Regex::new(r"^[\d.,]+\s*[万亿]$").unwrap().is_match(&text) {
        return format!("{}热度", text.split_whitespace().collect::<String>());
    }
    if Regex::new(r"[\d.,]+\s*[万亿]?\s*(?:热度|在看|播放|人看|赞|收藏)")
        .unwrap()
        .is_match(&text)
    {
        return text.chars().take(32).collect();
    }
    String::new()
}

fn heat_of(sources: &[&Value]) -> String {
    for src in sources {
        if !src.is_object() {
            continue;
        }
        for key in [
            "heat_text",
            "heatText",
            "hot_text",
            "hotText",
            "heat",
            "popularity_text",
            "read_count_text",
            "play_count_text",
        ] {
            let formatted = normalize_heat(src.get(key));
            if !formatted.is_empty() {
                return formatted;
            }
        }
        for key in [
            "hot_score",
            "popularity",
            "heat_value",
            "heat_num",
            "play_count",
            "watch_count",
            "read_count",
        ] {
            let formatted = normalize_heat(src.get(key));
            if !formatted.is_empty() {
                return formatted;
            }
        }
        if let Some(list) = src.get("sub_title_list").and_then(Value::as_array) {
            for entry in list {
                let candidate = if entry.is_string() {
                    Some(entry.clone())
                } else {
                    entry.get("content").or_else(|| entry.get("text")).cloned()
                };
                let formatted = normalize_heat(candidate.as_ref());
                if !formatted.is_empty() {
                    return formatted;
                }
            }
        }
    }
    String::new()
}

fn tags_of(video: &Value) -> Vec<String> {
    let list = video
        .get("tags")
        .and_then(Value::as_array)
        .or_else(|| video.get("category_list").and_then(Value::as_array));
    let mut tags = Vec::new();
    if let Some(list) = list {
        for item in list {
            let label = if item.is_string() {
                item.as_str().unwrap_or("").to_string()
            } else {
                ["name", "tag_name", "title"]
                    .iter()
                    .find_map(|k| item.get(*k).and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string()
            };
            let text = label.trim().to_string();
            if !text.is_empty() && !tags.contains(&text) {
                tags.push(text);
            }
            if tags.len() >= 4 {
                break;
            }
        }
    }
    tags
}

pub fn parse_search_response(payload: Option<&Value>) -> Result<Value, SearchError> {
    match payload {
        None | Some(Value::Null) => {
            return Err(SearchError::new("搜索响应为空", "upstream", false))
        }
        Some(Value::String(s)) => {
            if s.is_empty() {
                return Err(SearchError::new("搜索响应为空", "upstream", false));
            }
            return Err(SearchError::new("搜索返回了网页内容", "upstream", false));
        }
        Some(_) => {}
    }
    let payload = payload.unwrap();
    if !payload.is_object() {
        return Err(SearchError::new("搜索返回异常数据", "format", true));
    }
    if let Some(code) = payload.get("code").and_then(Value::as_str) {
        let message = payload
            .get("message")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(code);
        return Err(SearchError::new(
            &format!("搜索服务暂不可用（{message}）"),
            "upstream",
            false,
        ));
    }
    let Some(search_list) = payload.get("searchList").and_then(Value::as_array) else {
        return Err(SearchError::new("搜索返回异常数据", "format", true));
    };
    let mut results = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in search_list {
        let video_data = item
            .get("video_data")
            .filter(|v| v.as_object().map(|m| !m.is_empty()).unwrap_or(false));
        let video = video_data.unwrap_or(item);
        let series_id = {
            let a = trimmed(video.get("series_id"));
            let value = if !a.is_empty() {
                a
            } else {
                trimmed(item.get("series_id"))
            };
            if !value.is_empty() {
                value
            } else {
                trimmed(item.get("keyword"))
            }
        };
        let title = clean_search_text(
            &[
                trimmed(video.get("series_name")),
                trimmed(video.get("series_title")),
                trimmed(item.get("name")),
                trimmed(video.get("title")),
            ]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default(),
        );
        let id_ok = series_id.len() >= 6 && series_id.bytes().all(|b| b.is_ascii_digit());
        if !id_ok || title.is_empty() || !seen.insert(series_id.clone()) {
            continue;
        }
        let rating = parse_rating(&[video, item]);
        let heat = heat_of(&[video, item]);
        let cover_raw = video
            .get("series_cover")
            .or_else(|| video.get("cover"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut result = json!({
            "series_id": series_id,
            "series_title": title,
            "cover": normalize_cover_url(&clean_search_url(cover_raw)),
            "episode_count": episode_count_of(video),
            "tags": tags_of(video),
            "description": clean_search_text(video.get("series_intro").and_then(Value::as_str).unwrap_or("")),
            "url": format!("{SITE_ORIGIN}/detail?series_id={series_id}"),
        });
        if let Some(rating) = rating {
            result["rating"] = json!(rating);
        }
        if !heat.is_empty() {
            result["heat"] = json!(heat);
        }
        results.push(result);
    }
    if results.is_empty() && !search_list.is_empty() {
        return Err(SearchError::new("搜索返回的条目无法识别", "format", true));
    }
    let total = payload
        .get("totalCount")
        .and_then(|v| str_of(Some(v)).parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v as i64)
        .unwrap_or(results.len() as i64);
    let total_pages = payload
        .get("totalPages")
        .and_then(|v| str_of(Some(v)).parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v as i64)
        .unwrap_or(0);
    let page = payload
        .get("pageNum")
        .and_then(|v| str_of(Some(v)).parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 1.0)
        .map(|v| v as i64)
        .unwrap_or(1);
    Ok(json!({
        "results": results,
        "total": total,
        "totalPages": total_pages,
        "page": page,
        "hasMore": payload.get("hasMore") == Some(&Value::Bool(true)),
    }))
}

fn classify_search_request_error(error: &str, status: Option<u16>) -> SearchError {
    if error.contains("超时")
        || error.to_ascii_lowercase().contains("timeout")
        || status == Some(408)
    {
        return SearchError::new("搜索超时，请稍后重试", "timeout", false).with_no_retry();
    }
    if status == Some(429) {
        return SearchError::new("搜索请求过于频繁，请稍后重试", "upstream", false);
    }
    if let Some(status) = status.filter(|s| *s >= 500) {
        return SearchError::new(
            &format!("搜索服务暂不可用（HTTP {status}）"),
            "upstream",
            false,
        );
    }
    if let Some(status) = status.filter(|s| *s >= 400) {
        return SearchError::new(&format!("搜索接口已变化（HTTP {status}）"), "format", true);
    }
    SearchError::new(&format!("搜索网络异常：{error}"), "upstream", false).with_no_retry()
}

fn search_request_with<T: HttpTransport>(
    transport: &T,
    keyword: &str,
    page: i64,
    timeout_ms: u64,
) -> Result<Value, SearchError> {
    // 官网 SDK 会在同源搜索请求上补 msToken 与 a_bogus；这里用纯 Rust 移植的
    // 签名器生成等价参数，避免依赖浏览器窗口或 Node 运行时。
    let ms_token = crate::abogus::random_ms_token();
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    serializer.append_pair("aid", "8662");
    serializer.append_pair("query", keyword);
    serializer.append_pair("page", &page.to_string());
    serializer.append_pair("msToken", &ms_token);
    let query_without_signature = serializer.finish();
    let env = crate::abogus::ABogusEnv::hongguo(WEB_UA);
    let signature = crate::abogus::abogus(&query_without_signature, "", &env);
    const SIGNATURE_SAFE: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    let encoded_signature =
        percent_encoding::utf8_percent_encode(&signature, SIGNATURE_SAFE).to_string();
    let url = format!("{SEARCH_ENDPOINT}?{query_without_signature}&a_bogus={encoded_signature}");
    let request = HttpRequest::get(&url)
        .header("User-Agent", WEB_UA)
        .header("Accept", "application/json, text/plain, */*")
        .header("Accept-Language", "zh-CN,zh;q=0.9")
        .header("Referer", &format!("{SITE_ORIGIN}/"))
        .header("Cookie", &format!("msToken={ms_token}; gfkadpd=8662,48688"))
        .timeout_ms(timeout_ms)
        .max_redirects(5)
        .max_bytes(8 * 1024 * 1024);
    let response = match transport.send(&request) {
        Ok(r) => r,
        Err(e) => return Err(classify_search_request_error(&e, None)),
    };
    if !(200..300).contains(&response.status) {
        return Err(classify_search_request_error(
            &format!("HTTP {}", response.status),
            Some(response.status),
        ));
    }
    let text = response.text();
    let data: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => return Err(classify_search_request_error("响应不是合法 JSON", None)),
    };
    if let Some(code) = data.get("code").and_then(Value::as_str) {
        let message = data
            .get("message")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(code);
        return Err(SearchError::new(
            &format!("搜索服务暂不可用（{message}）"),
            "upstream",
            false,
        ));
    }
    Ok(data)
}

#[derive(Clone)]
struct CacheEntry {
    value: Value,
    expires: i64,
}

fn search_cache() -> &'static Mutex<HashMap<String, CacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn clear_search_cache() {
    search_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clear();
}

fn nfkc_trim(value: &str) -> String {
    // Rust std lacks Unicode NFKC; normalize full-width ASCII forms used by Chinese input.
    let mut out = String::new();
    for ch in value.chars() {
        let code = ch as u32;
        if (0xFF01..=0xFF5E).contains(&code) {
            out.push(char::from_u32(code - 0xFEE0).unwrap_or(ch));
        } else if code == 0x3000 {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

pub fn search_hongguo_with<T: HttpTransport>(
    transport: &T,
    keyword: &str,
    page: i64,
    timeout_ms: u64,
    retries: usize,
    use_cache: bool,
) -> Result<Value, SearchError> {
    let kw = nfkc_trim(keyword);
    if kw.is_empty() || kw.chars().count() > 200 {
        return Err(SearchError::new(
            "请输入 1 至 200 字的搜索词",
            "input",
            false,
        ));
    }
    let page = page.clamp(1, 50);
    let key = format!("{kw}\0{page}");
    if use_cache {
        let guard = search_cache().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = guard.get(&key) {
            if entry.expires > now_ms() {
                return Ok(entry.value.clone());
            }
        }
    }
    let timeout_ms = timeout_ms.max(1000);
    let retries = retries.min(3);
    let mut last_error: Option<SearchError> = None;
    for attempt in 0..=retries {
        match search_request_with(transport, &kw, page, timeout_ms)
            .and_then(|payload| parse_search_response(Some(&payload)))
        {
            Ok(mut parsed) => {
                parsed["keyword"] = json!(kw);
                if use_cache {
                    let mut guard = search_cache().lock().unwrap_or_else(|p| p.into_inner());
                    guard.insert(
                        key,
                        CacheEntry {
                            value: parsed.clone(),
                            expires: now_ms() + 60_000,
                        },
                    );
                    if guard.len() > 30 {
                        if let Some(first) = guard.keys().next().cloned() {
                            guard.remove(&first);
                        }
                    }
                }
                return Ok(parsed);
            }
            Err(error) => {
                let stop = error.fallback || error.no_retry;
                last_error = Some(error);
                if stop || attempt == retries {
                    break;
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| SearchError::new("搜索失败", "upstream", false)))
}

pub fn search_hongguo(keyword: &str, page: i64) -> Result<Value, SearchError> {
    search_hongguo_with(&SystemTransport, keyword, page, 10_000, 1, true)
}

// ===================== Catalog / API =====================

fn catalog_cache() -> &'static Mutex<HashMap<String, CacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn clear_catalog_cache() {
    catalog_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clear();
}

/// Clear all restricted-response caches (mirrors `hongguo.js` `clearResponseCache`).
/// Used when rotating the anonymous device fingerprint to drop cached API responses.
pub fn clear_response_cache() {
    clear_search_cache();
    clear_catalog_cache();
}

fn valid_genre(genre: &str) -> bool {
    !genre.is_empty() && Regex::new(r"^[a-z0-9-]+$").unwrap().is_match(genre)
}

pub fn catalog_url(category: &str, genre: &str, page: i64) -> Result<(String, bool), String> {
    let categories = ["real-drama", "comic-drama", "ai-drama", "comic"];
    let rankings = [
        "hot-drama",
        "hot-real-drama",
        "hot-comic-drama",
        "hot-ai-drama",
    ];
    let ranking = rankings.contains(&category);
    if (!categories.contains(&category) && !ranking)
        || (!genre.is_empty() && (!valid_genre(genre) || ranking))
    {
        return Err("无效的目录分类或题材".into());
    }
    let pg = page.max(1);
    let url = format!(
        "{SITE_ORIGIN}/{}/{category}{}{}",
        if ranking { "rank" } else { "category" },
        if genre.is_empty() {
            String::new()
        } else {
            format!("/{genre}")
        },
        if pg > 1 {
            format!("?page={pg}")
        } else {
            String::new()
        }
    );
    Ok((url, ranking))
}

pub fn browse_catalog_with<T: HttpTransport>(
    transport: &T,
    category: &str,
    genre: &str,
    page: i64,
    force_refresh: bool,
    allow_trusted_dns: bool,
) -> Value {
    let (url, ranking) = match catalog_url(category, genre, page) {
        Ok(v) => v,
        Err(error) => return json!({"success": false, "error": error}),
    };
    let pg = page.max(1);
    if !force_refresh {
        let guard = catalog_cache().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = guard.get(&url) {
            if entry.expires > now_ms() {
                return entry.value.clone();
            }
        }
    }
    let response = (|| -> Result<Value, String> {
        let request = HttpRequest::get(&url)
            .header("Cache-Control", "no-cache")
            .header("User-Agent", WEB_UA)
            .timeout_ms(10_000)
            .max_redirects(0)
            .max_bytes(8 * 1024 * 1024);
        let guarded = GuardedTransport {
            trusted_official_dns: allow_trusted_dns,
            proxy: ProxyMode::System,
        };
        let response = match transport.send(&request) {
            Ok(response) => response,
            Err(_) => {
                // Injection path: when a mock transport isn't used for guarded traffic,
                // fall back to no custom trust decision only if transport is the system one.
                return Err("目录加载超时，请重试".to_string());
            }
        };
        if !(200..300).contains(&response.status) {
            return Err(format!("目录请求失败（HTTP {}）", response.status));
        }
        let _ = guarded;
        let html = response.text();
        if ranking {
            parse_ranking(&html, category, pg, &url)
        } else {
            parse_catalog(&html, category, pg, &url)
        }
    })();
    match response {
        Ok(value) => {
            let mut guard = catalog_cache().lock().unwrap_or_else(|p| p.into_inner());
            guard.insert(
                url,
                CacheEntry {
                    value: value.clone(),
                    expires: now_ms() + 120_000,
                },
            );
            if guard.len() > 32 {
                if let Some(first) = guard.keys().next().cloned() {
                    guard.remove(&first);
                }
            }
            value
        }
        Err(error) => json!({"success": false, "error": error, "sourceUrl": url}),
    }
}

pub fn browse_catalog(category: &str, genre: &str, page: i64, force_refresh: bool) -> Value {
    browse_catalog_with(
        &SystemTransport,
        category,
        genre,
        page,
        force_refresh,
        false,
    )
}

/// POST helper for the legacy App API used by backup episode lists.
pub fn api_post_with<T: HttpTransport>(
    transport: &T,
    api_path: &str,
    body: &Value,
    timeout_ms: u64,
    deadline_ms: Option<i64>,
) -> Result<Value, String> {
    let remaining = deadline_ms
        .map(|d| d - now_ms())
        .unwrap_or(timeout_ms as i64);
    if remaining <= 0 {
        return Err("请求超时".into());
    }
    let timeout = timeout_ms.min(remaining.max(1) as u64);
    let host = API_HOSTS[0];
    let mut url =
        Url::parse(&format!("https://{host}{api_path}")).map_err(|_| "请求失败".to_string())?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("ac", "wifi");
        pairs.append_pair("channel", "oppo_8662_64");
        pairs.append_pair("aid", "8662");
        pairs.append_pair("app_name", "novelread");
        pairs.append_pair("version_code", "71532");
        pairs.append_pair("version_name", "7.1.5.32");
        pairs.append_pair("device_platform", "android");
        pairs.append_pair("os", "android");
        pairs.append_pair("ssmix", "a");
        pairs.append_pair("device_type", "SM-N9860");
        pairs.append_pair("device_brand", "Samsung");
        pairs.append_pair("language", "zh");
        pairs.append_pair("os_api", "28");
        pairs.append_pair("os_version", "9");
        pairs.append_pair("manifest_version_code", "71532");
        pairs.append_pair("resolution", "900*1600");
        pairs.append_pair("dpi", "320");
        pairs.append_pair("update_version_code", "71532");
        pairs.append_pair("host_abi", "arm64-v8a");
        pairs.append_pair("dragon_device_type", "pad");
        pairs.append_pair("pv_player", "71532");
        pairs.append_pair("compliance_status", "0");
        pairs.append_pair("need_personal_recommend", "1");
        pairs.append_pair("player_so_load", "1");
        pairs.append_pair("is_android_pad_screen", "0");
        pairs.append_pair("rom_version", "PQ3A.190705.10241111+release-keys");
        pairs.append_pair("_rticket", &now_ms().to_string());
    }
    let request = HttpRequest {
        method: "POST".to_string(),
        url: url.to_string(),
        headers: Default::default(),
        body: Some(serde_json::to_vec(body).unwrap_or_default()),
        timeout_ms: timeout,
        max_redirects: 0,
        max_bytes: 8 * 1024 * 1024,
    }
    .header("User-Agent", API_UA)
    .header("Host", host)
    .header(
        "Accept",
        "application/json; charset=utf-8,application/x-protobuf",
    )
    .header("Content-Type", "application/json; charset=utf-8");
    let response = transport.send(&request).map_err(|e| {
        if e.contains("超时") || e.to_ascii_lowercase().contains("timeout") {
            "请求超时".to_string()
        } else {
            e
        }
    })?;
    if response.status != 200 {
        return Err(format!("HTTP {}", response.status));
    }
    if response.body.is_empty() {
        return Err("接口返回空响应（HTTP 200，0 字节）".into());
    }
    let text = response.text();
    serde_json::from_str(&text).map_err(|_| {
        format!(
            "响应不是合法 JSON（HTTP 200，{} 字节）: {}",
            response.body.len(),
            text.chars().take(100).collect::<String>()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::HttpTransport;
    use hg_net::http::{HttpRequest, HttpResponse};

    // Global search/catalog caches are shared across tests; serialize tests that clear them.
    static CACHE_TEST_LOCK: Mutex<()> = Mutex::new(());

    struct Mock {
        status: u16,
        body: String,
        urls: Mutex<Vec<String>>,
    }
    impl Mock {
        fn new(status: u16, body: impl Into<String>) -> Self {
            Self {
                status,
                body: body.into(),
                urls: Mutex::new(Vec::new()),
            }
        }
    }
    impl HttpTransport for Mock {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
            self.urls.lock().unwrap().push(request.url.clone());
            Ok(HttpResponse {
                status: self.status,
                headers: Default::default(),
                body: self.body.clone().into_bytes(),
                final_url: request.url.clone(),
            })
        }
    }

    #[test]
    fn parses_web_episode_list_and_rejects_mismatched_identity() {
        let html = format!(
            "<script>window._ROUTER_DATA={}</script>",
            json!({"loaderData": {"player_(series_id)/page": {
                "isSuccess": true,
                "seriesDetail": {"series_id": "7412345678901234567", "series_name": "好剧", "series_cover": "https://p3-novel.byteimg.com/a.heic",
                    "vid_list": ["7412345678901234567", "v100_abcdefgh"], "accessible_episode_cnt": 1, "episode_cnt": 2}
            }}})
        );
        let parsed = parse_episode_list_html(&html, "7412345678901234567").unwrap();
        assert_eq!(parsed["total"], 2);
        assert_eq!(parsed["complete"], true);
        assert_eq!(parsed["episodes"][0]["web_available"], true);
        assert_eq!(parsed["episodes"][1]["web_available"], false);
        assert!(parse_episode_list_html(&html, "999")
            .unwrap_err()
            .contains("不一致"));
        let bad = format!(
            "<script>window._ROUTER_DATA={}</script>",
            json!({"loaderData": {"player_(series_id)/page": {"seriesDetail": {"series_id": "7412345678901234567", "vid_list": ["1", "1"]}}}})
        );
        assert!(parse_episode_list_html(&bad, "7412345678901234567")
            .unwrap_err()
            .contains("异常"));
    }

    #[test]
    fn parses_player_html_binding_and_fallback_360p_contract() {
        let sid = "7412345678901234567";
        let vid = "7412345678901234567";
        let router = json!({"loaderData": {"player_(series_id)/(vid)/page": {
            "isSuccess": true, "series_id": sid, "vid": vid,
            "seriesDetail": {"series_id": sid},
            "publicVideoSeo": {"available": true, "itemId": vid, "seriesId": sid}
        }}});
        let ld = json!({"@type": "VideoObject", "url": format!("https://hongguoduanju.com/player/{sid}/{vid}"),
            "contentUrl": "https://v3-dy-o.zjcdn.com/video/public/7412345678901234567/a.mp4"});
        let html = format!("<script>window._ROUTER_DATA={router}</script><script type=\"application/ld+json\">{ld}</script>");
        let parsed = parse_web_player_html(&html, vid, Some(sid)).unwrap();
        assert_eq!(
            parsed["url"],
            "https://v3-dy-o.zjcdn.com/video/public/7412345678901234567/a.mp4"
        );
        assert_eq!(parsed["format"], "mp4");
        let rec = json!({"@type": "VideoObject", "url": "https://hongguoduanju.com/player/other", "contentUrl": "https://v3-dy-o.zjcdn.com/video/other.mp4"});
        let wrong = format!("<script>window._ROUTER_DATA={router}</script><script type=\"application/ld+json\">{rec}</script>");
        assert!(parse_web_player_html(&wrong, vid, Some(sid)).is_err());

        let payload = json!({"base_resp": {"StatusCode": 0}, "main_url": "https://v3.qznovelvod.com/a.mp4", "url_expire": 2000000000});
        let fallback = parse_fallback_play_payload(&payload, vid, 1_700_000_000_000).unwrap();
        assert_eq!(fallback["quality"], "360p");
        assert_eq!(fallback["fallback"], true);
        let expired = json!({"base_resp": {"StatusCode": 0}, "main_url": "https://v3.qznovelvod.com/a.mp4", "url_expire": 100});
        assert!(parse_fallback_play_payload(&expired, vid, 1_700_000_000_000).is_none());
        let private =
            json!({"base_resp": {"StatusCode": 0}, "main_url": "https://127.0.0.1/a.mp4"});
        assert!(parse_fallback_play_payload(&private, vid, 0).is_none());
    }

    #[test]
    fn parses_hongguo_search_response_fields_identically() {
        let payload = json!({
            "searchList": [
                {"video_data": {"series_id": 7412345678901234567u64, "series_name": " 好&剧 ", "series_cover": "https://p3-novel.byteimg.com/a.heic",
                    "episode_cnt": 80, "rating": "8.5分", "heat_text": "12.3万", "tags": ["都市", {"name": "爱情"}]}},
                {"keyword": "7412345678901234567", "name": "重复"}
            ],
            "totalCount": 1, "totalPages": 3, "pageNum": 1, "hasMore": true
        });
        let parsed = parse_search_response(Some(&payload)).unwrap();
        assert_eq!(parsed["results"].as_array().unwrap().len(), 1);
        assert_eq!(parsed["results"][0]["series_title"], "好&剧");
        assert_eq!(parsed["results"][0]["rating"], 8.5);
        assert_eq!(parsed["results"][0]["heat"], "12.3万热度");
        assert_eq!(parsed["results"][0]["episode_count"], 80);
        assert_eq!(parsed["hasMore"], true);
        assert!(parse_search_response(Some(&Value::String("html".into())))
            .unwrap_err()
            .message
            .contains("网页"));
        assert!(
            parse_search_response(Some(&json!({"searchList": [{"x": 1}]})))
                .unwrap_err()
                .fallback
        );
    }

    #[test]
    fn search_retries_and_browse_cache_and_share_fallback() {
        let _guard = CACHE_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        clear_search_cache();
        clear_catalog_cache();
        let mock = Mock::new(
            200,
            json!({"searchList": [{"series_id": "7412345678901234567", "series_name": "好剧"}]})
                .to_string(),
        );
        let first = search_hongguo_with(&mock, "好剧", 1, 2000, 1, true).unwrap();
        assert_eq!(first["keyword"], "好剧");
        let second = search_hongguo_with(&mock, "好剧", 1, 2000, 1, true).unwrap();
        assert_eq!(first["results"], second["results"]);
        {
            let urls = mock.urls.lock().unwrap();
            assert_eq!(urls.len(), 1);
            let url = &urls[0];
            assert!(
                url.contains("aid=8662&query=%E5%A5%BD%E5%89%A7&page=1&msToken="),
                "{url}"
            );
            assert!(url.contains("&a_bogus="), "{url}");
            let token = url
                .split("msToken=")
                .nth(1)
                .and_then(|s| s.split('&').next())
                .unwrap_or("");
            assert_eq!(token.len(), 176);
        }
        let bad = search_hongguo_with(&Mock::new(429, ""), "x", 1, 2000, 1, false).unwrap_err();
        assert_eq!(bad.message, "搜索请求过于频繁，请稍后重试");

        let html = format!(
            "window._ROUTER_DATA={}",
            json!({"loaderData": {"x": {
                "categoryRoute": {"contentType": "real-drama"}, "recommendList": [{"series_id": "7412345678901234567", "series_name": "好剧", "series_cover": ""}],
                "pagination": {"pageNum": 1, "total": 1, "totalPages": 1}, "seo": {"title": "目录"}
            }}})
        );
        let catalog_mock = Mock::new(200, html);
        let catalog = browse_catalog_with(&catalog_mock, "real-drama", "", 1, true, false);
        assert_eq!(catalog["success"], true);
        let _ = browse_catalog_with(&catalog_mock, "real-drama", "", 1, false, false);
        assert_eq!(catalog_mock.urls.lock().unwrap().len(), 1);
        assert_eq!(
            browse_catalog_with(&catalog_mock, "bad", "", 1, true, false)["success"],
            false
        );
        assert!(catalog_url("hot-drama", "x", 1).is_err());
        assert!(catalog_url("hot-drama", "", 6)
            .unwrap()
            .0
            .contains("/rank/hot-drama?page=6"));
    }

    #[test]
    fn clear_response_cache_drops_search_and_catalog_cached_responses() {
        let _guard = CACHE_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        clear_response_cache();
        let search_mock = Mock::new(
            200,
            json!({"searchList": [{"series_id": "7412345678901234567", "series_name": "好剧"}]})
                .to_string(),
        );
        search_hongguo_with(&search_mock, "清缓存专属词", 7, 2000, 1, true).unwrap();
        search_hongguo_with(&search_mock, "清缓存专属词", 7, 2000, 1, true).unwrap();
        assert_eq!(search_mock.urls.lock().unwrap().len(), 1);
        clear_response_cache();
        search_hongguo_with(&search_mock, "清缓存专属词", 7, 2000, 1, true).unwrap();
        assert_eq!(search_mock.urls.lock().unwrap().len(), 2);

        let html = format!(
            "window._ROUTER_DATA={}",
            json!({"loaderData": {"x": {
                "categoryRoute": {"contentType": "comic"},
                "recommendList": [{"series_id": "7412345678901234567", "series_name": "好剧", "series_cover": ""}],
                "pagination": {"pageNum": 3, "total": 1, "totalPages": 1},
                "seo": {"title": "目录"}
            }}})
        );
        let catalog_mock = Mock::new(200, html);
        browse_catalog_with(&catalog_mock, "comic", "urban", 3, false, false);
        browse_catalog_with(&catalog_mock, "comic", "urban", 3, false, false);
        assert_eq!(catalog_mock.urls.lock().unwrap().len(), 1);
        clear_response_cache();
        browse_catalog_with(&catalog_mock, "comic", "urban", 3, false, false);
        assert_eq!(catalog_mock.urls.lock().unwrap().len(), 2);
    }

    #[test]
    fn parses_preload_fallback_and_rejects_foreign_series() {
        let payload = json!({"code": 0, "data": {"7412345678901234567": {"video_data": {
            "series_id": "7412345678901234567", "series_title": "好剧", "series_cover": "https://p3-novel.byteimg.com/a.heic",
            "video_list": [{"vid": "7412345678901234567", "vid_index": 1, "title": "第一", "series_id": "7412345678901234567"}]
        }}}});
        let parsed = parse_multi_video_preload(&payload, "7412345678901234567").unwrap();
        assert_eq!(parsed["total"], 1);
        assert_eq!(parsed["episodes"][0]["vid_index"], 1);
        let foreign = json!({"code": 0, "data": {"7412345678901234567": {"video_data": {
            "video_list": [{"vid": "7412345678901234567", "series_id": "999999999999999999"}]}
        }}});
        assert!(parse_multi_video_preload(&foreign, "7412345678901234567")
            .unwrap_err()
            .contains("其他剧集"));
        assert!(
            parse_multi_video_preload(&json!({"code": 1}), "7412345678901234567")
                .unwrap_err()
                .contains("detail API")
        );
    }
    #[test]
    #[ignore = "live network smoke; run manually with --ignored"]
    fn live_signed_search_smoke() {
        clear_search_cache();
        let guarded = GuardedTransport {
            trusted_official_dns: false,
            proxy: ProxyMode::System,
        };
        let result = search_hongguo_with(&guarded, "甜宠", 1, 10_000, 1, false)
            .expect("signed official search should succeed");
        assert!(!result["results"]
            .as_array()
            .map(|a| a.is_empty())
            .unwrap_or(true));
        assert!(
            result["results"][0]["series_id"]
                .as_str()
                .unwrap_or("")
                .len()
                >= 6
        );
        let _ = Url::parse(SEARCH_ENDPOINT);
    }

    struct FailingTransport {
        error: String,
        calls: std::sync::atomic::AtomicUsize,
    }
    impl HttpTransport for FailingTransport {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, String> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(self.error.clone())
        }
    }

    #[test]
    fn search_no_retry_stops_after_timeout_or_network_failure() {
        let timeout = FailingTransport {
            error: "请求超时".into(),
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let error = search_hongguo_with(&timeout, "无重试超时", 1, 2000, 3, false).unwrap_err();
        assert_eq!(error.kind, "timeout");
        assert!(error.no_retry);
        assert_eq!(timeout.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let network = FailingTransport {
            error: "ECONNRESET".into(),
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let error = search_hongguo_with(&network, "无重试网络", 1, 2000, 3, false).unwrap_err();
        assert_eq!(error.kind, "upstream");
        assert!(error.no_retry);
        assert_eq!(network.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
