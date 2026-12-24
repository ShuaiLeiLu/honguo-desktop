//! Player interaction helpers compatible with `src/components/playerHelpers.mjs`.

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const PREFETCH_RETRY_MS: u64 = 15_000;
pub const PREFETCH_AHEAD: usize = 2;
pub const AUTO_ONLINE_QUALITIES: [&str; 3] = ["1080p", "720p", "auto"];
pub const LOCAL_SAVE_INTERVAL_MS: u64 = 5000;
pub const FAST_RATE_SAVE_INTERVAL_MS: u64 = 2500;
pub const LOCAL_SAVE_MIN_DELTA_SECONDS: f64 = 3.0;
pub const FAST_RATE_SAVE_DELTA_SECONDS: f64 = 5.0;
pub const CLOUD_SYNC_INTERVAL_MS: u64 = 15000;
pub const SEEK_SAVE_DEBOUNCE_MS: u64 = 400;
pub const SERIES_SKIP_SECONDS_MAX: f64 = 600.0;

pub fn local_media_key(series_id: &str, episode: &Value) -> String {
    let field = |key: &str| episode.get(key).cloned().unwrap_or(Value::Null);
    json!([
        series_id,
        field("vid"),
        field("vid_index"),
        field("fileUrl"),
        field("fileSize"),
        field("taskId"),
    ])
    .to_string()
}

pub fn playback_qualities(quality: &str, series_id: &str) -> Vec<String> {
    if quality == "auto"
        && !Regex::new(r"^(xifan|hema|reelshort|dramabox|custom):")
            .unwrap()
            .is_match(series_id)
    {
        return AUTO_ONLINE_QUALITIES
            .iter()
            .map(|s| s.to_string())
            .collect();
    }
    vec![if quality == "compat" {
        "auto".to_string()
    } else {
        quality.to_string()
    }]
}

pub fn rejects_playback_source(result: &Value) -> bool {
    let code = result.get("code").and_then(Value::as_str).unwrap_or("");
    if Regex::new(r"^(?:DEVICE_REGISTRATION_FAILED|BUSINESS_REJECTED|SECURITY_BLOCKED)$")
        .unwrap()
        .is_match(code)
    {
        return true;
    }
    result
        .get("sources")
        .and_then(Value::as_array)
        .map(|sources| {
            sources.iter().any(|item| {
                item.get("source").and_then(Value::as_str) == Some("app")
                    && Regex::new(r"^(?:DEVICE_REGISTRATION_FAILED|HTTP_(?:403|429)|BUSINESS_REJECTED|SECURITY_BLOCKED)$")
                        .unwrap()
                        .is_match(item.get("code").and_then(Value::as_str).unwrap_or(""))
            })
        })
        .unwrap_or(false)
}

pub fn stops_quality_fallback(result: &Value) -> bool {
    if result.get("cancelled").and_then(Value::as_bool) == Some(true)
        || result.get("code").and_then(Value::as_str) == Some("ERR_CANCELED")
        || rejects_playback_source(result)
        || result.get("code").and_then(Value::as_str) == Some("EMPTY_RESPONSE")
    {
        return true;
    }
    result
        .get("sources")
        .and_then(Value::as_array)
        .map(|sources| {
            sources.iter().any(|item| {
                item.get("source").and_then(Value::as_str) == Some("app")
                    && item.get("code").and_then(Value::as_str) == Some("EMPTY_RESPONSE")
            })
        })
        .unwrap_or(false)
}

pub fn is_hevc(codec: &str) -> bool {
    Regex::new(r"(?i)^(hevc|h265|h265_hvc1|hvc1|hev1|bytevc1)$")
        .unwrap()
        .is_match(codec)
}

pub fn is_h264(codec: &str) -> bool {
    Regex::new(r"(?i)^(h264|avc|avc1)$")
        .unwrap()
        .is_match(codec)
}

pub fn active_software_stream_extension(
    stream_extension: Option<&str>,
    compat_url: Option<&str>,
) -> String {
    if compat_url.filter(|s| !s.is_empty()).is_some() {
        String::new()
    } else {
        stream_extension.unwrap_or("").to_string()
    }
}

pub fn normalize_skip_seconds(value: Option<&Value>) -> f64 {
    let n = match value {
        Some(Value::Number(num)) => num.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::Null) | None => 0.0,
        _ => 0.0,
    };
    if !n.is_finite() {
        return 0.0;
    }
    (n + 0.5).floor().clamp(0.0, SERIES_SKIP_SECONDS_MAX)
}

pub fn normalize_series_skip_settings(value: Option<&Value>) -> Value {
    json!({
        "intro": normalize_skip_seconds(value.and_then(|v| v.get("intro"))),
        "outro": normalize_skip_seconds(value.and_then(|v| v.get("outro"))),
    })
}

pub fn series_intro_seek_time(requested: f64, duration: f64, intro: Option<&Value>) -> f64 {
    let start = requested.max(0.0);
    let limit = if duration.is_finite() && duration > 0.0 {
        (duration - 5.0).max(0.0)
    } else {
        f64::INFINITY
    };
    start.max(normalize_skip_seconds(intro).min(limit))
}

pub fn reaches_series_outro(current_time: f64, duration: f64, outro: Option<&Value>) -> bool {
    let seconds = normalize_skip_seconds(outro);
    seconds > 0.0
        && duration.is_finite()
        && duration > 0.0
        && current_time >= duration - seconds.min((duration - 5.0).max(0.0))
}

pub fn should_trigger_series_outro(
    media: &Value,
    current_time: f64,
    duration: f64,
    completion_handled: Option<&str>,
) -> bool {
    let already = media.get("outroTriggered").and_then(Value::as_bool) == Some(true);
    let key = format!(
        "{}:{}",
        match media.get("seriesId") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::Null) | None => "undefined".into(),
            Some(other) => other.to_string(),
        },
        match media.get("vidIndex") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::Null) | None => "undefined".into(),
            Some(other) => other.to_string(),
        }
    );
    !already
        && completion_handled != Some(key.as_str())
        && reaches_series_outro(
            current_time,
            duration,
            media.get("skip").and_then(|s| s.get("outro")),
        )
}

pub fn prefetch_key(series_id: &str, vid: &str, quality: Option<&str>) -> String {
    json!([
        series_id,
        vid,
        quality.filter(|q| !q.is_empty()).unwrap_or("auto")
    ])
    .to_string()
}

pub fn compat_prefetch_key(
    series_id: &str,
    vid: &str,
    vid_index: i64,
    quality: Option<&str>,
) -> String {
    json!([
        series_id,
        vid,
        vid_index,
        quality.filter(|q| !q.is_empty()).unwrap_or("auto")
    ])
    .to_string()
}

pub fn should_persist_playback_position(
    force: bool,
    from_timer: bool,
    seconds: f64,
    last_saved_seconds: f64,
    now: u64,
    last_saved_at: u64,
) -> bool {
    if !seconds.is_finite() || seconds < 0.0 {
        return false;
    }
    if force {
        return true;
    }
    let delta = (seconds - last_saved_seconds).abs();
    if from_timer {
        return delta >= LOCAL_SAVE_MIN_DELTA_SECONDS;
    }
    let elapsed = now.saturating_sub(last_saved_at);
    (elapsed >= LOCAL_SAVE_INTERVAL_MS && delta >= LOCAL_SAVE_MIN_DELTA_SECONDS)
        || (elapsed >= FAST_RATE_SAVE_INTERVAL_MS && delta >= FAST_RATE_SAVE_DELTA_SECONDS)
}

pub fn should_sync_cloud_progress(
    force: bool,
    seconds: f64,
    last_reported: f64,
    now: u64,
    last_sync_at: u64,
) -> bool {
    if last_reported == seconds {
        return false;
    }
    if force {
        return true;
    }
    last_sync_at == 0 || now.saturating_sub(last_sync_at) >= CLOUD_SYNC_INTERVAL_MS
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupEpisodeRef {
    pub vid_index: i64,
    pub vid: String,
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpisodeGroup {
    pub number: usize,
    pub first: i64,
    pub last: i64,
    pub range: String,
    pub members: Vec<GroupEpisodeRef>,
    pub playable: Vec<GroupEpisodeRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpisodeGrouping {
    pub groups: Vec<EpisodeGroup>,
    pub active_index: usize,
    pub next: Option<GroupEpisodeRef>,
    pub previous: Option<GroupEpisodeRef>,
    pub window: Vec<GroupEpisodeRef>,
}

/// Ports `episodeGroups(episodes, size, currentIndex)` from
/// `src/components/playerHelpers.mjs`. Group positions are presentation only.
pub fn episode_groups(
    episodes: &[GroupEpisodeRef],
    size: usize,
    current_index: i64,
) -> Option<EpisodeGrouping> {
    if size < 2 || episodes.is_empty() {
        return None;
    }
    let mut groups: Vec<EpisodeGroup> = Vec::new();
    let mut active_index: Option<usize> = None;
    for (chunk_index, members) in episodes.chunks(size).enumerate() {
        let playable: Vec<GroupEpisodeRef> =
            members.iter().filter(|ep| !ep.locked).cloned().collect();
        let first = members.first()?.vid_index;
        let last = members.last()?.vid_index;
        let range = if first == last {
            first.to_string()
        } else {
            format!("{first}–{last}")
        };
        let group = EpisodeGroup {
            number: groups.len() + 1,
            first,
            last,
            range,
            members: members.to_vec(),
            playable,
        };
        if members.iter().any(|ep| ep.vid_index == current_index) {
            active_index = Some(chunk_index);
        }
        groups.push(group);
    }
    let active_index = active_index?;
    let following: Vec<&EpisodeGroup> = groups
        .iter()
        .skip(active_index + 1)
        .filter(|group| !group.playable.is_empty())
        .collect();
    let previous_group = groups[..active_index]
        .iter()
        .rev()
        .find(|group| !group.playable.is_empty());
    let next = following
        .first()
        .and_then(|group| group.playable.first())
        .cloned();
    let previous = previous_group
        .and_then(|group| group.playable.first())
        .cloned();
    let mut window: Vec<GroupEpisodeRef> = groups[active_index].members.clone();
    for group in following.iter().take(2) {
        window.extend(group.members.iter().cloned());
    }
    Some(EpisodeGrouping {
        groups,
        active_index,
        next,
        previous,
        window,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_chains_and_source_rejection_flags() {
        assert_eq!(
            playback_qualities("auto", "7412345678901234567"),
            vec!["1080p", "720p", "auto"]
        );
        assert_eq!(playback_qualities("auto", "hema:1"), vec!["auto"]);
        assert_eq!(playback_qualities("compat", "xifan:a:b"), vec!["auto"]);
        assert_eq!(playback_qualities("1080p", "1"), vec!["1080p"]);
        assert!(rejects_playback_source(
            &json!({"code": "SECURITY_BLOCKED"})
        ));
        assert!(rejects_playback_source(
            &json!({"sources": [{"source": "app", "code": "HTTP_403"}]})
        ));
        assert!(!rejects_playback_source(&json!({"code": "EMPTY_RESPONSE"})));
        assert!(stops_quality_fallback(&json!({"cancelled": true})));
        assert!(stops_quality_fallback(&json!({"code": "EMPTY_RESPONSE"})));
        assert!(stops_quality_fallback(
            &json!({"sources": [{"source": "app", "code": "EMPTY_RESPONSE"}]})
        ));
        assert!(!stops_quality_fallback(
            &json!({"code": "NO_COMPATIBLE_SOURCE"})
        ));
    }

    #[test]
    fn codec_predicates_and_stream_extension() {
        assert!(is_hevc("h265_hvc1"));
        assert!(is_hevc("ByteVC1"));
        assert!(!is_hevc("h264"));
        assert!(is_h264("avc1"));
        assert!(!is_h264("hevc"));
        assert_eq!(
            active_software_stream_extension(Some("mp4"), Some("hongguo-local://f/x")),
            ""
        );
        assert_eq!(active_software_stream_extension(Some("mp4"), None), "mp4");
        let ep =
            json!({"vid": "v1", "vid_index": 1, "fileUrl": "u", "fileSize": 10, "taskId": "t"});
        assert_eq!(local_media_key("s1", &ep), r#"["s1","v1",1,"u",10,"t"]"#);
        assert_eq!(prefetch_key("s1", "v1", None), r#"["s1","v1","auto"]"#);
        assert_eq!(
            compat_prefetch_key("s1", "v1", 2, Some("720p")),
            r#"["s1","v1",2,"720p"]"#
        );
    }

    #[test]
    fn skip_settings_seek_outro_and_persistence_thresholds() {
        assert_eq!(normalize_skip_seconds(Some(&json!(999))), 600.0);
        let s = normalize_series_skip_settings(Some(&json!({"intro": "10", "outro": 20})));
        assert_eq!(s, json!({"intro": 10.0, "outro": 20.0}));
        assert_eq!(series_intro_seek_time(2.0, 100.0, Some(&json!(10))), 10.0);
        assert_eq!(series_intro_seek_time(2.0, 8.0, Some(&json!(10))), 3.0);
        assert!(reaches_series_outro(95.0, 100.0, Some(&json!(10))));
        assert!(reaches_series_outro(90.0, 100.0, Some(&json!(10))));
        assert!(!reaches_series_outro(89.9, 100.0, Some(&json!(10))));
        let media = json!({"seriesId": "s1", "vidIndex": 1, "skip": {"outro": 10}});
        assert!(should_trigger_series_outro(&media, 95.0, 100.0, None));
        assert!(!should_trigger_series_outro(
            &media,
            95.0,
            100.0,
            Some("s1:1")
        ));
        assert!(!should_persist_playback_position(
            false, true, 10.0, 8.0, 0, 0
        ));
        assert!(should_persist_playback_position(
            false, true, 10.0, 7.0, 0, 0
        ));
        assert!(should_persist_playback_position(
            false, false, 5.0, 0.0, 5000, 0
        ));
        assert!(!should_persist_playback_position(
            false, false, 5.0, 0.0, 2000, 0
        ));
        assert!(should_persist_playback_position(
            false, false, 5.0, 0.0, 2500, 0
        ));
        assert!(!should_sync_cloud_progress(false, 10.0, 10.0, 0, 0));
        assert!(should_sync_cloud_progress(false, 10.0, 0.0, 100, 0));
        assert!(!should_sync_cloud_progress(false, 10.0, 0.0, 100, 1));
        assert!(should_sync_cloud_progress(true, 10.0, 0.0, 100, 1));
    }

    fn ep(index: i64, locked: bool) -> GroupEpisodeRef {
        GroupEpisodeRef {
            vid_index: index,
            vid: format!("v{index}"),
            locked,
        }
    }

    #[test]
    fn episode_groups_matches_reference_long_series_cases() {
        let long_series: Vec<GroupEpisodeRef> = (1..=1003).map(|index| ep(index, false)).collect();
        let middle = episode_groups(&long_series, 10, 457).unwrap();
        assert_eq!(middle.groups.len(), 101);
        assert_eq!(middle.groups[middle.active_index].range, "451–460");
        assert_eq!(middle.active_index, 45);
        assert_eq!(middle.next.as_ref().unwrap().vid_index, 461);
        assert_eq!(middle.window.last().unwrap().vid_index, 480);
        let tail = episode_groups(&long_series, 10, 1003).unwrap();
        assert_eq!(tail.groups[tail.active_index].range, "1001–1003");
        assert_eq!(tail.window.len(), 3);
        assert!(tail.next.is_none());
        let flat: Vec<GroupEpisodeRef> = tail
            .groups
            .iter()
            .flat_map(|group| group.members.iter().cloned())
            .collect();
        assert_eq!(flat, long_series);
    }

    #[test]
    fn episode_groups_handles_locks_gaps_and_invalid_inputs() {
        assert!(episode_groups(&[], 10, 1).is_none());
        assert!(episode_groups(&[ep(1, false)], 1, 1).is_none());
        assert!(episode_groups(&[ep(1, false), ep(2, false)], 10, 99).is_none());
        // Single-position group range has no dash.
        let single = episode_groups(&[ep(5, false)], 10, 5).unwrap();
        assert_eq!(single.groups[0].range, "5");
        assert_eq!(single.window.len(), 1);
        // Locked members are skipped for next/previous but stay in window.
        let episodes = vec![
            ep(1, false),
            ep(2, false),
            ep(3, true),
            ep(4, true),
            ep(5, true),
            ep(6, false),
            ep(7, false),
        ];
        let grouping = episode_groups(&episodes, 2, 1).unwrap();
        assert_eq!(grouping.next.as_ref().unwrap().vid_index, 6);
        assert!(grouping.previous.is_none());
        assert_eq!(grouping.window.len(), 5);
        assert_eq!(grouping.window.last().unwrap().vid_index, 7);
        let tail_group = episode_groups(&episodes, 2, 7).unwrap();
        assert!(tail_group.next.is_none());
        assert_eq!(tail_group.previous.as_ref().unwrap().vid_index, 6);
        assert_eq!(tail_group.groups.last().unwrap().range, "7");
    }
}
