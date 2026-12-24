//! Hardware encoder argument builders and input validation compatible with
//! `src/native/hardware-encoder.js` and `download-codec.js`.

use crate::transcode::RunResult;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::OnceLock;

pub const PLATFORM_H264_CANDIDATES_DARWIN: [&str; 1] = ["h264_videotoolbox"];
pub const PLATFORM_H264_CANDIDATES_WIN32: [&str; 4] =
    ["h264_nvenc", "h264_amf", "h264_qsv", "h264_mf"];
pub const PLATFORM_H264_CANDIDATES_LINUX: [&str; 3] = ["h264_nvenc", "h264_vaapi", "h264_qsv"];
pub const PLATFORM_HEVC_CANDIDATES_DARWIN: [&str; 1] = ["hevc_videotoolbox"];
pub const PLATFORM_HEVC_CANDIDATES_WIN32: [&str; 4] =
    ["hevc_nvenc", "hevc_amf", "hevc_qsv", "hevc_mf"];
pub const PLATFORM_HEVC_CANDIDATES_LINUX: [&str; 3] = ["hevc_nvenc", "hevc_vaapi", "hevc_qsv"];

/// H.264 hardware candidates per platform, matching `PLATFORM_H264_CANDIDATES`.
pub fn platform_h264_candidates(platform: &str) -> &'static [&'static str] {
    match platform {
        "darwin" => &PLATFORM_H264_CANDIDATES_DARWIN,
        "win32" | "windows" => &PLATFORM_H264_CANDIDATES_WIN32,
        "linux" => &PLATFORM_H264_CANDIDATES_LINUX,
        _ => &[],
    }
}

/// HEVC hardware candidates per platform, matching `PLATFORM_HEVC_CANDIDATES`.
pub fn platform_hevc_candidates(platform: &str) -> &'static [&'static str] {
    match platform {
        "darwin" => &PLATFORM_HEVC_CANDIDATES_DARWIN,
        "win32" | "windows" => &PLATFORM_HEVC_CANDIDATES_WIN32,
        "linux" => &PLATFORM_HEVC_CANDIDATES_LINUX,
        _ => &[],
    }
}

/// Input arguments needed before `-i` for a hardware encoder (VAAPI device).
pub fn hardware_encoder_input_args(encoder: &str) -> Vec<String> {
    if encoder == "h264_vaapi" || encoder == "hevc_vaapi" {
        vec!["-vaapi_device".into(), "/dev/dri/renderD128".into()]
    } else {
        Vec::new()
    }
}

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
        "h264_qsv" => &[
            "-c:v",
            encoder,
            "-preset",
            "veryfast",
            "-global_quality",
            "23",
            "-pix_fmt",
            "nv12",
            "-threads:v",
            "2",
        ],
        "h264_mf" => &[
            "-c:v",
            encoder,
            "-rate_control",
            "quality",
            "-quality",
            "75",
            "-pix_fmt",
            "yuv420p",
            "-threads:v",
            "2",
        ],
        "h264_vaapi" => &[
            "-vf",
            "format=nv12,hwupload",
            "-c:v",
            encoder,
            "-qp",
            "23",
            "-threads:v",
            "2",
        ],
        _ => return Err("不支持的硬件编码器".into()),
    };
    Ok(args.iter().map(|s| s.to_string()).collect())
}

pub fn hardware_hevc_encoder_args(encoder: &str) -> Result<Vec<String>, String> {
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
        "hevc_qsv" => &[
            "-c:v",
            encoder,
            "-preset",
            "veryfast",
            "-global_quality",
            "25",
            "-tag:v",
            "hvc1",
            "-pix_fmt",
            "nv12",
            "-threads:v",
            "2",
        ],
        "hevc_mf" => &[
            "-c:v",
            encoder,
            "-rate_control",
            "quality",
            "-quality",
            "70",
            "-tag:v",
            "hvc1",
            "-pix_fmt",
            "yuv420p",
            "-threads:v",
            "2",
        ],
        "hevc_vaapi" => &[
            "-vf",
            "format=nv12,hwupload",
            "-c:v",
            encoder,
            "-qp",
            "25",
            "-tag:v",
            "hvc1",
            "-threads:v",
            "2",
        ],
        _ => return Err("不支持的硬件编码器".into()),
    };
    Ok(args.iter().map(|s| s.to_string()).collect())
}

/// Matches `hardwareEncoderFamily`; hardware families or `"cpu"`, else `""`.
pub fn hardware_encoder_family(encoder: &str) -> &'static str {
    let name = encoder.trim().to_ascii_lowercase();
    let suffix = name
        .strip_prefix("h264_")
        .or_else(|| name.strip_prefix("hevc_"));
    if let Some(family) = suffix {
        if matches!(
            family,
            "videotoolbox" | "nvenc" | "amf" | "qsv" | "mf" | "vaapi"
        ) {
            return match family {
                "videotoolbox" => "videotoolbox",
                "nvenc" => "nvenc",
                "amf" => "amf",
                "qsv" => "qsv",
                "mf" => "mf",
                "vaapi" => "vaapi",
                _ => "",
            };
        }
    }
    if matches!(name.as_str(), "libx264" | "libx265" | "libopenh264") {
        "cpu"
    } else {
        ""
    }
}

/// Human-readable label matching `hardwareEncoderLabel`.
pub fn hardware_encoder_label(encoder: &str) -> String {
    let family = hardware_encoder_family(encoder);
    let key = if family.is_empty() {
        encoder.trim().to_ascii_lowercase()
    } else {
        family.to_string()
    };
    let label = match key.as_str() {
        "videotoolbox" => "Apple VideoToolbox",
        "nvenc" => "NVIDIA NVENC",
        "amf" => "AMD AMF",
        "qsv" => "Intel QSV",
        "mf" => "Windows MediaFoundation",
        "vaapi" => "Linux VAAPI",
        "cpu" => "CPU",
        _ => return encoder.to_string(),
    };
    label.to_string()
}

/// Matches `isHardwareEncoderName`.
pub fn is_hardware_encoder_name(encoder: &str) -> bool {
    let name = encoder.trim().to_ascii_lowercase();
    matches!(
        hardware_encoder_family(&name),
        "videotoolbox" | "nvenc" | "amf" | "qsv" | "mf" | "vaapi"
    )
}

pub fn hevc_encoder_args(encoder: &str) -> Vec<String> {
    if is_hardware_encoder_name(encoder) {
        if let Ok(args) = hardware_hevc_encoder_args(encoder) {
            return args;
        }
    }
    [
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
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

pub fn video_args_for_encoder(
    encoder: &str,
    target_codec: &str,
    fast_conversion: bool,
) -> Vec<String> {
    if target_codec == "hevc" {
        return hevc_encoder_args(encoder);
    }
    if is_hardware_encoder_name(encoder) {
        if let Ok(args) = hardware_encoder_args(encoder) {
            return args;
        }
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
    platform_h264_candidates(platform).to_vec()
}

pub fn hevc_candidates(platform: &str, arch: &str, fast_conversion: bool) -> Vec<&'static str> {
    let mut candidates = Vec::new();
    if platform == "darwin" && (fast_conversion || arch == "arm64") {
        candidates.push("hevc_videotoolbox");
    } else if fast_conversion && matches!(platform, "win32" | "windows" | "linux") {
        candidates.extend(platform_hevc_candidates(platform).iter().copied());
    }
    candidates.push("libx265");
    candidates
}

fn terminal_diagnostic_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"No space left|Permission denied|Input/output error|Disk quota|Read-only file system|File too large|Cannot allocate memory|Out of memory|Invalid data found|Error while decoding|Error submitting packet|corrupt|decryption")
            .unwrap()
    })
}

/// Classifies a stderr diagnostic as a terminal input/storage failure (no software fallback).
pub fn is_terminal_transcode_diagnostic(diagnostics: &str) -> bool {
    terminal_diagnostic_regex().is_match(diagnostics)
}

fn hardware_failure_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"Unknown encoder.*h264_(?:videotoolbox|nvenc|amf|qsv|mf|vaapi)|(?:cannot|failed to) create.*compression session|h264_(?:videotoolbox|nvenc|amf|qsv|mf|vaapi)[^\n]*(?:error|failed)|Error while opening encoder|Cannot load (?:nvcuda|libcuda|nvEncodeAPI|libnvidia-encode|amfrt64)|No capable devices found|Driver does not support|minimum required Nvidia driver|AMF[^\n]*(?:not available|not supported|failed|error)|CreateComponent[^\n]*(?:failed|null)|Device creation failed|No VA display|vaapi_device|hwupload|MFXInit|libmfx|MFStartup|MediaFoundation")
            .unwrap()
    })
}

pub fn is_hardware_encoder_failure(diagnostics: &str) -> bool {
    hardware_failure_regex().is_match(diagnostics)
}

fn decryption_key_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^[0-9a-f]{32}$").unwrap())
}

pub fn validate_probe_input(input_args: &[String]) -> Result<(), &'static str> {
    let encrypted = input_args.len() == 4
        && input_args[0] == "-decryption_key"
        && decryption_key_regex().is_match(&input_args[1]);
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

fn frame_progress_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^frame=\s*[1-9]\d*\s*$").unwrap())
}

pub fn stdout_reports_encoded_frames(stdout: &str) -> bool {
    frame_progress_regex().is_match(stdout)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedEncoderFamily {
    pub id: String,
    pub label: String,
    pub compiled_h264: bool,
    pub compiled_hevc: bool,
    pub h264: bool,
    pub hevc: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EncoderCodecList {
    pub h264: Vec<String>,
    pub hevc: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareEncoderDetection {
    pub platform: String,
    pub ffmpeg_available: bool,
    pub compiled: EncoderCodecList,
    pub available: EncoderCodecList,
    pub has_libx264: bool,
    pub has_libx265: bool,
    pub recommended_h264: Option<String>,
    pub recommended_hevc: Option<String>,
    pub encoders: Vec<DetectedEncoderFamily>,
}

fn empty_detection(platform: &str, ffmpeg_available: bool) -> HardwareEncoderDetection {
    HardwareEncoderDetection {
        platform: platform.to_string(),
        ffmpeg_available,
        compiled: EncoderCodecList::default(),
        available: EncoderCodecList::default(),
        has_libx264: false,
        has_libx265: false,
        recommended_h264: Some("libx264".into()),
        recommended_hevc: None,
        encoders: Vec::new(),
    }
}

/// Detects compiled and usable hardware encoders using an injectable probe
/// runner, matching `detectHardwareEncoders` in `hardware-encoder.js`.
pub fn detect_hardware_encoders_with<F>(
    executable: Option<&str>,
    platform: &str,
    mut probe_runner: F,
) -> HardwareEncoderDetection
where
    F: FnMut(&str, &[String]) -> Result<RunResult, String>,
{
    let executable = executable.filter(|e| !e.is_empty());
    let Some(executable) = executable else {
        return empty_detection(platform, false);
    };
    let h264_candidates = platform_h264_candidates(platform);
    let hevc_candidates = platform_hevc_candidates(platform);
    let listed = match probe_runner(
        executable,
        &["-hide_banner".to_string(), "-encoders".to_string()],
    ) {
        Ok(result) if result.code == 0 => result,
        _ => return empty_detection(platform, true),
    };
    let listed_set: std::collections::HashSet<String> = parse_available_encoders(&listed.stdout)
        .into_iter()
        .collect();
    let has_libx264 = listed_set.contains("libx264");
    let has_libx265 = listed_set.contains("libx265");
    let compiled_h264: Vec<String> = h264_candidates
        .iter()
        .filter(|name| listed_set.contains(**name))
        .map(|s| s.to_string())
        .collect();
    let compiled_hevc: Vec<String> = hevc_candidates
        .iter()
        .filter(|name| listed_set.contains(**name))
        .map(|s| s.to_string())
        .collect();

    let probe_synthetic = |encoder: &str, is_hevc: bool, runner: &mut F| -> bool {
        let prefix_args = hardware_encoder_input_args(encoder);
        let enc_args = if is_hevc {
            hardware_hevc_encoder_args(encoder)
        } else {
            hardware_encoder_args(encoder)
        };
        let Ok(enc_args) = enc_args else {
            return false;
        };
        let mut args: Vec<String> = [
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-progress",
            "pipe:1",
            "-nostats",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        args.extend(prefix_args);
        args.extend(
            [
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=256x256:d=0.1:r=24",
                "-frames:v",
                "2",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        args.extend(enc_args);
        args.extend(["-f", "null", "-"].iter().map(|s| s.to_string()));
        match runner(executable, &args) {
            Ok(result) => result.code == 0 && stdout_reports_encoded_frames(&result.stdout),
            Err(_) => false,
        }
    };

    let mut available_h264 = Vec::new();
    for encoder in &compiled_h264 {
        if probe_synthetic(encoder, false, &mut probe_runner) {
            available_h264.push(encoder.clone());
        }
    }
    let mut available_hevc = Vec::new();
    for encoder in &compiled_hevc {
        if probe_synthetic(encoder, true, &mut probe_runner) {
            available_hevc.push(encoder.clone());
        }
    }

    let mut families: Vec<&'static str> = Vec::new();
    for name in h264_candidates.iter().chain(hevc_candidates.iter()) {
        let family = hardware_encoder_family(name);
        if !family.is_empty() && family != "cpu" && !families.contains(&family) {
            families.push(family);
        }
    }
    let encoders = families
        .iter()
        .map(|id| {
            let h264_name = format!("h264_{id}");
            let hevc_name = format!("hevc_{id}");
            DetectedEncoderFamily {
                id: (*id).to_string(),
                label: match *id {
                    "videotoolbox" => "Apple VideoToolbox",
                    "nvenc" => "NVIDIA NVENC",
                    "amf" => "AMD AMF",
                    "qsv" => "Intel QSV",
                    "mf" => "Windows MediaFoundation",
                    "vaapi" => "Linux VAAPI",
                    other => other,
                }
                .to_string(),
                compiled_h264: compiled_h264.contains(&h264_name),
                compiled_hevc: compiled_hevc.contains(&hevc_name),
                h264: available_h264.contains(&h264_name),
                hevc: available_hevc.contains(&hevc_name),
            }
        })
        .collect();

    let recommended_h264 = available_h264
        .first()
        .cloned()
        .or_else(|| has_libx264.then(|| "libx264".to_string()));
    let recommended_hevc = available_hevc
        .first()
        .cloned()
        .or_else(|| has_libx265.then(|| "libx265".to_string()));
    HardwareEncoderDetection {
        platform: platform.to_string(),
        ffmpeg_available: true,
        compiled: EncoderCodecList {
            h264: compiled_h264,
            hevc: compiled_hevc,
        },
        available: EncoderCodecList {
            h264: available_h264,
            hevc: available_hevc,
        },
        has_libx264,
        has_libx265,
        recommended_h264,
        recommended_hevc,
        encoders,
    }
}

/// Real detection using the bundled/selected ffmpeg with bounded timeouts and
/// local media environment sanitization.
pub fn detect_hardware_encoders(
    executable: Option<&str>,
    platform: &str,
) -> HardwareEncoderDetection {
    let Some(executable) = executable.filter(|e| !e.is_empty()) else {
        return empty_detection(platform, false);
    };
    let bound: u64 = 8000;
    let env = crate::ffmpeg::local_media_env(&std::env::vars().collect(), executable, platform);
    let runner = crate::ffmpeg::StdProcessRunner;
    detect_hardware_encoders_with(Some(executable), platform, |exe, args| {
        let timeout = if args.iter().any(|a| a == "-encoders") {
            bound.min(3000)
        } else {
            bound
        };
        let output =
            crate::ffmpeg::ProcessRunner::run(&runner, exe, args, Some(&env), timeout, None);
        if output.spawn_error.is_some() {
            return Err(output.spawn_error.unwrap_or_default());
        }
        if output.timed_out || output.cancelled {
            return Err("probe failed".into());
        }
        Ok(RunResult {
            code: output.code.unwrap_or(-1),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    })
}

pub use crate::transcode::pick_hardware_encoder_with;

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
        assert_eq!(
            hardware_encoder_args("h264_qsv").unwrap().join(" "),
            "-c:v h264_qsv -preset veryfast -global_quality 23 -pix_fmt nv12 -threads:v 2"
        );
        assert_eq!(
            hardware_encoder_args("h264_mf").unwrap().join(" "),
            "-c:v h264_mf -rate_control quality -quality 75 -pix_fmt yuv420p -threads:v 2"
        );
        assert_eq!(
            hardware_encoder_args("h264_vaapi").unwrap().join(" "),
            "-vf format=nv12,hwupload -c:v h264_vaapi -qp 23 -threads:v 2"
        );
        assert!(hardware_encoder_args("libx264").is_err());
        assert_eq!(
            hardware_hevc_encoder_args("hevc_qsv").unwrap().join(" "),
            "-c:v hevc_qsv -preset veryfast -global_quality 25 -tag:v hvc1 -pix_fmt nv12 -threads:v 2"
        );
        assert_eq!(
            hardware_hevc_encoder_args("hevc_vaapi").unwrap().join(" "),
            "-vf format=nv12,hwupload -c:v hevc_vaapi -qp 25 -tag:v hvc1 -threads:v 2"
        );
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
        assert_eq!(
            hardware_candidates("win32"),
            vec!["h264_nvenc", "h264_amf", "h264_qsv", "h264_mf"]
        );
        assert_eq!(
            hardware_candidates("linux"),
            vec!["h264_nvenc", "h264_vaapi", "h264_qsv"]
        );
        assert_eq!(hevc_candidates("linux", "x64", false), vec!["libx265"]);
        assert_eq!(
            hevc_candidates("darwin", "arm64", false),
            vec!["hevc_videotoolbox", "libx265"]
        );
        assert_eq!(
            platform_h264_candidates("windows"),
            &["h264_nvenc", "h264_amf", "h264_qsv", "h264_mf"]
        );
        assert_eq!(platform_hevc_candidates("freebsd"), &[] as &[&str]);
        assert_eq!(
            hardware_encoder_input_args("h264_vaapi"),
            vec!["-vaapi_device", "/dev/dri/renderD128"]
        );
        assert!(hardware_encoder_input_args("h264_nvenc").is_empty());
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
        assert!(is_hardware_encoder_failure("Device creation failed: -1"));
        assert!(is_hardware_encoder_failure("No VA display found"));
        assert!(is_hardware_encoder_failure("MFXInit failed"));
        assert!(is_hardware_encoder_failure("Unknown encoder h264_vaapi"));
        assert_eq!(
            parse_available_encoders(" V..... h264_nvenc NVENC\n V..... libx264 H.264\n"),
            vec!["h264_nvenc", "libx264"]
        );
        assert_eq!(
            parse_progress_seconds("out_time_us=1500000\nout_time_us=2500000\n"),
            vec![1.5, 2.5]
        );
    }

    #[test]
    fn encoder_family_and_labels_match_js() {
        assert_eq!(hardware_encoder_family("h264_nvenc"), "nvenc");
        assert_eq!(hardware_encoder_family(" hevc_vaapi "), "vaapi");
        assert_eq!(hardware_encoder_family("libx264"), "cpu");
        assert_eq!(hardware_encoder_family("libopenh264"), "cpu");
        assert_eq!(hardware_encoder_family("h264_bogus"), "");
        assert_eq!(hardware_encoder_family("copy"), "");
        assert_eq!(hardware_encoder_label("h264_qsv"), "Intel QSV");
        assert_eq!(hardware_encoder_label("libx265"), "CPU");
        assert_eq!(hardware_encoder_label("unknown_encoder"), "unknown_encoder");
        assert!(is_hardware_encoder_name("hevc_mf"));
        assert!(!is_hardware_encoder_name("libx264"));
        assert!(!is_hardware_encoder_name("h264_bogus"));
    }

    #[test]
    fn detects_compiled_and_available_encoders_like_js() {
        let mut encode_spawns = 0;
        let detected = detect_hardware_encoders_with(
            Some("/bundled/ffmpeg"),
            "win32",
            |_e, args| {
                if args.iter().any(|a| a == "-encoders") {
                    return Ok(RunResult {
                    code: 0,
                    stdout: " V..... libx264 x264\n V..... h264_nvenc NVIDIA\n V..... h264_amf AMD\n".into(),
                    stderr: String::new(),
                });
                }
                encode_spawns += 1;
                if encode_spawns == 1 {
                    Ok(RunResult {
                        code: 1,
                        stdout: "frame=0\n".into(),
                        stderr: "Cannot load nvcuda.dll".into(),
                    })
                } else {
                    Ok(RunResult {
                        code: 0,
                        stdout: "frame=2\n".into(),
                        stderr: String::new(),
                    })
                }
            },
        );
        assert!(detected.ffmpeg_available);
        assert_eq!(
            detected.compiled.h264,
            vec!["h264_nvenc".to_string(), "h264_amf".to_string()]
        );
        assert_eq!(detected.available.h264, vec!["h264_amf".to_string()]);
        assert_eq!(detected.recommended_h264.as_deref(), Some("h264_amf"));
        assert!(detected.has_libx264);
        assert!(!detected.has_libx265);
        assert_eq!(
            detected
                .encoders
                .iter()
                .find(|item| item.id == "amf")
                .map(|item| item.h264),
            Some(true)
        );
        assert_eq!(
            detected
                .encoders
                .iter()
                .find(|item| item.id == "nvenc")
                .map(|item| item.h264),
            Some(false)
        );
        // Missing executable and failed listing shapes.
        let missing = detect_hardware_encoders_with(None, "win32", |_e, _a| {
            panic!("must not spawn without executable")
        });
        assert!(!missing.ffmpeg_available);
        assert_eq!(missing.recommended_h264.as_deref(), Some("libx264"));
        assert_eq!(missing.recommended_hevc, None);
        let unavailable = detect_hardware_encoders_with(Some("/ffmpeg"), "linux", |_e, _a| {
            Ok(RunResult {
                code: 1,
                ..Default::default()
            })
        });
        assert!(unavailable.ffmpeg_available);
        assert!(unavailable.available.h264.is_empty());
    }
}
