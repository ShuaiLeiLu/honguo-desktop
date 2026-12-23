//! Merge plan calculation compatible with `src/native/merge-plan.js`.

use serde_json::{json, Value};

const VIDEO_FIELDS: [&str; 15] = [
    "codec_name",
    "codec_tag_string",
    "profile",
    "level",
    "width",
    "height",
    "pix_fmt",
    "sample_aspect_ratio",
    "r_frame_rate",
    "extradata_hash",
    "color_range",
    "color_space",
    "color_transfer",
    "color_primaries",
    "field_order",
];
const AUDIO_FIELDS: [&str; 6] = [
    "codec_name",
    "profile",
    "sample_rate",
    "channels",
    "channel_layout",
    "extradata_hash",
];

fn value_or_null(stream: Option<&Value>, key: &str) -> Value {
    stream
        .and_then(|s| s.get(key))
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or(Value::Null)
}

fn signature(stream: Option<&Value>, fields: &[&str]) -> String {
    if stream.is_none() {
        return String::new();
    }
    let list: Vec<Value> = fields
        .iter()
        .map(|key| value_or_null(stream, key))
        .collect();
    serde_json::to_string(&list).unwrap_or_default()
}

fn as_num(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::Null) | None => f64::NAN,
        _ => f64::NAN,
    }
}

fn num_zero(value: Option<&Value>) -> f64 {
    let n = as_num(value);
    if n.is_finite() {
        n
    } else {
        0.0
    }
}

pub fn read_merge_info(data: &Value) -> Option<Value> {
    let streams = data.get("streams").and_then(Value::as_array)?;
    let video = streams
        .iter()
        .find(|s| s.get("codec_type").and_then(Value::as_str) == Some("video"))?;
    let audio = streams
        .iter()
        .find(|s| s.get("codec_type").and_then(Value::as_str) == Some("audio"));
    let format = data.get("format");
    let duration = num_zero(format.and_then(|f| f.get("duration")));
    let format_bitrate = {
        let direct = num_zero(format.and_then(|f| f.get("bit_rate")));
        if direct != 0.0 {
            direct
        } else if duration != 0.0 {
            num_zero(format.and_then(|f| f.get("size"))) * 8.0 / duration
        } else {
            0.0
        }
    };
    let video_sig = signature(Some(video), &VIDEO_FIELDS);
    let audio_sig = signature(audio, &AUDIO_FIELDS);
    let time_base_sig = serde_json::to_string(&[
        video_sig.clone(),
        value_or_null(Some(video), "time_base").to_string(),
        audio_sig.clone(),
        value_or_null(audio, "time_base").to_string(),
    ])
    .unwrap_or_default();
    let audio_bitrate = if let Some(a) = audio {
        let ab = num_zero(a.get("bit_rate"));
        if ab != 0.0 {
            ab
        } else {
            96000.0
        }
    } else {
        0.0
    };
    let video_bitrate_direct = num_zero(video.get("bit_rate"));
    let video_bitrate = if video_bitrate_direct != 0.0 {
        video_bitrate_direct
    } else {
        (format_bitrate - audio_bitrate).max(0.0)
    };
    Some(json!({
        "codec": video.get("codec_name").cloned().unwrap_or(Value::Null),
        "w": video.get("width").cloned().unwrap_or(Value::Null),
        "h": video.get("height").cloned().unwrap_or(Value::Null),
        "audio": audio.is_some(),
        "duration": duration,
        "video": video,
        "audioStream": audio.cloned().unwrap_or(Value::Null),
        "videoSignature": video_sig,
        "audioSignature": audio_sig,
        "signature": time_base_sig,
        "videoBitrate": video_bitrate,
    }))
}

pub fn build_merge_plan(infos: &[Value], compatible: bool) -> Result<Value, String> {
    if infos.is_empty()
        || infos.iter().any(|info| {
            !(num_zero(info.get("duration")) > 0.0)
                || !(num_zero(info.get("w")) > 0.0)
                || !(num_zero(info.get("h")) > 0.0)
        })
    {
        return Err("分集缺少有效时长或画面尺寸".into());
    }
    let first = &infos[0];
    let first_codec = first.get("codec").and_then(Value::as_str).unwrap_or("");
    let total_duration: f64 = infos.iter().map(|i| num_zero(i.get("duration"))).sum();
    let same_codec = ["h264", "hevc"].contains(&first_codec)
        && infos
            .iter()
            .all(|i| i.get("codec").and_then(Value::as_str) == Some(first_codec));
    let video_mode = if same_codec && !(compatible && first_codec != "h264") {
        "copy"
    } else {
        "encode"
    };
    let first_video_sig = first
        .get("videoSignature")
        .and_then(Value::as_str)
        .unwrap_or("");
    let dynamic_video = infos
        .iter()
        .any(|i| i.get("videoSignature").and_then(Value::as_str) != Some(first_video_sig));
    let video_container = if video_mode == "copy" && first_codec == "hevc" && dynamic_video {
        "mpegts"
    } else {
        "mp4"
    };
    let video_tag: Option<String> = if video_container == "mpegts" {
        Some("hevc".replace("hevc", "hev1"))
    } else if video_mode == "encode" {
        if dynamic_video {
            Some("avc3".into())
        } else {
            None
        }
    } else if first_codec == "h264" && dynamic_video {
        Some("avc3".into())
    } else {
        None
    };
    let has_audio = infos
        .iter()
        .any(|i| i.get("audio").and_then(Value::as_bool) == Some(true));
    let first_audio_sig = first
        .get("audioSignature")
        .and_then(Value::as_str)
        .unwrap_or("");
    let first_audio_codec = first
        .get("audioStream")
        .and_then(|s| s.get("codec_name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let audio_mode = if !has_audio {
        "none"
    } else if video_mode == "encode"
        || infos.iter().any(|i| {
            let has_audio = i.get("audio").and_then(Value::as_bool) == Some(true);
            let extradata = i
                .get("audioStream")
                .and_then(|s| s.get("extradata_hash"))
                .and_then(Value::as_str)
                .map(|s| !s.is_empty())
                .unwrap_or(false);
            !has_audio
                || !extradata
                || i.get("audioSignature").and_then(Value::as_str) != Some(first_audio_sig)
        })
        || (compatible && first_audio_codec != "aac")
    {
        "encode"
    } else {
        "copy"
    };
    let first_video_tb = first
        .get("video")
        .and_then(|v| v.get("time_base"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let first_audio_tb = first
        .get("audioStream")
        .filter(|v| v.is_object())
        .and_then(|s| s.get("time_base"))
        .cloned()
        .unwrap_or(Value::Null);
    let remux = infos.iter().any(|i| {
        let vtb = i
            .get("video")
            .and_then(|v| v.get("time_base"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let atb = i
            .get("audioStream")
            .filter(|v| v.is_object())
            .and_then(|s| s.get("time_base"))
            .cloned()
            .unwrap_or(Value::Null);
        vtb != first_video_tb || atb != first_audio_tb
    });
    let r_frame_rate = first
        .get("video")
        .and_then(|v| v.get("r_frame_rate"))
        .and_then(Value::as_str)
        .unwrap_or("30/1");
    let parts: Vec<&str> = r_frame_rate.split('/').collect();
    let num = parts
        .first()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(f64::NAN);
    let den = if parts.len() > 1 {
        parts[1].parse::<f64>().ok().unwrap_or(f64::NAN)
    } else {
        1.0
    };
    let raw_fps = if den.is_finite() && den != 0.0 {
        num / den
    } else {
        f64::NAN
    };
    let fps = if raw_fps.is_finite() && raw_fps != 0.0 {
        raw_fps
    } else {
        30.0
    };
    let fps = fps.max(1.0).min(60.0);
    let source_rate: f64 = infos
        .iter()
        .map(|info| {
            let vb = num_zero(info.get("videoBitrate"));
            let base = if vb != 0.0 {
                vb
            } else {
                num_zero(info.get("w")) * num_zero(info.get("h")) * fps * 0.04
            };
            let factor = if info.get("codec").and_then(Value::as_str) == Some("hevc") {
                1.8
            } else {
                1.25
            };
            base * factor * num_zero(info.get("duration"))
        })
        .sum::<f64>()
        / total_duration;
    let video_bitrate = ((source_rate.max(300_000.0).min(20_000_000.0) / 1000.0).round()) * 1000.0;
    let audio_bitrate = if has_audio { 96000.0 } else { 0.0 };
    Ok(json!({
        "videoMode": video_mode,
        "videoContainer": video_container,
        "videoTag": video_tag,
        "audioMode": audio_mode,
        "remux": remux,
        "fps": fps,
        "videoBitrate": video_bitrate,
        "audioBitrate": audio_bitrate,
        "totalDuration": total_duration,
        "estimatedBytes": total_duration * (video_bitrate + audio_bitrate) / 8.0,
    }))
}

pub fn can_use_hardware_frames(infos: &[Value], encoder: &str) -> bool {
    encoder == "h264_videotoolbox"
        && infos.iter().all(|info| {
            let codec = info.get("codec").and_then(Value::as_str).unwrap_or("");
            let pix = info
                .get("video")
                .and_then(|v| v.get("pix_fmt"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let sar = info
                .get("video")
                .and_then(|v| v.get("sample_aspect_ratio"))
                .and_then(Value::as_str)
                .unwrap_or("");
            ["h264", "hevc"].contains(&codec)
                && pix == "yuv420p"
                && (sar.is_empty() || sar == "1:1")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ffprobe(codec: &str, w: u64, h: u64, audio: bool) -> Value {
        let mut streams = vec![json!({
            "codec_type": "video", "codec_name": codec, "codec_tag_string": codec, "profile": "High",
            "width": w, "height": h, "pix_fmt": "yuv420p", "r_frame_rate": "30/1", "time_base": "1/90000",
            "bit_rate": "2000000"
        })];
        if audio {
            streams.push(json!({
                "codec_type": "audio", "codec_name": "aac", "profile": "LC", "sample_rate": "44100",
                "channels": 2, "channel_layout": "stereo", "extradata_hash": "aa", "time_base": "1/44100", "bit_rate": "128000"
            }));
        }
        json!({"streams": streams, "format": {"duration": "60", "bit_rate": "2200000", "size": "1000"}})
    }

    #[test]
    fn reads_merge_info_signatures_and_bitrates() {
        let info = read_merge_info(&ffprobe("h264", 1080, 1920, true)).unwrap();
        assert_eq!(info["codec"], "h264");
        assert_eq!(info["w"], 1080);
        assert_eq!(info["audio"], true);
        assert_eq!(info["duration"], 60.0);
        assert_eq!(info["videoBitrate"], 2_000_000.0);
        assert!(!info["videoSignature"].as_str().unwrap().is_empty());
        assert!(info["signature"].as_str().unwrap().contains("1/90000"));
        assert!(read_merge_info(&json!({"streams": []})).is_none());
    }

    #[test]
    fn builds_copy_encode_mpegts_plans_and_validates_dimensions() {
        let a = read_merge_info(&ffprobe("h264", 1080, 1920, true)).unwrap();
        let b = a.clone();
        let plan = build_merge_plan(&[a.clone(), b.clone()], false).unwrap();
        assert_eq!(plan["videoMode"], "copy");
        assert_eq!(plan["videoContainer"], "mp4");
        assert_eq!(plan["audioMode"], "copy");
        assert_eq!(plan["videoBitrate"], 2_500_000.0);
        assert_eq!(plan["audioBitrate"], 96000.0);
        assert!(
            (plan["estimatedBytes"].as_f64().unwrap() - 120.0 * (2_500_000.0 + 96000.0) / 8.0)
                .abs()
                < 1.0
        );

        let compat = build_merge_plan(&[a.clone(), b.clone()], true).unwrap();
        assert_eq!(compat["videoMode"], "copy");
        assert_eq!(compat["audioMode"], "copy");

        let mut hevc_b = read_merge_info(&ffprobe("hevc", 1080, 1920, false)).unwrap();
        hevc_b["videoSignature"] = json!("different");
        let mut hevc_a = read_merge_info(&ffprobe("hevc", 1080, 1920, false)).unwrap();
        hevc_a["videoBitrate"] = json!(0);
        let plan = build_merge_plan(&[hevc_a, hevc_b], false).unwrap();
        assert_eq!(plan["videoContainer"], "mpegts");
        assert_eq!(plan["videoTag"], "hev1");
        assert_eq!(plan["audioMode"], "none");
        assert!(build_merge_plan(&[json!({"duration": 0.0, "w": 1, "h": 1})], false).is_err());
        assert!(
            cfg!(not(test))
                || can_use_hardware_frames(
                    &[
                        json!({"codec": "h264", "video": {"pix_fmt": "yuv420p", "sample_aspect_ratio": "1:1"}})
                    ],
                    "h264_videotoolbox"
                )
        );
        assert!(!can_use_hardware_frames(
            &[json!({"codec": "h264", "video": {"pix_fmt": "yuv444p"}})],
            "h264_videotoolbox"
        ));
    }
}
