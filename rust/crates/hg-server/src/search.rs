use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct CursorEntry {
    pub channel: String,
    pub cursor: Option<String>,
    pub expires: u64,
}
#[derive(Debug, Default)]
pub struct SearchCursors {
    entries: HashMap<String, CursorEntry>,
    limit: usize,
}
impl SearchCursors {
    pub fn new(limit: usize) -> Self {
        Self {
            entries: HashMap::new(),
            limit,
        }
    }
    pub fn key(keyword: &str, page: i64) -> String {
        format!("{keyword}:{page}")
    }
    pub fn usable(&self, keyword: &str, page: i64, now: u64) -> Option<&CursorEntry> {
        let k = Self::key(keyword, page);
        self.entries.get(&k).filter(|e| e.expires > now)
    }
    pub fn remember(
        &mut self,
        keyword: &str,
        page: i64,
        channel: &str,
        cursor: Option<String>,
        has_more: bool,
        now: u64,
    ) {
        if has_more {
            self.entries.insert(
                Self::key(keyword, page + 1),
                CursorEntry {
                    channel: channel.to_string(),
                    cursor,
                    expires: now + 300_000,
                },
            );
        }
        while self.entries.len() > self.limit {
            let first = self.entries.keys().next().cloned();
            if let Some(k) = first {
                self.entries.remove(&k);
            } else {
                break;
            }
        }
    }
    pub fn invalidate(&mut self) {
        self.entries.clear();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchError {
    pub message: String,
    pub status: u16,
}

/// State machine mirroring server/search.cjs channel selection:
/// - page > 1 requires an unexpired cursor for that page (409 otherwise)
/// - page 1 tries app, falls back to signed openhongguo when app yields no results
/// - later pages keep the established channel; app may retry app with cursor
pub fn execute_search(
    cursors: &mut SearchCursors,
    keyword: &str,
    page: i64,
    options: &Value,
    now: u64,
    mut app: impl FnMut(Option<&str>) -> Result<Value, String>,
    mut openhongguo: impl FnMut(Option<&str>) -> Result<Value, String>,
) -> Result<Value, SearchError> {
    let cached = cursors.usable(keyword, page, now).cloned();
    if page > 1 && cached.is_none() {
        return Err(SearchError {
            message: "搜索分页会话已失效，请从第一页重新搜索".into(),
            status: 409,
        });
    }
    let cursor = cached.as_ref().and_then(|c| c.cursor.clone());
    let remember = |cursors: &mut SearchCursors, result: Value, channel: &str| -> Value {
        let has_more = result
            .get("hasMore")
            .and_then(|v| v.as_bool())
            .or_else(|| result.get("has_more").and_then(|v| v.as_bool()))
            .unwrap_or(false);
        let cursor_v = result.get("cursor").cloned().unwrap_or(Value::Null);
        let cursor_s = match cursor_v {
            Value::String(s) if !s.is_empty() => Some(s),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        };
        cursors.remember(keyword, page, channel, cursor_s, has_more, now);
        result
    };
    let usable = cached.is_some();
    let app_channel = cached.as_ref().map(|c| c.channel == "app").unwrap_or(false);
    if !usable || app_channel {
        if let Ok(result) = app(cursor.as_deref()) {
            let count = result
                .get("results")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            if count > 0 || page > 1 {
                return Ok(remember(cursors, result, "app"));
            }
        }
        if page > 1 {
            return Err(SearchError {
                message: "搜索分页通道已失效，请从第一页重新搜索".into(),
                status: 409,
            });
        }
    } else if cached.as_ref().map(|c| c.channel.as_str()) != Some("openhongguo") {
        return Err(SearchError {
            message: "搜索分页通道无效，请从第一页重新搜索".into(),
            status: 409,
        });
    }
    let _ = options;
    match openhongguo(cursor.as_deref()) {
        Ok(result) => Ok(remember(cursors, result, "openhongguo")),
        Err(e) => Err(SearchError {
            message: e,
            status: 502,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn page_requires_cursor_and_channel_is_preserved() {
        let mut c = SearchCursors::new(100);
        let r = execute_search(
            &mut c,
            "剧",
            2,
            &json!({}),
            1000,
            |_| panic!("no app"),
            |_| panic!("no open"),
        )
        .unwrap_err();
        assert_eq!(r.status, 409);
        let first = execute_search(
            &mut c,
            "剧",
            1,
            &json!({}),
            1000,
            |_| Ok(json!({"results": [],"hasMore": false})),
            |_| Ok(json!({"results":[{"series_id":"1"}],"hasMore":true,"cursor":"abc"})),
        )
        .unwrap();
        assert_eq!(first["results"].as_array().unwrap().len(), 1);
        let second = execute_search(
            &mut c,
            "剧",
            2,
            &json!({}),
            1001,
            |_| panic!("must not app"),
            |cursor| {
                assert_eq!(cursor, Some("abc"));
                Ok(json!({"results":[{"series_id":"2"}],"hasMore":false}))
            },
        )
        .unwrap();
        assert_eq!(second["results"][0]["series_id"], "2");
    }

    #[test]
    fn page_one_falls_back_to_openhongguo_when_app_empty() {
        let mut c = SearchCursors::new(1);
        let r = execute_search(
            &mut c,
            "剧",
            1,
            &json!({}),
            10,
            |_| Ok(json!({"results":[]})),
            |_| Ok(json!({"results":[{"series_id":"9"}],"hasMore":false})),
        )
        .unwrap();
        assert_eq!(r["results"][0]["series_id"], "9");
        assert!(execute_search(
            &mut c,
            "剧",
            1,
            &json!({}),
            10,
            |_| Err("x".into()),
            |_| Ok(json!([]))
        )
        .is_ok());
        assert_eq!(c.entries.len() <= 1, true);
    }

    #[test]
    fn expired_cursor_rejected() {
        let mut c = SearchCursors::new(100);
        c.remember("k", 1, "app", Some("cur".into()), true, 100);
        assert!(c.usable("k", 2, 100 + 300_000).is_none());
        assert!(execute_search(
            &mut c,
            "k",
            2,
            &json!({}),
            100 + 300_001,
            |_| Ok(json!({})),
            |_| Ok(json!({}))
        )
        .is_err());
    }
}
