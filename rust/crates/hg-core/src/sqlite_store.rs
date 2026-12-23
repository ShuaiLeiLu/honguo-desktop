//! SQLite persistence compatible with `src/native/sqlite-store.js`.

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DB_FILENAME: &str = "hongguo.db";

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS kv (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS progress (
  series_id TEXT PRIMARY KEY,
  vid TEXT DEFAULT '',
  vid_index INTEGER DEFAULT 0,
  position REAL DEFAULT 0,
  duration REAL DEFAULT 0,
  updated_at INTEGER NOT NULL,
  synced INTEGER DEFAULT 0,
  payload TEXT DEFAULT '{}'
);

CREATE TABLE IF NOT EXISTS pending_sync (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  kind TEXT NOT NULL,
  target_id TEXT NOT NULL,
  payload TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  attempts INTEGER DEFAULT 0,
  last_error TEXT DEFAULT '',
  UNIQUE(kind, target_id)
);

CREATE TABLE IF NOT EXISTS downloads (
  id TEXT PRIMARY KEY,
  series_id TEXT DEFAULT '',
  vid TEXT DEFAULT '',
  vid_index INTEGER DEFAULT 0,
  status TEXT DEFAULT '',
  save_path TEXT DEFAULT '',
  has_danmaku INTEGER DEFAULT 0,
  has_comments INTEGER DEFAULT 0,
  updated_at INTEGER NOT NULL,
  payload TEXT DEFAULT '{}'
);

CREATE INDEX IF NOT EXISTS idx_pending_kind ON pending_sync(kind, created_at);
CREATE INDEX IF NOT EXISTS idx_downloads_series ON downloads(series_id, vid_index);
"#;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn open_and_verify(db_path: &Path) -> Result<Connection, rusqlite::Error> {
    let db = Connection::open(db_path)?;
    let check: Option<String> = db
        .query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))
        .optional()?;
    let result = check.unwrap_or_default();
    if result.to_lowercase() != "ok" {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(11),
            Some(format!("SQLite integrity_check failed: {result}")),
        ));
    }
    db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
    db.execute_batch(SCHEMA_SQL)?;
    Ok(db)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreStatus {
    pub healthy: bool,
    pub integrity_ok: bool,
    pub repaired: bool,
    pub backup_path: String,
    pub message: String,
    pub pending_count: i64,
    pub db_path: String,
    pub closed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingItem {
    pub id: i64,
    pub kind: String,
    pub target_id: String,
    pub payload: Value,
    pub created_at: i64,
    pub attempts: i64,
    pub last_error: String,
}

impl PendingItem {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "kind": self.kind,
            "targetId": self.target_id,
            "payload": self.payload,
            "createdAt": self.created_at,
            "attempts": self.attempts,
            "lastError": self.last_error,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FlushResult {
    pub total: usize,
    pub synced: usize,
    pub failed: usize,
}

pub struct SqliteStore {
    db_path: PathBuf,
    db: Option<Connection>,
    healthy: bool,
    repaired: bool,
    backup_path: String,
    message: String,
    closed: bool,
}

impl SqliteStore {
    pub fn open(user_data_dir: &Path, filename: Option<&str>) -> Result<Self, rusqlite::Error> {
        let db_path = user_data_dir.join(filename.unwrap_or(DB_FILENAME));
        if let Some(parent) = db_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut repaired = false;
        let mut backup_path = String::new();
        let mut message = String::new();
        let db = match open_and_verify(&db_path) {
            Ok(connection) => {
                return Ok(Self {
                    db_path,
                    db: Some(connection),
                    healthy: true,
                    repaired,
                    backup_path,
                    message,
                    closed: false,
                });
            }
            Err(error) => {
                repaired = true;
                message = error.to_string();
                backup_path = format!("{}.corrupt-{}.bak", db_path.display(), now_ms());
                for suffix in ["", "-wal", "-shm"] {
                    let src = PathBuf::from(format!("{}{}", db_path.display(), suffix));
                    if src.exists() {
                        if suffix.is_empty() {
                            let _ = fs::rename(&src, &backup_path);
                        } else {
                            let _ = fs::remove_file(&src);
                        }
                    }
                }
                open_and_verify(&db_path)?
            }
        };
        Ok(Self {
            db_path,
            db: Some(db),
            healthy: false,
            repaired,
            backup_path,
            message,
            closed: false,
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    fn conn(&self) -> Option<&Connection> {
        if self.closed {
            None
        } else {
            self.db.as_ref()
        }
    }

    pub fn get_kv(&self, key: &str) -> Option<Value> {
        let conn = self.conn()?;
        let text: Option<String> = conn
            .query_row("SELECT value FROM kv WHERE key = ?", params![key], |row| {
                row.get(0)
            })
            .optional()
            .ok()
            .flatten();
        text.and_then(|value| serde_json::from_str(&value).ok())
    }

    pub fn set_kv(&self, key: &str, value: Option<&Value>) {
        let Some(conn) = self.conn() else { return };
        match value {
            None | Some(Value::Null) => {
                let _ = conn.execute("DELETE FROM kv WHERE key = ?", params![key]);
            }
            Some(value) => {
                let serialized = value.to_string();
                let _ = conn.execute(
                    "INSERT INTO kv(key, value, updated_at) VALUES (?, ?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                    params![key, serialized, now_ms()],
                );
            }
        }
    }

    pub fn save_progress(&self, series_id: &str, data: &Value, synced: bool) {
        if series_id.is_empty() {
            return;
        }
        let Some(conn) = self.conn() else { return };
        let obj = data.as_object();
        let read_string = |key: &str| -> String {
            obj.and_then(|map| map.get(key))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let vid = read_string("vid");
        let number = |keys: &[&str]| -> f64 {
            obj.and_then(|map| {
                keys.iter().find_map(|key| match map.get(*key) {
                    Some(Value::Number(n)) => n.as_f64(),
                    Some(Value::String(s)) => s.parse::<f64>().ok(),
                    _ => None,
                })
            })
            .unwrap_or(0.0)
        };
        let vid_index = number(&["vid_index", "vidIndex"]);
        let position = number(&["position", "currentTime"]);
        let duration = number(&["duration"]);
        let raw_updated = number(&["updatedAt"]);
        let updated_at = if raw_updated.is_finite() && raw_updated != 0.0 {
            raw_updated as i64
        } else {
            now_ms()
        };
        let payload = data.to_string();
        let _ = conn.execute(
            "INSERT INTO progress(series_id, vid, vid_index, position, duration, updated_at, synced, payload)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(series_id) DO UPDATE SET
               vid = excluded.vid, vid_index = excluded.vid_index, position = excluded.position,
               duration = excluded.duration, updated_at = excluded.updated_at,
               synced = excluded.synced, payload = excluded.payload",
            params![
                series_id,
                vid,
                vid_index as i64,
                position,
                duration,
                updated_at,
                if synced { 1 } else { 0 },
                payload
            ],
        );
    }

    pub fn get_progress(&self, series_id: &str) -> Option<Value> {
        if series_id.is_empty() {
            return None;
        }
        let conn = self.conn()?;
        let (payload, synced): (String, i64) = conn
            .query_row(
                "SELECT payload, synced FROM progress WHERE series_id = ?",
                params![series_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()?;
        let mut value = serde_json::from_str::<Value>(&payload)
            .ok()?
            .as_object()
            .cloned()
            .unwrap_or_default();
        value.insert("synced".to_string(), Value::Bool(synced != 0));
        Some(Value::Object(value))
    }

    pub fn list_progress(&self, limit: i64) -> Vec<Value> {
        let Some(conn) = self.conn() else {
            return Vec::new();
        };
        let limit = limit.clamp(1, 1000);
        let Ok(mut statement) = conn.prepare(
            "SELECT series_id, vid, vid_index, position, duration, updated_at, synced, payload FROM progress ORDER BY updated_at DESC LIMIT ?",
        ) else {
            return Vec::new();
        };
        let rows = statement.query_map(params![limit], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, f64>(3)?,
                row.get::<_, f64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, String>(7)?,
            ))
        });
        let mut result = Vec::new();
        if let Ok(rows) = rows {
            for row in rows.flatten() {
                let (series_id, vid, vid_index, position, duration, updated_at, synced, payload) =
                    row;
                let mut map = serde_json::from_str::<Value>(&payload)
                    .ok()
                    .and_then(|value| value.as_object().cloned())
                    .unwrap_or_default();
                map.insert("seriesId".to_string(), Value::String(series_id));
                map.insert("vid".to_string(), Value::String(vid));
                map.insert("vidIndex".to_string(), Value::from(vid_index));
                map.insert("position".to_string(), Value::from(position));
                map.insert("duration".to_string(), Value::from(duration));
                map.insert("updatedAt".to_string(), Value::from(updated_at));
                map.insert("synced".to_string(), Value::Bool(synced != 0));
                result.push(Value::Object(map));
            }
        }
        result
    }

    pub fn sync_downloads_snapshot(&self, tasks: &[Value]) -> Result<(), rusqlite::Error> {
        let Some(conn) = self.conn() else {
            return Ok(());
        };
        let now = now_ms();
        conn.execute_batch("BEGIN")?;
        let result: Result<(), rusqlite::Error> = (|| {
            let mut statement = conn.prepare(
                "INSERT INTO downloads(id, series_id, vid, vid_index, status, save_path, has_danmaku, has_comments, updated_at, payload)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(id) DO UPDATE SET
                   series_id = excluded.series_id, vid = excluded.vid, vid_index = excluded.vid_index,
                   status = excluded.status, save_path = excluded.save_path,
                   has_danmaku = excluded.has_danmaku, has_comments = excluded.has_comments,
                   updated_at = excluded.updated_at, payload = excluded.payload",
            )?;
            for task in tasks {
                let Some(obj) = task.as_object() else {
                    continue;
                };
                let Some(id) = obj.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let info = obj.get("hongguoInfo").and_then(Value::as_object);
                let series_id = info
                    .and_then(|i| i.get("series_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let vid = info
                    .and_then(|i| i.get("vid"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let vid_index = info
                    .and_then(|i| i.get("vid_index"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0) as i64;
                let status = obj.get("status").and_then(Value::as_str).unwrap_or("");
                let save_path = obj.get("savePath").and_then(Value::as_str).unwrap_or("");
                let has_danmaku = obj
                    .get("hasDanmaku")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let has_comments = obj
                    .get("hasComments")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let payload = json!({
                    "id": id,
                    "title": obj.get("title").and_then(Value::as_str).unwrap_or(""),
                    "filename": obj.get("filename").and_then(Value::as_str).unwrap_or(""),
                    "savePath": save_path,
                    "status": status,
                    "hasDanmaku": has_danmaku,
                    "hasComments": has_comments,
                })
                .to_string();
                statement.execute(params![
                    id,
                    series_id,
                    vid,
                    vid_index,
                    status,
                    save_path,
                    if has_danmaku { 1 } else { 0 },
                    if has_comments { 1 } else { 0 },
                    now,
                    payload
                ])?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => conn.execute_batch("COMMIT")?,
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn enqueue_pending(&self, kind: &str, target_id: &str, payload: &Value) -> bool {
        if kind.is_empty() || target_id.is_empty() {
            return false;
        }
        let Some(conn) = self.conn() else {
            return false;
        };
        let result = conn.execute(
            "INSERT INTO pending_sync(kind, target_id, payload, created_at, attempts, last_error)
             VALUES (?, ?, ?, ?, 0, '')
             ON CONFLICT(kind, target_id) DO UPDATE SET
               payload = excluded.payload, created_at = excluded.created_at, last_error = ''",
            params![kind, target_id, payload.to_string(), now_ms()],
        );
        result.is_ok()
    }

    pub fn list_pending(&self, kind: &str) -> Vec<PendingItem> {
        let Some(conn) = self.conn() else {
            return Vec::new();
        };
        let sql_all = "SELECT id, kind, target_id, payload, created_at, attempts, last_error FROM pending_sync ORDER BY created_at ASC";
        let sql_kind = "SELECT id, kind, target_id, payload, created_at, attempts, last_error FROM pending_sync WHERE kind = ? ORDER BY created_at ASC";
        let mapper = |row: &rusqlite::Row<'_>| -> rusqlite::Result<PendingItem> {
            let payload_text: String = row.get(3)?;
            let payload = serde_json::from_str(&payload_text).unwrap_or_else(|_| json!({}));
            Ok(PendingItem {
                id: row.get(0)?,
                kind: row.get(1)?,
                target_id: row.get(2)?,
                payload,
                created_at: row.get(4)?,
                attempts: row.get(5)?,
                last_error: row.get(6)?,
            })
        };
        let mut items = Vec::new();
        if kind.is_empty() {
            if let Ok(mut statement) = conn.prepare(sql_all) {
                if let Ok(rows) = statement.query_map([], mapper) {
                    items.extend(rows.flatten());
                }
            }
        } else if let Ok(mut statement) = conn.prepare(sql_kind) {
            if let Ok(rows) = statement.query_map(params![kind], mapper) {
                items.extend(rows.flatten());
            }
        }
        items
    }

    pub fn mark_pending_synced(&self, kind: &str, target_id: &str) {
        if let Some(conn) = self.conn() {
            let _ = conn.execute(
                "DELETE FROM pending_sync WHERE kind = ? AND target_id = ?",
                params![kind, target_id],
            );
        }
    }

    fn fail_pending(&self, kind: &str, target_id: &str, error: &str) {
        if let Some(conn) = self.conn() {
            let message: String = error.chars().take(200).collect();
            let _ = conn.execute(
                "UPDATE pending_sync SET attempts = attempts + 1, last_error = ? WHERE kind = ? AND target_id = ?",
                params![message, kind, target_id],
            );
        }
    }

    pub fn flush_pending<F>(&self, mut handlers: F) -> FlushResult
    where
        F: FnMut(&PendingItem) -> Option<Result<(), String>>,
    {
        let mut result = FlushResult::default();
        if self.closed {
            return result;
        }
        let items = self.list_pending("");
        result.total = items.len();
        for item in items {
            match handlers(&item) {
                None => continue,
                Some(Ok(())) => {
                    self.mark_pending_synced(&item.kind, &item.target_id);
                    result.synced += 1;
                }
                Some(Err(message)) => {
                    self.fail_pending(&item.kind, &item.target_id, &message);
                    result.failed += 1;
                }
            }
        }
        result
    }

    pub fn flush_pending_map(
        &self,
        handlers: &HashMap<String, Box<dyn Fn(&PendingItem) -> Result<(), String>>>,
    ) -> FlushResult {
        self.flush_pending(|item| handlers.get(&item.kind).map(|handler| handler(item)))
    }

    pub fn import_legacy_json_if_empty(&self, user_data_dir: &Path) -> (bool, usize) {
        if self.closed {
            return (false, 0);
        }
        if self.get_kv("legacy_imported_at").is_some() {
            return (false, 0);
        }
        let data_json = user_data_dir.join("data.json");
        let playback_json = user_data_dir.join("data.playback.json");
        let mut imported_count = 0usize;
        if let Ok(text) = fs::read_to_string(&data_json) {
            if let Ok(Value::Object(mut parsed)) = serde_json::from_str::<Value>(&text) {
                if let Some(settings) = parsed.remove("settings") {
                    self.set_kv("settings_backup", Some(&settings));
                    imported_count += 1;
                }
                if let Some(Value::Array(tasks)) = parsed.remove("tasks") {
                    if !tasks.is_empty() {
                        let count = tasks.len();
                        let _ = self.sync_downloads_snapshot(&tasks);
                        imported_count += count;
                    }
                }
            }
        }
        if let Ok(text) = fs::read_to_string(&playback_json) {
            if let Ok(Value::Object(mut parsed)) = serde_json::from_str::<Value>(&text) {
                let map = match parsed.remove("playback") {
                    Some(Value::Object(map)) => Some(map),
                    _ => Some(parsed),
                };
                if let Some(map) = map {
                    for (series_id, entry) in map {
                        if entry.is_object() {
                            self.save_progress(&series_id, &entry, true);
                            imported_count += 1;
                        }
                    }
                }
            }
        }
        self.set_kv("legacy_imported_at", Some(&json!(now_ms())));
        (imported_count > 0, imported_count)
    }

    pub fn get_status(&self) -> StoreStatus {
        if self.closed {
            return StoreStatus {
                healthy: false,
                integrity_ok: false,
                repaired: self.repaired,
                backup_path: self.backup_path.clone(),
                message: self.message.clone(),
                pending_count: 0,
                db_path: self.db_path.display().to_string(),
                closed: true,
            };
        }
        let integrity_ok = self
            .db
            .as_ref()
            .and_then(|conn| {
                conn.query_row("PRAGMA integrity_check(1)", [], |row| {
                    row.get::<_, String>(0)
                })
                .optional()
                .ok()
                .flatten()
            })
            .map(|value| value.to_lowercase() == "ok")
            .unwrap_or(false);
        let pending_count = self
            .conn()
            .and_then(|conn| {
                conn.query_row("SELECT COUNT(*) FROM pending_sync", [], |row| {
                    row.get::<_, i64>(0)
                })
                .ok()
            })
            .unwrap_or(0);
        StoreStatus {
            healthy: integrity_ok && !self.repaired,
            integrity_ok,
            repaired: self.repaired,
            backup_path: self.backup_path.clone(),
            message: self.message.clone(),
            pending_count,
            db_path: self.db_path.display().to_string(),
            closed: false,
        }
    }

    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        if let Some(conn) = self.db.as_ref() {
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        }
        if let Some(conn) = self.db.take() {
            let _ = conn.close();
        }
    }
}

impl Drop for SqliteStore {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hg-core-sqlite-{}-{}-{}",
            name,
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn persists_kv_progress_and_pending_queue_with_flush() {
        let dir = temp_dir("basic");
        let mut store = SqliteStore::open(&dir, None).unwrap();
        assert!(store.get_status().healthy);

        store.set_kv(
            "hevc_cache",
            Some(&json!({"status": "ok", "reason": "verified"})),
        );
        assert_eq!(store.get_kv("hevc_cache").unwrap()["status"], "ok");

        store.save_progress(
            "s100",
            &json!({"vid": "v1", "vidIndex": 3, "position": 42.5, "duration": 120}),
            false,
        );
        assert_eq!(store.get_progress("s100").unwrap()["position"], 42.5);
        assert_eq!(store.list_progress(10).len(), 1);

        store.enqueue_pending("favorite", "s100", &json!({"add": true}));
        store.enqueue_pending("like", "v1", &json!({"like": true}));
        assert_eq!(store.get_status().pending_count, 2);

        let handled = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let handled_clone = handled.clone();
        let mut handlers: HashMap<String, Box<dyn Fn(&PendingItem) -> Result<(), String>>> =
            HashMap::new();
        handlers.insert(
            "favorite".to_string(),
            Box::new(move |item| {
                handled_clone
                    .borrow_mut()
                    .push(format!("{}:{}", item.kind, item.target_id));
                Ok(())
            }),
        );
        handlers.insert(
            "like".to_string(),
            Box::new(|_| Err("network down".to_string())),
        );
        let flush = store.flush_pending_map(&handlers);
        assert_eq!(
            flush,
            FlushResult {
                total: 2,
                synced: 1,
                failed: 1
            }
        );
        assert_eq!(*handled.borrow(), vec!["favorite:s100"]);
        let remaining = store.list_pending("");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].attempts, 1);
        assert_eq!(remaining[0].last_error, "network down");
        store.close();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn self_heals_corrupted_database_and_keeps_backup() {
        let dir = temp_dir("corrupt");
        let db_path = dir.join(DB_FILENAME);
        fs::write(&db_path, "THIS IS NOT A VALID SQLITE DATABASE FILE").unwrap();
        let mut store = SqliteStore::open(&dir, None).unwrap();
        let status = store.get_status();
        assert!(status.repaired);
        assert!(status.integrity_ok);
        assert!(!status.backup_path.is_empty());
        assert!(Path::new(&status.backup_path).exists());
        store.set_kv("after_repair", Some(&json!({"ok": true})));
        assert_eq!(store.get_kv("after_repair").unwrap()["ok"], true);
        store.close();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn imports_legacy_json_without_deleting_originals() {
        let dir = temp_dir("migrate");
        let data_json = dir.join("data.json");
        let playback_json = dir.join("data.playback.json");
        fs::write(
            &data_json,
            serde_json::to_string(&json!({
                "settings": {"max_concurrent": 3},
                "tasks": [{"id": "t1", "status": "completed", "savePath": "/tmp/a.mp4", "hongguoInfo": {"series_id": "s1", "vid": "v1", "vid_index": 1}}]
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            &playback_json,
            serde_json::to_string(&json!({
                "playback": {"s1": {"vid": "v1", "vidIndex": 1, "position": 15, "duration": 90}}
            }))
            .unwrap(),
        )
        .unwrap();
        let mut store = SqliteStore::open(&dir, None).unwrap();
        let (imported, count) = store.import_legacy_json_if_empty(&dir);
        assert!(imported);
        assert_eq!(count, 3);
        assert_eq!(
            store.get_kv("settings_backup").unwrap()["max_concurrent"],
            3
        );
        assert_eq!(store.get_progress("s1").unwrap()["position"], 15);
        assert!(data_json.exists());
        assert!(playback_json.exists());
        store.close();
        let _ = fs::remove_dir_all(dir);
    }
}
