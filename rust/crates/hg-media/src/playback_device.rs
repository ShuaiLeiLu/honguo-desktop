//! Anonymous playback device registration compatible with
//! `src/native/playback-device.js` (ttEncrypt envelope over gzip JSON).

use aes::cipher::{BlockEncrypt, KeyInit};
use aes::Aes128;
use flate2::write::GzEncoder;
use flate2::Compression;
use rand::RngCore;
use serde_json::{json, Value};
use sha2::{Digest, Sha512};
use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub const REGISTER_PATH: &str = "/service/2/device_register/?tt_data=a&cronet_version=8d40f833_2026-03-03&ttnet_version=4.2.243.31-douyin&use_store_region_cookie=1";
pub const REGISTER_HOSTS: [&str; 5] = [
    "log5-applog-lf.fqnovel.com",
    "log5-applog-lq.fqnovel.com",
    "log5-applog-hl.fqnovel.com",
    "log3-applog-lf.fqnovel.com",
    "log.snssdk.com",
];
pub const REGISTER_URL: &str = "https://log5-applog-lf.fqnovel.com/service/2/device_register/?tt_data=a&cronet_version=8d40f833_2026-03-03&ttnet_version=4.2.243.31-douyin&use_store_region_cookie=1";
pub const FAILURE_MESSAGE: &str = "匿名播放设备注册失败，请检查网络，10 秒后重试";
pub const REGISTRATION_COOLDOWN_MS: i64 = 10_000;
pub const REGISTER_REQUEST_DEADLINE_MS: i64 = 8_000;
pub const REGISTER_HOST_BUDGET_MS: i64 = 2_500;

static REGISTER_HOST_CURSOR: AtomicUsize = AtomicUsize::new(0);

pub fn reset_register_host_cursor() {
    REGISTER_HOST_CURSOR.store(0, Ordering::SeqCst);
}

const KDF_SALT: [u8; 64] = [
    0x4d, 0xd4, 0xc2, 0xe6, 0xb8, 0x31, 0x62, 0x09, 0x0e, 0x52, 0xb3, 0xc7, 0xa6, 0x73, 0x3b, 0xa4,
    0x1c, 0xb2, 0x46, 0x2b, 0x82, 0x9a, 0xb5, 0x8a, 0x19, 0x6b, 0x39, 0xdb, 0x57, 0x17, 0x75, 0x24,
    0xf4, 0x9b, 0xaf, 0x7f, 0x08, 0xe8, 0xd6, 0x8d, 0x26, 0xa7, 0x2e, 0x37, 0xc1, 0xa9, 0x5a, 0x2f,
    0x1f, 0x05, 0xa5, 0x18, 0x92, 0xae, 0xf2, 0x94, 0x97, 0x32, 0xb6, 0x2a, 0x38, 0xaa, 0xdd, 0x58,
];

#[derive(Clone, Debug)]
pub struct DeviceProfile {
    pub id: &'static str,
    pub device_model: &'static str,
    pub device_brand: &'static str,
    pub device_manufacturer: &'static str,
    pub os_version: &'static str,
    pub os_api: i64,
    pub density_dpi: i64,
    pub resolution: &'static str,
    pub rom: &'static str,
    pub rom_version: &'static str,
    pub build_id: &'static str,
}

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaybackIdentity {
    pub device_id: String,
    pub iid: String,
    pub cdid: String,
}

#[derive(Clone, Debug)]
pub struct RegisterRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub data: Vec<u8>,
    pub timeout_ms: i64,
    pub deadline_ms: i64,
}

#[derive(Clone, Debug, Default)]
pub struct RegisterError {
    pub code: Option<String>,
    pub status: Option<serde_json::Number>,
    pub message: Option<String>,
}

impl RegisterError {
    pub fn code(code: &str) -> Self {
        Self {
            code: Some(code.to_string()),
            status: None,
            message: None,
        }
    }

    pub fn status(status: u16) -> Self {
        Self {
            code: None,
            status: Some(status.into()),
            message: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceError {
    pub code: String,
    pub message: String,
    pub registration_failure: Option<String>,
    pub network_failure: Option<String>,
}

pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn system_clock() -> Clock {
    Arc::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    })
}

pub struct PlaybackDeviceManager {
    pub profile_cursor: usize,
    identities: HashMap<String, DeviceProfile>,
    registration: Option<Result<PlaybackIdentity, DeviceError>>,
    retry_after: i64,
    registration_retry_after: i64,
    last_registration_failure: Option<String>,
    last_network_failure: Option<String>,
    clock: Clock,
}

impl PlaybackDeviceManager {
    pub fn new(clock: Clock) -> Self {
        Self {
            profile_cursor: 0,
            identities: HashMap::new(),
            registration: None,
            retry_after: 0,
            registration_retry_after: 0,
            last_registration_failure: None,
            last_network_failure: None,
            clock,
        }
    }

    pub fn default_manager() -> Self {
        Self::new(system_clock())
    }

    fn now(&self) -> i64 {
        (self.clock)()
    }

    pub fn current_device_profile(&self) -> &'static DeviceProfile {
        &DEVICE_PROFILES[self.profile_cursor % DEVICE_PROFILES.len()]
    }

    pub fn device_profile_for_identity(
        &self,
        identity: &PlaybackIdentity,
    ) -> &'static DeviceProfile {
        if let Some(profile) = self.identities.get(&identity.device_id) {
            return DEVICE_PROFILES
                .iter()
                .find(|p| p.id == profile.id)
                .unwrap_or(&DEVICE_PROFILES[0]);
        }
        self.current_device_profile()
    }

    pub fn rotate_device_profile(&mut self) -> &'static DeviceProfile {
        self.profile_cursor = (self.profile_cursor + 1) % DEVICE_PROFILES.len();
        self.current_device_profile()
    }

    fn failure(&mut self, failure: &str, network_failure: Option<String>) -> DeviceError {
        self.registration_retry_after = self.now() + REGISTRATION_COOLDOWN_MS;
        self.last_registration_failure = Some(failure.to_string());
        self.last_network_failure = network_failure.clone();
        DeviceError {
            code: "DEVICE_REGISTRATION_FAILED".into(),
            message: FAILURE_MESSAGE.into(),
            registration_failure: Some(failure.to_string()),
            network_failure,
        }
    }

    fn cooldown_error(&self) -> DeviceError {
        DeviceError {
            code: "DEVICE_REGISTRATION_FAILED".into(),
            message: FAILURE_MESSAGE.into(),
            registration_failure: self
                .last_registration_failure
                .clone()
                .or_else(|| Some("UNKNOWN".into())),
            network_failure: self.last_network_failure.clone(),
        }
    }

    /// Registers a fresh playback device. Honors the 10 second failure cooldown
    /// but always attempts a new registration after it expires.
    pub fn register_playback_device<F>(
        &mut self,
        request: &mut F,
        profile: Option<&DeviceProfile>,
        rotate: bool,
    ) -> Result<PlaybackIdentity, DeviceError>
    where
        F: FnMut(&RegisterRequest) -> Result<Value, RegisterError>,
    {
        let now = self.now();
        if now < self.registration_retry_after {
            return Err(self.cooldown_error());
        }
        let active = if let Some(profile) = profile {
            profile.clone()
        } else if rotate {
            self.rotate_device_profile().clone()
        } else {
            self.current_device_profile().clone()
        };
        match self.register_inner(request, &active, now) {
            Ok(identity) => {
                self.registration_retry_after = 0;
                self.last_registration_failure = None;
                self.last_network_failure = None;
                self.identities.insert(identity.device_id.clone(), active);
                Ok(identity)
            }
            Err(reg_error) => {
                let status_number = reg_error
                    .status
                    .as_ref()
                    .map(|n| n.as_f64().unwrap_or(f64::NAN));
                let status = status_number
                    .filter(|v| v.is_finite() && *v >= 300.0 && *v <= 599.0 && v.fract() == 0.0)
                    .map(|v| v as i64);
                let code = reg_error.code.clone();
                let detail = code.as_deref().and_then(network_failure);
                let (failure, network) = if let Some(status) = status {
                    (format!("HTTP_{status}"), None)
                } else if matches!(code.as_deref(), Some("ECONNABORTED") | Some("ETIMEDOUT")) {
                    ("TIMEOUT".to_string(), None)
                } else if detail.is_some() || code.as_deref() == Some("ERR_NETWORK") {
                    ("NETWORK_ERROR".to_string(), detail)
                } else if matches!(
                    code.as_deref(),
                    Some("EMPTY_RESPONSE")
                        | Some("INVALID_RESPONSE")
                        | Some("BUSINESS_REJECTED")
                        | Some("SECURITY_BLOCKED")
                ) {
                    (code.unwrap(), None)
                } else {
                    ("UNKNOWN".to_string(), None)
                };
                Err(self.failure(&failure, network))
            }
        }
    }

    fn register_inner<F>(
        &mut self,
        request: &mut F,
        profile: &DeviceProfile,
        now: i64,
    ) -> Result<PlaybackIdentity, RegisterError>
    where
        F: FnMut(&RegisterRequest) -> Result<Value, RegisterError>,
    {
        let cdid = random_uuid();
        let openudid: String = {
            let mut bytes = [0u8; 8];
            rand::thread_rng().fill_bytes(&mut bytes);
            bytes.iter().map(|b| format!("{b:02x}")).collect()
        };
        let clientudid = random_uuid();
        let req_id = random_uuid();
        let header = json!({
            "display_name": "红果免费短剧",
            "update_version_code": 73932,
            "manifest_version_code": 73932,
            "app_version_minor": "7.3.9.32",
            "aid": 8662,
            "channel": "update_64",
            "package": "com.phoenix.read",
            "app_version": "7.3.9.32",
            "version_code": 73932,
            "sdk_version": "3.7.0-rc.34-fanqie-xiaoshuo",
            "sdk_target_version": 29,
            "git_hash": "3a88f4e",
            "os": "Android",
            "os_version": profile.os_version,
            "os_api": profile.os_api,
            "device_model": profile.device_model,
            "device_brand": profile.device_brand,
            "device_manufacturer": profile.device_manufacturer,
            "cpu_abi": "arm64-v8a",
            "release_build": "b5e187f",
            "density_dpi": profile.density_dpi,
            "display_density": "mdpi",
            "resolution": profile.resolution,
            "language": "zh",
            "timezone": 8,
            "access": "wifi",
            "not_request_sender": 0,
            "carrier": "CHINA MOBILE",
            "mcc_mnc": "46000",
            "rom": profile.rom,
            "rom_version": profile.rom_version,
            "cdid": cdid,
            "sig_hash": "56a962410c494bbaf0b58dba20cae56f",
            "openudid": openudid,
            "clientudid": clientudid,
            "ipv6_list": [],
            "region": "CN",
            "tz_name": "Asia/Shanghai",
            "tz_offset": 28800,
            "sim_region": "cn",
            "sim_serial_number": [],
            "oaid_may_support": false,
            "req_id": req_id,
            "device_platform": "android",
            "custom": {"account_region_src": "fallback", "account_region": "cn", "host_bit": 64, "dragon_device_type": "phone"},
            "pre_installed_channel": "",
            "apk_first_install_time": now,
            "is_system_app": 0,
            "sdk_flavor": "china",
            "guest_mode": 0
        });
        let plain_json =
            json!({"magic_tag": "ss_app_log", "header": header, "_gen_time": now}).to_string();
        let compressed = gzip_bytes(plain_json.as_bytes());
        let mut random = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut random);
        let mut hash_random = Sha512::new();
        hash_random.update(random);
        let random_digest = hash_random.finalize();
        let mut kdf = Sha512::new();
        kdf.update(random_digest);
        kdf.update(KDF_SALT);
        let derived = kdf.finalize();
        let mut data = Vec::new();
        data.extend_from_slice(&[0x74, 0x63, 0x05, 0x10, 0x00, 0x00]);
        data.extend_from_slice(&random);
        let mut plaintext = Vec::new();
        let mut content_hash = Sha512::new();
        content_hash.update(&compressed);
        plaintext.extend_from_slice(&content_hash.finalize());
        plaintext.extend_from_slice(&compressed);
        let cipher = aes128_cbc_encrypt_pkcs7(&derived[..16], &derived[16..32], &plaintext);
        data.extend_from_slice(&cipher);
        let stub = md5_upper(&data);
        let headers = vec![
            (
                "User-Agent".to_string(),
                format!(
                    "com.phoenix.read/72232 (Linux; U; Android {}; zh_CN; {}; Build/{})",
                    profile.os_version, profile.device_model, profile.build_id
                ),
            ),
            ("Accept".to_string(), "application/json".to_string()),
            (
                "Content-Type".to_string(),
                "application/octet-stream;tt-data=a".to_string(),
            ),
            ("log-encode-type".to_string(), "gzip".to_string()),
            ("x-ss-dp".to_string(), "8662".to_string()),
            ("x-ss-req-ticket".to_string(), now.to_string()),
            (
                "x-vc-bdturing-sdk-version".to_string(),
                "4.0.3.cn".to_string(),
            ),
            ("lc".to_string(), "101".to_string()),
            ("sdk-version".to_string(), "2".to_string()),
            ("passport-sdk-version".to_string(), "5051452".to_string()),
            (
                "x-neptune".to_string(),
                "-8|50:51:59:30:40:47:49:39".to_string(),
            ),
            ("x-ss-stub".to_string(), stub),
        ];
        let request_deadline = now + REGISTER_REQUEST_DEADLINE_MS;
        let mut response: Option<Value> = None;
        let mut last_host_error: Option<RegisterError> = None;
        for offset in 0..REGISTER_HOSTS.len() {
            let remaining = request_deadline - self.now();
            if remaining <= 0 {
                last_host_error = Some(RegisterError {
                    code: Some("ETIMEDOUT".into()),
                    status: None,
                    message: Some("Host registration timed out".into()),
                });
                break;
            }
            let host_index =
                (REGISTER_HOST_CURSOR.load(Ordering::SeqCst) + offset) % REGISTER_HOSTS.len();
            let host_budget_ms = if offset + 1 < REGISTER_HOSTS.len() {
                remaining.min(REGISTER_HOST_BUDGET_MS)
            } else {
                remaining
            };
            let host_started = self.now();
            let req = RegisterRequest {
                url: format!("https://{}{}", REGISTER_HOSTS[host_index], REGISTER_PATH),
                method: "POST".to_string(),
                headers: headers.clone(),
                data: data.clone(),
                timeout_ms: host_budget_ms,
                deadline_ms: host_started + host_budget_ms,
            };
            match request(&req) {
                Ok(value) => {
                    REGISTER_HOST_CURSOR.store(host_index, Ordering::SeqCst);
                    response = Some(value);
                    last_host_error = None;
                    break;
                }
                Err(error) => {
                    let is_last_host = offset + 1 >= REGISTER_HOSTS.len();
                    last_host_error = Some(error);
                    if is_last_host
                        || !last_host_error
                            .as_ref()
                            .map(is_retryable_host_failure)
                            .unwrap_or(false)
                    {
                        break;
                    }
                }
            }
        }
        let response = match response {
            Some(value) => value,
            None => {
                return Err(last_host_error.unwrap_or_else(|| RegisterError::code("TIMEOUT")));
            }
        };
        let device_id = response_id(&response, "device_id");
        let iid = response_id(&response, "install_id");
        let code_value = response
            .get("code")
            .filter(|v| !v.is_null())
            .or_else(|| response.get("Code").filter(|v| !v.is_null()));
        let code = code_value.map(js_number).unwrap_or(0.0);
        if code != 0.0 {
            return Err(RegisterError::code("BUSINESS_REJECTED"));
        }
        if device_id.is_empty() || iid.is_empty() {
            return Err(RegisterError::code("INVALID_RESPONSE"));
        }
        Ok(PlaybackIdentity {
            device_id,
            iid,
            cdid,
        })
    }

    /// Lazily registers and caches one identity. Failures share one cached error
    /// until the 10 second cooldown elapses.
    pub fn get_playback_device<F>(
        &mut self,
        request: &mut F,
    ) -> Result<PlaybackIdentity, DeviceError>
    where
        F: FnMut(&RegisterRequest) -> Result<Value, RegisterError>,
    {
        let now = self.now();
        if self.retry_after != 0 && now >= self.retry_after {
            self.registration = None;
            self.retry_after = 0;
        }
        if let Some(cached) = &self.registration {
            return cached.clone();
        }
        let result = self.register_playback_device(request, None, false);
        if let Err(error) = &result {
            if error.code != "ERR_CANCELED" {
                self.retry_after = now + REGISTRATION_COOLDOWN_MS;
            }
        }
        self.registration = Some(result.clone());
        result
    }

    pub fn reset_playback_device(&mut self, rotate_profile: bool) {
        self.registration = None;
        self.retry_after = 0;
        self.registration_retry_after = 0;
        self.last_registration_failure = None;
        self.last_network_failure = None;
        reset_register_host_cursor();
        if rotate_profile {
            self.rotate_device_profile();
        }
    }
}

fn register_error_status(error: &RegisterError) -> Option<i64> {
    let value = error.status.as_ref()?.as_f64()?;
    if value.is_finite() && value.fract() == 0.0 && (0.0..=10_000.0).contains(&value) {
        Some(value as i64)
    } else {
        None
    }
}

fn is_retryable_host_failure(error: &RegisterError) -> bool {
    let code = error.code.as_deref();
    if matches!(code, Some("ERR_CANCELED") | Some("ABORTED")) {
        return false;
    }
    if matches!(code, Some("ECONNABORTED") | Some("ETIMEDOUT")) {
        return true;
    }
    if let Some(status) = register_error_status(error) {
        if status == 403 || (500..=599).contains(&status) {
            return true;
        }
        if (400..=499).contains(&status) {
            return false;
        }
    }
    if let Some(message) = error.message.as_deref() {
        let lower = message.to_ascii_lowercase();
        if lower.contains("timed out") || lower.contains("timeout") || message.contains("超时") {
            return true;
        }
    }
    code.and_then(network_failure).is_some() || code == Some("ERR_NETWORK")
}

fn network_failure(code: &str) -> Option<String> {
    if matches!(code, "ENOTFOUND" | "EAI_AGAIN") {
        return Some("DNS".into());
    }
    if matches!(
        code,
        "ECONNRESET" | "ECONNREFUSED" | "EHOSTUNREACH" | "ENETUNREACH" | "EPIPE" | "ECONNABORTED"
    ) {
        return Some("CONNECTION".into());
    }
    if matches!(
        code,
        "CERT_HAS_EXPIRED"
            | "CERT_NOT_YET_VALID"
            | "DEPTH_ZERO_SELF_SIGNED_CERT"
            | "SELF_SIGNED_CERT_IN_CHAIN"
            | "UNABLE_TO_VERIFY_LEAF_SIGNATURE"
            | "UNABLE_TO_GET_ISSUER_CERT"
            | "UNABLE_TO_GET_ISSUER_CERT_LOCALLY"
            | "ERR_TLS_CERT_ALTNAME_INVALID"
            | "ERR_TLS_CERT_SIGNATURE_ALGORITHM_UNSUPPORTED"
            | "ERR_SSL_WRONG_VERSION_NUMBER"
            | "EPROTO"
    ) {
        return Some("TLS".into());
    }
    None
}

fn js_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                0.0
            } else {
                t.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    }
}

fn response_id(response: &Value, name: &str) -> String {
    let preferred_key = format!("{name}_str");
    let preferred = response.get(&preferred_key);
    let value = match preferred {
        None | Some(Value::Null) => response.get(name),
        Some(Value::String(s)) if s.is_empty() => response.get(name),
        Some(_) => preferred,
    };
    match value {
        Some(Value::Number(n)) => {
            let Some(v) = n.as_f64() else {
                return String::new();
            };
            if v.is_finite() && v.fract() == 0.0 && v > 0.0 && v <= 9007199254740991.0 {
                format!("{}", v as i64)
            } else {
                String::new()
            }
        }
        Some(Value::String(s)) => {
            let valid = !s.is_empty()
                && s.chars().count() <= 30
                && s.chars().all(|c| c.is_ascii_digit())
                && s.chars().any(|c| c != '0');
            if valid {
                s.clone()
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

fn random_uuid() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

pub fn gzip_bytes(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).expect("gzip write");
    encoder.finish().expect("gzip finish")
}

fn md5_upper(data: &[u8]) -> String {
    md5::compute(data)
        .0
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect()
}

pub fn aes128_cbc_encrypt_pkcs7(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new_from_slice(key).expect("aes key");
    let pad = 16 - data.len() % 16;
    let mut padded = data.to_vec();
    padded.extend(std::iter::repeat(pad as u8).take(pad));
    let mut previous = [0u8; 16];
    previous.copy_from_slice(&iv[..16]);
    let mut out = Vec::with_capacity(padded.len());
    for chunk in padded.chunks(16) {
        let mut block = [0u8; 16];
        for i in 0..16 {
            block[i] = chunk[i] ^ previous[i];
        }
        let mut block_arr = block.into();
        cipher.encrypt_block(&mut block_arr);
        previous = block_arr.into();
        out.extend_from_slice(&previous);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockDecrypt;
    use flate2::read::GzDecoder;
    use std::io::Read;
    use std::sync::atomic::AtomicI64;
    use std::sync::Mutex;

    static REGISTER_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn lock_register_hosts() -> std::sync::MutexGuard<'static, ()> {
        let guard = REGISTER_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        reset_register_host_cursor();
        guard
    }

    fn register_url_for(host_index: usize) -> String {
        format!("https://{}{}", REGISTER_HOSTS[host_index], REGISTER_PATH)
    }

    fn manager_with_clock(now: Arc<AtomicI64>) -> PlaybackDeviceManager {
        let clock_now = now.clone();
        PlaybackDeviceManager::new(Arc::new(move || clock_now.load(Ordering::SeqCst)))
    }

    #[test]
    fn rotates_profiles_and_uses_default_profiles() {
        let _guard = lock_register_hosts();
        let mut manager = PlaybackDeviceManager::default_manager();
        assert_eq!(DEVICE_PROFILES.len(), 26);
        let first = manager.current_device_profile().clone();
        let second = manager.rotate_device_profile().clone();
        assert_ne!(second.id, first.id);
        assert_ne!(second.device_model, first.device_model);
        manager.reset_playback_device(true);
        let third = manager.current_device_profile().clone();
        assert_ne!(third.id, second.id);
        assert_eq!(manager.current_device_profile().id, third.id);
    }

    #[test]
    fn device_profiles_match_all_26_models_with_unique_non_empty_fields() {
        assert_eq!(DEVICE_PROFILES.len(), 26);
        let mut ids = std::collections::HashSet::new();
        let mut models = std::collections::HashSet::new();
        for profile in &DEVICE_PROFILES {
            assert!(ids.insert(profile.id), "duplicate id {}", profile.id);
            assert!(
                models.insert(profile.device_model),
                "duplicate model {}",
                profile.device_model
            );
            assert!(!profile.id.trim().is_empty());
            assert!(!profile.device_model.trim().is_empty());
            assert!(!profile.device_brand.trim().is_empty());
            assert!(!profile.device_manufacturer.trim().is_empty());
            assert!(!profile.os_version.trim().is_empty());
            assert!(profile.os_api > 0);
            assert!(profile.density_dpi > 0);
            assert!(!profile.resolution.trim().is_empty());
            assert!(!profile.rom.trim().is_empty());
            assert!(!profile.rom_version.trim().is_empty());
            assert!(!profile.build_id.trim().is_empty());
        }
        let expected_ids = [
            "redmi-25053rt47c",
            "xiaomi-24117rk2cc",
            "oppo-pkb110",
            "vivo-v2405a",
            "honor-ptp-an10",
            "oneplus-pjz110",
            "redmi-24122rmc7c",
            "redmi-24129rt7cc",
            "xiaomi-2410dpn6cc",
            "xiaomi-24031pn0dc",
            "xiaomi-24053py09c",
            "oppo-pkc110",
            "oppo-pkm110",
            "oneplus-pkg110",
            "realme-rmx5010",
            "realme-rmx3850",
            "vivo-v2408a",
            "vivo-v2430a",
            "iqoo-v2409a",
            "iqoo-v2425a",
            "honor-bvl-an16",
            "honor-amp-an00",
            "samsung-sm-s9280",
            "meizu-m481q",
            "nubia-nx733j",
            "motorola-xt2401-2",
        ];
        for (profile, expected) in DEVICE_PROFILES.iter().zip(expected_ids.iter()) {
            assert_eq!(profile.id, *expected);
        }
        let mut manager = PlaybackDeviceManager::default_manager();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..DEVICE_PROFILES.len() {
            let profile = manager.current_device_profile();
            seen.insert(profile.id);
            manager.rotate_device_profile();
        }
        assert_eq!(seen.len(), 26);
        assert_eq!(manager.current_device_profile().id, DEVICE_PROFILES[0].id);
        assert_eq!(DEVICE_PROFILES[25].device_model, "XT2401-2");
        assert_eq!(DEVICE_PROFILES[25].device_manufacturer, "motorola");
        assert_eq!(DEVICE_PROFILES[18].device_brand, "iQOO");
    }

    #[test]
    fn registration_request_decrypts_to_authenticated_gzip_json() {
        let _guard = lock_register_hosts();
        assert_eq!(REGISTER_URL, register_url_for(0));
        let mut manager = PlaybackDeviceManager::default_manager();
        let mut captured: Option<RegisterRequest> = None;
        let mut request = |req: &RegisterRequest| {
            captured = Some(req.clone());
            Ok(json!({"device_id": "12345", "install_id": "67890"}))
        };
        let identity = manager
            .register_playback_device(&mut request, None, false)
            .unwrap();
        assert_eq!(identity.device_id, "12345");
        let req = captured.unwrap();
        assert_eq!(req.url, REGISTER_URL);
        assert_eq!(req.method, "POST");
        assert_eq!(req.data[..6], [0x74, 0x63, 0x05, 0x10, 0x00, 0x00]);
        assert_eq!((req.data.len() - 38) % 16, 0);
        let headers: HashMap<_, _> = req.headers.iter().cloned().collect();
        assert_eq!(
            headers.get("Content-Type").unwrap(),
            "application/octet-stream;tt-data=a"
        );
        assert_eq!(headers.get("log-encode-type").unwrap(), "gzip");
        assert_eq!(headers.get("x-ss-dp").unwrap(), "8662");
        assert_eq!(
            headers.get("x-neptune").unwrap(),
            "-8|50:51:59:30:40:47:49:39"
        );
        assert_eq!(headers.get("x-ss-stub").unwrap(), &md5_upper(&req.data));
        assert_eq!(headers.get("User-Agent").unwrap(), "com.phoenix.read/72232 (Linux; U; Android 16; zh_CN; 25053RT47C; Build/BP2A.250605.031.A3)");
        assert!(!headers.keys().any(|k| matches!(
            k.to_ascii_lowercase().as_str(),
            "cookie"
                | "authorization"
                | "x-gorgon"
                | "x-khronos"
                | "x-ladon"
                | "x-argus"
                | "x-helios"
                | "x-medusa"
        )));
        let random = &req.data[6..38];
        let mut h = Sha512::new();
        h.update(random);
        let rd = h.finalize();
        let mut k = Sha512::new();
        k.update(rd);
        k.update(KDF_SALT);
        let derived = k.finalize();
        let cipher = Aes128::new_from_slice(&derived[..16]).unwrap();
        let mut previous = [0u8; 16];
        previous.copy_from_slice(&derived[16..32]);
        let mut plaintext = Vec::new();
        for chunk in req.data[38..].chunks(16) {
            let mut block = chunk.to_vec();
            let mut arr = aes::Block::default();
            arr.copy_from_slice(chunk);
            cipher.decrypt_block(&mut arr);
            block = arr.to_vec();
            for i in 0..16 {
                block[i] ^= previous[i];
            }
            previous.copy_from_slice(chunk);
            plaintext.extend_from_slice(&block);
        }
        // Unpad PKCS#7.
        let pad = *plaintext.last().unwrap() as usize;
        assert!(pad >= 1 && pad <= 16);
        plaintext.truncate(plaintext.len() - pad);
        let compressed = &plaintext[64..];
        let mut ch = Sha512::new();
        ch.update(compressed);
        assert_eq!(&plaintext[..64], &ch.finalize()[..]);
        assert_eq!(&compressed[..3], &[0x1f, 0x8b, 0x08]);
        let mut decoder = GzDecoder::new(compressed);
        let mut json_text = String::new();
        decoder.read_to_string(&mut json_text).unwrap();
        let payload: Value = serde_json::from_str(&json_text).unwrap();
        assert_eq!(payload["magic_tag"], "ss_app_log");
        let header = &payload["header"];
        assert_eq!(header["os_version"], "16");
        assert!(header["os_version"].is_string());
        assert_eq!(header["os_api"], 36);
        assert_eq!(header["device_model"], "25053RT47C");
        assert_eq!(header["density_dpi"], 520);
        assert_eq!(header["display_density"], "mdpi");
        assert_eq!(header["rom"], "eng.root.20231116.160340");
        assert_eq!(header["rom_version"], "W528JS release-keys");
        assert_eq!(header["resolution"], "1280x2772");
        assert_eq!(
            header["custom"],
            json!({"account_region_src": "fallback", "account_region": "cn", "host_bit": 64, "dragon_device_type": "phone"})
        );
        assert_eq!(header["cdid"], identity.cdid);
        assert!(header.get("device_id").is_none());
        assert!(header.get("install_id").is_none());
        let lower = json_text.to_ascii_lowercase();
        for banned in [
            "account",
            "account_id",
            "user_id",
            "uid",
            "sessionid",
            "device_token",
            "access_token",
            "refresh_token",
            "cookie",
            "authorization",
            "password",
            "phone_number",
        ] {
            assert!(
                !lower.contains(&format!("\"{banned}\":")),
                "banned {banned}"
            );
        }
    }

    #[test]
    fn lazy_registration_caches_identity_and_shares_failures_during_cooldown() {
        let _guard = lock_register_hosts();
        let now = Arc::new(AtomicI64::new(10000));
        let mut manager = manager_with_clock(now.clone());
        let calls = std::cell::Cell::new(0);
        let mut request = |_req: &RegisterRequest| {
            calls.set(calls.get() + 1);
            Err(RegisterError::code("ETIMEDOUT"))
        };
        let first = manager.get_playback_device(&mut request).unwrap_err();
        assert_eq!(first.code, "DEVICE_REGISTRATION_FAILED");
        assert_eq!(first.registration_failure.as_deref(), Some("TIMEOUT"));
        assert_eq!(first.message, FAILURE_MESSAGE);
        assert!(first.network_failure.is_none());
        assert_eq!(calls.get(), REGISTER_HOSTS.len());
        let second = manager.get_playback_device(&mut request).unwrap_err();
        assert_eq!(second, first);
        assert_eq!(calls.get(), REGISTER_HOSTS.len());
        now.store(19999, Ordering::SeqCst);
        let _ = manager.get_playback_device(&mut request).unwrap_err();
        assert_eq!(calls.get(), REGISTER_HOSTS.len());
        now.store(20000, Ordering::SeqCst);
        let mut ok = |_req: &RegisterRequest| {
            Ok(
                json!({"device_id_str": "9007199254740993", "install_id_str": "9007199254741993", "device_id": 9007199254740992i64, "install_id": 9007199254740992i64}),
            )
        };
        let identity = manager.get_playback_device(&mut ok).unwrap();
        assert_eq!(identity.device_id, "9007199254740993");
        assert_eq!(identity.iid, "9007199254741993");
        assert!(identity.cdid.starts_with(|c: char| c.is_ascii_hexdigit()));
        assert_eq!(
            manager
                .get_playback_device(&mut |_| panic!("must not register again"))
                .unwrap(),
            identity
        );
    }

    #[test]
    fn registers_failure_reasons_cooldown_and_fresh_registration_behavior() {
        let _guard = lock_register_hosts();
        let now = Arc::new(AtomicI64::new(50000));
        let mut manager = manager_with_clock(now.clone());
        let calls = std::cell::Cell::new(0);
        let mut rejected = |_req: &RegisterRequest| {
            calls.set(calls.get() + 1);
            Ok(json!({"device_id": 0, "install_id": 0}))
        };
        assert_eq!(
            manager
                .register_playback_device(&mut rejected, None, false)
                .unwrap_err()
                .registration_failure
                .as_deref(),
            Some("INVALID_RESPONSE")
        );
        assert_eq!(
            manager
                .register_playback_device(&mut rejected, None, false)
                .unwrap_err()
                .registration_failure
                .as_deref(),
            Some("INVALID_RESPONSE")
        );
        assert_eq!(calls.get(), 1);
        drop(rejected);
        now.store(60001, Ordering::SeqCst);
        let mut fresh = |_req: &RegisterRequest| {
            let n = calls.get() + 1;
            calls.set(n);
            Ok(json!({"device_id": n.to_string(), "install_id": (n + 100).to_string()}))
        };
        let first = manager
            .register_playback_device(&mut fresh, None, false)
            .unwrap();
        let second = manager
            .register_playback_device(&mut fresh, None, false)
            .unwrap();
        assert_ne!(first.device_id, second.device_id);
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn failure_reason_whitelist_and_response_id_precision() {
        let _guard = lock_register_hosts();
        let cases: Vec<(RegisterError, &str)> = vec![
            (RegisterError::code("ETIMEDOUT"), "TIMEOUT"),
            (RegisterError::code("ECONNABORTED"), "TIMEOUT"),
            (RegisterError::code("ENOTFOUND"), "NETWORK_ERROR"),
            (RegisterError::code("ECONNRESET"), "NETWORK_ERROR"),
            (RegisterError::code("ERR_NETWORK"), "NETWORK_ERROR"),
            (RegisterError::status(403), "HTTP_403"),
            (RegisterError::status(503), "HTTP_503"),
            (RegisterError::code("EMPTY_RESPONSE"), "EMPTY_RESPONSE"),
            (RegisterError::code("INVALID_RESPONSE"), "INVALID_RESPONSE"),
            (RegisterError::code("SECURITY_BLOCKED"), "SECURITY_BLOCKED"),
            (RegisterError::code("PRIVATE_RESPONSE_SENTINEL"), "UNKNOWN"),
        ];
        for (input, expected) in cases {
            let now = Arc::new(AtomicI64::new(1000));
            let mut manager = manager_with_clock(now);
            let mut req = |_r: &RegisterRequest| Err(input.clone());
            let err = manager.get_playback_device(&mut req).unwrap_err();
            assert_eq!(err.registration_failure.as_deref(), Some(expected));
            assert_eq!(err.message, FAILURE_MESSAGE);
            assert_eq!(err.code, "DEVICE_REGISTRATION_FAILED");
        }
        for response in [
            json!({"device_id": "0", "install_id": "456"}),
            json!({"code": 1, "device_id": "123", "install_id": "456"}),
            json!({"Code": 1, "device_id": "123", "install_id": "456"}),
        ] {
            let mut manager = PlaybackDeviceManager::default_manager();
            let mut req = |_r: &RegisterRequest| Ok(response.clone());
            assert!(manager.get_playback_device(&mut req).is_err());
        }
        let id30 = "1".repeat(30);
        let iid30 = "2".repeat(30);
        for (response, device, install) in [
            (
                json!({"device_id": 123, "install_id": 9007199254740991i64}),
                "123".to_string(),
                "9007199254740991".to_string(),
            ),
            (
                json!({"device_id": "9007199254740993", "install_id": "9007199254741993"}),
                "9007199254740993".to_string(),
                "9007199254741993".to_string(),
            ),
            (
                json!({"device_id": id30, "install_id": iid30}),
                id30.clone(),
                iid30.clone(),
            ),
            (
                json!({"device_id_str": "", "device_id": "123", "install_id_str": null, "install_id": 456}),
                "123".to_string(),
                "456".to_string(),
            ),
        ] {
            let mut manager = PlaybackDeviceManager::default_manager();
            let mut req = |_r: &RegisterRequest| Ok(response.clone());
            let identity = manager.get_playback_device(&mut req).unwrap();
            assert_eq!(identity.device_id, device);
            assert_eq!(identity.iid, install);
        }
        for bad in [
            json!(0),
            json!(-1),
            json!(1.5),
            json!(9007199254740992u64),
            json!(""),
            json!("0"),
            json!("000"),
            json!("1e3"),
            json!(" 123"),
            json!("1".repeat(31)),
            json!(true),
            json!({}),
        ] {
            for name in ["device_id", "install_id"] {
                let mut manager = PlaybackDeviceManager::default_manager();
                let mut response = json!({"device_id": "123", "install_id": "456"});
                response[name] = bad.clone();
                let mut req = |_r: &RegisterRequest| Ok(response.clone());
                assert!(manager.get_playback_device(&mut req).is_err());
            }
        }
        assert!(manager_with_clock(Arc::new(AtomicI64::new(1)))
            .get_playback_device(&mut |_| Ok(Value::Null))
            .is_err());
    }

    #[test]
    fn registration_falls_back_to_backup_hosts_for_retryable_failures() {
        let _guard = lock_register_hosts();
        let failures = [
            RegisterError::status(500),
            RegisterError::status(403),
            RegisterError::code("ENOTFOUND"),
            RegisterError::code("ECONNRESET"),
            RegisterError::code("ETIMEDOUT"),
            RegisterError::code("ECONNABORTED"),
            RegisterError::code("ERR_NETWORK"),
            RegisterError {
                code: None,
                status: None,
                message: Some("Host registration timed out".into()),
            },
        ];
        for failure in failures {
            reset_register_host_cursor();
            let now = Arc::new(AtomicI64::new(100_000));
            let mut manager = manager_with_clock(now);
            let mut hosts: Vec<String> = Vec::new();
            let mut budgets: Vec<i64> = Vec::new();
            let mut request = |req: &RegisterRequest| {
                hosts.push(req.url.clone());
                budgets.push(req.timeout_ms);
                if hosts.len() == 1 {
                    Err(failure.clone())
                } else {
                    Ok(json!({"device_id": "555666", "install_id": "777888"}))
                }
            };
            let identity = manager
                .register_playback_device(&mut request, None, false)
                .unwrap();
            assert_eq!(identity.device_id, "555666");
            assert_eq!(identity.iid, "777888");
            assert_eq!(hosts, vec![register_url_for(0), register_url_for(1)]);
            assert_eq!(budgets, vec![2_500, 2_500]);
            assert_eq!(REGISTER_HOST_CURSOR.load(Ordering::SeqCst), 1);
            // Sticky cursor starts the next registration from the winning host.
            let mut second_hosts: Vec<String> = Vec::new();
            let mut second = |req: &RegisterRequest| {
                second_hosts.push(req.url.clone());
                Ok(json!({"device_id": "222333", "install_id": "444555"}))
            };
            let second_identity = manager
                .register_playback_device(&mut second, None, false)
                .unwrap();
            assert_eq!(second_identity.device_id, "222333");
            assert_eq!(second_hosts, vec![register_url_for(1)]);
            assert_eq!(REGISTER_HOST_CURSOR.load(Ordering::SeqCst), 1);
        }
        reset_register_host_cursor();
    }

    #[test]
    fn non_retryable_client_errors_stop_without_trying_remaining_hosts() {
        let _guard = lock_register_hosts();
        for status in [400_u16, 404_u16] {
            reset_register_host_cursor();
            let now = Arc::new(AtomicI64::new(100_000));
            let mut manager = manager_with_clock(now);
            let mut hosts: Vec<String> = Vec::new();
            let mut request = |req: &RegisterRequest| {
                hosts.push(req.url.clone());
                Err(RegisterError::status(status))
            };
            let error = manager
                .register_playback_device(&mut request, None, false)
                .unwrap_err();
            assert_eq!(
                error.registration_failure.as_deref(),
                Some(format!("HTTP_{status}").as_str())
            );
            assert_eq!(hosts, vec![register_url_for(0)]);
            assert_eq!(REGISTER_HOST_CURSOR.load(Ordering::SeqCst), 0);
        }
        reset_register_host_cursor();
    }

    #[test]
    fn all_hosts_failing_returns_error_after_trying_every_host() {
        let _guard = lock_register_hosts();
        let now = Arc::new(AtomicI64::new(100_000));
        let mut manager = manager_with_clock(now);
        let mut hosts: Vec<String> = Vec::new();
        let mut budgets: Vec<i64> = Vec::new();
        let mut request = |req: &RegisterRequest| {
            hosts.push(req.url.clone());
            budgets.push(req.timeout_ms);
            Err(RegisterError::status(503))
        };
        let error = manager
            .register_playback_device(&mut request, None, false)
            .unwrap_err();
        assert_eq!(error.code, "DEVICE_REGISTRATION_FAILED");
        assert_eq!(error.registration_failure.as_deref(), Some("HTTP_503"));
        assert_eq!(error.message, FAILURE_MESSAGE);
        assert_eq!(
            hosts,
            (0..REGISTER_HOSTS.len())
                .map(register_url_for)
                .collect::<Vec<_>>()
        );
        assert_eq!(budgets, vec![2_500, 2_500, 2_500, 2_500, 8_000]);
        assert_eq!(REGISTER_HOST_CURSOR.load(Ordering::SeqCst), 0);
        reset_register_host_cursor();
    }
}
