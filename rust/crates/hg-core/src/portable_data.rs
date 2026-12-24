//! Windows portable data-directory migration compatible with `src/native/portable-data.js`.

use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DATA_FILES: [&str; 6] = [
    "data.json",
    "data.playback.json",
    "danmaku-client.json",
    "account-session.bin",
    "source-packs.json",
    "hongguo.db",
];
pub const PORTABLE_DATA_FOLDER: &str = "data";
pub const PORTABLE_MARKER: &str = "portable.marker";
pub const MIGRATION_SENTINEL: &str = ".migration-incomplete";

fn normalize_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        let mut out = PathBuf::new();
        for component in path.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    out.pop();
                }
                other => out.push(other.as_os_str()),
            }
        }
        out
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

pub fn get_portable_directory(
    env: &HashMap<String, String>,
    platform: &str,
    exec_path: &Path,
) -> String {
    if platform != "win32" {
        return String::new();
    }
    let configured = env
        .get("PORTABLE_EXECUTABLE_DIR")
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    if !configured.is_empty() {
        return normalize_path(Path::new(&configured)).display().to_string();
    }
    if !exec_path.as_os_str().is_empty() {
        if let Some(parent) = exec_path.parent() {
            if parent.join(PORTABLE_MARKER).exists() {
                return parent.display().to_string();
            }
        }
    }
    String::new()
}

pub fn is_writable_directory(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let probe = dir.join(format!(".write-test-{}-{}", std::process::id(), stamp));
    let ok = fs::write(&probe, "ok").is_ok();
    let _ = fs::remove_file(&probe);
    ok
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecoveryResult {
    pub ok: bool,
    pub stuck: Vec<String>,
}

pub fn recover_incomplete_migration(to_dir: &Path) -> RecoveryResult {
    let sentinel = to_dir.join(MIGRATION_SENTINEL);
    if !sentinel.exists() {
        return RecoveryResult {
            ok: true,
            stuck: Vec::new(),
        };
    }
    let names: Option<Vec<String>> = fs::read_to_string(&sentinel)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| {
            value
                .get("files")
                .and_then(|files| files.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(ToString::to_string))
                        .collect()
                })
        });
    let Some(names) = names else {
        return RecoveryResult {
            ok: false,
            stuck: Vec::new(),
        };
    };
    let mut stuck = Vec::new();
    for name in names {
        if !DATA_FILES.contains(&name.as_str()) {
            continue;
        }
        let file = to_dir.join(&name);
        if file.exists() && fs::remove_file(&file).is_err() {
            stuck.push(name);
        }
    }
    if !stuck.is_empty() {
        return RecoveryResult { ok: false, stuck };
    }
    if fs::remove_file(&sentinel).is_err() {
        return RecoveryResult {
            ok: false,
            stuck: vec!["sentinel".to_string()],
        };
    }
    RecoveryResult { ok: true, stuck }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MigrationResult {
    pub copied: Vec<String>,
    pub failed: bool,
}

struct PendingCopy {
    name: String,
    target: PathBuf,
    temporary: PathBuf,
}

pub fn migrate_data_files(from_dir: &Path, to_dir: &Path) -> MigrationResult {
    let mut result = MigrationResult::default();
    if from_dir.as_os_str().is_empty() || to_dir.as_os_str().is_empty() {
        return result;
    }
    if normalize_path(from_dir) == normalize_path(to_dir) {
        return result;
    }
    let mut pending: Vec<PendingCopy> = Vec::new();
    for name in DATA_FILES {
        let source = from_dir.join(name);
        let target = to_dir.join(name);
        let temporary = to_dir.join(format!("{name}.importing"));
        if !source.exists() || target.exists() {
            continue;
        }
        let _ = fs::remove_file(&temporary);
        if fs::copy(&source, &temporary).is_err() {
            for item in &pending {
                let _ = fs::remove_file(&item.temporary);
            }
            result.failed = true;
            return result;
        }
        pending.push(PendingCopy {
            name: name.to_string(),
            target,
            temporary,
        });
    }
    if pending.is_empty() {
        return result;
    }
    let sentinel = to_dir.join(MIGRATION_SENTINEL);
    let sentinel_payload = json!({
        "files": pending.iter().map(|item| item.name.clone()).collect::<Vec<_>>()
    });
    if fs::write(&sentinel, sentinel_payload.to_string()).is_err() {
        for item in &pending {
            let _ = fs::remove_file(&item.temporary);
        }
        result.failed = true;
        return result;
    }
    let mut committed: Vec<&PendingCopy> = Vec::new();
    let mut copied_names = Vec::new();
    for item in &pending {
        if fs::rename(&item.temporary, &item.target).is_err() {
            for done in &committed {
                let _ = fs::remove_file(&done.target);
            }
            for rest in &pending {
                let _ = fs::remove_file(&rest.temporary);
            }
            result.failed = true;
            return result;
        }
        committed.push(item);
        copied_names.push(item.name.clone());
    }
    if fs::remove_file(&sentinel).is_err() {
        result.failed = true;
        return result;
    }
    result.copied = copied_names;
    result
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortableResolution {
    pub mode: String,
    pub dir: String,
    pub reason: String,
    pub copied: Vec<String>,
    pub portable_dir: String,
}

pub fn resolve_portable_data_dir(
    env: &HashMap<String, String>,
    platform: &str,
    default_user_data: &str,
    exec_path: &Path,
) -> PortableResolution {
    let fallback = PortableResolution {
        mode: "default".to_string(),
        dir: default_user_data.to_string(),
        reason: String::new(),
        copied: Vec::new(),
        portable_dir: String::new(),
    };
    if platform != "win32" {
        return fallback;
    }
    let portable_dir = get_portable_directory(env, platform, exec_path);
    if portable_dir.is_empty() {
        return fallback;
    }
    let portable_path = PathBuf::from(&portable_dir);
    let target = portable_path.join(PORTABLE_DATA_FOLDER);
    if !is_writable_directory(&target) {
        return PortableResolution {
            portable_dir,
            reason: "便携版程序目录不可写，已继续使用系统配置目录；请把程序放到有写入权限的位置，或改用安装版。".to_string(),
            ..fallback
        };
    }
    let recovered = recover_incomplete_migration(&target);
    if !recovered.ok {
        return PortableResolution {
            portable_dir,
            reason: "上次便携资料迁移未完成，已继续使用系统配置目录；请检查程序目录的 data 文件夹后重试。".to_string(),
            ..fallback
        };
    }
    let migration = migrate_data_files(Path::new(default_user_data), &target);
    if migration.failed {
        return PortableResolution {
            portable_dir,
            reason:
                "旧资料复制失败，已继续使用系统配置目录；请检查程序目录权限后重启。原文件未删除。"
                    .to_string(),
            ..fallback
        };
    }
    PortableResolution {
        mode: "portable".to_string(),
        dir: target.display().to_string(),
        reason: String::new(),
        copied: migration.copied,
        portable_dir,
    }
}

/// Files that are safe to copy from legacy Electron `userData` directories.
/// `hongguo.db-wal` and `hongguo.db-shm` are copied only when present.
pub const LEGACY_WHITELIST_FILES: [&str; 10] = [
    "data.json",
    "data.playback.json",
    "hongguo.db",
    "hongguo.db-wal",
    "hongguo.db-shm",
    "account-session.json",
    "account-session.bin",
    "source-packs.json",
    "danmaku-client.json",
    "source-pack-state.json",
];

/// Marker written after a successful legacy migration. Its presence makes
/// subsequent startups skip the migration entirely.
pub const LEGACY_MIGRATION_MARKER: &str = ".legacy-electron-migrated.json";
/// Human-readable migration report JSON file written next to the marker.
pub const LEGACY_MIGRATION_REPORT: &str = ".legacy-electron-migration-report.json";
const RUNTIME_DATA_DIR_NAME: &str = "hongguo-drama-rust";

fn normalize_platform(platform: &str) -> &str {
    let trimmed = platform.trim();
    if trimmed.eq_ignore_ascii_case("linux") {
        "linux"
    } else if trimmed.eq_ignore_ascii_case("darwin")
        || trimmed.eq_ignore_ascii_case("macos")
        || trimmed.eq_ignore_ascii_case("mac")
    {
        "darwin"
    } else if trimmed.eq_ignore_ascii_case("win32")
        || trimmed.eq_ignore_ascii_case("windows")
        || trimmed.eq_ignore_ascii_case("win")
    {
        "win32"
    } else {
        trimmed
    }
}

fn dedupe_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut output: Vec<PathBuf> = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    for path in paths {
        if path.as_os_str().is_empty() {
            continue;
        }
        let normalized = normalize_path(&path);
        if seen.iter().any(|existing| existing == &normalized) {
            continue;
        }
        seen.push(normalized);
        output.push(path);
    }
    output
}

/// Legacy Electron `userData` directories that may contain user history.
///
/// Electron uses `app.getPath('userData')` which resolves to:
/// - Linux: `$XDG_CONFIG_HOME/<name>` (default `~/.config/<name>`)
/// - macOS: `~/Library/Application Support/<name>`
/// - Windows: `%APPDATA%/<name>`
///
/// `<name>` is `hongguo-downloader` for stable builds and
/// `hongguo-experience-preview` for preview builds. The historical Chinese
/// folder name is always included as a migration fallback.
pub fn electron_legacy_user_data_dirs(
    platform: &str,
    home: Option<&Path>,
    app_data: Option<&Path>,
    xdg_config: Option<&Path>,
    is_preview: bool,
) -> Vec<PathBuf> {
    let primary = if is_preview {
        "hongguo-experience-preview"
    } else {
        "hongguo-downloader"
    };
    let mut dirs = Vec::new();
    match normalize_platform(platform) {
        "linux" => {
            if let Some(xdg) = xdg_config.filter(|p| !p.as_os_str().is_empty()) {
                dirs.push(xdg.join(primary));
            }
            if let Some(home) = home.filter(|p| !p.as_os_str().is_empty()) {
                dirs.push(home.join(".config").join(primary));
                dirs.push(home.join(".config").join("红果短剧"));
            }
        }
        "darwin" => {
            let base = home
                .filter(|p| !p.as_os_str().is_empty())
                .map(|h| h.join("Library").join("Application Support"))
                .or_else(|| {
                    app_data
                        .filter(|p| !p.as_os_str().is_empty())
                        .map(Path::to_path_buf)
                });
            if let Some(base) = base {
                dirs.push(base.join(primary));
                dirs.push(base.join("红果短剧"));
            }
        }
        "win32" => {
            let base = app_data
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .or_else(|| {
                    home.filter(|p| !p.as_os_str().is_empty())
                        .map(|h| h.join("AppData").join("Roaming"))
                });
            if let Some(base) = base {
                dirs.push(base.join(primary));
                dirs.push(base.join("红果短剧"));
            }
        }
        _ => {}
    }
    dedupe_paths(dirs)
}

fn default_platform_data_dir(
    platform: &str,
    home: Option<&Path>,
    app_data: Option<&Path>,
) -> PathBuf {
    let home = home.filter(|p| !p.as_os_str().is_empty());
    let app_data = app_data.filter(|p| !p.as_os_str().is_empty());
    match normalize_platform(platform) {
        "darwin" => home
            .map(|h| {
                h.join("Library")
                    .join("Application Support")
                    .join(RUNTIME_DATA_DIR_NAME)
            })
            .or_else(|| app_data.map(|d| d.join(RUNTIME_DATA_DIR_NAME)))
            .unwrap_or_else(|| std::env::temp_dir().join(RUNTIME_DATA_DIR_NAME)),
        "win32" => app_data
            .map(|d| d.join(RUNTIME_DATA_DIR_NAME))
            .or_else(|| {
                home.map(|h| {
                    h.join("AppData")
                        .join("Roaming")
                        .join(RUNTIME_DATA_DIR_NAME)
                })
            })
            .unwrap_or_else(|| std::env::temp_dir().join(RUNTIME_DATA_DIR_NAME)),
        _ => home
            .map(|h| h.join(".local").join("share").join(RUNTIME_DATA_DIR_NAME))
            .unwrap_or_else(|| std::env::temp_dir().join(RUNTIME_DATA_DIR_NAME)),
    }
}

fn historical_rust_data_dirs(
    platform: &str,
    home: Option<&Path>,
    app_data: Option<&Path>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = home.filter(|p| !p.as_os_str().is_empty()) {
        // Early Rust builds always used `~/.local/share` on every platform.
        dirs.push(
            home.join(".local")
                .join("share")
                .join(RUNTIME_DATA_DIR_NAME),
        );
    }
    match normalize_platform(platform) {
        "darwin" => {
            if let Some(home) = home.filter(|p| !p.as_os_str().is_empty()) {
                dirs.push(
                    home.join("Library")
                        .join("Application Support")
                        .join(RUNTIME_DATA_DIR_NAME),
                );
            }
        }
        "win32" => {
            if let Some(app_data) = app_data.filter(|p| !p.as_os_str().is_empty()) {
                dirs.push(app_data.join(RUNTIME_DATA_DIR_NAME));
            }
        }
        _ => {}
    }
    dedupe_paths(dirs)
}

fn prepare_legacy_sources(target_dir: &Path, candidates: Vec<PathBuf>) -> Vec<PathBuf> {
    let target_norm = normalize_path(target_dir);
    dedupe_paths(candidates)
        .into_iter()
        .filter(|candidate| normalize_path(candidate) != target_norm)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuntimeDataDirPlan {
    pub mode: String,
    pub dir: PathBuf,
    pub legacy_sources: Vec<PathBuf>,
    pub reason: String,
    pub copied: Vec<String>,
}

/// Resolve the Rust runtime data directory.
///
/// Priority: `HG_GUI_DATA_DIR` > Windows portable directory > platform data dir.
/// All possible legacy Electron `userData` directories and historical Rust
/// directories (excluding the selected target) are returned in
/// `legacy_sources` for [`ensure_legacy_data_migrated`].
pub fn resolve_runtime_data_dir(
    platform: &str,
    env_override: Option<&Path>,
    exec_path: Option<&Path>,
    home: Option<&Path>,
    app_data: Option<&Path>,
    xdg_config: Option<&Path>,
    is_preview: bool,
) -> RuntimeDataDirPlan {
    let normalized_platform = normalize_platform(platform);
    let default_dir = default_platform_data_dir(normalized_platform, home, app_data);
    let mut candidates =
        electron_legacy_user_data_dirs(normalized_platform, home, app_data, xdg_config, is_preview);
    candidates.extend(historical_rust_data_dirs(
        normalized_platform,
        home,
        app_data,
    ));
    candidates.push(default_dir.clone());

    let env_dir = env_override
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| {
            std::env::var_os("HG_GUI_DATA_DIR")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        });
    if let Some(dir) = env_dir {
        let legacy_sources = prepare_legacy_sources(&dir, candidates);
        return RuntimeDataDirPlan {
            mode: "env".to_string(),
            dir,
            legacy_sources,
            reason: String::new(),
            copied: Vec::new(),
        };
    }

    if normalized_platform == "win32" {
        let env: HashMap<String, String> = std::env::vars()
            .filter(|(key, _)| key == "PORTABLE_EXECUTABLE_DIR")
            .collect();
        let exec = exec_path.unwrap_or_else(|| Path::new(""));
        let portable =
            resolve_portable_data_dir(&env, "win32", &default_dir.display().to_string(), exec);
        if portable.mode == "portable" {
            let dir = PathBuf::from(&portable.dir);
            let legacy_sources = prepare_legacy_sources(&dir, candidates);
            return RuntimeDataDirPlan {
                mode: "portable".to_string(),
                dir,
                legacy_sources,
                reason: portable.reason,
                copied: portable.copied,
            };
        }
        let legacy_sources = prepare_legacy_sources(&default_dir, candidates);
        return RuntimeDataDirPlan {
            mode: "default".to_string(),
            dir: default_dir,
            legacy_sources,
            reason: portable.reason,
            copied: portable.copied,
        };
    }

    let legacy_sources = prepare_legacy_sources(&default_dir, candidates);
    RuntimeDataDirPlan {
        mode: "default".to_string(),
        dir: default_dir,
        legacy_sources,
        reason: String::new(),
        copied: Vec::new(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LegacyMigrationReport {
    pub migrated: bool,
    pub skipped: bool,
    pub failed: bool,
    pub reason: String,
    pub target_dir: PathBuf,
    pub source_dir: Option<PathBuf>,
    pub source_dirs: Vec<PathBuf>,
    pub copied: Vec<String>,
    pub report_path: Option<PathBuf>,
    pub timestamp: String,
}

struct LegacyPending {
    name: String,
    source: PathBuf,
    target: PathBuf,
}

fn legacy_temp_stamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn cleanup_temp_files(paths: &[PathBuf]) {
    for path in paths {
        let _ = fs::remove_file(path);
    }
}

/// Copy whitelisted user data from legacy Electron directories into the Rust
/// runtime directory exactly once.
///
/// Migration is skipped when the marker exists or when the target already has
/// `hongguo.db` or `data.json`. Source files are only read, never modified or
/// deleted. Files are staged to temporary files and atomically renamed.
pub fn ensure_legacy_data_migrated(
    target_dir: &Path,
    legacy_sources: &[PathBuf],
) -> LegacyMigrationReport {
    let mut report = LegacyMigrationReport {
        target_dir: target_dir.to_path_buf(),
        ..LegacyMigrationReport::default()
    };
    if target_dir.as_os_str().is_empty() {
        report.skipped = true;
        report.reason = "invalid-target".to_string();
        return report;
    }
    let marker = target_dir.join(LEGACY_MIGRATION_MARKER);
    if marker.exists() {
        report.skipped = true;
        report.reason = "already-migrated".to_string();
        return report;
    }
    if target_dir.join("hongguo.db").exists() || target_dir.join("data.json").exists() {
        report.skipped = true;
        report.reason = "target-has-data".to_string();
        return report;
    }

    let target_norm = normalize_path(target_dir);
    let mut pending: Vec<LegacyPending> = Vec::new();
    let mut source_dirs: Vec<PathBuf> = Vec::new();
    // SQLite sidecars (`-wal`/`-shm`) belong to the exact database file that
    // was selected. Choose the database source directory first and only copy
    // its own sidecars; never mix a database from one directory with a WAL
    // or SHM file from another directory.
    let target_db = target_dir.join("hongguo.db");
    let chosen_db_source: Option<&PathBuf> = if target_db.exists() {
        None
    } else {
        legacy_sources.iter().find(|source_dir| {
            if source_dir.as_os_str().is_empty() || normalize_path(source_dir) == target_norm {
                return false;
            }
            let source_file = source_dir.join("hongguo.db");
            if !source_file.exists() || !source_file.is_file() {
                return false;
            }
            normalize_path(&source_file) != normalize_path(&target_db)
        })
    };
    for name in LEGACY_WHITELIST_FILES {
        let target_file = target_dir.join(name);
        if target_file.exists() {
            continue;
        }
        let candidate_sources: Vec<&PathBuf> =
            if name == "hongguo.db" || name == "hongguo.db-wal" || name == "hongguo.db-shm" {
                chosen_db_source.into_iter().collect()
            } else {
                legacy_sources.iter().collect()
            };
        for source_dir in candidate_sources {
            if source_dir.as_os_str().is_empty() {
                continue;
            }
            let source_norm = normalize_path(source_dir);
            if source_norm == target_norm {
                continue;
            }
            let source_file = source_dir.join(name);
            if !source_file.exists() || !source_file.is_file() {
                continue;
            }
            if normalize_path(&source_file) == normalize_path(&target_file) {
                continue;
            }
            pending.push(LegacyPending {
                name: name.to_string(),
                source: source_file,
                target: target_file.clone(),
            });
            if !source_dirs
                .iter()
                .any(|existing| normalize_path(existing) == source_norm)
            {
                source_dirs.push(source_dir.clone());
            }
            break;
        }
    }
    if pending.is_empty() {
        report.skipped = true;
        report.reason = "no-legacy-data".to_string();
        return report;
    }
    if let Err(error) = fs::create_dir_all(target_dir) {
        report.failed = true;
        report.reason = format!("create-directory-failed: {error}");
        return report;
    }

    let stamp = legacy_temp_stamp();
    let pid = std::process::id();
    let mut staged: Vec<PathBuf> = Vec::new();
    for item in &pending {
        let temporary = target_dir.join(format!(
            ".{}.legacy-importing.{}.{}.tmp",
            item.name, pid, stamp
        ));
        let _ = fs::remove_file(&temporary);
        if let Err(error) = fs::copy(&item.source, &temporary) {
            cleanup_temp_files(&staged);
            let _ = fs::remove_file(&temporary);
            report.failed = true;
            report.reason = format!("copy-failed: {error}");
            return report;
        }
        staged.push(temporary);
    }

    let timestamp = chrono::Utc::now().to_rfc3339();
    let copied_names: Vec<String> = pending.iter().map(|item| item.name.clone()).collect();
    let first_source = source_dirs.first().cloned();
    let report_json = json!({
        "migrated": true,
        "targetDir": target_dir.display().to_string(),
        "sourceDir": first_source.as_ref().map(|p| p.display().to_string()),
        "sourceDirs": source_dirs.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "sources": source_dirs.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "files": copied_names.clone(),
        "copied": copied_names.clone(),
        "copiedFiles": copied_names.clone(),
        "timestamp": timestamp.clone(),
    });
    let report_text = report_json.to_string();
    let report_final = target_dir.join(LEGACY_MIGRATION_REPORT);
    let report_tmp = target_dir.join(format!(".legacy-migration-report.{}.{}.tmp", pid, stamp));
    let marker_tmp = target_dir.join(format!(".legacy-electron-migrated.{}.{}.tmp", pid, stamp));
    for temporary in [&report_tmp, &marker_tmp] {
        let _ = fs::remove_file(temporary);
    }
    if let Err(error) =
        fs::write(&report_tmp, &report_text).and_then(|_| fs::write(&marker_tmp, &report_text))
    {
        cleanup_temp_files(&staged);
        let _ = fs::remove_file(&report_tmp);
        let _ = fs::remove_file(&marker_tmp);
        report.failed = true;
        report.reason = format!("report-write-failed: {error}");
        return report;
    }

    let mut committed: Vec<PathBuf> = Vec::new();
    for (item, temporary) in pending.iter().zip(staged.iter()) {
        if let Err(error) = fs::rename(temporary, &item.target) {
            cleanup_temp_files(&staged);
            for target in &committed {
                let _ = fs::remove_file(target);
            }
            let _ = fs::remove_file(&report_tmp);
            let _ = fs::remove_file(&marker_tmp);
            report.failed = true;
            report.reason = format!("commit-failed: {error}");
            return report;
        }
        committed.push(item.target.clone());
    }
    if let Err(error) = fs::rename(&report_tmp, &report_final) {
        for target in &committed {
            let _ = fs::remove_file(target);
        }
        cleanup_temp_files(&staged);
        let _ = fs::remove_file(&report_tmp);
        let _ = fs::remove_file(&marker_tmp);
        report.failed = true;
        report.reason = format!("report-commit-failed: {error}");
        return report;
    }
    if let Err(error) = fs::rename(&marker_tmp, &marker) {
        for target in &committed {
            let _ = fs::remove_file(target);
        }
        let _ = fs::remove_file(&report_final);
        let _ = fs::remove_file(&marker_tmp);
        report.failed = true;
        report.reason = format!("marker-commit-failed: {error}");
        return report;
    }

    report.migrated = true;
    report.source_dir = first_source;
    report.source_dirs = source_dirs;
    report.copied = copied_names;
    report.report_path = Some(report_final);
    report.timestamp = timestamp;
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hg-core-portable-{}-{}-{}",
            name,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn non_windows_always_uses_default_data_directory() {
        let env = HashMap::new();
        let result =
            resolve_portable_data_dir(&env, "linux", "/default", Path::new("/app/hongguo"));
        assert_eq!(result.mode, "default");
        assert_eq!(result.dir, "/default");
        assert_eq!(result.portable_dir, "");
    }

    #[test]
    fn windows_portable_migrates_missing_files_without_deleting_old_data() {
        let root = temp_dir("migrate");
        let system = root.join("system");
        let portable = root.join("portable");
        fs::create_dir_all(&system).unwrap();
        fs::create_dir_all(&portable).unwrap();
        fs::write(system.join("data.json"), "{\"settings\":{}}").unwrap();
        fs::write(system.join("hongguo.db"), "db").unwrap();
        fs::create_dir_all(portable.join("data")).unwrap();
        fs::write(
            portable.join("data").join("data.json"),
            "{\"settings\":{\"existing\":true}}",
        )
        .unwrap();
        let mut env = HashMap::new();
        env.insert(
            "PORTABLE_EXECUTABLE_DIR".to_string(),
            portable.display().to_string(),
        );
        let result = resolve_portable_data_dir(
            &env,
            "win32",
            &system.display().to_string(),
            Path::new("C:/missing/app.exe"),
        );
        assert_eq!(result.mode, "portable");
        assert_eq!(result.copied, vec!["hongguo.db"]);
        assert_eq!(
            fs::read_to_string(portable.join("data").join("data.json")).unwrap(),
            "{\"settings\":{\"existing\":true}}"
        );
        assert_eq!(
            fs::read_to_string(portable.join("data").join("hongguo.db")).unwrap(),
            "db"
        );
        assert!(system.join("data.json").exists());
        assert!(system.join("hongguo.db").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn incomplete_migration_sentinel_blocks_and_recovers() {
        let root = temp_dir("sentinel");
        let target = root.join("data");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("data.json"), "partial").unwrap();
        fs::write(target.join(MIGRATION_SENTINEL), "not json").unwrap();
        assert!(!recover_incomplete_migration(&target).ok);
        fs::write(
            target.join(MIGRATION_SENTINEL),
            json!({"files": ["data.json"]}).to_string(),
        )
        .unwrap();
        let recovered = recover_incomplete_migration(&target);
        assert!(recovered.ok);
        assert!(!target.join("data.json").exists());
        assert!(!target.join(MIGRATION_SENTINEL).exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn portable_marker_detects_directory_next_to_executable() {
        let root = temp_dir("marker");
        fs::write(root.join(PORTABLE_MARKER), "").unwrap();
        let env = HashMap::new();
        let found = get_portable_directory(&env, "win32", &root.join("hongguo.exe"));
        assert_eq!(found, root.display().to_string());
        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn electron_legacy_directories_match_platform_user_data_layout() {
        let home = Path::new("/home/tester");
        let app_data = Path::new("/appdata");
        let xdg = Path::new("/xdg-config");
        assert_eq!(
            electron_legacy_user_data_dirs("linux", Some(home), Some(app_data), Some(xdg), false),
            vec![
                PathBuf::from("/xdg-config/hongguo-downloader"),
                PathBuf::from("/home/tester/.config/hongguo-downloader"),
                PathBuf::from("/home/tester/.config/红果短剧"),
            ]
        );
        assert_eq!(
            electron_legacy_user_data_dirs("linux", Some(home), Some(app_data), Some(xdg), true),
            vec![
                PathBuf::from("/xdg-config/hongguo-experience-preview"),
                PathBuf::from("/home/tester/.config/hongguo-experience-preview"),
                PathBuf::from("/home/tester/.config/红果短剧"),
            ]
        );
        assert_eq!(
            electron_legacy_user_data_dirs("darwin", Some(home), Some(app_data), Some(xdg), false),
            vec![
                PathBuf::from("/home/tester/Library/Application Support/hongguo-downloader"),
                PathBuf::from("/home/tester/Library/Application Support/红果短剧"),
            ]
        );
        assert_eq!(
            electron_legacy_user_data_dirs("win32", Some(home), Some(app_data), Some(xdg), false),
            vec![
                PathBuf::from("/appdata/hongguo-downloader"),
                PathBuf::from("/appdata/红果短剧"),
            ]
        );
        // Duplicate XDG config path is deduplicated.
        assert_eq!(
            electron_legacy_user_data_dirs(
                "linux",
                Some(Path::new("/home/tester/.config").parent().unwrap()),
                None,
                Some(Path::new("/home/tester/.config")),
                false
            )
            .len(),
            2
        );
    }

    #[test]
    fn runtime_data_dir_priority_env_portable_and_default() {
        let root = temp_dir("runtime-plan");
        let home = root.join("home");
        let app_data = root.join("appdata");
        let xdg = root.join("xdg");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(&xdg).unwrap();

        let linux_default = resolve_runtime_data_dir(
            "linux",
            None,
            None,
            Some(&home),
            Some(&app_data),
            Some(&xdg),
            false,
        );
        assert_eq!(linux_default.mode, "default");
        assert_eq!(
            linux_default.dir,
            home.join(".local").join("share").join("hongguo-drama-rust")
        );
        assert!(linux_default
            .legacy_sources
            .contains(&xdg.join("hongguo-downloader")));
        assert!(linux_default
            .legacy_sources
            .contains(&home.join(".config").join("hongguo-downloader")));
        assert!(linux_default
            .legacy_sources
            .contains(&home.join(".config").join("红果短剧")));
        assert!(!linux_default.legacy_sources.contains(&linux_default.dir));

        let override_dir = root.join("override");
        let env_plan = resolve_runtime_data_dir(
            "linux",
            Some(&override_dir),
            None,
            Some(&home),
            Some(&app_data),
            Some(&xdg),
            false,
        );
        assert_eq!(env_plan.mode, "env");
        assert_eq!(env_plan.dir, override_dir);
        assert!(env_plan.legacy_sources.contains(&linux_default.dir));
        assert!(env_plan
            .legacy_sources
            .contains(&xdg.join("hongguo-downloader")));
        assert!(!env_plan.legacy_sources.contains(&override_dir));

        let mac_plan = resolve_runtime_data_dir(
            "darwin",
            None,
            None,
            Some(&home),
            Some(&app_data),
            Some(&xdg),
            false,
        );
        assert_eq!(
            mac_plan.dir,
            home.join("Library")
                .join("Application Support")
                .join("hongguo-drama-rust")
        );
        assert!(mac_plan.legacy_sources.contains(
            &home
                .join("Library")
                .join("Application Support")
                .join("hongguo-downloader")
        ));
        assert!(mac_plan
            .legacy_sources
            .contains(&home.join(".local").join("share").join("hongguo-drama-rust")));

        let portable_dir = root.join("portable-app");
        fs::create_dir_all(&portable_dir).unwrap();
        fs::write(portable_dir.join(PORTABLE_MARKER), "").unwrap();
        let portable_plan = resolve_runtime_data_dir(
            "win32",
            None,
            Some(&portable_dir.join("hongguo.exe")),
            Some(&home),
            Some(&app_data),
            Some(&xdg),
            false,
        );
        assert_eq!(portable_plan.mode, "portable");
        assert_eq!(portable_plan.dir, portable_dir.join("data"));
        assert!(portable_plan
            .legacy_sources
            .contains(&app_data.join("hongguo-downloader")));
        assert!(portable_plan
            .legacy_sources
            .contains(&app_data.join("红果短剧")));
        assert!(portable_plan
            .legacy_sources
            .contains(&app_data.join("hongguo-drama-rust")));
        assert!(!portable_plan.legacy_sources.contains(&portable_plan.dir));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_migration_copies_whitelisted_files_without_touching_source() {
        let root = temp_dir("legacy-migrate");
        let legacy = root.join("legacy");
        let target = root.join("target");
        fs::create_dir_all(&legacy).unwrap();
        let files = [
            "data.json",
            "data.playback.json",
            "hongguo.db",
            "hongguo.db-wal",
            "hongguo.db-shm",
            "account-session.json",
            "source-packs.json",
            "danmaku-client.json",
            "source-pack-state.json",
        ];
        for name in files {
            fs::write(legacy.join(name), format!("content:{name}")).unwrap();
        }
        fs::write(legacy.join("ignored.txt"), "not migrated").unwrap();

        let report = ensure_legacy_data_migrated(&target, std::slice::from_ref(&legacy));
        assert!(report.migrated);
        assert!(!report.skipped);
        assert!(!report.failed);
        assert_eq!(report.source_dir, Some(legacy.clone()));
        assert_eq!(
            report.copied,
            files.iter().map(|s| s.to_string()).collect::<Vec<_>>()
        );
        for name in files {
            assert_eq!(
                fs::read_to_string(target.join(name)).unwrap(),
                format!("content:{name}")
            );
            assert_eq!(
                fs::read_to_string(legacy.join(name)).unwrap(),
                format!("content:{name}")
            );
            assert!(legacy.join(name).exists());
        }
        assert!(!target.join("ignored.txt").exists());
        assert!(target.join(LEGACY_MIGRATION_MARKER).exists());
        let report_path = target.join(LEGACY_MIGRATION_REPORT);
        assert!(report_path.exists());
        let parsed: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&report_path).unwrap()).unwrap();
        assert_eq!(
            parsed["sourceDir"].as_str(),
            Some(legacy.display().to_string().as_str())
        );
        assert!(parsed["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some("data.json")));
        assert!(!parsed["timestamp"].as_str().unwrap_or("").is_empty());

        // A repeated call is idempotent and does not overwrite migrated data.
        fs::write(legacy.join("data.json"), "mutated source").unwrap();
        let second = ensure_legacy_data_migrated(&target, std::slice::from_ref(&legacy));
        assert!(!second.migrated);
        assert!(second.skipped);
        assert_eq!(second.reason, "already-migrated");
        assert_eq!(
            fs::read_to_string(target.join("data.json")).unwrap(),
            "content:data.json"
        );
        assert_eq!(
            fs::read_to_string(legacy.join("data.json")).unwrap(),
            "mutated source"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_migration_skips_target_with_existing_data_or_marker() {
        let root = temp_dir("legacy-skip");
        let legacy = root.join("legacy");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("data.json"), "old").unwrap();
        fs::write(legacy.join("hongguo.db"), "old-db").unwrap();

        let target_with_data = root.join("target-data");
        fs::create_dir_all(&target_with_data).unwrap();
        fs::write(target_with_data.join("data.json"), "keep").unwrap();
        let report = ensure_legacy_data_migrated(&target_with_data, std::slice::from_ref(&legacy));
        assert!(!report.migrated);
        assert!(report.skipped);
        assert_eq!(report.reason, "target-has-data");
        assert_eq!(
            fs::read_to_string(target_with_data.join("data.json")).unwrap(),
            "keep"
        );
        assert!(!target_with_data.join("hongguo.db").exists());
        assert!(!target_with_data.join(LEGACY_MIGRATION_MARKER).exists());

        let target_with_marker = root.join("target-marker");
        fs::create_dir_all(&target_with_marker).unwrap();
        fs::write(target_with_marker.join(LEGACY_MIGRATION_MARKER), "{}").unwrap();
        let report =
            ensure_legacy_data_migrated(&target_with_marker, std::slice::from_ref(&legacy));
        assert!(!report.migrated);
        assert!(report.skipped);
        assert_eq!(report.reason, "already-migrated");
        assert!(!target_with_marker.join("data.json").exists());

        let target_empty = root.join("target-empty");
        let report = ensure_legacy_data_migrated(&target_empty, &[root.join("missing")]);
        assert!(!report.migrated);
        assert!(report.skipped);
        assert_eq!(report.reason, "no-legacy-data");
        assert!(!target_empty.join(LEGACY_MIGRATION_MARKER).exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn runtime_plan_migrates_electron_data_into_env_override_with_multiple_sources() {
        let root = temp_dir("legacy-integration");
        let home = root.join("home");
        let xdg = root.join("xdg");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&xdg).unwrap();
        let legacy_electron = xdg.join("hongguo-downloader");
        let legacy_chinese = home.join(".config").join("红果短剧");
        fs::create_dir_all(&legacy_electron).unwrap();
        fs::create_dir_all(&legacy_chinese).unwrap();
        fs::write(legacy_electron.join("data.json"), "electron-data").unwrap();
        fs::write(legacy_electron.join("hongguo.db"), "electron-db").unwrap();
        fs::write(legacy_electron.join("hongguo.db-wal"), "electron-wal").unwrap();
        fs::write(legacy_chinese.join("source-packs.json"), "packs").unwrap();
        let target = root.join("rust-target");
        let plan = resolve_runtime_data_dir(
            "linux",
            Some(&target),
            None,
            Some(&home),
            None,
            Some(&xdg),
            false,
        );
        assert_eq!(plan.mode, "env");
        let report = ensure_legacy_data_migrated(&plan.dir, &plan.legacy_sources);
        assert!(report.migrated, "migration failed: {}", report.reason);
        assert_eq!(report.source_dirs.len(), 2);
        assert_eq!(
            fs::read_to_string(target.join("data.json")).unwrap(),
            "electron-data"
        );
        assert_eq!(
            fs::read_to_string(target.join("hongguo.db-wal")).unwrap(),
            "electron-wal"
        );
        assert_eq!(
            fs::read_to_string(target.join("source-packs.json")).unwrap(),
            "packs"
        );
        assert_eq!(
            fs::read_to_string(legacy_electron.join("data.json")).unwrap(),
            "electron-data"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_migration_never_mixes_sqlite_sidecars_from_another_source() {
        let root = temp_dir("legacy-sqlite-mix");
        let source_a = root.join("source-a");
        let source_b = root.join("source-b");
        let target = root.join("target");
        fs::create_dir_all(&source_a).unwrap();
        fs::create_dir_all(&source_b).unwrap();
        fs::write(source_a.join("hongguo.db"), "db-from-a").unwrap();
        fs::write(source_b.join("hongguo.db-wal"), "wal-from-b").unwrap();
        fs::write(source_b.join("hongguo.db-shm"), "shm-from-b").unwrap();
        fs::write(source_b.join("data.json"), "data-from-b").unwrap();

        let report = ensure_legacy_data_migrated(&target, &[source_a.clone(), source_b.clone()]);
        assert!(report.migrated, "migration failed: {}", report.reason);
        assert_eq!(
            fs::read_to_string(target.join("hongguo.db")).unwrap(),
            "db-from-a"
        );
        assert!(!target.join("hongguo.db-wal").exists());
        assert!(!target.join("hongguo.db-shm").exists());
        assert_eq!(
            fs::read_to_string(target.join("data.json")).unwrap(),
            "data-from-b"
        );
        assert_eq!(
            fs::read_to_string(source_b.join("hongguo.db-wal")).unwrap(),
            "wal-from-b"
        );
        assert_eq!(
            fs::read_to_string(source_b.join("hongguo.db-shm")).unwrap(),
            "shm-from-b"
        );
        assert!(report.copied.contains(&"hongguo.db".to_string()));
        assert!(report.copied.contains(&"data.json".to_string()));
        assert!(!report.copied.contains(&"hongguo.db-wal".to_string()));
        assert!(!report.copied.contains(&"hongguo.db-shm".to_string()));
        fs::remove_dir_all(root).unwrap();
    }
}
