//! IPC boundary and renderer navigation security compatible with
//! `src/native/ipc-boundary.js` and `src/native/renderer-security.js`.

use crate::error_text::{safe_error_text_default, sanitize_ipc_value};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use url::Url;

/// Production Content-Security-Policy matching `index.html`.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; img-src 'self' data: https: http:; media-src 'self' blob: hongguo-stream: hongguo-local:; style-src 'self' 'unsafe-inline'; script-src 'self' blob: 'wasm-unsafe-eval'; worker-src 'self' blob:; connect-src 'self' hongguo-stream: hongguo-local:";

/// Pure checks mirroring `scripts/check-renderer-security.cjs` CSP assertions.
pub fn csp_allows_production_script_execution(policy: &str) -> bool {
    let script_src = policy
        .split(';')
        .map(str::trim)
        .find(|directive| directive.starts_with("script-src "))
        .map(|directive| directive["script-src ".len()..].trim())
        .unwrap_or("");
    if script_src.contains("'unsafe-inline'") || script_src.contains("'unsafe-eval'") {
        return false;
    }
    script_src.contains("'wasm-unsafe-eval'")
        && policy.contains("worker-src 'self' blob:")
        && policy.contains("style-src 'self' 'unsafe-inline'")
}

#[derive(Debug, Clone)]
pub struct RendererSecurity {
    entry_url: Option<String>,
    dev_origin: String,
}

fn normalize_file_path(path: std::path::PathBuf) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy().to_string();
        let bytes = text.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_lowercase() && bytes[1] == b':' {
            let mut updated = text;
            updated.replace_range(0..1, &(bytes[0] as char).to_ascii_uppercase().to_string());
            return std::path::PathBuf::from(updated);
        }
    }
    path
}

fn file_identity(url: &Url) -> Option<String> {
    if url.scheme() != "file" || url.query().map(|query| !query.is_empty()).unwrap_or(false) {
        return None;
    }
    let path = normalize_file_path(url.to_file_path().ok()?);
    Url::from_file_path(path).ok().map(|u| u.to_string())
}

impl RendererSecurity {
    pub fn new(entry_file: &Path, dev_url: Option<&str>) -> Self {
        let entry_path = normalize_file_path(entry_file.to_path_buf());
        let entry_url = Url::from_file_path(entry_path)
            .ok()
            .and_then(|url| file_identity(&url));
        let dev_origin = dev_url
            .and_then(|value| Url::parse(value).ok())
            .map(|url| url.origin().ascii_serialization())
            .unwrap_or_default();
        Self {
            entry_url,
            dev_origin,
        }
    }

    pub fn is_trusted_url(&self, value: &str) -> bool {
        let Ok(mut url) = Url::parse(value) else {
            return false;
        };
        if !url.username().is_empty()
            || url
                .password()
                .map(|password| !password.is_empty())
                .unwrap_or(false)
        {
            return false;
        }
        url.set_fragment(None);
        let file_match = file_identity(&url).is_some() && file_identity(&url) == self.entry_url;
        let dev_match = !self.dev_origin.is_empty()
            && matches!(url.scheme(), "http" | "https")
            && url.origin().ascii_serialization() == self.dev_origin;
        file_match || dev_match
    }

    pub fn should_block_navigation(&self, url: &str) -> bool {
        !self.is_trusted_url(url)
    }

    pub fn is_trusted_sender(
        &self,
        window_alive: bool,
        sender_is_main_window_web_contents: bool,
        sender_frame_is_main: bool,
        sender_frame_url: &str,
    ) -> bool {
        window_alive
            && sender_is_main_window_web_contents
            && sender_frame_is_main
            && self.is_trusted_url(sender_frame_url)
    }
}

pub struct IpcBoundary {
    blocked_channels: HashSet<String>,
    pending_operations: AtomicI64,
}

pub struct PendingUpdateGuard<'a> {
    boundary: &'a IpcBoundary,
    active: bool,
}

impl Drop for PendingUpdateGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            self.boundary
                .pending_operations
                .fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl IpcBoundary {
    pub fn new(blocked_channels: impl IntoIterator<Item = String>) -> Self {
        Self {
            blocked_channels: blocked_channels.into_iter().collect(),
            pending_operations: AtomicI64::new(0),
        }
    }

    pub fn pending_operations(&self) -> i64 {
        self.pending_operations.load(Ordering::SeqCst)
    }

    /// Mirrors the pre-handler checks in `createIpcBoundary`.
    /// Returns `Ok(guard)` when the handler should run, or `Err(rejection_json)`.
    pub fn begin_channel(
        &self,
        channel: &str,
        trusted_sender: bool,
        quitting_cleanup: bool,
        installer_status: Option<&str>,
    ) -> Result<PendingUpdateGuard<'_>, Value> {
        if !trusted_sender {
            return Err(json!({"__error": "窗口请求无效"}));
        }
        if quitting_cleanup {
            return Err(json!({"success": false, "error": "正在退出，请等待清理完成。"}));
        }
        let blocks = self.blocked_channels.contains(channel);
        if installer_status == Some("installing") && blocks {
            return Err(json!({"success": false, "error": "正在安装更新，请等待应用重新启动。"}));
        }
        if blocks {
            self.pending_operations.fetch_add(1, Ordering::SeqCst);
        }
        Ok(PendingUpdateGuard {
            boundary: self,
            active: blocks,
        })
    }

    pub fn finish_result(result: Result<Value, String>) -> Result<Value, String> {
        match result {
            Ok(value) => Ok(sanitize_ipc_value(value)),
            Err(message) => Err(safe_error_text_default(&message)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderer_security_allows_entry_file_and_dev_origin_only() {
        let entry = std::env::temp_dir().join("dist-react/index.html");
        let security = RendererSecurity::new(&entry, Some("http://localhost:5173"));
        let entry_url = Url::from_file_path(&entry).unwrap().to_string();
        assert!(security.is_trusted_url(&entry_url));
        assert!(security.is_trusted_url(&format!("{entry_url}#/browse")));
        assert!(security.is_trusted_url("http://localhost:5173/app"));
        assert!(!security.is_trusted_url("http://localhost:5173.evil.example/"));
        assert!(!security.is_trusted_url("https://example.com/"));
        assert!(!security.is_trusted_url("file:///etc/passwd"));
        assert!(!security.is_trusted_url(&format!("file://user:pass@localhost{}", entry.display())));
        assert!(security.should_block_navigation("https://example.com/"));
        assert!(security.is_trusted_sender(true, true, true, &entry_url));
        assert!(!security.is_trusted_sender(false, true, true, &entry_url));
        assert!(!security.is_trusted_sender(true, false, true, &entry_url));
        assert!(!security.is_trusted_sender(true, true, true, "https://evil.example/"));
    }

    #[test]
    fn equivalent_file_url_encodings_and_queries_follow_original_rules() {
        let entry = std::env::temp_dir()
            .join("fixture~1")
            .join("dist-react")
            .join("index.html");
        let security = RendererSecurity::new(&entry, None);
        let encoded = Url::from_file_path(&entry).unwrap().to_string();
        assert!(security.is_trusted_url(&encoded));
        assert!(security.is_trusted_url(&encoded.replace('~', "%7E")));
        assert!(security.is_trusted_url(&encoded.replace('~', "%7e")));
        assert!(!security.is_trusted_url(&format!("{encoded}?other=1")));
        assert!(!security.is_trusted_url(&encoded.replace('~', "%257E")));
        assert!(!security.is_trusted_url(&encoded.replace("index.html", "other.html")));
        assert!(!security.is_trusted_url(&encoded.replace("index.html", "..%2findex.html")));
    }

    #[test]
    fn production_csp_matches_original_policy() {
        assert!(csp_allows_production_script_execution(
            CONTENT_SECURITY_POLICY
        ));
        assert!(!csp_allows_production_script_execution(
            "script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'; worker-src 'self' blob:; style-src 'self' 'unsafe-inline'"
        ));
    }

    #[test]
    fn ipc_boundary_blocks_untrusted_quitting_and_installer_channels() {
        let boundary = IpcBoundary::new(["save-settings".to_string()]);
        let untrusted = boundary
            .begin_channel("get-settings", false, false, None)
            .err()
            .unwrap();
        assert_eq!(untrusted["__error"], "窗口请求无效");
        let quitting = boundary
            .begin_channel("get-settings", true, true, None)
            .err()
            .unwrap();
        assert_eq!(quitting["success"], false);
        assert_eq!(quitting["error"], "正在退出，请等待清理完成。");

        let guard = boundary
            .begin_channel("save-settings", true, false, Some("downloading"))
            .ok()
            .unwrap();
        assert_eq!(boundary.pending_operations(), 1);
        drop(guard);
        assert_eq!(boundary.pending_operations(), 0);

        let blocked = boundary
            .begin_channel("save-settings", true, false, Some("installing"))
            .err()
            .unwrap();
        assert_eq!(blocked["error"], "正在安装更新，请等待应用重新启动。");

        let allowed = boundary
            .begin_channel("get-settings", true, false, Some("installing"))
            .ok()
            .unwrap();
        assert_eq!(boundary.pending_operations(), 0);
        drop(allowed);
    }

    #[test]
    fn ipc_results_are_sanitized_and_errors_redacted() {
        let ok = IpcBoundary::finish_result(Ok(json!({"error": "https://user:pw@host.example/a"})))
            .unwrap();
        assert_eq!(ok["error"], "https://host.example/...");
        let err =
            IpcBoundary::finish_result(Err("Bearer token123 failed".to_string())).unwrap_err();
        assert_eq!(err, "Bearer [已隐藏] failed");
    }
}
