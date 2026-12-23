//! Download task view sorting and conflict detection compatible with
//! `src/native/download-task-view.js`.

use serde_json::{json, Value};
use std::collections::HashMap;

fn status_order(status: &str) -> i32 {
    match status {
        "downloading" => 0,
        "pending" => 1,
        "failed" => 2,
        "stopped" => 3,
        "completed" => 4,
        _ => 99,
    }
}

fn as_f64(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Returns map of savePath -> task indices for paths shared by different vids.
pub fn path_conflicts(tasks: &[Value]) -> HashMap<String, Vec<usize>> {
    let mut paths: HashMap<String, Vec<(usize, String)>> = HashMap::new();
    for (index, task) in tasks.iter().enumerate() {
        let Some(obj) = task.as_object() else {
            continue;
        };
        let Some(save_path) = obj.get("savePath").and_then(Value::as_str) else {
            continue;
        };
        if save_path.is_empty() {
            continue;
        }
        let vid = obj
            .get("hongguoInfo")
            .and_then(|info| info.get("vid"))
            .map(|v| match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            })
            .unwrap_or_default();
        paths
            .entry(save_path.to_string())
            .or_default()
            .push((index, vid));
    }
    let mut conflicts = HashMap::new();
    for (file, rows) in paths {
        if rows.len() > 1 && rows.iter().any(|(_, vid)| *vid != rows[0].1) {
            conflicts.insert(file, rows.into_iter().map(|(index, _)| index).collect());
        }
    }
    conflicts
}

pub fn download_task_view<H, X>(
    tasks: &[Value],
    has_complete_file: H,
    xifan_title_conflict: X,
) -> Vec<Value>
where
    H: Fn(&Value, &HashMap<String, Vec<usize>>) -> bool,
    X: Fn(&Value) -> bool,
{
    let conflicts = path_conflicts(tasks);
    let mut indices: Vec<usize> = (0..tasks.len()).collect();
    indices.sort_by(|a, b| {
        let task_a = &tasks[*a];
        let task_b = &tasks[*b];
        let wa = status_order(task_a.get("status").and_then(Value::as_str).unwrap_or(""));
        let wb = status_order(task_b.get("status").and_then(Value::as_str).unwrap_or(""));
        if wa != wb {
            return wa.cmp(&wb);
        }
        if wa <= 1 {
            let vid_a = as_f64(task_a.pointer("/hongguoInfo/vid_index"));
            let vid_b = as_f64(task_b.pointer("/hongguoInfo/vid_index"));
            let start_a = as_f64(task_a.get("startTime"));
            let start_b = as_f64(task_b.get("startTime"));
            vid_a
                .partial_cmp(&vid_b)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    start_a
                        .partial_cmp(&start_b)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        } else {
            let end_a = {
                let end = as_f64(task_a.get("endTime"));
                if end != 0.0 {
                    end
                } else {
                    as_f64(task_a.get("startTime"))
                }
            };
            let end_b = {
                let end = as_f64(task_b.get("endTime"));
                if end != 0.0 {
                    end
                } else {
                    as_f64(task_b.get("startTime"))
                }
            };
            end_b
                .partial_cmp(&end_a)
                .unwrap_or(std::cmp::Ordering::Equal)
        }
    });

    indices
        .into_iter()
        .map(|index| {
            let task = &tasks[index];
            let mut serializable = task.clone();
            if let Some(obj) = serializable.as_object_mut() {
                obj.remove("cancelSource");
                obj.remove("writer");
            }
            let info = task.get("hongguoInfo");
            let series_id = info
                .and_then(|v| v.get("series_id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if series_id.starts_with("xifan:") && xifan_title_conflict(task) {
                if let Some(obj) = serializable.as_object_mut() {
                    let title = info
                        .and_then(|v| v.get("series_title"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let vid_index = info
                        .and_then(|v| v.get("vid_index"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0) as i64;
                    obj.insert(
                        "title".to_string(),
                        Value::String(format!("《{title}》第{vid_index:03}集")),
                    );
                }
            }
            let status = task.get("status").and_then(Value::as_str).unwrap_or("");
            if status == "completed" && !has_complete_file(task, &conflicts) {
                if let Some(obj) = serializable.as_object_mut() {
                    obj.insert("status".to_string(), Value::String("failed".to_string()));
                    obj.insert("progress".to_string(), json!(0));
                    obj.insert("qualityNotice".to_string(), Value::String(String::new()));
                    obj.insert(
                        "error".to_string(),
                        Value::String("本地文件已丢失或路径冲突，请重新下载".to_string()),
                    );
                }
                return serializable;
            }
            if let Some(obj) = serializable.as_object_mut() {
                let notice = if status == "downloading" || status == "completed" {
                    task.get("qualityNotice")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                } else {
                    String::new()
                };
                obj.insert("qualityNotice".to_string(), Value::String(notice));
            }
            serializable
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_conflicting_paths_only_for_different_vids() {
        let tasks = vec![
            json!({"id": "a", "savePath": "/x.mp4", "hongguoInfo": {"vid": "v1"}}),
            json!({"id": "b", "savePath": "/x.mp4", "hongguoInfo": {"vid": "v2"}}),
            json!({"id": "c", "savePath": "/y.mp4", "hongguoInfo": {"vid": "v3"}}),
            json!({"id": "d", "savePath": "/y.mp4", "hongguoInfo": {"vid": "v3"}}),
        ];
        let conflicts = path_conflicts(&tasks);
        assert!(conflicts.contains_key("/x.mp4"));
        assert_eq!(conflicts["/x.mp4"], vec![0, 1]);
        assert!(!conflicts.contains_key("/y.mp4"));
    }

    #[test]
    fn sorts_by_status_and_rewrites_missing_or_conflicting_tasks() {
        let tasks = vec![
            json!({"id": "done", "status": "completed", "savePath": "/ok.mp4", "endTime": 10, "hongguoInfo": {"vid_index": 1}}),
            json!({"id": "wait", "status": "pending", "startTime": 2, "hongguoInfo": {"vid_index": 5}}),
            json!({"id": "run", "status": "downloading", "startTime": 1, "cancelSource": 1, "hongguoInfo": {"vid_index": 2}}),
            json!({"id": "lost", "status": "completed", "savePath": "/missing.mp4", "endTime": 5, "hongguoInfo": {"vid_index": 3}}),
        ];
        let view = download_task_view(
            &tasks,
            |task, conflicts| {
                let path = task.get("savePath").and_then(Value::as_str).unwrap_or("");
                path == "/ok.mp4" && !conflicts.contains_key(path)
            },
            |_| false,
        );
        let ids: Vec<&str> = view
            .iter()
            .map(|task| task["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["run", "wait", "done", "lost"]);
        assert!(!view[0].as_object().unwrap().contains_key("cancelSource"));
        let lost = view.iter().find(|t| t["id"] == "lost").unwrap();
        assert_eq!(lost["status"], "failed");
        assert_eq!(lost["error"], "本地文件已丢失或路径冲突，请重新下载");
        let done = view.iter().find(|t| t["id"] == "done").unwrap();
        assert_eq!(done["status"], "completed");
    }
}
