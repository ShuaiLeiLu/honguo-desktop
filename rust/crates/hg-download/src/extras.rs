//! Offline extras and download completion integration: danmaku/comment sidecar
//! persistence, metadata-aware completion events, NAS export warnings and
//! post-publish state updates matching `main.js`/`offline-extras.js`.

use hg_core::file_identity::read_file_identity;
use hg_core::offline_extras::{
    has_offline_extras, save_offline_extras, sidecar_paths_for, OfflineExtrasFlags, SidecarPaths,
};
use serde_json::{json, Map, Value};
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct CompletionEvent {
    pub channel: String,
    pub payload: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionResult {
    pub has_danmaku: bool,
    pub has_comments: bool,
    pub nas_warning: String,
    pub destroyed_nas_failure: bool,
}

pub const NAS_FAILURE_MESSAGE: &str =
    "NAS 整理失败，请确认共享目录在线后再次点击「下载到 NAS」重试；本地视频已保留";

/// Save optional danmaku/comments sidecars next to the downloaded video and
/// attach flags to the task record. Metadata keys are copied verbatim ahead of
/// `items` as in `saveOfflineExtras`.
pub fn save_download_extras(
    video_path: &str,
    danmaku: Option<&Value>,
    comments: Option<&Value>,
    meta: Option<&Map<String, Value>>,
    task: Option<&mut Value>,
) -> Result<OfflineExtrasFlags, String> {
    if video_path.is_empty() || !Path::new(video_path).is_file() {
        return Err("下载视频文件不存在，无法保存离线附加数据".into());
    }
    let flags = save_offline_extras(video_path, danmaku, comments, meta)?;
    if let Some(task) = task {
        if let Some(obj) = task.as_object_mut() {
            obj.insert("hasDanmaku".into(), json!(flags.has_danmaku));
            obj.insert("hasComments".into(), json!(flags.has_comments));
        }
    }
    Ok(flags)
}

/// Refresh `hasDanmaku`/`hasComments` flags from disk after relinking/status
/// changes. Returns whether either flag changed.
pub fn refresh_task_extras_flags(task: &mut Value, video_path: &str) -> bool {
    let flags = has_offline_extras(video_path);
    let mut changed = false;
    if let Some(obj) = task.as_object_mut() {
        if obj.get("hasDanmaku").and_then(Value::as_bool) != Some(flags.has_danmaku) {
            obj.insert("hasDanmaku".into(), json!(flags.has_danmaku));
            changed = true;
        }
        if obj.get("hasComments").and_then(Value::as_bool) != Some(flags.has_comments) {
            obj.insert("hasComments".into(), json!(flags.has_comments));
            changed = true;
        }
    }
    changed
}

pub fn extras_paths_for(video_path: &str) -> SidecarPaths {
    sidecar_paths_for(video_path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionMode {
    /// Fresh download or retry after publish: includes actualQuality and
    /// qualityNotice fields and replaces "正在下载" with "已下载".
    Fresh,
    /// Reuse of an existing valid file: emits only `{id, path}`.
    Existing,
}

pub struct CompletionRequest<'a> {
    pub task: &'a mut Value,
    pub final_path: &'a str,
    pub mode: CompletionMode,
    pub actual_quality: Option<String>,
    pub on_nas_export: Option<&'a mut dyn FnMut(&str) -> Result<(), String>>,
}

/// Mirrors the tail of `executeHongguoDownload`:
/// - runs NAS exports for `nasDestination` or `nasTargets`, recording failure
///   warnings without failing local completion;
/// - records file identity, completion status/progress/endTime;
/// - clears retry fields and refreshes offline extras flags;
/// - emits `nas-export-done` and `download-completed` events.
pub fn complete_download_task(
    req: &mut CompletionRequest,
) -> Result<(CompletionResult, Vec<CompletionEvent>), String> {
    let mut events = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let destinations: Vec<String> = {
        let obj = req.task.as_object().ok_or("下载任务记录无效")?;
        if let Some(dest) = obj
            .get("nasDestination")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            vec![dest.to_string()]
        } else {
            obj.get("nasTargets")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        }
    };
    let series_id = req
        .task
        .get("hongguoInfo")
        .and_then(|info| info.get("series_id"))
        .cloned()
        .unwrap_or(Value::Null);
    let vid_index = req
        .task
        .get("hongguoInfo")
        .and_then(|info| info.get("vid_index"))
        .cloned()
        .unwrap_or(Value::Null);
    for destination in destinations {
        let result = match req.on_nas_export.as_mut() {
            Some(callback) => callback(&destination),
            None => Ok(()),
        };
        match result {
            Ok(()) => events.push(CompletionEvent {
                channel: "nas-export-done".into(),
                payload: json!({ "seriesId": series_id, "vidIndex": vid_index, "success": true }),
            }),
            Err(_) => {
                warnings.push(NAS_FAILURE_MESSAGE.to_string());
                events.push(CompletionEvent {
                    channel: "nas-export-done".into(),
                    payload: json!({
                        "seriesId": series_id,
                        "vidIndex": vid_index,
                        "success": false,
                        "error": NAS_FAILURE_MESSAGE,
                    }),
                });
            }
        }
    }
    let nas_warning = warnings.join("；");
    let nas_failure = !warnings.is_empty();
    let identity = read_file_identity(Path::new(req.final_path), false);
    let flags = has_offline_extras(req.final_path);
    let id = req.task.get("id").cloned().unwrap_or(Value::Null);
    let original_quality_notice = req
        .task
        .get("qualityNotice")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let quality_notice = original_quality_notice.replace("正在下载", "已下载");
    {
        let obj = req.task.as_object_mut().ok_or("下载任务记录无效")?;
        obj.insert("nasWarning".into(), json!(nas_warning));
        match identity {
            Ok(identity) => {
                obj.insert(
                    "fileIdentity".into(),
                    serde_json::to_value(identity).unwrap_or(Value::Null),
                );
            }
            Err(error) => {
                return Err(error);
            }
        }
        if req.mode == CompletionMode::Fresh && quality_notice != original_quality_notice {
            obj.insert("qualityNotice".into(), json!(quality_notice));
        }
        obj.insert("hasDanmaku".into(), json!(flags.has_danmaku));
        obj.insert("hasComments".into(), json!(flags.has_comments));
        obj.insert("status".into(), json!("completed"));
        obj.insert("progress".into(), json!(100));
        let end_time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        obj.insert("endTime".into(), json!(end_time));
        obj.remove("error");
        obj.remove("sourceRetries");
        obj.remove("sourceRetryLimit");
        if req.mode == CompletionMode::Fresh {
            if let Some(quality) = req.actual_quality.as_ref() {
                obj.insert("actualQuality".into(), json!(quality));
            }
        }
    }
    let payload = match req.mode {
        CompletionMode::Fresh => json!({
            "id": id,
            "path": req.final_path,
            "actualQuality": req.actual_quality,
            "qualityNotice": quality_notice,
        }),
        CompletionMode::Existing => json!({
            "id": id,
            "path": req.final_path,
        }),
    };
    events.push(CompletionEvent {
        channel: "download-completed".into(),
        payload,
    });
    Ok((
        CompletionResult {
            has_danmaku: flags.has_danmaku,
            has_comments: flags.has_comments,
            nas_warning,
            destroyed_nas_failure: nas_failure,
        },
        events,
    ))
}

/// Tail handling when a task was published and a late cancellation arrives:
/// completes from the already-published final file and emits completion
/// without touching NAS state beyond any prior warnings.
pub fn complete_published_after_late_cancel(
    task: &mut Value,
    final_path: &str,
    actual_quality: Option<&str>,
) -> Result<Vec<CompletionEvent>, String> {
    let identity = read_file_identity(Path::new(final_path), false)?;
    let flags = has_offline_extras(final_path);
    let id = task.get("id").cloned().unwrap_or(Value::Null);
    let quality_notice = task
        .get("qualityNotice")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    {
        let obj = task.as_object_mut().ok_or("下载任务记录无效")?;
        obj.insert(
            "fileIdentity".into(),
            serde_json::to_value(identity).unwrap_or(Value::Null),
        );
        obj.insert("hasDanmaku".into(), json!(flags.has_danmaku));
        obj.insert("hasComments".into(), json!(flags.has_comments));
        obj.insert("status".into(), json!("completed"));
        obj.insert("progress".into(), json!(100));
        let end_time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        obj.insert("endTime".into(), json!(end_time));
        obj.remove("error");
        obj.remove("sourceRetries");
        obj.remove("sourceRetryLimit");
    }
    Ok(vec![CompletionEvent {
        channel: "download-completed".into(),
        payload: json!({
            "id": id,
            "path": final_path,
            "actualQuality": actual_quality,
            "qualityNotice": quality_notice,
        }),
    }])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hg-extras-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn save_sidecars_persist_metadata_and_update_task_flags() {
        let dir = temp_dir("save");
        let video = dir.join("第1集.mp4");
        fs::write(&video, b"video").unwrap();
        let mut meta = Map::new();
        meta.insert("seriesId".into(), json!("s1"));
        meta.insert("vidIndex".into(), json!(1));
        let mut task = json!({"id": "t1"});
        let flags = save_download_extras(
            video.to_str().unwrap(),
            Some(&json!({"items": [{"text": "弹幕一"}]})),
            Some(&json!([{"content": "评论一"}])),
            Some(&meta),
            Some(&mut task),
        )
        .unwrap();
        assert!(flags.has_danmaku && flags.has_comments);
        assert_eq!(task["hasDanmaku"], json!(true));
        assert_eq!(task["hasComments"], json!(true));
        let paths = extras_paths_for(video.to_str().unwrap());
        let d: Value =
            serde_json::from_str(&fs::read_to_string(&paths.danmaku_path).unwrap()).unwrap();
        assert_eq!(d["version"], json!(1));
        assert_eq!(d["seriesId"], json!("s1"));
        assert_eq!(d["items"][0]["text"], json!("弹幕一"));
        let c: Value =
            serde_json::from_str(&fs::read_to_string(&paths.comments_path).unwrap()).unwrap();
        assert_eq!(c["vidIndex"], json!(1));
        assert_eq!(c["items"][0]["content"], json!("评论一"));
        // Missing video rejected.
        assert!(save_download_extras(
            dir.join("missing.mp4").to_str().unwrap(),
            Some(&json!([1])),
            None,
            None,
            None
        )
        .is_err());
        // Refresh detects changed flags.
        task["hasDanmaku"] = json!(false);
        assert!(refresh_task_extras_flags(
            &mut task,
            video.to_str().unwrap()
        ));
        assert!(!refresh_task_extras_flags(
            &mut task,
            video.to_str().unwrap()
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn completion_emits_events_runs_nas_and_records_failure_warnings() {
        let dir = temp_dir("complete");
        let video = dir.join("ep1.mp4");
        fs::write(&video, b"video-data").unwrap();
        let mut task = json!({
            "id": "task-1",
            "status": "downloading",
            "progress": 90,
            "qualityNotice": "正在下载更低质量片源：720P（原选 1080P）",
            "error": "old",
            "sourceRetries": 2,
            "sourceRetryLimit": 3,
            "nasDestination": "/mnt/nas/show",
            "hongguoInfo": {"series_id": "s1", "vid_index": 1}
        });
        let mut calls = Vec::new();
        let mut cb = |destination: &str| {
            calls.push(destination.to_string());
            Err("offline".to_string())
        };
        let (result, events) = complete_download_task(&mut CompletionRequest {
            task: &mut task,
            final_path: video.to_str().unwrap(),
            mode: CompletionMode::Fresh,
            actual_quality: Some("720p".into()),
            on_nas_export: Some(&mut cb),
        })
        .unwrap();
        assert_eq!(calls, vec!["/mnt/nas/show"]);
        assert_eq!(result.nas_warning, NAS_FAILURE_MESSAGE);
        assert!(result.destroyed_nas_failure);
        assert_eq!(task["status"], json!("completed"));
        assert_eq!(task["progress"], json!(100));
        assert_eq!(task["nasWarning"], json!(NAS_FAILURE_MESSAGE));
        assert_eq!(task["actualQuality"], json!("720p"));
        assert_eq!(
            task["qualityNotice"],
            json!("已下载更低质量片源：720P（原选 1080P）")
        );
        assert!(task.get("error").is_none());
        assert!(task.get("sourceRetries").is_none());
        assert!(task.get("fileIdentity").is_some());
        assert_eq!(task["hasDanmaku"], json!(false));
        assert_eq!(events[0].channel, "nas-export-done");
        assert_eq!(events[0].payload["success"], json!(false));
        assert_eq!(events[0].payload["error"], json!(NAS_FAILURE_MESSAGE));
        assert_eq!(events[1].channel, "download-completed");
        assert_eq!(events[1].payload["path"], video.to_str().unwrap());
        assert_eq!(events[1].payload["actualQuality"], json!("720p"));
        // nasTargets list and success path.
        let video2 = dir.join("ep2.mp4");
        fs::write(&video2, b"video2").unwrap();
        let mut task2 = json!({
            "id": "task-2",
            "nasTargets": ["/nas/a", "/nas/b"],
            "hongguoInfo": {"series_id": "s1", "vid_index": 2}
        });
        let mut ok_dest = |_destination: &str| Ok(());
        let (result2, events2) = complete_download_task(&mut CompletionRequest {
            task: &mut task2,
            final_path: video2.to_str().unwrap(),
            mode: CompletionMode::Existing,
            actual_quality: None,
            on_nas_export: Some(&mut ok_dest),
        })
        .unwrap();
        assert!(result2.nas_warning.is_empty());
        assert_eq!(events2.len(), 3);
        assert_eq!(events2[0].payload["success"], json!(true));
        assert_eq!(events2[2].channel, "download-completed");
        assert!(events2[2].payload.get("actualQuality").is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn late_cancel_after_publish_completes_existing_file() {
        let dir = temp_dir("late");
        let video = dir.join("ep.mp4");
        fs::write(&video, b"published").unwrap();
        let mut task = json!({"id": "t", "qualityNotice": "notice", "error": "x"});
        let events =
            complete_published_after_late_cancel(&mut task, video.to_str().unwrap(), Some("1080p"))
                .unwrap();
        assert_eq!(task["status"], json!("completed"));
        assert!(task.get("error").is_none());
        assert_eq!(events[0].payload["actualQuality"], json!("1080p"));
        let _ = fs::remove_dir_all(&dir);
    }
}
