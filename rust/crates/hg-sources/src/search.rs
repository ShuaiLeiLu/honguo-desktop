//! Cross-source search aggregation compatible with `searchAtSource`,
//! `searchAtSourcePage`, fuzzy web search and new-release supplements.

use crate::hongguo::{search_hongguo_with, SearchError};
use crate::live_adapters::{
    dramabox_search_with, hema_search_with, reelshort_search_with, xifan_search_with,
};
use crate::models::normalize_search_text;
use crate::transport::HttpTransport;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub const APP_SEARCH_COOLDOWN_MS: i64 = 2 * 60 * 1000;
pub const NEW_RELEASE_COOLDOWN_MS: i64 = 30 * 1000;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn is_web_network_failure(message: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)ERR_CONNECTION_|ECONNRESET|ECONNABORTED|ECONNREFUSED|ETIMEDOUT|ENOTFOUND|network|连接|超时|socket",
        )
        .unwrap()
    })
    .is_match(message)
}

pub fn relaxed_hongguo_queries(keyword: &str) -> Vec<String> {
    // JS NFKC replacement for full-width punctuation/digits is approximated by
    // mapping full-width ASCII to ASCII first.
    let normalized: String = keyword
        .trim()
        .chars()
        .map(|c| {
            let code = c as u32;
            if (0xFF01..=0xFF5E).contains(&code) {
                char::from_u32(code - 0xFEE0).unwrap_or(c)
            } else if code == 0x3000 {
                ' '
            } else {
                c
            }
        })
        .collect();
    let text = normalized.trim().to_string();
    let is_sep = |c: char| {
        c.is_whitespace()
            || (c.is_ascii_punctuation())
            || (!c.is_alphanumeric() && !c.is_whitespace() && (c as u32) < 0x4e00)
    };
    let stripped: String = text.chars().filter(|c| !is_sep(*c)).collect();
    let mut candidates = Vec::new();
    if !stripped.is_empty() && stripped != text {
        candidates.push(stripped);
    }
    let first_clause = text
        .split(|c: char| is_sep(c))
        .map(|part| part.trim())
        .find(|part| part.chars().count() >= 2)
        .map(|s| s.to_string());
    if let Some(clause) = first_clause {
        if clause != text && !candidates.contains(&clause) {
            candidates.push(clause);
        }
    }
    candidates.truncate(2);
    candidates
}

pub fn normalized_search_title(value: &str) -> String {
    normalize_search_text(value)
}

pub fn has_title_match(results: &[Value], query: &str) -> bool {
    if query.is_empty() {
        return false;
    }
    results.iter().any(|item| {
        normalized_search_title(
            item.get("series_title")
                .and_then(Value::as_str)
                .unwrap_or(""),
        )
        .contains(query)
    })
}

pub fn has_exact_title_match(results: &[Value], query: &str) -> bool {
    if query.is_empty() {
        return false;
    }
    results.iter().any(|item| {
        normalized_search_title(
            item.get("series_title")
                .and_then(Value::as_str)
                .unwrap_or(""),
        ) == query
    })
}

pub fn merge_new_releases(results: &[Value], extras: &[Value]) -> Vec<Value> {
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, Value> = HashMap::new();
    for item in results {
        if let Some(id) = item.get("series_id").map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        }) {
            if !map.contains_key(&id) {
                order.push(id.clone());
            }
            map.insert(id, item.clone());
        }
    }
    for extra in extras {
        let Some(id) = extra.get("series_id").map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        }) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        if let Some(existing) = map.get(&id).cloned() {
            let mut merged = extra.clone();
            if let (Some(dst), Some(src)) = (merged.as_object_mut(), existing.as_object()) {
                for (k, v) in src {
                    dst.insert(k.clone(), v.clone());
                }
                dst.insert("new_release".into(), json!(true));
                if extra.get("released_today") == Some(&Value::Bool(true)) {
                    dst.insert("released_today".into(), json!(true));
                }
            }
            map.insert(id, merged);
        } else {
            order.push(id.clone());
            map.insert(id, extra.clone());
        }
    }
    order.into_iter().filter_map(|id| map.remove(&id)).collect()
}

pub fn source_enabled(settings: Option<&Value>, source: &str) -> Result<(), String> {
    let builtin = settings.and_then(|s| s.get("builtin_sources"));
    if source == "xifan" || source == "hema" {
        if builtin
            .and_then(|b| b.get(source))
            .map(|v| v == &Value::Bool(false))
            .unwrap_or(false)
        {
            return Err("此来源已关闭，可在设置中重新开启".into());
        }
    } else if source == "reelshort" || source == "dramabox" {
        if builtin
            .and_then(|b| b.get(source))
            .map(|v| v != &Value::Bool(true))
            .unwrap_or(true)
        {
            return Err("此来源已关闭，可在设置中重新开启".into());
        }
    }
    Ok(())
}

fn decorate(mut response: Value, source: &str, page: i64, options_channel: Option<&str>) -> Value {
    let success = response.get("success").and_then(Value::as_bool) == Some(true);
    if !success {
        return response;
    }
    let has_more = response.get("hasMore") == Some(&Value::Bool(true)) && page < 50;
    let channel = response
        .get("channel")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| options_channel.unwrap_or(source).to_string());
    if let Some(obj) = response.as_object_mut() {
        obj.insert("channel".into(), json!(channel));
        obj.insert("page".into(), json!(page));
        obj.insert("hasMore".into(), json!(has_more));
        obj.insert(
            "nextPage".into(),
            if has_more {
                json!(page + 1)
            } else {
                Value::Null
            },
        );
        obj.entry("cursor".to_string()).or_insert(Value::Null);
        let mut meta = obj
            .get("meta")
            .cloned()
            .filter(|v| v.is_object())
            .unwrap_or_else(|| json!({}));
        meta["page"] = json!(page);
        meta["hasMore"] = json!(has_more);
        obj.insert("meta".into(), meta);
    }
    response
}

pub struct HongguoSearchConfig {
    pub fuzzy: bool,
    pub app_search_enabled: bool,
    pub app_search_before_web: bool,
    pub app_search: Option<Box<dyn FnMut(&str, i64) -> Result<Value, String>>>,
    pub new_releases: Option<Box<dyn FnMut(&str) -> Result<Value, String>>>,
}

impl Default for HongguoSearchConfig {
    fn default() -> Self {
        Self {
            fuzzy: true,
            app_search_enabled: false,
            app_search_before_web: false,
            app_search: None,
            new_releases: None,
        }
    }
}

pub fn search_hongguo_aggregate_with<T: HttpTransport>(
    transport: &T,
    keyword: &str,
    page: i64,
    deadline_ms: Option<i64>,
    config: &mut HongguoSearchConfig,
    now: i64,
) -> Value {
    let search_query = normalized_search_title(keyword);
    let app_deadline = deadline_ms.map(|d| d.min(now + 8000)).unwrap_or(now + 8000);
    let mut app_error = String::new();
    let mut app_supplement = 0u64;
    if page == 1 && config.app_search_enabled && config.app_search_before_web {
        if let Some(app_search) = config.app_search.as_mut() {
            match app_search(keyword, app_deadline) {
                Ok(app) => {
                    let results = app
                        .get("results")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if !results.is_empty() && has_title_match(&results, &search_query) {
                        let mut out = app;
                        out["via"] = json!("app");
                        out["pageTitle"] = json!("");
                        let has_more = out.get("hasMore") == Some(&Value::Bool(true)) && page < 50;
                        out["meta"] = json!({"total": results.len(), "page": 1, "hasMore": has_more, "relaxed": false});
                        return out;
                    }
                    app_error = if results.is_empty() {
                        "App 搜索没有返回结果".into()
                    } else {
                        "App 搜索没有标题匹配".into()
                    };
                }
                Err(error) => {
                    app_error = if error.is_empty() {
                        "App 搜索不可用".into()
                    } else {
                        error
                    }
                }
            }
        }
    }
    let timeout = deadline_ms.map(|d| (d - now).max(1000)).unwrap_or(10000) as u64;
    let web = search_hongguo_with(transport, keyword, page, timeout, 1, false);
    match web {
        Ok(response) => {
            let mut results: Vec<Value> = response
                .get("results")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut attempted: Vec<String> = Vec::new();
            let mut fuzzy_errors: Vec<String> = Vec::new();
            if config.fuzzy && page == 1 && !has_title_match(&results, &search_query) {
                for relaxed in relaxed_hongguo_queries(keyword) {
                    if deadline_ms.map(|d| now >= d).unwrap_or(false) {
                        fuzzy_errors.push("搜索时间预算已用完".into());
                        break;
                    }
                    match search_hongguo_with(transport, &relaxed, page, timeout, 1, false) {
                        Ok(extra) => {
                            let extras = extra
                                .get("results")
                                .and_then(Value::as_array)
                                .cloned()
                                .unwrap_or_default();
                            let mut seen: HashSet<String> = results
                                .iter()
                                .filter_map(|it| {
                                    it.get("series_id")
                                        .map(|v| v.to_string().trim_matches('"').to_string())
                                })
                                .collect();
                            for mut item in extras {
                                let id = item
                                    .get("series_id")
                                    .map(|v| v.to_string().trim_matches('"').to_string())
                                    .unwrap_or_default();
                                if seen.insert(id) {
                                    item["fuzzy"] = json!(true);
                                    item["fuzzy_query"] = json!(relaxed);
                                    results.push(item);
                                }
                            }
                            attempted.push(relaxed);
                            if has_title_match(&results, &search_query) {
                                break;
                            }
                        }
                        Err(error) => fuzzy_errors.push(error.message),
                    }
                }
            }
            if config.app_search_enabled
                && config.app_search.is_some()
                && page == 1
                && config.fuzzy
                && !has_title_match(&results, &search_query)
                && app_error.is_empty()
                && app_deadline - now >= 1000
            {
                if let Some(app_search) = config.app_search.as_mut() {
                    match app_search(keyword, app_deadline) {
                        Ok(app) => {
                            let app_results = app
                                .get("results")
                                .and_then(Value::as_array)
                                .cloned()
                                .unwrap_or_default();
                            let mut seen: HashSet<String> = results
                                .iter()
                                .filter_map(|it| {
                                    it.get("series_id")
                                        .map(|v| v.to_string().trim_matches('"').to_string())
                                })
                                .collect();
                            for mut item in app_results {
                                let single = vec![item.clone()];
                                if !has_title_match(&single, &search_query) {
                                    continue;
                                }
                                let id = item
                                    .get("series_id")
                                    .map(|v| v.to_string().trim_matches('"').to_string())
                                    .unwrap_or_default();
                                if seen.insert(id) {
                                    item["app_search"] = json!(true);
                                    results.push(item);
                                    app_supplement += 1;
                                }
                            }
                            if app_supplement == 0 {
                                app_error = "App 搜索没有标题匹配".into();
                            }
                        }
                        Err(error) => app_error = error,
                    }
                }
            }
            let mut new_release_results: Vec<Value> = Vec::new();
            let mut new_release_checked = false;
            let mut new_release_partial = false;
            let mut new_release_error = String::new();
            if page == 1
                && config.fuzzy
                && search_query.chars().count() >= 2
                && !has_exact_title_match(&results, &search_query)
            {
                if let Some(new_releases) = config.new_releases.as_mut() {
                    new_release_checked = true;
                    let supplement_deadline = if results.is_empty() {
                        deadline_ms.unwrap_or(now + 8000)
                    } else {
                        deadline_ms.unwrap_or(now + 2500).min(now + 2500)
                    };
                    if supplement_deadline - now >= 900 {
                        match new_releases(keyword) {
                            Ok(detailed) => {
                                new_release_results = detailed
                                    .get("results")
                                    .and_then(Value::as_array)
                                    .cloned()
                                    .unwrap_or_default();
                                new_release_partial =
                                    detailed.get("partial") == Some(&Value::Bool(true));
                                if new_release_partial {
                                    if new_release_results.is_empty() {
                                        new_release_error =
                                            "App 上新补搜暂时不可用，请稍后重试".into();
                                    } else {
                                        new_release_error = "App 上新目录只读取到部分分类".into();
                                    }
                                }
                                if !new_release_results.is_empty() {
                                    results = merge_new_releases(&results, &new_release_results);
                                }
                            }
                            Err(error) => {
                                new_release_error = if error.is_empty() {
                                    "App 上新补搜失败".into()
                                } else {
                                    error
                                };
                            }
                        }
                    }
                }
            }
            let relaxed_query = attempted.join("、");
            let mut meta = json!({
                "total": response.get("total").cloned().unwrap_or(json!(0)),
                "page": response.get("page").cloned().unwrap_or(json!(page)),
                "totalPages": response.get("totalPages").cloned().unwrap_or(json!(0)),
                "hasMore": response.get("hasMore").cloned().unwrap_or(json!(false)),
                "relaxed": !attempted.is_empty(),
                "relaxedQuery": relaxed_query,
                "appSupplement": app_supplement,
                "newRelease": new_release_results.len(),
                "newReleaseChecked": new_release_checked,
                "newReleasePartial": new_release_partial,
            });
            if !new_release_error.is_empty() {
                meta["newReleaseError"] = json!(new_release_error);
            }
            let has_more = response.get("hasMore") == Some(&Value::Bool(true)) && page < 50;
            let cursor = json!({"page": response.get("page").cloned().unwrap_or(json!(page)), "nextPage": response.get("nextPage").cloned().unwrap_or(Value::Null)});
            let mut errors: Vec<String> = fuzzy_errors;
            if !new_release_error.is_empty() {
                errors.push(new_release_error.clone());
            }
            let dedup = |list: Vec<String>| -> Vec<String> {
                let mut out = Vec::new();
                for item in list {
                    if !item.is_empty() && !out.contains(&item) {
                        out.push(item);
                    }
                }
                out
            };
            if !errors.is_empty() && results.is_empty() {
                return json!({
                    "success": false, "results": [], "via": "api", "channel": "web", "partial": true,
                    "error": format!("搜索未完成：{}", dedup(errors).join("；")),
                    "meta": { "channel": "web", "cursor": cursor, "hasMore": has_more, "meta": meta },
                    "appError": app_error,
                });
            }
            if !errors.is_empty() {
                return json!({
                    "success": true, "results": results, "pageTitle": "", "via": "api", "channel": "web", "partial": true,
                    "error": format!("补充搜索未完成：{}", dedup(errors).join("；")),
                    "meta": meta, "hasMore": has_more, "cursor": cursor, "appError": app_error,
                });
            }
            json!({
                "success": true, "results": results, "pageTitle": "", "via": "api", "channel": "web",
                "meta": meta, "hasMore": has_more, "cursor": cursor, "appError": app_error,
            })
        }
        Err(error) => {
            // Website failed. Try App/new-release fallbacks.
            let mut app_search_succeeded_empty = false;
            if config.app_search_enabled
                && config.app_search.is_some()
                && page == 1
                && config.fuzzy
                && error.kind != "input"
            {
                if let Some(app_search) = config.app_search.as_mut() {
                    match app_search(keyword, app_deadline) {
                        Ok(app) => {
                            let results = app
                                .get("results")
                                .and_then(Value::as_array)
                                .cloned()
                                .unwrap_or_default();
                            if !results.is_empty() {
                                let mut out = app;
                                if let Some(obj) = out.as_object_mut() {
                                    // App fallback succeeded: do not mark the response partial or failed.
                                    obj.remove("partial");
                                    obj.remove("error");
                                }
                                out["success"] = json!(true);
                                out["via"] = json!("app");
                                out["channel"] = json!("app");
                                out["pageTitle"] = json!("");
                                out["apiError"] = json!(error.message);
                                out["api_error"] = json!(error.message);
                                out["meta"] = json!({"total": results.len(), "page": 1, "hasMore": out.get("hasMore") == Some(&Value::Bool(true)), "relaxed": false});
                                return out;
                            }
                            app_search_succeeded_empty = true;
                            app_error = "App 搜索没有返回结果".into();
                        }
                        Err(err) => {
                            app_error = if err.is_empty() {
                                "App 搜索不可用".into()
                            } else {
                                err
                            }
                        }
                    }
                }
            }
            if page == 1 && config.fuzzy && search_query.chars().count() >= 2 {
                if let Some(new_releases) = config.new_releases.as_mut() {
                    match new_releases(keyword) {
                        Ok(detailed) => {
                            let results = detailed
                                .get("results")
                                .and_then(Value::as_array)
                                .cloned()
                                .unwrap_or_default();
                            let partial = detailed.get("partial") == Some(&Value::Bool(true));
                            let issue = if partial {
                                "App 上新目录只读取到部分分类"
                            } else {
                                ""
                            };
                            if !results.is_empty() {
                                let extra_err = if issue.is_empty() {
                                    String::new()
                                } else {
                                    format!("；App 上新补搜未完成：{issue}")
                                };
                                return json!({
                                    "success": true, "results": results, "pageTitle": "", "via": "app-new", "channel": "app-new",
                                    "page": 1, "total": results.len(), "totalPages": 0, "hasMore": false, "nextPage": null, "cursor": null,
                                    "partial": true,
                                    "error": format!("官网搜索未完成：{}；已显示 App 上新补搜结果{extra_err}", error.message),
                                    "meta": {"total": results.len(), "page": 1, "totalPages": 0, "hasMore": false, "relaxed": false,
                                        "newRelease": results.len(), "newReleaseChecked": true, "newReleasePartial": partial},
                                    "apiError": error.message, "appError": app_error,
                                });
                            }
                        }
                        Err(err) => {
                            let _ = err;
                        }
                    }
                }
            }
            if app_search_succeeded_empty && is_web_network_failure(&error.message) {
                return json!({
                    "success": true, "results": [], "via": "app", "channel": "app",
                    "page": 1, "total": 0, "totalPages": 0, "total_pages": 0,
                    "hasMore": false, "has_more": false,
                    "nextPage": null, "cursor": null, "pageTitle": "",
                    "apiError": error.message, "api_error": error.message,
                    "meta": {"total": 0, "page": 1, "hasMore": false, "relaxed": false},
                });
            }
            search_error_to_value(&error, keyword, page)
        }
    }
}

fn search_error_to_value(error: &SearchError, keyword: &str, page: i64) -> Value {
    json!({
        "success": false, "results": [], "error": error.message,
        "kind": error.kind, "fallback": error.fallback, "keyword": keyword, "page": page,
    })
}

pub fn search_at_source_page_with<T: HttpTransport>(
    transport: &T,
    source: &str,
    keyword: &str,
    page: i64,
    deadline_ms: Option<i64>,
    settings: Option<&Value>,
    channel: Option<&str>,
    config: &mut HongguoSearchConfig,
) -> Value {
    if !(1..=50).contains(&page) {
        return json!({"success": false, "error": "搜索页码必须是 1 至 50 的整数"});
    }
    if page > 1
        && source != "hongguo"
        && channel
            .filter(|c| !c.is_empty())
            .map(|c| c != source)
            .unwrap_or(false)
    {
        return json!({"success": false, "error": "搜索通道已变化，请重新搜索"});
    }
    if !source.starts_with("custom:") {
        if let Err(error) = source_enabled(settings, source) {
            return json!({"success": false, "error": error});
        }
    }
    let response = if source.starts_with("custom:") {
        let sources = settings
            .and_then(|s| s.get("custom_sources"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        crate::custom::search_series_with(
            &crate::custom::GuardedDirectTransport,
            &sources,
            keyword,
            source,
            page,
        )
    } else {
        match source {
            "hema" => hema_search_with(transport, keyword, page, deadline_ms),
            "xifan" => xifan_search_with(transport, keyword, page, deadline_ms),
            "reelshort" => reelshort_search_with(transport, keyword, page, deadline_ms),
            "dramabox" => dramabox_search_with(transport, keyword, page, deadline_ms),
            "hongguo" | "" => search_hongguo_aggregate_with(
                transport,
                keyword,
                page,
                deadline_ms,
                config,
                now_ms(),
            ),
            _ => return json!({"success": false, "error": "不支持的搜索来源"}),
        }
    };
    decorate(response, source, page, channel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hg_net::http::{HttpRequest, HttpResponse};
    use std::sync::Mutex;

    struct Mock {
        responses: Mutex<Vec<(u16, String)>>,
        urls: Mutex<Vec<String>>,
    }
    impl Mock {
        fn new(responses: Vec<(u16, String)>) -> Self {
            Self {
                responses: Mutex::new(responses),
                urls: Mutex::new(Vec::new()),
            }
        }
    }
    impl HttpTransport for Mock {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
            self.urls.lock().unwrap().push(request.url.clone());
            let mut list = self.responses.lock().unwrap();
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
    fn relaxed_queries_and_new_release_merge_contract() {
        assert_eq!(
            relaxed_hongguo_queries("春日 来信！"),
            vec!["春日来信", "春日"]
        );
        assert!(relaxed_hongguo_queries("好剧").is_empty());
        let base = vec![json!({"series_id": "1", "series_title": "旧标题", "cover": "c"})];
        let extras = vec![
            json!({"series_id": "1", "series_title": "上新标题", "new_release": true, "released_today": true, "description": "d"}),
        ];
        let merged = merge_new_releases(&base, &extras);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0]["series_title"], "旧标题");
        assert_eq!(merged[0]["new_release"], true);
        assert_eq!(merged[0]["released_today"], true);
        assert_eq!(merged[0]["description"], "d");
    }

    #[test]
    fn hongguo_aggregate_runs_fuzzy_and_new_release_with_error_isolation() {
        let payload = json!({"searchList": [{"series_id": "7412345678901234567", "series_name": "别的剧"}], "totalCount": 1});
        let relaxed = json!({"searchList": [{"series_id": "7412345678901234568", "series_name": "春日来信 第二季"}], "totalCount": 1});
        let mock = Mock::new(vec![(200, payload.to_string()), (200, relaxed.to_string())]);
        let mut config = HongguoSearchConfig {
            fuzzy: true,
            new_releases: Some(Box::new(|kw| {
                Ok(
                    json!({"results": [{"series_id": "7412345678901234569", "series_title": kw, "new_release": true}], "partial": true}),
                )
            })),
            ..HongguoSearchConfig::default()
        };
        let result = search_hongguo_aggregate_with(
            &mock,
            "春日 来信！",
            1,
            Some(now_ms() + 10000),
            &mut config,
            now_ms(),
        );
        assert_eq!(result["success"], true);
        let ids: Vec<&str> = result["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["series_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids.len(), 3);
        assert_eq!(result["meta"]["relaxed"], true);
        assert_eq!(result["meta"]["newRelease"], 1);
        assert_eq!(result["partial"], true);
        assert!(result["error"].as_str().unwrap().contains("补充搜索未完成"));
    }

    #[test]
    fn source_dispatch_filters_and_isolates_failures() {
        let mock = Mock::new(vec![(200, json!({"searchList": []}).to_string())]);
        let mut cfg = HongguoSearchConfig::default();
        let disabled =
            search_at_source_page_with(&mock, "reelshort", "x", 1, None, None, None, &mut cfg);
        assert_eq!(disabled["success"], false);
        assert!(disabled["error"].as_str().unwrap().contains("已关闭"));
        let bad_page =
            search_at_source_page_with(&mock, "hongguo", "x", 0, None, None, None, &mut cfg);
        assert!(bad_page["error"].as_str().unwrap().contains("1 至 50"));
        let changed =
            search_at_source_page_with(&mock, "hema", "x", 2, None, None, Some("xifan"), &mut cfg);
        assert!(changed["error"].as_str().unwrap().contains("通道已变化"));
        let hema = Mock::new(vec![(200, json!({"retCode": 0, "data": {"bookList": [{"bookId": "123", "bookName": "河马剧"}], "isMore": 1}}).to_string())]);
        let settings = json!({"builtin_sources": {"hema": true}});
        let ok = search_at_source_page_with(
            &hema,
            "hema",
            "河马",
            1,
            None,
            Some(&settings),
            None,
            &mut cfg,
        );
        assert_eq!(ok["success"], true);
        assert_eq!(ok["channel"], "hema");
        assert_eq!(ok["results"][0]["series_id"], "hema:123");
        assert_eq!(ok["nextPage"], 2);
        let xifan_fail = Mock::new(vec![(200, "<html></html>".to_string())]);
        let failed = search_at_source_page_with(
            &xifan_fail,
            "xifan",
            "x",
            1,
            None,
            Some(&settings),
            None,
            &mut cfg,
        );
        assert_eq!(failed["success"], false);
        assert!(failed["error"].is_string());
    }

    struct FailingMock {
        error: String,
    }
    impl HttpTransport for FailingMock {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, String> {
            Err(self.error.clone())
        }
    }

    #[test]
    fn app_fallback_with_results_is_clean_success_with_api_error() {
        let mock = Mock::new(vec![(503, String::new())]);
        let mut config = HongguoSearchConfig {
            fuzzy: true,
            app_search_enabled: true,
            app_search: Some(Box::new(|keyword, _| {
                Ok(json!({
                    "success": true,
                    "channel": "app",
                    "results": [{"series_id": "8000001", "series_title": keyword}],
                    "hasMore": true,
                    "cursor": {"search_id": "fallback-search"},
                }))
            })),
            ..HongguoSearchConfig::default()
        };
        let result = search_hongguo_aggregate_with(
            &mock,
            "接班",
            1,
            Some(now_ms() + 10_000),
            &mut config,
            now_ms(),
        );
        assert_eq!(result["success"], true);
        assert_eq!(result["via"], "app");
        assert_eq!(result["channel"], "app");
        assert!(result
            .get("partial")
            .map(|v| v != &json!(true))
            .unwrap_or(true));
        assert!(result.get("error").is_none());
        assert!(result["apiError"].as_str().unwrap().contains("503"));
        assert!(result["api_error"].as_str().unwrap().contains("503"));
        assert_eq!(result["results"][0]["series_title"], "接班");
    }

    #[test]
    fn empty_app_fallback_on_web_network_failure_returns_clean_empty_success() {
        let mock = FailingMock {
            error: "ECONNRESET".into(),
        };
        let mut config = HongguoSearchConfig {
            fuzzy: true,
            app_search_enabled: true,
            app_search: Some(Box::new(|_, _| {
                Ok(json!({
                    "success": true,
                    "channel": "app",
                    "results": [],
                    "hasMore": false,
                }))
            })),
            ..HongguoSearchConfig::default()
        };
        let result = search_hongguo_aggregate_with(
            &mock,
            "没有结果",
            1,
            Some(now_ms() + 10_000),
            &mut config,
            now_ms(),
        );
        assert_eq!(result["success"], true);
        assert_eq!(result["results"], json!([]));
        assert_eq!(result["via"], "app");
        assert_eq!(result["channel"], "app");
        assert_eq!(result["page"], 1);
        assert_eq!(result["total"], 0);
        assert_eq!(result["total_pages"], 0);
        assert_eq!(result["totalPages"], 0);
        assert_eq!(result["has_more"], false);
        assert_eq!(result["hasMore"], false);
        assert!(result["api_error"].as_str().unwrap().contains("ECONNRESET"));
        assert!(result.get("error").is_none());

        // A non-network website failure must still surface as an error.
        let http_failure = Mock::new(vec![(503, String::new())]);
        let mut config2 = HongguoSearchConfig {
            fuzzy: true,
            app_search_enabled: true,
            app_search: Some(Box::new(|_, _| {
                Ok(json!({"success": true, "channel": "app", "results": [], "hasMore": false}))
            })),
            ..HongguoSearchConfig::default()
        };
        let failed = search_hongguo_aggregate_with(
            &http_failure,
            "没有结果",
            1,
            Some(now_ms() + 10_000),
            &mut config2,
            now_ms(),
        );
        assert_eq!(failed["success"], false);
        assert!(failed["error"].as_str().unwrap().contains("503"));
    }
}
