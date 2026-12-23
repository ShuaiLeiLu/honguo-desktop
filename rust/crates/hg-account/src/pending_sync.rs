//! Offline pending-sync queue orchestration over `hg-core::sqlite_store`.
//! Mirrors `sqlite-pending-*` IPC routes and flush handlers in `main.js`.

use hg_core::sqlite_store::{FlushResult, PendingItem, SqliteStore};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub struct PendingSyncService {
    store: Arc<SqliteStore>,
}

impl PendingSyncService {
    pub fn new(store: Arc<SqliteStore>) -> Self {
        Self { store }
    }
    pub fn list(&self, kind: &str) -> Value {
        json!({"success": true, "items": self.store.list_pending(kind).iter().map(|item| item.to_json()).collect::<Vec<_>>()})
    }
    pub fn enqueue(&self, kind: &str, target_id: &str, payload: &Value) -> Value {
        if kind.is_empty() || target_id.is_empty() {
            return json!({"success": false, "error": "待同步任务参数无效"});
        }
        let ok = self.store.enqueue_pending(kind, target_id, payload);
        let mut out = json!({"success": ok, "pendingCount": self.store.get_status().pending_count});
        if !ok {
            out["error"] = json!("SQLite 未启用");
        }
        out
    }
    pub fn flush_with<F>(&self, handlers: &HashMap<String, F>) -> Value
    where
        F: Fn(&PendingItem) -> Result<(), String>,
    {
        let result = self
            .store
            .flush_pending(|item| handlers.get(&item.kind).map(|handler| handler(item)));
        json!({
            "success": true,
            "total": result.total, "synced": result.synced, "failed": result.failed,
            "pendingCount": self.store.get_status().pending_count,
        })
    }
    /// Primary flush handler matching `sqlite-pending-flush`: progress items are
    /// upserted into the progress table marked synced and then removed.
    pub fn flush_default(&self) -> Value {
        let result: FlushResult = self.store.flush_pending(|item| {
            if item.kind == "progress" {
                if !item.target_id.is_empty() {
                    self.store
                        .save_progress(&item.target_id, &item.payload, true);
                }
                Some(Ok(()))
            } else {
                None
            }
        });
        json!({
            "success": true,
            "total": result.total, "synced": result.synced, "failed": result.failed,
            "pendingCount": self.store.get_status().pending_count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn enqueue_dedupes_and_default_flush_syncs_progress() {
        let dir = std::env::temp_dir().join(format!(
            "hg-account-pending-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Arc::new(SqliteStore::open(&dir, None).unwrap());
        let service = PendingSyncService::new(store.clone());
        assert_eq!(
            service.enqueue("progress", "123", &json!({"vid_index": 1}))["success"],
            true
        );
        assert_eq!(
            service.enqueue("progress", "123", &json!({"vid_index": 2}))["pendingCount"],
            1
        );
        assert_eq!(
            service.enqueue("other", "456", &json!({}))["pendingCount"],
            2
        );
        assert_eq!(
            service.list("progress")["items"].as_array().unwrap().len(),
            1
        );
        assert_eq!(
            service.list("progress")["items"][0]["payload"]["vid_index"],
            2
        );
        let flushed = service.flush_default();
        assert_eq!(flushed["total"], 2);
        assert_eq!(flushed["synced"], 1);
        assert_eq!(flushed["pendingCount"], 1);
        assert_eq!(store.list_pending("progress").len(), 0);
        assert_eq!(store.get_progress("123").unwrap()["vid_index"], 2);
        assert_eq!(
            service.flush_with(&HashMap::from([(
                "other".to_string(),
                |_item: &PendingItem| Ok(())
            )]))["synced"],
            1
        );
        assert_eq!(service.list("")["items"].as_array().unwrap().len(), 0);
        let calls = Arc::new(Mutex::new(0));
        let c = calls.clone();
        let custom: HashMap<String, Box<dyn Fn(&PendingItem) -> Result<(), String>>> =
            HashMap::from([(
                "x".to_string(),
                Box::new(move |_: &PendingItem| {
                    *c.lock().unwrap() += 1;
                    Err("boom".into())
                }) as Box<dyn Fn(&PendingItem) -> Result<(), String>>,
            )]);
        service.enqueue("x", "1", &json!({}));
        let r = store.flush_pending_map(&custom);
        assert_eq!(r.failed, 1);
        assert_eq!(*calls.lock().unwrap(), 1);
        assert_eq!(store.list_pending("x")[0].attempts, 1);
        assert_eq!(store.list_pending("x")[0].last_error, "boom");
        let _ = std::fs::remove_dir_all(dir);
    }
}
