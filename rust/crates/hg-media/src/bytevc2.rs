//! ByteVC2 conversion validation, command-line construction and progress helpers
//! compatible with `src/native/bytevc2.js`.

use crate::hardware::{hardware_encoder_args, hardware_encoder_input_args, parse_progress_seconds};
use regex::Regex;

pub const BYTEVC2_EXCLUSIVE_KEY: &str = "bytevc2";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bytevc2EncoderPreference {
    pub force_cpu: bool,
    pub use_hardware_probe: bool,
    pub preferred_encoders: Vec<String>,
}

/// Mirrors the download encoder handling in `convertBytevc2`.
pub fn bytevc2_encoder_preference(
    fast_conversion: bool,
    download_encoder: Option<&str>,
) -> Bytevc2EncoderPreference {
    let normalized = download_encoder
        .map(|value| value.trim().to_lowercase())
        .filter(|value| !value.is_empty());
    let force_cpu = normalized.as_deref() == Some("cpu");
    let preferred_encoders = normalized
        .as_deref()
        .filter(|value| *value != "auto" && *value != "cpu")
        .map(|value| vec![format!("h264_{value}")])
        .unwrap_or_default();
    Bytevc2EncoderPreference {
        force_cpu,
        use_hardware_probe: !force_cpu && fast_conversion,
        preferred_encoders,
    }
}

#[derive(Clone, Debug)]
pub struct Bytevc2Error {
    pub code: String,
    pub message: String,
}

impl Bytevc2Error {
    pub fn new(code: &str, message: &str) -> Self {
        Self {
            code: code.to_string(),
            message: message.to_string(),
        }
    }
}

pub fn validate_content_key(content_key: Option<&str>) -> Result<(), String> {
    if let Some(key) = content_key {
        if !Regex::new(r"(?i)^[a-f0-9]{32}$").unwrap().is_match(key) {
            return Err("片源解密密钥格式无效".into());
        }
    }
    Ok(())
}

pub fn validate_convert_args(
    executable: Option<&str>,
    input: Option<&str>,
    output: Option<&str>,
    content_key: Option<&str>,
    duration: f64,
    max_bytes: f64,
) -> Result<(), Bytevc2Error> {
    if executable.filter(|s| !s.is_empty()).is_none() {
        return Err(Bytevc2Error::new(
            "LOCAL_MEDIA_TOOL_ERROR",
            "未找到内置 ByteVC2 解码组件，请重新下载完整版本后重试",
        ));
    }
    if let Err(message) = validate_content_key(content_key) {
        return Err(Bytevc2Error::new("INVALID_OPTIONS", &message));
    }
    let input = input.unwrap_or("");
    let output = output.unwrap_or("");
    if !duration.is_finite()
        || duration <= 0.0
        || max_bytes <= 0.0
        || max_bytes.is_nan()
        || input.is_empty()
        || output.is_empty()
        || input == output
    {
        return Err(Bytevc2Error::new("INVALID_OPTIONS", "ByteVC2 视频参数无效"));
    }
    Ok(())
}

pub fn conversion_args(
    executable_encoder: Option<&str>,
    input: &str,
    output: &str,
    content_key: Option<&str>,
    fast_conversion: bool,
    max_bytes: Option<f64>,
    decoder_threads: usize,
) -> Result<Vec<String>, String> {
    conversion_args_with_encoder(
        executable_encoder,
        input,
        output,
        content_key,
        fast_conversion,
        max_bytes,
        decoder_threads,
        None,
    )
}

/// Builder supporting the optional `download_encoder` preference. `cpu`
/// forces software libx264; hardware encoders receive VAAPI input arguments.
#[allow(clippy::too_many_arguments)]
pub fn conversion_args_with_encoder(
    executable_encoder: Option<&str>,
    input: &str,
    output: &str,
    content_key: Option<&str>,
    fast_conversion: bool,
    max_bytes: Option<f64>,
    decoder_threads: usize,
    download_encoder: Option<&str>,
) -> Result<Vec<String>, String> {
    let preference = bytevc2_encoder_preference(fast_conversion, download_encoder);
    let encoder: Option<&str> = if preference.force_cpu {
        Some("libx264")
    } else {
        executable_encoder
    };
    let mut args = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-xerror".into(),
        "-protocol_whitelist".into(),
        "file,pipe".into(),
        "-filter_threads".into(),
        "1".into(),
        "-threads:v".into(),
        decoder_threads.to_string(),
    ];
    if let Some(encoder) = encoder {
        args.extend(hardware_encoder_input_args(encoder));
    }
    let input_args: Vec<String> = match content_key {
        Some(key) => vec![
            "-decryption_key".into(),
            key.into(),
            "-i".into(),
            input.into(),
        ],
        None => vec!["-i".into(), input.into()],
    };
    args.extend(input_args);
    args.extend(["-map".into(), "0:v:0".into(), "-map".into(), "0:a?".into()]);
    let video_args = match encoder {
        Some(encoder) if encoder != "libx264" => hardware_encoder_args(encoder)?,
        _ => vec![
            "-c:v".into(),
            "libx264".into(),
            "-preset".into(),
            "veryfast".into(),
            "-crf".into(),
            "23".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
            "-threads:v".into(),
            "2".into(),
            "-x264-params".into(),
            "lookahead_threads=1".into(),
        ],
    };
    let _ = fast_conversion;
    args.extend(video_args);
    args.extend([
        "-c:a".into(),
        "copy".into(),
        "-movflags".into(),
        "+faststart".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-nostats".into(),
    ]);
    if let Some(limit) = max_bytes.filter(|v| v.is_finite()) {
        args.extend(["-fs".into(), format!("{}", limit as i64)]);
    }
    args.extend(["-f".into(), "mp4".into(), output.into()]);
    Ok(args)
}

pub fn remaining_hardware_encoders(
    fast_conversion: bool,
    platform: &str,
    arch: &str,
    hardware_available: bool,
) -> (Vec<&'static str>, Option<&'static str>) {
    remaining_hardware_encoders_with_preference(
        fast_conversion,
        platform,
        arch,
        hardware_available,
        None,
    )
}

pub fn remaining_hardware_encoders_with_preference(
    fast_conversion: bool,
    platform: &str,
    arch: &str,
    hardware_available: bool,
    download_encoder: Option<&str>,
) -> (Vec<&'static str>, Option<&'static str>) {
    let preference = bytevc2_encoder_preference(fast_conversion, download_encoder);
    if preference.force_cpu {
        return (vec!["libx264"], None);
    }
    let preferred = preference
        .preferred_encoders
        .first()
        .map(|name| name.as_str());
    let preferred_static: Option<&'static str> = preferred.and_then(|name| {
        crate::hardware::platform_h264_candidates(platform)
            .iter()
            .copied()
            .find(|allowed| *allowed == name)
    });
    let hardware_encoder: Option<&'static str> = if preference.use_hardware_probe {
        if hardware_available {
            if preferred.is_some() {
                preferred_static
            } else if platform == "darwin" {
                Some("h264_videotoolbox")
            } else if matches!(platform, "win32" | "windows" | "linux") {
                Some("h264_nvenc")
            } else {
                None
            }
        } else {
            None
        }
    } else if preferred.is_some() {
        None
    } else if platform == "darwin" && arch == "arm64" {
        Some("h264_videotoolbox")
    } else {
        None
    };
    let fallback_reason = if preference.use_hardware_probe && hardware_encoder.is_none() {
        Some("unavailable")
    } else {
        None
    };
    match hardware_encoder {
        Some(enc) => (vec![enc, "libx264"], fallback_reason),
        None => (vec!["libx264"], fallback_reason),
    }
}

pub fn parse_progress(output_stdout: &str) -> Vec<f64> {
    parse_progress_seconds(output_stdout)
}

pub fn is_complete_output(
    size: u64,
    seconds: f64,
    duration: f64,
    max_bytes: f64,
) -> Result<(), Bytevc2Error> {
    if size as f64 >= max_bytes {
        return Err(Bytevc2Error::new(
            "MEDIA_TOO_LARGE",
            "本集转码后过大，请下载后播放",
        ));
    }
    if size == 0 || seconds < duration - 1.0 {
        return Err(Bytevc2Error::new(
            "INVALID_RESPONSE",
            "ByteVC2 转码结果不完整，请重试本集",
        ));
    }
    Ok(())
}

pub fn abort_error() -> Bytevc2Error {
    Bytevc2Error::new("ERR_CANCELED", "已取消 ByteVC2 转码")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_keys_and_arguments() {
        assert!(validate_content_key(Some(&"a".repeat(32))).is_ok());
        assert!(validate_content_key(Some("xyz")).is_err());
        assert!(
            validate_convert_args(None, Some("/in"), Some("/out"), None, 60.0, 1000.0)
                .unwrap_err()
                .message
                .contains("未找到内置")
        );
        assert!(
            validate_convert_args(Some("/ff"), Some("/in"), Some("/in"), None, 60.0, 1000.0)
                .is_err()
        );
        assert!(
            validate_convert_args(Some("/ff"), Some("/in"), Some("/out"), None, 0.0, 1000.0)
                .is_err()
        );
        let args = conversion_args(
            Some("libx264"),
            "/in.mp4",
            "/out.mp4",
            Some(&"b".repeat(32)),
            false,
            Some(1000.0),
            2,
        )
        .unwrap();
        assert_eq!(args.iter().filter(|a| *a == "-decryption_key").count(), 1);
        assert!(!args.contains(&"out.mp4".into()));
        assert_eq!(args.iter().filter(|a| *a == "libx264").count(), 1);
        assert!(args.windows(2).any(|w| w == ["-fs", "1000"]));
        let hw = conversion_args(
            Some("h264_nvenc"),
            "/in.mp4",
            "/out.mp4",
            None,
            true,
            None,
            4,
        )
        .unwrap();
        assert!(hw.contains(&"h264_nvenc".into()));
        assert!(!hw.iter().any(|a| a == "-fs"));
        let (encoders, reason) = remaining_hardware_encoders(false, "darwin", "arm64", false);
        assert_eq!(encoders, vec!["h264_videotoolbox", "libx264"]);
        assert!(reason.is_none());
        let (encoders, reason) = remaining_hardware_encoders(true, "linux", "x64", false);
        assert_eq!(encoders, vec!["libx264"]);
        assert_eq!(reason, Some("unavailable"));
        // download_encoder preference builders: cpu forces software, vaapi adds input args.
        assert_eq!(
            bytevc2_encoder_preference(true, Some("cpu")),
            Bytevc2EncoderPreference {
                force_cpu: true,
                use_hardware_probe: false,
                preferred_encoders: Vec::new(),
            }
        );
        assert_eq!(
            bytevc2_encoder_preference(true, Some("nvenc")).preferred_encoders,
            vec!["h264_nvenc".to_string()]
        );
        let cpu_args = conversion_args_with_encoder(
            Some("h264_nvenc"),
            "/in.mp4",
            "/out.mp4",
            None,
            true,
            None,
            4,
            Some("cpu"),
        )
        .unwrap();
        assert!(!cpu_args.contains(&"h264_nvenc".into()));
        assert!(cpu_args.windows(2).any(|w| w == ["-threads:v", "4"]));
        let vaapi_args = conversion_args_with_encoder(
            Some("h264_vaapi"),
            "/in.mp4",
            "/out.mp4",
            None,
            true,
            None,
            4,
            Some("vaapi"),
        )
        .unwrap();
        let device = vaapi_args
            .iter()
            .position(|a| a == "-vaapi_device")
            .unwrap();
        let input = vaapi_args.iter().position(|a| a == "-i").unwrap();
        assert!(device < input);
        assert_eq!(vaapi_args[device + 1], "/dev/dri/renderD128");
        let (encoders, reason) =
            remaining_hardware_encoders_with_preference(true, "linux", "x64", true, Some("cpu"));
        assert_eq!(encoders, vec!["libx264"]);
        assert!(reason.is_none());
    }

    #[test]
    fn verifies_output_completeness_and_diagnostics() {
        assert!(is_complete_output(100, 60.0, 60.0, 1000.0).is_ok());
        assert_eq!(
            is_complete_output(100, 50.0, 60.0, 1000.0)
                .unwrap_err()
                .code,
            "INVALID_RESPONSE"
        );
        assert_eq!(
            is_complete_output(1000, 60.0, 60.0, 1000.0)
                .unwrap_err()
                .code,
            "MEDIA_TOO_LARGE"
        );
        assert!(parse_progress("out_time_us=2000000\n").contains(&2.0));
        assert_eq!(abort_error().code, "ERR_CANCELED");
    }
}
