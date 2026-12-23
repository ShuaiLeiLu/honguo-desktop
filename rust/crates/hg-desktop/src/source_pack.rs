//! Dynamic signed source-pack service compatible with
//! `src/native/source-pack.js` and the desktop IPC handlers in `main.js`.

pub use hg_core::source_pack::*;

use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};

const PACK_TIMEOUT_MS: u64 = 8_000;

pub trait SourcePackTransport: Send + Sync {
    fn fetch(&self, url: &str) -> Result<Value, SourcePackRequestError>;
}

/// Real HTTP transport with the same timeout, limits, no-redirect behavior and
/// headers as the original axios request.
pub struct NetSourcePackTransport {
    pub proxy: hg_net::http::ProxyMode,
}

impl SourcePackTransport for NetSourcePackTransport {
    fn fetch(&self, url: &str) -> Result<Value, SourcePackRequestError> {
        let mut request = hg_net::http::HttpRequest::get(url);
        request.timeout_ms = PACK_TIMEOUT_MS;
        request.max_redirects = 0;
        request.max_bytes = MAX_PACK_BYTES;
        request
            .headers
            .insert("Accept".to_string(), "application/json".to_string());
        request
            .headers
            .insert("Accept-Encoding".to_string(), "identity".to_string());
        request.headers.insert(
            "User-Agent".to_string(),
            "hongguo-drama-source-pack/2".to_string(),
        );
        match hg_net::http::request(&self.proxy, &request) {
            Ok(response) => {
                if !(200..300).contains(&response.status) {
                    return Err(SourcePackRequestError::new(format!(
                        "Request failed with status code {}",
                        response.status
                    ))
                    .with_response(response.status));
                }
                serde_json::from_slice::<Value>(&response.body)
                    .map_err(|_| SourcePackRequestError::new("取源更新包内容不是有效 JSON"))
            }
            Err(error) => {
                let mut mapped = SourcePackRequestError::new(error.clone());
                if error.contains("超时") {
                    mapped = mapped.with_code("ETIMEDOUT");
                } else if error.contains("连接失败") {
                    mapped = mapped.with_code("ECONNREFUSED");
                }
                Err(mapped)
            }
        }
    }
}

pub fn source_pack_unavailable() -> Value {
    json!({"success": false, "error": "动态取源服务尚未初始化，请稍后重试"})
}

pub struct DesktopSourcePackService {
    inner: Mutex<SourcePackService>,
    proxy_startup_fallback: Box<dyn Fn() -> bool + Send + Sync>,
    emit_status: Option<Box<dyn Fn(&Value) + Send + Sync>>,
}

impl DesktopSourcePackService {
    pub fn new(
        file_path: &Path,
        keyring: Keyring,
        transport: Arc<dyn SourcePackTransport>,
        now: Box<dyn Fn() -> i64>,
        bundled_envelope: Option<&Value>,
        proxy_startup_fallback: Box<dyn Fn() -> bool + Send + Sync>,
    ) -> Self {
        let request_transport = transport;
        let core_service = SourcePackService::new(
            file_path,
            keyring,
            Box::new(move |url| request_transport.fetch(url)),
            now,
            bundled_envelope,
        );
        Self {
            inner: Mutex::new(core_service),
            proxy_startup_fallback,
            emit_status: None,
        }
    }

    pub fn with_status_sink(mut self, sink: Box<dyn Fn(&Value) + Send + Sync>) -> Self {
        self.emit_status = Some(sink);
        self
    }

    fn emit(&self, status: &Value) {
        if let Some(sink) = &self.emit_status {
            sink(status);
        }
    }

    pub fn status(&self) -> Value {
        self.inner.lock().unwrap().status()
    }

    pub fn set_enabled(&self, enabled: bool) -> Value {
        let result = self.inner.lock().unwrap().set_enabled(enabled);
        match result {
            Ok(status) => {
                self.emit(&status);
                status
            }
            Err(error) => {
                let message = regex::Regex::new(r"https?://\S+")
                    .unwrap()
                    .replace_all(&error, "[url]")
                    .to_string();
                json!({"success": false, "error": format!("取源策略保存失败: {message}")})
            }
        }
    }

    /// Mirrors the JS IPC semantics `enabled !== false`: only the exact
    /// boolean `false` disables source-pack updates.
    pub fn set_enabled_ipc(&self, enabled: &Value) -> Value {
        self.set_enabled(enabled.as_bool() != Some(false))
    }

    pub fn check(&self, force: bool) -> Value {
        if (self.proxy_startup_fallback)() {
            let mut status = self.status();
            if let Some(obj) = status.as_object_mut() {
                obj.insert("success".to_string(), json!(false));
                obj.insert("error".to_string(), json!("请先修复或明确关闭代理。"));
            }
            return status;
        }
        let result = self.inner.lock().unwrap().check(force);
        self.emit(&result);
        result
    }

    pub fn rollback(&self) -> Value {
        let result = self.inner.lock().unwrap().rollback();
        self.emit(&result);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;
    use std::collections::HashMap;
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    static PACK_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn test_keyring() -> (SigningKey, Keyring) {
        let signing = SigningKey::from_bytes(&[7u8; 32]);
        let verifying = signing.verifying_key().to_bytes();
        let mut keyring = HashMap::new();
        keyring.insert("test-key".to_string(), verifying);
        (signing, keyring)
    }

    fn envelope(signing: &SigningKey, revision: u64, order: u64) -> Value {
        let payload = json!({
            "format": 2,
            "id": "hongguo-playback",
            "keyId": "test-key",
            "revision": revision,
            "issuedAt": "2026-11-25T00:00:00.000Z",
            "policy": {"routes": [{"id": "video_tab", "order": order}]}
        });
        let raw = canonicalize(&payload).into_bytes();
        let signature = signing.sign(&raw);
        json!({
            "format": 2,
            "keyId": "test-key",
            "payload": base64::engine::general_purpose::STANDARD.encode(&raw),
            "signature": base64::engine::general_purpose::STANDARD.encode(signature.to_bytes()),
        })
    }

    fn temp_path(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "hg-desktop-source-pack-{}-{}-{}",
            name,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        (dir.clone(), dir.join("source-packs.json"))
    }

    struct ServerState {
        status: u16,
        body: String,
    }

    struct LocalServer {
        address: String,
        state: Arc<Mutex<ServerState>>,
        requests: Arc<Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl LocalServer {
        fn start(body: String) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let address = listener.local_addr().unwrap().to_string();
            let state = Arc::new(Mutex::new(ServerState { status: 200, body }));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let state_for_thread = state.clone();
            let requests_for_thread = requests.clone();
            let stop_for_thread = stop.clone();
            let handle = std::thread::spawn(move || {
                while !stop_for_thread.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let mut buffer = [0u8; 4096];
                            let mut raw = Vec::new();
                            loop {
                                match stream.read(&mut buffer) {
                                    Ok(0) => break,
                                    Ok(read) => {
                                        raw.extend_from_slice(&buffer[..read]);
                                        if raw.windows(4).any(|window| window == b"\r\n\r\n") {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            requests_for_thread
                                .lock()
                                .unwrap()
                                .push(String::from_utf8_lossy(&raw).to_lowercase());
                            let snapshot = state_for_thread.lock().unwrap();
                            let status_text = if snapshot.status == 200 {
                                "200 OK"
                            } else if snapshot.status == 404 {
                                "404 Not Found"
                            } else {
                                "500 Internal Server Error"
                            };
                            let response = format!(
                                "HTTP/1.1 {status_text}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                snapshot.body.len(),
                                snapshot.body
                            );
                            let _ = stream.write_all(response.as_bytes());
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                address,
                state,
                requests,
                stop,
                handle: Some(handle),
            }
        }

        fn set_body(&self, status: u16, body: String) {
            *self.state.lock().unwrap() = ServerState { status, body };
        }

        fn request_count(&self) -> usize {
            self.requests.lock().unwrap().len()
        }
    }

    impl Drop for LocalServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    struct LocalMirrorTransport {
        inner: NetSourcePackTransport,
        base: String,
    }

    impl SourcePackTransport for LocalMirrorTransport {
        fn fetch(&self, url: &str) -> Result<Value, SourcePackRequestError> {
            let index = MIRRORS
                .iter()
                .position(|mirror| *mirror == url)
                .unwrap_or(0);
            self.inner
                .fetch(&format!("{}/pack?mirror={index}", self.base))
        }
    }

    struct TimeoutTransport;

    impl SourcePackTransport for TimeoutTransport {
        fn fetch(&self, _url: &str) -> Result<Value, SourcePackRequestError> {
            Err(SourcePackRequestError::new("请求超时").with_code("ETIMEDOUT"))
        }
    }

    fn sink_collector() -> (Arc<Mutex<Vec<Value>>>, Box<dyn Fn(&Value) + Send + Sync>) {
        let emitted = Arc::new(Mutex::new(Vec::new()));
        let emitted_clone = emitted.clone();
        let sink = Box::new(move |status: &Value| {
            emitted_clone.lock().unwrap().push(status.clone());
        });
        (emitted, sink)
    }

    #[test]
    fn network_updates_rollback_toggle_and_fallback_guards() {
        let _guard = PACK_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let (signing, keyring) = test_keyring();
        let pack1 = envelope(&signing, 1, 1);
        let pack2 = envelope(&signing, 2, 2);
        let pack3 = envelope(&signing, 3, 3);
        let server = LocalServer::start(pack2.to_string());
        let (dir, file) = temp_path("flow");
        let clock = Arc::new(Mutex::new(1_800_000_000_000i64));
        let clock_for_now = clock.clone();
        let fallback = Arc::new(AtomicBool::new(false));
        let fallback_for_service = fallback.clone();
        let transport = Arc::new(LocalMirrorTransport {
            inner: NetSourcePackTransport {
                proxy: hg_net::http::ProxyMode::Direct,
            },
            base: format!("http://{}", server.address),
        });
        let (emitted, sink) = sink_collector();
        let service = DesktopSourcePackService::new(
            &file,
            keyring.clone(),
            transport.clone(),
            Box::new(move || *clock_for_now.lock().unwrap()),
            Some(&pack1),
            Box::new(move || fallback_for_service.load(Ordering::SeqCst)),
        )
        .with_status_sink(sink);

        let initial = service.status();
        assert_eq!(initial["success"], true);
        assert_eq!(initial["revision"], 1);
        assert_eq!(initial["source"], "embedded");
        assert_eq!(initial["canRollback"], false);
        assert_eq!(initial["enabled"], true);

        // Force check fetches pack rev 2 from the first mirror.
        let updated = service.check(true);
        assert_eq!(updated["success"], true);
        assert_eq!(updated["updated"], true);
        assert_eq!(updated["revision"], 2);
        assert_eq!(updated["source"], "remote");
        assert_eq!(updated["canRollback"], true);
        assert_eq!(server.request_count(), 1);
        {
            let requests = server.requests.lock().unwrap();
            let first = &requests[0];
            assert!(first.starts_with("get /pack?mirror=0 http/1.1"));
            assert!(first.contains("accept: application/json"));
            assert!(first.contains("accept-encoding: identity"));
            assert!(first.contains("user-agent: hongguo-drama-source-pack/2"));
        }
        assert_eq!(emitted.lock().unwrap().last().unwrap()["revision"], 2);
        let saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["activeSource"], "remote");
        assert_eq!(saved["lastCheckAt"], *clock.lock().unwrap());

        // Auto check within the six-hour interval performs no request.
        server.set_body(200, pack3.to_string());
        *clock.lock().unwrap() += 1_000;
        let within = service.check(false);
        assert_eq!(within["revision"], 2);
        assert_eq!(within.get("updated"), None);
        assert_eq!(server.request_count(), 1);

        // After six hours auto check updates to revision 3.
        *clock.lock().unwrap() += CHECK_INTERVAL_MS - 1_000;
        let auto = service.check(false);
        assert_eq!(auto["updated"], true);
        assert_eq!(auto["revision"], 3);
        assert_eq!(server.request_count(), 2);

        // Rollback restores revision 2 and suppresses automatic rev 3.
        let rolled = service.rollback();
        assert_eq!(rolled["rolledBack"], true);
        assert_eq!(rolled["revision"], 2);
        assert_eq!(rolled["source"], "remote");
        assert_eq!(rolled["canRollback"], false);
        assert_eq!(rolled["suppressedRevision"], 3);
        assert_eq!(emitted.lock().unwrap().last().unwrap()["rolledBack"], true);

        *clock.lock().unwrap() += CHECK_INTERVAL_MS;
        let suppressed = service.check(false);
        assert_eq!(suppressed["suppressed"], true);
        assert_eq!(suppressed["revision"], 2);
        assert_eq!(server.request_count(), 3);
        let forced = service.check(true);
        assert_eq!(forced["updated"], true);
        assert_eq!(forced["revision"], 3);
        assert_eq!(server.request_count(), 4);

        // Toggle disabled: status persists and no network request happens.
        let disabled = service.set_enabled(false);
        assert_eq!(disabled["success"], true);
        assert_eq!(disabled["enabled"], false);
        assert_eq!(disabled["error"], "");
        let skipped = service.check(true);
        assert_eq!(skipped["success"], true);
        assert_eq!(skipped["enabled"], false);
        assert_eq!(skipped["error"], "自动获取播放源已关闭");
        assert_eq!(server.request_count(), 4);
        // IPC semantics only exact boolean false disables.
        let enabled_ipc = service.set_enabled_ipc(&json!(null));
        assert_eq!(enabled_ipc["enabled"], true);
        let disabled_ipc = service.set_enabled_ipc(&json!(false));
        assert_eq!(disabled_ipc["enabled"], false);
        let reenabled = service.set_enabled(true);
        assert_eq!(reenabled["enabled"], true);
        assert_eq!(reenabled["error"], "");
        assert_eq!(emitted.lock().unwrap().last().unwrap()["enabled"], true);
        assert_eq!(emitted.lock().unwrap().len(), 11);

        // Proxy startup fallback blocks manual/auto checks but preserves status.
        fallback.store(true, Ordering::SeqCst);
        let emitted_before = emitted.lock().unwrap().len();
        let guarded = service.check(true);
        assert_eq!(guarded["success"], false);
        assert_eq!(guarded["error"], "请先修复或明确关闭代理。");
        assert_eq!(guarded["revision"], 3);
        assert_eq!(server.request_count(), 4);
        assert_eq!(emitted.lock().unwrap().len(), emitted_before);
        fallback.store(false, Ordering::SeqCst);

        // All mirrors 404 yields the missing-policy message.
        server.set_body(404, "not found".to_string());
        let before_404 = server.request_count();
        let missing = service.check(true);
        assert_eq!(missing["success"], true);
        assert_eq!(missing["error"], "在线取源策略尚未发布，继续使用当前策略");
        assert_eq!(missing["revision"], 3);
        assert_eq!(server.request_count(), before_404 + 3);

        drop(service);
        hg_core::source_policy::set_policy(None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn timeout_classification_and_bad_payloads_use_safe_messages() {
        let _guard = PACK_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let (_signing, keyring) = test_keyring();
        let (dir, file) = temp_path("timeout");
        let service = DesktopSourcePackService::new(
            &file,
            keyring.clone(),
            Arc::new(TimeoutTransport),
            Box::new(|| 1_800_000_000_000i64),
            None,
            Box::new(|| false),
        );
        let result = service.check(true);
        assert_eq!(result["success"], true);
        assert_eq!(result["error"], "取源更新检查超时，继续使用当前策略");
        assert_eq!(result["revision"], 0);
        drop(service);
        hg_core::source_policy::set_policy(None);
        let _ = fs::remove_dir_all(&dir);

        // Invalid JSON and tampered pack from local server are rejected.
        let server = LocalServer::start("{not json".to_string());
        let (dir, file) = temp_path("bad");
        let transport = Arc::new(LocalMirrorTransport {
            inner: NetSourcePackTransport {
                proxy: hg_net::http::ProxyMode::Direct,
            },
            base: format!("http://{}", server.address),
        });
        let service = DesktopSourcePackService::new(
            &file,
            keyring.clone(),
            transport.clone(),
            Box::new(|| 1_800_000_000_000i64),
            None,
            Box::new(|| false),
        );
        let result = service.check(true);
        assert_eq!(result["error"], "所有取源更新镜像均不可用");
        assert_eq!(result["revision"], 0);
        assert_eq!(server.request_count(), 3);

        let mut tampered = envelope(&SigningKey::from_bytes(&[7u8; 32]), 1, 1);
        tampered["signature"] = json!("AAAA");
        server.set_body(200, tampered.to_string());
        let before = server.request_count();
        let result = service.check(true);
        assert_eq!(result["error"], "所有取源更新镜像均不可用");
        assert_eq!(result["revision"], 0);
        assert_eq!(server.request_count(), before + 3);
        drop(service);
        hg_core::source_policy::set_policy(None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unavailable_shape_matches_ipc_fallback() {
        assert_eq!(
            source_pack_unavailable(),
            json!({"success": false, "error": "动态取源服务尚未初始化，请稍后重试"})
        );
    }
}
