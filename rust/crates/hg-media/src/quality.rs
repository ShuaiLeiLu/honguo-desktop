//! Playback quality selection domain compatible with `qualityModel.mjs`, the
//! online quality guard in `main.js` and `parseAppPlayModel` in `app-source.js`.

use hg_sources::app_source::{parse_app_play_model, AppParseOptions};
use serde_json::Value;

pub const ONLINE_QUALITY_OPTIONS: [&str; 6] = ["auto", "compat", "1080p", "720p", "540p", "360p"];
pub const DOWNLOAD_QUALITY_OPTIONS: [&str; 5] = ["auto", "1080p", "720p", "540p", "360p"];

pub fn normalize_online_quality(value: Option<&str>) -> String {
    match value {
        Some(v) if ONLINE_QUALITY_OPTIONS.contains(&v) => v.to_string(),
        _ => "auto".to_string(),
    }
}

pub fn normalize_saved_download_quality(value: Option<&str>) -> String {
    match value {
        Some(v) if DOWNLOAD_QUALITY_OPTIONS.contains(&v) => v.to_string(),
        _ => "auto".to_string(),
    }
}

pub fn source_quality(value: Option<&str>) -> String {
    normalize_saved_download_quality(value)
}

pub fn download_quality_label(value: &str) -> String {
    if value == "auto" {
        "自动（兼容优先）".to_string()
    } else {
        value.to_uppercase()
    }
}

pub fn online_quality_label(value: &str, mobile: bool, compact: bool, supported: bool) -> String {
    if value == "auto" {
        if compact {
            "自动".to_string()
        } else if supported {
            "自动（1080P优先）".to_string()
        } else {
            "由片源决定".to_string()
        }
    } else if value == "compat" {
        if compact {
            if mobile {
                "兼容".to_string()
            } else {
                "老电脑".to_string()
            }
        } else if mobile {
            "兼容片源（H.264优先）".to_string()
        } else {
            "老电脑（H.264优先）".to_string()
        }
    } else {
        value.to_uppercase()
    }
}

/// Mirrors `playbackQuality()` in `main.js`: validates the selected online quality
/// and rejects explicit non-auto quality for third-party/custom sources.
pub fn playback_quality(value: Option<&str>, vid: &str) -> Result<String, String> {
    let value = value.filter(|v| !v.is_empty()).unwrap_or("auto");
    if !DOWNLOAD_QUALITY_OPTIONS.contains(&value) && value != "compat" {
        return Err("在线播放清晰度无效，请选择自动、1080p、720p、540p 或 360p".to_string());
    }
    if value != "auto"
        && ["xifan:", "hema:", "reelshort:", "dramabox:", "custom:"]
            .iter()
            .any(|prefix| vid.starts_with(prefix))
    {
        return Err("此来源暂不支持指定在线播放清晰度，请选择自动".to_string());
    }
    if value == "compat" {
        // Online playback maps the compat preference to auto.
        return Ok("auto".to_string());
    }
    Ok(value.to_string())
}

pub fn online_cache_key(vid: &str, quality: &str, prefer_h264: bool) -> String {
    if quality == "auto" {
        if prefer_h264 {
            format!("{vid}:h264")
        } else {
            vid.to_string()
        }
    } else {
        format!("{vid}:{quality}")
    }
}

/// Re-exported quality selection for app playback models (C1). Returns the same
/// parsed result as `parseAppPlayModel` for the strongest available tier.
pub fn select_app_play_model(
    model: &Value,
    vid: &str,
    quality: &str,
    allow_lower_quality: bool,
    prefer_h264: bool,
    prefer_codec: Option<&str>,
) -> Result<Value, hg_sources::app_source::AppPlayError> {
    parse_app_play_model(
        Some(model),
        vid,
        &AppParseOptions {
            quality: Some(quality.to_string()),
            allow_lower_quality,
            prefer_h264,
            prefer_codec: prefer_codec.map(|s| s.to_string()),
            source_provider: None,
        },
        true,
        false,
        0.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn labels_and_normalization_match_quality_model() {
        assert_eq!(normalize_online_quality(Some("compat")), "compat");
        assert_eq!(normalize_online_quality(Some("4k")), "auto");
        assert_eq!(normalize_saved_download_quality(Some("compat")), "auto");
        assert_eq!(source_quality(Some("compat")), "auto");
        assert_eq!(download_quality_label("auto"), "自动（兼容优先）");
        assert_eq!(download_quality_label("hevc"), "HEVC");
        assert_eq!(
            online_quality_label("auto", false, false, true),
            "自动（1080P优先）"
        );
        assert_eq!(
            online_quality_label("auto", false, false, false),
            "由片源决定"
        );
        assert_eq!(online_quality_label("auto", false, true, true), "自动");
        assert_eq!(
            online_quality_label("compat", true, false, true),
            "兼容片源（H.264优先）"
        );
        assert_eq!(online_quality_label("compat", false, true, true), "老电脑");
        assert_eq!(online_quality_label("1080p", false, false, true), "1080P");
    }

    #[test]
    fn playback_quality_guard_and_cache_key() {
        assert_eq!(
            playback_quality(Some("1080p"), "7412345678901234567").unwrap(),
            "1080p"
        );
        assert_eq!(
            playback_quality(Some("compat"), "7412345678901234567").unwrap(),
            "auto"
        );
        assert!(playback_quality(Some("4k"), "1")
            .unwrap_err()
            .contains("在线播放清晰度无效"));
        assert!(playback_quality(Some("720p"), "xifan:1:2")
            .unwrap_err()
            .contains("暂不支持指定在线播放清晰度"));
        assert_eq!(online_cache_key("v1", "auto", false), "v1");
        assert_eq!(online_cache_key("v1", "auto", true), "v1:h264");
        assert_eq!(online_cache_key("v1", "1080p", true), "v1:1080p");
    }

    #[test]
    fn app_play_model_prefers_resolution_then_codec_and_truncates_variants() {
        let model = json!({
            "video_id": "v1", "video_duration": 60,
            "video_list": {
                "a": {"codec_type": "h264", "quality_desc": "1080p", "vwidth": 1080, "vheight": 1920, "bitrate": 1800000, "main_url": "https://v1.douyinvod.com/1080-h264.mp4"},
                "b": {"codec_type": "hevc", "quality_desc": "1080p", "vwidth": 1080, "vheight": 1920, "bitrate": 1600000, "main_url": "https://v1.douyinvod.com/1080-hevc.mp4"},
                "c": {"codec_type": "hevc", "quality_desc": "720p", "vwidth": 720, "vheight": 1280, "bitrate": 900000, "main_url": "https://v1.douyinvod.com/720-hevc.mp4"}
            }
        });
        let pick = select_app_play_model(&model, "101", "auto", true, false, None).unwrap();
        assert_eq!(pick["codec"], "h264");
        assert!(pick["url"].as_str().unwrap().contains("1080-h264"));
        let variants = pick["variants"].as_array().unwrap();
        assert!(!variants.is_empty());
        assert!(variants.iter().all(|v| {
            v["width"]
                .as_i64()
                .unwrap_or(0)
                .min(v["height"].as_i64().unwrap_or(0))
                == 1080
        }));
        let hevc = select_app_play_model(&model, "101", "auto", true, false, Some("hevc")).unwrap();
        assert_eq!(hevc["codec"], "hevc");
        assert!(hevc["url"].as_str().unwrap().contains("1080-hevc"));
    }

    #[test]
    fn prefer_h264_isolates_cache_and_strict_quality_requires_allow_lower() {
        let model = json!({
            "video_id": "v2", "video_duration": 60,
            "video_list": {
                "a": {"codec_type": "hevc", "quality_desc": "1080p", "vwidth": 1080, "vheight": 1920, "bitrate": 2000000, "main_url": "https://v1.douyinvod.com/1080-hevc.mp4"},
                "b": {"codec_type": "h264", "quality_desc": "720p", "vwidth": 720, "vheight": 1280, "bitrate": 1000000, "main_url": "https://v1.douyinvod.com/720-h264.mp4"}
            }
        });
        let auto = select_app_play_model(&model, "101", "auto", true, false, None).unwrap();
        assert_eq!(auto["codec"], "hevc");
        let compat = select_app_play_model(&model, "101", "auto", true, true, None).unwrap();
        assert_eq!(compat["codec"], "h264");
        assert_eq!(online_cache_key("101", "auto", false), "101");
        assert_eq!(online_cache_key("101", "auto", true), "101:h264");
        assert_ne!(
            online_cache_key("101", "auto", false),
            online_cache_key("101", "auto", true)
        );
        let low_only = json!({
            "video_id": "v2-low", "video_duration": 60,
            "video_list": {
                "b": {"codec_type": "h264", "quality_desc": "720p", "vwidth": 720, "vheight": 1280, "bitrate": 1000000, "main_url": "https://v1.douyinvod.com/720-h264.mp4"}
            }
        });
        let strict = select_app_play_model(&low_only, "101", "1080p", false, false, None);
        assert!(strict.is_err());
        let lower = select_app_play_model(&low_only, "101", "1080p", true, false, None).unwrap();
        assert_eq!(lower["width"], 720);
    }

    #[test]
    fn equal_pixel_height_prefers_definition_label_and_bitrate() {
        let model = json!({
            "video_id": "v3", "video_duration": 60,
            "video_list": {
                "a": {"codec_type": "bytevc1", "quality_desc": "720p", "vwidth": 1280, "vheight": 720, "bitrate": 542105, "main_url": "https://v1.douyinvod.com/720-low.mp4"},
                "b": {"codec_type": "bytevc1", "quality_desc": "1080p", "vwidth": 1280, "vheight": 720, "bitrate": 683925, "main_url": "https://v1.douyinvod.com/1080-high.mp4"}
            }
        });
        let pick = select_app_play_model(&model, "101", "auto", true, false, None).unwrap();
        assert!(pick["url"].as_str().unwrap().contains("1080-high"));
    }
}
