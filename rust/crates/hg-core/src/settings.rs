//! Default settings, merge, renderer view and editable-field whitelist
//! compatible with `main.js` settings sections.

use crate::desktop::normalize_passthrough_key;
use crate::download_codec::{
    normalize_download_codec, normalize_download_encoder, normalize_max_concurrent_transcodes,
    DEFAULT_MAX_CONCURRENT_TRANSCODES,
};
use crate::proxy::{ProxyConfig, ResolvedProxy};
use crate::source_order::{normalize_disabled_sources, normalize_user_source_order};
use crate::stealth::{
    default_stealth_wake_region, normalize_stealth_wake_region, validate_stealth_wake_region_value,
};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

pub const SETTINGS_KEYS: [&str; 39] = [
    "root",
    "name_format",
    "max_concurrent",
    "max_concurrent_transcode",
    "download_quality",
    "download_codec",
    "download_encoder",
    "download_allow_lower_quality",
    "download_metadata",
    "export_text",
    "auto_delete_watched",
    "compat_mode",
    "background_compat_transcode",
    "lights_off_mode",
    "pure_watch_mode",
    "tray_enabled",
    "mouse_passthrough_key",
    "auto_next_season",
    "taste_prefer_tags",
    "taste_block_tags",
    "disliked_series_ids",
    "fast_conversion",
    "cache_next_episode",
    "playback_source_order",
    "playback_disabled_sources",
    "picture_in_picture_mode",
    "stealth_wake_region",
    "show_danmaku_controls",
    "app_updates_enabled",
    "watch_updates_enabled",
    "watch_sequels_enabled",
    "watch_notifications_enabled",
    "search_app_enabled",
    "proxy_enabled",
    "proxy_mode",
    "proxy_host",
    "proxy_port",
    "proxy_username",
    "proxy_password",
];

fn dish_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{4,30}$").unwrap())
}

fn tag_split_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[,，、\n\r]+").unwrap())
}

pub fn normalize_tag_list(value: Option<&Value>) -> Vec<String> {
    let raw_items: Vec<String> = match value {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => String::new(),
            })
            .collect(),
        Some(Value::String(text)) => tag_split_re()
            .split(text)
            .map(ToString::to_string)
            .collect(),
        _ => Vec::new(),
    };
    let mut result = Vec::new();
    for item in raw_items {
        let cleaned: String = item.trim().chars().take(24).collect();
        if cleaned.is_empty() {
            continue;
        }
        if !result.contains(&cleaned) {
            result.push(cleaned);
        }
        if result.len() >= 30 {
            break;
        }
    }
    result
}

fn json_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
        json!(value as i64)
    } else {
        serde_json::Number::from_f64(value)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

fn stealth_region_json(region: crate::stealth::StealthWakeRegion) -> Value {
    json!({
        "x": json_number(region.x),
        "y": json_number(region.y),
        "width": json_number(region.width),
        "height": json_number(region.height),
    })
}

pub fn default_stealth_region_json() -> Value {
    stealth_region_json(default_stealth_wake_region())
}

pub fn default_settings(root: &str, is_preview: bool) -> Value {
    json!({
        "root": root,
        "name_format": "剧名 集数",
        "max_concurrent": 3,
        "max_concurrent_transcode": DEFAULT_MAX_CONCURRENT_TRANSCODES,
        "ui_zoom": 1,
        "download_quality": "auto",
        "download_codec": "h264",
        "download_encoder": "auto",
        "download_allow_lower_quality": true,
        "download_metadata": false,
        "custom_sources": [],
        "playback_source_order": ["app_race", "app", "web"],
        "playback_disabled_sources": [],
        "auto_delete_watched": false,
        "compat_mode": true,
        "background_compat_transcode": false,
        "lights_off_mode": false,
        "tray_enabled": false,
        "mouse_passthrough_key": "CommandOrControl+Shift+T",
        "auto_next_season": true,
        "taste_prefer_tags": [],
        "taste_block_tags": [],
        "disliked_series_ids": [],
        "fast_conversion": false,
        "cache_next_episode": true,
        "picture_in_picture_mode": "custom",
        "stealth_wake_region": default_stealth_region_json(),
        "app_updates_enabled": !is_preview,
        "watch_updates_enabled": true,
        "watch_sequels_enabled": true,
        "watch_notifications_enabled": false,
        "search_app_enabled": false,
        "proxy_enabled": false,
        "proxy_mode": "system",
        "proxy_host": "127.0.0.1",
        "proxy_port": 7890,
        "proxy_username": "",
        "proxy_password": ""
    })
}

pub fn get_current_settings(
    saved: Option<&Value>,
    default_root: &str,
    is_preview: bool,
    proxy_config: &ProxyConfig,
) -> Value {
    let mut merged = default_settings(default_root, is_preview)
        .as_object()
        .cloned()
        .unwrap_or_default();
    if let Some(saved_obj) = saved.and_then(Value::as_object) {
        for (key, value) in saved_obj {
            merged.insert(key.clone(), value.clone());
        }
    }
    let region =
        normalize_stealth_wake_region(merged.get("stealth_wake_region").unwrap_or(&Value::Null));
    merged.insert(
        "stealth_wake_region".to_string(),
        stealth_region_json(region),
    );
    for key in [
        "fast_conversion",
        "lights_off_mode",
        "background_compat_transcode",
    ] {
        let value = merged.get(key).and_then(Value::as_bool).unwrap_or(false);
        merged.insert(key.to_string(), Value::Bool(value));
    }
    let codec = normalize_download_codec(merged.get("download_codec").and_then(Value::as_str))
        .unwrap_or_else(|_| "h264".to_string());
    merged.insert("download_codec".to_string(), Value::String(codec));
    let encoder =
        normalize_download_encoder(merged.get("download_encoder").and_then(Value::as_str))
            .unwrap_or_else(|_| "auto".to_string());
    merged.insert("download_encoder".to_string(), Value::String(encoder));
    let max_concurrent = match merged.get("max_concurrent") {
        Some(Value::Number(n)) => n.as_f64().map(|v| v as i64),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
    .filter(|v| (1..=10).contains(v))
    .unwrap_or(3);
    merged.insert("max_concurrent".to_string(), json!(max_concurrent));
    let max_concurrent_transcode =
        normalize_max_concurrent_transcodes(merged.get("max_concurrent_transcode"));
    merged.insert(
        "max_concurrent_transcode".to_string(),
        json!(max_concurrent_transcode),
    );
    let normalized = proxy_config.normalize_settings(&Value::Object(merged));
    if let Value::Object(mut obj) = normalized {
        obj.insert("max_concurrent".to_string(), json!(max_concurrent));
        obj.insert(
            "max_concurrent_transcode".to_string(),
            json!(max_concurrent_transcode),
        );
        Value::Object(obj)
    } else {
        Value::Null
    }
}

fn require_bool_if_present(
    source: &Map<String, Value>,
    key: &str,
    message: &str,
) -> Result<(), String> {
    if let Some(value) = source.get(key) {
        if !value.is_boolean() {
            return Err(message.to_string());
        }
    }
    Ok(())
}

pub fn normalize_text_export_kinds(value: Option<&Value>) -> Value {
    let obj = value.and_then(Value::as_object);
    let flag = |key: &str| {
        obj.and_then(|map| map.get(key))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    json!({"danmaku": flag("danmaku"), "comments": flag("comments"), "reviews": flag("reviews")})
}

pub fn apply_editable_settings(
    current: &Value,
    incoming: Option<&Value>,
    proxy_config: &ProxyConfig,
    platform: &str,
) -> Result<Value, String> {
    let source_value = proxy_config.normalize_settings(
        incoming
            .filter(|value| value.is_object())
            .unwrap_or(&json!({})),
    );
    let source = source_value.as_object().cloned().unwrap_or_default();
    require_bool_if_present(&source, "fast_conversion", "显卡加速设置必须为开关值")?;
    require_bool_if_present(&source, "lights_off_mode", "关灯模式设置必须为开关值")?;
    require_bool_if_present(&source, "pure_watch_mode", "纯刷剧模式设置必须为开关值")?;
    require_bool_if_present(
        &source,
        "download_allow_lower_quality",
        "下载画质自动降级设置必须为开关值",
    )?;
    require_bool_if_present(
        &source,
        "background_compat_transcode",
        "后台预转码设置必须为开关值",
    )?;
    require_bool_if_present(&source, "tray_enabled", "托盘常驻设置必须为开关值")?;
    require_bool_if_present(
        &source,
        "auto_next_season",
        "自动检索下一季设置必须为开关值",
    )?;
    if let Some(value) = source.get("picture_in_picture_mode") {
        let ok = matches!(value.as_str(), Some("native") | Some("custom"));
        if !ok {
            return Err("不支持的画中画小窗模式".to_string());
        }
    }
    let current_obj = current.as_object().cloned().unwrap_or_default();
    let mut merged = current_obj.clone();
    for key in SETTINGS_KEYS {
        if key == "proxy_password" {
            continue;
        }
        if let Some(value) = source.get(key) {
            merged.insert(key.to_string(), value.clone());
        }
    }
    if let Some(value) = source.get("max_concurrent_transcode") {
        let normalized = normalize_max_concurrent_transcodes(Some(value));
        merged.insert("max_concurrent_transcode".to_string(), json!(normalized));
    }
    if let Some(value) = source.get("download_encoder") {
        let normalized = match value {
            Value::Null => "auto".to_string(),
            Value::String(text) => normalize_download_encoder(Some(text))?,
            _ => {
                return Err("下载编码器设置无效，请选择自动、显卡加速或仅 CPU".to_string());
            }
        };
        merged.insert("download_encoder".to_string(), Value::String(normalized));
    }
    if let Some(value) = source.get("mouse_passthrough_key") {
        let normalized = normalize_passthrough_key(value.as_str(), platform)?;
        merged.insert(
            "mouse_passthrough_key".to_string(),
            Value::String(normalized),
        );
    }
    if let Some(value) = source.get("taste_prefer_tags") {
        merged.insert(
            "taste_prefer_tags".to_string(),
            serde_json::to_value(normalize_tag_list(Some(value))).unwrap_or_else(|_| json!([])),
        );
    }
    if let Some(value) = source.get("taste_block_tags") {
        merged.insert(
            "taste_block_tags".to_string(),
            serde_json::to_value(normalize_tag_list(Some(value))).unwrap_or_else(|_| json!([])),
        );
    }
    if let Some(value) = source.get("disliked_series_ids") {
        let mut ids: Vec<String> = Vec::new();
        if let Some(items) = value.as_array() {
            for item in items {
                let id = match item {
                    Value::String(s) => s.trim().to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                };
                if !id.is_empty() && dish_id_re().is_match(&id) && !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        ids.truncate(300);
        merged.insert(
            "disliked_series_ids".to_string(),
            serde_json::to_value(ids).unwrap_or_else(|_| json!([])),
        );
    }
    if let Some(value) = source.get("stealth_wake_region") {
        let region = validate_stealth_wake_region_value(value)?;
        merged.insert(
            "stealth_wake_region".to_string(),
            stealth_region_json(region),
        );
    }
    if source.contains_key("export_text") {
        merged.insert(
            "export_text".to_string(),
            normalize_text_export_kinds(source.get("export_text")),
        );
    }
    if let Some(value) = source.get("playback_source_order") {
        let list: Vec<String> = value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(ToString::to_string))
                    .collect()
            })
            .unwrap_or_default();
        merged.insert(
            "playback_source_order".to_string(),
            serde_json::to_value(normalize_user_source_order(list)).unwrap_or_else(|_| json!([])),
        );
    }
    if let Some(value) = source.get("playback_disabled_sources") {
        let order: Vec<String> = merged
            .get("playback_source_order")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(ToString::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let disabled: Vec<String> = value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(ToString::to_string))
                    .collect()
            })
            .unwrap_or_default();
        merged.insert(
            "playback_disabled_sources".to_string(),
            serde_json::to_value(normalize_disabled_sources(disabled, order))
                .unwrap_or_else(|_| json!([])),
        );
    }
    let current_password = current_obj
        .get("proxy_password")
        .and_then(Value::as_str)
        .unwrap_or("");
    if source.get("clear_proxy_password").and_then(Value::as_bool) == Some(true) {
        merged.insert("proxy_password".to_string(), json!(""));
    } else if let Some(password) = source.get("proxy_password").and_then(Value::as_str) {
        if !password.is_empty() {
            merged.insert("proxy_password".to_string(), json!(password));
        } else {
            merged.insert("proxy_password".to_string(), json!(current_password));
        }
    } else {
        merged.insert("proxy_password".to_string(), json!(current_password));
    }
    merged.insert(
        "custom_sources".to_string(),
        current_obj
            .get("custom_sources")
            .cloned()
            .unwrap_or_else(|| json!([])),
    );
    Ok(Value::Object(merged))
}

pub fn settings_for_renderer(settings: &Value) -> Value {
    let mut copy = settings.as_object().cloned().unwrap_or_default();
    let password_set = copy
        .get("proxy_password_set")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || copy
            .get("proxy_password")
            .and_then(Value::as_str)
            .map(|value| !value.is_empty())
            .unwrap_or(false);
    copy.insert("proxy_password_set".to_string(), Value::Bool(password_set));
    copy.remove("proxy_password");
    Value::Object(copy)
}

/// Helper used by the save-settings flow: resolve proxy settings after merge.
pub fn resolve_proxy(proxy_config: &ProxyConfig, settings: &Value) -> ResolvedProxy {
    proxy_config.resolve(Some(settings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn defaults_merge_normalizes_and_sanitizes_saved_values() {
        let config = ProxyConfig::new(&HashMap::new(), None);
        let defaults = get_current_settings(None, "/downloads", false, &config);
        assert_eq!(defaults["root"], "/downloads");
        assert_eq!(defaults["name_format"], "剧名 集数");
        assert_eq!(defaults["max_concurrent"], 3);
        assert_eq!(defaults["max_concurrent_transcode"], 1);
        assert_eq!(defaults["download_codec"], "h264");
        assert_eq!(defaults["download_encoder"], "auto");
        assert_eq!(
            defaults["stealth_wake_region"],
            json!({"x": 0, "y": 0, "width": 1, "height": 1})
        );
        assert_eq!(
            defaults["playback_source_order"],
            json!(["app_race", "app", "web"])
        );
        assert_eq!(defaults["app_updates_enabled"], true);

        let merged = get_current_settings(
            Some(&json!({
                "max_concurrent": 99,
                "max_concurrent_transcode": "99",
                "download_codec": "bad",
                "download_encoder": "bad",
                "fast_conversion": "yes",
                "stealth_wake_region": {"x": -1, "y": 0, "width": 1, "height": 1},
                "proxy_host": "http://u:p@proxy.example:8080"
            })),
            "/downloads",
            true,
            &config,
        );
        assert_eq!(merged["max_concurrent"], 3);
        assert_eq!(merged["max_concurrent_transcode"], 1);
        assert_eq!(merged["download_codec"], "h264");
        assert_eq!(merged["download_encoder"], "auto");
        let valid_encoder = get_current_settings(
            Some(&json!({"download_encoder": " NVENC "})),
            "/downloads",
            false,
            &config,
        );
        assert_eq!(valid_encoder["download_encoder"], "nvenc");
        for invalid in [
            json!({"download_encoder": "gpu"}),
            json!({"download_encoder": 7}),
        ] {
            let fallback = get_current_settings(Some(&invalid), "/downloads", false, &config);
            assert_eq!(fallback["download_encoder"], "auto", "{invalid}");
        }
        let normalized_transcode = get_current_settings(
            Some(&json!({"max_concurrent_transcode": "5"})),
            "/downloads",
            false,
            &config,
        );
        assert_eq!(normalized_transcode["max_concurrent_transcode"], 5);
        let coerced_transcode = get_current_settings(
            Some(&json!({"max_concurrent_transcode": 0})),
            "/downloads",
            false,
            &config,
        );
        assert_eq!(coerced_transcode["max_concurrent_transcode"], 1);
        assert_eq!(merged["fast_conversion"], false);
        assert_eq!(merged["app_updates_enabled"], false);
        assert_eq!(
            merged["stealth_wake_region"],
            json!({"x": 0, "y": 0, "width": 1, "height": 1})
        );
        assert_eq!(merged["proxy_host"], "http://proxy.example:8080");
        assert_eq!(merged["proxy_username"], "u");
        assert_eq!(merged["proxy_password"], "p");
    }

    #[test]
    fn editable_settings_whitelists_fields_and_validates_types() {
        let config = ProxyConfig::new(&HashMap::new(), None);
        let current = json!({
            "root": "/d",
            "name_format": "剧名 集数",
            "max_concurrent": 3,
            "max_concurrent_transcode": 1,
            "custom_sources": [{"id": "kept"}],
            "proxy_password": "old-secret",
            "stealth_wake_region": {"x": 0, "y": 0, "width": 1, "height": 1},
            "playback_source_order": ["app_race", "app", "web"],
            "playback_disabled_sources": []
        });
        let merged = apply_editable_settings(
            &current,
            Some(&json!({
                "root": "/new",
                "unknown": "ignored",
                "taste_prefer_tags": "甜宠, 甜宠，逆袭",
                "disliked_series_ids": ["123456", "bad", "123456"],
                "playback_source_order": ["web", "app"],
                "playback_disabled_sources": ["app"],
                "export_text": {"danmaku": true},
                "mouse_passthrough_key": "Alt+Shift+P"
            })),
            &config,
            "linux",
        )
        .unwrap();
        assert_eq!(merged["root"], "/new");
        assert!(merged.get("unknown").is_none());
        assert_eq!(merged["taste_prefer_tags"], json!(["甜宠", "逆袭"]));
        assert_eq!(merged["disliked_series_ids"], json!(["123456"]));
        assert_eq!(
            merged["playback_source_order"],
            json!(["web", "app", "app_race"])
        );
        assert_eq!(merged["playback_disabled_sources"], json!(["app"]));
        assert_eq!(
            merged["export_text"],
            json!({"danmaku": true, "comments": false, "reviews": false})
        );
        assert_eq!(merged["mouse_passthrough_key"], "Alt+Shift+P");
        assert_eq!(merged["max_concurrent_transcode"], 1);
        assert_eq!(merged["custom_sources"], json!([{"id": "kept"}]));
        assert_eq!(merged["proxy_password"], "old-secret");

        let with_transcode = apply_editable_settings(
            &current,
            Some(&json!({"max_concurrent_transcode": "7"})),
            &config,
            "linux",
        )
        .unwrap();
        assert_eq!(with_transcode["max_concurrent_transcode"], 7);
        let invalid_transcode = apply_editable_settings(
            &current,
            Some(&json!({"max_concurrent_transcode": "12"})),
            &config,
            "linux",
        )
        .unwrap();
        assert_eq!(invalid_transcode["max_concurrent_transcode"], 1);

        let with_encoder = apply_editable_settings(
            &current,
            Some(&json!({"download_encoder": " VideoToolbox "})),
            &config,
            "linux",
        )
        .unwrap();
        assert_eq!(with_encoder["download_encoder"], "videotoolbox");
        for auto_value in [json!(null), json!("")] {
            let auto_encoder = apply_editable_settings(
                &current,
                Some(&json!({"download_encoder": auto_value})),
                &config,
                "linux",
            )
            .unwrap();
            assert_eq!(auto_encoder["download_encoder"], "auto");
        }
        for invalid in [
            json!({"download_encoder": "gpu"}),
            json!({"download_encoder": 5}),
            json!({"download_encoder": true}),
        ] {
            assert_eq!(
                apply_editable_settings(&current, Some(&invalid), &config, "linux").unwrap_err(),
                "下载编码器设置无效，请选择自动、显卡加速或仅 CPU"
            );
        }

        let cleared = apply_editable_settings(
            &current,
            Some(&json!({"clear_proxy_password": true, "proxy_password": ""})),
            &config,
            "linux",
        )
        .unwrap();
        assert_eq!(cleared["proxy_password"], "");
        assert!(apply_editable_settings(
            &current,
            Some(&json!({"fast_conversion": "yes"})),
            &config,
            "linux"
        )
        .unwrap_err()
        .contains("显卡加速设置必须为开关值"));
        assert!(apply_editable_settings(
            &current,
            Some(&json!({"picture_in_picture_mode": "bad"})),
            &config,
            "linux"
        )
        .is_err());
        assert!(apply_editable_settings(
            &current,
            Some(&json!({"stealth_wake_region": {"x": 1, "y": 0, "width": 1, "height": 1}})),
            &config,
            "linux"
        )
        .is_err());
    }

    #[test]
    fn renderer_settings_hide_password_but_report_presence() {
        let rendered = settings_for_renderer(&json!({"root": "/d", "proxy_password": "secret"}));
        assert!(rendered.get("proxy_password").is_none());
        assert_eq!(rendered["proxy_password_set"], true);
        let rendered = settings_for_renderer(&json!({"root": "/d"}));
        assert_eq!(rendered["proxy_password_set"], false);
    }
}
