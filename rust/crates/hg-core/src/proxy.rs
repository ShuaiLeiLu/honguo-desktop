//! Network proxy configuration compatible with `src/native/proxy-config.js`.

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;
use url::Url;

pub const PROXY_ENV_KEYS: [&str; 8] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "http_proxy",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
];
pub const DEFAULT_TEST_URL: &str = "https://hongguoduanju.com";

fn has_scheme_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^[a-z][a-z0-9+.-]*://").unwrap())
}

fn strip_userinfo_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^((?:[a-z][a-z0-9+.-]*://)?)[^/]*@").unwrap())
}

fn host_has_port_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r":\d+/?$").unwrap())
}

fn scheme_credentials_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)([a-z]+://)[^\s/]*@").unwrap())
}

fn percent_decode(value: &str) -> String {
    percent_encoding::percent_decode_str(value)
        .decode_utf8_lossy()
        .to_string()
}

fn encode_uri_component(value: &str) -> String {
    // JS encodeURIComponent leaves A-Z a-z 0-9 - _ . ! ~ * ' ( ) unescaped.
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric()
            || matches!(ch, '-' | '_' | '.' | '!' | '~' | '*' | '\'' | '(' | ')')
        {
            out.push(ch);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedProxy {
    pub mode: String,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyAuth {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRule {
    pub rule: String,
    pub auth: Option<ProxyAuth>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestProxyOption {
    pub protocol: String,
    pub host: String,
    pub port: u16,
    pub auth: Option<ProxyAuth>,
}

#[derive(Debug, Clone)]
pub struct ProxyConfig {
    original_env: HashMap<String, String>,
    test_url: String,
}

impl ProxyConfig {
    pub fn new(env: &HashMap<String, String>, test_url: Option<&str>) -> Self {
        let mut original_env = HashMap::new();
        for key in PROXY_ENV_KEYS {
            if let Some(value) = env.get(key) {
                original_env.insert(key.to_string(), value.clone());
            }
        }
        Self {
            original_env,
            test_url: test_url.unwrap_or(DEFAULT_TEST_URL).to_string(),
        }
    }

    pub fn test_url(&self) -> &str {
        &self.test_url
    }

    fn read_env(&self, key: &str) -> String {
        self.original_env
            .get(&key.to_lowercase())
            .or_else(|| self.original_env.get(&key.to_uppercase()))
            .cloned()
            .unwrap_or_default()
    }

    pub fn snapshot_url(&self, target_url: Option<&str>) -> Option<String> {
        let raw_target = target_url.unwrap_or(&self.test_url);
        let target = Url::parse(raw_target).ok()?;
        let host_name = target.host_str()?.to_string();
        if host_name.is_empty() {
            return None;
        }
        let protocol = target.scheme().to_string();
        let port: u16 = target
            .port_or_known_default()
            .unwrap_or_else(|| match protocol.as_str() {
                "ftp" => 21,
                "gopher" => 70,
                "http" => 80,
                "https" => 443,
                "ws" => 80,
                "wss" => 443,
                _ => 0,
            });
        let bypass = self.read_env("no_proxy").to_lowercase();
        if bypass == "*" {
            return None;
        }
        if !bypass.is_empty() {
            let target_hostname = host_name.to_lowercase();
            let bypassed = bypass
                .split(|ch: char| ch == ',' || ch.is_whitespace())
                .any(|entry| {
                    if entry.is_empty() {
                        return false;
                    }
                    let (host, bypass_port) = match entry.rsplit_once(':') {
                        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !h.is_empty() => {
                            (h, p.parse::<u16>().unwrap_or(0))
                        }
                        _ => (entry, 0),
                    };
                    if bypass_port != 0 && bypass_port != port {
                        return false;
                    }
                    if !host.starts_with('.') && !host.starts_with('*') {
                        return target_hostname == host;
                    }
                    let suffix = if host.starts_with('*') {
                        &host[1..]
                    } else {
                        host
                    };
                    target_hostname.ends_with(suffix)
                });
            if bypassed {
                return None;
            }
        }
        let proxy = {
            let protocol_proxy = self.read_env(&format!("{protocol}_proxy"));
            if protocol_proxy.is_empty() {
                self.read_env("all_proxy")
            } else {
                protocol_proxy
            }
        };
        if proxy.is_empty() {
            None
        } else if proxy.contains("://") {
            Some(proxy)
        } else {
            Some(format!("{protocol}://{proxy}"))
        }
    }

    pub fn normalize_settings(&self, settings: &Value) -> Value {
        let mut copy = settings.as_object().cloned().unwrap_or_default();
        let host = copy
            .get("proxy_host")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if !host.contains('@') {
            return Value::Object(copy);
        }
        let parse_target = if has_scheme_re().is_match(&host) {
            host.clone()
        } else {
            format!("http://{host}")
        };
        match Url::parse(&parse_target) {
            Ok(url) => {
                let username = url.username().to_string();
                let password = url.password().unwrap_or("").to_string();
                if !username.is_empty() || !password.is_empty() {
                    copy.insert(
                        "proxy_username".to_string(),
                        Value::String(percent_decode(&username)),
                    );
                    copy.insert(
                        "proxy_password".to_string(),
                        Value::String(percent_decode(&password)),
                    );
                    let stripped = strip_userinfo_re().replace(&host, "${1}").to_string();
                    copy.insert("proxy_host".to_string(), Value::String(stripped));
                }
            }
            Err(_) => {
                let stripped = strip_userinfo_re().replace(&host, "${1}").to_string();
                copy.insert("proxy_host".to_string(), Value::String(stripped));
            }
        }
        Value::Object(copy)
    }

    pub fn resolve(&self, settings: Option<&Value>) -> ResolvedProxy {
        let source = settings.and_then(Value::as_object);
        let enabled = source
            .and_then(|obj| obj.get("proxy_enabled"))
            .and_then(Value::as_bool)
            == Some(true);
        if !enabled {
            return ResolvedProxy {
                mode: "direct".to_string(),
                url: None,
            };
        }
        let mode = source
            .and_then(|obj| obj.get("proxy_mode"))
            .and_then(Value::as_str)
            .unwrap_or("system");
        if mode == "direct" {
            return ResolvedProxy {
                mode: "direct".to_string(),
                url: None,
            };
        }
        if mode == "custom" {
            let host = source
                .and_then(|obj| obj.get("proxy_host"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let port = source
                .and_then(|obj| obj.get("proxy_port"))
                .map(|v| match v {
                    Value::String(s) => s.trim().to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                })
                .unwrap_or_default();
            if host.is_empty() {
                return ResolvedProxy {
                    mode: "custom".to_string(),
                    url: None,
                };
            }
            let parse_target = if has_scheme_re().is_match(&host) {
                host.clone()
            } else {
                format!("http://{host}")
            };
            let Ok(mut url) = Url::parse(&parse_target) else {
                return ResolvedProxy {
                    mode: "custom".to_string(),
                    url: None,
                };
            };
            if port.is_empty() && !host_has_port_re().is_match(&host) {
                return ResolvedProxy {
                    mode: "custom".to_string(),
                    url: None,
                };
            }
            if !port.is_empty() {
                let valid_port = port.chars().all(|c| c.is_ascii_digit())
                    && port
                        .parse::<u16>()
                        .map(|p| (1..=65535).contains(&p))
                        .unwrap_or(false);
                if !valid_port {
                    return ResolvedProxy {
                        mode: "custom".to_string(),
                        url: None,
                    };
                }
                let _ = url.set_port(Some(port.parse::<u16>().unwrap()));
            }
            url.set_path("/");
            url.set_query(None);
            url.set_fragment(None);
            let username = source
                .and_then(|obj| obj.get("proxy_username"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if !username.is_empty() {
                let encoded_user = encode_uri_component(&username);
                let password = source
                    .and_then(|obj| obj.get("proxy_password"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let encoded_pass = encode_uri_component(password);
                let _ = url.set_username(&encoded_user);
                let _ = url.set_password(Some(&encoded_pass));
            }
            let serialized = url.as_str().trim_end_matches('/').to_string();
            return ResolvedProxy {
                mode: "custom".to_string(),
                url: Some(serialized),
            };
        }
        ResolvedProxy {
            mode: "system".to_string(),
            url: self.snapshot_url(None),
        }
    }

    pub fn public_url(&self, value: Option<&str>) -> Option<String> {
        let Some(raw) = value else {
            return None;
        };
        if raw.is_empty() {
            return None;
        }
        match Url::parse(raw) {
            Ok(mut url) => {
                let _ = url.set_username("");
                let _ = url.set_password(None);
                url.set_path("/");
                url.set_query(None);
                url.set_fragment(None);
                Some(url.to_string())
            }
            Err(_) => Some("(代理地址已隐藏)".to_string()),
        }
    }

    pub fn public_error(
        &self,
        message: &str,
        settings: Option<&Value>,
        resolved: Option<&ResolvedProxy>,
    ) -> String {
        let default = "代理连接失败";
        let text = if message.is_empty() { default } else { message };
        let mut result = scheme_credentials_re()
            .replace_all(text, "${1}[认证已隐藏]@")
            .to_string();
        let mut secrets: Vec<String> = Vec::new();
        if let Some(obj) = settings.and_then(Value::as_object) {
            for key in ["proxy_username", "proxy_password"] {
                if let Some(value) = obj.get(key).and_then(Value::as_str) {
                    if !value.is_empty() {
                        secrets.push(value.to_string());
                    }
                }
            }
        }
        if let Some(url) = resolved.and_then(|r| r.url.as_deref()) {
            if !url.is_empty() {
                secrets.push(url.to_string());
            }
        }
        for secret in secrets {
            let mut variants = vec![secret.clone(), encode_uri_component(&secret)];
            variants.dedup();
            for value in variants {
                if !value.is_empty() {
                    result = result.replace(&value, "[已隐藏]");
                }
            }
        }
        result
    }

    pub fn apply_to_env(&self, resolved: &ResolvedProxy, target_env: &mut HashMap<String, String>) {
        for key in PROXY_ENV_KEYS {
            if resolved.mode == "system" {
                if let Some(original) = self.original_env.get(key) {
                    target_env.insert(key.to_string(), original.clone());
                } else {
                    target_env.remove(key);
                }
            } else if resolved.mode == "custom"
                && resolved.url.is_some()
                && key.to_lowercase() != "no_proxy"
            {
                target_env.insert(key.to_string(), resolved.url.clone().unwrap());
            } else {
                target_env.remove(key);
            }
        }
    }

    pub fn rule_for_session(&self, resolved: &ResolvedProxy) -> Option<SessionRule> {
        let raw = resolved.url.as_deref()?;
        let url = Url::parse(raw).ok()?;
        let protocol = url.scheme().to_lowercase();
        let host = url
            .host_str()?
            .trim_matches(|c| c == '[' || c == ']')
            .to_lowercase();
        let hostname = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.clone()
        };
        if hostname.is_empty() {
            return None;
        }
        let port = url.port().map(|p| p.to_string()).unwrap_or_default();
        let rule = if port.is_empty() {
            format!("{protocol}://{hostname}")
        } else {
            format!("{protocol}://{hostname}:{port}")
        };
        let username = url.username().to_string();
        let auth = if username.is_empty() {
            None
        } else {
            let auth_port = if !port.is_empty() {
                port.parse::<u16>().unwrap_or(0)
            } else if protocol == "https" {
                443
            } else if protocol.starts_with("socks") {
                1080
            } else {
                80
            };
            Some(ProxyAuth {
                host,
                port: auth_port,
                username: percent_decode(&username),
                password: percent_decode(url.password().unwrap_or("")),
            })
        };
        Some(SessionRule { rule, auth })
    }

    pub fn validate_draft(&self, settings: Option<&Value>) -> Result<(), String> {
        let Some(source) = settings.and_then(Value::as_object) else {
            return Ok(());
        };
        if source.get("proxy_enabled").and_then(Value::as_bool) != Some(true) {
            return Ok(());
        }
        let mode = source
            .get("proxy_mode")
            .and_then(Value::as_str)
            .unwrap_or("system");
        if !["system", "custom", "direct"].contains(&mode) {
            return Err("不支持的代理模式".to_string());
        }
        if mode != "custom" {
            return Ok(());
        }
        let resolved = self.resolve(settings);
        let Some(raw_url) = resolved.url.as_deref() else {
            return Err("请填写完整的代理地址与端口".to_string());
        };
        let url = Url::parse(raw_url).map_err(|_| "代理地址格式无效".to_string())?;
        if !["http", "https", "socks4", "socks5"].contains(&url.scheme()) {
            return Err("仅支持 HTTP、HTTPS、SOCKS4 或 SOCKS5 代理".to_string());
        }
        if url.host_str().unwrap_or("").is_empty() {
            return Err("代理地址格式无效".to_string());
        }
        if self.rule_for_session(&resolved).is_none() {
            return Err("代理地址无法用于系统网络设置".to_string());
        }
        Ok(())
    }

    pub fn request_option(&self, resolved: &ResolvedProxy) -> Option<RequestProxyOption> {
        let raw = resolved.url.as_deref()?;
        let url = Url::parse(raw).ok()?;
        let protocol = url.scheme().to_string();
        let host = url.host_str()?.to_string();
        let port = url
            .port()
            .unwrap_or_else(|| if protocol == "https" { 443 } else { 80 });
        let username = url.username().to_string();
        let auth = if username.is_empty() {
            None
        } else {
            Some(ProxyAuth {
                host: host.clone(),
                port,
                username: percent_decode(&username),
                password: percent_decode(url.password().unwrap_or("")),
            })
        };
        Some(RequestProxyOption {
            protocol,
            host,
            port,
            auth,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn snapshots_system_proxy_and_honours_no_proxy() {
        let config = ProxyConfig::new(
            &env(&[
                ("HTTPS_PROXY", "127.0.0.1:7890"),
                ("NO_PROXY", "example.com,.internal"),
            ]),
            None,
        );
        assert_eq!(
            config.snapshot_url(None),
            Some("https://127.0.0.1:7890".to_string())
        );
        assert_eq!(config.snapshot_url(Some("https://example.com/x")), None);
        assert_eq!(config.snapshot_url(Some("https://sub.internal/x")), None);
        assert_eq!(
            config.snapshot_url(Some("https://hongguoduanju.com/x")),
            Some("https://127.0.0.1:7890".to_string())
        );
    }

    #[test]
    fn resolves_direct_system_and_custom_modes_and_validates_drafts() {
        let config = ProxyConfig::new(&env(&[]), None);
        assert_eq!(
            config.resolve(Some(&json!({"proxy_enabled": false}))),
            ResolvedProxy {
                mode: "direct".to_string(),
                url: None
            }
        );
        let custom = config.resolve(Some(&json!({
            "proxy_enabled": true,
            "proxy_mode": "custom",
            "proxy_host": "http://proxy.example:8080",
            "proxy_username": "user",
            "proxy_password": "p@ss"
        })));
        assert_eq!(custom.mode, "custom");
        let url = custom.url.as_deref().unwrap();
        assert!(url.contains("proxy.example:8080"));
        assert!(url.starts_with("http://user:"));
        assert!(config.validate_draft(Some(&json!({
            "proxy_enabled": true, "proxy_mode": "custom", "proxy_host": "proxy.example", "proxy_port": 8080
        }))).is_ok());
        assert!(config.validate_draft(Some(&json!({
            "proxy_enabled": true, "proxy_mode": "custom", "proxy_host": "ftp://ftp.example", "proxy_port": 21
        }))).is_err());
        let bad_port = config.resolve(Some(&json!({
            "proxy_enabled": true, "proxy_mode": "custom", "proxy_host": "proxy.example", "proxy_port": "70000"
        })));
        assert_eq!(bad_port.url, None);
    }

    #[test]
    fn normalizes_embedded_credentials_and_sanitizes_public_values() {
        let config = ProxyConfig::new(&env(&[]), None);
        let normalized = config.normalize_settings(&json!({
            "proxy_host": "http://host-user:host-secret@proxy.fixture:8080"
        }));
        assert_eq!(normalized["proxy_host"], "http://proxy.fixture:8080");
        assert_eq!(normalized["proxy_username"], "host-user");
        assert_eq!(normalized["proxy_password"], "host-secret");

        assert_eq!(
            config.public_url(Some("http://user:pass@proxy.example:8080/path?x=1")),
            Some("http://proxy.example:8080/".to_string())
        );
        let secret_settings = json!({"proxy_username": "user", "proxy_password": "p@ss"});
        let resolved = ResolvedProxy {
            mode: "custom".to_string(),
            url: Some("http://user:p%40ss@proxy.example:8080".to_string()),
        };
        let message = config.public_error(
            "failed http://user:p%40ss@proxy.example:8080 with user p@ss p%40ss",
            Some(&secret_settings),
            Some(&resolved),
        );
        assert!(!message.contains("p@ss"));
        assert!(!message.contains("p%40ss"));
        assert!(message.contains("[已隐藏]"));
    }

    #[test]
    fn produces_session_rules_and_request_options() {
        let config = ProxyConfig::new(&env(&[]), None);
        let resolved = ResolvedProxy {
            mode: "custom".to_string(),
            url: Some("socks5://u:p@10.0.0.2:1080".to_string()),
        };
        let rule = config.rule_for_session(&resolved).unwrap();
        assert_eq!(rule.rule, "socks5://10.0.0.2:1080");
        let auth = rule.auth.unwrap();
        assert_eq!(auth.username, "u");
        assert_eq!(auth.port, 1080);
        let option = config.request_option(&resolved).unwrap();
        assert_eq!(option.protocol, "socks5");
        assert_eq!(option.port, 1080);
    }
}
