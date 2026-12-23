//! Main local data store compatible with `src/store.js`.
//!
//! Keeps settings/tasks/series/mergeTasks/announcement in `data.json`, playback
//! progress in a separate `data.playback.json`, atomic writes, size compaction,
//! read/write error retention and encrypted proxy-password handling.

use crate::atomic_json::{write_json_atomic, AtomicJsonError, AtomicWriteOptions};
use base64::Engine;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use url::Url;

pub const PROXY_PASSWORD_CIPHER: &str = "proxy_password_ciphertext";
pub const SECURE_STORAGE_UNAVAILABLE: &str =
    "系统安全存储不可用；代理密码仅在本次运行期间保留，重启后需要重新输入。";
pub const PROXY_PASSWORD_DECRYPT_FAILED: &str =
    "已保存的代理密码无法解密；原密文已保留，可重新输入密码或清除。";
pub const READ_ERROR_MESSAGE: &str =
    "读取本地数据失败，已保留原文件并暂停保存；请检查文件或目录权限，恢复数据后重启应用。";
pub const PLAYBACK_READ_ERROR_MESSAGE: &str =
    "读取播放进度失败，已保留原文件并暂停覆盖；请检查文件或目录权限，恢复数据后重启应用。";

pub trait SafeStorage {
    fn is_encryption_available(&self) -> bool;
    fn selected_storage_backend(&self) -> Option<String> {
        None
    }
    fn encrypt_string(&self, plaintext: &str) -> Result<Vec<u8>, String>;
    fn decrypt_string(&self, ciphertext: &[u8]) -> Result<String, String>;
}

#[derive(Debug, Default)]
pub struct UnavailableSafeStorage;

impl SafeStorage for UnavailableSafeStorage {
    fn is_encryption_available(&self) -> bool {
        false
    }
    fn encrypt_string(&self, _plaintext: &str) -> Result<Vec<u8>, String> {
        Err("secure storage unavailable".to_string())
    }
    fn decrypt_string(&self, _ciphertext: &[u8]) -> Result<String, String> {
        Err("secure storage unavailable".to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadFailure {
    pub code: String,
    pub message: String,
}

#[derive(Debug)]
pub enum StoreError {
    Atomic(AtomicJsonError),
    Io(io::Error),
    Read(ReadFailure),
    Message { code: String, message: String },
    Json(String),
}

impl StoreError {
    pub fn message(code: &str, message: impl Into<String>) -> Self {
        StoreError::Message {
            code: code.to_string(),
            message: message.into(),
        }
    }

    pub fn code(&self) -> String {
        match self {
            StoreError::Atomic(error) => error.code.clone(),
            StoreError::Io(error) => error
                .raw_os_error()
                .map(|code| format!("OS_{code}"))
                .unwrap_or_else(|| format!("{:?}", error.kind())),
            StoreError::Read(error) => error.code.clone(),
            StoreError::Message { code, .. } => code.clone(),
            StoreError::Json(_) => "JSON_ERROR".to_string(),
        }
    }
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Atomic(error) => f.write_str(&error.message),
            StoreError::Io(error) => write!(f, "{error}"),
            StoreError::Read(error) => f.write_str(&error.message),
            StoreError::Message { message, .. } => f.write_str(message),
            StoreError::Json(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<AtomicJsonError> for StoreError {
    fn from(error: AtomicJsonError) -> Self {
        StoreError::Atomic(error)
    }
}

impl From<io::Error> for StoreError {
    fn from(error: io::Error) -> Self {
        StoreError::Io(error)
    }
}

fn userinfo_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^((?:[a-z][a-z0-9+.-]*://)?)[^/]*@").unwrap())
}

fn has_scheme_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^[a-z][a-z0-9+.-]*://").unwrap())
}

fn decode_url_part(value: &str) -> String {
    percent_encoding::percent_decode_str(value)
        .decode_utf8_lossy()
        .to_string()
}

fn playback_path_for(file_path: &Path) -> PathBuf {
    let parent = file_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = file_path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let ext = file_path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_else(|| ".json".to_string());
    parent.join(format!("{stem}.playback{ext}"))
}

fn strip_public_secret_fields(map: &mut Map<String, Value>) {
    for key in [
        "proxy_password",
        "proxy_password_set",
        "proxy_password_warning",
        "clear_proxy_password",
    ] {
        map.remove(key);
    }
}

fn extract_embedded_proxy_password(settings: &mut Map<String, Value>) -> String {
    let original = settings
        .get("proxy_host")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if !original.contains('@') {
        return String::new();
    }
    let mut username = String::new();
    let mut password = String::new();
    let target = if has_scheme_re().is_match(&original) {
        original.clone()
    } else {
        format!("http://{original}")
    };
    if let Ok(url) = Url::parse(&target) {
        username = decode_url_part(url.username());
        password = decode_url_part(url.password().unwrap_or(""));
    } else if let Some(at) = original.rfind('@') {
        let before = &original[..at];
        let user_info = before.rsplit("://").next().unwrap_or(before);
        match user_info.find(':') {
            Some(separator) => {
                username = decode_url_part(&user_info[..separator]);
                password = decode_url_part(&user_info[separator + 1..]);
            }
            None => {
                username = decode_url_part(user_info);
            }
        }
    }
    let stripped = userinfo_re().replace(&original, "${1}").to_string();
    settings.insert("proxy_host".to_string(), Value::String(stripped));
    if !username.is_empty() {
        settings.insert("proxy_username".to_string(), Value::String(username));
    }
    password
}

pub struct Store {
    data_file: Option<PathBuf>,
    playback_file: Option<PathBuf>,
    cache: Option<Map<String, Value>>,
    playback_cache: Option<Map<String, Value>>,
    durable: String,
    error_handler: Option<Box<dyn Fn(Option<&str>)>>,
    read_error: Option<ReadFailure>,
    playback_read_error: Option<ReadFailure>,
    playback_cleanup_pending: bool,
    write_error: bool,
    safe_storage: Option<Box<dyn SafeStorage>>,
    runtime_proxy_password: String,
    proxy_password_warning: String,
    max_bytes: usize,
    playback_max_bytes: usize,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            data_file: None,
            playback_file: None,
            cache: None,
            playback_cache: None,
            durable: "{}".to_string(),
            error_handler: None,
            read_error: None,
            playback_read_error: None,
            playback_cleanup_pending: false,
            write_error: false,
            safe_storage: None,
            runtime_proxy_password: String::new(),
            proxy_password_warning: String::new(),
            max_bytes: 32 * 1024 * 1024,
            playback_max_bytes: 16 * 1024 * 1024,
        }
    }
}

impl Store {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_error_handler<F>(&mut self, handler: F)
    where
        F: Fn(Option<&str>) + 'static,
    {
        self.error_handler = Some(Box::new(handler));
    }

    pub fn init(
        &mut self,
        file_path: &Path,
        safe_storage: Option<Box<dyn SafeStorage>>,
        max_bytes: Option<usize>,
        playback_max_bytes: Option<usize>,
    ) -> Result<(), StoreError> {
        self.data_file = Some(file_path.to_path_buf());
        self.playback_file = Some(playback_path_for(file_path));
        self.safe_storage = safe_storage;
        self.max_bytes = max_bytes
            .filter(|value| *value > 0)
            .unwrap_or(32 * 1024 * 1024);
        self.playback_max_bytes = playback_max_bytes
            .filter(|value| *value > 0)
            .unwrap_or(16 * 1024 * 1024);
        self.cache = None;
        self.playback_cache = None;
        self.read_error = None;
        self.playback_read_error = None;
        self.playback_cleanup_pending = false;
        self.write_error = false;
        self.runtime_proxy_password.clear();
        self.proxy_password_warning.clear();
        self.load_cache()?;
        let _ = self.load_playback_cache();
        Ok(())
    }

    /// Initialize with the native OS credential store (Keychain / Secret
    /// Service / DPAPI) for proxy-password encryption.
    pub fn init_with_system_safe_storage(
        &mut self,
        file_path: &Path,
        max_bytes: Option<usize>,
        playback_max_bytes: Option<usize>,
    ) -> Result<(), StoreError> {
        self.init(
            file_path,
            Some(crate::secret::system_safe_storage()),
            max_bytes,
            playback_max_bytes,
        )
    }

    fn report_read_error(&self, message: &str) {
        if let Some(handler) = &self.error_handler {
            handler(Some(message));
        }
    }

    fn report_error(&self, message: Option<&str>) {
        if let Some(handler) = &self.error_handler {
            handler(message);
        }
    }

    fn encryption_available(&self) -> bool {
        match &self.safe_storage {
            Some(storage) => {
                storage.is_encryption_available()
                    && storage.selected_storage_backend().as_deref() != Some("basic_text")
            }
            None => false,
        }
    }

    fn encrypt_proxy_password(&self, password: &str) -> Option<String> {
        if !self.encryption_available() {
            return None;
        }
        let storage = self.safe_storage.as_ref()?;
        match storage.encrypt_string(password) {
            Ok(bytes) if !bytes.is_empty() => {
                Some(base64::engine::general_purpose::STANDARD.encode(bytes))
            }
            _ => None,
        }
    }

    fn hydrate_proxy_password(&mut self, settings: &mut Map<String, Value>) -> bool {
        let embedded_password = extract_embedded_proxy_password(settings);
        let has_plaintext_property = settings.contains_key("proxy_password");
        let plaintext = settings
            .get("proxy_password")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let stored_cipher = settings
            .get(PROXY_PASSWORD_CIPHER)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        strip_public_secret_fields(settings);
        settings.remove(PROXY_PASSWORD_CIPHER);
        self.runtime_proxy_password.clear();
        self.proxy_password_warning.clear();

        let password = if !plaintext.is_empty() {
            plaintext
        } else {
            embedded_password
        };
        if !password.is_empty() {
            self.runtime_proxy_password = password.clone();
            if let Some(cipher) = self.encrypt_proxy_password(&password) {
                settings.insert(PROXY_PASSWORD_CIPHER.to_string(), Value::String(cipher));
            } else {
                self.proxy_password_warning = SECURE_STORAGE_UNAVAILABLE.to_string();
            }
            return true;
        }
        if stored_cipher.is_empty() {
            return has_plaintext_property;
        }
        settings.insert(
            PROXY_PASSWORD_CIPHER.to_string(),
            Value::String(stored_cipher.clone()),
        );
        if !self.encryption_available() {
            self.proxy_password_warning = SECURE_STORAGE_UNAVAILABLE.to_string();
            return has_plaintext_property;
        }
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(stored_cipher.as_bytes())
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                self.safe_storage
                    .as_ref()
                    .ok_or_else(|| "secure storage unavailable".to_string())?
                    .decrypt_string(&bytes)
            });
        match decoded {
            Ok(value) => self.runtime_proxy_password = value,
            Err(_) => self.proxy_password_warning = PROXY_PASSWORD_DECRYPT_FAILED.to_string(),
        }
        has_plaintext_property
    }

    fn serializable_cache(&self) -> Result<Map<String, Value>, StoreError> {
        let mut copy = self.cache.clone().unwrap_or_default();
        copy.remove("playback");
        if let Some(Value::Object(settings)) = copy.get_mut("settings") {
            strip_public_secret_fields(settings);
            let drop_cipher = settings
                .get(PROXY_PASSWORD_CIPHER)
                .map(|value| match value {
                    Value::String(text) => text.is_empty(),
                    _ => true,
                })
                .unwrap_or(true);
            if drop_cipher {
                settings.remove(PROXY_PASSWORD_CIPHER);
            }
        }
        Ok(copy)
    }

    fn compact_series_list(list: &mut Vec<Value>, include_dismissed: bool) -> bool {
        let mut changed = false;
        for item in list.iter_mut() {
            let Some(obj) = item.as_object_mut() else {
                continue;
            };
            let removable = obj.get("forgotten").and_then(Value::as_bool) == Some(true)
                || (include_dismissed
                    && obj.get("dismissed").and_then(Value::as_bool) == Some(true));
            if !removable {
                continue;
            }
            let episode_count = obj
                .get("episodes")
                .and_then(Value::as_array)
                .map(|episodes| episodes.len())
                .unwrap_or(0);
            if episode_count > 0 {
                let total = as_number(obj.get("total"))
                    .unwrap_or(0.0)
                    .max(episode_count as f64);
                obj.insert("total".to_string(), number_value(total));
                obj.insert("episodes".to_string(), Value::Array(Vec::new()));
                changed = true;
            }
        }
        changed
    }

    fn compact_oldest_active_series(payload: &mut Map<String, Value>, limit_bytes: usize) -> bool {
        let candidates: Vec<(usize, f64)> = payload
            .get("series")
            .and_then(Value::as_array)
            .map(|series| {
                series
                    .iter()
                    .enumerate()
                    .filter_map(|(index, item)| {
                        let obj = item.as_object()?;
                        let episodes = obj.get("episodes")?.as_array()?;
                        if episodes.is_empty() {
                            return None;
                        }
                        let updated_at = as_number(obj.get("updatedAt")).unwrap_or(0.0);
                        Some((index, updated_at))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if candidates.is_empty() {
            return false;
        }
        let mut candidates = candidates;
        candidates.sort_by(|a, b| {
            a.1.partial_cmp(&b.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.0.cmp(&a.0))
        });
        let mut estimated_bytes = serde_json::to_string(payload).map(|s| s.len()).unwrap_or(0);
        if estimated_bytes <= limit_bytes {
            return false;
        }
        let mut changed = false;
        for (index, _) in candidates {
            let Some(item) = payload
                .get_mut("series")
                .and_then(Value::as_array_mut)
                .and_then(|series| series.get_mut(index))
            else {
                continue;
            };
            let Some(obj) = item.as_object_mut() else {
                continue;
            };
            let Some(episodes) = obj.get("episodes") else {
                continue;
            };
            let episode_count = episodes.as_array().map(|a| a.len()).unwrap_or(0);
            if episode_count == 0 {
                continue;
            }
            let episode_bytes = serde_json::to_string(episodes)
                .map(|s| s.len())
                .unwrap_or(0);
            let total = as_number(obj.get("total"))
                .unwrap_or(0.0)
                .max(episode_count as f64);
            obj.insert("total".to_string(), number_value(total));
            obj.insert("episodes".to_string(), Value::Array(Vec::new()));
            changed = true;
            estimated_bytes = estimated_bytes.saturating_sub(episode_bytes.saturating_sub(2));
            if estimated_bytes <= limit_bytes {
                estimated_bytes = serde_json::to_string(payload).map(|s| s.len()).unwrap_or(0);
                if estimated_bytes <= limit_bytes {
                    break;
                }
            }
        }
        changed
    }

    fn write_store_with_compaction(
        &self,
        payload: &mut Map<String, Value>,
    ) -> Result<(String, bool), StoreError> {
        let data_file = self
            .data_file
            .as_ref()
            .ok_or_else(|| StoreError::message("STORE_UNINITIALIZED", "store 未初始化"))?;
        let pretty_options = AtomicWriteOptions {
            max_bytes: self.max_bytes,
            ..Default::default()
        };
        let compact_options = AtomicWriteOptions {
            pretty: None,
            max_bytes: self.max_bytes,
            ..Default::default()
        };
        match write_json_atomic(data_file, &Value::Object(payload.clone()), &pretty_options) {
            Ok(serialized) => return Ok((serialized, false)),
            Err(error) if error.code != "STORE_TOO_LARGE" => return Err(error.into()),
            Err(_) => {}
        }
        let mut compacted = false;
        if let Some(Value::Array(series)) = payload.get_mut("series") {
            if Self::compact_series_list(series, false) {
                compacted = true;
                match write_json_atomic(data_file, &Value::Object(payload.clone()), &pretty_options)
                {
                    Ok(serialized) => return Ok((serialized, compacted)),
                    Err(error) if error.code != "STORE_TOO_LARGE" => return Err(error.into()),
                    Err(_) => {}
                }
            }
        }
        if let Some(Value::Array(series)) = payload.get_mut("series") {
            if Self::compact_series_list(series, true) {
                compacted = true;
                match write_json_atomic(data_file, &Value::Object(payload.clone()), &pretty_options)
                {
                    Ok(serialized) => return Ok((serialized, compacted)),
                    Err(error) if error.code != "STORE_TOO_LARGE" => return Err(error.into()),
                    Err(_) => {}
                }
            }
        }
        match write_json_atomic(data_file, &Value::Object(payload.clone()), &compact_options) {
            Ok(serialized) => return Ok((serialized, compacted)),
            Err(error) if error.code != "STORE_TOO_LARGE" => return Err(error.into()),
            Err(_) => {}
        }
        if Self::compact_oldest_active_series(payload, self.max_bytes) {
            compacted = true;
        }
        let serialized =
            write_json_atomic(data_file, &Value::Object(payload.clone()), &compact_options)?;
        Ok((serialized, compacted))
    }

    fn sync_compacted_series(cache: &mut Map<String, Value>, payload: &Map<String, Value>) {
        if let (Some(Value::Array(target)), Some(Value::Array(source))) =
            (cache.get_mut("series"), payload.get("series"))
        {
            *target = source.clone();
        } else if let Some(series) = payload.get("series") {
            cache.insert("series".to_string(), series.clone());
        }
    }

    fn load_cache(&mut self) -> Result<(), StoreError> {
        if self.cache.is_some() {
            return Ok(());
        }
        let data_file = self
            .data_file
            .clone()
            .ok_or_else(|| StoreError::message("STORE_UNINITIALIZED", "store 未初始化"))?;
        let mut secret_changed = false;
        let mut oversized_recovery = false;
        let mut loaded: Option<Map<String, Value>> = None;
        let mut failure: Option<ReadFailure> = None;

        match fs::metadata(&data_file) {
            Ok(metadata) => {
                let file_size = metadata.len() as usize;
                if file_size > self.max_bytes * 2 {
                    let mb = ((self.max_bytes as f64) / 1024.0 / 1024.0).round() as i64;
                    failure = Some(ReadFailure {
                        code: "STORE_READ_FAILED".to_string(),
                        message: format!(
                            "本地记录超过 {mb} MB 上限；已保留原文件并暂停保存，请先备份并清理旧任务或剧库。"
                        ),
                    });
                } else {
                    oversized_recovery = file_size > self.max_bytes;
                    match fs::read_to_string(&data_file) {
                        Ok(text) => match serde_json::from_str::<Value>(&text) {
                            Ok(Value::Object(map)) => {
                                let invalid_array =
                                    ["tasks", "series", "mergeTasks"].iter().any(|key| {
                                        map.get(*key)
                                            .map(|value| !value.is_array())
                                            .unwrap_or(false)
                                    });
                                let invalid_object = ["settings", "playback"].iter().any(|key| {
                                    map.get(*key)
                                        .map(|value| !value.is_object())
                                        .unwrap_or(false)
                                });
                                if invalid_array || invalid_object {
                                    failure = Some(ReadFailure {
                                        code: "STORE_READ_FAILED".to_string(),
                                        message: READ_ERROR_MESSAGE.to_string(),
                                    });
                                } else if oversized_recovery {
                                    match (|| -> Result<(), StoreError> {
                                        self.cache = Some(map.clone());
                                        let mut payload = self.serializable_cache()?;
                                        let (serialized, compacted) =
                                            self.write_store_with_compaction(&mut payload)?;
                                        if compacted {
                                            if let Some(cache) = self.cache.as_mut() {
                                                Self::sync_compacted_series(cache, &payload);
                                            }
                                        }
                                        self.durable = serialized;
                                        Ok(())
                                    })() {
                                        Ok(()) => {
                                            oversized_recovery = false;
                                            loaded = self.cache.take();
                                        }
                                        Err(error) => {
                                            self.cache = None;
                                            let message = if error.code() == "STORE_TOO_LARGE" {
                                                format!(
                                                    "本地记录超过 {} MB 上限；已保留原文件并暂停保存，请先备份并清理旧任务或剧库。",
                                                    ((self.max_bytes as f64) / 1024.0 / 1024.0).round() as i64
                                                )
                                            } else {
                                                READ_ERROR_MESSAGE.to_string()
                                            };
                                            failure = Some(ReadFailure {
                                                code: "STORE_READ_FAILED".to_string(),
                                                message,
                                            });
                                        }
                                    }
                                } else {
                                    loaded = Some(map);
                                }
                            }
                            Ok(_) => {
                                failure = Some(ReadFailure {
                                    code: "STORE_READ_FAILED".to_string(),
                                    message: READ_ERROR_MESSAGE.to_string(),
                                });
                            }
                            Err(_) => {
                                failure = Some(ReadFailure {
                                    code: "STORE_READ_FAILED".to_string(),
                                    message: READ_ERROR_MESSAGE.to_string(),
                                });
                            }
                        },
                        Err(_) => {
                            failure = Some(ReadFailure {
                                code: "STORE_READ_FAILED".to_string(),
                                message: READ_ERROR_MESSAGE.to_string(),
                            });
                        }
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                loaded = Some(Map::new());
            }
            Err(_) => {
                failure = Some(ReadFailure {
                    code: "STORE_READ_FAILED".to_string(),
                    message: READ_ERROR_MESSAGE.to_string(),
                });
            }
        }

        let mut cache = loaded.unwrap_or_default();
        if let Some(failure) = failure {
            self.read_error = Some(failure.clone());
            self.report_read_error(&failure.message);
        }
        if !cache.get("tasks").map(Value::is_array).unwrap_or(false) {
            cache.insert("tasks".to_string(), Value::Array(Vec::new()));
        }
        if !cache.get("settings").map(Value::is_object).unwrap_or(false) {
            cache.insert("settings".to_string(), Value::Object(Map::new()));
        }
        self.cache = Some(cache);
        if let Some(Value::Object(mut settings)) =
            self.cache.as_ref().and_then(|c| c.get("settings")).cloned()
        {
            let changed = self.hydrate_proxy_password(&mut settings);
            if let Some(cache) = self.cache.as_mut() {
                cache.insert("settings".to_string(), Value::Object(settings));
            }
            secret_changed = changed;
        }
        let serializable = self.serializable_cache()?;
        self.durable = serde_json::to_string(&Value::Object(serializable))
            .map_err(|e| StoreError::Json(e.to_string()))?;
        if secret_changed && self.read_error.is_none() {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), StoreError> {
        if self.data_file.is_none() {
            return Ok(());
        }
        if let Some(error) = &self.read_error {
            let durable_value: Map<String, Value> =
                serde_json::from_str(&self.durable).unwrap_or_default();
            self.cache = Some(durable_value);
            self.report_read_error(&error.message);
            return Err(StoreError::Read(error.clone()));
        }
        let mut payload = self.serializable_cache()?;
        match self.write_store_with_compaction(&mut payload) {
            Ok((serialized, compacted)) => {
                if compacted {
                    if let Some(cache) = self.cache.as_mut() {
                        Self::sync_compacted_series(cache, &payload);
                    }
                }
                self.durable = serialized;
                if self.write_error {
                    self.write_error = false;
                    self.report_error(None);
                }
                if self.playback_cache.is_some() {
                    self.playback_cleanup_pending = false;
                }
                Ok(())
            }
            Err(error) => {
                let durable_value: Map<String, Value> =
                    serde_json::from_str(&self.durable).unwrap_or_default();
                self.cache = Some(durable_value);
                self.write_error = true;
                let message = if error.code() == "STORE_TOO_LARGE" {
                    error.to_string()
                } else {
                    "保存失败，请检查磁盘空间或目录权限；本次变更未能保存。".to_string()
                };
                self.report_error(Some(&message));
                Err(error)
            }
        }
    }

    fn load_playback_cache(&mut self) -> Result<(), StoreError> {
        if self.playback_cache.is_some() {
            return Ok(());
        }
        if let Some(error) = &self.playback_read_error {
            return Err(StoreError::Read(error.clone()));
        }
        self.load_cache()?;
        let legacy = self
            .cache
            .as_ref()
            .and_then(|cache| cache.get("playback"))
            .filter(|value| value.is_object())
            .and_then(Value::as_object)
            .cloned();
        let playback_file = self
            .playback_file
            .clone()
            .ok_or_else(|| StoreError::message("STORE_UNINITIALIZED", "store 未初始化"))?;
        let result: Result<(), StoreError> = (|| {
            if playback_file.exists() {
                let size = fs::metadata(&playback_file)?.len() as usize;
                if size > self.playback_max_bytes {
                    return Err(StoreError::Atomic(AtomicJsonError::too_large(
                        size,
                        self.playback_max_bytes,
                    )));
                }
                let text = fs::read_to_string(&playback_file)?;
                let parsed: Value = serde_json::from_str(&text)
                    .map_err(|e| StoreError::Json(format!("Invalid playback document: {e}")))?;
                let mut map = parsed
                    .as_object()
                    .cloned()
                    .ok_or_else(|| StoreError::Json("Invalid playback document".to_string()))?;
                if let Some(legacy_map) = &legacy {
                    let mut changed = false;
                    for (series_id, record) in legacy_map {
                        let take = match map.get(series_id) {
                            None => true,
                            Some(current) => {
                                as_number(record.get("updatedAt")).unwrap_or(0.0)
                                    > as_number(current.get("updatedAt")).unwrap_or(0.0)
                            }
                        };
                        if take {
                            map.insert(series_id.clone(), record.clone());
                            changed = true;
                        }
                    }
                    if changed {
                        write_json_atomic(
                            &playback_file,
                            &Value::Object(map.clone()),
                            &AtomicWriteOptions {
                                max_bytes: self.playback_max_bytes,
                                ..Default::default()
                            },
                        )?;
                    }
                }
                self.playback_cache = Some(map);
            } else {
                let map = legacy.clone().unwrap_or_default();
                self.playback_cache = Some(map.clone());
                if let Some(legacy_map) = &legacy {
                    if !legacy_map.is_empty() {
                        write_json_atomic(
                            &playback_file,
                            &Value::Object(map),
                            &AtomicWriteOptions {
                                max_bytes: self.playback_max_bytes,
                                ..Default::default()
                            },
                        )?;
                    }
                }
            }
            let has_legacy = self
                .cache
                .as_ref()
                .map(|cache| cache.contains_key("playback"))
                .unwrap_or(false);
            if has_legacy {
                if let Some(cache) = self.cache.as_mut() {
                    cache.remove("playback");
                }
                if self.read_error.is_none() {
                    if self.flush().is_err() {
                        self.playback_cleanup_pending = true;
                    } else {
                        self.playback_cleanup_pending = false;
                    }
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            if error.code() == "NOTFOUND"
                || matches!(&error, StoreError::Io(e) if e.kind() == io::ErrorKind::NotFound)
            {
                self.playback_cache = Some(legacy.unwrap_or_default());
                return Ok(());
            }
            let failure = ReadFailure {
                code: "PLAYBACK_READ_FAILED".to_string(),
                message: PLAYBACK_READ_ERROR_MESSAGE.to_string(),
            };
            self.playback_read_error = Some(failure);
            self.report_read_error(PLAYBACK_READ_ERROR_MESSAGE);
            return Err(error);
        }
        Ok(())
    }

    pub fn get_settings(&mut self) -> Result<Value, StoreError> {
        self.load_cache()?;
        let mut settings = self
            .cache
            .as_ref()
            .and_then(|cache| cache.get("settings"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let has_stored_password = settings.contains_key(PROXY_PASSWORD_CIPHER);
        settings.remove(PROXY_PASSWORD_CIPHER);
        if !self.runtime_proxy_password.is_empty()
            || has_stored_password
            || !self.proxy_password_warning.is_empty()
        {
            settings.insert(
                "proxy_password".to_string(),
                Value::String(self.runtime_proxy_password.clone()),
            );
            settings.insert(
                "proxy_password_set".to_string(),
                Value::Bool(!self.runtime_proxy_password.is_empty() || has_stored_password),
            );
            settings.insert(
                "proxy_password_warning".to_string(),
                Value::String(self.proxy_password_warning.clone()),
            );
        }
        Ok(Value::Object(settings))
    }

    pub fn save_settings(
        &mut self,
        settings: &Value,
        clear_proxy_password: bool,
    ) -> Result<(), StoreError> {
        self.load_cache()?;
        let previous_cache = self.cache.clone();
        let previous_password = self.runtime_proxy_password.clone();
        let previous_warning = self.proxy_password_warning.clone();

        let mut incoming = settings.as_object().cloned().unwrap_or_default();
        let should_clear = clear_proxy_password
            || incoming
                .get("clear_proxy_password")
                .and_then(Value::as_bool)
                == Some(true);
        let embedded_password = extract_embedded_proxy_password(&mut incoming);
        let requested_password = incoming
            .get("proxy_password")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let current_cipher = self
            .cache
            .as_ref()
            .and_then(|cache| cache.get("settings"))
            .and_then(Value::as_object)
            .and_then(|s| s.get(PROXY_PASSWORD_CIPHER))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        strip_public_secret_fields(&mut incoming);
        incoming.remove(PROXY_PASSWORD_CIPHER);

        let mut next_password = self.runtime_proxy_password.clone();
        let mut next_cipher = current_cipher;
        let mut next_warning = self.proxy_password_warning.clone();
        if should_clear {
            next_password.clear();
            next_cipher.clear();
            next_warning.clear();
        } else if !requested_password.is_empty() || !embedded_password.is_empty() {
            let password = if !requested_password.is_empty() {
                requested_password
            } else {
                embedded_password
            };
            if password == next_password && !next_cipher.is_empty() {
                // keep current cipher/warning
            } else {
                next_password = password;
                next_cipher = self
                    .encrypt_proxy_password(&next_password)
                    .unwrap_or_default();
                next_warning = if next_cipher.is_empty() {
                    SECURE_STORAGE_UNAVAILABLE.to_string()
                } else {
                    String::new()
                };
            }
        } else if !next_password.is_empty() && next_cipher.is_empty() {
            next_cipher = self
                .encrypt_proxy_password(&next_password)
                .unwrap_or_default();
            if !next_cipher.is_empty() {
                next_warning.clear();
            }
        }
        if !next_cipher.is_empty() {
            incoming.insert(
                PROXY_PASSWORD_CIPHER.to_string(),
                Value::String(next_cipher),
            );
        }
        if let Some(cache) = self.cache.as_mut() {
            cache.insert("settings".to_string(), Value::Object(incoming));
        }
        self.runtime_proxy_password = next_password;
        self.proxy_password_warning = next_warning;
        if let Err(error) = self.flush() {
            self.cache = previous_cache;
            self.runtime_proxy_password = previous_password;
            self.proxy_password_warning = previous_warning;
            return Err(error);
        }
        Ok(())
    }

    pub fn get_announcement_state(&mut self) -> Result<Value, StoreError> {
        self.load_cache()?;
        Ok(self
            .cache
            .as_ref()
            .and_then(|cache| cache.get("announcement"))
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new())))
    }

    pub fn save_announcement_state(&mut self, patch: &Value) -> Result<(), StoreError> {
        let current = self.get_announcement_state()?;
        let mut merged = current.as_object().cloned().unwrap_or_default();
        if let Some(patch_obj) = patch.as_object() {
            for (key, value) in patch_obj {
                merged.insert(key.clone(), value.clone());
            }
        }
        if let Some(cache) = self.cache.as_mut() {
            cache.insert("announcement".to_string(), Value::Object(merged));
        }
        self.flush()
    }

    pub fn get_tasks(&mut self) -> Result<Vec<Value>, StoreError> {
        self.load_cache()?;
        Ok(self
            .cache
            .as_ref()
            .and_then(|cache| cache.get("tasks"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    pub fn save_tasks(&mut self, tasks: &Value) -> Result<(), StoreError> {
        self.load_cache()?;
        let list = tasks.as_array().cloned().unwrap_or_default();
        if let Some(cache) = self.cache.as_mut() {
            cache.insert("tasks".to_string(), Value::Array(list));
        }
        self.flush()
    }

    pub fn get_series(&mut self) -> Result<Vec<Value>, StoreError> {
        self.load_cache()?;
        let is_array = self
            .cache
            .as_ref()
            .and_then(|cache| cache.get("series"))
            .map(Value::is_array)
            .unwrap_or(false);
        if !is_array {
            if let Some(cache) = self.cache.as_mut() {
                cache.insert("series".to_string(), Value::Array(Vec::new()));
            }
        }
        Ok(self
            .cache
            .as_ref()
            .and_then(|cache| cache.get("series"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    pub fn save_series(&mut self, list: &Value) -> Result<(), StoreError> {
        self.load_cache()?;
        let value = if list.is_array() {
            list.clone()
        } else {
            Value::Array(Vec::new())
        };
        if let Some(cache) = self.cache.as_mut() {
            cache.insert("series".to_string(), value);
        }
        self.flush()
    }

    pub fn get_playback(&mut self) -> Result<Value, StoreError> {
        self.load_cache()?;
        self.load_playback_cache()?;
        Ok(Value::Object(
            self.playback_cache.clone().unwrap_or_default(),
        ))
    }

    pub fn save_playback(&mut self, map: Value) -> Result<(), StoreError> {
        self.load_cache()?;
        if let Some(error) = &self.read_error {
            return Err(StoreError::Read(error.clone()));
        }
        self.load_playback_cache()?;
        if self.playback_cleanup_pending {
            if let Some(cache) = self.cache.as_mut() {
                cache.remove("playback");
            }
            if self.flush().is_ok() {
                self.playback_cleanup_pending = false;
            }
        }
        let next = map.as_object().cloned().unwrap_or_default();
        let playback_file = self
            .playback_file
            .clone()
            .ok_or_else(|| StoreError::message("STORE_UNINITIALIZED", "store 未初始化"))?;
        match write_json_atomic(
            &playback_file,
            &Value::Object(next.clone()),
            &AtomicWriteOptions {
                max_bytes: self.playback_max_bytes,
                ..Default::default()
            },
        ) {
            Ok(_) => {
                self.playback_cache = Some(next);
                if self.write_error {
                    self.write_error = false;
                    self.report_error(None);
                }
                Ok(())
            }
            Err(error) => {
                self.write_error = true;
                let message = if error.code == "STORE_TOO_LARGE" {
                    error.message.clone()
                } else {
                    "播放进度保存失败，已保留上次成功记录；请检查磁盘空间或目录权限。".to_string()
                };
                self.report_error(Some(&message));
                Err(StoreError::Atomic(error))
            }
        }
    }

    pub fn update_playback<R>(
        &mut self,
        updater: impl FnOnce(&mut Value) -> R,
    ) -> Result<R, StoreError> {
        self.load_cache()?;
        if let Some(error) = &self.read_error {
            return Err(StoreError::Read(error.clone()));
        }
        self.load_playback_cache()?;
        let mut next = Value::Object(self.playback_cache.clone().unwrap_or_default());
        let result = updater(&mut next);
        self.save_playback(next)?;
        Ok(result)
    }

    pub fn get_merge_tasks(&mut self) -> Result<Vec<Value>, StoreError> {
        self.load_cache()?;
        let is_array = self
            .cache
            .as_ref()
            .and_then(|cache| cache.get("mergeTasks"))
            .map(Value::is_array)
            .unwrap_or(false);
        if !is_array {
            if let Some(cache) = self.cache.as_mut() {
                cache.insert("mergeTasks".to_string(), Value::Array(Vec::new()));
            }
        }
        Ok(self
            .cache
            .as_ref()
            .and_then(|cache| cache.get("mergeTasks"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    pub fn save_merge_tasks(&mut self, list: &Value) -> Result<(), StoreError> {
        self.load_cache()?;
        let value = if list.is_array() {
            list.clone()
        } else {
            Value::Array(Vec::new())
        };
        if let Some(cache) = self.cache.as_mut() {
            cache.insert("mergeTasks".to_string(), value);
        }
        self.flush()
    }

    pub fn data_file(&self) -> Option<&Path> {
        self.data_file.as_deref()
    }

    pub fn playback_file(&self) -> Option<&Path> {
        self.playback_file.as_deref()
    }

    pub fn has_read_error(&self) -> bool {
        self.read_error.is_some()
    }

    pub fn has_playback_read_error(&self) -> bool {
        self.playback_read_error.is_some()
    }
}

fn as_number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => text.trim().parse::<f64>().ok().filter(|n| n.is_finite()),
        Some(Value::Bool(true)) => Some(1.0),
        Some(Value::Bool(false)) => Some(0.0),
        _ => None,
    }
}

fn number_value(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        serde_json::Number::from_f64(value)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Clone)]
    struct FakeStorageState {
        available: bool,
        backend: Option<String>,
        fail_decrypt: bool,
    }

    #[derive(Clone)]
    struct FakeSafeStorage(Rc<RefCell<FakeStorageState>>);

    impl SafeStorage for FakeSafeStorage {
        fn is_encryption_available(&self) -> bool {
            self.0.borrow().available
        }
        fn selected_storage_backend(&self) -> Option<String> {
            self.0.borrow().backend.clone()
        }
        fn encrypt_string(&self, plaintext: &str) -> Result<Vec<u8>, String> {
            let encoded = base64::engine::general_purpose::STANDARD.encode(plaintext.as_bytes());
            Ok(format!("sealed:{encoded}").into_bytes())
        }
        fn decrypt_string(&self, ciphertext: &[u8]) -> Result<String, String> {
            let state = self.0.borrow();
            if state.fail_decrypt {
                return Err("mock decrypt failure".to_string());
            }
            let text = String::from_utf8_lossy(ciphertext);
            let encoded = text
                .strip_prefix("sealed:")
                .ok_or("mock ciphertext invalid")?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|e| e.to_string())?;
            Ok(String::from_utf8_lossy(&bytes).to_string())
        }
    }

    fn fake_storage(
        available: bool,
        backend: Option<&str>,
    ) -> (FakeSafeStorage, Rc<RefCell<FakeStorageState>>) {
        let state = Rc::new(RefCell::new(FakeStorageState {
            available,
            backend: backend.map(ToString::to_string),
            fail_decrypt: false,
        }));
        (FakeSafeStorage(state.clone()), state)
    }

    fn fixture(name: &str) -> (PathBuf, PathBuf) {
        let directory = std::env::temp_dir().join(format!(
            "hg-core-store-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&directory).unwrap();
        let file = directory.join("data.json");
        (directory, file)
    }

    #[test]
    fn proxy_password_is_encrypted_at_rest_and_decrypted_only_through_getter() {
        let (directory, file) = fixture("roundtrip");
        let (storage, _) = fake_storage(true, None);
        let mut store = Store::new();
        store
            .init(&file, Some(Box::new(storage.clone())), None, None)
            .unwrap();
        store
            .save_settings(
                &json!({
                    "root": "/fixture-downloads",
                    "proxy_username": "fixture-user",
                    "proxy_password": "fixture-secret"
                }),
                false,
            )
            .unwrap();
        let raw = fs::read_to_string(&file).unwrap();
        assert!(!raw.contains("fixture-secret"));
        assert!(!Regex::new(r#""proxy_password"\s*:"#)
            .unwrap()
            .is_match(&raw));
        assert!(raw.contains("\"proxy_password_ciphertext\""));

        let visible = store.get_settings().unwrap();
        assert_eq!(visible["proxy_password"], "fixture-secret");
        assert_eq!(visible["proxy_password_set"], true);
        assert_eq!(visible["proxy_password_warning"], "");
        assert!(!visible
            .as_object()
            .unwrap()
            .contains_key(PROXY_PASSWORD_CIPHER));

        let mut reopened = Store::new();
        reopened
            .init(&file, Some(Box::new(storage)), None, None)
            .unwrap();
        assert_eq!(
            reopened.get_settings().unwrap()["proxy_password"],
            "fixture-secret"
        );
        let settings = reopened.get_settings().unwrap();
        reopened.save_settings(&settings, true).unwrap();
        let after = reopened.get_settings().unwrap();
        assert_ne!(after["proxy_password_set"], true);
        assert!(!fs::read_to_string(&file)
            .unwrap()
            .contains("proxy_password_ciphertext"));
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn legacy_plaintext_and_embedded_host_credentials_are_migrated() {
        let (directory, file) = fixture("legacy");
        fs::write(
            &file,
            serde_json::to_string(&json!({
                "settings": {
                    "root": "/fixture-downloads",
                    "proxy_host": "http://host-user:host-secret@proxy.fixture:8080",
                    "proxy_password": "legacy-secret"
                },
                "tasks": []
            }))
            .unwrap(),
        )
        .unwrap();
        let (storage, _) = fake_storage(true, None);
        let mut store = Store::new();
        store
            .init(&file, Some(Box::new(storage)), None, None)
            .unwrap();
        let raw = fs::read_to_string(&file).unwrap();
        assert!(!raw.contains("legacy-secret"));
        assert!(!raw.contains("host-secret"));
        assert!(!raw.contains("host-user@"));
        let visible = store.get_settings().unwrap();
        assert_eq!(visible["proxy_host"], "http://proxy.fixture:8080");
        assert_eq!(visible["proxy_username"], "host-user");
        assert_eq!(visible["proxy_password"], "legacy-secret");
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn unavailable_and_basic_text_storage_keep_password_only_in_memory() {
        for (available, backend, label) in [
            (false, None, "unavailable"),
            (true, Some("basic_text"), "basic-text"),
        ] {
            let (directory, file) = fixture(label);
            let (storage, _) = fake_storage(available, backend);
            let mut store = Store::new();
            store
                .init(&file, Some(Box::new(storage)), None, None)
                .unwrap();
            store
                .save_settings(
                    &json!({"root": "/fixture-downloads", "proxy_password": format!("{label}-secret")}),
                    false,
                )
                .unwrap();
            let raw = fs::read_to_string(&file).unwrap();
            assert!(!raw.contains(&format!("{label}-secret")));
            assert!(!raw.contains("proxy_password_ciphertext"));
            let visible = store.get_settings().unwrap();
            assert_eq!(visible["proxy_password"], format!("{label}-secret"));
            assert_eq!(visible["proxy_password_set"], true);
            assert!(visible["proxy_password_warning"]
                .as_str()
                .unwrap()
                .contains("安全存储不可用"));
            let _ = fs::remove_dir_all(directory);
        }
    }

    #[test]
    fn undecryptable_ciphertext_survives_unrelated_saves_and_recovers() {
        let (directory, file) = fixture("decrypt-failure");
        let (storage, state) = fake_storage(true, None);
        let mut store = Store::new();
        store
            .init(&file, Some(Box::new(storage.clone())), None, None)
            .unwrap();
        store
            .save_settings(
                &json!({"root": "/fixture-downloads", "proxy_password": "recoverable-secret"}),
                false,
            )
            .unwrap();
        let cipher_before = serde_json::from_str::<Value>(&fs::read_to_string(&file).unwrap())
            .unwrap()["settings"]["proxy_password_ciphertext"]
            .clone();

        state.borrow_mut().fail_decrypt = true;
        let mut reopened = Store::new();
        reopened
            .init(&file, Some(Box::new(storage.clone())), None, None)
            .unwrap();
        let unavailable = reopened.get_settings().unwrap();
        assert_eq!(unavailable["proxy_password_set"], true);
        assert!(unavailable["proxy_password_warning"]
            .as_str()
            .unwrap()
            .contains("无法解密"));
        let mut next = unavailable.clone();
        next["root"] = json!("/fixture-downloads-new");
        reopened.save_settings(&next, false).unwrap();
        let after = serde_json::from_str::<Value>(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            after["settings"]["proxy_password_ciphertext"],
            cipher_before
        );
        assert_eq!(after["settings"]["root"], "/fixture-downloads-new");

        state.borrow_mut().fail_decrypt = false;
        let mut recovered = Store::new();
        recovered
            .init(&file, Some(Box::new(storage)), None, None)
            .unwrap();
        assert_eq!(
            recovered.get_settings().unwrap()["proxy_password"],
            "recoverable-secret"
        );
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn disk_write_failure_rolls_back_runtime_password_and_cache() {
        let (directory, file) = fixture("rollback");
        let (storage, _) = fake_storage(true, None);
        let mut store = Store::new();
        store
            .init(&file, Some(Box::new(storage)), None, None)
            .unwrap();
        store
            .save_settings(
                &json!({"root": "/fixture-downloads", "proxy_password": "original-secret"}),
                false,
            )
            .unwrap();
        // Replacing the data file with a directory makes the atomic rename fail.
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        let error = store
            .save_settings(
                &json!({"root": "/fixture-downloads", "proxy_password": "replacement-secret"}),
                false,
            )
            .unwrap_err();
        assert!(!error.to_string().is_empty());
        assert_eq!(
            store.get_settings().unwrap()["proxy_password"],
            "original-secret"
        );
        fs::remove_dir_all(directory).unwrap_or_else(|_| {
            let _ = fs::remove_dir_all(&file);
        });
    }

    #[test]
    fn persists_tasks_series_merge_tasks_and_announcements_and_recovers_corrupt_files() {
        let (directory, file) = fixture("basic");
        let mut store = Store::new();
        store.init(&file, None, None, None).unwrap();
        store.save_tasks(&json!([{"id": "t1"}])).unwrap();
        store.save_series(&json!([{"series_id": "s1"}])).unwrap();
        store.save_merge_tasks(&json!([{"id": "m1"}])).unwrap();
        store
            .save_announcement_state(&json!({"seenUrgentIds": ["a"]}))
            .unwrap();
        let mut reopened = Store::new();
        reopened.init(&file, None, None, None).unwrap();
        assert_eq!(reopened.get_tasks().unwrap()[0]["id"], "t1");
        assert_eq!(reopened.get_series().unwrap()[0]["series_id"], "s1");
        assert_eq!(reopened.get_merge_tasks().unwrap()[0]["id"], "m1");
        assert_eq!(
            reopened.get_announcement_state().unwrap()["seenUrgentIds"][0],
            "a"
        );

        let corrupt = directory.join("corrupt.json");
        fs::write(&corrupt, "{bad json").unwrap();
        let mut broken = Store::new();
        broken.init(&corrupt, None, None, None).unwrap();
        assert!(broken.has_read_error());
        assert!(broken.save_tasks(&json!([])).is_err());
        assert_eq!(fs::read_to_string(&corrupt).unwrap(), "{bad json");
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn playback_file_is_separate_and_imports_legacy_playback_map() {
        let (directory, file) = fixture("playback");
        fs::write(
            &file,
            serde_json::to_string(&json!({
                "settings": {"root": "/d"},
                "tasks": [],
                "playback": {"s1": {"vid_index": 2, "currentTime": 12.5, "updatedAt": 5}}
            }))
            .unwrap(),
        )
        .unwrap();
        let mut store = Store::new();
        store.init(&file, None, None, None).unwrap();
        let playback = store.get_playback().unwrap();
        assert_eq!(playback["s1"]["vid_index"], 2);
        assert!(file.with_file_name("data.playback.json").exists());
        let raw_main = serde_json::from_str::<Value>(&fs::read_to_string(&file).unwrap()).unwrap();
        assert!(raw_main.get("playback").is_none());

        store
            .update_playback(|map| {
                map["s1"]["currentTime"] = json!(42.5);
            })
            .unwrap();
        let mut reopened = Store::new();
        reopened.init(&file, None, None, None).unwrap();
        assert_eq!(reopened.get_playback().unwrap()["s1"]["currentTime"], 42.5);
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn oversized_store_compacts_old_series_episodes_before_failing() {
        let (directory, file) = fixture("compact");
        let episodes: Vec<Value> = (0..50)
            .map(|i| json!({"vid_index": i, "title": "x".repeat(20)}))
            .collect();
        let settings = json!({"root": "/d"});
        fs::write(
            &file,
            serde_json::to_string(&json!({
                "settings": settings,
                "tasks": [],
                "series": [{"series_id": "s1", "updatedAt": 1, "total": 50, "episodes": episodes}]
            }))
            .unwrap(),
        )
        .unwrap();
        // Shrink maxBytes so the episodes must be compacted to fit.
        let mut store = Store::new();
        store.init(&file, None, Some(2048), None).unwrap();
        let series = store.get_series().unwrap();
        assert_eq!(series[0]["episodes"].as_array().unwrap().len(), 0);
        assert_eq!(series[0]["total"], 50);
        let _ = fs::remove_dir_all(directory);
    }
}
