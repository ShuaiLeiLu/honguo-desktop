//! Offline danmaku/comment sidecars and relinking compatible with
//! `src/native/offline-extras.js`.

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_SIDECAR_BYTES: usize = 32 * 1024 * 1024;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn media_ext_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\.(mp4|mkv|mov|m4v|ts)$").unwrap())
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SidecarPaths {
    pub danmaku_path: String,
    pub comments_path: String,
}

pub fn sidecar_paths_for(video_path: &str) -> SidecarPaths {
    if video_path.is_empty() {
        return SidecarPaths::default();
    }
    let path = Path::new(video_path);
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let base = if parent.as_os_str().is_empty() {
        PathBuf::from(&stem)
    } else {
        parent.join(&stem)
    };
    SidecarPaths {
        danmaku_path: format!("{}.danmaku.json", base.display()),
        comments_path: format!("{}.comments.json", base.display()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OfflineExtrasFlags {
    pub has_danmaku: bool,
    pub has_comments: bool,
}

pub fn has_offline_extras(video_path: &str) -> OfflineExtrasFlags {
    let paths = sidecar_paths_for(video_path);
    OfflineExtrasFlags {
        has_danmaku: !paths.danmaku_path.is_empty() && Path::new(&paths.danmaku_path).exists(),
        has_comments: !paths.comments_path.is_empty() && Path::new(&paths.comments_path).exists(),
    }
}

fn write_json_atomic(file_path: &Path, payload: &Value) -> Result<(), String> {
    let text = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    if text.len() > MAX_SIDECAR_BYTES {
        return Err("离线附加数据超过大小限制".to_string());
    }
    let tmp = PathBuf::from(format!(
        "{}.{}.{}.tmp",
        file_path.display(),
        std::process::id(),
        now_ms()
    ));
    if let Some(parent) = file_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&tmp, text).map_err(|e| e.to_string())?;
    fs::rename(&tmp, file_path).map_err(|e| e.to_string())?;
    Ok(())
}

fn read_json_safe(file_path: &str) -> Option<Value> {
    if file_path.is_empty() || !Path::new(file_path).exists() {
        return None;
    }
    let metadata = fs::metadata(file_path).ok()?;
    if !metadata.is_file() || metadata.len() as usize > MAX_SIDECAR_BYTES {
        return None;
    }
    let raw = fs::read_to_string(file_path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn extract_items(value: Option<&Value>) -> Option<Vec<Value>> {
    let value = value?;
    if let Some(items) = value.as_array() {
        return Some(items.clone());
    }
    value
        .as_object()
        .and_then(|obj| obj.get("items"))
        .and_then(Value::as_array)
        .cloned()
}

pub fn save_offline_extras(
    video_path: &str,
    danmaku: Option<&Value>,
    comments: Option<&Value>,
    meta: Option<&Map<String, Value>>,
) -> Result<OfflineExtrasFlags, String> {
    let paths = sidecar_paths_for(video_path);
    let mut result = OfflineExtrasFlags::default();
    if let Some(items) = extract_items(danmaku) {
        if !items.is_empty() && !paths.danmaku_path.is_empty() {
            let mut payload = Map::new();
            payload.insert("version".to_string(), json!(1));
            payload.insert("savedAt".to_string(), json!(now_ms()));
            if let Some(meta) = meta {
                for (key, value) in meta {
                    payload.insert(key.clone(), value.clone());
                }
            }
            payload.insert("items".to_string(), Value::Array(items));
            write_json_atomic(Path::new(&paths.danmaku_path), &Value::Object(payload))?;
            result.has_danmaku = true;
        }
    }
    if let Some(items) = extract_items(comments) {
        if !items.is_empty() && !paths.comments_path.is_empty() {
            let mut payload = Map::new();
            payload.insert("version".to_string(), json!(1));
            payload.insert("savedAt".to_string(), json!(now_ms()));
            if let Some(meta) = meta {
                for (key, value) in meta {
                    payload.insert(key.clone(), value.clone());
                }
            }
            payload.insert("items".to_string(), Value::Array(items));
            write_json_atomic(Path::new(&paths.comments_path), &Value::Object(payload))?;
            result.has_comments = true;
        }
    }
    Ok(result)
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct LoadedOfflineExtras {
    pub danmaku: Option<Value>,
    pub comments: Option<Value>,
}

pub fn load_offline_extras(video_path: &str, kind: &str) -> LoadedOfflineExtras {
    let paths = sidecar_paths_for(video_path);
    let mut out = LoadedOfflineExtras::default();
    if kind == "all" || kind == "danmaku" {
        out.danmaku = read_json_safe(&paths.danmaku_path);
    }
    if kind == "all" || kind == "comments" {
        out.comments = read_json_safe(&paths.comments_path);
    }
    out
}

fn episode_re_patterns() -> &'static [Regex; 3] {
    static RE: OnceLock<[Regex; 3]> = OnceLock::new();
    RE.get_or_init(|| {
        [
            Regex::new(r"第\s*0*(\d+)\s*集").unwrap(),
            Regex::new(r"(?i)(?:^|[^\da-z])(?:ep?|episode)[_\-\s]*0*(\d+)(?:[^\d]|$)").unwrap(),
            Regex::new(r"(?:^|[_\-\s])0*(\d{1,4})$").unwrap(),
        ]
    })
}

pub fn extract_episode_index(filename: &str) -> Option<i64> {
    let stem = Path::new(filename)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    for pattern in episode_re_patterns() {
        if let Some(captures) = pattern.captures(&stem) {
            if let Some(value) = captures.get(1) {
                if let Ok(number) = value.as_str().parse::<i64>() {
                    if number > 0 && number < 10000 {
                        return Some(number);
                    }
                }
            }
        }
    }
    None
}

fn title_key_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[《》【】\[\]()（）\s\-_·.,，。!?！？:：/\\]+").unwrap())
}

pub fn normalize_title_key(value: &str) -> String {
    title_key_re()
        .replace_all(&value.to_lowercase(), "")
        .to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskMediaFile {
    pub path: String,
    pub dir: String,
    pub parent_name: String,
    pub parent_key: String,
    pub filename: String,
    pub size: u64,
    pub episode_index: Option<i64>,
}

pub fn walk_media_files(root_dir: &Path, max_depth: usize) -> Vec<DiskMediaFile> {
    let mut results = Vec::new();
    if root_dir.as_os_str().is_empty() || !root_dir.exists() {
        return results;
    }
    let root = if root_dir.is_absolute() {
        root_dir.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(root_dir)
    };
    fn visit(dir: &Path, depth: usize, max_depth: usize, results: &mut Vec<DiskMediaFile>) {
        if depth > max_depth {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.is_empty() || name.starts_with('.') {
                continue;
            }
            let full_path = dir.join(&name);
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                let lower = name.to_lowercase();
                if matches!(lower.as_str(), ".tmp" | "temp" | "compat" | "cache") {
                    continue;
                }
                visit(&full_path, depth + 1, max_depth, results);
            } else if file_type.is_file() && media_ext_re().is_match(&name) {
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                if metadata.len() == 0 {
                    continue;
                }
                let parent_name = dir
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                results.push(DiskMediaFile {
                    path: full_path.display().to_string(),
                    dir: dir.display().to_string(),
                    parent_key: normalize_title_key(&parent_name),
                    parent_name,
                    filename: name.clone(),
                    size: metadata.len(),
                    episode_index: extract_episode_index(&name),
                });
            }
        }
    }
    visit(&root, 0, max_depth, &mut results);
    results
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RelinkSummary {
    pub scanned_files: usize,
    pub intact: usize,
    pub relinked: usize,
    pub missing: usize,
    pub extras_updated: usize,
}

pub fn relink_download_tasks(
    tasks: &mut [Value],
    scan_dirs: &[PathBuf],
    read_directory_identity: Option<&dyn Fn(&Path) -> Value>,
) -> RelinkSummary {
    let mut seen_dirs: HashSet<String> = HashSet::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in scan_dirs {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let resolved = if dir.is_absolute() {
            dir.clone()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(dir)
        };
        let key = resolved.display().to_string();
        if seen_dirs.insert(key) {
            dirs.push(resolved);
        }
    }
    let mut disk_files: Vec<DiskMediaFile> = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();
    for dir in &dirs {
        for file in walk_media_files(dir, 3) {
            if seen_paths.insert(file.path.clone()) {
                disk_files.push(file);
            }
        }
    }
    let mut by_filename: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_series_ep: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, file) in disk_files.iter().enumerate() {
        by_filename
            .entry(file.filename.to_lowercase())
            .or_default()
            .push(index);
        if !file.parent_key.is_empty() {
            if let Some(ep) = file.episode_index {
                by_series_ep
                    .entry(format!("{}#{}", file.parent_key, ep))
                    .or_default()
                    .push(index);
            }
        }
    }

    let mut summary = RelinkSummary {
        scanned_files: disk_files.len(),
        ..Default::default()
    };
    let mut used_paths: HashSet<String> = HashSet::new();
    for task in tasks.iter_mut() {
        let Some(obj) = task.as_object() else {
            continue;
        };
        if obj.get("status").and_then(Value::as_str) != Some("completed") {
            continue;
        }
        let save_path = obj
            .get("savePath")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !save_path.is_empty() && Path::new(&save_path).exists() {
            summary.intact += 1;
            let resolved = if Path::new(&save_path).is_absolute() {
                save_path.clone()
            } else {
                std::env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join(&save_path)
                    .display()
                    .to_string()
            };
            used_paths.insert(resolved);
            let extras = has_offline_extras(&save_path);
            let prev_danmaku = obj
                .get("hasDanmaku")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let prev_comments = obj
                .get("hasComments")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if prev_danmaku != extras.has_danmaku || prev_comments != extras.has_comments {
                if let Some(obj) = task.as_object_mut() {
                    obj.insert("hasDanmaku".to_string(), Value::Bool(extras.has_danmaku));
                    obj.insert("hasComments".to_string(), Value::Bool(extras.has_comments));
                }
                summary.extras_updated += 1;
            }
            continue;
        }

        let title = obj
            .get("hongguoInfo")
            .and_then(Value::as_object)
            .and_then(|info| info.get("series_title"))
            .and_then(Value::as_str)
            .or_else(|| {
                obj.get("videoInfo")
                    .and_then(Value::as_object)
                    .and_then(|info| info.get("author"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("");
        let title_key = normalize_title_key(title);
        let filename_field = obj
            .get("filename")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let filename_for_ep: &str = if !filename_field.is_empty() {
            &filename_field
        } else {
            &save_path
        };
        let ep_idx = obj
            .get("hongguoInfo")
            .and_then(Value::as_object)
            .and_then(|info| info.get("vid_index"))
            .and_then(Value::as_f64)
            .filter(|v| *v != 0.0)
            .map(|v| v as i64)
            .or_else(|| extract_episode_index(filename_for_ep));
        let filename = Path::new(if filename_field.is_empty() {
            &save_path
        } else {
            &filename_field
        })
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
        let total_bytes = obj.get("totalBytes").and_then(Value::as_f64).unwrap_or(0.0);

        let mut matched: Option<usize> = None;
        if !filename.is_empty() {
            if let Some(candidates) = by_filename.get(&filename) {
                let available: Vec<usize> = candidates
                    .iter()
                    .copied()
                    .filter(|index| !used_paths.contains(&disk_files[*index].path))
                    .collect();
                if !title_key.is_empty() {
                    matched = available
                        .iter()
                        .copied()
                        .find(|index| disk_files[*index].parent_key == title_key);
                }
                if matched.is_none() && total_bytes > 0.0 {
                    matched = available
                        .iter()
                        .copied()
                        .find(|index| disk_files[*index].size as f64 == total_bytes);
                }
                if matched.is_none() && available.len() == 1 {
                    matched = Some(available[0]);
                }
            }
        }
        if matched.is_none() && !title_key.is_empty() {
            if let Some(ep) = ep_idx {
                if let Some(candidates) = by_series_ep.get(&format!("{}#{}", title_key, ep)) {
                    matched = candidates
                        .iter()
                        .copied()
                        .find(|index| !used_paths.contains(&disk_files[*index].path));
                }
            }
        }
        if let Some(index) = matched {
            let file = &disk_files[index];
            if let Some(obj) = task.as_object_mut() {
                obj.insert("savePath".to_string(), Value::String(file.path.clone()));
                obj.insert("filename".to_string(), Value::String(file.filename.clone()));
                obj.insert("customDir".to_string(), Value::String(file.dir.clone()));
                obj.insert("totalBytes".to_string(), json!(file.size));
                obj.insert("receivedBytes".to_string(), json!(file.size));
                if let Some(callback) = read_directory_identity {
                    obj.insert(
                        "directoryIdentity".to_string(),
                        callback(Path::new(&file.dir)),
                    );
                }
                let extras = has_offline_extras(&file.path);
                obj.insert("hasDanmaku".to_string(), Value::Bool(extras.has_danmaku));
                obj.insert("hasComments".to_string(), Value::Bool(extras.has_comments));
            }
            used_paths.insert(file.path.clone());
            summary.relinked += 1;
        } else {
            summary.missing += 1;
        }
    }
    summary
}

pub fn format_episode_ranges(indices: &[i64], max_segments: usize) -> String {
    let mut sorted: Vec<i64> = indices.iter().copied().filter(|n| *n > 0).collect();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.is_empty() {
        return String::new();
    }
    let mut segments: Vec<String> = Vec::new();
    let mut start = sorted[0];
    let mut end = sorted[0];
    for &value in &sorted[1..] {
        if value == end + 1 {
            end = value;
        } else {
            segments.push(if start == end {
                format!("第 {start} 集")
            } else {
                format!("第 {start}–{end} 集")
            });
            start = value;
            end = value;
        }
    }
    segments.push(if start == end {
        format!("第 {start} 集")
    } else {
        format!("第 {start}–{end} 集")
    });
    if segments.len() <= max_segments {
        return segments.join("、");
    }
    format!(
        "{} 等共 {} 集",
        segments[..max_segments].join("、"),
        sorted.len()
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeEpisodeEntry {
    pub vid_index: i64,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeCoverageSummary {
    #[serde(rename = "downloadedCount")]
    pub downloaded_count: usize,
    #[serde(rename = "expectedTotal")]
    pub expected_total: i64,
    #[serde(rename = "missingEpisodes")]
    pub missing_episodes: Vec<i64>,
    #[serde(rename = "missingSummary")]
    pub missing_summary: String,
    #[serde(rename = "pendingCount")]
    pub pending_count: usize,
    #[serde(rename = "danmakuCount")]
    pub danmaku_count: usize,
}

pub fn summarize_merge_coverage(
    ordered: &[MergeEpisodeEntry],
    expected_total: i64,
    pending_count: usize,
) -> MergeCoverageSummary {
    let present: HashSet<i64> = ordered
        .iter()
        .map(|item| item.vid_index)
        .filter(|n| *n > 0)
        .collect();
    let max_present = present.iter().copied().max().unwrap_or(0);
    let known_total = expected_total.max(max_present).max(0);
    let mut missing_episodes = Vec::new();
    for episode in 1..=known_total {
        if !present.contains(&episode) {
            missing_episodes.push(episode);
        }
    }
    let danmaku_count = ordered
        .iter()
        .filter(|item| !item.path.is_empty() && has_offline_extras(&item.path).has_danmaku)
        .count();
    MergeCoverageSummary {
        downloaded_count: ordered.len(),
        expected_total: known_total,
        missing_episodes: missing_episodes.clone(),
        missing_summary: format_episode_ranges(&missing_episodes, 6),
        pending_count,
        danmaku_count,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeDanmakuResult {
    pub written: bool,
    pub path: String,
    #[serde(rename = "itemCount")]
    pub item_count: usize,
    #[serde(rename = "matchedEpisodes")]
    pub matched_episodes: usize,
    #[serde(rename = "emptyEpisodes")]
    pub empty_episodes: usize,
}

fn value_as_f64(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn round_three(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    format!("{value:.3}").parse::<f64>().unwrap_or(value)
}

pub fn merge_danmaku_sidecars(
    ordered: &[MergeEpisodeEntry],
    durations: &[f64],
    output_video_path: &str,
    series_id: &str,
    series_title: &str,
) -> Result<MergeDanmakuResult, String> {
    let out_path = sidecar_paths_for(output_video_path).danmaku_path;
    if out_path.is_empty() || ordered.is_empty() {
        return Ok(MergeDanmakuResult {
            written: false,
            path: String::new(),
            item_count: 0,
            matched_episodes: 0,
            empty_episodes: 0,
        });
    }
    let mut offset_sec = 0.0_f64;
    let mut matched_episodes = 0usize;
    let mut empty_episodes = 0usize;
    let mut merged_items: Vec<(f64, i64, Value)> = Vec::new();

    for (index, episode) in ordered.iter().enumerate() {
        let raw_duration = durations.get(index).copied().unwrap_or(0.0);
        let episode_duration = if raw_duration.is_nan() {
            0.0
        } else {
            raw_duration.max(0.0)
        };
        let danmaku_path = sidecar_paths_for(&episode.path).danmaku_path;
        let doc = if danmaku_path.is_empty() {
            None
        } else {
            read_json_safe(&danmaku_path)
        };
        let items = extract_items(doc.as_ref()).unwrap_or_default();
        if !items.is_empty() {
            matched_episodes += 1;
            let episode_index = if episode.vid_index != 0 {
                episode.vid_index
            } else {
                (index as i64) + 1
            };
            for item in items {
                let Some(object) = item.as_object() else {
                    continue;
                };
                let raw_time = value_as_f64(object.get("time"));
                let base_time = match raw_time {
                    Some(value) if value.is_finite() && value >= 0.0 => value,
                    _ => 0.0,
                };
                let time = round_three(base_time + offset_sec);
                let mut merged = object.clone();
                merged.insert("time".to_string(), json!(time));
                merged.insert("episode_index".to_string(), json!(episode_index));
                merged_items.push((time, episode_index, Value::Object(merged)));
            }
        } else {
            empty_episodes += 1;
        }
        offset_sec += episode_duration;
    }

    if merged_items.is_empty() {
        return Ok(MergeDanmakuResult {
            written: false,
            path: String::new(),
            item_count: 0,
            matched_episodes: 0,
            empty_episodes,
        });
    }

    merged_items.sort_by(|left, right| {
        left.0
            .partial_cmp(&right.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left.1.cmp(&right.1))
    });
    let item_count = merged_items.len();
    let items: Vec<Value> = merged_items
        .into_iter()
        .map(|(_, _, value)| value)
        .collect();
    let payload = json!({
        "version": 1,
        "kind": "danmaku",
        "merged": true,
        "series_id": series_id.to_string(),
        "series_title": series_title.to_string(),
        "savedAt": now_ms(),
        "episode_count": ordered.len(),
        "matched_episodes": matched_episodes,
        "total_duration": round_three(offset_sec),
        "items": items,
    });
    write_json_atomic(Path::new(&out_path), &payload)?;
    Ok(MergeDanmakuResult {
        written: true,
        path: out_path,
        item_count,
        matched_episodes,
        empty_episodes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_loads_danmaku_and_comment_sidecars() {
        let dir = std::env::temp_dir().join(format!(
            "hg-core-offline-{}-{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let video_path = dir.join("第001集.mp4").display().to_string();
        fs::write(&video_path, b"fake-mp4").unwrap();
        let mut meta = Map::new();
        meta.insert("vid".to_string(), json!("v1"));
        meta.insert("seriesId".to_string(), json!("s1"));
        let saved = save_offline_extras(
            &video_path,
            Some(&json!([{"id": "1", "text": "前方高能", "offsetMs": 1200}])),
            Some(&json!([{"id": "c1", "text": "好看", "user": "测试"}])),
            Some(&meta),
        )
        .unwrap();
        assert_eq!(
            saved,
            OfflineExtrasFlags {
                has_danmaku: true,
                has_comments: true
            }
        );
        assert_eq!(
            has_offline_extras(&video_path),
            OfflineExtrasFlags {
                has_danmaku: true,
                has_comments: true
            }
        );
        let loaded = load_offline_extras(&video_path, "all");
        assert_eq!(loaded.danmaku.unwrap()["items"][0]["text"], "前方高能");
        assert_eq!(loaded.comments.unwrap()["items"][0]["text"], "好看");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn extracts_episode_numbers_and_normalizes_title_keys() {
        assert_eq!(extract_episode_index("第002集.mp4"), Some(2));
        assert_eq!(extract_episode_index("剧名_EP03_标题.mp4"), Some(3));
        assert_eq!(extract_episode_index("drama-0012.mp4"), Some(12));
        assert_eq!(extract_episode_index("random.mp4"), None);
        assert_eq!(normalize_title_key("《逆袭 短剧》！"), "逆袭短剧");
    }

    #[test]
    fn relinks_moved_files_and_refreshes_sidecar_flags() {
        let root = std::env::temp_dir().join(format!(
            "hg-core-relink-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let moved_dir = root.join("新目录").join("逆袭短剧");
        fs::create_dir_all(&moved_dir).unwrap();
        let moved_file = moved_dir.join("第002集.mp4");
        fs::write(&moved_file, b"0123456789").unwrap();
        let moved_path = moved_file.display().to_string();
        save_offline_extras(
            &moved_path,
            Some(&json!([{"text": "离线弹幕"}])),
            None,
            None,
        )
        .unwrap();

        let mut tasks = vec![
            json!({
                "id": "t1",
                "status": "completed",
                "savePath": root.join("旧目录").join("逆袭短剧").join("第002集.mp4").display().to_string(),
                "filename": "第002集.mp4",
                "totalBytes": 10,
                "hongguoInfo": {"series_title": "逆袭短剧", "vid_index": 2}
            }),
            json!({
                "id": "t2",
                "status": "completed",
                "savePath": root.join("旧目录").join("不存在的剧").join("第009集.mp4").display().to_string(),
                "filename": "第009集.mp4",
                "totalBytes": 99,
                "hongguoInfo": {"series_title": "不存在的剧", "vid_index": 9}
            }),
        ];
        let summary = relink_download_tasks(&mut tasks, &[root.join("新目录")], None);
        assert_eq!(summary.relinked, 1);
        assert_eq!(summary.missing, 1);
        assert_eq!(tasks[0]["savePath"], moved_path);
        assert_eq!(tasks[0]["hasDanmaku"], true);
        assert_eq!(tasks[0]["hasComments"], false);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn formats_episode_ranges_and_summarizes_merge_coverage() {
        assert_eq!(
            format_episode_ranges(&[3, 4, 6, 7, 8, 10], 6),
            "第 3–4 集、第 6–8 集、第 10 集"
        );
        assert_eq!(
            format_episode_ranges(&[10, 0, -2, 3, 4, 3], 6),
            "第 3–4 集、第 10 集"
        );
        assert_eq!(format_episode_ranges(&[], 6), "");
        assert_eq!(
            format_episode_ranges(&[1, 3, 5, 7, 9, 11, 13, 15], 6),
            "第 1 集、第 3 集、第 5 集、第 7 集、第 9 集、第 11 集 等共 8 集"
        );

        let dir = std::env::temp_dir().join(format!(
            "hg-core-merge-cov-{}-{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let ep1 = dir.join("剧_第001集.mp4").display().to_string();
        let ep2 = dir.join("剧_第002集.mp4").display().to_string();
        let ep5 = dir.join("剧_第005集.mp4").display().to_string();
        for path in [&ep1, &ep2, &ep5] {
            fs::write(path, b"mp4").unwrap();
        }
        save_offline_extras(
            &ep1,
            Some(&json!([{"time": 1.5, "text": "开头"}])),
            None,
            None,
        )
        .unwrap();
        let coverage = summarize_merge_coverage(
            &[
                MergeEpisodeEntry {
                    vid_index: 1,
                    path: ep1,
                },
                MergeEpisodeEntry {
                    vid_index: 2,
                    path: ep2,
                },
                MergeEpisodeEntry {
                    vid_index: 5,
                    path: ep5,
                },
            ],
            7,
            2,
        );
        assert_eq!(coverage.downloaded_count, 3);
        assert_eq!(coverage.expected_total, 7);
        assert_eq!(coverage.missing_episodes, vec![3, 4, 6, 7]);
        assert_eq!(coverage.missing_summary, "第 3–4 集、第 6–7 集");
        assert_eq!(coverage.pending_count, 2);
        assert_eq!(coverage.danmaku_count, 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn merge_danmaku_offsets_timestamps_and_preserves_gaps_for_empty_episodes() {
        let dir = std::env::temp_dir().join(format!(
            "hg-core-merge-dm-{}-{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let ep1 = dir.join("ep1.mp4").display().to_string();
        let ep2 = dir.join("ep2.mp4").display().to_string();
        let ep3 = dir.join("ep3.mp4").display().to_string();
        let out = dir.join("测试剧_合集.mp4").display().to_string();
        for path in [&ep1, &ep2, &ep3] {
            fs::write(path, b"mp4").unwrap();
        }
        save_offline_extras(
            &ep1,
            Some(&json!([
                {"time": 2.5, "text": "第一集弹幕A"},
                {"time": 10, "text": "第一集弹幕B"}
            ])),
            None,
            None,
        )
        .unwrap();
        // ep2 intentionally has no danmaku sidecar
        save_offline_extras(
            &ep3,
            Some(&json!([{"time": 3.25, "text": "第三集弹幕"}])),
            None,
            None,
        )
        .unwrap();

        let result = merge_danmaku_sidecars(
            &[
                MergeEpisodeEntry {
                    vid_index: 1,
                    path: ep1,
                },
                MergeEpisodeEntry {
                    vid_index: 2,
                    path: ep2.clone(),
                },
                MergeEpisodeEntry {
                    vid_index: 3,
                    path: ep3,
                },
            ],
            &[60.5, 45.0, 50.0],
            &out,
            "123456",
            "测试剧",
        )
        .unwrap();
        assert_eq!(
            result,
            MergeDanmakuResult {
                written: true,
                path: sidecar_paths_for(&out).danmaku_path,
                item_count: 3,
                matched_episodes: 2,
                empty_episodes: 1,
            }
        );

        let loaded = load_offline_extras(&out, "danmaku");
        let danmaku = loaded.danmaku.unwrap();
        assert_eq!(danmaku["merged"], true);
        assert_eq!(danmaku["kind"], "danmaku");
        assert_eq!(danmaku["series_id"], "123456");
        assert_eq!(danmaku["series_title"], "测试剧");
        assert_eq!(danmaku["episode_count"], 3);
        assert_eq!(danmaku["matched_episodes"], 2);
        assert_eq!(danmaku["total_duration"], 155.5);
        assert_eq!(danmaku["items"].as_array().unwrap().len(), 3);
        assert_eq!(danmaku["items"][0]["time"], 2.5);
        assert_eq!(danmaku["items"][1]["time"], 10.0);
        // 60.5 + 45.0 + 3.25 = 108.75 (ep2 duration preserved as gap)
        assert_eq!(danmaku["items"][2]["time"], 108.75);
        assert_eq!(danmaku["items"][2]["episode_index"], 3);

        // No danmaku anywhere writes nothing.
        let none = merge_danmaku_sidecars(
            &[MergeEpisodeEntry {
                vid_index: 2,
                path: ep2,
            }],
            &[10.0],
            &out,
            "",
            "",
        )
        .unwrap();
        assert!(!none.written);
        assert_eq!(none.path, "");
        assert_eq!(none.empty_episodes, 1);
        assert_eq!(none.item_count, 0);
        let _ = fs::remove_dir_all(dir);
    }
}
