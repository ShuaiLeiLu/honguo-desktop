//! Live App source runtime compatible with `app-source.js`, `hongguo-app-search.js`,
//! `hongguo-app-catalog.js`, `hongguo-app-new.js` and `playback-device.js`.

use crate::app_playback_signature::sign_player;
use crate::app_playback_v5::{sign_playback_v5, PlaybackV5Input};
use crate::app_source::{parse_app_play_model, AppParseOptions, AppPlayError, VIDEO_UA as APP_UA};
use crate::cover::normalize_cover_url;
use crate::transport::HttpTransport;
use crate::web_guard::is_public_media_url;
use flate2::write::GzEncoder;
use flate2::Compression;
use hg_core::source_policy::{self, PolicyRoute};
use hg_net::http::HttpRequest;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

pub const REGISTER_PATH: &str = "/service/2/device_register/?tt_data=a&cronet_version=8d40f833_2026-03-03&ttnet_version=4.2.243.31-douyin&use_store_region_cookie=1";
pub const REGISTER_HOSTS: [&str; 5] = [
    "log5-applog-lf.fqnovel.com",
    "log5-applog-lq.fqnovel.com",
    "log5-applog-hl.fqnovel.com",
    "log3-applog-lf.fqnovel.com",
    "log.snssdk.com",
];
pub const REGISTER_URL: &str = "https://log5-applog-lf.fqnovel.com/service/2/device_register/?tt_data=a&cronet_version=8d40f833_2026-03-03&ttnet_version=4.2.243.31-douyin&use_store_region_cookie=1";
pub const REGISTER_REQUEST_DEADLINE_MS: i64 = 8_000;
pub const REGISTER_HOST_BUDGET_MS: i64 = 2_500;

static REGISTER_HOST_CURSOR: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static REGISTER_HOST_TEST_LOCK: Mutex<()> = Mutex::new(());
pub const VIDEO_API: &str =
    "https://api5-normal-sinfonlineb.fqnovel.com/novel/player/multi_video_model/v1/";
pub const VIDEO_DETAIL_API: &str =
    "https://api5-normal-sinfonlineb.fqnovel.com/novel/player/video_detail/v1/";
pub const VIDEO_TAB_API: &str =
    "https://api5-normal-sinfonlineb.fqnovel.com/reading/bookapi/video_tab/multi_video_model/v1/";
pub const PLAYER_API: &str =
    "https://api5-normal-sinfonlineb.fqnovel.com/novel/player/multi_video_model/player/v1";
pub const PRELOAD_API: &str =
    "https://reading.snssdk.com/novel/player/multi_video_model/preload/v1";
pub const MODEL_APIS: [&str; 2] = [
    "https://api5-normal-sinfonlinea.fqnovel.com/novel/player/video_model/v1/",
    "https://api5-normal-sinfonlinec.fqnovel.com/novel/player/video_model/v1/",
];
pub const SEARCH_API: &str =
    "https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v";
pub const VIDEO_UA: &str = APP_UA;
pub const SEARCH_UA: &str =
    "com.phoenix.read/72232 (Linux; U; Android 16; zh_CN; 25053RT47C; Build/BP2A.250605.031.A3)";
pub const KDF_SALT: [u8; 64] = [
    0x4d, 0xd4, 0xc2, 0xe6, 0xb8, 0x31, 0x62, 0x09, 0x0e, 0x52, 0xb3, 0xc7, 0xa6, 0x73, 0x3b, 0xa4,
    0x1c, 0xb2, 0x46, 0x2b, 0x82, 0x9a, 0xb5, 0x8a, 0x19, 0x6b, 0x39, 0xdb, 0x57, 0x17, 0x75, 0x24,
    0xf4, 0x9b, 0xaf, 0x7f, 0x08, 0xe8, 0xd6, 0x8d, 0x26, 0xa7, 0x2e, 0x37, 0xc1, 0xa9, 0x5a, 0x2f,
    0x1f, 0x05, 0xa5, 0x18, 0x92, 0xae, 0xf2, 0x94, 0x97, 0x32, 0xb6, 0x2a, 0x38, 0xaa, 0xdd, 0x58,
];
const APP_DETAIL_EDGE_HOSTS: [&str; 7] = [
    "api5-normal-sinfonlineb.fqnovel.com",
    "api5-normal-sinfonlinea.fqnovel.com",
    "api5-normal-sinfonlinec.fqnovel.com",
    "api5-normal-hl.fqnovel.com",
    "api5-normal-lf.fqnovel.com",
    "api3-normal-hl.fqnovel.com",
    "api3-normal-lq.fqnovel.com",
];

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn js_str(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
    }
}

fn trim_str(value: Option<&Value>) -> String {
    js_str(value).trim().to_string()
}

fn random_hex(bytes: usize) -> String {
    use rand::RngCore;
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_uuid() -> String {
    use rand::RngCore;
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!("{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],b[1],b[2],b[3],b[4],b[5],b[6],b[7],b[8],b[9],b[10],b[11],b[12],b[13],b[14],b[15])
}

fn random_u32() -> u32 {
    use rand::RngCore;
    rand::thread_rng().next_u32()
}

pub fn parse_search_integer(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(n)) => {
            let v = n.as_f64()?;
            if v >= 0.0 && v <= 9_007_199_254_740_991.0 && v.fract() == 0.0 {
                Some(v as i64)
            } else {
                None
            }
        }
        Some(Value::String(s))
            if !s.trim().is_empty() && s.trim().bytes().all(|b| b.is_ascii_digit()) =>
        {
            s.trim()
                .parse::<i64>()
                .ok()
                .filter(|v| *v <= 9_007_199_254_740_991)
        }
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceProfile {
    pub id: &'static str,
    pub device_model: &'static str,
    pub device_brand: &'static str,
    pub device_manufacturer: &'static str,
    pub os_version: &'static str,
    pub os_api: u32,
    pub density_dpi: u32,
    pub resolution: &'static str,
    pub rom: &'static str,
    pub rom_version: &'static str,
    pub build_id: &'static str,
}

impl DeviceProfile {
    pub fn profile_params(&self) -> Vec<(String, String)> {
        vec![
            ("device_type".into(), self.device_model.to_string()),
            ("device_brand".into(), self.device_brand.to_string()),
            ("os_version".into(), self.os_version.to_string()),
            ("os_api".into(), self.os_api.to_string()),
            ("resolution".into(), self.resolution.replace('x', "*")),
            ("dpi".into(), self.density_dpi.to_string()),
        ]
    }

    pub fn profile_ua(&self, version_code: &str) -> String {
        format!("com.phoenix.read/{version_code} (Linux; U; Android {}; zh_CN; {}; Build/{}; Cronet/TTNetVersion:04657795 2026-01-23 QuicVersion:c67e9834 2025-09-08)", self.os_version, self.device_model, self.build_id)
    }
}

/// 26 built-in Android device profiles matching `src/native/playback-device.js`.
pub const DEVICE_PROFILES: [DeviceProfile; 26] = [
    DeviceProfile {
        id: "redmi-25053rt47c",
        device_model: "25053RT47C",
        device_brand: "Redmi",
        device_manufacturer: "Redmi",
        os_version: "16",
        os_api: 36,
        density_dpi: 520,
        resolution: "1280x2772",
        rom: "eng.root.20231116.160340",
        rom_version: "W528JS release-keys",
        build_id: "BP2A.250605.031.A3",
    },
    DeviceProfile {
        id: "xiaomi-24117rk2cc",
        device_model: "24117RK2CC",
        device_brand: "Xiaomi",
        device_manufacturer: "Xiaomi",
        os_version: "15",
        os_api: 35,
        density_dpi: 480,
        resolution: "1440x3200",
        rom: "V816.0.12.0.VOKCNXM",
        rom_version: "AQ3A.240829.003 release-keys",
        build_id: "AQ3A.240829.003",
    },
    DeviceProfile {
        id: "oppo-pkb110",
        device_model: "PKB110",
        device_brand: "OPPO",
        device_manufacturer: "OPPO",
        os_version: "15",
        os_api: 35,
        density_dpi: 480,
        resolution: "1264x2780",
        rom: "PKB110_15.0.0.401",
        rom_version: "AP3A.240617.008 release-keys",
        build_id: "AP3A.240617.008",
    },
    DeviceProfile {
        id: "vivo-v2405a",
        device_model: "V2405A",
        device_brand: "vivo",
        device_manufacturer: "vivo",
        os_version: "15",
        os_api: 35,
        density_dpi: 480,
        resolution: "1260x2800",
        rom: "PD2405_A_15.0.9.5",
        rom_version: "AP3A.240905.015 release-keys",
        build_id: "AP3A.240905.015",
    },
    DeviceProfile {
        id: "honor-ptp-an10",
        device_model: "PTP-AN10",
        device_brand: "HONOR",
        device_manufacturer: "HONOR",
        os_version: "15",
        os_api: 35,
        density_dpi: 480,
        resolution: "1280x2800",
        rom: "MagicOS 9.0.0.145",
        rom_version: "HONORPTP-AN10 release-keys",
        build_id: "HONORPTP-AN10",
    },
    DeviceProfile {
        id: "oneplus-pjz110",
        device_model: "PJZ110",
        device_brand: "OnePlus",
        device_manufacturer: "OnePlus",
        os_version: "15",
        os_api: 35,
        density_dpi: 560,
        resolution: "1440x3168",
        rom: "PJZ110_15.0.0.305",
        rom_version: "AP3A.240617.008 release-keys",
        build_id: "AP3A.240617.008",
    },
    DeviceProfile {
        id: "redmi-24122rmc7c",
        device_model: "24122RMC7C",
        device_brand: "Redmi",
        device_manufacturer: "Xiaomi",
        os_version: "15",
        os_api: 35,
        density_dpi: 520,
        resolution: "1440x3200",
        rom: "OS2.0.10.0.VOMCNXM",
        rom_version: "AQ3A.240829.003 release-keys",
        build_id: "AQ3A.240829.003",
    },
    DeviceProfile {
        id: "redmi-24129rt7cc",
        device_model: "24129RT7CC",
        device_brand: "Redmi",
        device_manufacturer: "Xiaomi",
        os_version: "15",
        os_api: 35,
        density_dpi: 480,
        resolution: "1220x2712",
        rom: "OS2.0.8.0.VOJCNXM",
        rom_version: "AQ3A.240829.003 release-keys",
        build_id: "AQ3A.240829.003",
    },
    DeviceProfile {
        id: "xiaomi-2410dpn6cc",
        device_model: "2410DPN6CC",
        device_brand: "Xiaomi",
        device_manufacturer: "Xiaomi",
        os_version: "15",
        os_api: 35,
        density_dpi: 560,
        resolution: "1440x3200",
        rom: "OS2.0.14.0.VOACNXM",
        rom_version: "AQ3A.240812.002 release-keys",
        build_id: "AQ3A.240812.002",
    },
    DeviceProfile {
        id: "xiaomi-24031pn0dc",
        device_model: "24031PN0DC",
        device_brand: "Xiaomi",
        device_manufacturer: "Xiaomi",
        os_version: "15",
        os_api: 35,
        density_dpi: 560,
        resolution: "1440x3200",
        rom: "OS2.0.6.0.VNACNXM",
        rom_version: "AP3A.240905.015 release-keys",
        build_id: "AP3A.240905.015",
    },
    DeviceProfile {
        id: "xiaomi-24053py09c",
        device_model: "24053PY09C",
        device_brand: "Xiaomi",
        device_manufacturer: "Xiaomi",
        os_version: "14",
        os_api: 34,
        density_dpi: 480,
        resolution: "1236x2750",
        rom: "V816.0.9.0.UNJCNXM",
        rom_version: "UKQ1.231003.002 release-keys",
        build_id: "UKQ1.231003.002",
    },
    DeviceProfile {
        id: "oppo-pkc110",
        device_model: "PKC110",
        device_brand: "OPPO",
        device_manufacturer: "OPPO",
        os_version: "15",
        os_api: 35,
        density_dpi: 480,
        resolution: "1264x2780",
        rom: "PKC110_15.0.0.412",
        rom_version: "AP3A.240617.008 release-keys",
        build_id: "AP3A.240617.008",
    },
    DeviceProfile {
        id: "oppo-pkm110",
        device_model: "PKM110",
        device_brand: "OPPO",
        device_manufacturer: "OPPO",
        os_version: "15",
        os_api: 35,
        density_dpi: 480,
        resolution: "1272x2800",
        rom: "PKM110_15.0.0.308",
        rom_version: "AP3A.240617.008 release-keys",
        build_id: "AP3A.240617.008",
    },
    DeviceProfile {
        id: "oneplus-pkg110",
        device_model: "PKG110",
        device_brand: "OnePlus",
        device_manufacturer: "OnePlus",
        os_version: "15",
        os_api: 35,
        density_dpi: 480,
        resolution: "1264x2780",
        rom: "PKG110_15.0.0.402",
        rom_version: "AP3A.240617.008 release-keys",
        build_id: "AP3A.240617.008",
    },
    DeviceProfile {
        id: "realme-rmx5010",
        device_model: "RMX5010",
        device_brand: "realme",
        device_manufacturer: "realme",
        os_version: "15",
        os_api: 35,
        density_dpi: 480,
        resolution: "1264x2780",
        rom: "RMX5010_15.0.0.320",
        rom_version: "AP3A.240617.008 release-keys",
        build_id: "AP3A.240617.008",
    },
    DeviceProfile {
        id: "realme-rmx3850",
        device_model: "RMX3850",
        device_brand: "realme",
        device_manufacturer: "realme",
        os_version: "14",
        os_api: 34,
        density_dpi: 480,
        resolution: "1264x2780",
        rom: "RMX3850_14.1.0.510",
        rom_version: "UKQ1.230924.001 release-keys",
        build_id: "UKQ1.230924.001",
    },
    DeviceProfile {
        id: "vivo-v2408a",
        device_model: "V2408A",
        device_brand: "vivo",
        device_manufacturer: "vivo",
        os_version: "15",
        os_api: 35,
        density_dpi: 480,
        resolution: "1260x2800",
        rom: "PD2408_A_15.0.10.2",
        rom_version: "AP3A.240905.015 release-keys",
        build_id: "AP3A.240905.015",
    },
    DeviceProfile {
        id: "vivo-v2430a",
        device_model: "V2430A",
        device_brand: "vivo",
        device_manufacturer: "vivo",
        os_version: "15",
        os_api: 35,
        density_dpi: 480,
        resolution: "1260x2800",
        rom: "PD2430_A_15.0.7.4",
        rom_version: "AP3A.240905.015 release-keys",
        build_id: "AP3A.240905.015",
    },
    DeviceProfile {
        id: "iqoo-v2409a",
        device_model: "V2409A",
        device_brand: "iQOO",
        device_manufacturer: "vivo",
        os_version: "15",
        os_api: 35,
        density_dpi: 560,
        resolution: "1440x3168",
        rom: "PD2409_A_15.0.11.6",
        rom_version: "AP3A.240905.015 release-keys",
        build_id: "AP3A.240905.015",
    },
    DeviceProfile {
        id: "iqoo-v2425a",
        device_model: "V2425A",
        device_brand: "iQOO",
        device_manufacturer: "vivo",
        os_version: "15",
        os_api: 35,
        density_dpi: 480,
        resolution: "1260x2800",
        rom: "PD2425_A_15.0.8.3",
        rom_version: "AP3A.240905.015 release-keys",
        build_id: "AP3A.240905.015",
    },
    DeviceProfile {
        id: "honor-bvl-an16",
        device_model: "BVL-AN16",
        device_brand: "HONOR",
        device_manufacturer: "HONOR",
        os_version: "15",
        os_api: 35,
        density_dpi: 480,
        resolution: "1280x2800",
        rom: "MagicOS 9.0.0.152",
        rom_version: "HONORBVL-AN16 release-keys",
        build_id: "HONORBVL-AN16",
    },
    DeviceProfile {
        id: "honor-amp-an00",
        device_model: "AMP-AN00",
        device_brand: "HONOR",
        device_manufacturer: "HONOR",
        os_version: "15",
        os_api: 35,
        density_dpi: 480,
        resolution: "1224x2700",
        rom: "MagicOS 9.0.0.130",
        rom_version: "HONORAMP-AN00 release-keys",
        build_id: "HONORAMP-AN00",
    },
    DeviceProfile {
        id: "samsung-sm-s9280",
        device_model: "SM-S9280",
        device_brand: "samsung",
        device_manufacturer: "samsung",
        os_version: "14",
        os_api: 34,
        density_dpi: 560,
        resolution: "1440x3120",
        rom: "S9280ZCU4AXJ4",
        rom_version: "UP1A.231005.007 release-keys",
        build_id: "UP1A.231005.007",
    },
    DeviceProfile {
        id: "meizu-m481q",
        device_model: "M481Q",
        device_brand: "meizu",
        device_manufacturer: "meizu",
        os_version: "14",
        os_api: 34,
        density_dpi: 520,
        resolution: "1368x3192",
        rom: "Flyme 11.0.2.0A",
        rom_version: "UKQ1.231003.002 release-keys",
        build_id: "UKQ1.231003.002",
    },
    DeviceProfile {
        id: "nubia-nx733j",
        device_model: "NX733J",
        device_brand: "nubia",
        device_manufacturer: "ZTE",
        os_version: "15",
        os_api: 35,
        density_dpi: 480,
        resolution: "1216x2688",
        rom: "MyOS15.0.6_NX733J",
        rom_version: "AQ3A.240812.002 release-keys",
        build_id: "AQ3A.240812.002",
    },
    DeviceProfile {
        id: "motorola-xt2401-2",
        device_model: "XT2401-2",
        device_brand: "motorola",
        device_manufacturer: "motorola",
        os_version: "14",
        os_api: 34,
        density_dpi: 480,
        resolution: "1220x2712",
        rom: "U1UV34.33-42-5",
        rom_version: "U1UV34.33-42-5 release-keys",
        build_id: "U1UV34.33-42-5",
    },
];

static DEVICE_PROFILE_CURSOR: AtomicUsize = AtomicUsize::new(0);

pub fn current_device_profile() -> &'static DeviceProfile {
    &DEVICE_PROFILES[DEVICE_PROFILE_CURSOR.load(Ordering::Relaxed) % DEVICE_PROFILES.len()]
}

pub fn rotate_device_profile() -> &'static DeviceProfile {
    let next = DEVICE_PROFILE_CURSOR.fetch_add(1, Ordering::Relaxed) + 1;
    &DEVICE_PROFILES[next % DEVICE_PROFILES.len()]
}

pub fn reset_device_profile_cursor() {
    DEVICE_PROFILE_CURSOR.store(0, Ordering::Relaxed);
}

pub fn reset_register_host_cursor() {
    REGISTER_HOST_CURSOR.store(0, Ordering::SeqCst);
}

pub fn register_host_cursor() -> usize {
    REGISTER_HOST_CURSOR.load(Ordering::SeqCst)
}

pub fn register_host_url(index: usize) -> String {
    format!(
        "https://{}{}",
        REGISTER_HOSTS[index % REGISTER_HOSTS.len()],
        REGISTER_PATH
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisterHostError {
    pub code: Option<String>,
    pub status: Option<u16>,
    pub message: String,
}

impl RegisterHostError {
    pub fn is_retryable(&self) -> bool {
        if matches!(self.code.as_deref(), Some("ERR_CANCELED") | Some("ABORTED")) {
            return false;
        }
        if matches!(
            self.code.as_deref(),
            Some("ECONNABORTED") | Some("ETIMEDOUT")
        ) {
            return true;
        }
        if let Some(status) = self.status {
            if status == 403 || (500..=599).contains(&status) {
                return true;
            }
            if (400..=499).contains(&status) {
                return false;
            }
        }
        let lower = self.message.to_ascii_lowercase();
        if lower.contains("timed out") || lower.contains("timeout") || self.message.contains("超时")
        {
            return true;
        }
        matches!(
            self.code.as_deref(),
            Some("ENOTFOUND")
                | Some("EAI_AGAIN")
                | Some("ECONNRESET")
                | Some("ECONNREFUSED")
                | Some("EHOSTUNREACH")
                | Some("ENETUNREACH")
                | Some("EPIPE")
                | Some("ERR_NETWORK")
        )
    }
}

/// Iterate anonymous device-registration host candidates starting at the sticky
/// cursor within one 8 second overall deadline and a 2.5 second per-host
/// budget (remaining budget on the final host). Timeout, HTTP 403/5xx and
/// network failures fail over to the next host; a successful host becomes the
/// sticky cursor.
pub fn register_with_host_failover<T, N, F>(now: N, mut attempt: F) -> Result<T, RegisterHostError>
where
    N: Fn() -> i64,
    F: FnMut(usize, &str, i64) -> Result<T, RegisterHostError>,
{
    let request_deadline = now() + REGISTER_REQUEST_DEADLINE_MS;
    let mut last_error: Option<RegisterHostError> = None;
    for offset in 0..REGISTER_HOSTS.len() {
        let remaining = request_deadline - now();
        if remaining <= 0 {
            return Err(RegisterHostError {
                code: Some("ETIMEDOUT".into()),
                status: None,
                message: "Host registration timed out".into(),
            });
        }
        let host_index =
            (REGISTER_HOST_CURSOR.load(Ordering::SeqCst) + offset) % REGISTER_HOSTS.len();
        let host_budget_ms = if offset + 1 < REGISTER_HOSTS.len() {
            remaining.min(REGISTER_HOST_BUDGET_MS)
        } else {
            remaining
        };
        let url = register_host_url(host_index);
        match attempt(host_index, &url, host_budget_ms) {
            Ok(value) => {
                REGISTER_HOST_CURSOR.store(host_index, Ordering::SeqCst);
                return Ok(value);
            }
            Err(error) => {
                let retryable = error.is_retryable();
                last_error = Some(error);
                if offset + 1 >= REGISTER_HOSTS.len() || !retryable {
                    break;
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| RegisterHostError {
        code: Some("TIMEOUT".into()),
        status: None,
        message: "Host registration timed out".into(),
    }))
}

pub fn device_profile_by_id(profile_id: &str) -> Option<&'static DeviceProfile> {
    DEVICE_PROFILES.iter().find(|p| p.id == profile_id)
}

pub fn device_profile_for_identity(identity: &Identity) -> &'static DeviceProfile {
    device_profile_by_id(&identity.profile_id).unwrap_or_else(current_device_profile)
}

#[derive(Clone, Debug, Default)]
pub struct PlaybackState {
    pub playback_ready_at: i64,
    pub playback_rejection: Option<AppError>,
    pub playback_empty_rounds: i64,
    pub playback_identity_reset_at: i64,
    pub playback_v8_cooldown_until: i64,
}

impl PlaybackState {
    pub fn reset(&mut self) {
        self.playback_ready_at = 0;
        self.playback_rejection = None;
        self.playback_empty_rounds = 0;
        self.playback_identity_reset_at = 0;
        self.playback_v8_cooldown_until = 0;
    }

    pub fn to_value(&self) -> Value {
        json!({
            "readyAt": self.playback_ready_at,
            "rejected": self.playback_rejection.as_ref().map(|e| json!({
                "code": e.code, "message": e.message, "businessCode": e.business_code
            })),
            "emptyRounds": self.playback_empty_rounds,
            "identityResetAt": self.playback_identity_reset_at,
            "v8CooldownUntil": self.playback_v8_cooldown_until,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct AppSourceRuntime {
    pub playback: PlaybackState,
}

impl AppSourceRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset_playback_state(&mut self) {
        self.playback.reset();
        reset_register_host_cursor();
    }

    pub fn playback_state(&self) -> Value {
        self.playback.to_value()
    }
}

fn app_source_runtime() -> &'static Mutex<AppSourceRuntime> {
    static RUNTIME: OnceLock<Mutex<AppSourceRuntime>> = OnceLock::new();
    RUNTIME.get_or_init(|| Mutex::new(AppSourceRuntime::new()))
}

pub fn global_app_source_runtime() -> &'static Mutex<AppSourceRuntime> {
    app_source_runtime()
}

pub fn reset_playback_state() {
    app_source_runtime()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .reset_playback_state();
}

pub fn playback_state_snapshot() -> Value {
    app_source_runtime()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .playback_state()
}

#[derive(Clone, Debug)]
pub struct Identity {
    pub device_id: String,
    pub iid: String,
    pub cdid: String,
    pub profile_id: String,
    pub device_model: String,
    pub device_brand: String,
    pub device_manufacturer: String,
    pub os_version: String,
    pub os_api: u32,
    pub density_dpi: u32,
    pub resolution: String,
    pub build_id: String,
}

impl Identity {
    pub fn test_default() -> Self {
        Self {
            device_id: "7400000000000000001".into(),
            iid: "7400000000000000002".into(),
            cdid: "11111111-2222-4333-8444-555555555555".into(),
            profile_id: "redmi-25053rt47c".into(),
            device_model: "25053RT47C".into(),
            device_brand: "Redmi".into(),
            device_manufacturer: "Redmi".into(),
            os_version: "16".into(),
            os_api: 36,
            density_dpi: 520,
            resolution: "1280x2772".into(),
            build_id: "BP2A.250605.031.A3".into(),
        }
    }

    pub fn random_ids(profile_index: usize) -> Self {
        let p = &DEVICE_PROFILES[profile_index % DEVICE_PROFILES.len()];
        let mut device_id = String::from("74");
        while device_id.len() < 19 {
            device_id.push_str(
                &random_hex(4)
                    .chars()
                    .filter(|c| c.is_ascii_digit())
                    .collect::<String>(),
            );
        }
        device_id.truncate(19);
        let mut iid = String::from("74");
        while iid.len() < 19 {
            iid.push_str(
                &random_hex(4)
                    .chars()
                    .filter(|c| c.is_ascii_digit())
                    .collect::<String>(),
            );
        }
        iid.truncate(19);
        Self {
            device_id,
            iid,
            cdid: random_uuid(),
            profile_id: p.id.into(),
            device_model: p.device_model.into(),
            device_brand: p.device_brand.into(),
            device_manufacturer: p.device_manufacturer.into(),
            os_version: p.os_version.into(),
            os_api: p.os_api,
            density_dpi: p.density_dpi,
            resolution: p.resolution.into(),
            build_id: p.build_id.into(),
        }
    }

    pub fn from_device_profile(profile: &DeviceProfile) -> Self {
        Self {
            device_id: String::new(),
            iid: String::new(),
            cdid: String::new(),
            profile_id: profile.id.into(),
            device_model: profile.device_model.into(),
            device_brand: profile.device_brand.into(),
            device_manufacturer: profile.device_manufacturer.into(),
            os_version: profile.os_version.into(),
            os_api: profile.os_api,
            density_dpi: profile.density_dpi,
            resolution: profile.resolution.into(),
            build_id: profile.build_id.into(),
        }
    }

    fn profile_params(&self) -> Vec<(String, String)> {
        vec![
            ("device_type".into(), self.device_model.clone()),
            ("device_brand".into(), self.device_brand.clone()),
            ("os_version".into(), self.os_version.clone()),
            ("os_api".into(), self.os_api.to_string()),
            ("resolution".into(), self.resolution.replace('x', "*")),
            ("dpi".into(), self.density_dpi.to_string()),
        ]
    }

    fn profile_ua(&self, version_code: &str) -> String {
        format!("com.phoenix.read/{version_code} (Linux; U; Android {}; zh_CN; {}; Build/{}; Cronet/TTNetVersion:04657795 2026-01-23 QuicVersion:c67e9834 2025-09-08)", self.os_version, self.device_model, self.build_id)
    }

    fn device_identity(&self) -> Vec<(String, String)> {
        vec![
            ("iid".into(), self.iid.clone()),
            ("cdid".into(), self.cdid.clone()),
            ("device_id".into(), self.device_id.clone()),
        ]
    }
}

// ===================== request signing =====================

fn python_encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'*' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn python_url_encode(values: &[(String, String)]) -> String {
    values
        .iter()
        .map(|(k, v)| format!("{}={}", python_encode(k), python_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn gzip_bytes(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).map_err(|e| e.to_string())?;
    encoder.finish().map_err(|e| e.to_string())
}

fn policy_value_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[derive(Clone, Debug)]
pub struct AppRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

#[allow(clippy::too_many_arguments)]
fn signed_route(
    base: &str,
    values: &[(String, String)],
    body: Option<&[u8]>,
    route: Option<&PolicyRoute>,
    default_auth: &str,
    default_method: &str,
    field21_override: Option<u16>,
    user_agent: Option<&str>,
    now: i64,
) -> Result<AppRequest, String> {
    let mut profile = values.to_vec();
    let mut headers: Vec<(String, String)> = Vec::new();
    let fallback_ua = user_agent
        .filter(|v| !v.is_empty())
        .unwrap_or(VIDEO_UA)
        .to_string();
    if let Some(route) = route {
        if let Some(extra) = &route.values {
            for (k, v) in extra {
                let value = policy_value_string(v);
                if let Some(entry) = profile.iter_mut().find(|(ek, _)| ek == k) {
                    entry.1 = value;
                } else {
                    profile.push((k.clone(), value));
                }
            }
        }
        if let Some(extra) = &route.headers {
            for (k, v) in extra {
                let name = k.to_lowercase();
                let value = policy_value_string(v);
                if let Some(entry) = headers.iter_mut().find(|(ek, _)| ek.to_lowercase() == name) {
                    entry.1 = value;
                } else {
                    headers.push((name, value));
                }
            }
        }
    }
    let auth = route
        .map(|r| r.auth.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(default_auth);
    let method = default_method.to_string();
    let base_url = route
        .and_then(|r| r.url.clone())
        .unwrap_or_else(|| base.to_string());
    let ticket = now;
    let khronos = now / 1000;
    let body = body.map(|b| b.to_vec());
    let mut request = if auth == "player" {
        let mut pairs = profile.clone();
        pairs.push(("ts".into(), khronos.to_string()));
        pairs.push(("_rticket".into(), ticket.to_string()));
        let query = python_url_encode(&pairs);
        let sig = sign_player(
            &query,
            body.as_deref(),
            khronos,
            random_u32() as i32 as i64,
            random_u32().to_le_bytes(),
        );
        let mut headers_out = vec![
            (
                "User-Agent".to_string(),
                headers
                    .iter()
                    .find(|(k, _)| k == "user-agent")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| fallback_ua.clone()),
            ),
            (
                "Accept".to_string(),
                headers
                    .iter()
                    .find(|(k, _)| k == "accept")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| {
                        "application/json; charset=utf-8,application/x-protobuf".into()
                    }),
            ),
            ("sdk-version".to_string(), "2".into()),
            ("x-xs-from-web".to_string(), "0".into()),
            ("passport-sdk-version".to_string(), "5051452".into()),
            (
                "x-ss-dp".to_string(),
                profile
                    .iter()
                    .find(|(k, _)| k == "aid")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| "8662".into()),
            ),
        ];
        for (k, v) in sig {
            headers_out.push((k, v));
        }
        headers_out.push((
            "Content-Type".into(),
            "application/json; charset=UTF-8".into(),
        ));
        if body.is_some() {
            headers_out.push(("Content-Encoding".into(), "gzip".into()));
        }
        AppRequest {
            url: format!("{base_url}?{query}"),
            method,
            headers: headers_out,
            body,
        }
    } else if auth == "none" {
        let mut pairs = profile.clone();
        pairs.push(("ts".into(), khronos.to_string()));
        pairs.push(("_rticket".into(), ticket.to_string()));
        let query = python_url_encode(&pairs);
        let mut headers_out = vec![
            (
                "User-Agent".to_string(),
                headers
                    .iter()
                    .find(|(k, _)| k == "user-agent")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| fallback_ua.clone()),
            ),
            (
                "Accept".to_string(),
                headers
                    .iter()
                    .find(|(k, _)| k == "accept")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| "application/json".into()),
            ),
        ];
        if body.is_some() {
            headers_out.push((
                "Content-Type".into(),
                "application/json; charset=UTF-8".into(),
            ));
            headers_out.push(("Content-Encoding".into(), "gzip".into()));
        }
        AppRequest {
            url: format!("{base_url}?{query}"),
            method,
            headers: headers_out,
            body,
        }
    } else {
        let field21 = field21_override.or_else(|| {
            route
                .and_then(|r| r.field21)
                .map(|v| v.max(0.0).min(65535.0) as u16)
        });
        let signed = sign_playback_v5(&PlaybackV5Input {
            base: base_url.clone(),
            values: profile,
            body: body.clone(),
            now_ms: Some(now),
            field21,
        })?;
        let mut headers_out = vec![
            (
                "User-Agent".to_string(),
                headers
                    .iter()
                    .find(|(k, _)| k == "user-agent")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| "okhttp/4.12.0".into()),
            ),
            (
                "Accept".to_string(),
                headers
                    .iter()
                    .find(|(k, _)| k == "accept")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| "application/json".into()),
            ),
        ];
        for (k, v) in signed.headers {
            headers_out.push((k, v));
        }
        if body.is_some() {
            headers_out.push((
                "Content-Type".into(),
                "application/json; charset=utf-8".into(),
            ));
            headers_out.push(("Content-Encoding".into(), "gzip".into()));
        }
        AppRequest {
            url: signed.url,
            method,
            headers: headers_out,
            body,
        }
    };
    if auth == "player" || auth == "v5" {
        if let Some(route) = route {
            if let Some(extra) = &route.body {
                let _ = extra;
            }
        }
    }
    // Ensure no duplicate user-agent/accept from policy overrides are lost.
    for (k, v) in headers {
        if k == "user-agent" || k == "accept" {
            if let Some(entry) = request
                .headers
                .iter_mut()
                .find(|(ek, _)| ek.eq_ignore_ascii_case(&k))
            {
                entry.1 = v;
            }
        }
    }
    Ok(request)
}

pub fn playback_request(
    identity: &Identity,
    payload: Option<&str>,
    video_id: &str,
    route_id: &str,
    now: i64,
) -> Result<AppRequest, String> {
    let mut route = source_policy::route(route_id);
    if route_id == "legacy" {
        match route.as_mut() {
            Some(route) => {
                if route.auth.is_empty() {
                    route.auth = "player".into();
                }
            }
            None => {
                route = Some(PolicyRoute {
                    id: route_id.to_string(),
                    enabled: true,
                    order: 0,
                    auth: "player".into(),
                    url: None,
                    values: None,
                    body: None,
                    headers: None,
                    field21: None,
                });
            }
        }
    }
    let payload_text = payload.unwrap_or("");
    let body = gzip_bytes(payload_text.as_bytes())?;
    let values = if !video_id.is_empty() {
        let mut v = vec![
            ("aid".into(), "8662".into()),
            ("app_name".into(), "novelread".into()),
            ("version_code".into(), "74332".into()),
            ("version_name".into(), "7.4.3.32".into()),
            ("channel".into(), "vivo_8662_64".into()),
            ("device_platform".into(), "android".into()),
            ("device_type".into(), "PGT-AN10".into()),
            ("os_version".into(), "12".into()),
            ("update_version_code".into(), "74332".into()),
        ];
        v.extend(identity.device_identity());
        v
    } else {
        let mut v = vec![
            ("aid".into(), "8662".into()),
            ("app_name".into(), "novelread".into()),
            ("version_code".into(), "74332".into()),
            ("channel".into(), "update_64".into()),
            ("device_platform".into(), "android".into()),
            ("os".into(), "android".into()),
            ("ssmix".into(), "a".into()),
            ("language".into(), "zh".into()),
            ("manifest_version_code".into(), "74332".into()),
            ("update_version_code".into(), "74332".into()),
            ("host_abi".into(), "arm64-v8a".into()),
            ("dragon_device_type".into(), "phone".into()),
            ("pv_player".into(), "74332".into()),
            ("compliance_status".into(), "0".into()),
            ("need_personal_recommend".into(), "1".into()),
            ("player_so_load".into(), "1".into()),
            ("is_android_pad_screen".into(), "0".into()),
        ];
        v.extend(identity.profile_params());
        v.extend(identity.device_identity());
        v
    };
    let base = if route_id == "legacy" {
        PLAYER_API.to_string()
    } else if route_id == "player_a" {
        PLAYER_API.replace("sinfonlineb.", "sinfonlinea.")
    } else {
        VIDEO_API.to_string()
    };
    let mut request = signed_route(
        &base,
        &values,
        Some(&body),
        route.as_ref(),
        "v5",
        "POST",
        None,
        Some(&identity.profile_ua("74332")),
        now,
    )?;
    if route_id == "legacy" {
        request.headers.push(("Connection".into(), "close".into()));
    }
    Ok(request)
}

pub fn playback_model_request(
    identity: &Identity,
    video_id: &str,
    base: &str,
    content_type: &str,
    route_id: &str,
    now: i64,
) -> Result<AppRequest, String> {
    let route = source_policy::route(route_id);
    let mut payload = json!({
        "biz_param": {
            "detail_page_version": 0, "device_level": 3, "disable_digg_stat": false, "from_video_id": "",
            "need_all_video_definition": true, "need_mp4_align": false, "source": 9, "use_os_player": false,
            "use_server_dns": false, "video_platform": 3
        },
        "content_type": content_type.parse::<i64>().unwrap_or(1004),
        "video_id": video_id,
    });
    if let Some(route) = &route {
        if let Some(extra) = &route.body {
            apply_body_overrides(&mut payload, extra);
        }
    }
    let body = gzip_bytes(payload.to_string().as_bytes())?;
    let mut values = vec![
        ("aid".into(), "8662".into()),
        ("app_name".into(), "novelread".into()),
        ("version_code".into(), "74332".into()),
        ("version_name".into(), "7.4.3.32".into()),
        ("channel".into(), "vivo_8662_64".into()),
        ("device_platform".into(), "android".into()),
        ("device_type".into(), "PGT-AN10".into()),
        ("os_version".into(), "12".into()),
        ("update_version_code".into(), "74332".into()),
    ];
    values.extend(identity.device_identity());
    signed_route(
        base,
        &values,
        Some(&body),
        route.as_ref(),
        "v5",
        "POST",
        None,
        Some(&identity.profile_ua("74332")),
        now,
    )
}

fn apply_body_overrides(payload: &mut Value, extra: &Map<String, Value>) {
    for (path, value) in extra {
        let parts: Vec<&str> = path.split('.').collect();
        let mut target: &mut Value = &mut *payload;
        for part in &parts[..parts.len().saturating_sub(1)] {
            if !target.get(*part).map(Value::is_object).unwrap_or(false) {
                target[*part] = json!({});
            }
            target = target.get_mut(*part).unwrap();
        }
        if let Some(last) = parts.last() {
            target[*last] = value.clone();
        }
    }
}

pub fn preload_request(
    identity: &Identity,
    video_id: &str,
    content_type: &str,
    route_id: &str,
    now: i64,
) -> Result<AppRequest, String> {
    let route = source_policy::route(route_id);
    let mut payload = json!({
        "biz_param": {
            "detail_page_version": 0, "device_level": 2, "disable_digg_stat": false,
            "disable_video_relate_book": false, "need_all_video_definition": true, "need_mp4_align": false,
            "use_os_player": false, "use_server_dns": false, "video_platform": 1024
        },
        "mixed_video_id_map": { content_type: [video_id] },
        "dr_scene": "preload",
    });
    if let Some(route) = &route {
        if let Some(extra) = &route.body {
            apply_body_overrides(&mut payload, extra);
        }
    }
    let body = gzip_bytes(payload.to_string().as_bytes())?;
    let fp = identity.profile_params();
    let get = |key: &str| {
        fp.iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let mut values = vec![
        ("aid".into(), "8662".into()),
        ("app_name".into(), "novelread".into()),
        ("version_code".into(), "74532".into()),
        ("version_name".into(), "7.4.5.32".into()),
        ("update_version_code".into(), "74532".into()),
        ("manifest_version_code".into(), "74532".into()),
        ("os".into(), "android".into()),
        ("ssmix".into(), "a".into()),
        ("channel".into(), "update_64".into()),
        ("device_platform".into(), "android".into()),
        ("device_type".into(), get("device_type")),
        ("device_brand".into(), get("device_brand")),
        ("os_version".into(), get("os_version")),
        ("os_api".into(), get("os_api")),
        ("ac".into(), "wifi".into()),
        ("language".into(), "zh".into()),
        ("host_abi".into(), "arm64-v8a".into()),
    ];
    values.extend(identity.device_identity());
    let mut route = route;
    if let Some(r) = route.as_mut() {
        let mut headers = r.headers.clone().unwrap_or_default();
        headers
            .entry("user-agent".to_string())
            .or_insert_with(|| Value::String(identity.profile_ua("74532")));
        r.headers = Some(headers);
    }
    signed_route(
        PRELOAD_API,
        &values,
        Some(&body),
        route.as_ref(),
        "v5",
        "POST",
        Some(312),
        Some(&identity.profile_ua("74532")),
        now,
    )
}

pub fn video_tab_request(
    identity: &Identity,
    video_id: &str,
    route_id: &str,
    default_auth: &str,
    host: &str,
    now: i64,
) -> Result<AppRequest, String> {
    let mut route = source_policy::route(route_id);
    if let Some(r) = route.as_mut() {
        if r.auth == "v5"
            && source_policy::get_policy()
                .map(|p| p.revision <= 1)
                .unwrap_or(false)
        {
            r.auth = default_auth.to_string();
        }
    }
    let clean_host = host.trim().to_lowercase();
    let api_url = if !clean_host.is_empty() && route.as_ref().and_then(|r| r.url.as_ref()).is_none()
    {
        let parsed = Url::parse(VIDEO_TAB_API).unwrap();
        let host_url = format!("https://{clean_host}{}", parsed.path());
        checked_url(&host_url, &["fqnovel.com", "snssdk.com"])?
    } else {
        VIDEO_TAB_API.to_string()
    };
    let mut values = vec![
        ("aid".into(), "8662".into()),
        ("app_name".into(), "novelread".into()),
        ("version_code".into(), "74332".into()),
        ("version_name".into(), "7.4.3.32".into()),
        ("channel".into(), "vivo_8662_64".into()),
        ("device_platform".into(), "android".into()),
        ("device_type".into(), "PGT-AN10".into()),
        ("os_version".into(), "12".into()),
        ("update_version_code".into(), "74332".into()),
    ];
    values.extend(identity.device_identity());
    values.extend([
        ("video_id".into(), video_id.to_string()),
        ("video_id_type".into(), "0".into()),
        ("device_level".into(), "1".into()),
        ("need_all_video_definition".into(), "1".into()),
        ("need_mp4_align".into(), "0".into()),
        ("use_os_player".into(), "0".into()),
        ("video_platform".into(), "1024".into()),
        ("source".into(), "0".into()),
        ("from_video_id".into(), "".into()),
    ]);
    let mut request = signed_route(
        &api_url,
        &values,
        None,
        route.as_ref(),
        default_auth,
        "GET",
        None,
        Some(&identity.profile_ua("74332")),
        now,
    )?;
    request.method = "GET".into();
    request.body = None;
    Ok(request)
}

pub fn build_race_request(
    kind: &str,
    identity: &Identity,
    vid: &str,
    content_type: &str,
    host: &str,
    batch_vids: Option<&[Value]>,
    now: i64,
) -> Result<AppRequest, String> {
    let clean_host = host.trim().to_lowercase();
    let with_host = |base: &str| -> Result<String, String> {
        if clean_host.is_empty() {
            return Ok(base.to_string());
        }
        let parsed = Url::parse(base).map_err(|_| "App 片源地址格式无效".to_string())?;
        let path = match parsed.query() {
            Some(query) => format!("{}?{query}", parsed.path()),
            None => parsed.path().to_string(),
        };
        checked_url(
            &format!("https://{clean_host}{path}"),
            &["fqnovel.com", "snssdk.com"],
        )
    };
    let mut vid_list: Vec<String> = vec![vid.to_string()];
    if let Some(batch) = batch_vids.filter(|b| !b.is_empty()) {
        for raw in batch {
            let v = js_str(Some(raw)).trim().to_string();
            if !v.is_empty()
                && v.len() <= 30
                && v.bytes().all(|b| b.is_ascii_digit())
                && !vid_list.contains(&v)
            {
                vid_list.push(v);
            }
        }
        vid_list.truncate(8);
    }
    if kind == "preload" {
        let base = with_host(PRELOAD_API)?;
        let payload = json!({
            "biz_param": {
                "detail_page_version": 0, "device_level": 2, "disable_digg_stat": false,
                "disable_video_relate_book": false, "need_all_video_definition": true, "need_mp4_align": false,
                "use_os_player": false, "use_server_dns": false, "video_platform": 1024
            },
            "mixed_video_id_map": { content_type: vid_list },
            "dr_scene": "preload",
        });
        let body = gzip_bytes(payload.to_string().as_bytes())?;
        let fp = identity.profile_params();
        let get = |key: &str| {
            fp.iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let values = vec![
            ("aid".into(), "8662".into()),
            ("app_name".into(), "novelread".into()),
            ("version_code".into(), "74532".into()),
            ("version_name".into(), "7.4.5.32".into()),
            ("update_version_code".into(), "74532".into()),
            ("manifest_version_code".into(), "74532".into()),
            ("os".into(), "android".into()),
            ("ssmix".into(), "a".into()),
            ("channel".into(), "update_64".into()),
            ("device_platform".into(), "android".into()),
            ("device_type".into(), get("device_type")),
            ("device_brand".into(), get("device_brand")),
            ("os_version".into(), get("os_version")),
            ("os_api".into(), get("os_api")),
            ("ac".into(), "wifi".into()),
            ("language".into(), "zh".into()),
            ("host_abi".into(), "arm64-v8a".into()),
            ("iid".into(), identity.iid.clone()),
            ("cdid".into(), identity.cdid.clone()),
            ("device_id".into(), identity.device_id.clone()),
        ];
        let route = PolicyRoute {
            id: "preload_race".into(),
            enabled: true,
            order: 0,
            auth: "v5".into(),
            url: None,
            values: None,
            body: None,
            headers: Some(Map::from_iter([(
                "user-agent".to_string(),
                Value::String(identity.profile_ua("74532")),
            )])),
            field21: None,
        };
        return signed_route(
            &base,
            &values,
            Some(&body),
            Some(&route),
            "v5",
            "POST",
            Some(312),
            Some(&identity.profile_ua("74532")),
            now,
        );
    }
    if kind == "video_tab" {
        return video_tab_request(identity, vid, "video_tab", "player", host, now);
    }
    if kind == "model" {
        let base = with_host(MODEL_APIS[0])?;
        return playback_model_request(identity, vid, &base, content_type, "model_0", now);
    }
    let base = with_host(PLAYER_API)?;
    let payload = json!({
        "biz_param": {
            "detail_page_version": 0, "device_level": 1, "disable_digg_stat": false,
            "disable_video_relate_book": false, "need_all_video_definition": true, "need_mp4_align": false,
            "use_os_player": false, "use_server_dns": false, "video_platform": 1024
        },
        "mixed_video_id_map": { content_type: vid_list },
        "dr_scene": "player",
    });
    let body = gzip_bytes(payload.to_string().as_bytes())?;
    let values = vec![
        ("aid".into(), "8662".into()),
        ("app_name".into(), "novelread".into()),
        ("version_code".into(), "74332".into()),
        ("version_name".into(), "7.4.3.32".into()),
        ("channel".into(), "vivo_8662_64".into()),
        ("device_platform".into(), "android".into()),
        ("device_type".into(), "PGT-AN10".into()),
        ("os_version".into(), "12".into()),
        ("update_version_code".into(), "74332".into()),
        ("iid".into(), identity.iid.clone()),
        ("cdid".into(), identity.cdid.clone()),
        ("device_id".into(), identity.device_id.clone()),
    ];
    signed_route(
        &base,
        &values,
        Some(&body),
        None,
        "v5",
        "POST",
        None,
        None,
        now,
    )
}

pub fn checked_url(value: &str, domains: &[&str]) -> Result<String, String> {
    let url = Url::parse(value).map_err(|_| "App 片源地址格式无效".to_string())?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || (url.port().is_some() && url.port() != Some(443))
        || !domains.iter().any(|domain| {
            let host = url.host_str().unwrap_or("");
            host == *domain || host.ends_with(&format!(".{domain}"))
        })
    {
        return Err("App 片源返回了不受支持的服务地址".to_string());
    }
    Ok(url.to_string())
}

// ===================== legacy App request signatures =====================
// Mirrors `buildMedusa`, `deviceProto`, `AesV3`, `xmxor`, `keyHash`, `hashF13`,
// `xGorgon` and `helios` from `src/native/app-source.js`.

const LEGACY_SBOX_B64: &str = "+n0Ia5xZs0sEXznQOEqRmQBnpiCf9U2Ccybu3xhmgzOAAxn72f6uqqmwUsYL83klTni0NqxdGieeiNu9PGPsSRXBMB/cuFbUbM3KCUPINaPvHvSW0vwOcnuUhNHqRVpiAj/TEoE0K91+5ijypUYTATsh9mE3KSoN7Yyvv51cuyR2D3XkU4nhmI2xmmVwT1RMWKtub4sjxAcRDLrPoKSO2AU9FLLadMPX577Wf95IFj6FkKFVt3dCIsmGUC4X+WQxLJvxbRxEaOPpqJOXyzJX6+Vxaq3AzMfF/WAdoi1Hp+JRaV56zgpBtpWP97mH4DoGEIq1+FvV8LyS/3wvwugbQOwb2r26mJEMsiuDQTRn+wrYdrVGBVlhI3WQhyrjUBVMrLF5667llUcEaPCGPVGLD8qO5LlO8hKCvA7V9+8oJc9bXelqVQLhM76T5/WtnT45JKji+hdX0HoNCDDWuKON/QeaxB5uImSX0h2wv0VmP2zd2yeApxHcpsVS+MC2yFwAc2B7oBkTqsk1SEvTpM2fmfMQREBUfin0Bh+iq6EvPPavhWI2IX9e3yAas7Tm/3KEj2UmlFp36kN4x0rMLBRrxuh0U/zUHM4xcAMYjJY4MonxOl/X+alpt2M3WMI7w3HLnpIBigtNiJu7T21v4P6lSd5WFgntnMEt7oF92XzRLkJbTcGmXepE/UVOG6E/0YnhfS+q26utWcuxzpooyeD2cDlK1/8w9d28VzsRjbLuALbmGlp8+d7EzS6Au7lMpZ+ECMZvQmzwJ+eLOpxR+2chdUExp8ogQyq3v9l68rX4jCwjg0+PYKAEEzcU4wHFY2ZcdIHfWL1okD3SszT0GZMyKdZJrg1L2AeerB4tC0C4crp2EHGo5FYdSP7lwkeR2ocmnR+Ia8CYviUJlzOjhRZef9xuVOn3qcjow3fQgivsAmKKkg4+sA8F8/GWeDiGNhg8JM8KtFPMYWWkx5TVFX5t73kiNRJqjlIGVXtGZFCV4gzt0xcDopuZ6xz8r9Rzafpf9ywev8jh8592gHFIqpStZPuJxmDDMrNN0uBE3V+oscdoIzTJbRJ/t+sVvqnReJOgDJKk10fjisJwqyZBmnmn2BSFj8BvVtCMEbkuPOKdzw7eA11GPs04Qw8zWtkaZWwiO/wwpojqN6K0jY5RnNZA7vn4hPSul+nKCkVnVwQvg1zVxcSCtqORmB9KrJaBbssbCQivGJVJfVTt+hYxOtq4ZvWl8f4QAQZ0zGPffCgl9s6yT4vlvIdpu4YhBwA25wtQWZsc6GJYGWHyvSdeuh3mmUI9DSq13Fsp8C1MU3tqc04/df9LoTUXVXI5INOw/e8C7Hd+5CvbkMEFnnrUUmskEw==";
const LEGACY_BRANCH2_ORDERS_HEX: &str = "0f0704000908030a060b050d0e010c020f05080c0009020103070e060b0a0d04060500070c000a04080f010b0d09020e060b02050403080101070a000d0c090e0d070e0f0b0208030c0509010004060a0d0902060f0b0a040807000c0503010e0c090f07060f030e020d0405010b0a000c050a090e0802040407030f01060b000b0f0408020a0700090d06010e03050c0b060a0508020c03070f0e090d0001040906080f050800040a0b030d01020c0e090d0c0604070a03030f00080105020e01000d0f090a0b0e0402080703060c0501080a0c0f0905060b000304020e070d04080f000c0f0e0d0a01060207090503040205080d0b0a0606000e0f070c09030a08040f000b01060d0c0709030e05020a070b050f00020e0108030d0c0609040d070f08050f06040b0a0e0c090002030d0c020704010b0e0e08060f09050003";
const LEGACY_MEDUSA_SIGN_KEY_HEX: &str =
    "8ebdfa3806ecc5cee79423e6029ed82540bc2218bb7eaef71cb691f7aa8aa2f5";
const LEGACY_MEDUSA_AES_KEY_HEX: &str = "f1593376766ea98d34f31b057a9d5be4";
const LEGACY_MEDUSA_AES_IV_HEX: &str = "1fe109a4125283f418de9e051a969e12";
const LEGACY_MEDUSA_VERSION_HEX: &str = "03000000f7e85ffad7d7dc3bd62ac87057cf6118";
const LEGACY_MEDUSA_MAGIC16: [u8; 16] = [
    0xf7, 0xe8, 0x5f, 0xfa, 0xd7, 0xd7, 0xdc, 0x3b, 0xd6, 0x2a, 0xc8, 0x70, 0x57, 0xcf, 0x61, 0x18,
];
const LEGACY_MEDUSA_FLAGS8: [u8; 8] = [0x40, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
const LEGACY_MEDUSA_ENV_JSON: &str = r#"{"cmr":16777216,"cmr2":16777216,"un_h":1879194040,"vpn":0,"kd":0,"fkd":3672518972,"pd":-1872573247,"dyn":"","do":0,"tk":true}"#;

const LEGACY_BRANCH2_SV: [u32; 64] = [
    0xa7aefe20, 0x7149f1d6, 0x47e4ca07, 0xe9b58f67, 0x93b924de, 0xc614d0f5, 0x38afe0ef, 0xb2bbad73,
    0xe24444c3, 0x9d3aec9b, 0xdf7b37e4, 0xd8b16d40, 0xf8ac31b8, 0x76b9a90b, 0x31d833ee, 0x953fce64,
    0x353595a4, 0x4609c13b, 0x36925008, 0x8c6d0925, 0x5df5c177, 0x1cfbf52b, 0x8a4fa7f0, 0x114ca35e,
    0x8193f984, 0x7a7a8733, 0x316ab4d5, 0x3c20cfc9, 0xa6d84453, 0x3a18500c, 0x798ec47a, 0x97a76b28,
    0x66c4ff96, 0x51716443, 0xdd2fc3b, 0xb5696da7, 0xbbeb3ac5, 0x5c53d204, 0xd32608ce, 0x7279b9ec,
    0xf4188ecf, 0xf7d793db, 0x332cc491, 0xab76ae15, 0x9bebe727, 0x18a01384, 0x5be9f8a7, 0x5f90a754,
    0x39b663c0, 0x36673c83, 0x7c92f514, 0x9d7d94d7, 0xe2e8d9aa, 0x5f7e9ea9, 0x7abd4551, 0x569e05da,
    0x40a25632, 0x3df5a9a5, 0xbab37d80, 0x454286dc, 0x3f5d4e78, 0x3d7b75d, 0xb1fe4af7, 0xa5ab26a3,
];

#[derive(Clone, Debug)]
pub struct MedusaLegacyEntropy {
    pub message_random: u32,
    pub env_launch: i64,
    pub env_pid: i64,
    pub key_random: u32,
    pub packed_random: u32,
    pub now_secs: i64,
    pub process_nonce: String,
    pub process_started: i64,
}

fn legacy_process_marker() -> &'static (String, i64) {
    static MARKER: OnceLock<(String, i64)> = OnceLock::new();
    MARKER.get_or_init(|| {
        use base64::Engine;
        use rand::RngCore;
        let mut bytes = [0u8; 18];
        rand::thread_rng().fill_bytes(&mut bytes);
        let nonce = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        (nonce, now_ms())
    })
}

fn legacy_hex_decode(text: &str) -> Vec<u8> {
    let bytes = text.trim().as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i + 1 < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16).unwrap_or(0) as u8;
        let lo = (bytes[i + 1] as char).to_digit(16).unwrap_or(0) as u8;
        out.push((hi << 4) | lo);
        i += 2;
    }
    out
}

fn legacy_rol32(value: u32, count: u32) -> u32 {
    value.rotate_left(count & 31)
}

fn legacy_ror32(value: u32, count: u32) -> u32 {
    value.rotate_right(count & 31)
}

fn legacy_varint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while value > 127 {
        out.push(((value & 127) as u8) | 128);
        value >>= 7;
    }
    out.push(value as u8);
    out
}

fn legacy_zigzag(value: i64) -> u64 {
    if value < 0 {
        (-(value as i128) * 2 - 1) as u64
    } else {
        (value as i128 * 2) as u64
    }
}

enum LegacyProtoValue<'a> {
    Sint(i64),
    Float(f32),
    Bytes(&'a [u8]),
    Text(&'a str),
}

fn legacy_proto(fields: &[(u32, LegacyProtoValue<'_>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (tag, value) in fields {
        match value {
            LegacyProtoValue::Sint(n) => {
                out.extend_from_slice(&legacy_varint((*tag as u64) << 3));
                out.extend_from_slice(&legacy_varint(legacy_zigzag(*n)));
            }
            LegacyProtoValue::Float(v) => {
                out.extend_from_slice(&legacy_varint(((*tag as u64) << 3) | 5));
                out.extend_from_slice(&v.to_le_bytes());
            }
            LegacyProtoValue::Bytes(bytes) => {
                out.extend_from_slice(&legacy_varint(((*tag as u64) << 3) | 2));
                out.extend_from_slice(&legacy_varint(bytes.len() as u64));
                out.extend_from_slice(bytes);
            }
            LegacyProtoValue::Text(text) => {
                if text.is_empty() {
                    continue;
                }
                out.extend_from_slice(&legacy_varint(((*tag as u64) << 3) | 2));
                out.extend_from_slice(&legacy_varint(text.len() as u64));
                out.extend_from_slice(text.as_bytes());
            }
        }
    }
    out
}

fn legacy_device_proto_with(
    device_id: &str,
    nonce: &str,
    started: i64,
    profile: Option<&DeviceProfile>,
) -> Vec<u8> {
    let (os_version, os_api, model, brand, manufacturer) = match profile {
        Some(profile) => {
            let brand_fallback = if profile.device_brand.is_empty() {
                "Redmi"
            } else {
                profile.device_brand
            };
            let manufacturer_fallback = if profile.device_manufacturer.is_empty() {
                if brand_fallback.is_empty() {
                    "Redmi"
                } else {
                    brand_fallback
                }
            } else {
                profile.device_manufacturer
            };
            (
                if profile.os_version.is_empty() {
                    "16".to_string()
                } else {
                    profile.os_version.to_string()
                },
                if profile.os_api == 0 {
                    36
                } else {
                    profile.os_api
                },
                if profile.device_model.is_empty() {
                    "25053RT47C".to_string()
                } else {
                    profile.device_model.to_string()
                },
                brand_fallback.to_string(),
                manufacturer_fallback.to_string(),
            )
        }
        None => (
            "16".to_string(),
            36,
            "25053RT47C".to_string(),
            "Redmi".to_string(),
            "Xiaomi".to_string(),
        ),
    };
    legacy_proto(&[
        (1, LegacyProtoValue::Sint(1)),
        (2, LegacyProtoValue::Sint(2)),
        (3, LegacyProtoValue::Text("8662")),
        (4, LegacyProtoValue::Text(device_id)),
        (5, LegacyProtoValue::Text(nonce)),
        (6, LegacyProtoValue::Text("!noperm!")),
        (7, LegacyProtoValue::Sint(-888888)),
        (8, LegacyProtoValue::Sint(-888888)),
        (9, LegacyProtoValue::Sint(3)),
        (10, LegacyProtoValue::Sint(-888888)),
        (11, LegacyProtoValue::Text("!notset!")),
        (12, LegacyProtoValue::Text("Asia/Shanghai,8")),
        (13, LegacyProtoValue::Text("zh_CN")),
        (14, LegacyProtoValue::Sint(4)),
        (16, LegacyProtoValue::Float(0.0)),
        (17, LegacyProtoValue::Float(0.0)),
        (18, LegacyProtoValue::Float(0.0)),
        (19, LegacyProtoValue::Float(0.0)),
        (20, LegacyProtoValue::Float(0.0)),
        (21, LegacyProtoValue::Float(0.0)),
        (22, LegacyProtoValue::Text(&os_version)),
        (23, LegacyProtoValue::Sint(41)),
        (24, LegacyProtoValue::Sint(os_api as i64)),
        (25, LegacyProtoValue::Sint(started)),
        (26, LegacyProtoValue::Sint(started)),
        (27, LegacyProtoValue::Sint(started)),
        (28, LegacyProtoValue::Sint(started)),
        (29, LegacyProtoValue::Sint(-1)),
        (30, LegacyProtoValue::Text(&model)),
        (31, LegacyProtoValue::Text(&brand)),
        (32, LegacyProtoValue::Text(&model)),
        (33, LegacyProtoValue::Text(&model)),
        (34, LegacyProtoValue::Text(&manufacturer)),
        (35, LegacyProtoValue::Text(&brand)),
        (36, LegacyProtoValue::Text(&brand)),
        (38, LegacyProtoValue::Sint(31)),
    ])
}

fn legacy_device_proto(device_id: &str, nonce: &str, started: i64) -> Vec<u8> {
    legacy_device_proto_with(device_id, nonce, started, None)
}

/// Build the `deviceProto` protobuf payload for `device_id` with an optional
/// device profile (defaults preserve the Redmi 25053RT47C / Android 16 / API 36 vector).
pub fn device_proto(device_id: &str, profile: Option<&DeviceProfile>) -> Vec<u8> {
    let (nonce, started) = legacy_process_marker();
    legacy_device_proto_with(device_id, nonce, *started, profile)
}

fn legacy_sbox() -> &'static [u8; 1024] {
    static VALUE: OnceLock<[u8; 1024]> = OnceLock::new();
    VALUE.get_or_init(|| {
        use base64::Engine;
        let raw = base64::engine::general_purpose::STANDARD
            .decode(LEGACY_SBOX_B64)
            .expect("legacy sbox");
        let mut out = [0u8; 1024];
        out.copy_from_slice(&raw);
        out
    })
}

struct LegacyAesV3 {
    box_: [u8; 256],
    con2: [usize; 4],
    order: [usize; 16],
    keys: [[u8; 4]; 12],
}

impl LegacyAesV3 {
    fn new(key: &[u8], khronos: u32) -> Self {
        let word = (khronos & 3) as usize;
        let all = legacy_sbox();
        let mut box_ = [0u8; 256];
        box_.copy_from_slice(&all[word * 256..(word + 1) * 256]);
        let con2_table = [[1usize, 0, 2, 3], [2, 0, 3, 1], [0, 1, 3, 2], [1, 0, 2, 3]];
        let order_table = [
            [0usize, 9, 14, 11, 4, 13, 2, 7, 8, 1, 6, 15, 12, 5, 10, 3],
            [0, 9, 14, 15, 4, 13, 2, 7, 8, 1, 6, 3, 12, 5, 10, 11],
            [0, 9, 14, 7, 4, 13, 2, 11, 8, 1, 6, 3, 12, 5, 10, 15],
            [0, 9, 14, 11, 4, 13, 2, 7, 8, 1, 6, 15, 12, 5, 10, 3],
        ];
        let init = [0xca025ddcu32, 0x823dc546, 0xc9420583, 0xc298225f][word];
        let init_bytes = init.to_le_bytes();
        let mut initial = Vec::with_capacity(16);
        for _ in 0..4 {
            initial.extend_from_slice(&init_bytes);
        }
        let mut expanded = vec![0u8; 48];
        for i in 0..16 {
            expanded[i] = initial[i] ^ key.get(i).copied().unwrap_or(0);
        }
        let mut rounds = 8u32;
        for i in 4..12usize {
            let at = 4 * (i - 1);
            let mut a = expanded[at];
            let mut b = expanded[at + 1];
            let mut c = expanded[at + 2];
            let mut d = expanded[at + 3];
            if i & 3 == 0 {
                let temp = (((init >> (rounds & 24)) ^ box_[b as usize] as u32) & 255) as u8;
                b = box_[c as usize];
                c = box_[d as usize];
                d = box_[a as usize];
                a = temp;
            }
            rounds += 2;
            expanded[at + 4] = a ^ expanded[at - 12];
            expanded[at + 5] = b ^ expanded[at - 11];
            expanded[at + 6] = c ^ expanded[at - 10];
            expanded[at + 7] = d ^ expanded[at - 9];
        }
        let mut keys = [[0u8; 4]; 12];
        for i in 0..12 {
            keys[i].copy_from_slice(&expanded[i * 4..i * 4 + 4]);
        }
        Self {
            box_,
            con2: con2_table[word],
            order: order_table[word],
            keys,
        }
    }

    fn add_con(&self, rows: &mut [[u8; 4]; 4], keys: &[[u8; 4]]) {
        for i in 0..4 {
            for j in 0..4 {
                rows[i][j] ^= keys[i][self.con2[j]];
            }
        }
    }

    fn sub(&self, rows: &mut [[u8; 4]; 4]) {
        for i in 0..4 {
            for j in 0..4 {
                rows[i][j] = self.box_[rows[i][j] as usize];
            }
        }
        let old = *rows;
        for i in 0..4 {
            rows[i] = old[self.con2[i]];
        }
    }

    fn shift(&self, rows: &mut [[u8; 4]; 4]) {
        let mut flat = [0u8; 16];
        for i in 0..4 {
            for j in 0..4 {
                flat[i * 4 + j] = rows[i][j];
            }
        }
        for i in 0..16 {
            rows[i / 4][i % 4] = flat[self.order[i]];
        }
    }

    fn shift_con(&self, rows: &mut [[u8; 4]; 4]) {
        let old = *rows;
        for i in 0..4 {
            for j in 0..4 {
                rows[i][j] = old[i][self.con2[j]];
            }
        }
    }

    fn mix(rows: &mut [[u8; 4]; 4]) {
        fn xt(x: u8) -> u8 {
            let v = x << 1;
            if x & 128 != 0 {
                v ^ 0x1b
            } else {
                v
            }
        }
        for i in 0..4 {
            let t = rows[0][i] ^ rows[1][i] ^ rows[2][i] ^ rows[3][i];
            let u = rows[0][i];
            rows[0][i] ^= t ^ xt(rows[0][i] ^ rows[1][i]);
            rows[1][i] ^= t ^ xt(rows[1][i] ^ rows[2][i]);
            rows[2][i] ^= t ^ xt(rows[2][i] ^ rows[3][i]);
            rows[3][i] ^= t ^ xt(rows[3][i] ^ u);
        }
    }

    fn block(&self, value: &[u8]) -> [u8; 16] {
        let mut rows = [[0u8; 4]; 4];
        for i in 0..4 {
            rows[i].copy_from_slice(&value[i * 4..i * 4 + 4]);
        }
        self.add_con(&mut rows, &self.keys[0..4]);
        for i in 1..3 {
            self.sub(&mut rows);
            self.shift(&mut rows);
            if i == 1 {
                self.shift_con(&mut rows);
                Self::mix(&mut rows);
            }
            self.add_con(&mut rows, &self.keys[i * 4..i * 4 + 4]);
        }
        for i in 0..4 {
            for j in 0..4 {
                rows[i][j] ^= self.keys[4 + i][j];
            }
        }
        let mut out = [0u8; 16];
        for i in 0..4 {
            out[i * 4..i * 4 + 4].copy_from_slice(&rows[i]);
        }
        out
    }

    fn encrypt(&self, data: &[u8], iv: &[u8]) -> Vec<u8> {
        let source = data.to_vec();
        let mut plaintext = [0u8; 32];
        for i in 0..31 {
            let at = i * 8;
            let byte = |offset: usize| source.get(at + offset).copied().unwrap_or(0);
            let n0 = (byte(0) >> 4) & 2;
            let n1 = n0 | (byte(1) & 64);
            let n2 = n1 | ((byte(2) >> 2) & 1);
            let n3 = n2 | ((byte(3) << 3) & 128);
            let n4 = n3 | ((byte(4) >> 1) & 4);
            let n5 = n4 | ((byte(5) << 3) & 16);
            let n6 = n5 | ((byte(6) << 5) & 32);
            plaintext[i] = n6 | ((byte(7) >> 4) & 8);
        }
        plaintext[31] = 1;
        let mut blocks = Vec::with_capacity(32);
        let mut previous = iv.to_vec();
        for offset in (0..32).step_by(16) {
            let mut xored = [0u8; 16];
            for j in 0..16 {
                xored[j] = plaintext[offset + j] ^ previous[j];
            }
            let value = self.block(&xored);
            blocks.extend_from_slice(&value);
            previous = value.to_vec();
        }
        let mut out = source;
        while out.len() < 248 {
            out.push(0);
        }
        for i in 0..31 {
            let at = i * 8;
            let k = blocks[i];
            out[at] = (out[at] & 0xdf) | ((k << 4) & 32);
            out[at + 1] = (out[at + 1] & 0xbf) | (k & 64);
            out[at + 2] = (out[at + 2] & 0xfb) | ((k << 2) & 4);
            out[at + 3] = (out[at + 3] & 0xef) | ((k >> 3) & 16);
            out[at + 4] = (out[at + 4] & 0xf7) | (k.wrapping_add(k) & 8);
            out[at + 5] = (out[at + 5] & 0xfd) | ((k >> 3) & 2);
            out[at + 6] = (out[at + 6] & 0xfe) | ((k >> 5) & 1);
            out[at + 7] = (out[at + 7] & 0x7f) | ((k << 4) & 128);
        }
        out.truncate(data.len());
        let mut result = vec![blocks[31]];
        result.extend_from_slice(&out);
        result
    }
}

fn legacy_key_hash(sign_key: &[u8], random: u32) -> ([u8; 32], [u8; 4]) {
    let mut input = Vec::with_capacity(sign_key.len() * 2 + 4);
    input.extend_from_slice(sign_key);
    input.extend_from_slice(&le32(random));
    input.extend_from_slice(sign_key);
    let hash = crate::sign::sm3(&input);
    let d1 = (random >> 16) & 255;
    let mut d2: u32 = (d1 << 11) | (random >> 24);
    d2 ^= d1 >> 5;
    d2 ^= d1;
    d2 = !d2;
    (hash, le32(d2))
}

fn legacy_xmxor(data: &[u8], key: &[u8]) -> Vec<u8> {
    let n = data.len();
    if n == 0 {
        return Vec::new();
    }
    let mut encoded = vec![0u8; n];
    for i in 0..n {
        let at = (i * 4) & 28;
        let d0 = key[at];
        let d1 = key[at + 1];
        let mut d2 = (data[i].rotate_left(4) as u16 + d0 as u16) as u8;
        d2 = !d2 ^ d1;
        d2 = d2.rotate_left(3);
        d2 = d2.wrapping_add(d1);
        d2 ^= d0;
        encoded[n - i - 1] = !d2;
    }
    if n < 4 {
        return encoded;
    }
    let last = encoded[n - 1] ^ encoded[n - 2];
    let first = encoded[0];
    encoded[0] = (!last).wrapping_add(first);
    encoded[1] = (encoded[0] ^ encoded[n - 1] ^ 254).wrapping_add(encoded[1]);
    let shifted = encoded[1].rotate_left(3);
    encoded[2] = encoded[2].wrapping_add(last.wrapping_sub(first) ^ shifted ^ 2);
    for i in 0..n - 4 {
        let temp = encoded[i + 2].rotate_left(3) ^ encoded[i + 1] ^ ((i + 3) as u8);
        encoded[i + 3] = (!temp).wrapping_add(encoded[i + 3]);
    }
    encoded[n - 1] ^= encoded[n - 2];
    let mut sum: u32 = 0;
    for item in &encoded[1..] {
        sum = sum.wrapping_add(*item as u32);
    }
    encoded[0] = ((encoded[0] ^ encoded[1]) as u32).wrapping_add(sum) as u8;
    encoded
}

fn legacy_sum_md5(data: &[u8]) -> u32 {
    let mut check: u32 = 0x2022_0420;
    for i in 0..12 {
        let byte = data.get(i).copied().unwrap_or(0) as u32;
        let temp = if i & 1 == 0 {
            (check >> 3) ^ check
        } else {
            (check >> 5) ^ check
        };
        check = if i & 1 == 0 {
            byte ^ (check << 7)
        } else {
            byte | (check << 11)
        };
        if i & 1 != 0 {
            check = !check;
        }
        check ^= temp;
    }
    (check | 4) ^ 0x0100_0000
}

fn legacy_md5_v3_step(
    kind: u8,
    a: u32,
    b: u32,
    c: u32,
    d: u32,
    m: u32,
    shift: u32,
    constant: u32,
) -> u32 {
    let f = match kind {
        0 => (b & c) | ((!b) & d),
        1 => (b & d) | (c & (!d)),
        2 => b ^ c ^ d,
        _ => c ^ (b | (!d)),
    };
    b.wrapping_add(legacy_rol32(
        a.wrapping_add(f).wrapping_add(m).wrapping_add(constant),
        shift,
    ))
}

fn legacy_md5_sum_v3(message: &[u8], count_v2: u32, orders: &[u8], count_v1: u32) -> [u8; 20] {
    let sv: Vec<u32> = LEGACY_BRANCH2_SV
        .iter()
        .map(|v| legacy_ror32(*v, count_v1))
        .collect();
    let start = [
        legacy_ror32(0x79e0f2fb, count_v2),
        legacy_ror32(0xc8b52570, count_v2),
        legacy_ror32(0xebc2f8cd, count_v2),
        legacy_ror32(0x7c104d93, count_v2),
    ];
    let end_count = count_v2.wrapping_add(6) & 255;
    let end = [
        legacy_ror32(0x19be4866, end_count),
        legacy_ror32(0xe85986b4, end_count),
        legacy_ror32(0xe19b326e, end_count),
        legacy_ror32(0x71d1d7d4, end_count),
    ];
    let mut m = [0u32; 16];
    for i in 0..16 {
        let at = i * 4;
        let bytes = [
            message.get(at).copied().unwrap_or(0),
            message.get(at + 1).copied().unwrap_or(0),
            message.get(at + 2).copied().unwrap_or(0),
            message.get(at + 3).copied().unwrap_or(0),
        ];
        m[i] = u32::from_le_bytes(bytes);
    }
    let mut a = start[0];
    let mut b = start[1];
    let mut c = start[2];
    let mut d = start[3];
    let run = |kind: u8,
               shifts: [u32; 16],
               offset: usize,
               a: &mut u32,
               b: &mut u32,
               c: &mut u32,
               d: &mut u32| {
        for i in 0..16 {
            let order = orders.get(offset + i).copied().unwrap_or(0) as usize;
            let constant = sv.get(offset + i).copied().unwrap_or(0);
            let phase = i & 3;
            let next = match phase {
                0 => legacy_md5_v3_step(kind, *a, *b, *c, *d, m[order], shifts[i], constant),
                1 => legacy_md5_v3_step(kind, *d, *a, *b, *c, m[order], shifts[i], constant),
                2 => legacy_md5_v3_step(kind, *c, *d, *a, *b, m[order], shifts[i], constant),
                _ => legacy_md5_v3_step(kind, *b, *c, *d, *a, m[order], shifts[i], constant),
            };
            match phase {
                0 => *a = next,
                1 => *d = next,
                2 => *c = next,
                _ => *b = next,
            }
        }
    };
    run(
        0,
        [7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22],
        0,
        &mut a,
        &mut b,
        &mut c,
        &mut d,
    );
    run(
        1,
        [5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20],
        16,
        &mut a,
        &mut b,
        &mut c,
        &mut d,
    );
    run(
        2,
        [4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23],
        32,
        &mut a,
        &mut b,
        &mut c,
        &mut d,
    );
    run(
        3,
        [6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21],
        48,
        &mut a,
        &mut b,
        &mut c,
        &mut d,
    );
    let mut ret = [0u8; 16];
    ret[0..4].copy_from_slice(&((start[0].wrapping_add(a)) ^ end[0]).to_le_bytes());
    ret[4..8].copy_from_slice(&((start[1].wrapping_add(b)) ^ end[1]).to_le_bytes());
    ret[8..12].copy_from_slice(&((start[2].wrapping_add(c)) ^ end[2]).to_le_bytes());
    ret[12..16].copy_from_slice(&((start[3].wrapping_add(d)) ^ end[3]).to_le_bytes());
    let sum = legacy_sum_md5(&ret);
    let mut out = [0u8; 20];
    out[0..16].copy_from_slice(&ret);
    out[16..20].copy_from_slice(&le32(sum));
    out
}

fn legacy_branch2_f13(
    iv: u32,
    query_sm3: &[u8],
    body_md5: &[u8],
    ts_bytes: &[u8],
    khronos: u32,
) -> Vec<u8> {
    let v = ((iv & 13) * 86) as u32;
    let iv_v0 = (((v >> 15) & 255) + ((v >> 8) & 255)) as usize;
    let n1: u32 = [
        0x8980f29bu32,
        0xeb549c7f,
        0xb08726db,
        0xd40cb5e6,
        0xe8f559e4,
    ][iv_v0.min(4)];
    let count_v1 = n1.wrapping_add(khronos).wrapping_add(1) & 255;
    let count_v2 = n1.wrapping_add(khronos);
    let shift = count_v2.wrapping_add(5) & 7;
    let seed = [0x84u32, 0x96, 0x77, 0x9d, 0xd4, 0x15, 0x0b, 0xf8];
    let pad: Vec<u8> = seed
        .iter()
        .map(|value| (((value | (value << 8)) >> shift) & 255) as u8)
        .collect();
    let mut input = Vec::new();
    input.extend_from_slice(query_sm3);
    input.extend_from_slice(body_md5);
    input.extend_from_slice(ts_bytes);
    input.extend_from_slice(&pad);
    input.extend_from_slice(&legacy_hex_decode("a0010000"));
    let orders = legacy_hex_decode(LEGACY_BRANCH2_ORDERS_HEX);
    let start = iv_v0 * 64;
    let end = (start + 64).min(orders.len());
    let slice = if start < end {
        &orders[start..end]
    } else {
        &[][..]
    };
    legacy_md5_sum_v3(&input, count_v2, slice, count_v1).to_vec()
}

fn legacy_hash_f13(query_sm3: &[u8], body_md5: &[u8], ts_bytes: &[u8], khronos: u32) -> Vec<u8> {
    let iv = crate::app_playback_v5::get_iv(
        crate::app_playback_v5::get_iv(
            crate::app_playback_v5::get_iv(0x20230928, query_sm3),
            body_md5,
        ),
        ts_bytes,
    );
    let low = iv & 15;
    let iv_v0 = (low * 171) >> 9;
    let branch = low.wrapping_sub(iv_v0 * 3);
    if branch == 2 {
        return legacy_branch2_f13(iv, query_sm3, body_md5, ts_bytes, khronos);
    }
    if branch != 0 {
        let mut out = Vec::new();
        out.extend_from_slice(&query_sm3[..16.min(query_sm3.len())]);
        out.extend_from_slice(body_md5);
        let mut combined = Vec::new();
        combined.extend_from_slice(query_sm3);
        combined.extend_from_slice(body_md5);
        out.extend_from_slice(&le32(legacy_sum_md5(&combined)));
        return out;
    }
    let iv_v1_list = [
        0xc4a78580u32,
        0xb3c0fd39,
        0xc58c5686,
        0xc9aa3ba7,
        0xf5a7adf2,
        0x963c2ed1,
    ];
    let iv_v1 = iv_v1_list[iv_v0.min(5) as usize];
    let count_v1 = iv_v1.wrapping_add(khronos).wrapping_add(1) & 255;
    let count_v2 = iv_v1.wrapping_add(khronos);
    let tt02: [u32; 64] = [
        0xebb64faf, 0x7aadcc2, 0xcf3187bf, 0xe01138ff, 0x6d0bfcff, 0x5a30a3be, 0xb41ad638,
        0x34180eb8, 0xf233eb6f, 0xb1a584cc, 0xccc30dc7, 0x47d1db51, 0xd55653de, 0x70a84fa1,
        0x57473c12, 0xf76f0288, 0x2c077f0a, 0xda0dcad0, 0xfbb86f6c, 0xfdc4cf00, 0x688a020d,
        0xe676c6a6, 0x8cd6338b, 0x1a3c8d0e, 0xcce8b06b, 0x6ad0ed0b, 0xa0522717, 0xdc71ac83,
        0x2285db71, 0xd5b4dda6, 0x736f8650, 0x6560306c, 0x617ce2a6, 0xe423417e, 0xa40e143,
        0x544e4032, 0x88dffb2a, 0x716c1ae0, 0x4c467a88, 0x5b23bb3, 0xe1d0b866, 0xbaa3dcb8,
        0xae3374d3, 0xc3381a50, 0x1702f75b, 0xfe6da368, 0xf0b4cf48, 0x4e0ffbb8, 0x72aad10d,
        0x26c53a3d, 0xf2bce0f6, 0xb4557581, 0x4a257fdd, 0x8c3182a2, 0xab0b3b86, 0x3d5dfb14,
        0x4f103634, 0xd37b52d7, 0x444eff16, 0xeb0a33d1, 0x6ca86f6e, 0x284ba7, 0x8387cfa,
        0x5fb37586,
    ];
    let tt: Vec<u32> = tt02.iter().map(|v| legacy_ror32(*v, count_v1)).collect();
    let n0 = count_v2.wrapping_add(2) & 7;
    let seed = [0xfau32, 0x45, 0x61, 0xd7];
    let pad: Vec<u8> = seed
        .iter()
        .map(|value| (((value | (value << 8)) >> n0) & 255) as u8)
        .collect();
    let mut data = Vec::new();
    data.extend_from_slice(query_sm3);
    data.extend_from_slice(body_md5);
    data.extend_from_slice(ts_bytes);
    data.extend_from_slice(&pad);
    data.extend_from_slice(&legacy_hex_decode("00000000000001a0"));
    let mut di: Vec<u32> = data
        .chunks(4)
        .map(|c| {
            let mut arr = [0u8; 4];
            for (i, b) in c.iter().take(4).enumerate() {
                arr[i] = *b;
            }
            u32::from_be_bytes(arr)
        })
        .collect();
    let mut di0 = di[0];
    for i in 0..112 {
        let di1 = di[i + 1];
        let di14 = di[i + 14];
        let r1 = legacy_rol32(di1, 14) ^ legacy_rol32(di1, 25) ^ (di1 >> 3);
        let r2 = legacy_rol32(di14, 13) ^ legacy_rol32(di14, 15) ^ (di14 >> 10);
        let next = di0
            .wrapping_add(di[i + 9])
            .wrapping_add(r1)
            .wrapping_add(r2);
        di.push(next);
        di0 = di1;
    }
    let init_base: [u32; 8] = [
        0x7aba4fc8, 0x67166507, 0x6403fa00, 0x340f512f, 984304912, 3005047866, 2874125293,
        2152413264,
    ];
    let init: Vec<u32> = init_base
        .iter()
        .map(|v| legacy_ror32(*v, count_v2 & 31))
        .collect();
    let chosen_list: [[i32; 11]; 6] = [
        [101, 5, 7, 6, 3, 2, 1, 0, 5, 4, 3],
        [96, 0, 6, 7, 5, 3, 2, 1, 5, 4, 4],
        [96, 7, 6, 2, 1, 4, 0, 5, 4, 3, 5],
        [99, 3, 6, 2, 4, 5, 1, 0, 0, 7, 6],
        [96, 0, 5, 6, 7, 3, 1, 2, 5, 4, 4],
        [100, 2, 0, 3, 5, 4, 6, 7, 2, 1, 5],
    ];
    let chosen = chosen_list[iv_v0.min(5) as usize];
    let mut d: Vec<u32> = init.clone();
    for i in 0..chosen[0] {
        let base = iv_v1.wrapping_add(i as u32);
        let n0v = di[(base & 127) as usize];
        let n1 = ((d[chosen[3] as usize] ^ d[chosen[4] as usize]) & d[chosen[1] as usize])
            ^ d[chosen[3] as usize];
        let n2 = legacy_rol32(d[chosen[1] as usize], 26)
            ^ legacy_rol32(d[chosen[1] as usize], 21)
            ^ legacy_rol32(d[chosen[1] as usize], 7);
        let n4 = n0v
            .wrapping_add(n1)
            .wrapping_add(n2)
            .wrapping_add(tt[(base & 63) as usize])
            .wrapping_add(d[chosen[5] as usize]);
        let n5 = legacy_rol32(d[chosen[2] as usize], 30)
            ^ legacy_rol32(d[chosen[2] as usize], 19)
            ^ legacy_rol32(d[chosen[2] as usize], 10);
        let n6 = (d[chosen[2] as usize] & d[chosen[6] as usize])
            | ((d[chosen[2] as usize] | d[chosen[6] as usize]) & d[chosen[7] as usize]);
        let n7 = n5.wrapping_add(n6);
        let old = d[chosen[9] as usize];
        let last = d.pop().unwrap_or(0);
        d.insert(0, last);
        d[chosen[10] as usize] = n7.wrapping_add(n4);
        d[chosen[8] as usize] = old.wrapping_add(n4);
    }
    let mut ret = [0u8; 32];
    for i in 0..8 {
        let val = d[i].wrapping_add(init[i]);
        ret[i * 4..i * 4 + 4].copy_from_slice(&val.to_be_bytes());
    }
    let mut folded = [0u8; 16];
    for i in 0..16 {
        folded[i] = ret[i] ^ ret[i + 16];
    }
    ret[..16].copy_from_slice(&folded);
    let mut out = Vec::new();
    out.extend_from_slice(&ret[..16]);
    let sum = legacy_sum_md5(&ret[..16]);
    out.extend_from_slice(&le32(sum));
    out
}

fn legacy_device_field(device: &[(String, String)], key: &str) -> String {
    device
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
        .unwrap_or_default()
}

pub fn build_medusa_with(
    url: &str,
    body: Option<&[u8]>,
    khronos: u32,
    device: &[(String, String)],
    entropy: &MedusaLegacyEntropy,
) -> String {
    build_medusa_with_profile(url, body, khronos, device, entropy, None)
}

pub fn build_medusa_with_profile(
    url: &str,
    body: Option<&[u8]>,
    khronos: u32,
    device: &[(String, String)],
    entropy: &MedusaLegacyEntropy,
    profile: Option<&DeviceProfile>,
) -> String {
    use base64::Engine;
    let device_id = legacy_device_field(device, "device_id");
    let version_name = legacy_device_field(device, "version_name");
    let body_md5 = body.map(md5_bytes).unwrap_or([0u8; 16]);
    let query = url.split('?').nth(1).unwrap_or("");
    let query_sm3 = crate::sign::sm3(query.as_bytes());
    let ts_bytes = le32(khronos);
    let query_body_ts = legacy_hash_f13(&query_sm3, &body_md5, &ts_bytes, khronos);
    let nested = legacy_proto(&[
        (1, LegacyProtoValue::Sint(111)),
        (2, LegacyProtoValue::Sint(10)),
        (3, LegacyProtoValue::Sint(694367)),
        (5, LegacyProtoValue::Sint(586952199)),
    ]);
    let env_clock = legacy_proto(&[
        (1, LegacyProtoValue::Sint(entropy.now_secs)),
        (2, LegacyProtoValue::Sint(-2)),
        (4, LegacyProtoValue::Sint(200)),
    ]);
    let device_proto = legacy_device_proto_with(
        &device_id,
        &entropy.process_nonce,
        entropy.process_started,
        profile,
    );
    let env = legacy_proto(&[
        (1, LegacyProtoValue::Sint(entropy.env_launch)),
        (2, LegacyProtoValue::Sint(146331399)),
        (3, LegacyProtoValue::Sint(146331396)),
        (5, LegacyProtoValue::Sint(7)),
        (6, LegacyProtoValue::Text("v04.06.04.03-bugfix")),
        (7, LegacyProtoValue::Sint(entropy.env_pid)),
        (12, LegacyProtoValue::Bytes(&device_proto)),
        (13, LegacyProtoValue::Bytes(&env_clock)),
        (14, LegacyProtoValue::Text(&version_name)),
    ]);
    let mut query_hash_input = Vec::new();
    query_hash_input.extend_from_slice(query.as_bytes());
    query_hash_input.extend_from_slice(&body_md5);
    query_hash_input.extend_from_slice(b"none");
    let query_hash = crate::sign::sm3(&query_hash_input);
    let message = legacy_proto(&[
        (1, LegacyProtoValue::Bytes(&LEGACY_MEDUSA_MAGIC16)),
        (2, LegacyProtoValue::Sint(3)),
        (3, LegacyProtoValue::Sint(entropy.message_random as i64)),
        (4, LegacyProtoValue::Text("8662")),
        (5, LegacyProtoValue::Text(&device_id)),
        (6, LegacyProtoValue::Text("1588093228")),
        (7, LegacyProtoValue::Text(&version_name)),
        (8, LegacyProtoValue::Text("v04.06.04-ml-android")),
        (9, LegacyProtoValue::Sint(67503104)),
        (10, LegacyProtoValue::Bytes(&LEGACY_MEDUSA_FLAGS8)),
        (12, LegacyProtoValue::Sint(khronos as i64)),
        (13, LegacyProtoValue::Bytes(&query_body_ts)),
        (14, LegacyProtoValue::Bytes(&query_sm3[..6])),
        (15, LegacyProtoValue::Bytes(&nested)),
        (16, LegacyProtoValue::Text(&entropy.process_nonce)),
        (17, LegacyProtoValue::Sint(khronos as i64)),
        (19, LegacyProtoValue::Bytes(&query_hash)),
        (20, LegacyProtoValue::Text("none")),
        (21, LegacyProtoValue::Sint(312)),
        (23, LegacyProtoValue::Bytes(&env)),
        (24, LegacyProtoValue::Text(LEGACY_MEDUSA_ENV_JSON)),
    ]);
    let sign_key = legacy_hex_decode(LEGACY_MEDUSA_SIGN_KEY_HEX);
    let (hash, seed) = legacy_key_hash(&sign_key, entropy.key_random);
    let mut transformed = Vec::new();
    transformed.extend_from_slice(&LEGACY_MEDUSA_FLAGS8);
    transformed.extend_from_slice(&legacy_xmxor(&message, &hash));
    transformed.reverse();
    for i in 0..transformed.len() {
        transformed[i] ^= seed[(3 - (i & 3)) & 3];
    }
    let check = 0x1800_0001u32
        | (((query_sm3[0] & 63) as u32) << 14)
        | (((query_body_ts[0] & 63) as u32) << 8);
    let mut packed = Vec::new();
    packed.push(0x35);
    packed.extend_from_slice(&le32(entropy.packed_random));
    packed.extend_from_slice(&le32(check));
    packed.extend_from_slice(&transformed);
    packed.push((entropy.key_random >> 16) as u8);
    packed.push((entropy.key_random >> 24) as u8);
    let aes_key = legacy_hex_decode(LEGACY_MEDUSA_AES_KEY_HEX);
    let aes_iv = legacy_hex_decode(LEGACY_MEDUSA_AES_IV_HEX);
    let encrypted = LegacyAesV3::new(&aes_key, khronos).encrypt(&packed, &aes_iv);
    let mut out = legacy_hex_decode(LEGACY_MEDUSA_VERSION_HEX);
    let ts = le32(khronos);
    for (i, byte) in out.iter_mut().enumerate() {
        *byte ^= ts[i & 3];
    }
    out.push((entropy.key_random & 255) as u8);
    out.push(((entropy.key_random >> 8) & 255) as u8);
    out.push(0);
    out.push(1);
    out.extend_from_slice(&encrypted);
    base64::engine::general_purpose::STANDARD.encode(out)
}

pub fn build_medusa(
    url: &str,
    body: Option<&[u8]>,
    khronos: u32,
    device: &[(String, String)],
) -> String {
    build_medusa_profile(url, body, khronos, device, None)
}

pub fn build_medusa_profile(
    url: &str,
    body: Option<&[u8]>,
    khronos: u32,
    device: &[(String, String)],
    profile: Option<&DeviceProfile>,
) -> String {
    let (nonce, started) = legacy_process_marker();
    let entropy = MedusaLegacyEntropy {
        message_random: random_u32(),
        env_launch: 100 + ((random_u32() as u64 * 21) >> 32) as i64,
        env_pid: 10001 + ((random_u32() as u64 * 2000) >> 32) as i64,
        key_random: random_u32(),
        packed_random: random_u32(),
        now_secs: now_ms() / 1000,
        process_nonce: nonce.clone(),
        process_started: *started,
    };
    build_medusa_with_profile(url, body, khronos, device, &entropy, profile)
}

pub fn legacy_helios(khronos: u32, random: u32) -> String {
    use base64::Engine;
    let mut data = le32(random).to_vec();
    data.extend_from_slice(b"8662");
    let digest = md5_bytes(&data);
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let ascii = hex.as_bytes();
    let words = [
        u64::from_le_bytes(ascii[0..8].try_into().unwrap()),
        u64::from_le_bytes(ascii[8..16].try_into().unwrap()),
        u64::from_le_bytes(ascii[16..24].try_into().unwrap()),
        u64::from_le_bytes(ascii[24..32].try_into().unwrap()),
    ];
    let mut table = vec![words[0]];
    let mut b0 = words[0];
    let mut b8 = words[1];
    let mut queue = vec![words[2], words[3]];
    for i in 0..34u64 {
        let mut x8 = b8.rotate_right(8).wrapping_add(b0);
        x8 ^= i;
        queue.push(x8);
        x8 ^= b0.rotate_right(61);
        table.push(x8);
        b0 = x8;
        b8 = queue.remove(0);
    }
    let text = format!("{khronos}-1588093228-8662");
    let pad_len = ((text.len() + 1 + 15) / 16) * 16;
    let pad_value = (16 - (text.len() % 16)) as u8;
    let mut pad = vec![pad_value; pad_len];
    pad[..text.len()].copy_from_slice(text.as_bytes());
    let mut output = Vec::new();
    for at in (0..pad.len()).step_by(16) {
        let mut a = u64::from_le_bytes(pad[at..at + 8].try_into().unwrap());
        let mut b = u64::from_le_bytes(pad[at + 8..at + 16].try_into().unwrap());
        for i in 0..34 {
            b = table[i] ^ a.wrapping_add(b.rotate_right(8));
            a = b ^ a.rotate_right(61);
        }
        output.extend_from_slice(&a.to_le_bytes());
        output.extend_from_slice(&b.to_le_bytes());
    }
    let mut out = le32(random).to_vec();
    out.extend_from_slice(&output);
    base64::engine::general_purpose::STANDARD.encode(out)
}

pub fn legacy_x_gorgon(query: &str, body: Option<&[u8]>, khronos: u32, random: u16) -> String {
    let qm = md5_bytes(query.as_bytes());
    let bm = body.map(md5_bytes).unwrap_or([0u8; 16]);
    let mut input = Vec::new();
    input.extend_from_slice(&qm[..4]);
    input.extend_from_slice(&bm[..4]);
    input.extend_from_slice(&[0u8; 4]);
    input.extend_from_slice(&67503104u32.to_le_bytes());
    input.extend_from_slice(&khronos.to_be_bytes());
    let r16 = random as u32;
    let key = [
        0x4au8,
        0x40,
        0x16,
        ((r16 >> 8) & 255) as u8,
        0x47,
        0x6c,
        0x01,
        (r16 & 255) as u8,
    ];
    let mut s = [0u8; 256];
    for i in 0..256 {
        s[i] = i as u8;
    }
    let mut j = 0usize;
    for i in 0..256 {
        j = (j + s[i] as usize + key[i % key.len()] as usize) & 255;
        s[i] = s[j];
    }
    let mut i = 0usize;
    let mut j = 0usize;
    let mut out: Vec<u8> = input
        .iter()
        .map(|value| {
            i += 1;
            let x = s[i];
            j += x as usize;
            let y = s[j & 255];
            s[i] = y;
            value ^ s[((y as usize) + (y as usize)) & 255]
        })
        .collect();
    let n = out.len();
    for idx in 0..n {
        let value = ((out[idx] >> 4) | (out[idx] << 4)) & 255;
        let next = if idx + 1 < n { out[idx + 1] } else { out[0] };
        out[idx] = !((next ^ value).reverse_bits() ^ 20);
    }
    let mut result = vec![
        0x84,
        0x04,
        (r16 & 255) as u8,
        ((r16 >> 8) & 255) as u8,
        0x40,
        0x01,
    ];
    result.extend_from_slice(&out);
    result.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn branch_of(url: &str, body: Option<&[u8]>, khronos: u32) -> u32 {
    let body_md5 = body
        .map(|b| crate::sign::md5(b))
        .unwrap_or_else(|| vec![0u8; 16]);
    let query = url.split('?').nth(1).unwrap_or("").as_bytes();
    let q = crate::sign::sm3(query);
    let iv = crate::app_playback_v5::get_iv(
        crate::app_playback_v5::get_iv(crate::app_playback_v5::get_iv(0x20230928, &q), &body_md5),
        &khronos.to_le_bytes(),
    );
    let low = iv & 15;
    low.wrapping_sub((low.wrapping_mul(171) >> 9) * 3)
}

pub fn signed_search_request(
    keyword: &str,
    page: i64,
    cursor: Option<&Value>,
    identity: &Identity,
    now: i64,
) -> Result<AppRequest, String> {
    let pg = parse_search_integer(Some(&json!(page)))
        .filter(|v| (1..=50).contains(v))
        .ok_or("App 搜索页码需为 1 至 50 的整数")?;
    for value in [&identity.device_id, &identity.iid] {
        if value.is_empty()
            || value.len() > 30
            || !value.bytes().all(|b| b.is_ascii_digit())
            || !value.bytes().any(|b| b != b'0')
        {
            return Err("App 搜索设备身份无效".into());
        }
    }
    let cdid_ok = Regex::new(r"^[a-f0-9-]{36}$")
        .unwrap()
        .is_match(&identity.cdid);
    if !cdid_ok {
        return Err("App 搜索设备身份无效".into());
    }
    let mut base = vec![
        ("ac".into(), "wifi".into()),
        ("channel".into(), "update_64".into()),
        ("aid".into(), "8662".into()),
        ("app_name".into(), "novelread".into()),
        ("version_code".into(), "72232".into()),
        ("version_name".into(), "7.2.2.32".into()),
        ("device_platform".into(), "android".into()),
        ("os".into(), "android".into()),
        ("ssmix".into(), "a".into()),
        ("device_type".into(), "25053RT47C".into()),
        ("device_brand".into(), "Redmi".into()),
        ("language".into(), "zh".into()),
        ("os_api".into(), "36".into()),
        ("os_version".into(), "16".into()),
        ("manifest_version_code".into(), "72232".into()),
        ("resolution".into(), "1280*2772".into()),
        ("dpi".into(), "520".into()),
        ("update_version_code".into(), "72232".into()),
        ("host_abi".into(), "arm64-v8a".into()),
        ("dragon_device_type".into(), "phone".into()),
        ("pv_player".into(), "72232".into()),
        ("compliance_status".into(), "0".into()),
        ("need_personal_recommend".into(), "1".into()),
        ("player_so_load".into(), "1".into()),
        ("is_android_pad_screen".into(), "0".into()),
        ("iid".into(), identity.iid.clone()),
        ("device_id".into(), identity.device_id.clone()),
        ("cdid".into(), identity.cdid.clone()),
        ("query".into(), keyword.chars().take(80).collect()),
        ("count".into(), "20".into()),
        ("tab_type".into(), "11".into()),
        ("bookshelf_search_plan".into(), "4".into()),
        ("use_correct".into(), "true".into()),
        ("user_is_login".into(), "0".into()),
    ];
    if let Some(cursor) = cursor {
        let sid = trim_str(cursor.get("search_id"));
        if !sid.is_empty() {
            base.push(("search_id".into(), sid));
        }
        let passback = trim_str(cursor.get("passback"));
        if !passback.is_empty() {
            base.push(("passback".into(), passback));
        }
    }
    let offset = cursor
        .and_then(|c| parse_search_integer(c.get("next_offset")))
        .unwrap_or((pg - 1) * 20);
    base.push(("offset".into(), offset.to_string()));
    let khronos = now / 1000;
    let mut request_ticket = now;
    let mut query = String::new();
    let mut url = String::new();
    let mut matched = false;
    for n in 0..128 {
        request_ticket = now + n as i64;
        let mut pairs = base.clone();
        pairs.push(("ts".into(), khronos.to_string()));
        pairs.push(("_rticket".into(), request_ticket.to_string()));
        query = python_url_encode(&pairs);
        url = format!("{SEARCH_API}?{query}");
        if branch_of(&url, None, khronos as u32) == 0 {
            matched = true;
            break;
        }
    }
    if !matched {
        return Err("无法生成搜索请求签名".into());
    }
    let headers = vec![
        ("User-Agent".into(), SEARCH_UA.into()),
        (
            "Accept".into(),
            "application/json; charset=utf-8,application/x-protobuf".into(),
        ),
        ("x-ss-req-ticket".into(), request_ticket.to_string()),
        ("x-tt-request-tag".into(), "t=0;n=0".into()),
        ("sdk-version".into(), "2".into()),
        ("passport-sdk-version".into(), "50561".into()),
        ("x-xs-from-web".into(), "0".into()),
        ("x-khronos".into(), khronos.to_string()),
        (
            "x-gorgon".into(),
            legacy_x_gorgon(&query, None, khronos as u32, rand::random::<u32>() as u16),
        ),
        ("x-ladon".into(), base64_be(khronos as u32)),
        ("x-argus".into(), base64_le(khronos as u32)),
        (
            "x-helios".into(),
            legacy_helios(khronos as u32, rand::random::<u32>()),
        ),
        (
            "x-medusa".into(),
            build_medusa_profile(
                &url,
                None,
                khronos as u32,
                &base,
                Some(device_profile_for_identity(identity)),
            ),
        ),
        ("x-tt-dt".into(), "".into()),
    ];
    let _ = APP_UA;
    Ok(AppRequest {
        url,
        method: "GET".into(),
        headers,
        body: None,
    })
}

fn base64_be(value: u32) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(value.to_be_bytes())
}
fn base64_le(value: u32) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(value.to_le_bytes())
}

fn metadata_device() -> &'static (Mutex<Identity>, Mutex<u32>) {
    static DEV: OnceLock<(Mutex<Identity>, Mutex<u32>)> = OnceLock::new();
    DEV.get_or_init(|| (Mutex::new(Identity::random_ids(0)), Mutex::new(0)))
}

pub fn signed_metadata_request(
    api_path: &str,
    values: &[(String, String)],
    payload: Option<&Value>,
    now: i64,
) -> Result<AppRequest, String> {
    if ![
        "/reading/distribution/category/landpage/v/",
        "/reading/bookapi/bookmall/cell/change/v",
        "/novel/player/album_detail/v1/",
    ]
    .contains(&api_path)
    {
        return Err("不支持的 App 目录接口".into());
    }
    let (dev, album_counter) = metadata_device();
    let identity = if api_path == "/novel/player/album_detail/v1/" {
        let mut counter = album_counter.lock().unwrap_or_else(|p| p.into_inner());
        *counter += 1;
        Identity::random_ids(*counter as usize)
    } else {
        dev.lock().unwrap_or_else(|p| p.into_inner()).clone()
    };
    let body = payload.map(|v| v.to_string().into_bytes());
    let khronos = now / 1000;
    let mut base = values.to_vec();
    base.extend([
        ("ac".into(), "wifi".into()),
        ("channel".into(), "update_64".into()),
        ("aid".into(), "8662".into()),
        ("app_name".into(), "novelread".into()),
        ("version_code".into(), "73532".into()),
        ("version_name".into(), "7.3.5.32".into()),
        ("device_platform".into(), "android".into()),
        ("os".into(), "android".into()),
        ("ssmix".into(), "a".into()),
        ("device_type".into(), "25053RT47C".into()),
        ("device_brand".into(), "Redmi".into()),
        ("language".into(), "zh".into()),
        ("os_api".into(), "36".into()),
        ("os_version".into(), "16".into()),
        ("manifest_version_code".into(), "73532".into()),
        ("resolution".into(), "1280*2772".into()),
        ("dpi".into(), "520".into()),
        ("update_version_code".into(), "73532".into()),
        ("host_abi".into(), "arm64-v8a".into()),
        ("dragon_device_type".into(), "phone".into()),
        ("pv_player".into(), "73532".into()),
        ("compliance_status".into(), "0".into()),
        ("need_personal_recommend".into(), "1".into()),
        ("player_so_load".into(), "1".into()),
        ("is_android_pad_screen".into(), "0".into()),
        ("iid".into(), identity.iid.clone()),
        ("device_id".into(), identity.device_id.clone()),
    ]);
    let mut query = String::new();
    let mut url = String::new();
    let mut request_ticket = now;
    let mut matched = false;
    for n in 0..128 {
        request_ticket = now + n as i64;
        let mut pairs = base.clone();
        pairs.push(("ts".into(), khronos.to_string()));
        pairs.push(("_rticket".into(), request_ticket.to_string()));
        query = python_url_encode(&pairs);
        url = format!("https://api5-normal-sinfonlineb.fqnovel.com{api_path}?{query}");
        if branch_of(&url, body.as_deref(), khronos as u32) == 0 {
            matched = true;
            break;
        }
    }
    if !matched {
        return Err("无法生成 App 目录请求签名".into());
    }
    let mut headers = vec![
        ("User-Agent".into(), APP_UA.replace("71332", "73532")),
        ("Accept".into(), "application/json".into()),
        ("Accept-Encoding".into(), "identity".into()),
        ("x-xs-from-web".into(), "0".into()),
        ("sdk-version".into(), "2".into()),
        ("x-ss-dp".into(), "8662".into()),
        ("x-tt-store-region".into(), "cn".into()),
        ("x-tt-store-region-src".into(), "did".into()),
        ("x-ss-req-ticket".into(), request_ticket.to_string()),
        ("x-khronos".into(), khronos.to_string()),
        (
            "x-gorgon".into(),
            legacy_x_gorgon(
                &query,
                body.as_deref(),
                khronos as u32,
                rand::random::<u32>() as u16,
            ),
        ),
        ("x-ladon".into(), base64_be(khronos as u32)),
        ("x-argus".into(), base64_le(khronos as u32)),
        (
            "x-helios".into(),
            legacy_helios(khronos as u32, rand::random::<u32>()),
        ),
        (
            "x-medusa".into(),
            build_medusa(&url, body.as_deref(), khronos as u32, &base),
        ),
        ("x-tt-dt".into(), "".into()),
    ];
    if let Some(body) = &body {
        headers.push((
            "Content-Type".into(),
            "application/json; charset=utf-8".into(),
        ));
        headers.push((
            "x-ss-stub".into(),
            crate::sign::md5(body)
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect(),
        ));
    }
    Ok(AppRequest {
        url,
        method: "POST".into(),
        headers,
        body,
    })
}

pub fn video_detail_request(
    identity: &Identity,
    series_id: &str,
    host: &str,
    auth: &str,
    now: i64,
) -> Result<AppRequest, String> {
    let clean_host = host.trim().to_lowercase();
    let api_url = if clean_host.is_empty() {
        VIDEO_DETAIL_API.to_string()
    } else {
        let parsed = Url::parse(VIDEO_DETAIL_API).unwrap();
        checked_url(
            &format!("https://{clean_host}{}", parsed.path()),
            &["fqnovel.com", "snssdk.com"],
        )?
    };
    let payload = json!({
        "series_id": series_id,
        "biz_param": {
            "caller_scene": "single_col", "detail_page_version": 0, "from_video_id": "",
            "need_all_video_definition": false, "need_mp4_align": false, "source": 4, "video_id_type": 1
        }
    });
    let body = gzip_bytes(payload.to_string().as_bytes())?;
    let fp = identity.profile_params();
    let get = |key: &str| {
        fp.iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let mut values = vec![
        ("aid".into(), "8662".into()),
        ("app_name".into(), "novelread".into()),
        ("version_code".into(), "74532".into()),
        ("version_name".into(), "7.4.5.32".into()),
        ("update_version_code".into(), "74532".into()),
        ("manifest_version_code".into(), "74532".into()),
        ("os".into(), "android".into()),
        ("ssmix".into(), "a".into()),
        ("channel".into(), "update_64".into()),
        ("device_platform".into(), "android".into()),
        ("device_type".into(), get("device_type")),
        ("device_brand".into(), get("device_brand")),
        ("os_version".into(), get("os_version")),
        ("os_api".into(), get("os_api")),
        ("ac".into(), "wifi".into()),
        ("language".into(), "zh".into()),
        ("host_abi".into(), "arm64-v8a".into()),
    ];
    values.extend(identity.device_identity());
    let route = PolicyRoute {
        id: "video_detail".into(),
        enabled: true,
        order: 0,
        auth: auth.to_string(),
        url: None,
        values: None,
        body: None,
        headers: Some(Map::from_iter([(
            "user-agent".to_string(),
            Value::String(identity.profile_ua("74532")),
        )])),
        field21: None,
    };
    signed_route(
        &api_url,
        &values,
        Some(&body),
        Some(&route),
        auth,
        "POST",
        if auth == "v5" { Some(312) } else { None },
        Some(&identity.profile_ua("74532")),
        now,
    )
}

// ===================== HTTP JSON =====================

#[derive(Clone, Debug)]
pub struct AppError {
    pub message: String,
    pub code: String,
    pub status: Option<u16>,
    pub business_code: Option<i64>,
    pub v8_circuit_break: bool,
}

impl AppError {
    pub fn new(message: &str, code: &str) -> Self {
        Self {
            message: message.into(),
            code: code.into(),
            status: None,
            business_code: None,
            v8_circuit_break: false,
        }
    }
    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }
    pub fn with_business(mut self, code: i64) -> Self {
        self.business_code = Some(code);
        self
    }
}

fn request_json_with<T: HttpTransport>(
    transport: &T,
    req: &AppRequest,
    deadline_ms: i64,
    max_content_length: usize,
    now: i64,
) -> Result<Value, AppError> {
    let mut url = req.url.clone();
    for _ in 0..4 {
        url = checked_url(&url, &["fqnovel.com", "snssdk.com"])
            .map_err(|e| AppError::new(&e, "SECURITY_BLOCKED"))?;
        let timeout = deadline_ms - now;
        if timeout <= 0 {
            return Err(AppError::new("App 片源请求超时", "ETIMEDOUT"));
        }
        let body = req.body.clone();
        let mut headers = req.headers.clone();
        if let Some(body) = &body {
            // Request body is gzip compressed; reqwest auto decompresses response only.
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-length"));
        }
        let http_req = HttpRequest {
            method: if req.method.is_empty() {
                "GET".into()
            } else {
                req.method.clone()
            },
            url: url.clone(),
            headers: headers.into_iter().collect(),
            body,
            timeout_ms: timeout.max(1) as u64,
            max_redirects: 0,
            max_bytes: max_content_length.clamp(1024 * 1024, 16 * 1024 * 1024),
        };
        let response = match transport.send(&http_req) {
            Ok(r) => r,
            Err(error) => {
                let timeout_like =
                    error.contains("超时") || error.to_ascii_lowercase().contains("timeout");
                return Err(AppError::new(
                    if timeout_like {
                        "App 片源请求超时"
                    } else {
                        "App 片源网络请求失败，请稍后重试"
                    },
                    if timeout_like {
                        "ETIMEDOUT"
                    } else {
                        "ERR_NETWORK"
                    },
                ));
            }
        };
        if [301u16, 302, 303, 307, 308].contains(&response.status) {
            let bound = req.headers.iter().any(|(name, _)| {
                Regex::new(r"(?i)^(?:x-argus|x-ladon|x-gorgon|x-medusa|cookie|authorization)$")
                    .unwrap()
                    .is_match(name)
            });
            let location = response
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                .map(|(_, v)| v.clone());
            if req.method == "POST" || bound || location.is_none() {
                return Err(AppError::new(
                    "App 接口发生不支持的跳转",
                    "SECURITY_BLOCKED",
                ));
            }
            let base = Url::parse(&url).unwrap();
            let target = base
                .join(location.as_deref().unwrap_or(""))
                .map_err(|_| AppError::new("App 片源地址格式无效", "INVALID_RESPONSE"))?;
            url = checked_url(target.as_str(), &["fqnovel.com", "snssdk.com"])
                .map_err(|e| AppError::new(&e, "SECURITY_BLOCKED"))?;
            continue;
        }
        if response.status != 200 {
            return Err(AppError::new(
                &format!("App 片源请求失败（HTTP {}）", response.status),
                &format!("HTTP_{}", response.status),
            )
            .with_status(response.status));
        }
        let text = response.text();
        if text.trim().is_empty() {
            return Err(AppError::new(
                "App 接口返回空响应（HTTP 200），原因尚未确认",
                "EMPTY_RESPONSE",
            )
            .with_status(200));
        }
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|_| AppError::new("App 接口未返回有效数据", "INVALID_RESPONSE"))?;
        if !parsed.is_object() {
            return Err(AppError::new("App 接口未返回有效数据", "INVALID_RESPONSE"));
        }
        return Ok(parsed);
    }
    Err(AppError::new("App 片源跳转次数过多", "SECURITY_BLOCKED"))
}

pub fn request_json<T: HttpTransport>(
    transport: &T,
    req: &AppRequest,
    deadline_ms: i64,
    max_content_length: usize,
) -> Result<Value, AppError> {
    request_json_with(transport, req, deadline_ms, max_content_length, now_ms())
}

pub fn request_json_with_public<T: HttpTransport>(
    transport: &T,
    req: &AppRequest,
    deadline_ms: i64,
    max_content_length: usize,
) -> Result<Value, AppError> {
    request_json_with(transport, req, deadline_ms, max_content_length, now_ms())
}

pub fn request_json_with_now<T: HttpTransport>(
    transport: &T,
    req: &AppRequest,
    deadline_ms: i64,
    max_content_length: usize,
    now: i64,
) -> Result<Value, AppError> {
    request_json_with(transport, req, deadline_ms, max_content_length, now)
}

// ===================== playback model resolution =====================

fn parse_fallback_api(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s)
            .ok()
            .and_then(|v| {
                v.get("fallback_api")
                    .and_then(Value::as_str)
                    .map(|x| x.to_string())
            })
            .unwrap_or_else(|| s.clone()),
        Some(Value::Array(arr)) => arr.first().map(|v| trim_str(Some(v))).unwrap_or_default(),
        Some(v) => trim_str(v.get("fallback_api")),
        None => String::new(),
    }
}

fn fallback_url_with_codec(base: &str, codec: &str, force_codec: &str) -> Result<String, AppError> {
    let mut url = Url::parse(base)
        .map_err(|_| AppError::new("App 接口未返回本集片源地址", "MISSING_MODEL"))?;
    if !codec.is_empty() {
        url.query_pairs_mut().append_pair("codec_type", codec);
        if !force_codec.is_empty() {
            url.query_pairs_mut()
                .append_pair("force_codec", force_codec);
        }
    }
    Ok(url.to_string())
}

fn read_fallback_with<T: HttpTransport>(
    transport: &T,
    model: &Value,
    deadline_ms: i64,
    codec: &str,
    force_codec: &str,
) -> Result<Value, AppError> {
    let fallback = parse_fallback_api(model.get("fallback_api"));
    if fallback.is_empty() {
        return Err(AppError::new("App 接口未返回本集片源地址", "MISSING_MODEL"));
    }
    let target = fallback_url_with_codec(&fallback, codec, force_codec)?;
    let req = AppRequest {
        url: target,
        method: "GET".into(),
        headers: vec![("User-Agent".into(), VIDEO_UA.into())],
        body: None,
    };
    let outer = request_json(transport, &req, deadline_ms, 2 * 1024 * 1024)?;
    let code_ok = |value: Option<&Value>| -> bool {
        let raw = value.and_then(|v| v.get("Code").or_else(|| v.get("code")));
        let num = raw
            .and_then(|v| match v {
                Value::Number(n) => n.as_i64(),
                Value::String(s) => s.parse::<i64>().ok(),
                _ => None,
            })
            .unwrap_or(0);
        num == 0
    };
    if !code_ok(Some(&outer)) || !code_ok(outer.get("video_info")) {
        return Err(AppError::new(
            "App 接口暂未提供本集播放信息",
            "BUSINESS_REJECTED",
        ));
    }
    Ok(outer
        .get("video_info")
        .and_then(|v| v.get("data"))
        .cloned()
        .unwrap_or(Value::Null))
}

fn model_parse(
    model: &Value,
    vid: &str,
    options: &AppParseOptions,
    inline: bool,
    require_encryption_metadata: bool,
    minimum_pixels: f64,
) -> Result<Value, AppPlayError> {
    parse_app_play_model(
        Some(model),
        vid,
        options,
        inline,
        require_encryption_metadata,
        minimum_pixels,
    )
}

fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|v| v != 0.0 && !v.is_nan()).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        _ => true,
    }
}

fn numeric_of(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(f64::NAN),
        Some(Value::Bool(true)) => 1.0,
        Some(Value::Bool(false)) => 0.0,
        _ => f64::NAN,
    }
}

fn meets_quality(model: &Value, quality: &str) -> bool {
    let target = quality
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse::<f64>()
        .unwrap_or(0.0);
    if target <= 0.0 {
        return true;
    }
    let w = numeric_of(model.get("width"));
    let h = numeric_of(model.get("height"));
    if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 {
        return w.min(h) >= target;
    }
    let text = model.get("quality").and_then(Value::as_str).unwrap_or("");
    Regex::new(r"(\d+)")
        .unwrap()
        .captures(text)
        .and_then(|c| c[1].parse::<f64>().ok())
        .map(|v| v >= target)
        .unwrap_or(false)
}

pub fn resolve_app_play_model_with<T: HttpTransport>(
    transport: &T,
    model: &Value,
    vid: &str,
    options: &AppParseOptions,
    deadline_ms: i64,
) -> Result<Value, AppError> {
    let inline = model
        .get("video_list")
        .and_then(Value::as_object)
        .map(|m| !m.is_empty())
        .unwrap_or(false)
        || model
            .get("video_list")
            .and_then(Value::as_array)
            .map(|a| !a.is_empty())
            .unwrap_or(false);
    if !inline {
        let info = read_fallback_with(transport, model, deadline_ms, "", "")?;
        return model_parse(&info, vid, options, false, false, 0.0).map_err(app_parse_error);
    }
    let duration = numeric_of(model.get("video_duration"));
    let video_id_str = model
        .get("video_id")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let can_use_fallback = !video_id_str.is_empty()
        && duration.is_finite()
        && duration > 0.0
        && js_truthy(model.get("fallback_api"));
    let validate_fallback = |info: Value| -> Result<Value, AppError> {
        let fallback_duration = numeric_of(info.get("video_duration"));
        let same_id = info.get("video_id").and_then(Value::as_str) == Some(video_id_str.as_str());
        if !same_id
            || !fallback_duration.is_finite()
            || fallback_duration <= 0.0
            || (fallback_duration - duration).abs() > 0.5
        {
            return Err(AppError::new(
                "备用片源编号或完整时长无法确认，已停止取址",
                "INVALID_RESPONSE",
            ));
        }
        Ok(info)
    };
    let requested = options.quality.as_deref().unwrap_or("auto");
    let target_quality = if requested == "auto" {
        if options.prefer_h264 {
            ""
        } else {
            "1080p"
        }
    } else if options.allow_lower_quality {
        requested
    } else {
        ""
    };
    match model_parse(model, vid, options, true, true, 0.0) {
        Ok(parsed) => {
            if !target_quality.is_empty()
                && !meets_quality(&parsed, target_quality)
                && can_use_fallback
            {
                let inline_pixels =
                    numeric_of(parsed.get("width")).min(numeric_of(parsed.get("height")));
                let inline_pixels = if inline_pixels.is_finite() {
                    inline_pixels
                } else {
                    0.0
                };
                let upgrade = AppParseOptions {
                    quality: Some(target_quality.to_string()),
                    allow_lower_quality: true,
                    ..options.clone()
                };
                let mut best: Option<Value> = None;
                let mut best_pixels = inline_pixels;
                let mut best_is_bytevc2 =
                    parsed.get("codec").and_then(Value::as_str) == Some("bytevc2");
                for (codec, force) in [("1", ""), ("0", "h264")] {
                    if let Ok(info) =
                        read_fallback_with(transport, model, deadline_ms, codec, force)
                            .and_then(validate_fallback)
                    {
                        if let Ok(upgraded) = model_parse(&info, vid, &upgrade, false, false, 0.0) {
                            if meets_quality(&upgraded, target_quality) {
                                return Ok(upgraded);
                            }
                            let w = numeric_of(upgraded.get("width"));
                            let h = numeric_of(upgraded.get("height"));
                            let pixels = if w.is_finite() && h.is_finite() {
                                w.min(h)
                            } else {
                                0.0
                            };
                            let is_bytevc2 =
                                upgraded.get("codec").and_then(Value::as_str) == Some("bytevc2");
                            if pixels > best_pixels
                                || (pixels == best_pixels && best_is_bytevc2 && !is_bytevc2)
                            {
                                best = Some(upgraded);
                                best_pixels = pixels;
                                best_is_bytevc2 = is_bytevc2;
                            }
                        }
                    }
                }
                if let Some(best) = best {
                    return Ok(best);
                }
            }
            Ok(parsed)
        }
        Err(error) => {
            let codec_fallback =
                error.code == "NO_COMPATIBLE_SOURCE" || error.code == "QUALITY_UNAVAILABLE";
            let allowed = if error.incomplete_encryption_metadata {
                error.minimum_pixels > 0.0
            } else {
                codec_fallback
            };
            if !allowed || !can_use_fallback {
                return Err(app_parse_error(error));
            }
            if error.incomplete_encryption_metadata {
                let info =
                    validate_fallback(read_fallback_with(transport, model, deadline_ms, "", "")?)?;
                return model_parse(&info, vid, options, false, true, error.minimum_pixels)
                    .map_err(app_parse_error);
            }
            let mut last_error = app_parse_error(error);
            for (codec, force) in [("1", ""), ("0", "h264")] {
                match read_fallback_with(transport, model, deadline_ms, codec, force)
                    .and_then(validate_fallback)
                    .and_then(|info| {
                        model_parse(&info, vid, options, false, false, 0.0).map_err(app_parse_error)
                    }) {
                    Ok(parsed) => return Ok(parsed),
                    Err(err) => last_error = err,
                }
            }
            Err(last_error)
        }
    }
}

fn app_parse_error(error: AppPlayError) -> AppError {
    AppError::new(&error.message, &error.code)
}

#[derive(Clone, Debug)]
pub struct AppPlayOptions {
    pub parse: AppParseOptions,
    pub content_type: String,
    pub v8_fallback: bool,
}

pub fn fetch_app_play_url_fresh_with<T: HttpTransport>(
    transport: &T,
    vid: &str,
    identity: &Identity,
    options: &AppPlayOptions,
    now: i64,
) -> Result<Value, AppError> {
    let content_type = if options.content_type == "1001" || options.content_type == "1004" {
        options.content_type.clone()
    } else {
        "1004".into()
    };
    let payload = json!({
        "biz_param": {
            "detail_page_version": 0, "device_level": 1, "disable_digg_stat": false, "disable_video_relate_book": false,
            "need_all_video_definition": true, "need_mp4_align": false, "use_os_player": false, "use_server_dns": false,
            "video_platform": 1024
        },
        "mixed_video_id_map": { &content_type: [vid] },
        "dr_scene": "player",
    }).to_string();
    let deadline = now + 12000;
    let defaults = json!([
        {"id": "video_tab", "order": 5, "auth": "player"},
        {"id": "preload_current", "order": 10, "auth": "v5"},
        {"id": "player_b", "order": 30, "auth": "v5"},
        {"id": "player_a", "order": 40, "auth": "v5"},
        {"id": "model_0", "order": 50, "auth": "v5"},
        {"id": "model_1", "order": 60, "auth": "v5"},
        {"id": "legacy", "order": 70, "auth": "player"},
    ]);
    let mut candidates = source_policy::apply_routes(defaults.as_array().unwrap())
        .map_err(|e| AppError::new(&e, "INVALID_OPTIONS"))?;
    let policy_revision = source_policy::get_policy().map(|p| p.revision).unwrap_or(0);
    if policy_revision == 1 {
        if let Some(index) = candidates
            .iter()
            .position(|r| r["id"].as_str() == Some("video_tab"))
        {
            if index > 0 {
                let tab = candidates.remove(index);
                candidates.insert(0, tab);
            }
        }
    }
    let mut last_error: Option<AppError> = None;
    let mut response: Option<Value> = None;
    for route in &candidates {
        let route_id = route["id"].as_str().unwrap_or("");
        for attempt in 0..2 {
            let request = match route_id {
                "video_tab" => video_tab_request(
                    identity,
                    vid,
                    route_id,
                    route["auth"].as_str().unwrap_or("player"),
                    "",
                    now,
                ),
                "preload_current" => preload_request(identity, vid, &content_type, route_id, now),
                "player_b" | "player_a" => {
                    playback_request(identity, Some(&payload), vid, route_id, now)
                }
                "model_0" | "model_1" => playback_model_request(
                    identity,
                    vid,
                    MODEL_APIS[route_id
                        .trim_start_matches("model_")
                        .parse::<usize>()
                        .unwrap_or(0)
                        .min(1)],
                    &content_type,
                    route_id,
                    now,
                ),
                "legacy" => playback_request(identity, Some(&payload), "", route_id, now),
                _ => continue,
            };
            let request = match request {
                Ok(r) => r,
                Err(message) => {
                    last_error = Some(AppError::new(&message, "INVALID_OPTIONS"));
                    break;
                }
            };
            match request_json_with(transport, &request, deadline, 2 * 1024 * 1024, now) {
                Ok(value) => {
                    response = Some(value);
                    last_error = None;
                    break;
                }
                Err(error) => {
                    last_error = Some(error.clone());
                    if error.code != "EMPTY_RESPONSE" {
                        if route_id == "video_tab" && error.code == "INVALID_OPTIONS" {
                            break;
                        }
                        return Err(error);
                    }
                    if !options.v8_fallback {
                        let mut e = error;
                        e.v8_circuit_break = true;
                        return Err(e);
                    }
                    if attempt == 1 || deadline - now < 1000 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            }
        }
        let Some(response) = response.take() else {
            continue;
        };
        let business_code = numeric_of(response.get("Code").or_else(|| response.get("code")));
        let business_code = if business_code.is_finite() {
            business_code as i64
        } else {
            0
        };
        if business_code != 0 {
            return Err(
                AppError::new("App 接口暂未提供本集播放信息", "BUSINESS_REJECTED")
                    .with_business(business_code),
            );
        }
        let entries = response.get("data").and_then(|d| {
            d.get(&content_type)
                .or_else(|| d.get("video_model_data"))
                .or(Some(d))
        });
        let entry = entries.and_then(|e| e.get(vid));
        let candidate = match entry.and_then(|e| e.get("video_model")) {
            Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
            Some(v) if v.is_object() => Some(v.clone()),
            Some(other) => {
                let _ = other;
                None
            }
            None => None,
        };
        let Some(model) = candidate.filter(|v| v.is_object()) else {
            let invalid = entry
                .and_then(|e| e.get("video_model"))
                .map(|v| js_truthy(Some(v)))
                .unwrap_or(false);
            return Err(AppError::new(
                "App 接口未返回所选分集，已停止取址",
                if invalid {
                    "INVALID_RESPONSE"
                } else {
                    "MISSING_MODEL"
                },
            ));
        };
        let mut parsed =
            resolve_app_play_model_with(transport, &model, vid, &options.parse, deadline)?;
        if let Some(obj) = parsed.as_object_mut() {
            obj.insert("sourceProvider".into(), Value::String("app".into()));
        }
        return Ok(parsed);
    }
    Err(last_error.unwrap_or_else(|| {
        AppError::new(
            "App 接口返回空响应（HTTP 200），原因尚未确认",
            "EMPTY_RESPONSE",
        )
        .with_status(200)
    }))
}

fn route_to_policy(_route: &Value) -> Option<PolicyRoute> {
    None
}

pub fn fetch_app_play_url_fresh<T: HttpTransport>(
    transport: &T,
    vid: &str,
    identity: &Identity,
    options: &AppPlayOptions,
) -> Result<Value, AppError> {
    fetch_app_play_url_fresh_with(transport, vid, identity, options, now_ms())
}

// ===================== episode list =====================

fn detail_content_type(value: Option<&Value>, fallback: &str) -> String {
    let normalized = js_str(value);
    if normalized == "1001" || normalized == "1004" {
        normalized
    } else {
        fallback.to_string()
    }
}

fn detail_business_code(response: &Value) -> Option<f64> {
    let raw = response
        .get("code")
        .or_else(|| response.get("Code"))
        .or_else(|| response.get("BaseResp").and_then(|b| b.get("StatusCode")))
        .or_else(|| response.get("base_resp").and_then(|b| b.get("StatusCode")));
    raw.and_then(|v| match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    })
    .filter(|v| v.is_finite())
}

fn retryable_detail_error(error: &AppError) -> bool {
    if [
        "EMPTY_RESPONSE",
        "ETIMEDOUT",
        "ECONNABORTED",
        "ECONNRESET",
        "ECONNREFUSED",
        "EAI_AGAIN",
        "ENOTFOUND",
        "EPIPE",
        "ERR_NETWORK",
    ]
    .contains(&error.code.as_str())
    {
        return true;
    }
    if let Some(status) = error.status {
        if (500..600).contains(&status) {
            return true;
        }
    }
    false
}

fn non_negative_int(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if value.is_null() || value == &Value::String(String::new()) {
        return None;
    }
    let num = match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }?;
    if num.is_finite() && num >= 0.0 {
        Some(num.floor() as i64)
    } else {
        None
    }
}

pub fn fetch_app_episode_list_with<T: HttpTransport>(
    transport: &T,
    series_id: &str,
    content_type: Option<&str>,
    deadline_ms: i64,
    mut get_identity: impl FnMut() -> Result<Identity, AppError>,
    mut reset_identity: impl FnMut(),
    now: i64,
) -> Result<Value, AppError> {
    if series_id.is_empty()
        || series_id.len() > 30
        || !series_id.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(AppError::new("红果剧集编号无效", "INVALID_OPTIONS"));
    }
    if deadline_ms <= now {
        return Err(AppError::new("App 详情请求超时", "ETIMEDOUT"));
    }
    let max_attempts = APP_DETAIL_EDGE_HOSTS.len();
    let mut response: Option<Value> = None;
    for attempt in 0..max_attempts {
        if now_ms() >= deadline_ms {
            return Err(AppError::new("App 详情请求超时", "ETIMEDOUT"));
        }
        let identity = get_identity()?;
        let host = APP_DETAIL_EDGE_HOSTS[attempt % APP_DETAIL_EDGE_HOSTS.len()];
        let auth = if attempt < 4 { "player" } else { "v5" };
        let req = video_detail_request(&identity, series_id, host, auth, now)
            .map_err(|e| AppError::new(&e, "INVALID_OPTIONS"))?;
        match request_json_with(transport, &req, deadline_ms, 8 * 1024 * 1024, now) {
            Ok(value) => {
                let business_code = detail_business_code(&value);
                if value.get("code").and_then(Value::as_i64) == Some(0) {
                    response = Some(value);
                    break;
                }
                if business_code == Some(110001.0)
                    && attempt + 1 < max_attempts
                    && now_ms() < deadline_ms
                {
                    reset_identity();
                    continue;
                }
                return Err(AppError::new("App 详情接口拒绝请求", "BUSINESS_REJECTED")
                    .with_business(business_code.unwrap_or(0.0) as i64));
            }
            Err(error) => {
                if retryable_detail_error(&error)
                    && attempt + 1 < max_attempts
                    && now_ms() < deadline_ms
                {
                    if error.code == "EMPTY_RESPONSE" {
                        reset_identity();
                    }
                    continue;
                }
                return Err(error);
            }
        }
    }
    let response = response.ok_or_else(|| AppError::new("App 详情请求超时", "ETIMEDOUT"))?;
    let vd = response.get("data").and_then(|d| d.get("video_data"));
    let vd_match = vd
        .and_then(|v| v.get("series_id"))
        .map(|v| js_str(Some(v)) == series_id)
        .unwrap_or(false);
    let Some(vd) = vd.filter(|v| vd_match) else {
        return Err(AppError::new(
            "App 详情返回的剧集与请求不一致",
            "INVALID_RESPONSE",
        ));
    };
    let rows = vd
        .get("video_list")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if rows.is_empty() {
        return Err(AppError::new("App 详情分集列表为空", "INVALID_RESPONSE"));
    }
    let requested_type = detail_content_type(content_type.map(|s| json!(s)).as_ref(), "");
    let series_type = detail_content_type(vd.get("content_type"), "");
    let series_title = vd
        .get("series_title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("未命名短剧")
        .to_string();
    let series_cover = normalize_cover_url(
        vd.get("series_cover")
            .or_else(|| vd.get("cover_url"))
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let mut episodes = Vec::new();
    let mut seen_vid = std::collections::HashSet::new();
    let mut seen_index = std::collections::HashSet::new();
    for (index, item) in rows.iter().enumerate() {
        let vid = js_str(item.get("vid"));
        let foreign = item
            .get("series_id")
            .filter(|v| !v.is_null())
            .map(|v| js_str(Some(v)) != series_id)
            .unwrap_or(false);
        if vid.is_empty() || vid.len() > 30 || !vid.bytes().all(|b| b.is_ascii_digit()) || foreign {
            return Err(AppError::new("App 详情分集数据异常", "INVALID_RESPONSE"));
        }
        let ct = if !requested_type.is_empty() {
            requested_type.clone()
        } else {
            detail_content_type(
                item.get("content_type"),
                if series_type.is_empty() {
                    "1004"
                } else {
                    &series_type
                },
            )
        };
        let vid_index = item
            .get("vid_index")
            .and_then(|v| match v {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            })
            .filter(|v| v.is_finite() && *v > 0.0 && v.fract() == 0.0)
            .map(|v| v as i64)
            .unwrap_or((index + 1) as i64);
        let ep_like = non_negative_int(
            item.get("digged_count")
                .or_else(|| item.get("digg_count"))
                .or_else(|| item.get("like_count")),
        );
        let ep_comment = non_negative_int(item.get("comment_count"));
        let cover_raw = item
            .get("cover_url")
            .or_else(|| item.get("series_cover"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let cover = normalize_cover_url(cover_raw);
        let mut episode = json!({
            "vid": vid,
            "vid_index": vid_index,
            "title": item.get("title").and_then(Value::as_str).unwrap_or(""),
            "series_id": series_id,
            "series_title": series_title,
            "cover": if cover.is_empty() { series_cover.clone() } else { cover },
            "content_type": ct,
            "web_available": null,
            "locked": item.get("disable_play") == Some(&Value::Bool(true)),
        });
        if let Some(v) = ep_like {
            episode["like_count"] = json!(v);
        }
        if let Some(v) = ep_comment {
            episode["comment_count"] = json!(v);
        }
        if !seen_vid.insert(vid.clone()) || !seen_index.insert(vid_index) {
            return Err(AppError::new("App 详情分集列表不完整", "INVALID_RESPONSE"));
        }
        episodes.push(episode);
    }
    let episode_cnt = numeric_of(vd.get("episode_cnt"));
    if episode_cnt.is_finite() && episode_cnt > episodes.len() as f64 {
        return Err(AppError::new("App 详情分集列表不完整", "INVALID_RESPONSE"));
    }
    episodes.sort_by_key(|e| e["vid_index"].as_i64().unwrap_or(0));
    let series_digg = non_negative_int(
        vd.get("digg_cnt")
            .or_else(|| vd.get("series_like_count"))
            .or_else(|| vd.get("like_count")),
    );
    let top_type = if !requested_type.is_empty() {
        requested_type
    } else if !series_type.is_empty() {
        series_type
    } else {
        episodes
            .first()
            .and_then(|e| e["content_type"].as_str())
            .unwrap_or("1004")
            .to_string()
    };
    let mut result = json!({
        "series_id": series_id,
        "series_title": series_title,
        "cover": if series_cover.is_empty() {
            episodes.first().and_then(|e| e["cover"].as_str()).unwrap_or("").to_string()
        } else { series_cover },
        "description": vd.get("series_intro").and_then(Value::as_str).unwrap_or(""),
        "content_type": top_type,
        "total": episodes.len(),
        "web_accessible_episodes": null,
        "episodes": episodes,
        "source": "app",
    });
    if let Some(v) = series_digg {
        if v > 0 {
            result["like_count"] = json!(v);
        }
    }
    Ok(result)
}

// ===================== App search / catalog parsing =====================

fn clean_title(value: &str) -> String {
    let stripped = Regex::new(r"<[^>]*>").unwrap().replace_all(value, "");
    let decoded = stripped
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    Regex::new(r"\s+")
        .unwrap()
        .replace_all(&decoded, " ")
        .trim()
        .to_string()
}

fn app_rating(sources: &[&Value]) -> Option<f64> {
    let re = Regex::new(r"^(\d+(?:\.\d+)?)\s*分?$").unwrap();
    let re_sub = Regex::new(r"^(\d+(?:\.\d+)?)\s*分$").unwrap();
    for src in sources {
        if !src.is_object() {
            continue;
        }
        for key in [
            "rating",
            "score",
            "series_score",
            "book_score",
            "score_text",
        ] {
            let raw = src.get(key);
            if raw.is_none()
                || raw == Some(&Value::Null)
                || raw == Some(&Value::String(String::new()))
            {
                continue;
            }
            let text = js_str(raw);
            let text = text.trim();
            if let Some(c) = re.captures(text) {
                if let Ok(n) = c[1].parse::<f64>() {
                    if n.is_finite() && n > 0.0 && n <= 10.0 {
                        return Some((n * 10.0).round() / 10.0);
                    }
                }
            }
        }
        if let Some(list) = src.get("sub_title_list").and_then(Value::as_array) {
            for entry in list {
                let raw = if entry.is_string() {
                    entry.as_str().unwrap_or("")
                } else {
                    entry
                        .get("content")
                        .or_else(|| entry.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                };
                let text = clean_title(raw);
                if let Some(c) = re_sub.captures(&text) {
                    if let Ok(n) = c[1].parse::<f64>() {
                        if n.is_finite() && n > 0.0 && n <= 10.0 {
                            return Some((n * 10.0).round() / 10.0);
                        }
                    }
                }
            }
        }
    }
    None
}

fn app_cover(value: Option<&str>) -> String {
    normalize_cover_url(value.unwrap_or(""))
}

fn app_heat(sources: &[&Value]) -> String {
    let format_heat = |num: f64| -> String {
        if !num.is_finite() || num <= 0.0 {
            return String::new();
        }
        let unit = |v: f64| {
            let s = format!("{v:.1}");
            s.strip_suffix(".0").unwrap_or(&s).to_string()
        };
        if num >= 1e8 {
            format!("{}亿热度", unit(num / 1e8))
        } else if num >= 1e4 {
            format!("{}万热度", unit(num / 1e4))
        } else {
            format!("{}热度", num.round() as i64)
        }
    };
    let normalize = |value: Option<&Value>| -> String {
        let Some(value) = value else {
            return String::new();
        };
        if value.is_null() {
            return String::new();
        }
        if let Some(n) = value.as_f64() {
            return format_heat(n);
        }
        let text = clean_title(&js_str(Some(value)));
        if text.is_empty() {
            return String::new();
        }
        if Regex::new(r"^\d+(?:\.\d+)?$").unwrap().is_match(&text) {
            return text.parse::<f64>().map(format_heat).unwrap_or_default();
        }
        if Regex::new(r"^[\d.,]+\s*[万亿]$").unwrap().is_match(&text) {
            return format!("{}热度", text.split_whitespace().collect::<String>());
        }
        if Regex::new(r"[\d.,]+\s*[万亿]?\s*(?:热度|在看|播放|人看|赞|收藏)")
            .unwrap()
            .is_match(&text)
        {
            return text.chars().take(32).collect();
        }
        String::new()
    };
    for src in sources {
        if !src.is_object() {
            continue;
        }
        for key in [
            "heat_text",
            "heatText",
            "hot_text",
            "hotText",
            "heat",
            "popularity_text",
            "read_count_text",
            "play_count_text",
            "hot_score",
            "popularity",
            "heat_value",
            "heat_num",
            "play_count",
            "watch_count",
            "read_count",
        ] {
            let v = normalize(src.get(key));
            if !v.is_empty() {
                return v;
            }
        }
        if let Some(list) = src.get("sub_title_list").and_then(Value::as_array) {
            for entry in list {
                let raw = if entry.is_string() {
                    Some(entry.clone())
                } else {
                    entry.get("content").or_else(|| entry.get("text")).cloned()
                };
                let v = normalize(raw.as_ref());
                if !v.is_empty() {
                    return v;
                }
            }
        }
    }
    String::new()
}

pub fn parse_app_search_payload(payload: &Value, page: i64) -> Result<Value, AppError> {
    if !(1..=50).contains(&page) {
        return Err(AppError::new(
            "App 搜索页码需为 1 至 50 的整数",
            "APP_INPUT",
        ));
    }
    if !payload.is_object() {
        return Err(AppError::new("App 搜索返回空响应", "APP_EMPTY"));
    }
    let code = payload
        .get("code")
        .map(|v| numeric_of(Some(v)))
        .unwrap_or(0.0);
    if code.is_finite() && code != 0.0 {
        return Err(AppError::new("App 搜索返回业务错误", "APP_BUSINESS"));
    }
    let tabs = payload
        .get("search_tabs")
        .and_then(Value::as_array)
        .or_else(|| {
            payload
                .get("data")
                .and_then(|d| d.get("search_tabs"))
                .and_then(Value::as_array)
        })
        .ok_or_else(|| AppError::new("App 搜索数据结构异常", "APP_SCHEMA"))?;
    let tab = tabs
        .iter()
        .find(|t| numeric_of(t.get("tab_type")) == 11.0)
        .ok_or_else(|| AppError::new("App 搜索暂未返回短剧结果", "APP_TAB_MISSING"))?;
    let mut seen = std::collections::HashSet::new();
    let mut results = Vec::new();
    let playable = |item: &Value| -> bool {
        let content_type = match item.get("content_type").filter(|v| !v.is_null()) {
            Some(v) => numeric_of(Some(v)),
            None => 1004.0,
        };
        if content_type == 1003.0 {
            let album = item.get("album_info");
            let album_id = album
                .and_then(|a| a.get("album_id_str"))
                .filter(|v| !v.is_null())
                .or_else(|| album.and_then(|a| a.get("album_id")));
            let album_id = js_str(album_id);
            album_id.len() <= 30
                && !album_id.is_empty()
                && album_id.bytes().all(|b| b.is_ascii_digit())
                && album_id == js_str(item.get("series_id"))
                && numeric_of(album.and_then(|a| a.get("episode_cnt"))) > 0.0
        } else if content_type == 1004.0 {
            let sid = js_str(item.get("series_id"));
            !sid.is_empty() && sid.len() <= 30 && sid.bytes().all(|b| b.is_ascii_digit())
        } else {
            false
        }
    };
    for cell in tab
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let videos = cell
            .get("video_data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let Some(video) = videos.iter().find(|v| playable(v)) else {
            continue;
        };
        let content_type = match video.get("content_type").filter(|v| !v.is_null()) {
            Some(v) => js_str(Some(v)),
            None => "1004".into(),
        };
        let album = if content_type == "1003" {
            video
                .get("album_info")
                .cloned()
                .unwrap_or_else(|| json!({}))
        } else {
            json!({})
        };
        let series_id = if content_type == "1003" {
            let a = album
                .get("album_id_str")
                .filter(|v| !v.is_null())
                .or_else(|| album.get("album_id"));
            js_str(a)
        } else {
            js_str(video.get("series_id"))
        };
        let title = clean_title(
            &[
                cell.get("search_high_light")
                    .and_then(|h| h.get("title"))
                    .and_then(|t| t.get("text"))
                    .map(|v| js_str(Some(v)))
                    .unwrap_or_default(),
                album
                    .get("title")
                    .map(|v| js_str(Some(v)))
                    .unwrap_or_default(),
                video
                    .get("title")
                    .map(|v| js_str(Some(v)))
                    .unwrap_or_default(),
                cell.get("cell_name")
                    .map(|v| js_str(Some(v)))
                    .unwrap_or_default(),
            ]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default(),
        );
        if title.is_empty() || !seen.insert(series_id.clone()) {
            continue;
        }
        let rating = app_rating(&[&album, &video, &cell]);
        let heat = app_heat(&[&album, &video, &cell]);
        let cover_raw = album
            .get("cover")
            .filter(|v| !v.is_null())
            .or_else(|| video.get("cover"));
        let episode_count = numeric_of(
            album
                .get("episode_cnt")
                .filter(|v| !v.is_null())
                .or_else(|| video.get("episode_cnt").filter(|v| !v.is_null()))
                .or_else(|| video.get("episode_count").filter(|v| !v.is_null())),
        );
        let episode_count = if episode_count.is_finite() && episode_count != 0.0 {
            episode_count as i64
        } else {
            0
        };
        let description = clean_title(
            &[
                album.get("intro"),
                video.get("series_intro"),
                video.get("video_desc"),
                cell.get("series_intro"),
            ]
            .into_iter()
            .map(|v| js_str(v))
            .find(|s| !s.is_empty())
            .unwrap_or_default(),
        );
        let mut result = json!({
            "series_id": series_id,
            "series_title": title,
            "cover": app_cover(cover_raw.and_then(Value::as_str)),
            "episode_count": episode_count,
            "description": description,
            "content_type": content_type,
            "source": "hongguo",
            "url": format!("https://hongguoduanju.com/detail?series_id={series_id}"),
        });
        if let Some(r) = rating {
            result["rating"] = json!(r);
        }
        if !heat.is_empty() {
            result["heat"] = json!(heat);
        }
        results.push(result);
    }
    let has_more = tab.get("has_more") == Some(&Value::Bool(true)) && page < 50;
    Ok(json!({
        "success": true,
        "results": results,
        "page": page,
        "total": 0,
        "totalPages": 0,
        "hasMore": has_more,
        "nextPage": if has_more { json!(page + 1) } else { Value::Null },
        "channel": "app",
        "cursor": {
            "search_id": js_str(tab.get("search_id")),
            "passback": js_str(tab.get("passback")),
            "next_offset": parse_search_integer(tab.get("next_offset")),
        },
    }))
}

pub fn search_app_with<T: HttpTransport>(
    transport: &T,
    keyword: &str,
    page: i64,
    cursor: Option<&Value>,
    identity: &Identity,
    now: i64,
) -> Result<Value, AppError> {
    let kw = clean_title(keyword);
    if kw.is_empty() || kw.chars().count() > 80 {
        return Err(AppError::new("App 搜索词无效", "APP_INPUT"));
    }
    if !(1..=50).contains(&page) {
        return Err(AppError::new(
            "App 搜索页码需为 1 至 50 的整数",
            "APP_INPUT",
        ));
    }
    if page > 1 {
        let c = cursor;
        let no_cursor = c
            .and_then(|v| v.get("search_id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
            && c.and_then(|v| v.get("passback"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .is_empty()
            && c.and_then(|v| parse_search_integer(v.get("next_offset")))
                .is_none();
        if no_cursor {
            return Err(AppError::new(
                "App 搜索游标已失效，请重新搜索",
                "APP_CURSOR",
            ));
        }
    }
    let budget = now + 8000;
    let signed = signed_search_request(&kw, page, cursor, identity, now)
        .map_err(|e| AppError::new(&e, "APP_INPUT"))?;
    let payload =
        request_json_with(transport, &signed, budget, 2 * 1024 * 1024, now).map_err(|error| {
            let code: String = if error.code == "ETIMEDOUT" || error.code == "ECONNABORTED" {
                "APP_TIMEOUT".into()
            } else if error.message.contains("未返回有效数据") || error.message.contains("空响应")
            {
                "APP_EMPTY".into()
            } else if error.code.is_empty() {
                "APP_NETWORK".into()
            } else {
                error.code.clone()
            };
            AppError::new(
                if code == "APP_TIMEOUT" {
                    "App 搜索超时"
                } else {
                    "App 搜索暂不可用"
                },
                &code,
            )
        })?;
    parse_app_search_payload(&payload, page)
}

// ===================== App catalog / new release =====================

const APP_CATEGORIES: [(&str, &str, &str); 3] = [
    ("real-drama", "default", "short_play"),
    ("comic-drama", "comic_series", "comic_series"),
    ("ai-drama", "ai_series", "ai_series"),
];
const APP_RANKS: [(&str, &str, &str); 4] = [
    ("hot-drama", "all", "ranklist_hot_play_sc"),
    ("hot-real-drama", "human", "human_hot_play"),
    (
        "hot-comic-drama",
        "comic_series_rank",
        "comic_series_hot_play",
    ),
    ("hot-ai-drama", "ai_playlet", "ai_playlet_hot_play"),
];

fn catalog_cover(value: Option<&str>) -> String {
    let normalized = normalize_cover_url(value.unwrap_or(""));
    if normalized.is_empty() {
        normalize_cover_url(value.unwrap_or(""))
    } else {
        normalized
    }
}

fn catalog_cards(rows: &[Value], content_types: &[i64]) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for video in rows {
        let raw_id = video.get("series_id");
        if let Some(Value::Number(n)) = raw_id {
            if n.as_f64()
                .map(|v| v.abs() > 9_007_199_254_740_991.0)
                .unwrap_or(false)
            {
                continue;
            }
        }
        let id = js_str(raw_id);
        let title = clean_title(
            &[
                video.get("title"),
                video.get("series_title"),
                video.get("series_name"),
            ]
            .into_iter()
            .map(|v| js_str(v))
            .find(|s| !s.is_empty())
            .unwrap_or_default(),
        );
        let ct = numeric_of(video.get("content_type"));
        if id.is_empty()
            || id.len() > 30
            || !id.bytes().all(|b| b.is_ascii_digit())
            || title.is_empty()
            || seen.contains(&id)
            || !content_types.contains(&(ct as i64))
        {
            continue;
        }
        seen.insert(id.clone());
        let tags: Vec<String> = video
            .get("sub_title_list")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .map(|i| clean_title(&js_str(i.get("content"))))
                    .filter(|s| !s.is_empty())
                    .take(4)
                    .collect()
            })
            .unwrap_or_default();
        out.push(json!({
            "series_id": id,
            "series_title": title,
            "cover": catalog_cover(video.get("cover").and_then(Value::as_str)),
            "episode_count": parse_search_integer(video.get("episode_cnt")).unwrap_or(0),
            "description": clean_title(&[video.get("video_desc"), video.get("series_intro")].into_iter().map(|v| js_str(v)).find(|s| !s.is_empty()).unwrap_or_default()),
            "tags": tags,
            "completion_status": "unknown",
            "source": "hongguo",
            "url": format!("https://hongguoduanju.com/detail?series_id={id}"),
        }));
    }
    out
}

pub fn parse_app_catalog_page(
    payload: &Value,
    category: &str,
    genre: &str,
    page: i64,
    cursor: &(i64, String),
    state_genres: &[Value],
    source_url: &str,
) -> Result<(Value, Option<(i64, String)>, Vec<Value>), AppError> {
    if !payload.is_object() || !payload.as_object().unwrap().contains_key("code") {
        return Err(AppError::new("App 目录返回异常数据", "APP_SCHEMA"));
    }
    if numeric_of(payload.get("code")) != 0.0 {
        return Err(AppError::new("App 目录服务暂不可用", "APP_BUSINESS"));
    }
    let data = payload
        .get("data")
        .filter(|v| v.is_object())
        .ok_or_else(|| AppError::new("App 目录缺少列表数据", "APP_SCHEMA"))?;
    let ranking = APP_RANKS.iter().find(|(c, _, _)| *c == category);
    let view = data.get("cell_view");
    let (rows, genres) = if let Some((_, sel, sub)) = ranking {
        let cell_data = view
            .and_then(|v| v.get("cell_data"))
            .and_then(Value::as_array)
            .ok_or_else(|| AppError::new("App 榜单结构异常", "APP_SCHEMA"))?;
        let selected = view
            .and_then(|v| v.get("cell_selector"))
            .and_then(|s| s.get("outer_row"))
            .and_then(|r| r.get("items"))
            .and_then(Value::as_array)
            .and_then(|a| {
                a.iter()
                    .find(|i| i.get("is_selected") == Some(&Value::Bool(true)))
            });
        let child = selected
            .and_then(|s| s.get("sub_cell_selector"))
            .and_then(|s| s.get("outer_row"))
            .and_then(|r| r.get("items"))
            .and_then(Value::as_array)
            .and_then(|a| {
                a.iter()
                    .find(|i| i.get("is_selected") == Some(&Value::Bool(true)))
            });
        if let Some(selected) = selected {
            if selected.get("selector_item_id").and_then(Value::as_str) != Some(*sel)
                || child.and_then(|c| c.get("selector_item_id").and_then(Value::as_str))
                    != Some(*sub)
            {
                return Err(AppError::new("App 返回了其他榜单", "APP_SCHEMA"));
            }
        }
        let flat: Vec<Value> = cell_data
            .iter()
            .flat_map(|cell| match cell.get("video_data") {
                Some(Value::Array(a)) => a.clone(),
                Some(v) if !v.is_null() => vec![v.clone()],
                _ => Vec::new(),
            })
            .collect();
        if flat.is_empty()
            && cell_data.iter().any(|c| {
                c.get("ugc_user_data")
                    .and_then(Value::as_array)
                    .map(|a| !a.is_empty())
                    .unwrap_or(false)
            })
        {
            return Err(AppError::new(
                "App 返回了演员榜，未作为短剧展示",
                "APP_SCHEMA",
            ));
        }
        (flat, state_genres.to_vec())
    } else {
        let rows = data
            .get("video_data")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| AppError::new("App 分类结构异常", "APP_SCHEMA"))?;
        let mut genres = state_genres.to_vec();
        if let Some(selector_rows) = data.get("selector_rows").and_then(Value::as_array) {
            if page == 1 || !selector_rows.is_empty() {
                if let Some(themes) = selector_rows
                    .iter()
                    .find(|r| r.get("type").and_then(Value::as_str) == Some("category_dim_theme"))
                {
                    let mut seen = std::collections::HashSet::new();
                    genres = themes
                        .get("items")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| {
                                    let slug = js_str(item.get("selector_item_id"));
                                    let label = clean_title(&js_str(item.get("show_name")));
                                    let slug_ok =
                                        Regex::new(r"^cate_\d{1,8}$").unwrap().is_match(&slug);
                                    if !slug_ok || label.is_empty() || !seen.insert(slug.clone()) {
                                        None
                                    } else {
                                        Some(json!({"slug": slug, "label": label}))
                                    }
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if !genre.is_empty()
                        && !genres.iter().any(|g| g["slug"].as_str() == Some(genre))
                    {
                        return Err(AppError::new("App 题材已变化，请重新加载分类", "APP_INPUT"));
                    }
                }
            }
        }
        (rows, genres)
    };
    let live_action = category == "real-drama" || category == "hot-real-drama";
    let content_types: &[i64] = if category == "hot-drama" {
        &[1, 1004]
    } else if live_action {
        &[1]
    } else {
        &[1004]
    };
    let results = catalog_cards(&rows, content_types);
    if !rows.is_empty() && results.is_empty() {
        return Err(AppError::new("App 目录未返回有效短剧", "APP_SCHEMA"));
    }
    let more = data
        .get("has_more")
        .filter(|v| !v.is_null())
        .or_else(|| view.and_then(|v| v.get("has_more")))
        == Some(&Value::Bool(true));
    let offset_raw = data
        .get("next_offset")
        .filter(|v| !v.is_null())
        .or_else(|| view.and_then(|v| v.get("next_offset")));
    let offset = parse_search_integer(offset_raw);
    let session_id_raw = data
        .get("session_id")
        .filter(|v| !v.is_null())
        .or_else(|| view.and_then(|v| v.get("session_id")));
    let session_id = session_id_raw.and_then(Value::as_str).unwrap_or("");
    if more
        && (offset.is_none()
            || offset.unwrap() <= cursor.0
            || session_id.is_empty()
            || session_id.len() > 4096)
    {
        return Err(AppError::new(
            "App 分页游标无效，请重新加载第 1 页",
            "APP_CURSOR",
        ));
    }
    let has_more = more && page < 50;
    let response = json!({
        "success": true, "results": results, "page": page, "total": 0, "totalPages": 0,
        "hasMore": has_more, "genres": genres, "sourceUrl": source_url,
    });
    let next = if has_more {
        Some((offset.unwrap(), session_id.to_string()))
    } else {
        None
    };
    Ok((response, next, genres))
}

pub fn app_catalog_request(
    category: &str,
    genre: &str,
    page: i64,
    cursor: &(i64, String),
    now: i64,
) -> Result<(AppRequest, bool), AppError> {
    let ranking = APP_RANKS.iter().find(|(c, _, _)| *c == category);
    if let Some((_, sel, sub)) = ranking {
        let values = vec![
            (
                "tab_type".into(),
                if page == 1 { "26".into() } else { "18".into() },
            ),
            ("client_req_type".into(), "2".into()),
            ("client_template".into(), "2".into()),
            ("background_selected_items".into(), "".into()),
            ("category_id".into(), "0".into()),
            ("limit".into(), "20".into()),
            ("cell_sub_id".into(), "0".into()),
            ("gender".into(), "2".into()),
            ("cell_id".into(), "7470092475068071998".into()),
            ("selected_items".into(), (*sel).into()),
            ("sub_selected_items".into(), (*sub).into()),
            ("panel_selected_items".into(), "".into()),
            ("offset".into(), cursor.0.to_string()),
            ("session_id".into(), cursor.1.clone()),
            ("filter_ids".into(), "".into()),
            ("unlimited_selector_change_type".into(), "0".into()),
        ];
        let req = signed_metadata_request(
            "/reading/bookapi/bookmall/cell/change/v",
            &values,
            None,
            now,
        )
        .map_err(|e| AppError::new(&e, "APP_INPUT"))?;
        return Ok((
            AppRequest {
                method: "GET".into(),
                ..req
            },
            true,
        ));
    }
    let (_, req_scene, genre_value) = APP_CATEGORIES
        .iter()
        .find(|(c, _, _)| *c == category)
        .ok_or_else(|| AppError::new("App 分类、题材或页码无效", "APP_INPUT"))?;
    let body = json!({
        "filter_ids": "", "req_scene": req_scene, "offset": cursor.0,
        "need_selector_panel": page == 1, "limit": 15,
        "select_items": {
            "genre": [genre_value], "sort": ["hot_score"],
            "category_dim_theme": if genre.is_empty() { Vec::<String>::new() } else { vec![genre.to_string()] },
            "category_dim_role": [], "category_dim_epoch": [], "gender": [], "online_time": [], "creation_status": []
        },
        "session_id": cursor.1, "req_type": if page == 1 { "default" } else { "only_content" }, "client_req_type": 3
    });
    let req = signed_metadata_request(
        "/reading/distribution/category/landpage/v/",
        &[],
        Some(&body),
        now,
    )
    .map_err(|e| AppError::new(&e, "APP_INPUT"))?;
    Ok((
        AppRequest {
            method: "POST".into(),
            ..req
        },
        false,
    ))
}

struct CatalogSession {
    expires: i64,
    genres: Vec<Value>,
    pages: HashMap<i64, Value>,
    cursors: HashMap<i64, (i64, String)>,
}

fn catalog_sessions() -> &'static Mutex<HashMap<String, CatalogSession>> {
    static SESSIONS: OnceLock<Mutex<HashMap<String, CatalogSession>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn clear_app_catalog_sessions() {
    catalog_sessions()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clear();
}

pub fn browse_app_catalog_with<T: HttpTransport>(
    transport: &T,
    category: &str,
    genre: &str,
    page: i64,
    force_refresh: bool,
    catalog_scope: &str,
    now: i64,
) -> Value {
    let ranking = APP_RANKS.iter().find(|(c, _, _)| *c == category).is_some();
    let source_url = format!(
        "https://hongguoduanju.com/{}/{}{}",
        if ranking { "rank" } else { "category" },
        category,
        if page > 1 {
            format!("?page={page}")
        } else {
            String::new()
        }
    );
    let fail = |error: AppError| json!({"success": false, "error": format!("{}，可重试或切换官网", error.message), "code": error.code, "sourceUrl": source_url});
    let known =
        APP_CATEGORIES.iter().any(|(c, _, _)| *c == category) || ranking || category == "comic";
    let genre_valid =
        genre.is_empty() || (Regex::new(r"^cate_\d{1,8}$").unwrap().is_match(genre) && !ranking);
    if !known
        || !(catalog_scope == "default" || catalog_scope == "browse")
        || !genre_valid
        || !(1..=50).contains(&page)
    {
        return fail(AppError::new("App 分类、题材或页码无效", "APP_INPUT"));
    }
    if category == "comic" {
        return json!({
            "success": true, "results": [], "page": 1, "total": 0, "totalPages": 0, "hasMore": false,
            "genres": [], "sourceUrl": source_url, "unsupported": true,
            "emptyMessage": "漫画属于图文阅读，暂不支持视频播放或下载；请切换「漫剧」或打开官网阅读。"
        });
    }
    let key = format!("{catalog_scope}\0{category}\0{genre}");
    let mut sessions = catalog_sessions().lock().unwrap_or_else(|p| p.into_inner());
    let expired = sessions.get(&key).map(|s| s.expires <= now).unwrap_or(true);
    if expired || (force_refresh && page == 1) {
        sessions.remove(&key);
    }
    if !sessions.contains_key(&key) {
        if page != 1 {
            return fail(AppError::new(
                "App 分页记录已失效，请重新加载第 1 页",
                "APP_CURSOR",
            ));
        }
        let mut cursors = HashMap::new();
        cursors.insert(1, (0, String::new()));
        sessions.insert(
            key.clone(),
            CatalogSession {
                expires: now + 120000,
                genres: Vec::new(),
                pages: HashMap::new(),
                cursors,
            },
        );
        if sessions.len() > 32 {
            if let Some(oldest) = sessions.keys().next().cloned() {
                sessions.remove(&oldest);
            }
        }
    }
    if !force_refresh {
        if let Some(cached) = sessions.get(&key).and_then(|s| s.pages.get(&page)).cloned() {
            return cached;
        }
    }
    let Some(cursor) = sessions
        .get(&key)
        .and_then(|s| s.cursors.get(&page))
        .cloned()
    else {
        return fail(AppError::new(
            "App 尚无这一页的游标，请逐页浏览或重新加载第 1 页",
            "APP_CURSOR",
        ));
    };
    if force_refresh {
        if let Some(session) = sessions.get_mut(&key) {
            session.pages.retain(|p, _| *p < page);
            session.cursors.retain(|p, _| *p <= page);
        }
    }
    let (req, _ranking) = match app_catalog_request(category, genre, page, &cursor, now) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let payload = match request_json_with(transport, &req, now + 4000, 2 * 1024 * 1024, now) {
        Ok(v) => v,
        Err(error) => {
            let timeout = error.code == "ETIMEDOUT" || error.code == "ECONNABORTED";
            return fail(AppError::new(
                if timeout {
                    "App 目录加载超时"
                } else {
                    "App 目录网络请求失败"
                },
                if timeout {
                    "APP_TIMEOUT"
                } else {
                    "APP_NETWORK"
                },
            ));
        }
    };
    let session = sessions.get_mut(&key).unwrap();
    let genres_clone = session.genres.clone();
    match parse_app_catalog_page(
        &payload,
        category,
        genre,
        page,
        &cursor,
        &genres_clone,
        &source_url,
    ) {
        Ok((response, next, genres)) => {
            session.genres = genres;
            session.pages.insert(page, response.clone());
            if session.pages.len() > 8 {
                if let Some(oldest) = session.pages.keys().copied().find(|p| *p != 1) {
                    session.pages.remove(&oldest);
                }
            }
            if let Some(next) = next {
                session.cursors.insert(page + 1, next);
            } else {
                session.cursors.remove(&(page + 1));
            }
            response
        }
        Err(error) => fail(error),
    }
}

// ===================== new releases =====================

fn app_error(message: &str, code: &str) -> AppError {
    AppError::new(message, code)
}

fn normalize_title(value: &str) -> String {
    let mut out = String::new();
    for ch in value.trim().to_lowercase().chars() {
        if ch.is_alphanumeric() || (ch as u32) >= 0x4e00 && (ch as u32) <= 0x9fff {
            out.push(ch);
        }
    }
    out
}

pub fn new_release_from_row(row: Option<&Value>) -> Option<Value> {
    let row = row?.as_object()?;
    let id = js_str(row.get("series_id"));
    if id.is_empty() || id.len() > 30 || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let title = clean_title(
        &[
            row.get("title"),
            row.get("series_title"),
            row.get("series_name"),
        ]
        .into_iter()
        .map(|v| js_str(v))
        .find(|s| !s.is_empty())
        .unwrap_or_default(),
    );
    if title.is_empty() {
        return None;
    }
    let mut labels: Vec<String> = Vec::new();
    let mut add_label = |value: &str| {
        let text = clean_title(value);
        if !text.is_empty() && !labels.contains(&text) {
            labels.push(text);
        }
    };
    if let Some(tag_info) = row.get("tag_info") {
        add_label(&js_str(tag_info.get("text")));
    }
    if let Some(list) = row.get("sub_title_list").and_then(Value::as_array) {
        for item in list {
            add_label(&js_str(item.get("content")));
        }
    }
    let released_today = labels.iter().any(|l| l == "今日上新");
    let mut rating: Option<f64> = None;
    let re = Regex::new(r"^(\d+(?:\.\d+)?)\s*分?$").unwrap();
    for key in ["rating", "score", "series_score", "book_score"] {
        let raw = row.get(key);
        if raw.is_none() || raw == Some(&Value::Null) || raw == Some(&Value::String(String::new()))
        {
            continue;
        }
        let text = js_str(raw);
        let text = text.trim();
        if let Some(c) = re.captures(text) {
            if let Ok(n) = c[1].parse::<f64>() {
                if n.is_finite() && n > 0.0 && n <= 10.0 {
                    rating = Some((n * 10.0).round() / 10.0);
                    break;
                }
            }
        }
    }
    let heat_re = Regex::new(r"[\d.,]+\s*[万亿]?\s*(?:热度|在看|播放|人看)").unwrap();
    let heat_text = labels
        .iter()
        .find(|l| heat_re.is_match(l))
        .cloned()
        .unwrap_or_default();
    let tags: Vec<String> = labels
        .iter()
        .filter(|l| *l != "新剧" && *l != "今日上新")
        .take(4)
        .cloned()
        .collect();
    let mut item = json!({
        "series_id": id,
        "series_title": title,
        "cover": catalog_cover(row.get("cover").and_then(Value::as_str)),
        "episode_count": parse_search_integer(row.get("episode_cnt")).unwrap_or(0),
        "description": clean_title(&js_str(row.get("video_desc").or_else(|| row.get("series_intro")))),
        "tags": tags,
        "new_release": true,
        "source": "hongguo",
        "url": format!("https://hongguoduanju.com/detail?series_id={id}"),
    });
    if let Some(r) = rating {
        item["rating"] = json!(r);
    }
    if !heat_text.is_empty() {
        item["heat"] = json!(heat_text);
    }
    if released_today {
        item["released_today"] = json!(true);
    }
    Some(item)
}

pub fn collect_new_release_rows(rows: &[Value]) -> Vec<Value> {
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, Value> = HashMap::new();
    for row in rows {
        let Some(item) = new_release_from_row(Some(row)) else {
            continue;
        };
        let id = item["series_id"].as_str().unwrap_or("").to_string();
        if let Some(existing) = map.get_mut(&id) {
            if item.get("released_today") == Some(&Value::Bool(true)) {
                existing["released_today"] = json!(true);
            }
            let mut tags = existing["tags"].as_array().cloned().unwrap_or_default();
            for tag in item["tags"].as_array().cloned().unwrap_or_default() {
                if !tags.contains(&tag) {
                    tags.push(tag);
                }
            }
            tags.truncate(4);
            existing["tags"] = Value::Array(tags);
            if js_str(existing.get("cover")).is_empty() {
                existing["cover"] = item["cover"].clone();
            }
            if js_str(existing.get("description")).is_empty() {
                existing["description"] = item["description"].clone();
            }
            if existing["episode_count"].as_i64().unwrap_or(0) == 0 {
                existing["episode_count"] = item["episode_count"].clone();
            }
        } else {
            order.push(id.clone());
            map.insert(id, item);
        }
    }
    order.into_iter().filter_map(|id| map.remove(&id)).collect()
}

pub fn match_new_releases(items: &[Value], keyword: &str) -> Vec<Value> {
    let query = normalize_title(keyword);
    if query.chars().count() < 2 {
        return Vec::new();
    }
    let mut matches: Vec<(i32, bool, usize, Value)> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let title = normalize_title(&js_str(item.get("series_title")));
        if title.is_empty() {
            continue;
        }
        let score = if title == query {
            0
        } else if title.contains(&query) {
            1
        } else if title.chars().count() >= 2 && query.contains(&title) {
            2
        } else {
            -1
        };
        if score >= 0 {
            matches.push((
                score,
                item.get("released_today") == Some(&Value::Bool(true)),
                index,
                item.clone(),
            ));
        }
    }
    matches.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    matches.into_iter().take(20).map(|x| x.3).collect()
}

pub fn app_new_release_page_body(config: &(&str, &str), offset: i64, session_id: &str) -> Value {
    json!({
        "filter_ids": "",
        "req_scene": config.0,
        "offset": offset,
        "need_selector_panel": false,
        "limit": 50,
        "select_items": {
            "genre": [config.1], "sort": ["online_time"],
            "category_dim_theme": [], "category_dim_role": [], "category_dim_epoch": [], "gender": [],
            "online_time": ["days_7"], "creation_status": []
        },
        "session_id": session_id,
        "req_type": if offset != 0 { "only_content" } else { "default" },
        "client_req_type": 3,
    })
}

pub fn fetch_app_new_releases_with<T: HttpTransport>(
    transport: &T,
    pages: i64,
    deadline_ms: i64,
    now: i64,
) -> Result<Value, AppError> {
    let count = pages.clamp(1, 8);
    let configs = [("default", "short_play"), ("ai_series", "ai_series")];
    let mut all_rows: Vec<Value> = Vec::new();
    let mut failures: Vec<AppError> = Vec::new();
    let mut partial = false;
    for config in configs {
        let mut rows = Vec::new();
        let mut offset = 0i64;
        let mut session_id = String::new();
        let mut genre_partial = false;
        let mut failed = false;
        for _ in 1..=count {
            if now_ms() >= deadline_ms {
                if !rows.is_empty() {
                    genre_partial = true;
                }
                break;
            }
            let body = app_new_release_page_body(&config, offset, &session_id);
            let signed = match signed_metadata_request(
                "/reading/distribution/category/landpage/v/",
                &[],
                Some(&body),
                now,
            ) {
                Ok(r) => r,
                Err(message) => {
                    failures.push(app_error(&message, "APP_NETWORK"));
                    failed = true;
                    break;
                }
            };
            let payload =
                match request_json_with(transport, &signed, deadline_ms, 2 * 1024 * 1024, now) {
                    Ok(v) => v,
                    Err(error) => {
                        let code: String =
                            if error.code == "ETIMEDOUT" || error.code == "ECONNABORTED" {
                                "APP_TIMEOUT".into()
                            } else if error.message.contains("未返回有效数据")
                                || error.message.contains("空响应")
                            {
                                "APP_EMPTY".into()
                            } else if error.code.is_empty() {
                                "APP_NETWORK".into()
                            } else {
                                error.code.clone()
                            };
                        failures.push(app_error(
                            if code == "APP_TIMEOUT" {
                                "App 上新请求超时"
                            } else if code == "APP_EMPTY" {
                                "App 上新返回空响应"
                            } else {
                                "App 上新请求失败"
                            },
                            &code,
                        ));
                        failed = true;
                        break;
                    }
                };
            if payload.is_object()
                && payload.is_object()
                && numeric_of(payload.get("code")).is_finite()
                && numeric_of(payload.get("code")) != 0.0
            {
                failures.push(app_error("App 上新服务暂不可用", "APP_BUSINESS"));
                failed = true;
                break;
            }
            let Some(data) = payload.get("data").filter(|d| d.is_object()) else {
                failures.push(app_error("App 上新数据结构异常", "APP_SCHEMA"));
                failed = true;
                break;
            };
            let Some(video_data) = data.get("video_data").and_then(Value::as_array) else {
                failures.push(app_error("App 上新数据结构异常", "APP_SCHEMA"));
                failed = true;
                break;
            };
            rows.extend(video_data.clone());
            if data.get("has_more") != Some(&Value::Bool(true)) {
                break;
            }
            let next = parse_search_integer(data.get("next_offset"));
            if next.is_none() || next.unwrap() <= offset {
                genre_partial = true;
                break;
            }
            offset = next.unwrap();
            session_id = js_str(data.get("session_id"));
        }
        if rows.is_empty() && now_ms() >= deadline_ms && !failed {
            failures.push(app_error("App 上新请求超时", "APP_TIMEOUT"));
        } else if failed && rows.is_empty() {
            // failure already recorded
        } else {
            all_rows.extend(rows);
            partial = partial || genre_partial;
        }
    }
    let items = collect_new_release_rows(&all_rows);
    if items.is_empty() && !failures.is_empty() {
        return Err(failures.remove(0));
    }
    Ok(json!({"items": items, "cached": false, "partial": partial || !failures.is_empty()}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hg_net::http::{HttpRequest, HttpResponse};

    struct ScriptMock {
        responses: Mutex<Vec<(u16, String)>>,
        requests: Mutex<Vec<HttpRequest>>,
    }
    impl ScriptMock {
        fn new(responses: Vec<(u16, String)>) -> Self {
            Self {
                responses: Mutex::new(responses),
                requests: Mutex::new(Vec::new()),
            }
        }
        fn last_url(&self) -> String {
            self.requests
                .lock()
                .unwrap()
                .last()
                .map(|r| r.url.clone())
                .unwrap_or_default()
        }
    }
    impl HttpTransport for ScriptMock {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
            self.requests.lock().unwrap().push(request.clone());
            let mut list = self.responses.lock().unwrap();
            let (status, body) = if list.len() > 1 {
                list.remove(0)
            } else {
                list[0].clone()
            };
            Ok(HttpResponse {
                status,
                headers: Default::default(),
                body: body.into_bytes(),
                final_url: request.url.clone(),
            })
        }
    }

    #[test]
    fn signed_requests_bind_identity_and_policy_route() {
        let identity = Identity::test_default();
        let req = video_tab_request(
            &identity,
            "123",
            "video_tab",
            "player",
            "",
            1_700_000_000_000,
        )
        .unwrap();
        assert!(req.url.contains("video_id=123"));
        assert!(req.url.contains("_rticket=1700000000000"));
        assert_eq!(req.method, "GET");
        assert!(req.headers.iter().any(|(k, _)| k == "x-argus"));
        assert!(checked_url(
            "https://api5-normal-sinfonlineb.fqnovel.com/x",
            &["fqnovel.com"]
        )
        .is_ok());
        assert!(checked_url("https://example.com/x", &["fqnovel.com"]).is_err());
        assert!(checked_url(
            "https://api5-normal-sinfonlineb.fqnovel.com.evil.com/x",
            &["fqnovel.com"]
        )
        .is_err());
        let detail = video_detail_request(
            &identity,
            "7412345678901234567",
            "api3-normal-hl.fqnovel.com",
            "player",
            1_700_000_000_000,
        )
        .unwrap();
        assert!(detail
            .url
            .starts_with("https://api3-normal-hl.fqnovel.com/novel/player/video_detail/v1/?"));
        assert_eq!(
            detail
                .headers
                .iter()
                .find(|(k, _)| k == "Content-Encoding")
                .unwrap()
                .1,
            "gzip"
        );
        let search = signed_search_request("好剧", 1, None, &identity, 1_700_000_000_000).unwrap();
        assert!(search.url.starts_with(SEARCH_API));
        assert!(search.url.contains("query=%E5%A5%BD%E5%89%A7"));
    }

    #[test]
    fn episode_list_retries_edges_and_preserves_counts() {
        let identity = Identity::test_default();
        crate::sdk_playback::clear_sdk_model_cache();
        let empty = (200, String::new());
        let ok = (200, json!({"code": 0, "data": {"video_data": {
            "series_id": "7412345678901234567", "series_title": "好剧", "series_cover": "", "content_type": "1004",
            "episode_cnt": 2, "digg_cnt": 9,
            "video_list": [
                {"vid": "7412345678901234567", "vid_index": 2, "title": "第二", "content_type": "1004", "disable_play": false, "digged_count": 7},
                {"vid": "999", "vid_index": 1, "title": "第一", "content_type": "1004", "disable_play": true}
            ]
        }}}).to_string());
        let mock = ScriptMock::new(vec![empty, ok]);
        let mut resets = 0;
        let result = fetch_app_episode_list_with(
            &mock,
            "7412345678901234567",
            Some("1004"),
            now_ms() + 9000,
            || Ok(identity.clone()),
            || resets += 1,
            now_ms(),
        )
        .unwrap();
        assert_eq!(result["total"], 2);
        assert_eq!(result["episodes"][0]["vid_index"], 1);
        assert_eq!(result["episodes"][0]["locked"], true);
        assert_eq!(result["episodes"][1]["like_count"], 7);
        assert_eq!(result["like_count"], 9);
        assert_eq!(resets, 1);
        assert_eq!(mock.requests.lock().unwrap().len(), 2);
        assert!(mock.requests.lock().unwrap()[1]
            .url
            .contains("api5-normal-sinfonlinea.fqnovel.com"));
    }

    #[test]
    fn play_fresh_uses_fallback_when_inline_lacks_target_quality() {
        let identity = Identity::test_default();
        let inline_model = json!({
            "video_id": "42", "video_duration": 9.0,
            "video_list": {"v1": {"main_url": "https://v3.qznovelvod.com/v.mp4", "codec_type": "h264", "vwidth": 720, "vheight": 1280, "bitrate": 100, "encrypt": false}},
            "fallback_api": "https://api5-normal-sinfonlineb.fqnovel.com/fallback?x=1"
        });
        let response =
            json!({"code": 0, "data": {"1004": {"42": {"video_model": inline_model.to_string()}}}});
        let fallback_info = json!({"Code": 0, "video_info": {"data": {
            "video_id": "42", "video_duration": 9.0,
            "video_list": {"v2": {"main_url": "https://v3.qznovelvod.com/v2.mp4", "codec_type": "h264", "vwidth": 1080, "vheight": 1920, "bitrate": 200, "encrypt": false}}
        }}});
        let mock = ScriptMock::new(vec![
            (200, response.to_string()),
            (200, fallback_info.to_string()),
        ]);
        let options = AppPlayOptions {
            parse: AppParseOptions::default(),
            content_type: "1004".into(),
            v8_fallback: true,
        };
        let result =
            fetch_app_play_url_fresh_with(&mock, "42", &identity, &options, now_ms()).unwrap();
        assert_eq!(result["url"], "https://v3.qznovelvod.com/v2.mp4");
        assert_eq!(result["width"], 1080);
        let urls: Vec<String> = mock
            .requests
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.url.clone())
            .collect();
        assert!(
            urls.iter().any(|u| u.contains("codec_type=1")),
            "{:?}",
            urls
        );
    }

    #[test]
    fn app_search_and_catalog_parse_fixtures() {
        let payload = json!({"code": 0, "search_tabs": [{"tab_type": 11, "has_more": true, "search_id": "s1", "passback": "p1", "next_offset": 20,
        "data": [{"search_high_light": {"title": {"text": "<b>好剧</b>"}}, "video_data": [{
            "series_id": "7412345678901234567", "content_type": 1004, "title": "ignored", "cover": "https://p3-novel.byteimg.com/a.heic",
            "episode_cnt": 80, "rating": "8.5", "heat_text": "12万"
        }]}]}]});
        let parsed = parse_app_search_payload(&payload, 1).unwrap();
        assert_eq!(parsed["results"][0]["series_title"], "好剧");
        assert_eq!(parsed["results"][0]["rating"], 8.5);
        assert_eq!(parsed["cursor"]["next_offset"], 20);
        assert_eq!(parsed["hasMore"], true);

        let identity = Identity::test_default();
        let catalog_payload = json!({"code": 0, "data": {
            "video_data": [{"series_id": "7412345678901234567", "title": "好剧", "content_type": 1, "episode_cnt": 2}],
            "has_more": true, "next_offset": 15, "session_id": "sess",
            "selector_rows": [{"type": "category_dim_theme", "items": [{"selector_item_id": "cate_12", "show_name": "都市"}]}]
        }});
        let state_genres: Vec<Value> = Vec::new();
        let (resp, next, genres) = parse_app_catalog_page(
            &catalog_payload,
            "real-drama",
            "",
            1,
            &(0, String::new()),
            &state_genres,
            "u",
        )
        .unwrap();
        assert_eq!(resp["results"][0]["series_id"], "7412345678901234567");
        assert_eq!(genres[0]["slug"], "cate_12");
        assert_eq!(next.unwrap(), (15, "sess".into()));
        assert!(parse_app_catalog_page(
            &json!({"code": 1}),
            "real-drama",
            "",
            1,
            &(0, String::new()),
            &state_genres,
            "u"
        )
        .is_err());
        let _ = identity;
    }

    #[test]
    fn new_release_matching_and_collection_merge() {
        let rows = vec![
            json!({"series_id": "7412345678901234567", "title": "好剧", "tag_info": {"text": "今日上新"}, "sub_title_list": [{"content": "12.3万热度"}], "cover": ""}),
            json!({"series_id": "7412345678901234567", "title": "好剧", "sub_title_list": [{"content": "都市"}]}),
        ];
        let items = collect_new_release_rows(&rows);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["released_today"], true);
        assert_eq!(items[0]["heat"], "12.3万热度");
        assert_eq!(items[0]["tags"], json!(["12.3万热度", "都市"]));
        let matched = match_new_releases(&items, "好剧");
        assert_eq!(matched.len(), 1);
        assert_eq!(match_new_releases(&items, "好").len(), 0);
    }
}

// ===================== account request signing (suggest/share/account reads) =====================

const ACCOUNT_API_ALLOWLIST: [&str; 29] = [
    "/reading/user/info/v1/",
    "/reading/bookapi/read_history/list/v1/",
    "/reading/bookapi/read_history/update/v1/",
    "/reading/bookapi/read_progress/list/v1/",
    "/reading/bookapi/read_progress/upload/v1/",
    "/reading/bookapi/multi-detail/v1/",
    "/reading/bookapi/bookshelf/video/info/v1/",
    "/reading/bookapi/bookshelf/video/info/v",
    "/reading/bookapi/bookshelf/video/list/v1/",
    "/reading/bookapi/bookshelf/video/update/v1/",
    "/reading/distribution/bookshelf_folder/list/v1/",
    "/reading/distribution/bookshelf_folder/detail/v1/",
    "/reading/distribution/bookshelf_folder/update/v1/",
    "/reading/distribution/bookshelf_folder/item/update/v1/",
    "/reading/ugc/action/mget/v",
    "/reading/user/subscribe/list/v1/",
    "/reading/user/subscribe/delete/v",
    "/reading/bookapi/search/uncover_subscribe/v",
    "/reading/bookapi/search/suggest/v",
    "/reading/user/share/short_url/",
    "/reading/user/profile/get/v",
    "/reading/msgapi/getnewmsggroupcount/v",
    "/reading/msgapi/get_ugc_message/v",
    "/novel/articleapi/do_action/v1/",
    "/novel/commentapi/comment/add/v1/",
    "/novel/commentapi/reply/add/v1/",
    "/novel/commentapi/comment/do_action/v1/",
    "/novel/commentapi/comment/del/v1/",
    "/novel/commentapi/user/profile/v1/",
];

fn le32(value: u32) -> [u8; 4] {
    value.to_le_bytes()
}

fn md5_bytes(data: &[u8]) -> [u8; 16] {
    let digest = md5::compute(data);
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest.0);
    out
}

fn md5_hex_upper(data: &[u8]) -> String {
    md5_bytes(data).iter().map(|b| format!("{b:02X}")).collect()
}

pub fn signed_account_request(
    api_path: &str,
    values: &[(String, String)],
    identity: &Identity,
    payload: Option<&Value>,
    host: &str,
    now: i64,
) -> Result<AppRequest, String> {
    if !ACCOUNT_API_ALLOWLIST.contains(&api_path) {
        return Err("不支持的账号接口".into());
    }
    for value in [&identity.device_id, &identity.iid] {
        if value.is_empty()
            || value.len() > 30
            || !value.bytes().all(|b| b.is_ascii_digit())
            || !value.bytes().any(|b| b != b'0')
        {
            return Err("账号设备身份无效".into());
        }
    }
    let cdid_ok = identity.cdid.len() == 36
        && identity
            .cdid
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == '-');
    if !cdid_ok {
        return Err("账号设备身份无效".into());
    }
    let write = payload.is_some();
    let version_code = if write { "73932" } else { "72232" };
    let version_name = if write { "7.3.9.32" } else { "7.2.2.32" };
    let raw_body = payload.map(|v| v.to_string().into_bytes());
    let khronos = (now / 1000) as u32;
    let mut device = vec![
        ("ac", "wifi"),
        ("channel", "update_64"),
        ("aid", "8662"),
        ("app_name", "novelread"),
        ("version_code", version_code),
        ("version_name", version_name),
        ("device_platform", "android"),
        ("os", "android"),
        ("ssmix", "a"),
        ("device_type", "25053RT47C"),
        ("device_brand", "Redmi"),
        ("language", "zh"),
        ("os_api", "36"),
        ("os_version", "16"),
        ("manifest_version_code", version_code),
        ("resolution", "1280*2772"),
        ("dpi", "520"),
        ("update_version_code", version_code),
        ("host_abi", "arm64-v8a"),
        ("dragon_device_type", "phone"),
        ("pv_player", version_code),
        ("compliance_status", "0"),
        ("need_personal_recommend", "1"),
        ("player_so_load", "1"),
        ("is_android_pad_screen", "0"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect::<Vec<_>>();
    device.retain(|(k, _)| k != "iid" && k != "cdid" && k != "device_id");
    device.extend([
        ("iid".to_string(), identity.iid.clone()),
        ("device_id".to_string(), identity.device_id.clone()),
        ("cdid".to_string(), identity.cdid.clone()),
    ]);
    let mut base = values.to_vec();
    base.extend(device.iter().cloned());
    let mut query = String::new();
    let mut url = String::new();
    let mut request_ticket = now;
    let mut found = false;
    for n in 0..128 {
        request_ticket = now + n;
        let mut pairs = base.clone();
        pairs.push(("ts".into(), khronos.to_string()));
        pairs.push(("_rticket".into(), request_ticket.to_string()));
        query = python_url_encode(&pairs);
        url = format!("https://{host}{api_path}?{query}");
        if branch_of(&url, raw_body.as_deref(), khronos) == 0 {
            found = true;
            break;
        }
    }
    if !found {
        return Err("无法生成账号请求签名".into());
    }
    let random: u16 = rand::random::<u32>() as u16;
    let mut headers = vec![
        (
            "User-Agent".to_string(),
            SEARCH_UA.replace("72232", version_code),
        ),
        (
            "Accept".to_string(),
            "application/json; charset=utf-8,application/x-protobuf".into(),
        ),
        ("x-ss-req-ticket".to_string(), request_ticket.to_string()),
        ("x-tt-request-tag".to_string(), "t=0;n=0".into()),
        ("sdk-version".to_string(), "2".into()),
        ("passport-sdk-version".to_string(), "50561".into()),
        ("x-xs-from-web".to_string(), "0".into()),
        ("x-khronos".to_string(), khronos.to_string()),
        ("x-ladon".to_string(), base64_be(khronos)),
        ("x-argus".to_string(), base64_le(khronos)),
        (
            "x-gorgon".to_string(),
            legacy_x_gorgon(&query, raw_body.as_deref(), khronos, random),
        ),
        (
            "x-helios".to_string(),
            legacy_helios(khronos, rand::random::<u32>()),
        ),
        (
            "x-medusa".to_string(),
            build_medusa_profile(
                &url,
                raw_body.as_deref(),
                khronos,
                &device,
                Some(device_profile_for_identity(identity)),
            ),
        ),
        ("x-tt-dt".to_string(), String::new()),
    ];
    if let Some(body) = &raw_body {
        headers.push((
            "Content-Type".into(),
            "application/json; charset=utf-8".into(),
        ));
        headers.push(("x-ss-stub".into(), md5_hex_upper(body)));
    }
    Ok(AppRequest {
        url,
        method: if write { "POST".into() } else { "GET".into() },
        headers,
        body: raw_body,
    })
}

#[cfg(test)]
mod legacy_signing_tests {
    use super::*;

    fn hex_of(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn device_pairs(version_name: &str) -> Vec<(String, String)> {
        vec![
            ("device_id".to_string(), "7400000000000000001".to_string()),
            ("version_name".to_string(), version_name.to_string()),
        ]
    }

    fn golden_entropy(
        message_random: u32,
        env_launch: i64,
        env_pid: i64,
        key_random: u32,
        packed_random: u32,
        now_secs: i64,
    ) -> MedusaLegacyEntropy {
        MedusaLegacyEntropy {
            message_random,
            env_launch,
            env_pid,
            key_random,
            packed_random,
            now_secs,
            process_nonce: "ERgfJi00O0JJUFdeZWxzeoGI".into(),
            process_started: 1_700_000_000_000,
        }
    }

    fn decode_medusa(sig: &str) -> Vec<u8> {
        use base64::Engine;
        assert!(sig.len() > 40, "x-medusa too short: {}", sig.len());
        let raw = base64::engine::general_purpose::STANDARD
            .decode(sig)
            .expect("x-medusa base64");
        assert!(raw.len() > 100);
        raw
    }

    fn assert_medusa_wire(sig: &str, khronos: u32) -> Vec<u8> {
        let raw = decode_medusa(sig);
        let version = legacy_hex_decode(LEGACY_MEDUSA_VERSION_HEX);
        let ts = le32(khronos);
        for i in 0..20 {
            assert_eq!(raw[i], version[i] ^ ts[i & 3], "medusa prefix byte {i}");
        }
        assert_eq!(raw[22], 0);
        assert_eq!(raw[23], 1);
        raw
    }

    #[test]
    fn real_build_medusa_matches_app_source_golden_vectors() {
        let get = build_medusa_with(
            "https://api5-normal-lq.fqnovel.com/reading/user/info/v1/?ac=wifi&a=1&ts=1700000000",
            None,
            1_700_000_000,
            &device_pairs("7.3.9.32"),
            &golden_entropy(530242871, 115, 10126, 3865470566, 1431655622, 1_700_000_000),
        );
        assert_eq!(
            get,
            "A/FTZfcZDJ/XJo9e1tubFVc+Mn1mZgABmzXGVFVdAd+FGPyG9uGqRZhsmzXuDEJGkZj/4hkCLKHkBnwNp44t3uCeHPDYcHT2+j+2TeJ+PFhRhMpvN8IcLLzVKUmoHH/AYjNQPTsbqMrschMFzPGLQUoAdoyPiG0UsJZoB+it55Ve83WWfZGGmZmCC0+nYRMlD84i2goLNyPSm1Ey/00cedId43XH5VOZtMm/GXDgVG6TyLKa3jirQGkdyhNkOHhZ3nvGgA8Rg+kfrUDKszpx2n/pMmFHyzmfuuzGrGBDrxLMOlQjL/0FdhERxYW/ZPt8RgSkaPjONvVkDTwXM3qOR17IOpYLJvHZQ70zXvEP6bk7Xqr1LOuoVzG2Wg5dxN/vJ2jY3A71wusarJC3rxtRQ+sPKqYpUKN7xStbp+FnbtAs2dM0Bhgh5ACQ7ZdvVs8QrKPx0nojwD/Y0os5nEmdqYdSdk4C0uPLyv3kC8NdBVRcy9/1xky2EirgVd6BfxT0n4nl6GDq/+svMESUx8IsBZsuiYWVYXK2uidMdw0wDPYYtaXZJmsl46R2STqkF37zNUVpvDwdUrztKqu7weK3FKi0yBXumxV7KUH89k2QpPPqKmmm4oVBXExzuvnD3vDXTxaU3lwlp5OAa30/olpDSb4TESPZah9jc5tyuGxiwK3s3eHGFl/7YV/s5f3LgD5sMALGHDH2wzN8hC8EzST6JoBmMypNTe1vJCKN6dExMhJhIIHoKzyM49KfTXOaHflIpQHlndgwwmGYLY+ga6BdBQ5Znsw/7mMa0LGDUeQMg747ahBTvKwCcm/ddrbG8lH9ep+cnS5NZYu/KAQwtnTZwB8RBfaZrAYAEVxF1lKt+wp/eL6ywoIIOW0N1qVoPUYn3qVN7rxR5bh2lS+IskBv6249TCnuYnRwp57i9fYEWuxTaPpsuglEnd6M2SIhkP/FTWvWoYOmdR+oPsbodLJnEOkEv9An2Bu2nw4mppQPMaf0fP/8z3z//Y9m5g=="
        );
        let raw = assert_medusa_wire(&get, 1_700_000_000);
        assert_eq!(
            &raw[20..24],
            &[
                3865470566u32 as u8,
                ((3865470566u32 >> 8) & 255) as u8,
                0,
                1
            ]
        );

        let post = build_medusa_with(
            "https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/bookshelf/video/update/v1/?ac=wifi&a=1&ts=1700000000",
            Some(br#"{"books":[]}"#),
            1_700_000_000,
            &device_pairs("7.3.9.32"),
            &golden_entropy(
                1717986918,
                104,
                11601,
                2576980377,
                214748364,
                1_700_000_000,
            ),
        );
        assert_eq!(
            post,
            "A/FTZfcZDJ/XJo9e1tubFVc+Mn2ZmQAB7jWMyNwEA8OFGJ2FczgdeKZTo0SESx0iLaCt77FotYxyyrBbcvhDqV9SKqyVD3Zfwdu3wKIlpsVNKVTTn0V8Gyt5HcZmMSyU4xlDbBfrP+7UYoAdjAYwzUUeNC2BD8v6g8eO/oIIhrCwQvRM6Y/ryOCABIzFwtbNipOMU9ubgS4xlWDOEN8wtmxhrOleACw37POMd1CoP0k9PRH8a8/JEi+WnqaCLjySMKgNxpdCy71OyJo4XMU5Ui83Rt34aMFIRE+HSAc1udW+2Nfzh0HjRHtLcuSkbZ5EVb0JpI0NKliSqTkBlfxCzLuBV3p8BySJOP32onkxRRuPklJn9npJAdtUOAGm5n2/V9wSWErKjev/Yadl60M9wUcxCd6c6y3z4yWzUFx1pUGDE/b2D9+d71CKvxqcWE6pUgq8kubSeVrcHLP5V30fwF6m6E0XK3VBkFYBNeZP8jgKbFoWq0CxddYXuCMRIQDnDwKzEhwO8oCTmpdpp54YHzds3cvi5pNrFDFopzy4X4cGAHiJqds4rg8SBwY53/MSm5J/cJk4kEwEJMoQWiI6x7FAWgJj9HjCxpwxlnYZqyGGjfHUHLTkAxXxG2ezB68r6i6wySNf3W89RJ+p2UVTf784dSuGsMeUlISFYMThu6xpSzTEqCblA1prPKz7zE3kRclSXkZCwSgy9tS6aYYk1al/kE9hXj5F1SSmCTGvEDSaKdKaqHQ/ZTuA2Geca7atsd8tnHZ/QEeXKO4sIVsuGFd9DL6v5X0kfwPfuqC8RINbMETUR3lPFrVUQjJzlkXqcn7ZOvOPHjPNsWDrVR/vxcEyGD85gtE3RVKHYy6srVA7WEHrhjMDzfGP8KW3nqQ+YG3nMi0tg6YcOzpFBl75rt6r8jk55qcRj85u8PsgzIcq5hU2szrGE5T1smEjcIzl9316BPysupCxil7heY0NxcHTTy12qQP0VVmsEJqvuEY3+//7N/v/+neZmQ=="
        );
        assert_medusa_wire(&post, 1_700_000_000);

        let meta = build_medusa_with(
            "https://api5-normal-sinfonlineb.fqnovel.com/reading/distribution/category/landpage/v/?a=1&ts=1700000000",
            Some(br#"{"a":1}"#),
            1_700_000_001,
            &device_pairs("7.3.9.32"),
            &golden_entropy(
                3006477107,
                102,
                11801,
                1288490188,
                2362232012,
                1_700_000_000,
            ),
        );
        assert_eq!(
            meta,
            "AvFTZfYZDJ/WJo9e19ubFVY+Mn3MzAABKRWMzNyMAceKGLnzolLDYqlRpHX34BnpFFhIjYYRwVbRzNcgvWjYQ/AV+43wsCpcRvYGKi2fdq8nKkkqMlsvgKXf4NCCdFjNpq/fAvEmqX3X7KmRPFqyN4H6RLhqy26gD7IyP08m/lP2e2qYPlXTCb2xfyqMsXCJwBfjZFLk1fHrsAqwYNTv6+XfPW0vWIv3Pr9b500YByfzxonzdRkVFaROWBX6Vv/uZ/y4D9PQX8HVoMaSknkIYQAVWskX1VdskFjhvaug1fbcE0Od+eOCjivICcFtQom55NuMtzP6JCEhMs/ay0JIiFImWCSSc0xv9EV/atpo6xU/erpOSL9j71BGxzU8DEjFIB1fnoyNJ+NI8Kv3Kpm8OkbceLrnWImfpR9/z8WcUYkMjXkeksHWQaHjoH3pbLhMeEyp4t0CzBVijpBgMY3QiIL8azW4LHpk12vGd1QJtN6oB4I6GdklsCk/HYAsWsxq2Pd+R8OsgrsxdIqMNG0clvw1R6uWOw+Y5Xe3vetbHcgj3CDtjQBIYQJtrPUmXHYFfeIVvPgjo0eq4rvU6ORwWZS1y9+Y3LhKLF9cV+RgVKmfvwG//TiJKk6cVDwGwZpO1qxldMwV8rKtm/7Eujm9b2CYSJea5p8pyN9SBBRrTSoqx/hhjSSyEhQGwGn9pxrcsiwOi6P1yc6Ig8zHFRGu/w3wrw1b2mdpZ6UfqdpZ2urBh6WtcpNcoH9VxbBUxE36/aztTXEnBb/agqsLsO0SMZFKnMLXWbZQxi7SEQcDjmyRP9UXT2uBjPqW9Nxh8QIeHReySRo28smh7t5LQZS1/4My8UdWf9dYTacPnLy+qWVL+u9PJNRMOGJUEe8JklTe8JWd28G7ybgjqk1ZdGeUviDKPWDxI9v7mST1mPa5CzmdcyFGTaB+ehgmevYYN4dcoBxzBih4lrpL4Slg43AWzG3FjOuISnDSYqAQb0a87jfPef/5n3n/+N/MTA=="
        );
        assert_medusa_wire(&meta, 1_700_000_001);

        let live = build_medusa(
            "https://api5-normal-lq.fqnovel.com/reading/user/info/v1/?foo=bar",
            None,
            1_700_000_000,
            &device_pairs("7.2.2.32"),
        );
        assert_medusa_wire(&live, 1_700_000_000);
    }

    #[test]
    fn legacy_primitives_match_app_source_golden_vectors() {
        let q_sm3 =
            legacy_hex_decode("bb3069b5a9ebb6bf054c4ad8375df954e0f101d9e061eafe3b6adcb3f9b64695");
        let body_md5 = legacy_hex_decode("9d46d6eebc33fb055a8c061a104535d5");
        for (ts, branch, expected) in [
            (
                1_700_000_000u32,
                1u32,
                "bb3069b5a9ebb6bf054c4ad8375df9549d46d6eebc33fb055a8c061a104535d51fece3a2",
            ),
            (1_700_000_001, 2, "4ce233136cd90145e0be8f12ae1607533c151201"),
            (1_700_000_003, 0, "be936031ebda11bde16d50aa63e50e220ce7b030"),
        ] {
            let ts_bytes = le32(ts);
            let iv = crate::app_playback_v5::get_iv(
                crate::app_playback_v5::get_iv(
                    crate::app_playback_v5::get_iv(0x20230928, &q_sm3),
                    &body_md5,
                ),
                &ts_bytes,
            );
            let low = iv & 15;
            assert_eq!(low.wrapping_sub((low.wrapping_mul(171) >> 9) * 3), branch);
            assert_eq!(
                hex_of(&legacy_hash_f13(&q_sm3, &body_md5, &ts_bytes, ts)),
                expected
            );
        }

        let sign_key = legacy_hex_decode(LEGACY_MEDUSA_SIGN_KEY_HEX);
        let (hash, seed) = legacy_key_hash(&sign_key, 3865470566);
        assert_eq!(
            hex_of(&hash),
            "4ece7b0b99d1eec06d0d1af2f317326a48552147d44d63acf882d511ab63f37e"
        );
        assert_eq!(hex_of(&seed), "7ccffcff");
        assert_eq!(
            hex_of(&legacy_xmxor(b"0123456789abcdefghij", &sign_key)),
            "ce5167341d9236b5819f418726c84fbf1a087c56"
        );
        assert_eq!(
            hex_of(&legacy_device_proto(
                "7400000000000000001",
                "ERgfJi00O0JJUFdeZWxzeoGI",
                1_700_000_000_000
            )),
            "080210041a04383636322213373430303030303030303030303030303030312a18455267664a6930304f304a4a554664655a57787a656f47493208216e6f7065726d2138efc06c40efc06c480650efc06c5a08216e6f7473657421620f417369612f5368616e676861692c386a057a685f434e70088501000000008d01000000009501000000009d0100000000a50100000000ad0100000000b201023136b80152c00148c80180a0abfef962d00180a0abfef962d80180a0abfef962e00180a0abfef962e80101f2010a32353035335254343743fa01055265646d6982020a323530353352543437438a020a323530353352543437439202065869616f6d699a02055265646d69a202055265646d69b0023e"
        );

        assert_eq!(
            legacy_x_gorgon("ac=wifi&aid=8662&ts=1700000000", None, 1_700_000_000, 16384),
            "840400404001a493926e6d3ff2d66235404121f548c923b64818"
        );
        assert_eq!(
            legacy_x_gorgon(
                "ac=wifi&aid=8662&ts=1700000000",
                Some(br#"{"books":[]}"#),
                1_700_000_000,
                12345
            ),
            "840439304001d977d8b2b09d931b4b50121f10356c337451aa2a"
        );
        assert_eq!(
            legacy_x_gorgon("a=1&b=2", Some(b"a=1&b=2"), 1_700_000_002, 65535),
            "8404ffff4001104c366a672780685e23b16f83ef49c4e737f4d6"
        );
        assert_eq!(
            legacy_helios(1_700_000_000, 2_147_483_648),
            "AAAAgJlkGsrvaNRclaUPDyZ5A4o2zSz0yGS0xHZEbK0/CMNc"
        );
        assert_eq!(
            legacy_helios(1_700_000_001, 530242871),
            "N92aH0jaGXZlChUQjG6fJ+ezwhbOONNI+fx4xlQmRbAEqHre"
        );

        let data: Vec<u8> = (0..250).map(|i| ((i * 13 + 7) & 255) as u8).collect();
        let aes_key = legacy_hex_decode(LEGACY_MEDUSA_AES_KEY_HEX);
        let aes_iv = legacy_hex_decode(LEGACY_MEDUSA_AES_IV_HEX);
        assert_eq!(
            hex_of(&LegacyAesV3::new(&aes_key, 1_700_000_002).encrypt(&data, &aes_iv)),
            "432754213e334854624f7c8996a3b0bdcad7e4f5fe0b1a24b21f4c5d667b828d9aa7f4c1ced3eaf5820f5c2d2643525d6a7784918eabbac552dfecf91613222c3a6754656e738895228ffccdc6e3f0fc8a3724312e4b5a65725f8c99b6bbc0cc5ac7b4050e132a34c24f5c69768b929daa9784d5ceebfa05921f2c39565b626dfaa794a1bebbc8d4e2cffc0d0623323cca7764717e8b9aa432bf8cdde6fb000d1a2774414e5b6875028f9cadb6cbd0ddead704110e2b3a45525f6c7d969ba2ad3ae7d4e5fefb0a14a22f3c4d566b707c8ab7a4b5bec3dae472df4c1d363b424dda4774858e93aab4c2efdce9e603121caa1704555e6b7884129fac"
        );
        assert_eq!(
            hex_of(&LegacyAesV3::new(&aes_key, 1_700_000_003).encrypt(&data, &aes_iv)),
            "242754253e3b4a54624f3c8d86abb2bdcaf7e4f1fe031824323f4c59667b808c1a87b4c5ced3eaf4022f5c29264b525d6a7784958ea3b8c5d2dfecfd1613222d3a4714656e7b8894228ffcc9d6ebf2fd0a1724352e4b5865725fcc9da6bbc2cd5ae7b4011e1b2835426f5c697683909c2a97c4d1ceebfa04123f6c39465b606dfaa7d4a5aebbc8d5e2efbc0d0623323dca7764717e8b9aa4b2bfccddf6fb020c9a0734455e5b687502af9cada6cbd2dceaf744110e233845527f2c7d8693a2adbac7d4e1fef30a14a20f7c4d566b727c0a97a4b1aecbdae4f2df4c1d263b424dda6774858e9ba8b5c2cf9cedf60b121daa3744514e637a85129fac"
        );
    }

    #[test]
    fn signed_requests_match_app_source_urls_and_real_headers() {
        let identity = Identity::test_default();
        let search = signed_search_request("好剧", 1, None, &identity, 1_700_000_000_000).unwrap();
        assert_eq!(
            search.url,
            "https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v?ac=wifi&channel=update_64&aid=8662&app_name=novelread&version_code=72232&version_name=7.2.2.32&device_platform=android&os=android&ssmix=a&device_type=25053RT47C&device_brand=Redmi&language=zh&os_api=36&os_version=16&manifest_version_code=72232&resolution=1280*2772&dpi=520&update_version_code=72232&host_abi=arm64-v8a&dragon_device_type=phone&pv_player=72232&compliance_status=0&need_personal_recommend=1&player_so_load=1&is_android_pad_screen=0&iid=7400000000000000002&device_id=7400000000000000001&cdid=11111111-2222-4333-8444-555555555555&query=%E5%A5%BD%E5%89%A7&count=20&tab_type=11&bookshelf_search_plan=4&use_correct=true&user_is_login=0&offset=0&ts=1700000000&_rticket=1700000000004"
        );
        let header = |req: &AppRequest, name: &str| {
            req.headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(header(&search, "x-khronos").as_deref(), Some("1700000000"));
        assert_eq!(header(&search, "x-ladon").as_deref(), Some("ZVPxAA=="));
        assert_eq!(header(&search, "x-argus").as_deref(), Some("APFTZQ=="));
        let gorgon = header(&search, "x-gorgon").unwrap();
        assert_eq!(gorgon.len(), 52);
        assert!(gorgon.starts_with("8404"));
        assert_medusa_wire(&header(&search, "x-medusa").unwrap(), 1_700_000_000);
        assert!(!header(&search, "x-helios").unwrap().is_empty());

        let account_get = signed_account_request(
            "/reading/user/info/v1/",
            &[("foo".into(), "bar".into())],
            &identity,
            None,
            "api5-normal-lq.fqnovel.com",
            1_700_000_000_000,
        )
        .unwrap();
        assert_eq!(
            account_get.url,
            "https://api5-normal-lq.fqnovel.com/reading/user/info/v1/?foo=bar&ac=wifi&channel=update_64&aid=8662&app_name=novelread&version_code=72232&version_name=7.2.2.32&device_platform=android&os=android&ssmix=a&device_type=25053RT47C&device_brand=Redmi&language=zh&os_api=36&os_version=16&manifest_version_code=72232&resolution=1280*2772&dpi=520&update_version_code=72232&host_abi=arm64-v8a&dragon_device_type=phone&pv_player=72232&compliance_status=0&need_personal_recommend=1&player_so_load=1&is_android_pad_screen=0&iid=7400000000000000002&device_id=7400000000000000001&cdid=11111111-2222-4333-8444-555555555555&ts=1700000000&_rticket=1700000000001"
        );
        assert_eq!(account_get.method, "GET");
        assert!(account_get.body.is_none());
        assert!(header(&account_get, "x-ss-stub").is_none());
        assert_medusa_wire(&header(&account_get, "x-medusa").unwrap(), 1_700_000_000);
        assert_eq!(header(&account_get, "x-gorgon").unwrap().len(), 52);
        assert_eq!(
            header(&account_get, "User-Agent").as_deref(),
            Some("com.phoenix.read/72232 (Linux; U; Android 16; zh_CN; 25053RT47C; Build/BP2A.250605.031.A3)")
        );

        let payload = json!({"books": []});
        let account_post = signed_account_request(
            "/reading/bookapi/bookshelf/video/update/v1/",
            &[("target_user_id".into(), "42".into())],
            &identity,
            Some(&payload),
            "api5-normal-sinfonlinea.fqnovel.com",
            1_700_000_000_000,
        )
        .unwrap();
        assert_eq!(
            account_post.url,
            "https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/bookshelf/video/update/v1/?target_user_id=42&ac=wifi&channel=update_64&aid=8662&app_name=novelread&version_code=73932&version_name=7.3.9.32&device_platform=android&os=android&ssmix=a&device_type=25053RT47C&device_brand=Redmi&language=zh&os_api=36&os_version=16&manifest_version_code=73932&resolution=1280*2772&dpi=520&update_version_code=73932&host_abi=arm64-v8a&dragon_device_type=phone&pv_player=73932&compliance_status=0&need_personal_recommend=1&player_so_load=1&is_android_pad_screen=0&iid=7400000000000000002&device_id=7400000000000000001&cdid=11111111-2222-4333-8444-555555555555&ts=1700000000&_rticket=1700000000000"
        );
        assert_eq!(
            account_post.body.as_deref(),
            Some(br#"{"books":[]}"#.as_slice())
        );
        assert_eq!(account_post.method, "POST");
        assert_eq!(
            header(&account_post, "x-ss-stub").as_deref(),
            Some("9D46D6EEBC33FB055A8C061A104535D5")
        );
        assert_medusa_wire(&header(&account_post, "x-medusa").unwrap(), 1_700_000_000);
        assert_eq!(
            header(&account_post, "User-Agent").as_deref(),
            Some("com.phoenix.read/73932 (Linux; U; Android 16; zh_CN; 25053RT47C; Build/BP2A.250605.031.A3)")
        );

        let metadata = signed_metadata_request(
            "/reading/distribution/category/landpage/v/",
            &[],
            Some(&json!({"a": 1})),
            1_700_000_000_000,
        )
        .unwrap();
        assert!(metadata.url.starts_with("https://api5-normal-sinfonlineb.fqnovel.com/reading/distribution/category/landpage/v/?ac=wifi&channel=update_64&aid=8662&app_name=novelread&version_code=73532&version_name=7.3.5.32&"));
        assert!(!metadata.url.contains("cdid="));
        assert_eq!(metadata.body.as_deref(), Some(br#"{"a":1}"#.as_slice()));
        assert_eq!(
            header(&metadata, "x-ss-stub").as_deref(),
            Some("BB6CB5C68DF4652941CAF652A366F2D8")
        );
        assert_eq!(
            header(&metadata, "x-khronos").as_deref(),
            Some("1700000000")
        );
        assert_eq!(header(&metadata, "x-gorgon").unwrap().len(), 52);
        assert_medusa_wire(&header(&metadata, "x-medusa").unwrap(), 1_700_000_000);
        assert_eq!(
            branch_of(&metadata.url, metadata.body.as_deref(), 1_700_000_000),
            0
        );
    }

    #[test]
    fn branch_of_matches_app_source_golden_values() {
        let base = "https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v?query=abc&aid=8662&ts=";
        for (ts, body, expected) in [
            (1_700_000_000u32, None, 0u32),
            (1_700_000_002, None, 2u32),
            (1_700_000_005, None, 1u32),
            (1_700_000_000, Some(&b"{\"books\":[]}"[..]), 0u32),
            (1_700_000_004, Some(&b"{\"books\":[]}"[..]), 2u32),
            (1_700_000_007, Some(&b"{\"books\":[]}"[..]), 1u32),
        ] {
            let url = format!("{base}{ts}");
            assert_eq!(branch_of(&url, body, ts), expected, "ts={ts}");
        }
        assert_eq!(
            branch_of(
                "https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v?query=abc&aid=8662",
                None,
                1_700_000_000
            ),
            1
        );
        assert_eq!(
            branch_of(
                "https://api5-normal-sinfonlineb.fqnovel.com/passport/mobile/sms_login/?a=1",
                Some(b"a=1&b=2"),
                1_700_000_002
            ),
            0
        );
    }

    #[test]
    fn builtin_device_profiles_match_all_26_js_profiles() {
        assert_eq!(DEVICE_PROFILES.len(), 26);
        let mut ids = std::collections::HashSet::new();
        let mut models = std::collections::HashSet::new();
        for profile in &DEVICE_PROFILES {
            assert!(!profile.id.is_empty());
            assert!(!profile.device_model.is_empty());
            assert!(!profile.device_brand.is_empty());
            assert!(!profile.device_manufacturer.is_empty());
            assert!(!profile.os_version.is_empty());
            assert!(profile.os_api >= 30);
            assert!(profile.density_dpi >= 320);
            assert!(!profile.resolution.is_empty());
            assert!(!profile.rom.is_empty());
            assert!(!profile.rom_version.is_empty());
            assert!(!profile.build_id.is_empty());
            assert!(ids.insert(profile.id));
            assert!(models.insert(profile.device_model));
        }
        assert_eq!(DEVICE_PROFILES[0].id, "redmi-25053rt47c");
        assert_eq!(DEVICE_PROFILES[0].device_model, "25053RT47C");
        assert_eq!(DEVICE_PROFILES[0].device_brand, "Redmi");
        assert_eq!(DEVICE_PROFILES[0].os_version, "16");
        assert_eq!(DEVICE_PROFILES[0].os_api, 36);
        let last = &DEVICE_PROFILES[25];
        assert_eq!(last.id, "motorola-xt2401-2");
        assert_eq!(last.device_model, "XT2401-2");
        // Manufacturer differs from brand for Redmi (Xiaomi), iQOO (vivo), nubia (ZTE).
        assert!(DEVICE_PROFILES
            .iter()
            .any(|p| p.device_manufacturer != p.device_brand));
        let profile = device_profile_by_id("samsung-sm-s9280").unwrap();
        assert_eq!(profile.device_model, "SM-S9280");
        assert_eq!(profile.os_api, 34);
        let identity = Identity::from_device_profile(profile);
        assert_eq!(identity.profile_id, "samsung-sm-s9280");
        assert_eq!(
            device_profile_for_identity(&identity).id,
            "samsung-sm-s9280"
        );
        let first = current_device_profile();
        let rotated = rotate_device_profile();
        assert_ne!(rotated.id, first.id);
        let mut seen = std::collections::HashSet::new();
        let mut index = 0usize;
        while index < DEVICE_PROFILES.len() {
            seen.insert(Identity::random_ids(index).device_model);
            index += 1;
        }
        assert_eq!(seen.len(), DEVICE_PROFILES.len());
    }

    #[test]
    fn non_default_profile_drives_device_proto_medusa_and_race_requests() {
        let profile = device_profile_by_id("xiaomi-24117rk2cc").unwrap();
        let proto = device_proto("7400000000000000001", Some(profile));
        let contains = |needle: &[u8]| proto.windows(needle.len()).any(|w| w == needle);
        assert!(contains(b"24117RK2CC"));
        assert!(contains(b"Xiaomi"));
        assert!(contains(b"15"));
        // Field 24 (os_api=35) -> tag varint 0xc0 0x01, zigzag 35 = 70.
        assert!(contains(&[0xc0, 0x01, 70]));
        let default_proto = device_proto("7400000000000000001", None);
        let default_contains =
            |needle: &[u8]| default_proto.windows(needle.len()).any(|w| w == needle);
        assert!(default_contains(b"25053RT47C"));
        assert!(default_contains(b"Redmi"));
        assert!(default_contains(b"Xiaomi"));
        assert!(default_contains(&[0xc0, 0x01, 72]));

        let entropy = golden_entropy(530242871, 115, 10126, 3865470566, 1431655622, 1_700_000_000);
        let pairs = device_pairs("7.3.9.32");
        let url =
            "https://api5-normal-lq.fqnovel.com/reading/user/info/v1/?ac=wifi&a=1&ts=1700000000";
        let default_sig = build_medusa_with(url, None, 1_700_000_000, &pairs, &entropy);
        let profile_sig =
            build_medusa_with_profile(url, None, 1_700_000_000, &pairs, &entropy, Some(profile));
        assert_ne!(default_sig, profile_sig);
        assert_medusa_wire(&profile_sig, 1_700_000_000);

        let mut identity = Identity::test_default();
        identity.profile_id = profile.id.into();
        identity.device_model = profile.device_model.into();
        identity.device_brand = profile.device_brand.into();
        identity.device_manufacturer = profile.device_manufacturer.into();
        identity.os_version = profile.os_version.into();
        identity.os_api = profile.os_api;
        identity.resolution = profile.resolution.into();
        identity.density_dpi = profile.density_dpi;
        identity.build_id = profile.build_id.into();
        let video_tab = build_race_request(
            "video_tab",
            &identity,
            "123",
            "1004",
            "",
            None,
            1_700_000_000_000,
        )
        .unwrap();
        let video_tab_ua = video_tab
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
            .map(|(_, v)| v.clone())
            .unwrap();
        assert!(video_tab_ua.contains("24117RK2CC"));
        assert!(video_tab_ua.contains("Android 15"));
        assert!(video_tab_ua.contains("Build/AQ3A.240829.003"));
        assert!(video_tab_ua.starts_with("com.phoenix.read/74332 "));

        let preload = build_race_request(
            "preload",
            &identity,
            "123",
            "1004",
            "",
            None,
            1_700_000_000_000,
        )
        .unwrap();
        assert!(preload.url.contains("device_type=24117RK2CC"));
        assert!(preload.url.contains("device_brand=Xiaomi"));
        assert!(preload.url.contains("os_version=15"));
        assert!(preload.url.contains("os_api=35"));
        assert!(!preload.url.contains("25053RT47C"));
        assert!(!preload.url.contains("device_brand=Redmi"));
        let preload_ua = preload
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
            .map(|(_, v)| v.clone())
            .unwrap();
        assert!(preload_ua.contains("24117RK2CC"));
        assert!(preload_ua.starts_with("com.phoenix.read/74532 "));

        let legacy =
            playback_request(&identity, Some("{}"), "", "legacy", 1_700_000_000_000).unwrap();
        let legacy_ua = legacy
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
            .map(|(_, v)| v.clone())
            .unwrap();
        assert!(legacy_ua.contains("24117RK2CC"));
        let model_req = playback_model_request(
            &identity,
            "123",
            MODEL_APIS[0],
            "1004",
            "model_0",
            1_700_000_000_000,
        )
        .unwrap();
        assert!(model_req.url.contains("device_id=7400000000000000001"));
        let tab_req = video_tab_request(
            &identity,
            "123",
            "video_tab",
            "player",
            "",
            1_700_000_000_000,
        )
        .unwrap();
        let tab_ua = tab_req
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
            .map(|(_, v)| v.clone())
            .unwrap();
        assert!(tab_ua.contains("24117RK2CC"));
    }

    #[test]
    fn reset_playback_state_clears_all_limited_runtime_fields() {
        let _guard = REGISTER_HOST_TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        {
            let mut runtime = global_app_source_runtime()
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            runtime.playback.playback_ready_at = 123;
            runtime.playback.playback_rejection =
                Some(AppError::new("接口拒绝", "BUSINESS_REJECTED").with_business(403));
            runtime.playback.playback_empty_rounds = 7;
            runtime.playback.playback_identity_reset_at = 456;
            runtime.playback.playback_v8_cooldown_until = 789;
        }
        let before = playback_state_snapshot();
        assert_eq!(before["readyAt"], 123);
        assert_eq!(before["emptyRounds"], 7);
        assert_eq!(before["identityResetAt"], 456);
        assert_eq!(before["v8CooldownUntil"], 789);
        assert!(before["rejected"].is_object());
        reset_playback_state();
        let after = playback_state_snapshot();
        assert_eq!(after["readyAt"], 0);
        assert_eq!(after["emptyRounds"], 0);
        assert_eq!(after["identityResetAt"], 0);
        assert_eq!(after["v8CooldownUntil"], 0);
        assert!(after["rejected"].is_null());

        let mut runtime = AppSourceRuntime::new();
        runtime.playback.playback_ready_at = 9;
        runtime.playback.playback_empty_rounds = 3;
        runtime.playback.playback_v8_cooldown_until = 99;
        runtime.reset_playback_state();
        assert_eq!(runtime.playback_state()["readyAt"], 0);
        assert_eq!(runtime.playback_state()["emptyRounds"], 0);
        assert_eq!(runtime.playback_state()["v8CooldownUntil"], 0);
    }

    #[test]
    fn account_allowlist_includes_read_history_update() {
        let identity = Identity::test_default();
        let request = signed_account_request(
            "/reading/bookapi/read_history/update/v1/",
            &[("foo".into(), "bar".into())],
            &identity,
            Some(&json!({"a": 1})),
            "api5-normal-sinfonlineb.fqnovel.com",
            1_700_000_000_000,
        )
        .unwrap();
        assert_eq!(request.method, "POST");
        assert!(request.url.starts_with(
            "https://api5-normal-sinfonlineb.fqnovel.com/reading/bookapi/read_history/update/v1/?"
        ));
    }

    #[test]
    fn register_hosts_fail_over_and_keep_sticky_cursor() {
        let _guard = REGISTER_HOST_TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        reset_register_host_cursor();
        assert_eq!(register_host_cursor(), 0);
        assert_eq!(REGISTER_URL, register_host_url(0));

        let mut attempts: Vec<(usize, String, i64)> = Vec::new();
        let failed: Result<(), RegisterHostError> = register_with_host_failover(
            || 1_700_000_000_000,
            |index, url, budget| {
                attempts.push((index, url.to_string(), budget));
                Err(RegisterHostError {
                    code: None,
                    status: Some(503),
                    message: "service unavailable".into(),
                })
            },
        );
        assert!(failed.is_err());
        assert_eq!(attempts.len(), REGISTER_HOSTS.len());
        assert_eq!(attempts[0].0, 0);
        assert!(attempts[0]
            .1
            .starts_with("https://log5-applog-lf.fqnovel.com/"));
        assert_eq!(attempts[1].0, 1);
        assert!(attempts[1]
            .1
            .starts_with("https://log5-applog-lq.fqnovel.com/"));
        assert_eq!(attempts[0].2, REGISTER_HOST_BUDGET_MS);
        assert_eq!(attempts[1].2, REGISTER_HOST_BUDGET_MS);
        assert_eq!(attempts[4].2, REGISTER_REQUEST_DEADLINE_MS);

        reset_register_host_cursor();
        let mut first_round = Vec::new();
        let value = register_with_host_failover(
            || 1_700_000_000_000,
            |index, _url, _budget| {
                first_round.push(index);
                if index == 0 {
                    Err(RegisterHostError {
                        code: Some("ETIMEDOUT".into()),
                        status: None,
                        message: "timed out".into(),
                    })
                } else {
                    Ok("registered")
                }
            },
        )
        .unwrap();
        assert_eq!(value, "registered");
        assert_eq!(first_round, vec![0, 1]);
        assert_eq!(register_host_cursor(), 1);

        // Cursor is sticky: the next registration starts from the last good host.
        let mut second_round = Vec::new();
        let value = register_with_host_failover(
            || 1_700_000_000_000,
            |index, _url, _budget| {
                second_round.push(index);
                Ok("registered")
            },
        )
        .unwrap();
        assert_eq!(value, "registered");
        assert_eq!(second_round, vec![1]);

        // A non-retryable HTTP 403 still fails over; a 400 stops immediately.
        reset_register_host_cursor();
        let mut forbidden = Vec::new();
        let _: Result<(), RegisterHostError> = register_with_host_failover(
            || 1_700_000_000_000,
            |index, _url, _budget| {
                forbidden.push(index);
                Err(if index == 0 {
                    RegisterHostError {
                        code: None,
                        status: Some(403),
                        message: "forbidden".into(),
                    }
                } else {
                    RegisterHostError {
                        code: None,
                        status: Some(400),
                        message: "bad request".into(),
                    }
                })
            },
        );
        assert_eq!(forbidden, vec![0, 1]);

        reset_playback_state();
        assert_eq!(register_host_cursor(), 0);
        reset_register_host_cursor();
    }
}
