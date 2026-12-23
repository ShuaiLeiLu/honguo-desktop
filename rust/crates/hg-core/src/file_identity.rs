//! File identity receipts compatible with `src/native/file-identity.js`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const SAMPLE_BYTES: u64 = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileIdentity {
    pub dev: String,
    pub ino: String,
    pub size: String,
    #[serde(rename = "mtimeNs")]
    pub mtime_ns: String,
    #[serde(rename = "ctimeNs")]
    pub ctime_ns: String,
    #[serde(rename = "birthtimeNs")]
    pub birthtime_ns: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
}

fn system_time_ns(time: std::io::Result<std::time::SystemTime>) -> String {
    time.ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().to_string())
        .unwrap_or_else(|| "0".to_string())
}

#[cfg(unix)]
fn unix_metadata_fields(metadata: &fs::Metadata) -> (String, String, String, String, String) {
    use std::os::unix::fs::MetadataExt;
    let mtime = metadata.mtime() as i128 * 1_000_000_000 + metadata.mtime_nsec() as i128;
    let ctime = metadata.ctime() as i128 * 1_000_000_000 + metadata.ctime_nsec() as i128;
    (
        metadata.dev().to_string(),
        metadata.ino().to_string(),
        mtime.to_string(),
        ctime.to_string(),
        system_time_ns(metadata.created()),
    )
}

#[cfg(windows)]
mod windows_stat {
    use std::ffi::c_void;
    use std::fs::{self, File};
    use std::io;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    struct ByHandleFileInformation {
        file_attributes: u32,
        creation_time: FileTime,
        last_access_time: FileTime,
        last_write_time: FileTime,
        volume_serial_number: u32,
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
    }

    // FILE_BASIC_INFO from GetFileInformationByHandleEx (FileBasicInfo = 0).
    #[repr(C)]
    struct FileBasicInfo {
        creation_time: i64,
        last_access_time: i64,
        last_write_time: i64,
        change_time: i64,
        file_attributes: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(
            file: *mut c_void,
            information: *mut ByHandleFileInformation,
        ) -> i32;
        fn GetFileInformationByHandleEx(
            file: *mut c_void,
            class: i32,
            buffer: *mut c_void,
            size: u32,
        ) -> i32;
        fn CreateFileW(
            file_name: *const u16,
            desired_access: u32,
            share_mode: u32,
            security_attributes: *const c_void,
            creation_disposition: u32,
            flags_and_attributes: u32,
            template_file: *mut c_void,
        ) -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    #[derive(Debug, Clone)]
    pub struct WindowsStats {
        pub dev: String,
        pub ino: String,
        pub mtime_ns: String,
        pub ctime_ns: String,
        pub birthtime_ns: String,
    }

    fn filetime100ns_to_unix_ns(value: i64) -> String {
        const EPOCH_DIFFERENCE_100NS: i128 = 116_444_736_000_000_000;
        if value <= 0 {
            return "0".to_string();
        }
        ((value as i128 - EPOCH_DIFFERENCE_100NS) * 100).to_string()
    }

    fn filetime_parts_to_i64(part: &FileTime) -> i64 {
        (((part.high as u64) << 32) | part.low as u64) as i64
    }

    pub fn stats_for_handle(file: &File) -> io::Result<WindowsStats> {
        let raw_handle = file.as_raw_handle() as *mut c_void;
        stats_for_raw_handle(raw_handle)
    }

    fn stats_for_raw_handle(raw_handle: *mut c_void) -> io::Result<WindowsStats> {
        let mut information = ByHandleFileInformation {
            file_attributes: 0,
            creation_time: FileTime { low: 0, high: 0 },
            last_access_time: FileTime { low: 0, high: 0 },
            last_write_time: FileTime { low: 0, high: 0 },
            volume_serial_number: 0,
            file_size_high: 0,
            file_size_low: 0,
            number_of_links: 0,
            file_index_high: 0,
            file_index_low: 0,
        };
        let ok = unsafe { GetFileInformationByHandle(raw_handle, &mut information) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut basic = FileBasicInfo {
            creation_time: 0,
            last_access_time: 0,
            last_write_time: 0,
            change_time: 0,
            file_attributes: 0,
        };
        let basic_ok = unsafe {
            GetFileInformationByHandleEx(
                raw_handle,
                0,
                &mut basic as *mut FileBasicInfo as *mut c_void,
                size_of::<FileBasicInfo>() as u32,
            )
        };
        let creation = if basic_ok != 0 {
            basic.creation_time
        } else {
            filetime_parts_to_i64(&information.creation_time)
        };
        let written = if basic_ok != 0 {
            basic.last_write_time
        } else {
            filetime_parts_to_i64(&information.last_write_time)
        };
        let changed = if basic_ok != 0 {
            basic.change_time
        } else {
            creation
        };
        let file_index =
            ((information.file_index_high as u64) << 32) | information.file_index_low as u64;
        Ok(WindowsStats {
            dev: information.volume_serial_number.to_string(),
            ino: file_index.to_string(),
            mtime_ns: filetime100ns_to_unix_ns(written),
            ctime_ns: filetime100ns_to_unix_ns(changed),
            birthtime_ns: filetime100ns_to_unix_ns(creation),
        })
    }

    pub fn stats_for_path(path: &Path) -> io::Result<WindowsStats> {
        const GENERIC_READ: u32 = 0x8000_0000;
        const FILE_SHARE_ALL: u32 = 0x0000_0007;
        const OPEN_EXISTING: u32 = 3;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_ALL,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        let invalid = (-1isize) as *mut c_void;
        if handle.is_null() || handle == invalid {
            return Err(io::Error::last_os_error());
        }
        let result = stats_for_raw_handle(handle);
        unsafe { CloseHandle(handle) };
        result
    }

    pub fn metadata_fields(
        path: &Path,
        _metadata: &fs::Metadata,
    ) -> Result<(String, String, String, String, String), String> {
        let stats = stats_for_path(path).map_err(|e| e.to_string())?;
        Ok((
            stats.dev,
            stats.ino,
            stats.mtime_ns,
            stats.ctime_ns,
            stats.birthtime_ns,
        ))
    }
}

#[cfg(windows)]
fn metadata_fields(
    path: &Path,
    metadata: &fs::Metadata,
) -> Result<(String, String, String, String, String), String> {
    windows_stat::metadata_fields(path, metadata)
}

#[cfg(not(any(unix, windows)))]
fn metadata_fields(
    _path: &Path,
    metadata: &fs::Metadata,
) -> Result<(String, String, String, String, String), String> {
    let len = metadata.len().to_string();
    let modified = metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().to_string())
        .unwrap_or_else(|| "0".to_string());
    let created = system_time_ns(metadata.created());
    Ok((
        len.clone(),
        len.clone(),
        modified.clone(),
        modified,
        created,
    ))
}

#[cfg(unix)]
fn metadata_fields(
    path: &Path,
    metadata: &fs::Metadata,
) -> Result<(String, String, String, String, String), String> {
    let _ = path;
    Ok(unix_metadata_fields(metadata))
}

/// Path-based identity fields used by download-temporary ownership receipts.
pub(crate) fn identity_parts_for_path(
    path: &Path,
    metadata: &fs::Metadata,
) -> std::io::Result<(String, String, String)> {
    #[cfg(unix)]
    {
        let _ = path;
        let fields = unix_metadata_fields(metadata);
        Ok((fields.0, fields.1, fields.4))
    }
    #[cfg(windows)]
    {
        let _ = metadata;
        let stats = windows_stat::stats_for_path(path)?;
        Ok((stats.dev, stats.ino, stats.birthtime_ns))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, metadata);
        Ok((
            metadata.len().to_string(),
            metadata.len().to_string(),
            system_time_ns(metadata.created()),
        ))
    }
}

/// Handle-based identity fields for live file reservations.
pub(crate) fn identity_parts_for_file(
    file: &File,
    metadata: &fs::Metadata,
) -> std::io::Result<(String, String, String)> {
    #[cfg(unix)]
    {
        let _ = file;
        let fields = unix_metadata_fields(metadata);
        Ok((fields.0, fields.1, fields.4))
    }
    #[cfg(windows)]
    {
        let _ = metadata;
        let stats = windows_stat::stats_for_handle(file)?;
        Ok((stats.dev, stats.ino, stats.birthtime_ns))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        Ok((
            metadata.len().to_string(),
            metadata.len().to_string(),
            system_time_ns(metadata.created()),
        ))
    }
}

pub fn content_hash(file: &Path, size: u64) -> Result<String, String> {
    if size == 0 || size > i64::MAX as u64 {
        return Ok(String::new());
    }
    let chunk = size.min(SAMPLE_BYTES);
    let starts: Vec<u64> = if size <= chunk {
        vec![0]
    } else {
        vec![0, (size - chunk) / 2, size - chunk]
    };
    let mut handle = File::open(file).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    hasher.update(size.to_string().as_bytes());
    for start in starts {
        let length = chunk.min(size - start) as usize;
        let mut buffer = vec![0u8; length];
        handle
            .seek(SeekFrom::Start(start))
            .map_err(|e| e.to_string())?;
        let read = handle.read(&mut buffer).map_err(|e| e.to_string())?;
        hasher.update(start.to_string().as_bytes());
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub fn read_file_identity(file: &Path, content: bool) -> Result<FileIdentity, String> {
    let metadata = fs::symlink_metadata(file).map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("下载视频不是普通文件".to_string());
    }
    let (dev, ino, mtime_ns, ctime_ns, birthtime_ns) = metadata_fields(file, &metadata)?;
    let size = metadata.len();
    let content_hash = if content {
        Some(content_hash(file, size)?)
    } else {
        None
    };
    Ok(FileIdentity {
        dev,
        ino,
        size: size.to_string(),
        mtime_ns: mtime_ns.to_string(),
        ctime_ns: ctime_ns.to_string(),
        birthtime_ns,
        content_hash,
    })
}

fn has_content_hash(identity: &FileIdentity) -> bool {
    identity
        .content_hash
        .as_deref()
        .map(|value| !value.is_empty())
        .unwrap_or(false)
}

pub fn same_file_object(a: Option<&FileIdentity>, b: Option<&FileIdentity>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
        (Some(a), Some(b)) => {
            if a.dev != b.dev || a.ino != b.ino || a.size != b.size {
                return false;
            }
            if !has_content_hash(a) || !has_content_hash(b) {
                return true;
            }
            a.content_hash == b.content_hash
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hg-core-identity-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir.join("video.mp4")
    }

    #[test]
    fn detects_same_inode_rewrites_by_content_hash() {
        let file = temp_file("rewrite");
        fs::write(&file, b"abcdefghij").unwrap();
        let first = read_file_identity(&file, true).unwrap();
        fs::write(&file, b"klmnopqrst").unwrap();
        let second = read_file_identity(&file, true).unwrap();
        assert_eq!(first.ino, second.ino);
        assert_eq!(first.size, second.size);
        assert_ne!(first.content_hash, second.content_hash);
        assert!(!same_file_object(Some(&first), Some(&second)));
        let _ = fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn rejects_symlinks_and_non_regular_files() {
        let file = temp_file("symlink");
        fs::write(&file, b"data").unwrap();
        #[cfg(unix)]
        {
            let link = file.with_file_name("link.mp4");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert_eq!(
                read_file_identity(&link, true).unwrap_err(),
                "下载视频不是普通文件"
            );
        }
        let _ = fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn detects_same_size_file_object_replacement() {
        let file = temp_file("replace");
        fs::write(&file, b"first-part-data").unwrap();
        let first = read_file_identity(&file, true).unwrap();
        let replacement = file.with_file_name("replacement.mp4");
        fs::write(&replacement, b"second-part-dat").unwrap();
        fs::rename(&replacement, &file).unwrap();
        let second = read_file_identity(&file, true).unwrap();
        assert_eq!(first.size, second.size);
        assert_ne!(first.ino, second.ino);
        assert!(!same_file_object(Some(&first), Some(&second)));
        let _ = fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn hashes_head_middle_tail_samples() {
        let file = temp_file("samples");
        let data: Vec<u8> = (0..(16 * 1024 * 4)).map(|i| (i % 251) as u8).collect();
        fs::write(&file, &data).unwrap();
        let first = read_file_identity(&file, true).unwrap();
        let mut changed = data.clone();
        let middle = changed.len() / 2;
        changed[middle] = changed[middle].wrapping_add(1);
        fs::write(&file, &changed).unwrap();
        let second = read_file_identity(&file, true).unwrap();
        assert_ne!(first.content_hash, second.content_hash);
        let _ = fs::remove_dir_all(file.parent().unwrap());
    }
}
