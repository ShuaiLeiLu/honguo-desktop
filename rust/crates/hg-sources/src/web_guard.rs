//! Public media URL guard compatible with `src/native/web-media-guard.js`.

use hg_net::http::{request_resolved, HttpRequest, HttpResponse, ProxyMode};
use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

fn private_host_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(^|\.)(localhost|local|internal|lan|home)$").unwrap())
}

fn v4_in(cidr: [u8; 4], prefix: u8, ip: Ipv4Addr) -> bool {
    let mask = if prefix == 0 {
        0u32
    } else {
        !0u32 << (32 - prefix)
    };
    (u32::from(ip) & mask) == (u32::from(Ipv4Addr::from(cidr)) & mask)
}

pub fn is_public_address_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    // Node BlockList: these networks are blocked (non-public).
    if octets == [255, 255, 255, 255] {
        return true; // net.BlockList does not implicitly block broadcast; only listed subnets.
    }
    let blocked = [
        ([0, 0, 0, 0], 8),
        ([10, 0, 0, 0], 8),
        ([100, 64, 0, 0], 10),
        ([127, 0, 0, 0], 8),
        ([169, 254, 0, 0], 16),
        ([172, 16, 0, 0], 12),
        ([192, 0, 0, 0], 24),
        ([192, 0, 2, 0], 24),
        ([192, 168, 0, 0], 16),
        ([198, 18, 0, 0], 15),
        ([198, 51, 100, 0], 24),
        ([203, 0, 113, 0], 24),
        ([224, 0, 0, 0], 3),
    ];
    !blocked.iter().any(|(net, prefix)| v4_in(*net, *prefix, ip))
}

fn v6_in(net: Ipv6Addr, prefix: u8, ip: Ipv6Addr) -> bool {
    let bits = 128u32 - prefix as u32;
    if bits >= 128 {
        return true;
    }
    let mask = !0u128 << bits;
    (u128::from(ip) & mask) == (u128::from(net) & mask)
}

fn v6_blocked(ip: Ipv6Addr) -> bool {
    [
        (Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 0), 32),
        (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 32),
        (Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16),
    ]
    .iter()
    .any(|(net, prefix)| v6_in(*net, *prefix, ip))
}

pub fn is_public_address(address: &str) -> bool {
    match address.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => is_public_address_ipv4(ip),
        Ok(IpAddr::V6(ip)) => {
            // globalV6 = 2000::/3 and ::ffff:0:0/96
            let global = v6_in(Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 0), 3, ip)
                || v6_in(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0, 0), 96, ip);
            global && !v6_blocked(ip)
        }
        Err(_) => false,
    }
}

pub fn is_fake_address(address: &str) -> bool {
    match address.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => v4_in([198, 18, 0, 0], 15, ip),
        Ok(IpAddr::V6(ip)) => {
            v6_in(Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 18, ip) || {
                // ::ffff:198.18.0.0/111
                if let Some(v4) = ip.to_ipv4_mapped() {
                    v4_in([198, 18, 0, 0], 15, v4)
                } else {
                    false
                }
            }
        }
        Err(_) => false,
    }
}

pub fn is_public_media_url(value: &str) -> bool {
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    let host = url
        .host_str()
        .unwrap_or("")
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_lowercase();
    if host.is_empty() {
        return false;
    }
    if host.parse::<IpAddr>().is_ok() {
        return is_public_address(&host);
    }
    host.contains('.') && !private_host_re().is_match(&host)
}

pub fn blocked_address_error() -> (String, &'static str) {
    (
        "官网片源及其跳转、解析结果必须指向公网".to_string(),
        "ERR_WEB_MEDIA_ADDRESS",
    )
}

/// Redirect validation used by guarded media requests.
pub fn is_public_redirect(base_url: &str, location: &str) -> bool {
    let Ok(base) = Url::parse(base_url) else {
        return false;
    };
    let Ok(target) = base.join(location) else {
        return false;
    };
    is_public_media_url(target.as_str())
}

pub fn is_trusted_official_url(value: &str) -> bool {
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    url.origin().ascii_serialization() == "https://hongguoduanju.com"
}

pub const BLOCKED_MEDIA_MESSAGE: &str = "官网片源及其跳转、解析结果必须指向公网";
pub const TRUSTED_DNS_TIMEOUT_MESSAGE: &str = "官网安全 DNS 解析超时";
const PUBLIC_DNS_CACHE_LIMIT: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAddress {
    pub address: String,
    pub family: u8,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

struct DnsCacheEntry {
    addresses: Vec<ResolvedAddress>,
    expires: i64,
}

struct DnsState {
    cache: HashMap<String, DnsCacheEntry>,
    order: Vec<String>,
    pending: HashMap<String, Arc<DnsFlight>>,
}

struct DnsFlight {
    state: Mutex<Option<Result<Vec<ResolvedAddress>, String>>>,
    ready: Condvar,
}

impl DnsFlight {
    fn new() -> Self {
        Self {
            state: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    fn finish(&self, result: Result<Vec<ResolvedAddress>, String>) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        *guard = Some(result);
        self.ready.notify_all();
    }

    fn wait(&self) -> Result<Vec<ResolvedAddress>, String> {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if let Some(result) = guard.as_ref() {
                return result.clone();
            }
            guard = self.ready.wait(guard).unwrap_or_else(|p| p.into_inner());
        }
    }
}

fn dns_state() -> &'static Mutex<DnsState> {
    static STATE: OnceLock<Mutex<DnsState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(DnsState {
            cache: HashMap::new(),
            order: Vec::new(),
            pending: HashMap::new(),
        })
    })
}

/// Parse a DNS-JSON response from the trusted resolvers (1.1.1.1 / 223.5.5.5).
pub fn parse_trusted_dns_response(
    body: &str,
    hostname: &str,
) -> Result<(Vec<ResolvedAddress>, u64), String> {
    let data: Value = serde_json::from_str(body).map_err(|_| BLOCKED_MEDIA_MESSAGE.to_string())?;
    let status = data.get("Status").and_then(Value::as_i64).unwrap_or(-1);
    if status != 0 {
        return Err(BLOCKED_MEDIA_MESSAGE.to_string());
    }
    let rows: Vec<&Value> = data
        .get("Answer")
        .and_then(Value::as_array)
        .map(|answers| {
            answers
                .iter()
                .filter(|item| item.get("type").and_then(Value::as_i64) == Some(1))
                .collect()
        })
        .unwrap_or_default();
    if rows.is_empty() {
        return Err(BLOCKED_MEDIA_MESSAGE.to_string());
    }
    let mut addresses = Vec::new();
    let mut ttl: i64 = 60;
    for row in rows {
        let address = row.get("data").and_then(Value::as_str).unwrap_or("");
        let Ok(ip) = address.parse::<IpAddr>() else {
            return Err(BLOCKED_MEDIA_MESSAGE.to_string());
        };
        if !matches!(ip, IpAddr::V4(_)) || !is_public_address(address) {
            return Err(BLOCKED_MEDIA_MESSAGE.to_string());
        }
        addresses.push(ResolvedAddress {
            address: address.to_string(),
            family: 4,
        });
        let row_ttl = row
            .get("TTL")
            .and_then(|value| {
                value
                    .as_f64()
                    .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(0.0);
        ttl = ttl.min(if row_ttl.is_finite() {
            row_ttl as i64
        } else {
            0
        });
    }
    let _ = hostname;
    Ok((addresses, ttl.clamp(0, 60) as u64))
}

fn query_trusted_endpoint(
    hostname: &str,
    endpoint: &str,
) -> Result<(Vec<ResolvedAddress>, u64), String> {
    let encoded = percent_encode_query(hostname);
    let url = format!("{endpoint}?name={encoded}&type=A");
    let request = HttpRequest::get(&url)
        .header("Accept", "application/dns-json")
        .timeout_ms(4000)
        .max_redirects(0)
        .max_bytes(65536);
    let response = hg_net::http::request(&ProxyMode::Direct, &request)?;
    if response.status != 200 {
        return Err(BLOCKED_MEDIA_MESSAGE.to_string());
    }
    let text = response.text();
    parse_trusted_dns_response(&text, hostname)
}

fn percent_encode_query(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

fn fetch_trusted_dns(hostname: &str) -> Result<(Vec<ResolvedAddress>, u64), String> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let endpoints = ["https://1.1.1.1/dns-query", "https://223.5.5.5/resolve"];
    for endpoint in endpoints {
        let tx = sender.clone();
        let host = hostname.to_string();
        std::thread::spawn(move || {
            let _ = tx.send(query_trusted_endpoint(&host, endpoint));
        });
    }
    drop(sender);
    let mut errors: Vec<String> = Vec::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(4000);
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(TRUSTED_DNS_TIMEOUT_MESSAGE.to_string());
        }
        match receiver.recv_timeout(remaining) {
            Ok(Ok(result)) => return Ok(result),
            Ok(Err(error)) => {
                if error == BLOCKED_MEDIA_MESSAGE {
                    errors.push(error);
                } else {
                    errors.push(error);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                return Err(TRUSTED_DNS_TIMEOUT_MESSAGE.to_string());
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    Err(errors
        .into_iter()
        .find(|error| error == BLOCKED_MEDIA_MESSAGE)
        .unwrap_or_else(|| "官网安全 DNS 解析失败".to_string()))
}

/// Resolve a hostname to public addresses, falling back to the trusted HTTPS
/// resolvers when every system answer is a Fake-IP address.
pub fn resolve_public_addresses(hostname: &str) -> Result<Vec<ResolvedAddress>, String> {
    let key = hostname.to_lowercase();
    let state_ref = dns_state();
    {
        let mut state = state_ref.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = state.cache.get(&key) {
            if entry.expires > now_ms() {
                return Ok(entry.addresses.clone());
            }
            state.cache.remove(&key);
            state.order.retain(|item| item != &key);
        }
        if let Some(flight) = state.pending.get(&key).cloned() {
            drop(state);
            return flight.wait();
        }
        let flight = Arc::new(DnsFlight::new());
        state.pending.insert(key.clone(), flight.clone());
        drop(state);
        let result = fetch_trusted_dns(hostname).map(|(addresses, ttl)| {
            let mut state = state_ref.lock().unwrap_or_else(|p| p.into_inner());
            state.pending.remove(&key);
            if result_ok(&addresses) {
                state.cache.insert(
                    key.clone(),
                    DnsCacheEntry {
                        addresses: addresses.clone(),
                        expires: now_ms() + ttl as i64 * 1000,
                    },
                );
                state.order.push(key.clone());
                while state.order.len() > PUBLIC_DNS_CACHE_LIMIT {
                    if let Some(oldest) = state.order.first().cloned() {
                        state.order.remove(0);
                        state.cache.remove(&oldest);
                    } else {
                        break;
                    }
                }
            }
            addresses
        });
        let result = match result {
            Ok(addresses) => Ok(addresses),
            Err(error) => {
                let mut state = state_ref.lock().unwrap_or_else(|p| p.into_inner());
                state.pending.remove(&key);
                Err(error)
            }
        };
        flight.finish(result.clone());
        return result;
    }
}

fn result_ok(addresses: &[ResolvedAddress]) -> bool {
    !addresses.is_empty()
}

fn system_resolve(hostname: &str, port: u16) -> Result<Vec<ResolvedAddress>, String> {
    let mut results = Vec::new();
    let iter = (hostname, port)
        .to_socket_addrs()
        .map_err(|_| "片源域名未解析到地址".to_string())?;
    for addr in iter {
        let ip = addr.ip();
        results.push(ResolvedAddress {
            address: ip.to_string(),
            family: if ip.is_ipv4() { 4 } else { 6 },
        });
    }
    if results.is_empty() {
        return Err("片源域名未解析到地址".to_string());
    }
    Ok(results)
}

/// Validate a public media request/redirect chain and pin connections to
/// checked public addresses. Mirrors `webMediaRequestOptions` in
/// `src/native/web-media-guard.js`.
pub fn guarded_media_request(
    proxy: &ProxyMode,
    request: &HttpRequest,
    trusted_official_dns: bool,
) -> Result<HttpResponse, String> {
    if !is_public_media_url(&request.url) {
        return Err(BLOCKED_MEDIA_MESSAGE.to_string());
    }
    let initial = Url::parse(&request.url).map_err(|_| BLOCKED_MEDIA_MESSAGE.to_string())?;
    if trusted_official_dns && initial.origin().ascii_serialization() != "https://hongguoduanju.com"
    {
        return Err(BLOCKED_MEDIA_MESSAGE.to_string());
    }
    let hosts: Arc<Mutex<HashMap<String, (String, String)>>> = Arc::new(Mutex::new(HashMap::new()));
    {
        let mut map = hosts.lock().unwrap_or_else(|p| p.into_inner());
        map.insert(
            initial.host_str().unwrap_or("").to_lowercase(),
            (
                initial.scheme().to_string(),
                initial.origin().ascii_serialization(),
            ),
        );
    }
    let hosts_for_validate = hosts.clone();
    let hosts_for_resolve = hosts.clone();
    let validate = move |url: &str, _base: &str, redirects: usize, host: &str| {
        if redirects > 0 && !is_public_media_url(url) {
            return Err(BLOCKED_MEDIA_MESSAGE.to_string());
        }
        let parsed = Url::parse(url).map_err(|_| BLOCKED_MEDIA_MESSAGE.to_string())?;
        let mut map = hosts_for_validate.lock().unwrap_or_else(|p| p.into_inner());
        map.insert(
            host.to_lowercase(),
            (
                parsed.scheme().to_string(),
                parsed.origin().ascii_serialization(),
            ),
        );
        Ok(())
    };
    let resolve = move |host: &str, port: u16| {
        let map = hosts_for_resolve.lock().unwrap_or_else(|p| p.into_inner());
        let entry = map.get(&host.to_lowercase()).cloned();
        let official = entry
            .as_ref()
            .map(|(_, origin)| origin == "https://hongguoduanju.com")
            .unwrap_or(false);
        let scheme = entry
            .as_ref()
            .map(|(scheme, _)| scheme.clone())
            .unwrap_or_else(|| "https".to_string());
        let trusted = if official && trusted_official_dns {
            let addresses = resolve_public_addresses(host)?;
            if addresses.iter().any(|a| a.family == 6) {
                return Err(BLOCKED_MEDIA_MESSAGE.to_string());
            }
            addresses
        } else {
            let addresses = match system_resolve(host, port) {
                Ok(addresses) => addresses,
                Err(error) => return Err(error),
            };
            let target_known = entry.is_some();
            if target_known
                && addresses
                    .iter()
                    .any(|item| !is_public_address(&item.address))
            {
                let fake_only = addresses.iter().all(|item| is_fake_address(&item.address));
                if fake_only && scheme == "https" {
                    resolve_public_addresses(host)?
                } else {
                    return Err(BLOCKED_MEDIA_MESSAGE.to_string());
                }
            } else {
                addresses
            }
        };
        let mut sockets = Vec::new();
        for address in trusted {
            let ip: IpAddr = address
                .address
                .parse()
                .map_err(|_| BLOCKED_MEDIA_MESSAGE.to_string())?;
            sockets.push(SocketAddr::new(ip, port));
        }
        Ok(Some(sockets))
    };
    request_resolved(proxy, request, resolve, validate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_public_and_private_addresses() {
        assert!(is_public_address("8.8.8.8"));
        assert!(!is_public_address("127.0.0.1"));
        assert!(!is_public_address("10.0.0.1"));
        assert!(!is_public_address("100.64.0.1"));
        assert!(!is_public_address("172.16.0.1"));
        assert!(!is_public_address("192.168.1.1"));
        assert!(!is_public_address("198.18.0.1"));
        assert!(!is_public_address("203.0.113.1"));
        assert!(!is_public_address("224.0.0.1"));
        assert!(is_public_address("2001:4860:4860::8888"));
        assert!(!is_public_address("::1"));
        assert!(!is_public_address("fc00::1"));
        assert!(!is_public_address("2001:db8::1"));
        assert!(is_fake_address("198.18.0.1"));
        assert!(is_fake_address("fc00::1"));
    }

    #[test]
    fn trusted_dns_parser_requires_public_ipv4_answers() {
        let ok = r#"{"Status":0,"Answer":[{"name":"cdn.example.com","type":1,"TTL":20,"data":"93.184.216.34"},{"name":"x","type":5,"TTL":300,"data":"alias"}]}"#;
        let (addresses, ttl) = parse_trusted_dns_response(ok, "cdn.example.com").unwrap();
        assert_eq!(
            addresses,
            vec![ResolvedAddress {
                address: "93.184.216.34".to_string(),
                family: 4
            }]
        );
        assert_eq!(ttl, 20);
        assert_eq!(
            parse_trusted_dns_response(
                r#"{"Status":0,"Answer":[{"type":1,"TTL":20,"data":"198.18.0.1"}]}"#,
                "x"
            )
            .unwrap_err(),
            BLOCKED_MEDIA_MESSAGE
        );
        assert_eq!(
            parse_trusted_dns_response(r#"{"Status":3,"Answer":[]}"#, "x").unwrap_err(),
            BLOCKED_MEDIA_MESSAGE
        );
        assert_eq!(
            parse_trusted_dns_response(
                r#"{"Status":0,"Answer":[{"type":1,"TTL":20,"data":"2001:db8::1"}]}"#,
                "x"
            )
            .unwrap_err(),
            BLOCKED_MEDIA_MESSAGE
        );
    }

    #[test]
    fn validates_media_urls_and_redirects() {
        assert!(is_public_media_url("https://cdn.example.com/a.mp4"));
        assert!(!is_public_media_url("http://127.0.0.1/a.mp4"));
        assert!(!is_public_media_url(
            "https://user:pass@cdn.example.com/a.mp4"
        ));
        assert!(!is_public_media_url("file:///etc/passwd"));
        assert!(!is_public_media_url("https://localhost/a.mp4"));
        assert!(is_public_redirect(
            "https://cdn.example.com/a.mp4",
            "/b.mp4"
        ));
        assert!(!is_public_redirect(
            "https://cdn.example.com/a.mp4",
            "http://127.0.0.1/private"
        ));
        assert!(is_trusted_official_url(
            "https://hongguoduanju.com/detail?series_id=1"
        ));
        assert!(!is_trusted_official_url(
            "https://hongguoduanju.com.evil.test/"
        ));
    }
}
