//! Proxy manager compatible with `src/native/proxy-config.js`,
//! `src/native/proxy-manager.js` and `src/native/proxy-ipc.js`.
//!
//! Pure configuration parsing lives in `hg-core::proxy`; this module adds the
//! runtime session/authentication/environment controller and the live
//! connectivity probe. All side effects go through injectable traits so the
//! behavior is testable offline.

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use hg_core::proxy::*;

/// Chromium-style session proxy configuration. Serialized field names mirror
/// Electron's `session.setProxy` payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionProxy {
    pub mode: String,
    #[serde(rename = "proxyRules", skip_serializing_if = "Option::is_none")]
    pub proxy_rules: Option<String>,
}

impl SessionProxy {
    pub fn direct() -> Self {
        Self {
            mode: "direct".to_string(),
            proxy_rules: None,
        }
    }

    pub fn system() -> Self {
        Self {
            mode: "system".to_string(),
            proxy_rules: None,
        }
    }

    pub fn fixed(rule: &str) -> Self {
        Self {
            mode: "fixed_servers".to_string(),
            proxy_rules: Some(rule.to_string()),
        }
    }
}

/// A network session controlled by the proxy manager. In Electron these map
/// to `session.defaultSession`, `autoUpdater.netSession`, and the account web
/// session.
pub trait ProxySession: Send + Sync {
    fn session_id(&self) -> u64;
    fn set_proxy(&self, config: &SessionProxy) -> Result<(), String>;
    fn clear_auth_cache(&self) -> Result<(), String> {
        Ok(())
    }
    fn close_all_connections(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyAuthChallenge {
    #[serde(default)]
    pub is_proxy: bool,
    pub host: String,
    pub port: u16,
}

impl ProxyAuthChallenge {
    pub fn proxy(host: &str, port: u16) -> Self {
        Self {
            is_proxy: true,
            host: host.to_string(),
            port,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyStartupResult {
    pub fallback: bool,
    pub reason: String,
    #[serde(rename = "fallbackError")]
    pub fallback_error: String,
}

impl Default for ProxyStartupResult {
    fn default() -> Self {
        Self {
            fallback: false,
            reason: String::new(),
            fallback_error: String::new(),
        }
    }
}

struct ManagerState {
    version: u64,
    desired: Option<ResolvedProxy>,
    active_auth: Option<ProxyAuth>,
    session_proxy_configs: HashMap<u64, String>,
    env: HashMap<String, String>,
}

struct Shared {
    config: Arc<ProxyConfig>,
    sessions_provider: Box<dyn Fn() -> Vec<Arc<dyn ProxySession>> + Send + Sync>,
    log: Option<Box<dyn Fn(&str) + Send + Sync>>,
    state: Mutex<ManagerState>,
}

#[derive(Debug, Clone)]
struct ApplyFailure {
    version_changed: bool,
    message: String,
}

impl ApplyFailure {
    fn version_changed() -> Self {
        Self {
            version_changed: true,
            message: "代理设置已被更新".to_string(),
        }
    }

    fn failed(message: impl Into<String>) -> Self {
        Self {
            version_changed: false,
            message: message.into(),
        }
    }
}

#[derive(Clone)]
pub struct ProxyManager {
    shared: Arc<Shared>,
}

fn normalize_host(value: &str) -> String {
    value
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_lowercase()
}

fn session_key(
    config: &ProxyConfig,
    resolved: &ResolvedProxy,
) -> (SessionProxy, Option<ProxyAuth>, String) {
    let mut auth: Option<ProxyAuth> = None;
    let proxy = if resolved.mode == "custom" && resolved.url.is_some() {
        match config.rule_for_session(resolved) {
            Some(SessionRule {
                rule,
                auth: rule_auth,
            }) => {
                auth = rule_auth;
                SessionProxy::fixed(&rule)
            }
            None => SessionProxy::system(),
        }
    } else if resolved.mode == "direct" {
        SessionProxy::direct()
    } else {
        SessionProxy::system()
    };
    let auth_digest = match &auth {
        Some(value) => {
            let encoded = serde_json::to_string(value).unwrap_or_default();
            let digest = Sha256::digest(encoded.as_bytes());
            digest
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        }
        None => String::new(),
    };
    let key = serde_json::to_string(&json!([proxy, auth_digest])).unwrap_or_default();
    (proxy, auth, key)
}

fn direct_settings(settings: &Value) -> Value {
    let mut next = settings.as_object().cloned().unwrap_or_default();
    next.insert("proxy_enabled".to_string(), Value::Bool(false));
    next.insert(
        "proxy_mode".to_string(),
        Value::String("direct".to_string()),
    );
    Value::Object(next)
}

impl ProxyManager {
    pub fn new(
        config: ProxyConfig,
        sessions_provider: impl Fn() -> Vec<Arc<dyn ProxySession>> + Send + Sync + 'static,
    ) -> Self {
        Self::with_logger(config, sessions_provider, None)
    }

    pub fn with_logger(
        config: ProxyConfig,
        sessions_provider: impl Fn() -> Vec<Arc<dyn ProxySession>> + Send + Sync + 'static,
        log: Option<Box<dyn Fn(&str) + Send + Sync>>,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                config: Arc::new(config),
                sessions_provider: Box::new(sessions_provider),
                log,
                state: Mutex::new(ManagerState {
                    version: 0,
                    desired: None,
                    active_auth: None,
                    session_proxy_configs: HashMap::new(),
                    env: HashMap::new(),
                }),
            }),
        }
    }

    pub fn config(&self) -> Arc<ProxyConfig> {
        self.shared.config.clone()
    }

    fn current_version(shared: &Shared) -> u64 {
        shared.state.lock().unwrap().version
    }

    fn reapply_desired_for_session(
        shared: &Shared,
        session: &Arc<dyn ProxySession>,
    ) -> Result<(), String> {
        for _ in 0..8 {
            let (desired, version) = {
                let state = shared.state.lock().unwrap();
                (state.desired.clone(), state.version)
            };
            let Some(resolved) = desired else {
                return Ok(());
            };
            let (proxy, _auth, key) = session_key(&shared.config, &resolved);
            if let Err(error) = session.set_proxy(&proxy) {
                return Err(error);
            }
            if Self::current_version(shared) != version {
                shared
                    .state
                    .lock()
                    .unwrap()
                    .session_proxy_configs
                    .remove(&session.session_id());
                continue;
            }
            let _ = session.clear_auth_cache();
            let _ = session.close_all_connections();
            if Self::current_version(shared) != version {
                shared
                    .state
                    .lock()
                    .unwrap()
                    .session_proxy_configs
                    .remove(&session.session_id());
                continue;
            }
            shared
                .state
                .lock()
                .unwrap()
                .session_proxy_configs
                .insert(session.session_id(), key);
            return Ok(());
        }
        Err("代理设置已被更新".to_string())
    }

    fn apply_to_sessions(
        shared: &Shared,
        resolved: &ResolvedProxy,
        expected_version: u64,
        sessions: &[Arc<dyn ProxySession>],
    ) -> Result<(), ApplyFailure> {
        let (proxy, auth, key) = session_key(&shared.config, resolved);
        for session in sessions.iter() {
            let session_id = session.session_id();
            if Self::current_version(shared) != expected_version {
                let _ = Self::reapply_desired_for_session(shared, session);
                return Err(ApplyFailure::version_changed());
            }
            let cached = shared
                .state
                .lock()
                .unwrap()
                .session_proxy_configs
                .get(&session_id)
                .cloned();
            if cached.as_deref() == Some(key.as_str()) {
                continue;
            }
            if let Err(error) = session.set_proxy(&proxy) {
                return Err(ApplyFailure::failed(error));
            }
            if Self::current_version(shared) != expected_version {
                shared
                    .state
                    .lock()
                    .unwrap()
                    .session_proxy_configs
                    .remove(&session_id);
                let _ = Self::reapply_desired_for_session(shared, session);
                return Err(ApplyFailure::version_changed());
            }
            if let Err(error) = session.clear_auth_cache() {
                return Err(ApplyFailure::failed(error));
            }
            if Self::current_version(shared) != expected_version {
                shared
                    .state
                    .lock()
                    .unwrap()
                    .session_proxy_configs
                    .remove(&session_id);
                let _ = Self::reapply_desired_for_session(shared, session);
                return Err(ApplyFailure::version_changed());
            }
            if let Err(error) = session.close_all_connections() {
                return Err(ApplyFailure::failed(error));
            }
            if Self::current_version(shared) != expected_version {
                shared
                    .state
                    .lock()
                    .unwrap()
                    .session_proxy_configs
                    .remove(&session_id);
                let _ = Self::reapply_desired_for_session(shared, session);
                return Err(ApplyFailure::version_changed());
            }
            shared
                .state
                .lock()
                .unwrap()
                .session_proxy_configs
                .insert(session_id, key.clone());
        }
        if Self::current_version(shared) != expected_version {
            return Err(ApplyFailure::version_changed());
        }
        shared.state.lock().unwrap().active_auth = auth;
        Ok(())
    }

    /// Apply proxy settings to every configured session and environment.
    pub fn apply(&self, settings: &Value) -> Result<ResolvedProxy, String> {
        let shared = &self.shared;
        let resolved = shared.config.resolve(Some(settings));
        let expected_version = {
            let mut state = shared.state.lock().unwrap();
            state.version += 1;
            state.desired = Some(resolved.clone());
            state.version
        };
        let sessions = (shared.sessions_provider)();
        match Self::apply_to_sessions(shared, &resolved, expected_version, &sessions) {
            Ok(()) => {}
            Err(failure) if failure.version_changed => {
                return Err("代理设置已被更新".to_string());
            }
            Err(_) => {
                return Err("设置网络代理失败，请重试。".to_string());
            }
        }
        {
            let mut state = shared.state.lock().unwrap();
            if state.version != expected_version {
                return Err("代理设置已被更新".to_string());
            }
            let mut env = std::mem::take(&mut state.env);
            shared.config.apply_to_env(&resolved, &mut env);
            state.env = env;
        }
        if let Some(log) = &shared.log {
            log(&format!("[Proxy] mode={}", resolved.mode));
        }
        Ok(resolved)
    }

    /// Apply settings with a deadline. A late completion is guarded by the
    /// version counter and cannot overwrite a newer route or env snapshot.
    pub fn with_timeout(&self, settings: &Value, timeout_ms: u64) -> Result<ResolvedProxy, String> {
        let manager = self.clone();
        let settings = settings.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = manager.apply(&settings);
            let _ = sender.send(result);
        });
        match receiver.recv_timeout(Duration::from_millis(timeout_ms.max(1))) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err("代理启动超时".to_string()),
            Err(RecvTimeoutError::Disconnected) => Err("代理启动失败".to_string()),
        }
    }

    /// Validate the saved draft then apply it with a 15-second deadline. On
    /// failure, temporarily fall back to direct mode (5-second deadline)
    /// without rewriting the persisted settings.
    pub fn startup(&self, settings: &Value) -> ProxyStartupResult {
        let reason = match self.shared.config.validate_draft(Some(settings)) {
            Ok(()) => match self.with_timeout(settings, 15_000) {
                Ok(_) => {
                    return ProxyStartupResult::default();
                }
                Err(error) => error,
            },
            Err(error) => error,
        };
        let fallback_settings = direct_settings(settings);
        let fallback_error = match self.with_timeout(&fallback_settings, 5_000) {
            Ok(_) => String::new(),
            Err(error) => error,
        };
        ProxyStartupResult {
            fallback: true,
            reason,
            fallback_error,
        }
    }

    /// Apply an already-resolved route to a specific list of sessions.
    pub fn apply_to_session(
        &self,
        resolved: &ResolvedProxy,
        sessions: Option<Vec<Arc<dyn ProxySession>>>,
        expected_version: Option<u64>,
    ) -> Result<(), String> {
        let shared = &self.shared;
        let expected = expected_version.unwrap_or_else(|| Self::current_version(shared));
        let list = sessions.unwrap_or_else(|| (shared.sessions_provider)());
        match Self::apply_to_sessions(shared, resolved, expected, &list) {
            Ok(()) => Ok(()),
            Err(failure) if failure.version_changed => Err("代理设置已被更新".to_string()),
            Err(failure) => Err(failure.message),
        }
    }

    /// Resolve and apply the current desired route (or explicit settings) to
    /// one additional session such as the updater session.
    pub fn apply_current_to_session(
        &self,
        settings: Option<&Value>,
        session: Arc<dyn ProxySession>,
    ) -> Result<ResolvedProxy, String> {
        let resolved = match settings {
            Some(settings) => self.shared.config.resolve(Some(settings)),
            None => self
                .shared
                .state
                .lock()
                .unwrap()
                .desired
                .clone()
                .unwrap_or_else(|| self.shared.config.resolve(None)),
        };
        self.apply_to_session(&resolved, Some(vec![session]), None)?;
        Ok(resolved)
    }

    pub fn matches(&self, challenge: &ProxyAuthChallenge) -> bool {
        if !challenge.is_proxy {
            return false;
        }
        let state = self.shared.state.lock().unwrap();
        let Some(active) = state.active_auth.as_ref() else {
            return false;
        };
        normalize_host(&challenge.host) == normalize_host(&active.host)
            && challenge.port == active.port
    }

    pub fn auth_for_challenge(&self, challenge: &ProxyAuthChallenge) -> Option<(String, String)> {
        if !self.matches(challenge) {
            return None;
        }
        self.active_auth()
            .map(|auth| (auth.username, auth.password))
    }

    pub fn active_auth(&self) -> Option<ProxyAuth> {
        self.shared.state.lock().unwrap().active_auth.clone()
    }

    pub fn desired(&self) -> Option<ResolvedProxy> {
        self.shared.state.lock().unwrap().desired.clone()
    }

    pub fn version(&self) -> u64 {
        Self::current_version(&self.shared)
    }

    pub fn session_proxy_configs(&self) -> HashMap<u64, String> {
        self.shared
            .state
            .lock()
            .unwrap()
            .session_proxy_configs
            .clone()
    }

    pub fn env_snapshot(&self) -> HashMap<String, String> {
        self.shared.state.lock().unwrap().env.clone()
    }
}

fn elapsed_ms(started: Instant) -> i64 {
    started.elapsed().as_millis() as i64
}

fn proxy_status_json(config: &ProxyConfig, settings: &Value) -> Value {
    let resolved = config.resolve(Some(settings));
    let enabled = settings.get("proxy_enabled").and_then(Value::as_bool) == Some(true);
    let url = config.public_url(resolved.url.as_deref());
    let effective = resolved.mode != "direct" && resolved.url.is_some();
    json!({
        "enabled": enabled,
        "mode": resolved.mode,
        "url": url,
        "effective": effective,
    })
}

/// IPC `get-proxy-status` equivalent.
pub fn get_proxy_status(config: &ProxyConfig, settings: &Value) -> Value {
    proxy_status_json(config, settings)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReply {
    pub status: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeFailure {
    pub code: String,
    pub message: String,
    pub timeout: bool,
    pub tls: bool,
}

impl ProbeFailure {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            timeout: false,
            tls: false,
        }
    }
}

/// Network probe used by `test-proxy`. Implementations receive the resolved
/// proxy route so system-mode drafts test the startup environment snapshot.
pub trait ProxyProbe: Send + Sync {
    fn probe(
        &self,
        url: &str,
        resolved: &ResolvedProxy,
        timeout_ms: u64,
    ) -> Result<ProbeReply, ProbeFailure>;
}

pub struct ReqwestProxyProbe;

fn classify_reqwest_error(error: &reqwest::Error) -> ProbeFailure {
    let mut details = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        details.push(' ');
        details.push_str(&cause.to_string());
        source = cause.source();
    }
    let lower = details.to_lowercase();
    let mut failure = ProbeFailure::new("", details.clone());
    if error.is_timeout() || lower.contains("timed out") || lower.contains("timeout") {
        failure.code = "ETIMEDOUT".to_string();
        failure.timeout = true;
    } else if lower.contains("certificate")
        || lower.contains("unknownissuer")
        || lower.contains("self-signed")
        || lower.contains("self signed")
        || lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("invalid peer")
        || lower.contains("notvalidforname")
    {
        failure.code = "UNABLE_TO_VERIFY_LEAF_SIGNATURE".to_string();
        failure.tls = true;
    } else if lower.contains("refused") || lower.contains("connection refused") {
        failure.code = "ECONNREFUSED".to_string();
    } else if lower.contains("dns") || lower.contains("lookup") || lower.contains("resolve") {
        failure.code = "ENOTFOUND".to_string();
    } else if error.is_connect() {
        failure.code = "ECONNREFUSED".to_string();
    }
    failure
}

impl ProxyProbe for ReqwestProxyProbe {
    fn probe(
        &self,
        url: &str,
        resolved: &ResolvedProxy,
        timeout_ms: u64,
    ) -> Result<ProbeReply, ProbeFailure> {
        let proxy = crate::http::proxy_mode_for_resolved(resolved);
        let builder = crate::http::base_client_builder_follow(&proxy, timeout_ms, 5)
            .map_err(|message| ProbeFailure::new("EINVALIDPROXY", message))?;
        let client = builder
            .build()
            .map_err(|error| ProbeFailure::new("ECLIENT", error.to_string()))?;
        let response = client
            .request(Method::GET, url)
            .header("User-Agent", "Mozilla/5.0")
            .send()
            .map_err(|error| classify_reqwest_error(&error))?;
        Ok(ProbeReply {
            status: response.status().as_u16(),
        })
    }
}

fn tls_code(code: &str) -> bool {
    matches!(
        code,
        "UNABLE_TO_VERIFY_LEAF_SIGNATURE"
            | "UNABLE_TO_GET_ISSUER_CERT_LOCALLY"
            | "CERT_HAS_EXPIRED"
            | "DEPTH_ZERO_SELF_SIGNED_CERT"
            | "SELF_SIGNED_CERT_IN_CHAIN"
            | "ERR_TLS_CERT_ALTNAME_INVALID"
    )
}

/// IPC `test-proxy` equivalent.
pub fn test_proxy(config: &ProxyConfig, settings: &Value, probe: &dyn ProxyProbe) -> Value {
    let resolved = config.resolve(Some(settings));
    if resolved.mode == "custom" && resolved.url.is_none() {
        return json!({"success": false, "error": "请填写完整的代理地址与端口"});
    }
    if resolved.url.is_some() && config.request_option(&resolved).is_none() {
        return json!({"success": false, "error": "代理地址格式无效"});
    }
    let started = Instant::now();
    match probe.probe(DEFAULT_TEST_URL, &resolved, 12_000) {
        Ok(reply) => {
            let ms = elapsed_ms(started);
            if (200..400).contains(&reply.status) {
                let via = config
                    .public_url(resolved.url.as_deref())
                    .unwrap_or_else(|| "(直连)".to_string());
                json!({
                    "success": true,
                    "elapsed": ms,
                    "mode": resolved.mode,
                    "via": via,
                    "message": format!("红果官网连接正常（HTTP {}，耗时 {}ms）", reply.status, ms),
                })
            } else {
                json!({
                    "success": false,
                    "error": format!("请求返回 HTTP {}（耗时 {}ms）", reply.status, ms),
                })
            }
        }
        Err(failure) => {
            let ms = elapsed_ms(started);
            let code = failure.code.clone();
            let mut hint = config.public_error(
                if failure.message.is_empty() {
                    "代理连接失败"
                } else {
                    &failure.message
                },
                Some(settings),
                Some(&resolved),
            );
            if tls_code(&code) || failure.tls {
                let shown = if code.is_empty() {
                    "TLS_ERROR"
                } else {
                    code.as_str()
                };
                hint = format!(
                    "测试站点证书校验失败，连接已拒绝；请检查系统时间、证书链或代理的 HTTPS 配置（{shown}）"
                );
            } else if code == "ECONNREFUSED" && !hint.contains("代理端口拒绝连接") {
                hint = "代理端口拒绝连接，请确认代理软件已启动、端口填写正确".to_string();
            } else if failure.timeout || code == "ETIMEDOUT" || code == "ECONNABORTED" {
                hint = "连接超时，请检查代理地址/端口或代理是否可用".to_string();
            } else if code == "ENOTFOUND" {
                hint = "无法解析代理地址，请检查主机名".to_string();
            } else if hint.contains("407") {
                hint = "代理需要认证，请填写用户名与密码".to_string();
            }
            json!({
                "success": false,
                "error": format!("{hint}（耗时 {ms}ms）"),
                "code": code,
            })
        }
    }
}

/// Load the proxy environment snapshot used by `ProxyConfig`.
pub fn snapshot_env_from_process() -> HashMap<String, String> {
    let mut env = HashMap::new();
    for key in PROXY_ENV_KEYS {
        if let Ok(value) = std::env::var(key) {
            env.insert(key.to_string(), value);
        }
    }
    env
}

/// Convenience for tests and callers that want to check whether a session
/// proxy decision requires a credential handshake.
pub fn auth_required(resolved: &ResolvedProxy, config: &ProxyConfig) -> bool {
    config
        .rule_for_session(resolved)
        .map(|rule| rule.auth.is_some())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    struct FakeSession {
        id: u64,
        proxy_calls: Mutex<Vec<SessionProxy>>,
        cleared: AtomicUsize,
        closed: AtomicUsize,
        blocker: Mutex<Option<Arc<dyn Fn(&SessionProxy) -> Result<(), String> + Send + Sync>>>,
    }

    impl FakeSession {
        fn new(id: u64) -> Arc<Self> {
            Arc::new(Self {
                id,
                proxy_calls: Mutex::new(Vec::new()),
                cleared: AtomicUsize::new(0),
                closed: AtomicUsize::new(0),
                blocker: Mutex::new(None),
            })
        }

        fn calls(&self) -> Vec<SessionProxy> {
            self.proxy_calls.lock().unwrap().clone()
        }
    }

    impl ProxySession for FakeSession {
        fn session_id(&self) -> u64 {
            self.id
        }

        fn set_proxy(&self, config: &SessionProxy) -> Result<(), String> {
            let blocker = self.blocker.lock().unwrap().clone();
            if let Some(blocker) = blocker {
                blocker(config)?;
            }
            self.proxy_calls.lock().unwrap().push(config.clone());
            Ok(())
        }

        fn clear_auth_cache(&self) -> Result<(), String> {
            self.cleared.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn close_all_connections(&self) -> Result<(), String> {
            self.closed.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn build_manager(
        env_pairs: &[(&str, &str)],
        sessions: Vec<Arc<FakeSession>>,
    ) -> (ProxyManager, Vec<Arc<FakeSession>>) {
        let config = ProxyConfig::new(&env(env_pairs), None);
        let boxed: Vec<Arc<dyn ProxySession>> = sessions
            .iter()
            .map(|session| session.clone() as Arc<dyn ProxySession>)
            .collect();
        let provider = boxed.clone();
        let manager = ProxyManager::new(config, move || provider.clone());
        (manager, sessions)
    }

    #[test]
    fn applies_custom_proxy_to_sessions_env_and_auth() {
        let session = FakeSession::new(1);
        let (manager, sessions) = build_manager(&[], vec![session.clone()]);
        let settings = json!({
            "proxy_enabled": true,
            "proxy_mode": "custom",
            "proxy_host": "127.0.0.1",
            "proxy_port": "7890",
            "proxy_username": "fixture",
            "proxy_password": "secret",
        });
        let resolved = manager.apply(&settings).unwrap();
        assert_eq!(resolved.mode, "custom");
        assert_eq!(session.calls().len(), 1);
        assert_eq!(session.calls()[0].mode, "fixed_servers");
        assert_eq!(
            session.calls()[0].proxy_rules.as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(session.cleared.load(Ordering::SeqCst), 1);
        assert_eq!(session.closed.load(Ordering::SeqCst), 1);
        let env = manager.env_snapshot();
        assert_eq!(
            env.get("HTTPS_PROXY").map(String::as_str),
            Some("http://fixture:secret@127.0.0.1:7890")
        );
        let auth = manager.active_auth().unwrap();
        assert_eq!(auth.username, "fixture");
        assert_eq!(auth.password, "secret");
        assert!(manager.matches(&ProxyAuthChallenge::proxy("127.0.0.1", 7890)));
        assert!(manager.matches(&ProxyAuthChallenge::proxy("[127.0.0.1]", 7890)));
        assert!(!manager.matches(&ProxyAuthChallenge {
            is_proxy: false,
            host: "127.0.0.1".into(),
            port: 7890,
        }));
        assert!(!manager.matches(&ProxyAuthChallenge::proxy("evil.invalid", 7890)));
        assert_eq!(
            manager.auth_for_challenge(&ProxyAuthChallenge::proxy("127.0.0.1", 7890)),
            Some(("fixture".to_string(), "secret".to_string()))
        );

        // Identical settings do not touch sessions again.
        manager.apply(&settings).unwrap();
        assert_eq!(sessions[0].calls().len(), 1);

        // Direct mode switches sessions, clears auth, and removes proxy env.
        manager
            .apply(&json!({"proxy_enabled": true, "proxy_mode": "direct"}))
            .unwrap();
        assert_eq!(sessions[0].calls().last().unwrap().mode, "direct");
        assert!(manager.active_auth().is_none());
        assert!(!manager.matches(&ProxyAuthChallenge::proxy("127.0.0.1", 7890)));
        assert!(manager.env_snapshot().get("HTTPS_PROXY").is_none());

        // System mode restores the exact original environment snapshot.
        let session2 = FakeSession::new(2);
        let (manager2, _) = build_manager(
            &[
                ("HTTPS_PROXY", "http://upper:80"),
                ("https_proxy", ""),
                ("NO_PROXY", "*"),
            ],
            vec![session2.clone()],
        );
        manager2
            .apply(&json!({"proxy_enabled": true, "proxy_mode": "system"}))
            .unwrap();
        assert_eq!(session2.calls().last().unwrap().mode, "system");
        let env = manager2.env_snapshot();
        assert_eq!(
            env.get("HTTPS_PROXY").map(String::as_str),
            Some("http://upper:80")
        );
        assert_eq!(env.get("https_proxy").map(String::as_str), Some(""));
        assert_eq!(env.get("NO_PROXY").map(String::as_str), Some("*"));
    }

    #[test]
    fn startup_validates_and_falls_back_to_direct_without_rewriting_settings() {
        let session = FakeSession::new(1);
        let config = ProxyConfig::new(&env(&[]), None);
        let boxed: Vec<Arc<dyn ProxySession>> = vec![session.clone()];
        let provider = boxed.clone();
        let manager = ProxyManager::new(config, move || provider.clone());
        let invalid = json!({
            "proxy_enabled": true,
            "proxy_mode": "custom",
            "proxy_host": "ftp://127.0.0.1",
            "proxy_port": "21",
        });
        let result = manager.startup(&invalid);
        assert!(result.fallback);
        assert!(result.reason.contains("HTTP"));
        assert_eq!(result.fallback_error, "");
        assert_eq!(session.calls().last().unwrap().mode, "direct");
        let desired = manager.desired().unwrap();
        assert_eq!(desired.mode, "direct");
        assert!(manager.active_auth().is_none());

        // A valid custom route succeeds without fallback.
        let session2 = FakeSession::new(2);
        let config2 = ProxyConfig::new(&env(&[]), None);
        let boxed2: Vec<Arc<dyn ProxySession>> = vec![session2.clone()];
        let provider2 = boxed2.clone();
        let manager2 = ProxyManager::new(config2, move || provider2.clone());
        let result2 = manager2.startup(&json!({
            "proxy_enabled": true,
            "proxy_mode": "custom",
            "proxy_host": "127.0.0.1",
            "proxy_port": 19192,
        }));
        assert!(!result2.fallback);
        assert_eq!(session2.calls().last().unwrap().mode, "fixed_servers");
    }

    #[test]
    fn timed_out_proxy_cannot_overwrite_completed_direct_fallback() {
        let session = FakeSession::new(1);
        let (manager, sessions) = build_manager(&[], vec![session.clone()]);
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let gate_for_blocker = gate.clone();
        *session.blocker.lock().unwrap() = Some(Arc::new(move |config: &SessionProxy| {
            if config.mode == "fixed_servers" {
                let (lock, condvar) = &*gate_for_blocker;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = condvar.wait(released).unwrap();
                }
            }
            Ok(())
        }));
        let custom = json!({
            "proxy_enabled": true,
            "proxy_mode": "custom",
            "proxy_host": "127.0.0.1",
            "proxy_port": 7890,
        });
        let timed = manager.with_timeout(&custom, 5);
        assert!(timed.unwrap_err().contains("超时"));

        // Completed direct fallback while the old custom worker is blocked.
        manager.apply(&json!({"proxy_enabled": false})).unwrap();
        assert!(manager.env_snapshot().get("HTTPS_PROXY").is_none());
        assert_eq!(sessions[0].calls().last().unwrap().mode, "direct");

        // Release the late worker; it must re-apply the current direct route
        // and must not restore the old proxy environment.
        {
            let (lock, condvar) = &*gate;
            *lock.lock().unwrap() = true;
            condvar.notify_all();
        }
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(5));
            if sessions[0].calls().last().unwrap().mode == "direct" {
                break;
            }
        }
        // Give the late worker a final moment to misbehave if the guard failed.
        std::thread::sleep(Duration::from_millis(20));
        assert!(manager.env_snapshot().get("HTTPS_PROXY").is_none());
        assert_eq!(sessions[0].calls().last().unwrap().mode, "direct");
        assert!(manager.active_auth().is_none());
        assert_eq!(manager.desired().unwrap().mode, "direct");
    }

    #[test]
    fn session_apply_with_expected_version_rejects_stale_writes() {
        let session = FakeSession::new(9);
        let (manager, _) = build_manager(&[], vec![session.clone()]);
        manager.apply(&json!({"proxy_enabled": false})).unwrap();
        let stale_version = manager.version();
        manager
            .apply(&json!({
                "proxy_enabled": true,
                "proxy_mode": "custom",
                "proxy_host": "127.0.0.1",
                "proxy_port": 7890,
            }))
            .unwrap();
        let old = ResolvedProxy {
            mode: "custom".into(),
            url: Some("http://127.0.0.1:1111".into()),
        };
        let error = manager
            .apply_to_session(&old, Some(vec![session.clone()]), Some(stale_version))
            .unwrap_err();
        assert_eq!(error, "代理设置已被更新");
        assert_eq!(
            session.calls().last().unwrap().proxy_rules.as_deref(),
            Some("http://127.0.0.1:7890")
        );
    }

    #[test]
    fn test_proxy_and_status_route_probe_without_mutating_manager_state() {
        struct FakeProbe {
            status: u16,
            failure: Option<ProbeFailure>,
            seen: Mutex<Vec<(String, Option<String>)>>,
        }
        impl ProxyProbe for FakeProbe {
            fn probe(
                &self,
                url: &str,
                resolved: &ResolvedProxy,
                _timeout_ms: u64,
            ) -> Result<ProbeReply, ProbeFailure> {
                self.seen
                    .lock()
                    .unwrap()
                    .push((url.to_string(), resolved.url.clone()));
                match &self.failure {
                    Some(failure) => Err(failure.clone()),
                    None => Ok(ProbeReply {
                        status: self.status,
                    }),
                }
            }
        }
        let config = ProxyConfig::new(&env(&[("HTTPS_PROXY", "http://startup:19191")]), None);
        let status = get_proxy_status(
            &config,
            &json!({
                "proxy_enabled": true,
                "proxy_mode": "custom",
                "proxy_host": "127.0.0.1",
                "proxy_port": 7890,
                "proxy_username": "user",
                "proxy_password": "secret",
            }),
        );
        assert_eq!(status["mode"], "custom");
        assert_eq!(status["url"], "http://127.0.0.1:7890/");
        assert_eq!(status["effective"], true);
        assert_eq!(status["enabled"], true);

        let probe = FakeProbe {
            status: 200,
            failure: None,
            seen: Mutex::new(Vec::new()),
        };
        let result = test_proxy(
            &config,
            &json!({"proxy_enabled": true, "proxy_mode": "system"}),
            &probe,
        );
        assert_eq!(result["success"], true);
        assert_eq!(result["mode"], "system");
        assert_eq!(result["via"], "http://startup:19191/");
        assert_eq!(probe.seen.lock().unwrap()[0].0, DEFAULT_TEST_URL);
        assert_eq!(
            probe.seen.lock().unwrap()[0].1.as_deref(),
            Some("http://startup:19191")
        );

        let denied = FakeProbe {
            status: 403,
            failure: None,
            seen: Mutex::new(Vec::new()),
        };
        let result = test_proxy(&config, &json!({"proxy_enabled": false}), &denied);
        assert_eq!(result["success"], false);
        assert!(result["error"].as_str().unwrap().contains("HTTP 403"));
        assert_eq!(denied.seen.lock().unwrap()[0].1, None);

        for (failure, expected, code) in [
            (
                ProbeFailure {
                    code: "UNABLE_TO_VERIFY_LEAF_SIGNATURE".into(),
                    message: "certificate chain failure".into(),
                    timeout: false,
                    tls: true,
                },
                "证书校验失败",
                "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
            ),
            (
                ProbeFailure {
                    code: "ECONNREFUSED".into(),
                    message: "connect refused".into(),
                    timeout: false,
                    tls: false,
                },
                "代理端口拒绝连接",
                "ECONNREFUSED",
            ),
            (
                ProbeFailure {
                    code: "ETIMEDOUT".into(),
                    message: "timeout".into(),
                    timeout: true,
                    tls: false,
                },
                "连接超时",
                "ETIMEDOUT",
            ),
            (
                ProbeFailure {
                    code: "ENOTFOUND".into(),
                    message: "dns".into(),
                    timeout: false,
                    tls: false,
                },
                "无法解析代理地址",
                "ENOTFOUND",
            ),
            (
                ProbeFailure {
                    code: "ERR_BAD_RESPONSE".into(),
                    message: "HTTP 407 proxy auth".into(),
                    timeout: false,
                    tls: false,
                },
                "代理需要认证",
                "ERR_BAD_RESPONSE",
            ),
        ] {
            let probe = FakeProbe {
                status: 200,
                failure: Some(failure),
                seen: Mutex::new(Vec::new()),
            };
            let result = test_proxy(&config, &json!({"proxy_enabled": false}), &probe);
            assert_eq!(result["success"], false);
            assert!(
                result["error"].as_str().unwrap().contains(expected),
                "{result}"
            );
            assert_eq!(result["code"], code);
            assert!(!result["error"].as_str().unwrap().contains("secret"));
        }

        let custom_missing = test_proxy(
            &config,
            &json!({"proxy_enabled": true, "proxy_mode": "custom", "proxy_host": ""}),
            &denied,
        );
        assert_eq!(custom_missing["error"], "请填写完整的代理地址与端口");
    }
}
