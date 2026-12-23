//! Hardware encoder argument builders and input validation compatible with
//! `src/native/hardware-encoder.js` and `download-codec.js`.

use regex::Regex;
use std::path::Path;

pub fn hardware_encoder_args(encoder: &str) -> Result<Vec<String>, String> {
    let args: &[&str] = match encoder {
        "h264_videotoolbox" => &[
            "-c:v",
            encoder,
            "-allow_sw",
            "0",
            "-realtime",
            "0",
            "-q:v",
            "68",
            "-profile:v",
            "high",
            "-pix_fmt",
            "yuv420p",
            "-threads:v",
            "2",
        ],
        "h264_nvenc" => &[
            "-c:v",
            encoder,
            "-preset",
            "p4",
            "-rc",
            "vbr",
            "-cq",
            "21",
            "-b:v",
            "0",
            "-pix_fmt",
            "yuv420p",
            "-threads:v",
            "2",
        ],
        "h264_amf" => &[
            "-c:v",
            encoder,
            "-quality",
            "speed",
            "-rc",
            "cqp",
            "-qp_i",
            "26",
            "-qp_p",
            "26",
            "-pix_fmt",
            "yuv420p",
            "-threads:v",
            "2",
        ],
        _ => return Err("不支持的硬件编码器".into()),
    };
    Ok(args.iter().map(|s| s.to_string()).collect())
}

pub fn hevc_encoder_args(encoder: &str) -> Vec<String> {
    let args: &[&str] = match encoder {
        "hevc_videotoolbox" => &[
            "-c:v",
            encoder,
            "-allow_sw",
            "0",
            "-realtime",
            "0",
            "-q:v",
            "65",
            "-tag:v",
            "hvc1",
            "-pix_fmt",
            "yuv420p",
            "-threads:v",
            "2",
        ],
        "hevc_nvenc" => &[
            "-c:v",
            encoder,
            "-preset",
            "p4",
            "-rc",
            "vbr",
            "-cq",
            "24",
            "-b:v",
            "0",
            "-tag:v",
            "hvc1",
            "-pix_fmt",
            "yuv420p",
            "-threads:v",
            "2",
        ],
        "hevc_amf" => &[
            "-c:v",
            encoder,
            "-quality",
            "speed",
            "-rc",
            "cqp",
            "-qp_i",
            "26",
            "-qp_p",
            "26",
            "-tag:v",
            "hvc1",
            "-pix_fmt",
            "yuv420p",
            "-threads:v",
            "2",
        ],
        _ => &[
            "-c:v",
            "libx265",
            "-preset",
            "fast",
            "-crf",
            "25",
            "-tag:v",
            "hvc1",
            "-pix_fmt",
            "yuv420p",
            "-threads:v",
            "2",
        ],
    };
    args.iter().map(|s| s.to_string()).collect()
}

pub fn video_args_for_encoder(
    encoder: &str,
    target_codec: &str,
    fast_conversion: bool,
) -> Vec<String> {
    if target_codec == "hevc" {
        return hevc_encoder_args(encoder);
    }
    if fast_conversion && encoder != "libx264" {
        if let Ok(args) = hardware_encoder_args(encoder) {
            return args;
        }
    }
    if encoder == "h264_videotoolbox" {
        return [
            "-c:v",
            encoder,
            "-allow_sw",
            "0",
            "-realtime",
            "0",
            "-q:v",
            "68",
            "-profile:v",
            "high",
            "-pix_fmt",
            "yuv420p",
            "-threads:v",
            "2",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
    }
    [
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-crf",
        "23",
        "-pix_fmt",
        "yuv420p",
        "-threads:v",
        "2",
        "-x264-params",
        "lookahead_threads=1",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

pub fn hardware_candidates(platform: &str) -> Vec<&'static str> {
    match platform {
        "darwin" => vec!["h264_videotoolbox"],
        "win32" => vec!["h264_nvenc", "h264_amf"],
        "linux" => vec!["h264_nvenc"],
        _ => Vec::new(),
    }
}

pub fn hevc_candidates(platform: &str, arch: &str, fast_conversion: bool) -> Vec<&'static str> {
    let mut candidates = Vec::new();
    if platform == "darwin" && (fast_conversion || arch == "arm64") {
        candidates.push("hevc_videotoolbox");
    } else if fast_conversion && platform == "win32" {
        candidates.push("hevc_nvenc");
        candidates.push("hevc_amf");
    } else if fast_conversion && platform == "linux" {
        candidates.push("hevc_nvenc");
    }
    candidates.push("libx265");
    candidates
}

/// Classifies a stderr diagnostic as a terminal input/storage failure (no software fallback).
pub fn is_terminal_transcode_diagnostic(diagnostics: &str) -> bool {
    Regex::new(r"No space left|Permission denied|Input/output error|Disk quota|Read-only file system|File too large|Cannot allocate memory|Out of memory|Invalid data found|Error while decoding|Error submitting packet|corrupt|decryption")
        .unwrap()
        .is_match(diagnostics)
}

pub fn is_hardware_encoder_failure(diagnostics: &str) -> bool {
    Regex::new(r"Unknown encoder.*h264_(?:videotoolbox|nvenc|amf)|(?:cannot|failed to) create.*compression session|h264_(?:videotoolbox|nvenc|amf)[^\n]*(?:error|failed)|Error while opening encoder|Cannot load (?:nvcuda|libcuda|nvEncodeAPI|libnvidia-encode|amfrt64)|No capable devices found|Driver does not support|minimum required Nvidia driver|AMF[^\n]*(?:not available|not supported|failed|error)|CreateComponent[^\n]*(?:failed|null)")
        .unwrap()
        .is_match(diagnostics)
}

pub fn validate_probe_input(input_args: &[String]) -> Result<(), &'static str> {
    let encrypted = input_args.len() == 4
        && input_args[0] == "-decryption_key"
        && Regex::new(r"(?i)^[0-9a-f]{32}$")
            .unwrap()
            .is_match(&input_args[1]);
    let offset = if encrypted { 2 } else { 0 };
    if !(encrypted || input_args.len() == 2)
        || input_args.get(offset).map(|s| s != "-i").unwrap_or(true)
        || input_args
            .get(offset + 1)
            .and_then(|p| {
                let absolute = Path::new(p).is_absolute();
                absolute.then_some(p)
            })
            .is_none()
    {
        return Err("HARDWARE_PROBE_INPUT_FAILED");
    }
    Ok(())
}

pub fn parse_available_encoders(listing_stdout: &str) -> Vec<String> {
    listing_stdout
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let mut parts = trimmed.split_whitespace();
            let _first = parts.next()?;
            parts.next().map(|s| s.to_string())
        })
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn parse_progress_seconds(stdout: &str) -> Vec<f64> {
    stdout
        .lines()
        .filter_map(|line| line.trim().strip_prefix("out_time_us="))
        .filter_map(|v| v.parse::<u64>().ok())
        .map(|us| us as f64 / 1_000_000.0)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_args_match_platform_profiles() {
        assert_eq!(
            hardware_encoder_args("h264_videotoolbox").unwrap(),
            vec![
                "-c:v",
                "h264_videotoolbox",
                "-allow_sw",
                "0",
                "-realtime",
                "0",
                "-q:v",
                "68",
                "-profile:v",
                "high",
                "-pix_fmt",
                "yuv420p",
                "-threads:v",
                "2"
            ]
        );
        assert_eq!(
            hardware_encoder_args("h264_amf").unwrap().join(" "),
            "-c:v h264_amf -quality speed -rc cqp -qp_i 26 -qp_p 26 -pix_fmt yuv420p -threads:v 2"
        );
        assert!(hardware_encoder_args("libx264").is_err());
        assert_eq!(hevc_encoder_args("hevc_nvenc")[1], "hevc_nvenc");
        assert_eq!(
            hevc_encoder_args("libx265"),
            vec![
                "-c:v",
                "libx265",
                "-preset",
                "fast",
                "-crf",
                "25",
                "-tag:v",
                "hvc1",
                "-pix_fmt",
                "yuv420p",
                "-threads:v",
                "2"
            ]
        );
        assert_eq!(
            video_args_for_encoder("h264_nvenc", "h264", true),
            hardware_encoder_args("h264_nvenc").unwrap()
        );
        assert_eq!(
            video_args_for_encoder("libx264", "h264", false)[1],
            "libx264"
        );
        assert_eq!(hardware_candidates("win32"), vec!["h264_nvenc", "h264_amf"]);
        assert_eq!(hardware_candidates("linux"), vec!["h264_nvenc"]);
        assert_eq!(hevc_candidates("linux", "x64", false), vec!["libx265"]);
        assert_eq!(
            hevc_candidates("darwin", "arm64", false),
            vec!["hevc_videotoolbox", "libx265"]
        );
    }

    #[test]
    fn validates_input_shapes_and_diagnostics() {
        assert!(validate_probe_input(&["-i".into(), "/tmp/v.mp4".into()]).is_ok());
        assert!(validate_probe_input(&[
            "-decryption_key".into(),
            "a".repeat(32),
            "-i".into(),
            "/tmp/v.mp4".into()
        ])
        .is_ok());
        assert!(validate_probe_input(&["-i".into(), "relative.mp4".into()]).is_err());
        assert!(validate_probe_input(&[
            "-decryption_key".into(),
            "bad".to_string(),
            "-i".into(),
            "/tmp/v.mp4".into()
        ])
        .is_err());
        assert!(is_terminal_transcode_diagnostic("No space left on device"));
        assert!(!is_terminal_transcode_diagnostic(
            "Unknown encoder h264_nvenc"
        ));
        assert!(is_hardware_encoder_failure("Cannot load nvcuda.dll"));
        assert_eq!(
            parse_available_encoders(" V..... h264_nvenc NVENC\n V..... libx264 H.264\n"),
            vec!["h264_nvenc", "libx264"]
        );
        assert_eq!(
            parse_progress_seconds("out_time_us=1500000\nout_time_us=2500000\n"),
            vec![1.5, 2.5]
        );
    }
}
