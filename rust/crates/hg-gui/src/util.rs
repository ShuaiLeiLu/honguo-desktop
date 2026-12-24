//! Small shared helpers for JSON views, time formatting and paths.

use chrono::{Local, TimeZone};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn jstr(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

pub fn jstr_at(v: &Value, key: &str) -> Option<String> {
    let s = jstr(v, key);
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

pub fn jbool(v: &Value, key: &str, default: bool) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(default)
}

pub fn ji64(v: &Value, key: &str, default: i64) -> i64 {
    match v.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(default),
        _ => default,
    }
}

pub fn jf64(v: &Value, key: &str, default: f64) -> f64 {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(default),
        _ => default,
    }
}

pub fn jarr(v: &Value, key: &str) -> Vec<Value> {
    v.get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

pub fn jstr_list(v: &Value, key: &str) -> Vec<String> {
    jarr(v, key)
        .into_iter()
        .filter_map(|item| match item {
            Value::String(s) => Some(s),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .collect()
}

pub fn as_i64_value(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

pub fn value_id(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

pub fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

pub fn format_time(seconds: f32) -> String {
    let total = if seconds.is_finite() && seconds > 0.0 {
        seconds.floor() as i64
    } else {
        0
    };
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

pub fn format_bytes(bytes: f64) -> String {
    if !bytes.is_finite() || bytes <= 0.0 {
        return "0 B".into();
    }
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes;
    let mut idx = 0usize;
    while value >= 1024.0 && idx < units.len() - 1 {
        value /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{:.0} {}", value, units[idx])
    } else {
        format!("{:.1} {}", value, units[idx])
    }
}

pub fn format_date_ms(ms: i64, with_time: bool) -> String {
    if ms <= 0 {
        return String::new();
    }
    let Some(dt) = Local.timestamp_millis_opt(ms).single() else {
        return String::new();
    };
    if with_time {
        dt.format("%Y-%m-%d %H:%M").to_string()
    } else {
        dt.format("%Y-%m-%d").to_string()
    }
}

pub fn platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else {
        "linux"
    }
}

pub fn home_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
}

/// Resolve the runtime data directory using the shared portable/legacy plan.
pub fn resolve_data_dir_plan() -> hg_core::portable_data::RuntimeDataDirPlan {
    let env_override = std::env::var_os("HG_GUI_DATA_DIR")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from);
    let exec_path = std::env::current_exe().ok();
    let home = home_dir();
    let app_data = if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA")
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from)
    } else {
        None
    };
    let xdg_config = if cfg!(target_os = "linux") {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from)
    } else {
        None
    };
    hg_core::portable_data::resolve_runtime_data_dir(
        platform(),
        env_override.as_deref(),
        exec_path.as_deref(),
        home.as_deref(),
        app_data.as_deref(),
        xdg_config.as_deref(),
        false,
    )
}

pub fn data_dir() -> std::path::PathBuf {
    resolve_data_dir_plan().dir
}

/// Run the legacy Electron migration for a resolved plan. Kept separate so
/// tests can target temporary directories without touching the real profile.
pub fn migrate_runtime_data(
    plan: &hg_core::portable_data::RuntimeDataDirPlan,
) -> hg_core::portable_data::LegacyMigrationReport {
    if !plan.dir.as_os_str().is_empty() {
        let _ = std::fs::create_dir_all(&plan.dir);
    }
    hg_core::portable_data::ensure_legacy_data_migrated(&plan.dir, &plan.legacy_sources)
}

/// Resolve the production data directory and migrate legacy Electron data
/// once per target directory. Source files are only read, never modified.
pub fn ensure_runtime_data_dir() -> std::path::PathBuf {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static MIGRATED: OnceLock<Mutex<HashSet<std::path::PathBuf>>> = OnceLock::new();
    let plan = resolve_data_dir_plan();
    let target = plan.dir.clone();
    let migrated = MIGRATED.get_or_init(|| Mutex::new(HashSet::new()));
    let already = migrated
        .lock()
        .map(|set| set.contains(&target))
        .unwrap_or(false);
    if !already {
        let _ = migrate_runtime_data(&plan);
        if let Ok(mut set) = migrated.lock() {
            set.insert(target.clone());
        }
    }
    target
}

pub fn media_file(path: &str) -> bool {
    let lower = path.to_lowercase();
    [".mp4", ".mkv", ".webm", ".mov", ".flv", ".ts", ".m4v"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hg-gui-util-{}-{}-{}",
            name,
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn runtime_data_dir_migrates_legacy_electron_profile_once() {
        let root = temp_root("migrate");
        let home = root.join("home");
        let legacy = home.join(".config").join("hongguo-downloader");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(
            legacy.join("data.json"),
            r#"{"settings":{"language":"en"}}"#,
        )
        .unwrap();
        std::fs::write(legacy.join("hongguo.db"), b"sqlite-legacy").unwrap();
        std::fs::write(legacy.join("account-session.json"), r#"{"cookie":"test"}"#).unwrap();

        let plan = hg_core::portable_data::resolve_runtime_data_dir(
            "linux",
            None,
            None,
            Some(&home),
            None,
            None,
            false,
        );
        assert_eq!(
            plan.dir,
            home.join(".local").join("share").join("hongguo-drama-rust")
        );
        assert!(plan.legacy_sources.iter().any(|source| source == &legacy));

        let report = migrate_runtime_data(&plan);
        assert!(report.migrated, "migration failed: {}", report.reason);
        assert!(report.copied.contains(&"data.json".to_string()));
        assert!(report.copied.contains(&"hongguo.db".to_string()));
        assert_eq!(
            std::fs::read_to_string(plan.dir.join("data.json")).unwrap(),
            r#"{"settings":{"language":"en"}}"#
        );
        assert_eq!(
            std::fs::read(plan.dir.join("hongguo.db")).unwrap(),
            b"sqlite-legacy"
        );
        // Source Electron files must stay intact.
        assert_eq!(
            std::fs::read_to_string(legacy.join("data.json")).unwrap(),
            r#"{"settings":{"language":"en"}}"#
        );
        assert!(legacy.join("hongguo.db").exists());

        // Second startup must skip via the marker without recopying.
        let second = migrate_runtime_data(&plan);
        assert!(second.skipped, "second report: {:?}", second.reason);
        assert_eq!(second.reason, "already-migrated");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn runtime_data_dir_does_not_migrate_when_target_already_has_data() {
        let root = temp_root("existing");
        let home = root.join("home");
        let legacy = home.join(".config").join("hongguo-downloader");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("data.json"), "legacy").unwrap();
        let target = home.join(".local").join("share").join("hongguo-drama-rust");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("data.json"), "new").unwrap();

        let plan = hg_core::portable_data::resolve_runtime_data_dir(
            "linux",
            None,
            None,
            Some(&home),
            None,
            None,
            false,
        );
        let report = migrate_runtime_data(&plan);
        assert!(report.skipped);
        assert_eq!(report.reason, "target-has-data");
        assert_eq!(
            std::fs::read_to_string(target.join("data.json")).unwrap(),
            "new"
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
