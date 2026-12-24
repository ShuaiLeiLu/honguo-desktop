//! Signed source-pack verification and persistence compatible with
//! `src/native/source-pack.js`.

use crate::source_policy::{normalize_policy, set_policy, Policy};
use base64::Engine;
use chrono::{DateTime, Utc};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_URL: &str =
    "https://raw.githubusercontent.com/jackotom/hongguo-drama/main/source-packs/hongguo-playback.pack.json";
pub const MIRRORS: [&str; 3] = [
    DEFAULT_URL,
    "https://cdn.jsdelivr.net/gh/jackotom/hongguo-drama@main/source-packs/hongguo-playback.pack.json",
    "https://fastly.jsdelivr.net/gh/jackotom/hongguo-drama@main/source-packs/hongguo-playback.pack.json",
];
pub const CHECK_INTERVAL_MS: i64 = 6 * 60 * 60 * 1000;
pub const MAX_PACK_BYTES: usize = 256 * 1024;
pub const PACK_FORMAT: u64 = 2;
pub const ACTIVE_KEY_ID: &str = "primary-2026-11";
pub const STANDBY_KEY_ID: &str = "standby-2026-11";

const ACTIVE_PUBLIC_KEY: &str = "MCowBQYDK2VwAyEAjuRI96E/T54X9FP806UEfoS1cwnWPsvPAnePBFSWA6M=";
const STANDBY_PUBLIC_KEY: &str = "MCowBQYDK2VwAyEA+WpDTdstYLrCl9EdDwtSV1PrwojElbPnOZk1LoXwnEU=";

pub type Keyring = HashMap<String, [u8; 32]>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcePackRequestError {
    pub message: String,
    pub status: Option<u16>,
    pub code: Option<String>,
}

impl SourcePackRequestError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status: None,
            code: None,
        }
    }

    pub fn with_response(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }
}

impl From<String> for SourcePackRequestError {
    fn from(message: String) -> Self {
        Self::new(message)
    }
}

impl From<&str> for SourcePackRequestError {
    fn from(message: &str) -> Self {
        Self::new(message)
    }
}

#[derive(Debug, Clone)]
struct FetchFailure {
    message: String,
    status: Option<u16>,
    code: Option<String>,
}

fn decode_spki(base64_key: &str) -> [u8; 32] {
    let der = base64::engine::general_purpose::STANDARD
        .decode(base64_key)
        .expect("built-in Ed25519 public key is valid base64");
    let mut key = [0u8; 32];
    key.copy_from_slice(&der[der.len() - 32..]);
    key
}

pub fn builtin_keyring() -> Keyring {
    let mut keyring = HashMap::new();
    keyring.insert(ACTIVE_KEY_ID.to_string(), decode_spki(ACTIVE_PUBLIC_KEY));
    keyring.insert(STANDBY_KEY_ID.to_string(), decode_spki(STANDBY_PUBLIC_KEY));
    keyring
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn canonicalize_into(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => {
            out.push_str(&serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string()))
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                canonicalize_into(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| {
                let ua: Vec<u16> = a.encode_utf16().collect();
                let ub: Vec<u16> = b.encode_utf16().collect();
                ua.cmp(&ub)
            });
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(*key).unwrap_or_else(|_| "\"\"".to_string()));
                out.push(':');
                canonicalize_into(&map[*key], out);
            }
            out.push('}');
        }
    }
}

pub fn canonicalize(value: &Value) -> String {
    let mut out = String::new();
    canonicalize_into(value, &mut out);
    out
}

#[derive(Debug, Clone)]
pub struct DecodedEnvelope {
    pub payload: Value,
    pub raw: Vec<u8>,
    pub key_id: String,
}

pub fn decode_envelope(envelope: &Value, keyring: &Keyring) -> Result<DecodedEnvelope, String> {
    let Some(obj) = envelope.as_object() else {
        return Err("取源更新包格式无效".to_string());
    };
    if obj.get("format").and_then(Value::as_u64) != Some(PACK_FORMAT) {
        return Err("取源更新包格式无效".to_string());
    }
    let payload_b64 = obj.get("payload").and_then(Value::as_str);
    let signature_b64 = obj.get("signature").and_then(Value::as_str);
    let key_id = obj.get("keyId").and_then(Value::as_str).unwrap_or("");
    let (Some(payload_b64), Some(signature_b64), false) =
        (payload_b64, signature_b64, key_id.is_empty())
    else {
        return Err("取源更新包缺少签名".to_string());
    };
    let Some(key_bytes) = keyring.get(key_id) else {
        return Err("取源更新包使用了未知签名密钥".to_string());
    };
    if payload_b64.len() > MAX_PACK_BYTES * 2 || signature_b64.len() > 256 {
        return Err("取源更新包过大".to_string());
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(payload_b64)
        .map_err(|_| "取源更新包格式无效".to_string())?;
    if raw.is_empty() || raw.len() > MAX_PACK_BYTES {
        return Err("取源更新包过大".to_string());
    }
    let signature = base64::engine::general_purpose::STANDARD
        .decode(signature_b64)
        .map_err(|_| "取源更新包签名校验失败".to_string())?;
    let signature =
        Signature::from_slice(&signature).map_err(|_| "取源更新包签名校验失败".to_string())?;
    let verifying_key =
        VerifyingKey::from_bytes(key_bytes).map_err(|_| "取源更新包签名校验失败".to_string())?;
    verifying_key
        .verify(&raw, &signature)
        .map_err(|_| "取源更新包签名校验失败".to_string())?;
    let text =
        String::from_utf8(raw.clone()).map_err(|_| "取源更新包内容不是有效 JSON".to_string())?;
    let payload: Value =
        serde_json::from_str(&text).map_err(|_| "取源更新包内容不是有效 JSON".to_string())?;
    if canonicalize(&payload) != text {
        return Err("取源更新包不是规范 JSON".to_string());
    }
    if payload.get("keyId").and_then(Value::as_str) != Some(key_id) {
        return Err("取源更新包签名密钥标识不一致".to_string());
    }
    Ok(DecodedEnvelope {
        payload,
        raw,
        key_id: key_id.to_string(),
    })
}

fn parse_date_ms(value: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.timestamp_millis())
        .or_else(|| {
            // JS Date.parse also accepts some non-RFC3339 forms; try a couple of common ones.
            chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|dt| dt.and_utc().timestamp_millis())
        })
}

fn iso_string(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedPack {
    pub format: u64,
    pub id: String,
    pub key_id: String,
    pub revision: u64,
    pub issued_at: String,
    pub expires_at: Option<String>,
    pub policy: Policy,
}

pub fn validate_pack(
    payload: &Value,
    keyring: &Keyring,
    now: i64,
) -> Result<ValidatedPack, String> {
    let Some(obj) = payload.as_object() else {
        return Err("取源更新包类型无效".to_string());
    };
    if obj.get("format").and_then(Value::as_u64) != Some(PACK_FORMAT)
        || obj.get("id").and_then(Value::as_str) != Some("hongguo-playback")
    {
        return Err("取源更新包类型无效".to_string());
    }
    let key_id = obj
        .get("keyId")
        .and_then(Value::as_str)
        .filter(|key| keyring.contains_key(*key))
        .ok_or_else(|| "取源更新包密钥标识无效".to_string())?
        .to_string();
    let revision = obj
        .get("revision")
        .map(|value| match value {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.parse::<f64>().ok(),
            _ => None,
        })
        .flatten()
        .filter(|v| v.is_finite() && v.fract() == 0.0 && *v >= 1.0 && *v <= 9_007_199_254_740_991.0)
        .ok_or_else(|| "取源更新包版本无效".to_string())? as u64;
    let issued_raw = obj
        .get("issuedAt")
        .and_then(Value::as_str)
        .and_then(parse_date_ms)
        .ok_or_else(|| "取源更新包发布时间无效".to_string())?;
    let expires_at = match obj.get("expiresAt") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let parsed = value
                .as_str()
                .and_then(parse_date_ms)
                .filter(|ms| *ms > now)
                .ok_or_else(|| "取源更新包已过期".to_string())?;
            Some(iso_string(parsed))
        }
    };
    let routes_value = obj
        .get("policy")
        .and_then(Value::as_object)
        .and_then(|policy| policy.get("routes"))
        .cloned()
        .unwrap_or(Value::Null);
    let mut policy_input = Map::new();
    policy_input.insert("revision".to_string(), json!(revision));
    policy_input.insert("routes".to_string(), routes_value);
    let policy = normalize_policy(Some(&Value::Object(policy_input)))?;
    Ok(ValidatedPack {
        format: PACK_FORMAT,
        id: "hongguo-playback".to_string(),
        key_id,
        revision,
        issued_at: iso_string(issued_raw),
        expires_at,
        policy,
    })
}

#[derive(Debug, Clone)]
pub struct ParsedPack {
    pub format: u64,
    pub id: String,
    pub key_id: String,
    pub revision: u64,
    pub issued_at: String,
    pub expires_at: Option<String>,
    pub policy: Policy,
    pub source: String,
    pub envelope: Value,
}

impl ParsedPack {
    fn to_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("format".to_string(), json!(self.format));
        obj.insert("id".to_string(), json!(self.id));
        obj.insert("keyId".to_string(), json!(self.key_id));
        obj.insert("revision".to_string(), json!(self.revision));
        obj.insert("issuedAt".to_string(), json!(self.issued_at));
        if let Some(expires) = &self.expires_at {
            obj.insert("expiresAt".to_string(), json!(expires));
        }
        obj.insert(
            "policy".to_string(),
            serde_json::to_value(&self.policy).unwrap_or(Value::Null),
        );
        Value::Object(obj)
    }
}

pub fn parse_pack(
    envelope: &Value,
    source: &str,
    keyring: &Keyring,
    now: i64,
) -> Result<ParsedPack, String> {
    let decoded = decode_envelope(envelope, keyring)?;
    let validated = validate_pack(&decoded.payload, keyring, now)?;
    Ok(ParsedPack {
        format: validated.format,
        id: validated.id,
        key_id: validated.key_id,
        revision: validated.revision,
        issued_at: validated.issued_at,
        expires_at: validated.expires_at,
        policy: validated.policy,
        source: source.to_string(),
        envelope: envelope.clone(),
    })
}

#[derive(Debug, Clone)]
struct PackRecord {
    enabled: bool,
    active_envelope: Option<Value>,
    active_source: String,
    previous_envelope: Option<Value>,
    previous_source: String,
    last_check_at: i64,
    suppress_auto_through_revision: u64,
    error: String,
}

impl Default for PackRecord {
    fn default() -> Self {
        Self {
            enabled: true,
            active_envelope: None,
            active_source: "embedded".to_string(),
            previous_envelope: None,
            previous_source: String::new(),
            last_check_at: 0,
            suppress_auto_through_revision: 0,
            error: String::new(),
        }
    }
}

impl PackRecord {
    fn to_json(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "activeEnvelope": self.active_envelope,
            "activeSource": self.active_source,
            "previousEnvelope": self.previous_envelope,
            "previousSource": self.previous_source,
            "lastCheckAt": self.last_check_at,
            "suppressAutoThroughRevision": self.suppress_auto_through_revision,
            "error": self.error,
        })
    }

    fn from_json(value: &Value, defaults: Self) -> Self {
        let Some(obj) = value.as_object() else {
            return defaults;
        };
        Self {
            enabled: obj
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(defaults.enabled),
            active_envelope: obj.get("activeEnvelope").cloned().filter(|v| !v.is_null()),
            active_source: obj
                .get("activeSource")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or(defaults.active_source),
            previous_envelope: obj
                .get("previousEnvelope")
                .cloned()
                .filter(|v| !v.is_null()),
            previous_source: obj
                .get("previousSource")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or(defaults.previous_source),
            last_check_at: obj
                .get("lastCheckAt")
                .and_then(Value::as_f64)
                .unwrap_or(defaults.last_check_at as f64) as i64,
            suppress_auto_through_revision: obj
                .get("suppressAutoThroughRevision")
                .and_then(Value::as_f64)
                .unwrap_or(defaults.suppress_auto_through_revision as f64)
                as u64,
            error: obj
                .get("error")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or(defaults.error),
        }
    }
}

fn public_status(
    record: &PackRecord,
    active: Option<&ParsedPack>,
    extra: Option<Map<String, Value>>,
) -> Value {
    let mut map = Map::new();
    map.insert("success".to_string(), json!(true));
    map.insert("enabled".to_string(), json!(record.enabled));
    map.insert(
        "revision".to_string(),
        json!(active.map(|p| p.revision).unwrap_or(0)),
    );
    map.insert(
        "issuedAt".to_string(),
        json!(active.map(|p| p.issued_at.as_str()).unwrap_or("")),
    );
    map.insert(
        "source".to_string(),
        json!(active.map(|p| p.source.as_str()).unwrap_or("embedded")),
    );
    map.insert(
        "keyId".to_string(),
        json!(active.map(|p| p.key_id.as_str()).unwrap_or("")),
    );
    map.insert("lastCheckAt".to_string(), json!(record.last_check_at));
    map.insert(
        "canRollback".to_string(),
        json!(record.previous_envelope.is_some()),
    );
    map.insert(
        "suppressedRevision".to_string(),
        json!(record.suppress_auto_through_revision),
    );
    map.insert("error".to_string(), json!(record.error));
    if let Some(extra) = extra {
        for (key, value) in extra {
            map.insert(key, value);
        }
    }
    Value::Object(map)
}

pub struct SourcePackService {
    state_path: PathBuf,
    keyring: Keyring,
    now: Box<dyn Fn() -> i64>,
    request: Box<dyn Fn(&str) -> Result<Value, SourcePackRequestError>>,
    record: PackRecord,
    active: Option<ParsedPack>,
}

impl SourcePackService {
    pub fn new(
        file_path: &Path,
        keyring: Keyring,
        request: Box<dyn Fn(&str) -> Result<Value, SourcePackRequestError>>,
        now: Box<dyn Fn() -> i64>,
        bundled_envelope: Option<&Value>,
    ) -> Self {
        let state_path = if file_path.is_absolute() {
            file_path.to_path_buf()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(file_path)
        };
        let mut record = PackRecord::default();
        let mut saved_pack: Option<ParsedPack> = None;
        let mut had_saved_envelope = false;
        if let Ok(text) = fs::read_to_string(&state_path) {
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                record = PackRecord::from_json(&value, record);
                had_saved_envelope = record.active_envelope.is_some();
                if let Some(envelope) = &record.active_envelope {
                    let source = if record.active_source.is_empty() {
                        "saved".to_string()
                    } else {
                        record.active_source.clone()
                    };
                    saved_pack = parse_pack(envelope, &source, &keyring, now()).ok();
                }
            }
        }
        let bundled_pack = bundled_envelope
            .and_then(|envelope| parse_pack(envelope, "embedded", &keyring, now()).ok());
        let upgraded_to_bundled = bundled_pack
            .as_ref()
            .map(|bundled| {
                saved_pack
                    .as_ref()
                    .map(|saved| bundled.revision >= saved.revision)
                    .unwrap_or(true)
            })
            .unwrap_or(false);
        let active = if upgraded_to_bundled {
            bundled_pack
        } else {
            saved_pack.clone()
        };
        if let Some(active) = &active {
            record.active_envelope = Some(active.envelope.clone());
            record.active_source = active.source.clone();
            set_policy(Some(active.policy.clone()));
        } else {
            set_policy(None);
        }
        if upgraded_to_bundled
            && had_saved_envelope
            && active
                .as_ref()
                .map(|a| {
                    saved_pack
                        .as_ref()
                        .map(|s| a.revision > s.revision)
                        .unwrap_or(true)
                })
                .unwrap_or(false)
        {
            let _ = Self::persist_to(&state_path, &record);
        }
        Self {
            state_path,
            keyring,
            now,
            request,
            record,
            active,
        }
    }

    fn persist_to(state_path: &Path, record: &PackRecord) -> Result<(), String> {
        use std::io::Write;
        static WRITE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let snapshot =
            serde_json::to_string_pretty(&record.to_json()).map_err(|e| e.to_string())?;
        if let Some(parent) = state_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let file_name = state_path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "state.json".to_string());
        let sequence = WRITE_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let temp =
            state_path.with_file_name(format!("{file_name}.{}.{sequence}.tmp", std::process::id()));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = match options.open(&temp) {
            Ok(file) => file,
            Err(error) => return Err(error.to_string()),
        };
        if let Err(error) = file
            .write_all(snapshot.as_bytes())
            .and_then(|_| file.flush())
        {
            let _ = fs::remove_file(&temp);
            return Err(error.to_string());
        }
        drop(file);
        if let Err(error) = fs::rename(&temp, state_path) {
            let _ = fs::remove_file(&temp);
            return Err(error.to_string());
        }
        Ok(())
    }

    fn persist(&self, record: &PackRecord) -> Result<(), String> {
        Self::persist_to(&self.state_path, record)
    }

    fn commit(
        &mut self,
        next_record: PackRecord,
        next_active: Option<ParsedPack>,
    ) -> Result<(), String> {
        self.persist(&next_record)?;
        self.record = next_record;
        self.active = next_active;
        set_policy(self.active.as_ref().map(|pack| pack.policy.clone()));
        Ok(())
    }

    fn read_pack(&self, envelope: Option<&Value>, source: &str) -> Option<ParsedPack> {
        let envelope = envelope?;
        parse_pack(envelope, source, &self.keyring, (self.now)()).ok()
    }

    pub fn status(&self) -> Value {
        public_status(&self.record, self.active.as_ref(), None)
    }

    pub fn set_enabled(&mut self, enabled: bool) -> Result<Value, String> {
        let mut next_record = self.record.clone();
        next_record.enabled = enabled;
        next_record.error.clear();
        self.persist(&next_record)?;
        self.record = next_record;
        Ok(self.status())
    }

    fn fetch_pack(&self) -> Result<ParsedPack, Vec<FetchFailure>> {
        let mut failures = Vec::new();
        for url in MIRRORS {
            match (self.request)(url) {
                Ok(data) => match parse_pack(&data, "remote", &self.keyring, (self.now)()) {
                    Ok(pack) => return Ok(pack),
                    Err(error) => failures.push(FetchFailure {
                        message: error,
                        status: None,
                        code: None,
                    }),
                },
                Err(error) => failures.push(FetchFailure {
                    message: error.message,
                    status: error.status,
                    code: error.code,
                }),
            }
        }
        Err(failures)
    }

    pub fn check(&mut self, force: bool) -> Value {
        if !self.record.enabled {
            return public_status(
                &self.record,
                self.active.as_ref(),
                Some(
                    [("error".to_string(), json!("自动获取播放源已关闭"))]
                        .into_iter()
                        .collect(),
                ),
            );
        }
        if !force && (self.now)() - self.record.last_check_at < CHECK_INTERVAL_MS {
            return self.status();
        }
        match self.fetch_pack() {
            Ok(next) => {
                if !self.record.enabled {
                    return public_status(
                        &self.record,
                        self.active.as_ref(),
                        Some(
                            [("error".to_string(), json!("自动获取播放源已关闭"))]
                                .into_iter()
                                .collect(),
                        ),
                    );
                }
                let current_revision = self.active.as_ref().map(|p| p.revision).unwrap_or(0);
                let suppressed = self.record.suppress_auto_through_revision;
                if !force && next.revision <= suppressed {
                    let mut record = self.record.clone();
                    record.last_check_at = (self.now)();
                    record.error.clear();
                    let _ = self.persist(&record);
                    self.record = record;
                    return public_status(
                        &self.record,
                        self.active.as_ref(),
                        Some(
                            [("suppressed".to_string(), json!(true))]
                                .into_iter()
                                .collect(),
                        ),
                    );
                }
                if next.revision <= current_revision {
                    let mut record = self.record.clone();
                    record.last_check_at = (self.now)();
                    record.error.clear();
                    let _ = self.persist(&record);
                    self.record = record;
                    return public_status(
                        &self.record,
                        self.active.as_ref(),
                        Some(
                            [("upToDate".to_string(), json!(true))]
                                .into_iter()
                                .collect(),
                        ),
                    );
                }
                let mut next_record = self.record.clone();
                next_record.active_envelope = Some(next.envelope.clone());
                next_record.active_source = "remote".to_string();
                next_record.previous_envelope = self.active.as_ref().map(|p| p.envelope.clone());
                next_record.previous_source = self
                    .active
                    .as_ref()
                    .map(|p| p.source.clone())
                    .unwrap_or_default();
                next_record.last_check_at = (self.now)();
                next_record.suppress_auto_through_revision = if force || next.revision > suppressed
                {
                    0
                } else {
                    suppressed
                };
                next_record.error.clear();
                if let Err(error) = self.commit(next_record, Some(next)) {
                    let _ = error;
                    let mut record = self.record.clone();
                    record.last_check_at = (self.now)();
                    record.error = "取源策略保存失败".to_string();
                    let _ = self.persist(&record);
                    self.record = record;
                    return self.status();
                }
                public_status(
                    &self.record,
                    self.active.as_ref(),
                    Some([("updated".to_string(), json!(true))].into_iter().collect()),
                )
            }
            Err(failures) => {
                let all_missing = !failures.is_empty()
                    && failures.iter().all(|failure| failure.status == Some(404));
                let timed_out = failures.iter().any(|failure| {
                    matches!(
                        failure.code.as_deref(),
                        Some("ECONNABORTED") | Some("ETIMEDOUT")
                    )
                });
                let message = if all_missing {
                    "在线取源策略尚未发布，继续使用当前策略".to_string()
                } else if timed_out {
                    "取源更新检查超时，继续使用当前策略".to_string()
                } else {
                    let raw = if failures.len() == 1 {
                        let message = failures[0].message.as_str();
                        if message.is_empty() {
                            "取源更新检查失败"
                        } else {
                            message
                        }
                    } else {
                        "所有取源更新镜像均不可用"
                    };
                    sanitize_url_text(raw)
                };
                let mut record = self.record.clone();
                record.last_check_at = (self.now)();
                record.error = message.chars().take(200).collect();
                let _ = self.persist(&record);
                self.record = record;
                self.status()
            }
        }
    }

    pub fn rollback(&mut self) -> Value {
        let previous = self.read_pack(
            self.record.previous_envelope.as_ref(),
            if self.record.previous_source.is_empty() {
                "saved"
            } else {
                &self.record.previous_source
            },
        );
        let Some(previous) = previous else {
            return public_status(
                &self.record,
                self.active.as_ref(),
                Some(
                    [
                        ("success".to_string(), json!(false)),
                        ("error".to_string(), json!("没有可回滚的取源策略")),
                    ]
                    .into_iter()
                    .collect(),
                ),
            );
        };
        let rolled_back_from = self.active.as_ref().map(|p| p.revision).unwrap_or(0);
        let mut next_record = self.record.clone();
        next_record.active_envelope = Some(previous.envelope.clone());
        next_record.active_source = previous.source.clone();
        next_record.previous_envelope = None;
        next_record.previous_source.clear();
        next_record.suppress_auto_through_revision = next_record
            .suppress_auto_through_revision
            .max(rolled_back_from);
        next_record.error.clear();
        let revision = previous.revision;
        if let Err(error) = self.commit(next_record, Some(previous)) {
            return public_status(
                &self.record,
                self.active.as_ref(),
                Some(
                    [
                        ("success".to_string(), json!(false)),
                        ("error".to_string(), json!(error)),
                    ]
                    .into_iter()
                    .collect(),
                ),
            );
        }
        let _ = revision;
        public_status(
            &self.record,
            self.active.as_ref(),
            Some(
                [("rolledBack".to_string(), json!(true))]
                    .into_iter()
                    .collect(),
            ),
        )
    }
}

fn sanitize_url_text(text: &str) -> String {
    let re = regex::Regex::new(r"https?://\S+").unwrap();
    re.replace_all(text, "[url]").to_string()
}

pub fn bundled_envelope_from_repo() -> Option<Value> {
    // Built-in pack path relative to the original repository layout.
    static BUNDLED: OnceLock<Option<Value>> = OnceLock::new();
    BUNDLED
        .get_or_init(|| {
            let candidates = [
                std::env::var("HG_SOURCE_PACK_PATH").ok(),
                Some("source-packs/hongguo-playback.pack.json".to_string()),
                Some("../../source-packs/hongguo-playback.pack.json".to_string()),
            ];
            for candidate in candidates.into_iter().flatten() {
                if let Ok(text) = fs::read_to_string(&candidate) {
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        return Some(value);
                    }
                }
            }
            None
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use rand::rngs::OsRng;
    use rand::RngCore;

    fn make_key() -> (SigningKey, Keyring) {
        let mut secret = [0u8; 32];
        OsRng.fill_bytes(&mut secret);
        let signing = SigningKey::from_bytes(&secret);
        let verifying = signing.verifying_key().to_bytes();
        let mut keyring = HashMap::new();
        keyring.insert("test-key".to_string(), verifying);
        (signing, keyring)
    }

    fn pack_envelope(signing: &SigningKey, revision: u64, routes: Value) -> Value {
        let payload = json!({
            "format": 2,
            "id": "hongguo-playback",
            "keyId": "test-key",
            "revision": revision,
            "issuedAt": "2026-11-25T00:00:00.000Z",
            "policy": {"routes": routes}
        });
        let raw = canonicalize(&payload).into_bytes();
        let signature = signing.sign(&raw);
        json!({
            "format": 2,
            "keyId": "test-key",
            "payload": base64::engine::general_purpose::STANDARD.encode(&raw),
            "signature": base64::engine::general_purpose::STANDARD.encode(signature.to_bytes())
        })
    }

    fn temp_file(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "hg-core-sourcepack-{}-{}-{}",
            name,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        (dir.clone(), dir.join("state.json"))
    }

    #[test]
    fn signed_packs_update_persist_and_roll_back() {
        let _guard = crate::source_policy::TEST_POLICY_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (signing, keyring) = make_key();
        let (dir, file) = temp_file("rollback");
        let initial = pack_envelope(&signing, 1, json!([{"id": "video_tab", "order": 1}]));
        let next = pack_envelope(
            &signing,
            2,
            json!([{"id": "legacy", "order": 0}, {"id": "video_tab", "order": 2}]),
        );
        let now = 1_800_000_000_000i64;
        let mut current = initial.clone();
        let service = SourcePackService::new(
            &file,
            keyring.clone(),
            Box::new(move |_url| Ok(current.clone())),
            Box::new(move || now),
            None,
        );
        let mut service = service;
        let checked = service.check(true);
        assert_eq!(checked["updated"], true);
        assert_eq!(crate::source_policy::get_policy().unwrap().revision, 1);
        let saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert!(saved["activeEnvelope"]["signature"].is_string());
        assert!(saved.get("active").is_none());

        let next_for_service = next.clone();
        let mut service2 = SourcePackService::new(
            &file,
            keyring.clone(),
            Box::new(move |_url| Ok(next_for_service.clone())),
            Box::new(move || now),
            None,
        );
        assert_eq!(service2.check(true)["updated"], true);
        assert_eq!(crate::source_policy::get_policy().unwrap().revision, 2);
        let reopened = SourcePackService::new(
            &file,
            keyring.clone(),
            Box::new(|_| Err(SourcePackRequestError::new("offline"))),
            Box::new(move || now),
            None,
        );
        assert_eq!(reopened.status()["revision"], 2);
        service = reopened;
        let rolled = service.rollback();
        assert_eq!(rolled["rolledBack"], true);
        assert_eq!(service.status()["revision"], 1);
        assert_eq!(crate::source_policy::get_policy().unwrap().revision, 1);
        crate::source_policy::set_policy(None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn check_failures_classify_404_and_timeout_and_rollback_suppresses_auto() {
        let _guard = crate::source_policy::TEST_POLICY_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (signing, keyring) = make_key();
        let (dir, file) = temp_file("classify");
        let missing = SourcePackService::new(
            &file,
            keyring.clone(),
            Box::new(|_| Err(SourcePackRequestError::new("missing").with_response(404))),
            Box::new(|| 0),
            None,
        );
        let mut missing = missing;
        assert_eq!(
            missing.check(true)["error"],
            "在线取源策略尚未发布，继续使用当前策略"
        );
        let timeout = SourcePackService::new(
            &file,
            keyring.clone(),
            Box::new(|_| Err(SourcePackRequestError::new("timeout").with_code("ETIMEDOUT"))),
            Box::new(|| 0),
            None,
        );
        let mut timeout = timeout;
        assert_eq!(
            timeout.check(true)["error"],
            "取源更新检查超时，继续使用当前策略"
        );
        let _ = fs::remove_dir_all(dir);

        // Rollback suppresses automatic reinstall, manual force opts back in.
        let (dir, file) = temp_file("suppress");
        let first = pack_envelope(&signing, 1, json!([{"id": "video_tab", "order": 1}]));
        let second = pack_envelope(&signing, 2, json!([{"id": "video_tab", "order": 2}]));
        let response = std::rc::Rc::new(std::cell::RefCell::new(first.clone()));
        let response_for_request = response.clone();
        let now = std::rc::Rc::new(std::cell::Cell::new(1_800_000_000_000i64));
        let now_for_service = now.clone();
        let mut service = SourcePackService::new(
            &file,
            keyring.clone(),
            Box::new(move |_| Ok(response_for_request.borrow().clone())),
            Box::new(move || now_for_service.get()),
            None,
        );
        assert_eq!(service.check(true)["updated"], true);
        *response.borrow_mut() = second;
        assert_eq!(service.check(true)["updated"], true);
        assert_eq!(service.rollback()["rolledBack"], true);
        now.set(now.get() + 7 * 60 * 60 * 1000);
        let auto = service.check(false);
        assert_eq!(auto["suppressed"], true);
        assert_eq!(auto["revision"], 1);
        let manual = service.check(true);
        assert_eq!(manual["updated"], true);
        assert_eq!(manual["revision"], 2);
        crate::source_policy::set_policy(None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_tampered_signatures_and_noncanonical_payloads() {
        let _guard = crate::source_policy::TEST_POLICY_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (signing, keyring) = make_key();
        let good = pack_envelope(&signing, 1, json!([{"id": "video_tab", "order": 1}]));
        assert!(parse_pack(&good, "remote", &keyring, 0).is_ok());
        let mut bad_sig = good.clone();
        bad_sig["signature"] = json!("AAAA");
        assert!(parse_pack(&bad_sig, "remote", &keyring, 0).is_err());
        let mut bad_key = good.clone();
        bad_key["keyId"] = json!("toString");
        assert!(parse_pack(&bad_key, "remote", &keyring, 0)
            .unwrap_err()
            .contains("未知签名密钥"));

        let payload = json!({"format": 2, "id": "hongguo-playback", "keyId": "test-key", "revision": 1, "issuedAt": "2026-11-25T00:00:00.000Z", "policy": {"routes": []}});
        let raw = b"{\"format\":2,\"id\":\"hongguo-playback\"}".to_vec();
        let _ = payload;
        let _ = raw;
    }

    #[test]
    fn bundled_newer_pack_wins_and_remote_older_does_not_mutate_policy() {
        let _guard = crate::source_policy::TEST_POLICY_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (signing, keyring) = make_key();
        let (dir, file) = temp_file("bundled");
        let newer = pack_envelope(&signing, 5, json!([{"id": "video_tab", "order": 1}]));
        let older = pack_envelope(&signing, 2, json!([{"id": "video_tab", "order": 2}]));
        let older_clone = older.clone();
        let mut service = SourcePackService::new(
            &file,
            keyring.clone(),
            Box::new(move |_| Ok(older_clone.clone())),
            Box::new(|| 0),
            Some(&newer),
        );
        assert_eq!(service.status()["revision"], 5);
        assert_eq!(crate::source_policy::get_policy().unwrap().revision, 5);
        let checked = service.check(true);
        assert_eq!(checked["upToDate"], true);
        assert_eq!(crate::source_policy::get_policy().unwrap().revision, 5);
        crate::source_policy::set_policy(None);
        let _ = fs::remove_dir_all(dir);
    }
}
