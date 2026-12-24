//! Download codec helpers compatible with `src/native/download-codec.js` pure parts.

use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

pub const DOWNLOAD_CODEC_OPTIONS: [&str; 3] = ["h264", "hevc", "auto"];
pub const DOWNLOAD_ENCODER_OPTIONS: [&str; 8] = [
    "auto",
    "nvenc",
    "amf",
    "qsv",
    "mf",
    "videotoolbox",
    "vaapi",
    "cpu",
];
pub const MAX_CONCURRENT_TRANSCODES_MIN: i64 = 1;
pub const MAX_CONCURRENT_TRANSCODES_MAX: i64 = 8;
pub const DEFAULT_MAX_CONCURRENT_TRANSCODES: i64 = 1;

/// Normalize the max concurrent transcode setting, accepting integers and
/// numeric strings. Invalid or out-of-range values fall back to the default.
pub fn normalize_max_concurrent_transcodes(value: Option<&Value>) -> i64 {
    let parsed = match value {
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value.trunc() as i64)),
        Some(Value::String(text)) => parse_leading_int(text),
        _ => None,
    };
    parsed
        .filter(|value| {
            (MAX_CONCURRENT_TRANSCODES_MIN..=MAX_CONCURRENT_TRANSCODES_MAX).contains(value)
        })
        .unwrap_or(DEFAULT_MAX_CONCURRENT_TRANSCODES)
}

fn parse_leading_int(text: &str) -> Option<i64> {
    let trimmed = text.trim_start();
    let (sign, rest) = match trimmed.as_bytes().first() {
        Some(b'-') => (-1i64, &trimmed[1..]),
        Some(b'+') => (1i64, &trimmed[1..]),
        _ => (1i64, trimmed),
    };
    let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits
        .parse::<i64>()
        .ok()
        .map(|value| value.saturating_mul(sign))
}

pub fn normalize_download_codec(value: Option<&str>) -> Result<String, String> {
    let raw = value.unwrap_or("");
    if raw.is_empty() {
        return Ok("h264".to_string());
    }
    let normalized = raw.trim().to_lowercase();
    if DOWNLOAD_CODEC_OPTIONS.contains(&normalized.as_str()) {
        Ok(normalized)
    } else {
        Err("下载编码设置无效，请选择统一 H.264、统一 HEVC 或自动".to_string())
    }
}

pub fn normalize_download_encoder(value: Option<&str>) -> Result<String, String> {
    let raw = value.unwrap_or("");
    if raw.is_empty() {
        return Ok("auto".to_string());
    }
    let normalized = raw.trim().to_lowercase();
    if DOWNLOAD_ENCODER_OPTIONS.contains(&normalized.as_str()) {
        Ok(normalized)
    } else {
        Err("下载编码器设置无效，请选择自动、显卡加速或仅 CPU".to_string())
    }
}

fn hardware_encoder_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?:h264|hevc)_(?:videotoolbox|nvenc|amf|qsv|mf|vaapi)$").unwrap()
    })
}

pub fn is_hardware_encoder_name(encoder: &str) -> bool {
    hardware_encoder_name_re().is_match(encoder.trim().to_lowercase().as_str())
}

pub fn normalize_video_codec_name(codec: Option<&str>) -> String {
    let value = codec.unwrap_or("").trim().to_lowercase();
    match value.as_str() {
        "h264" | "avc" | "avc1" => "h264".to_string(),
        "hevc" | "h265" | "hvc1" | "hev1" | "bytevc1" => "hevc".to_string(),
        _ => value,
    }
}

pub fn download_codec_matches(
    actual_codec: Option<&str>,
    target_codec: Option<&str>,
) -> Result<bool, String> {
    let target = normalize_download_codec(target_codec)?;
    if target == "auto" {
        return Ok(true);
    }
    Ok(normalize_video_codec_name(actual_codec) == target)
}

pub fn download_codec_label(target_codec: Option<&str>) -> Result<&'static str, String> {
    Ok(if normalize_download_codec(target_codec)? == "hevc" {
        "HEVC"
    } else {
        "H.264"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_codec_target_and_aliases() {
        assert_eq!(normalize_download_codec(None).unwrap(), "h264");
        assert_eq!(normalize_download_codec(Some(" HEVC ")).unwrap(), "hevc");
        assert!(normalize_download_codec(Some("vp9")).is_err());
        assert_eq!(normalize_video_codec_name(Some("avc1")), "h264");
        assert_eq!(normalize_video_codec_name(Some("bytevc1")), "hevc");
        assert!(download_codec_matches(Some("avc"), Some("h264")).unwrap());
        assert!(!download_codec_matches(Some("hevc"), Some("h264")).unwrap());
        assert!(download_codec_matches(Some("vp9"), Some("auto")).unwrap());
        assert_eq!(download_codec_label(Some("hevc")).unwrap(), "HEVC");
        assert_eq!(download_codec_label(None).unwrap(), "H.264");
    }

    #[test]
    fn normalizes_download_encoder_and_validates_hardware_names() {
        assert_eq!(DOWNLOAD_ENCODER_OPTIONS.len(), 8);
        assert_eq!(
            DOWNLOAD_ENCODER_OPTIONS,
            [
                "auto",
                "nvenc",
                "amf",
                "qsv",
                "mf",
                "videotoolbox",
                "vaapi",
                "cpu"
            ]
        );
        for option in DOWNLOAD_ENCODER_OPTIONS {
            assert_eq!(normalize_download_encoder(Some(option)).unwrap(), option);
        }
        assert_eq!(normalize_download_encoder(None).unwrap(), "auto");
        assert_eq!(normalize_download_encoder(Some("")).unwrap(), "auto");
        assert_eq!(
            normalize_download_encoder(Some(" NVENC ")).unwrap(),
            "nvenc"
        );
        assert_eq!(
            normalize_download_encoder(Some("VideoToolbox")).unwrap(),
            "videotoolbox"
        );
        assert_eq!(normalize_download_encoder(Some(" CPU ")).unwrap(), "cpu");
        for invalid in ["   ", "h264", "libx264", "gpu", "nvenc_h264", "auto extra"] {
            let error = normalize_download_encoder(Some(invalid)).unwrap_err();
            assert_eq!(
                error, "下载编码器设置无效，请选择自动、显卡加速或仅 CPU",
                "{invalid:?}"
            );
        }

        for valid in [
            "h264_videotoolbox",
            "hevc_videotoolbox",
            "h264_nvenc",
            "hevc_nvenc",
            "h264_amf",
            "hevc_amf",
            "h264_qsv",
            "hevc_qsv",
            "h264_mf",
            "hevc_mf",
            "h264_vaapi",
            "hevc_vaapi",
            " H264_NVENC ",
            "Hevc_Qsv",
        ] {
            assert!(is_hardware_encoder_name(valid), "{valid}");
        }
        for invalid in [
            "",
            "h264",
            "h265_nvenc",
            "libx264",
            "h264_cpu",
            "h264_nvenc_\u{200b}",
            "nv12_nvenc",
            "h264_nvenc_extra",
            "hevc_videotoolboxx",
            "h264-nvenc",
            "h264_",
        ] {
            assert!(!is_hardware_encoder_name(invalid), "{invalid}");
        }
    }

    #[test]
    fn normalizes_max_concurrent_transcodes_range() {
        use serde_json::json;
        assert_eq!(MAX_CONCURRENT_TRANSCODES_MIN, 1);
        assert_eq!(MAX_CONCURRENT_TRANSCODES_MAX, 8);
        assert_eq!(DEFAULT_MAX_CONCURRENT_TRANSCODES, 1);
        assert_eq!(normalize_max_concurrent_transcodes(None), 1);
        assert_eq!(normalize_max_concurrent_transcodes(Some(&json!(4))), 4);
        assert_eq!(normalize_max_concurrent_transcodes(Some(&json!("6"))), 6);
        assert_eq!(normalize_max_concurrent_transcodes(Some(&json!(" 3 "))), 3);
        assert_eq!(normalize_max_concurrent_transcodes(Some(&json!("3abc"))), 3);
        assert_eq!(normalize_max_concurrent_transcodes(Some(&json!(1))), 1);
        assert_eq!(normalize_max_concurrent_transcodes(Some(&json!(8))), 8);
        assert_eq!(normalize_max_concurrent_transcodes(Some(&json!(3.5))), 3);
        assert_eq!(normalize_max_concurrent_transcodes(Some(&json!("2.9"))), 2);
        for invalid in [
            json!(0),
            json!(9),
            json!(-1),
            json!("0"),
            json!("9"),
            json!("bad"),
            json!(""),
            json!(null),
            json!(true),
            json!({}),
        ] {
            assert_eq!(
                normalize_max_concurrent_transcodes(Some(&invalid)),
                1,
                "{invalid}"
            );
        }
    }
}
