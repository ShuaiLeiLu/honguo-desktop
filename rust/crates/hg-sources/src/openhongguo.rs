//! Openhongguo anonymous source compatible with the Node wrapper of the Go SDK
//! (`openhongguo`), `src/native/openhongguo-source.js` and
//! `internal/protocol` / `sdk` of the reference Go implementation.

use crate::cover::normalize_cover_url;
use crate::ohg_sign as sign;
use crate::transport::{HttpTransport, SystemTransport};
use crate::web_guard::is_public_media_url;
use base64::Engine;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::{Compression, GzBuilder};
use hg_net::http::{HttpRequest, HttpResponse};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

impl<T: HttpTransport + ?Sized> HttpTransport for &T {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
        (**self).send(request)
    }
}

// ---------------------------------------------------------------------------
// Protocol constants
// ---------------------------------------------------------------------------

pub const PACKAGE: &str = "com.phoenix.read";
pub const VERSION_NAME: &str = "7.3.9.32";
pub const VERSION_CODE: &str = "73932";
pub const AID: &str = "8662";
pub const APP_NAME: &str = "novelread";
pub const DEVICE_PLATFORM: &str = "android";
pub const API_HOST: &str = "api5-normal-sinfonlinea.fqnovel.com";
pub const REGISTER_HOST: &str = "log5-applog-lq.fqnovel.com";
pub const DISTRIBUTION_HOST: &str = API_HOST;
pub const PATH_DISCOVER: &str = "/reading/bookapi/bookmall/tab/v";
pub const PATH_CELL_CHANGE: &str = "/reading/bookapi/bookmall/cell/change/v";
pub const PATH_SEARCH: &str = "/reading/bookapi/search/tab/v";
pub const PATH_SERIES: &str = "/novel/player/video_detail/v1/";
pub const PATH_SERIES_BATCH: &str = "/novel/player/multi_video_detail/player/v1";
pub const PATH_PLAYBACK: &str = "/novel/player/video_model/v1/";
pub const PATH_PLAYBACK_V5: &str = "/novel/player/multi_video_model/player/v1";
pub const PATH_ALBUM: &str = "/novel/player/album_detail/v1/";
pub const PATH_REGISTER: &str = "/service/2/device_register/";
pub const PATH_SUGGEST: &str = "/reading/bookapi/search/suggest/v1/";
pub const PATH_CUE: &str = "/reading/bookapi/search/cue/v1/";
pub const SEARCH_TAB_SHORT_PLAY: &str = "11";
pub const SEARCH_TAB_SERIES_VIDEO: &str = "29";
pub const SEARCH_TAB_PUGC_VIDEO: &str = "30";
pub const SEARCH_TAB_DISCUSSION: &str = "31";
pub const SEARCH_TAB_COMMON: &str = "1";
pub const SEARCH_TAB_HG_USER: &str = "27";
pub const SEARCH_TAB_VOICE: &str = "2";
pub const SEARCH_SOURCE_HOME: &str = "1";
pub const SEARCH_TAB_NAME: &str = "feed";
pub const PLAYBACK_VERSION_CODE: &str = "74332";
pub const PLAYBACK_VERSION_NAME: &str = "7.4.3.32";
pub const SERIES_BATCH_SIZE: usize = 10;
pub const MAX_BODY_BYTES: usize = 8 << 20;
pub const DEFAULT_TIMEOUT_MS: u64 = 15_000;
pub const ANONYMOUS_LIMIT_COOLDOWN_MS: i64 = 60_000;
pub const DEFAULT_SEARCH_TIMEOUT_MS: i64 = 15_000;
pub const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
pub const CREDENTIAL_HEADER_NAMES: [&str; 3] = ["Authorization", "X-Tt-Token", "Openid"];
pub const SEARCH_FILTERS: [&str; 5] = [
    "content_type_short_play",
    "content_type_dynamic_comic",
    "content_type_ai_dynamic_comic",
    "content_type_long_video",
    "search_range_unread",
];

pub fn system_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OhgError {
    pub code: String,
    pub message: String,
    pub cooldown: bool,
    pub quality: Option<String>,
    pub retryable: bool,
    pub retry_after_ms: i64,
    pub http_status: u16,
    pub api_code: Option<i64>,
    pub api_message: Option<String>,
    pub kind: String,
}

pub type OpenhongguoError = OhgError;

impl OhgError {
    pub fn new(code: &str, message: &str) -> Self {
        Self {
            code: code.to_string(),
            message: message.to_string(),
            ..Self::default()
        }
    }

    pub fn with_cooldown(mut self) -> Self {
        self.cooldown = true;
        self
    }

    pub fn with_quality(mut self, quality: &str) -> Self {
        self.quality = Some(quality.to_string());
        self
    }

    pub fn invalid_response(message: &str) -> Self {
        Self::new("INVALID_RESPONSE", message)
    }

    pub fn invalid_options(message: &str) -> Self {
        Self::new("INVALID_OPTIONS", message)
    }

    pub fn is_device_rejected(&self) -> bool {
        self.code == "DEVICE_REJECTED"
    }

    pub fn is_anonymous_limited(&self) -> bool {
        self.code == "ANONYMOUS_LIMITED"
    }

    pub fn is_end_of_list(&self) -> bool {
        self.code == "END_OF_LIST"
    }

    pub fn is_rate_limited(&self) -> bool {
        self.code == "RATE_LIMITED"
    }

    pub fn is_auth_required(&self) -> bool {
        self.code == "AUTHENTICATION_REQUIRED"
    }

    pub fn is_drm_protected(&self) -> bool {
        self.code == "DRM_PROTECTED"
    }

    pub fn is_not_protected(&self) -> bool {
        self.code == "NOT_PROTECTED"
    }
}

impl std::fmt::Display for OhgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OhgError {}

impl Deref for OhgError {
    type Target = str;
    fn deref(&self) -> &str {
        &self.message
    }
}

fn error_kind_string(kind: &str) -> &str {
    kind
}

fn classify(code: i64, message: &str) -> &'static str {
    match code {
        0 => "unknown",
        101 => "end_of_list",
        100 | 101143 | 101144 | 1000003 => "rate_limited",
        101108 | 101123 | 4001 | 101009 => "auth",
        101104 | 101109 | 101121 | 101137 | 101145 | 101115 => "content_gone",
        100103 | 4000 | 101142 | 110 => "param",
        111 => "challenge",
        112 => "client_rejected",
        101101 | 101102 | 101103 | 101105 | 101106 | 101107 | 101110 | 101111 | 101112 | 101113
        | 101114 | 101116 | 101117 | 101118 | 101119 | 101120 | 101122 | 101124 | 101130
        | 101131 | 101132 | 101133 | 101134 | 101135 | 101136 | 101138 | 101139 | 101140
        | 101141 | 101146 | 101147 | 101148 | 101149 => "content_gone",
        _ => {
            if (101000..101200).contains(&code) {
                return "content_gone";
            }
            let trimmed = message.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("success") {
                return "unknown";
            }
            let lower = trimmed.to_lowercase();
            for kw in ["登录", "login", "sign in"] {
                if lower.contains(kw) {
                    return "auth";
                }
            }
            for kw in ["频繁", "限流", "too many", "frequent", "rate limit"] {
                if lower.contains(kw) {
                    return "rate_limited";
                }
            }
            for kw in [
                "下架",
                "不存在",
                "已删除",
                "removed",
                "not exist",
                "unavailable",
            ] {
                if lower.contains(kw) {
                    return "content_gone";
                }
            }
            "unknown"
        }
    }
}

fn code_name(code: i64) -> &'static str {
    match code {
        0 => "SUCCESS",
        100 => "FAST_REJECT",
        101 => "ALL_CONTENT_SHOWN",
        110 => "ILLEGAL_ACCESS",
        111 => "HIT_VERIFY_CODE",
        112 => "APP_REJECT",
        4000 => "PARAM_INVALID",
        4001 => "USER_NOT_LOGIN",
        100103 => "PARAM_INVALID",
        101009 => "USER_NO_PERMISSION",
        101104 => "BOOK_NOT_EXIST_ERROR",
        101108 => "USER_NOT_LOGIN",
        101109 => "BOOK_REMOVE",
        101115 => "PERMISSION_NOT_SATISFIED",
        101121 => "BOOK_FULLLY_REMOVE",
        101123 => "NOT_AUTHORIZED",
        101137 => "CONTENT_VERIFYING",
        101141 => "VIDEO_NO_PERMISSION",
        101142 => "USER_INPUT_INVALID",
        101143 => "FREQUENCY_BLOCK",
        101144 => "HIT_SHARK_RULE",
        101145 => "BOOK_NOT_EXIST_OVERSEA",
        _ => "",
    }
}

fn kind_to_code(kind: &str) -> &'static str {
    match kind {
        "auth" => "AUTHENTICATION_REQUIRED",
        "rate_limited" => "RATE_LIMITED",
        "content_gone" => "CONTENT_UNAVAILABLE",
        "param" => "PARAM_INVALID",
        "challenge" => "CHALLENGE_REQUIRED",
        "device_rejected" => "DEVICE_REJECTED",
        "end_of_list" => "END_OF_LIST",
        _ => "UNKNOWN",
    }
}

fn auth_code(code: &str, message: &str) -> bool {
    if matches!(code, "auth_required" | "401" | "403") {
        return true;
    }
    if let Ok(n) = code.parse::<i64>() {
        if n == 401 || n == 403 {
            return true;
        }
    }
    let lower = message.to_lowercase();
    message.contains("登录")
        || lower.contains("login required")
        || lower.contains("authentication required")
}

fn ban_window(message: &str) -> Option<(i64, i64)> {
    let trimmed = message.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let value: Value = serde_json::from_str(trimmed).ok()?;
    let min = flex_i64(value.get("minBanTime"));
    let max = flex_i64(value.get("maxBanTime"));
    if min <= 0 && max <= 0 {
        return None;
    }
    Some((min, max))
}

fn retry_after_ms(err: &OhgError, fallback_ms: i64) -> i64 {
    let message = err.api_message.as_deref().unwrap_or(&err.message);
    if let Some((min, max)) = ban_window(message) {
        if max > min && min > 0 {
            return (min + (max - min) / 2).saturating_mul(1000);
        }
        if max > 0 {
            return max.saturating_mul(1000);
        }
        if min > 0 {
            return min.saturating_mul(1000);
        }
    }
    fallback_ms
}

fn redacted_url(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(u) if !u.host_str().unwrap_or("").is_empty() => {
            format!(
                "{}://{}{}",
                u.scheme(),
                u.host_str().unwrap_or(""),
                u.path()
            )
        }
        _ => "[invalid URL]".into(),
    }
}

fn base64_standard_encode(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn base64_standard_decode(text: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Device and profile
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Device {
    pub brand: String,
    pub model: String,
    pub os_version: String,
    pub os_api: i64,
    pub build: String,
    pub resolution: String,
    pub dpi: i64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub pad: bool,
    pub channel: String,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Default for Device {
    fn default() -> Self {
        Self {
            brand: "Xiaomi".into(),
            model: "23127PN0CC".into(),
            os_version: "14".into(),
            os_api: 34,
            build: "UKQ1.230804.001".into(),
            resolution: "1200*2670".into(),
            dpi: 460,
            pad: false,
            channel: "xiaomi_8662_64".into(),
        }
    }
}

pub fn default_device() -> Device {
    Device::default()
}

impl Device {
    pub fn or_default(mut self) -> Self {
        let def = Device::default();
        if self.brand.is_empty() {
            self.brand = def.brand;
        }
        if self.model.is_empty() {
            self.model = def.model;
        }
        if self.os_version.is_empty() {
            self.os_version = def.os_version;
        }
        if self.os_api == 0 {
            self.os_api = def.os_api;
        }
        if self.build.is_empty() {
            self.build = def.build;
        }
        if self.resolution.is_empty() {
            self.resolution = def.resolution;
        }
        if self.dpi == 0 {
            self.dpi = def.dpi;
        }
        if self.channel.is_empty() {
            self.channel = def.channel;
        }
        self
    }

    pub fn validate(&self) -> Result<(), String> {
        for (name, value) in [
            ("brand", &self.brand),
            ("model", &self.model),
            ("os_version", &self.os_version),
            ("build", &self.build),
            ("resolution", &self.resolution),
            ("channel", &self.channel),
        ] {
            if value.chars().count() > 64 || value.chars().any(|c| ";()\r\n\t".contains(c)) {
                return Err(format!("device {name} {value:?} is not usable"));
            }
        }
        if self.os_api < 0 || self.dpi < 0 {
            return Err("device os_api and dpi must be positive".into());
        }
        if !self.resolution.is_empty() {
            let Some((h, w)) = self.resolution.split_once('*') else {
                return Err(format!(
                    "device resolution {:?} is not height*width",
                    self.resolution
                ));
            };
            let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            if !digits(h) || !digits(w) {
                return Err(format!(
                    "device resolution {:?} is not height*width",
                    self.resolution
                ));
            }
        }
        Ok(())
    }
}

pub fn user_agent(device: &Device) -> String {
    let d = device.clone().or_default();
    format!(
        "{PACKAGE}/{VERSION_CODE} (Linux; U; Android {}; zh_CN; {}; Build/{}; Cronet/TTNetVersion:8d40f833 2026-03-03 QuicVersion:21ac1950 2025-11-18)",
        d.os_version, d.model, d.build
    )
}

pub fn playback_user_agent(device: &Device) -> String {
    let d = device.clone().or_default();
    format!(
        "{PACKAGE}/{PLAYBACK_VERSION_CODE} (Linux; U; Android {}; zh_CN; {}; Build/{}; Cronet/TTNetVersion:8d40f833 2026-03-03 QuicVersion:21ac1950 2025-11-18)",
        d.os_version, d.model, d.build
    )
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DeviceProfile {
    pub cdid: String,
    pub openudid: String,
    pub clientudid: String,
    pub oaid_id: String,
    pub req_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device_id_str: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub install_id_str: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ttreq: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub store_region: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub store_region_src: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<Device>,
}

impl Default for DeviceProfile {
    fn default() -> Self {
        Self {
            cdid: String::new(),
            openudid: String::new(),
            clientudid: String::new(),
            oaid_id: String::new(),
            req_id: String::new(),
            device_id_str: String::new(),
            install_id_str: String::new(),
            device_token: String::new(),
            ttreq: String::new(),
            store_region: String::new(),
            store_region_src: String::new(),
            created_at: String::new(),
            device: None,
        }
    }
}

fn uuid_from_bytes(bytes: &[u8]) -> String {
    let mut id = [0u8; 16];
    let n = bytes.len().min(16);
    id[..n].copy_from_slice(&bytes[..n]);
    id[6] = (id[6] & 0x0f) | 0x40;
    id[8] = (id[8] & 0x3f) | 0x80;
    let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn format_rfc3339_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86400);
    let sod = secs.rem_euclid(86400);
    let hour = sod / 3600;
    let minute = (sod % 3600) / 60;
    let second = sod % 60;
    // Civil date from days since Unix epoch (Howard Hinnant's algorithm).
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// `NewAnonymousDeviceProfile`: fill a profile from cryptographic entropy.
pub fn new_anonymous_device_profile_from_bytes(
    raw: &[u8],
    created_at_ms: i64,
) -> Result<DeviceProfile, OhgError> {
    if raw.len() < 72 {
        return Err(OhgError::new("UNKNOWN", "not enough entropy bytes"));
    }
    let mut open_udid = String::new();
    for b in &raw[16..24] {
        open_udid.push_str(&format!("{b:02x}"));
    }
    Ok(DeviceProfile {
        cdid: uuid_from_bytes(&raw[0..16]),
        openudid: open_udid,
        clientudid: uuid_from_bytes(&raw[24..40]),
        oaid_id: uuid_from_bytes(&raw[40..56]),
        req_id: uuid_from_bytes(&raw[56..72]),
        created_at: format_rfc3339_ms(created_at_ms),
        ..DeviceProfile::default()
    })
}

pub fn new_anonymous_device_profile(now_ms: i64) -> Result<DeviceProfile, OhgError> {
    use rand::RngCore;
    let mut raw = [0u8; 72];
    rand::thread_rng().fill_bytes(&mut raw);
    new_anonymous_device_profile_from_bytes(&raw, now_ms)
}

pub trait ProfileStore: Send + Sync {
    fn load(&self) -> Result<Option<DeviceProfile>, OhgError>;
    fn save(&self, profile: &DeviceProfile) -> Result<(), OhgError>;
    fn reset(&self) -> Result<(), OhgError>;
}

pub struct MemoryProfileStore {
    inner: Mutex<Option<DeviceProfile>>,
}

impl MemoryProfileStore {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(None),
        }
    }

    pub fn snapshot(&self) -> Option<DeviceProfile> {
        self.inner.lock().unwrap().clone()
    }
}

impl Default for MemoryProfileStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ProfileStore for MemoryProfileStore {
    fn load(&self) -> Result<Option<DeviceProfile>, OhgError> {
        Ok(self.inner.lock().unwrap().clone())
    }

    fn save(&self, profile: &DeviceProfile) -> Result<(), OhgError> {
        *self.inner.lock().unwrap() = Some(profile.clone());
        Ok(())
    }

    fn reset(&self) -> Result<(), OhgError> {
        *self.inner.lock().unwrap() = None;
        Ok(())
    }
}

pub struct FileProfileStore {
    path: PathBuf,
}

impl FileProfileStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl ProfileStore for FileProfileStore {
    fn load(&self) -> Result<Option<DeviceProfile>, OhgError> {
        match std::fs::read(&self.path) {
            Ok(raw) => {
                let profile: DeviceProfile = serde_json::from_slice(&raw).map_err(|e| {
                    OhgError::new(
                        "INVALID_RESPONSE",
                        &format!("profile is not valid JSON: {e}"),
                    )
                })?;
                Ok(Some(profile))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(OhgError::new("PROFILE_ERROR", &error.to_string())),
        }
    }

    fn save(&self, profile: &DeviceProfile) -> Result<(), OhgError> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| OhgError::new("PROFILE_ERROR", &e.to_string()))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ =
                        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
                }
            }
        }
        let tmp = format!("{}.{}.tmp", self.path.display(), std::process::id());
        let raw = serde_json::to_vec(profile)
            .map_err(|e| OhgError::new("PROFILE_ERROR", &e.to_string()))?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&tmp)
            .map_err(|e| OhgError::new("PROFILE_ERROR", &e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
        }
        file.write_all(&raw)
            .map_err(|e| OhgError::new("PROFILE_ERROR", &e.to_string()))?;
        file.sync_all().ok();
        drop(file);
        if let Err(error) = std::fs::rename(&tmp, &self.path) {
            if self.path.exists() {
                let _ = std::fs::remove_file(&self.path);
                if std::fs::rename(&tmp, &self.path).is_ok() {
                    return Ok(());
                }
            }
            let _ = std::fs::remove_file(&tmp);
            return Err(OhgError::new("PROFILE_ERROR", &error.to_string()));
        }
        Ok(())
    }

    fn reset(&self) -> Result<(), OhgError> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(OhgError::new("PROFILE_ERROR", &error.to_string())),
        }
    }
}

pub fn default_profile_path() -> PathBuf {
    if let Ok(dir) = std::env::var("OHG_CONFIG_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir).join("anonymous.json");
        }
    }
    let home = std::env::var("HOME").unwrap_or_default();
    if cfg!(target_os = "macos") {
        return PathBuf::from(home).join("Library/Application Support/openhongguo/anonymous.json");
    }
    if cfg!(target_os = "windows") {
        let base = std::env::var("LOCALAPPDATA")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{home}/AppData/Local"));
        return PathBuf::from(base).join("openhongguo/anonymous.json");
    }
    let base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{home}/.config"));
    PathBuf::from(base).join("openhongguo/anonymous.json")
}

// ---------------------------------------------------------------------------
// JSON flex helpers
// ---------------------------------------------------------------------------

fn is_null(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null))
}

fn flex_string(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
    }
}

fn string_field(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn flex_i64(value: Option<&Value>) -> i64 {
    match value {
        None | Some(Value::Null) => 0,
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|v| v as i64))
            .unwrap_or(0),
        Some(Value::Bool(b)) => {
            if *b {
                1
            } else {
                0
            }
        }
        _ => 0,
    }
}

fn flex_int(value: Option<&Value>) -> i64 {
    flex_i64(value)
}

fn bool_field(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)))
}

fn first_non_empty(values: &[&str]) -> String {
    for value in values {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    String::new()
}

fn url_lifetime(raw: &str) -> Option<i64> {
    let parsed = url::Url::parse(raw).ok()?;
    let raw_val = parsed
        .query_pairs()
        .find(|(k, _)| k == "x-expires")
        .map(|(_, v)| v.to_string())?;
    let secs = raw_val.parse::<i64>().ok()?;
    if secs > 0 {
        Some(secs)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Model types
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SeriesSummary {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cover_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_expires_at: Option<i64>,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub episode_count: i64,
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct InfoRow {
    pub kind: i64,
    pub text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub schema: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Novel {
    pub book_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub short_title: String,
    pub status: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub reads: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cover_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_expires_at: Option<i64>,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub show_at_episode: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Series {
    #[serde(flatten)]
    pub summary: SeriesSummary,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub status: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub pay_type: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub content_type: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub platform: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub heat: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub play_count: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub follow_count: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub digg_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub right_text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subtitles: Vec<String>,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub age_gate: i64,
    pub is_multi_season: bool,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub season_index: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub related_album_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub related_novel_book_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub novel: Option<Novel>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<InfoRow>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Episode {
    pub id: String,
    pub series_id: String,
    pub number: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip)]
    pub duration_seconds: i64,
    pub playable: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub vertical: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub is_new: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cover_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_expires_at: Option<i64>,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub content_type: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub comment_count: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub digg_count: i64,
}

impl Episode {
    pub fn to_value(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("id".into(), json!(self.id));
        obj.insert("series_id".into(), json!(self.series_id));
        obj.insert("number".into(), json!(self.number));
        if !self.title.is_empty() {
            obj.insert("title".into(), json!(self.title));
        }
        obj.insert("playable".into(), json!(self.playable));
        if self.vertical {
            obj.insert("vertical".into(), json!(true));
        }
        if self.is_new {
            obj.insert("is_new".into(), json!(true));
        }
        if !self.cover_url.is_empty() {
            obj.insert("cover_url".into(), json!(self.cover_url));
        }
        if let Some(v) = self.cover_expires_at {
            obj.insert("cover_expires_at".into(), json!(v));
        }
        if self.content_type != 0 {
            obj.insert("content_type".into(), json!(self.content_type));
        }
        if self.comment_count != 0 {
            obj.insert("comment_count".into(), json!(self.comment_count));
        }
        if self.digg_count != 0 {
            obj.insert("digg_count".into(), json!(self.digg_count));
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SeriesDetail {
    pub series: Series,
    pub episodes: Vec<Episode>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Page {
    pub items: Vec<SeriesSummary>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cursor: String,
    pub has_more: bool,
}

impl Page {
    pub fn to_value(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert(
            "items".into(),
            Value::Array(
                self.items
                    .iter()
                    .map(|item| serde_json::to_value(item).unwrap_or(Value::Null))
                    .collect(),
            ),
        );
        if !self.cursor.is_empty() {
            obj.insert("cursor".into(), json!(self.cursor));
        }
        obj.insert("has_more".into(), json!(self.has_more));
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Stream {
    pub definition: String,
    pub quality: String,
    pub codec: String,
    pub width: i64,
    pub height: i64,
    pub bitrate: i64,
    pub size: i64,
    pub url: String,
    pub backup_url: String,
    pub hls: bool,
    pub dash: bool,
    pub protected: bool,
    pub encryption: String,
}

impl Stream {
    pub fn to_value(&self) -> Value {
        let mut obj = serde_json::Map::new();
        if !self.definition.is_empty() {
            obj.insert("definition".into(), json!(self.definition));
        }
        if !self.quality.is_empty() {
            obj.insert("quality".into(), json!(self.quality));
        }
        if !self.codec.is_empty() {
            obj.insert("codec".into(), json!(self.codec));
        }
        if self.width != 0 {
            obj.insert("width".into(), json!(self.width));
        }
        if self.height != 0 {
            obj.insert("height".into(), json!(self.height));
        }
        if self.bitrate != 0 {
            obj.insert("bitrate".into(), json!(self.bitrate));
        }
        if self.size != 0 {
            obj.insert("size".into(), json!(self.size));
        }
        if !self.url.is_empty() {
            obj.insert("url".into(), json!(self.url));
        }
        if !self.backup_url.is_empty() {
            obj.insert("backup_url".into(), json!(self.backup_url));
        }
        if self.hls {
            obj.insert("hls".into(), json!(true));
        }
        if self.dash {
            obj.insert("dash".into(), json!(true));
        }
        obj.insert("protected".into(), json!(self.protected));
        if !self.encryption.is_empty() {
            obj.insert("encryption".into(), json!(self.encryption));
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Playback {
    pub episode_id: String,
    pub video_id: String,
    pub media_type: String,
    pub duration_seconds: i64,
    pub expires_at: i64,
    pub protected: bool,
    pub streams: Vec<Stream>,
    pub audio_url: String,
    pub key_material: String,
}

impl Playback {
    pub fn to_value(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("episode_id".into(), json!(self.episode_id));
        if !self.video_id.is_empty() {
            obj.insert("video_id".into(), json!(self.video_id));
        }
        if !self.media_type.is_empty() {
            obj.insert("media_type".into(), json!(self.media_type));
        }
        if self.duration_seconds != 0 {
            obj.insert("duration_seconds".into(), json!(self.duration_seconds));
        }
        if self.expires_at != 0 {
            obj.insert("expires_at".into(), json!(self.expires_at));
        }
        obj.insert("protected".into(), json!(self.protected));
        obj.insert(
            "streams".into(),
            Value::Array(self.streams.iter().map(|s| s.to_value()).collect()),
        );
        if !self.audio_url.is_empty() {
            obj.insert("audio_url".into(), json!(self.audio_url));
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ContentKey {
    pub key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub version: String,
}

#[derive(Clone, Debug, Default)]
pub struct PlaybackResult {
    pub playback: Playback,
    pub content_key: Option<ContentKey>,
    pub content_key_error: Option<OhgError>,
}

impl PlaybackResult {
    pub fn to_value(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("playback".into(), self.playback.to_value());
        if let Some(key) = &self.content_key {
            obj.insert(
                "contentKey".into(),
                serde_json::to_value(key).unwrap_or(Value::Null),
            );
        }
        if let Some(err) = &self.content_key_error {
            obj.insert(
                "contentKeyError".into(),
                json!({"code": err.code, "message": err.message}),
            );
        }
        Value::Object(obj)
    }
}

// ---------------------------------------------------------------------------
// Registration body and tt-data envelope
// ---------------------------------------------------------------------------

const TT_ENCRYPT_CONSTANT: &str = "4dd4c2e6b83162090e52b3c7a6733ba41cb2462b829ab58a196b39db57177524f49baf7f08e8d68d26a72e37c1a95a2f1f05a51892aef2949732b62a38aadd58";
const TT_ENCRYPT_PREFIX: &str = "3176c9b6d71579d7e82179c9e7cbde787b54d541bad3b15f2e8fed92293fa25a";

pub fn tt_encrypt(input: &[u8]) -> Result<Vec<u8>, OhgError> {
    use sha2::{Digest, Sha512};
    let prefix =
        sign::hex_decode(TT_ENCRYPT_PREFIX).map_err(|e| OhgError::new("SIGNER_UNAVAILABLE", &e))?;
    let constant = sign::hex_decode(TT_ENCRYPT_CONSTANT)
        .map_err(|e| OhgError::new("SIGNER_UNAVAILABLE", &e))?;
    let prefix_hash = Sha512::digest(&prefix);
    let mut key_input = prefix_hash.to_vec();
    key_input.extend_from_slice(&constant);
    let key_iv = Sha512::digest(&key_input);
    let digest = Sha512::digest(input);
    let mut plain = Vec::with_capacity(digest.len() + input.len() + 16);
    plain.extend_from_slice(&digest);
    plain.extend_from_slice(input);
    let padding = 16 - plain.len() % 16;
    plain.extend(std::iter::repeat(padding as u8).take(padding));
    let encrypted = sign::aes128_cbc_encrypt(&key_iv[..16], &key_iv[16..32], &plain);
    let mut out = vec![0x74, 0x63, 0x05, 0x10, 0x00, 0x00];
    out.extend_from_slice(&prefix);
    out.extend_from_slice(&encrypted);
    Ok(out)
}

pub fn content_md5(body: &[u8]) -> String {
    sign::hex_encode(&sign::md5_raw(body)).to_uppercase()
}

fn bootstrap_oaid(id: &str, issued_at_ms: i64) -> String {
    // Go map[string]any marshals object keys in lexical order.
    format!(
        "{{\"hw_id_version_code\":\"0\",\"id\":{},\"is_track_limited\":\"false\",\"query_times\":\"1\",\"req_id\":{},\"take_ms\":\"6\",\"time\":{}}}",
        serde_json::to_string(id).unwrap_or_else(|_| "\"\"".into()),
        serde_json::to_string(id).unwrap_or_else(|_| "\"\"".into()),
        serde_json::to_string(&issued_at_ms.to_string()).unwrap_or_else(|_| "\"\"".into()),
    )
}

const BOOTSTRAP_HEADER_ORDER: [&str; 36] = [
    "display_name",
    "update_version_code",
    "manifest_version_code",
    "app_version_minor",
    "aid",
    "channel",
    "package",
    "app_version",
    "version_code",
    "os",
    "os_version",
    "os_api",
    "device_model",
    "device_brand",
    "device_manufacturer",
    "cpu_abi",
    "language",
    "timezone",
    "access",
    "region",
    "tz_name",
    "tz_offset",
    "cdid",
    "openudid",
    "clientudid",
    "ipv6_list",
    "sim_serial_number",
    "oaid",
    "oaid_may_support",
    "req_id",
    "device_platform",
    "guest_mode",
    "is_system_app",
    "sdk_flavor",
    "device_id",
    "install_id",
];

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
}

pub fn build_bootstrap_plaintext(
    profile: &DeviceProfile,
    generated_at_ms: i64,
) -> Result<Vec<u8>, OhgError> {
    let device = profile.device.clone().unwrap_or_default().or_default();
    let fields: BTreeMap<&str, String> = BTreeMap::from([
        ("display_name", json_string("红果免费短剧")),
        ("update_version_code", "73932".into()),
        ("manifest_version_code", "73932".into()),
        ("app_version_minor", json_string(VERSION_NAME)),
        ("aid", "8662".into()),
        ("channel", json_string(&device.channel)),
        ("package", json_string(PACKAGE)),
        ("app_version", json_string(VERSION_NAME)),
        ("version_code", "73932".into()),
        ("os", json_string("Android")),
        ("os_version", json_string(&device.os_version)),
        ("os_api", device.os_api.to_string()),
        ("device_model", json_string(&device.model)),
        ("device_brand", json_string(&device.brand)),
        ("device_manufacturer", json_string(&device.brand)),
        ("cpu_abi", json_string("arm64-v8a")),
        ("language", json_string("zh")),
        ("timezone", "8".into()),
        ("access", json_string("wifi")),
        ("region", json_string("CN")),
        ("tz_name", json_string("Asia/Shanghai")),
        ("tz_offset", "28800".into()),
        ("cdid", json_string(&profile.cdid)),
        ("openudid", json_string(&profile.openudid)),
        ("clientudid", json_string(&profile.clientudid)),
        ("ipv6_list", "[]".into()),
        ("sim_serial_number", "[]".into()),
        (
            "oaid",
            bootstrap_oaid(&profile.oaid_id, generated_at_ms.saturating_sub(200)),
        ),
        ("oaid_may_support", "true".into()),
        ("req_id", json_string(&profile.req_id)),
        ("device_platform", json_string(DEVICE_PLATFORM)),
        ("guest_mode", "0".into()),
        ("is_system_app", "0".into()),
        ("sdk_flavor", json_string("china")),
        ("device_id", json_string("0")),
        ("install_id", json_string("0")),
    ]);
    let mut header = String::from("{");
    let mut first = true;
    for key in BOOTSTRAP_HEADER_ORDER {
        if let Some(value) = fields.get(key) {
            if !first {
                header.push(',');
            }
            first = false;
            header.push_str(&json_string(key));
            header.push(':');
            header.push_str(value);
        }
    }
    for (key, value) in &fields {
        if !BOOTSTRAP_HEADER_ORDER.contains(key) {
            if !first {
                header.push(',');
            }
            first = false;
            header.push_str(&json_string(key));
            header.push(':');
            header.push_str(value);
        }
    }
    header.push('}');
    let text = format!(
        "{{\"magic_tag\":\"ss_app_log\",\"header\":{},\"_gen_time\":{}}}",
        header, generated_at_ms
    );
    Ok(text.into_bytes())
}

pub fn build_register_body(
    profile: &DeviceProfile,
    generated_at_ms: i64,
) -> Result<Vec<u8>, OhgError> {
    let plain = build_bootstrap_plaintext(profile, generated_at_ms)?;
    let mut writer = GzBuilder::new()
        .mtime((generated_at_ms / 1000).max(0) as u32)
        .operating_system(255)
        .write(Vec::new(), Compression::default());
    writer
        .write_all(&plain)
        .map_err(|e| OhgError::new("SIGNER_UNAVAILABLE", &e.to_string()))?;
    let gz = writer
        .finish()
        .map_err(|e| OhgError::new("SIGNER_UNAVAILABLE", &e.to_string()))?;
    tt_encrypt(&gz)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RegisterResult {
    #[serde(skip)]
    pub device_id: String,
    #[serde(skip)]
    pub install_id: String,
    #[serde(skip)]
    pub new_user: i64,
}

pub fn parse_register(raw: &[u8]) -> Result<RegisterResult, OhgError> {
    let value: Value =
        serde_json::from_slice(raw).map_err(|e| OhgError::new("UNKNOWN", &e.to_string()))?;
    let id = flex_string(value.get("device_id_str"));
    let install = flex_string(value.get("install_id_str"));
    if id.is_empty() || id == "0" || install.is_empty() || install == "0" {
        return Err(OhgError::new(
            "UNKNOWN",
            "anonymous registration returned no guest identity",
        ));
    }
    Ok(RegisterResult {
        device_id: id,
        install_id: install,
        new_user: flex_int(value.get("new_user")),
    })
}

// ---------------------------------------------------------------------------
// Protocol request pairs and bodies
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct SearchIdentity {
    pub device_id: String,
    pub install_id: String,
    pub cdid: String,
    pub openudid: String,
    pub device: Device,
}

pub fn device_query_pairs(id: &SearchIdentity) -> Vec<(String, String)> {
    let d = id.device.clone().or_default();
    let (kind, pad) = if d.pad { ("pad", "1") } else { ("phone", "0") };
    let mut pairs = vec![
        ("iid".to_string(), id.install_id.clone()),
        ("device_id".to_string(), id.device_id.clone()),
        ("ac".to_string(), "wifi".to_string()),
        ("channel".to_string(), d.channel.clone()),
        ("aid".to_string(), AID.to_string()),
        ("app_name".to_string(), APP_NAME.to_string()),
        ("cdid".to_string(), id.cdid.clone()),
        ("version_code".to_string(), VERSION_CODE.to_string()),
        ("version_name".to_string(), VERSION_NAME.to_string()),
        ("device_platform".to_string(), DEVICE_PLATFORM.to_string()),
        ("os".to_string(), "android".to_string()),
        ("ssmix".to_string(), "a".to_string()),
        ("device_type".to_string(), d.model.clone()),
        ("device_brand".to_string(), d.brand.clone()),
        ("language".to_string(), "zh".to_string()),
        ("os_api".to_string(), d.os_api.to_string()),
        ("os_version".to_string(), d.os_version.clone()),
        (
            "manifest_version_code".to_string(),
            VERSION_CODE.to_string(),
        ),
        ("resolution".to_string(), d.resolution.clone()),
        ("dpi".to_string(), d.dpi.to_string()),
        ("update_version_code".to_string(), VERSION_CODE.to_string()),
        ("host_abi".to_string(), "arm64-v8a".to_string()),
        ("dragon_device_type".to_string(), kind.to_string()),
        ("pv_player".to_string(), VERSION_CODE.to_string()),
        ("compliance_status".to_string(), "0".to_string()),
        ("need_personal_recommend".to_string(), "1".to_string()),
        ("player_so_load".to_string(), "1".to_string()),
        ("is_android_pad_screen".to_string(), pad.to_string()),
        ("openudid".to_string(), id.openudid.clone()),
    ];
    pairs
}

pub fn resolve_search_tab(name: &str) -> Result<String, OhgError> {
    match name.trim() {
        "" | "短剧" | "short" | "综合" => Ok(SEARCH_TAB_SHORT_PLAY.to_string()),
        "剧集" => Ok(SEARCH_TAB_SERIES_VIDEO.to_string()),
        "视频" => Ok(SEARCH_TAB_PUGC_VIDEO.to_string()),
        "讨论" => Ok(SEARCH_TAB_DISCUSSION.to_string()),
        "小说" => Ok(SEARCH_TAB_COMMON.to_string()),
        "用户" => Ok(SEARCH_TAB_HG_USER.to_string()),
        "听书" => Ok(SEARCH_TAB_VOICE.to_string()),
        other => Err(OhgError::invalid_options(&format!(
            "unknown search tab {other:?}"
        ))),
    }
}

pub fn search_offset(cursor: &str) -> Result<i64, OhgError> {
    if cursor.trim().is_empty() {
        return Ok(0);
    }
    match cursor.trim().parse::<i64>() {
        Ok(n) if n >= 0 => Ok(n),
        _ => Err(OhgError::invalid_options("search cursor is not verified")),
    }
}

pub fn signed_search_pairs(
    id: &SearchIdentity,
    keyword: &str,
    count: i64,
) -> Vec<(String, String)> {
    signed_search_pairs_for(id, keyword, count, 0, SEARCH_TAB_SHORT_PLAY)
}

pub fn signed_search_pairs_for(
    id: &SearchIdentity,
    keyword: &str,
    count: i64,
    offset: i64,
    tab: &str,
) -> Vec<(String, String)> {
    let count = if count <= 0 { 20 } else { count };
    let offset = if offset < 0 { 0 } else { offset };
    let tab = if tab.is_empty() {
        SEARCH_TAB_SHORT_PLAY
    } else {
        tab
    };
    let mut pairs = device_query_pairs(id);
    pairs.extend([
        ("query".to_string(), keyword.to_string()),
        ("tab_type".to_string(), tab.to_string()),
        ("count".to_string(), count.to_string()),
        ("offset".to_string(), offset.to_string()),
        ("use_correct".to_string(), "true".to_string()),
        ("bookshelf_search_plan".to_string(), "4".to_string()),
        ("search_source".to_string(), SEARCH_SOURCE_HOME.to_string()),
        ("tab_name".to_string(), SEARCH_TAB_NAME.to_string()),
        ("bookstore_tab".to_string(), "16".to_string()),
        ("user_is_login".to_string(), "0".to_string()),
    ]);
    pairs
}

pub fn series_body(series_id: &str) -> Result<Vec<u8>, OhgError> {
    serde_json::to_vec(&json!({
        "series_id": series_id,
        "biz_param": {
            "caller_scene": "single_col",
            "detail_page_version": 0,
            "from_video_id": "",
            "need_all_video_definition": false,
            "need_mp4_align": false,
            "source": 4,
            "video_id_type": 1,
        }
    }))
    .map_err(|e| OhgError::new("INVALID_OPTIONS", &e.to_string()))
}

pub fn series_batch_body(series_ids: &[String]) -> Result<Vec<u8>, OhgError> {
    serde_json::to_vec(&json!({
        "series_id": series_ids.join(","),
        "dr_scene": "player",
        "biz_param": {
            "detail_page_version": 0,
            "need_all_video_definition": false,
            "need_mp4_align": false,
            "source": 7,
            "use_os_player": false,
            "use_server_dns": false,
        }
    }))
    .map_err(|e| OhgError::new("INVALID_OPTIONS", &e.to_string()))
}

pub fn playback_body(episode_id: &str) -> Result<Vec<u8>, OhgError> {
    serde_json::to_vec(&json!({
        "video_id": episode_id,
        "biz_param": {
            "video_id_type": 0,
            "need_all_video_definition": true,
            "video_platform": 3,
        }
    }))
    .map_err(|e| OhgError::new("INVALID_OPTIONS", &e.to_string()))
}

pub fn playback_v5_pairs(id: &SearchIdentity) -> Vec<(String, String)> {
    let d = id.device.clone().or_default();
    let (kind, pad) = if d.pad { ("pad", "1") } else { ("phone", "0") };
    vec![
        ("device_platform".to_string(), DEVICE_PLATFORM.to_string()),
        ("os".to_string(), "android".to_string()),
        ("ssmix".to_string(), "a".to_string()),
        ("_rticket".to_string(), String::new()),
        ("cdid".to_string(), id.cdid.clone()),
        ("channel".to_string(), d.channel.clone()),
        ("aid".to_string(), AID.to_string()),
        ("app_name".to_string(), APP_NAME.to_string()),
        (
            "version_code".to_string(),
            PLAYBACK_VERSION_CODE.to_string(),
        ),
        (
            "version_name".to_string(),
            PLAYBACK_VERSION_NAME.to_string(),
        ),
        (
            "manifest_version_code".to_string(),
            PLAYBACK_VERSION_CODE.to_string(),
        ),
        (
            "update_version_code".to_string(),
            PLAYBACK_VERSION_CODE.to_string(),
        ),
        ("resolution".to_string(), d.resolution.clone()),
        ("dpi".to_string(), d.dpi.to_string()),
        ("device_type".to_string(), d.model.clone()),
        ("device_brand".to_string(), d.brand.clone()),
        ("language".to_string(), "zh".to_string()),
        ("os_api".to_string(), d.os_api.to_string()),
        ("os_version".to_string(), d.os_version.clone()),
        ("ac".to_string(), "wifi".to_string()),
        ("host_abi".to_string(), "arm64-v8a".to_string()),
        ("dragon_device_type".to_string(), kind.to_string()),
        ("pv_player".to_string(), PLAYBACK_VERSION_CODE.to_string()),
        ("compliance_status".to_string(), "0".to_string()),
        ("need_personal_recommend".to_string(), "1".to_string()),
        ("player_so_load".to_string(), "1".to_string()),
        ("is_android_pad_screen".to_string(), pad.to_string()),
        ("iid".to_string(), id.install_id.clone()),
        ("device_id".to_string(), id.device_id.clone()),
    ]
}

pub fn playback_v5_body(episode_id: &str) -> Result<Vec<u8>, OhgError> {
    let payload = serde_json::to_vec(&json!({
        "biz_param": {
            "detail_page_version": 0,
            "device_level": 1,
            "disable_digg_stat": false,
            "disable_video_relate_book": false,
            "need_all_video_definition": true,
            "need_mp4_align": false,
            "use_os_player": false,
            "use_server_dns": false,
            "video_platform": 1024,
        },
        "mixed_video_id_map": {"1004": [episode_id]},
        "dr_scene": "player",
    }))
    .map_err(|e| OhgError::new("INVALID_OPTIONS", &e.to_string()))?;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(&payload)
        .map_err(|e| OhgError::new("INVALID_OPTIONS", &e.to_string()))?;
    encoder
        .finish()
        .map_err(|e| OhgError::new("INVALID_OPTIONS", &e.to_string()))
}

// ---------------------------------------------------------------------------
// Parsing: catalog search
// ---------------------------------------------------------------------------

fn as_array_or_single(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::Object(_)) => vec![value.cloned().unwrap()],
        _ => Vec::new(),
    }
}

pub fn parse_search_tab(raw: &[u8], tab_type: i64) -> Result<Page, OhgError> {
    let value: Value =
        serde_json::from_slice(raw).map_err(|e| OhgError::new("UNKNOWN", &e.to_string()))?;
    let code = flex_string(value.get("code"));
    if !code.is_empty() && code != "0" {
        return Err(OhgError::new("UNKNOWN", &format!("search code {code}")));
    }
    let mut page = Page {
        items: Vec::new(),
        cursor: String::new(),
        has_more: false,
    };
    let Some(tabs) = value.get("search_tabs").and_then(Value::as_array) else {
        return Ok(page);
    };
    for tab in tabs {
        if flex_int(tab.get("tab_type")) != tab_type {
            continue;
        }
        page.has_more = bool_field(tab.get("has_more"));
        let next_offset = flex_int(tab.get("next_offset"));
        if page.has_more {
            page.cursor = next_offset.to_string();
        }
        let Some(rows) = tab.get("data").and_then(Value::as_array) else {
            continue;
        };
        for row in rows {
            for video in as_array_or_single(row.get("video_data")) {
                let detail = video.get("video_detail");
                let title = string_field(detail.and_then(|d| d.get("series_title")))
                    .trim()
                    .to_string();
                let id = flex_string(video.get("series_id"));
                if !id.is_empty() && !title.is_empty() {
                    page.items.push(SeriesSummary {
                        id,
                        title,
                        description: string_field(detail.and_then(|d| d.get("series_intro"))),
                        cover_url: String::new(),
                        cover_expires_at: None,
                        episode_count: flex_int(detail.and_then(|d| d.get("episode_cnt"))),
                    });
                    continue;
                }
                if let Some(cards) = detail
                    .and_then(|d| d.get("video_detail_list"))
                    .and_then(Value::as_array)
                {
                    for card in cards {
                        let mut cid = flex_string(card.get("series_id_str"));
                        if cid.is_empty() {
                            cid = flex_string(card.get("series_id"));
                        }
                        let ctitle = string_field(card.get("series_title")).trim().to_string();
                        if cid.is_empty() || ctitle.is_empty() {
                            continue;
                        }
                        page.items.push(SeriesSummary {
                            id: cid,
                            title: ctitle,
                            description: string_field(card.get("series_intro")),
                            cover_url: string_field(card.get("series_cover")),
                            cover_expires_at: None,
                            episode_count: flex_int(card.get("episode_cnt")),
                        });
                    }
                }
            }
            for book in as_array_or_single(row.get("book_data")) {
                let id = flex_string(book.get("book_id"));
                let title = string_field(book.get("book_name")).trim().to_string();
                if id.is_empty() || title.is_empty() {
                    continue;
                }
                page.items.push(SeriesSummary {
                    id,
                    title,
                    description: string_field(book.get("abstract")).trim().to_string(),
                    cover_url: string_field(book.get("thumb_url")),
                    cover_expires_at: None,
                    episode_count: flex_int(book.get("serial_count")),
                });
            }
            if let Some(users) = row.get("celebrity_user_list").and_then(Value::as_array) {
                for user in users {
                    let id = flex_string(user.get("user_id"));
                    let name = string_field(user.pointer("/base_info/user_name"))
                        .trim()
                        .to_string();
                    if id.is_empty() || name.is_empty() {
                        continue;
                    }
                    page.items.push(SeriesSummary {
                        id,
                        title: name,
                        ..SeriesSummary::default()
                    });
                }
            }
            for post in as_array_or_single(row.get("post_data")) {
                let id = flex_string(post.get("post_id"));
                let title = string_field(post.get("title")).trim().to_string();
                if id.is_empty() || title.is_empty() {
                    continue;
                }
                page.items.push(SeriesSummary {
                    id,
                    title,
                    ..SeriesSummary::default()
                });
            }
        }
    }
    Ok(page)
}

// ---------------------------------------------------------------------------
// Parsing: series and episodes
// ---------------------------------------------------------------------------

pub fn parse_series(raw: &[u8]) -> Result<(Series, Vec<Episode>), OhgError> {
    let value: Value =
        serde_json::from_slice(raw).map_err(|e| OhgError::new("UNKNOWN", &e.to_string()))?;
    let code = flex_string(value.get("code"));
    if !code.is_empty() && code != "0" {
        return Err(OhgError::new("UNKNOWN", &format!("series code {code}")));
    }
    parse_series_payload(value.get("data").unwrap_or(&Value::Null))
}

pub fn parse_series_batch(raw: &[u8]) -> Result<BTreeMap<String, SeriesDetail>, OhgError> {
    let value: Value =
        serde_json::from_slice(raw).map_err(|e| OhgError::new("UNKNOWN", &e.to_string()))?;
    let code = flex_string(value.get("code"));
    if !code.is_empty() && code != "0" {
        return Err(OhgError::new("UNKNOWN", &format!("series code {code}")));
    }
    let mut out = BTreeMap::new();
    if let Some(data) = value.get("data").and_then(Value::as_object) {
        for (key, payload) in data {
            let (series, episodes) = parse_series_payload(payload)
                .map_err(|e| OhgError::new(&e.code, &format!("series {key}: {}", e.message)))?;
            out.insert(series.summary.id.clone(), SeriesDetail { series, episodes });
        }
    }
    Ok(out)
}

fn parse_series_payload(payload: &Value) -> Result<(Series, Vec<Episode>), OhgError> {
    let video_data = payload.get("video_data").cloned().unwrap_or(Value::Null);
    let mut id = flex_string(video_data.get("series_id_str"));
    if id.is_empty() {
        id = flex_string(video_data.get("series_id"));
    }
    let title = string_field(video_data.get("series_title"));
    if id.is_empty() || title.is_empty() {
        return Err(OhgError::new(
            "UNKNOWN",
            "series response missing id or title",
        ));
    }
    let intro = string_field(video_data.get("series_intro"));
    let cover = string_field(video_data.get("series_cover"));
    let rows = video_data
        .get("video_list")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut summary = SeriesSummary {
        id: id.clone(),
        title,
        description: intro.clone(),
        cover_url: cover.clone(),
        cover_expires_at: url_lifetime(&cover),
        episode_count: flex_int(video_data.get("episode_cnt")),
    };
    if summary.episode_count == 0 {
        summary.episode_count = rows.len() as i64;
    }
    let subtitles: Vec<String> = video_data
        .get("series_sub_title_list")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let mut secondary_rows = Vec::new();
    if let Some(infos) = video_data.get("secondary_infos").and_then(Value::as_array) {
        for row in infos {
            let text = string_field(row.get("content")).trim().to_string();
            if text.is_empty() {
                continue;
            }
            secondary_rows.push(InfoRow {
                kind: flex_int(row.get("data_type")),
                text,
                schema: string_field(row.get("schema")).trim().to_string(),
            });
        }
    }
    let novel = payload
        .get("video_relate_book")
        .and_then(|b| b.get("book_info"))
        .and_then(|book| {
            let book_id = flex_string(book.get("book_id"));
            if book_id.is_empty() || book_id == "0" {
                return None;
            }
            let tags = string_field(book.get("tags"))
                .split(',')
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .collect();
            let show_at = payload
                .pointer("/video_relate_book/ShowInEpisodeIndex/0")
                .map(|v| flex_int(Some(v)))
                .unwrap_or(0);
            let status_raw = flex_string(book.get("creation_status"));
            let status = status_raw.parse::<i64>().unwrap_or(-1);
            Some(Novel {
                book_id,
                title: string_field(book.get("book_name")).trim().to_string(),
                short_title: string_field(book.get("book_short_name")).trim().to_string(),
                status,
                tags,
                reads: flex_i64(book.get("read_count")),
                cover_url: string_field(book.get("thumb_url")),
                cover_expires_at: url_lifetime(&string_field(book.get("thumb_url"))),
                show_at_episode: show_at,
            })
        });
    let create_time = flex_i64(video_data.get("create_time"));
    let series = Series {
        summary,
        status: flex_int(video_data.get("series_status")),
        pay_type: flex_int(video_data.pointer("/pay_info/pay_type")),
        content_type: flex_int(video_data.get("content_type")),
        platform: flex_int(video_data.get("video_platform")),
        heat: flex_i64(video_data.get("hot_score")),
        play_count: flex_i64(video_data.get("series_play_cnt")),
        follow_count: flex_i64(video_data.get("followed_cnt")),
        digg_count: flex_i64(video_data.get("digg_cnt")),
        created_at: if create_time > 0 {
            Some(create_time)
        } else {
            None
        },
        right_text: string_field(video_data.get("episode_right_text"))
            .trim()
            .to_string(),
        subtitles,
        age_gate: flex_int(video_data.pointer("/age_gate_info/age_gate")),
        is_multi_season: bool_field(video_data.get("is_multi_season")),
        season_index: flex_int(video_data.get("season_index")),
        related_album_id: flex_string(video_data.get("related_album_id")),
        related_novel_book_id: flex_string(video_data.get("related_novel_book_id")),
        novel,
        rows: secondary_rows,
    };

    let mut shift = 0i64;
    if !rows.is_empty() {
        let mut min = flex_int(rows[0].get("vid_index"));
        for row in &rows[1..] {
            let n = flex_int(row.get("vid_index"));
            if n < min {
                min = n;
            }
        }
        if min == 0 {
            shift = 1;
        }
    }
    let mut shared = String::new();
    let mut shared_title = rows.len() > 1;
    for (i, row) in rows.iter().enumerate() {
        let title = string_field(row.get("title")).trim().to_string();
        if i == 0 {
            shared = title;
            continue;
        }
        if title != shared {
            shared_title = false;
            break;
        }
    }
    let intro_trim = intro.trim();
    let mut episodes = Vec::with_capacity(rows.len());
    for row in &rows {
        let eid = flex_string(row.get("vid"));
        if eid.is_empty() {
            return Err(OhgError::new(
                "UNKNOWN",
                &format!("malformed episode in series {}", series.summary.id),
            ));
        }
        let number = flex_int(row.get("vid_index")) + shift;
        if number < 1 {
            return Err(OhgError::new("UNKNOWN", "episode number is not 1-based"));
        }
        let mut series_id = flex_string(row.get("series_id"));
        if series_id.is_empty() {
            series_id = series.summary.id.clone();
        }
        let mut ep_title = string_field(row.get("title")).trim().to_string();
        if ep_title.is_empty()
            || ep_title == intro_trim
            || (shared_title && ep_title == shared.trim())
        {
            ep_title = format!("第{number}集");
        }
        let cover = first_non_empty(&[
            &string_field(row.get("episode_cover")),
            &string_field(row.get("cover")),
        ]);
        episodes.push(Episode {
            id: eid,
            series_id,
            number,
            title: ep_title,
            duration_seconds: flex_i64(row.get("duration")),
            playable: !bool_field(row.get("disable_play")),
            vertical: bool_field(row.get("vertical")),
            is_new: bool_field(row.get("is_newly_update")),
            cover_url: cover.clone(),
            cover_expires_at: url_lifetime(&cover),
            content_type: flex_int(row.get("content_type")),
            comment_count: flex_i64(row.get("comment_count")),
            digg_count: flex_i64(row.get("digged_count")),
        });
    }
    Ok((series, episodes))
}

// ---------------------------------------------------------------------------
// Parsing: playback and DRM key material
// ---------------------------------------------------------------------------

fn non_empty_json(value: Option<&Value>) -> Option<&Value> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::Object(o)) if o.is_empty() => None,
        Some(Value::Array(a)) if a.is_empty() => None,
        Some(v) => Some(v),
    }
}

fn json_truthy(value: Option<&Value>) -> bool {
    match non_empty_json(value) {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|v| v == 1.0).unwrap_or(false),
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Object(_)) | Some(Value::Array(_)) => true,
        Some(Value::Null) => false,
    }
}

fn decode_playback_base64(value: &str) -> Result<Vec<u8>, String> {
    let replaced: String = value
        .trim()
        .replace('+', "-")
        .replace('/', "_")
        .trim_end_matches('=')
        .to_string();
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(replaced)
        .map_err(|e| e.to_string())
}

fn playback_url(value: &str, seed: &str) -> Result<String, String> {
    let value = value.trim();
    if value.starts_with("https://") || value.starts_with("http://") {
        return Ok(value.to_string());
    }
    let mut raw = decode_playback_base64(value)?;
    if raw.is_empty() {
        return Err("playback URL is not encoded data".into());
    }
    if raw[0] == 0xa8 {
        if raw.len() < 20 || raw[2] != 1 || raw[3] != 0 || (raw.len() - 4) % 16 != 0 {
            return Err("playback URL envelope is invalid".into());
        }
        let seed_bytes = decode_playback_base64(seed)?;
        if seed_bytes.is_empty() {
            return Err("playback URL seed is missing or invalid".into());
        }
        let constants = sign::hex_decode(
            "4dd4c2e6b83162090e52b3c7a6733ba41cb2462b829ab58a196b39db57177524f49baf7f08e8d68d26a72e37c1a95a2f1f05a51892aef2949732b62a38aadd58",
        )
        .unwrap_or_default();
        use sha2::{Digest, Sha512};
        let first = Sha512::digest(&seed_bytes);
        let mut key_input = first.to_vec();
        key_input.extend_from_slice(&constants);
        let key = Sha512::digest(&key_input);
        let mut plaintext = sign::aes128_cbc_decrypt(&key[..16], &key[16..32], &raw[4..]);
        if let Some(&last) = plaintext.last() {
            let padding = last as usize;
            if padding > 0 && padding <= 16 {
                plaintext.truncate(plaintext.len() - padding);
            }
        }
        raw = plaintext;
    }
    let decoded = String::from_utf8_lossy(&raw)
        .trim_end_matches('\0')
        .trim()
        .to_string();
    if !decoded.starts_with("https://") && !decoded.starts_with("http://") {
        return Err("playback URL has no HTTP(S) address".into());
    }
    Ok(decoded)
}

#[derive(Clone, Debug, Default)]
struct PlaybackItem {
    main_url: String,
    backup_url: String,
    backup_url_1: String,
    backup_url_2: String,
    hls: Option<Value>,
    m3u8: String,
    encrypt: Option<Value>,
    encrypt_info: Option<Value>,
    gear_des_key: String,
    spade_a: String,
    kid: String,
    check_info: Option<Value>,
    encryption_method: String,
    definition: String,
    quality: String,
    quality_desc: String,
    codec_type: String,
    vwidth: i64,
    vheight: i64,
    bitrate: i64,
    size: i64,
    vtype: String,
    meta_definition: String,
    meta_quality: String,
    meta_quality_desc: String,
    meta_codec_type: String,
    meta_vwidth: i64,
    meta_vheight: i64,
    meta_bitrate: i64,
    meta_size: i64,
    meta_vtype: String,
}

impl PlaybackItem {
    fn from_value(value: &Value) -> Result<Self, OhgError> {
        if !value.is_object() {
            return Err(OhgError::new(
                "UNKNOWN",
                "playback representation is not JSON",
            ));
        }
        let meta = value.get("video_meta").cloned().unwrap_or(Value::Null);
        Ok(Self {
            main_url: string_field(value.get("main_url")),
            backup_url: string_field(value.get("backup_url")),
            backup_url_1: string_field(value.get("backup_url_1")),
            backup_url_2: string_field(value.get("backup_url_2")),
            hls: value.get("hls").cloned(),
            m3u8: string_field(value.get("m3u8")),
            encrypt: value.get("encrypt").cloned(),
            encrypt_info: value.get("encrypt_info").cloned(),
            gear_des_key: string_field(value.get("gear_des_key")),
            spade_a: string_field(value.get("spade_a")),
            kid: string_field(value.get("kid")),
            check_info: value.get("check_info").cloned(),
            encryption_method: string_field(value.get("encryption_method")),
            definition: string_field(value.get("definition")),
            quality: string_field(value.get("quality")),
            quality_desc: string_field(value.get("quality_desc")),
            codec_type: string_field(value.get("codec_type")),
            vwidth: flex_int(value.get("vwidth")),
            vheight: flex_int(value.get("vheight")),
            bitrate: flex_i64(value.get("bitrate")),
            size: flex_i64(value.get("size")),
            vtype: string_field(value.get("vtype")),
            meta_definition: string_field(meta.get("definition")),
            meta_quality: string_field(meta.get("quality")),
            meta_quality_desc: string_field(meta.get("quality_desc")),
            meta_codec_type: string_field(meta.get("codec_type")),
            meta_vwidth: flex_int(meta.get("vwidth")),
            meta_vheight: flex_int(meta.get("vheight")),
            meta_bitrate: flex_i64(meta.get("bitrate")),
            meta_size: flex_i64(meta.get("size")),
            meta_vtype: string_field(meta.get("vtype")),
        })
    }

    fn protection(&self) -> (bool, String) {
        let mut method = self.encryption_method.trim().to_string();
        if let Some(raw) = non_empty_json(self.encrypt_info.as_ref()) {
            if matches!(raw, Value::Object(_)) {
                let info = Some(raw.clone());
                if let Some(info) = info.filter(Value::is_object) {
                    if method.is_empty() {
                        method = string_field(info.get("encryption_method"))
                            .trim()
                            .to_string();
                    }
                    let encrypt_flag = bool_field(info.get("encrypt"));
                    let kid = string_field(info.get("kid"));
                    let spade_a = string_field(info.get("spade_a"));
                    if encrypt_flag || !method.is_empty() || !kid.is_empty() || !spade_a.is_empty()
                    {
                        return (true, method);
                    }
                }
            } else {
                return (true, method);
            }
        }
        if !self.gear_des_key.is_empty()
            || !self.spade_a.is_empty()
            || !self.kid.is_empty()
            || !method.is_empty()
        {
            return (true, method);
        }
        if json_truthy(self.encrypt.as_ref()) {
            return (true, method);
        }
        if non_empty_json(self.check_info.as_ref()).is_some() {
            return (true, method);
        }
        (false, method)
    }

    fn wrapped_key(&self) -> String {
        if let Some(Value::Object(obj)) = non_empty_json(self.encrypt_info.as_ref()) {
            let k = string_field(obj.get("spade_a")).trim().to_string();
            if !k.is_empty() {
                return k;
            }
        }
        self.spade_a.trim().to_string()
    }

    fn stream(&self, seed: &str) -> Stream {
        let definition = first_non_empty(&[&self.meta_definition, &self.definition]);
        let quality = first_non_empty(&[&self.meta_quality, &self.quality]);
        let codec = first_non_empty(&[&self.meta_codec_type, &self.codec_type]);
        let width = if self.meta_vwidth != 0 {
            self.meta_vwidth
        } else {
            self.vwidth
        };
        let height = if self.meta_vheight != 0 {
            self.meta_vheight
        } else {
            self.vheight
        };
        let bitrate = if self.meta_bitrate != 0 {
            self.meta_bitrate
        } else {
            self.bitrate
        };
        let size = if self.meta_size != 0 {
            self.meta_size
        } else {
            self.size
        };
        let mut hls = json_truthy(self.hls.as_ref()) || !self.m3u8.trim().is_empty();
        let dash =
            self.meta_vtype.eq_ignore_ascii_case("dash") || self.vtype.eq_ignore_ascii_case("dash");
        let mut url = String::new();
        let mut backup_url = String::new();
        for value in [
            &self.main_url,
            &self.backup_url,
            &self.backup_url_1,
            &self.backup_url_2,
        ] {
            let Ok(decoded) = playback_url(value, seed) else {
                continue;
            };
            if url.is_empty() {
                url = decoded;
            } else if decoded != url {
                backup_url = decoded;
                break;
            }
        }
        let (protected, method) = self.protection();
        let mut quality = quality;
        if quality.is_empty() && !self.quality_desc.is_empty() {
            quality = self.quality_desc.clone();
        }
        if definition.is_empty() && self.vtype.eq_ignore_ascii_case("m3u8") {
            hls = true;
        }
        Stream {
            definition,
            quality,
            codec,
            width,
            height,
            bitrate,
            size,
            url,
            backup_url,
            hls,
            dash,
            protected,
            encryption: method,
        }
    }
}

fn playback_items(raw: &Value) -> Result<Vec<PlaybackItem>, OhgError> {
    match raw {
        Value::Null => Err(OhgError::new("UNKNOWN", "playback model unavailable")),
        Value::Array(items) => {
            if items.is_empty() {
                return Err(OhgError::new("UNKNOWN", "playback model unavailable"));
            }
            items.iter().map(PlaybackItem::from_value).collect()
        }
        Value::Object(map) => {
            if map.is_empty() {
                return Err(OhgError::new("UNKNOWN", "playback model unavailable"));
            }
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Vec::with_capacity(keys.len());
            for key in keys {
                let mut item = PlaybackItem::from_value(&map[key])?;
                if item.definition.is_empty() && item.meta_definition.is_empty() {
                    item.definition = key.clone();
                }
                out.push(item);
            }
            Ok(out)
        }
        _ => Err(OhgError::new(
            "UNKNOWN",
            "playback model video_list is invalid",
        )),
    }
}

fn playback_items_list(raw: Option<&Value>) -> Result<Vec<PlaybackItem>, OhgError> {
    match raw {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for entry in items {
                out.push(PlaybackItem::from_value(entry)?);
            }
            Ok(out)
        }
        Some(_) => Err(OhgError::new(
            "UNKNOWN",
            "playback representation is not JSON",
        )),
    }
}

fn playback_object(raw: Option<&Value>) -> Result<Value, OhgError> {
    let value = match raw {
        None | Some(Value::Null) => return Err(OhgError::new("UNKNOWN", "playback model missing")),
        Some(Value::String(s)) => {
            let inner: Value = serde_json::from_str(s.trim()).map_err(|e| {
                OhgError::new("UNKNOWN", &format!("playback model is not a string: {e}"))
            })?;
            inner
        }
        Some(v) => v.clone(),
    };
    if !value.is_object() {
        return Err(OhgError::new("UNKNOWN", "playback model is not an object"));
    }
    Ok(value)
}

pub fn parse_playback(raw: &[u8], episode_id: &str) -> Result<Playback, OhgError> {
    let value: Value =
        serde_json::from_slice(raw).map_err(|e| OhgError::new("UNKNOWN", &e.to_string()))?;
    let code = flex_string(value.get("code"));
    if !code.is_empty() && code != "0" {
        return Err(OhgError::new("UNKNOWN", &format!("playback code {code}")));
    }
    let data = value.get("data").cloned().unwrap_or(Value::Null);
    let data_map = data.as_object().cloned().unwrap_or_default();
    let mut entry = Value::Object(data_map.clone());
    if let Some(group) = data_map.get("1004") {
        let grouped = group
            .as_object()
            .ok_or_else(|| OhgError::new("UNKNOWN", "playback group is not an object"))?;
        entry = Value::Object(grouped.clone());
    }
    let entry_map = entry.as_object().cloned().unwrap_or_default();
    if !entry_map.contains_key("video_model") {
        let row = entry_map.get(episode_id).ok_or_else(|| {
            OhgError::new("UNKNOWN", "playback model missing for requested episode")
        })?;
        let selected = row
            .as_object()
            .ok_or_else(|| OhgError::new("UNKNOWN", "playback entry is not an object"))?;
        entry = Value::Object(selected.clone());
    }
    let entry_map = entry.as_object().cloned().unwrap_or_default();
    let mut envelope_expiry = 0i64;
    for fields in [&entry_map, &data_map] {
        for name in ["url_expire", "expire_time"] {
            if let Some(v) = fields.get(name) {
                let expiry = flex_i64(Some(v));
                if envelope_expiry == 0 && expiry > 0 {
                    envelope_expiry = expiry;
                }
            }
        }
    }
    let body = playback_object(entry_map.get("video_model"))?;
    let video_id = flex_string(body.get("video_id"));
    let media_type = string_field(body.get("media_type")).trim().to_string();
    let duration = body
        .get("video_duration")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let url_expire = flex_i64(body.get("url_expire"));
    let expire_time = flex_i64(body.get("expire_time"));
    let key_seed = string_field(body.get("key_seed"));
    let video_list = body.get("video_list");
    let dynamic = body.get("dynamic_video");
    let mut items = Vec::new();
    if let Some(list) = video_list {
        let nonempty = match list {
            Value::Null => false,
            Value::Array(a) => !a.is_empty(),
            Value::String(s) => !s.trim().is_empty() && s.trim() != "null" && s.trim() != "[]",
            _ => true,
        };
        if nonempty {
            items = playback_items(list)?;
        }
    }
    let mut audio_url = String::new();
    if items.is_empty() {
        let dynamic_value = non_empty_json(dynamic).cloned();
        let mut video_items = None;
        let mut audio_list = None;
        if let Some(raw) = dynamic_value {
            let dyn_obj = match raw {
                Value::Object(obj) => obj,
                Value::String(s) => {
                    let parsed: Value = serde_json::from_str(s.trim()).map_err(|_| {
                        OhgError::new("UNKNOWN", "playback dynamic model is not JSON")
                    })?;
                    parsed.as_object().cloned().ok_or_else(|| {
                        OhgError::new("UNKNOWN", "playback dynamic model is not JSON")
                    })?
                }
                _ => {
                    return Err(OhgError::new(
                        "UNKNOWN",
                        "playback dynamic model is not JSON",
                    ))
                }
            };
            video_items = dyn_obj.get("dynamic_video_list").cloned();
            audio_list = dyn_obj.get("dynamic_audio_list").cloned();
        }
        items = playback_items_list(video_items.as_ref())?;
        if let Some(Value::Array(tracks)) = audio_list {
            if let Some(first) = tracks.first() {
                if let Ok(track) = PlaybackItem::from_value(first) {
                    if let Ok(url) = playback_url(&track.main_url, &key_seed) {
                        audio_url = url;
                    }
                }
            }
        }
    }
    let mut streams = Vec::with_capacity(items.len());
    let mut protected_count = 0usize;
    let mut key_material = String::new();
    for item in &items {
        let stream = item.stream(&key_seed);
        if stream.url.is_empty() {
            continue;
        }
        if stream.protected {
            protected_count += 1;
        }
        if key_material.is_empty() {
            key_material = item.wrapped_key();
        }
        streams.push(stream);
    }
    if streams.is_empty() {
        return Err(OhgError::new("UNKNOWN", "playback model unavailable"));
    }
    let expires_at = if url_expire != 0 {
        url_expire
    } else if expire_time != 0 {
        expire_time
    } else {
        envelope_expiry
    };
    Ok(Playback {
        episode_id: episode_id.to_string(),
        video_id,
        media_type,
        duration_seconds: (duration + 0.5) as i64,
        expires_at,
        protected: protected_count == streams.len(),
        streams,
        audio_url,
        key_material,
    })
}

// ---------------------------------------------------------------------------
// DRM spade material
// ---------------------------------------------------------------------------

fn hex_digit(c: u8) -> i32 {
    match c {
        b'0'..=b'9' => (c - b'0') as i32,
        b'a'..=b'f' => (c - b'a') as i32 + 10,
        b'A'..=b'F' => (c - b'A') as i32 + 10,
        _ => -1,
    }
}

fn scramble_spade(buf: &mut [u8], v2: bool) {
    if v2 && buf.len() > 1 {
        let last = buf.len() - 1;
        let mut i = 0usize;
        while i + 1 < buf.len() {
            buf.swap(i, i + 1);
            if i == last.saturating_sub(2) {
                break;
            }
            i += 2;
        }
    }
    let mut prev: u8 = 0x55;
    let mut cur: u8 = 0xfa;
    for i in 0..buf.len() {
        let b = buf[i];
        let pop = (i as u32).count_ones() as u8;
        let term = (0x15u8).wrapping_add(pop).wrapping_neg();
        if i % 2 == 0 {
            buf[i] = if v2 {
                (cur ^ b).wrapping_sub(prev).wrapping_add(term)
            } else {
                term.wrapping_add(cur ^ b)
            };
            cur = b;
        } else {
            buf[i] = if v2 {
                (prev ^ b).wrapping_sub(prev).wrapping_add(term)
            } else {
                term.wrapping_add(prev ^ b)
            };
            prev = b;
        }
    }
}

pub fn derive_spade_material(spade_a: &str) -> Result<ContentKey, OhgError> {
    let raw = base64_standard_decode(spade_a.trim())
        .map_err(|_| OhgError::new("DRM_PROTECTED", "drm: unrecognized key material"))?;
    if raw.len() < 4 {
        return Err(OhgError::new(
            "DRM_PROTECTED",
            "drm: unrecognized key material",
        ));
    }
    let marker = (raw[0] ^ raw[1] ^ raw[2]) as i64;
    let prefix_len = marker - 0x30;
    if prefix_len < 1 || prefix_len as usize > raw.len() {
        return Err(OhgError::new(
            "DRM_PROTECTED",
            "drm: unrecognized key material",
        ));
    }
    let out_len = raw.len() as i64 - marker + 0x2f;
    if out_len < 2 || 1 + out_len as usize > raw.len() {
        return Err(OhgError::new(
            "DRM_PROTECTED",
            "drm: unrecognized key material",
        ));
    }
    let out_len = out_len as usize;
    let mut buf = raw[1..1 + out_len].to_vec();
    let tail = raw.len() as i64 - prefix_len;
    if tail < 2 || tail as usize > raw.len() {
        return Err(OhgError::new(
            "DRM_PROTECTED",
            "drm: unrecognized key material",
        ));
    }
    let tail = tail as usize;
    let b16 = raw[tail - 2];
    let b14 = raw[tail - 1];
    let mut tag = vec![0u8; prefix_len as usize];
    for (i, slot) in tag.iter_mut().enumerate() {
        let at = i + tail;
        if at >= raw.len() {
            return Err(OhgError::new(
                "DRM_PROTECTED",
                "drm: unrecognized key material",
            ));
        }
        *slot = b14 ^ b16 ^ raw[at];
    }
    let tag_text = String::from_utf8_lossy(&tag);
    scramble_spade(
        &mut buf,
        tag_text.starts_with("app_v2") || tag_text.starts_with("web_v2"),
    );
    let version_len = hex_digit(buf[0]);
    if version_len < 1 || version_len as usize >= out_len {
        return Err(OhgError::new(
            "DRM_PROTECTED",
            "drm: unrecognized key material",
        ));
    }
    let key_len = out_len - version_len as usize;
    if key_len <= 1 || key_len > buf.len() {
        return Err(OhgError::new(
            "DRM_PROTECTED",
            "drm: unrecognized key material",
        ));
    }
    let hex_bytes = &buf[1..key_len];
    if hex_bytes.is_empty() || hex_bytes.len() % 2 != 0 {
        return Err(OhgError::new(
            "DRM_PROTECTED",
            "drm: unrecognized key material",
        ));
    }
    if hex_bytes.iter().any(|b| hex_digit(*b) < 0) {
        return Err(OhgError::new(
            "DRM_PROTECTED",
            "drm: unrecognized key material",
        ));
    }
    let hex_key = String::from_utf8_lossy(hex_bytes).to_lowercase();
    let version = String::from_utf8_lossy(&buf[key_len..]).to_string();
    Ok(ContentKey {
        key: hex_key,
        version,
    })
}

pub fn content_key(playback: &Playback) -> Result<ContentKey, OhgError> {
    if !playback.protected {
        return Err(OhgError::new(
            "NOT_PROTECTED",
            "openhongguo: playback is not encrypted",
        ));
    }
    derive_spade_material(&playback.key_material).map_err(|e| {
        OhgError::new(
            "DRM_PROTECTED",
            &format!("openhongguo: DRM protected: {}", e.message),
        )
    })
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct ClientOptions {
    pub api_origin: String,
    pub register_origin: String,
    pub distribution_origin: String,
    pub retry_attempts: usize,
    pub device_resets: usize,
    pub device: Device,
    pub timeout_ms: u64,
    pub clock: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            api_origin: format!("https://{API_HOST}"),
            register_origin: format!("https://{REGISTER_HOST}"),
            distribution_origin: format!("https://{DISTRIBUTION_HOST}"),
            retry_attempts: 1,
            device_resets: 2,
            device: Device::default(),
            timeout_ms: DEFAULT_TIMEOUT_MS,
            clock: None,
        }
    }
}

impl ClientOptions {
    pub fn with_clock(mut self, clock: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        self.clock = Some(clock);
        self
    }
}

#[derive(Clone, Debug, Default)]
pub struct SearchOptions {
    pub cursor: String,
    pub page_size: i64,
    pub tab: String,
    pub filters: Vec<String>,
    pub timeout_ms: Option<u64>,
}

struct ResetterState {
    gen: u64,
}

pub struct OhgClient<T: HttpTransport> {
    transport: T,
    profile_store: Arc<dyn ProfileStore>,
    device: Device,
    api_origin: String,
    register_origin: String,
    retry_attempts: usize,
    device_resets: usize,
    timeout_ms: u64,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    guest_mu: Mutex<()>,
    resetter: Mutex<ResetterState>,
}

impl<T: HttpTransport> OhgClient<T> {
    pub fn new(
        transport: T,
        profile_store: Arc<dyn ProfileStore>,
        options: ClientOptions,
    ) -> Result<Self, OhgError> {
        options
            .device
            .validate()
            .map_err(|e| OhgError::invalid_options(&e))?;
        let attempts = if options.retry_attempts == 0 {
            1
        } else {
            options.retry_attempts
        };
        let clock = options
            .clock
            .clone()
            .unwrap_or_else(|| Arc::new(system_now_ms));
        let trim_origin = |value: &str, fallback: &str| -> String {
            let trimmed = value.trim_end_matches('/').to_string();
            if trimmed.is_empty() {
                fallback.to_string()
            } else {
                trimmed
            }
        };
        Ok(Self {
            transport,
            profile_store,
            device: options.device.or_default(),
            api_origin: trim_origin(&options.api_origin, &format!("https://{API_HOST}")),
            register_origin: trim_origin(
                &options.register_origin,
                &format!("https://{REGISTER_HOST}"),
            ),
            retry_attempts: attempts,
            device_resets: options.device_resets,
            timeout_ms: options.timeout_ms.max(1),
            clock,
            guest_mu: Mutex::new(()),
            resetter: Mutex::new(ResetterState { gen: 0 }),
        })
    }

    pub fn transport_ref(&self) -> &T {
        &self.transport
    }

    pub fn now(&self) -> i64 {
        (self.clock)()
    }

    fn refuse_credential_headers(headers: &HashMap<String, String>) -> Result<(), OhgError> {
        for name in headers.keys() {
            for banned in CREDENTIAL_HEADER_NAMES {
                if name.eq_ignore_ascii_case(banned) {
                    return Err(OhgError::new(
                        "AUTHENTICATION_REQUIRED",
                        "openhongguo: authentication required: credential header refused",
                    ));
                }
            }
        }
        Ok(())
    }

    fn response_cookies(headers: &HashMap<String, String>) -> HashMap<String, String> {
        let mut cookies = HashMap::new();
        for (name, raw) in headers {
            if !name.eq_ignore_ascii_case("set-cookie") {
                continue;
            }
            for line in raw.split('\n') {
                for segment in line.split(',') {
                    let segment = segment.trim();
                    if segment.is_empty() || !segment.contains('=') {
                        continue;
                    }
                    let Some((key, value)) = segment.split_once('=') else {
                        continue;
                    };
                    let key = key.trim();
                    if key.is_empty()
                        || key.eq_ignore_ascii_case("expires")
                        || key.eq_ignore_ascii_case("path")
                    {
                        continue;
                    }
                    let value = value.split(';').next().unwrap_or("").trim();
                    cookies.insert(key.to_string(), value.to_string());
                }
            }
        }
        cookies
    }

    fn decode_body(&self, response: &HttpResponse) -> Result<Vec<u8>, OhgError> {
        let mut encoding = String::new();
        for (name, value) in &response.headers {
            if name.eq_ignore_ascii_case("Content-Encoding") {
                encoding = value.trim().to_lowercase();
            }
        }
        match encoding.as_str() {
            "gzip" => {
                let mut decoder = GzDecoder::new(&response.body[..]);
                let mut out = Vec::new();
                (&mut decoder)
                    .take(MAX_BODY_BYTES as u64)
                    .read_to_end(&mut out)
                    .map_err(|e| OhgError::new("UNKNOWN", &e.to_string()))?;
                Ok(out)
            }
            "" => Ok(response.body[..response.body.len().min(MAX_BODY_BYTES)].to_vec()),
            _ => {
                let mut err = OhgError::new(
                    "TRANSPORT",
                    "openhongguo: transport failure: unsupported content encoding",
                );
                err.retryable = true;
                Err(err)
            }
        }
    }

    fn read_anonymous(&self, response: &HttpResponse) -> Result<Vec<u8>, OhgError> {
        match response.status {
            401 | 403 => {
                return Err(OhgError::new(
                    "AUTHENTICATION_REQUIRED",
                    "openhongguo: authentication required",
                ))
            }
            429 => {
                let mut err = OhgError::new("RATE_LIMITED", "openhongguo: rate limited");
                err.retryable = true;
                err.http_status = 429;
                return Err(err);
            }
            status if !(200..300).contains(&status) => {
                let mut err = OhgError::new(
                    "UNKNOWN",
                    &format!("openhongguo: API error (HTTP {status}, code )"),
                );
                err.http_status = status;
                err.retryable = status == 0 || status >= 500;
                return Err(err);
            }
            _ => {}
        }
        let body = self.decode_body(response)?;
        if body.iter().all(|b| b.is_ascii_whitespace()) {
            return Err(OhgError::new(
                "ANONYMOUS_LIMITED",
                "openhongguo: anonymous response was empty",
            ));
        }
        let value: Option<Value> = serde_json::from_slice(&body).ok();
        if let Some(value) = &value {
            if let Some(code_raw) = value.get("code") {
                let code = match code_raw {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                };
                let message = string_field(value.get("message"));
                if !code.is_empty() && code != "0" {
                    if let Ok(n) = code.parse::<i64>() {
                        let kind = classify(n, &message);
                        let mapped = kind_to_code(kind);
                        let name = code_name(n);
                        let label = if !name.is_empty() { name } else { kind };
                        let mut err = OhgError {
                            code: mapped.to_string(),
                            message: format!("openhongguo: {message} (code {n}, {label})"),
                            kind: kind.to_string(),
                            api_code: Some(n),
                            api_message: Some(message.clone()),
                            retryable: kind == "rate_limited",
                            ..OhgError::default()
                        };
                        err.retry_after_ms = retry_after_ms(&err, 0);
                        return Err(err);
                    }
                    if auth_code(&code, &message) {
                        return Err(OhgError::new(
                            "AUTHENTICATION_REQUIRED",
                            "openhongguo: authentication required",
                        ));
                    }
                    let kind = classify(0, &message);
                    let mut err = OhgError {
                        code: kind_to_code(kind).to_string(),
                        message: format!("openhongguo: {message} (code 0, {kind})"),
                        kind: kind.to_string(),
                        api_message: Some(message),
                        ..OhgError::default()
                    };
                    err.retry_after_ms = retry_after_ms(&err, 0);
                    return Err(err);
                }
            }
            let base_status = value
                .pointer("/BaseResp/StatusCode")
                .map(|v| flex_int(Some(v)))
                .unwrap_or(0);
            if base_status == 263175 || base_status == 263176 {
                let mut err = OhgError::new(
                    "DEVICE_REJECTED",
                    &format!("openhongguo: device rejected (BaseResp {base_status})"),
                );
                err.kind = "device_rejected".into();
                err.api_code = Some(base_status);
                return Err(err);
            }
        }
        Ok(body)
    }

    fn do_once(
        &self,
        method: &str,
        raw_url: &str,
        headers: &HashMap<String, String>,
        body: Option<&[u8]>,
        timeout_ms: Option<u64>,
    ) -> Result<(Vec<u8>, HashMap<String, String>), OhgError> {
        Self::refuse_credential_headers(headers)?;
        let mut req_headers = headers.clone();
        if !req_headers
            .keys()
            .any(|name| name.eq_ignore_ascii_case("Accept"))
        {
            req_headers.insert("Accept".into(), "application/json".into());
        }
        let request = HttpRequest {
            method: method.to_string(),
            url: raw_url.to_string(),
            headers: req_headers,
            body: body.map(|b| b.to_vec()),
            timeout_ms: timeout_ms.unwrap_or(self.timeout_ms).max(1),
            max_redirects: 5,
            max_bytes: MAX_BODY_BYTES,
        };
        let response = self.transport.send(&request).map_err(|_| {
            let mut err = OhgError::new(
                "TRANSPORT",
                &format!("openhongguo: transport failure: {}", redacted_url(raw_url)),
            );
            err.retryable = true;
            err
        })?;
        let raw = self.read_anonymous(&response)?;
        Ok((raw, Self::response_cookies(&response.headers)))
    }

    fn retry_wait_ms(&self, err: &OhgError, attempt: usize) -> i64 {
        let mut backoff = 300i64.saturating_mul(1i64 << attempt.min(8));
        if backoff > 5000 {
            backoff = 5000;
        }
        use rand::RngCore;
        let mut bytes = [0u8; 8];
        rand::thread_rng().fill_bytes(&mut bytes);
        let random = i64::from_be_bytes(bytes) & 0x7fff_ffff_ffff_ffff;
        backoff = (backoff as f64 * (0.8 + 0.4 * ((random % 100) as f64) / 100.0)) as i64;
        retry_after_ms(err, backoff)
    }

    fn do_raw_with_timeout(
        &self,
        method: &str,
        raw_url: &str,
        headers: &HashMap<String, String>,
        body: Option<&[u8]>,
        timeout_ms: Option<u64>,
    ) -> Result<(Vec<u8>, HashMap<String, String>), OhgError> {
        let mut attempt = 0usize;
        loop {
            match self.do_once(method, raw_url, headers, body, timeout_ms) {
                Ok(value) => return Ok(value),
                Err(err) => {
                    if !err.retryable || attempt + 1 >= self.retry_attempts {
                        return Err(err);
                    }
                    let wait = self.retry_wait_ms(&err, attempt);
                    if wait > 10_000 {
                        let mut out = err.clone();
                        out.message = format!(
                            "{}; the service asks to wait about {}s before retrying",
                            err.message,
                            ((wait + 500) / 1000).max(1)
                        );
                        return Err(out);
                    }
                    if wait > 0 {
                        std::thread::sleep(Duration::from_millis(wait as u64));
                    }
                    attempt += 1;
                }
            }
        }
    }

    fn do_raw(
        &self,
        method: &str,
        raw_url: &str,
        headers: &HashMap<String, String>,
        body: Option<&[u8]>,
    ) -> Result<(Vec<u8>, HashMap<String, String>), OhgError> {
        self.do_raw_with_timeout(method, raw_url, headers, body, None)
    }

    fn identity(&self, p: &DeviceProfile) -> SearchIdentity {
        SearchIdentity {
            device_id: p.device_id_str.clone(),
            install_id: p.install_id_str.clone(),
            cdid: p.cdid.clone(),
            openudid: p.openudid.clone(),
            device: self.device_of(p),
        }
    }

    fn device_of(&self, p: &DeviceProfile) -> Device {
        p.device
            .clone()
            .unwrap_or_else(|| self.device.clone())
            .or_default()
    }

    fn random_int31(&self) -> i32 {
        use rand::RngCore;
        let mut bytes = [0u8; 4];
        if rand::thread_rng().try_fill_bytes(&mut bytes).is_err() {
            return 1;
        }
        (u32::from_be_bytes(bytes) & 0x7fffffff) as i32
    }

    fn reading_request_id(ticket_ms: i64, random: i32) -> String {
        format!("{ticket_ms}-{}", (random as i64).abs())
    }

    fn guest_cookie(p: &DeviceProfile) -> String {
        format!(
            "passport_csrf_token=; passport_csrf_token_default=; store-region={}; store-region-src={}; install_id={}; ttreq={}",
            p.store_region, p.store_region_src, p.install_id_str, p.ttreq
        )
    }

    fn anonymous_headers(
        &self,
        p: &DeviceProfile,
        ticket_ms: i64,
        headers: &mut HashMap<String, String>,
    ) {
        headers.insert("User-Agent".into(), user_agent(&self.device_of(p)));
        headers.insert("x-ss-dp".into(), AID.into());
        headers.insert("lc".into(), "101".into());
        headers.insert(
            "x-reading-request".into(),
            Self::reading_request_id(ticket_ms, self.random_int31()),
        );
        if !p.ttreq.is_empty() {
            headers.insert("Cookie".into(), Self::guest_cookie(p));
        }
    }

    fn guest_ready(p: &DeviceProfile) -> bool {
        !p.device_id_str.is_empty()
            && !p.install_id_str.is_empty()
            && p.device_id_str != "0"
            && p.install_id_str != "0"
    }

    fn apply_guest_cookies(p: &mut DeviceProfile, cookies: &HashMap<String, String>) {
        if let Some(v) = cookies.get("ttreq").filter(|v| !v.is_empty()) {
            p.ttreq = v.clone();
        }
        if let Some(v) = cookies.get("store-region").filter(|v| !v.is_empty()) {
            p.store_region = v.clone();
        }
        if let Some(v) = cookies.get("store-region-src").filter(|v| !v.is_empty()) {
            p.store_region_src = v.clone();
        }
    }

    pub fn ensure_guest(&self) -> Result<DeviceProfile, OhgError> {
        self.load_or_register(false)
    }

    pub fn ensure_search_guest(&self) -> Result<DeviceProfile, OhgError> {
        self.load_or_register(true)
    }

    pub fn load_or_register(&self, need_ticket: bool) -> Result<DeviceProfile, OhgError> {
        let _guard = self.guest_mu.lock().unwrap();
        let loaded = self.profile_store.load()?;
        let mut profile = loaded;
        if let Some(p) = profile.as_mut() {
            if p.device.is_none() {
                p.device = Some(self.device.clone());
                self.profile_store.save(p)?;
            }
        }
        if let Some(p) = &profile {
            if Self::guest_ready(p) && (!need_ticket || !p.ttreq.is_empty()) {
                return Ok(p.clone());
            }
        }
        if profile.is_none() {
            let mut p = new_anonymous_device_profile(self.now())?;
            p.device = Some(self.device.clone());
            self.profile_store.save(&p)?;
            profile = Some(p);
        }
        let mut p = profile.unwrap();
        let body = build_register_body(&p, self.now())?;
        if body.len() < 6 || body[0] != 0x74 || body[1] != 0x63 {
            return Err(OhgError::new(
                "SIGNER_UNAVAILABLE",
                "openhongguo: signer unavailable",
            ));
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("req_id", &p.req_id)
            .append_pair("tt_data", "a")
            .finish();
        let mut headers = HashMap::new();
        headers.insert("User-Agent".into(), user_agent(&self.device_of(&p)));
        headers.insert(
            "Content-Type".into(),
            "application/octet-stream;tt-data=a".into(),
        );
        headers.insert("log-encode-type".into(), "gzip".into());
        headers.insert("sdk-version".into(), "2".into());
        headers.insert("passport-sdk-version".into(), "5051452".into());
        headers.insert("x-vc-bdturing-sdk-version".into(), "4.0.3.cn".into());
        headers.insert("x-ss-dp".into(), AID.into());
        headers.insert("X-SS-STUB".into(), content_md5(&body));
        let url = format!("{}{}?{}", self.register_origin, PATH_REGISTER, query);
        let (raw, cookies) = self.do_raw("POST", &url, &headers, Some(&body))?;
        let registered = parse_register(&raw)?;
        p.device_id_str = registered.device_id;
        p.install_id_str = registered.install_id;
        p.device_token.clear();
        Self::apply_guest_cookies(&mut p, &cookies);
        if need_ticket && !cookies.is_empty() && p.ttreq.is_empty() {
            return Err(OhgError::new(
                "ANONYMOUS_LIMITED",
                "openhongguo: anonymous response was empty: guest ticket missing",
            ));
        }
        self.profile_store.save(&p)?;
        Ok(p)
    }

    fn reset_device_inner(&self) -> Result<(), OhgError> {
        self.profile_store.reset()?;
        self.ensure_guest()?;
        Ok(())
    }

    pub fn reset_device(&self) -> Result<(), OhgError> {
        let mut resetter = self.resetter.lock().unwrap();
        self.reset_device_inner()?;
        resetter.gen += 1;
        Ok(())
    }

    fn reset_from(&self, gen: u64, _cause: &OhgError) -> Result<(), OhgError> {
        let mut resetter = self.resetter.lock().unwrap();
        if resetter.gen != gen {
            return Ok(());
        }
        self.reset_device_inner()?;
        resetter.gen += 1;
        Ok(())
    }

    fn with_fresh_device<R>(
        &self,
        playback: bool,
        mut call: impl FnMut() -> Result<R, OhgError>,
    ) -> Result<R, OhgError> {
        if self.device_resets == 0 {
            return call();
        }
        let mut i = 0usize;
        loop {
            let gen = self.resetter.lock().unwrap().gen;
            let result = call();
            let needs = match &result {
                Err(err) => err.is_device_rejected() || (playback && err.is_anonymous_limited()),
                Ok(_) => false,
            };
            if i >= self.device_resets || !needs {
                return result;
            }
            let cause = result.as_ref().err().cloned().unwrap_or_default();
            if let Err(_reset_err) = self.reset_from(gen, &cause) {
                return result;
            }
            i += 1;
        }
    }
}

pub fn valid_id(id: &str) -> bool {
    (4..=25).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

fn search_filters(filters: &[String], tab: &str) -> Result<String, OhgError> {
    if filters.is_empty() {
        return Ok(String::new());
    }
    if tab != SEARCH_TAB_SHORT_PLAY {
        return Err(OhgError::invalid_options(
            "search filters apply to the 综合 tab only",
        ));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for filter in filters {
        if !SEARCH_FILTERS.contains(&filter.as_str()) {
            return Err(OhgError::invalid_options(&format!(
                "unknown search filter {filter:?}"
            )));
        }
        if seen.insert(filter.clone()) {
            out.push(filter.clone());
        }
    }
    Ok(out.join(","))
}

fn playback_route_unavailable(err: &OhgError) -> bool {
    err.http_status == 404 || err.http_status == 405
}

impl<T: HttpTransport> OhgClient<T> {
    pub fn search(&self, query: &str, opts: &SearchOptions) -> Result<Page, OhgError> {
        self.with_fresh_device(false, || {
            if query.is_empty() {
                return Err(OhgError::invalid_options("missing search query"));
            }
            let tab = resolve_search_tab(&opts.tab)?;
            let offset = search_offset(&opts.cursor)?;
            let selected = search_filters(&opts.filters, &tab)?;
            let p = self.ensure_search_guest()?;
            let count = if opts.page_size <= 0 {
                20
            } else {
                opts.page_size
            };
            let mut pairs = signed_search_pairs_for(&self.identity(&p), query, count, offset, &tab);
            if !selected.is_empty() {
                pairs.push(("selected_items".into(), selected));
            }
            let ticket = self.now();
            let (raw_query, signed_headers) =
                sign::sign_get(&pairs, ticket, &p.device_id_str, VERSION_NAME, None);
            let mut headers: HashMap<String, String> = signed_headers.into_iter().collect();
            self.anonymous_headers(&p, ticket, &mut headers);
            let url = format!("{}?{}", self.api_origin.clone() + PATH_SEARCH, raw_query);
            let (raw, _) = self
                .do_raw_with_timeout("GET", &url, &headers, None, opts.timeout_ms)
                .or_else(|err| {
                    if err.is_end_of_list() {
                        Ok((Vec::new(), HashMap::new()))
                    } else {
                        Err(err)
                    }
                })?;
            if raw.is_empty() {
                return Ok(Page::default());
            }
            let tab_type = tab.parse::<i64>().unwrap_or(11);
            let mut page = parse_search_tab(&raw, tab_type)?;
            if page.items.is_empty() {
                return Err(OhgError::new(
                    "ANONYMOUS_LIMITED",
                    "openhongguo: anonymous response was empty",
                ));
            }
            let next_offset = page.cursor.parse::<i64>().unwrap_or(0);
            if !(page.has_more && next_offset > offset) {
                page.cursor.clear();
            }
            Ok(page)
        })
    }

    pub fn get_series_batch(&self, series_ids: &[String]) -> Result<Vec<SeriesDetail>, OhgError> {
        self.with_fresh_device(false, || {
            let mut ids = Vec::new();
            let mut seen = HashSet::new();
            for id in series_ids {
                if !valid_id(id) {
                    return Err(OhgError::invalid_options(&format!(
                        "invalid series ID {id:?}"
                    )));
                }
                if seen.insert(id.clone()) {
                    ids.push(id.clone());
                }
            }
            let mut found: HashMap<String, SeriesDetail> = HashMap::new();
            for chunk in ids.chunks(SERIES_BATCH_SIZE) {
                let body = series_batch_body(chunk)?;
                let p = self.ensure_search_guest()?;
                let ticket = self.now();
                let pairs = device_query_pairs(&self.identity(&p));
                let (raw_query, signed_headers) = sign::sign_post(
                    PATH_SERIES_BATCH,
                    &pairs,
                    ticket,
                    &p.device_id_str,
                    VERSION_NAME,
                    &body,
                    None,
                );
                let mut headers: HashMap<String, String> = signed_headers.into_iter().collect();
                self.anonymous_headers(&p, ticket, &mut headers);
                let url = format!(
                    "{}?{}",
                    self.api_origin.clone() + PATH_SERIES_BATCH,
                    raw_query
                );
                let (raw, _) = self.do_raw("POST", &url, &headers, Some(&body))?;
                for (id, detail) in parse_series_batch(&raw)? {
                    found.insert(id, detail);
                }
            }
            let mut out = Vec::new();
            for id in ids {
                if let Some(detail) = found.remove(&id) {
                    out.push(detail);
                }
            }
            Ok(out)
        })
    }

    pub fn get_series(&self, series_id: &str) -> Result<(Series, Vec<Episode>), OhgError> {
        self.with_fresh_device(false, || {
            if !valid_id(series_id) {
                return Err(OhgError::invalid_options("invalid series ID"));
            }
            let p = self.ensure_search_guest()?;
            let body = series_body(series_id)?;
            let ticket = self.now();
            let pairs = device_query_pairs(&self.identity(&p));
            let (raw_query, signed_headers) = sign::sign_post(
                PATH_SERIES,
                &pairs,
                ticket,
                &p.device_id_str,
                VERSION_NAME,
                &body,
                None,
            );
            let mut headers: HashMap<String, String> = signed_headers.into_iter().collect();
            self.anonymous_headers(&p, ticket, &mut headers);
            let url = format!("{}?{}", self.api_origin.clone() + PATH_SERIES, raw_query);
            let (raw, _) = self.do_raw("POST", &url, &headers, Some(&body))?;
            parse_series(&raw)
        })
    }

    pub fn resolve_playback(&self, episode_id: &str) -> Result<PlaybackResult, OhgError> {
        if !valid_id(episode_id) {
            return Err(OhgError::invalid_options("invalid episode ID"));
        }
        let body = playback_v5_body(episode_id)?;
        self.with_fresh_device(true, || {
            let p = self.ensure_search_guest()?;
            let identity = self.identity(&p);
            let mut raw: Vec<u8> = Vec::new();
            let mut v5_error: Option<OhgError> = None;
            for attempt in 0..2 {
                let now = self.now();
                let pairs = playback_v5_pairs(&identity);
                let (query, signed_headers) =
                    sign::sign_playback_v5(&pairs, now, Some(&body), None)
                        .map_err(|e| OhgError::new("SIGNER_UNAVAILABLE", &e))?;
                let mut headers: HashMap<String, String> = signed_headers.into_iter().collect();
                self.anonymous_headers(&p, self.now(), &mut headers);
                headers.insert(
                    "User-Agent".into(),
                    playback_user_agent(&self.device_of(&p)),
                );
                headers.insert(
                    "Accept".into(),
                    "application/json; charset=utf-8,application/x-protobuf".into(),
                );
                headers.insert("x-xs-from-web".into(), "0".into());
                headers.insert("Content-Encoding".into(), "gzip".into());
                let url = format!("{}?{}", self.api_origin.clone() + PATH_PLAYBACK_V5, query);
                match self.do_raw("POST", &url, &headers, Some(&body)) {
                    Ok((value, _)) => {
                        raw = value;
                        v5_error = None;
                        break;
                    }
                    Err(err) => {
                        if !err.is_anonymous_limited() || attempt == 1 {
                            v5_error = Some(err);
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(300));
                    }
                }
            }
            if let Some(err) = v5_error {
                if !err.is_anonymous_limited() && !playback_route_unavailable(&err) {
                    return Err(err);
                }
                let legacy_body = playback_body(episode_id)?;
                let ticket = self.now();
                let pairs = device_query_pairs(&identity);
                let (query, signed_headers) = sign::sign_playback_post(
                    PATH_PLAYBACK,
                    &pairs,
                    ticket,
                    &p.device_id_str,
                    VERSION_NAME,
                    &legacy_body,
                    None,
                );
                let mut headers: HashMap<String, String> = signed_headers.into_iter().collect();
                self.anonymous_headers(&p, ticket, &mut headers);
                let url = format!("{}?{}", self.api_origin.clone() + PATH_PLAYBACK, query);
                match self.do_raw("POST", &url, &headers, Some(&legacy_body)) {
                    Ok((value, _)) => raw = value,
                    Err(legacy_err) => {
                        if playback_route_unavailable(&legacy_err) {
                            return Err(err);
                        }
                        return Err(legacy_err);
                    }
                }
            }
            let playback = parse_playback(&raw, episode_id)?;
            if playback.protected {
                match content_key(&playback) {
                    Ok(key) => Ok(PlaybackResult {
                        playback,
                        content_key: Some(key),
                        content_key_error: None,
                    }),
                    Err(error) => Ok(PlaybackResult {
                        playback,
                        content_key: None,
                        content_key_error: Some(error),
                    }),
                }
            } else {
                Ok(PlaybackResult {
                    playback,
                    content_key: None,
                    content_key_error: None,
                })
            }
        })
    }
}

// ---------------------------------------------------------------------------
// openhongguo source provider (openhongguo-source.js port)
// ---------------------------------------------------------------------------

fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|v| v != 0.0 && !v.is_nan()).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

fn js_number(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Array(items)) => {
            if items.is_empty() {
                0.0
            } else if items.len() == 1 {
                js_number(Some(&items[0]))
            } else {
                f64::NAN
            }
        }
        Some(Value::Object(_)) => f64::NAN,
    }
}

fn js_safe_integer(value: Option<&Value>) -> Option<i64> {
    let n = js_number(value);
    if !n.is_finite() || n.fract() != 0.0 || n.abs() > MAX_SAFE_INTEGER as f64 {
        return None;
    }
    Some(n as i64)
}

fn integer_in_range(value: Option<&Value>, min: i64, max: i64) -> Option<i64> {
    let n = js_safe_integer(value)?;
    if n >= min && n <= max {
        Some(n)
    } else {
        None
    }
}

fn js_string_value(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
    }
}

fn option_content_type(options: &Value) -> String {
    let first = options.get("content_type");
    let selected = if js_truthy(first) {
        first
    } else {
        options.get("contentType")
    };
    js_string_value(selected)
}

fn episode_content_type(value: &str, fallback: &str) -> String {
    if value == "1001" || value == "1004" {
        value.to_string()
    } else {
        fallback.to_string()
    }
}

fn is_safe_https_media_url(value: &str) -> bool {
    if !is_public_media_url(value) {
        return false;
    }
    url::Url::parse(value)
        .map(|u| u.scheme() == "https")
        .unwrap_or(false)
}

fn stream_pixels(width: i64, height: i64) -> i64 {
    if width > 0 && height > 0 {
        width.min(height)
    } else {
        0
    }
}

#[derive(Debug)]
struct StreamRow {
    stream: Stream,
    pixels: i64,
    codec: String,
    safe_urls: Vec<String>,
    codec_rank: u8,
}

fn normalize_download_quality(value: Option<&Value>) -> Result<String, OhgError> {
    let requested = match value {
        None => "auto".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) => {
            return Err(OhgError::invalid_options(
                "清晰度无效，请选择自动、1080p、720p、540p 或 360p",
            ))
        }
        Some(other) => js_string_value(Some(other)),
    };
    if matches!(
        requested.as_str(),
        "auto" | "1080p" | "720p" | "540p" | "360p"
    ) {
        Ok(requested)
    } else {
        Err(OhgError::invalid_options(
            "清晰度无效，请选择自动、1080p、720p、540p 或 360p",
        ))
    }
}

fn select_streams(playback: &Playback, options: &Value) -> Result<Vec<StreamRow>, OhgError> {
    let requested = normalize_download_quality(options.get("quality"))?;
    let prefer_h264 = options.get("preferH264") == Some(&Value::Bool(true));
    let prefer_codec = match options.get("preferCodec") {
        Some(Value::String(s)) => s.as_str(),
        _ => "",
    };
    let allow_lower_quality = options.get("allowLowerQuality") == Some(&Value::Bool(true));
    let prefer_hevc = !prefer_h264 && prefer_codec == "hevc";
    let target = if requested == "auto" {
        0
    } else {
        requested
            .chars()
            .filter(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse::<i64>()
            .unwrap_or(0)
    };
    let mut rows: Vec<StreamRow> = Vec::new();
    for stream in &playback.streams {
        if stream.url.is_empty() && stream.backup_url.is_empty() {
            continue;
        }
        if stream.dash {
            continue;
        }
        let codec = stream.codec.to_lowercase();
        let is_h264 = matches!(codec.as_str(), "h264" | "avc" | "avc1");
        let is_hevc = matches!(
            codec.as_str(),
            "bytevc1" | "hvc1" | "hev1" | "hevc" | "h265"
        );
        let safe_urls: Vec<String> = [&stream.url, &stream.backup_url]
            .iter()
            .filter(|url| !url.is_empty() && is_safe_https_media_url(url))
            .map(|s| s.to_string())
            .collect();
        let codec_rank: u8 = if is_h264 {
            if prefer_hevc {
                1
            } else {
                0
            }
        } else if is_hevc {
            if prefer_hevc {
                0
            } else {
                1
            }
        } else {
            9
        };
        if codec_rank >= 9 || safe_urls.is_empty() {
            continue;
        }
        let pixels = stream_pixels(stream.width, stream.height);
        if requested != "auto" && !allow_lower_quality && target != 0 && pixels < target {
            continue;
        }
        rows.push(StreamRow {
            stream: stream.clone(),
            pixels,
            codec,
            safe_urls,
            codec_rank,
        });
    }
    rows.sort_by(|a, b| {
        if requested == "auto" {
            let primary = if prefer_h264 {
                a.codec_rank
                    .cmp(&b.codec_rank)
                    .then_with(|| b.pixels.cmp(&a.pixels))
            } else {
                b.pixels
                    .cmp(&a.pixels)
                    .then_with(|| a.codec_rank.cmp(&b.codec_rank))
            };
            primary.then_with(|| (a.stream.hls as u8).cmp(&(b.stream.hls as u8)))
        } else {
            let a_meets = target == 0 || a.pixels >= target;
            let b_meets = target == 0 || b.pixels >= target;
            if a_meets != b_meets {
                return b_meets.cmp(&a_meets);
            }
            let pixel_order = if a_meets {
                a.pixels.cmp(&b.pixels)
            } else {
                b.pixels.cmp(&a.pixels)
            };
            pixel_order
                .then_with(|| a.codec_rank.cmp(&b.codec_rank))
                .then_with(|| (a.stream.hls as u8).cmp(&(b.stream.hls as u8)))
        }
    });
    if rows.is_empty() && requested != "auto" && !allow_lower_quality {
        return Err(OhgError::new(
            "QUALITY_UNAVAILABLE",
            &format!("本集暂无满足 {requested} 的 openhongguo 片源，未降级"),
        )
        .with_quality(&requested));
    }
    if requested == "auto" && !allow_lower_quality {
        let best = rows.first().map(|r| r.pixels).unwrap_or(0);
        rows.retain(|row| row.pixels == best);
    }
    Ok(rows)
}

fn candidate_from(
    stream: &Stream,
    playback: &Playback,
    content_key: Option<&str>,
    fallback_vid: &str,
) -> Vec<Value> {
    let urls: Vec<String> = [&stream.url, &stream.backup_url]
        .iter()
        .filter(|url| !url.is_empty() && is_safe_https_media_url(url))
        .map(|s| s.to_string())
        .collect();
    let codec = stream.codec.to_lowercase();
    let codec_out = if matches!(
        codec.as_str(),
        "bytevc1" | "hvc1" | "hev1" | "hevc" | "h265"
    ) {
        "hevc".to_string()
    } else {
        codec
    };
    let vid = if !playback.episode_id.is_empty() {
        playback.episode_id.clone()
    } else {
        fallback_vid.to_string()
    };
    let quality = if !stream.definition.is_empty() {
        stream.definition.clone()
    } else {
        stream.quality.clone()
    };
    urls.into_iter()
        .map(|url| {
            let mut obj = serde_json::Map::new();
            obj.insert("url".into(), json!(url));
            obj.insert("source".into(), json!("openhongguo"));
            obj.insert("sourceProvider".into(), json!("openhongguo"));
            obj.insert("vid".into(), json!(vid));
            obj.insert("codec".into(), json!(codec_out));
            obj.insert(
                "format".into(),
                json!(if stream.hls { "hls" } else { "mp4" }),
            );
            obj.insert("quality".into(), json!(quality));
            if stream.width > 0 {
                obj.insert("width".into(), json!(stream.width));
            }
            if stream.height > 0 {
                obj.insert("height".into(), json!(stream.height));
            }
            obj.insert("duration".into(), json!(playback.duration_seconds));
            obj.insert(
                "contentKey".into(),
                match content_key.filter(|k| !k.is_empty()) {
                    Some(k) => json!(k),
                    None => Value::Null,
                },
            );
            obj.insert("userAgent".into(), json!("okhttp/4.12.0"));
            Value::Object(obj)
        })
        .collect()
}

pub fn parse_search_page(page: &Value, page_number: i64) -> Result<Value, OhgError> {
    let Some(obj) = page.as_object() else {
        return Err(OhgError::invalid_response(
            "openhongguo 搜索返回数据结构异常",
        ));
    };
    let Some(items) = obj.get("items").and_then(Value::as_array) else {
        return Err(OhgError::invalid_response(
            "openhongguo 搜索返回数据结构异常",
        ));
    };
    let has_more_raw = match obj.get("has_more") {
        Some(Value::Bool(b)) => *b,
        _ => {
            return Err(OhgError::invalid_response(
                "openhongguo 搜索返回数据结构异常",
            ))
        }
    };
    let cursor_value = match obj.get("cursor") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        _ => return Err(OhgError::invalid_response("openhongguo 搜索分页游标无效")),
    };
    if cursor_value.encode_utf16().count() > 8192 || (has_more_raw && cursor_value.is_empty()) {
        return Err(OhgError::invalid_response("openhongguo 搜索分页游标无效"));
    }
    let mut seen = HashSet::new();
    let mut results = Vec::new();
    for item in items {
        let valid_id = item.get("id").and_then(Value::as_str).filter(|id| {
            !id.is_empty() && id.len() <= 30 && id.bytes().all(|b| b.is_ascii_digit())
        });
        let Some(id) = valid_id else {
            return Err(OhgError::invalid_response("openhongguo 搜索结果字段无效"));
        };
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let title_trimmed = title.trim();
        if title_trimmed.is_empty() || !matches!(item.get("title"), Some(Value::String(_))) {
            return Err(OhgError::invalid_response("openhongguo 搜索结果字段无效"));
        }
        if seen.contains(id) {
            continue;
        }
        let episode_count = match item.get("episode_count") {
            None | Some(Value::Null) => 0,
            other => match integer_in_range(other, 0, MAX_SAFE_INTEGER) {
                Some(n) => n,
                None => {
                    return Err(OhgError::invalid_response("openhongguo 搜索结果集数无效"));
                }
            },
        };
        seen.insert(id.to_string());
        let cover = item
            .get("cover_url")
            .and_then(Value::as_str)
            .map(normalize_cover_url)
            .unwrap_or_default();
        results.push(json!({
            "series_id": id,
            "series_title": title_trimmed,
            "cover": cover,
            "episode_count": episode_count,
        }));
    }
    let has_more = has_more_raw && page_number < 50;
    Ok(json!({
        "success": true,
        "results": results,
        "page": page_number,
        "total": 0,
        "totalPages": 0,
        "hasMore": has_more,
        "nextPage": if has_more { Value::from(page_number + 1) } else { Value::Null },
        "channel": "openhongguo",
        "cursor": {"value": if cursor_value.is_empty() { Value::Null } else { Value::from(cursor_value) }},
    }))
}

struct ResetGate {
    state: Mutex<(bool, Option<Result<(), OhgError>>)>,
    cv: Condvar,
}

impl ResetGate {
    fn new() -> Self {
        Self {
            state: Mutex::new((false, None)),
            cv: Condvar::new(),
        }
    }

    fn wait(&self) -> Result<(), OhgError> {
        let mut guard = self.state.lock().unwrap();
        while !guard.0 {
            guard = self.cv.wait(guard).unwrap();
        }
        guard.1.clone().unwrap_or(Ok(()))
    }

    fn complete(&self, result: Result<(), OhgError>) {
        let mut guard = self.state.lock().unwrap();
        guard.1 = Some(result);
        guard.0 = true;
        self.cv.notify_all();
    }
}

struct SourceState {
    limited_until: i64,
    reset_active: Option<Arc<ResetGate>>,
    reset_gen: u64,
}

pub struct OpenhongguoSource<T: HttpTransport> {
    client: OhgClient<T>,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    cooldown_ms: i64,
    state: Mutex<SourceState>,
}

impl<T: HttpTransport> OpenhongguoSource<T> {
    pub fn new(
        transport: T,
        profile_store: Arc<dyn ProfileStore>,
        mut client_options: ClientOptions,
        cooldown_ms: i64,
    ) -> Result<Self, OhgError> {
        let clock = client_options
            .clock
            .clone()
            .unwrap_or_else(|| Arc::new(system_now_ms));
        client_options.clock = Some(clock.clone());
        let client = OhgClient::new(transport, profile_store, client_options)?;
        Ok(Self {
            client,
            clock,
            cooldown_ms,
            state: Mutex::new(SourceState {
                limited_until: 0,
                reset_active: None,
                reset_gen: 0,
            }),
        })
    }

    pub fn with_transport(transport: T) -> Self {
        Self::new(
            transport,
            Arc::new(MemoryProfileStore::new()),
            default_source_client_options(),
            ANONYMOUS_LIMIT_COOLDOWN_MS,
        )
        .expect("default openhongguo client options are valid")
    }

    pub fn client(&self) -> &OhgClient<T> {
        &self.client
    }

    fn now(&self) -> i64 {
        (self.clock)()
    }

    fn limited(&self) -> bool {
        self.now() < self.state.lock().unwrap().limited_until
    }

    fn cooldown_error() -> OhgError {
        OhgError::new(
            "ANONYMOUS_LIMITED",
            "openhongguo 匿名设备暂时受限，已跳过本次请求",
        )
        .with_cooldown()
    }

    fn note_failure(&self, err: &OhgError) {
        if err.code == "ANONYMOUS_LIMITED" {
            let until = self.now().saturating_add(self.cooldown_ms);
            self.state.lock().unwrap().limited_until = until;
        }
    }

    fn reset_generation(&self) -> u64 {
        self.state.lock().unwrap().reset_gen
    }

    fn reset_device_once(&self, seen_gen: u64) -> Result<(), OhgError> {
        let (gate, owner, skip) = {
            let mut state = self.state.lock().unwrap();
            if state.reset_gen != seen_gen {
                (None, false, true)
            } else if let Some(gate) = state.reset_active.clone() {
                (Some(gate), false, false)
            } else {
                let gate = Arc::new(ResetGate::new());
                state.reset_active = Some(gate.clone());
                (Some(gate), true, false)
            }
        };
        if skip {
            return Ok(());
        }
        let gate = gate.unwrap();
        if !owner {
            return gate.wait();
        }
        let result = self.client.reset_device();
        let mut state = self.state.lock().unwrap();
        gate.complete(result.clone());
        if result.is_ok() {
            state.reset_gen += 1;
        }
        state.reset_active = None;
        result
    }

    fn call_resolve(&self, vid: &str) -> Result<PlaybackResult, OhgError> {
        let gen = self.reset_generation();
        match self.client.resolve_playback(vid) {
            Ok(result) => Ok(result),
            Err(error) => {
                self.note_failure(&error);
                if error.is_device_rejected() {
                    let _ = self.reset_device_once(gen);
                    match self.client.resolve_playback(vid) {
                        Ok(result) => Ok(result),
                        Err(retry_error) => {
                            self.note_failure(&retry_error);
                            Err(retry_error)
                        }
                    }
                } else {
                    Err(error)
                }
            }
        }
    }

    fn call_list(&self, sid: &str) -> Result<Vec<SeriesDetail>, OhgError> {
        let gen = self.reset_generation();
        match self.client.get_series_batch(&[sid.to_string()]) {
            Ok(result) => Ok(result),
            Err(error) => {
                self.note_failure(&error);
                if error.is_device_rejected() {
                    let _ = self.reset_device_once(gen);
                    match self.client.get_series_batch(&[sid.to_string()]) {
                        Ok(result) => Ok(result),
                        Err(retry_error) => {
                            self.note_failure(&retry_error);
                            Err(retry_error)
                        }
                    }
                } else {
                    Err(error)
                }
            }
        }
    }

    pub fn resolve(&self, vid: &str, options: &Value) -> Result<Value, OhgError> {
        if self.limited() {
            return Err(Self::cooldown_error());
        }
        let result = self.call_resolve(vid)?;
        let playback = result.playback;
        if playback.streams.is_empty() {
            return Err(OhgError::new(
                "MISSING_MODEL",
                "openhongguo 未返回可播放片源",
            ));
        }
        let content_key = result
            .content_key
            .as_ref()
            .map(|k| k.key.as_str())
            .unwrap_or("");
        let valid_key =
            content_key.len() == 32 && content_key.bytes().all(|b| b.is_ascii_hexdigit());
        if playback.protected && !valid_key {
            return Err(OhgError::invalid_response("openhongguo 未返回有效内容密钥"));
        }
        let rows = select_streams(&playback, options)?;
        let mut candidates = Vec::new();
        for row in &rows {
            candidates.extend(candidate_from(
                &row.stream,
                &playback,
                if content_key.is_empty() {
                    None
                } else {
                    Some(content_key)
                },
                vid,
            ));
        }
        if candidates.is_empty() {
            return Err(OhgError::new(
                "MISSING_MODEL",
                "openhongguo 未返回有效视频地址",
            ));
        }
        let first = candidates.remove(0);
        let mut obj = first.as_object().cloned().unwrap_or_default();
        let mut all = vec![Value::Object(obj.clone())];
        all.extend(candidates);
        obj.insert("candidates".into(), Value::Array(all));
        Ok(Value::Object(obj))
    }

    pub fn list(&self, series_id: &str, options: &Value) -> Result<Value, OhgError> {
        let sid = series_id.to_string();
        if sid.is_empty() || sid.len() > 30 || !sid.bytes().all(|b| b.is_ascii_digit()) {
            return Err(OhgError::invalid_options("红果剧集编号无效"));
        }
        if self.limited() {
            return Err(Self::cooldown_error());
        }
        let details = self.call_list(&sid)?;
        let detail = details
            .first()
            .ok_or_else(|| OhgError::invalid_response("openhongguo 未返回完整分集"))?;
        let series = &detail.series;
        let rows = &detail.episodes;
        if series.summary.id != sid || rows.is_empty() {
            return Err(OhgError::invalid_response("openhongguo 未返回完整分集"));
        }
        let requested_content_type = episode_content_type(&option_content_type(options), "");
        let series_content_type = episode_content_type(&series.content_type.to_string(), "");
        let series_cover = normalize_cover_url(&series.summary.cover_url);
        let series_title = if series.summary.title.is_empty() {
            "未命名短剧".to_string()
        } else {
            series.summary.title.clone()
        };
        let mut episodes: Vec<(i64, Value)> = Vec::with_capacity(rows.len());
        for (index, item) in rows.iter().enumerate() {
            let vid = item.id.clone();
            if vid.is_empty() || vid.len() > 30 || !vid.bytes().all(|b| b.is_ascii_digit()) {
                return Err(OhgError::invalid_response("openhongguo 分集数据异常"));
            }
            if item.series_id != sid {
                return Err(OhgError::invalid_response("openhongguo 分集数据异常"));
            }
            let content_type = if !requested_content_type.is_empty() {
                requested_content_type.clone()
            } else {
                let fallback = if series_content_type.is_empty() {
                    "1004"
                } else {
                    series_content_type.as_str()
                };
                episode_content_type(&item.content_type.to_string(), fallback)
            };
            let number = item.number;
            let vid_index = if number > 0 && number <= MAX_SAFE_INTEGER {
                number
            } else {
                (index + 1) as i64
            };
            let cover = {
                let own = normalize_cover_url(&item.cover_url);
                if own.is_empty() {
                    series_cover.clone()
                } else {
                    own
                }
            };
            let episode = json!({
                "vid": vid,
                "vid_index": vid_index,
                "title": item.title.clone(),
                "series_id": sid,
                "series_title": series_title,
                "cover": cover,
                "content_type": content_type,
                "web_available": Value::Null,
                "locked": !item.playable,
            });
            episodes.push((vid_index, episode));
        }
        episodes.sort_by_key(|(index, _)| *index);
        let unique_vids: HashSet<String> = episodes
            .iter()
            .map(|(_, ep)| ep["vid"].as_str().unwrap_or("").to_string())
            .collect();
        let unique_indexes: HashSet<i64> = episodes.iter().map(|(index, _)| *index).collect();
        if unique_vids.len() != episodes.len()
            || unique_indexes.len() != episodes.len()
            || series.summary.episode_count > episodes.len() as i64
        {
            return Err(OhgError::invalid_response("openhongguo 分集列表不完整"));
        }
        let top_content_type = if !requested_content_type.is_empty() {
            requested_content_type.clone()
        } else if !series_content_type.is_empty() {
            series_content_type.clone()
        } else {
            episodes
                .first()
                .and_then(|(_, ep)| ep["content_type"].as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("1004")
                .to_string()
        };
        let cover = if !series_cover.is_empty() {
            series_cover.clone()
        } else {
            episodes
                .first()
                .and_then(|(_, ep)| ep["cover"].as_str())
                .unwrap_or("")
                .to_string()
        };
        let episode_values: Vec<Value> = episodes.into_iter().map(|(_, ep)| ep).collect();
        Ok(json!({
            "series_id": sid,
            "series_title": series_title,
            "cover": cover,
            "description": series.summary.description,
            "content_type": top_content_type,
            "total": episode_values.len(),
            "web_accessible_episodes": Value::Null,
            "episodes": episode_values,
            "source": "openhongguo",
        }))
    }

    pub fn search(&self, keyword: &str, options: &Value) -> Result<Value, OhgError> {
        if self.limited() {
            return Err(Self::cooldown_error());
        }
        let query = keyword.trim().to_string();
        if query.is_empty() || query.chars().count() > 200 {
            return Err(OhgError::invalid_options("openhongguo 搜索词无效"));
        }
        let page_value = match options.get("page") {
            None | Some(Value::Null) => Some(Value::from(1)),
            Some(v) => Some(v.clone()),
        };
        let page = integer_in_range(page_value.as_ref(), 1, 50)
            .ok_or_else(|| OhgError::invalid_options("openhongguo 搜索页码需为 1 至 50 的整数"))?;
        let cursor_value = match options.get("cursor") {
            Some(Value::Object(obj)) => obj.get("value").cloned(),
            Some(v) => Some(v.clone()),
            None => None,
        };
        let cursor = match cursor_value {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) if s.is_empty() => String::new(),
            Some(Value::String(s)) => s,
            Some(_) => return Err(OhgError::invalid_options("openhongguo 搜索分页游标无效")),
        };
        if cursor.encode_utf16().count() > 8192 || (page > 1 && cursor.is_empty()) {
            return Err(OhgError::invalid_options("openhongguo 搜索分页游标无效"));
        }
        let page_size = match options.get("pageSize") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                integer_in_range(Some(v), 1, 100)
                    .ok_or_else(|| OhgError::invalid_options("openhongguo 搜索页大小无效"))?,
            ),
        };
        let filters = match options.get("filters") {
            None | Some(Value::Null) => None,
            Some(Value::Array(items)) => {
                if items.len() > 16 {
                    return Err(OhgError::invalid_options("openhongguo 搜索筛选条件无效"));
                }
                let mut out = Vec::new();
                for item in items {
                    match item {
                        Value::String(s) if !s.trim().is_empty() => out.push(s.clone()),
                        _ => return Err(OhgError::invalid_options("openhongguo 搜索筛选条件无效")),
                    }
                }
                Some(out)
            }
            Some(_) => return Err(OhgError::invalid_options("openhongguo 搜索筛选条件无效")),
        };
        let requested_timeout = {
            let n = js_number(options.get("timeoutMs"));
            if n > 0.0 {
                n as i64
            } else {
                DEFAULT_SEARCH_TIMEOUT_MS
            }
        };
        let deadline = {
            let n = js_number(options.get("deadline"));
            if n > 0.0 {
                n as i64
            } else {
                0
            }
        };
        let system_now = system_now_ms();
        let remaining = if deadline > 0 {
            deadline.saturating_sub(system_now)
        } else {
            requested_timeout
        };
        let timeout = requested_timeout.min(remaining).max(1);
        if deadline > 0 && remaining <= 0 {
            return Err(OhgError::new("ETIMEDOUT", "请求超时"));
        }
        let search_options = SearchOptions {
            cursor,
            page_size: page_size.unwrap_or(0),
            tab: String::new(),
            filters: filters.unwrap_or_default(),
            timeout_ms: Some(timeout as u64),
        };
        let started = std::time::Instant::now();
        let outcome = (|| -> Result<Page, OhgError> {
            let gen = self.reset_generation();
            match self.client.search(&query, &search_options) {
                Ok(page) => Ok(page),
                Err(error) => {
                    self.note_failure(&error);
                    if !error.is_device_rejected() {
                        return Err(error);
                    }
                    let _ = self.reset_device_once(gen);
                    match self.client.search(&query, &search_options) {
                        Ok(page) => Ok(page),
                        Err(retry_error) => {
                            self.note_failure(&retry_error);
                            Err(retry_error)
                        }
                    }
                }
            }
        })();
        let elapsed = started.elapsed();
        if deadline > 0 && system_now_ms() >= deadline {
            return Err(OhgError::new("ETIMEDOUT", "请求超时"));
        }
        if elapsed.as_millis() as i64 >= timeout {
            return Err(OhgError::new("ETIMEDOUT", "请求超时"));
        }
        match outcome {
            Ok(page_result) => parse_search_page(&page_result.to_value(), page),
            Err(error) => {
                self.note_failure(&error);
                Err(error)
            }
        }
    }
}

pub fn default_source_client_options() -> ClientOptions {
    ClientOptions {
        retry_attempts: 1,
        device_resets: 0,
        timeout_ms: DEFAULT_TIMEOUT_MS,
        ..ClientOptions::default()
    }
}

pub fn default_source() -> &'static OpenhongguoSource<SystemTransport> {
    static SOURCE: OnceLock<OpenhongguoSource<SystemTransport>> = OnceLock::new();
    SOURCE.get_or_init(|| {
        OpenhongguoSource::new(
            SystemTransport,
            Arc::new(FileProfileStore::new(default_profile_path())),
            default_source_client_options(),
            ANONYMOUS_LIMIT_COOLDOWN_MS,
        )
        .expect("openhongguo default source")
    })
}

pub fn fetch_episode_list(series_id: &str, options: &Value) -> Result<Value, OhgError> {
    default_source().list(series_id, options)
}

pub fn fetch_play_url_single(vid: &str, options: &Value) -> Result<Value, OhgError> {
    default_source().resolve(vid, options)
}

pub fn search(keyword: &str, options: &Value) -> Result<Value, OhgError> {
    default_source().search(keyword, options)
}

pub fn fetch_episode_list_with<T: HttpTransport>(
    transport: &T,
    series_id: &str,
    options: &Value,
) -> Result<Value, OhgError> {
    let source = OpenhongguoSource::new(
        transport,
        Arc::new(MemoryProfileStore::new()),
        default_source_client_options(),
        ANONYMOUS_LIMIT_COOLDOWN_MS,
    )?;
    source.list(series_id, options)
}

pub fn fetch_play_url_single_with<T: HttpTransport>(
    transport: &T,
    vid: &str,
    options: &Value,
) -> Result<Value, OhgError> {
    let source = OpenhongguoSource::new(
        transport,
        Arc::new(MemoryProfileStore::new()),
        default_source_client_options(),
        ANONYMOUS_LIMIT_COOLDOWN_MS,
    )?;
    source.resolve(vid, options)
}

pub fn search_with<T: HttpTransport>(
    transport: &T,
    keyword: &str,
    options: &Value,
) -> Result<Value, OhgError> {
    let source = OpenhongguoSource::new(
        transport,
        Arc::new(MemoryProfileStore::new()),
        default_source_client_options(),
        ANONYMOUS_LIMIT_COOLDOWN_MS,
    )?;
    source.search(keyword, options)
}

/// Helper for the signed App `video_detail/v1` fallback used by the JS
/// orchestration after `openhongguo-source` fails.
#[derive(Clone, Debug, Default)]
pub struct SignedAppFallback {
    pub content_type: Option<String>,
    pub deadline_ms: i64,
}

impl SignedAppFallback {
    pub fn fetch_episode_list_with<T: HttpTransport>(
        &self,
        transport: &T,
        series_id: &str,
        get_identity: impl FnMut() -> Result<crate::app_runtime::Identity, crate::app_runtime::AppError>,
        reset_identity: impl FnMut(),
        now: i64,
    ) -> Result<Value, OhgError> {
        crate::app_runtime::fetch_app_episode_list_with(
            transport,
            series_id,
            self.content_type.as_deref(),
            self.deadline_ms,
            get_identity,
            reset_identity,
            now,
        )
        .map_err(|error| {
            let mut out = OhgError::new(&error.code, &error.message);
            if let Some(status) = error.status {
                out.http_status = status;
            }
            out.api_code = error.business_code;
            out
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering as AtomicOrdering};

    type Handler = Box<dyn FnMut(&HttpRequest, usize) -> Result<HttpResponse, String> + Send>;

    #[derive(Clone)]
    struct MockTransport {
        state: Arc<Mutex<MockState>>,
    }

    struct MockState {
        calls: Vec<HttpRequest>,
        handler: Handler,
    }

    impl MockTransport {
        fn new<F>(handler: F) -> Self
        where
            F: FnMut(&HttpRequest, usize) -> Result<HttpResponse, String> + Send + 'static,
        {
            Self {
                state: Arc::new(Mutex::new(MockState {
                    calls: Vec::new(),
                    handler: Box::new(handler),
                })),
            }
        }

        fn calls(&self) -> Vec<HttpRequest> {
            self.state.lock().unwrap().calls.clone()
        }
    }

    impl HttpTransport for MockTransport {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
            let mut state = self.state.lock().unwrap();
            let index = state.calls.len();
            state.calls.push(request.clone());
            (state.handler)(request, index)
        }
    }

    fn okay(body: impl Into<Vec<u8>>) -> Result<HttpResponse, String> {
        Ok(HttpResponse {
            status: 200,
            headers: HashMap::new(),
            body: body.into(),
            final_url: String::new(),
        })
    }

    fn okay_json(value: Value) -> Result<HttpResponse, String> {
        okay(value.to_string())
    }

    fn status(code: u16, body: impl Into<Vec<u8>>) -> Result<HttpResponse, String> {
        Ok(HttpResponse {
            status: code,
            headers: HashMap::new(),
            body: body.into(),
            final_url: String::new(),
        })
    }

    fn path_of(request: &HttpRequest) -> String {
        url::Url::parse(&request.url)
            .map(|u| u.path().to_string())
            .unwrap_or_default()
    }

    fn query_of(request: &HttpRequest) -> String {
        url::Url::parse(&request.url)
            .map(|u| u.query().unwrap_or("").to_string())
            .unwrap_or_default()
    }

    fn register_body() -> Value {
        json!({
            "new_user": 1,
            "device_id_str": "7100000000000001",
            "install_id_str": "7100000000000002"
        })
    }

    fn register_set_cookie_response() -> HttpResponse {
        let mut response = HttpResponse {
            status: 200,
            headers: HashMap::new(),
            body: serde_json::to_vec(&register_body()).unwrap(),
            final_url: String::new(),
        };
        response
            .headers
            .insert("Set-Cookie".into(), "ttreq=fixture-ticket; Path=/".into());
        response
    }

    fn search_body(has_more: bool, next_offset: i64, id: &str, title: &str) -> Value {
        json!({
            "code": 0,
            "message": "SUCCESS",
            "search_tabs": [{
                "tab_type": 11,
                "has_more": has_more,
                "next_offset": next_offset,
                "data": [{
                    "video_data": [{
                        "series_id": id,
                        "title": title,
                        "video_detail": {
                            "series_title": title,
                            "series_intro": "desc",
                            "episode_cnt": 42
                        }
                    }]
                }]
            }]
        })
    }

    fn series_batch_response(sid: &str, content_type: i64, count: i64, episodes: Value) -> Value {
        json!({
            "code": 0,
            "message": "ok",
            "data": {
                sid: {
                    "video_data": {
                        "series_id": sid,
                        "series_id_str": sid,
                        "series_title": "PUGC剧",
                        "series_intro": "A public synopsis.",
                        "series_cover": "javascript:alert(1)",
                        "episode_cnt": count,
                        "content_type": content_type,
                        "video_list": episodes
                    }
                }
            }
        })
    }

    const LIVE_SPADE: &str = "nLwSxG6JI85zhT//c7AK4HauO+lzrg7TdZwO0XWrP+J0pDypqQ==";

    fn playback_model(protected: bool) -> Value {
        let item = |url: &str, def: &str, codec: &str, w: i64, h: i64| {
            let mut obj = json!({
                "main_url": url,
                "video_meta": {
                    "definition": def,
                    "quality": "normal",
                    "codec_type": codec,
                    "vwidth": w,
                    "vheight": h,
                    "bitrate": 1000000,
                    "size": 1000000
                }
            });
            if protected {
                obj["encrypt_info"] = json!({
                    "encrypt": true,
                    "encryption_method": "cenc-aes-ctr",
                    "kid": "fixture-kid",
                    "spade_a": LIVE_SPADE
                });
            }
            obj
        };
        let mut high = item("https://cdn.example/high.mp4", "1080p", "hevc", 1080, 1920);
        high["backup_url"] = json!("https://backup.example/high.mp4");
        let mut dash = item("https://cdn.example/audio.m4a", "", "aac", 0, 0);
        dash["video_meta"]["vtype"] = json!("dash");
        json!({
            "status": 10,
            "video_id": "v-drm",
            "media_type": "video",
            "video_duration": 60.5,
            "url_expire": 1893456000,
            "video_list": [
                item("https://cdn.example/low.mp4", "720p", "h264", 720, 1280),
                high,
                item("https://cdn.example/high-h264.mp4", "1080p", "h264", 1080, 1920),
                item("https://cdn.example/bytevc2.mp4", "4k", "bytevc2", 2160, 3840),
                item("http://127.0.0.1/private.mp4", "4k", "h264", 2160, 3840),
                dash
            ]
        })
    }

    fn playback_envelope(model: Value, episode_id: &str) -> Value {
        let mut group = serde_json::Map::new();
        group.insert(
            episode_id.to_string(),
            json!({"video_model": model.to_string()}),
        );
        json!({
            "code": 0,
            "message": "ok",
            "data": {"1004": Value::Object(group)}
        })
    }

    #[test]
    fn anonymized_profile_uuids_and_file_store_permissions() {
        let raw: Vec<u8> = (0u8..72).collect();
        let profile = new_anonymous_device_profile_from_bytes(&raw, 1_700_000_000_123).unwrap();
        assert_eq!(profile.cdid, "00010203-0405-4607-8809-0a0b0c0d0e0f");
        assert_eq!(profile.openudid, "1011121314151617");
        assert_eq!(profile.clientudid, "18191a1b-1c1d-4e1f-a021-222324252627");
        assert_eq!(profile.oaid_id, "28292a2b-2c2d-4e2f-b031-323334353637");
        assert_eq!(profile.req_id, "38393a3b-3c3d-4e3f-8041-424344454647");
        assert_eq!(profile.created_at, "2023-11-14T22:13:20.123Z");

        let dir = std::env::temp_dir().join(format!("ohg-profile-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("openhongguo").join("anonymous.json");
        let store = FileProfileStore::new(&path);
        assert!(store.load().unwrap().is_none());
        let mut saved = profile.clone();
        saved.device_id_str = "7100000000000001".into();
        saved.install_id_str = "7100000000000002".into();
        saved.ttreq = "ticket".into();
        saved.device = Some(Device::default());
        store.save(&saved).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert!(!Path::new(&format!("{}.{}.tmp", path.display(), std::process::id())).exists());
        let loaded = store.load().unwrap().unwrap();
        assert_eq!(loaded.device_id_str, "7100000000000001");
        assert_eq!(loaded.ttreq, "ticket");
        assert_eq!(loaded.device.unwrap().model, "23127PN0CC");
        store.reset().unwrap();
        assert!(store.load().unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);

        let invalid = Device {
            model: "x; evil".into(),
            ..Device::default()
        };
        assert!(invalid.validate().is_err());
        let fixed = Device::default();
        assert_eq!(user_agent(&fixed), "com.phoenix.read/73932 (Linux; U; Android 14; zh_CN; 23127PN0CC; Build/UKQ1.230804.001; Cronet/TTNetVersion:8d40f833 2026-03-03 QuicVersion:21ac1950 2025-11-18)");
    }

    #[test]
    fn registration_list_and_content_type_shape_match_openhongguo_source() {
        let sid = "7700000000000000003";
        let transport = MockTransport::new(move |request, _| match path_of(request).as_str() {
            PATH_REGISTER => {
                assert_eq!(request.method, "POST");
                assert!(request
                    .body
                    .as_ref()
                    .unwrap()
                    .starts_with(&[0x74, 0x63, 0x05, 0x10, 0x00, 0x00]));
                assert!(query_of(request).contains("req_id="));
                assert!(query_of(request).contains("tt_data=a"));
                assert!(!request.headers.get("X-SS-STUB").unwrap().is_empty());
                assert!(request.headers["User-Agent"].contains("com.phoenix.read/73932 "));
                okay_json(register_body())
            }
            PATH_SERIES_BATCH => {
                assert_eq!(request.method, "POST");
                let body: Value = serde_json::from_slice(request.body.as_ref().unwrap()).unwrap();
                assert_eq!(body["series_id"], sid);
                assert_eq!(body["dr_scene"], "player");
                assert!(query_of(request)
                    .starts_with("iid=7100000000000002&device_id=7100000000000001&"));
                assert!(!request.headers["x-gorgon"].is_empty());
                assert!(!request.headers["x-ss-stub"].is_empty());
                okay_json(series_batch_response(
                    sid,
                    1001,
                    2,
                    json!([
                        {
                            "vid": "7700000000000000301",
                            "vid_index": 1,
                            "title": "第1集",
                            "series_id": sid,
                            "disable_play": false,
                            "cover": "https://img.example/ep1.jpg",
                            "content_type": 1001
                        },
                        {
                            "vid": "7700000000000000302",
                            "vid_index": 2,
                            "title": "第2集",
                            "series_id": sid,
                            "disable_play": true,
                            "cover": "file:///etc/passwd"
                        }
                    ]),
                ))
            }
            _ => status(404, ""),
        });
        let source = OpenhongguoSource::with_transport(transport.clone());
        let result = source.list(sid, &json!({})).unwrap();
        assert_eq!(result["series_id"], sid);
        assert_eq!(result["content_type"], "1001");
        assert_eq!(result["cover"], "https://img.example/ep1.jpg");
        assert_eq!(result["source"], "openhongguo");
        assert_eq!(result["total"], 2);
        assert_eq!(result["web_accessible_episodes"], Value::Null);
        assert_eq!(result["episodes"][0]["content_type"], "1001");
        assert_eq!(result["episodes"][1]["content_type"], "1001");
        assert_eq!(
            result["episodes"][0]["cover"],
            "https://img.example/ep1.jpg"
        );
        assert_eq!(result["episodes"][1]["cover"], "");
        assert_eq!(result["episodes"][0]["locked"], false);
        assert_eq!(result["episodes"][1]["locked"], true);
        assert_eq!(result["episodes"][0]["vid_index"], 1);
        assert_eq!(result["episodes"][0]["web_available"], Value::Null);
        let overridden = source.list(sid, &json!({"content_type": "1004"})).unwrap();
        assert_eq!(overridden["content_type"], "1004");
        assert_eq!(overridden["episodes"][0]["content_type"], "1004");
        assert_eq!(overridden["episodes"][1]["content_type"], "1004");
        let calls = transport.calls();
        // The fixture registration sets no ttreq cookie, so ensureSearchGuest
        // registers again on each search-scene read (Go SDK behavior).
        assert_eq!(
            calls.iter().filter(|c| path_of(c) == PATH_REGISTER).count(),
            2
        );
        assert!(source.list("bad", &json!({})).is_err());
    }

    #[test]
    fn registration_cookies_are_sent_on_search_and_gzip_responses_decode() {
        use flate2::write::GzEncoder;
        let transport = MockTransport::new(move |request, _| match path_of(request).as_str() {
            PATH_REGISTER => {
                let mut response = HttpResponse {
                    status: 200,
                    headers: HashMap::new(),
                    body: serde_json::to_vec(&register_body()).unwrap(),
                    final_url: String::new(),
                };
                response.headers.insert(
                    "Set-Cookie".into(),
                    "store-region=cn; Path=/\nstore-region-src=did; Path=/\ninstall_id=7100000000000002; Path=/\nttreq=fixture-ticket-value; Path=/".into(),
                );
                Ok(response)
            }
            PATH_SEARCH => {
                let cookie = request.headers.get("Cookie").cloned().unwrap_or_default();
                assert!(cookie.contains("passport_csrf_token=;"));
                assert!(cookie.contains("install_id=7100000000000002"));
                assert!(cookie.contains("ttreq=fixture-ticket-value"));
                assert!(cookie.contains("store-region=cn"));
                assert!(cookie.contains("store-region-src=did"));
                assert!(query_of(request)
                    .starts_with("iid=7100000000000002&device_id=7100000000000001&"));
                assert!(request.headers.contains_key("x-reading-request"));
                let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
                encoder
                    .write_all(
                        search_body(false, 0, "7700000000000000221", "压缩搜索")
                            .to_string()
                            .as_bytes(),
                    )
                    .unwrap();
                let compressed = encoder.finish().unwrap();
                let mut response = HttpResponse {
                    status: 200,
                    headers: HashMap::new(),
                    body: compressed,
                    final_url: String::new(),
                };
                response
                    .headers
                    .insert("content-encoding".into(), "gzip".into());
                Ok(response)
            }
            _ => status(404, ""),
        });
        let source = OpenhongguoSource::with_transport(transport.clone());
        let result = source.search("测试剧", &json!({})).unwrap();
        assert_eq!(result["results"][0]["series_title"], "压缩搜索");
        assert_eq!(
            transport
                .calls()
                .iter()
                .filter(|c| path_of(c) == PATH_REGISTER)
                .count(),
            1
        );
        let _ = source.search("测试剧", &json!({})).unwrap();
        assert_eq!(
            transport
                .calls()
                .iter()
                .filter(|c| path_of(c) == PATH_REGISTER)
                .count(),
            1
        );
    }

    #[test]
    fn partial_and_duplicate_episode_lists_fail_closed() {
        let sid = "7700000000000000002";
        let transport = MockTransport::new(move |request, _| match path_of(request).as_str() {
            PATH_REGISTER => okay_json(register_body()),
            PATH_SERIES_BATCH => okay_json(series_batch_response(
                sid,
                1001,
                80,
                json!([{
                    "vid": "7700000000000000201",
                    "vid_index": 1,
                    "title": "第1集",
                    "series_id": sid
                }]),
            )),
            _ => status(404, ""),
        });
        let source = OpenhongguoSource::with_transport(transport);
        let error = source.list(sid, &json!({})).unwrap_err();
        assert_eq!(error.code, "INVALID_RESPONSE");
        assert!(error.message.contains("不完整"));

        let sid2 = "7700000000000000001";
        let transport2 = MockTransport::new(move |request, _| match path_of(request).as_str() {
            PATH_REGISTER => okay_json(register_body()),
            PATH_SERIES_BATCH => okay_json(series_batch_response(
                sid2,
                1004,
                2,
                json!([
                    {
                        "vid": "7700000000000000211",
                        "vid_index": 1,
                        "title": "第1集",
                        "series_id": sid2
                    },
                    {
                        "vid": "7700000000000000212",
                        "vid_index": 1,
                        "title": "第2集",
                        "series_id": sid2
                    }
                ]),
            )),
            _ => status(404, ""),
        });
        let source2 = OpenhongguoSource::with_transport(transport2);
        let error = source2.list(sid2, &json!({})).unwrap_err();
        assert_eq!(error.code, "INVALID_RESPONSE");
        assert!(error.message.contains("不完整"));
    }

    #[test]
    fn search_pagination_validation_and_timeout() {
        let transport = MockTransport::new(move |request, _| match path_of(request).as_str() {
            PATH_REGISTER => okay_json(register_body()),
            PATH_SEARCH => okay_json(search_body(true, 40, "7700000000000000221", "服务端搜索")),
            _ => status(404, ""),
        });
        let source = OpenhongguoSource::with_transport(transport.clone());
        let result = source
            .search(
                "测试剧",
                &json!({
                    "page": 2,
                    "cursor": {"value": "20"},
                    "pageSize": 20,
                    "filters": ["content_type_short_play"],
                    "deadline": system_now_ms() + 5000
                }),
            )
            .unwrap();
        let search_queries: Vec<String> = transport
            .calls()
            .iter()
            .filter(|c| path_of(c) == PATH_SEARCH)
            .map(query_of)
            .collect();
        assert!(search_queries[0].contains("count=20&offset=20"));
        assert!(search_queries[0].contains("selected_items=content_type_short_play"));
        assert_eq!(
            result,
            json!({
                "success": true,
                "results": [{
                    "series_id": "7700000000000000221",
                    "series_title": "服务端搜索",
                    "cover": "",
                    "episode_count": 42
                }],
                "page": 2,
                "total": 0,
                "totalPages": 0,
                "hasMore": true,
                "nextPage": 3,
                "channel": "openhongguo",
                "cursor": {"value": "40"}
            })
        );
        let final_page = source
            .search("测试剧", &json!({"page": 50, "cursor": "20"}))
            .unwrap();
        assert_eq!(final_page["hasMore"], false);
        assert_eq!(final_page["nextPage"], Value::Null);

        let before = transport.calls().len();
        let err = source.search("测试剧", &json!({"page": 2})).unwrap_err();
        assert_eq!(err.code, "INVALID_OPTIONS");
        let err = source.search("   ", &json!({})).unwrap_err();
        assert_eq!(err.code, "INVALID_OPTIONS");
        let err = source
            .search("测试剧", &json!({"pageSize": 0}))
            .unwrap_err();
        assert_eq!(err.code, "INVALID_OPTIONS");
        let err = source
            .search("测试剧", &json!({"filters": ["ok", ""]}))
            .unwrap_err();
        assert_eq!(err.code, "INVALID_OPTIONS");
        assert_eq!(transport.calls().len(), before + 0);

        let parse_bad = parse_search_page(
            &json!({"items": [{"id": 1, "title": ""}], "has_more": false}),
            1,
        )
        .unwrap_err();
        assert_eq!(parse_bad.code, "INVALID_RESPONSE");
        let empty_page = parse_search_page(&json!({"items": [], "has_more": false}), 1).unwrap();
        assert_eq!(empty_page["results"].as_array().unwrap().len(), 0);
        let missing_cursor =
            parse_search_page(&json!({"items": [], "has_more": true}), 1).unwrap_err();
        assert_eq!(missing_cursor.code, "INVALID_RESPONSE");
        let bad_cursor =
            parse_search_page(&json!({"items": [], "has_more": false, "cursor": 2}), 1)
                .unwrap_err();
        assert_eq!(bad_cursor.code, "INVALID_RESPONSE");
        let bad_count = parse_search_page(
            &json!({"items": [{"id": "123", "title": "x", "episode_count": "x"}], "has_more": false}),
            1,
        )
        .unwrap_err();
        assert_eq!(bad_count.code, "INVALID_RESPONSE");
        let dedup = parse_search_page(
            &json!({"items": [
                {"id": "123", "title": " A "},
                {"id": "123", "title": "B"}
            ], "has_more": true, "cursor": "c"}),
            50,
        )
        .unwrap();
        assert_eq!(dedup["results"].as_array().unwrap().len(), 1);
        assert_eq!(dedup["results"][0]["series_title"], "A");
        assert_eq!(dedup["hasMore"], false);
        assert_eq!(dedup["nextPage"], Value::Null);

        let slow = MockTransport::new(move |request, _| match path_of(request).as_str() {
            PATH_REGISTER => okay_json(register_body()),
            PATH_SEARCH => {
                std::thread::sleep(Duration::from_millis(25));
                okay_json(search_body(false, 0, "7700000000000000221", "慢"))
            }
            _ => status(404, ""),
        });
        let slow_source = OpenhongguoSource::with_transport(slow);
        let timed_out = slow_source
            .search("超时", &json!({"timeoutMs": 5}))
            .unwrap_err();
        assert_eq!(timed_out.code, "ETIMEDOUT");
    }

    #[test]
    fn cooldown_and_device_reset_recovery_match_source_contract() {
        let clock = Arc::new(AtomicI64::new(1000));
        let search_calls = Arc::new(AtomicUsize::new(0));
        let register_calls = Arc::new(AtomicUsize::new(0));
        let search_counter = search_calls.clone();
        let register_counter = register_calls.clone();
        let transport = MockTransport::new(move |request, _| match path_of(request).as_str() {
            PATH_REGISTER => {
                let n = register_counter.fetch_add(1, AtomicOrdering::SeqCst);
                let mut response = register_set_cookie_response();
                if n > 0 {
                    response.body = serde_json::to_vec(&json!({
                        "new_user": 1,
                        "device_id_str": "7100000000000011",
                        "install_id_str": "7100000000000012"
                    }))
                    .unwrap();
                }
                Ok(response)
            }
            PATH_SEARCH => {
                let n = search_counter.fetch_add(1, AtomicOrdering::SeqCst);
                match n {
                    0 => okay(Vec::new()),
                    1 => okay_json(json!({"BaseResp": {"StatusCode": 263175}})),
                    _ => okay_json(search_body(false, 0, "7700000000000000301", "恢复成功")),
                }
            }
            _ => status(404, ""),
        });
        let mut options = default_source_client_options();
        let clock_for_client = clock.clone();
        options.clock = Some(Arc::new(move || {
            clock_for_client.load(AtomicOrdering::SeqCst)
        }));
        let source = OpenhongguoSource::new(
            transport.clone(),
            Arc::new(MemoryProfileStore::new()),
            options,
            ANONYMOUS_LIMIT_COOLDOWN_MS,
        )
        .unwrap();
        let first = source.search("受限", &json!({})).unwrap_err();
        assert_eq!(first.code, "ANONYMOUS_LIMITED");
        let limited = source.search("冷却", &json!({})).unwrap_err();
        assert_eq!(limited.code, "ANONYMOUS_LIMITED");
        assert!(limited.cooldown);
        assert_eq!(search_calls.load(AtomicOrdering::SeqCst), 1);
        clock.store(61001, AtomicOrdering::SeqCst);
        let recovered = source.search("恢复", &json!({})).unwrap();
        assert_eq!(recovered["results"][0]["series_title"], "恢复成功");
        assert_eq!(register_calls.load(AtomicOrdering::SeqCst), 2);
        assert_eq!(search_calls.load(AtomicOrdering::SeqCst), 3);
        assert_eq!(
            transport
                .calls()
                .iter()
                .filter(|c| path_of(c) == PATH_SERIES_BATCH)
                .count(),
            0
        );
    }

    #[test]
    fn resolve_maps_drm_playback_quality_and_candidates() {
        let episode_id = "7100000000000201";
        let transport = MockTransport::new(move |request, _| match path_of(request).as_str() {
            PATH_REGISTER => okay_json(register_body()),
            PATH_PLAYBACK_V5 => {
                assert_eq!(request.method, "POST");
                assert_eq!(
                    request.headers.get("Content-Encoding").map(String::as_str),
                    Some("gzip")
                );
                assert_eq!(
                    request.headers.get("User-Agent").map(String::as_str),
                    Some(playback_user_agent(&Device::default()).as_str())
                );
                assert!(!request.headers.contains_key("x-argus"));
                assert!(!request.headers.contains_key("x-ladon"));
                assert!(!request.headers.contains_key("x-gorgon"));
                assert!(!request.headers["x-medusa"].is_empty());
                assert!(!request.headers["x-helios"].is_empty());
                assert!(query_of(request)
                    .starts_with("device_platform=android&os=android&ssmix=a&_rticket="));
                let body = request.body.as_ref().unwrap();
                let mut decoder = GzDecoder::new(&body[..]);
                let mut plain = String::new();
                decoder.read_to_string(&mut plain).unwrap();
                assert!(plain.contains(r#""mixed_video_id_map":{"1004":["7100000000000201"]}"#));
                assert!(plain.contains(r#""device_level":1"#));
                okay_json(playback_envelope(playback_model(true), episode_id))
            }
            PATH_PLAYBACK => status(404, ""),
            _ => status(404, ""),
        });
        let source = OpenhongguoSource::with_transport(transport);
        let result = source
            .resolve(episode_id, &json!({"quality": "auto"}))
            .unwrap();
        assert_eq!(result["sourceProvider"], "openhongguo");
        assert_eq!(result["codec"], "h264");
        assert_eq!(result["url"], "https://cdn.example/high-h264.mp4");
        assert_eq!(result["contentKey"], "1be760855c48a8c86000eeb8c5bb1010");
        assert_eq!(result["vid"], episode_id);
        assert_eq!(result["userAgent"], "okhttp/4.12.0");
        let candidates = result["candidates"].as_array().unwrap();
        assert!(!candidates.is_empty());
        assert!(candidates.iter().all(|item| {
            let url = item["url"].as_str().unwrap_or("");
            !url.contains("127.0.0.1") && !url.contains("bytevc2") && !url.contains("audio.m4a")
        }));
        assert!(candidates
            .iter()
            .any(|item| item["url"] == "https://backup.example/high.mp4"));
        assert!(candidates
            .iter()
            .all(|item| item["contentKey"] == "1be760855c48a8c86000eeb8c5bb1010"));
    }

    #[test]
    fn resolve_quality_failures_and_legacy_route_fallback() {
        let episode_id = "7100000000000201";
        let protected_missing_key =
            MockTransport::new(move |request, _| match path_of(request).as_str() {
                PATH_REGISTER => okay_json(register_body()),
                PATH_PLAYBACK_V5 => {
                    let mut model = playback_model(true);
                    for item in model["video_list"].as_array_mut().unwrap() {
                        item["encrypt_info"] = json!({
                            "encrypt": true,
                            "encryption_method": "cenc-aes-ctr",
                            "kid": "fixture-kid"
                        });
                    }
                    okay_json(playback_envelope(model, episode_id))
                }
                PATH_PLAYBACK => status(404, ""),
                _ => status(404, ""),
            });
        let source = OpenhongguoSource::with_transport(protected_missing_key);
        let error = source
            .resolve(episode_id, &json!({"quality": "auto"}))
            .unwrap_err();
        assert_eq!(error.code, "INVALID_RESPONSE");
        assert!(error.message.contains("内容密钥"));

        let quality_transport = MockTransport::new(move |request, _| {
            match path_of(request).as_str() {
                PATH_REGISTER => okay_json(register_body()),
                PATH_PLAYBACK_V5 => {
                    let model = json!({
                        "video_duration": 10,
                        "video_list": [{
                            "main_url": "https://cdn.example/low.mp4",
                            "video_meta": {"definition": "720p", "codec_type": "h264", "vwidth": 720, "vheight": 1280}
                        }]
                    });
                    okay_json(playback_envelope(model, episode_id))
                }
                PATH_PLAYBACK => status(404, ""),
                _ => status(404, ""),
            }
        });
        let source = OpenhongguoSource::with_transport(quality_transport);
        let error = source
            .resolve(episode_id, &json!({"quality": "1080p"}))
            .unwrap_err();
        assert_eq!(error.code, "QUALITY_UNAVAILABLE");
        assert_eq!(error.quality.as_deref(), Some("1080p"));
        let error = source.resolve(
            episode_id,
            &json!({"quality": "1080p", "allowLowerQuality": true}),
        );
        assert!(error.is_ok());

        let legacy_transport = MockTransport::new(move |request, _| {
            match path_of(request).as_str() {
                PATH_REGISTER => okay_json(register_body()),
                PATH_PLAYBACK_V5 => status(404, ""),
                PATH_PLAYBACK => {
                    assert_eq!(request.method, "POST");
                    assert!(request.headers["x-argus"].starts_with("8o"));
                    assert!(request.headers.contains_key("x-ladon"));
                    assert!(!request.headers.contains_key("x-medusa"));
                    let raw = r#"{
                    "code": 0,
                    "message": "ok",
                    "data": {
                        "video_model": "{\"status\":10,\"video_id\":\"v-clear\",\"media_type\":\"video\",\"video_duration\":42,\"url_expire\":1893456000,\"video_list\":[{\"main_url\":\"https://cdn.example/clear-360.mp4\",\"video_meta\":{\"definition\":\"360p\",\"quality\":\"normal\",\"codec_type\":\"h264\",\"vwidth\":360,\"vheight\":640}},{\"main_url\":\"https://cdn.example/clear-1080.mp4\",\"video_meta\":{\"definition\":\"1080p\",\"codec_type\":\"bytevc1\",\"vwidth\":1080,\"vheight\":1920}}]}"
                    }
                }"#;
                    okay(raw)
                }
                _ => status(404, ""),
            }
        });
        let source = OpenhongguoSource::with_transport(legacy_transport.clone());
        let result = source
            .resolve(episode_id, &json!({"quality": "auto"}))
            .unwrap();
        assert_eq!(result["url"], "https://cdn.example/clear-1080.mp4");
        assert_eq!(result["codec"], "hevc");
        assert_eq!(result["contentKey"], Value::Null);
        let paths: Vec<String> = legacy_transport.calls().iter().map(path_of).collect();
        assert!(paths.contains(&PATH_PLAYBACK_V5.to_string()));
        assert!(paths.contains(&PATH_PLAYBACK.to_string()));
    }

    #[test]
    fn select_streams_prefers_quality_and_h264_as_requested() {
        let stream = |url: &str, codec: &str, w: i64, h: i64, definition: &str| Stream {
            definition: definition.into(),
            codec: codec.into(),
            width: w,
            height: h,
            url: url.into(),
            ..Stream::default()
        };
        let playback = Playback {
            streams: vec![
                stream(
                    "https://cdn.example/h264-720.mp4",
                    "h264",
                    720,
                    1280,
                    "720p",
                ),
                stream(
                    "https://cdn.example/hevc-1080.mp4",
                    "hevc",
                    1080,
                    1920,
                    "1080p",
                ),
            ],
            ..Playback::default()
        };
        let best = select_streams(&playback, &json!({"quality": "auto"})).unwrap();
        assert_eq!(best[0].stream.url, "https://cdn.example/hevc-1080.mp4");
        assert_eq!(best[0].codec, "hevc");
        let compat =
            select_streams(&playback, &json!({"quality": "auto", "preferH264": true})).unwrap();
        assert_eq!(compat[0].stream.url, "https://cdn.example/h264-720.mp4");
        assert_eq!(compat[0].codec, "h264");
        let explicit = select_streams(
            &playback,
            &json!({"quality": "1080p", "allowLowerQuality": true}),
        )
        .unwrap();
        assert_eq!(explicit[0].stream.url, "https://cdn.example/hevc-1080.mp4");
        assert_eq!(explicit[0].codec, "hevc");
        let only_720 = Playback {
            streams: vec![stream(
                "https://cdn.example/h264-720.mp4",
                "h264",
                720,
                1280,
                "720p",
            )],
            ..Playback::default()
        };
        let err = select_streams(&only_720, &json!({"quality": "1080p"})).unwrap_err();
        assert_eq!(err.code, "QUALITY_UNAVAILABLE");
        let prefer_hevc = {
            let pb = Playback {
                streams: vec![
                    stream(
                        "https://cdn.example/h264-1080.mp4",
                        "h264",
                        1080,
                        1920,
                        "1080p",
                    ),
                    stream(
                        "https://cdn.example/hevc-1080b.mp4",
                        "hevc",
                        1080,
                        1920,
                        "1080p",
                    ),
                ],
                ..Playback::default()
            };
            select_streams(&pb, &json!({"quality": "auto", "preferCodec": "hevc"})).unwrap()
        };
        assert_eq!(
            prefer_hevc[0].stream.url,
            "https://cdn.example/hevc-1080b.mp4"
        );
    }

    #[test]
    fn protocol_parsers_and_spade_vectors_match_go_sdk() {
        let key = derive_spade_material(LIVE_SPADE).unwrap();
        assert_eq!(key.key, "1be760855c48a8c86000eeb8c5bb1010");
        assert_eq!(key.version, "1");
        for garbage in ["", "not base64 !!", "AAAA", "MTIzNDU2Nzg5MDEyMzQ1Ng=="] {
            assert!(derive_spade_material(garbage).is_err());
        }

        let series = json!({
            "code": "0",
            "data": {
                "video_data": {
                    "series_id_str": "7100000000000101",
                    "series_title": "Fixture",
                    "series_intro": "synopsis",
                    "episode_cnt": 2,
                    "video_list": [
                        {"vid": "7100000000000201", "vid_index": 0, "title": "共享", "series_id": "7100000000000101", "episode_cover": "https://media.invalid/ep1.jpg"},
                        {"vid": "7100000000000202", "vid_index": 1, "title": "共享", "series_id": "7100000000000101", "disable_play": true}
                    ]
                }
            }
        });
        let (parsed_series, episodes) = parse_series(series.to_string().as_bytes()).unwrap();
        assert_eq!(parsed_series.summary.id, "7100000000000101");
        assert_eq!(parsed_series.summary.episode_count, 2);
        assert_eq!(episodes[0].number, 1);
        assert_eq!(episodes[1].number, 2);
        assert_eq!(episodes[0].title, "第1集");
        assert_eq!(episodes[1].title, "第2集");
        assert!(!episodes[1].playable);
        assert_eq!(episodes[0].cover_url, "https://media.invalid/ep1.jpg");
        assert_eq!(parsed_series.summary.cover_expires_at, None);

        let batch = json!({
            "code": 0,
            "data": {
                "7100000000000101": {
                    "video_data": {
                        "series_id_str": "7100000000000101",
                        "series_title": "Fixture",
                        "episode_cnt": 1,
                        "video_list": [{"vid": "7100000000000201", "vid_index": 1, "title": "Episode One", "series_id": "7100000000000101"}]
                    }
                }
            }
        });
        let parsed_batch = parse_series_batch(batch.to_string().as_bytes()).unwrap();
        assert_eq!(parsed_batch.len(), 1);
        assert_eq!(
            parsed_batch["7100000000000101"].episodes[0].id,
            "7100000000000201"
        );

        let playback = json!({
            "code": 0,
            "message": "ok",
            "data": {
                "expire_time": 1893456000,
                "video_model": "{\"status\":10,\"video_id\":\"v-clear-fixture\",\"media_type\":\"video\",\"video_duration\":42,\"url_expire\":1893456000,\"video_list\":[{\"main_url\":\"https://media.invalid/clear-360.mp4\",\"backup_url\":\"https://media.invalid/clear-360-backup.mp4\",\"video_meta\":{\"definition\":\"360p\",\"quality\":\"normal\",\"codec_type\":\"h264\",\"vwidth\":360,\"vheight\":640,\"bitrate\":400000,\"size\":2000000}},{\"main_url\":\"https://media.invalid/clear-1080.mp4\",\"video_meta\":{\"definition\":\"1080p\",\"codec_type\":\"bytevc1\",\"vwidth\":1080,\"vheight\":1920,\"bitrate\":3000000,\"size\":9000000}}]}"
            }
        });
        let parsed_playback =
            parse_playback(playback.to_string().as_bytes(), "7100000000000201").unwrap();
        assert_eq!(parsed_playback.episode_id, "7100000000000201");
        assert_eq!(parsed_playback.video_id, "v-clear-fixture");
        assert_eq!(parsed_playback.duration_seconds, 42);
        assert_eq!(parsed_playback.expires_at, 1893456000);
        assert!(!parsed_playback.protected);
        assert_eq!(parsed_playback.streams.len(), 2);
        assert_eq!(
            parsed_playback.streams[0].url,
            "https://media.invalid/clear-360.mp4"
        );
        assert_eq!(
            parsed_playback.streams[0].backup_url,
            "https://media.invalid/clear-360-backup.mp4"
        );
        assert_eq!(parsed_playback.streams[1].codec, "bytevc1");
        assert_eq!(parsed_playback.streams[1].width, 1080);
        assert_eq!(parsed_playback.key_material, "");

        let dynamic = json!({
            "code": 0,
            "data": {
                "video_model": "{\"status\":10,\"video_id\":\"v-movie\",\"media_type\":\"video\",\"video_duration\":1500.0,\"url_expire\":1893456000,\"video_list\":[],\"dynamic_video\":{\"dynamic_type\":\"segment_base\",\"dynamic_video_list\":[{\"main_url\":\"https://media.invalid/movie-720.mp4\",\"video_meta\":{\"definition\":\"720p\",\"vtype\":\"dash\",\"codec_type\":\"bytevc1\",\"vwidth\":1274,\"vheight\":538}}],\"dynamic_audio_list\":[{\"main_url\":\"https://media.invalid/movie-audio.mp4\"}]}}"
            }
        });
        let dp = parse_playback(dynamic.to_string().as_bytes(), "7100000000000201").unwrap();
        assert_eq!(dp.streams[0].dash, true);
        assert_eq!(dp.audio_url, "https://media.invalid/movie-audio.mp4");
        assert_eq!(dp.duration_seconds, 1500);

        let mut protected = playback_model(true);
        let model = serde_json::from_value::<Value>(protected.clone()).unwrap();
        let _ = &mut protected;
        let pb = parse_playback(
            playback_envelope(model, "7100000000000201")
                .to_string()
                .as_bytes(),
            "7100000000000201",
        )
        .unwrap();
        assert!(pb.protected);
        assert_eq!(pb.key_material, LIVE_SPADE);
        let key = content_key(&pb).unwrap();
        assert_eq!(key.key, "1be760855c48a8c86000eeb8c5bb1010");
        let clear_pb = parse_playback(playback.to_string().as_bytes(), "7100000000000201").unwrap();
        assert_eq!(content_key(&clear_pb).unwrap_err().code, "NOT_PROTECTED");
    }

    #[test]
    fn concurrent_device_resets_coalesce_once() {
        let register_calls = Arc::new(AtomicUsize::new(0));
        let search_calls = Arc::new(AtomicUsize::new(0));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let reg_counter = register_calls.clone();
        let search_counter = search_calls.clone();
        let release_for_handler = release.clone();
        let transport = MockTransport::new(move |request, _| match path_of(request).as_str() {
            PATH_REGISTER => {
                let n = reg_counter.fetch_add(1, AtomicOrdering::SeqCst);
                if n > 0 {
                    let (lock, cv) = &*release_for_handler;
                    let mut started = lock.lock().unwrap();
                    while !*started {
                        started = cv.wait(started).unwrap();
                    }
                }
                let mut response = register_set_cookie_response();
                if n > 0 {
                    response.body = serde_json::to_vec(&json!({
                        "new_user": 1,
                        "device_id_str": "7100000000000011",
                        "install_id_str": "7100000000000012"
                    }))
                    .unwrap();
                }
                Ok(response)
            }
            PATH_SEARCH => {
                search_counter.fetch_add(1, AtomicOrdering::SeqCst);
                if query_of(request).contains("device_id=7100000000000001") {
                    okay_json(json!({"BaseResp": {"StatusCode": 263175}}))
                } else {
                    okay_json(search_body(false, 0, "7700000000000000301", "恢复成功"))
                }
            }
            _ => status(404, ""),
        });
        let source = Arc::new(OpenhongguoSource::with_transport(transport));
        let a = source.clone();
        let t1 = std::thread::spawn(move || a.search("并发", &json!({})));
        let b = source.clone();
        let t2 = std::thread::spawn(move || b.search("并发", &json!({})));
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while register_calls.load(AtomicOrdering::SeqCst) < 2
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        {
            let (lock, cv) = &*release;
            let mut started = lock.lock().unwrap();
            *started = true;
            cv.notify_all();
        }
        let ra = t1.join().unwrap();
        let rb = t2.join().unwrap();
        assert!(ra.is_ok());
        assert!(rb.is_ok());
        assert_eq!(register_calls.load(AtomicOrdering::SeqCst), 2);
    }

    #[test]
    fn tt_encrypt_and_register_plaintext_are_deterministic_shapes() {
        let profile = new_anonymous_device_profile_from_bytes(
            &(0u8..72).collect::<Vec<_>>(),
            1_700_000_000_123,
        )
        .unwrap();
        let mut profile = profile;
        profile.device = Some(Device::default());
        let plain = build_bootstrap_plaintext(&profile, 1_700_000_000_123).unwrap();
        let text = String::from_utf8(plain).unwrap();
        assert!(text.starts_with(r#"{"magic_tag":"ss_app_log","header":{"display_name":"红果免费短剧","update_version_code":73932"#));
        assert!(text.contains(r#""oaid":{"hw_id_version_code":"0","id":"28292a2b-2c2d-4e2f-b031-323334353637","is_track_limited":"false","query_times":"1","req_id":"28292a2b-2c2d-4e2f-b031-323334353637","take_ms":"6","time":"1699999999923"}"#));
        assert!(text.ends_with(r#","_gen_time":1700000000123}"#));
        let body = build_register_body(&profile, 1_700_000_000_123).unwrap();
        assert!(body.starts_with(&[0x74, 0x63, 0x05, 0x10, 0x00, 0x00]));
        assert!(body.len() > 6 + 32 + 64);
        assert_eq!(
            content_md5(&body),
            sign::hex_encode(&sign::md5_raw(&body)).to_uppercase()
        );
    }
}
