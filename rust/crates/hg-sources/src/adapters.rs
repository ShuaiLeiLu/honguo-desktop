//! Built-in source adapters (Xifan, Hema, ReelShort, DramaBox) pure parsing and
//! identity validation compatible with `src/native/{xifan,hema,reelshort,dramabox}.js`.

use crate::web_guard::is_public_media_url;
use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;
use url::Url;

fn strip_tags(value: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"<[^>]*>").unwrap());
    re.replace_all(value, "").trim().to_string()
}

fn text_value(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => strip_tags(s),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => {
            if *b {
                "true".into()
            } else {
                "false".into()
            }
        }
        _ => String::new(),
    }
}

fn string_or_num(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => {
            if *b {
                "true".into()
            } else {
                "false".into()
            }
        }
        _ => String::new(),
    }
}

fn id_1_200(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn id_digits_1_30(value: &str) -> bool {
    !value.is_empty() && value.len() <= 30 && value.chars().all(|c| c.is_ascii_digit())
}

fn id_digits_1_24(value: &str) -> bool {
    !value.is_empty() && value.len() <= 24 && value.chars().all(|c| c.is_ascii_digit())
}

fn id_rs(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn slug_ok(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 200
        && Regex::new(r"^[a-z0-9]+(?:-[a-z0-9]+)*$")
            .unwrap()
            .is_match(path)
}

fn slugify(title: &str) -> String {
    let lower = text_value(Some(&Value::String(title.to_string()))).to_lowercase();
    let non_alnum = Regex::new(r"[^a-z0-9]+").unwrap();
    let replaced = non_alnum.replace_all(&lower, " ");
    replaced.trim().replace(' ', "-")
}

fn https_url(value: Option<&Value>) -> String {
    let Some(raw) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let Ok(url) = Url::parse(raw) else {
        return String::new();
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return String::new();
    }
    if !is_public_media_url(url.as_str()) {
        return String::new();
    }
    url.to_string()
}

fn num_or_zero(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|v| v as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok().map(|v| v as i64).unwrap_or(0),
        _ => 0,
    }
}

fn num_value(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

// ===== Xifan =====

pub fn xifan_parse_id(value: &str, episode: bool) -> Result<Value, String> {
    let parts: Vec<&str> = value.split(':').collect();
    let expected = if episode { 4 } else { 3 };
    if parts.first().copied() != Some("xifan")
        || parts.len() != expected
        || !parts[1..].iter().all(|p| id_1_200(p))
    {
        return Err("西饭剧集编号无效".into());
    }
    Ok(json!({
        "source": parts[1],
        "duanjuId": parts[2],
        "episodeId": parts.get(3).copied().unwrap_or(""),
        "seriesId": parts[..3].join(":"),
    }))
}

fn xifan_contents(result: &Value) -> Vec<Value> {
    result
        .get("elements")
        .and_then(Value::as_array)
        .map(|elements| {
            elements
                .iter()
                .flat_map(|el| {
                    el.get("contents")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn xifan_normalize_list(result: &Value, page: i64, category_items: &[Value]) -> Value {
    let mut seen: Vec<String> = Vec::new();
    let mut results = Vec::new();
    for content in xifan_contents(result) {
        let Some(item) = content.get("duanjuVo") else {
            continue;
        };
        let source = string_or_num(item.get("source"));
        let duanju_id = string_or_num(item.get("duanjuId"));
        let title = text_value(item.get("title"));
        if !id_1_200(&source) || !id_1_200(&duanju_id) || title.is_empty() {
            continue;
        }
        let sid = format!("xifan:{source}:{duanju_id}");
        if seen.contains(&sid) {
            continue;
        }
        seen.push(sid.clone());
        let tags: Vec<String> = item
            .get("categories")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|t| text_value(Some(t)))
                    .filter(|s| !s.is_empty())
                    .take(4)
                    .collect()
            })
            .unwrap_or_default();
        results.push(json!({
            "series_id": sid,
            "series_title": title,
            "cover": https_url(item.get("coverImageUrl")),
            "episode_count": num_or_zero(item.get("total")),
            "tags": tags,
            "source": "xifan",
            "url": "",
        }));
    }
    let has_more =
        result.get("hasMore").and_then(Value::as_bool) == Some(true) && !results.is_empty();
    let genres: Vec<Value> = category_items
        .iter()
        .filter_map(|i| {
            Some(json!({"slug": i.get("slug")?.clone(), "label": i.get("label")?.clone()}))
        })
        .collect();
    json!({
        "success": true,
        "results": results,
        "page": page,
        "total": 0,
        "totalPages": 0,
        "hasMore": has_more,
        "nextPage": if has_more { json!(page + 1) } else { Value::Null },
        "genres": genres,
        "pageTitle": "西饭短剧",
        "sourceUrl": "",
    })
}

pub fn xifan_episode_display_title(series_id: &str, series_title: &str, title: &str) -> String {
    if series_id == "xifan:jiuzhou:253" && series_title == "天龙战神" && title == "爱归良辰"
    {
        String::new()
    } else {
        title.to_string()
    }
}

pub fn xifan_build_episode_list(series_id: &str, result: &Value) -> Result<Value, String> {
    let source = result
        .get("source")
        .map(|v| string_or_num(Some(v)))
        .unwrap_or_default();
    let duanju = string_or_num(result.get("duanjuId"));
    let id = xifan_parse_id(series_id, false)?;
    if source != id["source"]
        || duanju != id["duanjuId"]
        || !result
            .get("episodeList")
            .map(|v| v.is_array())
            .unwrap_or(false)
    {
        return Err("西饭返回的剧集与请求不一致".into());
    }
    let series_title = {
        let t = text_value(result.get("title"));
        if t.is_empty() {
            "未命名短剧".to_string()
        } else {
            t
        }
    };
    let cover = https_url(result.get("coverImageUrl"));
    let mut episodes: Vec<Value> = result
        .get("episodeList")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|ep| id_1_200(&string_or_num(ep.get("episodeId"))))
        .map(|ep| {
            let ep_id = string_or_num(ep.get("episodeId"));
            let title =
                xifan_episode_display_title(series_id, &series_title, &text_value(ep.get("title")));
            json!({
                "vid": format!("{series_id}:{ep_id}"),
                "vid_index": num_or_zero(ep.get("index")),
                "title": title,
                "series_id": series_id,
                "series_title": series_title,
                "cover": cover,
                "locked": ep.get("unlock").and_then(Value::as_bool) != Some(true),
                "source": "xifan",
            })
        })
        .collect();
    episodes.sort_by_key(|e| e["vid_index"].as_i64().unwrap_or(0));
    if episodes.is_empty() {
        return Err("西饭分集列表为空".into());
    }
    Ok(json!({
        "series_id": series_id,
        "series_title": series_title,
        "cover": cover,
        "total": episodes.len(),
        "episodes": episodes,
        "source": "xifan",
    }))
}

pub fn xifan_play_result(series_id: &str, result: &Value, vid: &str) -> Value {
    let parsed = match xifan_parse_id(vid, true) {
        Ok(v) => v,
        Err(e) => {
            return json!({"url": null, "spadeA": null, "codec": null, "source": "xifan", "error": e})
        }
    };
    if parsed["seriesId"].as_str() != Some(series_id) {
        return json!({"url": null, "spadeA": null, "codec": null, "source": "xifan", "error": "西饭分集不属于当前剧集"});
    }
    let episode_id = string_or_num(parsed.get("episodeId"));
    let Some(episode) = result
        .get("episodeList")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|ep| string_or_num(ep.get("episodeId")) == episode_id)
        })
    else {
        return json!({"url": null, "spadeA": null, "codec": null, "source": "xifan", "error": "西饭未找到该分集"});
    };
    if episode.get("unlock").and_then(Value::as_bool) != Some(true) {
        let idx = num_or_zero(episode.get("index"));
        return json!({
            "url": null, "spadeA": null, "codec": null, "source": "xifan", "locked": true,
            "error": format!("第 {} 集当前锁定，请在西饭官方 App 确认可看范围", if idx == 0 { String::new() } else { idx.to_string() }),
        });
    }
    let url = https_url(episode.get("playUrl"));
    if url.is_empty() {
        return json!({"url": null, "spadeA": null, "codec": null, "source": "xifan", "error": "西饭未提供有效 HTTPS 播放地址"});
    }
    json!({"url": url, "spadeA": null, "codec": "", "source": "xifan"})
}

// ===== Hema =====

pub fn hema_parse_id(value: &str, episode: bool) -> Result<Value, String> {
    let parts: Vec<&str> = value.split(':').collect();
    let expected = if episode { 3 } else { 2 };
    if parts.first().copied() != Some("hema")
        || parts.len() != expected
        || !parts[1..].iter().all(|p| id_digits_1_30(p))
    {
        return Err("河马剧集编号无效".into());
    }
    Ok(json!({
        "bookId": parts[1],
        "chapterId": parts.get(2).copied().unwrap_or(""),
        "seriesId": parts[..2].join(":"),
    }))
}

pub fn next_data_props(html: &str) -> Result<Value, String> {
    let re =
        Regex::new(r#"(?is)<script\b[^>]*\bid=["']__NEXT_DATA__["'][^>]*>([\s\S]*?)</script>"#)
            .unwrap();
    let Some(caps) = re.captures(html) else {
        return Err("河马目录数据异常，请稍后重试".into());
    };
    let parsed: Value =
        serde_json::from_str(&caps[1]).map_err(|_| "河马目录数据异常，请稍后重试".to_string())?;
    let props = parsed
        .get("props")
        .and_then(|p| p.get("pageProps"))
        .cloned()
        .unwrap_or(Value::Null);
    if !props.is_object() {
        return Err("河马目录数据异常，请稍后重试".into());
    }
    Ok(props)
}

pub fn next_data_envelope(html: &str) -> Result<Value, String> {
    let re = Regex::new(r#"(?is)<script\b([^>]*)>([\s\S]*?)</script\s*>"#).unwrap();
    let id_re = Regex::new(r#"(?i)(?:^|\s)id=["']__NEXT_DATA__["']"#).unwrap();
    for caps in re.captures_iter(html) {
        if id_re.is_match(&caps[1]) {
            return serde_json::from_str(&caps[2]).map_err(|_| "官网数据格式已变化".into());
        }
    }
    Err("官网数据格式已变化".into())
}

pub fn hema_normalize_books(books: &[Value]) -> Vec<Value> {
    let mut seen: Vec<String> = Vec::new();
    let mut results = Vec::new();
    for item in books {
        let book_id = string_or_num(item.get("bookId"));
        let title = text_value(item.get("bookName"));
        if !id_digits_1_30(&book_id) || title.is_empty() {
            continue;
        }
        let sid = format!("hema:{book_id}");
        if seen.contains(&sid) {
            continue;
        }
        seen.push(sid.clone());
        let tags: Vec<String> = item
            .get("bookTypeThree")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|t| text_value(t.get("name")))
                    .filter(|s| !s.is_empty())
                    .take(4)
                    .collect()
            })
            .unwrap_or_default();
        results.push(json!({
            "series_id": sid,
            "series_title": title,
            "cover": https_url(item.get("coverWap")),
            "episode_count": num_or_zero(item.get("totalChapterNum")),
            "tags": tags,
            "source": "hema",
            "url": format!("https://www.kuaikaw.cn/drama/{book_id}"),
        }));
    }
    results
}

pub fn hema_build_detail(series_id: &str, props: &Value) -> Result<Value, String> {
    let parsed = hema_parse_id(series_id, false)?;
    let book_id = parsed["bookId"].as_str().unwrap_or("");
    let info = props.get("bookInfoVo").cloned().unwrap_or(Value::Null);
    let chapters = props.get("chapterList").and_then(Value::as_array).cloned();
    let has_chapters = chapters.is_some();
    if string_or_num(info.get("bookId")) != book_id || !has_chapters {
        return Err("河马返回的剧集与请求不一致".into());
    }
    let mut seen: Vec<String> = Vec::new();
    for episode in chapters.as_ref().unwrap() {
        let id = string_or_num(episode.get("chapterId"));
        let foreign = episode
            .get("bookId")
            .filter(|v| !v.is_null())
            .map(|v| string_or_num(Some(v)) != book_id)
            .unwrap_or(false);
        if !id_digits_1_30(&id) || seen.contains(&id) || foreign {
            return Err("河马分集数据异常，请稍后重试".into());
        }
        seen.push(id);
    }
    let series_title = {
        let t = text_value(info.get("bookName"));
        if t.is_empty() {
            "未命名短剧".into()
        } else {
            t
        }
    };
    let cover = https_url(info.get("coverWap"));
    let mut episodes: Vec<Value> = chapters
        .unwrap()
        .iter()
        .enumerate()
        .map(|(index, ep)| {
            let chapter_index = num_or_zero(ep.get("chapterIndex"));
            let idx = if chapter_index != 0 {
                chapter_index
            } else {
                (index + 1) as i64
            };
            let charge = string_or_num(ep.get("isCharge"));
            json!({
                "vid": format!("{series_id}:{}", string_or_num(ep.get("chapterId"))),
                "vid_index": idx,
                "title": text_value(ep.get("chapterName")),
                "series_id": series_id,
                "series_title": series_title,
                "cover": cover,
                "locked": charge != "0",
                "source": "hema",
            })
        })
        .collect();
    episodes.sort_by_key(|e| e["vid_index"].as_i64().unwrap_or(0));
    if episodes.is_empty() {
        return Err("河马分集列表为空".into());
    }
    Ok(json!({
        "series_id": series_id,
        "series_title": series_title,
        "cover": cover,
        "total": episodes.len(),
        "episodes": episodes,
        "source": "hema",
    }))
}

pub fn hema_play_result(series_id: &str, props: &Value, vid: &str) -> Value {
    let parsed = match hema_parse_id(vid, true) {
        Ok(v) => v,
        Err(e) => {
            return json!({"url": null, "spadeA": null, "codec": null, "source": "hema", "error": e})
        }
    };
    if parsed["seriesId"].as_str() != Some(series_id) {
        return json!({"url": null, "spadeA": null, "codec": null, "source": "hema", "error": "河马分集不属于当前剧集"});
    }
    let chapter_id = string_or_num(parsed.get("chapterId"));
    let Some(chapter) = props
        .get("chapterList")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|c| string_or_num(c.get("chapterId")) == chapter_id)
        })
    else {
        return json!({"url": null, "spadeA": null, "codec": null, "source": "hema", "error": "河马未找到该分集"});
    };
    if string_or_num(chapter.get("isCharge")) != "0" {
        let idx = num_or_zero(chapter.get("chapterIndex"));
        return json!({
            "url": null, "spadeA": null, "codec": null, "source": "hema", "locked": true,
            "error": format!("第 {} 集当前锁定，请在河马官方平台确认可看范围", if idx == 0 { String::new() } else { idx.to_string() }),
        });
    }
    let video = chapter.get("chapterVideoVo");
    let url = {
        let a = https_url(video.and_then(|v| v.get("mp4720p")));
        if a.is_empty() {
            https_url(video.and_then(|v| v.get("mp4")))
        } else {
            a
        }
    };
    if url.is_empty() {
        return json!({"url": null, "spadeA": null, "codec": null, "source": "hema", "error": "河马未提供有效 HTTPS 播放地址"});
    }
    json!({"url": url, "spadeA": null, "codec": "", "source": "hema"})
}

// ===== ReelShort =====

pub fn reelshort_parse_id(value: &str, episode: bool) -> Result<Value, String> {
    let parts: Vec<&str> = value.split(':').collect();
    let expected = if episode { 5 } else { 3 };
    if parts.first().copied() != Some("reelshort")
        || parts.len() != expected
        || !id_rs(parts[1])
        || !slug_ok(parts[2])
        || parts[2].len() > 200
        || (episode
            && (!Regex::new(r"^[1-9]\d{0,3}$").unwrap().is_match(parts[3]) || !id_rs(parts[4])))
    {
        return Err("ReelShort 剧集编号无效".into());
    }
    Ok(json!({
        "bookId": parts[1],
        "slug": parts[2],
        "number": parts.get(3).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0),
        "chapterId": parts.get(4).copied().unwrap_or(""),
        "seriesId": parts[..3].join(":"),
    }))
}

pub fn reelshort_resolve_series_id(value: &str) -> Result<String, String> {
    if value.starts_with("reelshort:") {
        return Ok(reelshort_parse_id(value, false)?["seriesId"]
            .as_str()
            .unwrap()
            .to_string());
    }
    let Ok(url) = Url::parse(value) else {
        return Err("ReelShort 分享链接无效".into());
    };
    let re = Regex::new(r"^/movie/([a-z0-9-]+)-([a-zA-Z0-9_]+)/?$").unwrap();
    let origin = format!("{}://{}", url.scheme(), url.host_str().unwrap_or(""));
    let Some(caps) = re.captures(url.path()) else {
        return Err("请输入 ReelShort 官网剧集链接".into());
    };
    if origin != "https://www.reelshort.com"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return Err("请输入 ReelShort 官网剧集链接".into());
    }
    let parsed = reelshort_parse_id(&format!("reelshort:{}:{}", &caps[2], &caps[1]), false)?;
    Ok(parsed["seriesId"].as_str().unwrap().to_string())
}

fn rs_media_url(value: Option<&Value>) -> String {
    let Some(s) = value.and_then(Value::as_str) else {
        return String::new();
    };
    if s.starts_with("https://") && is_public_media_url(s) {
        s.to_string()
    } else {
        String::new()
    }
}

fn rs_locked(item: &Value) -> bool {
    ["locked", "is_locked", "is_lock", "isCharge"]
        .iter()
        .any(|key| match item.get(*key) {
            Some(Value::Bool(true)) => true,
            Some(Value::Number(n)) => n.as_i64() == Some(1),
            Some(Value::String(s)) => s == "1",
            _ => false,
        })
}

pub fn reelshort_normalize_book(book: &Value) -> Option<Value> {
    let id = {
        let a = string_or_num(book.get("book_id"));
        if a.is_empty() {
            string_or_num(book.get("_id"))
        } else {
            a
        }
    };
    let title = text_value(book.get("book_title"));
    let path = slugify(&title);
    if !id_rs(&id) || title.is_empty() || !slug_ok(&path) || path.len() > 200 {
        return None;
    }
    Some(json!({
        "series_id": format!("reelshort:{id}:{path}"),
        "series_title": title,
        "cover": rs_media_url(book.get("book_pic")),
        "episode_count": num_or_zero(book.get("chapter_count")),
        "intro": text_value(book.get("special_desc")),
        "source": "reelshort",
        "url": format!("https://www.reelshort.com/movie/{path}-{id}"),
    }))
}

pub fn reelshort_page_result(
    books: &[Value],
    page: i64,
    genres: &[Value],
) -> Result<Value, String> {
    let mut seen: Vec<String> = Vec::new();
    let mut results = Vec::new();
    for book in books.iter().take(500) {
        if let Some(item) = reelshort_normalize_book(book) {
            let sid = item["series_id"].as_str().unwrap().to_string();
            if !seen.contains(&sid) {
                seen.push(sid);
                results.push(item);
            }
        }
    }
    if !books.is_empty() && results.is_empty() {
        return Err("ReelShort 片单缺少可用剧集编号，请等待适配".into());
    }
    Ok(json!({
        "success": true,
        "results": results,
        "page": page,
        "total": results.len(),
        "totalPages": if page == 1 { 1 } else { 0 },
        "hasMore": false,
        "nextPage": Value::Null,
        "genres": genres,
        "pageTitle": "ReelShort（海外）",
        "sourceUrl": "https://www.reelshort.com/",
    }))
}

pub fn reelshort_build_episode_list(series_id: &str, data: &Value) -> Result<Value, String> {
    let id = reelshort_parse_id(series_id, false)?;
    let book_id = id["bookId"].as_str().unwrap();
    let online = data.get("online_base").and_then(Value::as_array);
    let raw_id = {
        let a = string_or_num(data.get("book_id"));
        if a.is_empty() {
            string_or_num(data.get("_id"))
        } else {
            a
        }
    };
    if online.is_none()
        || data
            .get("online_base")
            .and_then(Value::as_array)
            .map(|a| a.len() > 10000)
            .unwrap_or(false)
        || (!raw_id.is_empty() && raw_id != book_id)
    {
        return Err("ReelShort 返回的剧集与请求不一致".into());
    }
    let series_title = text_value(data.get("book_title"));
    if series_title.is_empty() {
        return Err("ReelShort 缺少剧集标题，请等待适配".into());
    }
    let cover = rs_media_url(data.get("book_pic"));
    let mut seen: std::collections::HashMap<i64, String> = std::collections::HashMap::new();
    let mut episodes = Vec::new();
    for ep in online.unwrap() {
        let serial = match ep.get("serial_number").and_then(|v| match v {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }) {
            Some(n) if n.fract() == 0.0 && n > 0.0 && n <= 9999.0 => n as i64,
            _ => continue,
        };
        let chapter_id = string_or_num(ep.get("chapter_id"));
        if !id_rs(&chapter_id) {
            continue;
        }
        let vid = format!("{series_id}:{serial}:{chapter_id}");
        if let Some(existing) = seen.get(&serial) {
            if existing != &vid {
                return Err("ReelShort 分集编号冲突，请等待适配".into());
            }
            continue;
        }
        seen.insert(serial, vid.clone());
        let title = {
            let t = text_value(ep.get("chapter_name"));
            if t.is_empty() {
                format!("第 {serial} 集")
            } else {
                t
            }
        };
        episodes.push(json!({
            "vid": vid,
            "vid_index": serial,
            "title": title,
            "series_id": series_id,
            "series_title": series_title,
            "cover": cover,
            "locked": rs_locked(ep),
            "source": "reelshort",
        }));
    }
    episodes.sort_by_key(|e| e["vid_index"].as_i64().unwrap_or(0));
    if episodes.is_empty() {
        return Err("ReelShort 分集列表为空".into());
    }
    Ok(json!({
        "series_id": series_id,
        "series_title": series_title,
        "cover": cover,
        "intro": text_value(data.get("special_desc")),
        "total": episodes.len(),
        "episodes": episodes,
        "source": "reelshort",
    }))
}

pub fn reelshort_play_result(series_id: &str, vid: &str, episode_data: Option<&Value>) -> Value {
    let parsed = match reelshort_parse_id(vid, true) {
        Ok(v) => v,
        Err(e) => {
            return json!({"url": null, "source": "reelshort", "spadeA": null, "codec": null, "error": e})
        }
    };
    if !series_id.is_empty() && parsed["seriesId"].as_str() != Some(series_id) {
        return json!({"url": null, "source": "reelshort", "spadeA": null, "codec": null, "error": "ReelShort 分集不属于当前剧集"});
    }
    let Some(data) = episode_data else {
        return json!({"url": null, "source": "reelshort", "spadeA": null, "codec": null, "error": "ReelShort 未找到该分集"});
    };
    let number = parsed["number"].as_i64().unwrap_or(0);
    let chapter_id = parsed["chapterId"].as_str().unwrap();
    let serial_matches = data
        .get("serial_number")
        .map(|v| num_value(Some(v)) == Some(number as f64))
        .unwrap_or(false);
    let chapter_mismatch = data
        .get("chapter_id")
        .filter(|v| !v.is_null() && !string_or_num(Some(v)).is_empty())
        .map(|v| string_or_num(Some(v)) != chapter_id)
        .unwrap_or(false);
    if !serial_matches || chapter_mismatch {
        return json!({"url": null, "source": "reelshort", "spadeA": null, "codec": null, "error": "ReelShort 返回的分集与请求不一致"});
    }
    if rs_locked(data)
        || !data
            .get("video_url")
            .and_then(Value::as_str)
            .map(|s| !s.is_empty())
            .unwrap_or(false)
    {
        return json!({"url": null, "source": "reelshort", "locked": true, "error": "该集未提供公开播放地址，请在 ReelShort 官方平台确认观看权限"});
    }
    let url = rs_media_url(data.get("video_url"));
    let ext = {
        if url.is_empty() {
            None
        } else {
            Url::parse(&url).ok().and_then(|u| {
                let re = Regex::new(r"(?i)\.(mp4|m3u8)$").unwrap();
                re.captures(u.path()).map(|c| c[1].to_lowercase())
            })
        }
    };
    let Some(ext) = ext else {
        return json!({"url": null, "source": "reelshort", "spadeA": null, "codec": null, "error": "ReelShort 未提供可直接播放的 HTTPS MP4 或 M3U8 地址"});
    };
    json!({
        "url": url,
        "format": if ext == "m3u8" { "hls" } else { "mp4" },
        "source": "reelshort",
        "spadeA": null,
        "codec": "",
        "vid": vid,
        "userAgent": "Mozilla/5.0",
        "referer": "https://www.reelshort.com/",
    })
}

// ===== DramaBox =====

pub fn dramabox_parse_id(value: &str, episode: bool) -> Result<Value, String> {
    let parts: Vec<&str> = value.split(':').collect();
    let expected = if episode { 3 } else { 2 };
    if parts.first().copied() != Some("dramabox")
        || parts.len() != expected
        || !parts[1..].iter().all(|p| id_digits_1_24(p))
    {
        return Err("DramaBox 剧集编号无效".into());
    }
    Ok(json!({
        "bookId": parts[1],
        "chapterId": parts.get(2).copied().unwrap_or(""),
        "seriesId": parts[..2].join(":"),
    }))
}

pub fn dramabox_resolve_series_id(value: &str) -> Result<String, String> {
    if value.starts_with("dramabox:") {
        return Ok(dramabox_parse_id(value, false)?["seriesId"]
            .as_str()
            .unwrap()
            .to_string());
    }
    let Ok(url) = Url::parse(value) else {
        return Err("DramaBox 分享链接无效".into());
    };
    let re = Regex::new(r"^/(?:drama|movie)/(\d{1,24})(?:/|$)").unwrap();
    let host = url.host_str().unwrap_or("");
    if url.scheme() != "https"
        || !(host == "www.dramabox.com" || host == "www.dramaboxdb.com")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("请输入 DramaBox 英文官网剧集链接".into());
    }
    let Some(caps) = re.captures(url.path()) else {
        return Err("请输入 DramaBox 英文官网剧集链接".into());
    };
    Ok(format!("dramabox:{}", &caps[1]))
}

pub fn dramabox_normalize_book(book: &Value) -> Option<Value> {
    let book_id = string_or_num(book.get("bookId"));
    let name = {
        let a = text_value(book.get("bookName"));
        if a.is_empty() {
            text_value(book.get("name"))
        } else {
            a
        }
    };
    if !id_digits_1_24(&book_id) || name.is_empty() {
        return None;
    }
    let cover_raw = book
        .get("cover")
        .filter(|v| v.as_str().map(|s| !s.is_empty()).unwrap_or(false))
        .or_else(|| book.get("coverWap"));
    let cover = cover_raw
        .and_then(Value::as_str)
        .filter(|s| is_public_media_url(s))
        .unwrap_or("");
    let count_raw = book
        .get("chapterCount")
        .filter(|v| !v.is_null())
        .or_else(|| book.get("totalChapterNum"));
    Some(json!({
        "series_id": format!("dramabox:{book_id}"),
        "series_title": name,
        "cover": cover,
        "episode_count": num_or_zero(count_raw),
        "intro": text_value(book.get("introduction")),
        "source": "dramabox",
        "url": format!("https://www.dramabox.com/drama/{book_id}"),
    }))
}

pub fn dramabox_page_result(props: &Value, page: i64, pages_key: &str) -> Result<Value, String> {
    let pages = num_value(props.get(pages_key)).unwrap_or(f64::NAN);
    let list = props.get("bookList").and_then(Value::as_array);
    let page_no = num_value(props.get("pageNo"));
    if list.is_none()
        || list.map(|l| l.len() > 500).unwrap_or(false)
        || page_no != Some(page as f64)
        || !pages.is_finite()
        || pages.fract() != 0.0
        || pages < 0.0
    {
        return Err("DramaBox 官网分页与请求不一致".into());
    }
    let mut seen: Vec<String> = Vec::new();
    let mut results = Vec::new();
    for book in list.unwrap() {
        if let Some(item) = dramabox_normalize_book(book) {
            let sid = item["series_id"].as_str().unwrap().to_string();
            if !seen.contains(&sid) {
                seen.push(sid);
                results.push(item);
            }
        }
    }
    if !list.unwrap().is_empty() && results.is_empty() {
        return Err("DramaBox 未返回有效剧集".into());
    }
    let pages_i = pages as i64;
    let has_more = !results.is_empty() && page < pages_i;
    Ok(json!({
        "success": true,
        "results": results,
        "page": page,
        "total": num_or_zero(props.get("totalNum")),
        "totalPages": pages_i,
        "hasMore": has_more,
        "nextPage": if has_more { json!(page + 1) } else { Value::Null },
        "genres": [],
        "pageTitle": "DramaBox（海外）",
        "sourceUrl": "https://www.dramabox.com/browse",
    }))
}

pub fn dramabox_build_detail(series_id: &str, props: &Value) -> Result<Value, String> {
    let id = dramabox_parse_id(series_id, false)?;
    let book_id = id["bookId"].as_str().unwrap();
    let book_info = props.get("bookInfo").cloned().unwrap_or(Value::Null);
    let book = dramabox_normalize_book(&book_info)
        .filter(|b| b["series_id"].as_str() == Some(series_id))
        .ok_or_else(|| "DramaBox 返回的剧集或完整分集数量不一致".to_string())?;
    let chapters_val = props
        .get("chapterList")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let count = num_or_zero(
        book_info
            .get("chapterCount")
            .filter(|v| !v.is_null())
            .or_else(|| book_info.get("totalChapterNum")),
    );
    if chapters_val.is_empty() || chapters_val.len() > 10000 || count != chapters_val.len() as i64 {
        return Err("DramaBox 返回的剧集或完整分集数量不一致".into());
    }
    let mut sorted = chapters_val;
    sorted.sort_by(|a, b| {
        num_value(a.get("index"))
            .unwrap_or(0.0)
            .partial_cmp(&num_value(b.get("index")).unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut ids: Vec<String> = Vec::new();
    for (index, chapter) in sorted.iter().enumerate() {
        let cid = string_or_num(chapter.get("id"));
        let idx = num_value(chapter.get("index"));
        if !id_digits_1_24(&cid)
            || ids.contains(&cid)
            || idx
                .map(|v| v.fract() != 0.0 || v != index as f64)
                .unwrap_or(true)
        {
            return Err("DramaBox 分集编号重复或不连续".into());
        }
        ids.push(cid);
    }
    let series_title = book["series_title"].as_str().unwrap_or("").to_string();
    let cover = book["cover"].as_str().unwrap_or("").to_string();
    let mut episodes = Vec::new();
    for chapter in &sorted {
        let cid = string_or_num(chapter.get("id"));
        let idx = num_or_zero(chapter.get("index"));
        let title = {
            let t = text_value(chapter.get("name"));
            if t.is_empty() {
                format!("第 {} 集", idx + 1)
            } else {
                t
            }
        };
        let duration = num_value(chapter.get("duration")).unwrap_or(0.0) / 1000.0;
        episodes.push(json!({
            "vid": format!("{series_id}:{cid}"),
            "vid_index": idx + 1,
            "title": title,
            "series_id": series_id,
            "series_title": series_title,
            "cover": cover,
            "duration": if duration != 0.0 { json!(duration) } else { json!(0) },
            "locked": chapter.get("unlock").and_then(Value::as_bool) != Some(true),
            "source": "dramabox",
        }));
    }
    let mut out = book;
    out["total"] = json!(episodes.len());
    out["episodes"] = Value::Array(episodes);
    let _ = book_id;
    Ok(out)
}

pub fn dramabox_assert_media_url(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "DramaBox 片源地址无效".to_string())?;
    let host = url.host_str().unwrap_or("");
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !is_public_media_url(value)
        || !(host == "dramaboxdb.com" || host.ends_with(".dramaboxdb.com"))
    {
        return Err("DramaBox 片源必须来自官方 HTTPS CDN".into());
    }
    Ok(url)
}

pub fn dramabox_check_redirect(base_url: &str, location: &str) -> bool {
    let Ok(base) = Url::parse(base_url) else {
        return false;
    };
    let Ok(target) = base.join(location) else {
        return false;
    };
    dramabox_assert_media_url(target.as_str()).is_ok()
}

pub fn dramabox_play_result(
    series_id: &str,
    chapters: &[Value],
    chapter_id: &str,
    vid: &str,
    source_id: &str,
) -> Value {
    if let Err(e) = dramabox_parse_id(vid, true) {
        return json!({"url": null, "source": "dramabox", "spadeA": null, "codec": null, "error": e});
    }
    if !series_id.is_empty() && source_id != series_id {
        return json!({"url": null, "source": "dramabox", "spadeA": null, "codec": null, "error": "DramaBox 分集不属于当前剧集"});
    }
    let Some(chapter) = chapters
        .iter()
        .find(|c| string_or_num(c.get("id")) == chapter_id)
    else {
        return json!({"url": null, "source": "dramabox", "spadeA": null, "codec": null, "error": "DramaBox 未找到该分集"});
    };
    if chapter.get("unlock").and_then(Value::as_bool) != Some(true) {
        return json!({"url": null, "source": "dramabox", "locked": true, "error": "该集未公开解锁，请在 DramaBox 官方平台确认观看权限"});
    }
    let mp4 = chapter.get("mp4").and_then(Value::as_str).unwrap_or("");
    let url = match dramabox_assert_media_url(mp4) {
        Ok(u) => u,
        Err(e) => {
            return json!({"url": null, "source": "dramabox", "spadeA": null, "codec": null, "error": e})
        }
    };
    let flag = chapter
        .get("m3u8Flag")
        .map(|v| match v {
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
            Value::String(s) => !s.is_empty() && s != "0",
            _ => false,
        })
        .unwrap_or(false);
    if flag
        || !Regex::new(r"(?i)\.mp4$").unwrap().is_match(url.path())
        || Regex::new(r"(?i)encrypt").unwrap().is_match(url.path())
    {
        return json!({"url": null, "source": "dramabox", "spadeA": null, "codec": null, "error": "DramaBox 当前仅支持官方公开未加密 MP4"});
    }
    let duration = num_value(chapter.get("duration")).unwrap_or(0.0) / 1000.0;
    json!({
        "url": url.to_string(),
        "source": "dramabox",
        "format": "mp4",
        "spadeA": null,
        "codec": "",
        "vid": vid,
        "duration": if duration != 0.0 { json!(duration) } else { json!(0) },
        "userAgent": "Mozilla/5.0",
        "referer": "https://www.dramabox.com/",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_xifan_and_hema_identity_and_lists() {
        let id = xifan_parse_id("xifan:jiuzhou:253:9", true).unwrap();
        assert_eq!(id["seriesId"], "xifan:jiuzhou:253");
        assert_eq!(id["episodeId"], "9");
        assert!(xifan_parse_id("xifan:a:b:c:d", true).is_err());
        let result = json!({
            "hasMore": true,
            "elements": [{"contents": [
                {"duanjuVo": {"source": "jiuzhou", "duanjuId": "253", "title": "<b>天龙战神</b>", "coverImageUrl": "https://cdn.example.com/a.jpg", "total": "80", "categories": ["都市", "", "热血"]}},
                {"duanjuVo": {"source": "jiuzhou", "duanjuId": "253", "title": "重复"}}
            ]}]
        });
        let list = xifan_normalize_list(
            &result,
            1,
            &[json!({"slug": "1-a", "label": "都市", "categoryId": 1})],
        );
        assert_eq!(list["results"].as_array().unwrap().len(), 1);
        assert_eq!(list["results"][0]["series_title"], "天龙战神");
        assert_eq!(list["results"][0]["episode_count"], 80);
        assert_eq!(list["hasMore"], true);
        assert_eq!(list["genres"][0]["label"], "都市");

        assert_eq!(
            hema_parse_id("hema:123:456", true).unwrap()["seriesId"],
            "hema:123"
        );
        let props = json!({
            "bookInfoVo": {"bookId": "123", "bookName": "河马剧", "coverWap": "https://cdn.example.com/x.jpg"},
            "chapterList": [
                {"chapterId": "2", "chapterIndex": 2, "chapterName": "第二", "isCharge": "0", "bookId": 123, "chapterVideoVo": {"mp4": "https://cdn.example.com/2.mp4"}},
                {"chapterId": "1", "chapterIndex": 1, "chapterName": "第一", "isCharge": "1"}
            ]
        });
        let detail = hema_build_detail("hema:123", &props).unwrap();
        assert_eq!(detail["episodes"][0]["vid"], "hema:123:1");
        assert_eq!(detail["episodes"][0]["vid_index"], 1);
        assert_eq!(detail["episodes"][0]["locked"], true);
        assert_eq!(detail["episodes"][1]["vid_index"], 2);
        let play = hema_play_result("hema:123", &props, "hema:123:2");
        assert_eq!(play["url"], "https://cdn.example.com/2.mp4");
        assert_eq!(
            hema_play_result("hema:123", &props, "hema:123:1")["locked"],
            true
        );
        assert!(hema_build_detail("hema:999", &props).is_err());
    }

    #[test]
    fn reelshort_resolves_dedupes_and_guards_playback() {
        let sid = "reelshort:abc123:love-again";
        assert_eq!(
            reelshort_resolve_series_id("https://www.reelshort.com/movie/love-again-abc123")
                .unwrap(),
            sid
        );
        assert!(reelshort_resolve_series_id(
            "https://www.reelshort.com.evil.test/movie/love-again-abc123"
        )
        .is_err());
        let book = json!({"_id": "abc123", "book_title": "Love Again", "book_pic": "https://cdn.example.com/cover.jpg", "chapter_count": 2});
        let page = reelshort_page_result(&[book.clone(), book.clone()], 1, &[]).unwrap();
        assert_eq!(page["results"].as_array().unwrap().len(), 1);
        assert_eq!(page["results"][0]["series_id"], sid);
        assert_eq!(page["hasMore"], false);
        let data = json!({
            "book_title": "Love Again", "book_pic": "https://cdn.example.com/cover.jpg",
            "online_base": [
                {"serial_number": 1, "chapter_id": "chapter1"},
                {"serial_number": 2, "chapter_id": "chapter2", "is_locked": true}
            ]
        });
        let list = reelshort_build_episode_list(sid, &data).unwrap();
        assert_eq!(list["episodes"][0]["vid"], format!("{sid}:1:chapter1"));
        assert_eq!(list["episodes"][1]["locked"], true);
        let vid = format!("{sid}:1:chapter1");
        let playback = reelshort_play_result(
            sid,
            &vid,
            Some(
                &json!({"serial_number": 1, "chapter_id": "chapter1", "video_url": "https://cdn.example.com/episode.m3u8?token=temporary"}),
            ),
        );
        assert_eq!(playback["format"], "hls");
        assert_eq!(playback["referer"], "https://www.reelshort.com/");
        assert!(reelshort_play_result(sid, &vid, Some(&json!({"serial_number": 1, "chapter_id": "chapter1", "video_url": "http://127.0.0.1/video.mp4"})))["url"].is_null());
        assert_eq!(
            reelshort_play_result("reelshort:other:wrong", &vid, None)["error"],
            "ReelShort 分集不属于当前剧集"
        );
    }

    #[test]
    fn dramabox_validates_identity_chapters_and_media() {
        let sid = "dramabox:42000000481";
        let vid = format!("{sid}:700030540");
        assert_eq!(
            dramabox_resolve_series_id(
                "https://www.dramabox.com/drama/42000000481/love-you-to-death"
            )
            .unwrap(),
            sid
        );
        assert_eq!(
            dramabox_resolve_series_id("https://www.dramaboxdb.com/movie/42000000481/drama")
                .unwrap(),
            sid
        );
        assert!(
            dramabox_resolve_series_id("https://www.dramabox.com.evil.test/drama/42000000481")
                .is_err()
        );
        let book = json!({"bookId": "42000000481", "bookName": "Love You To Death", "chapterCount": 2, "cover": "https://img.dramaboxdb.com/cover.jpg"});
        let chapters = vec![
            json!({"id": "700030540", "index": 0, "name": "Episode 1", "unlock": true, "duration": 140681, "mp4": "https://hwztvideo.dramaboxdb.com/episode.mp4"}),
            json!({"id": "700030541", "index": 1, "name": "Episode 2", "unlock": false, "duration": 0, "mp4": "https://hwztvideo.dramaboxdb.com/preview.mp4"}),
        ];
        let props = json!({"bookInfo": book, "chapterList": chapters});
        let detail = dramabox_build_detail(sid, &props).unwrap();
        assert_eq!(detail["total"], 2);
        assert_eq!(detail["episodes"][0]["vid"], vid);
        assert_eq!(detail["episodes"][1]["locked"], true);
        assert_eq!(detail["episodes"][0]["duration"], 140.681);
        let play = dramabox_play_result(sid, &chapters, "700030540", &vid, sid);
        assert_eq!(play["url"], "https://hwztvideo.dramaboxdb.com/episode.mp4");
        let play2 = dramabox_play_result(
            sid,
            &chapters,
            "700030541",
            &format!("{sid}:700030541"),
            sid,
        );
        assert_eq!(play2["locked"], true);
        for bad in [
            "http://hwztvideo.dramaboxdb.com/a.mp4",
            "https://127.0.0.1/a.mp4",
            "https://dramaboxdb.com.evil.test/a.mp4",
            "https://u:p@hwztvideo.dramaboxdb.com/a.mp4",
        ] {
            assert!(dramabox_assert_media_url(bad).is_err());
        }
        assert!(
            dramabox_check_redirect(
                "https://hwztvideo.dramaboxdb.com/a.mp4",
                "http://127.0.0.1/private"
            ) == false
        );
        let mut truncated = props.clone();
        truncated["chapterList"] = json!([chapters[0].clone()]);
        assert!(dramabox_build_detail(sid, &truncated).is_err());
        let mut dup = props.clone();
        dup["chapterList"] = json!([chapters[0].clone(), chapters[0].clone()]);
        assert!(dramabox_build_detail(sid, &dup).is_err());
    }
}
