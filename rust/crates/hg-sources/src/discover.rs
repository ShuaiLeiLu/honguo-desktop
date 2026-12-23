//! Discovery/browse aggregation compatible with `browse-list` IPC in `main.js`.

use crate::app_runtime::browse_app_catalog_with;
use crate::hongguo::browse_catalog_with;
use crate::live_adapters::{
    dramabox_browse_list_with, hema_browse_list_with, reelshort_browse_list_with,
    xifan_browse_list_with,
};
use crate::models::{filter_by_taste, normalize_tag_list};
use crate::search::source_enabled;
use crate::transport::HttpTransport;
use hg_net::http::{HttpRequest, HttpResponse};
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn browse_categories() -> Value {
    json!([
        {"slug": "real-drama", "label": "真人剧"},
        {"slug": "comic-drama", "label": "漫剧"},
        {"slug": "ai-drama", "label": "AI剧"},
        {"slug": "comic", "label": "漫画"},
        {"slug": "hot-drama", "label": "综合热播榜", "group": "rank"},
        {"slug": "hot-real-drama", "label": "真人热播榜", "group": "rank"},
        {"slug": "hot-comic-drama", "label": "漫剧热播榜", "group": "rank"},
        {"slug": "hot-ai-drama", "label": "AI 热播榜", "group": "rank"}
    ])
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

struct TransportAdapter<'a, T: HttpTransport>(&'a T);

impl<'a, T: HttpTransport> crate::custom::CustomSourceTransport for TransportAdapter<'a, T> {
    fn get(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
        self.0.send(request)
    }
}

pub struct BrowseOptions<'a> {
    pub source: &'a str,
    pub category: &'a str,
    pub genre: &'a str,
    pub page: i64,
    pub force_refresh: bool,
    pub catalog_channel: Option<&'a str>,
    pub catalog_scope: &'a str,
    pub allow_trusted_dns: bool,
    pub proxy_startup_fallback: bool,
}

impl<'a> Default for BrowseOptions<'a> {
    fn default() -> Self {
        Self {
            source: "hongguo",
            category: "real-drama",
            genre: "",
            page: 1,
            force_refresh: false,
            catalog_channel: None,
            catalog_scope: "default",
            allow_trusted_dns: false,
            proxy_startup_fallback: false,
        }
    }
}

pub fn browse_list_with<T: HttpTransport>(
    transport: &T,
    options: &BrowseOptions<'_>,
    settings: Option<&Value>,
) -> Value {
    let source = if options.source.is_empty() {
        "hongguo"
    } else {
        options.source
    };
    if source != "hongguo" && !source.starts_with("custom:") {
        if let Err(error) = source_enabled(settings, source) {
            return json!({"success": false, "results": [], "error": error});
        }
    }
    if options.proxy_startup_fallback {
        return json!({"success": false, "error": "网络代理配置无效，请先在设置中修复或明确关闭代理。"});
    }
    if (source == "hongguo")
        && options
            .catalog_channel
            .map(|c| c != "app" && c != "web")
            .unwrap_or(false)
    {
        return json!({"success": false, "error": "不支持的红果目录线路"});
    }
    if let Some(source_id) = source.strip_prefix("custom:") {
        let id = source_id.split(':').next().unwrap_or(source_id);
        let sources = settings
            .and_then(|s| s.get("custom_sources"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let full = format!("custom:{id}");
        if !sources.iter().any(|s| {
            crate::custom::source_id(s.get("id").and_then(Value::as_str).unwrap_or(""))
                .ok()
                .as_deref()
                == Some(id)
        }) {
            return json!({"success": false, "results": [], "error": "自定义播放源不存在"});
        }
        let adapter = TransportAdapter(transport);
        return crate::custom::fetch_catalog_with(
            &adapter,
            &sources,
            &full,
            options.genre,
            options.page,
        );
    }
    match source {
        "hema" => hema_browse_list_with(
            transport,
            options.genre,
            options.page,
            options.force_refresh,
        ),
        "xifan" => xifan_browse_list_with(
            transport,
            options.genre,
            options.page,
            options.force_refresh,
        ),
        "reelshort" => reelshort_browse_list_with(transport, options.genre, options.page),
        "dramabox" => dramabox_browse_list_with(transport, options.genre, options.page),
        "hongguo" | "" => {
            if options.catalog_channel == Some("web") {
                browse_catalog_with(
                    transport,
                    options.category,
                    options.genre,
                    options.page,
                    options.force_refresh,
                    options.allow_trusted_dns,
                )
            } else {
                browse_app_catalog_with(
                    transport,
                    options.category,
                    options.genre,
                    options.page,
                    options.force_refresh,
                    options.catalog_scope,
                    now_ms(),
                )
            }
        }
        _ => json!({"success": false, "error": "不支持的媒体来源"}),
    }
}

pub fn browse_list(options: &BrowseOptions<'_>, settings: Option<&Value>) -> Value {
    let transport = crate::transport::GuardedTransport::default();
    browse_list_with(&transport, options, settings)
}

/// Feed/discover projection: filter by taste and annotate category/rank metadata.
pub fn filter_feed_items(
    items: &[Value],
    prefer: Option<&Value>,
    block: Option<&Value>,
    disliked: Option<&Value>,
) -> Vec<Value> {
    filter_by_taste(items, prefer, block, disliked)
}

/// Normalize taste settings into preferred/blocked/disliked lists for UI models.
pub fn normalize_taste(settings: Option<&Value>) -> Value {
    let s = settings.unwrap_or(&Value::Null);
    json!({
        "prefer_tags": normalize_tag_list(s.get("prefer_tags")),
        "block_tags": normalize_tag_list(s.get("block_tags")),
        "disliked_ids": s.get("disliked_series").and_then(Value::as_array).cloned().unwrap_or_default(),
    })
}

/// Pick a random sample for the shake/random drama page deterministically from a pool.
pub fn pick_random_drama(
    pool: &[Value],
    previous_id: Option<&str>,
    random_u64: u64,
) -> Option<Value> {
    let filtered: Vec<&Value> = pool
        .iter()
        .filter(|item| {
            let id = item.get("series_id").and_then(Value::as_str).unwrap_or("");
            !id.is_empty() && previous_id != Some(id)
        })
        .collect();
    let candidates = if filtered.is_empty() {
        pool.iter().collect::<Vec<_>>()
    } else {
        filtered
    };
    if candidates.is_empty() {
        return None;
    }
    Some(candidates[(random_u64 as usize) % candidates.len()].clone())
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn browse_dispatch_guards_and_app_catalog_contract() {
        assert_eq!(browse_categories().as_array().unwrap().len(), 8);
        let payload = json!({"code": 0, "data": {
            "video_data": [{"series_id": "7412345678901234567", "title": "好剧", "content_type": 1, "episode_cnt": 2}],
            "has_more": false
        }}).to_string();
        crate::app_runtime::clear_app_catalog_sessions();
        let mock = Mock::new(vec![(200, payload)]);
        let mut opts = BrowseOptions::default();
        opts.force_refresh = true;
        let ok = browse_list_with(&mock, &opts, None);
        assert_eq!(ok["success"], true);
        assert_eq!(ok["results"][0]["series_id"], "7412345678901234567");
        opts.catalog_channel = Some("bad");
        assert!(browse_list_with(&mock, &opts, None)["error"]
            .as_str()
            .unwrap()
            .contains("目录线路"));
        opts.catalog_channel = None;
        opts.proxy_startup_fallback = true;
        assert!(browse_list_with(&mock, &opts, None)["error"]
            .as_str()
            .unwrap()
            .contains("代理"));
        opts.proxy_startup_fallback = false;
        opts.source = "reelshort";
        assert!(browse_list_with(&mock, &opts, None)["error"]
            .as_str()
            .unwrap()
            .contains("已关闭"));
        opts.source = "hongguo";
        opts.catalog_scope = "bad";
        assert_eq!(browse_list_with(&mock, &opts, None)["success"], false);
    }

    #[test]
    fn feed_taste_and_random_selection_contract() {
        let settings =
            json!({"prefer_tags": ["都市"], "block_tags": ["恐怖"], "disliked_series": ["3"]});
        let taste = normalize_taste(Some(&settings));
        assert_eq!(taste["prefer_tags"], json!(["都市"]));
        let items = vec![
            json!({"series_id": "1", "series_title": "都市爱情", "tags": ["都市"]}),
            json!({"series_id": "2", "series_title": "恐怖片", "tags": ["恐怖"]}),
            json!({"series_id": "3", "series_title": "都市旧剧", "tags": ["都市"]}),
            json!({"series_id": "4", "series_title": "古装", "tags": ["古装"]}),
        ];
        let filtered = filter_feed_items(
            &items,
            Some(&json!(["都市"])),
            Some(&json!(["恐怖"])),
            Some(&json!(["3"])),
        );
        let ids: Vec<&str> = filtered
            .iter()
            .map(|i| i["series_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["1", "4"]);
        let picked = pick_random_drama(&items, Some("1"), 2).unwrap();
        assert_ne!(picked["series_id"], "1");
        assert!(pick_random_drama(&[], None, 0).is_none());
    }
}
