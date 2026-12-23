//! Top-level Hongguo source orchestration compatible with
//! `src/native/hongguo.js` (`fetchEpisodeListFresh`, `fetchPlayUrlFresh`,
//! `fetchPlayUrlSingle`, source failure messaging) plus App playback pacing,
//! SDK fallback, registered playback-device identity and openhongguo fallback.

use crate::playback_device::{
    DeviceError, DeviceProfile, PlaybackDeviceManager, PlaybackIdentity, RegisterError,
    RegisterRequest,
};
use hg_core::download_quality::normalize_download_quality;
use hg_net::http::{HttpRequest, HttpResponse};
use hg_sources::app_race_runtime::{AppRaceSource, RaceOptions};
use hg_sources::app_runtime::{
    fetch_app_episode_list_with, fetch_app_play_url_fresh_with, AppError, AppPlayOptions, Identity,
};
use hg_sources::app_source::{parse_app_play_model, AppParseOptions};
use hg_sources::hongguo::{
    api_post_with, fetch_episode_list_from_web_with_deadline, fetch_play_url_from_web_with,
    parse_multi_video_preload,
};
use hg_sources::openhongguo::{self, MemoryProfileStore, OpenhongguoSource, ProfileStore};
use hg_sources::transport::HttpTransport;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const PROVIDERS: [&str; 3] = ["app_race", "app", "web"];
const PROVIDER_NAMES: [(&str, &str); 6] = [
    ("web", "网页"),
    ("app", "App"),
    ("app_race", "App 多节点竞速"),
    ("sdk", "SDK"),
    ("openhongguo", "openhongguo"),
    ("api", "旧接口"),
];
const PROVIDER_BUDGETS_MS: [(&str, u64); 5] = [
    ("openhongguo", 9_000),
    ("sdk", 20_000),
    ("app", 12_000),
    ("app_race", 11_000),
    ("web", 8_000),
];

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn value_str(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn value_num(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// Failure entry returned both in `SourceUnavailable::sources` and in the
/// `fetch_play_url_single` error result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFailure {
    pub source: String,
    pub code: String,
    pub message: String,
    pub sdk_failure: bool,
    pub business_code: Option<i64>,
}

impl SourceFailure {
    fn new(source: &str, code: &str, message: &str) -> Self {
        Self {
            source: source.to_string(),
            code: code.to_string(),
            message: message.to_string(),
            sdk_failure: false,
            business_code: None,
        }
    }

    pub fn to_value(&self) -> Value {
        let mut value = json!({
            "source": self.source,
            "code": self.code,
            "message": self.message,
        });
        if self.sdk_failure {
            value["sdkFailure"] = json!(true);
        }
        if let Some(code) = self.business_code {
            value["businessCode"] = json!(code);
        }
        value
    }
}

#[derive(Clone, Debug)]
pub struct SourceUnavailable {
    pub code: String,
    pub message: String,
    pub sources: Vec<SourceFailure>,
}

impl SourceUnavailable {
    pub fn to_value(&self) -> Value {
        json!({
            "url": Value::Null,
            "spadeA": Value::Null,
            "codec": Value::Null,
            "error": self.message,
            "code": self.code,
            "sources": self.sources.iter().map(SourceFailure::to_value).collect::<Vec<_>>(),
        })
    }
}

fn classify_failure(
    source: &str,
    code: &str,
    message: &str,
    status: Option<u16>,
    sdk_detail: Option<&str>,
) -> SourceFailure {
    let mut failure = match code {
        "QUALITY_UNAVAILABLE" => {
            let msg = if message.contains("满足")
                || message.contains("清晰度")
                || message.contains("尺寸")
            {
                message.to_string()
            } else {
                "未取得满足所选清晰度的片源，未降级".to_string()
            };
            SourceFailure::new(source, "QUALITY_UNAVAILABLE", &msg)
        }
        "NO_COMPATIBLE_SOURCE" => SourceFailure::new(
            source,
            "NO_COMPATIBLE_SOURCE",
            "本集暂未提供兼容的 H.264/HEVC 片源",
        ),
        "SECURITY_BLOCKED" => {
            SourceFailure::new(source, "SECURITY_BLOCKED", "片源地址被安全校验阻止")
        }
        "ERR_WEB_MEDIA_PRIVATE" | "ERR_WEB_MEDIA_UNSAFE" => {
            SourceFailure::new(source, "SECURITY_BLOCKED", "片源地址被安全校验阻止")
        }
        "EMPTY_RESPONSE" => {
            SourceFailure::new(source, "EMPTY_RESPONSE", "播放接口返回空响应，原因尚未确认")
        }
        "ETIMEDOUT" | "ECONNABORTED" | "TIMEOUT" => {
            SourceFailure::new(source, "TIMEOUT", "请求超时")
        }
        "PUBLIC_ACCESS_LIMITED" => SourceFailure::new(
            source,
            "PUBLIC_ACCESS_LIMITED",
            if message.is_empty() {
                "官网公开片源不提供本集"
            } else {
                message
            },
        ),
        "PREVIEW_ONLY" => {
            SourceFailure::new(source, "PREVIEW_ONLY", "网页仅提供预览，未作为完整片源")
        }
        "ANONYMOUS_LIMITED" => SourceFailure::new(
            source,
            "ANONYMOUS_LIMITED",
            "匿名设备暂时受限，已短暂跳过该来源",
        ),
        "BUSINESS_REJECTED" => {
            SourceFailure::new(source, "BUSINESS_REJECTED", "接口暂时拒绝本次请求")
        }
        "MISSING_MODEL" => SourceFailure::new(source, "MISSING_MODEL", "接口未返回本集片源模型"),
        "INVALID_RESPONSE" => SourceFailure::new(source, "INVALID_RESPONSE", "片源数据无法解析"),
        "NETWORK_ERROR" | "ENOTFOUND" | "EAI_AGAIN" | "ECONNRESET" | "ECONNREFUSED"
        | "EHOSTUNREACH" | "ENETUNREACH" | "EPIPE" | "ERR_NETWORK" => SourceFailure::new(
            source,
            "NETWORK_ERROR",
            if message.is_empty() {
                "网络连接失败，请稍后重试"
            } else {
                message
            },
        ),
        _ if status.map(|s| (300..=599).contains(&s)).unwrap_or(false) => SourceFailure::new(
            source,
            &format!("HTTP_{}", status.unwrap()),
            &format!("请求失败（HTTP {}）", status.unwrap()),
        ),
        _ => SourceFailure::new(
            source,
            "NO_PLAYABLE_SOURCE",
            if message.is_empty() {
                "暂未取得有效片源"
            } else {
                message
            },
        ),
    };
    if let Some(detail) = sdk_detail.filter(|s| !s.is_empty()) {
        failure.sdk_failure = true;
        failure.message = format!("{}；{}", failure.message, detail);
    }
    failure
}

fn failure_from_app(source: &str, error: &AppError, sdk_detail: Option<&str>) -> SourceFailure {
    let mut failure = classify_failure(
        source,
        &error.code,
        &error.message,
        error.status,
        sdk_detail,
    );
    failure.business_code = error.business_code;
    failure
}

fn provider_label(id: &str) -> String {
    PROVIDER_NAMES
        .iter()
        .find(|(k, _)| *k == id)
        .map(|(_, v)| (*v).to_string())
        .unwrap_or_else(|| id.to_string())
}

fn failure_message(sources: &[SourceFailure], quality: &str, allow_lower: bool) -> String {
    let public_limited = sources.iter().any(|s| s.code == "PUBLIC_ACCESS_LIMITED");
    if let Some(sdk_failure) = sources.iter().find(|s| s.sdk_failure) {
        let quality_part = if quality == "auto" {
            ""
        } else {
            &format!("（所选清晰度 {quality}，未降级）")
        };
        let public_part = if public_limited {
            "；官网公开片源也不提供本集"
        } else {
            ""
        };
        return format!(
            "本集取源失败{quality_part}：{}{public_part}。请稍后重试或在官方 App 确认可播情况。",
            sdk_failure.message
        );
    }
    if public_limited {
        return "官网公开片源不提供本集，当前 App 取源也未返回完整地址。请稍后重试；若该集只对官方 App 开放，请在官方 App 观看。".into();
    }
    let quality = if allow_lower { "auto" } else { quality };
    let quality_part = if quality == "auto" {
        ""
    } else {
        &format!("（所选清晰度 {quality}，未降级）")
    };
    let details = sources
        .iter()
        .map(|s| format!("{}：{}", provider_label(&s.source), s.message))
        .collect::<Vec<_>>()
        .join("；");
    format!("本集取源失败{quality_part}：{details}。请重试或在官方 App 确认可播情况。")
}

fn result_short_side(result: &Value) -> i64 {
    let width = value_num(result.get("width")).unwrap_or(f64::NAN);
    let height = value_num(result.get("height")).unwrap_or(f64::NAN);
    if width.is_finite() && width > 0.0 && height.is_finite() && height > 0.0 {
        return width.min(height) as i64;
    }
    let quality = value_str(result.get("quality"));
    let digits: String = quality.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<i64>().ok().map(|v| v * 1).unwrap_or(0)
}

fn meets_requested_quality(result: &Value, quality: &str, prefer_h264: bool) -> bool {
    if result
        .get("url")
        .and_then(Value::as_str)
        .map(|s| s.is_empty())
        .unwrap_or(true)
    {
        return false;
    }
    if quality == "auto" {
        if prefer_h264 {
            return true;
        }
        let pixels = result_short_side(result);
        return pixels == 0 || pixels >= 1080;
    }
    let target: i64 = quality
        .trim_end_matches(|c: char| !c.is_ascii_digit())
        .parse()
        .unwrap_or(0);
    target == 0 || result_short_side(result) >= target
}

fn accept_or_defer(
    mut result: Value,
    defer_lower: bool,
    quality: &str,
    prefer_h264: bool,
    best_lower: &mut Option<Value>,
) -> Option<Value> {
    if result
        .get("url")
        .and_then(Value::as_str)
        .map(|s| s.is_empty())
        .unwrap_or(true)
    {
        return None;
    }
    if !defer_lower || meets_requested_quality(&result, quality, prefer_h264) {
        return Some(result);
    }
    let short = result_short_side(&result);
    let best_short = best_lower.as_ref().map(result_short_side).unwrap_or(-1);
    if best_lower.is_none() || short > best_short {
        *best_lower = Some(result);
    }
    None
}

#[derive(Clone, Debug, Default)]
pub struct PlayUrlOptions {
    pub sid: Option<String>,
    pub quality: String,
    pub allow_lower_quality: bool,
    pub prefer_h264: bool,
    pub prefer_codec: String,
    pub content_type: String,
    pub skip_web: bool,
    pub source_order: Option<Vec<String>>,
    pub strict_source_order: bool,
    pub sdk_priority: bool,
    pub sdk_batch_vids: Vec<Value>,
    pub sdk_fresh: bool,
    pub bypass_cache: bool,
}

impl PlayUrlOptions {
    pub fn new(quality: &str) -> Result<Self, String> {
        let normalized = normalize_download_quality(Some(quality))?;
        Ok(Self {
            quality: normalized.to_string(),
            content_type: "1004".into(),
            ..Self::default()
        })
    }
}

#[derive(Clone)]
pub struct EpisodeListOptions {
    pub deadline_ms: i64,
    pub content_type: Option<String>,
}

impl Default for EpisodeListOptions {
    fn default() -> Self {
        Self {
            deadline_ms: 0,
            content_type: None,
        }
    }
}

type SdkResolver = Box<dyn FnMut(&str, &str, u64) -> Option<Value> + Send>;

fn default_sdk_resolver(vid: &str, content_type: &str, _timeout_ms: u64) -> Option<Value> {
    hg_sources::sdk_playback::resolve_sdk_playback(vid, content_type)
}

fn host_identity(device_id: &str, iid: &str, cdid: &str, profile: &DeviceProfile) -> Identity {
    Identity {
        device_id: device_id.to_string(),
        iid: iid.to_string(),
        cdid: cdid.to_string(),
        profile_id: profile.id.to_string(),
        device_model: profile.device_model.to_string(),
        device_brand: profile.device_brand.to_string(),
        device_manufacturer: profile.device_manufacturer.to_string(),
        os_version: profile.os_version.to_string(),
        os_api: profile.os_api as u32,
        density_dpi: profile.density_dpi as u32,
        resolution: profile.resolution.to_string(),
        build_id: profile.build_id.to_string(),
    }
}

/// Shared live source service. One instance owns the registered playback
/// device, App race health state, pacing queue/rejection state and the
/// openhongguo anonymous profile store.
pub struct SourceService<T: HttpTransport> {
    transport: Arc<T>,
    pub device: PlaybackDeviceManager,
    pub race: AppRaceSource,
    openhongguo: Option<OpenhongguoSource<Arc<T>>>,
    sdk_resolver: SdkResolver,
    playback_ready_at: i64,
    playback_rejection: Option<AppError>,
    playback_identity_reset_at: i64,
    playback_empty_rounds: i64,
    playback_lock: Arc<std::sync::Mutex<()>>,
}

impl<T: HttpTransport + 'static> SourceService<T> {
    pub fn new(transport: Arc<T>) -> Self {
        let source_profile_dir = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|v| !v.is_empty())
            .map(|v| {
                std::path::PathBuf::from(v)
                    .join("openhongguo")
                    .join("anonymous.json")
            })
            .unwrap_or_else(|| {
                std::path::PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
                    .join(".config")
                    .join("openhongguo")
                    .join("anonymous.json")
            });
        let store: Arc<dyn ProfileStore> = Arc::new(
            hg_sources::openhongguo::FileProfileStore::new(source_profile_dir),
        );
        let openhongguo = OpenhongguoSource::new(
            Arc::clone(&transport),
            store,
            openhongguo::default_source_client_options(),
            openhongguo::ANONYMOUS_LIMIT_COOLDOWN_MS,
        )
        .ok();
        Self {
            transport,
            device: PlaybackDeviceManager::default_manager(),
            race: AppRaceSource::new(),
            openhongguo,
            sdk_resolver: Box::new(default_sdk_resolver),
            playback_ready_at: 0,
            playback_rejection: None,
            playback_identity_reset_at: 0,
            playback_empty_rounds: 0,
            playback_lock: Arc::new(std::sync::Mutex::new(())),
        }
    }

    pub fn disable_openhongguo(mut self) -> Self {
        self.openhongguo = None;
        self
    }

    pub fn with_memory_openhongguo(mut self) -> Self {
        self.openhongguo = OpenhongguoSource::new(
            Arc::clone(&self.transport),
            Arc::new(MemoryProfileStore::new()),
            openhongguo::default_source_client_options(),
            openhongguo::ANONYMOUS_LIMIT_COOLDOWN_MS,
        )
        .ok();
        self
    }

    pub fn with_sdk_resolver<F>(mut self, resolver: F) -> Self
    where
        F: FnMut(&str, &str, u64) -> Option<Value> + Send + 'static,
    {
        self.sdk_resolver = Box::new(resolver);
        self
    }

    fn register_request(transport: &Arc<T>, req: &RegisterRequest) -> Result<Value, RegisterError> {
        let mut headers = std::collections::HashMap::new();
        for (name, value) in &req.headers {
            headers.insert(name.clone(), value.clone());
        }
        let timeout = req.timeout_ms.max(1) as u64;
        let treatment = HttpRequest {
            method: req.method.clone(),
            url: req.url.clone(),
            headers,
            body: Some(req.data.clone()),
            timeout_ms: timeout,
            max_redirects: 5,
            max_bytes: 8 * 1024 * 1024,
        };
        let response: HttpResponse = transport.send(&treatment).map_err(|error| {
            let lower = error.to_ascii_lowercase();
            if lower.contains("timeout") || error.contains("超时") {
                RegisterError::code("ETIMEDOUT")
            } else if lower.contains("connect") || lower.contains("dns") || error.contains("连接")
            {
                RegisterError::code("ERR_NETWORK")
            } else {
                RegisterError::code("ERR_NETWORK")
            }
        })?;
        if !(200..300).contains(&response.status) {
            return Err(RegisterError::status(response.status));
        }
        if response.body.is_empty() {
            return Err(RegisterError::code("EMPTY_RESPONSE"));
        }
        serde_json::from_slice::<Value>(&response.body)
            .map_err(|_| RegisterError::code("INVALID_RESPONSE"))
    }

    fn identity_from_manager(
        device: &mut PlaybackDeviceManager,
        transport: &Arc<T>,
    ) -> Result<Identity, DeviceError> {
        let mut request = |req: &RegisterRequest| Self::register_request(transport, req);
        let identity: PlaybackIdentity = device.get_playback_device(&mut request)?;
        let profile = device.device_profile_for_identity(&identity).clone();
        Ok(host_identity(
            &identity.device_id,
            &identity.iid,
            &identity.cdid,
            &profile,
        ))
    }

    pub fn playback_identity(&mut self) -> Result<Identity, DeviceError> {
        let transport = Arc::clone(&self.transport);
        Self::identity_from_manager(&mut self.device, &transport)
    }

    pub fn reset_playback_identity(&mut self, rotate: bool) {
        self.device.reset_playback_device(rotate);
    }

    fn app_options(&self, options: &PlayUrlOptions) -> AppPlayOptions {
        AppPlayOptions {
            parse: AppParseOptions {
                quality: Some(options.quality.clone()),
                allow_lower_quality: options.allow_lower_quality,
                prefer_h264: options.prefer_h264,
                prefer_codec: Some(options.prefer_codec.clone()),
                source_provider: None,
            },
            content_type: options.content_type.clone(),
            v8_fallback: false,
        }
    }

    fn resolve_sdk(
        &mut self,
        vid: &str,
        content_type: &str,
        timeout_ms: u64,
        options: &PlayUrlOptions,
    ) -> Result<Option<Value>, SourceFailure> {
        let raw = (self.sdk_resolver)(vid, content_type, timeout_ms);
        let Some(raw) = raw else {
            return Ok(None);
        };
        let model = raw.get("model").cloned().unwrap_or(Value::Null);
        let user_agent = raw
            .get("userAgent")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let parse_options = AppParseOptions {
            quality: Some(options.quality.clone()),
            allow_lower_quality: options.allow_lower_quality,
            prefer_h264: options.prefer_h264,
            prefer_codec: Some(options.prefer_codec.clone()),
            source_provider: Some("sdk".into()),
        };
        match parse_app_play_model(Some(&model), vid, &parse_options, false, false, 0.0) {
            Ok(mut parsed) => {
                parsed["sourceProvider"] = json!("sdk");
                parsed["userAgent"] = json!(user_agent);
                if let Some(variants) = parsed.get_mut("variants").and_then(Value::as_array_mut) {
                    for variant in variants {
                        variant["userAgent"] = json!(user_agent);
                    }
                }
                Ok(Some(parsed))
            }
            Err(error) => Err(classify_failure(
                "sdk",
                &error.code,
                &error.message,
                None,
                None,
            )),
        }
    }

    fn legacy_model_fallback(
        &self,
        vid: &str,
        content_type: &str,
        options: &PlayUrlOptions,
    ) -> Result<Option<Value>, String> {
        let body = json!({
            "biz_param": {
                "detail_page_version": 0,
                "device_level": 3,
                "disable_digg_stat": false,
                "need_all_video_definition": true,
                "need_mp4_align": false,
                "use_os_player": false,
                "use_server_dns": false,
                "video_platform": 1024
            },
            "dr_scene": "preload",
            "mixed_video_id_map": { content_type: [vid] },
        });
        let payload = api_post_with(
            self.transport.as_ref(),
            "/novel/player/multi_video_model/preload/v1",
            &body,
            6000,
            None,
        )?;
        let item = payload
            .get("data")
            .and_then(|d| d.get(vid))
            .cloned()
            .unwrap_or(json!({}));
        let Some(model_text) = item.get("video_model").and_then(Value::as_str) else {
            return Ok(None);
        };
        let Ok(model) = serde_json::from_str::<Value>(model_text) else {
            return Ok(None);
        };
        let parse_options = AppParseOptions {
            quality: Some(options.quality.clone()),
            allow_lower_quality: options.allow_lower_quality,
            prefer_h264: options.prefer_h264,
            prefer_codec: Some(options.prefer_codec.clone()),
            source_provider: Some("api".into()),
        };
        let parsed = parse_app_play_model(Some(&model), vid, &parse_options, false, false, 0.0)
            .map_err(|e| e.message)?;
        let mut object = parsed.as_object().cloned().unwrap_or_default();
        object.insert("source".into(), json!("api"));
        object.insert("vid".into(), json!(vid));
        Ok(Some(Value::Object(object)))
    }

    fn authorize_order(&self, options: &PlayUrlOptions) -> Result<Vec<String>, String> {
        const KNOWN: [&str; 5] = ["app_race", "app", "web", "sdk", "openhongguo"];
        let base = match &options.source_order {
            Some(order) if options.strict_source_order => order
                .iter()
                .filter(|id| KNOWN.contains(&id.as_str()))
                .cloned()
                .collect::<Vec<_>>(),
            Some(order) => {
                let mut out = Vec::new();
                for id in order {
                    if KNOWN.contains(&id.as_str()) && !out.contains(id) {
                        out.push(id.clone());
                    }
                }
                for id in PROVIDERS {
                    if !out.iter().any(|v| v == id) {
                        out.push(id.to_string());
                    }
                }
                out
            }
            None => PROVIDERS.iter().map(|s| s.to_string()).collect(),
        };
        if base.is_empty() {
            return Err("播放源顺序中没有可用来源".into());
        }
        Ok(base)
    }

    pub fn fetch_play_url_fresh(
        &mut self,
        raw_vid: &str,
        options: &PlayUrlOptions,
    ) -> Result<Value, SourceUnavailable> {
        let vid = raw_vid.trim().to_string();
        if vid.is_empty() || vid.len() > 30 || !vid.bytes().all(|b| b.is_ascii_digit()) {
            return Err(SourceUnavailable {
                code: "INVALID_OPTIONS".into(),
                message: "分集编号无效".into(),
                sources: Vec::new(),
            });
        }
        let quality = normalize_download_quality(Some(&options.quality))
            .unwrap_or("auto")
            .to_string();
        let allow_lower = options.allow_lower_quality && quality != "auto";
        let content_type = if options.content_type == "1001" || options.content_type == "1004" {
            options.content_type.clone()
        } else {
            "1004".into()
        };
        let sid = options.sid.clone();
        let prefer_h264 = options.prefer_h264;
        let prefer_codec =
            if !prefer_h264 && (options.prefer_codec == "h264" || options.prefer_codec == "hevc") {
                options.prefer_codec.clone()
            } else {
                String::new()
            };
        let mut order = self
            .authorize_order(options)
            .map_err(|message| SourceUnavailable {
                code: "INVALID_OPTIONS".into(),
                message,
                sources: Vec::new(),
            })?;
        let is_web_token_vid = {
            let mut chars = vid.chars();
            let starts = chars.next() == Some('v');
            starts
                && vid.len() > 10
                && vid[1..]
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_digit())
                    .unwrap_or(false)
                && vid[1..].contains('_')
                && vid
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        };
        if options.skip_web && order.iter().any(|id| id == "web") {
            order.retain(|id| id != "web");
            order.push("web".into());
        }
        if quality != "auto" && allow_lower && order.iter().any(|id| id == "web") {
            order.retain(|id| id != "web");
            order.push("web".into());
        }
        if is_web_token_vid && order.iter().any(|id| id == "web") {
            order = vec!["web".into()];
        }
        let mut sources: Vec<SourceFailure> = Vec::new();
        let mut best_lower: Option<Value> = None;
        let defer_lower = allow_lower || (quality == "auto" && !prefer_h264);

        for provider in order {
            if provider == "web" && best_lower.is_some() {
                break;
            }
            match provider.as_str() {
                "app" => {
                    let mut identity = match self.playback_identity() {
                        Ok(id) => id,
                        Err(error) => {
                            sources.push(classify_failure(
                                "app",
                                &error.code,
                                &error.message,
                                None,
                                None,
                            ));
                            continue;
                        }
                    };
                    let app_options = self.app_options(options);
                    let mut rotated = false;
                    let mut app_result = fetch_app_play_url_fresh_with(
                        self.transport.as_ref(),
                        &vid,
                        &identity,
                        &app_options,
                        now_ms(),
                    );
                    if let Err(error) = &app_result {
                        if error.code == "BUSINESS_REJECTED"
                            && error.business_code == Some(110001)
                            && !rotated
                        {
                            rotated = true;
                            self.reset_playback_identity(false);
                            match self.playback_identity() {
                                Ok(id) => {
                                    identity = id;
                                    app_result = fetch_app_play_url_fresh_with(
                                        self.transport.as_ref(),
                                        &vid,
                                        &identity,
                                        &app_options,
                                        now_ms(),
                                    );
                                }
                                Err(identity_error) => {
                                    sources.push(classify_failure(
                                        "app",
                                        &identity_error.code,
                                        &identity_error.message,
                                        None,
                                        None,
                                    ));
                                }
                            }
                        }
                    }
                    match app_result {
                        Ok(result) => {
                            if let Some(accepted) = accept_or_defer(
                                result,
                                defer_lower,
                                &quality,
                                prefer_h264,
                                &mut best_lower,
                            ) {
                                return Ok(accepted);
                            }
                        }
                        Err(error) => {
                            sources.push(failure_from_app("app", &error, None));
                            if error.code == "EMPTY_RESPONSE" {
                                continue;
                            }
                        }
                    }
                    if quality != "auto" && !allow_lower {
                        continue;
                    }
                    match self.legacy_model_fallback(&vid, &content_type, options) {
                        Ok(Some(result)) => {
                            if let Some(accepted) = accept_or_defer(
                                result,
                                defer_lower,
                                &quality,
                                prefer_h264,
                                &mut best_lower,
                            ) {
                                return Ok(accepted);
                            }
                        }
                        Ok(None) | Err(_) => {
                            sources.push(SourceFailure::new(
                                "api",
                                "NO_PLAYABLE_SOURCE",
                                "暂未取得有效片源",
                            ));
                        }
                    }
                }
                "app_race" => {
                    let mut race_options = RaceOptions {
                        parse: AppParseOptions {
                            quality: Some(quality.clone()),
                            allow_lower_quality: allow_lower,
                            prefer_h264,
                            prefer_codec: Some(prefer_codec.clone()),
                            source_provider: None,
                        },
                        content_type: content_type.clone(),
                        budget_ms: PROVIDER_BUDGETS_MS
                            .iter()
                            .find(|(k, _)| *k == "app_race")
                            .map(|(_, v)| *v),
                        bypass_cache: options.sdk_fresh,
                        batch_vids: options.sdk_batch_vids.clone(),
                    };
                    match self
                        .race
                        .fetch_play_url(Arc::clone(&self.transport), &vid, &race_options)
                    {
                        Ok(result) => {
                            if let Some(accepted) = accept_or_defer(
                                result,
                                defer_lower,
                                &quality,
                                prefer_h264,
                                &mut best_lower,
                            ) {
                                return Ok(accepted);
                            }
                        }
                        Err(error) => {
                            sources.push(failure_from_app("app_race", &error, None));
                        }
                    }
                    let _ = &mut race_options;
                }
                "sdk" => {
                    let timeout = PROVIDER_BUDGETS_MS
                        .iter()
                        .find(|(k, _)| *k == "sdk")
                        .map(|(_, v)| *v)
                        .unwrap_or(20_000);
                    match self.resolve_sdk(&vid, &content_type, timeout, options) {
                        Ok(Some(result)) => {
                            if let Some(accepted) = accept_or_defer(
                                result,
                                defer_lower,
                                &quality,
                                prefer_h264,
                                &mut best_lower,
                            ) {
                                return Ok(accepted);
                            }
                        }
                        Ok(None) => {
                            sources.push(SourceFailure::new(
                                "sdk",
                                "SDK_UNAVAILABLE",
                                "SDK 取源不可用",
                            ));
                        }
                        Err(failure) => sources.push(failure),
                    }
                }
                "web" => {
                    if quality != "auto" && !allow_lower {
                        sources.push(SourceFailure::new(
                            "web",
                            "QUALITY_UNAVAILABLE",
                            &format!("未选择允许降级到官网公开片源（{quality}）"),
                        ));
                        continue;
                    }
                    let mut failures: Vec<SourceFailure> = Vec::new();
                    let result = fetch_play_url_from_web_with(
                        self.transport.as_ref(),
                        &vid,
                        sid.as_deref(),
                        |failure| {
                            let code = value_str(failure.get("code"));
                            let message = value_str(failure.get("message"));
                            failures.push(classify_failure("web", &code, &message, None, None));
                        },
                    );
                    sources.extend(failures);
                    if !result.is_null() {
                        if let Some(accepted) = accept_or_defer(
                            result,
                            defer_lower,
                            &quality,
                            prefer_h264,
                            &mut best_lower,
                        ) {
                            return Ok(accepted);
                        }
                    }
                }
                "openhongguo" => {
                    let Some(source) = self.openhongguo.as_ref() else {
                        sources.push(SourceFailure::new(
                            "openhongguo",
                            "SDK_UNAVAILABLE",
                            "openhongguo 暂不可用",
                        ));
                        continue;
                    };
                    let mut request = json!({
                        "quality": quality,
                        "allowLowerQuality": allow_lower,
                        "preferH264": prefer_h264,
                        "preferCodec": prefer_codec,
                    });
                    if options.sdk_fresh {
                        request["fresh"] = json!(true);
                    }
                    match source.resolve(&vid, &request) {
                        Ok(result) => {
                            if let Some(accepted) = accept_or_defer(
                                result,
                                defer_lower,
                                &quality,
                                prefer_h264,
                                &mut best_lower,
                            ) {
                                return Ok(accepted);
                            }
                        }
                        Err(error) => {
                            sources.push(classify_failure(
                                "openhongguo",
                                &error.code,
                                &error.message,
                                if error.http_status == 0 {
                                    None
                                } else {
                                    Some(error.http_status)
                                },
                                None,
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(lower) = best_lower {
            return Ok(lower);
        }
        let message = failure_message(&sources, &quality, allow_lower);
        Err(SourceUnavailable {
            code: "SOURCE_UNAVAILABLE".into(),
            message,
            sources,
        })
    }

    /// Cached-compatible single-playback wrapper matching `fetchPlayUrlSingle`:
    /// errors are returned as `{url:null, error, code?, sources?}` values.
    pub fn fetch_play_url_single(&mut self, vid: &str, options: &PlayUrlOptions) -> Value {
        match self.fetch_play_url_fresh(vid, options) {
            Ok(mut result) => {
                if let Some(obj) = result.as_object_mut() {
                    obj.entry("url".to_string()).or_insert(Value::Null);
                }
                result
            }
            Err(error) => error.to_value(),
        }
    }

    /// Episode list fallback chain matching `fetchEpisodeListFresh`:
    /// openhongguo -> register-backed App detail -> official web -> legacy preload API.
    pub fn fetch_episode_list_fresh(
        &mut self,
        series_id: &str,
        options: &EpisodeListOptions,
    ) -> Result<Value, String> {
        let sid = series_id.to_string();
        if sid.is_empty() || sid.len() > 30 || !sid.bytes().all(|b| b.is_ascii_digit()) {
            return Err("红果剧集编号无效".into());
        }
        let overall_deadline = if options.deadline_ms > 0 {
            options.deadline_ms
        } else {
            now_ms() + 25_000
        };
        let content_type = options.content_type.clone();
        let mut sdk_error: Option<(String, String)> = None;
        // 1. openhongguo (budget half of remaining, capped at 9s)
        let remaining = overall_deadline - now_ms();
        if remaining <= 0 {
            sdk_error = Some(("ETIMEDOUT".into(), "请求超时".into()));
        } else if let Some(source) = self.openhongguo.as_ref() {
            let timeout = 9_000i64.min((remaining / 2).max(1));
            let mut list_options = json!({"deadline": now_ms() + timeout});
            if let Some(ct) = content_type.as_deref().filter(|s| !s.is_empty()) {
                list_options["content_type"] = json!(ct);
            }
            match source.list(&sid, &list_options) {
                Ok(result) => return Ok(result),
                Err(error) => sdk_error = Some((error.code.clone(), error.message.clone())),
            }
        } else {
            sdk_error = Some(("SDK_UNAVAILABLE".into(), "openhongguo 暂不可用".into()));
        }
        // 2. signed App video_detail/v1 fallback
        let mut app_error: Option<(String, String)> = None;
        let app_remaining = overall_deadline - now_ms();
        if app_remaining <= 0 {
            app_error = Some(("ETIMEDOUT".into(), "请求超时".into()));
        } else {
            let app_timeout = (app_remaining as f64 * 0.6) as i64;
            let app_deadline = now_ms() + app_timeout.min(9_000);
            let transport = Arc::clone(&self.transport);
            let device = &mut self.device;
            let mut identity_result: Result<Identity, AppError> =
                Self::identity_from_manager(device, &transport)
                    .map_err(|e| AppError::new(&e.message, &e.code));
            let reset_requested = std::cell::Cell::new(false);
            let result = fetch_app_episode_list_with(
                transport.as_ref(),
                &sid,
                content_type.as_deref(),
                app_deadline,
                || {
                    if reset_requested.replace(false) {
                        device.reset_playback_device(false);
                        identity_result = Err(AppError::new("设备已重置", "DEVICE_RESET"));
                    }
                    if identity_result.is_err() {
                        identity_result = Self::identity_from_manager(device, &transport)
                            .map_err(|e| AppError::new(&e.message, &e.code));
                    }
                    identity_result.clone()
                },
                || {
                    reset_requested.set(true);
                },
                now_ms(),
            );
            match result {
                Ok(detail) => return Ok(detail),
                Err(error) => app_error = Some((error.code.clone(), error.message.clone())),
            }
        }
        // 3. official web
        let mut web_error: Option<String> = None;
        match fetch_episode_list_from_web_with_deadline(
            self.transport.as_ref(),
            &sid,
            Some(overall_deadline),
        ) {
            Ok(web) => {
                if web.get("complete").and_then(Value::as_bool) != Some(false) {
                    return Ok(web);
                }
                let total = web
                    .get("episodes")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                let expected = web
                    .get("episode_count")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                web_error = Some(format!("官网仅返回 {total}/{expected} 集预览"));
            }
            Err(error) => web_error = Some(error),
        }
        // 4. legacy preload API
        let body = json!({
            "biz_param": {
                "detail_page_version": 0,
                "disable_digg_stat": false,
                "image_shrink_datas_str": "W3siaW1hZ2VfdHlwZSI6MywiaW1hZ2Vfd2lkdGgiOjkwMCwic2hyaW5rX3R5cGUiOjN9LHsiaW1hZ2VfdHlwZSI6NCwiaW1hZ2Vfd2lkdGgiOjcyLCJzaHJpbmtfdHlwZSI6NH1d\n",
                "need_all_video_definition": false,
                "need_mp4_align": false,
                "screen_width_px": "900",
                "source": 7,
                "use_os_player": false,
                "use_server_dns": false
            },
            "dr_scene": "preload",
            "series_id": sid,
        });
        match api_post_with(
            self.transport.as_ref(),
            "/novel/player/multi_video_detail/preload/v1",
            &body,
            25_000,
            Some(overall_deadline),
        )
        .and_then(|payload| parse_multi_video_preload(&payload, &sid))
        {
            Ok(detail) => Ok(detail),
            Err(api_error) => {
                let describe = |entry: &Option<(String, String)>| -> String {
                    let Some((code, message)) = entry else {
                        return "暂不可用".into();
                    };
                    let code = code.as_str();
                    if code == "ETIMEDOUT"
                        || code == "ECONNABORTED"
                        || code == "TIMEOUT"
                        || message.contains("超时")
                    {
                        "请求超时".into()
                    } else if code == "DEVICE_REJECTED" {
                        "匿名设备被拒".into()
                    } else if code == "DEVICE_REGISTRATION_FAILED" {
                        "匿名设备注册失败".into()
                    } else if code == "RATE_LIMITED" {
                        "请求过于频繁".into()
                    } else if code == "BUSINESS_REJECTED" {
                        "接口暂时拒绝请求".into()
                    } else if code == "EMPTY_RESPONSE" {
                        "接口返回空响应".into()
                    } else if code == "SECURITY_BLOCKED" {
                        "请求被安全校验阻止".into()
                    } else if code == "INVALID_OPTIONS" {
                        "剧集编号无效".into()
                    } else if code == "INVALID_RESPONSE" {
                        "分集列表不完整或数据异常".into()
                    } else if code == "CONTENT_UNAVAILABLE" {
                        "剧集暂不可用".into()
                    } else if [
                        "ENOTFOUND",
                        "EAI_AGAIN",
                        "ECONNRESET",
                        "ECONNREFUSED",
                        "EHOSTUNREACH",
                        "ENETUNREACH",
                        "EPIPE",
                        "ERR_NETWORK",
                        "TRANSPORT",
                    ]
                    .contains(&code)
                    {
                        "网络连接失败".into()
                    } else {
                        "暂不可用".into()
                    }
                };
                let app_part = if app_error.is_some() {
                    format!("，App详情（{}）", describe(&app_error))
                } else {
                    String::new()
                };
                Err(format!(
                    "获取分集失败：openhongguo（{}）{app_part}，官网数据源（{}），备用接口（{api_error}）",
                    describe(&sdk_error),
                    web_error.unwrap_or_else(|| "加载失败".into())
                ))
            }
        }
    }

    /// App catalog/search helpers using the shared registered device identity.
    pub fn search_app(
        &mut self,
        keyword: &str,
        page: i64,
        cursor: Option<&Value>,
    ) -> Result<Value, AppError> {
        let identity = self
            .playback_identity()
            .map_err(|e| AppError::new(&e.message, &e.code))?;
        hg_sources::app_runtime::search_app_with(
            self.transport.as_ref(),
            keyword,
            page,
            cursor,
            &identity,
            now_ms(),
        )
    }

    pub fn new_releases(&self, keyword: &str) -> Result<Value, String> {
        let deadline = now_ms() + 8_000;
        let detailed = hg_sources::app_runtime::fetch_app_new_releases_with(
            self.transport.as_ref(),
            2,
            deadline,
            now_ms(),
        )
        .map_err(|e| e.message)?;
        let results = detailed
            .get("matches")
            .or_else(|| detailed.get("results"))
            .cloned()
            .unwrap_or(json!([]));
        Ok(
            json!({"results": results, "partial": detailed.get("partial").cloned().unwrap_or(json!(false))}),
        )
    }

    pub fn openhongguo_search(&self, keyword: &str, options: &Value) -> Result<Value, String> {
        self.openhongguo
            .as_ref()
            .ok_or_else(|| "openhongguo 暂不可用".to_string())?
            .search(keyword, options)
            .map_err(|e| e.message)
    }

    pub fn openhongguo_client(&self) -> Option<&OpenhongguoSource<Arc<T>>> {
        self.openhongguo.as_ref()
    }

    // Keep the App pacing fields wired: callers may drive paced playback through
    // `fetch_play_url_paced` (serializes requests and enforces the 1s gap).
    pub fn fetch_play_url_paced(&mut self, raw_vid: &str, options: &PlayUrlOptions) -> Value {
        let lock = Arc::clone(&self.playback_lock);
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let wait = self.playback_ready_at - now_ms();
        if wait > 0 {
            std::thread::sleep(std::time::Duration::from_millis(wait as u64));
        }
        if let Some(rejected) = self.playback_rejection.clone() {
            if rejected.code == "BUSINESS_REJECTED" && rejected.business_code != Some(110001) {
                let failure = failure_from_app("app", &rejected, None);
                return SourceUnavailable {
                    code: "SOURCE_UNAVAILABLE".into(),
                    message: failure.message.clone(),
                    sources: vec![failure],
                }
                .to_value();
            }
        }
        let result = self.fetch_play_url_single(raw_vid, options);
        let Some(sources) = result.get("sources").and_then(Value::as_array) else {
            self.playback_ready_at = self.playback_ready_at.max(now_ms() + 1000);
            return result;
        };
        let has = |code: &str| {
            sources
                .iter()
                .any(|source| value_str(source.get("code")) == code)
        };
        let empty_or_timeout = has("EMPTY_RESPONSE") || has("TIMEOUT");
        if empty_or_timeout {
            self.playback_empty_rounds += 1;
            if self.playback_empty_rounds >= 2
                && now_ms() - self.playback_identity_reset_at >= 30_000
            {
                self.device.reset_playback_device(false);
                self.playback_identity_reset_at = now_ms();
                self.playback_empty_rounds = 0;
            }
        } else {
            self.playback_empty_rounds += 1;
            if self.playback_empty_rounds >= 14 {
                self.playback_empty_rounds = 0;
            }
        }
        let explicit_rejection = sources.iter().find(|source| {
            let code = value_str(source.get("code"));
            let business = source.get("businessCode").and_then(Value::as_i64);
            (code == "HTTP_403" || code == "HTTP_429")
                || (code == "BUSINESS_REJECTED" && business != Some(110001))
                || (code == "DEVICE_REGISTRATION_FAILED"
                    && ["BUSINESS_REJECTED", "HTTP_403", "HTTP_429"]
                        .contains(&value_str(source.get("registrationFailure")).as_str()))
        });
        if let Some(rejected) = explicit_rejection {
            let code = value_str(rejected.get("code"));
            let message = value_str(rejected.get("message"));
            let mut error = AppError::new(
                if message.is_empty() {
                    "接口拒绝"
                } else {
                    &message
                },
                &code,
            );
            error.business_code = rejected.get("businessCode").and_then(Value::as_i64);
            self.playback_rejection = Some(error);
        }
        self.playback_ready_at = self.playback_ready_at.max(now_ms() + 1000);
        result
    }

    pub fn pacing_snapshot(&self) -> Value {
        json!({
            "readyAt": self.playback_ready_at,
            "rejected": self.playback_rejection.as_ref().map(|e| json!({"code": e.code, "message": e.message, "businessCode": e.business_code})),
            "identityResetAt": self.playback_identity_reset_at,
            "emptyRounds": self.playback_empty_rounds,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hg_sources::transport::HttpTransport;
    use std::sync::Mutex;

    struct Mock {
        requests: Mutex<Vec<HttpRequest>>,
        handler: Box<dyn Fn(&HttpRequest) -> Result<HttpResponse, String> + Send + Sync>,
    }

    impl HttpTransport for Mock {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
            self.requests.lock().unwrap().push(request.clone());
            (self.handler)(request)
        }
    }

    fn response(status: u16, body: impl Into<String>, request: &HttpRequest) -> HttpResponse {
        HttpResponse {
            status,
            headers: Default::default(),
            body: body.into().into_bytes(),
            final_url: request.url.clone(),
        }
    }

    #[test]
    fn sdk_provider_parses_model_and_sets_user_agent() {
        let transport = Arc::new(Mock {
            requests: Mutex::new(Vec::new()),
            handler: Box::new(|req| Ok(response(404, "", req))),
        });
        let sdk_model = json!({
            "video_list": [{
                "main_url": "https://v3.qznovelvod.com/a.mp4",
                "backup_url": "https://v3.qznovelvod.com/b.mp4",
                "video_meta": {"codec_type": "h264", "definition": "1080p"},
                "width": 1080,
                "height": 1920,
                "encrypt_info": {"encrypt": false}
            }],
            "video_duration": 60
        });
        let mut service = SourceService::new(transport)
            .disable_openhongguo()
            .with_sdk_resolver(move |_vid, _ct, _timeout| {
                Some(json!({
                    "model": sdk_model,
                    "userAgent": "okhttp/4.12.0"
                }))
            });
        let mut options = PlayUrlOptions::new("auto").unwrap();
        options.source_order = Some(vec!["sdk".into()]);
        options.strict_source_order = true;
        let result = service.fetch_play_url_single("7412345678901234567", &options);
        assert_eq!(result["url"], "https://v3.qznovelvod.com/a.mp4");
        assert_eq!(result["sourceProvider"], "sdk");
        assert_eq!(result["userAgent"], "okhttp/4.12.0");
        assert!(result.get("variants").is_some());
        let invalid_options = PlayUrlOptions::new("4k").unwrap_err();
        assert!(invalid_options.contains("清晰度无效"));
    }

    #[test]
    fn episode_list_falls_back_to_web_when_openhongguo_disabled_and_app_fails() {
        let html = format!(
            "<script>window._ROUTER_DATA={}</script>",
            json!({"loaderData": {"player_(series_id)/page": {
                "isSuccess": true,
                "seriesDetail": {"series_id": "7412345678901234567", "series_name": "好剧", "series_cover": "https://p3-novel.byteimg.com/a.heic",
                    "vid_list": ["7412345678901234567", "7412345678901234568"], "accessible_episode_cnt": 2, "episode_cnt": 2}
            }}})
        );
        let transport = Arc::new(Mock {
            requests: Mutex::new(Vec::new()),
            handler: Box::new(move |req| {
                if req.url.contains("hongguoduanju.com") {
                    Ok(response(200, html.clone(), req))
                } else {
                    Ok(response(503, "", req))
                }
            }),
        });
        let mut service = SourceService::new(transport).disable_openhongguo();
        let result = service
            .fetch_episode_list_fresh("7412345678901234567", &EpisodeListOptions::default())
            .unwrap();
        assert_eq!(result["source"], "web");
        assert_eq!(result["total"], 2);
        assert_eq!(result["complete"], true);
        assert!(service
            .fetch_episode_list_fresh("not-a-series", &EpisodeListOptions::default())
            .unwrap_err()
            .contains("编号无效"));
    }

    #[test]
    fn provider_failures_are_mapped_to_source_errors() {
        let transport = Arc::new(Mock {
            requests: Mutex::new(Vec::new()),
            handler: Box::new(|req| Ok(response(503, "", req))),
        });
        let mut service = SourceService::new(transport)
            .disable_openhongguo()
            .with_sdk_resolver(|_, _, _| None);
        let mut options = PlayUrlOptions::new("1080p").unwrap();
        options.source_order = Some(vec!["sdk".into(), "web".into()]);
        options.strict_source_order = true;
        let result = service.fetch_play_url_single("7412345678901234567", &options);
        assert!(result["url"].is_null());
        assert!(result.get("error").is_some());
        // Strict source order with web disabled by non-lower-quality option reports web refusal.
        assert_eq!(result["code"], "SOURCE_UNAVAILABLE");
        let sources = result["sources"].as_array().unwrap();
        assert_eq!(sources[0]["source"], "sdk");
        assert_eq!(sources[1]["source"], "web");
        assert_eq!(sources[1]["code"], "QUALITY_UNAVAILABLE");
    }
    #[test]
    fn web_provider_returns_360p_fallback_as_last_resort() {
        let transport = Arc::new(Mock {
            requests: Mutex::new(Vec::new()),
            handler: Box::new(|req| {
                if req.url.contains("fallback-play-info") {
                    Ok(response(
                        200,
                        json!({
                            "base_resp": {"StatusCode": 0},
                            "main_url": "https://v3.qznovelvod.com/public.mp4",
                            "url_expire": (now_ms() / 1000) + 3600
                        })
                        .to_string(),
                        req,
                    ))
                } else {
                    Ok(response(503, "", req))
                }
            }),
        });
        let mut service = SourceService::new(transport).disable_openhongguo();
        let mut options = PlayUrlOptions::new("auto").unwrap();
        options.source_order = Some(vec!["web".into()]);
        options.strict_source_order = true;
        let result = service.fetch_play_url_single("7412345678901234567", &options);
        assert_eq!(result["url"], "https://v3.qznovelvod.com/public.mp4");
        assert_eq!(result["quality"], "360p");
        assert_eq!(result["fallback"], true);
        assert!(result["notice"].as_str().unwrap_or("").contains("360P"));
    }
}
