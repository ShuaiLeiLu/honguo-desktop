use crate::{
    artifact_filename, assert_fields, interrupt_queued, invalid_artifact, is_valid_series_id,
    is_valid_task_id, mount_changed, numeric_id, public_task as build_public_task, safe_error,
    safe_title, validate_task_record, ApiError, STATUSES,
};
use rand::RngCore;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DirIdentity {
    dev: u64,
    ino: u64,
}

#[cfg(unix)]
fn dir_identity(meta: &fs::Metadata) -> DirIdentity {
    use std::os::unix::fs::MetadataExt;
    DirIdentity {
        dev: meta.dev(),
        ino: meta.ino(),
    }
}

#[cfg(not(unix))]
fn dir_identity(_meta: &fs::Metadata) -> DirIdentity {
    DirIdentity { dev: 0, ino: 0 }
}

fn random_uuid() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn io_code(err: &std::io::Error) -> Option<&'static str> {
    if err.kind() == std::io::ErrorKind::StorageFull {
        return Some("ENOSPC");
    }
    match err.raw_os_error() {
        Some(28) => Some("ENOSPC"),
        Some(13) => Some("EACCES"),
        Some(1) => Some("EPERM"),
        Some(30) => Some("EROFS"),
        Some(2) => Some("ENOENT"),
        Some(20) => Some("ENOTDIR"),
        Some(116) => Some("ESTALE"),
        _ => None,
    }
}

pub fn io_error(err: std::io::Error) -> ApiError {
    ApiError::new(err.to_string(), 500, io_code(&err))
}

pub fn make_task(fields: Map<String, Value>) -> Value {
    let now = now_iso();
    let mut task = Map::new();
    task.insert("id".into(), json!(random_uuid()));
    for (k, v) in fields {
        task.insert(k, v);
    }
    task.insert("status".into(), json!("queued"));
    task.insert("progress".into(), json!(0));
    task.insert("createdAt".into(), json!(now));
    task.insert("updatedAt".into(), json!(now));
    Value::Object(task)
}

#[derive(Debug)]
pub struct Storage {
    pub data_root: PathBuf,
    pub root: PathBuf,
    pub state_file: PathBuf,
    pub tasks: Vec<Value>,
    root_identity: DirIdentity,
    data_identity: DirIdentity,
    root_real: PathBuf,
    data_real: PathBuf,
    pub fail_save_for_test: bool,
}

fn ensure_root(path: &Path) -> Result<(PathBuf, DirIdentity, PathBuf), ApiError> {
    let target = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    fs::create_dir_all(&target).map_err(io_error)?;
    let meta = fs::symlink_metadata(&target).map_err(io_error)?;
    if meta.file_type().is_symlink() {
        return Err(ApiError::fail("挂载目录不可是符号链接"));
    }
    if !meta.is_dir() {
        return Err(ApiError::fail("挂载目录必须是目录"));
    }
    let real = fs::canonicalize(&target).map_err(io_error)?;
    let stat = fs::metadata(&real).map_err(io_error)?;
    Ok((real.clone(), dir_identity(&stat), real))
}

impl Storage {
    pub fn new(
        data_root: impl AsRef<Path>,
        download_root: impl AsRef<Path>,
    ) -> Result<Self, ApiError> {
        let (data_real, data_identity, _) = ensure_root(data_root.as_ref())?;
        let (root_real, root_identity, _) = ensure_root(download_root.as_ref())?;
        let state_file = data_real.join("tasks.json");
        let mut area = Value::Null;
        let tasks = if state_file.exists() {
            let sym = fs::symlink_metadata(&state_file).map_err(io_error)?;
            if !sym.is_file() || sym.file_type().is_symlink() || sym.len() > 32 * 1024 * 1024 {
                return Err(ApiError::fail("任务记录文件无效"));
            }
            let text = fs::read_to_string(&state_file)
                .map_err(|_| ApiError::fail("任务记录损坏，已停止启动以保护记录"))?;
            let parsed: Value = serde_json::from_str(&text)
                .map_err(|_| ApiError::fail("任务记录损坏，已停止启动以保护记录"))?;
            if parsed.get("version").and_then(Value::as_i64) != Some(1) {
                return Err(ApiError::fail("任务记录损坏，已停止启动以保护记录"));
            }
            let Some(list) = parsed.get("tasks").and_then(Value::as_array) else {
                return Err(ApiError::fail("任务记录损坏，已停止启动以保护记录"));
            };
            if list.len() > 10_000 {
                return Err(ApiError::fail("任务记录损坏，已停止启动以保护记录"));
            }
            let mut seen = HashSet::new();
            let mut out = Vec::new();
            for raw in list {
                validate_task_record(raw).map_err(|_| ApiError::fail("任务记录损坏"))?;
                let id = raw
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !seen.insert(id) {
                    return Err(ApiError::fail("任务记录损坏"));
                }
                let mut task = raw.clone();
                if task.get("status").and_then(Value::as_str) == Some("running") {
                    task["status"] = json!("interrupted");
                    task["error"] = json!("服务已重启，请手动重试");
                }
                out.push(task);
            }
            let _ = &mut area;
            out
        } else {
            Vec::new()
        };
        let mut storage = Self {
            data_root: data_real.clone(),
            root: root_real.clone(),
            state_file,
            tasks,
            root_identity,
            data_identity,
            root_real,
            data_real,
            fail_save_for_test: false,
        };
        storage.cleanup_temporary()?;
        storage.reconcile_completed()?;
        storage.save()?;
        Ok(storage)
    }

    pub fn check_root(&self) -> Result<(), ApiError> {
        let fail = || mount_changed("下载挂载已变化，请恢复原挂载后重启服务");
        let meta = fs::symlink_metadata(&self.root).map_err(|_| fail())?;
        if !meta.is_dir()
            || meta.file_type().is_symlink()
            || dir_identity(&meta) != self.root_identity
        {
            return Err(fail());
        }
        let real = fs::canonicalize(&self.root).map_err(|_| fail())?;
        if real != self.root_real {
            return Err(fail());
        }
        Ok(())
    }

    pub fn cleanup_temporary(&self) -> Result<(), ApiError> {
        self.check_root()?;
        let entries = fs::read_dir(&self.root)
            .map_err(|_| mount_changed("下载挂载已变化，请恢复原挂载后重启服务"))?;
        let re_dir = Regex::new(r"_\d{1,30}$").unwrap();
        let re_tmp = Regex::new(r"^\.download-[A-Za-z0-9]{6}$").unwrap();
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if !ft.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if !re_dir.is_match(&name) {
                continue;
            }
            let Ok(children) = fs::read_dir(entry.path()) else {
                continue;
            };
            for child in children.flatten() {
                let cname = child.file_name().to_string_lossy().to_string();
                if !re_tmp.is_match(&cname) {
                    continue;
                }
                let path = child.path();
                if let Ok(meta) = fs::symlink_metadata(&path) {
                    if meta.is_dir() && !meta.file_type().is_symlink() {
                        let _ = fs::remove_dir_all(&path);
                    }
                }
            }
        }
        Ok(())
    }

    pub fn directory(&self, task: &Value) -> Result<PathBuf, ApiError> {
        self.check_root()?;
        let series_id = numeric_id(task.get("seriesId").unwrap_or(&Value::Null))?;
        let title = task
            .get("seriesTitle")
            .and_then(Value::as_str)
            .unwrap_or("");
        let dir = self
            .root
            .join(format!("{}_{}", safe_title(title), series_id));
        if !dir.exists() {
            fs::create_dir(&dir).map_err(io_error)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o750));
            }
        }
        let meta = fs::symlink_metadata(&dir).map_err(io_error)?;
        if !meta.is_dir()
            || meta.file_type().is_symlink()
            || fs::canonicalize(&dir).map(|p| p != dir).unwrap_or(true)
        {
            return Err(ApiError::new("剧集目录不可是符号链接", 409, None));
        }
        Ok(dir)
    }

    pub fn artifact_path(&self, task: &Value) -> Result<PathBuf, ApiError> {
        let name = artifact_filename(task)?;
        Ok(self.directory(task)?.join(name))
    }

    pub fn output(&self, task: &Value) -> Result<PathBuf, ApiError> {
        let file = self.artifact_path(task)?;
        if file.exists() {
            let meta = fs::symlink_metadata(&file).map_err(io_error)?;
            if !meta.is_file() || meta.file_type().is_symlink() {
                return Err(ApiError::new(
                    "目标文件不是普通文件",
                    409,
                    Some("ARTIFACT_INVALID"),
                ));
            }
        }
        Ok(file)
    }

    fn fingerprint(meta: &fs::Metadata) -> String {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let mtime_ms = meta.mtime() as f64 * 1000.0 + meta.mtime_nsec() as f64 / 1_000_000.0;
            let ctime_ms = meta.ctime() as f64 * 1000.0 + meta.ctime_nsec() as f64 / 1_000_000.0;
            format!(
                "{}:{}:{}:{}:{}",
                meta.dev(),
                meta.ino(),
                meta.size(),
                mtime_ms,
                ctime_ms
            )
        }
        #[cfg(not(unix))]
        {
            format!("0:0:{}", meta.len())
        }
    }

    pub fn artifact(&self, task: &Value) -> Result<(PathBuf, fs::Metadata, String), ApiError> {
        self.check_root()?;
        let file = self.output(task)?;
        let meta = match fs::symlink_metadata(&file) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(invalid_artifact())
            }
            Err(err) => return Err(io_error(err)),
        };
        if !meta.is_file() || meta.file_type().is_symlink() || meta.len() < 1 {
            return Err(invalid_artifact());
        }
        let fp = Self::fingerprint(&meta);
        if let Some(previous) = task.get("artifact").and_then(Value::as_str) {
            if previous != fp {
                return Err(invalid_artifact());
            }
        }
        Ok((file, meta, fp))
    }

    pub fn complete(&mut self, task_index: usize) -> Result<(), ApiError> {
        let task = self.tasks[task_index].clone();
        let (_, _, fp) = self.artifact(&task)?;
        let changes = json!({"status":"completed","progress":100,"artifact":fp});
        self.update(task_index, &changes)
    }

    pub fn quarantine_artifact(&self, task: &Value) -> Result<Option<PathBuf>, ApiError> {
        let file = self.artifact_path(task)?;
        if !file.exists() {
            return Ok(None);
        }
        let id = task.get("id").and_then(Value::as_str).unwrap_or("");
        let target = file.parent().unwrap_or(Path::new(".")).join(format!(
            ".invalid-{}-{}-{}.mp4",
            id,
            now_ms(),
            random_uuid()
        ));
        fs::rename(&file, &target).map_err(io_error)?;
        Ok(Some(target))
    }

    pub fn reconcile_completed(&mut self) -> Result<HashMap<String, PathBuf>, ApiError> {
        let mut failed_indices = Vec::new();
        let mut files = HashMap::new();
        let mut changes: Vec<(usize, Value, Value)> = Vec::new();
        for index in 0..self.tasks.len() {
            if self.tasks[index].get("status").and_then(Value::as_str) != Some("completed") {
                continue;
            }
            let task = self.tasks[index].clone();
            match self.artifact(&task) {
                Ok((file, _, fp)) => {
                    let id = task
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    files.insert(id, file);
                    if task.get("artifact").is_none() || task.get("artifact") == Some(&Value::Null)
                    {
                        let mut new_task = task.clone();
                        new_task["artifact"] = json!(fp);
                        changes.push((index, task, new_task));
                    }
                }
                Err(err) if err.code.as_deref() == Some("MOUNT_CHANGED") => return Err(err),
                Err(err) if err.code.as_deref() == Some("ARTIFACT_INVALID") => {
                    let _ = self.quarantine_artifact(&task);
                    let mut new_task = task.clone();
                    new_task["status"] = json!("interrupted");
                    new_task["progress"] = json!(0);
                    new_task["error"] = json!("已完成视频不可用，请重新下载");
                    if let Some(obj) = new_task.as_object_mut() {
                        obj.remove("artifact");
                    }
                    changes.push((index, task, new_task));
                    failed_indices.push(index);
                }
                Err(err) => return Err(err),
            }
        }
        if changes.is_empty() {
            return Ok(files);
        }
        let snapshot = self.tasks.clone();
        for (index, _, new_task) in &changes {
            self.tasks[*index] = new_task.clone();
        }
        if let Err(err) = self.save() {
            self.tasks = snapshot;
            return Err(err);
        }
        let _ = failed_indices;
        Ok(files)
    }

    pub fn interrupt_queued(&mut self, message: &str) -> Result<usize, ApiError> {
        let now = now_iso();
        let snapshot = self.tasks.clone();
        let count = interrupt_queued(&mut self.tasks, message, &now);
        if count == 0 {
            return Ok(0);
        }
        if let Err(err) = self.save() {
            self.tasks = snapshot;
            return Err(err);
        }
        Ok(count)
    }

    pub fn public_task(
        &self,
        task: &Value,
        verified_file: Option<&Path>,
    ) -> Result<Value, ApiError> {
        build_public_task(task, &self.root, verified_file)
    }

    pub fn save(&self) -> Result<(), ApiError> {
        if self.fail_save_for_test {
            return Err(ApiError::new("write failed", 500, None));
        }
        let fail = || mount_changed("任务目录挂载已变化，请恢复原挂载后重启服务");
        let meta = fs::symlink_metadata(&self.data_root).map_err(|_| fail())?;
        if !meta.is_dir()
            || meta.file_type().is_symlink()
            || dir_identity(&meta) != self.data_identity
        {
            return Err(fail());
        }
        let real = fs::canonicalize(&self.data_root).map_err(|_| fail())?;
        if real != self.data_real {
            return Err(fail());
        }
        let temporary = self.data_root.join(format!(
            "{}.{}.tmp",
            self.state_file
                .file_name()
                .unwrap_or_default()
                .to_string_lossy(),
            random_uuid()
        ));
        let body = serde_json::to_vec(&json!({"version": 1, "tasks": self.tasks})).unwrap();
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let result = (|| -> Result<(), ApiError> {
            let mut file = options.open(&temporary).map_err(io_error)?;
            file.write_all(&body).map_err(io_error)?;
            file.sync_all().map_err(io_error)?;
            drop(file);
            fs::rename(&temporary, &self.state_file).map_err(io_error)?;
            if let Ok(dir) = File::open(&self.data_root) {
                let _ = dir.sync_all();
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    pub fn add(&mut self, tasks: Vec<Value>) -> Result<(), ApiError> {
        if self.tasks.len() + tasks.len() > 10_000 {
            return Err(ApiError::new("任务已达上限，请备份后维护任务库", 409, None));
        }
        let len = tasks.len();
        self.tasks.extend(tasks);
        if let Err(err) = self.save() {
            self.tasks.truncate(self.tasks.len() - len);
            return Err(err);
        }
        Ok(())
    }

    pub fn update(&mut self, index: usize, changes: &Value) -> Result<(), ApiError> {
        let old = self.tasks[index].clone();
        let Some(obj) = self.tasks[index].as_object_mut() else {
            return Err(ApiError::fail("任务记录损坏"));
        };
        if let Some(changes_obj) = changes.as_object() {
            for (k, v) in changes_obj {
                obj.insert(k.clone(), v.clone());
            }
        }
        obj.insert("updatedAt".into(), json!(now_iso()));
        if let Err(err) = self.save() {
            self.tasks[index] = old;
            return Err(err);
        }
        Ok(())
    }

    pub fn find_index(&self, id: &str) -> Option<usize> {
        self.tasks
            .iter()
            .position(|task| task.get("id").and_then(Value::as_str) == Some(id))
    }

    pub fn get_clone(&self, id: &str) -> Result<(usize, Value), ApiError> {
        let index = self
            .find_index(id)
            .ok_or_else(|| ApiError::new("任务不存在", 404, None))?;
        Ok((index, self.tasks[index].clone()))
    }
}

pub fn assert_task_fields(value: &Value, allowed: &[&str]) -> Result<(), ApiError> {
    assert_fields(value, allowed)
}

pub fn default_quality() -> &'static str {
    "auto"
}

#[allow(dead_code)]
pub fn status_is_valid(status: &str) -> bool {
    STATUSES.contains(&status)
}

#[allow(dead_code)]
pub fn state_file_name() -> &'static str {
    "tasks.json"
}

#[allow(dead_code)]
pub fn safe_error_for(err: &ApiError) -> String {
    safe_error(&err.message, err.code.as_deref())
}
