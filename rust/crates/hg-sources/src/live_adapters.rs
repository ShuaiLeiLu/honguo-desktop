//! Live network adapters for Xifan, Hema, ReelShort and DramaBox built on the
//! pure parsers in `adapters.rs`.

use crate::adapters::*;
use crate::cover::normalize_cover_url;
use crate::transport::{HttpTransport, SystemTransport};
use crate::web_guard::is_public_media_url;
use hg_net::http::HttpRequest;
use regex::Regex;
use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

pub const XIFAN_API: &str = "https://xifan-api-cn.youlishipin.com";
pub const HEMA_ORIGIN: &str = "https://www.kuaikaw.cn";
pub const REELSHORT_ORIGIN: &str = "https://www.reelshort.com";
pub const DRAMABOX_ORIGIN: &str = "https://www.dramabox.com";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn remaining_timeout(deadline: Option<i64>, default_ms: i64) -> Result<u64, ()> {
    let remaining = match deadline {
        Some(value) if value > 0 => value - now_ms(),
        _ => default_ms,
    };
    if remaining <= 0 {
        return Err(());
    }
    Ok(remaining.min(default_ms) as u64)
}

fn plain_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => plain_text_str(text),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn plain_text_str(value: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"<[^>]*>").unwrap());
    re.replace_all(value, "").trim().to_string()
}

fn string_value(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(_) => "[object Object]".to_string(),
    }
}

fn js_number(value: Option<&Value>) -> f64 {
    match value {
        None | Some(Value::Null) => 0.0,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::Bool(true)) => 1.0,
        Some(Value::Bool(false)) => 0.0,
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                0.0
            } else {
                t.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    }
}

fn parse_int_prefix(text: &str) -> i64 {
    let trimmed = text.trim_start();
    let mut out = String::new();
    for (index, ch) in trimmed.chars().enumerate() {
        if index == 0 && (ch == '+' || ch == '-') {
            out.push(ch);
        } else if ch.is_ascii_digit() {
            out.push(ch);
        } else {
            break;
        }
    }
    out.parse().unwrap_or(0)
}

fn parse_page_value(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::String(s)) => parse_int_prefix(s),
        Some(Value::Number(n)) => n.as_f64().map(|v| v.trunc() as i64).unwrap_or(0),
        _ => 0,
    }
}

fn https_url(value: Option<&Value>) -> String {
    let Some(raw) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let Ok(url) = Url::parse(raw) else {
        return String::new();
    };
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || !is_public_media_url(&url.to_string())
    {
        return String::new();
    }
    url.to_string()
}

fn error_is_timeout(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    error.contains("超时")
        || lower.contains("timeout")
        || lower.contains("timed out")
        || lower.contains("etimedout")
        || lower.contains("econnaborted")
        || error.contains("取消")
}

fn status_ok(status: u16) -> bool {
    (200..300).contains(&status)
}

// ===================== Xifan =====================

fn xifan_contents_public(result: &Value) -> Vec<Value> {
    result
        .get("elements")
        .and_then(Value::as_array)
        .map(|elements| {
            elements
                .iter()
                .flat_map(|element| {
                    element
                        .get("contents")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default()
}

fn xifan_request<T: HttpTransport>(
    transport: &T,
    api_path: &str,
    params: &[(String, String)],
    deadline: Option<i64>,
) -> Result<Value, String> {
    let timeout =
        remaining_timeout(deadline, 10000).map_err(|_| "西饭加载超时，请重试".to_string())?;
    let mut url = Url::parse(&format!("{XIFAN_API}{api_path}"))
        .map_err(|_| "西饭来源暂不可用，请稍后重试".to_string())?;
    {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in params {
            pairs.append_pair(key, value);
        }
        pairs.append_pair("version", "2001001");
        pairs.append_pair("androidVersionCode", "28");
    }
    let request = HttpRequest::get(url.as_str())
        .header("User-Agent", "Mozilla/5.0")
        .header("Accept", "application/json")
        .timeout_ms(timeout)
        .max_redirects(0)
        .max_bytes(8 * 1024 * 1024);
    let response = transport.send(&request).map_err(|error| {
        if error_is_timeout(&error) {
            "西饭加载超时，请重试".to_string()
        } else {
            "西饭来源暂不可用，请稍后重试".to_string()
        }
    })?;
    if !status_ok(response.status) {
        return Err("西饭来源暂不可用，请稍后重试".to_string());
    }
    let data = response
        .json()
        .map_err(|_| "西饭来源暂不可用，请稍后重试".to_string())?;
    let ret_ok = data
        .get("ret")
        .map(|v| matches!(v, Value::Number(n) if n.as_f64() == Some(0.0)))
        .unwrap_or(false);
    let result = data.get("result").filter(|v| v.is_object());
    match (ret_ok, result) {
        (true, Some(result)) => Ok(result.clone()),
        _ => Err("西饭来源暂不可用，请稍后重试".to_string()),
    }
}

fn xifan_genres<T: HttpTransport>(
    transport: &T,
    force_refresh: bool,
) -> Result<Vec<Value>, String> {
    static CACHE: OnceLock<Mutex<Option<(Vec<Value>, i64)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if !force_refresh {
        let guard = cache.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((items, expires)) = guard.as_ref() {
            if *expires > now_ms() {
                return Ok(items.clone());
            }
        }
    }
    let result = xifan_request(
        transport,
        "/xifan/drama/portalPage",
        &[("reqType".to_string(), "duanjuCategory".to_string())],
        None,
    )?;
    let mut seen: Vec<String> = Vec::new();
    let mut items = Vec::new();
    for item in xifan_contents_public(&result) {
        let Some(category) = item.get("categoryItemVo") else {
            continue;
        };
        let subcategories = match category.get("subCategories") {
            Some(Value::Array(list)) => list.clone(),
            _ => vec![category.clone()],
        };
        for category in subcategories {
            let id = match category.get("categoryId") {
                Some(Value::Number(n)) => n
                    .as_f64()
                    .filter(|v| v.is_finite() && v.fract() == 0.0 && *v > 0.0),
                _ => None,
            };
            let Some(id) = id else { continue };
            let label = plain_text(category.get("oppoCategory"));
            if label.is_empty() {
                continue;
            }
            let hex: String = label
                .as_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let slug = format!("{}-{hex}", id as i64);
            if seen.contains(&slug) {
                continue;
            }
            seen.push(slug.clone());
            let version = {
                let value = js_number(category.get("version"));
                if value.is_finite() && value != 0.0 {
                    value as i64
                } else {
                    1
                }
            };
            items.push(json!({
                "slug": slug,
                "label": label,
                "categoryId": id as i64,
                "version": version,
            }));
        }
    }
    if items.is_empty() {
        return Err("西饭没有返回可用分类，请重试".to_string());
    }
    let mut guard = cache.lock().unwrap_or_else(|p| p.into_inner());
    *guard = Some((items.clone(), now_ms() + 300000));
    Ok(items)
}

pub fn xifan_browse_list_with<T: HttpTransport>(
    transport: &T,
    genre: &str,
    page: i64,
    force_refresh: bool,
) -> Value {
    let result = (|| -> Result<Value, String> {
        let pg = page.max(1);
        let items = xifan_genres(transport, force_refresh)?;
        let selected = if !genre.is_empty() {
            items
                .iter()
                .find(|item| item["slug"].as_str() == Some(genre))
        } else {
            items
                .iter()
                .find(|item| item["label"].as_str() == Some("都市"))
                .or_else(|| items.first())
        }
        .cloned()
        .ok_or_else(|| "西饭题材无效，请重新选择".to_string())?;
        let result = xifan_request(
            transport,
            "/xifan/drama/portalPage",
            &[
                ("reqType".to_string(), "aggregationPage".to_string()),
                ("offset".to_string(), ((pg - 1) * 30).to_string()),
                ("categoryId".to_string(), selected["categoryId"].to_string()),
                (
                    "categoryNames".to_string(),
                    selected["label"].as_str().unwrap_or("").to_string(),
                ),
                (
                    "categoryVersion".to_string(),
                    selected["version"].to_string(),
                ),
            ],
            None,
        )?;
        Ok(xifan_normalize_list(&result, pg, &items))
    })();
    match result {
        Ok(value) => value,
        Err(error) => json!({"success": false, "error": error}),
    }
}

pub fn xifan_browse_list(genre: &str, page: i64, force_refresh: bool) -> Value {
    xifan_browse_list_with(&SystemTransport, genre, page, force_refresh)
}

pub fn xifan_search_with<T: HttpTransport>(
    transport: &T,
    keyword: &str,
    page: i64,
    deadline: Option<i64>,
) -> Value {
    let result = (|| -> Result<Value, String> {
        let kw = keyword.trim();
        if kw.is_empty() {
            return Err("请输入搜索关键词".to_string());
        }
        let pg = page.max(1);
        let result = xifan_request(
            transport,
            "/xifan/search/getSearchList",
            &[
                ("keyword".to_string(), kw.to_string()),
                ("pageIndex".to_string(), pg.to_string()),
            ],
            deadline,
        )?;
        Ok(xifan_normalize_list(&result, pg, &[]))
    })();
    match result {
        Ok(value) => value,
        Err(error) => json!({"success": false, "error": error}),
    }
}

pub fn xifan_search(keyword: &str, page: i64) -> Value {
    xifan_search_with(&SystemTransport, keyword, page, None)
}

pub fn xifan_detail_with<T: HttpTransport>(
    transport: &T,
    series_id: &str,
) -> Result<Value, String> {
    let parsed = xifan_parse_id(series_id, false)?;
    let source = string_value(parsed.get("source"));
    let duanju_id = string_value(parsed.get("duanjuId"));
    let result = xifan_request(
        transport,
        "/xifan/drama/getDuanjuInfo",
        &[
            ("source".to_string(), source.clone()),
            ("duanjuId".to_string(), duanju_id.clone()),
        ],
        None,
    )?;
    if string_value(result.get("source")) != source
        || string_value(result.get("duanjuId")) != duanju_id
        || !result
            .get("episodeList")
            .map(Value::is_array)
            .unwrap_or(false)
    {
        return Err("西饭返回的剧集与请求不一致".to_string());
    }
    Ok(result)
}

pub fn xifan_fetch_episode_list_with<T: HttpTransport>(
    transport: &T,
    series_id: &str,
) -> Result<Value, String> {
    let result = xifan_detail_with(transport, series_id)?;
    xifan_build_episode_list(series_id, &result)
}

pub fn xifan_fetch_episode_list(series_id: &str) -> Result<Value, String> {
    xifan_fetch_episode_list_with(&SystemTransport, series_id)
}

pub fn xifan_fetch_play_url_single_with<T: HttpTransport>(
    transport: &T,
    vid: &str,
    sid: Option<&str>,
) -> Value {
    let result = (|| -> Result<Value, String> {
        let id = xifan_parse_id(vid, true)?;
        if let Some(sid) = sid.filter(|s| !s.is_empty()) {
            if sid != id["seriesId"].as_str().unwrap_or("") {
                return Err("西饭分集不属于当前剧集".to_string());
            }
        }
        let detail = xifan_detail_with(transport, id["seriesId"].as_str().unwrap_or(""))?;
        Ok(xifan_play_result(
            id["seriesId"].as_str().unwrap_or(""),
            &detail,
            vid,
        ))
    })();
    match result {
        Ok(value) => value,
        Err(error) => {
            json!({"url": null, "spadeA": null, "codec": null, "source": "xifan", "error": error})
        }
    }
}

pub fn xifan_fetch_play_url_single(vid: &str, sid: Option<&str>) -> Value {
    xifan_fetch_play_url_single_with(&SystemTransport, vid, sid)
}

// ===================== Hema =====================

fn hema_request<T: HttpTransport>(
    transport: &T,
    api_path: &str,
    body: Option<&Value>,
    deadline: Option<i64>,
) -> Result<Value, String> {
    let timeout =
        remaining_timeout(deadline, 10000).map_err(|_| "河马加载超时，请重试".to_string())?;
    let url = format!("{HEMA_ORIGIN}{api_path}");
    let mut request = if body.is_some() {
        HttpRequest {
            method: "POST".to_string(),
            url,
            headers: Default::default(),
            body: body.map(|value| serde_json::to_vec(value).unwrap_or_default()),
            timeout_ms: timeout,
            max_redirects: 0,
            max_bytes: 8 * 1024 * 1024,
        }
    } else {
        HttpRequest::get(&url)
            .timeout_ms(timeout)
            .max_redirects(0)
            .max_bytes(8 * 1024 * 1024)
    };
    request
        .headers
        .insert("User-Agent".to_string(), "Mozilla/5.0".to_string());
    request.headers.insert(
        "Accept".to_string(),
        if body.is_some() {
            "application/json"
        } else {
            "text/html"
        }
        .to_string(),
    );
    request
        .headers
        .insert("Content-Type".to_string(), "application/json".to_string());
    request
        .headers
        .insert("pname".to_string(), "www.kuaikaw.cn".to_string());
    request
        .headers
        .insert("Origin".to_string(), HEMA_ORIGIN.to_string());
    request
        .headers
        .insert("Referer".to_string(), format!("{HEMA_ORIGIN}/"));
    let response = transport.send(&request).map_err(|error| {
        if error_is_timeout(&error) {
            "河马加载超时，请重试".to_string()
        } else {
            "河马来源暂不可用，请稍后重试".to_string()
        }
    })?;
    if !status_ok(response.status) {
        return Err("河马来源暂不可用，请稍后重试".to_string());
    }
    if body.is_some() {
        response
            .json()
            .map_err(|_| "河马来源暂不可用，请稍后重试".to_string())
    } else {
        Ok(Value::String(response.text()))
    }
}

fn next_data_script(html: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    static ID_RE: OnceLock<Regex> = OnceLock::new();
    let re =
        RE.get_or_init(|| Regex::new(r#"(?is)<script\b([^>]*)>([\s\S]*?)</script\s*>"#).unwrap());
    let id_re =
        ID_RE.get_or_init(|| Regex::new(r#"(?i)\bid\s*=\s*["']__NEXT_DATA__["']"#).unwrap());
    for caps in re.captures_iter(html) {
        if id_re.is_match(&caps[1]) {
            return Some(caps[2].to_string());
        }
    }
    None
}

fn parse_next_props(html: &str, error_message: &str) -> Result<Value, String> {
    let Some(body) = next_data_script(html) else {
        return Err(error_message.to_string());
    };
    let parsed: Value = serde_json::from_str(&body).map_err(|_| error_message.to_string())?;
    let props = parsed
        .get("props")
        .and_then(|p| p.get("pageProps"))
        .filter(|v| v.is_object())
        .cloned()
        .ok_or_else(|| error_message.to_string())?;
    Ok(props)
}

struct HemaGenresCache {
    items: Vec<Value>,
    expires: i64,
}

fn hema_genre_cache() -> &'static Mutex<Option<HemaGenresCache>> {
    static CACHE: OnceLock<Mutex<Option<HemaGenresCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn hema_ensure_genres<T: HttpTransport>(
    transport: &T,
    force_refresh: bool,
) -> Result<(Vec<Value>, Option<Value>), String> {
    if !force_refresh {
        let guard = hema_genre_cache().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(cache) = guard.as_ref() {
            if cache.expires > now_ms() {
                return Ok((cache.items.clone(), None));
            }
        }
    }
    let html_value = hema_request(transport, "/browse", None, None)?;
    let html = html_value.as_str().unwrap_or("");
    let directory = parse_next_props(html, "河马目录数据异常，请稍后重试")?;
    let list = directory
        .get("typeThreeList")
        .and_then(Value::as_array)
        .ok_or_else(|| "河马没有返回可用题材，请重试".to_string())?;
    let mut seen: Vec<String> = Vec::new();
    let mut items = Vec::new();
    for item in list {
        let ids = match item.get("typeThreeIds").and_then(Value::as_array) {
            Some(ids) if !ids.is_empty() && ids.len() <= 16 => ids,
            _ => continue,
        };
        let all_digits = ids.iter().all(|id| {
            let text = string_value(Some(id));
            !text.is_empty() && text.len() <= 30 && text.chars().all(|c| c.is_ascii_digit())
        });
        let label = plain_text(item.get("name"));
        if !all_digits || label.is_empty() {
            continue;
        }
        let slug = ids
            .iter()
            .map(|id| string_value(Some(id)))
            .collect::<Vec<_>>()
            .join("-");
        if slug == "0" || seen.contains(&slug) {
            continue;
        }
        seen.push(slug.clone());
        items.push(json!({"slug": slug, "label": label}));
    }
    if items.is_empty() {
        return Err("河马没有返回可用题材，请重试".to_string());
    }
    {
        let mut guard = hema_genre_cache().lock().unwrap_or_else(|p| p.into_inner());
        *guard = Some(HemaGenresCache {
            items: items.clone(),
            expires: now_ms() + 300000,
        });
    }
    Ok((items, Some(html_value)))
}

fn hema_slug_valid(slug: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^\d{1,30}(?:-\d{1,30}){0,15}$").unwrap());
    re.is_match(slug)
}

pub fn hema_browse_list_with<T: HttpTransport>(
    transport: &T,
    genre: &str,
    page: i64,
    force_refresh: bool,
) -> Value {
    let result = (|| -> Result<Value, String> {
        if page < 1 {
            return Err("河马题材或页码无效，请重新选择".to_string());
        }
        let slug = if genre.is_empty() {
            "0".to_string()
        } else {
            genre.to_string()
        };
        if !hema_slug_valid(&slug) {
            return Err("河马题材或页码无效，请重新选择".to_string());
        }
        let (genres, first_html) = hema_ensure_genres(transport, force_refresh)?;
        if slug != "0"
            && !genres
                .iter()
                .any(|item| item["slug"].as_str() == Some(slug.as_str()))
        {
            return Err("河马题材无效，请重新选择".to_string());
        }
        let api_path = if slug == "0" && page == 1 {
            "/browse".to_string()
        } else if page > 1 {
            format!("/browse/{slug}/{page}")
        } else {
            format!("/browse/{slug}")
        };
        let html_value = if api_path == "/browse" {
            match first_html {
                Some(value) => value,
                None => hema_request(transport, &api_path, None, None)?,
            }
        } else {
            hema_request(transport, &api_path, None, None)?
        };
        let html = html_value.as_str().unwrap_or("");
        let data = parse_next_props(html, "河马目录数据异常，请稍后重试")?;
        let book_list = data
            .get("bookList")
            .and_then(Value::as_array)
            .ok_or_else(|| "河马返回的目录与请求不一致，请重试".to_string())?;
        if parse_page_value(data.get("page")) != page {
            return Err("河马返回的目录与请求不一致，请重试".to_string());
        }
        let type_id = data
            .get("typeThreeId")
            .map(|v| string_value(Some(v)))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "0".to_string());
        if type_id != slug {
            return Err("河马返回的目录与请求不一致，请重试".to_string());
        }
        let results = hema_normalize_books(book_list);
        let next_pattern = format!(r#"<a\b[^>]*\shref=["']/browse/{}/{}["']"#, slug, page + 1);
        let has_more = !results.is_empty()
            && Regex::new(&next_pattern)
                .map(|re| re.is_match(html))
                .unwrap_or(false);
        Ok(json!({
            "success": true,
            "results": results,
            "page": page,
            "total": 0,
            "totalPages": 0,
            "hasMore": has_more,
            "nextPage": if has_more { json!(page + 1) } else { Value::Null },
            "genres": genres,
            "pageTitle": "河马短剧",
            "sourceUrl": format!("{HEMA_ORIGIN}{api_path}"),
        }))
    })();
    match result {
        Ok(value) => value,
        Err(error) => json!({"success": false, "error": error}),
    }
}

pub fn hema_browse_list(genre: &str, page: i64, force_refresh: bool) -> Value {
    hema_browse_list_with(&SystemTransport, genre, page, force_refresh)
}

pub fn hema_search_with<T: HttpTransport>(
    transport: &T,
    keyword: &str,
    page: i64,
    deadline: Option<i64>,
) -> Value {
    let result = (|| -> Result<Value, String> {
        let kw = keyword.trim();
        if kw.is_empty() {
            return Err("请输入搜索关键词".to_string());
        }
        let pg = page.max(1);
        let response = hema_request(
            transport,
            "/seo/video/6007",
            Some(&json!({"sourceType": 1, "keyword": kw, "index": pg})),
            deadline,
        )?;
        let ret_ok =
            matches!(response.get("retCode"), Some(Value::Number(n)) if n.as_f64() == Some(0.0));
        let data = response.get("data");
        let book_list = data
            .and_then(|d| d.get("bookList"))
            .and_then(Value::as_array);
        if !ret_ok || book_list.is_none() {
            return Err("河马搜索数据异常，请稍后重试".to_string());
        }
        let data = data.unwrap();
        let results = hema_normalize_books(book_list.unwrap());
        let is_more =
            matches!(data.get("isMore"), Some(Value::Number(n)) if n.as_f64() == Some(1.0));
        let has_more = is_more && !results.is_empty();
        Ok(json!({
            "success": true,
            "results": results,
            "page": pg,
            "total": parse_page_value(data.get("totalSize")),
            "totalPages": 0,
            "hasMore": has_more,
            "nextPage": if has_more { json!(pg + 1) } else { Value::Null },
            "genres": [],
            "pageTitle": "河马短剧",
            "sourceUrl": HEMA_ORIGIN,
        }))
    })();
    match result {
        Ok(value) => value,
        Err(error) => json!({"success": false, "error": error}),
    }
}

pub fn hema_search(keyword: &str, page: i64) -> Value {
    hema_search_with(&SystemTransport, keyword, page, None)
}

pub fn hema_detail_with<T: HttpTransport>(transport: &T, series_id: &str) -> Result<Value, String> {
    let parsed = hema_parse_id(series_id, false)?;
    let book_id = parsed["bookId"].as_str().unwrap_or("");
    let html_value = hema_request(transport, &format!("/drama/{book_id}"), None, None)?;
    let html = html_value.as_str().unwrap_or("");
    let result = parse_next_props(html, "河马详情数据异常，请稍后重试")?;
    let info_id = result
        .get("bookInfoVo")
        .and_then(|v| v.get("bookId"))
        .map(|v| string_value(Some(v)))
        .unwrap_or_default();
    let chapters = result.get("chapterList").and_then(Value::as_array);
    if info_id != book_id || chapters.is_none() {
        return Err("河马返回的剧集与请求不一致".to_string());
    }
    let mut seen: Vec<String> = Vec::new();
    for episode in chapters.unwrap() {
        let id = string_value(episode.get("chapterId"));
        let id_ok = !id.is_empty() && id.len() <= 30 && id.chars().all(|c| c.is_ascii_digit());
        let foreign = episode
            .get("bookId")
            .filter(|v| !v.is_null())
            .map(|v| string_value(Some(v)) != book_id)
            .unwrap_or(false);
        if !id_ok || seen.contains(&id) || foreign {
            return Err("河马分集数据异常，请稍后重试".to_string());
        }
        seen.push(id);
    }
    Ok(result)
}

pub fn hema_fetch_episode_list_with<T: HttpTransport>(
    transport: &T,
    series_id: &str,
) -> Result<Value, String> {
    let detail = hema_detail_with(transport, series_id)?;
    hema_build_detail(series_id, &detail)
}

pub fn hema_fetch_episode_list(series_id: &str) -> Result<Value, String> {
    hema_fetch_episode_list_with(&SystemTransport, series_id)
}

pub fn hema_fetch_play_url_single_with<T: HttpTransport>(
    transport: &T,
    vid: &str,
    sid: Option<&str>,
) -> Value {
    let result = (|| -> Result<Value, String> {
        let id = hema_parse_id(vid, true)?;
        if let Some(sid) = sid.filter(|s| !s.is_empty()) {
            if hema_parse_id(sid, false)?["seriesId"] != id["seriesId"] {
                return Err("河马分集不属于当前剧集".to_string());
            }
        }
        let detail = hema_detail_with(transport, id["seriesId"].as_str().unwrap_or(""))?;
        Ok(hema_play_result(
            id["seriesId"].as_str().unwrap_or(""),
            &detail,
            vid,
        ))
    })();
    match result {
        Ok(value) => value,
        Err(error) => {
            json!({"url": null, "spadeA": null, "codec": null, "source": "hema", "error": error})
        }
    }
}

pub fn hema_fetch_play_url_single(vid: &str, sid: Option<&str>) -> Value {
    hema_fetch_play_url_single_with(&SystemTransport, vid, sid)
}

// ===================== ReelShort =====================

fn reelshort_request<T: HttpTransport>(
    transport: &T,
    route: &str,
    params: &[(String, String)],
    deadline: Option<i64>,
) -> Result<Value, String> {
    let timeout = remaining_timeout(deadline, 10000)
        .map_err(|_| "ReelShort 加载超时，请检查网络分流或代理后重试".to_string())?;
    let mut url = Url::parse(&format!("{REELSHORT_ORIGIN}{route}"))
        .map_err(|_| "ReelShort 连接失败，请检查网络分流或代理设置后重试".to_string())?;
    {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in params {
            pairs.append_pair(key, value);
        }
    }
    let request = HttpRequest::get(url.as_str())
        .header("User-Agent", "Mozilla/5.0")
        .header("Referer", &format!("{REELSHORT_ORIGIN}/"))
        .header("Accept-Language", "en-US,en;q=0.9")
        .timeout_ms(timeout)
        .max_redirects(0)
        .max_bytes(4 * 1024 * 1024);
    let response = match transport.send(&request) {
        Ok(response) => response,
        Err(error) => {
            return Err(if error_is_timeout(&error) {
                "ReelShort 加载超时，请检查网络分流或代理后重试".to_string()
            } else {
                "ReelShort 连接失败，请检查网络分流或代理设置后重试".to_string()
            });
        }
    };
    let status = response.status;
    if status == 403 || status == 451 {
        return Err(format!("ReelShort 当前地区或网络暂不可用（HTTP {status}）"));
    }
    if status == 429 {
        return Err("ReelShort 请求过于频繁，请稍后重试".to_string());
    }
    if !status_ok(status) {
        return Err("ReelShort 连接失败，请检查网络分流或代理设置后重试".to_string());
    }
    let text = response.text();
    let props = parse_next_props(&text, "ReelShort 官网数据格式已变化，请等待适配")?;
    Ok(props)
}

pub fn reelshort_browse_list_with<T: HttpTransport>(
    transport: &T,
    genre: &str,
    page: i64,
) -> Value {
    let result = (|| -> Result<Value, String> {
        if page < 1 {
            return Err("ReelShort 页码无效".to_string());
        }
        if page > 1 {
            return reelshort_page_result(&[], page, &[]);
        }
        let deadline = Some(now_ms() + 10000);
        let data = reelshort_request(transport, "/", &[], deadline)?;
        let shelves = data
            .get("fallback")
            .and_then(|f| f.get("/api/ms/hall/webInfo"))
            .and_then(|w| w.get("bookShelfList"))
            .and_then(Value::as_array)
            .ok_or_else(|| "ReelShort 官网片单格式已变化，请等待适配".to_string())?
            .clone();
        if shelves.len() > 100 {
            return Err("ReelShort 官网片单格式已变化，请等待适配".to_string());
        }
        let genres: Vec<Value> = shelves
            .iter()
            .enumerate()
            .filter_map(|(index, shelf)| {
                let label = plain_text(shelf.get("bookshelf_name"));
                if label.is_empty() {
                    None
                } else {
                    Some(json!({"slug": format!("shelf-{index}"), "label": label}))
                }
            })
            .collect();
        let selected = if !genre.is_empty() {
            Some(
                genres
                    .iter()
                    .find(|item| item["slug"].as_str() == Some(genre)),
            )
            .flatten()
            .ok_or_else(|| "ReelShort 分类已变化，请重新选择".to_string())?
        } else {
            // no selection
            &Value::Null
        };
        let _ = selected;
        let selected_shelf = if !genre.is_empty() {
            let index: usize = genres
                .iter()
                .find(|item| item["slug"].as_str() == Some(genre))
                .and_then(|item| item["slug"].as_str().unwrap_or("").strip_prefix("shelf-"))
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| "ReelShort 分类已变化，请重新选择".to_string())?;
            vec![shelves[index].clone()]
        } else {
            shelves.clone()
        };
        let entries: Vec<Value> = selected_shelf
            .iter()
            .flat_map(|shelf| {
                shelf
                    .get("books")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
            })
            .collect();
        let mut books: Vec<Value> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for book in entries {
            let title = plain_text(book.get("book_title"));
            let key = title.to_lowercase();
            if title.is_empty() || seen.contains(&key) {
                continue;
            }
            seen.push(key.clone());
            if reelshort_normalize_book(&book).is_some() {
                books.push(book);
            } else {
                let found = reelshort_search_with(transport, &title, 1, deadline);
                if found["success"] != true {
                    return Err(found["error"]
                        .as_str()
                        .unwrap_or("ReelShort 片单缺少唯一对应的剧集编号，请按完整剧名搜索")
                        .to_string());
                }
                let matches: Vec<&Value> = found["results"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter(|item| {
                                item["series_title"].as_str().unwrap_or("").to_lowercase() == key
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if matches.len() != 1 {
                    return Err(
                        "ReelShort 片单缺少唯一对应的剧集编号，请按完整剧名搜索".to_string()
                    );
                }
                let parsed =
                    reelshort_parse_id(matches[0]["series_id"].as_str().unwrap_or(""), false)?;
                let mut repaired = book.clone();
                if let Some(obj) = repaired.as_object_mut() {
                    obj.insert("book_id".to_string(), parsed["bookId"].clone());
                }
                books.push(repaired);
            }
            if books.len() >= 12 {
                break;
            }
        }
        reelshort_page_result(&books, page, &genres)
    })();
    match result {
        Ok(value) => value,
        Err(error) => json!({"success": false, "error": error}),
    }
}

pub fn reelshort_browse_list(genre: &str, page: i64) -> Value {
    reelshort_browse_list_with(&SystemTransport, genre, page)
}

pub fn reelshort_search_with<T: HttpTransport>(
    transport: &T,
    keyword: &str,
    page: i64,
    deadline: Option<i64>,
) -> Value {
    let result = (|| -> Result<Value, String> {
        let keywords = plain_text_str(keyword);
        if keywords.is_empty() || keywords.chars().count() > 200 || page < 1 {
            return Err("ReelShort 搜索词或页码无效".to_string());
        }
        if page > 1 {
            return reelshort_page_result(&[], page, &[]);
        }
        let data = reelshort_request(
            transport,
            "/search",
            &[("keywords".to_string(), keywords.clone())],
            deadline,
        )?;
        let books = data
            .get("books")
            .and_then(Value::as_array)
            .ok_or_else(|| "ReelShort 官网搜索格式已变化，请等待适配".to_string())?
            .clone();
        let mut result = reelshort_page_result(&books, page, &[])?;
        let empty = result
            .get("results")
            .and_then(Value::as_array)
            .map(|array| array.is_empty())
            .unwrap_or(true);
        let has_cjk = keywords
            .chars()
            .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch));
        if empty && has_cjk {
            if let Some(obj) = result.as_object_mut() {
                obj.insert(
                    "notice".into(),
                    json!("ReelShort 为英文海外站，中文关键词可能搜不到内容，建议改用英文剧名或关键词搜索"),
                );
            }
        }
        Ok(result)
    })();
    match result {
        Ok(value) => value,
        Err(error) => json!({"success": false, "error": error}),
    }
}

pub fn reelshort_search(keyword: &str, page: i64) -> Value {
    reelshort_search_with(&SystemTransport, keyword, page, None)
}

fn reelshort_detail_with<T: HttpTransport>(
    transport: &T,
    series_id: &str,
) -> Result<(Value, Value), String> {
    let id = reelshort_parse_id(series_id, false)?;
    let route = format!(
        "/movie/{}-{}",
        id["slug"].as_str().unwrap_or(""),
        id["bookId"].as_str().unwrap_or("")
    );
    let props = reelshort_request(transport, &route, &[], None)?;
    let data = props
        .get("data")
        .filter(|v| v.is_object())
        .cloned()
        .ok_or_else(|| "ReelShort 返回的剧集与请求不一致".to_string())?;
    let online_len = data
        .get("online_base")
        .and_then(Value::as_array)
        .map(|a| a.len());
    let book_id_text = string_value(data.get("book_id"));
    let raw_id = if book_id_text.is_empty() {
        string_value(data.get("_id"))
    } else {
        book_id_text
    };
    if online_len.is_none()
        || online_len.unwrap() > 10000
        || (!raw_id.is_empty() && raw_id != id["bookId"].as_str().unwrap_or(""))
    {
        return Err("ReelShort 返回的剧集与请求不一致".to_string());
    }
    Ok((id, data))
}

pub fn reelshort_fetch_episode_list_with<T: HttpTransport>(
    transport: &T,
    series_id: &str,
) -> Result<Value, String> {
    let (_id, data) = reelshort_detail_with(transport, series_id)?;
    reelshort_build_episode_list(series_id, &data)
}

pub fn reelshort_fetch_episode_list(series_id: &str) -> Result<Value, String> {
    reelshort_fetch_episode_list_with(&SystemTransport, series_id)
}

pub fn reelshort_fetch_play_url_single_with<T: HttpTransport>(
    transport: &T,
    vid: &str,
    sid: Option<&str>,
) -> Value {
    let result = (|| -> Result<Value, String> {
        let id = reelshort_parse_id(vid, true)?;
        if let Some(sid) = sid.filter(|s| !s.is_empty()) {
            if sid != id["seriesId"].as_str().unwrap_or("") {
                return Err("ReelShort 分集不属于当前剧集".to_string());
            }
        }
        let list =
            reelshort_fetch_episode_list_with(transport, id["seriesId"].as_str().unwrap_or(""))?;
        let episodes = list
            .get("episodes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let Some(episode) = episodes.iter().find(|ep| ep["vid"].as_str() == Some(vid)) else {
            return Err("ReelShort 未找到该分集".to_string());
        };
        if episode["locked"] == true {
            return Ok(
                json!({"url": null, "source": "reelshort", "locked": true, "error": "该集已锁定，请在 ReelShort 官方平台确认观看权限"}),
            );
        }
        let route = format!(
            "/episodes/episode-{}-{}-{}-{}",
            id["number"],
            id["slug"].as_str().unwrap_or(""),
            id["bookId"].as_str().unwrap_or(""),
            id["chapterId"].as_str().unwrap_or("")
        );
        let props = reelshort_request(
            transport,
            &route,
            &[("play_time".to_string(), "1".to_string())],
            None,
        )?;
        let data = props.get("data");
        Ok(reelshort_play_result(
            id["seriesId"].as_str().unwrap_or(""),
            vid,
            data,
        ))
    })();
    match result {
        Ok(value) => value,
        Err(error) => {
            json!({"url": null, "source": "reelshort", "spadeA": null, "codec": null, "error": error})
        }
    }
}

pub fn reelshort_fetch_play_url_single(vid: &str, sid: Option<&str>) -> Value {
    reelshort_fetch_play_url_single_with(&SystemTransport, vid, sid)
}

// ===================== DramaBox =====================

fn dramabox_request<T: HttpTransport>(
    transport: &T,
    route: &str,
    params: &[(String, String)],
    deadline: Option<i64>,
) -> Result<Value, String> {
    let timeout =
        remaining_timeout(deadline, 10000).map_err(|_| "DramaBox 加载超时，请重试".to_string())?;
    let mut url = Url::parse(&format!("{DRAMABOX_ORIGIN}{route}"))
        .map_err(|_| "DramaBox 连接失败，请检查网络分流或稍后重试".to_string())?;
    {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in params {
            pairs.append_pair(key, value);
        }
    }
    let request = HttpRequest::get(url.as_str())
        .header("User-Agent", "Mozilla/5.0")
        .header("Referer", &format!("{DRAMABOX_ORIGIN}/"))
        .header("Accept-Language", "en-US,en;q=0.9")
        .timeout_ms(timeout)
        .max_redirects(0)
        .max_bytes(8 * 1024 * 1024);
    let response = match transport.send(&request) {
        Ok(response) => response,
        Err(error) => {
            if error_is_timeout(&error) {
                return Err("DramaBox 加载超时，请重试".to_string());
            }
            return Err("DramaBox 连接失败，请检查网络分流或稍后重试".to_string());
        }
    };
    let status = response.status;
    if status == 403 || status == 451 {
        return Err(format!(
            "DramaBox 当前网络或地区受限（HTTP {status}），请检查网络分流"
        ));
    }
    if status == 429 {
        return Err("DramaBox 请求过于频繁，请稍后重试".to_string());
    }
    if !status_ok(status) {
        return Err("DramaBox 连接失败，请检查网络分流或稍后重试".to_string());
    }
    let text = response.text();
    let Some(body) = next_data_script(&text) else {
        return Err("DramaBox 官网数据格式已变化，请等待适配".to_string());
    };
    let data: Value = serde_json::from_str(&body)
        .map_err(|_| "DramaBox 官网数据格式已变化，请等待适配".to_string())?;
    let props = data
        .get("props")
        .and_then(|p| p.get("pageProps"))
        .filter(|v| v.is_object())
        .cloned()
        .ok_or_else(|| "DramaBox 官网数据或语言不匹配".to_string())?;
    let locale = props
        .get("locale")
        .filter(|v| !v.is_null())
        .or_else(|| data.get("locale"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if locale != "en" {
        return Err("DramaBox 官网数据或语言不匹配".to_string());
    }
    Ok(props)
}

pub fn dramabox_browse_list_with<T: HttpTransport>(transport: &T, genre: &str, page: i64) -> Value {
    let result = (|| -> Result<Value, String> {
        if page < 1 || page > 10000 || !genre.is_empty() {
            return Err("DramaBox 页码或分类无效".to_string());
        }
        let route = if page == 1 {
            "/browse".to_string()
        } else {
            format!("/browse/0/{page}")
        };
        let props = dramabox_request(transport, &route, &[], None)?;
        dramabox_page_result(&props, page, "pages")
    })();
    match result {
        Ok(value) => value,
        Err(error) => json!({"success": false, "error": error}),
    }
}

pub fn dramabox_browse_list(genre: &str, page: i64) -> Value {
    dramabox_browse_list_with(&SystemTransport, genre, page)
}

pub fn dramabox_search_with<T: HttpTransport>(
    transport: &T,
    keyword: &str,
    page: i64,
    deadline: Option<i64>,
) -> Value {
    let result = (|| -> Result<Value, String> {
        let search_value = keyword.trim();
        if search_value.is_empty() || search_value.chars().count() > 200 || page < 1 || page > 50 {
            return Err("DramaBox 搜索词或页码无效".to_string());
        }
        let props = dramabox_request(
            transport,
            "/search",
            &[
                ("searchValue".to_string(), search_value.to_string()),
                ("page".to_string(), page.to_string()),
            ],
            deadline,
        )?;
        dramabox_page_result(&props, page, "totalPage")
    })();
    match result {
        Ok(value) => value,
        Err(error) => json!({"success": false, "error": error}),
    }
}

pub fn dramabox_search(keyword: &str, page: i64) -> Value {
    dramabox_search_with(&SystemTransport, keyword, page, None)
}

pub fn dramabox_fetch_episode_list_with<T: HttpTransport>(
    transport: &T,
    series_id: &str,
) -> Result<Value, String> {
    let id = dramabox_parse_id(series_id, false)?;
    let props = dramabox_request(
        transport,
        &format!("/drama/{}", id["bookId"].as_str().unwrap_or("")),
        &[],
        None,
    )?;
    dramabox_build_detail(series_id, &props)
}

pub fn dramabox_fetch_episode_list(series_id: &str) -> Result<Value, String> {
    dramabox_fetch_episode_list_with(&SystemTransport, series_id)
}

pub fn dramabox_fetch_play_url_single_with<T: HttpTransport>(
    transport: &T,
    vid: &str,
    series_id: Option<&str>,
) -> Value {
    let result = (|| -> Result<Value, String> {
        let id = dramabox_parse_id(vid, true)?;
        if let Some(series_id) = series_id.filter(|s| !s.is_empty()) {
            if series_id != id["seriesId"].as_str().unwrap_or("") {
                return Err("DramaBox 分集不属于当前剧集".to_string());
            }
        }
        let sid = id["seriesId"].as_str().unwrap_or("");
        let props = dramabox_request(
            transport,
            &format!("/drama/{}", id["bookId"].as_str().unwrap_or("")),
            &[],
            None,
        )?;
        dramabox_build_detail(sid, &props)?;
        let chapters = props
            .get("chapterList")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(dramabox_play_result(
            sid,
            &chapters,
            id["chapterId"].as_str().unwrap_or(""),
            vid,
            sid,
        ))
    })();
    match result {
        Ok(value) => value,
        Err(error) => {
            json!({"url": null, "source": "dramabox", "spadeA": null, "codec": null, "error": error})
        }
    }
}

pub fn dramabox_fetch_play_url_single(vid: &str, series_id: Option<&str>) -> Value {
    dramabox_fetch_play_url_single_with(&SystemTransport, vid, series_id)
}

// Keep helper available for future hit-testing.
#[allow(dead_code)]
fn _cover(value: &str) -> String {
    normalize_cover_url(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hg_net::http::HttpResponse;
    use std::sync::{Arc, Mutex as StdMutex};

    struct Mock {
        responses: StdMutex<Vec<(u16, String)>>,
        requests: StdMutex<Vec<HttpRequest>>,
    }

    impl Mock {
        fn new(responses: Vec<(u16, String)>) -> Arc<Self> {
            Arc::new(Self {
                responses: StdMutex::new(responses),
                requests: StdMutex::new(Vec::new()),
            })
        }
    }

    impl HttpTransport for Arc<Mock> {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
            self.requests.lock().unwrap().push(request.clone());
            let mut responses = self.responses.lock().unwrap();
            let (status, body) = if responses.len() > 1 {
                responses.remove(0)
            } else {
                responses[0].clone()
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
    fn xifan_catalog_search_detail_and_playback_follow_mock_contract() {
        let portal = json!({"ret": 0, "result": {"elements": [{"contents": [{"categoryItemVo": {"subCategories": [
            {"categoryId": 12, "oppoCategory": "都市", "version": 3}
        ]}}]}]}});
        let list = json!({"ret": 0, "result": {"hasMore": true, "elements": [{"contents": [{"duanjuVo": {
            "source": "jiuzhou", "duanjuId": "253", "title": "<b>天龙战神</b>", "coverImageUrl": "https://cdn.example.com/a.jpg", "total": 80
        }}]}]}});
        let detail = json!({"ret": 0, "result": {
            "source": "jiuzhou", "duanjuId": "253", "title": "天龙战神", "coverImageUrl": "https://cdn.example.com/a.jpg",
            "episodeList": [
                {"episodeId": "1", "index": 1, "title": "爱归良辰", "unlock": true, "playUrl": "https://cdn.example.com/1.mp4"},
                {"episodeId": "2", "index": 2, "title": "第二", "unlock": false, "playUrl": "https://cdn.example.com/2.mp4"}
            ]
        }});
        let mock = Mock::new(vec![
            (200, portal.to_string()),
            (200, list.to_string()),
            (200, detail.to_string()),
        ]);
        let catalog = xifan_browse_list_with(&mock, "", 1, true);
        assert_eq!(catalog["success"], true);
        assert_eq!(catalog["results"][0]["series_id"], "xifan:jiuzhou:253");
        assert_eq!(catalog["genres"][0]["slug"], "12-e983bde5b882");
        let search = xifan_search_with(&mock, "故事", 1, None);
        assert_eq!(search["success"], true);
        let episodes = xifan_fetch_episode_list_with(&mock, "xifan:jiuzhou:253").unwrap();
        assert_eq!(episodes["episodes"].as_array().unwrap().len(), 2);
        assert_eq!(episodes["episodes"][0]["title"], "");
        let play = xifan_fetch_play_url_single_with(
            &mock,
            "xifan:jiuzhou:253:1",
            Some("xifan:jiuzhou:253"),
        );
        assert_eq!(play["url"], "https://cdn.example.com/1.mp4");
        let locked = xifan_fetch_play_url_single_with(
            &mock,
            "xifan:jiuzhou:253:2",
            Some("xifan:jiuzhou:253"),
        );
        assert_eq!(locked["locked"], true);
        let wrong =
            xifan_fetch_play_url_single_with(&mock, "xifan:jiuzhou:253:1", Some("xifan:other:1"));
        assert_eq!(wrong["url"], Value::Null);
        // unsupported HTML responses map to unavailable.
        let bad = Mock::new(vec![(200, "<html></html>".to_string())]);
        assert_eq!(xifan_browse_list_with(&bad, "", 1, true)["success"], false);
    }

    fn hema_html(props: Value) -> String {
        format!(
            "<html><script id=\"__NEXT_DATA__\" type=\"application/json\">{}</script></html>",
            json!({"props": {"pageProps": props}})
        )
    }

    #[test]
    fn hema_catalog_search_detail_and_playback_follow_mock_contract() {
        let directory =
            hema_html(json!({"typeThreeList": [{"name": "<b>都市</b>", "typeThreeIds": [1, 2]}]}));
        let browse = hema_html(json!({
            "bookList": [{"bookId": "123", "bookName": "河马剧", "coverWap": "https://cdn.example.com/c.jpg", "totalChapterNum": 2, "bookTypeThree": [{"name": "都市"}]}],
            "page": 1, "typeThreeId": "1-2"
        }));
        let detail = hema_html(json!({
            "bookInfoVo": {"bookId": "123", "bookName": "河马剧", "coverWap": "https://cdn.example.com/c.jpg"},
            "chapterList": [
                {"chapterId": "1", "chapterIndex": 1, "chapterName": "第一", "isCharge": "0", "bookId": 123, "chapterVideoVo": {"mp4": "https://cdn.example.com/1.mp4"}},
                {"chapterId": "2", "chapterIndex": 2, "chapterName": "第二", "isCharge": "1"}
            ]
        }));
        let search = json!({"retCode": 0, "data": {"bookList": [{"bookId": "123", "bookName": "河马剧"}], "isMore": 1, "totalSize": 1}});
        let mock = Mock::new(vec![
            (200, directory),
            (200, browse),
            (200, search.to_string()),
            (200, detail.clone()),
            (200, detail),
        ]);
        let catalog = hema_browse_list_with(&mock, "1-2", 1, true);
        assert_eq!(catalog["success"], true);
        assert_eq!(catalog["results"][0]["series_id"], "hema:123");
        assert_eq!(catalog["genres"][0]["slug"], "1-2");
        let found = hema_search_with(&mock, "河马", 1, None);
        assert_eq!(found["success"], true);
        assert_eq!(found["results"][0]["series_id"], "hema:123");
        let episodes = hema_fetch_episode_list_with(&mock, "hema:123").unwrap();
        assert_eq!(episodes["episodes"][0]["vid"], "hema:123:1");
        assert_eq!(episodes["episodes"][1]["locked"], true);
        let play = hema_fetch_play_url_single_with(&mock, "hema:123:1", Some("hema:123"));
        assert_eq!(play["url"], "https://cdn.example.com/1.mp4");
        let locked = hema_fetch_play_url_single_with(&mock, "hema:123:2", Some("hema:123"));
        assert_eq!(locked["locked"], true);
        let bad = hema_browse_list_with(
            &Mock::new(vec![(200, "<html></html>".to_string())]),
            "0",
            1,
            true,
        );
        assert_eq!(bad["success"], false);
    }

    fn next_html(props: Value) -> String {
        format!(
            "<html><script id=\"__NEXT_DATA__\">{}</script></html>",
            json!({"props": {"pageProps": props}})
        )
    }

    #[test]
    fn reelshort_catalog_search_detail_and_playback_follow_mock_contract() {
        let shelved = next_html(
            json!({"fallback": {"/api/ms/hall/webInfo": {"bookShelfList": [
                {"bookshelf_name": "Hot", "books": [{"book_id": "abc123", "book_title": "Love Again", "book_pic": "https://cdn.example.com/a.jpg", "chapter_count": 1}]}
            ]}}}),
        );
        let detail_data = json!({
            "data": {"book_title": "Love Again", "book_pic": "https://cdn.example.com/a.jpg",
                "online_base": [{"serial_number": 1, "chapter_id": "chapter1"}], "_id": "abc123"}
        });
        let detail_html = next_html(detail_data.clone());
        let episode_html = next_html(
            json!({"data": {"serial_number": 1, "chapter_id": "chapter1", "video_url": "https://cdn.example.com/episode.mp4"}}),
        );
        let search_html =
            next_html(json!({"books": [{"book_id": "abc123", "book_title": "Love Again"}]}));
        let mock = Mock::new(vec![
            (200, shelved),
            (200, search_html),
            (200, detail_html.clone()),
            (200, detail_html),
            (200, episode_html),
        ]);
        let catalog = reelshort_browse_list_with(&mock, "", 1);
        assert_eq!(catalog["success"], true);
        assert_eq!(
            catalog["results"][0]["series_id"],
            "reelshort:abc123:love-again"
        );
        let found = reelshort_search_with(&mock, "love", 1, None);
        assert_eq!(found["success"], true);
        let sid = "reelshort:abc123:love-again";
        let episodes = reelshort_fetch_episode_list_with(&mock, sid).unwrap();
        assert_eq!(episodes["episodes"][0]["vid"], format!("{sid}:1:chapter1"));
        let play =
            reelshort_fetch_play_url_single_with(&mock, &format!("{sid}:1:chapter1"), Some(sid));
        assert_eq!(play["url"], "https://cdn.example.com/episode.mp4");
        let bad = reelshort_search_with(&Mock::new(vec![(403, String::new())]), "love", 1, None);
        assert!(bad["error"].as_str().unwrap().contains("HTTP 403"));
    }

    #[test]
    fn dramabox_catalog_search_detail_and_playback_follow_mock_contract() {
        let rails = next_html(
            json!({"locale": "en", "pageNo": 1, "pages": 1, "totalNum": 1, "bookList": [
                {"bookId": "42000000481", "bookName": "Love You To Death", "chapterCount": 1, "cover": "https://img.dramaboxdb.com/c.jpg"}
            ]}),
        );
        let search = next_html(
            json!({"locale": "en", "pageNo": 1, "totalPage": 1, "totalNum": 1, "bookList": [
                {"bookId": "42000000481", "bookName": "Love You To Death", "chapterCount": 1}
            ]}),
        );
        let detail = next_html(
            json!({"locale": "en", "bookInfo": {"bookId": "42000000481", "bookName": "Love You To Death", "chapterCount": 1, "cover": "https://img.dramaboxdb.com/c.jpg"},
            "chapterList": [{"id": "700030540", "index": 0, "name": "Episode 1", "unlock": true, "duration": 1000, "mp4": "https://hwztvideo.dramaboxdb.com/episode.mp4"}]}),
        );
        let detail2 = detail.clone();
        let mock = Mock::new(vec![
            (200, rails),
            (200, search),
            (200, detail),
            (200, detail2),
        ]);
        let catalog = dramabox_browse_list_with(&mock, "", 1);
        assert_eq!(catalog["success"], true);
        assert_eq!(catalog["results"][0]["series_id"], "dramabox:42000000481");
        let found = dramabox_search_with(&mock, "love", 1, None);
        assert_eq!(found["success"], true);
        let sid = "dramabox:42000000481";
        let episodes = dramabox_fetch_episode_list_with(&mock, sid).unwrap();
        assert_eq!(episodes["episodes"][0]["vid"], format!("{sid}:700030540"));
        let play =
            dramabox_fetch_play_url_single_with(&mock, &format!("{sid}:700030540"), Some(sid));
        assert_eq!(play["url"], "https://hwztvideo.dramaboxdb.com/episode.mp4");
        let forbidden =
            dramabox_search_with(&Mock::new(vec![(403, String::new())]), "love", 1, None);
        assert!(forbidden["error"].as_str().unwrap().contains("HTTP 403"));
    }

    struct FailingTransport {
        error: String,
    }
    impl HttpTransport for FailingTransport {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, String> {
            Err(self.error.clone())
        }
    }

    #[test]
    fn reelshort_cjk_empty_notice_and_proxy_error_messages() {
        let empty_html = next_html(json!({"books": []}));
        let found =
            reelshort_search_with(&Mock::new(vec![(200, empty_html.clone())]), "总裁", 1, None);
        assert_eq!(found["success"], true);
        assert_eq!(found["results"], json!([]));
        assert!(found["notice"].as_str().unwrap().contains("英文"));
        let english = reelshort_search_with(&Mock::new(vec![(200, empty_html)]), "ceo", 1, None);
        assert_eq!(english["success"], true);
        assert!(english.get("notice").is_none());

        let timeout = reelshort_search_with(
            &FailingTransport {
                error: "ETIMEDOUT".into(),
            },
            "love",
            1,
            None,
        );
        assert_eq!(timeout["success"], false);
        assert_eq!(
            timeout["error"],
            "ReelShort 加载超时，请检查网络分流或代理后重试"
        );
        let refused = reelshort_search_with(
            &FailingTransport {
                error: "ECONNREFUSED".into(),
            },
            "love",
            1,
            None,
        );
        assert_eq!(refused["success"], false);
        assert_eq!(
            refused["error"],
            "ReelShort 连接失败，请检查网络分流或代理设置后重试"
        );
        let unavailable =
            reelshort_search_with(&Mock::new(vec![(503, String::new())]), "love", 1, None);
        assert_eq!(
            unavailable["error"],
            "ReelShort 连接失败，请检查网络分流或代理设置后重试"
        );
    }
}
