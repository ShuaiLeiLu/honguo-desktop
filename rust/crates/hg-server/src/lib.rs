//! `hg-server`: HTTP service and storage/search/media logic ported from server/.
pub mod http_server;
pub mod media;
pub mod search;
pub mod storage;

use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub message: String,
    pub status: u16,
    pub code: Option<String>,
    pub upstream_status: Option<u16>,
    pub sources: Vec<Value>,
}

impl ApiError {
    pub fn new(message: impl Into<String>, status: u16, code: Option<&str>) -> Self {
        Self {
            message: message.into(),
            status,
            code: code.map(|s| s.to_string()),
            upstream_status: None,
            sources: Vec::new(),
        }
    }
    pub fn fail(message: impl Into<String>) -> Self {
        Self::new(message, 400, None)
    }
    pub fn with_upstream_status(mut self, status: u16) -> Self {
        self.upstream_status = Some(status);
        self
    }
    pub fn with_sources(mut self, sources: Vec<Value>) -> Self {
        self.sources = sources;
        self
    }
}

pub const STATUSES: [&str; 6] = [
    "queued",
    "running",
    "completed",
    "failed",
    "cancelled",
    "interrupted",
];

pub fn safe_error(error: &str, code: Option<&str>) -> String {
    if code == Some("ENOSPC") {
        return "存储空间不足".into();
    }
    if matches!(code, Some("EACCES" | "EPERM" | "EROFS")) {
        return "存储目录不可写，请检查挂载权限".into();
    }
    if matches!(code, Some("ENOENT" | "ENOTDIR" | "ESTALE")) {
        return "存储路径不可用，请检查挂载".into();
    }
    let re_url = Regex::new(r#"https?://[^\s"'）]+"#).unwrap();
    let re_bearer = Regex::new(r"(?i)(?:Bearer\s+|decryption_key\s+)\S+").unwrap();
    let text = re_url.replace_all(error, "[来源地址]");
    let text = re_bearer.replace_all(&text, "[已隐藏]");
    text.chars().take(300).collect()
}

pub fn mount_changed(message: &str) -> ApiError {
    ApiError::new(message, 409, Some("MOUNT_CHANGED"))
}
pub fn invalid_artifact() -> ApiError {
    ApiError::new(
        "已完成视频不可用，请重新下载",
        409,
        Some("ARTIFACT_INVALID"),
    )
}

pub fn assert_fields(value: &Value, allowed: &[&str]) -> Result<(), ApiError> {
    let Some(obj) = value.as_object() else {
        return Err(ApiError::fail("请求字段无效"));
    };
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(ApiError::fail("请求字段无效"));
    }
    Ok(())
}

pub fn numeric_id(value: &Value) -> Result<String, ApiError> {
    let Some(s) = value.as_str() else {
        return Err(ApiError::fail("只支持红果剧集标识"));
    };
    if s.is_empty() || s.len() > 30 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError::fail("只支持红果剧集标识"));
    }
    Ok(s.to_string())
}

pub fn numeric_id_str(s: &str) -> Result<String, ApiError> {
    numeric_id(&json!(s))
}

pub fn safe_title(value: &str) -> String {
    let raw = if value.is_empty() {
        "未命名短剧"
    } else {
        value
    };
    let normalized: String = raw.nfkc().collect();
    let re_strip = Regex::new(r#"[\x00-\x1f\x7f/\\:*?"<>|]"#).unwrap();
    let s = re_strip.replace_all(&normalized, "_");
    let s = Regex::new(r"^\.+|[. ]+$").unwrap().replace_all(&s, "");
    let out: String = s.chars().take(60).collect();
    if out.is_empty() {
        "未命名短剧".into()
    } else {
        out
    }
}

pub fn is_valid_task_id(id: &str) -> bool {
    Regex::new(r"^[a-f0-9-]{36}$").unwrap().is_match(id)
}

pub fn is_valid_series_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 30 && id.bytes().all(|b| b.is_ascii_digit())
}

pub fn validate_task_record(task: &Value) -> Result<(), ApiError> {
    let obj = task
        .as_object()
        .ok_or_else(|| ApiError::fail("任务记录损坏"))?;
    let id = obj.get("id").and_then(|v| v.as_str()).unwrap_or("");
    if !is_valid_task_id(id) {
        return Err(ApiError::fail("任务记录损坏"));
    }
    let sid = obj.get("seriesId").and_then(|v| v.as_str()).unwrap_or("");
    if !is_valid_series_id(sid) {
        return Err(ApiError::fail("任务记录损坏"));
    }
    let typ = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if !matches!(typ, "download" | "merge") {
        return Err(ApiError::fail("任务记录损坏"));
    }
    let status = obj.get("status").and_then(|v| v.as_str()).unwrap_or("");
    if !STATUSES.contains(&status) {
        return Err(ApiError::fail("任务记录损坏"));
    }
    if typ == "download" {
        let vid = obj.get("vid").and_then(|v| v.as_str()).unwrap_or("");
        if !is_valid_series_id(vid) {
            return Err(ApiError::fail("下载记录损坏"));
        }
        let idx = obj.get("episodeIndex").and_then(|v| v.as_i64());
        if idx.map(|i| i < 1).unwrap_or(true) {
            return Err(ApiError::fail("下载记录损坏"));
        }
        let quality = obj.get("quality").and_then(|v| v.as_str()).unwrap_or("");
        if !hg_core::download_quality::DOWNLOAD_QUALITY_OPTIONS.contains(&quality) {
            return Err(ApiError::fail("下载记录损坏"));
        }
    }
    if typ == "merge" {
        let Some(ids) = obj.get("taskIds").and_then(|v| v.as_array()) else {
            return Err(ApiError::fail("合并记录损坏"));
        };
        if ids
            .iter()
            .any(|id| !id.as_str().map(is_valid_task_id).unwrap_or(false))
        {
            return Err(ApiError::fail("合并记录损坏"));
        }
    }
    Ok(())
}

pub fn load_tasks(state_file: &Path) -> Result<Vec<Value>, String> {
    if !state_file.exists() {
        return Ok(Vec::new());
    }
    let meta = std::fs::symlink_metadata(state_file).map_err(|_| "任务记录文件无效".to_string())?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > 32 * 1024 * 1024 {
        return Err("任务记录文件无效".into());
    }
    let text = std::fs::read_to_string(state_file)
        .map_err(|_| "任务记录损坏，已停止启动以保护记录".to_string())?;
    let state: Value = serde_json::from_str(&text)
        .map_err(|_| "任务记录损坏，已停止启动以保护记录".to_string())?;
    if state.get("version").and_then(|v| v.as_i64()) != Some(1) {
        return Err("任务记录损坏，已停止启动以保护记录".into());
    }
    let Some(tasks) = state.get("tasks").and_then(|v| v.as_array()) else {
        return Err("任务记录损坏，已停止启动以保护记录".into());
    };
    if tasks.len() > 10_000 {
        return Err("任务记录损坏，已停止启动以保护记录".into());
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for t in tasks {
        validate_task_record(t).map_err(|e| e.message)?;
        let id = t.get("id").and_then(|v| v.as_str()).unwrap().to_string();
        if !seen.insert(id) {
            return Err("任务记录损坏".into());
        }
        let mut copy = t.clone();
        if copy.get("status").and_then(|v| v.as_str()) == Some("running") {
            copy["status"] = json!("interrupted");
            copy["error"] = json!("服务已重启，请手动重试");
        }
        out.push(copy);
    }
    Ok(out)
}

pub fn save_tasks_atomic(state_file: &Path, tasks: &[Value]) -> Result<(), ApiError> {
    let body = serde_json::to_string(&json!({"version": 1, "tasks": tasks})).unwrap();
    let parent = state_file.parent().unwrap_or(Path::new("."));
    let tmp = parent.join(format!(
        "{}.{}.tmp",
        state_file.file_name().unwrap().to_string_lossy(),
        uuid_like()
    ));
    std::fs::write(&tmp, body)
        .map_err(|e| ApiError::new(e.to_string(), 500, e.raw_os_error().map(|c| os_code(c))))?;
    std::fs::rename(&tmp, state_file).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        ApiError::new(e.to_string(), 500, None)
    })?;
    Ok(())
}

fn os_code(code: i32) -> &'static str {
    match code {
        28 => "ENOSPC",
        13 => "EACCES",
        1 => "EPERM",
        30 => "EROFS",
        2 => "ENOENT",
        _ => "",
    }
}
fn uuid_like() -> String {
    let n: u128 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{n:x}")
}

pub fn artifact_filename(task: &Value) -> Result<String, ApiError> {
    let id = task.get("id").and_then(|v| v.as_str()).unwrap_or("");
    if !is_valid_task_id(id) {
        return Err(ApiError::fail("任务标识无效"));
    }
    if task.get("type").and_then(|v| v.as_str()) == Some("merge") {
        Ok(format!("合并_{id}.mp4"))
    } else {
        let idx = task
            .get("episodeIndex")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        Ok(format!("第{:03}集_{id}.mp4", idx))
    }
}

pub fn public_task(
    task: &Value,
    root: &Path,
    verified_file: Option<&Path>,
) -> Result<Value, ApiError> {
    let status = task.get("status").and_then(|v| v.as_str()).unwrap_or("");
    let mut o = Map::new();
    for key in [
        "id",
        "type",
        "seriesId",
        "seriesTitle",
        "episodeTitle",
        "episodeIndex",
        "status",
        "progress",
        "error",
        "createdAt",
        "updatedAt",
        "quality",
    ] {
        o.insert(key.into(), task.get(key).cloned().unwrap_or(Value::Null));
    }
    if status == "completed" {
        let file = if let Some(f) = verified_file {
            f.to_path_buf()
        } else {
            let title = task
                .get("seriesTitle")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let sid = task.get("seriesId").and_then(|v| v.as_str()).unwrap_or("");
            root.join(format!("{}_{}", safe_title(title), sid))
                .join(artifact_filename(task)?)
        };
        let rel = file.strip_prefix(root).unwrap_or(&file);
        o.insert("file".into(), json!(rel.to_string_lossy()));
    }
    Ok(Value::Object(o))
}

pub fn interrupt_queued(tasks: &mut [Value], message: &str, now: &str) -> usize {
    let mut count = 0;
    for t in tasks.iter_mut() {
        if t.get("type").and_then(|v| v.as_str()) == Some("download")
            && t.get("status").and_then(|v| v.as_str()) == Some("queued")
        {
            t["status"] = json!("interrupted");
            t["progress"] = json!(0);
            t["error"] = json!(message);
            t["updatedAt"] = json!(now);
            count += 1;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_and_validation_helpers() {
        assert_eq!(safe_error("ENOSPC msg", Some("ENOSPC")), "存储空间不足");
        assert_eq!(
            safe_error("https://secret/x Bearer abc123", None),
            "[来源地址] [已隐藏]"
        );
        assert!(assert_fields(&json!({"a":1}), &["a"]).is_ok());
        assert!(assert_fields(&json!({"b":1}), &["a"]).is_err());
        assert_eq!(numeric_id(&json!("123")).unwrap(), "123");
        assert!(numeric_id(&json!(123)).is_err());
        assert_eq!(safe_title("a:b\\c. "), "a_b_c");
        assert_eq!(safe_title(""), "未命名短剧");
    }

    #[test]
    fn task_record_validation_and_interrupt() {
        let good = json!({"id":"12345678-1234-1234-1234-123456789abc","type":"download","seriesId":"7412345678901234567","vid":"7412345678901234999","episodeIndex":1,"status":"running","quality":"1080p"});
        assert!(validate_task_record(&good).is_ok());
        let mut t = good.clone();
        t["quality"] = json!("4k");
        assert!(validate_task_record(&t).is_err());
        let merge = json!({"id":"12345678-1234-1234-1234-123456789abc","type":"merge","seriesId":"7412345678901234567","taskIds":["12345678-1234-1234-1234-123456789abd"],"status":"queued"});
        assert!(validate_task_record(&merge).is_ok());
        let mut tasks = vec![good.clone(), merge];
        assert_eq!(
            interrupt_queued(&mut tasks, "stop", "2026-01-01T00:00:00Z"),
            0
        );
        tasks[0]["status"] = json!("queued");
        assert_eq!(
            interrupt_queued(&mut tasks, "stop", "2026-01-01T00:00:00Z"),
            1
        );
        assert_eq!(tasks[0]["status"], "interrupted");
        assert_eq!(tasks[1]["status"], "queued");
        let pubt = public_task(&json!({"id":"12345678-1234-1234-1234-123456789abc","type":"download","seriesId":"123","seriesTitle":"剧","episodeIndex":2,"status":"completed","quality":"auto"}), Path::new("/downloads"), None).unwrap();
        assert_eq!(
            pubt["file"],
            "剧_123/第002集_12345678-1234-1234-1234-123456789abc.mp4"
        );
    }
}
