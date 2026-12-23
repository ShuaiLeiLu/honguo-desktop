//! Download temporary-directory ownership and cleanup compatible with
//! `src/native/download-temporary.js`.

use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const OWNER_FILE: &str = ".hongguo-owner";
const TEMP_FILE_NAMES: [&str; 3] = ["input.enc.tmp", "decoded.mp4", "transcoded.mp4"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TempOwner {
    #[serde(rename = "taskId")]
    pub task_id: String,
    #[serde(rename = "seriesId")]
    pub series_id: String,
    pub vid: String,
    #[serde(rename = "vidIndex")]
    pub vid_index: i64,
    #[serde(rename = "savePath")]
    pub save_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FileStatIdentity {
    pub dev: String,
    pub ino: String,
    #[serde(rename = "birthtimeNs")]
    pub birthtime_ns: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TempRecord {
    pub version: u8,
    pub owner: TempOwner,
    pub directory: String,
    #[serde(rename = "markerToken", skip_serializing_if = "Option::is_none")]
    pub marker_token: Option<String>,
    pub identity: FileStatIdentity,
    pub files: BTreeMap<String, FileStatIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedFile {
    pub file: PathBuf,
    pub identity: FileStatIdentity,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectState {
    pub files: Vec<InspectedFile>,
    pub unverified_items: usize,
    pub unverified_bytes: Option<u64>,
    pub missing: bool,
    pub directory_verified: bool,
}

impl InspectState {
    fn unknown() -> Self {
        Self {
            files: Vec::new(),
            unverified_items: 1,
            unverified_bytes: None,
            missing: false,
            directory_verified: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupResult {
    pub files: Vec<InspectedFile>,
    pub unverified_items: usize,
    pub unverified_bytes: Option<u64>,
    pub missing: bool,
    pub directory_verified: bool,
    pub count: usize,
    pub freed: u64,
    pub failed: usize,
}

pub fn owner_marker(token: &str) -> String {
    format!("hongguo-download-v2:{token}\n")
}

pub fn random_token(len: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    (0..len)
        .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
        .collect()
}

pub fn uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn identity_for_path(path: &Path, metadata: &fs::Metadata) -> io::Result<FileStatIdentity> {
    let (dev, ino, birthtime_ns) = crate::file_identity::identity_parts_for_path(path, metadata)?;
    Ok(FileStatIdentity {
        dev,
        ino,
        birthtime_ns,
    })
}

fn identity_for_handle(file: &File, metadata: &fs::Metadata) -> io::Result<FileStatIdentity> {
    let (dev, ino, birthtime_ns) = crate::file_identity::identity_parts_for_file(file, metadata)?;
    Ok(FileStatIdentity {
        dev,
        ino,
        birthtime_ns,
    })
}

fn lstat_identity(path: &Path) -> io::Result<(fs::Metadata, FileStatIdentity)> {
    let metadata = fs::symlink_metadata(path)?;
    let identity = identity_for_path(path, &metadata)?;
    Ok((metadata, identity))
}

pub fn same_identity(a: &FileStatIdentity, b: &FileStatIdentity) -> bool {
    a.dev == b.dev && a.ino == b.ino && a.birthtime_ns == b.birthtime_ns
}

fn same_live_identity(current: &FileStatIdentity, expected: &FileStatIdentity) -> bool {
    same_identity(current, expected) && current.ino != "0"
}

fn is_negative_ino(ino: &str) -> bool {
    let trimmed = ino.strip_prefix('-').unwrap_or(ino);
    ino.starts_with('-') && !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit())
}

pub fn has_owner_marker(directory: &Path, token: &str) -> bool {
    let marker = directory.join(OWNER_FILE);
    let Ok(metadata) = fs::symlink_metadata(&marker) else {
        return false;
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return false;
    }
    let expected = owner_marker(token);
    if metadata.len() != expected.len() as u64 {
        return false;
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let Ok(mut handle) = options.open(&marker) else {
        return false;
    };
    let Ok(handle_meta) = handle.metadata() else {
        return false;
    };
    if !handle_meta.is_file() || handle_meta.len() != expected.len() as u64 {
        return false;
    }
    let mut content = String::new();
    handle.read_to_string(&mut content).is_ok() && content == expected
}

pub fn directory_is_owned(record: &TempRecord, current: Option<&fs::Metadata>) -> io::Result<bool> {
    let directory = Path::new(&record.directory);
    let owned_metadata = match current {
        Some(metadata) => metadata.clone(),
        None => fs::symlink_metadata(directory)?,
    };
    if !owned_metadata.is_dir() || owned_metadata.file_type().is_symlink() {
        return Ok(false);
    }
    let current_identity = identity_for_path(directory, &owned_metadata)?;
    if record.version == 1 {
        return Ok(same_identity(&current_identity, &record.identity));
    }
    let Some(token) = record.marker_token.as_deref() else {
        return Ok(false);
    };
    if token.len() < 32
        || token.len() > 128
        || !token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Ok(false);
    }
    if current_identity.dev != record.identity.dev {
        return Ok(false);
    }
    if !is_negative_ino(&record.identity.ino) && !same_identity(&current_identity, &record.identity)
    {
        return Ok(false);
    }
    Ok(has_owner_marker(directory, token))
}

fn js_string_or_empty(value: Option<&serde_json::Value>) -> String {
    match value {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(serde_json::Value::Bool(true)) => "true".to_string(),
        Some(serde_json::Value::Number(number)) if number.as_f64() != Some(0.0) => {
            number.to_string()
        }
        _ => String::new(),
    }
}

fn js_number(value: Option<&serde_json::Value>) -> Option<f64> {
    match value {
        Some(serde_json::Value::Number(number)) => number.as_f64(),
        Some(serde_json::Value::String(text)) if !text.trim().is_empty() => {
            text.trim().parse::<f64>().ok()
        }
        Some(serde_json::Value::Bool(true)) => Some(1.0),
        Some(serde_json::Value::Bool(false)) => Some(0.0),
        _ => None,
    }
}

pub fn download_temporary_owner(task: &serde_json::Value) -> TempOwner {
    let info = task.get("hongguoInfo").filter(|value| value.is_object());
    TempOwner {
        task_id: js_string_or_empty(task.get("id")),
        series_id: js_string_or_empty(info.and_then(|v| v.get("series_id"))),
        vid: js_string_or_empty(info.and_then(|v| v.get("vid"))),
        vid_index: js_number(info.and_then(|v| v.get("vid_index")))
            .filter(|value| value.is_finite())
            .unwrap_or(0.0)
            .trunc() as i64,
        save_path: task
            .get("savePath")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
    }
}

fn owner_matches(record: &TempOwner, owner: &TempOwner) -> bool {
    record == owner
}

fn dir_name_valid(directory: &Path) -> bool {
    directory
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| {
            let Some(suffix) = name.strip_prefix(".hongguo-download-") else {
                return false;
            };
            suffix.len() == 6 && suffix.chars().all(|c| c.is_ascii_alphanumeric())
        })
        .unwrap_or(false)
}

pub fn inspect_download_temporary(record: &TempRecord, owner: &TempOwner) -> InspectState {
    let directory = Path::new(&record.directory);
    let save_path = Path::new(&owner.save_path);
    let invalid = record.version != 1 && record.version != 2
        || owner.task_id.is_empty()
        || owner.series_id.is_empty()
        || owner.vid.is_empty()
        || !owner_matches(&record.owner, owner)
        || !save_path.is_absolute()
        || !directory.is_absolute()
        || directory.to_path_buf() != normalize_path(directory)
        || directory.parent() != save_path.parent()
        || !dir_name_valid(directory);
    if invalid {
        return InspectState::unknown();
    }
    let mut result = InspectState {
        files: Vec::new(),
        unverified_items: 0,
        unverified_bytes: Some(0),
        missing: false,
        directory_verified: true,
    };
    match directory_is_owned(record, None) {
        Ok(true) => {}
        Ok(false) => return InspectState::unknown(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            result.missing = true;
            return result;
        }
        Err(_) => return InspectState::unknown(),
    }
    let marker_owned = record.version == 2
        && record
            .marker_token
            .as_deref()
            .map(|token| has_owner_marker(directory, token))
            .unwrap_or(false);
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            result.missing = true;
            return result;
        }
        Err(_) => return InspectState::unknown(),
    };
    for entry in entries {
        let Ok(entry) = entry else {
            result.unverified_items += 1;
            result.unverified_bytes = None;
            continue;
        };
        let name = entry.file_name().to_string_lossy().to_string();
        if name == OWNER_FILE && marker_owned {
            continue;
        }
        let file = directory.join(&name);
        match lstat_identity(&file) {
            Ok((metadata, identity)) => {
                let expected = record.files.get(&name);
                if TEMP_FILE_NAMES.contains(&name.as_str())
                    && metadata.is_file()
                    && expected
                        .map(|value| same_identity(&identity, value))
                        .unwrap_or(false)
                {
                    result.files.push(InspectedFile {
                        file,
                        identity,
                        size: metadata.len(),
                    });
                } else {
                    result.unverified_items += 1;
                    result.unverified_bytes = if metadata.is_file() {
                        result.unverified_bytes.map(|total| total + metadata.len())
                    } else {
                        None
                    };
                }
            }
            Err(_) => {
                result.unverified_items += 1;
                result.unverified_bytes = None;
            }
        }
    }
    result
}

fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

pub fn is_owned_file(file: &Path, identity: &FileStatIdentity) -> io::Result<bool> {
    match lstat_identity(file) {
        Ok((metadata, current)) => Ok(metadata.is_file() && same_identity(&current, identity)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn remove_owned_file<F>(
    file: &Path,
    identity: &FileStatIdentity,
    can_remove: F,
) -> io::Result<bool>
where
    F: Fn() -> bool,
{
    match lstat_identity(file) {
        Ok((metadata, current)) => {
            if !metadata.is_file() || !same_identity(&current, identity) || !can_remove() {
                return Ok(false);
            }
            fs::remove_file(file)?;
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error),
    }
}

pub fn cleanup_download_temporary<F>(
    record: &TempRecord,
    owner: &TempOwner,
    can_remove: F,
) -> CleanupResult
where
    F: Fn() -> bool,
{
    let mut state = inspect_download_temporary(record, owner);
    let mut count = 0usize;
    let mut freed = 0u64;
    let mut failed = 0usize;
    let directory = Path::new(&record.directory);
    if !state.missing && state.directory_verified {
        for item in &state.files {
            match lstat_identity(directory) {
                Ok((metadata, _)) => {
                    if !can_remove()
                        || !directory_is_owned(record, Some(&metadata)).unwrap_or(false)
                    {
                        break;
                    }
                }
                Err(_) => break,
            }
            let result = remove_owned_file(&item.file, &item.identity, || {
                can_remove() && directory_is_owned(record, None).unwrap_or(false)
            });
            match result {
                Ok(true) => {
                    count += 1;
                    freed += item.size;
                }
                Ok(false) => {}
                Err(_) => failed += 1,
            }
        }
        let owned = lstat_identity(directory)
            .ok()
            .and_then(|(metadata, _)| directory_is_owned(record, Some(&metadata)).ok())
            .unwrap_or(false);
        if can_remove() && owned {
            if record.version == 1 {
                if let Err(error) = fs::remove_dir(directory) {
                    if !matches!(
                        error.kind(),
                        io::ErrorKind::NotFound
                            | io::ErrorKind::DirectoryNotEmpty
                            | io::ErrorKind::AlreadyExists
                    ) {
                        failed += 1;
                    }
                }
            } else if let Ok(entries) = fs::read_dir(directory) {
                let names: Vec<String> = entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().to_string())
                    .collect();
                if names.len() == 1 && names[0] == OWNER_FILE {
                    let before = lstat_identity(directory).map(|(_, id)| id).ok();
                    let marker = directory.join(OWNER_FILE);
                    match fs::remove_file(&marker) {
                        Ok(()) => {
                            let removed = if can_remove() {
                                fs::remove_dir(directory).is_ok()
                            } else {
                                false
                            };
                            if !removed {
                                if let Some(before) = before {
                                    if let Ok((metadata, after)) = lstat_identity(directory) {
                                        if metadata.is_dir()
                                            && before.dev == after.dev
                                            && before.ino == after.ino
                                            && before.birthtime_ns == after.birthtime_ns
                                        {
                                            if let Some(token) = record.marker_token.as_deref() {
                                                let _ = write_owner_marker(&marker, token);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(_) => failed += 1,
                    }
                }
            }
        }
        state = inspect_download_temporary(record, owner);
    }
    CleanupResult {
        files: state.files,
        unverified_items: state.unverified_items,
        unverified_bytes: state.unverified_bytes,
        missing: state.missing,
        directory_verified: state.directory_verified,
        count,
        freed,
        failed,
    }
}

fn write_owner_marker(path: &Path, token: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(owner_marker(token).as_bytes())?;
    file.flush()
}

#[derive(Debug)]
pub struct OwnedReservation {
    file: PathBuf,
    handle: Option<File>,
    expected: Option<FileStatIdentity>,
}

const CHANGED_ERROR: &str = "下载临时文件已变化，已有文件已保留，请重试";

fn inspect_reservation(file: &Path, handle: &mut File) -> io::Result<FileStatIdentity> {
    let mut stat = handle.metadata()?;
    if stat.len() == 0 {
        handle.seek(SeekFrom::Start(0))?;
        handle.write_all(&[0u8])?;
        handle.flush()?;
        stat = handle.metadata()?;
    }
    let live = identity_for_handle(handle, &stat)?;
    let (current_meta, current) = lstat_identity(file)?;
    if !current_meta.is_file() || !same_live_identity(&current, &live) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not same file"));
    }
    Ok(live)
}

impl OwnedReservation {
    pub fn open<F>(file: &Path, mut on_change: F) -> Result<Self, io::Error>
    where
        F: FnMut(&FileStatIdentity),
    {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let handle = options.open(file)?;
        let mut reservation = Self {
            file: file.to_path_buf(),
            handle: Some(handle),
            expected: None,
        };
        match reservation.check() {
            Ok(identity) => {
                on_change(&identity);
                Ok(reservation)
            }
            Err(error) => {
                reservation.close();
                Err(error)
            }
        }
    }

    pub fn check(&mut self) -> io::Result<FileStatIdentity> {
        let file = self.file.clone();
        let Some(handle) = self.handle.as_mut() else {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, CHANGED_ERROR));
        };
        match inspect_reservation(&file, handle) {
            Ok(identity) => {
                self.expected = Some(identity.clone());
                Ok(identity)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Err(io::Error::new(io::ErrorKind::AlreadyExists, CHANGED_ERROR))
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                Err(io::Error::new(io::ErrorKind::AlreadyExists, CHANGED_ERROR))
            }
            Err(error) => Err(error),
        }
    }

    pub fn remove(&mut self) -> io::Result<bool> {
        let file = self.file.clone();
        enum Inspected {
            Matched,
            Gone,
            Changed,
        }
        let inspected = {
            let Some(handle) = self.handle.as_mut() else {
                return Ok(false);
            };
            match inspect_reservation(&file, handle) {
                Ok(_) => Inspected::Matched,
                Err(error) if error.kind() == io::ErrorKind::NotFound => Inspected::Gone,
                Err(error) if error.kind() == io::ErrorKind::InvalidData => Inspected::Changed,
                Err(error) => return Err(error),
            }
        };
        match inspected {
            Inspected::Gone => return Ok(true),
            Inspected::Changed => return Ok(false),
            Inspected::Matched => {}
        }
        match fs::remove_file(&file) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
            Err(error) => Err(error),
        }
    }

    pub fn close(&mut self) {
        self.handle.take();
    }
}

pub struct DownloadTemporary {
    pub input: PathBuf,
    pub output: PathBuf,
    pub transcoded: PathBuf,
    pub record: TempRecord,
    reservations: BTreeMap<String, OwnedReservation>,
    on_change: Box<dyn FnMut(&TempRecord)>,
}

impl DownloadTemporary {
    pub fn reserve_output(&mut self) -> Result<FileStatIdentity, String> {
        self.reserve(&self.output.clone())
    }

    pub fn reserve_transcoded(&mut self) -> Result<FileStatIdentity, String> {
        self.reserve(&self.transcoded.clone())
    }

    fn reserve(&mut self, file: &Path) -> Result<FileStatIdentity, String> {
        let key = file
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let previous = self.reservations.remove(&key);
        if let Some(mut old) = previous {
            old.close();
        }
        let record_ref = std::rc::Rc::new(std::cell::RefCell::new(self.record.clone()));
        let record_for_change = record_ref.clone();
        let key_for_change = key.clone();
        let reservation = OwnedReservation::open(file, move |identity| {
            record_for_change
                .borrow_mut()
                .files
                .insert(key_for_change.clone(), identity.clone());
        })
        .map_err(|e| e.to_string())?;
        let identity = record_ref
            .borrow()
            .files
            .get(&key)
            .cloned()
            .unwrap_or_default();
        self.record.files.insert(key.clone(), identity.clone());
        self.reservations.insert(key, reservation);
        (self.on_change)(&self.record);
        Ok(identity)
    }

    fn remove_named(&mut self, name: &str, file: &Path) -> Result<(), String> {
        if self.record.files.contains_key(name) {
            if let Some(reservation) = self.reservations.get_mut(name) {
                if let Ok(identity) = reservation.check() {
                    if self.record.files.get(name) != Some(&identity) {
                        self.record.files.insert(name.to_string(), identity);
                        (self.on_change)(&self.record);
                    }
                }
            }
            let removed = match self.reservations.get_mut(name) {
                Some(reservation) => reservation.remove().map_err(|e| e.to_string())?,
                None => remove_owned_file(file, self.record.files.get(name).unwrap(), || true)
                    .map_err(|e| e.to_string())?,
            };
            if !removed {
                return Err(CHANGED_ERROR.to_string());
            }
            if let Some(mut reservation) = self.reservations.remove(name) {
                reservation.close();
            }
            self.record.files.remove(name);
            (self.on_change)(&self.record);
        }
        Ok(())
    }

    pub fn remove_output(&mut self) -> Result<(), String> {
        self.remove_named("decoded.mp4", &self.output.clone())
    }

    pub fn remove_transcoded(&mut self) -> Result<(), String> {
        self.remove_named("transcoded.mp4", &self.transcoded.clone())
    }

    pub fn close(&mut self) {
        for reservation in self.reservations.values_mut() {
            reservation.close();
        }
        self.reservations.clear();
    }

    pub fn cleanup<F>(&mut self, can_remove: F) -> CleanupResult
    where
        F: Fn() -> bool,
    {
        // Mirror the original: active reservations remove their own files while
        // the directory is still verified, then the receipt cleanup runs on
        // whatever remains on disk.
        let state = inspect_download_temporary(&self.record, &self.record.owner);
        if !state.missing && state.directory_verified {
            let keys: Vec<String> = self.reservations.keys().cloned().collect();
            for key in keys {
                if directory_is_owned(&self.record, None).unwrap_or(false) {
                    if let Some(reservation) = self.reservations.get_mut(&key) {
                        let _ = reservation.remove();
                    }
                }
                if let Some(mut reservation) = self.reservations.remove(&key) {
                    reservation.close();
                }
            }
        }
        let result = cleanup_download_temporary(&self.record, &self.record.owner, can_remove);
        self.reservations.clear();
        result
    }

    fn check_named(&mut self, name: &str, file: &Path) -> Result<FileStatIdentity, String> {
        if let Some(reservation) = self.reservations.get_mut(name) {
            let identity = reservation.check().map_err(|e| e.to_string())?;
            if self.record.files.get(name) != Some(&identity) {
                self.record.files.insert(name.to_string(), identity.clone());
                (self.on_change)(&self.record);
            }
            return Ok(identity);
        }
        let Some(expected) = self.record.files.get(name) else {
            return Err(CHANGED_ERROR.to_string());
        };
        match is_owned_file(file, expected) {
            Ok(true) => Ok(expected.clone()),
            Ok(false) => Err(CHANGED_ERROR.to_string()),
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn check_input(&mut self) -> Result<FileStatIdentity, String> {
        self.check_named("input.enc.tmp", &self.input.clone())
    }

    pub fn check_output(&mut self) -> Result<FileStatIdentity, String> {
        self.check_named("decoded.mp4", &self.output.clone())
    }

    pub fn check_transcoded(&mut self) -> Result<FileStatIdentity, String> {
        self.check_named("transcoded.mp4", &self.transcoded.clone())
    }
}

pub fn create_download_temporary<F>(
    directory: &Path,
    owner: TempOwner,
    mut on_change: F,
) -> Result<DownloadTemporary, String>
where
    F: FnMut(&TempRecord) + 'static,
{
    let mut root: Option<PathBuf> = None;
    for _ in 0..32 {
        let candidate = directory.join(format!(".hongguo-download-{}", random_token(6)));
        match fs::create_dir(&candidate) {
            Ok(()) => {
                root = Some(candidate);
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    let root = root.ok_or_else(|| "无法创建下载临时目录".to_string())?;
    let marker_token = uuid_v4();
    write_owner_marker(&root.join(OWNER_FILE), &marker_token).map_err(|e| e.to_string())?;
    let identity = lstat_identity(&root)
        .map(|(_, id)| id)
        .map_err(|e| e.to_string())?;
    let record = TempRecord {
        version: 2,
        owner,
        directory: root.display().to_string(),
        marker_token: Some(marker_token),
        identity,
        files: BTreeMap::new(),
    };
    let input = root.join("input.enc.tmp");
    let output = root.join("decoded.mp4");
    let transcoded = root.join("transcoded.mp4");
    let mut temporary = DownloadTemporary {
        input,
        output,
        transcoded,
        record,
        reservations: BTreeMap::new(),
        on_change: Box::new(move |record| on_change(record)),
    };
    let snapshot = temporary.record.clone();
    (temporary.on_change)(&snapshot);
    let input_path = temporary.input.clone();
    if let Err(error) = temporary.reserve(&input_path) {
        let mut temp = temporary;
        let _ = temp.cleanup(|| true);
        return Err(error);
    }
    Ok(temporary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hg-core-dltemp-{}-{}-{}",
            name,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn creates_owned_temp_directory_and_cleans_it_up() {
        let dir = temp_dir("cleanup");
        let owner = TempOwner {
            task_id: "t1".to_string(),
            series_id: "s1".to_string(),
            vid: "v1".to_string(),
            vid_index: 1,
            save_path: dir.join("episode.mp4").display().to_string(),
        };
        let seen = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let seen_clone = seen.clone();
        let mut temp = create_download_temporary(&dir, owner.clone(), move |_record| {
            seen_clone.set(seen_clone.get() + 1);
        })
        .unwrap();
        assert!(Path::new(&temp.record.directory).is_dir());
        assert!(temp.input.exists());
        assert!(temp.record.marker_token.as_deref().unwrap().len() >= 32);
        assert!(seen.get() >= 1);
        assert!(temp.check_input().is_ok());
        let inspected = inspect_download_temporary(&temp.record, &owner);
        assert!(inspected.directory_verified);
        assert_eq!(inspected.files.len(), 1);
        let result = temp.cleanup(|| true);
        // Like the original, an active reservation removes its own file before
        // the receipt cleanup runs, so the receipt cleanup reports 0 files.
        assert_eq!(result.count, 0);
        assert_eq!(result.freed, 0);
        assert!(result.missing);
        assert!(!Path::new(&temp.record.directory).exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn refuses_to_clean_tampered_or_symlinked_files() {
        let dir = temp_dir("tamper");
        let owner = TempOwner {
            task_id: "t1".to_string(),
            series_id: "s1".to_string(),
            vid: "v1".to_string(),
            vid_index: 1,
            save_path: dir.join("episode.mp4").display().to_string(),
        };
        let mut temp = create_download_temporary(&dir, owner.clone(), |_| {}).unwrap();
        fs::write(&temp.input, b"replaced by another owner").unwrap();
        // Same path but different content is covered by the reservation identity check;
        // simulate a completely different file object by replacing it.
        fs::remove_file(&temp.input).unwrap();
        fs::write(&temp.input, b"new inode").unwrap();
        assert!(temp.check_input().is_err());
        let result = temp.cleanup(|| true);
        assert_eq!(result.count, 0);
        assert!(result.unverified_items >= 1);
        assert!(Path::new(&temp.record.directory).join(OWNER_FILE).exists());
        let _ = fs::remove_dir_all(&temp.record.directory);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn check_updates_record_identity_after_file_content_changes() {
        let dir = temp_dir("follow");
        let owner = TempOwner {
            task_id: "t1".to_string(),
            series_id: "s1".to_string(),
            vid: "v1".to_string(),
            vid_index: 1,
            save_path: dir.join("episode.mp4").display().to_string(),
        };
        let mut temp = create_download_temporary(&dir, owner.clone(), |_| {}).unwrap();
        let initial = temp.check_input().unwrap();
        fs::write(&temp.input, b"content after reservation").unwrap();
        let checked = temp.check_input().unwrap();
        assert_eq!(temp.record.files.get("input.enc.tmp"), Some(&checked));
        let _ = initial;
        assert_eq!(
            inspect_download_temporary(&temp.record, &owner).unverified_items,
            0
        );
        let result = temp.cleanup(|| true);
        assert!(result.missing);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn reservation_output_rejects_symlink_replacement_and_keeps_foreign_file() {
        let dir = temp_dir("symlink-output");
        let owner = TempOwner {
            task_id: "t1".to_string(),
            series_id: "s1".to_string(),
            vid: "v1".to_string(),
            vid_index: 1,
            save_path: dir.join("episode.mp4").display().to_string(),
        };
        let mut temp = create_download_temporary(&dir, owner.clone(), |_| {}).unwrap();
        temp.reserve_output().unwrap();
        let original = temp.output.with_file_name("decoded.original");
        fs::rename(&temp.output, &original).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&original, &temp.output).unwrap();
        assert!(temp.check_output().is_err());
        let result = temp.cleanup(|| true);
        assert_eq!(result.count, 0);
        assert!(original.exists());
        let _ = fs::remove_dir_all(&temp.record.directory);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn unknown_file_retains_marker_for_retry_and_marker_restores_after_cancellation() {
        let dir = temp_dir("retry");
        let owner = TempOwner {
            task_id: "t1".to_string(),
            series_id: "s1".to_string(),
            vid: "v1".to_string(),
            vid_index: 1,
            save_path: dir.join("episode.mp4").display().to_string(),
        };
        let mut temp = create_download_temporary(&dir, owner.clone(), |_| {}).unwrap();
        let marker = Path::new(&temp.record.directory).join(OWNER_FILE);
        let unknown = Path::new(&temp.record.directory).join("keep.txt");
        fs::write(&unknown, b"foreign").unwrap();
        let first = temp.cleanup(|| true);
        assert!(!first.missing);
        assert!(first.directory_verified);
        assert_eq!(first.unverified_items, 1);
        assert!(marker.exists());
        assert_eq!(fs::read(&unknown).unwrap(), b"foreign");
        fs::remove_file(&unknown).unwrap();
        let record = temp.record.clone();
        let second = cleanup_download_temporary(&record, &owner, || true);
        assert!(second.missing);
        let _ = fs::remove_dir_all(dir);

        // Cancellation right after marker removal must restore a recoverable marker.
        let dir2 = temp_dir("cancel");
        let owner2 = TempOwner {
            save_path: dir2.join("episode.mp4").display().to_string(),
            ..owner.clone()
        };
        let mut temp2 = create_download_temporary(&dir2, owner2.clone(), |_| {}).unwrap();
        let record2 = temp2.record.clone();
        let marker2 = Path::new(&record2.directory).join(OWNER_FILE);
        temp2.close();
        let calls = std::cell::Cell::new(0usize);
        let first = cleanup_download_temporary(&record2, &owner2, || {
            calls.set(calls.get() + 1);
            // Allow file removal and marker removal, then cancel before rmdir.
            calls.get() <= 3
        });
        assert!(first.directory_verified);
        assert!(marker2.exists());
        let second = cleanup_download_temporary(&record2, &owner2, || true);
        assert!(second.missing);
        let _ = fs::remove_dir_all(dir2);
    }

    #[test]
    fn replaced_directory_and_negative_directory_identity_follow_original_rules() {
        let dir = temp_dir("replace-dir");
        let owner = TempOwner {
            task_id: "t1".to_string(),
            series_id: "s1".to_string(),
            vid: "v1".to_string(),
            vid_index: 1,
            save_path: dir.join("episode.mp4").display().to_string(),
        };
        let temp = create_download_temporary(&dir, owner.clone(), |_| {}).unwrap();
        let record = temp.record.clone();
        let directory = Path::new(&record.directory);
        let marker_content = fs::read(directory.join(OWNER_FILE)).unwrap();
        let original_dir = directory.with_file_name(format!(
            "{}.original",
            directory.file_name().unwrap().to_string_lossy()
        ));
        fs::rename(directory, &original_dir).unwrap();
        fs::create_dir(directory).unwrap();
        fs::write(directory.join(OWNER_FILE), &marker_content).unwrap();
        fs::write(directory.join("input.enc.tmp"), b"replacement").unwrap();
        let inspected = inspect_download_temporary(&record, &owner);
        assert!(!inspected.directory_verified);
        let result = cleanup_download_temporary(&record, &owner, || true);
        assert_eq!(result.count, 0);
        assert_eq!(
            fs::read(directory.join("input.enc.tmp")).unwrap(),
            b"replacement"
        );
        let _ = fs::remove_dir_all(directory);
        let _ = fs::remove_dir_all(&original_dir);
        let _ = fs::remove_dir_all(dir);

        // Negative exFAT directory IDs fall back to the task-bound marker.
        let dir2 = temp_dir("negative");
        let owner2 = TempOwner {
            save_path: dir2.join("episode.mp4").display().to_string(),
            ..owner.clone()
        };
        let mut temp2 = create_download_temporary(&dir2, owner2.clone(), |_| {}).unwrap();
        temp2.record.identity.ino = "-1".to_string();
        fs::write(&temp2.input, b"downloaded").unwrap();
        temp2.reserve_output().unwrap();
        fs::write(&temp2.output, b"decoded").unwrap();
        let record2 = temp2.record.clone();
        temp2.close();
        assert!(directory_is_owned(&record2, None).unwrap());
        let result = cleanup_download_temporary(&record2, &owner2, || true);
        assert!(result.missing);
        assert_eq!(result.freed, 17);
        assert!(!Path::new(&record2.directory).exists());
        let _ = fs::remove_dir_all(dir2);
    }

    #[test]
    fn legacy_v1_receipts_require_exact_positive_directory_identity() {
        let dir = temp_dir("legacy-v1");
        let owner = TempOwner {
            task_id: "t1".to_string(),
            series_id: "s1".to_string(),
            vid: "v1".to_string(),
            vid_index: 1,
            save_path: dir.join("episode.mp4").display().to_string(),
        };
        let temp = create_download_temporary(&dir, owner.clone(), |_| {}).unwrap();
        let mut record = temp.record.clone();
        record.version = 1;
        record.marker_token = None;
        let _ = fs::remove_file(Path::new(&record.directory).join(OWNER_FILE));
        let mut bad = record.clone();
        bad.identity.ino = "-1".to_string();
        assert!(!inspect_download_temporary(&bad, &owner).directory_verified);
        assert_eq!(cleanup_download_temporary(&bad, &owner, || true).count, 0);
        assert!(cleanup_download_temporary(&record, &owner, || true).missing);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn owner_payload_matches_js_string_coercion() {
        let owner = download_temporary_owner(&serde_json::json!({
            "id": 123,
            "hongguoInfo": { "series_id": 456, "vid": "789", "vid_index": "2" },
            "savePath": "/tmp/episode.mp4"
        }));
        assert_eq!(owner.task_id, "123");
        assert_eq!(owner.series_id, "456");
        assert_eq!(owner.vid, "789");
        assert_eq!(owner.vid_index, 2);
    }

    #[test]
    fn owner_marker_and_token_validation() {
        let token = uuid_v4();
        assert_eq!(token.len(), 36);
        assert!(token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        assert_eq!(owner_marker("abc"), "hongguo-download-v2:abc\n");
        assert!(random_token(6).chars().all(|c| c.is_ascii_alphanumeric()));
    }
}
