//! ByteVC2 conversion validation, command-line construction and progress helpers
//! compatible with `src/native/bytevc2.js`.

use crate::hardware::{hardware_encoder_args, parse_progress_seconds};
use regex::Regex;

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
        || !(max_bytes > 0.0)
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
    let video_args = match executable_encoder {
        Some(encoder) if encoder != "libx264" => hardware_encoder_args(encoder)?,
        Some(encoder) if encoder == "h264_videotoolbox" => hardware_encoder_args(encoder)?,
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
    let hardware_encoder = if fast_conversion {
        if hardware_available {
            if platform == "darwin" {
                Some("h264_videotoolbox")
            } else if platform == "win32" {
                Some("h264_nvenc")
            } else if platform == "linux" {
                Some("h264_nvenc")
            } else {
                None
            }
        } else {
            None
        }
    } else if platform == "darwin" && arch == "arm64" {
        Some("h264_videotoolbox")
    } else {
        None
    };
    let fallback_reason = if fast_conversion && hardware_encoder.is_none() {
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
        assert!(args.contains(&"out.mp4".into()) == false);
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
