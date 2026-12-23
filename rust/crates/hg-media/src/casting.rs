//! DLNA casting parsing helpers compatible with `src/native/casting.js`.

use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{
    IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use url::Url;

pub fn private_ip(host: &str) -> bool {
    Regex::new(r"^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)")
        .unwrap()
        .is_match(host)
        && host.parse::<std::net::Ipv4Addr>().is_ok()
}

pub fn checked_url(value: &str, host: Option<&str>) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "电视设备地址无效".to_string())?;
    let hostname = url.host_str().unwrap_or("");
    if url.scheme() != "http"
        || !private_ip(hostname)
        || host.map(|h| h != hostname).unwrap_or(false)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("电视设备地址无效".into());
    }
    Ok(url)
}

pub fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn xml_decode(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

pub fn xml_text(xml: &str, tag: &str) -> String {
    let re = Regex::new(&format!(
        r"(?is)<(?:[\w-]+:)?{tag}(?:\s[^>]*)?>([\s\S]*?)</(?:[\w-]+:)?{tag}>"
    ))
    .unwrap();
    re.captures(xml)
        .map(|c| xml_decode(c[1].trim()))
        .unwrap_or_default()
}

pub fn parse_device(xml: &str, location: &str, local_address: &str) -> Result<Value, String> {
    if Regex::new(r"(?i)<!DOCTYPE|<!ENTITY").unwrap().is_match(xml) {
        return Err("设备描述格式不支持".into());
    }
    let url = checked_url(location, None)?;
    let host = url.host_str().unwrap_or("").to_string();
    let svc_re =
        Regex::new(r"(?is)<(?:[\w-]+:)?service\b[^>]*>([\s\S]*?)</(?:[\w-]+:)?service>").unwrap();
    let service = svc_re
        .captures_iter(xml)
        .map(|c| c[1].to_string())
        .find(|part| {
            Regex::new(r"^urn:schemas-upnp-org:service:AVTransport:\d+$")
                .unwrap()
                .is_match(&xml_text(part, "serviceType"))
        })
        .ok_or_else(|| "该设备不支持视频投屏".to_string())?;
    let base = {
        let raw_base = xml_text(xml, "URLBase");
        if raw_base.is_empty() {
            location.to_string()
        } else {
            checked_url(&raw_base, Some(&host))?.to_string()
        }
    };
    let base_url = Url::parse(&base).map_err(|_| "电视设备地址无效".to_string())?;
    let control_path = xml_text(&service, "controlURL");
    let control_full = base_url
        .join(&control_path)
        .map_err(|_| "电视设备地址无效".to_string())?;
    let control_checked = checked_url(control_full.as_str(), Some(&host))?;
    let name_raw = xml_text(xml, "friendlyName");
    let name: String = if name_raw.is_empty() {
        host.clone()
    } else {
        name_raw.chars().take(100).collect()
    };
    Ok(json!({
        "id": location,
        "name": name,
        "host": host,
        "localAddress": local_address,
        "serviceType": xml_text(&service, "serviceType"),
        "controlUrl": control_checked.to_string(),
    }))
}

pub fn range_for(value: Option<&str>, size: u64) -> Option<Value> {
    let Some(header) = value else {
        if size == 0 {
            return None;
        }
        return Some(json!({"start": 0, "end": size - 1, "partial": false}));
    };
    let re = Regex::new(r"^bytes=(\d*)-(\d*)$").unwrap();
    let caps = re.captures(header)?;
    let raw_start = &caps[1];
    let raw_end = &caps[2];
    if raw_start.is_empty() && raw_end.is_empty() {
        return None;
    }
    let start: u64 = if raw_start.is_empty() {
        let suffix: u64 = raw_end.parse().ok()?;
        // bytes=-0 is invalid; suffix larger than size clamps to 0.
        if suffix == 0 {
            return None;
        }
        size.saturating_sub(suffix)
    } else {
        raw_start.parse().ok()?
    };
    let end: u64 = if !raw_start.is_empty() && !raw_end.is_empty() {
        raw_end.parse::<u64>().ok()?.min(size.saturating_sub(1))
    } else {
        size.saturating_sub(1)
    };
    if start >= size || start > end {
        return None;
    }
    Some(json!({"start": start, "end": end, "partial": true}))
}

pub fn soap_envelope(service_type: &str, action: &str, values: &[(String, String)]) -> String {
    let fields: String = values
        .iter()
        .map(|(k, v)| format!("<{k}>{}</{k}>", xml_escape(v)))
        .collect();
    format!(
        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{service_type}\"><InstanceID>0</InstanceID>{fields}</u:{action}></s:Body></s:Envelope>"
    )
}

pub fn didl_metadata(title: &str, url: &str, size: u64) -> String {
    format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\"><item id=\"0\" parentID=\"-1\" restricted=\"1\"><dc:title>{}</dc:title><upnp:class>object.item.videoItem</upnp:class><res protocolInfo=\"http-get:*:video/mp4:*\" size=\"{size}\">{}</res></item></DIDL-Lite>",
        xml_escape(if title.is_empty() { "红果短剧" } else { title }),
        xml_escape(url)
    )
}

#[derive(Clone)]
pub struct CastDevice {
    pub id: String,
    pub name: String,
    pub host: String,
    pub local_address: String,
    pub service_type: String,
    pub control_url: String,
}

impl CastDevice {
    pub fn from_value(v: &Value) -> Option<Self> {
        Some(Self {
            id: v.get("id")?.as_str()?.to_string(),
            name: v
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            host: v.get("host")?.as_str()?.to_string(),
            local_address: v
                .get("localAddress")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            service_type: v
                .get("serviceType")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            control_url: v
                .get("controlUrl")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_control_requests_to_discovered_private_host() {
        let xml = "<root><friendlyName>客厅 &amp; 电视</friendlyName><serviceList><service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType><controlURL>/control</controlURL></service></serviceList></root>";
        let device = parse_device(xml, "http://192.168.1.2:80/device", "192.168.1.3").unwrap();
        assert_eq!(device["name"], "客厅 & 电视");
        assert_eq!(device["controlUrl"], "http://192.168.1.2/control");
        assert!(parse_device(
            &xml.replacen("/control", "http://8.8.8.8/control", 1),
            "http://192.168.1.2/device",
            "192.168.1.3"
        )
        .is_err());
        assert!(parse_device(
            &format!("<!DOCTYPE root>{xml}"),
            "http://192.168.1.2/device",
            "192.168.1.3"
        )
        .is_err());
        let ns = "<root><URLBase>http://192.168.1.2:1234/base/</URLBase><s:service><s:serviceType>urn:schemas-upnp-org:service:AVTransport:1</s:serviceType><s:controlURL>control</s:controlURL></s:service></root>";
        assert_eq!(
            parse_device(ns, "http://192.168.1.2/desc", "192.168.1.3").unwrap()["controlUrl"],
            "http://192.168.1.2:1234/base/control"
        );
        assert!(parse_device(
            &ns.replace("192.168.1.2:1234", "10.attacker.example"),
            "http://192.168.1.2/desc",
            "192.168.1.3"
        )
        .is_err());
    }

    #[test]
    fn handles_single_byte_ranges_and_soap_metadata() {
        assert_eq!(
            range_for(Some("bytes=-3"), 10),
            Some(json!({"start": 7, "end": 9, "partial": true}))
        );
        assert_eq!(
            range_for(Some("bytes=3-99"), 10),
            Some(json!({"start": 3, "end": 9, "partial": true}))
        );
        for bad in [
            "bytes=-0",
            "bytes=10-",
            "bytes=3-1",
            "bytes=0-1,3-4",
            "garbage",
        ] {
            assert_eq!(range_for(Some(bad), 10), None);
        }
        assert_eq!(
            range_for(None, 10),
            Some(json!({"start": 0, "end": 9, "partial": false}))
        );
        assert!(
            soap_envelope("urn:x", "Play", &[("Speed".into(), "1".into())])
                .contains("<Speed>1</Speed>")
        );
        assert!(didl_metadata("A&B", "http://x/y", 5).contains("A&amp;B"));
    }
}

// ---------------------------------------------------------------------------
// Live casting service (`createCastingService` in casting.js): SSDP discovery,
// SOAP control, capability-token HTTP media server and session lifecycle.
// ---------------------------------------------------------------------------

pub type ActionArgs = BTreeMap<String, String>;

#[derive(Clone, Debug)]
pub struct AbortSignal {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl AbortSignal {
    pub fn new() -> Self {
        Self {
            inner: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    pub fn abort(&self) {
        let (lock, cond) = &*self.inner;
        let mut aborted = lock.lock().unwrap();
        *aborted = true;
        cond.notify_all();
    }

    pub fn is_aborted(&self) -> bool {
        *self.inner.0.lock().unwrap()
    }

    /// Blocks until {@link abort} is called (handy for injectable transports).
    pub fn wait_aborted(&self) {
        let (lock, cond) = &*self.inner;
        let mut aborted = lock.lock().unwrap();
        while !*aborted {
            aborted = cond.wait(aborted).unwrap();
        }
    }

    pub fn wait_aborted_timeout(&self, timeout: Duration) -> bool {
        let (lock, cond) = &*self.inner;
        let aborted = lock.lock().unwrap();
        if *aborted {
            return true;
        }
        let (guard, _) = cond.wait_timeout(aborted, timeout).unwrap();
        *guard
    }
}

impl Default for AbortSignal {
    fn default() -> Self {
        Self::new()
    }
}

pub trait CastingTransport: Send + Sync {
    /// Returns discovered device objects with `id`, `name`, `host`, `localAddress`,
    /// and the parsed `serviceType`/`controlUrl` needed by live SOAP transports.
    fn discover_devices(&self) -> Result<Vec<Value>, String>;
    fn send_action(
        &self,
        device: &CastDevice,
        action: &str,
        args: &ActionArgs,
        cancel: Option<&AbortSignal>,
    ) -> Result<(), String>;

    fn file_size(&self, path: &Path) -> Result<u64, String> {
        std::fs::metadata(path)
            .map(|metadata| metadata.len())
            .map_err(|error| error.to_string())
    }
}

#[derive(Clone)]
pub struct CastMedia {
    pub buffer: Option<Vec<u8>>,
    pub file_path: Option<PathBuf>,
    pub title: Option<String>,
    pub release: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl CastMedia {
    pub fn from_buffer(buffer: Vec<u8>) -> Self {
        Self {
            buffer: Some(buffer),
            file_path: None,
            title: None,
            release: None,
        }
    }

    pub fn from_file(path: impl Into<PathBuf>) -> Self {
        Self {
            buffer: None,
            file_path: Some(path.into()),
            title: None,
            release: None,
        }
    }

    pub fn with_title(mut self, title: &str) -> Self {
        self.title = Some(title.to_string());
        self
    }

    pub fn with_release(mut self, release: impl Fn() + Send + Sync + 'static) -> Self {
        self.release = Some(Arc::new(release));
        self
    }
}

impl std::fmt::Debug for CastMedia {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CastMedia")
            .field("buffer_len", &self.buffer.as_ref().map(Vec::len))
            .field("file_path", &self.file_path)
            .field("title", &self.title)
            .finish()
    }
}

#[derive(Clone)]
enum MediaSource {
    Buffer(Arc<Vec<u8>>),
    File(PathBuf),
}

struct CastHttpServer {
    stop: Arc<AtomicBool>,
    connections: Arc<Mutex<HashMap<u64, TcpStream>>>,
    next_connection: AtomicU64,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl CastHttpServer {
    fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut connections) = self.connections.lock() {
            for (_, stream) in connections.iter() {
                let _ = stream.shutdown(Shutdown::Both);
            }
            connections.clear();
        }
        if let Ok(mut guard) = self.join.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

struct SessionContext {
    device: CastDevice,
    signal: AbortSignal,
    server: Mutex<Option<Arc<CastHttpServer>>>,
    disposed: AtomicBool,
    release: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl SessionContext {
    fn dispose(&self) {
        if self.disposed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.signal.abort();
        let server = self.server.lock().ok().and_then(|mut guard| guard.take());
        if let Some(server) = server {
            server.shutdown();
        }
        let release = self.release.lock().ok().and_then(|mut guard| guard.take());
        if let Some(release) = release {
            release();
        }
    }
}

struct ServiceState {
    devices: HashMap<String, CastDevice>,
    current: Option<Arc<SessionContext>>,
    start_active: Option<(u64, AbortSignal)>,
    control_job: Option<u64>,
    next_id: u64,
}

struct ScanShared {
    done: Mutex<Option<Result<Vec<Value>, String>>>,
    cond: Condvar,
}

pub struct CastingService {
    transport: Arc<dyn CastingTransport>,
    state: Mutex<ServiceState>,
    scan: Mutex<Option<Arc<ScanShared>>>,
}

fn make_token() -> String {
    let bytes: [u8; 16] = rand::random();
    let mut out = String::with_capacity(36);
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        let mut value = *byte;
        if index == 6 {
            value = (value & 0x0f) | 0x40;
        } else if index == 8 {
            value = (value & 0x3f) | 0x80;
        }
        out.push_str(&format!("{value:02x}"));
    }
    out
}

fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    headers: &[(&str, String)],
    body: &[u8],
) {
    let mut head = format!("HTTP/1.1 {status} {reason}\r\nConnection: close\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    if !body.is_empty() {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn serve_connection(
    mut stream: TcpStream,
    device_host: String,
    token: String,
    size: u64,
    media: MediaSource,
    stop: Arc<AtomicBool>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(4)));
    let mut raw: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&chunk[..n]);
                if raw.windows(4).any(|w| w == b"\r\n\r\n") || raw.len() > 65536 {
                    break;
                }
            }
            Err(_) => return,
        }
    }
    let head = String::from_utf8_lossy(&raw);
    let mut lines = head.split("\r\n");
    let Some(request_line) = lines.next() else {
        return;
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let peer = stream
        .peer_addr()
        .map(|addr| addr.ip().to_string())
        .unwrap_or_default();
    let remote = peer.strip_prefix("::ffff:").unwrap_or(&peer).to_string();
    let expected = format!("/{token}.mp4");
    if remote != device_host || target != expected {
        write_http_response(&mut stream, 404, "Not Found", &[], &[]);
        return;
    }
    if method != "GET" && method != "HEAD" {
        write_http_response(&mut stream, 405, "Method Not Allowed", &[], &[]);
        return;
    }
    let mut range_header: Option<String> = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("range") {
                range_header = Some(value.trim().to_string());
            }
        }
    }
    let Some(range) = range_for(range_header.as_deref(), size) else {
        write_http_response(
            &mut stream,
            416,
            "Range Not Satisfiable",
            &[
                ("Content-Range", format!("bytes */{size}")),
                ("Content-Length", "0".into()),
            ],
            &[],
        );
        return;
    };
    let start = range["start"].as_u64().unwrap_or(0);
    let end = range["end"].as_u64().unwrap_or(0);
    let partial = range["partial"].as_bool().unwrap_or(false);
    let length = end.saturating_sub(start) + 1;
    let mut headers: Vec<(&str, String)> = vec![
        ("Content-Type", "video/mp4".into()),
        ("Accept-Ranges", "bytes".into()),
        ("Content-Length", length.to_string()),
        ("transferMode.dlna.org", "Streaming".into()),
    ];
    if partial {
        headers.push(("Content-Range", format!("bytes {start}-{end}/{size}")));
    }
    let status = if partial { 206 } else { 200 };
    let reason = if partial { "Partial Content" } else { "OK" };
    let mut head = format!("HTTP/1.1 {status} {reason}\r\nConnection: close\r\n");
    for (name, value) in &headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    if method == "HEAD" {
        let _ = stream.flush();
        return;
    }
    match media {
        MediaSource::Buffer(bytes) => {
            let from = start as usize;
            let to = (end as usize + 1).min(bytes.len());
            if from <= to {
                let _ = stream.write_all(&bytes[from..to]);
            }
            let _ = stream.flush();
        }
        MediaSource::File(path) => {
            let Ok(mut file) = File::open(path) else {
                return;
            };
            if file.seek(SeekFrom::Start(start)).is_err() {
                return;
            }
            let mut remaining = length;
            let mut buffer = [0u8; 64 * 1024];
            while remaining > 0 {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let want = remaining.min(buffer.len() as u64) as usize;
                match file.read(&mut buffer[..want]) {
                    Ok(0) => break,
                    Ok(n) => {
                        if stream.write_all(&buffer[..n]).is_err() {
                            return;
                        }
                        remaining -= n as u64;
                    }
                    Err(_) => return,
                }
            }
            let _ = stream.flush();
        }
    }
}

fn start_http_server(
    bind_host: &str,
    device_host: String,
    token: String,
    size: u64,
    media: MediaSource,
) -> Result<(Arc<CastHttpServer>, u16), String> {
    let listener = TcpListener::bind((bind_host, 0)).map_err(|error| error.to_string())?;
    let port = listener
        .local_addr()
        .map_err(|error| error.to_string())?
        .port();
    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    let connections: Arc<Mutex<HashMap<u64, TcpStream>>> = Arc::new(Mutex::new(HashMap::new()));
    let next_connection = Arc::new(AtomicU64::new(1));
    let stop_thread = stop.clone();
    let connections_thread = connections.clone();
    let next_thread = next_connection.clone();
    let handle = thread::spawn(move || {
        while !stop_thread.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _)) => {
                    if stop_thread.load(Ordering::SeqCst) {
                        let _ = stream.shutdown(Shutdown::Both);
                        continue;
                    }
                    let id = next_thread.fetch_add(1, Ordering::SeqCst);
                    if let Ok(stream_clone) = stream.try_clone() {
                        if let Ok(mut map) = connections_thread.lock() {
                            map.insert(id, stream_clone);
                        }
                    }
                    let map = connections_thread.clone();
                    let stop_handler = stop_thread.clone();
                    let host = device_host.clone();
                    let token_handler = token.clone();
                    let media_handler = media.clone();
                    thread::spawn(move || {
                        serve_connection(
                            stream,
                            host,
                            token_handler,
                            size,
                            media_handler,
                            stop_handler,
                        );
                        if let Ok(mut map) = map.lock() {
                            map.remove(&id);
                        }
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(_) => {
                    if stop_thread.load(Ordering::SeqCst) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    });
    Ok((
        Arc::new(CastHttpServer {
            stop,
            connections,
            next_connection: AtomicU64::new(next_connection.load(Ordering::SeqCst)),
            join: Mutex::new(Some(handle)),
        }),
        port,
    ))
}

impl CastingService {
    pub fn new(transport: Arc<dyn CastingTransport>) -> Self {
        Self {
            transport,
            state: Mutex::new(ServiceState {
                devices: HashMap::new(),
                current: None,
                start_active: None,
                control_job: None,
                next_id: 1,
            }),
            scan: Mutex::new(None),
        }
    }

    pub fn default_live() -> Self {
        Self::new(Arc::new(SystemCastingTransport))
    }

    pub fn discover(&self) -> Result<Vec<Value>, String> {
        let shared = {
            let mut slot = self.scan.lock().unwrap();
            if let Some(existing) = slot.as_ref() {
                let existing = existing.clone();
                drop(slot);
                let mut done = existing.done.lock().unwrap();
                while done.is_none() {
                    done = existing.cond.wait(done).unwrap();
                }
                let result = done.clone().unwrap();
                return match result {
                    Ok(list) => Ok(list
                        .iter()
                        .map(|item| {
                            json!({
                                "id": item.get("id").and_then(Value::as_str).unwrap_or(""),
                                "name": item.get("name").and_then(Value::as_str).unwrap_or(""),
                            })
                        })
                        .collect()),
                    Err(error) => Err(error),
                };
            }
            let shared = Arc::new(ScanShared {
                done: Mutex::new(None),
                cond: Condvar::new(),
            });
            *slot = Some(shared.clone());
            shared
        };
        let result = self.transport.discover_devices();
        if let Ok(list) = &result {
            if let Ok(mut state) = self.state.lock() {
                state.devices.clear();
                for value in list {
                    if let Some(device) = CastDevice::from_value(value) {
                        state.devices.insert(device.id.clone(), device);
                    }
                }
            }
        }
        {
            let mut done = shared.done.lock().unwrap();
            *done = Some(result.clone());
            shared.cond.notify_all();
        }
        {
            let mut slot = self.scan.lock().unwrap();
            *slot = None;
        }
        match result {
            Ok(list) => Ok(list
                .iter()
                .map(|item| {
                    json!({
                        "id": item.get("id").and_then(Value::as_str).unwrap_or(""),
                        "name": item.get("name").and_then(Value::as_str).unwrap_or(""),
                    })
                })
                .collect()),
            Err(error) => Err(error),
        }
    }

    fn begin_start(&self) -> Result<(u64, AbortSignal), String> {
        let mut state = self.state.lock().unwrap();
        if state.start_active.is_some() || state.control_job.is_some() {
            return Err("投屏操作正在进行，请稍候".into());
        }
        let id = state.next_id;
        state.next_id += 1;
        let signal = AbortSignal::new();
        state.start_active = Some((id, signal.clone()));
        Ok((id, signal))
    }

    fn end_start(&self, id: u64) {
        let mut state = self.state.lock().unwrap();
        if state.start_active.as_ref().map(|(active_id, _)| *active_id) == Some(id) {
            state.start_active = None;
        }
    }

    fn clear_current_if(&self, context: &Arc<SessionContext>) {
        let mut state = self.state.lock().unwrap();
        if state
            .current
            .as_ref()
            .map(|current| Arc::ptr_eq(current, context))
            .unwrap_or(false)
        {
            state.current = None;
        }
    }

    pub fn start(&self, id: &str, media: CastMedia) -> Result<Value, String> {
        let (start_id, signal) = self.begin_start()?;
        let result = self.start_inner(start_id, &signal, id, media);
        self.end_start(start_id);
        result
    }

    fn start_inner(
        &self,
        _start_id: u64,
        signal: &AbortSignal,
        id: &str,
        media: CastMedia,
    ) -> Result<Value, String> {
        let ensure_active = || -> Result<(), String> {
            if signal.is_aborted() {
                Err("投屏已取消".into())
            } else {
                Ok(())
            }
        };
        let mut context_to_dispose: Option<Arc<SessionContext>> = None;
        let result = (|| -> Result<Value, String> {
            let device = {
                let state = self.state.lock().unwrap();
                state.devices.get(id).cloned()
            };
            let Some(device) = device else {
                return Err("请重新搜索并选择电视".into());
            };
            if media.buffer.is_none() && media.file_path.is_none() {
                return Err("请先下载或缓存本集后投屏".into());
            }
            let size = if let Some(buffer) = &media.buffer {
                if buffer.is_empty() {
                    if let Some(path) = &media.file_path {
                        self.transport.file_size(path)?
                    } else {
                        0
                    }
                } else {
                    buffer.len() as u64
                }
            } else {
                self.transport
                    .file_size(media.file_path.as_ref().unwrap())?
            };
            if size == 0 {
                return Err("视频文件为空".into());
            }
            let previous = {
                let state = self.state.lock().unwrap();
                state.current.clone()
            };
            if let Some(previous) = previous {
                self.transport.send_action(
                    &previous.device,
                    "Stop",
                    &ActionArgs::new(),
                    Some(signal),
                )?;
                self.clear_current_if(&previous);
                previous.dispose();
            }
            ensure_active()?;
            let token = make_token();
            let source = if let Some(buffer) = &media.buffer {
                if !buffer.is_empty() {
                    MediaSource::Buffer(Arc::new(buffer.clone()))
                } else {
                    MediaSource::File(media.file_path.clone().unwrap())
                }
            } else {
                MediaSource::File(media.file_path.clone().unwrap())
            };
            let context = Arc::new(SessionContext {
                device: device.clone(),
                signal: signal.clone(),
                server: Mutex::new(None),
                disposed: AtomicBool::new(false),
                release: Mutex::new(media.release.clone()),
            });
            context_to_dispose = Some(context.clone());
            {
                let mut state = self.state.lock().unwrap();
                state.current = Some(context.clone());
            }
            let (server, port) = match start_http_server(
                &device.local_address,
                device.host.clone(),
                token.clone(),
                size,
                source,
            ) {
                Ok(value) => value,
                Err(error) => return Err(error),
            };
            {
                if let Ok(mut slot) = context.server.lock() {
                    *slot = Some(server.clone());
                }
                if context.disposed.load(Ordering::SeqCst) {
                    server.shutdown();
                }
            }
            ensure_active()?;
            let url = format!("http://{}:{}/{}.mp4", device.local_address, port, token);
            let title = media.title.clone().unwrap_or_else(|| "红果短剧".into());
            let metadata = didl_metadata(&title, &url, size);
            let mut set_args = ActionArgs::new();
            set_args.insert("CurrentURI".into(), url);
            set_args.insert("CurrentURIMetaData".into(), metadata);
            self.transport
                .send_action(&device, "SetAVTransportURI", &set_args, Some(signal))?;
            ensure_active()?;
            let mut play_args = ActionArgs::new();
            play_args.insert("Speed".into(), "1".into());
            self.transport
                .send_action(&device, "Play", &play_args, Some(signal))?;
            ensure_active()?;
            Ok(json!({"name": device.name}))
        })();
        if result.is_err() {
            if let Some(context) = &context_to_dispose {
                self.clear_current_if(context);
                context.dispose();
            }
        }
        result
    }

    pub fn control(&self, action: &str) -> Result<(), String> {
        if !matches!(action, "Play" | "Pause" | "Stop") {
            return Err("投屏操作无效".into());
        }
        let (job_id, context) = {
            let mut state = self.state.lock().unwrap();
            if action != "Stop" && (state.control_job.is_some() || state.start_active.is_some()) {
                return Err("投屏操作正在进行，请稍候".into());
            }
            let context = state.current.clone();
            if context.is_none() && state.start_active.is_none() {
                if action == "Stop" {
                    return Ok(());
                }
                return Err("当前没有投屏".into());
            }
            let job_id = state.next_id;
            state.next_id += 1;
            state.control_job = Some(job_id);
            (job_id, context)
        };
        let mut result = Ok(());
        if action == "Stop" {
            self.close();
            if let Some(context) = context {
                result =
                    self.transport
                        .send_action(&context.device, "Stop", &ActionArgs::new(), None);
            }
        } else if let Some(context) = context {
            let mut args = ActionArgs::new();
            if action == "Play" {
                args.insert("Speed".into(), "1".into());
            }
            result =
                self.transport
                    .send_action(&context.device, action, &args, Some(&context.signal));
        }
        {
            let mut state = self.state.lock().unwrap();
            if state.control_job == Some(job_id) {
                state.control_job = None;
            }
        }
        result
    }

    pub fn status(&self) -> Value {
        let state = self.state.lock().unwrap();
        match &state.current {
            Some(context) => json!({"active": true, "name": context.device.name}),
            None => json!({"active": false, "name": ""}),
        }
    }

    pub fn close(&self) {
        let (start_signal, previous) = {
            let mut state = self.state.lock().unwrap();
            let start_signal = state
                .start_active
                .as_ref()
                .map(|(_, signal)| signal.clone());
            let previous = state.current.take();
            (start_signal, previous)
        };
        if let Some(signal) = start_signal {
            signal.abort();
        }
        if let Some(context) = previous {
            context.dispose();
        }
    }
}

impl Drop for CastingService {
    fn drop(&mut self) {
        self.close();
    }
}

// ---------------------------------------------------------------------------
// Live system transport: SSDP UDP discovery and HTTP/SOAP requests.
// ---------------------------------------------------------------------------

pub struct SystemCastingTransport;

const SSDP_PACKET: &str = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: urn:schemas-upnp-org:device:MediaRenderer:1\r\n\r\n";

struct RawHttpResponse {
    status: u16,
    body: Vec<u8>,
    local_address: String,
}

fn http_request(
    url: &Url,
    method: &str,
    headers: &[(&str, String)],
    body: &[u8],
    signal: Option<&AbortSignal>,
) -> Result<RawHttpResponse, String> {
    let host = url.host_str().unwrap_or("");
    let port = url.port().unwrap_or(80);
    let ip: Ipv4Addr = host.parse().map_err(|_| "电视设备地址无效".to_string())?;
    let address = SocketAddr::new(IpAddr::V4(ip), port);
    if let Some(signal) = signal {
        if signal.is_aborted() {
            return Err("投屏已取消".into());
        }
    }
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_secs(4)).map_err(|error| {
            if error.kind() == std::io::ErrorKind::TimedOut {
                "电视连接超时".to_string()
            } else {
                error.to_string()
            }
        })?;
    let local_address = stream
        .local_addr()
        .map(|addr| addr.ip().to_string())
        .unwrap_or_default();
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    let mut path = url.path().to_string();
    if path.is_empty() {
        path.push('/');
    }
    if let Some(query) = url.query() {
        path.push('?');
        path.push_str(query);
    }
    let host_header = if port == 80 {
        host.to_string()
    } else {
        format!("{host}:{port}")
    };
    let mut request =
        format!("{method} {path} HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    if !body.is_empty() || method == "POST" {
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|error| error.to_string())?;
    if !body.is_empty() {
        stream.write_all(body).map_err(|error| error.to_string())?;
    }
    let _ = stream.flush();
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut raw: Vec<u8> = Vec::new();
    let mut header_end: Option<usize> = None;
    let mut content_length: Option<usize> = None;
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(signal) = signal {
            if signal.is_aborted() {
                return Err("投屏已取消".into());
            }
        }
        if Instant::now() >= deadline {
            if header_end.is_some() && content_length.is_none() {
                break;
            }
            return Err("电视连接超时".into());
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&chunk[..n]);
                if raw.len() > 1024 * 1024 {
                    return Err("设备响应过大".into());
                }
                if header_end.is_none() {
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let head = String::from_utf8_lossy(&raw[..pos]);
                        for line in head.split("\r\n").skip(1) {
                            if let Some((name, value)) = line.split_once(':') {
                                if name.trim().eq_ignore_ascii_case("content-length") {
                                    content_length = value.trim().parse::<usize>().ok();
                                }
                            }
                        }
                    }
                }
                if let (Some(end), Some(length)) = (header_end, content_length) {
                    if raw.len() >= end + length {
                        break;
                    }
                }
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    let Some(end) = header_end else {
        return Err("电视响应无效".into());
    };
    let head = String::from_utf8_lossy(&raw[..end]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| "电视响应无效".to_string())?;
    let mut response_body = raw[end..].to_vec();
    if let Some(length) = content_length {
        response_body.truncate(length);
    }
    Ok(RawHttpResponse {
        status,
        body: response_body,
        local_address,
    })
}

#[cfg(unix)]
fn set_multicast_interface(socket: &UdpSocket, address: Ipv4Addr) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let in_addr = libc::in_addr {
        s_addr: u32::from_ne_bytes(address.octets()),
    };
    let result = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::IPPROTO_IP,
            libc::IP_MULTICAST_IF,
            &in_addr as *const libc::in_addr as *const libc::c_void,
            std::mem::size_of::<libc::in_addr>() as libc::socklen_t,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(unix))]
fn set_multicast_interface(_socket: &UdpSocket, _address: Ipv4Addr) -> std::io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn local_private_ipv4_addresses() -> Vec<Ipv4Addr> {
    let mut result = Vec::new();
    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) != 0 {
            return result;
        }
        let mut current = ifap;
        while !current.is_null() {
            let ifa = &*current;
            if !ifa.ifa_addr.is_null() && (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET {
                let flags = ifa.ifa_flags as u32;
                let up = flags & (libc::IFF_UP as u32) != 0;
                let loopback = flags & (libc::IFF_LOOPBACK as u32) != 0;
                if up && !loopback {
                    let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    let address = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                    if private_ip(&address.to_string()) {
                        result.push(address);
                    }
                }
            }
            current = ifa.ifa_next;
        }
        libc::freeifaddrs(ifap);
    }
    result.sort();
    result.dedup();
    result
}

#[cfg(not(unix))]
fn local_private_ipv4_addresses() -> Vec<Ipv4Addr> {
    Vec::new()
}

impl CastingTransport for SystemCastingTransport {
    fn discover_devices(&self) -> Result<Vec<Value>, String> {
        let socket = UdpSocket::bind("0.0.0.0:0").map_err(|error| error.to_string())?;
        let addresses = local_private_ipv4_addresses();
        if addresses.is_empty() {
            return Err("没有可用的局域网连接".into());
        }
        let packet = SSDP_PACKET.as_bytes();
        let target: SocketAddr = "239.255.255.250:1900".parse().unwrap();
        let mut sent = 0usize;
        let mut last_error: Option<String> = None;
        for address in addresses {
            if let Err(error) = set_multicast_interface(&socket, address) {
                last_error = Some(error.to_string());
                continue;
            }
            match socket.send_to(packet, target) {
                Ok(_) => sent += 1,
                Err(error) => last_error = Some(error.to_string()),
            }
        }
        if sent == 0 {
            return Err(last_error.unwrap_or_else(|| "没有可用的局域网连接".into()));
        }
        let location_re = Regex::new(r"(?im)^location:\s*(.+)$").unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut locations: Vec<String> = Vec::new();
        let mut buffer = [0u8; 4096];
        while Instant::now() < deadline && locations.len() < 32 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let _ = socket.set_read_timeout(Some(remaining.min(Duration::from_millis(250))));
            match socket.recv_from(&mut buffer) {
                Ok((size, remote)) => {
                    if locations.len() >= 32 {
                        break;
                    }
                    let remote_ip = remote.ip().to_string();
                    if !private_ip(&remote_ip) {
                        continue;
                    }
                    let text = String::from_utf8_lossy(&buffer[..size]);
                    if let Some(caps) = location_re.captures(&text) {
                        let location = caps.get(1).unwrap().as_str().trim();
                        if let Ok(url) = checked_url(location, Some(&remote_ip)) {
                            let href = url.to_string();
                            if !locations.contains(&href) {
                                locations.push(href);
                            }
                        }
                    }
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        || error.kind() == std::io::ErrorKind::TimedOut
                        || error.kind() == std::io::ErrorKind::Interrupted =>
                {
                    continue;
                }
                Err(_) => break,
            }
        }
        drop(socket);
        let mut devices = Vec::new();
        for location in locations {
            let Ok(url) = Url::parse(&location) else {
                continue;
            };
            let Ok(response) = http_request(&url, "GET", &[], &[], None) else {
                continue;
            };
            if response.status != 200 {
                continue;
            }
            let xml = String::from_utf8_lossy(&response.body);
            if let Ok(device) = parse_device(&xml, &location, &response.local_address) {
                devices.push(device);
            }
        }
        Ok(devices)
    }

    fn send_action(
        &self,
        device: &CastDevice,
        action: &str,
        args: &ActionArgs,
        cancel: Option<&AbortSignal>,
    ) -> Result<(), String> {
        let url = checked_url(&device.control_url, Some(&device.host))?;
        let values: Vec<(String, String)> = args
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let body = soap_envelope(&device.service_type, action, &values);
        let headers = vec![
            ("Content-Type", "text/xml; charset=\"utf-8\"".to_string()),
            (
                "SOAPAction",
                format!("\"{}#{}\"", device.service_type, action),
            ),
        ];
        let response = http_request(&url, "POST", &headers, body.as_bytes(), cancel)?;
        if response.status == 200 {
            Ok(())
        } else {
            Err(format!("电视请求失败（HTTP {}）", response.status))
        }
    }
}

#[cfg(test)]
mod service_tests {
    use super::*;
    use std::sync::Condvar;

    struct MockTransport {
        discover: Box<dyn Fn() -> Result<Vec<Value>, String> + Send + Sync>,
        send: Box<
            dyn Fn(&CastDevice, &str, &ActionArgs, Option<&AbortSignal>) -> Result<(), String>
                + Send
                + Sync,
        >,
    }

    impl CastingTransport for MockTransport {
        fn discover_devices(&self) -> Result<Vec<Value>, String> {
            (self.discover)()
        }

        fn send_action(
            &self,
            device: &CastDevice,
            action: &str,
            args: &ActionArgs,
            cancel: Option<&AbortSignal>,
        ) -> Result<(), String> {
            (self.send)(device, action, args, cancel)
        }
    }

    fn mock_devices() -> Vec<Value> {
        vec![
            json!({"id": "tv", "name": "Fixture TV", "host": "127.0.0.1", "localAddress": "127.0.0.1"}),
            json!({"id": "old", "name": "Old", "host": "127.0.0.1", "localAddress": "127.0.0.1"}),
            json!({"id": "new", "name": "New", "host": "127.0.0.1", "localAddress": "127.0.0.1"}),
        ]
    }

    fn http_get(
        target: &str,
        range: Option<&str>,
        method: &str,
    ) -> Result<(u16, String, HashMap<String, String>), String> {
        let url = Url::parse(target).map_err(|error| error.to_string())?;
        let host = url.host_str().unwrap().to_string();
        let port = url.port().unwrap_or(80);
        let mut stream =
            TcpStream::connect((host.as_str(), port)).map_err(|error| error.to_string())?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
        let mut path = url.path().to_string();
        if let Some(query) = url.query() {
            path.push('?');
            path.push_str(query);
        }
        let mut request =
            format!("{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n");
        if let Some(range) = range {
            request.push_str(&format!("Range: {range}\r\n"));
        }
        request.push_str("\r\n");
        stream
            .write_all(request.as_bytes())
            .map_err(|error| error.to_string())?;
        let mut raw = Vec::new();
        stream
            .read_to_end(&mut raw)
            .map_err(|error| error.to_string())?;
        let text = String::from_utf8_lossy(&raw);
        let (head, body) = text
            .split_once("\r\n\r\n")
            .ok_or_else(|| "bad response".to_string())?;
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|value| value.parse::<u16>().ok())
            .ok_or_else(|| "bad status".to_string())?;
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
            }
        }
        Ok((status, body.to_string(), headers))
    }

    fn wait_flag(flag: &Arc<(Mutex<bool>, Condvar)>) {
        let (lock, cond) = &**flag;
        let mut ready = lock.lock().unwrap();
        while !*ready {
            ready = cond.wait(ready).unwrap();
        }
    }

    fn set_flag(flag: &Arc<(Mutex<bool>, Condvar)>) {
        let (lock, cond) = &**flag;
        let mut ready = lock.lock().unwrap();
        *ready = true;
        cond.notify_all();
    }

    #[test]
    fn casting_serves_capability_seek_and_revokes_on_stop() {
        let actions: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let url: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let actions_send = actions.clone();
        let url_send = url.clone();
        let transport = Arc::new(MockTransport {
            discover: Box::new(|| Ok(mock_devices())),
            send: Box::new(move |_device, action, args, _cancel| {
                actions_send.lock().unwrap().push(action.to_string());
                if action == "SetAVTransportURI" {
                    *url_send.lock().unwrap() = args.get("CurrentURI").cloned();
                }
                Ok(())
            }),
        });
        let releases = Arc::new(AtomicU64::new(0));
        let releases_start = releases.clone();
        let service = CastingService::new(transport);
        let discovered = service.discover().unwrap();
        assert_eq!(discovered[0], json!({"id": "tv", "name": "Fixture TV"}));
        assert!(service
            .start(
                "unknown",
                CastMedia::from_buffer(b"protocol fixture".to_vec())
            )
            .is_err());
        service
            .start(
                "tv",
                CastMedia::from_buffer(b"0123456789".to_vec()).with_release(move || {
                    releases_start.fetch_add(1, Ordering::SeqCst);
                }),
            )
            .unwrap();
        let target = url.lock().unwrap().clone().unwrap();
        let (status, body, headers) = http_get(&target, Some("bytes=2-4"), "GET").unwrap();
        assert_eq!(status, 206);
        assert_eq!(body, "234");
        assert_eq!(
            headers.get("content-range").map(String::as_str),
            Some("bytes 2-4/10")
        );
        assert_eq!(
            headers.get("transfermode.dlna.org").map(String::as_str),
            Some("Streaming")
        );
        assert_eq!(
            headers.get("accept-ranges").map(String::as_str),
            Some("bytes")
        );
        let wrong = Url::parse(&target)
            .unwrap()
            .join("/wrong")
            .unwrap()
            .to_string();
        assert_eq!(http_get(&wrong, None, "GET").unwrap().0, 404);
        let (head_status, head_body, head_headers) = http_get(&target, None, "HEAD").unwrap();
        assert_eq!(head_status, 200);
        assert_eq!(head_body, "");
        assert_eq!(
            head_headers.get("content-length").map(String::as_str),
            Some("10")
        );
        let parse = Url::parse(&target).unwrap();
        let port = parse.port().unwrap();
        let mut post_stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let path = parse.path();
        post_stream
            .write_all(
                format!(
                    "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .unwrap();
        let mut post_raw = Vec::new();
        post_stream.read_to_end(&mut post_raw).unwrap();
        assert!(String::from_utf8_lossy(&post_raw).starts_with("HTTP/1.1 405"));
        assert_eq!(http_get(&target, Some("bytes=99-"), "GET").unwrap().0, 416);

        service.control("Pause").unwrap();
        service.control("Play").unwrap();
        service.control("Stop").unwrap();
        assert_eq!(releases.load(Ordering::SeqCst), 1);
        assert_eq!(
            actions.lock().unwrap().as_slice(),
            ["SetAVTransportURI", "Play", "Pause", "Play", "Stop"]
        );
        assert!(http_get(&target, None, "GET").is_err());
        assert_eq!(service.status(), json!({"active": false, "name": ""}));
    }

    #[test]
    fn closing_during_television_handshake_revokes_url_without_late_play() {
        let actions: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let url: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let entered: Arc<(Mutex<bool>, Condvar)> = Arc::new((Mutex::new(false), Condvar::new()));
        let gate: Arc<(Mutex<bool>, Condvar)> = Arc::new((Mutex::new(false), Condvar::new()));
        let actions_send = actions.clone();
        let url_send = url.clone();
        let entered_send = entered.clone();
        let gate_send = gate.clone();
        let transport = Arc::new(MockTransport {
            discover: Box::new(|| Ok(mock_devices())),
            send: Box::new(move |_device, action, args, _cancel| {
                actions_send.lock().unwrap().push(action.to_string());
                if action == "SetAVTransportURI" {
                    *url_send.lock().unwrap() = args.get("CurrentURI").cloned();
                    set_flag(&entered_send);
                    wait_flag(&gate_send);
                }
                Ok(())
            }),
        });
        let releases = Arc::new(AtomicU64::new(0));
        let releases_start = releases.clone();
        let service = Arc::new(CastingService::new(transport));
        service.discover().unwrap();
        let start_service = service.clone();
        let pending = thread::spawn(move || {
            start_service.start(
                "tv",
                CastMedia::from_buffer(b"protocol fixture".to_vec()).with_release(move || {
                    releases_start.fetch_add(1, Ordering::SeqCst);
                }),
            )
        });
        wait_flag(&entered);
        service.close();
        set_flag(&gate);
        let error = pending.join().unwrap().unwrap_err();
        assert!(error.contains("取消"), "error={error}");
        assert_eq!(releases.load(Ordering::SeqCst), 1);
        assert_eq!(actions.lock().unwrap().as_slice(), ["SetAVTransportURI"]);
        let target = url.lock().unwrap().clone().unwrap();
        assert!(http_get(&target, None, "GET").is_err());
    }

    #[test]
    fn invalid_replacement_preserves_active_session_and_pin() {
        let releases = Arc::new(AtomicU64::new(0));
        let releases_start = releases.clone();
        let transport = Arc::new(MockTransport {
            discover: Box::new(|| Ok(mock_devices())),
            send: Box::new(|_d, _a, _args, _c| Ok(())),
        });
        let service = CastingService::new(transport);
        service.discover().unwrap();
        service
            .start(
                "tv",
                CastMedia::from_buffer(b"protocol fixture".to_vec()).with_release(move || {
                    releases_start.fetch_add(1, Ordering::SeqCst);
                }),
            )
            .unwrap();
        assert!(service
            .start(
                "missing",
                CastMedia::from_buffer(b"protocol fixture".to_vec())
            )
            .is_err());
        assert_eq!(releases.load(Ordering::SeqCst), 0);
        service.control("Pause").unwrap();
        service.close();
        assert_eq!(releases.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn failed_replacement_keeps_active_session_when_old_tv_will_not_stop() {
        let url: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let url_send = url.clone();
        let releases = Arc::new(AtomicU64::new(0));
        let releases_start = releases.clone();
        let transport = Arc::new(MockTransport {
            discover: Box::new(|| Ok(mock_devices())),
            send: Box::new(move |device, action, args, _cancel| {
                if device.id == "old" && action == "Stop" {
                    return Err("stop failed".into());
                }
                if action == "SetAVTransportURI" {
                    *url_send.lock().unwrap() = args.get("CurrentURI").cloned();
                }
                Ok(())
            }),
        });
        let service = CastingService::new(transport);
        service.discover().unwrap();
        service
            .start(
                "old",
                CastMedia::from_buffer(b"old".to_vec()).with_release(move || {
                    releases_start.fetch_add(1, Ordering::SeqCst);
                }),
            )
            .unwrap();
        let error = service
            .start("new", CastMedia::from_buffer(b"new".to_vec()))
            .unwrap_err();
        assert_eq!(error, "stop failed");
        assert_eq!(service.status(), json!({"active": true, "name": "Old"}));
        let target = url.lock().unwrap().clone().unwrap();
        assert_eq!(http_get(&target, None, "GET").unwrap().0, 200);
        assert_eq!(releases.load(Ordering::SeqCst), 0);
        service.close();
        assert_eq!(releases.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn stop_preempts_in_flight_control_request_and_revokes_capability() {
        let actions: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let url: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let entered: Arc<(Mutex<bool>, Condvar)> = Arc::new((Mutex::new(false), Condvar::new()));
        let actions_send = actions.clone();
        let url_send = url.clone();
        let entered_send = entered.clone();
        let transport = Arc::new(MockTransport {
            discover: Box::new(|| Ok(mock_devices())),
            send: Box::new(move |_device, action, args, signal| {
                actions_send.lock().unwrap().push(action.to_string());
                if action == "SetAVTransportURI" {
                    *url_send.lock().unwrap() = args.get("CurrentURI").cloned();
                }
                if action == "Pause" {
                    set_flag(&entered_send);
                    if let Some(signal) = signal {
                        signal.wait_aborted();
                    }
                    return Err("pause aborted".into());
                }
                Ok(())
            }),
        });
        let releases = Arc::new(AtomicU64::new(0));
        let releases_start = releases.clone();
        let service = Arc::new(CastingService::new(transport));
        service.discover().unwrap();
        service
            .start(
                "tv",
                CastMedia::from_buffer(b"x".to_vec()).with_release(move || {
                    releases_start.fetch_add(1, Ordering::SeqCst);
                }),
            )
            .unwrap();
        let pause_service = service.clone();
        let pause = thread::spawn(move || pause_service.control("Pause"));
        wait_flag(&entered);
        service.control("Stop").unwrap();
        let error = pause.join().unwrap().unwrap_err();
        assert_eq!(error, "pause aborted");
        assert_eq!(
            actions.lock().unwrap().last().map(String::as_str),
            Some("Stop")
        );
        assert_eq!(service.status(), json!({"active": false, "name": ""}));
        assert_eq!(releases.load(Ordering::SeqCst), 1);
        let target = url.lock().unwrap().clone().unwrap();
        assert!(http_get(&target, None, "GET").is_err());
    }

    #[test]
    fn casting_streams_local_file_and_rejects_empty_or_missing_media() {
        let url: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let url_send = url.clone();
        let transport = Arc::new(MockTransport {
            discover: Box::new(|| Ok(mock_devices())),
            send: Box::new(move |_device, action, args, _cancel| {
                if action == "SetAVTransportURI" {
                    *url_send.lock().unwrap() = args.get("CurrentURI").cloned();
                }
                Ok(())
            }),
        });
        let service = CastingService::new(transport);
        service.discover().unwrap();
        let path = std::env::temp_dir().join(format!("hg-cast-test-{}.mp4", std::process::id()));
        std::fs::write(&path, b"hello-cast-file").unwrap();
        assert!(service
            .start("tv", CastMedia::from_buffer(Vec::new()))
            .is_err());
        assert!(service
            .start("tv", CastMedia::from_buffer(Vec::new()).with_title("t"))
            .is_err());
        let missing =
            std::env::temp_dir().join(format!("hg-cast-missing-{}.mp4", std::process::id()));
        assert!(service.start("tv", CastMedia::from_file(missing)).is_err());
        service
            .start("tv", CastMedia::from_file(&path).with_title("File Title"))
            .unwrap();
        let target = url.lock().unwrap().clone().unwrap();
        let (status, body, _) = http_get(&target, Some("bytes=-5"), "GET").unwrap();
        assert_eq!(status, 206);
        assert_eq!(body, "-file");
        service.close();
        let _ = std::fs::remove_file(path);
    }
}
