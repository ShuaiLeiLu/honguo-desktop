//! Windows portable updater compatible with
//! `src/native/win-portable-updater.js`.

use super::{
    available_release, is_allowed_download_url, parse_json_or_string, sha256_file,
    UpdateCancellationToken, UpdateDownloadProgress, UpdateHttpClient, UpdateHttpError,
    UpdateHttpRequest, UpdateHttpResponse, WaitSlot, RELEASE_LATEST_API, RELEASE_TAG_API_BASE,
    UPDATES_DISABLED, UPDATE_CANCELLED,
};
use crate::system::{CommandRunner, SpawnedProcess};
use hg_core::portable_data::PORTABLE_MARKER;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

pub const WIN_DOWNLOAD_ERROR: &str = "便携版更新下载或校验失败，请检查网络或目录写入权限后重试。";
pub const WIN_INSTALL_ERROR: &str =
    "无法启动便携版替换脚本，当前版本仍可使用，请重试或前往发布页手动更新。";
pub const WIN_DOWNLOAD_USER_AGENT: &str = "Hongguo-Drama-Portable-Updater";

fn normalize_windows_path(raw: &str) -> String {
    let converted = raw.replace('/', "\\");
    let (prefix, rest): (String, String) = if converted.len() >= 3
        && converted.as_bytes()[1] == b':'
        && converted.as_bytes()[2] == b'\\'
    {
        (converted[..3].to_string(), converted[3..].to_string())
    } else if let Some(unc) = converted.strip_prefix("\\\\") {
        let mut parts = unc.split('\\');
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        if !server.is_empty() && !share.is_empty() {
            let remainder = parts.collect::<Vec<_>>().join("\\");
            (format!("\\\\{server}\\{share}"), remainder)
        } else {
            ("\\\\".to_string(), unc.to_string())
        }
    } else if let Some(rooted) = converted.strip_prefix('\\') {
        ("\\".to_string(), rooted.to_string())
    } else {
        let cwd = std::env::current_dir()
            .map(|path| path.to_string_lossy().replace('/', "\\"))
            .unwrap_or_else(|_| "\\".to_string());
        let combined = if cwd.ends_with('\\') {
            format!("{}{}", cwd, converted)
        } else {
            format!("{}\\{}", cwd, converted)
        };
        return normalize_windows_path(&combined);
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('\\') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    if prefix == "\\" {
        format!("\\{}", parts.join("\\"))
    } else if prefix == "\\\\" {
        format!("\\\\{}", parts.join("\\"))
    } else if prefix.starts_with("\\\\") {
        if parts.is_empty() {
            prefix
        } else {
            format!("{prefix}\\{}", parts.join("\\"))
        }
    } else {
        format!("{prefix}{}", parts.join("\\"))
    }
}

fn normalize_posix_test_path(raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Only accepts win32 `.exe` paths. On a non-Windows host a POSIX absolute
/// path is normalized as POSIX so the updater remains testable offline; real
/// Windows runs use `path.win32.resolve`-equivalent behavior.
pub fn resolve_portable_exe_path(platform: &str, env: &HashMap<String, String>) -> String {
    if platform != "win32" {
        return String::new();
    }
    let raw = env
        .get("PORTABLE_EXECUTABLE_FILE")
        .map(|value| value.trim())
        .unwrap_or("");
    if raw.is_empty() || raw.contains('\0') || !raw.to_lowercase().ends_with(".exe") {
        return String::new();
    }
    if !cfg!(windows) && raw.starts_with('/') && !raw.starts_with("//") && !raw.contains('\\') {
        return normalize_posix_test_path(raw);
    }
    normalize_windows_path(raw)
}

fn normalize_target_path(raw: &str) -> String {
    if !cfg!(windows) && raw.starts_with('/') && !raw.starts_with("//") && !raw.contains('\\') {
        normalize_posix_test_path(raw)
    } else {
        normalize_windows_path(raw)
    }
}

fn dirname_like(path: &str) -> String {
    if path.starts_with('/') {
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() {
            return "/".to_string();
        }
        return match trimmed.rfind('/') {
            Some(0) | None => "/".to_string(),
            Some(index) => trimmed[..index].to_string(),
        };
    }
    let trimmed = path.trim_end_matches('\\');
    if trimmed.is_empty() {
        return "\\".to_string();
    }
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        return format!("{trimmed}\\");
    }
    if trimmed == "\\\\" {
        return "\\\\".to_string();
    }
    match trimmed.rfind('\\') {
        Some(index) => {
            let parent = &trimmed[..index];
            if parent.is_empty() {
                "\\".to_string()
            } else if parent.len() == 2 && parent.as_bytes()[1] == b':' {
                format!("{parent}\\")
            } else if parent == "\\\\" {
                "\\\\".to_string()
            } else {
                parent.to_string()
            }
        }
        None => ".".to_string(),
    }
}

fn join_like_path(base_dir: &str, child_name: &str) -> String {
    let base = base_dir;
    if base.is_empty() {
        return child_name.to_string();
    }
    if base.contains('\\') && !base.starts_with('/') {
        if base.ends_with('\\') {
            format!("{base}{child_name}")
        } else {
            format!("{base}\\{child_name}")
        }
    } else if base.ends_with('/') {
        format!("{base}{child_name}")
    } else {
        format!("{base}/{child_name}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortableMode {
    Exe,
    Dir,
}

impl PortableMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exe => "exe",
            Self::Dir => "dir",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortableUpdateTarget {
    pub mode: PortableMode,
    pub target_exe: String,
    pub target_dir: String,
    pub fs_exe: String,
    pub fs_dir: String,
}

pub fn default_exec_path() -> String {
    std::env::current_exe()
        .map(|path| path.display().to_string())
        .unwrap_or_default()
}

pub fn resolve_portable_dir_target(
    platform: &str,
    env: &HashMap<String, String>,
    exec_path: &str,
) -> Option<PortableUpdateTarget> {
    if platform != "win32" {
        return None;
    }
    if !resolve_portable_exe_path(platform, env).is_empty() {
        return None;
    }
    let raw = exec_path.trim();
    if raw.is_empty() || raw.contains('\0') || !raw.to_lowercase().ends_with(".exe") {
        return None;
    }
    let target_exe = normalize_target_path(raw);
    let target_dir = dirname_like(&target_exe);
    // Refuse drive roots (e.g. C:\) to prevent accidental root-level directory replacement.
    if target_dir.is_empty() || dirname_like(&target_dir) == target_dir {
        return None;
    }
    let fs_exe = normalize_target_path(raw);
    let fs_dir = dirname_like(&fs_exe);
    if fs_dir.is_empty() || dirname_like(&fs_dir) == fs_dir {
        return None;
    }
    let marker = join_like_path(&fs_dir, PORTABLE_MARKER);
    if !Path::new(&marker).exists() {
        return None;
    }
    Some(PortableUpdateTarget {
        mode: PortableMode::Dir,
        target_exe,
        target_dir,
        fs_exe,
        fs_dir,
    })
}

pub fn resolve_portable_update_target(
    platform: &str,
    env: &HashMap<String, String>,
    exec_path: &str,
) -> Option<PortableUpdateTarget> {
    if platform != "win32" {
        return None;
    }
    let exe_path = resolve_portable_exe_path(platform, env);
    if !exe_path.is_empty() {
        let raw = env
            .get("PORTABLE_EXECUTABLE_FILE")
            .map(|value| value.trim())
            .unwrap_or("");
        let fs_exe = normalize_target_path(raw);
        let target_dir = dirname_like(&exe_path);
        let fs_dir = dirname_like(&fs_exe);
        return Some(PortableUpdateTarget {
            mode: PortableMode::Exe,
            target_exe: exe_path,
            target_dir,
            fs_exe,
            fs_dir,
        });
    }
    resolve_portable_dir_target(platform, env, exec_path)
}

fn checksum_name_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(?:SHA256SUMS|WINDOWS-SHA256SUMS)\.txt$").unwrap())
}

fn sha_line_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^([a-f0-9]{64})\s+\*?(.+)$").unwrap())
}

#[derive(Debug, Clone)]
pub struct PortableAssets {
    pub asset: Option<Value>,
    pub exe_asset: Option<Value>,
    pub zip_asset: Option<Value>,
    pub checksum_asset: Option<Value>,
}

impl PortableAssets {
    fn empty() -> Self {
        Self {
            asset: None,
            exe_asset: None,
            zip_asset: None,
            checksum_asset: None,
        }
    }
}

fn asset_name(asset: &Value) -> String {
    asset
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn asset_url(asset: &Value) -> String {
    asset
        .get("browser_download_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

pub fn select_portable_asset_for_mode(assets: &[Value], mode: PortableMode) -> PortableAssets {
    let checksum_asset = assets
        .iter()
        .find(|asset| {
            checksum_name_regex().is_match(&asset_name(asset))
                && is_allowed_download_url(&asset_url(asset))
        })
        .cloned();

    if mode == PortableMode::Dir {
        let zip_candidates: Vec<&Value> = assets
            .iter()
            .filter(|asset| {
                let name = asset_name(asset);
                if !name.to_lowercase().ends_with(".zip") {
                    return false;
                }
                let lower = name.to_lowercase();
                if lower.contains("source")
                    || lower.contains("mac")
                    || lower.contains("darwin")
                    || lower.contains("linux")
                    || lower.contains("blockmap")
                {
                    return false;
                }
                is_allowed_download_url(&asset_url(asset))
            })
            .collect();
        let zip_asset = zip_candidates
            .iter()
            .find(|asset| asset_name(asset).to_lowercase().ends_with("-win-x64.zip"))
            .or_else(|| {
                zip_candidates.iter().find(|asset| {
                    let lower = asset_name(asset).to_lowercase();
                    lower.contains("便携版") || lower.contains("portable")
                })
            })
            .map(|asset| (*asset).clone());
        return PortableAssets {
            asset: zip_asset.clone(),
            exe_asset: None,
            zip_asset,
            checksum_asset,
        };
    }

    let exe_candidates: Vec<&Value> = assets
        .iter()
        .filter(|asset| {
            let name = asset_name(asset);
            if !name.to_lowercase().ends_with(".exe") {
                return false;
            }
            let lower = name.to_lowercase();
            if lower.contains("setup") || lower.contains("installer") || lower.contains("blockmap")
            {
                return false;
            }
            is_allowed_download_url(&asset_url(asset))
        })
        .collect();
    let exe_asset = exe_candidates
        .iter()
        .find(|asset| {
            let lower = asset_name(asset).to_lowercase();
            lower.contains("便携版") || lower.contains("portable")
        })
        .or_else(|| {
            exe_candidates
                .iter()
                .find(|asset| asset_name(asset).to_lowercase().ends_with("-win-x64.exe"))
        })
        .map(|asset| (*asset).clone());
    PortableAssets {
        asset: exe_asset.clone(),
        exe_asset,
        zip_asset: None,
        checksum_asset,
    }
}

pub fn select_portable_asset(assets: &Value) -> PortableAssets {
    let Some(items) = assets.as_array() else {
        return PortableAssets::empty();
    };
    select_portable_asset_for_mode(items, PortableMode::Exe)
}

fn base_name_for_match(value: &str) -> String {
    let normalized = value.trim().replace('\\', "/");
    normalized.rsplit('/').next().unwrap_or("").to_lowercase()
}

pub fn parse_sha256_for_asset(text: &str, asset_name: &str) -> String {
    let target = base_name_for_match(asset_name);
    if target.is_empty() {
        return String::new();
    }
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(captures) = sha_line_regex().captures(line) else {
            continue;
        };
        let digest = captures.get(1).map(|m| m.as_str()).unwrap_or("");
        let name = captures.get(2).map(|m| m.as_str()).unwrap_or("");
        if base_name_for_match(name) == target {
            return digest.to_lowercase();
        }
    }
    String::new()
}

pub fn has_pe_header(file_path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(file_path) else {
        return false;
    };
    let mut header = [0u8; 2];
    file.read_exact(&mut header).is_ok() && header[0] == b'M' && header[1] == b'Z'
}

pub fn has_zip_header(file_path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(file_path) else {
        return false;
    };
    let mut header = [0u8; 4];
    file.read_exact(&mut header).is_ok() && header == [0x50, 0x4b, 0x03, 0x04]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntryListing {
    pub zip64: bool,
    pub entries: Vec<String>,
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

pub fn read_zip_entry_names(file_path: &Path) -> Option<ZipEntryListing> {
    let mut file = fs::File::open(file_path).ok()?;
    let stat_size = file.metadata().ok()?.len();
    if stat_size < 22 {
        return None;
    }
    let tail_len = stat_size.min(65557) as usize;
    file.seek(SeekFrom::Start(stat_size - tail_len as u64))
        .ok()?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail).ok()?;
    let mut eocd_pos: Option<usize> = None;
    if tail_len >= 22 {
        for i in (0..=tail_len - 22).rev() {
            let signature = read_u32_le(&tail, i)?;
            if signature == 0x0605_4b50 {
                let comment_len = read_u16_le(&tail, i + 20)? as usize;
                if i + 22 + comment_len == tail_len {
                    eocd_pos = Some(i);
                    break;
                }
            }
        }
    }
    let eocd_pos = eocd_pos?;
    let total_entries = read_u16_le(&tail, eocd_pos + 10)?;
    let cd_size = read_u32_le(&tail, eocd_pos + 12)?;
    let cd_offset = read_u32_le(&tail, eocd_pos + 16)?;
    if total_entries == 0xffff || cd_size == 0xffff_ffff || cd_offset == 0xffff_ffff {
        return Some(ZipEntryListing {
            zip64: true,
            entries: Vec::new(),
        });
    }
    if cd_size == 0
        || cd_size as usize > 32 * 1024 * 1024
        || (cd_offset as u64) + (cd_size as u64) > stat_size
    {
        return None;
    }
    file.seek(SeekFrom::Start(cd_offset as u64)).ok()?;
    let mut cd = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd).ok()?;
    let mut entries = Vec::new();
    let mut pos = 0usize;
    while pos + 46 <= cd.len() {
        if read_u32_le(&cd, pos)? != 0x0201_4b50 {
            return None;
        }
        let name_len = read_u16_le(&cd, pos + 28)? as usize;
        let extra_len = read_u16_le(&cd, pos + 30)? as usize;
        let comment_len = read_u16_le(&cd, pos + 32)? as usize;
        let end = pos + 46 + name_len + extra_len + comment_len;
        if end > cd.len() {
            return None;
        }
        entries.push(String::from_utf8_lossy(&cd[pos + 46..pos + 46 + name_len]).to_string());
        pos = end;
    }
    if pos != cd.len() {
        return None;
    }
    Some(ZipEntryListing {
        zip64: false,
        entries,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortableZipCheck {
    pub ok: bool,
    pub reason: String,
    pub zip64: bool,
    pub exe_name: String,
}

fn zip_check_fail(reason: &str) -> PortableZipCheck {
    PortableZipCheck {
        ok: false,
        reason: reason.to_string(),
        zip64: false,
        exe_name: String::new(),
    }
}

fn is_ignored_root_exe(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("uninstall") || lower.contains("setup") || lower.ends_with("-win-x64.exe")
}

pub fn validate_portable_dir_zip(file_path: &Path) -> PortableZipCheck {
    if !has_zip_header(file_path) {
        return zip_check_fail("invalid_zip");
    }
    let Some(parsed) = read_zip_entry_names(file_path) else {
        return zip_check_fail("invalid_zip");
    };
    if parsed.zip64 {
        return PortableZipCheck {
            ok: true,
            reason: String::new(),
            zip64: true,
            exe_name: String::new(),
        };
    }
    struct NormalizedEntry {
        is_dir: bool,
        parts: Vec<String>,
    }
    let mut normalized: Vec<NormalizedEntry> = Vec::new();
    for raw in &parsed.entries {
        let clean = raw.replace('\\', "/");
        if clean.is_empty() {
            continue;
        }
        if clean.starts_with('/') || clean.contains(':') || clean.contains('\0') {
            return zip_check_fail("unsafe_entry");
        }
        let parts: Vec<String> = clean
            .split('/')
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect();
        if parts.iter().any(|part| part == "..") {
            return zip_check_fail("unsafe_entry");
        }
        if !parts.is_empty() {
            normalized.push(NormalizedEntry {
                is_dir: clean.ends_with('/'),
                parts,
            });
        }
    }
    if normalized.is_empty() {
        return zip_check_fail("empty_zip");
    }
    let first_segments: HashSet<&str> = normalized
        .iter()
        .map(|item| item.parts[0].as_str())
        .collect();
    let strip_top_folder =
        first_segments.len() == 1 && normalized.iter().any(|item| item.parts.len() > 1);
    let mut rel_files: HashSet<String> = HashSet::new();
    let mut root_exes: Vec<String> = Vec::new();
    for item in &normalized {
        let rel_parts: &[String] = if strip_top_folder {
            &item.parts[1..]
        } else {
            &item.parts[..]
        };
        if rel_parts.is_empty() || item.is_dir {
            continue;
        }
        let rel_path = rel_parts.join("/").to_lowercase();
        if !rel_files.insert(rel_path) {
            return zip_check_fail("duplicate_entry");
        }
        if rel_parts.len() == 1 {
            let name = &rel_parts[0];
            if name.to_lowercase().ends_with(".exe") && !is_ignored_root_exe(name) {
                root_exes.push(name.clone());
            }
        }
    }
    // Both Electron (resources/app.asar) and Rust directory portable layouts
    // are accepted: a unique root executable plus portable.marker is enough.
    if !rel_files.contains(&PORTABLE_MARKER.to_lowercase()) || root_exes.len() != 1 {
        return zip_check_fail("not_directory_portable");
    }
    PortableZipCheck {
        ok: true,
        reason: String::new(),
        zip64: false,
        exe_name: root_exes.remove(0),
    }
}

pub fn build_windows_replace_script() -> String {
    [
        r#"$ErrorActionPreference = 'Stop'"#,
        r#"$oldPid = [int]$env:HG_OLD_PID"#,
        r#"$parentPid = 0"#,
        r#"if ($env:HG_PARENT_PID -match "^\d+$") { $parentPid = [int]$env:HG_PARENT_PID }"#,
        r#"$target = $env:HG_TARGET_EXE"#,
        r#"$staged = $env:HG_STAGED_EXE"#,
        r#"$backup = $env:HG_BACKUP_EXE"#,
        r#"$relaunch = $env:HG_RELAUNCH"#,
        r#"$scriptSelf = $MyInvocation.MyCommand.Path"#,
        r#"$targetDir = Split-Path -Parent $target"#,
        r#"$targetNorm = if ($target) { $target.ToLowerInvariant() } else { "" }"#,
        r#"try {"#,
        r#"  for ($i = 0; $i -lt 300; $i++) {"#,
        r#"    if (-not (Get-Process -Id $oldPid -ErrorAction SilentlyContinue)) { break }"#,
        r#"    Start-Sleep -Milliseconds 200"#,
        r#"  }"#,
        r#"  if (Get-Process -Id $oldPid -ErrorAction SilentlyContinue) { exit 1 }"#,
        r#"  if ($parentPid -gt 0 -and $parentPid -ne $oldPid) {"#,
        r#"    for ($i = 0; $i -lt 300; $i++) {"#,
        r#"      $p = Get-Process -Id $parentPid -ErrorAction SilentlyContinue"#,
        r#"      if (-not $p) { break }"#,
        r#"      $pPath = """#,
        r#"      try { $pPath = $p.Path } catch {}"#,
        r#"      if ($pPath -and $targetNorm -and $pPath.ToLowerInvariant() -ne $targetNorm) { break }"#,
        r#"      Start-Sleep -Milliseconds 200"#,
        r#"    }"#,
        r#"  }"#,
        r#"  if ($targetNorm) {"#,
        r#"    for ($i = 0; $i -lt 300; $i++) {"#,
        r#"      $holding = @(Get-Process -ErrorAction SilentlyContinue | Where-Object {"#,
        r#"        try { $_.Path -and $_.Path.ToLowerInvariant() -eq $targetNorm } catch { $false }"#,
        r#"      })"#,
        r#"      if ($holding.Count -eq 0) { break }"#,
        r#"      Start-Sleep -Milliseconds 200"#,
        r#"    }"#,
        r#"  }"#,
        r#"  if (-not (Test-Path -LiteralPath $staged)) { exit 1 }"#,
        r#"  if (Test-Path -LiteralPath $backup) { Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue }"#,
        r#"  $movedOriginal = $false"#,
        r#"  try {"#,
        r#"    if (Test-Path -LiteralPath $target) {"#,
        r#"      $backupOk = $false"#,
        r#"      for ($r = 0; $r -lt 180; $r++) {"#,
        r#"        try {"#,
        r#"          Move-Item -LiteralPath $target -Destination $backup -Force"#,
        r#"          $backupOk = $true"#,
        r#"          break"#,
        r#"        } catch {"#,
        r#"          Start-Sleep -Milliseconds 250"#,
        r#"        }"#,
        r#"      }"#,
        r#"      if (-not $backupOk) { throw "Failed to move original portable exe" }"#,
        r#"      $movedOriginal = $true"#,
        r#"    }"#,
        r#"    $replaceOk = $false"#,
        r#"    for ($r = 0; $r -lt 180; $r++) {"#,
        r#"      try {"#,
        r#"        Move-Item -LiteralPath $staged -Destination $target -Force"#,
        r#"        $replaceOk = $true"#,
        r#"        break"#,
        r#"      } catch {"#,
        r#"        try {"#,
        r#"          Copy-Item -LiteralPath $staged -Destination $target -Force"#,
        r#"          Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue"#,
        r#"          $replaceOk = $true"#,
        r#"          break"#,
        r#"        } catch {"#,
        r#"          Start-Sleep -Milliseconds 250"#,
        r#"        }"#,
        r#"      }"#,
        r#"    }"#,
        r#"    if (-not $replaceOk) { throw "Failed to place new portable exe" }"#,
        r#"  } catch {"#,
        r#"    if ($movedOriginal -and (Test-Path -LiteralPath $backup) -and -not (Test-Path -LiteralPath $target)) {"#,
        r#"      try { Move-Item -LiteralPath $backup -Destination $target -Force } catch {}"#,
        r#"    }"#,
        r#"    exit 1"#,
        r#"  }"#,
        r#"  if (Test-Path -LiteralPath $backup) {"#,
        r#"    for ($r = 0; $r -lt 10; $r++) {"#,
        r#"      try {"#,
        r#"        Remove-Item -LiteralPath $backup -Force -ErrorAction Stop"#,
        r#"        break"#,
        r#"      } catch {"#,
        r#"        Start-Sleep -Milliseconds 250"#,
        r#"      }"#,
        r#"    }"#,
        r#"  }"#,
        r#"  if ($relaunch -eq '1') {"#,
        r#"    Remove-Item Env:PORTABLE_EXECUTABLE_FILE -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:PORTABLE_EXECUTABLE_DIR -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:PORTABLE_EXECUTABLE_APP_FILENAME -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:ELECTRON_RUN_AS_NODE -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:NODE_OPTIONS -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:HG_OLD_PID -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:HG_PARENT_PID -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:HG_TARGET_EXE -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:HG_TARGET_DIR -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:HG_STAGED_EXE -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:HG_BACKUP_EXE -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:HG_RELAUNCH -ErrorAction SilentlyContinue"#,
        r#"    Start-Sleep -Milliseconds 500"#,
        r#"    try {"#,
        r#"      Start-Process -FilePath $target -WorkingDirectory $targetDir"#,
        r#"    } catch {"#,
        r#"      try {"#,
        r#"        Start-Process -FilePath "explorer.exe" -ArgumentList @($target)"#,
        r#"      } catch {"#,
        r#"        try { Start-Process -FilePath "cmd.exe" -ArgumentList @("/c", "start", "", "/D", $targetDir, $target) -WindowStyle Hidden } catch {}"#,
        r#"      }"#,
        r#"    }"#,
        r#"  }"#,
        r#"} finally {"#,
        r#"  if ($scriptSelf -and (Test-Path -LiteralPath $scriptSelf)) {"#,
        r#"    Remove-Item -LiteralPath $scriptSelf -Force -ErrorAction SilentlyContinue"#,
        r#"  }"#,
        r#"}"#,
        "",
    ]
    .join("\r\n")
}

pub fn build_windows_replace_cmd_script() -> String {
    [
        r#"@echo off"#,
        r#"setlocal EnableExtensions"#,
        r#"set /a WAIT_COUNT=0"#,
        r#":wait_old"#,
        r#"tasklist /FI "PID eq %HG_OLD_PID%" 2>nul | find "%HG_OLD_PID%" >nul"#,
        r#"if not errorlevel 1 ("#,
        r#"  set /a WAIT_COUNT+=1"#,
        r#"  if %WAIT_COUNT% GEQ 60 goto cleanup"#,
        r#"  ping -n 2 127.0.0.1 >nul"#,
        r#"  goto wait_old"#,
        r#")"#,
        r#"if not defined HG_PARENT_PID goto wait_done"#,
        r#"if "%HG_PARENT_PID%"=="0" goto wait_done"#,
        r#"if "%HG_PARENT_PID%"=="%HG_OLD_PID%" goto wait_done"#,
        r#"set /a WAIT_PARENT=0"#,
        r#":wait_parent"#,
        r#"tasklist /FI "PID eq %HG_PARENT_PID%" 2>nul | find "%HG_PARENT_PID%" >nul"#,
        r#"if not errorlevel 1 ("#,
        r#"  set /a WAIT_PARENT+=1"#,
        r#"  if %WAIT_PARENT% GEQ 45 goto wait_done"#,
        r#"  ping -n 2 127.0.0.1 >nul"#,
        r#"  goto wait_parent"#,
        r#")"#,
        r#":wait_done"#,
        r#"if not exist "%HG_STAGED_EXE%" goto cleanup"#,
        r#"if exist "%HG_BACKUP_EXE%" del /f /q "%HG_BACKUP_EXE%" >nul 2>nul"#,
        r#"set MOVED_OLD=0"#,
        r#"if not exist "%HG_TARGET_EXE%" goto move_new"#,
        r#"set /a TRY_OLD=0"#,
        r#":move_old"#,
        r#"move /y "%HG_TARGET_EXE%" "%HG_BACKUP_EXE%" >nul 2>nul"#,
        r#"if not errorlevel 1 ("#,
        r#"  set MOVED_OLD=1"#,
        r#"  goto move_new"#,
        r#")"#,
        r#"set /a TRY_OLD+=1"#,
        r#"if %TRY_OLD% GEQ 45 goto cleanup"#,
        r#"ping -n 2 127.0.0.1 >nul"#,
        r#"goto move_old"#,
        r#":move_new"#,
        r#"set /a TRY_NEW=0"#,
        r#":move_new_loop"#,
        r#"move /y "%HG_STAGED_EXE%" "%HG_TARGET_EXE%" >nul 2>nul"#,
        r#"if not errorlevel 1 goto replaced"#,
        r#"copy /y "%HG_STAGED_EXE%" "%HG_TARGET_EXE%" >nul 2>nul"#,
        r#"if not errorlevel 1 ("#,
        r#"  del /f /q "%HG_STAGED_EXE%" >nul 2>nul"#,
        r#"  goto replaced"#,
        r#")"#,
        r#"set /a TRY_NEW+=1"#,
        r#"if %TRY_NEW% GEQ 45 goto rollback"#,
        r#"ping -n 2 127.0.0.1 >nul"#,
        r#"goto move_new_loop"#,
        r#":rollback"#,
        r#"if "%MOVED_OLD%"=="1" if exist "%HG_BACKUP_EXE%" if not exist "%HG_TARGET_EXE%" move /y "%HG_BACKUP_EXE%" "%HG_TARGET_EXE%" >nul 2>nul"#,
        r#"goto cleanup"#,
        r#":replaced"#,
        r#"if exist "%HG_BACKUP_EXE%" del /f /q "%HG_BACKUP_EXE%" >nul 2>nul"#,
        r#"if not "%HG_RELAUNCH%"=="1" goto cleanup"#,
        r#"set "PORTABLE_EXECUTABLE_FILE=""#,
        r#"set "PORTABLE_EXECUTABLE_DIR=""#,
        r#"set "PORTABLE_EXECUTABLE_APP_FILENAME=""#,
        r#"set "ELECTRON_RUN_AS_NODE=""#,
        r#"set "NODE_OPTIONS=""#,
        r#"ping -n 2 127.0.0.1 >nul"#,
        r#"start "" /D "%HG_TARGET_DIR%" "%HG_TARGET_EXE%""#,
        r#":cleanup"#,
        r#"del /f /q "%~f0" >nul 2>nul"#,
        "",
    ]
    .join("\r\n")
}

pub fn build_windows_dir_replace_script() -> String {
    [
        r#"$ErrorActionPreference = 'Stop'"#,
        r#"$oldPid = [int]$env:HG_OLD_PID"#,
        r#"$targetDir = $env:HG_TARGET_DIR"#,
        r#"$targetExe = $env:HG_TARGET_EXE"#,
        r#"$stagedZip = $env:HG_STAGED_ZIP"#,
        r#"$extractDir = $env:HG_EXTRACT_DIR"#,
        r#"$backupDir = $env:HG_BACKUP_DIR"#,
        r#"$relaunch = $env:HG_RELAUNCH"#,
        r#"$scriptSelf = $MyInvocation.MyCommand.Path"#,
        r#"$targetExeName = if ($targetExe) { Split-Path -Leaf $targetExe } else { "" }"#,
        r#"$targetDirFull = if ($targetDir) { [System.IO.Path]::GetFullPath($targetDir).TrimEnd("\") } else { "" }"#,
        r#"$targetDirPrefix = if ($targetDirFull) { ($targetDirFull + "\").ToLowerInvariant() } else { "" }"#,
        r#"function Remove-PathRetry([string]$p, [int]$retries = 10) {"#,
        r#"  if (-not $p -or -not (Test-Path -LiteralPath $p)) { return }"#,
        r#"  for ($r = 0; $r -lt $retries; $r++) {"#,
        r#"    try { Remove-Item -LiteralPath $p -Recurse -Force -ErrorAction Stop; return }"#,
        r#"    catch { Start-Sleep -Milliseconds 250 }"#,
        r#"  }"#,
        r#"}"#,
        r#"function Move-PathRetry([string]$src, [string]$dst, [int]$retries = 180, [bool]$allowCopy = $false) {"#,
        r#"  for ($r = 0; $r -lt $retries; $r++) {"#,
        r#"    try {"#,
        r#"      Move-Item -LiteralPath $src -Destination $dst -Force -ErrorAction Stop"#,
        r#"      return"#,
        r#"    } catch {"#,
        r#"      if ($allowCopy) {"#,
        r#"        try {"#,
        r#"          if (Test-Path -LiteralPath $dst) { Remove-Item -LiteralPath $dst -Recurse -Force -ErrorAction SilentlyContinue }"#,
        r#"          Copy-Item -LiteralPath $src -Destination $dst -Recurse -Force -ErrorAction Stop"#,
        r#"          Remove-Item -LiteralPath $src -Recurse -Force -ErrorAction SilentlyContinue"#,
        r#"          return"#,
        r#"        } catch {}"#,
        r#"      }"#,
        r#"      Start-Sleep -Milliseconds 250"#,
        r#"    }"#,
        r#"  }"#,
        r#"  throw "Failed to move $src -> $dst""#,
        r#"}"#,
        r#"try {"#,
        r#"  for ($i = 0; $i -lt 300; $i++) {"#,
        r#"    if (-not (Get-Process -Id $oldPid -ErrorAction SilentlyContinue)) { break }"#,
        r#"    Start-Sleep -Milliseconds 200"#,
        r#"  }"#,
        r#"  if (Get-Process -Id $oldPid -ErrorAction SilentlyContinue) { exit 1 }"#,
        r#"  if ($targetDirPrefix) {"#,
        r#"    for ($i = 0; $i -lt 150; $i++) {"#,
        r#"      $holding = @(Get-Process -ErrorAction SilentlyContinue | Where-Object {"#,
        r#"        try { $_.Path -and $_.Path.ToLowerInvariant().StartsWith($targetDirPrefix) } catch { $false }"#,
        r#"      })"#,
        r#"      if ($holding.Count -eq 0) { break }"#,
        r#"      Start-Sleep -Milliseconds 200"#,
        r#"    }"#,
        r#"  }"#,
        r#"  if (-not $targetDirFull -or -not (Test-Path -LiteralPath $targetDirFull -PathType Container)) { exit 1 }"#,
        r#"  if (-not $stagedZip -or -not (Test-Path -LiteralPath $stagedZip -PathType Leaf)) { exit 1 }"#,
        r#"  Remove-PathRetry $extractDir 5"#,
        r#"  Remove-PathRetry $backupDir 5"#,
        r#"  [System.IO.Directory]::CreateDirectory($extractDir) | Out-Null"#,
        r#"  Add-Type -AssemblyName System.IO.Compression.FileSystem"#,
        r#"  $extractFull = [System.IO.Path]::GetFullPath($extractDir).TrimEnd("\")"#,
        r#"  $extractPrefix = $extractFull + "\""#,
        r#"  $archive = [System.IO.Compression.ZipFile]::OpenRead($stagedZip)"#,
        r#"  try {"#,
        r#"    foreach ($entry in $archive.Entries) {"#,
        r#"      $rawName = ($entry.FullName -replace "/", "\").TrimStart("\")"#,
        r#"      if (-not $rawName) { continue }"#,
        r#"      if ($rawName.Contains(":")) { throw "Invalid zip entry path" }"#,
        r#"      $destPath = [System.IO.Path]::GetFullPath((Join-Path $extractFull $rawName))"#,
        r#"      $isDirEntry = [string]::IsNullOrEmpty($entry.Name) -or $rawName.EndsWith("\")"#,
        r#"      if ($isDirEntry -and $destPath.TrimEnd("\").Equals($extractFull, [System.StringComparison]::OrdinalIgnoreCase)) { continue }"#,
        r#"      if (-not $destPath.StartsWith($extractPrefix, [System.StringComparison]::OrdinalIgnoreCase)) {"#,
        r#"        throw "Zip entry escapes extract directory""#,
        r#"      }"#,
        r#"      if ($isDirEntry) {"#,
        r#"        [System.IO.Directory]::CreateDirectory($destPath) | Out-Null"#,
        r#"      } else {"#,
        r#"        $destParent = [System.IO.Path]::GetDirectoryName($destPath)"#,
        r#"        if ($destParent) { [System.IO.Directory]::CreateDirectory($destParent) | Out-Null }"#,
        r#"        [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $destPath, $true)"#,
        r#"      }"#,
        r#"    }"#,
        r#"  } finally {"#,
        r#"    $archive.Dispose()"#,
        r#"  }"#,
        r#"  $topEntries = @(Get-ChildItem -LiteralPath $extractDir -Force)"#,
        r#"  if ($topEntries.Count -eq 1 -and $topEntries[0].PSIsContainer) {"#,
        r#"    $payloadDir = $topEntries[0].FullName"#,
        r#"  } else {"#,
        r#"    $payloadDir = $extractDir"#,
        r#"  }"#,
        r#"  $markerInPayload = Join-Path $payloadDir "portable.marker""#,
        r#"  $asarInPayload = Join-Path $payloadDir "resources\app.asar""#,
        r#"  if (-not (Test-Path -LiteralPath $markerInPayload -PathType Leaf)) { throw "Update package is not a directory portable build (missing portable.marker)" }"#,
        r#"  $payloadDataDir = Join-Path $payloadDir "data""#,
        r#"  if (Test-Path -LiteralPath $payloadDataDir) { Remove-PathRetry $payloadDataDir 5 }"#,
        r#"  $newExePath = """#,
        r#"  if ($targetExeName -and (Test-Path -LiteralPath (Join-Path $payloadDir $targetExeName) -PathType Leaf)) {"#,
        r#"    $newExePath = Join-Path $payloadDir $targetExeName"#,
        r#"  } else {"#,
        r#"    $exes = @(Get-ChildItem -LiteralPath $payloadDir -File -Filter "*.exe" | Where-Object { $_.Name -notmatch "(?i)(uninstall|setup|-win-x64\.exe$)" })"#,
        r#"    if ($exes.Count -ne 1) { throw "Update package does not contain a unique main executable" }"#,
        r#"    $newExePath = $exes[0].FullName"#,
        r#"  }"#,
        r#"  $fs = [System.IO.File]::OpenRead($newExePath)"#,
        r#"  try {"#,
        r#"    $b0 = $fs.ReadByte()"#,
        r#"    $b1 = $fs.ReadByte()"#,
        r#"    if ($b0 -ne 0x4D -or $b1 -ne 0x5A) { throw "Invalid PE executable in update package" }"#,
        r#"  } finally {"#,
        r#"    $fs.Dispose()"#,
        r#"  }"#,
        r#"  $launchExe = if ($targetExe) { $targetExe } else { Join-Path $targetDirFull (Split-Path -Leaf $newExePath) }"#,
        r#"  if ($targetExeName -and ((Split-Path -Leaf $newExePath).ToLowerInvariant() -ne $targetExeName.ToLowerInvariant())) {"#,
        r#"    Rename-Item -LiteralPath $newExePath -NewName $targetExeName -Force"#,
        r#"  }"#,
        r#"  [System.IO.Directory]::CreateDirectory($backupDir) | Out-Null"#,
        r#"  $backedUp = New-Object System.Collections.Generic.List[string]"#,
        r#"  $placed = New-Object System.Collections.Generic.List[string]"#,
        r#"  try {"#,
        r#"    $payloadItems = @(Get-ChildItem -LiteralPath $payloadDir -Force)"#,
        r#"    foreach ($item in $payloadItems) {"#,
        r#"      $name = $item.Name"#,
        r#"      if ($name.Equals("data", [System.StringComparison]::OrdinalIgnoreCase)) { continue }"#,
        r#"      if ($name -match "(?i)^\.hongguo-update-") { continue }"#,
        r#"      $dest = Join-Path $targetDirFull $name"#,
        r#"      $bak = Join-Path $backupDir $name"#,
        r#"      if (Test-Path -LiteralPath $dest) {"#,
        r#"        Move-PathRetry $dest $bak 180 $false"#,
        r#"        $backedUp.Add($name)"#,
        r#"      }"#,
        r#"      $placed.Add($name)"#,
        r#"      Move-PathRetry $item.FullName $dest 180 $true"#,
        r#"    }"#,
        r#"  } catch {"#,
        r#"    for ($i = $placed.Count - 1; $i -ge 0; $i--) {"#,
        r#"      $name = $placed[$i]"#,
        r#"      if ($name.Equals("data", [System.StringComparison]::OrdinalIgnoreCase)) { continue }"#,
        r#"      Remove-PathRetry (Join-Path $targetDirFull $name) 10"#,
        r#"    }"#,
        r#"    for ($i = $backedUp.Count - 1; $i -ge 0; $i--) {"#,
        r#"      $name = $backedUp[$i]"#,
        r#"      $bak = Join-Path $backupDir $name"#,
        r#"      $dest = Join-Path $targetDirFull $name"#,
        r#"      if (Test-Path -LiteralPath $bak) {"#,
        r#"        if (Test-Path -LiteralPath $dest) { Remove-PathRetry $dest 10 }"#,
        r#"        if (-not (Test-Path -LiteralPath $dest)) {"#,
        r#"          try { Move-PathRetry $bak $dest 30 $true } catch {}"#,
        r#"        }"#,
        r#"      }"#,
        r#"    }"#,
        r#"    Remove-PathRetry $extractDir 5"#,
        r#"    exit 1"#,
        r#"  }"#,
        r#"  Remove-PathRetry $backupDir 10"#,
        r#"  Remove-PathRetry $extractDir 10"#,
        r#"  Remove-PathRetry $stagedZip 10"#,
        r#"  if ($relaunch -eq '1') {"#,
        r#"    Remove-Item Env:PORTABLE_EXECUTABLE_FILE -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:PORTABLE_EXECUTABLE_DIR -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:PORTABLE_EXECUTABLE_APP_FILENAME -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:ELECTRON_RUN_AS_NODE -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:NODE_OPTIONS -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:HG_OLD_PID -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:HG_PARENT_PID -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:HG_TARGET_EXE -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:HG_TARGET_DIR -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:HG_STAGED_ZIP -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:HG_EXTRACT_DIR -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:HG_BACKUP_DIR -ErrorAction SilentlyContinue"#,
        r#"    Remove-Item Env:HG_RELAUNCH -ErrorAction SilentlyContinue"#,
        r#"    Start-Sleep -Milliseconds 500"#,
        r#"    try {"#,
        r#"      Start-Process -FilePath $launchExe -WorkingDirectory $targetDirFull"#,
        r#"    } catch {"#,
        r#"      try {"#,
        r#"        Start-Process -FilePath "explorer.exe" -ArgumentList @($launchExe)"#,
        r#"      } catch {"#,
        r#"        try { Start-Process -FilePath "cmd.exe" -ArgumentList @("/c", "start", "", "/D", $targetDirFull, $launchExe) -WindowStyle Hidden } catch {}"#,
        r#"      }"#,
        r#"    }"#,
        r#"  }"#,
        r#"} catch {"#,
        r#"  Remove-PathRetry $extractDir 5"#,
        r#"  exit 1"#,
        r#"} finally {"#,
        r#"  if ($scriptSelf -and (Test-Path -LiteralPath $scriptSelf)) {"#,
        r#"    Remove-Item -LiteralPath $scriptSelf -Force -ErrorAction SilentlyContinue"#,
        r#"  }"#,
        r#"}"#,
        "",
    ]
    .join("\r\n")
}

pub fn build_windows_dir_replace_cmd_script() -> String {
    [
        r#"@echo off"#,
        r#"setlocal EnableExtensions DisableDelayedExpansion"#,
        r#"set /a WAIT_COUNT=0"#,
        r#":wait_old"#,
        r#"tasklist /FI "PID eq %HG_OLD_PID%" 2>nul | find "%HG_OLD_PID%" >nul"#,
        r#"if not errorlevel 1 ("#,
        r#"  set /a WAIT_COUNT+=1"#,
        r#"  if %WAIT_COUNT% GEQ 60 goto cleanup"#,
        r#"  ping -n 2 127.0.0.1 >nul"#,
        r#"  goto wait_old"#,
        r#")"#,
        r#"if not exist "%HG_STAGED_ZIP%" goto cleanup"#,
        r#"if not exist "%HG_TARGET_DIR%" goto cleanup"#,
        r#"set "TAR_EXE=%SystemRoot%\System32\tar.exe""#,
        r#"if not exist "%TAR_EXE%" goto cleanup"#,
        r#"if exist "%HG_EXTRACT_DIR%" rd /s /q "%HG_EXTRACT_DIR%" >nul 2>nul"#,
        r#"if exist "%HG_BACKUP_DIR%" rd /s /q "%HG_BACKUP_DIR%" >nul 2>nul"#,
        r#"mkdir "%HG_EXTRACT_DIR%" >nul 2>nul"#,
        r#""%TAR_EXE%" -xf "%HG_STAGED_ZIP%" -C "%HG_EXTRACT_DIR%" >nul 2>nul"#,
        r#"if errorlevel 1 goto fail_clean"#,
        r#"set "PAYLOAD_DIR=%HG_EXTRACT_DIR%""#,
        r#"set /a TOP_COUNT=0"#,
        r#"set "ONLY_DIR=""#,
        r#"for /f "delims=" %%I in ('dir /b "%HG_EXTRACT_DIR%"') do call :scan_top "%%I""#,
        r#"if "%TOP_COUNT%"=="1" if defined ONLY_DIR set "PAYLOAD_DIR=%ONLY_DIR%""#,
        r#"if not exist "%PAYLOAD_DIR%\portable.marker" goto fail_clean"#,
        r#"if exist "%PAYLOAD_DIR%\data" rd /s /q "%PAYLOAD_DIR%\data" >nul 2>nul"#,
        r#"for %%E in ("%HG_TARGET_EXE%") do set "TARGET_EXE_NAME=%%~nxE""#,
        r#"if defined TARGET_EXE_NAME if not exist "%PAYLOAD_DIR%\%TARGET_EXE_NAME%" ("#,
        r#"  set /a EXE_COUNT=0"#,
        r#"  set "NEW_EXE_NAME=""#,
        r#"  for /f "delims=" %%E in ('dir /b /a-d "%PAYLOAD_DIR%\*.exe" 2^>nul') do call :scan_exe "%%E""#,
        r#"  call :maybe_rename_exe"#,
        r#")"#,
        r#"mkdir "%HG_BACKUP_DIR%" >nul 2>nul"#,
        r#"set "PLACED_LIST=%HG_EXTRACT_DIR%\.placed.list""#,
        r#"type nul > "%PLACED_LIST%""#,
        r#"set "FAILED=0""#,
        r#"for /f "delims=" %%I in ('dir /b "%PAYLOAD_DIR%"') do call :dispatch_item "%%I""#,
        r#"if not "%FAILED%"=="0" goto rollback"#,
        r#"rd /s /q "%HG_BACKUP_DIR%" >nul 2>nul"#,
        r#"rd /s /q "%HG_EXTRACT_DIR%" >nul 2>nul"#,
        r#"del /f /q "%HG_STAGED_ZIP%" >nul 2>nul"#,
        r#"if not "%HG_RELAUNCH%"=="1" goto cleanup"#,
        r#"set "PORTABLE_EXECUTABLE_FILE=""#,
        r#"set "PORTABLE_EXECUTABLE_DIR=""#,
        r#"set "PORTABLE_EXECUTABLE_APP_FILENAME=""#,
        r#"set "ELECTRON_RUN_AS_NODE=""#,
        r#"set "NODE_OPTIONS=""#,
        r#"ping -n 2 127.0.0.1 >nul"#,
        r#"start "" /D "%HG_TARGET_DIR%" "%HG_TARGET_EXE%""#,
        r#"goto cleanup"#,
        r#":scan_top"#,
        r#"set /a TOP_COUNT+=1"#,
        r#"if exist "%HG_EXTRACT_DIR%\%~1\*" set "ONLY_DIR=%HG_EXTRACT_DIR%\%~1""#,
        r#"exit /b 0"#,
        r#":scan_exe"#,
        r#"set /a EXE_COUNT+=1"#,
        r#"set "NEW_EXE_NAME=%~1""#,
        r#"exit /b 0"#,
        r#":maybe_rename_exe"#,
        r#"if "%EXE_COUNT%"=="1" if defined NEW_EXE_NAME ren "%PAYLOAD_DIR%\%NEW_EXE_NAME%" "%TARGET_EXE_NAME%" >nul 2>nul"#,
        r#"exit /b 0"#,
        r#":dispatch_item"#,
        r#"if not "%FAILED%"=="0" exit /b 0"#,
        r#"call :replace_item "%~1""#,
        r#"if errorlevel 1 set "FAILED=1""#,
        r#"exit /b 0"#,
        r#":replace_item"#,
        r#"set "ITEM=%~1""#,
        r#"if /I "%ITEM%"=="data" exit /b 0"#,
        r#"if /I "%ITEM:~0,16%"==".hongguo-update-" exit /b 0"#,
        r#"if not exist "%HG_TARGET_DIR%\%ITEM%" goto try_new_start"#,
        r#"set /a TRY_B=0"#,
        r#":try_bak_loop"#,
        r#"move /y "%HG_TARGET_DIR%\%ITEM%" "%HG_BACKUP_DIR%\%ITEM%" >nul 2>nul"#,
        r#"if not errorlevel 1 goto try_new_start"#,
        r#"set /a TRY_B+=1"#,
        r#"if %TRY_B% GEQ 45 exit /b 1"#,
        r#"ping -n 2 127.0.0.1 >nul"#,
        r#"goto try_bak_loop"#,
        r#":try_new_start"#,
        r#">>"%PLACED_LIST%" echo %ITEM%"#,
        r#"set /a TRY_N=0"#,
        r#":try_new_loop"#,
        r#"move /y "%PAYLOAD_DIR%\%ITEM%" "%HG_TARGET_DIR%\%ITEM%" >nul 2>nul"#,
        r#"if not errorlevel 1 exit /b 0"#,
        r#"set /a TRY_N+=1"#,
        r#"if %TRY_N% GEQ 45 exit /b 1"#,
        r#"ping -n 2 127.0.0.1 >nul"#,
        r#"goto try_new_loop"#,
        r#":rollback"#,
        r#"if exist "%PLACED_LIST%" ("#,
        r#"  for /f "usebackq delims=" %%I in ("%PLACED_LIST%") do call :remove_placed "%%I""#,
        r#")"#,
        r#"for /f "delims=" %%I in ('dir /b "%HG_BACKUP_DIR%" 2^>nul') do call :restore_backup "%%I""#,
        r#":fail_clean"#,
        r#"if exist "%HG_EXTRACT_DIR%" rd /s /q "%HG_EXTRACT_DIR%" >nul 2>nul"#,
        r#":cleanup"#,
        r#"del /f /q "%~f0" >nul 2>nul"#,
        r#"goto :eof"#,
        r#":remove_placed"#,
        r#"if /I "%~1"=="data" exit /b 0"#,
        r#"if exist "%HG_TARGET_DIR%\%~1" ("#,
        r#"  rd /s /q "%HG_TARGET_DIR%\%~1" >nul 2>nul"#,
        r#"  del /f /q "%HG_TARGET_DIR%\%~1" >nul 2>nul"#,
        r#")"#,
        r#"exit /b 0"#,
        r#":restore_backup"#,
        r#"if /I "%~1"=="data" exit /b 0"#,
        r#"if exist "%HG_TARGET_DIR%\%~1" ("#,
        r#"  rd /s /q "%HG_TARGET_DIR%\%~1" >nul 2>nul"#,
        r#"  del /f /q "%HG_TARGET_DIR%\%~1" >nul 2>nul"#,
        r#")"#,
        r#"move /y "%HG_BACKUP_DIR%\%~1" "%HG_TARGET_DIR%\%~1" >nul 2>nul"#,
        r#"exit /b 0"#,
        "",
    ]
    .join("\r\n")
}

/// Map portable update failures to user-facing messages distinguishing
/// permission, timeout, network/proxy and generic download/verification errors.
pub fn classify_portable_error(error: &str) -> String {
    let upper = error.to_uppercase();
    let lower = error.to_lowercase();
    let has_code = |codes: &[&str]| codes.iter().any(|code| upper.contains(code));
    if has_code(&["EACCES", "EPERM", "EROFS"])
        || lower.contains("permission denied")
        || lower.contains("read-only file system")
    {
        return "便携版所在目录没有写入权限，请移动到可写目录后重试，或前往发布页手动更新。"
            .to_string();
    }
    if has_code(&[
        "ECONNABORTED",
        "ETIMEDOUT",
        "UND_ERR_CONNECT_TIMEOUT",
        "UND_ERR_BODY_TIMEOUT",
    ]) || lower.contains("timeout")
        || lower.contains("timed out")
        || lower.contains("err_timed_out")
    {
        return "便携版更新下载超时，请检查网络或代理设置后重试。".to_string();
    }
    if has_code(&[
        "ECONNREFUSED",
        "ENOTFOUND",
        "ECONNRESET",
        "EAI_AGAIN",
        "EHOSTUNREACH",
        "ENETUNREACH",
    ]) || lower.contains("err_proxy")
        || lower.contains("err_connection")
        || lower.contains("err_name_not_resolved")
        || lower.contains("err_tunnel")
        || lower.contains("fetch failed")
        || lower.contains("dns error")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("network is unreachable")
    {
        return "便携版更新连接失败，请检查网络或代理设置后重试。".to_string();
    }
    WIN_DOWNLOAD_ERROR.to_string()
}

fn encode_uri_component(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric()
            || matches!(ch, '-' | '_' | '.' | '!' | '~' | '*' | '\'' | '(' | ')')
        {
            out.push(ch);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(unix)]
fn dir_is_writable(path: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Ok(bytes) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(bytes.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(not(unix))]
fn dir_is_writable(path: &Path) -> bool {
    fs::metadata(path)
        .map(|metadata| metadata.is_dir() && !metadata.permissions().readonly())
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
struct HiddenChild {
    child: Mutex<std::process::Child>,
}

#[cfg(target_os = "windows")]
impl SpawnedProcess for HiddenChild {
    fn is_running(&self) -> bool {
        let mut child = self.child.lock().unwrap();
        matches!(child.try_wait(), Ok(None))
    }

    fn stop(&self) {
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Spawn the PowerShell helper without flashing a console window on Windows.
#[cfg(target_os = "windows")]
fn spawn_hidden(
    program: &str,
    args: &[String],
    envs: &[(String, String)],
) -> Result<Arc<dyn SpawnedProcess>, String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let mut command = Command::new(program);
    command.args(args);
    for (key, value) in envs {
        command.env(key, value);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.creation_flags(CREATE_NO_WINDOW);
    let child = command
        .spawn()
        .map_err(|error| format!("{program}: {error}"))?;
    Ok(Arc::new(HiddenChild {
        child: Mutex::new(child),
    }))
}

fn resolve_windows_powershell(env: &HashMap<String, String>) -> String {
    let root = env
        .get("SystemRoot")
        .or_else(|| env.get("WINDIR"))
        .map(|value| value.trim())
        .unwrap_or("");
    if !root.is_empty() {
        let full = join_like_path(root, "System32\\WindowsPowerShell\\v1.0\\powershell.exe");
        if Path::new(&full).exists() {
            return full;
        }
    }
    "powershell.exe".to_string()
}

fn resolve_windows_cmd(env: &HashMap<String, String>) -> String {
    let com_spec = env
        .get("ComSpec")
        .or_else(|| env.get("COMSPEC"))
        .map(|value| value.trim())
        .unwrap_or("");
    if !com_spec.is_empty() && Path::new(com_spec).exists() {
        return com_spec.to_string();
    }
    let root = env
        .get("SystemRoot")
        .or_else(|| env.get("WINDIR"))
        .map(|value| value.trim())
        .unwrap_or("");
    if !root.is_empty() {
        let full = join_like_path(root, "System32\\cmd.exe");
        if Path::new(&full).exists() {
            return full;
        }
    }
    "cmd.exe".to_string()
}

fn stale_update_name_regexes() -> &'static [Regex; 2] {
    static RE: OnceLock<[Regex; 2]> = OnceLock::new();
    RE.get_or_init(|| {
        [
            Regex::new(r"(?i)^\.hongguo-update-\d+-\d+\.(?:part|new\.exe|new\.zip)$").unwrap(),
            Regex::new(r"(?i)^\.hongguo-update-(?:stage|backup)-\d+-\d+$").unwrap(),
        ]
    })
}

fn cleanup_path(path: &Path) {
    if path.as_os_str().is_empty() {
        return;
    }
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => {
            let _ = fs::remove_dir_all(path);
        }
        Ok(_) => {
            let _ = fs::remove_file(path);
        }
        Err(_) => {
            let _ = fs::remove_file(path);
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn cleanup_stale_update_entries(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if stale_update_name_regexes()
            .iter()
            .any(|regex| regex.is_match(&name))
        {
            cleanup_path(&entry.path());
        }
    }
}

struct WinPublicState {
    supported: bool,
    reason: String,
    status: String,
    version: Option<String>,
    percent: u64,
    error: String,
    downloaded: bool,
}

impl Default for WinPublicState {
    fn default() -> Self {
        Self {
            supported: true,
            reason: String::new(),
            status: "idle".to_string(),
            version: None,
            percent: 0,
            error: String::new(),
            downloaded: false,
        }
    }
}

impl WinPublicState {
    fn to_json(&self) -> Value {
        json!({
            "supported": self.supported,
            "reason": self.reason,
            "status": self.status,
            "version": self.version,
            "percent": self.percent,
            "error": self.error,
            "downloaded": self.downloaded,
        })
    }
}

struct WinActiveOperation {
    op_generation: u64,
    slot: Arc<WaitSlot<Value>>,
}

struct WinShared {
    state: WinPublicState,
    generation: u64,
    operation: Option<WinActiveOperation>,
    cancel_token: Option<Arc<UpdateCancellationToken>>,
    staged_file: PathBuf,
    staged_sha256: String,
    staged_mode: Option<PortableMode>,
}

pub struct WinPortableUpdaterOptions {
    pub http: Arc<dyn UpdateHttpClient>,
    pub current_version: String,
    pub is_enabled: Box<dyn Fn() -> bool + Send + Sync>,
    pub install_blocker: Box<dyn Fn() -> String + Send + Sync>,
    pub emit: Box<dyn Fn(&Value) + Send + Sync>,
    pub env: HashMap<String, String>,
    pub pid: u32,
    pub platform: String,
    pub quit_app: Arc<dyn Fn() + Send + Sync>,
    pub runner: Arc<dyn CommandRunner>,
    pub relaunch: bool,
    pub temp_dir: PathBuf,
    pub now_ms: Box<dyn Fn() -> i64 + Send + Sync>,
}

struct WinInner {
    options: WinPortableUpdaterOptions,
    exec_path: String,
    ppid: u32,
    shared: Mutex<WinShared>,
}

#[derive(Clone)]
pub struct WinPortableUpdater {
    inner: Arc<WinInner>,
}

#[derive(Default)]
struct WinDownloadFailure {
    user_message: Option<String>,
    detail: Option<String>,
    cancelled: bool,
}

impl WinDownloadFailure {
    fn user(message: impl Into<String>) -> Self {
        Self {
            user_message: Some(message.into()),
            detail: None,
            cancelled: false,
        }
    }

    fn from_error(error: impl ToString) -> Self {
        Self {
            user_message: None,
            detail: Some(error.to_string()),
            cancelled: false,
        }
    }

    fn cancelled() -> Self {
        Self {
            user_message: None,
            detail: None,
            cancelled: true,
        }
    }
}

impl WinPortableUpdater {
    pub fn new(options: WinPortableUpdaterOptions) -> Self {
        Self::new_with_context(options, default_exec_path(), 0)
    }

    pub fn new_with_exec_path(
        options: WinPortableUpdaterOptions,
        exec_path: impl Into<String>,
    ) -> Self {
        Self::new_with_context(options, exec_path.into(), 0)
    }

    pub fn new_with_context(
        options: WinPortableUpdaterOptions,
        exec_path: String,
        ppid: u32,
    ) -> Self {
        Self {
            inner: Arc::new(WinInner {
                options,
                exec_path,
                ppid,
                shared: Mutex::new(WinShared {
                    state: WinPublicState::default(),
                    generation: 0,
                    operation: None,
                    cancel_token: None,
                    staged_file: PathBuf::new(),
                    staged_sha256: String::new(),
                    staged_mode: None,
                }),
            }),
        }
    }

    pub fn get_state(&self) -> Value {
        self.inner.shared.lock().unwrap().state.to_json()
    }

    pub fn staged_info(&self) -> Value {
        let shared = self.inner.shared.lock().unwrap();
        json!({
            "stagedFile": shared.staged_file.to_string_lossy(),
            "stagedSha256": shared.staged_sha256,
            "stagedMode": shared.staged_mode.map(PortableMode::as_str).unwrap_or(""),
        })
    }

    fn emit_state(&self, state: &Value) {
        (self.inner.options.emit)(state);
    }

    fn set_state_and_emit(&self, patch: impl FnOnce(&mut WinPublicState)) -> Value {
        let value = {
            let mut shared = self.inner.shared.lock().unwrap();
            patch(&mut shared.state);
            shared.state.to_json()
        };
        self.emit_state(&value);
        value
    }

    fn make_fail(&self, error: &str) -> Value {
        json!({"success": false, "error": error, "state": self.get_state()})
    }

    fn make_success(&self) -> Value {
        json!({"success": true, "state": self.get_state()})
    }

    fn cleanup_file(path: &Path) {
        cleanup_path(path);
    }

    fn spawn_helper(
        &self,
        program: &str,
        args: &[String],
        envs: &[(String, String)],
    ) -> Result<Arc<dyn SpawnedProcess>, String> {
        #[cfg(target_os = "windows")]
        {
            spawn_hidden(program, args, envs)
        }
        #[cfg(not(target_os = "windows"))]
        {
            self.inner.options.runner.spawn(program, args, envs)
        }
    }

    fn schedule_quit(&self) {
        let quit = self.inner.options.quit_app.clone();
        let _ = std::thread::Builder::new()
            .name("hg-win-portable-quit".to_string())
            .spawn(move || quit());
    }

    fn helper_env_base(&self) -> Vec<(String, String)> {
        let mut envs: Vec<(String, String)> = self
            .inner
            .options
            .env
            .iter()
            .filter(|(key, _)| !key.starts_with("HG_"))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        envs.sort_by(|left, right| left.0.cmp(&right.0));
        envs
    }

    fn stale_download(&self, request: u64) -> bool {
        request != self.inner.shared.lock().unwrap().generation
            || !(self.inner.options.is_enabled)()
    }

    pub fn download(&self, expected_version: &str) -> Value {
        enum Action {
            Wait(Arc<WaitSlot<Value>>, Option<u64>),
            Start {
                request: u64,
                slot: Arc<WaitSlot<Value>>,
                target: PortableUpdateTarget,
                token: Arc<UpdateCancellationToken>,
                old_staged: PathBuf,
            },
        }
        loop {
            if !(self.inner.options.is_enabled)() {
                return self.make_fail(UPDATES_DISABLED);
            }
            let target = resolve_portable_update_target(
                &self.inner.options.platform,
                &self.inner.options.env,
                &self.inner.exec_path,
            );
            let action = {
                let mut shared = self.inner.shared.lock().unwrap();
                if shared.state.status == "installing" {
                    drop(shared);
                    return self.make_fail("正在安装更新。");
                }
                let Some(target) = target else {
                    drop(shared);
                    return self.make_fail("未检测到便携版启动路径，请前往发布页手动更新。");
                };
                if let Some(operation) = &shared.operation {
                    if operation.op_generation == shared.generation {
                        Action::Wait(operation.slot.clone(), None)
                    } else {
                        Action::Wait(operation.slot.clone(), Some(shared.generation))
                    }
                } else if shared.state.downloaded
                    && shared.state.version.as_deref() == Some(expected_version)
                    && shared.staged_mode == Some(target.mode)
                    && !shared.staged_file.as_os_str().is_empty()
                    && shared.staged_file.exists()
                {
                    drop(shared);
                    return self.make_success();
                } else {
                    let request = shared.generation + 1;
                    shared.generation = request;
                    let old_staged = std::mem::take(&mut shared.staged_file);
                    shared.staged_sha256.clear();
                    shared.staged_mode = None;
                    shared.state.status = "checking".to_string();
                    shared.state.version = Some(expected_version.to_string());
                    shared.state.percent = 0;
                    shared.state.error.clear();
                    shared.state.downloaded = false;
                    let slot = Arc::new(WaitSlot::new());
                    shared.operation = Some(WinActiveOperation {
                        op_generation: request,
                        slot: slot.clone(),
                    });
                    let token = Arc::new(UpdateCancellationToken::new());
                    shared.cancel_token = Some(token.clone());
                    Action::Start {
                        request,
                        slot,
                        target,
                        token,
                        old_staged,
                    }
                }
            };
            match action {
                Action::Wait(slot, queued_generation) => {
                    let previous = slot.wait();
                    if let Some(queued) = queued_generation {
                        let current = self.inner.shared.lock().unwrap().generation;
                        if current != queued {
                            return self.make_fail(UPDATE_CANCELLED);
                        }
                        continue;
                    }
                    return previous;
                }
                Action::Start {
                    request,
                    slot,
                    target,
                    token,
                    old_staged,
                } => {
                    Self::cleanup_file(&old_staged);
                    let checking = self.get_state();
                    self.emit_state(&checking);
                    let this = self.clone();
                    let slot_clone = slot.clone();
                    let expected = expected_version.to_string();
                    let spawn_target = target.clone();
                    let spawn_token = token.clone();
                    let spawned = std::thread::Builder::new()
                        .name("hg-win-portable-download".to_string())
                        .spawn(move || {
                            let result =
                                this.run_download(&expected, request, &spawn_target, spawn_token);
                            this.complete_operation(request, &slot_clone, result);
                        });
                    if spawned.is_err() {
                        let result = self.run_download(expected_version, request, &target, token);
                        self.complete_operation(request, &slot, result);
                    }
                    return slot.wait();
                }
            }
        }
    }

    fn complete_operation(&self, request: u64, slot: &Arc<WaitSlot<Value>>, result: Value) {
        {
            let mut shared = self.inner.shared.lock().unwrap();
            if shared
                .operation
                .as_ref()
                .map(|operation| operation.op_generation)
                == Some(request)
            {
                shared.operation = None;
            }
            shared.cancel_token = None;
        }
        slot.set(result);
    }

    pub fn cancel(&self) -> Value {
        let (token, staged) = {
            let mut shared = self.inner.shared.lock().unwrap();
            shared.generation += 1;
            let token = shared.cancel_token.take();
            let staged = std::mem::take(&mut shared.staged_file);
            shared.staged_sha256.clear();
            shared.staged_mode = None;
            shared.state.status = "idle".to_string();
            shared.state.version = None;
            shared.state.percent = 0;
            shared.state.error.clear();
            shared.state.downloaded = false;
            (token, staged)
        };
        if let Some(token) = token {
            token.cancel();
        }
        Self::cleanup_file(&staged);
        let state = self.get_state();
        self.emit_state(&state);
        json!({"success": true, "state": state})
    }

    fn run_download(
        &self,
        expected_version: &str,
        request: u64,
        target: &PortableUpdateTarget,
        token: Arc<UpdateCancellationToken>,
    ) -> Value {
        let mut part_path: Option<PathBuf> = None;
        let outcome = (|| -> Result<(), WinDownloadFailure> {
            let stripped = expected_version
                .strip_prefix('v')
                .or_else(|| expected_version.strip_prefix('V'))
                .unwrap_or(expected_version);
            let tag = format!("v{stripped}");
            let mut release_request = UpdateHttpRequest::get(&format!(
                "{RELEASE_TAG_API_BASE}/{}",
                encode_uri_component(&tag)
            ));
            release_request.timeout_ms = 15_000;
            release_request.max_redirects = 5;
            release_request.max_bytes = 4 * 1024 * 1024;
            release_request.headers.insert(
                "Accept".to_string(),
                "application/vnd.github+json".to_string(),
            );
            release_request.headers.insert(
                "User-Agent".to_string(),
                WIN_DOWNLOAD_USER_AGENT.to_string(),
            );
            let mut response = self
                .inner
                .options
                .http
                .get(&release_request)
                .map_err(WinDownloadFailure::from_error)?;
            if response.status == 404 {
                let mut latest = UpdateHttpRequest::get(RELEASE_LATEST_API);
                latest.timeout_ms = 15_000;
                latest.max_redirects = 5;
                latest.max_bytes = 4 * 1024 * 1024;
                latest.headers = release_request.headers.clone();
                response = self
                    .inner
                    .options
                    .http
                    .get(&latest)
                    .map_err(WinDownloadFailure::from_error)?;
            }
            if !(200..300).contains(&response.status) {
                return Err(WinDownloadFailure::default());
            }
            let data = parse_json_or_string(&response.body);
            if self.stale_download(request) {
                return Err(WinDownloadFailure::cancelled());
            }
            let release = available_release(Some(&data), &self.inner.options.current_version);
            if release
                .as_ref()
                .map(|release| release.version == expected_version)
                .unwrap_or(false)
                == false
            {
                return Err(WinDownloadFailure::user("新版信息已变化，请重新检查更新。"));
            }
            let assets: Vec<Value> = data
                .get("assets")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let selected = select_portable_asset_for_mode(&assets, target.mode);
            let (Some(asset), Some(checksum_asset)) = (selected.asset, selected.checksum_asset)
            else {
                let message = if target.mode == PortableMode::Dir {
                    "发布页未找到对应的 Windows 便携版 ZIP 或校验文件，请前往发布页手动下载。"
                } else {
                    "发布页未找到对应的 Windows 便携版或校验文件，请前往发布页手动下载。"
                };
                return Err(WinDownloadFailure::user(message));
            };
            let asset_name_value = asset_name(&asset);
            let asset_url_value = asset_url(&asset);
            let checksum_url = asset_url(&checksum_asset);
            let asset_size = asset.get("size").and_then(Value::as_u64).unwrap_or(0);
            let mut checksum_request = UpdateHttpRequest::get(&checksum_url);
            checksum_request.timeout_ms = 15_000;
            checksum_request.max_redirects = 5;
            checksum_request.max_bytes = 2 * 1024 * 1024;
            checksum_request.headers.insert(
                "User-Agent".to_string(),
                WIN_DOWNLOAD_USER_AGENT.to_string(),
            );
            let checksum_response = self
                .inner
                .options
                .http
                .get(&checksum_request)
                .map_err(WinDownloadFailure::from_error)?;
            if !(200..300).contains(&checksum_response.status) {
                return Err(WinDownloadFailure::default());
            }
            if self.stale_download(request) {
                return Err(WinDownloadFailure::cancelled());
            }
            let checksum_text = checksum_response.text();
            let expected_hash = parse_sha256_for_asset(&checksum_text, &asset_name_value);
            if expected_hash.is_empty() {
                return Err(WinDownloadFailure::user(
                    "未在校验清单中找到便携版摘要，已取消下载。",
                ));
            }
            let write_dir = PathBuf::from(&target.fs_dir);
            if !dir_is_writable(&write_dir) {
                return Err(WinDownloadFailure::user(
                    "便携版所在目录没有写入权限，请移动到可写目录后重试，或前往发布页手动更新。",
                ));
            }
            cleanup_stale_update_entries(&write_dir);
            let part = write_dir.join(format!(
                ".hongguo-update-{}-{}.part",
                self.inner.options.pid, request
            ));
            let ready_ext = if target.mode == PortableMode::Dir {
                "new.zip"
            } else {
                "new.exe"
            };
            let ready = write_dir.join(format!(
                ".hongguo-update-{}-{}.{ready_ext}",
                self.inner.options.pid, request
            ));
            Self::cleanup_file(&part);
            Self::cleanup_file(&ready);
            part_path = Some(part.clone());
            self.set_state_and_emit(|state| {
                state.status = "downloading".to_string();
                state.percent = 0;
            });
            let mut download_request = UpdateHttpRequest::get(&asset_url_value);
            download_request.timeout_ms = 60_000;
            download_request.max_redirects = 5;
            download_request.max_bytes = 0;
            download_request.headers.insert(
                "User-Agent".to_string(),
                WIN_DOWNLOAD_USER_AGENT.to_string(),
            );
            let this = self.clone();
            let progress = move |progress: UpdateDownloadProgress| {
                let total = progress
                    .total
                    .filter(|total| *total > 0)
                    .unwrap_or(asset_size);
                if total == 0 || request != this.inner.shared.lock().unwrap().generation {
                    return;
                }
                if !(this.inner.options.is_enabled)() {
                    return;
                }
                let percent = ((progress.received.saturating_mul(100)) / total).min(99) as u64;
                let changed = {
                    let mut shared = this.inner.shared.lock().unwrap();
                    if shared.state.status == "downloading" && shared.state.percent != percent {
                        shared.state.percent = percent;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    let state = this.get_state();
                    this.emit_state(&state);
                }
            };
            let cancel_token = token.clone();
            let cancel = move || cancel_token.is_cancelled();
            match self
                .inner
                .options
                .http
                .download(&download_request, &part, &progress, &cancel)
            {
                Ok(_) => {}
                Err(error) => {
                    if error.cancelled || token.is_cancelled() {
                        return Err(WinDownloadFailure::cancelled());
                    }
                    return Err(WinDownloadFailure::from_error(error.message));
                }
            }
            if self.stale_download(request) {
                return Err(WinDownloadFailure::cancelled());
            }
            let actual_hash = sha256_file(&part).map_err(WinDownloadFailure::from_error)?;
            if actual_hash != expected_hash {
                Self::cleanup_file(&part);
                return Err(WinDownloadFailure::user(
                    "便携版更新包校验失败，已自动清理，请重试。",
                ));
            }
            if target.mode == PortableMode::Dir {
                let zip_check = validate_portable_dir_zip(&part);
                if !zip_check.ok {
                    Self::cleanup_file(&part);
                    if zip_check.reason == "not_directory_portable" {
                        return Err(WinDownloadFailure::user(
                            "该版本压缩包不是目录便携版格式，请前往发布页手动下载更新。",
                        ));
                    }
                    return Err(WinDownloadFailure::user(
                        "便携版更新包校验失败，已自动清理，请重试。",
                    ));
                }
            } else if !has_pe_header(&part) {
                Self::cleanup_file(&part);
                return Err(WinDownloadFailure::user(
                    "便携版更新包校验失败，已自动清理，请重试。",
                ));
            }
            fs::rename(&part, &ready).map_err(WinDownloadFailure::from_error)?;
            part_path = None;
            {
                let mut shared = self.inner.shared.lock().unwrap();
                shared.staged_file = ready;
                shared.staged_sha256 = actual_hash;
                shared.staged_mode = Some(target.mode);
            }
            Ok(())
        })();

        match outcome {
            Ok(()) => {
                self.set_state_and_emit(|state| {
                    state.status = "downloaded".to_string();
                    state.percent = 100;
                    state.error.clear();
                    state.downloaded = true;
                });
                self.make_success()
            }
            Err(failure) => {
                if let Some(part) = part_path.take() {
                    Self::cleanup_file(&part);
                }
                if self.stale_download(request) || failure.cancelled {
                    return self.make_fail(UPDATE_CANCELLED);
                }
                let message = failure.user_message.unwrap_or_else(|| {
                    failure
                        .detail
                        .as_deref()
                        .map(classify_portable_error)
                        .unwrap_or_else(|| WIN_DOWNLOAD_ERROR.to_string())
                });
                self.set_state_and_emit(|state| {
                    state.status = "error".to_string();
                    state.error = message.clone();
                });
                self.make_fail(&message)
            }
        }
    }

    pub fn install(&self) -> Value {
        if !(self.inner.options.is_enabled)() {
            return self.make_fail("请先完成更新下载。");
        }
        let (downloaded, status, staged_file, staged_mode) = {
            let shared = self.inner.shared.lock().unwrap();
            (
                shared.state.downloaded,
                shared.state.status.clone(),
                shared.staged_file.clone(),
                shared.staged_mode,
            )
        };
        if !downloaded || !matches!(status.as_str(), "downloaded" | "error") {
            return self.make_fail("请先完成更新下载。");
        }
        let blocker = (self.inner.options.install_blocker)();
        if !blocker.is_empty() {
            return self.make_fail(&blocker);
        }
        let target = resolve_portable_update_target(
            &self.inner.options.platform,
            &self.inner.options.env,
            &self.inner.exec_path,
        );
        let package_ok = match target.as_ref().map(|target| target.mode) {
            Some(PortableMode::Dir) => validate_portable_dir_zip(&staged_file).ok,
            Some(PortableMode::Exe) => has_pe_header(&staged_file),
            None => false,
        };
        let (Some(target), true) = (target, package_ok) else {
            return self.make_fail("更新文件已失效，请重新下载。");
        };
        if staged_mode != Some(target.mode)
            || staged_file.as_os_str().is_empty()
            || !staged_file.exists()
        {
            return self.make_fail("更新文件已失效，请重新下载。");
        }
        let state = self.set_state_and_emit(|state| {
            state.status = "installing".to_string();
            state.error.clear();
        });
        let stamp = (self.inner.options.now_ms)();
        let is_dir_mode = target.mode == PortableMode::Dir;
        let script_prefix = if is_dir_mode {
            "hongguo-portable-dir-replace"
        } else {
            "hongguo-portable-replace"
        };
        let script_stem = format!("{script_prefix}-{}-{stamp}", self.inner.options.pid);
        let script_path = self
            .inner
            .options
            .temp_dir
            .join(format!("{script_stem}.ps1"));
        let ps_script = if is_dir_mode {
            build_windows_dir_replace_script()
        } else {
            build_windows_replace_script()
        };
        let cmd_script = if is_dir_mode {
            build_windows_dir_replace_cmd_script()
        } else {
            build_windows_replace_cmd_script()
        };
        let write_result = fs::write(&script_path, format!("\u{feff}{ps_script}"));
        if write_result.is_ok() {
            let staged_name = staged_file
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            let staged_for_helper = join_like_path(&target.target_dir, &staged_name);
            let mut envs = self.helper_env_base();
            if is_dir_mode {
                envs.push(("HG_OLD_PID".to_string(), self.inner.options.pid.to_string()));
                envs.push(("HG_TARGET_DIR".to_string(), target.target_dir.clone()));
                envs.push(("HG_TARGET_EXE".to_string(), target.target_exe.clone()));
                envs.push(("HG_STAGED_ZIP".to_string(), staged_for_helper));
                envs.push((
                    "HG_EXTRACT_DIR".to_string(),
                    join_like_path(
                        &target.target_dir,
                        &format!(".hongguo-update-stage-{}-{stamp}", self.inner.options.pid),
                    ),
                ));
                envs.push((
                    "HG_BACKUP_DIR".to_string(),
                    join_like_path(
                        &target.target_dir,
                        &format!(".hongguo-update-backup-{}-{stamp}", self.inner.options.pid),
                    ),
                ));
                envs.push((
                    "HG_RELAUNCH".to_string(),
                    if self.inner.options.relaunch {
                        "1"
                    } else {
                        "0"
                    }
                    .to_string(),
                ));
            } else {
                let parent_pid = if self.inner.ppid > 0 && self.inner.ppid != self.inner.options.pid
                {
                    self.inner.ppid.to_string()
                } else {
                    String::new()
                };
                envs.push(("HG_OLD_PID".to_string(), self.inner.options.pid.to_string()));
                envs.push(("HG_PARENT_PID".to_string(), parent_pid));
                envs.push(("HG_TARGET_EXE".to_string(), target.target_exe.clone()));
                envs.push(("HG_TARGET_DIR".to_string(), target.target_dir.clone()));
                envs.push(("HG_STAGED_EXE".to_string(), staged_for_helper));
                envs.push((
                    "HG_BACKUP_EXE".to_string(),
                    format!("{}.old-{}.exe", target.target_exe, self.inner.options.pid),
                ));
                envs.push((
                    "HG_RELAUNCH".to_string(),
                    if self.inner.options.relaunch {
                        "1"
                    } else {
                        "0"
                    }
                    .to_string(),
                ));
            }
            let ps_exe = resolve_windows_powershell(&self.inner.options.env);
            let args = vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-ExecutionPolicy".to_string(),
                "Bypass".to_string(),
                "-WindowStyle".to_string(),
                "Hidden".to_string(),
                "-File".to_string(),
                script_path.to_string_lossy().to_string(),
            ];
            if self.spawn_helper(&ps_exe, &args, &envs).is_ok() {
                self.schedule_quit();
                return json!({"success": true, "state": state});
            }
            Self::cleanup_file(&script_path);
            let cmd_path = self
                .inner
                .options
                .temp_dir
                .join(format!("{script_stem}.cmd"));
            if fs::write(&cmd_path, cmd_script).is_ok() {
                let cmd_exe = resolve_windows_cmd(&self.inner.options.env);
                let cmd_args = vec![
                    "/d".to_string(),
                    "/c".to_string(),
                    cmd_path.to_string_lossy().to_string(),
                ];
                if self.spawn_helper(&cmd_exe, &cmd_args, &envs).is_ok() {
                    self.schedule_quit();
                    return json!({"success": true, "state": state});
                }
            }
            Self::cleanup_file(&cmd_path);
        }
        self.set_state_and_emit(|state| {
            state.status = "error".to_string();
            state.error = WIN_INSTALL_ERROR.to_string();
        });
        self.make_fail(WIN_INSTALL_ERROR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::{CommandOutput, CommandRunner};
    use crate::update::{
        app_update_support, assert_allowed_redirect, is_allowed_download_url, UpdateSupportInput,
    };
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct DummyProcess;

    impl SpawnedProcess for DummyProcess {
        fn is_running(&self) -> bool {
            false
        }

        fn stop(&self) {}
    }

    struct FakeRunner {
        spawns: Mutex<Vec<(String, Vec<String>, Vec<(String, String)>)>>,
        fail_next: AtomicBool,
    }

    impl FakeRunner {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                spawns: Mutex::new(Vec::new()),
                fail_next: AtomicBool::new(false),
            })
        }

        fn fail_first() -> Arc<Self> {
            Arc::new(Self {
                spawns: Mutex::new(Vec::new()),
                fail_next: AtomicBool::new(true),
            })
        }
    }

    impl CommandRunner for FakeRunner {
        fn run(
            &self,
            _program: &str,
            _args: &[String],
            _envs: &[(String, String)],
            _timeout_ms: Option<u64>,
        ) -> Result<CommandOutput, String> {
            Err("not used".to_string())
        }

        fn run_with_input(
            &self,
            _program: &str,
            _args: &[String],
            _input: &str,
            _timeout_ms: Option<u64>,
        ) -> Result<CommandOutput, String> {
            Err("not used".to_string())
        }

        fn spawn(
            &self,
            program: &str,
            args: &[String],
            envs: &[(String, String)],
        ) -> Result<Arc<dyn SpawnedProcess>, String> {
            self.spawns
                .lock()
                .unwrap()
                .push((program.to_string(), args.to_vec(), envs.to_vec()));
            if self.fail_next.swap(false, Ordering::SeqCst) {
                return Err("spawn failed".to_string());
            }
            Ok(Arc::new(DummyProcess))
        }
    }

    enum DownloadBehavior {
        Immediate {
            bytes: Vec<u8>,
            progress_steps: Vec<u64>,
            total: Option<u64>,
            error: Option<UpdateHttpError>,
        },
        Blocking {
            bytes: Vec<u8>,
            started: Arc<(Mutex<bool>, Condvar)>,
            release: Arc<(Mutex<Option<Result<u64, UpdateHttpError>>>, Condvar)>,
        },
    }

    struct FakeHttp {
        get_queue: Mutex<VecDeque<Result<UpdateHttpResponse, UpdateHttpError>>>,
        gets: Mutex<Vec<UpdateHttpRequest>>,
        downloads: Mutex<Vec<UpdateHttpRequest>>,
        download_behavior: Mutex<DownloadBehavior>,
    }

    impl FakeHttp {
        fn new(
            get_queue: Vec<Result<UpdateHttpResponse, UpdateHttpError>>,
            behavior: DownloadBehavior,
        ) -> Arc<Self> {
            Arc::new(Self {
                get_queue: Mutex::new(get_queue.into()),
                gets: Mutex::new(Vec::new()),
                downloads: Mutex::new(Vec::new()),
                download_behavior: Mutex::new(behavior),
            })
        }
    }

    impl UpdateHttpClient for FakeHttp {
        fn get(&self, request: &UpdateHttpRequest) -> Result<UpdateHttpResponse, UpdateHttpError> {
            self.gets.lock().unwrap().push(request.clone());
            let mut queue = self.get_queue.lock().unwrap();
            queue
                .pop_front()
                .unwrap_or_else(|| Err(UpdateHttpError::new("no queued response")))
        }

        fn download(
            &self,
            request: &UpdateHttpRequest,
            destination: &Path,
            progress: &(dyn Fn(UpdateDownloadProgress) + Send + Sync),
            cancel: &(dyn Fn() -> bool + Send + Sync),
        ) -> Result<u64, UpdateHttpError> {
            self.downloads.lock().unwrap().push(request.clone());
            let behavior = std::mem::replace(
                &mut *self.download_behavior.lock().unwrap(),
                DownloadBehavior::Immediate {
                    bytes: Vec::new(),
                    progress_steps: Vec::new(),
                    total: None,
                    error: Some(UpdateHttpError::new("download called twice")),
                },
            );
            match behavior {
                DownloadBehavior::Immediate {
                    bytes,
                    progress_steps,
                    total,
                    error,
                } => {
                    if let Some(error) = error {
                        return Err(error);
                    }
                    fs::write(destination, &bytes)
                        .map_err(|error| UpdateHttpError::new(error.to_string()))?;
                    let total = total.or(Some(bytes.len() as u64));
                    for received in progress_steps {
                        progress(UpdateDownloadProgress {
                            received: received.min(bytes.len() as u64),
                            total,
                        });
                    }
                    progress(UpdateDownloadProgress {
                        received: bytes.len() as u64,
                        total,
                    });
                    Ok(bytes.len() as u64)
                }
                DownloadBehavior::Blocking {
                    bytes,
                    started,
                    release,
                } => {
                    fs::write(destination, &bytes)
                        .map_err(|error| UpdateHttpError::new(error.to_string()))?;
                    {
                        let (lock, cvar) = &*started;
                        *lock.lock().unwrap() = true;
                        cvar.notify_all();
                    }
                    let (lock, cvar) = &*release;
                    let mut guard = lock.lock().unwrap();
                    loop {
                        if cancel() {
                            return Err(UpdateHttpError::cancelled());
                        }
                        if let Some(result) = guard.take() {
                            return result;
                        }
                        let (next, _) = cvar.wait_timeout(guard, Duration::from_millis(5)).unwrap();
                        guard = next;
                    }
                }
            }
        }
    }

    fn response_with_json(value: Value) -> UpdateHttpResponse {
        UpdateHttpResponse {
            status: 200,
            headers: HashMap::new(),
            body: value.to_string().into_bytes(),
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "hg-desktop-win-updater-{}-{}-{}",
            name,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(bytes);
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    }

    fn release_json(version: &str, payload_len: usize) -> Value {
        json!({
            "tag_name": version,
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "hongguo-downloader-10.0.2-win-x64-setup.exe",
                    "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/setup.exe"
                },
                {
                    "name": "红果短剧-10.0.2-便携版.exe",
                    "size": payload_len,
                    "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/portable.exe"
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/SHA256SUMS.txt"
                }
            ]
        })
    }

    fn checksum_response(hash: &str, name: &str) -> UpdateHttpResponse {
        UpdateHttpResponse {
            status: 200,
            headers: HashMap::new(),
            body: format!("{hash}  dist/{name}\n").into_bytes(),
        }
    }

    fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut local_parts: Vec<u8> = Vec::new();
        let mut central_parts: Vec<u8> = Vec::new();
        let mut offset: u32 = 0;
        for (name, data) in entries {
            let name_bytes = name.as_bytes();
            let mut local = vec![0u8; 30];
            local[0..4].copy_from_slice(&0x0403_4b50u32.to_le_bytes());
            local[4..6].copy_from_slice(&20u16.to_le_bytes());
            local[6..8].copy_from_slice(&0x0800u16.to_le_bytes());
            local[8..10].copy_from_slice(&0u16.to_le_bytes());
            local[18..22].copy_from_slice(&(data.len() as u32).to_le_bytes());
            local[22..26].copy_from_slice(&(data.len() as u32).to_le_bytes());
            local[26..28].copy_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            local_parts.extend_from_slice(&local);
            local_parts.extend_from_slice(name_bytes);
            local_parts.extend_from_slice(data);

            let mut central = vec![0u8; 46];
            central[0..4].copy_from_slice(&0x0201_4b50u32.to_le_bytes());
            central[4..6].copy_from_slice(&20u16.to_le_bytes());
            central[6..8].copy_from_slice(&20u16.to_le_bytes());
            central[8..10].copy_from_slice(&0x0800u16.to_le_bytes());
            central[10..12].copy_from_slice(&0u16.to_le_bytes());
            central[20..24].copy_from_slice(&(data.len() as u32).to_le_bytes());
            central[24..28].copy_from_slice(&(data.len() as u32).to_le_bytes());
            central[28..30].copy_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central[42..46].copy_from_slice(&offset.to_le_bytes());
            central_parts.extend_from_slice(&central);
            central_parts.extend_from_slice(name_bytes);
            offset += 30 + name_bytes.len() as u32 + data.len() as u32;
        }
        let mut out = local_parts;
        out.extend_from_slice(&central_parts);
        let mut eocd = vec![0u8; 22];
        eocd[0..4].copy_from_slice(&0x0605_4b50u32.to_le_bytes());
        eocd[8..10].copy_from_slice(&(entries.len() as u16).to_le_bytes());
        eocd[10..12].copy_from_slice(&(entries.len() as u16).to_le_bytes());
        eocd[12..16].copy_from_slice(&(central_parts.len() as u32).to_le_bytes());
        eocd[16..20].copy_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&eocd);
        out
    }

    fn dir_release_json(version: &str, zip_len: usize) -> Value {
        json!({
            "tag_name": version,
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "hongguo-downloader-10.2.7-win-x64.exe",
                    "size": 100,
                    "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.2.7/win.exe"
                },
                {
                    "name": "hongguo-downloader-10.2.7-win-x64.zip",
                    "size": zip_len,
                    "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.2.7/win.zip"
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.2.7/SHA256SUMS.txt"
                }
            ]
        })
    }

    fn updater_fixture(
        name: &str,
        http: Arc<FakeHttp>,
        target_exe: PathBuf,
        payload_len: usize,
        temp_dir: Option<PathBuf>,
    ) -> (
        WinPortableUpdater,
        Arc<FakeRunner>,
        Arc<AtomicBool>,
        PathBuf,
    ) {
        let root = temp_root(name);
        let temp_dir = temp_dir.unwrap_or_else(|| root.clone());
        let mut env = HashMap::new();
        env.insert(
            "PORTABLE_EXECUTABLE_FILE".to_string(),
            target_exe.to_string_lossy().to_string(),
        );
        let runner = FakeRunner::new();
        let quit = Arc::new(AtomicBool::new(false));
        let quit_clone = quit.clone();
        let updater = WinPortableUpdater::new(WinPortableUpdaterOptions {
            http,
            current_version: "10.0.1".to_string(),
            is_enabled: Box::new(|| true),
            install_blocker: Box::new(String::new),
            emit: Box::new(|_| {}),
            env,
            pid: 43210,
            platform: "win32".to_string(),
            quit_app: Arc::new(move || quit_clone.store(true, Ordering::SeqCst)),
            runner: runner.clone(),
            relaunch: true,
            temp_dir,
            now_ms: Box::new(|| 1_800_000_000_000),
        });
        let _ = payload_len;
        (updater, runner, quit, root)
    }

    #[test]
    fn pure_windows_helpers_match_oracle() {
        let mut env = HashMap::new();
        env.insert(
            "PORTABLE_EXECUTABLE_FILE".to_string(),
            "C:\\Tools\\hongguo.exe".to_string(),
        );
        assert_eq!(resolve_portable_exe_path("darwin", &env), "");
        assert_eq!(
            resolve_portable_exe_path("win32", &env),
            "C:\\Tools\\hongguo.exe"
        );
        let mut zip_env = env.clone();
        zip_env.insert(
            "PORTABLE_EXECUTABLE_FILE".to_string(),
            "C:\\Tools\\hongguo.zip".to_string(),
        );
        assert_eq!(resolve_portable_exe_path("win32", &zip_env), "");

        let assets = json!([
            {"name": "hongguo-downloader-10.0.2-win-x64-setup.exe", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/setup.exe"},
            {"name": "红果短剧-10.0.2-便携版.exe", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/%E7%BA%A2%E6%9E%9C%E7%9F%AD%E5%89%A7-10.0.2-%E4%BE%BF%E6%90%BA%E7%89%88.exe", "size": 100},
            {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/SHA256SUMS.txt"}
        ]);
        let selected = select_portable_asset(&assets);
        assert_eq!(
            asset_name(&selected.exe_asset.unwrap()),
            "红果短剧-10.0.2-便携版.exe"
        );
        assert_eq!(
            asset_name(&selected.checksum_asset.unwrap()),
            "SHA256SUMS.txt"
        );
        let release_assets = json!([
            {"name": "hongguo-downloader-10.0.2-win-x64-setup.exe", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/setup.exe"},
            {"name": "hongguo-downloader-10.0.2-win-x64.exe", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/hongguo.exe", "size": 100},
            {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/SHA256SUMS.txt"}
        ]);
        let picked = select_portable_asset(&release_assets);
        assert_eq!(
            asset_name(&picked.exe_asset.unwrap()),
            "hongguo-downloader-10.0.2-win-x64.exe"
        );
        assert_eq!(
            asset_name(&picked.checksum_asset.unwrap()),
            "SHA256SUMS.txt"
        );

        let digest = "a".repeat(64);
        assert_eq!(
            parse_sha256_for_asset(
                &format!("{digest}  dist/红果短剧-10.0.2-便携版.exe\n"),
                "红果短剧-10.0.2-便携版.exe"
            ),
            digest
        );
        assert_eq!(
            parse_sha256_for_asset(
                &format!("{digest}  C:\\build\\Hongguo.EXE\r\n"),
                "hongguo.exe"
            ),
            digest
        );
        assert_eq!(parse_sha256_for_asset("bad line", "x.exe"), "");
        assert!(assert_allowed_redirect("https:", "objects.githubusercontent.com").is_ok());
        assert!(assert_allowed_redirect("http:", "github.com").is_err());
        assert!(assert_allowed_redirect("https:", "evil.example.com").is_err());
        assert!(is_allowed_download_url("https://github.com/a/b.exe"));
        assert!(!is_allowed_download_url("https://api.github.com/a/b.exe"));
        assert!(!is_allowed_download_url("http://github.com/a/b.exe"));
        let script = build_windows_replace_script();
        assert!(script.contains("Move-Item -LiteralPath $target -Destination $backup -Force"));
        assert!(script.contains("Move-Item -LiteralPath $backup -Destination $target -Force"));
        assert!(script.contains("\r\n"));
        assert!(script.contains("$targetDir = Split-Path -Parent $target"));
        assert!(script.contains("HG_PARENT_PID"));
        assert!(script.contains("for ($i = 0; $i -lt 300; $i++)"));
        assert!(script.contains("for ($r = 0; $r -lt 180; $r++)"));
        assert!(script.contains("for ($r = 0; $r -lt 10; $r++)"));
        assert!(script.contains("Copy-Item -LiteralPath $staged -Destination $target -Force"));
        assert!(script.contains("Start-Sleep -Milliseconds 250"));
        assert!(script.contains("Start-Sleep -Milliseconds 200"));
        for name in [
            "PORTABLE_EXECUTABLE_FILE",
            "PORTABLE_EXECUTABLE_DIR",
            "PORTABLE_EXECUTABLE_APP_FILENAME",
            "ELECTRON_RUN_AS_NODE",
            "NODE_OPTIONS",
            "HG_OLD_PID",
            "HG_PARENT_PID",
            "HG_TARGET_EXE",
            "HG_TARGET_DIR",
            "HG_STAGED_EXE",
            "HG_BACKUP_EXE",
            "HG_RELAUNCH",
        ] {
            assert!(script.contains(&format!(
                "Remove-Item Env:{name} -ErrorAction SilentlyContinue"
            )));
        }
        assert!(script.contains("Start-Sleep -Milliseconds 500"));
        assert!(script.contains("Start-Process -FilePath $target -WorkingDirectory $targetDir"));
        assert!(script.contains("explorer.exe"));
        assert!(script.contains("cmd.exe"));
        assert!(script.contains("-WindowStyle Hidden"));

        assert_eq!(
            classify_portable_error("EACCES: permission denied"),
            "便携版所在目录没有写入权限，请移动到可写目录后重试，或前往发布页手动更新。"
        );
        assert_eq!(
            classify_portable_error("EPERM"),
            "便携版所在目录没有写入权限，请移动到可写目录后重试，或前往发布页手动更新。"
        );
        assert_eq!(
            classify_portable_error("ETIMEDOUT: request timed out"),
            "便携版更新下载超时，请检查网络或代理设置后重试。"
        );
        assert_eq!(
            classify_portable_error("request timeout"),
            "便携版更新下载超时，请检查网络或代理设置后重试。"
        );
        assert_eq!(
            classify_portable_error("ECONNREFUSED"),
            "便携版更新连接失败，请检查网络或代理设置后重试。"
        );
        assert_eq!(
            classify_portable_error("net::ERR_PROXY_CONNECTION_FAILED"),
            "便携版更新连接失败，请检查网络或代理设置后重试。"
        );
        assert_eq!(classify_portable_error("HTTP 500"), WIN_DOWNLOAD_ERROR);
        assert_eq!(classify_portable_error(""), WIN_DOWNLOAD_ERROR);

        let root = temp_root("pe");
        let pe = root.join("a.exe");
        let not_pe = root.join("b.exe");
        fs::write(&pe, b"MZold").unwrap();
        fs::write(&not_pe, b"ELF").unwrap();
        assert!(has_pe_header(&pe));
        assert!(!has_pe_header(&not_pe));
        assert!(!has_pe_header(&root.join("missing.exe")));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn app_update_support_handles_preview_portable_and_platforms() {
        let empty_env = HashMap::new();
        let input = UpdateSupportInput {
            platform: "win32",
            is_packaged: true,
            is_preview: false,
            portable_mode: "default",
            portable_dir: "",
            env: &empty_env,
            exec_path: "C:\\Program Files\\Hongguo\\Hongguo.exe",
        };
        let support = app_update_support(&input);
        assert!(support.supported);
        assert_eq!(support.reason, "");

        let mut portable_env = HashMap::new();
        portable_env.insert(
            "PORTABLE_EXECUTABLE_FILE".to_string(),
            "C:\\Tools\\hongguo.exe".to_string(),
        );
        let self_replace = UpdateSupportInput {
            env: &portable_env,
            ..input
        };
        assert!(app_update_support(&self_replace).supported);

        let manual_portable = UpdateSupportInput {
            platform: "win32",
            is_packaged: true,
            is_preview: false,
            portable_mode: "portable",
            portable_dir: "",
            env: &empty_env,
            exec_path: "C:\\Tools\\hongguo.exe",
        };
        let support = app_update_support(&manual_portable);
        assert!(!support.supported);
        assert!(support.reason.contains("便携版需手动更新"));

        let linux = UpdateSupportInput {
            platform: "linux",
            ..input
        };
        let support = app_update_support(&linux);
        assert!(!support.supported);
        assert_eq!(support.reason, "当前系统请前往发布页手动更新。");

        let mac_volume = UpdateSupportInput {
            platform: "darwin",
            is_packaged: true,
            is_preview: false,
            portable_mode: "default",
            portable_dir: "",
            env: &empty_env,
            exec_path: "/Volumes/Hongguo/Hongguo.app/Contents/MacOS/Hongguo",
        };
        let support = app_update_support(&mac_volume);
        assert!(!support.supported);
        assert!(support.reason.contains("应用程序"));
        assert!(support.to_json()["supported"] == false);

        let dev = UpdateSupportInput {
            is_packaged: false,
            ..input
        };
        let support = app_update_support(&dev);
        assert!(!support.supported);
        assert!(support.reason.contains("开发或预览版本"));
    }

    #[test]
    fn downloads_verifies_sha256_pe_and_spawns_replace_script() {
        let payload = b"MZnew-portable-binary-content".to_vec();
        let sha = sha256_hex(&payload);
        let http = FakeHttp::new(
            vec![
                Ok(response_with_json(release_json("v10.0.2", payload.len()))),
                Ok(checksum_response(&sha, "红果短剧-10.0.2-便携版.exe")),
            ],
            DownloadBehavior::Immediate {
                bytes: payload.clone(),
                progress_steps: vec![10, 20],
                total: Some(payload.len() as u64),
                error: None,
            },
        );
        let root = temp_root("flow");
        let target_exe = root.join("hongguo.exe");
        fs::write(&target_exe, b"MZold-binary").unwrap();
        let (updater, runner, quit, _) = updater_fixture(
            "flow-updater",
            http.clone(),
            target_exe.clone(),
            payload.len(),
            Some(root.clone()),
        );
        let dl = updater.download("10.0.2");
        assert_eq!(dl["success"], true);
        assert_eq!(dl["state"]["status"], "downloaded");
        assert_eq!(dl["state"]["percent"], 100);
        let staged = updater.staged_info();
        let staged_file = PathBuf::from(staged["stagedFile"].as_str().unwrap());
        assert!(staged_file.exists());
        assert_eq!(staged["stagedSha256"], sha);
        assert!(staged_file.to_string_lossy().ends_with(".new.exe"));
        let gets = http.gets.lock().unwrap();
        assert_eq!(gets.len(), 2);
        assert_eq!(
            gets[0].url,
            "https://api.github.com/repos/ShuaiLeiLu/honguo-desktop/releases/tags/v10.0.2"
        );
        assert_eq!(gets[0].timeout_ms, 15_000);
        assert_eq!(
            gets[0].headers.get("Accept").unwrap(),
            "application/vnd.github+json"
        );
        assert_eq!(
            gets[0].headers.get("User-Agent").unwrap(),
            WIN_DOWNLOAD_USER_AGENT
        );
        assert!(gets[1].url.ends_with("SHA256SUMS.txt"));
        let downloads = http.downloads.lock().unwrap();
        assert_eq!(downloads.len(), 1);
        assert_eq!(downloads[0].timeout_ms, 60_000);
        assert_eq!(
            downloads[0].headers.get("User-Agent").unwrap(),
            WIN_DOWNLOAD_USER_AGENT
        );
        drop(gets);
        drop(downloads);

        let install = updater.install();
        assert_eq!(install["success"], true);
        assert_eq!(install["state"]["status"], "installing");
        let spawns = runner.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 1);
        let (program, args, envs) = &spawns[0];
        assert_eq!(program, "powershell.exe");
        assert_eq!(args[0], "-NoProfile");
        let script_path = PathBuf::from(args.last().unwrap());
        assert!(script_path.exists());
        let script_text = fs::read_to_string(&script_path).unwrap();
        assert!(script_text.starts_with('\u{feff}'));
        assert!(script_text.contains("Move-Item -LiteralPath $target -Destination $backup -Force"));
        let env_map: HashMap<_, _> = envs.iter().cloned().collect();
        assert_eq!(
            env_map.get("HG_TARGET_EXE").unwrap(),
            &target_exe.to_string_lossy()
        );
        assert_eq!(env_map.get("HG_OLD_PID").unwrap(), "43210");
        assert_eq!(
            env_map.get("HG_STAGED_EXE").unwrap(),
            &staged_file.to_string_lossy()
        );
        assert_eq!(
            env_map.get("HG_BACKUP_EXE").unwrap(),
            &format!("{}.old-43210.exe", target_exe.to_string_lossy())
        );
        assert_eq!(env_map.get("HG_RELAUNCH").unwrap(), "1");
        for _ in 0..200 {
            if quit.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(quit.load(Ordering::SeqCst));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_bad_hash_or_pe_and_falls_back_on_tag_404() {
        let payload = b"MZpayload".to_vec();
        let http = FakeHttp::new(
            vec![
                Ok(response_with_json(release_json("v10.0.2", payload.len()))),
                Ok(checksum_response(
                    &"0".repeat(64),
                    "红果短剧-10.0.2-便携版.exe",
                )),
            ],
            DownloadBehavior::Immediate {
                bytes: payload.clone(),
                progress_steps: Vec::new(),
                total: Some(payload.len() as u64),
                error: None,
            },
        );
        let root = temp_root("bad-hash");
        let target = root.join("hongguo.exe");
        fs::write(&target, b"MZold").unwrap();
        let (updater, runner, quit, _) = updater_fixture(
            "bad-hash-updater",
            http,
            target,
            payload.len(),
            Some(root.clone()),
        );
        let result = updater.download("10.0.2");
        assert_eq!(result["success"], false);
        assert!(result["error"].as_str().unwrap().contains("校验失败"));
        assert_eq!(updater.get_state()["downloaded"], false);
        assert_eq!(updater.install()["success"], false);
        assert!(runner.spawns.lock().unwrap().is_empty());
        assert!(!quit.load(Ordering::SeqCst));
        assert!(updater.staged_info()["stagedFile"]
            .as_str()
            .unwrap()
            .is_empty());
        let _ = fs::remove_dir_all(root);

        // Hash matches but PE header is missing.
        let bad_pe = b"ELFpayload".to_vec();
        let sha = sha256_hex(&bad_pe);
        let http = FakeHttp::new(
            vec![
                Ok(response_with_json(release_json("v10.0.2", bad_pe.len()))),
                Ok(checksum_response(&sha, "红果短剧-10.0.2-便携版.exe")),
            ],
            DownloadBehavior::Immediate {
                bytes: bad_pe.clone(),
                progress_steps: Vec::new(),
                total: None,
                error: None,
            },
        );
        let root = temp_root("bad-pe");
        let target = root.join("hongguo.exe");
        fs::write(&target, b"MZold").unwrap();
        let (updater, runner, _, _) = updater_fixture(
            "bad-pe-updater",
            http,
            target,
            bad_pe.len(),
            Some(root.clone()),
        );
        let result = updater.download("10.0.2");
        assert!(result["error"].as_str().unwrap().contains("校验失败"));
        assert!(runner.spawns.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(root);

        // Tag 404 falls back to the releases/latest endpoint.
        let payload = b"MZfallback".to_vec();
        let sha = sha256_hex(&payload);
        let http = FakeHttp::new(
            vec![
                Ok(UpdateHttpResponse {
                    status: 404,
                    headers: HashMap::new(),
                    body: b"not found".to_vec(),
                }),
                Ok(response_with_json(release_json("v10.0.2", payload.len()))),
                Ok(checksum_response(&sha, "红果短剧-10.0.2-便携版.exe")),
            ],
            DownloadBehavior::Immediate {
                bytes: payload.clone(),
                progress_steps: Vec::new(),
                total: None,
                error: None,
            },
        );
        let root = temp_root("fallback");
        let target = root.join("hongguo.exe");
        fs::write(&target, b"MZold").unwrap();
        let (updater, _, _, _) = updater_fixture(
            "fallback-updater",
            http.clone(),
            target,
            payload.len(),
            Some(root.clone()),
        );
        let result = updater.download("10.0.2");
        assert_eq!(result["success"], true);
        let gets = http.gets.lock().unwrap();
        assert_eq!(gets.len(), 3);
        assert_eq!(gets[1].url, RELEASE_LATEST_API);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn version_change_missing_assets_and_unwritable_directory_fail_safely() {
        let payload = b"MZx".to_vec();
        let http = FakeHttp::new(
            vec![Ok(response_with_json(release_json(
                "v10.0.3",
                payload.len(),
            )))],
            DownloadBehavior::Immediate {
                bytes: payload.clone(),
                progress_steps: Vec::new(),
                total: None,
                error: None,
            },
        );
        let root = temp_root("changed");
        let target = root.join("hongguo.exe");
        fs::write(&target, b"MZold").unwrap();
        let (updater, _, _, _) = updater_fixture(
            "changed-updater",
            http,
            target,
            payload.len(),
            Some(root.clone()),
        );
        let result = updater.download("10.0.2");
        assert!(result["error"].as_str().unwrap().contains("新版信息已变化"));
        let _ = fs::remove_dir_all(root);

        let http = FakeHttp::new(
            vec![Ok(response_with_json(
                json!({"tag_name": "v10.0.2", "draft": false, "prerelease": false, "assets": []}),
            ))],
            DownloadBehavior::Immediate {
                bytes: payload.clone(),
                progress_steps: Vec::new(),
                total: None,
                error: None,
            },
        );
        let root = temp_root("no-assets");
        let target = root.join("hongguo.exe");
        fs::write(&target, b"MZold").unwrap();
        let (updater, _, _, _) = updater_fixture(
            "no-assets-updater",
            http,
            target,
            payload.len(),
            Some(root.clone()),
        );
        let result = updater.download("10.0.2");
        assert!(result["error"].as_str().unwrap().contains("发布页未找到"));
        let _ = fs::remove_dir_all(root);

        let sha = sha256_hex(&payload);
        let http = FakeHttp::new(
            vec![
                Ok(response_with_json(release_json("v10.0.2", payload.len()))),
                Ok(checksum_response(&sha, "红果短剧-10.0.2-便携版.exe")),
            ],
            DownloadBehavior::Immediate {
                bytes: payload.clone(),
                progress_steps: Vec::new(),
                total: None,
                error: None,
            },
        );
        let root = temp_root("unwritable");
        let missing_dir = root.join("missing").join("hongguo.exe");
        let (updater, _, _, _) = updater_fixture(
            "unwritable-updater",
            http.clone(),
            missing_dir,
            payload.len(),
            Some(root.clone()),
        );
        let result = updater.download("10.0.2");
        assert!(result["error"].as_str().unwrap().contains("没有写入权限"));
        assert_eq!(http.downloads.lock().unwrap().len(), 0);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn cancellation_stops_download_and_cleans_staging() {
        let payload = b"MZcancel".to_vec();
        let sha = sha256_hex(&payload);
        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(None), Condvar::new()));
        let http = FakeHttp::new(
            vec![
                Ok(response_with_json(release_json("v10.0.2", payload.len()))),
                Ok(checksum_response(&sha, "红果短剧-10.0.2-便携版.exe")),
            ],
            DownloadBehavior::Blocking {
                bytes: payload.clone(),
                started: started.clone(),
                release: release.clone(),
            },
        );
        let root = temp_root("cancel");
        let target = root.join("hongguo.exe");
        fs::write(&target, b"MZold").unwrap();
        let (updater, runner, quit, _) = updater_fixture(
            "cancel-updater",
            http,
            target,
            payload.len(),
            Some(root.clone()),
        );
        let worker = updater.clone();
        let handle = std::thread::spawn(move || worker.download("10.0.2"));
        {
            let (lock, cvar) = &*started;
            let mut guard = lock.lock().unwrap();
            while !*guard {
                guard = cvar
                    .wait_timeout(guard, Duration::from_millis(50))
                    .unwrap()
                    .0;
            }
        }
        assert_eq!(updater.get_state()["status"], "downloading");
        let cancelled = updater.cancel();
        assert_eq!(cancelled["success"], true);
        assert_eq!(cancelled["state"]["status"], "idle");
        let result = handle.join().unwrap();
        assert_eq!(result["success"], false);
        assert_eq!(result["error"], UPDATE_CANCELLED);
        assert_eq!(updater.get_state()["status"], "idle");
        assert_eq!(updater.install()["success"], false);
        assert!(runner.spawns.lock().unwrap().is_empty());
        assert!(!quit.load(Ordering::SeqCst));
        let parent_entries: Vec<_> = root
            .read_dir()
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with(".hongguo-update-"))
            .collect();
        assert!(parent_entries.is_empty(), "{parent_entries:?}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn concurrent_downloads_share_one_operation() {
        let payload = b"MZshared".to_vec();
        let sha = sha256_hex(&payload);
        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(None), Condvar::new()));
        let http = FakeHttp::new(
            vec![
                Ok(response_with_json(release_json("v10.0.2", payload.len()))),
                Ok(checksum_response(&sha, "红果短剧-10.0.2-便携版.exe")),
            ],
            DownloadBehavior::Blocking {
                bytes: payload.clone(),
                started: started.clone(),
                release: release.clone(),
            },
        );
        let root = temp_root("shared");
        let target = root.join("hongguo.exe");
        fs::write(&target, b"MZold").unwrap();
        let (updater, _, _, _) = updater_fixture(
            "shared-updater",
            http.clone(),
            target,
            payload.len(),
            Some(root.clone()),
        );
        let first = updater.clone();
        let first_handle = std::thread::spawn(move || first.download("10.0.2"));
        {
            let (lock, cvar) = &*started;
            let mut guard = lock.lock().unwrap();
            while !*guard {
                guard = cvar
                    .wait_timeout(guard, Duration::from_millis(50))
                    .unwrap()
                    .0;
            }
        }
        let second = updater.clone();
        let second_handle = std::thread::spawn(move || second.download("10.0.2"));
        std::thread::sleep(Duration::from_millis(30));
        {
            let (lock, cvar) = &*release;
            *lock.lock().unwrap() = Some(Ok(payload.len() as u64));
            cvar.notify_all();
        }
        let first_result = first_handle.join().unwrap();
        let second_result = second_handle.join().unwrap();
        assert_eq!(first_result["success"], true);
        assert_eq!(second_result["success"], true);
        assert_eq!(http.gets.lock().unwrap().len(), 2);
        assert_eq!(http.downloads.lock().unwrap().len(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn portable_update_target_selection_matches_dir_exe_and_root_rules() {
        let root = temp_root("dir-target");
        let exe_path = root.join("红果短剧.exe");
        fs::write(&exe_path, b"MZold").unwrap();
        let exe_text = exe_path.display().to_string();
        let empty_env = HashMap::new();

        assert_eq!(
            resolve_portable_dir_target("win32", &empty_env, &exe_text),
            None
        );
        assert_eq!(
            resolve_portable_update_target("win32", &empty_env, &exe_text),
            None
        );

        fs::write(root.join(PORTABLE_MARKER), "portable").unwrap();
        let dir_target = resolve_portable_update_target("win32", &empty_env, &exe_text).unwrap();
        assert_eq!(dir_target.mode, PortableMode::Dir);
        assert_eq!(dir_target.target_exe, exe_text);
        assert_eq!(dir_target.target_dir, root.to_string_lossy());
        assert_eq!(dir_target.fs_dir, root.to_string_lossy());
        assert_eq!(dir_target.fs_exe, exe_text);

        let mut exe_env = HashMap::new();
        exe_env.insert(
            "PORTABLE_EXECUTABLE_FILE".to_string(),
            "D:\\Apps\\hongguo.exe".to_string(),
        );
        let exe_target = resolve_portable_update_target("win32", &exe_env, &exe_text).unwrap();
        assert_eq!(exe_target.mode, PortableMode::Exe);
        assert_eq!(exe_target.target_exe, "D:\\Apps\\hongguo.exe");
        assert_eq!(exe_target.target_dir, "D:\\Apps");
        assert_eq!(
            resolve_portable_dir_target("win32", &exe_env, &exe_text),
            None
        );

        assert_eq!(
            resolve_portable_dir_target("darwin", &empty_env, &exe_text),
            None
        );
        assert_eq!(
            resolve_portable_dir_target("win32", &empty_env, "C:\\红果短剧.exe"),
            None
        );
        assert_eq!(
            resolve_portable_dir_target("win32", &empty_env, "C:\\Tools\\hongguo.zip"),
            None
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn select_portable_asset_for_mode_picks_dir_zip_and_ignores_mac_and_source_zips() {
        let assets = vec![
            json!({"name": "hongguo-downloader-10.2.7-mac-arm64.zip", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.2.7/mac-arm64.zip"}),
            json!({"name": "hongguo-downloader-10.2.7-windows-source.zip", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.2.7/windows-source.zip"}),
            json!({"name": "hongguo-downloader-10.2.7-win-x64.exe", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.2.7/win-x64.exe"}),
            json!({"name": "hongguo-downloader-10.2.7-win-x64.zip", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.2.7/win-x64.zip", "size": 1234}),
            json!({"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.2.7/SHA256SUMS.txt"}),
        ];
        let dir_selected = select_portable_asset_for_mode(&assets, PortableMode::Dir);
        assert_eq!(
            asset_name(&dir_selected.asset.unwrap()),
            "hongguo-downloader-10.2.7-win-x64.zip"
        );
        assert_eq!(
            asset_name(&dir_selected.zip_asset.unwrap()),
            "hongguo-downloader-10.2.7-win-x64.zip"
        );
        assert!(dir_selected.exe_asset.is_none());
        assert_eq!(
            asset_name(&dir_selected.checksum_asset.unwrap()),
            "SHA256SUMS.txt"
        );

        let portable_zip_assets = vec![
            json!({"name": "hongguo-downloader-10.2.7-linux-x64.zip", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.2.7/linux.zip"}),
            json!({"name": "红果短剧-10.2.7-便携版.zip", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.2.7/portable.zip"}),
        ];
        assert_eq!(
            asset_name(
                &select_portable_asset_for_mode(&portable_zip_assets, PortableMode::Dir)
                    .asset
                    .unwrap()
            ),
            "红果短剧-10.2.7-便携版.zip"
        );

        let exe_selected = select_portable_asset_for_mode(&assets, PortableMode::Exe);
        assert_eq!(
            asset_name(&exe_selected.asset.unwrap()),
            "hongguo-downloader-10.2.7-win-x64.exe"
        );
        assert_eq!(
            asset_name(&exe_selected.exe_asset.unwrap()),
            "hongguo-downloader-10.2.7-win-x64.exe"
        );
        assert!(exe_selected.zip_asset.is_none());
    }

    #[test]
    fn validates_directory_portable_zips_and_rejects_unsafe_or_legacy_archives() {
        let root = temp_root("zip-validate");

        let legacy_zip = root.join("legacy.zip");
        fs::write(
            &legacy_zip,
            build_stored_zip(&[("hongguo-downloader-10.2.6-win-x64.exe", b"MZsingle")]),
        )
        .unwrap();
        let legacy = validate_portable_dir_zip(&legacy_zip);
        assert!(!legacy.ok);
        assert_eq!(legacy.reason, "not_directory_portable");

        let traversal_zip = root.join("evil.zip");
        fs::write(
            &traversal_zip,
            build_stored_zip(&[
                ("红果短剧-10.2.7/portable.marker", b"ok"),
                ("红果短剧-10.2.7/resources/app.asar", b"ok"),
                ("红果短剧-10.2.7/红果短剧.exe", b"MZok"),
                ("../outside.dll", b"evil"),
            ]),
        )
        .unwrap();
        let traversal = validate_portable_dir_zip(&traversal_zip);
        assert!(!traversal.ok);
        assert_eq!(traversal.reason, "unsafe_entry");

        let duplicate_zip = root.join("dup.zip");
        fs::write(
            &duplicate_zip,
            build_stored_zip(&[
                ("红果短剧-10.2.7/portable.marker", b"ok"),
                ("红果短剧-10.2.7/resources/app.asar", b"ok"),
                ("红果短剧-10.2.7/红果短剧.exe", b"MZok"),
                ("红果短剧-10.2.7/红果短剧.EXE", b"MZdup"),
            ]),
        )
        .unwrap();
        let duplicate = validate_portable_dir_zip(&duplicate_zip);
        assert!(!duplicate.ok);
        assert_eq!(duplicate.reason, "duplicate_entry");

        let invalid_zip = root.join("invalid.zip");
        fs::write(&invalid_zip, b"not a zip archive").unwrap();
        assert!(!has_zip_header(&invalid_zip));
        assert_eq!(
            validate_portable_dir_zip(&invalid_zip).reason,
            "invalid_zip"
        );

        let empty_zip = root.join("empty.zip");
        fs::write(&empty_zip, build_stored_zip(&[("", b"")])).unwrap();
        assert_eq!(validate_portable_dir_zip(&empty_zip).reason, "empty_zip");

        let electron_zip = root.join("electron.zip");
        fs::write(
            &electron_zip,
            build_stored_zip(&[
                ("红果短剧-10.2.7/portable.marker", b"portable\n"),
                ("红果短剧-10.2.7/红果短剧.exe", b"MZnew-electron-exe"),
                ("红果短剧-10.2.7/resources/app.asar", b"new-asar"),
            ]),
        )
        .unwrap();
        assert!(has_zip_header(&electron_zip));
        let listing = read_zip_entry_names(&electron_zip).unwrap();
        assert!(!listing.zip64);
        assert!(listing
            .entries
            .iter()
            .any(|entry| entry == "红果短剧-10.2.7/portable.marker"));
        let electron_check = validate_portable_dir_zip(&electron_zip);
        assert!(electron_check.ok);
        assert!(!electron_check.zip64);
        assert_eq!(electron_check.exe_name, "红果短剧.exe");

        // Rust directory portable layout does not ship resources/app.asar.
        let rust_zip = root.join("rust-portable.zip");
        fs::write(
            &rust_zip,
            build_stored_zip(&[
                ("hongguo-drama-10.2.7/portable.marker", b"portable\n"),
                ("hongguo-drama-10.2.7/hongguo-drama.exe", b"MZrust-exe"),
                ("hongguo-drama-10.2.7/data/keep.txt", b"keep"),
            ]),
        )
        .unwrap();
        let rust_check = validate_portable_dir_zip(&rust_zip);
        assert!(rust_check.ok);
        assert_eq!(rust_check.exe_name, "hongguo-drama.exe");

        // Zip64 flag is accepted without parsing the central directory.
        let zip64 = root.join("zip64.zip");
        let mut zip64_bytes = vec![0x50, 0x4b, 0x03, 0x04];
        let mut eocd = vec![0u8; 22];
        eocd[0..4].copy_from_slice(&0x0605_4b50u32.to_le_bytes());
        eocd[10..12].copy_from_slice(&0xffffu16.to_le_bytes());
        zip64_bytes.extend_from_slice(&eocd);
        fs::write(&zip64, &zip64_bytes).unwrap();
        let zip64_check = validate_portable_dir_zip(&zip64);
        assert!(zip64_check.ok);
        assert!(zip64_check.zip64);

        let ps_script = build_windows_dir_replace_script();
        assert!(ps_script.contains("ZipFile]::OpenRead"));
        assert!(ps_script.contains("Zip entry escapes extract directory"));
        assert!(ps_script.contains("portable.marker"));
        assert!(ps_script.contains("resources\\app.asar"));
        assert!(ps_script.contains("Equals(\"data\""));
        assert!(ps_script.contains("Rename-Item -LiteralPath $newExePath -NewName $targetExeName"));
        assert!(ps_script.contains("Invalid PE executable in update package"));
        assert!(ps_script.contains("Remove-PathRetry $extractDir"));
        assert!(ps_script.contains("Remove-PathRetry $backupDir"));
        assert!(ps_script.contains("Remove-PathRetry $stagedZip"));
        assert!(ps_script.contains("explorer.exe"));
        assert!(
            ps_script.find("$placed.Add($name)").unwrap()
                < ps_script
                    .find("Move-PathRetry $item.FullName $dest")
                    .unwrap()
        );
        let dir_cmd = build_windows_dir_replace_cmd_script();
        assert!(dir_cmd.contains("DisableDelayedExpansion"));
        assert!(dir_cmd.contains("%SystemRoot%\\System32\\tar.exe"));
        assert!(dir_cmd.contains("call :replace_item"));
        assert!(dir_cmd.contains("PLACED_LIST"));
        assert!(dir_cmd.contains("call :remove_placed"));
        assert!(dir_cmd.contains("if /I \"%ITEM%\"==\"data\" exit /b 0"));
        let replace_cmd = build_windows_replace_cmd_script();
        assert!(replace_cmd.contains("@echo off"));
        assert!(replace_cmd.contains("HG_PARENT_PID"));
        assert!(replace_cmd.contains("ping -n 2 127.0.0.1 >nul"));
        assert!(replace_cmd.contains("del /f /q \"%~f0\""));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn dir_mode_updater_downloads_validates_cleans_stale_and_falls_back_to_cmd() {
        let root = temp_root("dir-updater");
        let app_dir = root.join("红果短剧-10.2.6");
        fs::create_dir_all(app_dir.join("data")).unwrap();
        fs::create_dir_all(app_dir.join(".hongguo-update-stage-111-1")).unwrap();
        fs::write(app_dir.join(".hongguo-update-111-1.new.exe"), b"stale").unwrap();
        let exe_path = app_dir.join("红果短剧.exe");
        fs::write(&exe_path, b"MZold").unwrap();
        fs::write(app_dir.join(PORTABLE_MARKER), "portable").unwrap();

        let valid_zip_buf = build_stored_zip(&[
            ("红果短剧-10.2.7/portable.marker", b"portable\n"),
            ("红果短剧-10.2.7/红果短剧.exe", b"MZnew-electron-exe"),
            ("红果短剧-10.2.7/resources/app.asar", b"new-asar"),
        ]);
        let valid_sha = sha256_hex(&valid_zip_buf);

        // Legacy single-exe zip is rejected with a distinct message.
        let legacy_zip_buf =
            build_stored_zip(&[("hongguo-downloader-10.2.7-win-x64.exe", b"MZlegacy")]);
        let legacy_sha = sha256_hex(&legacy_zip_buf);
        let legacy_root = temp_root("dir-legacy");
        let legacy_app = legacy_root.join("红果短剧-10.2.6");
        fs::create_dir_all(&legacy_app).unwrap();
        let legacy_exe = legacy_app.join("红果短剧.exe");
        fs::write(&legacy_exe, b"MZold").unwrap();
        fs::write(legacy_app.join(PORTABLE_MARKER), "portable").unwrap();
        let legacy_http = FakeHttp::new(
            vec![
                Ok(response_with_json(dir_release_json(
                    "v10.2.7",
                    legacy_zip_buf.len(),
                ))),
                Ok(checksum_response(
                    &legacy_sha,
                    "hongguo-downloader-10.2.7-win-x64.zip",
                )),
            ],
            DownloadBehavior::Immediate {
                bytes: legacy_zip_buf.clone(),
                progress_steps: Vec::new(),
                total: Some(legacy_zip_buf.len() as u64),
                error: None,
            },
        );
        let legacy_runner = FakeRunner::new();
        let legacy_updater = WinPortableUpdater::new_with_context(
            WinPortableUpdaterOptions {
                http: legacy_http,
                current_version: "10.2.6".to_string(),
                is_enabled: Box::new(|| true),
                install_blocker: Box::new(String::new),
                emit: Box::new(|_| {}),
                env: HashMap::new(),
                pid: 55501,
                platform: "win32".to_string(),
                quit_app: Arc::new(|| {}),
                runner: legacy_runner,
                relaunch: true,
                temp_dir: legacy_root.clone(),
                now_ms: Box::new(|| 1_800_000_000_000),
            },
            legacy_exe.display().to_string(),
            0,
        );
        let legacy_result = legacy_updater.download("10.2.7");
        assert_eq!(legacy_result["success"], false);
        assert!(legacy_result["error"]
            .as_str()
            .unwrap()
            .contains("不是目录便携版格式"));
        let _ = fs::remove_dir_all(legacy_root);

        let http = FakeHttp::new(
            vec![
                Ok(response_with_json(dir_release_json(
                    "v10.2.7",
                    valid_zip_buf.len(),
                ))),
                Ok(checksum_response(
                    &valid_sha,
                    "hongguo-downloader-10.2.7-win-x64.zip",
                )),
            ],
            DownloadBehavior::Immediate {
                bytes: valid_zip_buf.clone(),
                progress_steps: Vec::new(),
                total: Some(valid_zip_buf.len() as u64),
                error: None,
            },
        );
        let runner = FakeRunner::fail_first();
        let quit = Arc::new(AtomicBool::new(false));
        let quit_clone = quit.clone();
        let updater = WinPortableUpdater::new_with_context(
            WinPortableUpdaterOptions {
                http,
                current_version: "10.2.6".to_string(),
                is_enabled: Box::new(|| true),
                install_blocker: Box::new(String::new),
                emit: Box::new(|_| {}),
                env: HashMap::new(),
                pid: 55502,
                platform: "win32".to_string(),
                quit_app: Arc::new(move || quit_clone.store(true, Ordering::SeqCst)),
                runner: runner.clone(),
                relaunch: true,
                temp_dir: root.clone(),
                now_ms: Box::new(|| 1_800_000_000_000),
            },
            exe_path.display().to_string(),
            0,
        );

        let dl = updater.download("10.2.7");
        assert_eq!(dl["success"], true);
        assert_eq!(dl["state"]["status"], "downloaded");
        let staged = updater.staged_info();
        assert_eq!(staged["stagedMode"], "dir");
        let staged_file = PathBuf::from(staged["stagedFile"].as_str().unwrap());
        assert!(staged_file.to_string_lossy().ends_with(".new.zip"));
        assert!(!app_dir.join(".hongguo-update-stage-111-1").exists());
        assert!(!app_dir.join(".hongguo-update-111-1.new.exe").exists());

        let inst = updater.install();
        assert_eq!(inst["success"], true);
        for _ in 0..200 {
            if quit.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(quit.load(Ordering::SeqCst));
        let spawns = runner.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 2);
        let (program, args, envs) = &spawns[0];
        assert_eq!(program, "powershell.exe");
        let env_map: HashMap<_, _> = envs.iter().cloned().collect();
        assert_eq!(env_map.get("HG_OLD_PID").unwrap(), "55502");
        assert_eq!(
            env_map.get("HG_TARGET_EXE").unwrap(),
            &exe_path.display().to_string()
        );
        assert_eq!(
            env_map.get("HG_TARGET_DIR").unwrap(),
            &app_dir.display().to_string()
        );
        assert!(env_map.get("HG_STAGED_ZIP").unwrap().ends_with(".new.zip"));
        assert!(env_map
            .get("HG_EXTRACT_DIR")
            .unwrap()
            .contains(".hongguo-update-stage-55502-"));
        assert!(env_map
            .get("HG_BACKUP_DIR")
            .unwrap()
            .contains(".hongguo-update-backup-55502-"));
        assert_eq!(env_map.get("HG_RELAUNCH").unwrap(), "1");
        let ps_script_path = PathBuf::from(args.last().unwrap());
        assert!(!ps_script_path.exists());
        assert_eq!(spawns[1].0, "cmd.exe");
        assert_eq!(spawns[1].1[0], "/d");
        assert_eq!(spawns[1].1[1], "/c");
        assert!(Path::new(&spawns[1].1[2]).exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn exe_mode_updater_reports_parent_pid_and_falls_back_to_cmd_when_powershell_fails() {
        let payload = b"MZnew-portable-fallback-content".to_vec();
        let sha = sha256_hex(&payload);
        let http = FakeHttp::new(
            vec![
                Ok(response_with_json(release_json("v10.0.2", payload.len()))),
                Ok(checksum_response(&sha, "红果短剧-10.0.2-便携版.exe")),
            ],
            DownloadBehavior::Immediate {
                bytes: payload.clone(),
                progress_steps: Vec::new(),
                total: Some(payload.len() as u64),
                error: None,
            },
        );
        let root = temp_root("exe-fallback");
        let target_exe = root.join("hongguo.exe");
        fs::write(&target_exe, b"MZold").unwrap();
        let mut env = HashMap::new();
        env.insert(
            "PORTABLE_EXECUTABLE_FILE".to_string(),
            target_exe.display().to_string(),
        );
        let runner = FakeRunner::fail_first();
        let quit = Arc::new(AtomicBool::new(false));
        let quit_clone = quit.clone();
        let updater = WinPortableUpdater::new_with_context(
            WinPortableUpdaterOptions {
                http,
                current_version: "10.0.1".to_string(),
                is_enabled: Box::new(|| true),
                install_blocker: Box::new(String::new),
                emit: Box::new(|_| {}),
                env,
                pid: 43210,
                platform: "win32".to_string(),
                quit_app: Arc::new(move || quit_clone.store(true, Ordering::SeqCst)),
                runner: runner.clone(),
                relaunch: true,
                temp_dir: root.clone(),
                now_ms: Box::new(|| 1_800_000_000_000),
            },
            String::new(),
            12345,
        );
        let dl = updater.download("10.0.2");
        assert_eq!(dl["success"], true);
        let inst = updater.install();
        assert_eq!(inst["success"], true);
        for _ in 0..200 {
            if quit.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(quit.load(Ordering::SeqCst));
        let spawns = runner.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 2);
        let env_map: HashMap<_, _> = spawns[0].2.iter().cloned().collect();
        assert_eq!(env_map.get("HG_PARENT_PID").unwrap(), "12345");
        assert_eq!(spawns[1].0, "cmd.exe");
        assert_eq!(spawns[1].1[0], "/d");
        assert_eq!(spawns[1].1[1], "/c");
        assert!(Path::new(&spawns[1].1[2]).exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn app_update_support_accepts_directory_portable_marker_and_service_ppid_default() {
        let root = temp_root("dir-support");
        let exe_path = root.join("红果短剧.exe");
        fs::write(&exe_path, b"MZapp").unwrap();
        fs::write(root.join(PORTABLE_MARKER), "portable").unwrap();
        let exe_text = exe_path.display().to_string();
        let empty_env = HashMap::new();
        let input = UpdateSupportInput {
            platform: "win32",
            is_packaged: true,
            is_preview: false,
            portable_mode: "portable",
            portable_dir: "",
            env: &empty_env,
            exec_path: &exe_text,
        };
        assert!(app_update_support(&input).supported);

        let http = FakeHttp::new(
            Vec::new(),
            DownloadBehavior::Immediate {
                bytes: Vec::new(),
                progress_steps: Vec::new(),
                total: None,
                error: None,
            },
        );
        let service = crate::update::UpdateService::new(crate::update::UpdateServiceOptions {
            http,
            current_version: "10.2.6".to_string(),
            is_preview: false,
            is_packaged: true,
            platform: "win32".to_string(),
            portable_mode: "portable".to_string(),
            portable_dir: String::new(),
            env: empty_env.clone(),
            exec_path: exe_text.clone(),
            is_enabled: Box::new(|| true),
            is_proxy_startup_fallback: Box::new(|| false),
            is_trusted_sender: Box::new(|| true),
            open_external: Box::new(|_| Ok(())),
            now_ms: Box::new(|| 1_800_000_000_000),
        });
        assert_eq!(service.ppid(), 0);
        let service = service.with_ppid(12345);
        assert_eq!(service.ppid(), 12345);
        assert_eq!(service.app_update_support()["supported"], true);
        assert_eq!(
            service
                .resolve_portable_update_target()
                .map(|target| target.mode),
            Some(PortableMode::Dir)
        );

        fs::remove_file(root.join(PORTABLE_MARKER)).unwrap();
        let unsupported = app_update_support(&input);
        assert!(!unsupported.supported);
        assert!(unsupported.reason.contains("便携版需手动更新"));
        assert_eq!(service.app_update_support()["supported"], false);
        let _ = fs::remove_dir_all(root);
    }
}
