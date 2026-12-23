//! Task record management, NAS-aware deletion validation, quarantine/removal,
//! temporary receipt cleanup, disk rescan/relink helpers compatible with the
//! download section of `main.js`.

use crate::nas::{nas_destination_current, nas_directory_identity_current};
use hg_core::download_temp::{
    cleanup_download_temporary, download_temporary_owner, inspect_download_temporary, random_token,
    uuid_v4, TempOwner, TempRecord,
};
use hg_core::file_identity::{read_file_identity, same_file_object, FileIdentity};
use hg_core::naming::{render_name, sanitize_folder_name};
use hg_core::offline_extras::{has_offline_extras, relink_download_tasks, walk_media_files};
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn string_field(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

pub fn absolute_clean(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn real_path(path: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(path).map_err(|e| e.to_string())
}

pub fn path_inside(root: &str, target: &str) -> bool {
    if root.is_empty() || target.is_empty() {
        return false;
    }
    let mut base = absolute_clean(Path::new(root));
    let mut file = absolute_clean(Path::new(target));
    if base.exists() {
        if let Ok(real) = fs::canonicalize(&base) {
            base = real;
        }
    }
    if file.exists() {
        if let Ok(real) = fs::canonicalize(&file) {
            file = real;
        }
    }
    #[cfg(windows)]
    let (base, file) = (
        PathBuf::from(base.to_string_lossy().to_lowercase()),
        PathBuf::from(file.to_string_lossy().to_lowercase()),
    );
    let rel = file.strip_prefix(&base).ok();
    match rel {
        Some(r) => {
            r.as_os_str().is_empty() || !r.components().any(|c| matches!(c, Component::ParentDir))
        }
        None => true,
    }
}

#[derive(Debug, Clone)]
pub struct DirectoryIdentity {
    pub directory: String,
    pub device: u64,
    pub ino: u64,
}

impl DirectoryIdentity {
    pub fn to_json(&self) -> Value {
        json!({"directory": self.directory, "device": self.device, "ino": self.ino})
    }
}

pub fn read_directory_identity(directory: &Path) -> Result<DirectoryIdentity, String> {
    let real = real_path(directory)?;
    let meta = fs::metadata(&real).map_err(|_| "下载目录不可用".to_string())?;
    if !meta.is_dir() {
        return Err("下载目录不可用".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(DirectoryIdentity {
            directory: real.display().to_string(),
            device: meta.dev(),
            ino: meta.ino(),
        })
    }
    #[cfg(not(unix))]
    {
        Ok(DirectoryIdentity {
            directory: real.display().to_string(),
            device: 0,
            ino: 0,
        })
    }
}

fn identity_number(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Mirrors `validateDirectoryIdentity`. Accepts the persisted camel-case JSON.
pub fn validate_directory_identity(identity: &Value, file: &str) -> Result<(), String> {
    let result = (|| -> Result<(), ()> {
        let directory = identity
            .get("directory")
            .and_then(Value::as_str)
            .ok_or(())?;
        let expected_dev = identity.get("device").and_then(Value::as_u64).ok_or(())?;
        let meta = fs::symlink_metadata(directory).map_err(|_| ())?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != expected_dev {
                return Err(());
            }
            if fs::canonicalize(directory)
                .map_err(|_| ())?
                .display()
                .to_string()
                != directory
            {
                return Err(());
            }
            let parent = Path::new(file).parent().unwrap_or_else(|| Path::new(""));
            if fs::canonicalize(parent)
                .map_err(|_| ())?
                .display()
                .to_string()
                != directory
            {
                return Err(());
            }
            if let Some(expected_ino) = identity_number(identity.get("ino")).filter(|v| *v > 0) {
                let cur = meta.ino() as i64;
                if cur > 0 && cur != expected_ino {
                    return Err(());
                }
            }
        }
        Ok(())
    })();
    result.map_err(|_| {
        "下载目录不可用或挂载已变化，已保留文件和任务记录；请确认原目录后重试".to_string()
    })
}

pub fn file_identity_matches(identity: Option<&Value>, file: &str) -> bool {
    let Some(identity) = identity else {
        return false;
    };
    let Ok(expected) = serde_json::from_value::<FileIdentity>(identity.clone()) else {
        return false;
    };
    let Ok(current) = read_file_identity(Path::new(file), true) else {
        return false;
    };
    expected.dev == current.dev
        && expected.ino == current.ino
        && expected.size == current.size
        && expected.mtime_ns == current.mtime_ns
        && expected.ctime_ns == current.ctime_ns
        && expected.birthtime_ns == current.birthtime_ns
        && expected.content_hash == current.content_hash
}

pub fn file_identity_still_same_object(identity: Option<&Value>, file: &str) -> bool {
    let Some(identity) = identity else {
        return false;
    };
    let Ok(expected) = serde_json::from_value::<FileIdentity>(identity.clone()) else {
        return false;
    };
    let Ok(current_meta) = read_file_identity(Path::new(file), false) else {
        return false;
    };
    if !same_file_object(Some(&expected), Some(&current_meta)) {
        return false;
    }
    let no_hash = expected
        .content_hash
        .as_deref()
        .map(|s| s.is_empty())
        .unwrap_or(true);
    if no_hash {
        return true;
    }
    if current_meta.mtime_ns == expected.mtime_ns
        && current_meta.ctime_ns == expected.ctime_ns
        && current_meta.birthtime_ns == expected.birthtime_ns
    {
        return true;
    }
    read_file_identity(Path::new(file), true)
        .map(|current| same_file_object(Some(&expected), Some(&current)))
        .unwrap_or(false)
}

fn birth_ms(meta: &fs::Metadata) -> i64 {
    let birth = meta
        .created()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    if birth > 0 {
        return birth;
    }
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn legacy_file_matches(task: &Value, file: &str) -> bool {
    let started = task
        .get("startTime")
        .and_then(Value::as_f64)
        .unwrap_or(f64::NAN);
    let ended = task
        .get("endTime")
        .and_then(Value::as_f64)
        .unwrap_or(f64::NAN);
    if !started.is_finite() || started <= 0.0 || !ended.is_finite() || ended < started {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(file) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    let birth = birth_ms(&meta) as f64;
    birth >= started - 2000.0 && birth <= ended + 2000.0
}

pub fn nas_current_json(destination: &Value, file: &str) -> bool {
    let root = destination
        .get("root")
        .and_then(Value::as_str)
        .unwrap_or("");
    let directory = destination
        .get("directory")
        .and_then(Value::as_str)
        .unwrap_or("");
    if root.is_empty() || directory.is_empty() {
        return false;
    }
    let _ = (root, directory);
    if !nas_destination_current(destination, file) {
        return false;
    }
    nas_directory_identity_current(destination)
}

pub fn is_task_in_flight(task: &Value) -> bool {
    matches!(
        task.get("status").and_then(Value::as_str),
        Some("pending") | Some("downloading")
    )
}

pub fn episode_file_paths(file: &str) -> Vec<String> {
    vec![
        file.to_string(),
        format!("{file}.enc.tmp"),
        format!("{file}.enc.tmp.decoded"),
    ]
}

pub fn episode_file_family_exists(file: &str) -> bool {
    episode_file_paths(file)
        .iter()
        .any(|p| Path::new(p).exists())
}

fn task_temporary_records(task: &Value) -> Vec<TempRecord> {
    match task.get("temporaryDownloads") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) => list
            .iter()
            .filter_map(|item| serde_json::from_value::<TempRecord>(item.clone()).ok())
            .collect(),
        Some(other) => serde_json::from_value::<TempRecord>(other.clone())
            .ok()
            .into_iter()
            .collect(),
    }
}

fn task_temp_records_json(task: &Value) -> Vec<Value> {
    match task.get("temporaryDownloads") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) => list.clone(),
        Some(other) => vec![other.clone()],
    }
}

fn task_temp_record_directories(task: &Value) -> Vec<String> {
    task_temp_records_json(task)
        .iter()
        .filter_map(|r| {
            r.get("directory")
                .and_then(Value::as_str)
                .map(|s| s.to_string())
        })
        .collect()
}

fn untracked_temporary_directories(directory: &str, all_tasks: &[Value]) -> Vec<String> {
    let recorded: HashSet<String> = all_tasks
        .iter()
        .flat_map(task_temp_record_directories)
        .collect();
    let re = Regex::new(r"^\.hongguo-download-[A-Za-z0-9]{6}$").unwrap();
    match fs::read_dir(directory) {
        Ok(entries) => entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().to_string();
                if !re.is_match(&name) {
                    return None;
                }
                let file = Path::new(directory).join(&name).display().to_string();
                if recorded.contains(&file) {
                    None
                } else {
                    Some(file)
                }
            })
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(_) => vec![directory.to_string()],
    }
}

pub fn has_pending_temporaries(task: &Value, all_tasks: &[Value]) -> bool {
    if !task_temp_records_json(task).is_empty() {
        return true;
    }
    let parent = task
        .get("savePath")
        .and_then(Value::as_str)
        .and_then(|p| Path::new(p).parent().map(|x| x.display().to_string()))
        .unwrap_or_default();
    !parent.is_empty() && !untracked_temporary_directories(&parent, all_tasks).is_empty()
}

pub fn has_complete_task_file(
    task: &Value,
    tasks: &[Value],
    nas_current: Option<&dyn Fn(&Value, &str) -> bool>,
) -> bool {
    let save_path = match task.get("savePath").and_then(Value::as_str) {
        Some(path) if !path.is_empty() => path,
        _ => return false,
    };
    if task.get("pathConflict").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    let vid = task
        .get("hongguoInfo")
        .and_then(|i| i.get("vid"))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        })
        .unwrap_or_default();
    let conflict = tasks.iter().any(|other| {
        !std::ptr::eq(other, task)
            && other.get("savePath").and_then(Value::as_str) == Some(save_path)
            && other
                .get("hongguoInfo")
                .and_then(|i| i.get("vid"))
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                })
                .unwrap_or_default()
                != vid
    });
    if conflict {
        return false;
    }
    if let Some(destination) = task.get("nasDestination").filter(|v| v.is_object()) {
        let current = nas_current
            .map(|f| f(destination, save_path))
            .unwrap_or_else(|| nas_current_json(destination, save_path));
        if !current {
            return false;
        }
    } else if let Some(identity) = task.get("directoryIdentity").filter(|v| v.is_object()) {
        if validate_directory_identity(identity, save_path).is_err() {
            return false;
        }
    }
    let Ok(meta) = fs::symlink_metadata(save_path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() <= 102400 {
        return false;
    }
    if let Some(identity) = task.get("fileIdentity").filter(|v| v.is_object()) {
        file_identity_still_same_object(Some(identity), save_path)
    } else {
        legacy_file_matches(task, save_path)
    }
}

pub fn series_download_dir(root: &str, series_id: &str, series_title: &str) -> String {
    let title = {
        let sanitized = sanitize_folder_name(series_title);
        if sanitized.is_empty() {
            "未命名短剧".to_string()
        } else {
            sanitized
        }
    };
    let digest = Sha256::digest(series_id.as_bytes());
    let suffix: String = digest[..6].iter().map(|b| format!("{b:02x}")).collect();
    let folder = if series_id.starts_with("dramabox:") {
        "DramaBox"
    } else if series_id.starts_with("reelshort:") {
        "ReelShort"
    } else if series_id.starts_with("hema:") {
        "河马短剧"
    } else if series_id.starts_with("xifan:") {
        "西饭短剧"
    } else {
        "红果短剧"
    };
    Path::new(root)
        .join(folder)
        .join(format!("{title}-{suffix}"))
        .display()
        .to_string()
}

pub fn unique_episode_filename(
    settings: &Value,
    title: &str,
    vid_index: i64,
    ep_title: &str,
) -> String {
    let index = format!("{vid_index:03}");
    let format = settings
        .get("name_format")
        .and_then(Value::as_str)
        .unwrap_or("");
    let rendered = render_name(format, title, vid_index, ep_title)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| title.to_string());
    let has_index = format.contains("集数") || format.contains("vid_index");
    if has_index {
        format!("{rendered}.mp4")
    } else {
        format!("{rendered}_第{index}集.mp4")
    }
}

pub fn resolve_series_dir(
    series_id: &str,
    series_title: &str,
    tasks: &[Value],
    root: &str,
) -> Option<String> {
    if let Some(task) = tasks.iter().find(|t| {
        t.get("customDir")
            .and_then(Value::as_str)
            .map(|d| Path::new(d).exists())
            .unwrap_or(false)
    }) {
        return task
            .get("customDir")
            .and_then(Value::as_str)
            .map(|s| s.to_string());
    }
    if let Some(task) = tasks.iter().find(|t| {
        t.get("savePath")
            .and_then(Value::as_str)
            .and_then(|p| Path::new(p).parent())
            .map(|p| p.exists())
            .unwrap_or(false)
    }) {
        return task
            .get("savePath")
            .and_then(Value::as_str)
            .and_then(|p| Path::new(p).parent().map(|x| x.display().to_string()));
    }
    let guess = series_download_dir(root, series_id, series_title);
    if Path::new(&guess).exists() {
        return Some(guess);
    }
    if !["xifan:", "hema:", "reelshort:", "dramabox:", "custom:"]
        .iter()
        .any(|p| series_id.starts_with(p))
    {
        let title = {
            let s = sanitize_folder_name(series_title);
            if s.is_empty() {
                "未命名短剧".to_string()
            } else {
                s
            }
        };
        let legacy = Path::new(root).join("红果短剧").join(&title);
        if Path::new(&legacy).exists() {
            return Some(legacy.display().to_string());
        }
    }
    None
}

pub fn repair_task_destination(
    task: &mut Value,
    tasks: &mut [Value],
    settings: &Value,
    root: &str,
) {
    let save_path = task
        .get("savePath")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let vid = task
        .get("hongguoInfo")
        .and_then(|i| i.get("vid"))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        })
        .unwrap_or_default();
    let conflicting: Vec<usize> = tasks
        .iter()
        .enumerate()
        .filter(|(_, other)| {
            other.get("savePath").and_then(Value::as_str) == Some(save_path.as_str())
                && other
                    .get("hongguoInfo")
                    .and_then(|i| i.get("vid"))
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        _ => String::new(),
                    })
                    .unwrap_or_default()
                    != vid
        })
        .map(|(i, _)| i)
        .collect();
    let has_conflict = !conflicting.is_empty();
    if has_conflict || task.get("pathConflict").and_then(Value::as_bool) == Some(true) {
        for index in conflicting {
            if let Some(other) = tasks.get_mut(index).and_then(Value::as_object_mut) {
                other.insert("pathConflict".into(), Value::Bool(true));
            }
        }
        if let Some(obj) = task.as_object_mut() {
            obj.insert("pathConflict".into(), Value::Bool(true));
        }
        if !task
            .get("nasDestination")
            .map(Value::is_object)
            .unwrap_or(false)
            && task.get("pathConflict").and_then(Value::as_bool) == Some(true)
        {
            let info = task
                .get("hongguoInfo")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let series_id = string_field(&info, "series_id");
            let series_title = info
                .get("series_title")
                .and_then(Value::as_str)
                .unwrap_or("未命名短剧");
            let vid_index = info.get("vid_index").and_then(|v| v.as_i64()).unwrap_or(0);
            let ep_title = info.get("ep_title").and_then(Value::as_str).unwrap_or("");
            let custom_dir = series_download_dir(root, &series_id, series_title);
            let filename = unique_episode_filename(settings, series_title, vid_index, ep_title);
            let digest = Sha256::digest(vid.as_bytes());
            let suffix: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
            let name = filename.replacen(".mp4", &format!("-{suffix}.mp4"), 1);
            let save_path = Path::new(&custom_dir).join(&name).display().to_string();
            if let Some(obj) = task.as_object_mut() {
                obj.insert("customDir".into(), json!(custom_dir));
                obj.insert("filename".into(), json!(name));
                obj.insert("savePath".into(), json!(save_path));
                obj.insert("pathConflict".into(), Value::Bool(false));
                if let Some(identity) = obj.get("directoryIdentity") {
                    let dir = identity
                        .get("directory")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if absolute_clean(Path::new(dir)) != absolute_clean(Path::new(&custom_dir)) {
                        obj.remove("directoryIdentity");
                    }
                }
            }
        }
    }
}

pub fn file_owned_by_record(record: &Value, file: &str, recorded_path: &str) -> bool {
    if recorded_path.is_empty()
        || absolute_clean(Path::new(recorded_path)) != absolute_clean(Path::new(file))
    {
        return false;
    }
    match fs::symlink_metadata(file) {
        Ok(meta) => {
            if !meta.is_file() || meta.file_type().is_symlink() {
                return false;
            }
        }
        Err(error) => {
            if error.kind() == std::io::ErrorKind::NotFound {
                // Missing final file is allowed while checking teammate temporary paths.
            } else {
                return false;
            }
        }
    }
    if let Some(identity) = record.get("fileIdentity").filter(|v| v.is_object()) {
        file_identity_matches(Some(identity), file)
    } else {
        legacy_file_matches(record, file)
    }
}

pub fn owns_recorded_media_file(file: &str, tasks: &[Value], merge_tasks: &[Value]) -> bool {
    let target = absolute_clean(Path::new(file)).display().to_string();
    let download_owned = tasks.iter().any(|task| {
        let recorded = task.get("savePath").and_then(Value::as_str).unwrap_or("");
        file_owned_by_record(task, &target, recorded)
    });
    if download_owned {
        return true;
    }
    merge_tasks.iter().any(|task| {
        let recorded = task.get("output").and_then(Value::as_str).unwrap_or("");
        file_owned_by_record(task, &target, recorded)
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QuarantineResult {
    pub count: usize,
    pub freed: u64,
    pub failed: usize,
    pub warning: Option<String>,
}

fn matching_file_record<'a>(
    file: &str,
    tasks: &'a [Value],
    merge_tasks: &'a [Value],
) -> Option<&'a Value> {
    let target = absolute_clean(Path::new(file)).display().to_string();
    if let Some(task) = tasks.iter().find(|task| {
        let recorded = task.get("savePath").and_then(Value::as_str).unwrap_or("");
        file_owned_by_record(task, &target, recorded)
    }) {
        return Some(task);
    }
    merge_tasks.iter().find(|task| {
        let recorded = task.get("output").and_then(Value::as_str).unwrap_or("");
        file_owned_by_record(task, &target, recorded)
    })
}

fn restore_quarantined(quarantine: &Path, original: &Path) -> bool {
    if original.exists() {
        return false;
    }
    fs::rename(quarantine, original).is_ok()
}

/// Move first, then re-check the moved object so a replacement cannot be deleted.
pub fn quarantine_and_remove(
    file: &str,
    tasks: &[Value],
    merge_tasks: &[Value],
) -> QuarantineResult {
    let original = absolute_clean(Path::new(file));
    if !original.exists() {
        return QuarantineResult::default();
    }
    let match_record =
        matching_file_record(&original.display().to_string(), tasks, merge_tasks).cloned();
    let before = match read_file_identity(&original, true) {
        Ok(identity) => identity,
        Err(_) => {
            return QuarantineResult {
                warning: Some(format!(
                    "文件已变化或不再是普通文件（{}），已保留",
                    original.file_name().and_then(|s| s.to_str()).unwrap_or("")
                )),
                ..Default::default()
            }
        }
    };
    let name = original.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let ext = original
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let quarantine = original
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".hongguo-delete-{}{}", uuid_v4(), ext));
    let original_str = original.display().to_string();
    let quarantine_str = quarantine.display().to_string();
    let result = (|| -> Result<QuarantineResult, std::io::Error> {
        fs::rename(&original, &quarantine)?;
        let still_owned = match &match_record {
            Some(record) => {
                if record
                    .get("fileIdentity")
                    .filter(|v| v.is_object())
                    .is_some()
                {
                    file_identity_still_same_object(record.get("fileIdentity"), &quarantine_str)
                } else {
                    legacy_file_matches(record, &quarantine_str)
                }
            }
            None => file_identity_still_same_object(Some(&json!(before)), &quarantine_str),
        };
        if !still_owned {
            let restored = restore_quarantined(&quarantine, &original);
            return Ok(QuarantineResult {
                warning: Some(if restored {
                    format!("文件在删除前发生变化（{name}），已保留")
                } else {
                    format!(
                        "文件在删除前发生变化（{name}），已隔离保留为 {}",
                        quarantine
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("")
                    )
                }),
                ..Default::default()
            });
        }
        let meta = fs::symlink_metadata(&quarantine)?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "文件类型已变化",
            ));
        }
        fs::remove_file(&quarantine)?;
        Ok(QuarantineResult {
            count: 1,
            freed: meta.len(),
            failed: 0,
            warning: None,
        })
    })();
    match result {
        Ok(out) => out,
        Err(error) => {
            if quarantine.exists() {
                restore_quarantined(&quarantine, &original);
            }
            QuarantineResult {
                failed: 1,
                warning: Some(format!("文件删除失败（{name}）：{error}")),
                ..Default::default()
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TempCleanupSummary {
    pub count: usize,
    pub freed: u64,
    pub failed: usize,
    pub warning: Option<String>,
}

fn temporary_warning(retained: usize) -> Option<String> {
    if retained > 0 {
        Some(format!(
            "临时文件归属无法确认，已保留 {retained} 个文件／目录及任务记录；这些项目未计入可释放空间。"
        ))
    } else {
        None
    }
}

/// Cleanup persisted temporary receipts for idle tasks. `on_change` must
/// persist tasks when it returns Ok; failures roll changes back and count failed.
pub fn cleanup_task_temporaries<F>(
    tasks: &mut [Value],
    extra_directory: Option<&str>,
    mut on_change: F,
) -> TempCleanupSummary
where
    F: FnMut(&[Value]) -> Result<(), String>,
{
    let mut count = 0usize;
    let mut freed = 0u64;
    let mut failed = 0usize;
    let mut retained = 0usize;
    let mut changed = false;
    let all_snapshot: Vec<Value> = tasks.to_vec();
    let mut previous: Vec<(usize, Value)> = Vec::new();
    for index in 0..tasks.len() {
        if is_task_in_flight(&tasks[index]) {
            continue;
        }
        let owner = download_temporary_owner(&tasks[index]);
        let records_json = task_temp_records_json(&tasks[index]);
        let mut removed_indices: Vec<usize> = Vec::new();
        for (record_index, record_json) in records_json.iter().enumerate() {
            let Ok(record) = serde_json::from_value::<TempRecord>(record_json.clone()) else {
                retained += 1;
                continue;
            };
            let duplicate_directory =
                all_snapshot.iter().enumerate().any(|(other_index, other)| {
                    other_index != index
                        && task_temp_record_directories(other).contains(&record.directory)
                });
            let state = if duplicate_directory {
                hg_core::download_temp::InspectState {
                    files: Vec::new(),
                    unverified_items: 1,
                    unverified_bytes: None,
                    missing: false,
                    directory_verified: false,
                }
            } else {
                inspect_download_temporary(&record, &owner)
            };
            let result = if state.directory_verified || state.missing {
                let current_task = &tasks[index];
                let save_path = current_task
                    .get("savePath")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let record_list = task_temp_records_json(current_task);
                let can_remove = || {
                    !is_task_in_flight(current_task)
                        && save_path == owner.save_path
                        && record_list.iter().any(|item| item == record_json)
                };
                cleanup_download_temporary(&record, &owner, can_remove)
            } else {
                hg_core::download_temp::CleanupResult {
                    files: state.files,
                    unverified_items: state.unverified_items,
                    unverified_bytes: state.unverified_bytes,
                    missing: state.missing,
                    directory_verified: state.directory_verified,
                    count: 0,
                    freed: 0,
                    failed: 0,
                }
            };
            count += result.count;
            freed += result.freed;
            failed += result.failed;
            if result.missing {
                removed_indices.push(record_index);
            } else {
                retained += std::cmp::max(1, result.files.len() + result.unverified_items);
            }
        }
        if !removed_indices.is_empty() {
            previous.push((
                index,
                tasks[index]
                    .get("temporaryDownloads")
                    .cloned()
                    .unwrap_or(Value::Null),
            ));
            let kept: Vec<Value> = records_json
                .iter()
                .enumerate()
                .filter(|(i, _)| !removed_indices.contains(i))
                .map(|(_, v)| v.clone())
                .collect();
            if let Some(obj) = tasks[index].as_object_mut() {
                if kept.is_empty() {
                    obj.remove("temporaryDownloads");
                } else {
                    obj.insert("temporaryDownloads".into(), Value::Array(kept));
                }
            }
            changed = true;
        }
    }
    let mut parents: HashSet<String> = HashSet::new();
    if let Some(extra) = extra_directory {
        if !extra.is_empty() {
            parents.insert(extra.to_string());
        }
    }
    for task in tasks.iter() {
        if let Some(parent) = task
            .get("savePath")
            .and_then(Value::as_str)
            .and_then(|p| Path::new(p).parent().map(|x| x.display().to_string()))
        {
            parents.insert(parent);
        }
    }
    let mut untracked: HashSet<String> = HashSet::new();
    for parent in parents {
        for dir in untracked_temporary_directories(&parent, &all_snapshot) {
            untracked.insert(dir);
        }
    }
    retained += untracked.len();
    if changed {
        if let Err(_) = on_change(tasks) {
            for (index, old) in previous {
                if let Some(obj) = tasks[index].as_object_mut() {
                    match old {
                        Value::Null => {
                            obj.remove("temporaryDownloads");
                        }
                        value => {
                            obj.insert("temporaryDownloads".into(), value);
                        }
                    }
                }
            }
            failed += 1;
            retained += 1;
        }
    }
    TempCleanupSummary {
        count,
        freed,
        failed: failed + retained,
        warning: temporary_warning(retained),
    }
}

/// Snapshot validation matching `validateNasDeletion`: rejects changed
/// downloads/NAS directories before and during deletion.
pub fn validate_nas_deletion(tasks: &[Value], paths: &[String]) -> Result<(), String> {
    let error = "下载目录不可用或挂载已变化，已保留文件和任务记录".to_string();
    let mut directory_checks: Vec<(String, Value)> = Vec::new();
    let mut roots: HashMap<String, u64> = HashMap::new();
    for task in tasks {
        let save_path = task.get("savePath").and_then(Value::as_str).unwrap_or("");
        let destination = task.get("nasDestination").filter(|v| v.is_object());
        if let Some(dest) = destination {
            let root = dest.get("root").and_then(Value::as_str).unwrap_or("");
            let directory = dest.get("directory").and_then(Value::as_str).unwrap_or("");
            let device = dest.get("device").and_then(Value::as_u64).unwrap_or(0);
            roots.insert(root.to_string(), device);
            let meta = fs::symlink_metadata(directory).map_err(|_| error.clone())?;
            if !meta.is_dir() || meta.file_type().is_symlink() {
                return Err(error);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.dev() != device {
                    return Err(error);
                }
            }
            if !nas_current_json(dest, save_path) {
                return Err(error);
            }
            if !path_inside(directory, save_path) {
                return Err("NAS 文件已不在登记目录中，已保留文件和任务记录".into());
            }
        } else if let Some(identity) = task.get("directoryIdentity").filter(|v| v.is_object()) {
            validate_directory_identity(identity, save_path)?;
        }
    }
    let mut files: Vec<String> = paths.to_vec();
    for task in tasks {
        if let Some(path) = task.get("savePath").and_then(Value::as_str) {
            files.push(path.to_string());
        }
    }
    for file in files {
        let Some(parent) = Path::new(&file).parent() else {
            continue;
        };
        if let Ok(meta) = fs::symlink_metadata(parent) {
            if !meta.is_dir() || meta.file_type().is_symlink() {
                return Err("下载目录不可用或挂载已变化，已保留文件和任务记录".into());
            }
            let identity = read_directory_identity(parent).map_err(|_| error.clone())?;
            directory_checks.push((file.clone(), identity.to_json()));
        }
    }
    for (file, identity_json) in directory_checks {
        validate_directory_identity(&identity_json, &file)?;
    }
    for (root, device) in roots {
        let meta = fs::symlink_metadata(&root).map_err(|_| error.clone())?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(error);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != device {
                return Err(error);
            }
        }
        if fs::canonicalize(&root)
            .map_err(|_| error.clone())?
            .display()
            .to_string()
            != root
        {
            return Err(error);
        }
    }
    Ok(())
}

fn owns_episode_files(
    file: &str,
    owners: &[Value],
    tasks: &[Value],
    merge_tasks: &[Value],
) -> bool {
    let paths: HashSet<String> = episode_file_paths(file).into_iter().collect();
    let foreign_task = tasks.iter().any(|task| {
        let task_id = task.get("id").and_then(Value::as_str).unwrap_or("");
        let owned = owners.iter().any(|o| {
            o == task
                || (!task_id.is_empty() && o.get("id").and_then(Value::as_str) == Some(task_id))
        });
        !owned
            && task
                .get("savePath")
                .and_then(Value::as_str)
                .map(|p| paths.contains(p))
                .unwrap_or(false)
    });
    if foreign_task {
        return false;
    }
    !merge_tasks.iter().any(|task| {
        task.get("output")
            .and_then(Value::as_str)
            .map(|p| paths.contains(p))
            .unwrap_or(false)
    })
}

#[derive(Debug, Clone, Default)]
pub struct RemoveSummary {
    pub count: usize,
    pub freed: u64,
    pub failed: usize,
    pub warning: Option<String>,
    pub success: bool,
    pub error: Option<String>,
}

pub fn remove_episode_files(
    paths: &[String],
    owners: &[Value],
    tasks: &mut [Value],
    merge_tasks: &[Value],
    mut validate_before_delete: Option<&mut dyn FnMut() -> Result<(), String>>,
    extra_directory: Option<&str>,
    mut on_save: impl FnMut(&[Value]) -> Result<(), String>,
) -> RemoveSummary {
    let mut summary = RemoveSummary::default();
    if let Err(error) = validate_nas_deletion(owners, paths) {
        summary.warning = Some(error);
        summary.success = false;
        return summary;
    }
    if let Some(check) = validate_before_delete.as_mut() {
        if let Err(error) = check() {
            summary.warning = Some(error);
            summary.success = false;
            return summary;
        }
    }
    let temp = cleanup_task_temporaries(tasks, extra_directory, &mut on_save);
    summary.count += temp.count;
    summary.freed += temp.freed;
    summary.failed += temp.failed;
    summary.warning = temp.warning.clone();
    if let Some(check) = validate_before_delete.as_mut() {
        if let Err(error) = check() {
            summary.warning = Some(error);
            summary.success = false;
            return summary;
        }
    }
    if let Err(error) = validate_nas_deletion(owners, paths) {
        summary.warning = Some(error);
        summary.success = false;
        return summary;
    }
    let unique: HashSet<String> = paths.iter().filter(|p| !p.is_empty()).cloned().collect();
    for file in unique {
        let base_file = Regex::new(r"\.enc\.tmp(?:\.decoded)?$")
            .unwrap()
            .replace(&file, "")
            .to_string();
        let family = episode_file_paths(&base_file);
        let merge_running = owners.iter().any(|owner| {
            let sid = owner
                .get("hongguoInfo")
                .and_then(|i| i.get("series_id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            merge_tasks.iter().any(|m| {
                m.get("seriesId").and_then(Value::as_str) == Some(sid)
                    && m.get("status").and_then(Value::as_str) == Some("running")
            })
        });
        if !owns_episode_files(&file, owners, tasks, merge_tasks)
            || family.iter().any(|p| {
                Path::new(p).exists()
                    && owners.iter().any(|o| {
                        o.get("savePath").and_then(Value::as_str) == Some(p.as_str())
                            && is_task_in_flight(o)
                    })
            })
            || merge_running
        {
            summary.warning =
                Some("文件正在使用或登记给其他任务／合并产物，已保留文件和任务记录".into());
            continue;
        }
        if !owns_recorded_media_file(&base_file, tasks, merge_tasks) {
            summary.warning = Some(format!(
                "文件缺少可验证的下载身份（{}），已保留文件和任务记录",
                Path::new(&base_file)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
            ));
            continue;
        }
        for p in family {
            if let Some(check) = validate_before_delete.as_mut() {
                if let Err(error) = check() {
                    summary.warning = Some(error);
                    summary.success = false;
                    return summary;
                }
            }
            if let Err(error) = validate_nas_deletion(owners, paths) {
                summary.warning = Some(error);
                summary.success = false;
                return summary;
            }
            let result = quarantine_and_remove(&p, tasks, merge_tasks);
            summary.count += result.count;
            summary.freed += result.freed;
            summary.failed += result.failed;
            if let Some(warning) = result.warning {
                summary.warning = Some(warning);
            }
        }
    }
    summary.success = summary.failed == 0 && summary.warning.is_none();
    summary.error = summary.warning.clone();
    summary
}

fn string_list_task_ids(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn drop_task_records<F>(
    tasks: &mut Vec<Value>,
    ids: &[String],
    keep_files: bool,
    mut on_save: F,
) -> Result<usize, String>
where
    F: FnMut(&[Value]) -> Result<(), String>,
{
    let previous: Vec<Value> = tasks.clone();
    let removable: HashSet<String> = ids
        .iter()
        .filter(|id| {
            !tasks.iter().any(|task| {
                task.get("id").and_then(Value::as_str) == Some(id.as_str())
                    && (is_task_in_flight(task)
                        || (!keep_files && has_pending_temporaries(task, tasks)))
            })
        })
        .cloned()
        .collect();
    let before_len = tasks.len();
    tasks.retain(|task| {
        task.get("id")
            .and_then(Value::as_str)
            .map(|id| !removable.contains(id))
            .unwrap_or(true)
    });
    if let Err(error) = on_save(tasks) {
        *tasks = previous;
        return Err(error);
    }
    Ok(before_len - tasks.len())
}

#[derive(Debug, Clone, Default)]
pub struct DeleteResult {
    pub success: bool,
    pub count: usize,
    pub file_count: usize,
    pub freed: u64,
    pub failed: usize,
    pub warning: Option<String>,
    pub error: Option<String>,
}

impl DeleteResult {
    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "success": self.success,
            "count": self.count,
            "fileCount": self.file_count,
            "freed": self.freed,
            "failed": self.failed,
        });
        if let Some(warning) = &self.warning {
            value["warning"] = json!(warning);
        }
        if let Some(error) = &self.error {
            value["error"] = json!(error);
        }
        value
    }
}

/// Delete task records (optionally their files). In-flight tasks must already
/// be stopped by the queue caller via `stop_task`; returns an error snapshot if
/// state changed concurrently.
pub fn delete_task_records<F, S, V>(
    tasks: &mut Vec<Value>,
    merge_tasks: &[Value],
    task_ids: &[Value],
    delete_files: bool,
    mut on_save: F,
    mut stop_task: S,
    mut validate_snapshot: V,
) -> DeleteResult
where
    F: FnMut(&[Value]) -> Result<(), String>,
    S: FnMut(&Value) -> Result<(), String>,
    V: FnMut(&[Value]) -> Result<(), String>,
{
    let ids: Vec<String> = string_list_task_ids(&Value::Array(task_ids.to_vec()));
    let mut result = DeleteResult::default();
    let mut errors: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    let mut cancelled_retries = false;
    for id in ids {
        let Some(index) = tasks
            .iter()
            .position(|t| t.get("id").and_then(Value::as_str) == Some(id.as_str()))
        else {
            continue;
        };
        let series_id = tasks[index]
            .get("hongguoInfo")
            .and_then(|i| i.get("series_id"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if delete_files
            && merge_tasks.iter().any(|m| {
                m.get("seriesId").and_then(Value::as_str) == Some(series_id)
                    && m.get("status").and_then(Value::as_str) == Some("running")
            })
        {
            result.failed += 1;
            errors.push("该剧正在合并，请完成或取消合并后再删除文件".into());
            continue;
        }
        // Manual deletion takes over scheduled automatic retries.
        if tasks[index].get("status").and_then(Value::as_str) == Some("failed")
            && tasks[index]
                .get("retryAt")
                .and_then(Value::as_i64)
                .is_some()
        {
            let reason = tasks[index]
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let re = Regex::new(r" 将在 .*后自动重试（\d+/\d+）。$").unwrap();
            let trimmed = re.replace(&reason, "").to_string();
            let message = format!(
                "{}{}",
                if trimmed.is_empty() {
                    String::new()
                } else {
                    format!("{trimmed}；")
                },
                "已取消自动重试，请手动重试"
            );
            if let Some(obj) = tasks[index].as_object_mut() {
                obj.insert("error".into(), json!(message));
                obj.remove("retryAt");
                obj.remove("sourceRetries");
                obj.remove("sourceRetryLimit");
            }
            cancelled_retries = true;
        }
        if is_task_in_flight(&tasks[index]) {
            if let Err(error) = stop_task(&tasks[index]) {
                errors.push(error);
                continue;
            }
            if is_task_in_flight(&tasks[index])
                || tasks[index].get("cancelled").and_then(Value::as_bool) == Some(false)
                || tasks[index].get("retryAt").is_some()
            {
                errors.push("任务状态已变化，已保留文件和记录，请重试".into());
                continue;
            }
        }
        let owner_snapshot = tasks[index].clone();
        if delete_files {
            let save_path = owner_snapshot
                .get("savePath")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let task_snapshot = tasks.clone();
            let mut validate_wrapper = || -> Result<(), String> {
                let still = task_snapshot.iter().any(|t| t == &owner_snapshot);
                if !still {
                    return Err("任务保存位置已变化，已保留文件和记录，请重试".into());
                }
                validate_snapshot(&task_snapshot)
            };
            let mut save_cb = |current: &[Value]| on_save(current);
            let mut summary = remove_episode_files(
                &[save_path],
                std::slice::from_ref(&owner_snapshot),
                tasks,
                merge_tasks,
                Some(&mut validate_wrapper),
                None,
                &mut save_cb,
            );
            result.freed += summary.freed;
            result.file_count += summary.count;
            result.failed += summary.failed;
            if let Some(warning) = summary.warning {
                warnings.push(warning.clone());
                errors.push(warning);
            }
            if summary.failed > 0 {
                errors.push("部分文件删除失败，对应任务记录已保留".into());
                continue;
            }
            if !summary.success {
                continue;
            }
        }
        removed.push(id);
    }
    if !removed.is_empty() || cancelled_retries {
        match drop_task_records(tasks, &removed, !delete_files, &mut on_save) {
            Ok(count) => result.count = count,
            Err(error) => errors.push(format!(
                "任务记录保存失败，原记录已保留：{error}{}",
                if cancelled_retries {
                    "；自动重试取消状态未保存"
                } else {
                    ""
                }
            )),
        }
    }
    result.success = errors.is_empty();
    result.warning = if warnings.is_empty() {
        None
    } else {
        let mut set = HashSet::new();
        let unique: Vec<String> = warnings
            .into_iter()
            .filter(|w| set.insert(w.clone()))
            .collect();
        Some(unique.join("；"))
    };
    result.error = if errors.is_empty() {
        None
    } else {
        let mut set = HashSet::new();
        let unique: Vec<String> = errors
            .into_iter()
            .filter(|w| set.insert(w.clone()))
            .collect();
        Some(unique.join("；"))
    };
    result
}

pub fn delete_task<F, S, V>(
    tasks: &mut Vec<Value>,
    merge_tasks: &[Value],
    task_id: &str,
    delete_files: bool,
    on_save: F,
    stop_task: S,
    validate: V,
) -> Value
where
    F: FnMut(&[Value]) -> Result<(), String>,
    S: FnMut(&Value) -> Result<(), String>,
    V: FnMut(&[Value]) -> Result<(), String>,
{
    if !tasks
        .iter()
        .any(|t| t.get("id").and_then(Value::as_str) == Some(task_id))
    {
        return json!({"success": false, "count": 0, "fileCount": 0, "freed": 0, "failed": 0, "error": "任务不存在"});
    }
    delete_task_records(
        tasks,
        merge_tasks,
        &[json!(task_id)],
        delete_files,
        on_save,
        stop_task,
        validate,
    )
    .to_json()
}

pub fn drop_task_records_public<F>(
    tasks: &mut Vec<Value>,
    ids: &[String],
    keep_files: bool,
    on_save: F,
) -> Result<usize, String>
where
    F: FnMut(&[Value]) -> Result<(), String>,
{
    drop_task_records(tasks, ids, keep_files, on_save)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedEpisodeFile {
    pub vid_index: i64,
    pub path: String,
    pub filename: String,
}

pub fn collect_series_episode_files(
    series_id: &str,
    series_title: &str,
    tasks: &[Value],
    merge_tasks: &[Value],
    root: &str,
    settings: &Value,
) -> (Option<String>, Vec<ScannedEpisodeFile>) {
    let sid = series_id;
    let matching: Vec<&Value> = tasks
        .iter()
        .filter(|t| {
            t.get("hongguoInfo")
                .and_then(|i| i.get("series_id"))
                .and_then(Value::as_str)
                == Some(sid)
                && t.get("savePath")
                    .and_then(Value::as_str)
                    .map(|s| !s.is_empty())
                    .unwrap_or(false)
        })
        .collect();
    let dir = resolve_series_dir(sid, series_title, tasks, root);
    let mut by_index: HashMap<i64, (i64, String, String)> = HashMap::new();
    for task in &matching {
        if !has_complete_task_file(task, tasks, None) {
            continue;
        }
        let save_path = task.get("savePath").and_then(Value::as_str).unwrap_or("");
        if !owns_episode_files(save_path, &[], tasks, merge_tasks) {
            // still allow when only itself owns the file
            if !owns_episode_files(save_path, std::slice::from_ref(task), tasks, merge_tasks) {
                continue;
            }
        }
        let index = task
            .get("hongguoInfo")
            .and_then(|i| i.get("vid_index"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        if index <= 0 {
            continue;
        }
        let start = task.get("startTime").and_then(Value::as_i64).unwrap_or(0);
        let prev = by_index.get(&index);
        if prev.map(|p| start > p.0).unwrap_or(true) {
            let filename = task
                .get("filename")
                .and_then(Value::as_str)
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    Path::new(save_path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_string()
                });
            by_index.insert(index, (start, save_path.to_string(), filename));
        }
    }
    if let Some(dir_path) = dir.as_deref() {
        let safe_title = sanitize_folder_name(series_title);
        let formats = [
            settings
                .get("name_format")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            "剧名 集数".to_string(),
            "剧名 集数 标题".to_string(),
            "剧名".to_string(),
        ];
        let episodes_names: HashMap<String, i64> = settings
            .get("seriesEpisodes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|ep| {
                let idx = ep.get("vid_index").and_then(|v| v.as_i64())?;
                let title = ep.get("title").and_then(Value::as_str).unwrap_or("");
                let name = formats
                    .iter()
                    .map(|f| unique_episode_filename(settings, series_title, idx, title))
                    .next();
                name.map(|n| (n, idx))
            })
            .collect();
        if let Ok(entries) = fs::read_dir(dir_path) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                let full = Path::new(dir_path).join(&name).display().to_string();
                let Some(index) = episodes_names.get(&name).copied().or_else(|| {
                    let re = Regex::new(r"(?:第\s*0*(\d+)\s*集|_第(\d+)集|S\d+E(\d+))").ok()?;
                    let caps = re.captures(&name)?;
                    caps.iter()
                        .skip(1)
                        .flatten()
                        .find_map(|m| m.as_str().parse::<i64>().ok())
                }) else {
                    continue;
                };
                if index <= 0 || by_index.contains_key(&index) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                if !meta.is_file() || meta.len() <= 102400 {
                    continue;
                }
                if !safe_title.is_empty()
                    && formats
                        .iter()
                        .any(|f| unique_episode_filename(settings, series_title, index, "") == name)
                {
                    by_index.insert(index, (0, full, name));
                }
            }
        }
    }
    let mut ordered: Vec<ScannedEpisodeFile> = by_index
        .into_iter()
        .map(|(idx, (_, path, filename))| ScannedEpisodeFile {
            vid_index: idx,
            path,
            filename,
        })
        .collect();
    ordered.sort_by_key(|e| e.vid_index);
    (dir, ordered)
}

/// Re-register completed tasks for disk files that belong to registry series
/// but have no task record (returns number added).
pub fn rescan_downloads_from_disk(
    tasks: &mut Vec<Value>,
    series_registry: &[Value],
    merge_tasks: &[Value],
    root: &str,
    settings: &Value,
) -> usize {
    let mut added = 0usize;
    for series in series_registry {
        let sid = series
            .get("series_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let title = series
            .get("series_title")
            .and_then(Value::as_str)
            .unwrap_or("未命名短剧");
        let Ok(mut settings_copy) = serde_json::to_value(settings) else {
            continue;
        };
        if let Some(obj) = settings_copy.as_object_mut() {
            obj.insert(
                "seriesEpisodes".into(),
                series
                    .get("episodes")
                    .cloned()
                    .unwrap_or(Value::Array(Vec::new())),
            );
        }
        let (dir, ordered) =
            collect_series_episode_files(sid, title, tasks, merge_tasks, root, &settings_copy);
        let Some(dir) = dir else { continue };
        if ordered.is_empty() {
            continue;
        }
        let existing: HashSet<i64> = tasks
            .iter()
            .filter(|t| {
                t.get("hongguoInfo")
                    .and_then(|i| i.get("series_id"))
                    .and_then(Value::as_str)
                    == Some(sid)
            })
            .filter_map(|t| {
                t.get("hongguoInfo")
                    .and_then(|i| i.get("vid_index"))
                    .and_then(|v| v.as_i64())
            })
            .collect();
        let episodes = series
            .get("episodes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for file in ordered {
            if existing.contains(&file.vid_index) {
                continue;
            }
            let ep = episodes
                .iter()
                .find(|e| e.get("vid_index").and_then(|v| v.as_i64()) == Some(file.vid_index));
            let size = fs::metadata(&file.path).map(|m| m.len()).unwrap_or(0);
            let cover = series.get("cover").cloned().unwrap_or_else(|| json!(""));
            let vid = ep
                .and_then(|e| e.get("vid"))
                .cloned()
                .unwrap_or_else(|| json!(""));
            let ep_title = ep
                .and_then(|e| e.get("title"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let index_str = format!("{:03}", file.vid_index);
            let display = format!("《{title}》第{index_str}集");
            let identity = read_directory_identity(
                Path::new(&file.path)
                    .parent()
                    .unwrap_or_else(|| Path::new(".")),
            )
            .map(|id| id.to_json())
            .unwrap_or(Value::Null);
            let task = json!({
                "id": format!("rescanned_{}", uuid_v4()),
                "batchId": "rescanned",
                "savePath": file.path,
                "customDir": dir,
                "directoryIdentity": identity,
                "filename": file.filename,
                "title": display,
                "platform": "hongguo",
                "type": "hongguo",
                "status": "completed",
                "progress": 100,
                "receivedBytes": size,
                "totalBytes": size,
                "startTime": now_ms(),
                "videoInfo": {
                    "author": title,
                    "title": display,
                    "cover": cover,
                    "aweme_id": vid,
                },
                "hongguoInfo": {
                    "vid": vid,
                    "series_id": sid,
                    "series_title": title,
                    "vid_index": file.vid_index,
                    "ep_title": ep_title,
                },
            });
            tasks.insert(0, task);
            added += 1;
        }
    }
    added
}

pub fn relink_downloads(
    tasks: &mut [Value],
    scan_dirs: &[PathBuf],
) -> hg_core::offline_extras::RelinkSummary {
    relink_download_tasks(
        tasks,
        scan_dirs,
        Some(&|dir| {
            read_directory_identity(dir)
                .map(|id| id.to_json())
                .unwrap_or(Value::Null)
        }),
    )
}

pub fn scan_download_directories(
    root: &str,
    tasks: &[Value],
    settings: &Value,
    registry: &[Value],
) -> Vec<String> {
    if settings
        .get("download_scan_enabled")
        .and_then(Value::as_bool)
        == Some(false)
    {
        return Vec::new();
    }
    let mut dirs: Vec<String> = Vec::new();
    if !root.is_empty() {
        dirs.push(root.to_string());
    }
    for task in tasks {
        if let Some(dir) = task.get("customDir").and_then(Value::as_str) {
            if !dir.is_empty() && !dirs.contains(&dir.to_string()) {
                dirs.push(dir.to_string());
            }
        }
    }
    let _ = registry;
    dirs
}

pub fn clear_completed_records(
    tasks: &mut Vec<Value>,
    merge_tasks: &[Value],
    on_save: impl FnMut(&[Value]) -> Result<(), String>,
) -> Result<usize, String> {
    let ids: Vec<String> = tasks
        .iter()
        .filter(|t| {
            t.get("status").and_then(Value::as_str) == Some("completed")
                && !has_pending_temporaries(t, tasks)
                && t.get("savePath")
                    .and_then(Value::as_str)
                    .map(|path| {
                        episode_file_paths(path)
                            .iter()
                            .all(|p| !Path::new(p).exists())
                    })
                    .unwrap_or(true)
        })
        .filter_map(|t| t.get("id").and_then(Value::as_str).map(|s| s.to_string()))
        .collect();
    let _ = merge_tasks;
    drop_task_records(tasks, &ids, false, on_save)
}

pub fn disk_media_paths(root: &str) -> Vec<String> {
    walk_media_files(Path::new(root), 3)
        .into_iter()
        .map(|f| f.path)
        .collect()
}

pub fn offline_flags(path: &str) -> (bool, bool) {
    let flags = has_offline_extras(path);
    (flags.has_danmaku, flags.has_comments)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hg_core::download_temp::create_download_temporary;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hg-cleanup-{}-{}-{}",
            name,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(&dir).unwrap()
    }

    fn task(id: &str, dir: &Path, status: &str, filename: &str) -> Value {
        let now = now_ms();
        let path = dir.join(filename).display().to_string();
        json!({
            "id": id, "type": "hongguo", "status": status, "filename": filename,
            "savePath": path, "customDir": dir.display().to_string(),
            "startTime": now,
            "endTime": now + 5000,
            "hongguoInfo": {"vid": id, "series_id": "S", "series_title": "Short", "vid_index": 1}
        })
    }

    fn write_big(file: &str, byte: u8) {
        if let Some(parent) = Path::new(file).parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(file, vec![byte; 120_000]).unwrap();
    }

    #[test]
    fn directory_identity_rejects_symlink_and_same_path_replacement() {
        let dir = temp_dir("identity");
        let identity = read_directory_identity(&dir).unwrap();
        let file = dir.join("a.mp4").display().to_string();
        validate_directory_identity(&identity.to_json(), &file).unwrap();
        let moved = dir.with_extension("old");
        fs::rename(&dir, &moved).unwrap();
        fs::create_dir(&dir).unwrap();
        assert!(validate_directory_identity(&identity.to_json(), &file).is_err());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&moved);
    }

    #[test]
    fn quarantine_preserves_replaced_file_and_removes_owned_file() {
        let dir = temp_dir("quarantine");
        let mut one = task("one", &dir, "completed", "Short 001.mp4");
        write_big(one["savePath"].as_str().unwrap(), 1);
        let identity =
            read_file_identity(Path::new(one["savePath"].as_str().unwrap()), true).unwrap();
        one["fileIdentity"] = serde_json::to_value(identity).unwrap();
        let tasks = vec![one.clone()];
        // Direct removal works.
        let result = quarantine_and_remove(one["savePath"].as_str().unwrap(), &tasks, &[]);
        assert_eq!(result.count, 1);
        assert_eq!(result.freed, 120_000);
        // A replaced file with a different identity is retained by the guarded
        // removal path (remove_episode_files).
        write_big(one["savePath"].as_str().unwrap(), 2);
        let original = format!("{}.original", one["savePath"].as_str().unwrap());
        fs::rename(one["savePath"].as_str().unwrap(), &original).unwrap();
        write_big(one["savePath"].as_str().unwrap(), 3);
        let mut tasks2 = tasks.clone();
        let mut saved = |_: &[Value]| Ok(());
        let result = remove_episode_files(
            &[one["savePath"].as_str().unwrap().to_string()],
            &tasks2.clone(),
            &mut tasks2,
            &[],
            None,
            None,
            &mut saved,
        );
        assert_eq!(result.count, 0);
        assert_eq!(result.freed, 0);
        assert!(Path::new(one["savePath"].as_str().unwrap()).exists());
        assert!(result.warning.is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn temporary_cleanup_removes_owned_receipts_and_retains_unknown_dirs() {
        let dir = temp_dir("temps");
        let mut one = task("one", &dir, "downloading", "Short 001.mp4");
        let owner = download_temporary_owner(&one);
        let temporary = create_download_temporary(&dir, owner, |_| {}).unwrap();
        fs::write(&temporary.input, vec![0u8; 120_000]).unwrap();
        let record_json = serde_json::to_value(&temporary.record).unwrap();
        one["temporaryDownloads"] = json!([record_json]);
        one["status"] = json!("failed");
        let mut tasks = vec![one];
        let saved = std::cell::Cell::new(0);
        let summary = cleanup_task_temporaries(&mut tasks, None, |_| {
            saved.set(saved.get() + 1);
            Ok(())
        });
        assert_eq!(summary.freed, 120_000);
        assert!(summary.warning.is_none());
        assert!(saved.get() == 1);
        assert!(!Path::new(&temporary.record.directory).exists());
        assert!(tasks[0].get("temporaryDownloads").is_none());
        // Unknown leftover directory keeps its contents and is reported.
        let foreign = dir.join(".hongguo-download-ABCDEF");
        fs::create_dir_all(&foreign).unwrap();
        fs::write(foreign.join("keep"), b"x").unwrap();
        let summary = cleanup_task_temporaries(&mut tasks, None, |_| Ok(()));
        assert!(summary.failed >= 1);
        assert!(summary.warning.unwrap().contains("保留"));
        assert!(foreign.join("keep").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleanup_refuses_to_remove_when_validation_fails_and_rolls_back_on_save_failure() {
        let dir = temp_dir("delete");
        let one = task("one", &dir, "completed", "Short 001.mp4");
        write_big(one["savePath"].as_str().unwrap(), 1);
        let mut one = one;
        one["fileIdentity"] = serde_json::to_value(
            read_file_identity(Path::new(one["savePath"].as_str().unwrap()), true).unwrap(),
        )
        .unwrap();
        let mut tasks = vec![one.clone()];
        // Record deletion save failure rollback.
        let result = delete_task_records(
            &mut tasks,
            &[],
            &[json!("one")],
            false,
            |_| Err("disk full".into()),
            |_| Ok(()),
            |_| Ok(()),
        );
        assert_eq!(result.success, false);
        assert_eq!(tasks.len(), 1);
        assert!(result.error.unwrap().contains("disk full"));
        // Validation fails before file deletion.
        let result = delete_task_records(
            &mut tasks,
            &[],
            &[json!("one")],
            true,
            |_| Ok(()),
            |_| Ok(()),
            |_| Err("任务保存位置已变化，已保留文件和记录，请重试".into()),
        );
        assert!(!result.success);
        assert!(Path::new(one["savePath"].as_str().unwrap()).exists());
        assert_eq!(tasks.len(), 1);
        // Successful deletion removes record and file family.
        let result = delete_task_records(
            &mut tasks,
            &[],
            &[json!("one")],
            true,
            |_| Ok(()),
            |_| Ok(()),
            |_| Ok(()),
        );
        assert!(result.success, "{:?}", result);
        assert_eq!(result.file_count, 1);
        assert_eq!(result.freed, 120_000);
        assert!(tasks.is_empty());
        assert!(!Path::new(one["savePath"].as_str().unwrap()).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn complete_task_file_requires_size_identity_and_directory_checks() {
        let dir = temp_dir("complete");
        let mut one = task("one", &dir, "completed", "Short 001.mp4");
        write_big(one["savePath"].as_str().unwrap(), 1);
        assert!(has_complete_task_file(&one, &[one.clone()], None));
        let small = dir.join("small.mp4");
        fs::write(&small, b"small").unwrap();
        one["savePath"] = json!(small.display().to_string());
        assert!(!has_complete_task_file(&one, &[one.clone()], None));
        write_big(one["savePath"].as_str().unwrap(), 1);
        one["directoryIdentity"] = read_directory_identity(&dir).unwrap().to_json();
        assert!(has_complete_task_file(&one, &[one.clone()], None));
        one["directoryIdentity"]["device"] = json!(123456789u64);
        assert!(!has_complete_task_file(&one, &[one.clone()], None));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rescan_and_clear_completed_work_with_tasks_and_disk_files() {
        let root = temp_dir("rescan");
        let sid = "7691228619774999999";
        let title = "测试剧";
        let dir = series_download_dir(&root.display().to_string(), sid, title);
        let dir_path = PathBuf::from(&dir);
        let file = dir_path.join("测试剧_第001集.mp4");
        write_big(&file.display().to_string(), 5);
        let mut tasks = Vec::new();
        let registry = vec![json!({"series_id": sid, "series_title": title, "cover": "",
            "episodes": [{"vid": "v1", "vid_index": 1, "title": "第一集"}]})];
        let added = rescan_downloads_from_disk(
            &mut tasks,
            &registry,
            &[],
            &root.display().to_string(),
            &json!({}),
        );
        assert_eq!(added, 1);
        assert_eq!(tasks[0]["status"], "completed");
        assert_eq!(tasks[0]["hongguoInfo"]["vid"], "v1");
        // With file present, clear_completed_records keeps it; removing file frees it.
        let mut saved = 0;
        let count = clear_completed_records(&mut tasks, &[], |_| {
            saved += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(count, 0);
        fs::remove_file(&file).unwrap();
        let mut tasks2 = tasks.clone();
        let count = clear_completed_records(&mut tasks2, &[], |_| Ok(())).unwrap();
        assert_eq!(count, 1);
        let _ = fs::remove_dir_all(&root);
    }
}
