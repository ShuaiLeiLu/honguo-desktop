//! Public details/comments parsing and episode comments compatible with
//! `src/native/public-details.js` and `src/native/episode-comments.js`.

use crate::catalog::{loader_data_values, public_metadata, read_router_data, SITE};
use crate::cover::normalize_cover_url;
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const EPISODE_COMMENTS_NOTICE: &str =
    "官网仅提供本集部分评论，暂未提供可用的公开翻页接口；更多评论请到红果短剧 App 查看。";

fn count_value(value: Option<&Value>) -> Value {
    let num = match value {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => {
            if s.trim().is_empty() {
                None
            } else {
                s.trim().parse::<f64>().ok()
            }
        }
        _ => None,
    };
    match num {
        Some(n) if n.is_finite() && n >= 0.0 => {
            if n.fract() == 0.0 && n <= i64::MAX as f64 {
                json!(n as i64)
            } else {
                json!(n)
            }
        }
        _ => Value::Null,
    }
}

fn count_f64(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite() && *v >= 0.0),
        Some(Value::String(s)) if !s.trim().is_empty() => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0),
        _ => None,
    }
}

fn value_to_text(value: Option<&Value>) -> String {
    match value {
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

fn digits_5_30(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if (5..=30).contains(&trimmed.len()) && trimmed.chars().all(|c| c.is_ascii_digit()) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn timestamp_ms(created: Option<&Value>) -> Value {
    match count_f64(created) {
        Some(v) if v > 0.0 => {
            let ms = if v < 1e12 { v * 1000.0 } else { v };
            json!(ms.round() as i64)
        }
        _ => Value::Null,
    }
}

pub fn reviews(value: Option<&Value>, max: usize) -> Value {
    let Some(obj) = value.and_then(Value::as_object) else {
        return json!({"total": Value::Null, "items": []});
    };
    let total = count_value(obj.get("total_count"));
    let raw_items = obj
        .get("reviews")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut items = Vec::new();
    for item in raw_items {
        let Some(content) = item.get("content").and_then(Value::as_str) else {
            continue;
        };
        if content.trim().is_empty() {
            continue;
        }
        if items.len() >= max {
            break;
        }
        let created = count_value(item.get("create_time"));
        let comment_id = digits_5_30(&value_to_text(
            item.get("comment_id")
                .filter(|v| !v.is_null())
                .or_else(|| item.get("id")),
        ));
        let user_id = digits_5_30(&value_to_text(
            item.get("user_id")
                .filter(|v| !v.is_null())
                .or_else(|| item.get("author_id")),
        ));
        let author = item
            .get("user_name")
            .and_then(Value::as_str)
            .map(|s| s.chars().take(200).collect::<String>())
            .unwrap_or_default();
        let avatar = normalize_cover_url(
            item.get("user_avatar")
                .and_then(Value::as_str)
                .map(|s| s.chars().take(4096).collect::<String>())
                .unwrap_or_default()
                .as_str(),
        );
        let content_trimmed: String = content.chars().take(20000).collect();
        let created_at = timestamp_ms(item.get("create_time"));
        let _ = created;
        let mut out = json!({
            "author": author,
            "avatar": avatar,
            "content": content_trimmed,
            "created_at": created_at,
            "likes": count_value(item.get("digg_count")),
            "rating": count_value(item.get("rating")),
        });
        if let Some(id) = comment_id {
            out["comment_id"] = json!(id);
        }
        if let Some(id) = user_id {
            out["user_id"] = json!(id);
        }
        items.push(out);
    }
    json!({"total": total, "items": items})
}

pub fn parse_public_details(
    html: &str,
    series_id: &str,
    vid: &str,
    reviews_limit: usize,
) -> Result<Value, String> {
    let router = read_router_data(html)?;
    let data = loader_data_values(&router)
        .into_iter()
        .find(|value| {
            value.get("seriesDetail").is_some()
                && value.get("isSuccess").and_then(Value::as_bool) != Some(false)
        })
        .ok_or_else(|| "来源页面未返回公开剧集信息".to_string())?;
    let detail = data.get("seriesDetail").cloned().unwrap_or(Value::Null);
    if value_to_text(detail.get("series_id")) != series_id {
        return Err("来源页面剧集不匹配".to_string());
    }
    if !vid.is_empty() && value_to_text(data.get("vid")) != vid {
        return Err("来源页面分集不匹配".to_string());
    }
    let social = data
        .get("seriesSocialInfo")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let meta = public_metadata(&detail);
    let description = detail
        .get("series_intro")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let cover = normalize_cover_url(
        detail
            .get("series_cover")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let episode_reviews = if !vid.is_empty() {
        reviews(
            data.get("episodeSocialInfo").and_then(|s| s.get("reviews")),
            reviews_limit,
        )
    } else {
        Value::Null
    };
    let episode_like_count = if !vid.is_empty() {
        count_value(
            data.get("episodeSocialInfo")
                .and_then(|s| s.get("episode_like_count")),
        )
    } else {
        Value::Null
    };
    let source_url = if !vid.is_empty() {
        format!("{SITE}/player/{series_id}/{vid}")
    } else {
        format!("{SITE}/detail?series_id={series_id}")
    };
    Ok(json!({
        "success": true,
        "series_id": series_id,
        "episode_id": if vid.is_empty() { Value::Null } else { json!(vid) },
        "episode_label": meta["episode_label"],
        "completion_status": meta["completion_status"],
        "published_at": meta["published_at"],
        "description": description,
        "cover": cover,
        "rating": count_value(social.get("rating")),
        "rating_count": count_value(social.get("rating_count")),
        "like_count": count_value(social.get("series_like_count")),
        "favorite_count": count_value(social.get("series_favorite_count")),
        "reviews": reviews(social.get("reviews"), reviews_limit),
        "episode_reviews": episode_reviews,
        "episode_like_count": episode_like_count,
        "sourceUrl": source_url,
    }))
}

pub fn parse_app_comment_list(payload: &Value, max: usize) -> Value {
    let data = payload
        .get("data")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let list = data
        .get("data_list")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let total = count_value(data.get("common_list_info").and_then(|v| v.get("total")));
    let mut items = Vec::new();
    for row in list {
        let Some(comment) = row.get("comment").filter(|v| v.is_object()) else {
            continue;
        };
        let common = comment
            .get("common")
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        if let Some(status) = common.get("status") {
            if value_to_text(Some(status)) != "1" {
                continue;
            }
        }
        let text = common
            .get("content")
            .and_then(|c| c.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if text.is_empty() {
            continue;
        }
        let user_info = common
            .get("user_info")
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        let base = user_info
            .get("base_info")
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        let stat = comment
            .get("stat")
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        let created = count_value(
            common
                .get("create_timestamp")
                .filter(|v| !v.is_null())
                .or_else(|| common.get("create_time")),
        );
        let comment_id = digits_5_30(&value_to_text(comment.get("comment_id")));
        let user_id = digits_5_30(&value_to_text(
            user_info
                .get("user_id")
                .filter(|v| !v.is_null())
                .or_else(|| base.get("user_id")),
        ));
        let author = base
            .get("user_name")
            .and_then(Value::as_str)
            .map(|s| s.chars().take(200).collect::<String>())
            .unwrap_or_default();
        let avatar_src = base
            .get("user_avatar")
            .filter(|v| v.is_string() && !v.as_str().unwrap_or("").is_empty())
            .or_else(|| base.get("expand_user_avatar"));
        let avatar = normalize_cover_url(
            avatar_src
                .and_then(Value::as_str)
                .map(|s| s.chars().take(4096).collect::<String>())
                .unwrap_or_default()
                .as_str(),
        );
        let reply_count = count_f64(stat.get("reply_count")).unwrap_or(0.0);
        let mut out = json!({
            "author": author,
            "avatar": avatar,
            "content": text.chars().take(20000).collect::<String>(),
            "created_at": if created.is_null() { Value::Null } else { timestamp_ms(Some(&created)) },
            "likes": count_value(stat.get("digg_count")),
            "rating": Value::Null,
            "reply_count": json!(reply_count as i64),
        });
        if let Some(id) = comment_id {
            out["comment_id"] = json!(id);
        }
        if let Some(id) = user_id {
            out["user_id"] = json!(id);
        }
        items.push(out);
        if items.len() >= max {
            break;
        }
    }
    let total_out = if total.is_null() {
        json!(items.len())
    } else {
        total
    };
    json!({"total": total_out, "items": items})
}

pub fn episode_comment_id(series_id: &str, episode_id: &str, review: &Value) -> String {
    let payload = json!([
        series_id,
        episode_id,
        review.get("author").cloned().unwrap_or(Value::Null),
        review.get("created_at").cloned().unwrap_or(Value::Null),
        review.get("content").cloned().unwrap_or(Value::Null),
    ]);
    let text = serde_json::to_string(&payload).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    format!("{:x}", hasher.finalize())
}

pub fn build_episode_comments_response(
    series_id: &str,
    episode_id: &str,
    details: &Value,
    limit: usize,
) -> Value {
    if details.get("success").and_then(Value::as_bool) != Some(true) {
        return details.clone();
    }
    let mut seen: Vec<String> = Vec::new();
    let mut items: Vec<Value> = Vec::new();
    if let Some(review_items) = details
        .get("episode_reviews")
        .and_then(|r| r.get("items"))
        .and_then(Value::as_array)
    {
        for review in review_items {
            let id = episode_comment_id(series_id, episode_id, review);
            if seen.contains(&id) {
                continue;
            }
            seen.push(id.clone());
            items.push(json!({
                "id": id,
                "content": review.get("content").cloned().unwrap_or(Value::Null),
            }));
            if items.len() >= limit {
                break;
            }
        }
    }
    let total = details
        .get("episode_reviews")
        .and_then(|r| r.get("total"))
        .cloned()
        .unwrap_or(Value::Null);
    json!({
        "success": true,
        "series_id": series_id,
        "episode_id": episode_id,
        "items": items,
        "next_cursor": Value::Null,
        "has_more": false,
        "total": total,
        "source_limited": true,
        "notice": EPISODE_COMMENTS_NOTICE,
    })
}

pub enum FetchError {
    Status(u16, Option<String>),
    Timeout,
    Network(String),
}

pub struct FetchResponse {
    pub status: u16,
    pub location: Option<String>,
    pub body: String,
}

pub fn validate_episode_comments_options(
    options: Option<&Value>,
) -> Result<(String, String, usize), Value> {
    let Some(obj) = options.and_then(Value::as_object) else {
        return Err(json!({"success": false, "error": "评论请求无效"}));
    };
    let series_id = obj.get("seriesId").and_then(Value::as_str).unwrap_or("");
    let episode_id = obj.get("episodeId").and_then(Value::as_str).unwrap_or("");
    let limit = obj
        .get("limit")
        .map(|v| match v {
            Value::Number(n) => n.as_i64(),
            _ => None,
        })
        .unwrap_or(Some(30));
    let sid_ok =
        (6..=30).contains(&series_id.len()) && series_id.chars().all(|c| c.is_ascii_digit());
    let vid_ok =
        (6..=30).contains(&episode_id.len()) && episode_id.chars().all(|c| c.is_ascii_digit());
    let limit_ok = matches!(limit, Some(l) if (1..=30).contains(&l));
    if !sid_ok || !vid_ok || !limit_ok {
        return Err(json!({"success": false, "error": "评论请求编号或条数无效"}));
    }
    if obj.get("cursor").map(|v| !v.is_null()).unwrap_or(false) {
        return Err(json!({
            "success": false,
            "source_limited": true,
            "error": EPISODE_COMMENTS_NOTICE,
        }));
    }
    Ok((
        series_id.to_string(),
        episode_id.to_string(),
        limit.unwrap() as usize,
    ))
}

pub fn fetch_episode_comments_with<F>(options: Option<&Value>, mut fetch_details: F) -> Value
where
    F: FnMut(&str, &str) -> Value,
{
    let (series_id, episode_id, limit) = match validate_episode_comments_options(options) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let details = fetch_details(&series_id, &episode_id);
    build_episode_comments_response(&series_id, &episode_id, &details, limit)
}

pub fn is_locked_redirect(series_id: &str, vid: &str, location: &str) -> bool {
    let Ok(redirect) = url::Url::parse(SITE).and_then(|base| base.join(location)) else {
        return false;
    };
    if redirect.origin().ascii_serialization() != SITE
        || !redirect.username().is_empty()
        || redirect.password().is_some()
    {
        return false;
    }
    let re = Regex::new(&format!(r"^/player/{series_id}/\d{{6,30}}$")).unwrap();
    let locked = redirect
        .query_pairs()
        .find(|(k, _)| k == "pc_locked_episode")
        .map(|(_, v)| v.to_string())
        .unwrap_or_default();
    re.is_match(redirect.path()) && locked == vid
}

pub fn locked_episode_response(series_id: &str, vid: &str) -> Value {
    json!({
        "success": false,
        "sourceUrl": format!("{SITE}/player/{series_id}/{vid}"),
        "source_limited": true,
        "code": "EPISODE_COMMENTS_UNAVAILABLE",
        "error": "官网未开放本集评论，请到红果短剧 App 查看。",
    })
}

pub fn sanitized_error_message(message: &str) -> String {
    let url_re = Regex::new(r"(?i)https?://\S+").unwrap();
    let header_re = Regex::new(r"(?i)(?:cookie|authorization|x-tt-token)\s*:\s*[^\r\n]+").unwrap();
    let first = url_re.replace_all(message, "[地址]");
    let second = header_re.replace_all(&first, "[已隐藏]");
    second.chars().take(160).collect()
}

pub fn parse_public_details_retry<F>(
    series_id: &str,
    vid: &str,
    reviews_limit: usize,
    mut fetch_once: F,
) -> Result<Value, String>
where
    F: FnMut(&str) -> Result<String, String>,
{
    let url = if vid.is_empty() {
        format!("{SITE}/detail?series_id={series_id}")
    } else {
        format!("{SITE}/player/{series_id}/{vid}")
    };
    let missing_re = Regex::new(r"来源页面未返回目录数据|来源目录数据不完整").unwrap();
    let mut last_err = String::new();
    for attempt in 0..2 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(350));
        }
        let html = fetch_once(&url)?;
        match parse_public_details(&html, series_id, vid, reviews_limit) {
            Ok(data) => return Ok(data),
            Err(err) => {
                if !missing_re.is_match(&err) {
                    return Err(err);
                }
                last_err = err;
            }
        }
    }
    if !vid.is_empty() && missing_re.is_match(&last_err) {
        let fallback_url = format!("{SITE}/detail?series_id={series_id}");
        let html = fetch_once(&fallback_url)?;
        let mut fallback = parse_public_details(&html, series_id, "", reviews_limit)?;
        fallback["episode_id"] = json!(vid);
        fallback["episode_reviews"] = fallback["reviews"].clone();
        return Ok(fallback);
    }
    Err(last_err)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SID: &str = "7503745441910017049";
    const VID: &str = "7503780574541122622";

    fn html(series_id: &str, vid: &str) -> String {
        let reviews: Vec<Value> = (0..1200)
            .map(|i| json!({"content": format!("评{i}"), "user_name": format!("u{i}"), "create_time": "123", "digg_count": "2", "rating": 5}))
            .collect();
        format!(
            "window._ROUTER_DATA={}",
            json!({"loaderData": {"detail": {
                "seriesDetail": {"series_id": series_id},
                "vid": vid,
                "seriesSocialInfo": {"reviews": {"total_count": "15536", "reviews": reviews}},
                "episodeSocialInfo": {"reviews": {"total_count": "15536", "reviews": reviews}}
            }}})
        )
    }

    #[test]
    fn public_details_limits_default_50_and_export_1000() {
        let small = parse_public_details(&html(SID, VID), SID, VID, 50).unwrap();
        assert_eq!(small["reviews"]["items"].as_array().unwrap().len(), 50);
        assert_eq!(
            small["episode_reviews"]["items"].as_array().unwrap().len(),
            50
        );
        let big = parse_public_details(&html(SID, VID), SID, VID, 1000).unwrap();
        assert_eq!(big["reviews"]["items"].as_array().unwrap().len(), 1000);
        assert_eq!(big["reviews"]["total"], 15536);
        assert_eq!(
            big["reviews"]["items"][0],
            json!({
                "author": "u0", "avatar": "", "content": "评0", "created_at": 123000, "likes": 2, "rating": 5
            })
        );
        assert!(parse_public_details(&html(SID, VID), "1234567", "", 50)
            .unwrap_err()
            .contains("剧集不匹配"));
        assert!(parse_public_details(&html(SID, VID), SID, "1234567", 50)
            .unwrap_err()
            .contains("分集不匹配"));
    }

    #[test]
    fn episode_comments_validate_hash_dedupe_and_isolate() {
        for invalid in [
            json!(null),
            json!({}),
            json!({"seriesId": SID, "episodeId": "../other"}),
            json!({"seriesId": SID, "episodeId": VID, "cursor": "next"}),
            json!({"seriesId": SID, "episodeId": VID, "limit": 0}),
            json!({"seriesId": SID, "episodeId": VID, "limit": 31}),
        ] {
            assert_eq!(
                validate_episode_comments_options(Some(&invalid)).is_err(),
                true
            );
        }
        let details = json!({
            "success": true,
            "episode_reviews": {"total": 500, "items": [
                {"author": "测试用户", "created_at": 123000, "content": "公开评论"},
                {"author": "测试用户", "created_at": 123000, "content": "公开评论"},
                {"author": "", "created_at": null, "content": "第二条"}
            ]}
        });
        let page = build_episode_comments_response(SID, VID, &details, 30);
        assert_eq!(page["success"], true);
        assert_eq!(page["items"].as_array().unwrap().len(), 2);
        assert_eq!(page["total"], 500);
        assert_eq!(page["has_more"], false);
        assert_eq!(page["next_cursor"], Value::Null);
        assert_eq!(page["source_limited"], true);
        let unique: std::collections::HashSet<&str> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_str().unwrap())
            .collect();
        assert_eq!(unique.len(), 2);
        let keys: Vec<&str> = page["items"][0]
            .as_object()
            .unwrap()
            .keys()
            .map(|s| s.as_str())
            .collect();
        assert_eq!(keys.len(), 2);
        assert!(keys.contains(&"id") && keys.contains(&"content"));
        let other = build_episode_comments_response(SID, "7503780577347128382", &details, 30);
        assert_ne!(other["items"][0]["id"], page["items"][0]["id"]);
    }

    #[test]
    fn app_comments_preserve_large_ids_and_counts() {
        let payload = json!({"code": 0, "data": {
            "common_list_info": {"total": 88},
            "data_list": [{"comment": {
                "comment_id": "7505607546338591550",
                "common": {
                    "status": 1,
                    "create_timestamp": 1747544972,
                    "content": {"text": "漫剧建模太好看了"},
                    "user_info": {"user_id": "4466650855245723", "base_info": {"user_name": "测试观众"}}
                },
                "stat": {"digg_count": 19, "reply_count": 3}
            }}]
        }});
        let parsed = parse_app_comment_list(&payload, 50);
        assert_eq!(parsed["total"], 88);
        let item = &parsed["items"][0];
        assert_eq!(item["comment_id"], "7505607546338591550");
        assert_eq!(item["user_id"], "4466650855245723");
        assert_eq!(item["likes"], 19);
        assert_eq!(item["reply_count"], 3);
        assert_eq!(item["created_at"], 1747544972000i64);
    }

    #[test]
    fn detects_locked_redirect_and_sanitizes_errors() {
        assert!(is_locked_redirect(
            SID,
            VID,
            &format!("/player/{SID}/1234567?pc_locked_episode={VID}")
        ));
        assert!(!is_locked_redirect(
            SID,
            VID,
            &format!("https://example.com/player/{SID}/1234567?pc_locked_episode={VID}")
        ));
        assert!(!is_locked_redirect(
            SID,
            VID,
            &format!(
                "https://user:pass@hongguoduanju.com/player/{SID}/1234567?pc_locked_episode={VID}"
            )
        ));
        assert!(!is_locked_redirect(
            SID,
            VID,
            &format!("/player/{SID}/1234567?pc_locked_episode=1234567")
        ));
        let msg = sanitized_error_message("fail https://x.test/a?token=1 Cookie: secret");
        assert!(!msg.contains("token=1"));
        assert!(!msg.contains("secret"));
    }
}

// ===================== live public details / comments =====================

use crate::sign;
use crate::transport::HttpTransport;
use hg_net::http::{HttpRequest, ProxyMode};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const DETAIL_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36";
const APP_COMMENT_BASE: &str = "https://api5-normal-sinfonlineb.fqnovel.com";
const APP_COMMENT_UA: &str = "com.phoenix.read/73532 (Linux; U; Android 16; zh_CN; 25053RT47C; Build/BP2A.250605.031.A3; Cronet/TTNetVersion:04657795 2026-01-23 QuicVersion:c67e9834 2025-09-08)";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn details_cache() -> &'static Mutex<HashMap<String, (Value, i64)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Value, i64)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn clear_public_details_cache() {
    details_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clear();
}

fn comment_device_identity() -> &'static Mutex<(String, String)> {
    static DEV: OnceLock<Mutex<(String, String)>> = OnceLock::new();
    DEV.get_or_init(|| Mutex::new((sign::new_device_id(), sign::new_device_id())))
}

pub fn fetch_app_comments_with<T: HttpTransport>(
    transport: &T,
    series_id: &str,
    vid: &str,
    limit: usize,
) -> Result<Value, String> {
    let group_id = if vid.is_empty() { series_id } else { vid };
    let stamp_ms = now_ms() as u64;
    let stamp = (stamp_ms / 1000) as i64;
    let mut nonce = [0u8; sign::NONCE_BYTES];
    {
        use rand::RngCore;
        rand::thread_rng().fill_bytes(&mut nonce);
    }
    let (device_id, install_id) = comment_device_identity()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    let raw_query = sign::build_query(stamp_ms, &device_id, &install_id);
    let url = format!(
        "{APP_COMMENT_BASE}/novel/commentapi/comment/list/{}/v1/?{raw_query}",
        group_id
    );
    let body = json!({
        "comment_source": 4,
        "server_channel": 18,
        "group_id": group_id,
        "group_type": 30,
        "comment_type": 4,
        "sort": 1,
        "count": limit.max(10).min(50),
        "cursor": "",
        "aid": 8662,
        "compliance_status": 0,
        "business_param": {"book_id": series_id, "need_count": true, "req_type": 0, "insert_comment_ids": []},
    });
    let mut headers: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for (k, v) in sign::sign_comment_headers(&raw_query, stamp, &nonce, "8662") {
        headers.insert(k, v);
    }
    headers.insert("User-Agent".to_string(), APP_COMMENT_UA.into());
    headers.insert("Accept".to_string(), "application/json".into());
    headers.insert("X-XS-From-Web".to_string(), "0".into());
    headers.insert("Sdk-Version".to_string(), "2".into());
    headers.insert(
        "Content-Type".to_string(),
        "application/json; charset=utf-8".into(),
    );
    headers.insert("Comment-Source".to_string(), "4".into());
    headers.insert("Server-Channel".to_string(), "18".into());
    let request = HttpRequest {
        method: "POST".into(),
        url,
        headers: headers.into_iter().collect(),
        body: Some(serde_json::to_vec(&body).unwrap_or_default()),
        timeout_ms: 10_000,
        max_redirects: 0,
        max_bytes: 4 * 1024 * 1024,
    };
    let response = transport.send(&request).map_err(|e| {
        if e.contains("超时") || e.to_ascii_lowercase().contains("timeout") {
            "App 评论接口暂时不可用".to_string()
        } else {
            "App 评论接口暂时不可用".into()
        }
    })?;
    if response.status != 200 {
        return Err("App 评论接口暂时不可用".into());
    }
    let payload: Value =
        serde_json::from_str(&response.text()).map_err(|_| "App 评论接口暂时不可用".to_string())?;
    if let Some(code) = payload.get("code") {
        let num = match code {
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            Value::String(s) => s.trim().parse::<f64>().unwrap_or(0.0),
            _ => 0.0,
        };
        if num != 0.0 {
            return Err("App 评论接口暂时不可用".into());
        }
    }
    let parsed = parse_app_comment_list(&payload, limit);
    Ok(json!({
        "success": true,
        "series_id": series_id,
        "episode_id": if vid.is_empty() { Value::Null } else { json!(vid) },
        "episode_label": "",
        "completion_status": "unknown",
        "published_at": null,
        "description": "",
        "cover": "",
        "rating": null,
        "rating_count": null,
        "like_count": null,
        "favorite_count": null,
        "reviews": parsed,
        "episode_reviews": if vid.is_empty() { Value::Null } else { parsed },
        "episode_like_count": null,
        "sourceUrl": format!("{SITE}/detail?series_id={series_id}"),
        "via": "app",
    }))
}

fn fetch_site_once<T: HttpTransport>(
    transport: &T,
    url: &str,
) -> Result<(u16, String, String), (Option<u16>, String)> {
    let request = HttpRequest::get(url)
        .header("User-Agent", DETAIL_UA)
        .header("Referer", &format!("{SITE}/"))
        .header(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
        .timeout_ms(10_000)
        .max_redirects(0)
        .max_bytes(8 * 1024 * 1024);
    match transport.send(&request) {
        Ok(response) => {
            let location = response
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            Ok((response.status, location, response.text()))
        }
        Err(error) => {
            let timeout = error.contains("超时") || error.to_ascii_lowercase().contains("timeout");
            Err((
                None,
                if timeout {
                    "公开评论加载超时，请重试".into()
                } else {
                    sanitized_error_message(&error)
                },
            ))
        }
    }
}

pub struct PublicDetailsLiveOptions {
    pub reviews_limit: usize,
    pub allow_app_fallback: bool,
}

impl Default for PublicDetailsLiveOptions {
    fn default() -> Self {
        Self {
            reviews_limit: 50,
            allow_app_fallback: false,
        }
    }
}

pub fn fetch_public_details_with<T: HttpTransport>(
    transport: &T,
    series_id: &str,
    vid: &str,
    options: &PublicDetailsLiveOptions,
) -> Value {
    let sid = series_id.trim();
    let vid = vid.trim();
    let valid = |s: &str| (6..=30).contains(&s.len()) && s.chars().all(|c| c.is_ascii_digit());
    if !valid(sid) || (!vid.is_empty() && !valid(vid)) {
        return json!({"success": false, "error": "仅支持有效的红果剧集和分集编号"});
    }
    let limit = if options.reviews_limit > 0 {
        options.reviews_limit
    } else {
        50
    };
    let url = if vid.is_empty() {
        format!("{SITE}/detail?series_id={sid}")
    } else {
        format!("{SITE}/player/{sid}/{vid}")
    };
    let cache_key = format!(
        "{url}#r{limit}{}",
        if options.allow_app_fallback {
            "#app"
        } else {
            ""
        }
    );
    {
        let guard = details_cache().lock().unwrap_or_else(|p| p.into_inner());
        if let Some((data, expires)) = guard.get(&cache_key) {
            if *expires > now_ms() {
                return data.clone();
            }
        }
    }
    let missing_re = Regex::new(r"来源页面未返回目录数据|来源目录数据不完整").unwrap();
    let mut last_parse_error: Option<String> = None;
    let mut data: Option<Value> = None;
    let mut last_failure: Option<String> = None;
    'outer: for attempt in 0..2 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(350));
        }
        match fetch_site_once(transport, &url) {
            Ok((302, location, _))
                if !vid.is_empty() && is_locked_redirect(sid, vid, &location) =>
            {
                return locked_episode_response(sid, vid);
            }
            Ok((status, _, html)) if !(200..300).contains(&status) => {
                last_failure = Some(format!("公开评论加载失败（HTTP {status}）"));
                break;
            }
            Ok((_, _, html)) => match parse_public_details(&html, sid, vid, limit) {
                Ok(parsed) => {
                    data = Some(parsed);
                    last_parse_error = None;
                    break 'outer;
                }
                Err(error) => {
                    if !missing_re.is_match(&error) {
                        last_failure = Some(sanitized_error_message(&error));
                        break;
                    }
                    last_parse_error = Some(error);
                }
            },
            Err((_, message)) => {
                last_failure = Some(message);
                break;
            }
        }
    }
    if data.is_none() && !vid.is_empty() {
        if let Some(err) = &last_parse_error {
            if missing_re.is_match(err) {
                let fallback_url = format!("{SITE}/detail?series_id={sid}");
                match fetch_site_once(transport, &fallback_url) {
                    Ok((status, _, html)) if (200..300).contains(&status) => {
                        if let Ok(mut fallback) = parse_public_details(&html, sid, "", limit) {
                            fallback["episode_id"] = json!(vid);
                            fallback["episode_reviews"] = fallback["reviews"].clone();
                            data = Some(fallback);
                        }
                    }
                    Ok((status, _, _)) => {
                        last_failure = Some(format!("公开评论加载失败（HTTP {status}）"))
                    }
                    Err((_, message)) => last_failure = Some(message),
                }
            }
        }
    }
    if data.is_none() && last_failure.is_none() {
        last_failure = last_parse_error.map(|e| sanitized_error_message(&e));
    }
    if let Some(mut parsed_data) = data {
        if options.allow_app_fallback {
            let missing_like = parsed_data
                .get("like_count")
                .map(Value::is_null)
                .unwrap_or(true)
                || (!vid.is_empty()
                    && parsed_data
                        .get("episode_like_count")
                        .map(Value::is_null)
                        .unwrap_or(true));
            if missing_like {
                // Official page succeeded; App social-stats enrichment is optional.
            }
        }
        let mut guard = details_cache().lock().unwrap_or_else(|p| p.into_inner());
        guard.insert(cache_key, (parsed_data.clone(), now_ms() + 30_000));
        if guard.len() > 64 {
            if let Some(oldest) = guard.keys().next().cloned() {
                guard.remove(&oldest);
            }
        }
        return parsed_data;
    }
    let message = last_failure.unwrap_or_else(|| "公开评论加载失败".into());
    if options.allow_app_fallback {
        if let Ok(app_data) = fetch_app_comments_with(transport, sid, vid, limit) {
            let mut guard = details_cache().lock().unwrap_or_else(|p| p.into_inner());
            guard.insert(cache_key, (app_data.clone(), now_ms() + 30_000));
            return app_data;
        }
    }
    json!({"success": false, "sourceUrl": url, "error": sanitized_error_message(&message)})
}

pub fn fetch_public_details(
    series_id: &str,
    vid: &str,
    reviews_limit: usize,
    allow_app_fallback: bool,
) -> Value {
    let transport = crate::transport::GuardedTransport::default();
    fetch_public_details_with(
        &transport,
        series_id,
        vid,
        &PublicDetailsLiveOptions {
            reviews_limit,
            allow_app_fallback,
        },
    )
}

pub fn fetch_episode_comments(
    transport: &crate::transport::GuardedTransport,
    options: Option<&Value>,
) -> Value {
    fetch_episode_comments_with(options, |sid, vid| {
        let limit = options
            .and_then(|o| o.get("limit"))
            .and_then(Value::as_u64)
            .unwrap_or(30) as usize;
        fetch_public_details_with(
            transport,
            sid,
            vid,
            &PublicDetailsLiveOptions {
                reviews_limit: limit,
                allow_app_fallback: true,
            },
        )
    })
}

#[cfg(test)]
mod live_tests {
    use super::*;
    use hg_net::http::HttpResponse;
    use std::sync::Mutex;

    struct Mock {
        responses: Mutex<Vec<(u16, HashMap<String, String>, String)>>,
        requests: Mutex<Vec<HttpRequest>>,
    }
    impl Mock {
        fn new(responses: Vec<(u16, HashMap<String, String>, String)>) -> Self {
            Self {
                responses: Mutex::new(responses),
                requests: Mutex::new(Vec::new()),
            }
        }
    }
    impl HttpTransport for Mock {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
            self.requests.lock().unwrap().push(request.clone());
            let mut list = self.responses.lock().unwrap();
            let (status, headers, body) = if list.len() > 1 {
                list.remove(0)
            } else {
                list[0].clone()
            };
            Ok(HttpResponse {
                status,
                headers,
                body: body.into_bytes(),
                final_url: request.url.clone(),
            })
        }
    }

    #[test]
    fn live_locked_redirect_and_app_comment_fallback_contract() {
        clear_public_details_cache();
        let sid = "7503745441910017049";
        let vid = "7503780574541122622";
        let locked_location =
            format!("https://hongguoduanju.com/player/{sid}/{vid}?pc_locked_episode={vid}");
        let mock_locked = Mock::new(vec![(
            302,
            HashMap::from([("location".to_string(), locked_location)]),
            String::new(),
        )]);
        let locked = fetch_public_details_with(
            &mock_locked,
            sid,
            vid,
            &PublicDetailsLiveOptions {
                reviews_limit: 30,
                allow_app_fallback: false,
            },
        );
        assert_eq!(locked["source_limited"], true);
        assert_eq!(locked["code"], "EPISODE_COMMENTS_UNAVAILABLE");

        clear_public_details_cache();
        let app_payload = json!({"code": 0, "data": {"data_list": [{
            "comment": {
                "comment_id": "7000000000000000001",
                "common": {"content": {"text": "好看"}, "status": "1", "create_timestamp": 1700000000,
                    "user_info": {"base_info": {"user_name": "观众", "user_id": "7000000000000000002"}}},
                "stat": {"digg_count": 5, "reply_count": 1}
            }
        }], "common_list_info": {"total": 1}}});
        let mock_app = Mock::new(vec![
            (500, HashMap::new(), String::new()),
            (200, HashMap::new(), app_payload.to_string()),
        ]);
        let fallback = fetch_public_details_with(
            &mock_app,
            sid,
            vid,
            &PublicDetailsLiveOptions {
                reviews_limit: 30,
                allow_app_fallback: true,
            },
        );
        assert_eq!(fallback["success"], true);
        assert_eq!(fallback["via"], "app");
        assert_eq!(fallback["reviews"]["items"][0]["content"], "好看");
        assert_eq!(fallback["reviews"]["items"][0]["author"], "观众");
        assert_eq!(fallback["reviews"]["items"][0]["likes"], 5);
        assert_eq!(
            fallback["reviews"]["items"][0]["comment_id"],
            "7000000000000000001"
        );
        let reqs = mock_app.requests.lock().unwrap();
        assert_eq!(reqs[1].method, "POST");
        assert!(reqs[1]
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("X-Gorgon")));
    }
}
