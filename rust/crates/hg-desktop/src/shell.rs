//! System shell capabilities, renderer navigation/external URL wiring and
//! share-link helpers compatible with `main.js` and `src/native/renderer-security.js`.

use crate::system::{CommandOutput, CommandRunner, SystemCommandRunner};
use hg_core::ipc_security::RendererSecurity;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// External URLs may only be opened for web schemes (http/https); local files,
/// UNC, mailto, custom app schemes and credential-bearing URLs are rejected.
/// Mirrors `open-external-url` in `main.js`.
pub fn validate_external_url(value: &str) -> Result<String, String> {
    let text = value.trim();
    if text.is_empty() {
        return Err("链接为空".into());
    }
    let parsed = url::Url::parse(text).map_err(|_| "链接格式无效".to_string())?;
    if !parsed.username().is_empty()
        || parsed
            .password()
            .map(|password| !password.is_empty())
            .unwrap_or(false)
    {
        return Err("链接包含不允许的凭据".into());
    }
    match parsed.scheme() {
        "http" | "https" => Ok(parsed.to_string()),
        _ => Err("不支持的链接类型".into()),
    }
}

/// Normalize a local path chosen by the user or registered by the app. Rejects
/// empty paths and parent traversal components; relative segments are resolved
/// without touching the filesystem so callers can perform existence checks.
pub fn normalize_local_path(value: &str) -> Result<PathBuf, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("路径为空".into());
    }
    if trimmed.contains('\0') {
        return Err("路径包含非法字符".into());
    }
    let path = PathBuf::from(trimmed);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("路径包含上级目录跳转".into());
    }
    Ok(path)
}

/// Choose reveal behavior: existing files are shown in their folder, while
/// directories are opened directly. Mirrors main.js openTaskLocation.
pub fn reveal_action(path: &Path, is_file: bool, is_dir: bool) -> Result<&'static str, String> {
    if path.as_os_str().is_empty() {
        return Err("路径为空".into());
    }
    if is_file {
        Ok("showItemInFolder")
    } else if is_dir {
        Ok("openPath")
    } else {
        Err("文件不存在".into())
    }
}

/// Allowed target for "open downloaded file": only regular files, never the
/// missing path's parent directory.
pub fn open_file_target(path: &Path, exists_regular_file: bool) -> Result<PathBuf, String> {
    if !exists_regular_file {
        return Err("文件不存在".into());
    }
    let resolved = normalize_local_path(&path.to_string_lossy())?;
    Ok(resolved)
}

pub trait ShellBackend: Send + Sync {
    fn choose_directory(&self, title: Option<&str>) -> Result<Option<String>, String>;
    fn show_item_in_folder(&self, path: &str) -> Result<(), String>;
    fn open_path(&self, path: &str) -> Result<(), String>;
    fn open_external(&self, url: &str) -> Result<(), String>;
    fn copy_text(&self, text: &str) -> Result<(), String>;
}

pub struct CommandShellBackend {
    pub platform: String,
    pub runner: Arc<dyn CommandRunner>,
}

impl CommandShellBackend {
    pub fn new(platform: impl Into<String>, runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            platform: platform.into(),
            runner,
        }
    }

    pub fn current_platform() -> Self {
        Self::new(std::env::consts::OS, Arc::new(SystemCommandRunner))
    }

    fn run(
        &self,
        program: &str,
        args: &[String],
        timeout_ms: Option<u64>,
    ) -> Result<CommandOutput, String> {
        self.runner.run(program, args, &[], timeout_ms)
    }

    fn run_input(
        &self,
        program: &str,
        args: &[String],
        input: &str,
    ) -> Result<CommandOutput, String> {
        self.runner
            .run_with_input(program, args, input, Some(5_000))
    }
}

impl ShellBackend for CommandShellBackend {
    fn choose_directory(&self, _title: Option<&str>) -> Result<Option<String>, String> {
        match self.platform.as_str() {
            "macos" | "darwin" => {
                let output = self.run(
                    "/usr/bin/osascript",
                    &[
                        "-e".to_string(),
                        "POSIX path of (choose folder)".to_string(),
                    ],
                    Some(120_000),
                )?;
                if output.status != 0 {
                    return Ok(None);
                }
                let raw = output.stdout.trim();
                if raw.is_empty() {
                    Ok(None)
                } else if raw == "/" {
                    Ok(Some("/".to_string()))
                } else {
                    Ok(Some(raw.trim_end_matches('/').to_string()))
                }
            }
            "windows" | "win32" => {
                let script = "Add-Type -AssemblyName System.Windows.Forms; $f = New-Object System.Windows.Forms.FolderBrowserDialog; if ($f.ShowDialog() -eq 'OK') { Write-Output $f.SelectedPath }";
                let output = self.run(
                    "powershell.exe",
                    &[
                        "-NoProfile".to_string(),
                        "-NonInteractive".to_string(),
                        "-Command".to_string(),
                        script.to_string(),
                    ],
                    Some(120_000),
                )?;
                if output.status != 0 {
                    return Ok(None);
                }
                let value = output.stdout.trim().to_string();
                Ok(if value.is_empty() { None } else { Some(value) })
            }
            _ => {
                let zenity = self.run(
                    "zenity",
                    &["--file-selection".to_string(), "--directory".to_string()],
                    Some(120_000),
                );
                match zenity {
                    Ok(output) if output.status == 0 => {
                        let value = output.stdout.trim().trim_end_matches('/').to_string();
                        Ok(if value.is_empty() {
                            if output.stdout.trim() == "/" {
                                Some("/".to_string())
                            } else {
                                None
                            }
                        } else {
                            Some(value)
                        })
                    }
                    Ok(_) => Ok(None),
                    Err(_) => match self.run(
                        "kdialog",
                        &["--getexistingdirectory".to_string()],
                        Some(120_000),
                    ) {
                        Ok(output) if output.status == 0 => {
                            let value = output.stdout.trim().to_string();
                            Ok(if value.is_empty() { None } else { Some(value) })
                        }
                        Ok(_) => Ok(None),
                        Err(error) => Err(format!(
                            "无法打开目录选择窗口，请检查是否已安装 zenity 或 kdialog: {error}"
                        )),
                    },
                }
            }
        }
    }

    fn show_item_in_folder(&self, path: &str) -> Result<(), String> {
        match self.platform.as_str() {
            "macos" | "darwin" => {
                let output = self.run(
                    "/usr/bin/open",
                    &["-R".to_string(), path.to_string()],
                    Some(15_000),
                )?;
                if output.status == 0 {
                    Ok(())
                } else {
                    Err("无法在文件管理器中显示文件".to_string())
                }
            }
            "windows" | "win32" => {
                let output =
                    self.run("explorer.exe", &[format!("/select,{path}")], Some(15_000))?;
                if output.status == 0 {
                    Ok(())
                } else {
                    Err("无法在文件管理器中显示文件".to_string())
                }
            }
            _ => {
                let directory = Path::new(path)
                    .parent()
                    .filter(|parent| !parent.as_os_str().is_empty())
                    .map(|parent| parent.to_string_lossy().to_string())
                    .ok_or_else(|| "无法在文件管理器中显示文件".to_string())?;
                let output = self.run("xdg-open", &[directory], Some(15_000))?;
                if output.status == 0 {
                    Ok(())
                } else {
                    Err("无法在文件管理器中显示文件".to_string())
                }
            }
        }
    }

    fn open_path(&self, path: &str) -> Result<(), String> {
        let (program, args) = match self.platform.as_str() {
            "macos" | "darwin" => ("/usr/bin/open", vec![path.to_string()]),
            "windows" | "win32" => ("explorer.exe", vec![path.to_string()]),
            _ => ("xdg-open", vec![path.to_string()]),
        };
        let output = self.run(program, &args, Some(15_000))?;
        if output.status == 0 {
            Ok(())
        } else {
            Err("无法打开文件或文件夹".to_string())
        }
    }

    fn open_external(&self, url: &str) -> Result<(), String> {
        let validated = validate_external_url(url)?;
        let (program, args) = match self.platform.as_str() {
            "macos" | "darwin" => ("/usr/bin/open", vec![validated]),
            "windows" | "win32" => (
                "rundll32",
                vec!["url.dll,FileProtocolHandler".to_string(), validated],
            ),
            _ => ("xdg-open", vec![validated]),
        };
        let output = self.run(program, &args, Some(15_000))?;
        if output.status == 0 {
            Ok(())
        } else {
            Err("无法打开浏览器".to_string())
        }
    }

    fn copy_text(&self, text: &str) -> Result<(), String> {
        let result = match self.platform.as_str() {
            "macos" | "darwin" => self.run_input("pbcopy", &[], text),
            "windows" | "win32" => self.run_input("clip.exe", &[], text),
            _ => {
                let wl = self.run_input("wl-copy", &[], text);
                if wl
                    .as_ref()
                    .map(|output| output.status == 0)
                    .unwrap_or(false)
                {
                    wl
                } else {
                    let xclip = self.run_input(
                        "xclip",
                        &["-selection".to_string(), "clipboard".to_string()],
                        text,
                    );
                    if xclip
                        .as_ref()
                        .map(|output| output.status == 0)
                        .unwrap_or(false)
                    {
                        xclip
                    } else {
                        self.run_input(
                            "xsel",
                            &["--clipboard".to_string(), "--input".to_string()],
                            text,
                        )
                    }
                }
            }
        };
        match result {
            Ok(output) if output.status == 0 => Ok(()),
            Ok(_) => Err("复制失败，请检查剪贴板权限".to_string()),
            Err(_) => Err("复制失败，请检查剪贴板权限".to_string()),
        }
    }
}

fn resolve_shell_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("缺少路径".into());
    }
    if trimmed.contains('\0') {
        return Err("路径包含非法字符".into());
    }
    let path = PathBuf::from(trimmed);
    let absolute = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Ok(normalized)
}

fn is_inside_media_root(root: Option<&Path>, target: &Path) -> bool {
    let Some(root) = root else {
        return false;
    };
    let Ok(root) = resolve_shell_path(&root.to_string_lossy()) else {
        return false;
    };
    target == root || target.starts_with(&root)
}

/// Validate the `open-export-folder` target from `main.js`: only real
/// directories inside the media root or a recently recorded export directory
/// may be opened, and symlinks or traversal outside those roots are rejected.
pub fn validate_export_folder(
    dir_path: &str,
    media_root: &Path,
    known_export_dirs: &[PathBuf],
) -> Result<PathBuf, String> {
    let trimmed = dir_path.trim();
    if trimmed.is_empty() {
        return Err("缺少文件夹路径".to_string());
    }
    if trimmed.contains('\0') {
        return Err("路径包含非法字符".to_string());
    }
    let raw = Path::new(trimmed);
    if !raw.is_absolute()
        || raw
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err("只能打开下载目录中的文件夹".to_string());
    }
    let resolved = resolve_shell_path(trimmed)?;
    let known = known_export_dirs.iter().any(|dir| {
        resolve_shell_path(&dir.to_string_lossy())
            .map(|candidate| candidate == resolved)
            .unwrap_or(false)
    });
    if !known && !is_inside_media_root(Some(media_root), &resolved) {
        return Err("只能打开下载目录中的文件夹".to_string());
    }
    if !resolved.exists() {
        return Err("文件夹不存在，可能已被移动或删除".to_string());
    }
    let metadata = std::fs::symlink_metadata(&resolved)
        .map_err(|_| "文件夹不存在，可能已被移动或删除".to_string())?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
        return Err("目标不是有效的文件夹".to_string());
    }
    Ok(resolved)
}

pub struct ShellService {
    backend: Arc<dyn ShellBackend>,
}

impl ShellService {
    pub fn new(backend: Arc<dyn ShellBackend>) -> Self {
        Self { backend }
    }

    pub fn backend(&self) -> Arc<dyn ShellBackend> {
        self.backend.clone()
    }

    pub fn choose_directory(&self, title: Option<&str>) -> Result<Option<String>, String> {
        self.backend.choose_directory(title)
    }

    pub fn show_in_folder(
        &self,
        file_path: &str,
        media_root: Option<&Path>,
        recorded: &dyn Fn(&str) -> bool,
    ) -> Value {
        let trimmed = file_path.trim();
        if trimmed.is_empty() {
            return json!({"success": false, "error": "缺少路径"});
        }
        let resolved = match resolve_shell_path(trimmed) {
            Ok(path) => path,
            Err(error) => return json!({"success": false, "error": error}),
        };
        let resolved_text = resolved.to_string_lossy().to_string();
        let is_recorded = recorded(&resolved_text);
        if !is_inside_media_root(media_root, &resolved) && !is_recorded {
            return json!({"success": false, "error": "只能打开下载目录中的文件"});
        }
        let mut target = resolved;
        if !target.exists() {
            let Some(parent) = target.parent() else {
                return json!({"success": false, "error": "路径不存在"});
            };
            target = parent.to_path_buf();
        }
        let target_text = target.to_string_lossy().to_string();
        if (!is_inside_media_root(media_root, &target) && !recorded(&target_text))
            || !target.exists()
        {
            return json!({"success": false, "error": "路径不存在"});
        }
        let metadata = match std::fs::symlink_metadata(&target) {
            Ok(metadata) => metadata,
            Err(_) => return json!({"success": false, "error": "路径不存在"}),
        };
        if !metadata.file_type().is_file() && !metadata.file_type().is_dir() {
            return json!({"success": false, "error": "路径不存在"});
        }
        match self.backend.show_item_in_folder(&target_text) {
            Ok(()) => json!({"success": true}),
            Err(error) => json!({"success": false, "error": error}),
        }
    }

    pub fn open_folder(
        &self,
        path: &str,
        media_root: Option<&Path>,
        recorded: &dyn Fn(&str) -> bool,
    ) -> Value {
        let resolved = match resolve_shell_path(path) {
            Ok(path) => path,
            Err(error) => return json!({"success": false, "error": error}),
        };
        let resolved_text = resolved.to_string_lossy().to_string();
        if !is_inside_media_root(media_root, &resolved) && !recorded(&resolved_text) {
            return json!({"success": false, "error": "只能打开下载目录中的文件"});
        }
        if !resolved.exists() {
            let parent = resolved.parent().map(|parent| parent.to_path_buf());
            if let Some(parent) = parent.filter(|parent| parent.exists()) {
                let parent_text = parent.to_string_lossy().to_string();
                if is_inside_media_root(media_root, &parent) || recorded(&parent_text) {
                    return match self.backend.open_path(&parent_text) {
                        Ok(()) => json!({"success": true}),
                        Err(error) => json!({"success": false, "error": error}),
                    };
                }
            }
            return json!({"success": false, "error": "文件夹不存在"});
        }
        let metadata = match std::fs::symlink_metadata(&resolved) {
            Ok(metadata) => metadata,
            Err(_) => return json!({"success": false, "error": "路径不存在"}),
        };
        if metadata.file_type().is_symlink() {
            return json!({"success": false, "error": "路径不存在"});
        }
        let result = if metadata.file_type().is_dir() {
            self.backend.open_path(&resolved_text)
        } else {
            self.backend.show_item_in_folder(&resolved_text)
        };
        match result {
            Ok(()) => json!({"success": true}),
            Err(error) => json!({"success": false, "error": error}),
        }
    }

    pub fn open_media_external(&self, path: &str, allowed: &dyn Fn(&str) -> bool) -> Value {
        let resolved = match resolve_shell_path(path) {
            Ok(path) => path,
            Err(_) => {
                return json!({"success": false, "error": "无法打开系统播放器，请检查文件和默认打开方式"})
            }
        };
        let text = resolved.to_string_lossy().to_string();
        if !allowed(&text) || !text.to_lowercase().ends_with(".mp4") || !resolved.is_file() {
            return json!({"success": false, "error": "请先完整下载本集，再使用系统播放器打开"});
        }
        let Ok(metadata) = std::fs::symlink_metadata(&resolved) else {
            return json!({"success": false, "error": "请先完整下载本集，再使用系统播放器打开"});
        };
        if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
            return json!({"success": false, "error": "请先完整下载本集，再使用系统播放器打开"});
        }
        match self.backend.open_path(&text) {
            Ok(()) => json!({"success": true}),
            Err(_) => {
                json!({"success": false, "error": "无法打开系统播放器，请检查 MP4 的默认打开方式"})
            }
        }
    }

    pub fn open_external_url(&self, raw: &str) -> Value {
        if raw.trim().is_empty() {
            return json!({"success": false, "error": "缺少链接"});
        }
        let target = match validate_external_url(raw) {
            Ok(target) => target,
            Err(error) => {
                let message = if error.contains("不支持") || error.contains("凭据") {
                    "仅支持打开网页链接"
                } else {
                    error.as_str()
                };
                return json!({"success": false, "error": message});
            }
        };
        match self.backend.open_external(&target) {
            Ok(()) => json!({"success": true}),
            Err(error) => json!({"success": false, "error": error}),
        }
    }

    pub fn copy_text(&self, text: &str) -> Value {
        match self.backend.copy_text(text) {
            Ok(()) => json!({"success": true}),
            Err(error) => json!({"success": false, "error": error}),
        }
    }

    pub fn copy_share_link(
        &self,
        payload: &Value,
        short_url: Option<&dyn Fn(&str, &str) -> Option<String>>,
    ) -> Value {
        let generated = generate_share_link(payload, short_url);
        if generated["success"] != true {
            return generated;
        }
        let text = generated["text"].as_str().unwrap_or("");
        match self.backend.copy_text(text) {
            Ok(()) => generated,
            Err(error) => {
                json!({"success": false, "error": error, "url": generated["url"], "text": generated["text"]})
            }
        }
    }
}

/// Search-window / shared-source page allowlist (`sourcePageUrl` in main.js).
pub const SEARCH_SITE: &str = "https://hongguoduanju.com";

pub fn validate_source_page_url(value: &str) -> Result<String, String> {
    let parsed = url::Url::parse(value).map_err(|_| "仅允许打开红果来源页面".to_string())?;
    if !parsed.username().is_empty()
        || parsed
            .password()
            .map(|password| !password.is_empty())
            .unwrap_or(false)
    {
        return Err("仅允许打开红果来源页面".to_string());
    }
    let expected = url::Url::parse(SEARCH_SITE)
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_default();
    if parsed.origin().ascii_serialization() != expected {
        return Err("仅允许打开红果来源页面".to_string());
    }
    Ok(parsed.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavigationDecision {
    Allow,
    Block,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowOpenDecision {
    Deny,
    LoadSameWindow(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowRole {
    Main,
    Search,
    SignedSearch,
}

pub struct WindowGuard {
    role: WindowRole,
    security: Option<RendererSecurity>,
}

impl WindowGuard {
    pub fn main(security: RendererSecurity) -> Self {
        Self {
            role: WindowRole::Main,
            security: Some(security),
        }
    }

    pub fn search() -> Self {
        Self {
            role: WindowRole::Search,
            security: None,
        }
    }

    pub fn signed_search() -> Self {
        Self {
            role: WindowRole::SignedSearch,
            security: None,
        }
    }

    fn allowed_navigation(&self, url: &str) -> bool {
        match self.role {
            WindowRole::Main => self
                .security
                .as_ref()
                .map(|security| security.is_trusted_url(url))
                .unwrap_or(false),
            WindowRole::Search | WindowRole::SignedSearch => validate_source_page_url(url).is_ok(),
        }
    }

    pub fn on_will_navigate(&self, url: &str) -> NavigationDecision {
        if self.allowed_navigation(url) {
            NavigationDecision::Allow
        } else {
            NavigationDecision::Block
        }
    }

    pub fn on_will_redirect(&self, url: &str) -> NavigationDecision {
        self.on_will_navigate(url)
    }

    pub fn on_window_open(&self, url: &str) -> WindowOpenDecision {
        match self.role {
            WindowRole::Main | WindowRole::SignedSearch => WindowOpenDecision::Deny,
            WindowRole::Search => match validate_source_page_url(url) {
                Ok(valid) => WindowOpenDecision::LoadSameWindow(valid),
                Err(_) => WindowOpenDecision::Deny,
            },
        }
    }
}

pub fn permission_allowed(
    security: &RendererSecurity,
    permission: &str,
    details_is_main_frame: bool,
    requesting_url: &str,
    window_alive: bool,
    sender_is_main_window_web_contents: bool,
    sender_frame_is_main: bool,
    sender_frame_url: &str,
) -> bool {
    matches!(
        permission,
        "fullscreen" | "clipboard-read" | "clipboard-sanitized-write"
    ) && details_is_main_frame
        && security.is_trusted_url(requesting_url)
        && security.is_trusted_sender(
            window_alive,
            sender_is_main_window_web_contents,
            sender_frame_is_main,
            sender_frame_url,
        )
}

// ===== Share links =====

pub const SHARE_ALLOWED_HOSTS: [&str; 4] = [
    "novelquickapp.com",
    "hongguoduanju.com",
    "fqnovel.com",
    "snssdk.com",
];

fn share_url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)https?://(?:(?:[a-z0-9-]+\.)?novelquickapp\.com/[^\s"'<>]+|(?:[a-z0-9-]+\.)?hongguoduanju\.com/[^\s"'<>]+)"#,
        )
        .unwrap()
    })
}

fn share_digits_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{6,30}$").unwrap())
}

fn share_path_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)/(?:video|series|short-play|detail|play)/(\d{6,30})(?:/|$)").unwrap()
    })
}

fn share_long_path_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"/(\d{15,24})/").unwrap())
}

fn share_body_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)(?:series_id|book_id)["']?\s*[:=]\s*["']?(\d{10,24})"#).unwrap()
    })
}

fn share_punct_trim_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[),.;，。！？]+$").unwrap())
}

fn share_short_url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^https://(?:[a-z0-9-]+\.)?(?:novelquickapp\.com|hongguoduanju\.com)/\S+$")
            .unwrap()
    })
}

fn clean_text(value: &Value, limit: usize) -> String {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    static TAG_RE: OnceLock<Regex> = OnceLock::new();
    static SPACE_RE: OnceLock<Regex> = OnceLock::new();
    let tag_re = TAG_RE.get_or_init(|| Regex::new(r"<[^>]*>").unwrap());
    let space_re = SPACE_RE.get_or_init(|| Regex::new(r"\s+").unwrap());
    let cleaned = tag_re.replace_all(&text, "");
    let collapsed = space_re.replace_all(&cleaned, " ").trim().to_string();
    collapsed.chars().take(limit).collect()
}

pub fn is_allowed_share_host(hostname: &str) -> bool {
    let lower = hostname.to_lowercase();
    SHARE_ALLOWED_HOSTS
        .iter()
        .any(|domain| lower == *domain || lower.ends_with(&format!(".{domain}")))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareTarget {
    pub series_id: String,
    pub vid_index: u64,
    pub resolved_url: String,
}

impl ShareTarget {
    pub fn to_json(&self) -> Value {
        json!({
            "seriesId": self.series_id,
            "vidIndex": self.vid_index,
            "resolvedUrl": self.resolved_url,
        })
    }
}

pub fn parse_share_series_from_url(raw_url: &str) -> Option<ShareTarget> {
    let parsed = url::Url::parse(raw_url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if !parsed.username().is_empty()
        || parsed
            .password()
            .map(|password| !password.is_empty())
            .unwrap_or(false)
    {
        return None;
    }
    let default_port = if parsed.scheme() == "https" { 443 } else { 80 };
    if let Some(port) = parsed.port() {
        if port != default_port {
            return None;
        }
    }
    if !is_allowed_share_host(parsed.host_str().unwrap_or("")) {
        return None;
    }
    let keys = ["series_id", "book_id", "drama_id", "album_id", "id"];
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    let mut series_id = String::new();
    for key in keys {
        for (candidate_key, candidate_value) in &pairs {
            if candidate_key == key {
                let candidate = candidate_value.trim();
                if share_digits_regex().is_match(candidate) {
                    series_id = candidate.to_string();
                    break;
                }
            }
        }
        if !series_id.is_empty() {
            break;
        }
    }
    if series_id.is_empty() {
        let path = parsed.path();
        if let Some(captures) = share_path_regex().captures(path) {
            series_id = captures.get(1)?.as_str().to_string();
        } else if let Some(captures) = share_long_path_regex().captures(path) {
            series_id = captures.get(1)?.as_str().to_string();
        }
    }
    if series_id.is_empty() {
        return None;
    }
    let mut episode = 0.0f64;
    for key in ["episode", "vid_index", "index"] {
        if let Some((_, value)) = pairs.iter().find(|(candidate, _)| candidate == key) {
            if let Ok(number) = value.trim().parse::<f64>() {
                episode = number;
                if episode != 0.0 {
                    break;
                }
            }
        }
    }
    let vid_index =
        if episode.is_finite() && episode.fract() == 0.0 && episode > 0.0 && episode <= 10_000.0 {
            episode as u64
        } else {
            0
        };
    Some(ShareTarget {
        series_id,
        vid_index,
        resolved_url: parsed.to_string(),
    })
}

#[derive(Debug, Clone)]
pub struct ShareHttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub data: String,
}

impl ShareHttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

pub trait ShareHttpClient: Send + Sync {
    fn get(&self, url: &str) -> Result<ShareHttpResponse, String>;
}

pub struct NetShareHttpClient {
    pub proxy: hg_net::http::ProxyMode,
}

impl ShareHttpClient for NetShareHttpClient {
    fn get(&self, url: &str) -> Result<ShareHttpResponse, String> {
        let mut request = hg_net::http::HttpRequest::get(url);
        request.timeout_ms = 8_000;
        request.max_redirects = 0;
        request.max_bytes = 512 * 1024;
        request.headers.insert(
            "User-Agent".to_string(),
            "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148".to_string(),
        );
        request.headers.insert(
            "Accept".to_string(),
            "text/html,application/xhtml+xml,*/*".to_string(),
        );
        let response = hg_net::http::request(&self.proxy, &request)?;
        let data = response.text();
        Ok(ShareHttpResponse {
            status: response.status,
            headers: response.headers,
            data,
        })
    }
}

pub fn resolve_share_link(input: &str, client: &dyn ShareHttpClient) -> Value {
    let text = input.trim();
    if text.is_empty() {
        return json!({"success": false, "error": "请输入或粘贴红果分享链接"});
    }
    if share_digits_regex().is_match(text) {
        return json!({"success": true, "seriesId": text, "vidIndex": 0});
    }
    let Some(found) = share_url_regex().find(text) else {
        return json!({"success": false, "error": "未识别到红果分享链接"});
    };
    let mut current = share_punct_trim_regex()
        .replace(found.as_str(), "")
        .to_string();
    if current.to_lowercase().starts_with("http://") {
        current = format!("https://{}", &current[7..]);
    }
    if let Some(target) = parse_share_series_from_url(&current) {
        return json!({"success": true, "seriesId": target.series_id, "vidIndex": target.vid_index, "resolvedUrl": target.resolved_url});
    }
    for _ in 0..5 {
        let Ok(parsed) = url::Url::parse(&current) else {
            return json!({"success": false, "error": "分享链接格式无效"});
        };
        let credentials = !parsed.username().is_empty()
            || parsed
                .password()
                .map(|password| !password.is_empty())
                .unwrap_or(false);
        let port_ok = parsed.port().map(|port| port == 443).unwrap_or(true);
        if parsed.scheme() != "https"
            || credentials
            || !port_ok
            || !is_allowed_share_host(parsed.host_str().unwrap_or(""))
        {
            return json!({"success": false, "error": "分享链接指向了不受支持的域名"});
        }
        let response = match client.get(parsed.as_str()) {
            Ok(response) => response,
            Err(_) => return json!({"success": false, "error": "未能从该分享链接解析出剧集编号"}),
        };
        let location = response.header("location").unwrap_or("");
        if matches!(response.status, 301 | 302 | 303 | 307 | 308) && !location.is_empty() {
            let Ok(next) = parsed.join(location) else {
                return json!({"success": false, "error": "分享跳转地址无效"});
            };
            let next_str = next.to_string();
            if let Some(target) = parse_share_series_from_url(&next_str) {
                return json!({"success": true, "seriesId": target.series_id, "vidIndex": target.vid_index, "resolvedUrl": target.resolved_url});
            }
            current = if next_str.to_lowercase().starts_with("http://") {
                format!("https://{}", &next_str[7..])
            } else {
                next_str
            };
            continue;
        }
        if let Some(captures) = share_body_regex().captures(&response.data) {
            return json!({
                "success": true,
                "seriesId": captures.get(1).unwrap().as_str(),
                "vidIndex": 0,
                "resolvedUrl": parsed.to_string(),
            });
        }
        break;
    }
    json!({"success": false, "error": "未能从该分享链接解析出剧集编号"})
}

fn share_value_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                integer.to_string()
            } else if let Some(unsigned) = number.as_u64() {
                unsigned.to_string()
            } else {
                number.to_string()
            }
        }
        _ => String::new(),
    }
}

pub fn generate_share_link(
    payload: &Value,
    short_url: Option<&dyn Fn(&str, &str) -> Option<String>>,
) -> Value {
    let series_id = payload
        .get("seriesId")
        .or_else(|| payload.get("series_id"))
        .map(share_value_string)
        .unwrap_or_default()
        .trim()
        .to_string();
    if !share_digits_regex().is_match(&series_id) {
        return json!({"success": false, "error": "剧集编号无效，无法生成分享链接"});
    }
    let vid_raw = payload.get("vidIndex").or_else(|| payload.get("vid_index"));
    let vid_number = match vid_raw {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    };
    let ep = if vid_number > 0.0 && vid_number.is_finite() {
        vid_number.floor() as u64
    } else {
        0
    };
    let fallback_url = format!("https://hongguoduanju.com/video/{series_id}");
    let long_url = format!(
        "https://novelquickapp.com/hongguo/ug/pages/short-play?series_id={series_id}{}",
        if ep > 0 {
            format!("&vid_index={ep}")
        } else {
            String::new()
        }
    );
    let mut short = fallback_url;
    if let Some(short_url) = short_url {
        if let Some(candidate) = short_url(&long_url, &series_id) {
            let candidate = candidate.trim().to_string();
            let invalid_chars = candidate
                .chars()
                .any(|ch| (ch as u32) <= 0x1f || ch as u32 == 0x7f || ch.is_whitespace());
            if candidate.len() <= 512
                && !invalid_chars
                && share_short_url_regex().is_match(&candidate)
            {
                short = candidate;
            }
        }
    }
    let title_source = payload
        .get("seriesTitle")
        .or_else(|| payload.get("series_title"))
        .cloned()
        .unwrap_or(Value::String(String::new()));
    let title_part = clean_text(&title_source, 80);
    let mut label_parts: Vec<String> = Vec::new();
    if !title_part.is_empty() {
        label_parts.push(format!("《{title_part}》"));
    }
    if ep > 0 {
        label_parts.push(format!("第{ep}集"));
    }
    let label = label_parts.join("");
    let share_text = format!(
        "{}免费好剧，尽在红果 {short} 复制后打开「红果短剧」即可观看",
        if label.is_empty() {
            String::new()
        } else {
            format!("{label} - ")
        }
    );
    json!({"success": true, "url": short, "text": share_text})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::{CommandOutput, CommandRunner, SpawnedProcess};
    use std::sync::Mutex;

    #[test]
    fn external_url_whitelist() {
        assert!(validate_external_url("https://example.com/a?b=1").is_ok());
        assert!(validate_external_url("http://example.com").is_ok());
        assert!(validate_external_url("mailto:a@example.com").is_err());
        assert!(validate_external_url("custom-app:run").is_err());
        assert!(validate_external_url("https://example.com").is_ok());
        assert!(validate_external_url("file:///etc/passwd").is_err());
        assert!(validate_external_url("javascript:alert(1)").is_err());
        assert!(validate_external_url("https://user:pass@example.com").is_err());
        assert!(validate_external_url("").is_err());
    }

    #[test]
    fn local_paths_and_reveal_actions() {
        assert!(normalize_local_path("/tmp/a").is_ok());
        assert!(normalize_local_path("/tmp/../etc").is_err());
        assert!(normalize_local_path("/tmp/a\0b").is_err());
        assert_eq!(
            reveal_action(Path::new("/tmp/a.mp4"), true, false).unwrap(),
            "showItemInFolder"
        );
        assert_eq!(
            reveal_action(Path::new("/tmp/dir"), false, true).unwrap(),
            "openPath"
        );
        assert!(reveal_action(Path::new("/tmp/missing"), false, false).is_err());
        assert!(open_file_target(Path::new("/tmp/a.mp4"), false).is_err());
        assert!(open_file_target(Path::new("/tmp/a.mp4"), true).is_ok());
    }

    struct DummyProcess;

    impl SpawnedProcess for DummyProcess {
        fn is_running(&self) -> bool {
            false
        }

        fn stop(&self) {}
    }

    struct FakeCommandRunner {
        responses: Mutex<Vec<Result<CommandOutput, String>>>,
        calls: Mutex<Vec<(String, Vec<String>, Option<String>)>>,
    }

    impl FakeCommandRunner {
        fn new(responses: Vec<Result<CommandOutput, String>>) -> Arc<Self> {
            Arc::new(Self {
                responses: Mutex::new(responses),
                calls: Mutex::new(Vec::new()),
            })
        }
    }

    impl CommandRunner for FakeCommandRunner {
        fn run(
            &self,
            program: &str,
            args: &[String],
            _envs: &[(String, String)],
            _timeout_ms: Option<u64>,
        ) -> Result<CommandOutput, String> {
            self.calls
                .lock()
                .unwrap()
                .push((program.to_string(), args.to_vec(), None));
            let mut responses = self.responses.lock().unwrap();
            if responses.is_empty() {
                return ok("");
            }
            responses.remove(0)
        }

        fn run_with_input(
            &self,
            program: &str,
            args: &[String],
            input: &str,
            _timeout_ms: Option<u64>,
        ) -> Result<CommandOutput, String> {
            self.calls.lock().unwrap().push((
                program.to_string(),
                args.to_vec(),
                Some(input.to_string()),
            ));
            let mut responses = self.responses.lock().unwrap();
            if responses.is_empty() {
                return ok("");
            }
            responses.remove(0)
        }

        fn spawn(
            &self,
            _program: &str,
            _args: &[String],
            _envs: &[(String, String)],
        ) -> Result<Arc<dyn SpawnedProcess>, String> {
            Ok(Arc::new(DummyProcess))
        }
    }

    fn ok(stdout: &str) -> Result<CommandOutput, String> {
        Ok(CommandOutput {
            status: 0,
            stdout: stdout.to_string(),
            stderr: String::new(),
        })
    }

    fn fail() -> Result<CommandOutput, String> {
        Ok(CommandOutput {
            status: 1,
            stdout: String::new(),
            stderr: "failed".to_string(),
        })
    }

    #[test]
    fn command_backend_platform_commands() {
        let runner = FakeCommandRunner::new(vec![ok("/tmp/chosen\n")]);
        let backend = CommandShellBackend::new("darwin", runner.clone());
        assert_eq!(
            backend.choose_directory(None).unwrap(),
            Some("/tmp/chosen".to_string())
        );
        let calls = runner.calls.lock().unwrap();
        assert_eq!(calls[0].0, "/usr/bin/osascript");
        assert_eq!(calls[0].1, vec!["-e", "POSIX path of (choose folder)"]);
        drop(calls);

        let runner = FakeCommandRunner::new(vec![ok("C:\\Chosen\r\n")]);
        let backend = CommandShellBackend::new("win32", runner.clone());
        assert_eq!(
            backend.choose_directory(None).unwrap(),
            Some("C:\\Chosen".to_string())
        );
        assert_eq!(runner.calls.lock().unwrap()[0].0, "powershell.exe");

        let runner = FakeCommandRunner::new(vec![
            Err("spawn zenity failed".to_string()),
            ok("/home/u/docs\n"),
        ]);
        let backend = CommandShellBackend::new("linux", runner.clone());
        assert_eq!(
            backend.choose_directory(None).unwrap(),
            Some("/home/u/docs".to_string())
        );
        let calls = runner.calls.lock().unwrap();
        assert_eq!(calls[0].0, "zenity");
        assert_eq!(calls[1].0, "kdialog");
        drop(calls);

        let runner = FakeCommandRunner::new(vec![ok("")]);
        let backend = CommandShellBackend::new("linux", runner.clone());
        assert_eq!(backend.choose_directory(None).unwrap(), None);

        let runner = FakeCommandRunner::new(vec![ok("")]);
        let backend = CommandShellBackend::new("darwin", runner.clone());
        backend.show_item_in_folder("/tmp/a.mp4").unwrap();
        assert_eq!(runner.calls.lock().unwrap()[0].1, vec!["-R", "/tmp/a.mp4"]);

        let runner = FakeCommandRunner::new(vec![ok(""), ok(""), ok("")]);
        let backend = CommandShellBackend::new("linux", runner.clone());
        backend.open_path("/tmp/dir").unwrap();
        backend.open_external("https://example.com/x").unwrap();
        backend.copy_text("hello").unwrap();
        let calls = runner.calls.lock().unwrap();
        assert_eq!(
            calls[0],
            ("xdg-open".to_string(), vec!["/tmp/dir".to_string()], None)
        );
        assert_eq!(
            calls[1],
            (
                "xdg-open".to_string(),
                vec!["https://example.com/x".to_string()],
                None
            )
        );
        assert_eq!(calls[2].0, "wl-copy");
        assert_eq!(calls[2].2, Some("hello".to_string()));
        drop(calls);
        assert!(backend.open_external("file:///etc/passwd").is_err());

        let runner = FakeCommandRunner::new(vec![ok("")]);
        let backend = CommandShellBackend::new("win32", runner.clone());
        backend.copy_text("中文").unwrap();
        assert_eq!(runner.calls.lock().unwrap()[0].0, "clip.exe");
    }

    struct FakeShellBackend {
        chosen: Mutex<Vec<String>>,
        operations: Mutex<Vec<(String, String)>>,
        external_result: Mutex<Result<(), String>>,
        copy_error: bool,
    }

    impl FakeShellBackend {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                chosen: Mutex::new(Vec::new()),
                operations: Mutex::new(Vec::new()),
                external_result: Mutex::new(Ok(())),
                copy_error: false,
            })
        }
    }

    impl ShellBackend for FakeShellBackend {
        fn choose_directory(&self, _title: Option<&str>) -> Result<Option<String>, String> {
            Ok(self.chosen.lock().unwrap().pop())
        }

        fn show_item_in_folder(&self, path: &str) -> Result<(), String> {
            self.operations
                .lock()
                .unwrap()
                .push(("show".to_string(), path.to_string()));
            Ok(())
        }

        fn open_path(&self, path: &str) -> Result<(), String> {
            self.operations
                .lock()
                .unwrap()
                .push(("open".to_string(), path.to_string()));
            Ok(())
        }

        fn open_external(&self, url: &str) -> Result<(), String> {
            self.operations
                .lock()
                .unwrap()
                .push(("external".to_string(), url.to_string()));
            self.external_result.lock().unwrap().clone()
        }

        fn copy_text(&self, text: &str) -> Result<(), String> {
            if self.copy_error {
                return Err("复制失败，请检查剪贴板权限".to_string());
            }
            self.operations
                .lock()
                .unwrap()
                .push(("copy".to_string(), text.to_string()));
            Ok(())
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hg-desktop-shell-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn shell_service_guards_folders_files_external_and_clipboard() {
        let root = temp_dir("service");
        let media_root = root.join("media");
        let outside = root.join("outside");
        std::fs::create_dir_all(media_root.join("show")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let file = media_root.join("show").join("ep1.mp4");
        std::fs::write(&file, b"mp4").unwrap();
        let outside_file = outside.join("secret.mp4");
        std::fs::write(&outside_file, b"secret").unwrap();
        let missing_inside = media_root.join("show").join("future.mp4");

        let backend = FakeShellBackend::new();
        let service = ShellService::new(backend.clone());
        let recorded_none = |_: &str| false;
        let recorded_file = |path: &str| path == file.to_string_lossy().as_ref();
        let recorded_outside = |path: &str| path == outside_file.to_string_lossy().as_ref();

        let result =
            service.show_in_folder(&file.to_string_lossy(), Some(&media_root), &recorded_none);
        assert_eq!(result["success"], true);
        let result = service.show_in_folder(
            &outside_file.to_string_lossy(),
            Some(&media_root),
            &recorded_none,
        );
        assert_eq!(result["success"], false);
        assert_eq!(result["error"], "只能打开下载目录中的文件");
        let result = service.show_in_folder(
            &outside_file.to_string_lossy(),
            Some(&media_root),
            &recorded_outside,
        );
        assert_eq!(result["success"], true);
        // Missing file falls back to its parent directory and rechecks the guard.
        let result = service.show_in_folder(
            &missing_inside.to_string_lossy(),
            Some(&media_root),
            &recorded_none,
        );
        assert_eq!(result["success"], true);
        {
            let operations = backend.operations.lock().unwrap();
            assert_eq!(
                operations[0],
                ("show".to_string(), file.to_string_lossy().to_string())
            );
            assert_eq!(
                operations[1],
                (
                    "show".to_string(),
                    outside_file.to_string_lossy().to_string()
                )
            );
            assert_eq!(
                operations[2],
                (
                    "show".to_string(),
                    media_root.join("show").to_string_lossy().to_string()
                )
            );
        }
        let outside_missing = outside.join("missing.mp4");
        let result = service.show_in_folder(
            &outside_missing.to_string_lossy(),
            Some(&media_root),
            &recorded_none,
        );
        assert_eq!(result["success"], false);
        assert_eq!(result["error"], "只能打开下载目录中的文件");

        // open_folder opens directories, reveals files, and falls back to existing parents.
        let result = service.open_folder(
            &media_root.to_string_lossy(),
            Some(&media_root),
            &recorded_none,
        );
        assert_eq!(result["success"], true);
        let result =
            service.open_folder(&file.to_string_lossy(), Some(&media_root), &recorded_none);
        assert_eq!(result["success"], true);
        let result = service.open_folder(
            &missing_inside.to_string_lossy(),
            Some(&media_root),
            &recorded_none,
        );
        assert_eq!(result["success"], true);
        let missing_outside = outside.join("nope");
        let result = service.open_folder(
            &missing_outside.to_string_lossy(),
            Some(&media_root),
            &recorded_none,
        );
        assert_eq!(result["success"], false);
        assert_eq!(result["error"], "只能打开下载目录中的文件");
        let missing_deep = media_root.join("gone").join("nope");
        let result = service.open_folder(
            &missing_deep.to_string_lossy(),
            Some(&media_root),
            &recorded_none,
        );
        assert_eq!(result["success"], false);
        assert_eq!(result["error"], "文件夹不存在");
        let result = service.open_folder(
            &outside_file.to_string_lossy(),
            Some(&media_root),
            &recorded_none,
        );
        assert_eq!(result["success"], false);
        {
            let operations = backend.operations.lock().unwrap();
            assert!(operations.iter().any(
                |(kind, path)| kind == "open" && path == media_root.to_string_lossy().as_ref()
            ));
            assert!(operations
                .iter()
                .any(|(kind, path)| kind == "show" && path == file.to_string_lossy().as_ref()));
            assert!(operations
                .iter()
                .any(|(kind, path)| kind == "open" && path.ends_with("show")));
        }

        let result = service.open_media_external(&file.to_string_lossy(), &recorded_file);
        assert_eq!(result["success"], true);
        let result = service.open_media_external(&outside_file.to_string_lossy(), &recorded_file);
        assert_eq!(result["success"], false);
        assert!(result["error"]
            .as_str()
            .unwrap()
            .contains("请先完整下载本集"));
        let non_mp4 = media_root.join("show").join("note.txt");
        std::fs::write(&non_mp4, b"x").unwrap();
        let result = service.open_media_external(&non_mp4.to_string_lossy(), &|_| true);
        assert_eq!(result["success"], false);

        assert_eq!(
            service.open_external_url("").get("error").unwrap(),
            "缺少链接"
        );
        let result = service.open_external_url("file:///etc/passwd");
        assert_eq!(result["success"], false);
        assert_eq!(result["error"], "仅支持打开网页链接");
        let result = service.open_external_url("https://example.com/a");
        assert_eq!(result["success"], true);
        assert_eq!(
            backend
                .operations
                .lock()
                .unwrap()
                .iter()
                .find(|(kind, _)| kind == "external")
                .unwrap()
                .1,
            "https://example.com/a"
        );
        *backend.external_result.lock().unwrap() = Err("无法打开浏览器".to_string());
        assert_eq!(
            service.open_external_url("https://example.com/b")["error"],
            "无法打开浏览器"
        );

        assert_eq!(service.copy_text("hello")["success"], true);
        assert_eq!(
            backend
                .operations
                .lock()
                .unwrap()
                .iter()
                .find(|(kind, _)| kind == "copy")
                .unwrap()
                .1,
            "hello"
        );
        assert_eq!(
            service.copy_share_link(&json!({"seriesId": "123456"}), None)["success"],
            true
        );

        // Symlink inside media root is rejected as a reveal target.
        #[cfg(unix)]
        {
            let link = media_root.join("link.mp4");
            std::os::unix::fs::symlink(&outside_file, &link).unwrap();
            let result =
                service.show_in_folder(&link.to_string_lossy(), Some(&media_root), &recorded_none);
            assert_eq!(result["success"], false);
            assert_eq!(result["error"], "路径不存在");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn validates_export_folder_targets() {
        let root = temp_dir("export-folder");
        let media_root = root.join("media");
        let inside = media_root.join("show");
        let outside = root.join("outside");
        let known = root.join("known-export");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&known).unwrap();
        let file = inside.join("ep1.mp4");
        std::fs::write(&file, b"x").unwrap();

        assert_eq!(
            validate_export_folder("", &media_root, &[]).unwrap_err(),
            "缺少文件夹路径"
        );
        assert_eq!(
            validate_export_folder("   ", &media_root, &[]).unwrap_err(),
            "缺少文件夹路径"
        );
        assert!(validate_export_folder("relative/path", &media_root, &[]).is_err());
        let traversal = format!("{}/show/../show", media_root.to_string_lossy());
        assert_eq!(
            validate_export_folder(&traversal, &media_root, &[]).unwrap_err(),
            "只能打开下载目录中的文件夹"
        );
        let nul = format!("{}/show\0", media_root.to_string_lossy());
        assert!(validate_export_folder(&nul, &media_root, &[]).is_err());
        assert_eq!(
            validate_export_folder(&outside.to_string_lossy(), &media_root, &[]).unwrap_err(),
            "只能打开下载目录中的文件夹"
        );
        let missing = media_root.join("gone");
        assert_eq!(
            validate_export_folder(&missing.to_string_lossy(), &media_root, &[]).unwrap_err(),
            "文件夹不存在，可能已被移动或删除"
        );
        assert_eq!(
            validate_export_folder(&file.to_string_lossy(), &media_root, &[]).unwrap_err(),
            "目标不是有效的文件夹"
        );
        let resolved_inside =
            validate_export_folder(&inside.to_string_lossy(), &media_root, &[]).unwrap();
        assert_eq!(
            resolved_inside,
            resolve_shell_path(&inside.to_string_lossy()).unwrap()
        );
        let resolved_root =
            validate_export_folder(&media_root.to_string_lossy(), &media_root, &[]).unwrap();
        assert_eq!(
            resolved_root,
            resolve_shell_path(&media_root.to_string_lossy()).unwrap()
        );
        let resolved_known = validate_export_folder(
            &known.to_string_lossy(),
            &media_root,
            std::slice::from_ref(&known),
        )
        .unwrap();
        assert_eq!(
            resolved_known,
            resolve_shell_path(&known.to_string_lossy()).unwrap()
        );

        #[cfg(unix)]
        {
            let link = root.join("linked");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert_eq!(
                validate_export_folder(
                    &link.to_string_lossy(),
                    &media_root,
                    std::slice::from_ref(&link)
                )
                .unwrap_err(),
                "目标不是有效的文件夹"
            );
            let inside_link = media_root.join("inside-link");
            std::os::unix::fs::symlink(&outside, &inside_link).unwrap();
            assert_eq!(
                validate_export_folder(&inside_link.to_string_lossy(), &media_root, &[])
                    .unwrap_err(),
                "目标不是有效的文件夹"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn window_guard_navigation_permissions_and_external_wiring() {
        let root = temp_dir("window");
        let entry = root.join("index.html");
        std::fs::write(&entry, b"<html></html>").unwrap();
        let security = RendererSecurity::new(&entry, Some("http://localhost:5173"));
        let entry_url = url::Url::from_file_path(&entry).unwrap().to_string();
        let guard = WindowGuard::main(security.clone());
        assert_eq!(
            guard.on_will_navigate(&entry_url),
            NavigationDecision::Allow
        );
        assert_eq!(
            guard.on_will_redirect("https://evil.example/"),
            NavigationDecision::Block
        );
        assert_eq!(
            guard.on_will_navigate("file:///etc/passwd"),
            NavigationDecision::Block
        );
        assert_eq!(
            guard.on_window_open("https://example.com"),
            WindowOpenDecision::Deny
        );

        let search = WindowGuard::search();
        assert_eq!(
            search.on_will_navigate("https://hongguoduanju.com/search?q=x"),
            NavigationDecision::Allow
        );
        assert_eq!(
            search.on_will_navigate("https://evil.example/"),
            NavigationDecision::Block
        );
        assert_eq!(
            search.on_window_open("https://hongguoduanju.com/video/123456"),
            WindowOpenDecision::LoadSameWindow(
                "https://hongguoduanju.com/video/123456".to_string()
            )
        );
        assert_eq!(
            search.on_window_open("https://evil.example/"),
            WindowOpenDecision::Deny
        );
        let signed = WindowGuard::signed_search();
        assert_eq!(
            signed.on_window_open("https://hongguoduanju.com/video/123456"),
            WindowOpenDecision::Deny
        );
        assert_eq!(
            signed.on_will_navigate("https://hongguoduanju.com/"),
            NavigationDecision::Allow
        );

        assert!(permission_allowed(
            &security,
            "fullscreen",
            true,
            &entry_url,
            true,
            true,
            true,
            &entry_url
        ));
        assert!(!permission_allowed(
            &security,
            "geolocation",
            true,
            &entry_url,
            true,
            true,
            true,
            &entry_url
        ));
        assert!(!permission_allowed(
            &security,
            "clipboard-read",
            false,
            &entry_url,
            true,
            true,
            true,
            &entry_url
        ));
        assert!(!permission_allowed(
            &security,
            "fullscreen",
            true,
            "https://evil.example/",
            true,
            true,
            true,
            "https://evil.example/"
        ));
        assert!(!permission_allowed(
            &security,
            "fullscreen",
            true,
            &entry_url,
            false,
            true,
            true,
            &entry_url
        ));

        let backend = FakeShellBackend::new();
        let service = ShellService::new(backend);
        assert_eq!(
            service
                .open_external_url("https://example.com")
                .get("success")
                .unwrap(),
            true
        );
        let _ = std::fs::remove_dir_all(root);
    }

    struct FakeShareClient {
        responses: Mutex<Vec<Result<ShareHttpResponse, String>>>,
        urls: Mutex<Vec<String>>,
    }

    impl FakeShareClient {
        fn new(responses: Vec<Result<ShareHttpResponse, String>>) -> Self {
            Self {
                responses: Mutex::new(responses),
                urls: Mutex::new(Vec::new()),
            }
        }
    }

    impl ShareHttpClient for FakeShareClient {
        fn get(&self, url: &str) -> Result<ShareHttpResponse, String> {
            self.urls.lock().unwrap().push(url.to_string());
            let mut responses = self.responses.lock().unwrap();
            if responses.is_empty() {
                return Err("not used".to_string());
            }
            responses.remove(0)
        }
    }

    fn share_response(status: u16, location: Option<&str>, data: &str) -> ShareHttpResponse {
        let mut headers = HashMap::new();
        if let Some(location) = location {
            headers.insert("location".to_string(), location.to_string());
        }
        ShareHttpResponse {
            status,
            headers,
            data: data.to_string(),
        }
    }

    #[test]
    fn share_link_parse_resolve_and_generate() {
        assert!(is_allowed_share_host("novelquickapp.com"));
        assert!(is_allowed_share_host("m.novelquickapp.com"));
        assert!(is_allowed_share_host("hongguoduanju.com"));
        assert!(!is_allowed_share_host("evilnovelquickapp.com"));
        assert!(!is_allowed_share_host("example.com"));

        let target = parse_share_series_from_url(
            "https://novelquickapp.com/hongguo/ug/pages/short-play?series_id=123456789&vid_index=5",
        )
        .unwrap();
        assert_eq!(target.series_id, "123456789");
        assert_eq!(target.vid_index, 5);
        assert!(
            parse_share_series_from_url("https://hongguoduanju.com/video/1234567?episode=3")
                .is_some()
        );
        assert!(
            parse_share_series_from_url("https://hongguoduanju.com/video/1234567890123456")
                .is_some()
        );
        assert!(parse_share_series_from_url(
            "https://hongguoduanju.com/video/123?series_id=1234567"
        )
        .is_some());
        assert!(parse_share_series_from_url("https://evil.example/video/1234567").is_none());
        assert!(
            parse_share_series_from_url("https://hongguoduanju.com:8443/video/1234567").is_none()
        );
        assert!(
            parse_share_series_from_url("https://user:pass@hongguoduanju.com/video/1234567")
                .is_none()
        );
        assert!(parse_share_series_from_url("http://hongguoduanju.com/video/1234567").is_some());
        let target =
            parse_share_series_from_url("https://hongguoduanju.com/video/1234567?index=999999")
                .unwrap();
        assert_eq!(target.vid_index, 0);

        let client = FakeShareClient::new(vec![]);
        assert_eq!(
            resolve_share_link("", &client)["error"],
            "请输入或粘贴红果分享链接"
        );
        assert_eq!(
            resolve_share_link("no link here", &client)["error"],
            "未识别到红果分享链接"
        );
        let direct = resolve_share_link("123456789", &client);
        assert_eq!(direct["success"], true);
        assert_eq!(direct["seriesId"], "123456789");
        assert_eq!(direct["vidIndex"], 0);

        let direct_url = resolve_share_link(
            "分享 https://novelquickapp.com/hongguo/ug/pages/short-play?series_id=7654321&vid_index=2，",
            &client,
        );
        assert_eq!(direct_url["success"], true);
        assert_eq!(direct_url["seriesId"], "7654321");
        assert_eq!(direct_url["vidIndex"], 2);

        let client = FakeShareClient::new(vec![Ok(share_response(
            302,
            Some("https://hongguoduanju.com/video/8888888?episode=4"),
            "",
        ))]);
        let result = resolve_share_link("https://novelquickapp.com/s/abc123", &client);
        assert_eq!(result["success"], true);
        assert_eq!(result["seriesId"], "8888888");
        assert_eq!(result["vidIndex"], 4);
        assert_eq!(client.urls.lock().unwrap().len(), 1);

        let client = FakeShareClient::new(vec![Ok(share_response(
            200,
            None,
            "<script>var x = {series_id: '1234567890123'};</script>",
        ))]);
        let result = resolve_share_link("http://hongguoduanju.com/share/abc", &client);
        assert_eq!(result["success"], true);
        assert_eq!(result["seriesId"], "1234567890123");
        assert!(client.urls.lock().unwrap()[0].starts_with("https://"));

        let client = FakeShareClient::new(vec![Ok(share_response(200, None, "nothing"))]);
        let result = resolve_share_link("https://hongguoduanju.com/s/x", &client);
        assert_eq!(result["success"], false);
        assert_eq!(result["error"], "未能从该分享链接解析出剧集编号");

        let client = FakeShareClient::new(vec![Ok(share_response(
            302,
            Some("https://evil.example/video/1234567"),
            "",
        ))]);
        let result = resolve_share_link("https://hongguoduanju.com/s/x", &client);
        assert_eq!(result["success"], false);
        assert_eq!(result["error"], "分享链接指向了不受支持的域名");

        let client = FakeShareClient::new(vec![Ok(share_response(302, Some("http://[::1"), ""))]);
        let result = resolve_share_link("https://hongguoduanju.com/s/x", &client);
        assert_eq!(result["error"], "分享跳转地址无效");

        // Generate fallback and short URL validation.
        let result = generate_share_link(&json!({"seriesId": "bad"}), None);
        assert_eq!(result["success"], false);
        assert_eq!(result["error"], "剧集编号无效，无法生成分享链接");
        let result = generate_share_link(
            &json!({"seriesId": "1234567", "seriesTitle": "<b>测试 剧</b>", "vidIndex": 3}),
            None,
        );
        assert_eq!(result["success"], true);
        assert_eq!(result["url"], "https://hongguoduanju.com/video/1234567");
        assert_eq!(
            result["text"],
            "《测试 剧》第3集 - 免费好剧，尽在红果 https://hongguoduanju.com/video/1234567 复制后打开「红果短剧」即可观看"
        );
        let seen = Mutex::new(Vec::new());
        let short = generate_share_link(
            &json!({"seriesId": "1234567", "seriesTitle": "", "vidIndex": 0}),
            Some(&|long, sid| {
                seen.lock()
                    .unwrap()
                    .push((long.to_string(), sid.to_string()));
                Some("https://novelquickapp.com/s/short1".to_string())
            }),
        );
        assert_eq!(short["url"], "https://novelquickapp.com/s/short1");
        let seen_guard = seen.lock().unwrap();
        assert_eq!(seen_guard[0].1, "1234567");
        assert!(seen_guard[0].0.contains("series_id=1234567"));
        assert!(!seen_guard[0].0.contains("vid_index"));
        drop(seen_guard);
        let invalid = generate_share_link(
            &json!({"seriesId": "1234567"}),
            Some(&|_, _| Some("https://evil.example/s/x".to_string())),
        );
        assert_eq!(invalid["url"], "https://hongguoduanju.com/video/1234567");
        let spaced = generate_share_link(
            &json!({"seriesId": "1234567"}),
            Some(&|_, _| Some("https://novelquickapp.com/s/a b".to_string())),
        );
        assert_eq!(spaced["url"], "https://hongguoduanju.com/video/1234567");
    }

    #[test]
    fn net_share_client_does_not_follow_redirects_and_keeps_location() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let mut request = Vec::new();
            loop {
                let read = stream.read(&mut buffer).unwrap_or(0);
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&request).to_lowercase();
            assert!(text.contains("accept: text/html,application/xhtml+xml,*/*"));
            assert!(text.contains("user-agent: mozilla/5.0 (iphone"));
            let response = "HTTP/1.1 302 Found\r\nLocation: https://hongguoduanju.com/video/1234567\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(response.as_bytes());
        });
        let client = NetShareHttpClient {
            proxy: hg_net::http::ProxyMode::Direct,
        };
        let response = client.get(&format!("http://{address}/share")).unwrap();
        assert_eq!(response.status, 302);
        let location = response.header("Location").unwrap();
        assert_eq!(location, "https://hongguoduanju.com/video/1234567");
        handle.join().unwrap();
    }
}
