//! Series registry, episode panel progress/status and portrait episode-panel
//! geometry compatible with `main.js` series registry, `seriesEpisodesData`
//! and `src/native/episode-panel.js`.

use crate::watch_history::normalize_cover_url;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

pub const SERIES_PROGRESS_TTL_MS: i64 = 3 * 60 * 1000;

#[derive(Debug, Clone, PartialEq)]
pub struct EpisodePanelExpansion {
    pub x: f64,
    pub width: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoundsRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Default)]
pub struct EpisodePanel {
    expansion: Option<EpisodePanelExpansion>,
}

impl EpisodePanel {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn is_open(&self) -> bool {
        self.expansion.is_some()
    }
    pub fn expansion(&self) -> Option<EpisodePanelExpansion> {
        self.expansion.clone()
    }
    pub fn reset(&mut self) {
        self.expansion = None;
    }

    /// Returns `(new_bounds, expansion_width)`. Mirrors `set-episode-panel-open`.
    pub fn set_open(
        &mut self,
        open: bool,
        layout: &str,
        bounds: BoundsRect,
        work_area: BoundsRect,
        min_width: f64,
    ) -> Result<(BoundsRect, f64), String> {
        if !open {
            return Ok((self.close(bounds, work_area, min_width), 0.0));
        }
        if layout != "portrait" {
            return Err("请在竖屏模式打开选集".into());
        }
        if let Some(exp) = &self.expansion {
            return Ok((bounds, exp.width));
        }
        let width = (bounds.width + 200.0).min(work_area.width);
        let x = work_area
            .x
            .max(bounds.x.min(work_area.x + work_area.width - width));
        let next = BoundsRect { x, width, ..bounds };
        self.expansion = Some(EpisodePanelExpansion {
            x: bounds.x,
            width: (width - bounds.width).max(0.0),
        });
        Ok((next, self.expansion.as_ref().unwrap().width))
    }

    pub fn close(
        &mut self,
        bounds: BoundsRect,
        work_area: BoundsRect,
        min_width: f64,
    ) -> BoundsRect {
        let Some(prev) = self.expansion.take() else {
            return bounds;
        };
        let width = (bounds.width - prev.width)
            .min(work_area.width)
            .max(min_width);
        let x = prev
            .x
            .max(work_area.x)
            .min(work_area.x + work_area.width - width);
        BoundsRect { x, width, ..bounds }
    }
}

#[derive(Debug, Clone)]
pub struct ProgressCacheEntry {
    pub completed: i64,
    pub total: i64,
    pub at: i64,
}

pub struct SeriesLibrary {
    registry: Vec<Value>,
    tasks: Vec<Value>,
    progress_cache: HashMap<String, ProgressCacheEntry>,
    revision: u64,
    ttl_ms: i64,
    now_fn: Box<dyn Fn() -> i64>,
}

fn normalize_series_covers(mut series: Value) -> Value {
    if let Some(obj) = series.as_object_mut() {
        if let Some(cover) = obj.get("cover").and_then(Value::as_str) {
            let normalized = normalize_cover_url(cover);
            obj.insert("cover".into(), json!(normalized));
        }
        if let Some(episodes) = obj.get_mut("episodes").and_then(Value::as_array_mut) {
            for episode in episodes {
                if let Some(ep) = episode.as_object_mut() {
                    if let Some(cover) = ep.get("cover").and_then(Value::as_str) {
                        let normalized = normalize_cover_url(cover);
                        ep.insert("cover".into(), json!(normalized));
                    }
                }
            }
        }
    }
    series
}

impl SeriesLibrary {
    pub fn new(registry: &[Value], tasks: &[Value]) -> Self {
        Self {
            registry: registry
                .iter()
                .cloned()
                .map(normalize_series_covers)
                .collect(),
            tasks: tasks.to_vec(),
            progress_cache: HashMap::new(),
            revision: 0,
            ttl_ms: SERIES_PROGRESS_TTL_MS,
            now_fn: Box::new(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0)
            }),
        }
    }
    pub fn set_clock<F: Fn() -> i64 + 'static>(&mut self, clock: F) {
        self.now_fn = Box::new(clock);
    }
    pub fn set_ttl(&mut self, ttl: i64) {
        self.ttl_ms = ttl;
    }
    pub fn registry(&self) -> &[Value] {
        &self.registry
    }
    pub fn set_tasks(&mut self, tasks: Vec<Value>) {
        self.tasks = tasks;
        self.invalidate();
    }
    pub fn invalidate(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.progress_cache.clear();
    }
    pub fn load_registry(&mut self, registry: Vec<Value>) {
        self.registry = registry.into_iter().map(normalize_series_covers).collect();
        self.invalidate();
    }
    pub fn visible_series(&self) -> Vec<Value> {
        self.registry
            .iter()
            .filter(|s| s.get("dismissed").and_then(Value::as_bool) != Some(true))
            .cloned()
            .collect()
    }
    pub fn find_series(&self, series_id: &str) -> Option<&Value> {
        self.registry
            .iter()
            .find(|s| s.get("series_id").and_then(Value::as_str) == Some(series_id))
    }

    /// Register/update a series; existing episodes are never wiped by bad input.
    pub fn upsert_series(&mut self, data: &Value) -> Option<Value> {
        let sid = data.get("series_id").and_then(Value::as_str)?;
        let episodes = data.get("episodes").and_then(Value::as_array)?;
        if episodes.is_empty() {
            return None;
        }
        let now = (self.now_fn)();
        let title = data
            .get("series_title")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("未命名短剧");
        let content_type = data
            .get("content_type")
            .and_then(Value::as_str)
            .unwrap_or("");
        let normalized_episodes: Vec<Value> = episodes.iter().map(|ep| {
            let index = ep.get("vid_index").and_then(Value::as_i64).unwrap_or(0);
            json!({
                "vid": ep.get("vid").map(|v| match v { Value::String(s) => s.clone(), other => other.to_string() }).unwrap_or_default(),
                "vid_index": index,
                "title": ep.get("title").and_then(Value::as_str).unwrap_or(""),
                "cover": normalize_cover_url(ep.get("cover").and_then(Value::as_str).unwrap_or("")),
                "content_type": ep.get("content_type").and_then(Value::as_str).unwrap_or(content_type),
                "web_available": ep.get("web_available").cloned().unwrap_or(Value::Null),
                "locked": ep.get("locked").and_then(Value::as_bool) == Some(true),
            })
        }).collect();
        let entry = json!({
            "series_id": sid,
            "series_title": title,
            "cover": normalize_cover_url(data.get("cover").and_then(Value::as_str).unwrap_or("")),
            "total": normalized_episodes.len(),
            "content_type": content_type,
            "web_accessible_episodes": data.get("web_accessible_episodes").cloned().unwrap_or(Value::Null),
            "episodes": normalized_episodes,
            "updatedAt": now,
            "dismissed": false,
            "forgotten": false,
        });
        if let Some(index) = self
            .registry
            .iter()
            .position(|s| s.get("series_id").and_then(Value::as_str) == Some(sid))
        {
            let mut merged = self.registry[index]
                .as_object()
                .cloned()
                .unwrap_or_default();
            if let Some(obj) = entry.as_object() {
                for (k, v) in obj {
                    merged.insert(k.clone(), v.clone());
                }
            }
            merged.insert("dismissed".into(), json!(false));
            self.registry[index] = Value::Object(merged);
        } else {
            self.registry.insert(0, entry);
        }
        self.invalidate();
        self.find_series(sid).cloned()
    }

    pub fn remove_series(&mut self, series_id: &str) -> Value {
        let Some(entry) = self
            .registry
            .iter_mut()
            .find(|s| s.get("series_id").and_then(Value::as_str) == Some(series_id))
        else {
            return json!({"success": false, "error": "未找到该剧"});
        };
        entry["dismissed"] = json!(true);
        self.invalidate();
        json!({"success": true})
    }

    pub fn forget_series(&mut self, series_id: &str, clear_cache: impl FnOnce(&str)) -> Value {
        let Some(index) = self
            .registry
            .iter()
            .position(|s| s.get("series_id").and_then(Value::as_str) == Some(series_id))
        else {
            return json!({"success": false, "error": "未找到该剧"});
        };
        clear_cache(series_id);
        if let Some(obj) = self.registry[index].as_object_mut() {
            obj.insert("episodes".into(), json!([]));
            obj.insert("dismissed".into(), json!(true));
            obj.insert("forgotten".into(), json!(true));
        }
        self.invalidate();
        json!({"success": true})
    }

    pub fn forget_all_series(&mut self, clear_cache: impl Fn(&str)) -> Value {
        let active: Vec<String> = self
            .registry
            .iter()
            .filter(|s| {
                s.get("dismissed").and_then(Value::as_bool) != Some(true)
                    && s.get("forgotten").and_then(Value::as_bool) != Some(true)
            })
            .filter_map(|s| {
                s.get("series_id")
                    .and_then(Value::as_str)
                    .map(|v| v.to_string())
            })
            .collect();
        if active.is_empty() {
            return json!({"success": true, "count": 0});
        }
        for id in &active {
            clear_cache(id);
        }
        for s in self.registry.iter_mut() {
            if s.get("dismissed").and_then(Value::as_bool) != Some(true)
                && s.get("forgotten").and_then(Value::as_bool) != Some(true)
            {
                if let Some(obj) = s.as_object_mut() {
                    obj.insert("episodes".into(), json!([]));
                    obj.insert("dismissed".into(), json!(true));
                    obj.insert("forgotten".into(), json!(true));
                }
            }
        }
        let count = active.len();
        self.invalidate();
        json!({"success": true, "count": count})
    }

    /// `has_disk_file` receives the series entry; returning `(has_file, scan_failed)`.
    pub fn purge_empty_series<F: FnMut(&Value) -> (bool, bool)>(
        &mut self,
        mut has_disk_file: F,
    ) -> Value {
        let mut removed = 0;
        for s in self.registry.iter_mut() {
            if s.get("dismissed").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let (has_file, scan_failed) = has_disk_file(s);
            if !has_file && !scan_failed {
                if let Some(obj) = s.as_object_mut() {
                    obj.insert("dismissed".into(), json!(true));
                    if obj
                        .get("episodes")
                        .and_then(Value::as_array)
                        .map(|a| !a.is_empty())
                        .unwrap_or(false)
                    {
                        obj.insert("episodes".into(), json!([]));
                    }
                }
                removed += 1;
            }
        }
        if removed > 0 {
            self.invalidate();
        }
        json!({"success": true, "count": removed})
    }

    pub fn restore_dismissed_series(&mut self) -> Value {
        let mut count = 0;
        for s in self.registry.iter_mut() {
            if s.get("dismissed").and_then(Value::as_bool) == Some(true)
                && s.get("forgotten").and_then(Value::as_bool) != Some(true)
            {
                s["dismissed"] = json!(false);
                count += 1;
            }
        }
        if count > 0 {
            self.invalidate();
        }
        json!({"success": true, "count": count})
    }

    pub fn dismissed_count(&self) -> usize {
        self.registry
            .iter()
            .filter(|s| {
                s.get("dismissed").and_then(Value::as_bool) == Some(true)
                    && s.get("forgotten").and_then(Value::as_bool) != Some(true)
            })
            .count()
    }

    pub fn progress_summary(&self) -> Value {
        let now = (self.now_fn)();
        let mut progress = Map::new();
        let mut pending: Vec<String> = Vec::new();
        for series in self.visible_series() {
            let sid = series
                .get("series_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Some(cached) = self.progress_cache.get(&sid) {
                progress.insert(
                    sid.clone(),
                    json!({"completed": cached.completed, "total": cached.total}),
                );
                if now - cached.at >= self.ttl_ms {
                    pending.push(sid);
                }
            } else {
                let total = series
                    .get("total")
                    .and_then(Value::as_i64)
                    .or_else(|| {
                        series
                            .get("episodes")
                            .and_then(Value::as_array)
                            .map(|a| a.len() as i64)
                    })
                    .unwrap_or(0);
                progress.insert(sid.clone(), json!({"completed": 0, "total": total}));
                pending.push(sid);
            }
        }
        json!({"success": true, "progress": progress, "pending": pending})
    }

    /// Merge registry episodes with download tasks and a scanner result.
    /// `scan` shape: `{dir, ordered:[{vid_index,path,size,task_id}], failures:{id:reason}}`.
    /// `local_url` receives `(path, vid_index)` and returns Option<String>.
    pub fn episodes_data<U>(
        &mut self,
        series_id: &str,
        with_urls: bool,
        scan: &Value,
        mut local_url: U,
    ) -> Value
    where
        U: FnMut(&str, i64) -> Option<String>,
    {
        let now = (self.now_fn)();
        let series = self.find_series(series_id).cloned();
        let tasks: Vec<Value> = self
            .tasks
            .iter()
            .filter(|t| {
                t.get("hongguoInfo")
                    .and_then(|h| h.get("series_id"))
                    .and_then(Value::as_str)
                    == Some(series_id)
            })
            .cloned()
            .collect();
        let title = series
            .as_ref()
            .and_then(|s| s.get("series_title"))
            .and_then(Value::as_str)
            .or_else(|| {
                tasks
                    .first()
                    .and_then(|t| t.pointer("/hongguoInfo/series_title"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("未命名短剧")
            .to_string();
        let base_episodes: Vec<Value> = if let Some(eps) = series
            .as_ref()
            .and_then(|s| s.get("episodes"))
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
        {
            eps.clone()
        } else {
            tasks.iter().map(|t| {
                let info = t.get("hongguoInfo").cloned().unwrap_or_else(|| json!({}));
                json!({"vid": info.get("vid").cloned().unwrap_or(Value::Null), "vid_index": info.get("vid_index").cloned().unwrap_or(json!(0)), "title": info.get("ep_title").and_then(Value::as_str).unwrap_or("")})
            }).collect()
        };
        let mut task_by_index: HashMap<i64, Value> = HashMap::new();
        for task in &tasks {
            let index = task
                .pointer("/hongguoInfo/vid_index")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let prev = task_by_index.get(&index);
            let start = task.get("startTime").and_then(Value::as_i64).unwrap_or(0);
            let prev_start = prev
                .and_then(|p| p.get("startTime"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if prev.is_none() || start > prev_start {
                task_by_index.insert(index, task.clone());
            }
        }
        let mut scanned_by_index: HashMap<i64, Value> = HashMap::new();
        for item in scan
            .get("ordered")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            scanned_by_index.insert(
                item.get("vid_index").and_then(Value::as_i64).unwrap_or(0),
                item,
            );
        }
        let failures = scan.get("failures").cloned().unwrap_or_else(|| json!({}));
        let mut episodes: Vec<Value> = base_episodes.iter().map(|episode| {
            let idx = episode.get("vid_index").and_then(Value::as_i64).unwrap_or(0);
            let task = task_by_index.get(&idx);
            let scanned = scanned_by_index.get(&idx);
            let mut status = "missing".to_string();
            let mut file_url: Option<String> = None;
            let mut progress = 0.0;
            let mut file_size = 0i64;
            let mut save_path: Option<String> = None;
            let task_id = task.and_then(|t| t.get("id")).cloned().unwrap_or(Value::Null);
            let complete = task.is_some() && scanned.is_some() && {
                let tid = task.unwrap().get("id").and_then(Value::as_str);
                scanned.unwrap().get("task_id").and_then(Value::as_str) == tid
            };
            if let Some(task) = task {
                if let Some(path) = task.get("savePath").and_then(Value::as_str) { save_path = Some(path.to_string()); }
                if complete {
                    status = "completed".into();
                    let sc = scanned.unwrap();
                    file_size = sc.get("size").and_then(Value::as_i64).unwrap_or(0);
                    if let Some(path) = sc.get("path").and_then(Value::as_str) {
                        save_path = Some(path.to_string());
                        if with_urls {
                            if let Some(url) = local_url(path, idx) { file_url = Some(url); } else { status = "missing".into(); }
                        }
                    }
                } else {
                    match task.get("status").and_then(Value::as_str).unwrap_or("") {
                        "downloading" => { status = "downloading".into(); progress = task.get("progress").and_then(Value::as_f64).unwrap_or(0.0); }
                        "pending" => status = "pending".into(),
                        other if other != "completed" => status = other.to_string(),
                        _ => {}
                    }
                }
            }
            if status == "missing" {
                if let Some(sc) = scanned {
                    if task.is_none() || sc.get("task_id").and_then(Value::as_str) != task.and_then(|t| t.get("id")).and_then(Value::as_str) {
                        status = "completed".into();
                        file_size = sc.get("size").and_then(Value::as_i64).unwrap_or(0);
                        save_path = sc.get("path").and_then(Value::as_str).map(|s| s.to_string());
                        if with_urls {
                            if let Some(path) = sc.get("path").and_then(Value::as_str) {
                                if let Some(url) = local_url(path, idx) { file_url = Some(url); } else { status = "missing".into(); }
                            } else { status = "missing".into(); }
                        }
                    }
                }
            }
            let local_check = if task.and_then(|t| t.get("status")).and_then(Value::as_str) == Some("completed") && !complete {
                failures.get(task.and_then(|t| t.get("id")).and_then(Value::as_str).unwrap_or(""))
                    .and_then(Value::as_str).unwrap_or("not-matched").to_string()
            } else { String::new() };
            let ep_content_type = episode.get("content_type").and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| series.as_ref().and_then(|s| s.get("content_type")).and_then(Value::as_str).filter(|s| !s.is_empty()))
                .unwrap_or("").to_string();
            let title_text = if series_id.starts_with("xifan:") {
                let ep_title = episode.get("title").and_then(Value::as_str).unwrap_or("");
                if ep_title.is_empty() { format!("第{idx}集") } else { ep_title.to_string() }
            } else { episode.get("title").and_then(Value::as_str).unwrap_or("").to_string() };
            let mut item = json!({
                "vid": episode.get("vid").cloned().unwrap_or(Value::Null),
                "vid_index": idx,
                "content_type": ep_content_type,
                "title": title_text,
                "web_available": episode.get("web_available").cloned().unwrap_or(Value::Null),
                "locked": episode.get("locked").and_then(Value::as_bool) == Some(true),
                "taskId": task_id,
                "error": task.and_then(|t| t.get("error")).and_then(Value::as_str).unwrap_or(""),
                "retryAt": task.and_then(|t| t.get("retryAt")).cloned().unwrap_or(Value::Null),
                "actualQuality": task.and_then(|t| t.get("actualQuality")).cloned().unwrap_or(Value::Null),
                "status": status, "progress": progress, "fileSize": file_size, "fileUrl": file_url, "savePath": save_path,
            });
            if !local_check.is_empty() && local_check != "not-matched" { item["localCheck"] = json!(local_check); }
            else if task.and_then(|t| t.get("status")).and_then(Value::as_str) == Some("completed") && !complete { item["localCheck"] = json!("not-matched"); }
            item
        }).collect();
        episodes.sort_by_key(|e| e.get("vid_index").and_then(Value::as_i64).unwrap_or(0));
        let completed_count = episodes
            .iter()
            .filter(|e| e.get("status").and_then(Value::as_str) == Some("completed"))
            .count() as i64;
        let total = episodes.len() as i64;
        let revision = self.revision;
        self.progress_cache.insert(
            series_id.to_string(),
            ProgressCacheEntry {
                completed: completed_count,
                total,
                at: now,
            },
        );
        let _ = revision;
        json!({
            "series_id": series_id,
            "series_title": title,
            "cover": series.as_ref().and_then(|s| s.get("cover")).and_then(Value::as_str).unwrap_or(""),
            "seriesDir": scan.get("dir").cloned().unwrap_or(Value::Null),
            "web_accessible_episodes": series.as_ref().and_then(|s| s.get("web_accessible_episodes")).cloned().unwrap_or(Value::Null),
            "total": total, "completedCount": completed_count, "episodes": episodes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(index: i64) -> Value {
        json!({"vid": format!("v{index}"), "vid_index": index, "title": format!("第{index}集")})
    }

    #[test]
    fn registry_upsert_normalizes_preserves_and_handles_dismiss_forget_restore() {
        let mut lib = SeriesLibrary::new(&[], &[]);
        let saved = lib.upsert_series(&json!({
            "series_id": "7412345678901234567", "series_title": "好剧", "cover": "https://p3-novel.byteimg.com/novel-pic/a~tplv-x.heic",
            "episodes": [ep(1), {"vid": "v2", "vid_index": 2, "title": "二", "locked": true, "cover": "//p3-novel.byteimg.com/b.jpg"}]
        })).unwrap();
        assert_eq!(saved["total"], 2);
        assert_eq!(saved["episodes"][1]["locked"], true);
        assert_eq!(
            saved["cover"],
            "https://p3-novel.byteimg.com/novel-pic/a~tplv-shrink:640:0.image"
        );
        assert!(lib
            .upsert_series(&json!({"series_id": "x", "episodes": []}))
            .is_none());
        assert_eq!(lib.remove_series("7412345678901234567")["success"], true);
        assert_eq!(lib.visible_series().len(), 0);
        assert_eq!(lib.dismissed_count(), 1);
        assert_eq!(lib.restore_dismissed_series()["count"], 1);
        assert_eq!(lib.visible_series().len(), 1);
        let mut cleared = false;
        assert_eq!(
            lib.forget_series("7412345678901234567", |_| cleared = true)["success"],
            true
        );
        assert!(cleared);
        assert_eq!(
            lib.find_series("7412345678901234567").unwrap()["episodes"],
            json!([])
        );
        assert_eq!(lib.restore_dismissed_series()["count"], 0);
        assert_eq!(lib.remove_series("missing")["success"], false);
        // purge empty skips dismissed, removes visible profiles with no disk file.
        lib.load_registry(vec![
            json!({"series_id": "1", "series_title": "空", "episodes": [ep(1)]}),
            json!({"series_id": "2", "series_title": "有", "episodes": [ep(1)]}),
        ]);
        let mut idx = 0;
        let out = lib.purge_empty_series(|_| {
            idx += 1;
            if idx == 1 {
                (false, false)
            } else {
                (true, false)
            }
        });
        assert_eq!(out["count"], 1);
        assert_eq!(lib.find_series("1").unwrap()["dismissed"], true);
        assert_ne!(
            lib.find_series("2").unwrap().get("dismissed"),
            Some(&json!(true))
        );
        assert_eq!(lib.forget_all_series(|_| {})["count"], 1);
    }

    #[test]
    fn episode_statuses_progress_cache_and_local_urls_match_original() {
        let registry = vec![json!({
            "series_id": "1001", "series_title": "剧", "total": 4, "content_type": "1004",
            "episodes": [ep(1), ep(2), ep(3), ep(4)]
        })];
        let tasks = vec![
            json!({"id": "t1", "status": "completed", "savePath": "/d/1.mp4", "hongguoInfo": {"series_id": "1001", "vid_index": 1, "vid": "v1", "ep_title": "一"}, "startTime": 10}),
            json!({"id": "t2", "status": "downloading", "progress": 42, "savePath": "/d/2.mp4", "hongguoInfo": {"series_id": "1001", "vid_index": 2, "vid": "v2"}, "startTime": 20}),
            json!({"id": "t3", "status": "pending", "hongguoInfo": {"series_id": "1001", "vid_index": 3, "vid": "v3"}}),
            json!({"id": "t4", "status": "failed", "error": "boom", "hongguoInfo": {"series_id": "1001", "vid_index": 4, "vid": "v4"}}),
        ];
        let mut lib = SeriesLibrary::new(&registry, &tasks);
        lib.set_clock(|| 1000);
        lib.set_ttl(100);
        let scan = json!({
            "dir": "/d",
            "ordered": [
                {"vid_index": 1, "path": "/d/1.mp4", "size": 5_000_000, "task_id": "t1"},
                {"vid_index": 2, "path": "/d/2.mp4", "size": 200_000, "task_id": "other"}
            ],
            "failures": {"t4": "changed"}
        });
        let data = lib.episodes_data("1001", true, &scan, |path, _| {
            Some(format!("hongguo-local://x?p={path}"))
        });
        assert_eq!(data["completedCount"], 1);
        assert_eq!(data["total"], 4);
        assert_eq!(data["episodes"][0]["status"], "completed");
        assert_eq!(
            data["episodes"][0]["fileUrl"],
            "hongguo-local://x?p=/d/1.mp4"
        );
        assert_eq!(data["episodes"][1]["status"], "downloading");
        assert_eq!(data["episodes"][1]["progress"], 42.0);
        assert_eq!(data["episodes"][2]["status"], "pending");
        assert_eq!(data["episodes"][3]["status"], "failed");
        assert_eq!(data["episodes"][3]["error"], "boom");
        assert_eq!(data["episodes"][3]["localCheck"], Value::Null);
        let summary = lib.progress_summary();
        assert_eq!(
            summary["progress"]["1001"],
            json!({"completed": 1, "total": 4})
        );
        assert_eq!(summary["pending"], json!([]));
        // After TTL the cached series becomes pending; new series starts at 0.
        lib.set_clock(|| 2000);
        assert_eq!(lib.progress_summary()["pending"], json!(["1001"]));
        // Local URL failure downgrades episode back to missing.
        let data2 = lib.episodes_data("1001", true, &scan, |_, _| None);
        assert_eq!(data2["episodes"][0]["status"], "missing");
        assert_eq!(data2["episodes"][0]["fileUrl"], Value::Null);
    }

    #[test]
    fn episode_panel_geometry_opens_portrait_and_closes_restoring_x_and_width() {
        let mut panel = EpisodePanel::new();
        let bounds = BoundsRect {
            x: 100.0,
            y: 50.0,
            width: 400.0,
            height: 600.0,
        };
        let area = BoundsRect {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 900.0,
        };
        assert!(panel
            .set_open(true, "landscape", bounds, area, 300.0)
            .is_err());
        let (opened, width) = panel
            .set_open(true, "portrait", bounds, area, 300.0)
            .unwrap();
        assert_eq!(width, 200.0);
        assert_eq!(
            opened,
            BoundsRect {
                x: 100.0,
                y: 50.0,
                width: 600.0,
                height: 600.0
            }
        );
        assert_eq!(
            panel
                .set_open(true, "portrait", opened, area, 300.0)
                .unwrap()
                .1,
            200.0
        );
        let closed = panel.close(opened, area, 300.0);
        assert_eq!(closed, bounds);
        // Clamping when windows near right edge.
        let edge = BoundsRect {
            x: 700.0,
            y: 0.0,
            width: 400.0,
            height: 600.0,
        };
        let (opened_edge, _) = panel.set_open(true, "portrait", edge, area, 300.0).unwrap();
        assert_eq!(opened_edge.x, 200.0);
        assert_eq!(opened_edge.width, 600.0);
        let closed_edge = panel.close(opened_edge, area, 300.0);
        assert_eq!(closed_edge.x, 400.0);
        assert_eq!(closed_edge.width, 400.0);
    }
}
