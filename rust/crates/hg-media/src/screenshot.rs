//! Player screenshot and external-player helpers compatible with
//! `src/native/desktop-ux.js` screenshot saving and the
//! `open-episode-external` IPC handler in `main.js`.

use serde_json::{json, Value};
use std::path::PathBuf;

pub use hg_core::desktop::{parse_png_data_url, save_video_screenshot, ScreenshotSaved};

/// Finds a completed download task for the episode and verifies that its
/// complete file is present. Mirrors the lookup in `main.js`.
pub fn find_external_episode_task<'a>(
    tasks: &'a [Value],
    series_id: &str,
    vid_index: i64,
    has_complete_file: &dyn Fn(&Value) -> bool,
) -> Option<&'a Value> {
    tasks.iter().find(|task| {
        if task.get("status").and_then(Value::as_str) != Some("completed") {
            return false;
        }
        let info = task.get("hongguoInfo");
        let Some(info) = info else { return false };
        let task_series = match info.get("series_id") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::Bool(b)) => b.to_string(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
        let task_index = info
            .get("vid_index")
            .and_then(Value::as_f64)
            .map(|v| v as i64);
        task_series == series_id && task_index == Some(vid_index) && has_complete_file(task)
    })
}

/// Validates the selected task path for the system player. Only completed local
/// `.mp4` downloads whose recorded media identity still matches are accepted.
pub fn validate_external_episode_target(
    save_path: Option<&str>,
    recorded_media_matches: bool,
) -> Result<PathBuf, String> {
    let Some(path) = save_path.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err("请先完整下载本集，再使用系统播放器打开".into());
    };
    let lower = path.to_ascii_lowercase();
    if !lower.ends_with(".mp4") || !recorded_media_matches {
        return Err("请先完整下载本集，再使用系统播放器打开".into());
    }
    Ok(PathBuf::from(path))
}

/// Mirrors the IPC result shape for `shell.openPath`.
pub fn external_player_result(open_error: Option<&str>) -> Value {
    match open_error {
        Some(error) if !error.is_empty() => {
            json!({"success": false, "error": "无法打开系统播放器，请检查 MP4 的默认打开方式"})
        }
        _ => json!({"success": true}),
    }
}

/// Mirrors the catch-all message when file/player inspection throws.
pub fn external_player_error_result() -> Value {
    json!({"success": false, "error": "无法打开系统播放器，请检查文件和默认打开方式"})
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use serde_json::json;

    #[test]
    fn locates_completed_task_and_validates_external_mp4_target() {
        let tasks = vec![
            json!({"status": "completed", "savePath": "/tmp/a.mp4", "hongguoInfo": {"series_id": 123, "vid_index": 2, "vid": "v2"}}),
            json!({"status": "completed", "savePath": "/tmp/b.mp4", "hongguoInfo": {"series_id": "123", "vid_index": 3, "vid": "v3"}}),
        ];
        let has_file = |task: &Value| task["savePath"] == "/tmp/a.mp4";
        let found = find_external_episode_task(&tasks, "123", 2, &has_file).unwrap();
        assert_eq!(found["savePath"], "/tmp/a.mp4");
        assert!(find_external_episode_task(&tasks, "123", 3, &has_file).is_none());
        assert!(find_external_episode_task(&tasks, "123", 2, &|_| false).is_none());
        assert_eq!(
            validate_external_episode_target(Some("/tmp/a.mp4"), true).unwrap(),
            PathBuf::from("/tmp/a.mp4")
        );
        assert!(validate_external_episode_target(Some("/tmp/a.MP4"), true).is_ok());
        for (path, recorded) in [
            (None, true),
            (Some(""), true),
            (Some("/tmp/a.mkv"), true),
            (Some("/tmp/a.mp4"), false),
        ] {
            assert_eq!(
                validate_external_episode_target(path, recorded).unwrap_err(),
                "请先完整下载本集，再使用系统播放器打开"
            );
        }
        assert_eq!(external_player_result(None), json!({"success": true}));
        assert_eq!(external_player_result(Some("")), json!({"success": true}));
        assert_eq!(
            external_player_result(Some("failed")),
            json!({"success": false, "error": "无法打开系统播放器，请检查 MP4 的默认打开方式"})
        );
        assert_eq!(
            external_player_error_result()["error"],
            "无法打开系统播放器，请检查文件和默认打开方式"
        );
    }

    #[test]
    fn screenshot_png_validation_and_save_wrapper_work() {
        assert!(parse_png_data_url("data:image/jpeg;base64,AAAA").is_err());
        let png = [0x89u8, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0];
        let url = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(png)
        );
        let dir = std::env::temp_dir().join(format!("hg-media-screenshot-{}", std::process::id()));
        let saved = save_video_screenshot(&dir, &url, "测试/短剧:01", 5.0, 1).unwrap();
        assert!(saved.file_name.ends_with(".png"));
        assert!(saved.file_name.contains("第5集"));
        assert!(saved.file_path.exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
