//! Official site catalog parsing compatible with `src/native/catalog.js`.

use crate::cover::normalize_cover_url;
use regex::Regex;
use serde_json::{json, Value};

pub const SITE: &str = "https://hongguoduanju.com";

pub fn read_router_data(html: &str) -> Result<Value, String> {
    let re = Regex::new(r"(?:window\.)?_ROUTER_DATA\s*=\s*(\{)").unwrap();
    let Some(caps) = re.captures(html) else {
        return Err("来源页面未返回目录数据，请重试或打开来源页面".to_string());
    };
    let whole = caps.get(0).unwrap();
    let start = whole.end() - 1;
    let bytes = html.as_bytes();
    let mut depth = 0i32;
    let mut quoted = false;
    let mut escaped = false;
    let mut end_index: Option<usize> = None;
    for (i, &byte) in bytes.iter().enumerate().skip(start) {
        if quoted {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                quoted = false;
            }
        } else if byte == b'"' {
            quoted = true;
        } else if byte == b'{' {
            depth += 1;
        } else if byte == b'}' {
            depth -= 1;
            if depth == 0 {
                end_index = Some(i);
                break;
            }
        }
    }
    let Some(end) = end_index else {
        return Err("来源目录数据不完整，请重试".to_string());
    };
    serde_json::from_str(&html[start..=end]).map_err(|_| "来源目录数据不完整，请重试".to_string())
}

pub fn loader_data_values(router: &Value) -> Vec<&Value> {
    router
        .get("loaderData")
        .and_then(Value::as_object)
        .map(|map| map.values().collect())
        .unwrap_or_default()
}

pub fn public_metadata(item: &Value) -> Value {
    let episode_label: String = item
        .get("episode_right_text")
        .and_then(Value::as_str)
        .map(|s| s.trim().chars().take(80).collect())
        .unwrap_or_default();
    let done_re = Regex::new(r"^(?:全\s*\d+\s*集|已完结|完结)$").unwrap();
    let ongoing_re = Regex::new(r"连载|更新至\s*\d+\s*集").unwrap();
    let completion_status = if done_re.is_match(&episode_label) {
        "completed"
    } else if ongoing_re.is_match(&episode_label) {
        "ongoing"
    } else {
        "unknown"
    };
    let raw = item
        .get("first_visible_time")
        .and_then(|v| match v {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        })
        .unwrap_or(f64::NAN);
    let timestamp = if raw < 1e12 { raw * 1000.0 } else { raw };
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0);
    let published_at = if timestamp.is_finite() && timestamp > 0.0 && timestamp <= now_ms {
        let rounded = timestamp.round();
        if rounded <= i64::MAX as f64 {
            json!(rounded as i64)
        } else {
            json!(rounded)
        }
    } else {
        Value::Null
    };
    json!({
        "episode_label": episode_label,
        "completion_status": completion_status,
        "published_at": published_at,
    })
}

fn num_or_null(value: Option<&Value>) -> Value {
    match value {
        Some(Value::Number(n)) => Value::Number(n.clone()),
        Some(Value::String(s)) if !s.trim().is_empty() => {
            let trimmed = s.trim();
            if let Ok(n) = trimmed.parse::<i64>() {
                json!(n)
            } else if let Ok(f) = trimmed.parse::<f64>() {
                if f.is_finite() {
                    json!(f)
                } else {
                    Value::Null
                }
            } else {
                Value::Null
            }
        }
        _ => Value::Null,
    }
}

fn parse_catalog_inner(
    html: &str,
    category: &str,
    _page: i64,
    source_url: &str,
) -> Result<Value, String> {
    let router = read_router_data(html)?;
    let data = loader_data_values(&router)
        .into_iter()
        .find(|value| {
            value
                .get("categoryRoute")
                .and_then(|r| r.get("contentType"))
                .and_then(Value::as_str)
                == Some(category)
        })
        .ok_or_else(|| "来源目录暂不可用，请重试或打开来源页面".to_string())?;
    if data.get("isSuccess").and_then(Value::as_bool) == Some(false) {
        return Err("来源目录暂不可用，请重试或打开来源页面".to_string());
    }
    let Some(list) = data.get("recommendList").and_then(Value::as_array) else {
        return Err("来源目录暂不可用，请重试或打开来源页面".to_string());
    };
    let page_title = data
        .get("seo")
        .and_then(|s| s.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if category == "comic" {
        return Ok(json!({
            "success": true,
            "results": [],
            "page": 1,
            "total": 0,
            "totalPages": 0,
            "genres": [],
            "pageTitle": page_title,
            "sourceUrl": source_url,
            "unsupported": true,
            "emptyMessage": "漫画属于图文阅读，暂不支持视频播放或下载；请切换「漫剧」或打开来源页面阅读。",
        }));
    }
    let mut seen = Vec::new();
    let mut results = Vec::new();
    for item in list {
        let sid = match item.get("series_id") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => continue,
        };
        if sid.len() < 6 || !sid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let title = item
            .get("series_name")
            .and_then(Value::as_str)
            .unwrap_or("");
        if title.trim().is_empty() || seen.contains(&sid) {
            continue;
        }
        seen.push(sid.clone());
        let cover_raw = ["series_cover", "thumb_url", "cover", "pic"]
            .iter()
            .find_map(|k| item.get(*k).and_then(Value::as_str))
            .unwrap_or("");
        let first_category = item
            .get("category_list")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|c| c.get("name").or(Some(c)))
            .and_then(Value::as_str)
            .or_else(|| item.get("category").and_then(Value::as_str))
            .unwrap_or("");
        let meta = public_metadata(item);
        results.push(json!({
            "series_id": sid,
            "series_title": title.trim(),
            "cover": normalize_cover_url(cover_raw),
            "category": first_category,
            "episode_label": meta["episode_label"],
            "completion_status": meta["completion_status"],
            "published_at": meta["published_at"],
            "total_episodes": num_or_null(item.get("series_total")) ,
        }));
    }
    let pagination = data.get("pagination").cloned().unwrap_or(Value::Null);
    let current_page = pagination
        .get("pageNum")
        .and_then(|v| v.as_i64())
        .unwrap_or(_page);
    let total = pagination
        .get("total")
        .and_then(|v| v.as_i64())
        .unwrap_or(results.len() as i64);
    let total_pages = pagination
        .get("totalPages")
        .and_then(|v| v.as_i64())
        .unwrap_or(1);
    let mut genres = Vec::new();
    if let Some(genre_list) = data
        .get("categoryList")
        .and_then(Value::as_array)
        .or_else(|| data.get("genres").and_then(Value::as_array))
    {
        for genre in genre_list {
            if let Some(id) = genre.get("id").or_else(|| genre.get("genre")) {
                let name = genre
                    .get("name")
                    .or_else(|| genre.get("label"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !name.is_empty() {
                    genres.push(json!({"id": id, "name": name}));
                }
            }
        }
    }
    Ok(json!({
        "success": true,
        "results": results,
        "page": current_page,
        "total": total,
        "totalPages": total_pages,
        "genres": genres,
        "pageTitle": page_title,
        "sourceUrl": source_url,
    }))
}

pub fn parse_catalog(
    html: &str,
    category: &str,
    page: i64,
    source_url: &str,
) -> Result<Value, String> {
    parse_catalog_inner(html, category, page, source_url)
}

pub fn parse_ranking(
    html: &str,
    category: &str,
    page: i64,
    source_url: &str,
) -> Result<Value, String> {
    // Ranking pages share the router-data path when available; otherwise parse articles.
    if let Ok(data) = parse_catalog_inner(html, category, page, source_url) {
        if data
            .get("results")
            .and_then(Value::as_array)
            .map(|a| !a.is_empty())
            .unwrap_or(false)
        {
            return Ok(data);
        }
    }
    let re_article = Regex::new(r"(?is)<article\b[^>]*>([\s\S]*?)</article>").unwrap();
    let re_heading =
        Regex::new(r#"(?is)<h2\b[^>]*\bid=["']rank-title-(\d+)["'][^>]*>([\s\S]*?)</h2>"#).unwrap();
    let re_cover = Regex::new(r#"(?is)<img\b[^>]*\bsrc=(?:"([^"]*)"|'([^']*)')"#).unwrap();
    let re_tags =
        Regex::new(r#"(?is)<p\b[^>]*class=["'][^"']*pc-categories-[^"']*["'][^>]*>([\s\S]*?)</p>"#)
            .unwrap();
    let re_span = Regex::new(r"(?is)<span\b[^>]*>([\s\S]*?)</span>").unwrap();
    let re_rank = Regex::new(r"(?is)<span\b[^>]*>\s*(\d+)\s*</span>").unwrap();
    let re_heat = Regex::new(r"[\d.,]+\s*[万亿]?\s*热度").unwrap();
    let strip = Regex::new(r"<[^>]*>").unwrap();
    let ws = Regex::new(r"\s+").unwrap();
    let text = |s: &str| {
        ws.replace_all(&strip.replace_all(s, " "), " ")
            .trim()
            .to_string()
    };
    let decode_html = |s: &str| {
        s.replace("&amp;", "&")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
    };
    let mut results = Vec::new();
    for caps in re_article.captures_iter(html) {
        let article = &caps[1];
        let Some(heading) = re_heading.captures(article) else {
            continue;
        };
        let sid = heading[1].to_string();
        if !article.contains(&format!("/detail?series_id={sid}")) {
            continue;
        }
        let cover = re_cover
            .captures(article)
            .map(|c| {
                decode_html(
                    c.get(1)
                        .or_else(|| c.get(2))
                        .map(|m| m.as_str())
                        .unwrap_or(""),
                )
            })
            .unwrap_or_default();
        let tags: Vec<String> = re_tags
            .captures(article)
            .map(|c| {
                re_span
                    .captures_iter(&c[1])
                    .map(|m| text(&m[1]))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let rank = re_rank.captures(article).map(|c| c[1].to_string());
        let body_text = text(article);
        let heat = re_heat
            .find(&body_text)
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        let mut item = json!({
            "seriesId": sid,
            "title": text(&heading[2]),
            "heatText": heat,
            "cover": normalize_cover_url(&cover),
            "tags": tags,
        });
        if let Some(r) = rank {
            item["rank"] = json!(r);
        }
        results.push(item);
    }
    if results.is_empty() {
        return Err("来源榜单暂不可用，请重试或打开来源页面".to_string());
    }
    let nav_re =
        Regex::new(r#"(?is)<nav\b[^>]*aria-label=["']榜单分页["'][^>]*>([\s\S]*?)</nav>"#).unwrap();
    let nav = nav_re
        .captures(html)
        .map(|c| c[1].to_string())
        .unwrap_or_default();
    let current_re = Regex::new(r#"(?is)aria-current=["']page["'][^>]*>(\d+)"#).unwrap();
    let current = current_re
        .captures(&nav)
        .and_then(|c| c[1].parse::<i64>().ok())
        .unwrap_or(page);
    let re_href = Regex::new(r#"(?is)href=["']([^"']+)["']"#).unwrap();
    let mut pages = Vec::new();
    for caps in re_href.captures_iter(&nav) {
        if let Ok(url) = url::Url::parse(&decode_html(&caps[1]))
            .or_else(|_| url::Url::parse(SITE).and_then(|base| base.join(&decode_html(&caps[1]))))
        {
            if url.origin().ascii_serialization() == SITE
                && url.path() == format!("/rank/{category}")
            {
                let page_num = url
                    .query_pairs()
                    .find(|(k, _)| k == "page")
                    .and_then(|(_, v)| v.parse::<i64>().ok())
                    .unwrap_or(1);
                pages.push(page_num);
            }
        }
    }
    let max_pages = pages.into_iter().max().unwrap_or(1).max(current);
    let title_re = Regex::new(r"(?is)<title\b[^>]*>([\s\S]*?)</title>").unwrap();
    let title = title_re
        .captures(html)
        .map(|c| text(&c[1]))
        .unwrap_or_default();
    Ok(json!({
        "success": true,
        "results": results,
        "page": current,
        "total": 0,
        "totalPages": max_pages,
        "genres": [],
        "pageTitle": title,
        "sourceUrl": source_url,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_router_data_with_nested_objects_and_strings() {
        let html =
            r#"<script>window._ROUTER_DATA = {"loaderData":{"x":{"title":"a } b { c"}}}}</script>"#;
        let data = read_router_data(html).unwrap();
        assert_eq!(data["loaderData"]["x"]["title"], "a } b { c");
        assert!(read_router_data("<html></html>")
            .unwrap_err()
            .contains("未返回目录数据"));
        assert!(read_router_data("window._ROUTER_DATA = {\"a\": 1")
            .unwrap_err()
            .contains("不完整"));
    }

    #[test]
    fn parses_catalog_and_comic_unsupported() {
        let html = format!(
            "window._ROUTER_DATA={}",
            json!({"loaderData": {"cat": {
                "isSuccess": true,
                "categoryRoute": {"contentType": "real-drama"},
                "recommendList": [
                    {"series_id": "7412345678901234567", "series_name": "好剧", "series_cover": "https://p3-novel.byteimg.com/novel-pic/a~tplv-x.heic", "episode_right_text": "全 80 集", "first_visible_time": 1700000000},
                    {"series_id": "7412345678901234567", "series_name": "重复", "series_cover": ""},
                    {"series_id": "123", "series_name": "bad", "series_cover": ""}
                ],
                "pagination": {"pageNum": 2, "total": 1, "totalPages": 3},
                "seo": {"title": "目录"}
            }}})
        );
        let parsed = parse_catalog(
            &html,
            "real-drama",
            2,
            "https://hongguoduanju.com/category/real-drama?page=2",
        )
        .unwrap();
        assert_eq!(parsed["success"], true);
        assert_eq!(parsed["results"].as_array().unwrap().len(), 1);
        assert_eq!(
            parsed["results"][0]["cover"],
            "https://p3-novel.byteimg.com/novel-pic/a~tplv-shrink:640:0.image"
        );
        assert_eq!(parsed["results"][0]["completion_status"], "completed");
        assert_eq!(parsed["results"][0]["published_at"], 1700000000000i64);

        let comic_html = format!(
            "window._ROUTER_DATA={}",
            json!({"loaderData": {"cat": {"categoryRoute": {"contentType": "comic"}, "recommendList": []}}})
        );
        let comic = parse_catalog(&comic_html, "comic", 1, "x").unwrap();
        assert_eq!(comic["unsupported"], true);
        assert_eq!(comic["results"].as_array().unwrap().len(), 0);
        assert!(
            public_metadata(&json!({"episode_right_text": "连载"}))["completion_status"]
                == "ongoing"
        );
    }
}
