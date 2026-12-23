//! DownloadManager view model compatible with `src/components/DownloadManager.jsx`
//! and `download-manager.test.mjs`: stable series/episode ordering, cross-page
//! selection, series filtering/pagination, deletion estimates and status labels.

use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};

pub const PAGE_SIZE: usize = 100;

pub fn status_text(status: &str) -> &'static str {
    match status {
        "pending" => "等待中",
        "downloading" => "下载中",
        "completed" => "已完成",
        "failed" => "失败",
        "stopped" => "已停止",
        _ => "",
    }
}

pub fn status_order(status: &str) -> i32 {
    match status {
        "downloading" => 0,
        "pending" => 1,
        "failed" => 2,
        "stopped" => 3,
        "completed" => 4,
        _ => 99,
    }
}

pub fn task_id(task: &Value) -> String {
    value_string(task.get("id"))
}

pub fn is_waiting_retry(task: &Value) -> bool {
    task.get("status").and_then(Value::as_str) == Some("failed")
        && task.get("retryAt").map(js_truthy).unwrap_or(false)
}

pub fn needs_manual_retry(task: &Value) -> bool {
    let status = task.get("status").and_then(Value::as_str).unwrap_or("");
    status == "stopped" || (status == "failed" && !is_waiting_retry(task))
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|v| v != 0.0 && !v.is_nan()).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn value_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

pub fn series_key(task: &Value) -> String {
    let info = task.get("hongguoInfo");
    let sid = info.and_then(|v| v.get("series_id"));
    if let Some(sid) = sid.filter(|v| !v.is_null()) {
        format!("series:{}", value_string(Some(sid)))
    } else {
        format!("task:{}", task_id(task))
    }
}

pub fn series_label(task: &Value) -> String {
    let info = task.get("hongguoInfo");
    for key in ["series_title"] {
        if let Some(s) = info.and_then(|v| v.get(key)).and_then(Value::as_str) {
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    for key in ["title", "filename"] {
        if let Some(s) = task.get(key).and_then(Value::as_str) {
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    String::new()
}

fn vid_index(task: &Value) -> f64 {
    let raw = task.get("hongguoInfo").and_then(|v| v.get("vid_index"));
    match raw {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()).unwrap_or(0.0),
        Some(Value::String(s)) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .unwrap_or(0.0),
        _ => 0.0,
    }
}

fn start_time(task: &Value) -> f64 {
    match task.get("startTime") {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()).unwrap_or(0.0),
        Some(Value::String(s)) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Approximate JS `localeCompare('zh-CN', { numeric: true })`: numeric chunks are
/// compared by value, non-numeric chunks by code point (case-insensitive ASCII).
fn natural_compare(a: &str, b: &str) -> Ordering {
    let av: Vec<char> = a.chars().flat_map(char::to_lowercase).collect();
    let bv: Vec<char> = b.chars().flat_map(char::to_lowercase).collect();
    let (mut i, mut j) = (0usize, 0usize);
    while i < av.len() && j < bv.len() {
        let (ca, cb) = (av[i], bv[j]);
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let si = i;
            while i < av.len() && av[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < bv.len() && bv[j].is_ascii_digit() {
                j += 1;
            }
            let an: String = av[si..i].iter().collect();
            let bn: String = bv[sj..j].iter().collect();
            let at = an.trim_start_matches('0');
            let bt = bn.trim_start_matches('0');
            let ord = at
                .len()
                .cmp(&bt.len())
                .then_with(|| at.cmp(bt))
                .then_with(|| an.len().cmp(&bn.len()));
            if ord != Ordering::Equal {
                return ord;
            }
            continue;
        }
        if ca != cb {
            return ca.cmp(&cb);
        }
        i += 1;
        j += 1;
    }
    av.len().cmp(&bv.len())
}

/// Stable DownloadManager order: groups ranked by most active status and newest
/// start time, groups sorted by natural series label/key, episodes by vid_index.
pub fn sort_tasks(tasks: &[Value]) -> Vec<Value> {
    #[derive(Clone, Copy)]
    struct Group {
        rank: i32,
        time: f64,
    }
    let mut groups: HashMap<String, Group> = HashMap::new();
    for task in tasks {
        let key = series_key(task);
        let status = task.get("status").and_then(Value::as_str).unwrap_or("");
        let entry = groups.entry(key).or_insert(Group {
            rank: 99,
            time: 0.0,
        });
        entry.rank = entry.rank.min(status_order(status));
        entry.time = entry.time.max(start_time(task));
    }
    let mut out = tasks.to_vec();
    out.sort_by(|a, b| {
        let ka = series_key(a);
        let kb = series_key(b);
        if ka != kb {
            let ga = groups.get(&ka).copied().unwrap_or(Group {
                rank: 99,
                time: 0.0,
            });
            let gb = groups.get(&kb).copied().unwrap_or(Group {
                rank: 99,
                time: 0.0,
            });
            return ga
                .rank
                .cmp(&gb.rank)
                .then_with(|| gb.time.partial_cmp(&ga.time).unwrap_or(Ordering::Equal))
                .then_with(|| natural_compare(&ka, &kb));
        }
        vid_index(a)
            .partial_cmp(&vid_index(b))
            .unwrap_or(Ordering::Equal)
            .then_with(|| {
                start_time(a)
                    .partial_cmp(&start_time(b))
                    .unwrap_or(Ordering::Equal)
            })
    });
    out
}

pub fn fmt_elapsed(seconds: f64) -> String {
    let raw = if seconds.is_finite() {
        seconds.max(0.0).floor() as i64
    } else {
        0
    };
    if raw < 60 {
        format!("{raw} 秒")
    } else if raw < 3600 {
        format!("{} 分 {} 秒", raw / 60, raw % 60)
    } else {
        format!("{} 小时 {} 分", raw / 3600, (raw % 3600) / 60)
    }
}

pub fn fmt_bytes(bytes: f64) -> String {
    if !bytes.is_finite() || bytes <= 0.0 {
        return "0 B".into();
    }
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes;
    let mut index = 0usize;
    while value >= 1024.0 && index < UNITS.len() - 1 {
        value /= 1024.0;
        index += 1;
    }
    let fixed = if value >= 100.0 || index == 0 { 0 } else { 1 };
    format!("{:.*} {}", fixed, value, UNITS[index])
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesOption {
    pub key: String,
    pub label: String,
    pub count: usize,
    pub waiting: usize,
    pub failed: usize,
}

pub fn series_options(tasks: &[Value]) -> Vec<SeriesOption> {
    let mut groups: HashMap<String, SeriesOption> = HashMap::new();
    for task in tasks {
        let key = series_key(task);
        let label = series_label(task);
        let entry = groups.entry(key.clone()).or_insert(SeriesOption {
            key,
            label,
            count: 0,
            waiting: 0,
            failed: 0,
        });
        entry.count += 1;
        if is_waiting_retry(task) {
            entry.waiting += 1;
        }
        if needs_manual_retry(task) {
            entry.failed += 1;
        }
    }
    let mut out: Vec<SeriesOption> = groups.into_values().collect();
    out.sort_by(|a, b| natural_compare(&a.label, &b.label));
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    selected: BTreeSet<String>,
    page: usize,
    series_filter: String,
}

impl Selection {
    pub fn new() -> Self {
        Self {
            page: 1,
            ..Self::default()
        }
    }
    pub fn selected(&self) -> &BTreeSet<String> {
        &self.selected
    }
    pub fn selected_count(&self) -> usize {
        self.selected.len()
    }
    pub fn page(&self) -> usize {
        self.page
    }
    pub fn series_filter(&self) -> &str {
        &self.series_filter
    }

    pub fn toggle(&mut self, id: &str) {
        if !self.selected.remove(id) {
            self.selected.insert(id.to_string());
        }
    }
    pub fn clear(&mut self) {
        self.selected.clear();
    }
    pub fn select_all(&mut self, scoped_tasks: &[Value]) {
        self.selected = scoped_tasks
            .iter()
            .map(task_id)
            .filter(|id| !id.is_empty())
            .collect();
    }
    pub fn set_series_filter(&mut self, filter: &str, tasks: &[Value]) {
        let options = series_options(tasks);
        self.series_filter = if options.iter().any(|o| o.key == filter) {
            filter.to_string()
        } else {
            String::new()
        };
        self.page = 1;
    }
    pub fn active_filter(&self, tasks: &[Value]) -> String {
        if series_options(tasks)
            .iter()
            .any(|o| o.key == self.series_filter)
        {
            self.series_filter.clone()
        } else {
            String::new()
        }
    }
    pub fn scoped_tasks(&self, tasks: &[Value]) -> Vec<Value> {
        let filter = self.active_filter(tasks);
        if filter.is_empty() {
            tasks.to_vec()
        } else {
            tasks
                .iter()
                .filter(|t| series_key(t) == filter)
                .cloned()
                .collect()
        }
    }
    pub fn sorted_ids(&self, tasks: &[Value]) -> Vec<String> {
        sort_tasks(tasks)
            .iter()
            .map(task_id)
            .filter(|id| !id.is_empty())
            .collect()
    }
    pub fn scoped_ids(&self, tasks: &[Value]) -> Vec<String> {
        let filter = self.active_filter(tasks);
        let by_id: HashMap<String, Value> = tasks.iter().map(|t| (task_id(t), t.clone())).collect();
        self.sorted_ids(tasks)
            .into_iter()
            .filter(|id| {
                if filter.is_empty() {
                    return true;
                }
                by_id
                    .get(id)
                    .map(|t| series_key(t) == filter)
                    .unwrap_or(false)
            })
            .collect()
    }
    pub fn page_count(&self, tasks: &[Value]) -> usize {
        let ids = self.scoped_ids(tasks);
        ((ids.len() + PAGE_SIZE - 1) / PAGE_SIZE).max(1)
    }
    pub fn current_page(&self, tasks: &[Value]) -> usize {
        self.page.min(self.page_count(tasks)).max(1)
    }
    pub fn set_page(&mut self, page: usize, tasks: &[Value]) {
        self.page = page.max(1).min(self.page_count(tasks));
    }
    pub fn visible_tasks(&self, tasks: &[Value]) -> Vec<Value> {
        let ids = self.scoped_ids(tasks);
        let cp = self.current_page(tasks);
        let by_id: HashMap<String, Value> = tasks.iter().map(|t| (task_id(t), t.clone())).collect();
        ids.into_iter()
            .skip((cp - 1) * PAGE_SIZE)
            .take(PAGE_SIZE)
            .filter_map(|id| by_id.get(&id).cloned())
            .collect()
    }
    pub fn all_selected(&self, tasks: &[Value]) -> bool {
        let scoped = self.scoped_tasks(tasks);
        !scoped.is_empty() && scoped.iter().all(|t| self.selected.contains(&task_id(t)))
    }
    pub fn selected_tasks(&self, tasks: &[Value]) -> Vec<Value> {
        tasks
            .iter()
            .filter(|t| self.selected.contains(&task_id(t)))
            .cloned()
            .collect()
    }
    pub fn retryable_selected_count(&self, tasks: &[Value]) -> usize {
        tasks
            .iter()
            .filter(|t| {
                self.selected.contains(&task_id(t))
                    && matches!(
                        t.get("status").and_then(Value::as_str),
                        Some("failed" | "stopped")
                    )
            })
            .count()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeleteEstimate {
    pub count: usize,
    pub completed_with_file: usize,
    pub est_bytes: u64,
}

pub fn delete_estimate(tasks: &[Value]) -> DeleteEstimate {
    let mut est_bytes = 0u64;
    let mut completed_with_file = 0usize;
    let mut count = 0usize;
    for task in tasks {
        if task.is_null() {
            continue;
        }
        count += 1;
        let total = task
            .get("totalBytes")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let received = task
            .get("receivedBytes")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let bytes = if total != 0.0 { total } else { received };
        if bytes.is_finite() && bytes > 0.0 {
            est_bytes = est_bytes.saturating_add(bytes as u64);
        }
        if task.get("status").and_then(Value::as_str) == Some("completed") {
            completed_with_file += 1;
        }
    }
    DeleteEstimate {
        count,
        completed_with_file,
        est_bytes,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopedCounts {
    pub active: usize,
    pub completed: usize,
    pub retrying: usize,
    pub failed: usize,
}

pub fn scoped_counts(tasks: &[Value]) -> ScopedCounts {
    let mut out = ScopedCounts::default();
    for task in tasks {
        let status = task.get("status").and_then(Value::as_str).unwrap_or("");
        if status == "downloading" || status == "pending" {
            out.active += 1;
        } else if status == "completed" {
            out.completed += 1;
        }
        if is_waiting_retry(task) {
            out.retrying += 1;
        }
        if needs_manual_retry(task) {
            out.failed += 1;
        }
    }
    out
}

pub fn pausable_count(tasks: &[Value]) -> usize {
    tasks
        .iter()
        .filter(|task| {
            let status = task.get("status").and_then(Value::as_str).unwrap_or("");
            status == "pending"
                || status == "downloading"
                || (status == "failed" && task.get("retryAt").map(js_truthy).unwrap_or(false))
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn task(id: &str, sid: Option<&str>, vid: i64, status: &str, start: i64) -> Value {
        json!({
            "id": id,
            "title": format!("剧{id}"),
            "status": status,
            "startTime": start,
            "hongguoInfo": sid.map(|s| json!({"series_id": s, "series_title": format!("剧 {s}"), "vid_index": vid})),
        })
    }

    #[test]
    fn sorts_groups_by_active_status_then_time_and_episodes_numerically() {
        let tasks = vec![
            task("a2", Some("1"), 10, "completed", 50),
            task("a1", Some("1"), 2, "completed", 40),
            task("b1", Some("2"), 1, "downloading", 10),
            task("c1", None, 0, "failed", 90),
        ];
        let sorted: Vec<String> = sort_tasks(&tasks).iter().map(task_id).collect();
        assert_eq!(sorted, vec!["b1", "c1", "a1", "a2"]);
        assert_eq!(status_text("downloading"), "下载中");
        assert_eq!(fmt_elapsed(3661.9), "1 小时 1 分");
        assert_eq!(fmt_bytes(1536.0), "1.5 KB");
        assert_eq!(fmt_bytes(1024.0), "1.0 KB");
    }

    #[test]
    fn cross_page_selection_and_filters_preserve_selection() {
        let mut tasks = Vec::new();
        for i in 1..=205 {
            tasks.push(task(&format!("t{i}"), Some("series1"), i, "completed", i));
        }
        tasks.push(task("other", Some("series2"), 1, "failed", 300));
        let mut sel = Selection::new();
        assert_eq!(sel.page_count(&tasks), 3);
        let p1 = sel.visible_tasks(&tasks);
        assert_eq!(p1.len(), 100);
        let first_id = task_id(&p1[0]);
        sel.toggle(&first_id);
        sel.set_page(3, &tasks);
        let p3 = sel.visible_tasks(&tasks);
        let last_id = task_id(p3.last().unwrap());
        sel.toggle(&last_id);
        assert_eq!(sel.selected_count(), 2);
        // filter keeps selected ids cross-page, selection scope changes
        sel.set_series_filter("series:series2", &tasks);
        assert_eq!(sel.scoped_tasks(&tasks).len(), 1);
        assert_eq!(sel.retryable_selected_count(&tasks), 1);
        assert_eq!(sel.active_filter(&tasks), "series:series2");
        sel.select_all(&sel.scoped_tasks(&tasks));
        assert!(sel.all_selected(&tasks));
        assert_eq!(sel.selected_tasks(&tasks).len(), 1);
        sel.clear();
        assert_eq!(sel.selected_count(), 0);
        let est = delete_estimate(&tasks);
        assert_eq!(est.count, 206);
        assert_eq!(est.completed_with_file, 205);
        let counts = scoped_counts(&[
            task("f", None, 0, "failed", 0),
            task("r", None, 0, "failed", 0),
        ]);
        assert_eq!(counts.failed, 2);
        assert_eq!(pausable_count(&tasks), 0);
    }
}
