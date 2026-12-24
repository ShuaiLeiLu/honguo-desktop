//! Local playback diagnostics and loopback-proxy repair compatible with
//! `src/native/diagnostics.js`.

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const LOOPBACK_BYPASS: [&str; 3] = ["127.0.0.1", "localhost", "::1"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyHostPort {
    pub host: String,
    pub port: u16,
    #[serde(rename = "isLoopback")]
    pub is_loopback: bool,
    pub protocol: String,
}

fn scheme_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^[a-z]+://").unwrap())
}

pub fn parse_proxy_host_port(raw_url: &str) -> Option<ProxyHostPort> {
    if raw_url.is_empty() {
        return None;
    }
    let normalized = if scheme_re().is_match(raw_url) {
        raw_url.to_string()
    } else {
        format!("http://{raw_url}")
    };
    let url = url::Url::parse(&normalized).ok()?;
    let host = url
        .host_str()?
        .trim_matches(|c| c == '[' || c == ']')
        .to_lowercase();
    let port = url.port().filter(|port| *port != 0).unwrap_or_else(|| {
        if url.scheme() == "https" {
            443
        } else {
            80
        }
    });
    let is_loopback = matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1");
    Some(ProxyHostPort {
        host,
        port,
        is_loopback,
        protocol: format!("{}:", url.scheme()),
    })
}

pub fn probe_tcp_port(host: &str, port: u16, timeout_ms: u64) -> bool {
    let address = format!("{host}:{port}");
    let Ok(mut addrs) = address.to_socket_addrs() else {
        return false;
    };
    let timeout = Duration::from_millis(timeout_ms);
    addrs.any(|addr: SocketAddr| TcpStream::connect_timeout(&addr, timeout).is_ok())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoProxyResult {
    pub changed: bool,
    pub value: String,
}

pub fn ensure_no_proxy_loopback(env: &mut HashMap<String, String>) -> NoProxyResult {
    let existing_raw = env
        .get("NO_PROXY")
        .filter(|value| !value.is_empty())
        .or_else(|| env.get("no_proxy").filter(|value| !value.is_empty()))
        .cloned()
        .unwrap_or_default();
    let mut existing: Vec<String> = existing_raw
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToString::to_string)
        .collect();
    let mut lower: HashSet<String> = existing.iter().map(|item| item.to_lowercase()).collect();
    let mut changed = false;
    for host in LOOPBACK_BYPASS {
        if !lower.contains(host) {
            existing.push(host.to_string());
            lower.insert(host.to_string());
            changed = true;
        }
    }
    let merged = existing.join(",");
    env.insert("NO_PROXY".to_string(), merged.clone());
    env.insert("no_proxy".to_string(), merged.clone());
    NoProxyResult {
        changed,
        value: merged,
    }
}

pub fn has_loopback_bypass(env: &HashMap<String, String>) -> bool {
    let raw = env
        .get("NO_PROXY")
        .filter(|value| !value.is_empty())
        .or_else(|| env.get("no_proxy").filter(|value| !value.is_empty()))
        .cloned()
        .unwrap_or_default();
    let items: HashSet<String> = raw
        .split(',')
        .map(|item| item.trim().to_lowercase())
        .filter(|item| !item.is_empty())
        .collect();
    items.contains("127.0.0.1") && items.contains("localhost")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticCheck {
    pub id: String,
    pub name: String,
    pub status: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticReport {
    pub success: bool,
    pub overall: String,
    pub summary: String,
    #[serde(rename = "checkedAt")]
    pub checked_at: i64,
    pub checks: Vec<DiagnosticCheck>,
}

fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn number_of(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn js_string_truthy(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(true) => "true".to_string(),
        Value::Bool(false) => String::new(),
        Value::Number(number) => {
            if number.as_f64() == Some(0.0) {
                String::new()
            } else {
                number.to_string()
            }
        }
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => "[object Object]".to_string(),
    }
}

fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Null) | None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number
            .as_f64()
            .map(|n| n != 0.0 && !n.is_nan())
            .unwrap_or(false),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

#[derive(Debug, Default)]
pub struct DiagnoseInput {
    pub env: HashMap<String, String>,
    pub settings: Value,
    pub gpu_status: Value,
    pub ffmpeg_info: Option<Value>,
    pub hevc_cache: Option<Value>,
    pub stream_stats: Option<Value>,
    pub sqlite_status: Option<Value>,
}

pub fn diagnose_local_play<P>(input: DiagnoseInput, probe_port: P) -> DiagnosticReport
where
    P: Fn(&str, u16) -> bool,
{
    let mut checks: Vec<DiagnosticCheck> = Vec::new();
    let env = &input.env;
    let env_proxy = [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ]
    .iter()
    .find_map(|key| env.get(*key).filter(|value| !value.is_empty()))
    .cloned()
    .unwrap_or_default();
    let custom_proxy = if input.settings.get("proxy_mode").and_then(Value::as_str) == Some("custom")
    {
        input
            .settings
            .get("proxy_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };
    let active_proxy = if !custom_proxy.is_empty() {
        custom_proxy.clone()
    } else {
        env_proxy
    };
    let parsed = parse_proxy_host_port(&active_proxy);
    let bypass_ok = has_loopback_bypass(env);

    if let Some(parsed) = parsed.as_ref().filter(|p| p.is_loopback) {
        let reachable = probe_port(&parsed.host, parsed.port);
        if !reachable {
            checks.push(DiagnosticCheck {
                id: "proxy-loopback".to_string(),
                name: "本地回环代理".to_string(),
                status: "error".to_string(),
                detail: format!(
                    "检测到本地代理端口 {}:{} 未响应，可能导致视频或接口全部失败",
                    parsed.host, parsed.port
                ),
                suggestion: Some("点击右侧「立即修复」自动清理失效本地代理并切换直连，或检查代理软件是否已启动。".to_string()),
                action: Some("fix-loopback-proxy".to_string()),
            });
        } else if !bypass_ok {
            checks.push(DiagnosticCheck {
                id: "proxy-loopback".to_string(),
                name: "本地回环代理".to_string(),
                status: "warn".to_string(),
                detail: format!(
                    "代理 {}:{} 在线，但 NO_PROXY 缺少 127.0.0.1/localhost，可能拦截本地媒体流",
                    parsed.host, parsed.port
                ),
                suggestion: Some(
                    "点击右侧「立即修复」将本地地址加入直连白名单，避免代理误拦截本地播放流。"
                        .to_string(),
                ),
                action: Some("fix-loopback-proxy".to_string()),
            });
        } else {
            checks.push(DiagnosticCheck {
                id: "proxy-loopback".to_string(),
                name: "本地回环代理".to_string(),
                status: "ok".to_string(),
                detail: format!("代理 {}:{} 正常且已配置回环直连", parsed.host, parsed.port),
                suggestion: None,
                action: None,
            });
        }
    } else if !bypass_ok && !active_proxy.is_empty() {
        checks.push(DiagnosticCheck {
            id: "proxy-loopback".to_string(),
            name: "本地回环代理".to_string(),
            status: "warn".to_string(),
            detail: "已配置代理但 NO_PROXY 未排除 localhost/127.0.0.1".to_string(),
            suggestion: Some(
                "点击右侧「立即修复」将本地地址加入直连白名单，避免影响本地媒体缓存与播放。"
                    .to_string(),
            ),
            action: Some("fix-loopback-proxy".to_string()),
        });
    } else {
        checks.push(DiagnosticCheck {
            id: "proxy-loopback".to_string(),
            name: "本地回环代理".to_string(),
            status: "ok".to_string(),
            detail: if !active_proxy.is_empty() {
                "代理配置正常".to_string()
            } else {
                "当前为直连模式，无回环代理冲突".to_string()
            },
            suggestion: None,
            action: None,
        });
    }

    let video_decode = input
        .gpu_status
        .get("video_decode")
        .map(js_string_truthy)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let hevc_status = input
        .hevc_cache
        .as_ref()
        .and_then(|cache| cache.get("status"))
        .and_then(Value::as_str);
    if hevc_status == Some("bad") {
        let reason = input
            .hevc_cache
            .as_ref()
            .and_then(|cache| cache.get("reason"))
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .unwrap_or("自动回退软解");
        checks.push(DiagnosticCheck {
            id: "hevc-decode".to_string(),
            name: "HEVC 硬解与软解缓存".to_string(),
            status: "warn".to_string(),
            detail: format!("已标记本机 HEVC 存在兼容问题（{reason}），可在重置后重新探测"),
            suggestion: Some("当前会自动回退软解播放，可正常观看无需担忧；若升级过系统或显卡驱动，可点「重置缓存」重新探测。".to_string()),
            action: Some("reset-hevc-cache".to_string()),
        });
    } else if {
        let lower = video_decode.to_lowercase();
        lower.contains("unavailable") || lower.contains("disabled")
    } {
        checks.push(DiagnosticCheck {
            id: "hevc-decode".to_string(),
            name: "HEVC 硬解与软解缓存".to_string(),
            status: "warn".to_string(),
            detail: format!("GPU 视频解码状态为 {video_decode}，建议启用 WebCodecs/WASM 软解"),
            suggestion: Some("不影响正常播放，软件会自动启用内置软解；如遇黑屏有声，可在上方将软解后端切为「仅 WASM 软解」。".to_string()),
            action: None,
        });
    } else {
        let cached = if hevc_status == Some("ok") {
            "（已缓存可用）"
        } else {
            ""
        };
        checks.push(DiagnosticCheck {
            id: "hevc-decode".to_string(),
            name: "HEVC 硬解与软解缓存".to_string(),
            status: "ok".to_string(),
            detail: format!("GPU 解码状态：{video_decode}{cached}"),
            suggestion: None,
            action: None,
        });
    }

    if let Some(ffmpeg) = &input.ffmpeg_info {
        if js_truthy(ffmpeg.get("ffmpeg")) {
            let source = ffmpeg
                .get("source")
                .map(js_string_truthy)
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "bundled".to_string());
            checks.push(DiagnosticCheck {
                id: "ffmpeg".to_string(),
                name: "本地转码组件 (FFmpeg)".to_string(),
                status: "ok".to_string(),
                detail: format!("可用（{source}）"),
                suggestion: None,
                action: None,
            });
        } else {
            checks.push(DiagnosticCheck {
                id: "ffmpeg".to_string(),
                name: "本地转码组件 (FFmpeg)".to_string(),
                status: "warn".to_string(),
                detail: "未检测到可用 FFmpeg，兼容转码与部分下载封装可能受限".to_string(),
                suggestion: Some("不影响正常在线观看，无需担忧；仅兼容转码与部分特殊格式封装会用到，如需使用可重新安装完整包。".to_string()),
                action: None,
            });
        }
    } else {
        checks.push(DiagnosticCheck {
            id: "ffmpeg".to_string(),
            name: "本地转码组件 (FFmpeg)".to_string(),
            status: "warn".to_string(),
            detail: "未检测到可用 FFmpeg，兼容转码与部分下载封装可能受限".to_string(),
            suggestion: Some("不影响正常在线观看，无需担忧；仅兼容转码与部分特殊格式封装会用到，如需使用可重新安装完整包。".to_string()),
            action: None,
        });
    }

    if let Some(stats) = &input.stream_stats {
        let cached_bytes = number_of(stats.get("cachedBytes"));
        let mb = format!("{:.1}", cached_bytes / (1024.0 * 1024.0));
        let hits = number_of(stats.get("hits"));
        let misses = number_of(stats.get("misses"));
        let total = hits + misses;
        let hit_rate = if total > 0.0 {
            js_round((hits / total) * 100.0) as i64
        } else {
            0
        };
        let best_line = stats
            .get("lines")
            .and_then(Value::as_array)
            .and_then(|lines| lines.first());
        let line_text = best_line
            .map(|line| {
                format!(
                    "，最快线路 {} ({}ms)",
                    line.get("host").and_then(Value::as_str).unwrap_or(""),
                    number_of(line.get("avgMs")) as i64
                )
            })
            .unwrap_or_default();
        checks.push(DiagnosticCheck {
            id: "stream-cache".to_string(),
            name: "本地媒体代理缓存".to_string(),
            status: "ok".to_string(),
            detail: format!("已缓存 {mb} MB（命中率 {hit_rate}%）{line_text}"),
            suggestion: None,
            action: None,
        });
    }

    if let Some(sqlite) = &input.sqlite_status {
        let healthy = js_truthy(sqlite.get("healthy"));
        let pending = number_of(sqlite.get("pendingCount")) as i64;
        let detail = if healthy {
            if pending > 0 {
                format!("完整性校验通过（待同步 {pending} 条）")
            } else {
                "完整性校验通过".to_string()
            }
        } else {
            let message = sqlite
                .get("message")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .unwrap_or("已重建");
            format!("数据库曾触发自愈：{message}")
        };
        checks.push(DiagnosticCheck {
            id: "sqlite-store".to_string(),
            name: "本地数据库 (SQLite)".to_string(),
            status: if healthy { "ok" } else { "warn" }.to_string(),
            detail,
            suggestion: if healthy {
                None
            } else {
                Some("数据库已自动修复完成，不影响当前正常使用，无需担忧。".to_string())
            },
            action: None,
        });
    }

    let error_count = checks.iter().filter(|c| c.status == "error").count();
    let warn_count = checks.iter().filter(|c| c.status == "warn").count();
    let overall = if error_count > 0 {
        "error"
    } else if warn_count > 0 {
        "warn"
    } else {
        "ok"
    };
    let summary = match overall {
        "ok" => "当前环境一切正常，可以正常播放与下载，无需担忧。".to_string(),
        "warn" => {
            format!("可以正常在线播放，无需担忧；以下有 {warn_count} 项次要提示，可按需查看建议。")
        }
        _ => format!("发现 {error_count} 项可能影响正常播放的问题，请按下方建议修复。"),
    };
    DiagnosticReport {
        success: true,
        overall: overall.to_string(),
        summary,
        checked_at: now_ms(),
        checks,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixLoopbackResult {
    pub success: bool,
    #[serde(rename = "switchedToDirect")]
    pub switched_to_direct: bool,
    pub actions: Vec<String>,
}

pub fn fix_loopback_proxy<P, S, A>(
    env: &mut HashMap<String, String>,
    settings: &Value,
    probe_port: P,
    save_settings: Option<&S>,
    apply_proxy: Option<&A>,
) -> FixLoopbackResult
where
    P: Fn(&str, u16) -> bool,
    S: Fn(&Value),
    A: Fn(&Value),
{
    let mut actions = Vec::new();
    let bypass = ensure_no_proxy_loopback(env);
    if bypass.changed {
        actions.push("已将 127.0.0.1, localhost, ::1 加入 NO_PROXY".to_string());
    }
    let env_vars = [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ];
    for key in env_vars {
        if let Some(raw) = env.get(key).cloned() {
            if let Some(parsed) = parse_proxy_host_port(&raw) {
                if parsed.is_loopback && !probe_port(&parsed.host, parsed.port) {
                    env.remove(key);
                    actions.push(format!("已清理失效环境变量 {key}"));
                }
            }
        }
    }
    let mut next_settings = settings.clone();
    let mut switched_to_direct = false;
    if settings.get("proxy_mode").and_then(Value::as_str) == Some("custom") {
        if let Some(raw) = settings.get("proxy_url").and_then(Value::as_str) {
            if let Some(parsed) = parse_proxy_host_port(raw) {
                if parsed.is_loopback && !probe_port(&parsed.host, parsed.port) {
                    if let Some(obj) = next_settings.as_object_mut() {
                        obj.insert("proxy_enabled".to_string(), Value::Bool(false));
                        obj.insert(
                            "proxy_mode".to_string(),
                            Value::String("direct".to_string()),
                        );
                    }
                    switched_to_direct = true;
                    actions.push("检测到失效的本地自定义代理，已切换为直连模式".to_string());
                }
            }
        }
    }
    if switched_to_direct {
        if let Some(save) = save_settings {
            save(&next_settings);
        }
    }
    if let Some(apply) = apply_proxy {
        apply(&next_settings);
        actions.push("已刷新应用网络代理会话".to_string());
    }
    FixLoopbackResult {
        success: true,
        switched_to_direct,
        actions: if actions.is_empty() {
            vec!["回环代理配置正常，无需额外修复".to_string()]
        } else {
            actions
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirewallResult {
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unsupported: Option<bool>,
    pub message: String,
}

pub fn open_firewall_settings(
    platform: &str,
    open_external: Option<&dyn Fn(&str) -> Result<(), String>>,
    spawn_control: Option<&dyn Fn()>,
) -> Result<FirewallResult, String> {
    if platform == "darwin" {
        if let Some(open) = open_external {
            open("x-apple.systempreferences:com.apple.preference.security?Firewall")?;
            return Ok(FirewallResult {
                success: true,
                unsupported: None,
                message: "已打开 macOS 防火墙设置".to_string(),
            });
        }
    }
    if platform == "win32" {
        if let Some(open) = open_external {
            if open("windowsdefender://network").is_ok() {
                return Ok(FirewallResult {
                    success: true,
                    unsupported: None,
                    message: "已打开 Windows 防火墙与网络保护设置".to_string(),
                });
            }
        }
        if let Some(spawn) = spawn_control {
            spawn();
            return Ok(FirewallResult {
                success: true,
                unsupported: None,
                message: "已打开 Windows 防火墙控制面板".to_string(),
            });
        }
    }
    Ok(FirewallResult {
        success: true,
        unsupported: Some(true),
        message: "请在系统设置中检查防火墙规则（Linux 可检查 ufw / firewalld 是否放行本应用）"
            .to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn diagnoses_unreachable_loopback_proxy_and_bad_hevc_cache() {
        let mut env = HashMap::new();
        env.insert(
            "HTTP_PROXY".to_string(),
            "http://127.0.0.1:7890".to_string(),
        );
        let report = diagnose_local_play(
            DiagnoseInput {
                env,
                settings: json!({"proxy_mode": "custom", "proxy_url": "http://127.0.0.1:7890"}),
                gpu_status: json!({"video_decode": "enabled"}),
                ffmpeg_info: Some(json!({"ffmpeg": "/usr/bin/ffmpeg", "source": "bundled"})),
                hevc_cache: Some(json!({"status": "bad", "reason": "decode timeout"})),
                stream_stats: Some(
                    json!({"cachedBytes": 2 * 1024 * 1024, "hits": 8, "misses": 2, "lines": [{"host": "cdn.example.com", "avgMs": 42}]}),
                ),
                sqlite_status: Some(json!({"healthy": true, "pendingCount": 1})),
            },
            |_, _| false,
        );
        assert_eq!(report.overall, "error");
        let proxy = report
            .checks
            .iter()
            .find(|c| c.id == "proxy-loopback")
            .unwrap();
        assert_eq!(proxy.status, "error");
        assert_eq!(proxy.action.as_deref(), Some("fix-loopback-proxy"));
        let hevc = report
            .checks
            .iter()
            .find(|c| c.id == "hevc-decode")
            .unwrap();
        assert_eq!(hevc.status, "warn");
        let cache = report
            .checks
            .iter()
            .find(|c| c.id == "stream-cache")
            .unwrap();
        assert!(cache
            .detail
            .contains("已缓存 2.0 MB（命中率 80%），最快线路 cdn.example.com (42ms)"));
    }

    #[test]
    fn repairs_dead_loopback_env_and_switches_custom_proxy_to_direct() {
        let mut env = HashMap::new();
        env.insert(
            "HTTP_PROXY".to_string(),
            "http://127.0.0.1:10809".to_string(),
        );
        env.insert("NO_PROXY".to_string(), "".to_string());
        let saved = std::cell::RefCell::new(Value::Null);
        let applied = std::cell::RefCell::new(Value::Null);
        let result = fix_loopback_proxy(
            &mut env,
            &json!({"proxy_mode": "custom", "proxy_url": "http://127.0.0.1:10809", "proxy_enabled": true}),
            |_, _| false,
            Some(&|settings: &Value| {
                *saved.borrow_mut() = settings.clone();
            }),
            Some(&|settings: &Value| {
                *applied.borrow_mut() = settings.clone();
            }),
        );
        assert!(result.success);
        assert!(result.switched_to_direct);
        assert!(!env.contains_key("HTTP_PROXY"));
        assert!(env["NO_PROXY"].contains("127.0.0.1"));
        assert!(env["NO_PROXY"].contains("localhost"));
        assert_eq!(saved.borrow()["proxy_mode"], "direct");
        assert_eq!(applied.borrow()["proxy_mode"], "direct");
    }

    #[test]
    fn env_fallback_uses_non_empty_lowercase_and_parses_ipv6_and_port_zero() {
        let mut env = HashMap::new();
        env.insert("NO_PROXY".to_string(), "".to_string());
        env.insert("no_proxy".to_string(), "example.com".to_string());
        assert!(!has_loopback_bypass(&env));
        let result = ensure_no_proxy_loopback(&mut env);
        assert!(result.changed);
        assert!(result.value.starts_with("example.com,"));
        let ipv6 = parse_proxy_host_port("[::1]:7890").unwrap();
        assert_eq!(ipv6.host, "::1");
        assert_eq!(ipv6.port, 7890);
        assert!(ipv6.is_loopback);
        assert_eq!(
            parse_proxy_host_port("http://localhost:0").unwrap().port,
            80
        );
        let error = open_firewall_settings(
            "darwin",
            Some(&|_: &str| Err("open failed".to_string())),
            None,
        );
        assert_eq!(error.unwrap_err(), "open failed");
    }

    #[test]
    fn firewall_dispatch_and_no_proxy_idempotence() {
        let opened = std::cell::RefCell::new(String::new());
        let result = open_firewall_settings(
            "darwin",
            Some(&|url: &str| {
                *opened.borrow_mut() = url.to_string();
                Ok(())
            }),
            None,
        )
        .unwrap();
        assert!(result.success);
        assert!(opened.borrow().contains("Firewall"));

        let mut env = HashMap::new();
        env.insert("NO_PROXY".to_string(), "example.com".to_string());
        let first = ensure_no_proxy_loopback(&mut env);
        assert!(first.changed);
        let second = ensure_no_proxy_loopback(&mut env);
        assert!(!second.changed);
        assert!(has_loopback_bypass(&env));
    }
}
