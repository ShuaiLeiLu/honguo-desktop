//! Blocking HTTP client with proxy resolution, redirect tracking and
//! response limits used by the source, account, download and server layers.

use reqwest::blocking::{Client, ClientBuilder};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::redirect::Policy;
use reqwest::{Method, Proxy};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: HashMap<String, String>,
    pub body: Option<Vec<u8>>,
    pub timeout_ms: u64,
    pub max_redirects: usize,
    pub max_bytes: usize,
}

impl HttpRequest {
    pub fn get(url: &str) -> Self {
        Self {
            method: "GET".to_string(),
            url: url.to_string(),
            headers: HashMap::new(),
            body: None,
            timeout_ms: 12000,
            max_redirects: 5,
            max_bytes: 16 * 1024 * 1024,
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.insert(name.to_string(), value.to_string());
        self
    }

    pub fn timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = timeout_ms;
        self
    }

    pub fn max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    pub fn max_redirects(mut self, max_redirects: usize) -> Self {
        self.max_redirects = max_redirects;
        self
    }
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
    pub final_url: String,
}

impl HttpResponse {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json(&self) -> Result<Value, String> {
        serde_json::from_slice(&self.body).map_err(|e| e.to_string())
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Proxy selection for an HTTP client. `None` forces direct connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyMode {
    Direct,
    System,
    Fixed(String),
}

fn apply_proxy_mode(builder: ClientBuilder, proxy: &ProxyMode) -> Result<ClientBuilder, String> {
    match proxy {
        ProxyMode::Direct => Ok(builder.no_proxy()),
        ProxyMode::System => Ok(builder),
        ProxyMode::Fixed(url) => {
            let mut parsed = url::Url::parse(url).map_err(|_| "代理地址格式无效".to_string())?;
            if !matches!(
                parsed.scheme(),
                "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
            ) {
                return Err("代理地址格式无效".to_string());
            }
            let username = parsed.username().to_string();
            let password = parsed.password().unwrap_or("").to_string();
            if parsed.host_str().unwrap_or("").is_empty() {
                return Err("代理地址格式无效".to_string());
            }
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
            let mut proxy = Proxy::all(parsed.as_str()).map_err(|e| e.to_string())?;
            if !username.is_empty() {
                let decoded_user = percent_decode(&username);
                let decoded_pass = percent_decode(&password);
                proxy = proxy.basic_auth(&decoded_user, &decoded_pass);
            }
            Ok(builder.no_proxy().proxy(proxy))
        }
    }
}

fn percent_decode(value: &str) -> String {
    percent_encoding::percent_decode_str(value)
        .decode_utf8_lossy()
        .to_string()
}

pub fn base_client_builder(proxy: &ProxyMode, timeout_ms: u64) -> Result<ClientBuilder, String> {
    base_client_builder_with_redirects(proxy, timeout_ms, 0)
}

pub fn base_client_builder_with_redirects(
    proxy: &ProxyMode,
    timeout_ms: u64,
    max_redirects: usize,
) -> Result<ClientBuilder, String> {
    let timeout = Duration::from_millis(timeout_ms.max(1));
    let redirect = if max_redirects == 0 {
        Policy::none()
    } else {
        Policy::limited(max_redirects)
    };
    let builder = ClientBuilder::new()
        .redirect(redirect)
        .timeout(timeout)
        .connect_timeout(Duration::from_millis(timeout_ms.max(1).min(15000)));
    apply_proxy_mode(builder, proxy)
}

pub fn base_client_builder_follow(
    proxy: &ProxyMode,
    timeout_ms: u64,
    max_redirects: usize,
) -> Result<ClientBuilder, String> {
    base_client_builder_with_redirects(proxy, timeout_ms, max_redirects)
}

/// Convert a resolved `hg-core` proxy route into a reqwest client proxy mode.
/// For connectivity probes and custom request routing, only an explicit URL
/// enables a proxy (a system snapshot without a bypass-resolved URL means
/// direct, matching axios `proxy: false`).
pub fn proxy_mode_for_resolved(resolved: &hg_core::proxy::ResolvedProxy) -> ProxyMode {
    match resolved.url.as_ref() {
        Some(url) if !url.is_empty() => ProxyMode::Fixed(url.clone()),
        _ => ProxyMode::Direct,
    }
}

/// Convert a resolved route into the general client mode (system mode without
/// snapshot stays on the system/env default).
pub fn proxy_mode_from_resolved(resolved: &hg_core::proxy::ResolvedProxy) -> ProxyMode {
    match (resolved.mode.as_str(), resolved.url.as_ref()) {
        ("direct", _) => ProxyMode::Direct,
        ("custom", Some(url)) if !url.is_empty() => ProxyMode::Fixed(url.clone()),
        ("system", Some(url)) if !url.is_empty() => ProxyMode::Fixed(url.clone()),
        ("system", None) => ProxyMode::System,
        _ => ProxyMode::Direct,
    }
}

pub fn build_client(proxy: &ProxyMode, timeout_ms: u64) -> Result<Client, String> {
    base_client_builder(proxy, timeout_ms)?
        .build()
        .map_err(|e| e.to_string())
}

fn header_map(headers: &HashMap<String, String>) -> Result<HeaderMap, String> {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        let header_name =
            HeaderName::from_bytes(name.as_bytes()).map_err(|_| "请求头名称无效".to_string())?;
        let header_value =
            HeaderValue::from_str(value).map_err(|_| "请求头内容无效".to_string())?;
        map.insert(header_name, header_value);
    }
    Ok(map)
}

pub fn request(proxy: &ProxyMode, request: &HttpRequest) -> Result<HttpResponse, String> {
    request_with_validator(proxy, request, |_, _, _, _| Ok(()))
}

/// Perform a request following redirects; `validate` receives
/// `(requested_url, base_url, redirect_count, resolved_host)` before each hop
/// and may reject unsafe targets.
pub fn request_with_validator<F>(
    proxy: &ProxyMode,
    request: &HttpRequest,
    validate: F,
) -> Result<HttpResponse, String>
where
    F: FnMut(&str, &str, usize, &str) -> Result<(), String>,
{
    request_resolved(proxy, request, |_, _| Ok(None), validate)
}

/// Like `request_with_validator`, with a per-hop DNS resolver returning
/// explicit socket addresses to pin the connection to.
pub fn request_resolved<R, V>(
    proxy: &ProxyMode,
    request: &HttpRequest,
    mut resolve: R,
    mut validate: V,
) -> Result<HttpResponse, String>
where
    R: FnMut(&str, u16) -> Result<Option<Vec<SocketAddr>>, String>,
    V: FnMut(&str, &str, usize, &str) -> Result<(), String>,
{
    let method = Method::from_bytes(request.method.to_uppercase().as_bytes())
        .map_err(|_| "请求方法无效".to_string())?;
    let headers = header_map(&request.headers)?;
    let mut current_url = request.url.clone();
    let mut base_url = current_url.clone();
    let mut redirects = 0usize;
    loop {
        let parsed = url::Url::parse(&current_url).map_err(|_| "请求地址格式无效".to_string())?;
        let host = parsed.host_str().unwrap_or("").to_string();
        validate(&current_url, &base_url, redirects, &host)?;
        let mut builder_holder = build_client(proxy, request.timeout_ms)?;
        // If a resolver is provided, rebuild the client with pinned addresses.
        if host.parse::<IpAddr>().is_err() {
            let port = parsed.port_or_known_default().unwrap_or(80);
            if let Some(addresses) = resolve(&host, port)? {
                if addresses.is_empty() {
                    return Err("片源域名未解析到地址".to_string());
                }
                let mut builder = base_client_builder(proxy, request.timeout_ms)?;
                builder = builder.resolve_to_addrs(&host, &addresses);
                builder_holder = builder.build().map_err(|e| e.to_string())?;
            }
        }
        let client = &builder_holder;
        let mut builder = client.request(method.clone(), &current_url);
        let hop_headers = {
            let mut hop = headers.clone();
            if redirects > 0 {
                hop.remove(reqwest::header::HOST);
            }
            hop
        };
        builder = builder.headers(hop_headers);
        if let Some(body) = &request.body {
            if method != Method::GET && method != Method::HEAD {
                builder = builder.body(body.clone());
            }
        }
        let response = builder.send().map_err(|error| {
            if error.is_timeout() {
                "请求超时".to_string()
            } else if error.is_connect() {
                "网络连接失败".to_string()
            } else {
                error.to_string()
            }
        })?;
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) && redirects < request.max_redirects {
            if let Some(location) = response.headers().get(reqwest::header::LOCATION) {
                let location = location.to_str().map_err(|_| "跳转地址无效".to_string())?;
                let next = parsed
                    .join(location)
                    .map_err(|_| "跳转地址无效".to_string())?;
                base_url = current_url.clone();
                current_url = next.to_string();
                redirects += 1;
                continue;
            }
        }
        let mut out_headers = HashMap::new();
        for (name, value) in response.headers() {
            if let Ok(text) = value.to_str() {
                out_headers.insert(name.as_str().to_lowercase(), text.to_string());
            }
        }
        let final_url = response.url().to_string();
        let mut body = Vec::new();
        let mut reader = response.take(request.max_bytes as u64 + 1);
        reader.read_to_end(&mut body).map_err(|e| e.to_string())?;
        if body.len() > request.max_bytes {
            return Err("响应内容超过大小限制".to_string());
        }
        return Ok(HttpResponse {
            status,
            headers: out_headers,
            body,
            final_url,
        });
    }
}

pub fn json_error_placeholder() -> Value {
    json!({"error": "request failed"})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    fn serve_once<F>(handler: F) -> (String, thread::JoinHandle<()>)
    where
        F: FnOnce(&str) -> String + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let mut request = Vec::new();
            loop {
                let read = stream.read(&mut buf).unwrap_or(0);
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..read]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&request).to_string();
            let response = handler(&text);
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn fetches_response_with_limits() {
        let (base, handle) = serve_once(|_| {
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}".to_string()
        });
        let response =
            request(&ProxyMode::Direct, &HttpRequest::get(&format!("{base}/x"))).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.json().unwrap()["ok"], true);
        handle.join().unwrap();
    }

    #[test]
    fn follows_redirects_and_rejects_invalid_targets() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_thread = calls.clone();
        let handle = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 2048];
                let read = stream.read(&mut buf).unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..read]).to_string();
                calls_for_thread.fetch_add(1, Ordering::SeqCst);
                let response = if text.starts_with("GET /redirect") {
                    "HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndone"
                        .to_string()
                };
                let _ = stream.write_all(response.as_bytes());
            }
        });
        let mut seen = Vec::new();
        let response = request_with_validator(
            &ProxyMode::Direct,
            &HttpRequest::get(&format!("http://{addr}/redirect")),
            |url, _, redirects, _| {
                seen.push((url.to_string(), redirects));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.text(), "done");
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1].1, 1);
        handle.join().unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        let (base2, handle2) = serve_once(|_| {
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/escape\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
        });
        let error = request_with_validator(
            &ProxyMode::Direct,
            &HttpRequest::get(&format!("{base2}/x")),
            |url, _, redirects, _| {
                if redirects > 0 && url.contains("127.0.0.1:1") {
                    Err("blocked redirect".to_string())
                } else {
                    Ok(())
                }
            },
        )
        .unwrap_err();
        assert_eq!(error, "blocked redirect");
        handle2.join().unwrap();
    }

    #[test]
    fn rejects_oversized_response_and_invalid_proxy() {
        let (base, handle) = serve_once(|_| {
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_string()
        });
        let error = request(
            &ProxyMode::Direct,
            &HttpRequest::get(&format!("{base}/big")).max_bytes(2),
        )
        .unwrap_err();
        assert!(error.contains("大小限制"));
        handle.join().unwrap();
        assert!(build_client(&ProxyMode::Fixed("not a url".to_string()), 1000).is_err());
    }

    #[test]
    fn custom_proxy_decodes_credentials_and_authenticates_requests() {
        use base64::Engine;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let mut request = Vec::new();
            loop {
                let read = stream.read(&mut buf).unwrap_or(0);
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..read]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&request).to_lowercase();
            assert!(
                text.starts_with("get http://example.test/data http/1.1"),
                "proxy request line was {text}"
            );
            let expected = base64::engine::general_purpose::STANDARD.encode("user@name:p:ss");
            assert!(
                text.contains(&format!(
                    "proxy-authorization: basic {}",
                    expected.to_lowercase()
                )),
                "missing proxy auth header: {text}"
            );
            let response =
                "HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nproxied";
            let _ = stream.write_all(response.as_bytes());
        });
        let proxy = ProxyMode::Fixed(format!("http://user%40name:p%3Ass@{addr}"));
        let mut request = HttpRequest::get("http://example.test/data");
        request.max_redirects = 0;
        request.timeout_ms = 5_000;
        let response =
            request_resolved(&proxy, &request, |_, _| Ok(None), |_, _, _, _| Ok(())).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.text(), "proxied");
        handle.join().unwrap();
        assert!(build_client(&ProxyMode::Fixed("ftp://127.0.0.1:21".to_string()), 1000).is_err());
    }
}
