//! Atomic JSON persistence compatible with `src/native/atomic-json.js`.
//!
//! Writes go to a temporary file, are fsynced, then renamed over the target.
//! The target directory is fsynced best-effort after the rename.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtomicJsonError {
    pub code: String,
    pub message: String,
    pub bytes: Option<usize>,
    pub max_bytes: Option<usize>,
    pub io_kind: Option<io::ErrorKind>,
}

impl AtomicJsonError {
    pub fn too_large(bytes: usize, max_bytes: usize) -> Self {
        let mb = ((max_bytes as f64) / 1024.0 / 1024.0).round() as i64;
        Self {
            code: "STORE_TOO_LARGE".to_string(),
            message: format!("本地记录超过 {mb} MB 上限，请清理旧任务或剧库后重试"),
            bytes: Some(bytes),
            max_bytes: Some(max_bytes),
            io_kind: None,
        }
    }

    pub fn io(error: io::Error) -> Self {
        Self {
            code: error
                .raw_os_error()
                .map(|_| format!("OS_{}", error.raw_os_error().unwrap_or(0)))
                .unwrap_or_else(|| format!("{:?}", error.kind())),
            message: error.to_string(),
            bytes: None,
            max_bytes: None,
            io_kind: Some(error.kind()),
        }
    }
}

impl std::fmt::Display for AtomicJsonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AtomicJsonError {}

impl From<io::Error> for AtomicJsonError {
    fn from(error: io::Error) -> Self {
        Self::io(error)
    }
}

#[derive(Debug, Clone)]
pub struct AtomicWriteOptions {
    /// `Some(n)` -> pretty JSON (serde_json uses 2-space indentation for n=2);
    /// `None` -> compact JSON, equivalent to `JSON.stringify(value, null, 0)`.
    pub pretty: Option<usize>,
    pub temporary: Option<PathBuf>,
    pub mode: u32,
    pub max_bytes: usize,
}

impl Default for AtomicWriteOptions {
    fn default() -> Self {
        Self {
            pretty: Some(2),
            temporary: None,
            mode: 0o600,
            max_bytes: 0,
        }
    }
}

pub fn sync_directory(directory: &Path) {
    #[cfg(unix)]
    {
        if let Ok(handle) = File::open(directory) {
            let _ = handle.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = directory;
    }
}

fn open_new_temp(temporary: &Path, mode: u32) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(mode).custom_flags(libc_o_nofollow());
    match options.open(temporary) {
        Ok(file) => Ok(file),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(temporary)?;
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                return Err(error);
            }
            fs::remove_file(temporary)?;
            let mut retry = OpenOptions::new();
            retry.write(true).create_new(true);
            #[cfg(unix)]
            retry.mode(mode).custom_flags(libc_o_nofollow());
            retry.open(temporary)
        }
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn libc_o_nofollow() -> i32 {
    // O_NOFOLLOW is stable on Linux (0x20000) and macOS (0x0100); avoid adding libc.
    #[cfg(target_os = "linux")]
    {
        0o400000
    }
    #[cfg(target_os = "macos")]
    {
        0x0100
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        0
    }
}

pub fn serialize_json(value: &Value, pretty: Option<usize>) -> Result<String, AtomicJsonError> {
    match pretty {
        Some(_) => serde_json::to_string_pretty(value).map_err(|error| AtomicJsonError {
            code: "JSON_SERIALIZE".to_string(),
            message: error.to_string(),
            bytes: None,
            max_bytes: None,
            io_kind: None,
        }),
        None => serde_json::to_string(value).map_err(|error| AtomicJsonError {
            code: "JSON_SERIALIZE".to_string(),
            message: error.to_string(),
            bytes: None,
            max_bytes: None,
            io_kind: None,
        }),
    }
}

pub fn write_json_atomic(
    file: &Path,
    value: &Value,
    options: &AtomicWriteOptions,
) -> Result<String, AtomicJsonError> {
    let serialized = serialize_json(value, options.pretty)?;
    let bytes = serialized.len();
    if options.max_bytes > 0 && bytes > options.max_bytes {
        return Err(AtomicJsonError::too_large(bytes, options.max_bytes));
    }

    let directory = file.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(directory).map_err(AtomicJsonError::io)?;

    let temporary = options
        .temporary
        .clone()
        .unwrap_or_else(|| PathBuf::from(format!("{}.tmp", file.display())));

    let mut file_handle = open_new_temp(&temporary, options.mode).map_err(AtomicJsonError::io)?;
    let result: Result<(), AtomicJsonError> = (|| {
        file_handle
            .write_all(serialized.as_bytes())
            .map_err(AtomicJsonError::io)?;
        file_handle.sync_all().map_err(AtomicJsonError::io)?;
        Ok(())
    })();
    drop(file_handle);
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temporary, file) {
        let _ = fs::remove_file(&temporary);
        return Err(AtomicJsonError::io(error));
    }
    sync_directory(directory);
    Ok(serialized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hg-core-atomic-{}-{}-{}",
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
    fn writes_pretty_and_compact_json_atomically() {
        let dir = temp_dir("write");
        let file = dir.join("data.json");
        let value = json!({"b": 2, "a": [1, 2]});
        let pretty = write_json_atomic(&file, &value, &AtomicWriteOptions::default()).unwrap();
        assert!(pretty.contains('\n'));
        assert_eq!(
            serde_json::from_str::<Value>(&fs::read_to_string(&file).unwrap()).unwrap(),
            value
        );

        let compact = write_json_atomic(
            &file,
            &value,
            &AtomicWriteOptions {
                pretty: None,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(compact, "{\"a\":[1,2],\"b\":2}");
        assert!(!dir.join("data.json.tmp").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_documents_over_max_bytes_with_store_too_large() {
        let dir = temp_dir("limit");
        let file = dir.join("data.json");
        let error = write_json_atomic(
            &file,
            &json!({"a": "1234567890"}),
            &AtomicWriteOptions {
                max_bytes: 8,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(error.code, "STORE_TOO_LARGE");
        assert!(error.message.contains("MB 上限"));
        assert_eq!(error.bytes, Some(23));
        assert_eq!(error.max_bytes, Some(8));
        assert!(!file.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refuses_to_follow_symlink_temporary_file() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let dir = temp_dir("symlink");
            let file = dir.join("data.json");
            let victim = dir.join("victim");
            fs::write(&victim, "original").unwrap();
            let tmp = dir.join("data.json.tmp");
            symlink(&victim, &tmp).unwrap();
            let error =
                write_json_atomic(&file, &json!({"a": 1}), &Default::default()).unwrap_err();
            assert!(error.io_kind.is_some());
            assert_eq!(fs::read_to_string(&victim).unwrap(), "original");
            fs::remove_dir_all(dir).unwrap();
        }
    }
}
