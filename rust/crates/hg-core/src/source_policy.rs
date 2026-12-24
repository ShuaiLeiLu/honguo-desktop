//! Signed dynamic source policy normalization compatible with
//! `src/native/source-policy.js`.

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

pub const ROUTE_IDS: [&str; 7] = [
    "preload_current",
    "video_tab",
    "player_b",
    "player_a",
    "model_0",
    "model_1",
    "legacy",
];
pub const SAFE_HOSTS: [&str; 2] = ["fqnovel.com", "snssdk.com"];
pub const AUTH_MODES: [&str; 3] = ["v5", "player", "none"];
pub const HEADER_NAMES: [&str; 2] = ["user-agent", "accept"];
pub const PROTECTED_QUERY_FIELDS: [&str; 4] = ["iid", "cdid", "device_id", "ts"];
pub const MAX_VALUE_LENGTH: usize = 256;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PolicyRoute {
    pub id: String,
    pub enabled: bool,
    pub order: i64,
    pub auth: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<Map<String, Value>>,
    #[serde(rename = "field21", skip_serializing_if = "Option::is_none")]
    pub field21: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Policy {
    pub revision: u64,
    pub routes: Vec<PolicyRoute>,
}

fn field_key_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9_.-]{1,80}$").unwrap())
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|v| v != 0.0 && !v.is_nan()).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

pub fn safe_url(value: &str) -> Result<String, String> {
    let error = "动态取源地址不是受支持的红果官方 HTTPS 域名";
    let mut url = url::Url::parse(value).map_err(|_| error.to_string())?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(error.to_string());
    }
    if let Some(port) = url.port() {
        if port != 443 {
            return Err(error.to_string());
        }
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(error.to_string());
    }
    let host = url.host_str().unwrap_or("").to_lowercase();
    if !SAFE_HOSTS
        .iter()
        .any(|safe| host == *safe || host.ends_with(&format!(".{safe}")))
    {
        return Err(error.to_string());
    }
    url.set_fragment(None);
    Ok(url.to_string())
}

fn safe_map(value: Option<&Value>, label: &str) -> Result<Map<String, Value>, String> {
    let Some(value) = value else {
        return Ok(Map::new());
    };
    if value.is_null() {
        return Ok(Map::new());
    }
    let Some(obj) = value.as_object() else {
        return Err(format!("{label}必须为对象"));
    };
    if obj.len() > 40 {
        return Err(format!("{label}字段过多"));
    }
    let mut result = Map::new();
    for (key, raw) in obj {
        if !field_key_re().is_match(key) {
            return Err(format!("{label}字段名无效"));
        }
        if key
            .split('.')
            .any(|part| matches!(part, "__proto__" | "prototype" | "constructor"))
        {
            return Err(format!("{label}字段名无效"));
        }
        if label == "查询字段" && PROTECTED_QUERY_FIELDS.contains(&key.as_str()) {
            return Err(format!("不允许动态覆盖身份或时间字段 {key}"));
        }
        if !matches!(raw, Value::String(_) | Value::Number(_) | Value::Bool(_)) {
            return Err(format!("{label}字段值类型无效"));
        }
        let text = match raw {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => String::new(),
        };
        if text.chars().count() > MAX_VALUE_LENGTH || text.contains(['\r', '\n', '\0']) {
            return Err(format!("{label}字段值无效"));
        }
        result.insert(key.clone(), raw.clone());
    }
    Ok(result)
}

fn safe_headers(value: Option<&Value>) -> Result<Map<String, Value>, String> {
    let map = safe_map(value, "请求头")?;
    let mut result = Map::new();
    for (key, raw) in map {
        let name = key.to_lowercase();
        if !HEADER_NAMES.contains(&name.as_str()) {
            return Err(format!("不允许动态修改请求头 {key}"));
        }
        result.insert(name, raw);
    }
    Ok(result)
}

pub fn normalize_policy(input: Option<&Value>) -> Result<Policy, String> {
    let Some(Value::Object(obj)) = input else {
        return Err("动态取源策略格式无效".to_string());
    };
    let revision_value = obj.get("revision");
    let revision = match revision_value {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.parse::<f64>().ok(),
        _ => None,
    }
    .filter(|v| v.is_finite() && v.fract() == 0.0 && *v >= 1.0 && *v <= 1_000_000_000.0)
    .ok_or_else(|| "动态取源策略版本无效".to_string())? as u64;
    let routes_value = obj.get("routes");
    let routes = match routes_value {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    if routes.len() > ROUTE_IDS.len() {
        return Err("动态取源入口数量过多".to_string());
    }
    let mut seen = Vec::new();
    let mut normalized = Vec::new();
    for route in routes {
        let Some(route_obj) = route.as_object() else {
            return Err("动态取源入口不支持".to_string());
        };
        let id = route_obj
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !ROUTE_IDS.contains(&id.as_str()) {
            return Err("动态取源入口不支持".to_string());
        }
        if seen.contains(&id) {
            return Err("动态取源入口重复".to_string());
        }
        seen.push(id.clone());
        let order_value = route_obj.get("order");
        let order = match order_value {
            None | Some(Value::Null) => 100.0,
            Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
            Some(Value::String(s)) => s.parse::<f64>().unwrap_or(f64::NAN),
            _ => f64::NAN,
        };
        if !order.is_finite() || order.fract() != 0.0 || order < 0.0 || order > 1000.0 {
            return Err("动态取源入口顺序无效".to_string());
        }
        let auth_raw = route_obj.get("auth");
        let auth = match auth_raw {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            _ => "v5".to_string(),
        };
        if !AUTH_MODES.contains(&auth.as_str()) {
            return Err("动态取源签名方式不支持".to_string());
        }
        let enabled = route_obj.get("enabled").and_then(Value::as_bool) != Some(false);
        let url = match route_obj.get("url") {
            Some(value) if js_truthy(value) => {
                let text = value.as_str().unwrap_or("");
                Some(safe_url(text)?)
            }
            _ => None,
        };
        let values = match route_obj.get("values") {
            Some(value) if js_truthy(value) => Some(safe_map(Some(value), "查询字段")?),
            _ => None,
        };
        let body = match route_obj.get("body") {
            Some(value) if js_truthy(value) => Some(safe_map(Some(value), "请求正文字段")?),
            _ => None,
        };
        let headers = match route_obj.get("headers") {
            Some(value) if js_truthy(value) => Some(safe_headers(Some(value))?),
            _ => None,
        };
        let field21 = match route_obj.get("field21") {
            Some(value) if !value.is_null() => {
                let number = match value {
                    Value::Number(n) => n.as_f64().unwrap_or(0.0),
                    Value::String(s) => s.parse::<f64>().unwrap_or(0.0),
                    Value::Bool(b) => {
                        if *b {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    _ => 0.0,
                };
                let number = if number.is_finite() { number } else { 0.0 };
                Some(number.clamp(0.0, 1_000_000.0))
            }
            _ => None,
        };
        normalized.push(PolicyRoute {
            id,
            enabled,
            order: order as i64,
            auth,
            url,
            values,
            body,
            headers,
            field21,
        });
    }
    Ok(Policy {
        revision,
        routes: normalized,
    })
}

#[cfg(test)]
pub static TEST_POLICY_LOCK: Mutex<()> = Mutex::new(());

fn active_slot() -> &'static Mutex<Option<Policy>> {
    static SLOT: OnceLock<Mutex<Option<Policy>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

pub fn set_policy(policy: Option<Policy>) -> Option<Policy> {
    let mut guard = active_slot().lock().unwrap_or_else(|e| e.into_inner());
    *guard = policy;
    guard.clone()
}

pub fn get_policy() -> Option<Policy> {
    active_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub fn route(id: &str) -> Option<PolicyRoute> {
    get_policy().and_then(|policy| policy.routes.into_iter().find(|route| route.id == id))
}

pub fn apply_routes(defaults: &[Value]) -> Result<Vec<Value>, String> {
    let mut defaults_by_id: Vec<(String, Map<String, Value>)> = Vec::new();
    for item in defaults {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if let Some(id) = obj.get("id").and_then(Value::as_str) {
            defaults_by_id.push((id.to_string(), obj.clone()));
        }
    }
    let policy = get_policy();
    if let Some(policy) = policy {
        for active in policy.routes {
            if let Some((_, target)) = defaults_by_id.iter_mut().find(|(id, _)| *id == active.id) {
                if let Ok(Value::Object(route_map)) = serde_json::to_value(&active) {
                    for (key, value) in route_map {
                        if key == "field21" {
                            // JS object always includes field21 only when present; keep parity.
                        }
                        target.insert(key, value);
                    }
                    // Ensure disabled routes retain the explicit boolean when enabled.
                    target.insert("enabled".to_string(), Value::Bool(active.enabled));
                }
            }
        }
    }
    let mut result: Vec<Value> = defaults_by_id
        .into_iter()
        .filter(|(_, obj)| obj.get("enabled").and_then(Value::as_bool) != Some(false))
        .collect::<Vec<_>>()
        .into_iter()
        .map(|(_, obj)| Value::Object(obj))
        .collect();
    result.sort_by_key(|item| {
        item.get("order")
            .and_then(Value::as_f64)
            .unwrap_or(100.0)
            .to_bits()
    });
    let mut seen = Vec::new();
    result.retain(|item| {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if seen.contains(&id) {
            false
        } else {
            seen.push(id);
            true
        }
    });
    Ok(result)
}

// Keep HashMap import used by consumers that build keyrings by route lookup.
pub fn routes_by_id(policy: &Policy) -> HashMap<String, PolicyRoute> {
    policy
        .routes
        .iter()
        .cloned()
        .map(|route| (route.id.clone(), route))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_valid_policy_and_rejects_unsafe_fields() {
        let policy = normalize_policy(Some(&json!({
            "revision": 3,
            "routes": [
                {"id": "video_tab", "order": 1, "auth": "v5", "url": "https://api.fqnovel.com/path", "values": {"a": "b"}, "headers": {"User-Agent": "UA"}},
                {"id": "legacy", "enabled": false}
            ]
        })))
        .unwrap();
        assert_eq!(policy.revision, 3);
        assert_eq!(policy.routes.len(), 2);
        assert_eq!(
            policy.routes[0].url.as_deref(),
            Some("https://api.fqnovel.com/path")
        );
        assert_eq!(policy.routes[1].enabled, false);
        assert_eq!(policy.routes[1].order, 100);
        assert!(policy.routes[1].url.is_none());

        for invalid in [
            json!(null),
            json!([]),
            json!({"revision": 0, "routes": []}),
            json!({"revision": 1, "routes": [{"id": "bad"}]}),
            json!({"revision": 1, "routes": [{"id": "legacy"}, {"id": "legacy"}]}),
            json!({"revision": 1, "routes": [{"id": "legacy", "order": 1001}]}),
            json!({"revision": 1, "routes": [{"id": "legacy", "auth": "unknown"}]}),
            json!({"revision": 1, "routes": [{"id": "legacy", "url": "http://api.fqnovel.com/x"}]}),
            json!({"revision": 1, "routes": [{"id": "legacy", "url": "https://evil.example/x"}]}),
            json!({"revision": 1, "routes": [{"id": "legacy", "url": "https://api.fqnovel.com/x?y=1"}]}),
            json!({"revision": 1, "routes": [{"id": "legacy", "values": {"device_id": "x"}}]}),
            json!({"revision": 1, "routes": [{"id": "legacy", "values": {"__proto__": "x"}}]}),
            json!({"revision": 1, "routes": [{"id": "legacy", "headers": {"Cookie": "x"}}]}),
        ] {
            assert!(normalize_policy(Some(&invalid)).is_err(), "{invalid}");
        }
    }

    #[test]
    fn applies_active_routes_to_defaults_and_sorts_dedupes() {
        let _guard = TEST_POLICY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_policy(None);
        let defaults = vec![
            json!({"id": "video_tab", "order": 2, "enabled": true}),
            json!({"id": "legacy", "order": 1, "enabled": true}),
        ];
        let applied = apply_routes(&defaults).unwrap();
        assert_eq!(applied[0]["id"], "legacy");
        let policy = normalize_policy(Some(&json!({
            "revision": 2,
            "routes": [{"id": "video_tab", "order": 0}, {"id": "legacy", "enabled": false}]
        })))
        .unwrap();
        set_policy(Some(policy));
        let applied = apply_routes(&defaults).unwrap();
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0]["id"], "video_tab");
        assert_eq!(applied[0]["order"], 0);
        assert!(route("video_tab").is_some());
        assert_eq!(routes_by_id(&get_policy().unwrap()).len(), 2);
        set_policy(None);
    }
}
