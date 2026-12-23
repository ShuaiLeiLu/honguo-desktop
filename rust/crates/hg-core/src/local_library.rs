//! Local favorites/calendar and episode-heart storage compatible with
//! `src/localLibrary.js`.

use chrono::{DateTime, FixedOffset, NaiveDateTime, Utc};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

pub const STORAGE_KEY: &str = "hongguo:public-library:v1";
pub const CHANGE_EVENT: &str = "hongguo:public-library-changed";
pub const MAX_TRANSIENT_SERIES: usize = 500;

#[derive(Debug, Clone, PartialEq)]
pub struct LocalSeries {
    pub id: String,
    pub title: String,
    pub published_at: Option<f64>,
    pub favorite: bool,
    pub cover: String,
    pub liked_episode_ids: Vec<String>,
}

// The custom derive name above is a typo guard; use manual JSON conversion.
impl LocalSeries {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "published_at": self.published_at,
            "favorite": self.favorite,
            "cover": self.cover,
            "liked_episode_ids": self.liked_episode_ids,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalLibrarySnapshot {
    pub items: Vec<LocalSeries>,
    pub error: String,
}

pub fn valid_published_at(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Number(number)) => number
            .as_f64()
            .map(|v| v.is_finite() && v > 0.0)
            .unwrap_or(false),
        _ => false,
    }
}

fn parse_liked_ids(value: Option<&Value>) -> Result<Vec<String>, ()> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Some(array) = value.as_array() else {
        return Err(());
    };
    let mut result = Vec::new();
    for item in array {
        let Some(text) = item.as_str() else {
            return Err(());
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(());
        }
        if !result.iter().any(|id| id == trimmed) {
            result.push(trimmed.to_string());
        }
    }
    Ok(result)
}

fn error_init() -> LocalLibrarySnapshot {
    LocalLibrarySnapshot {
        items: Vec::new(),
        error: String::new(),
    }
}

pub fn read_local_library(raw: Option<&str>) -> LocalLibrarySnapshot {
    let raw = match raw {
        Some(text) if !text.is_empty() => text,
        _ => "[]",
    };
    let value: Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(error) => {
            return LocalLibrarySnapshot {
                items: Vec::new(),
                error: format!("无法读取本机收藏与日历：{error}。原有数据未改动。"),
            };
        }
    };
    let Value::Array(items) = value else {
        return LocalLibrarySnapshot {
            items: Vec::new(),
            error: "无法读取本机收藏与日历：保存的数据格式不正确。原有数据未改动。".to_string(),
        };
    };
    let mut normalized = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            return LocalLibrarySnapshot {
                items: Vec::new(),
                error: "无法读取本机收藏与日历：保存的数据格式不正确。原有数据未改动。".to_string(),
            };
        };
        let id = obj.get("id").and_then(Value::as_str).unwrap_or("");
        let title = obj.get("title").and_then(Value::as_str);
        let favorite = obj.get("favorite").and_then(Value::as_bool);
        let published = obj.get("published_at");
        let published_valid = published
            .map(|value| value.is_null() || valid_published_at(Some(value)))
            .unwrap_or(true);
        if id.is_empty() || title.is_none() || favorite.is_none() || !published_valid {
            return LocalLibrarySnapshot {
                items: Vec::new(),
                error: "无法读取本机收藏与日历：保存的数据格式不正确。原有数据未改动。".to_string(),
            };
        }
        let liked = match parse_liked_ids(obj.get("liked_episode_ids")) {
            Ok(ids) => ids,
            Err(()) => {
                return LocalLibrarySnapshot {
                    items: Vec::new(),
                    error: "无法读取本机收藏与日历：保存的数据格式不正确。原有数据未改动。"
                        .to_string(),
                };
            }
        };
        normalized.push(LocalSeries {
            id: id.to_string(),
            title: title.unwrap().to_string(),
            published_at: if valid_published_at(published) {
                published.and_then(Value::as_f64)
            } else {
                None
            },
            favorite: favorite.unwrap(),
            cover: obj
                .get("cover")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            liked_episode_ids: liked,
        });
    }
    LocalLibrarySnapshot {
        items: normalized,
        error: String::new(),
    }
}

fn prune_library(items: Vec<LocalSeries>) -> Vec<LocalSeries> {
    let mut retained = Vec::new();
    let mut transient = Vec::new();
    for item in items {
        if item.favorite || !item.liked_episode_ids.is_empty() {
            retained.push(item);
        } else {
            transient.push(item);
        }
    }
    let start = transient.len().saturating_sub(MAX_TRANSIENT_SERIES);
    retained.extend(transient.into_iter().skip(start));
    retained
}

pub fn save_local_series(
    previous: &[LocalSeries],
    id: &str,
    title: &str,
    published_at: Option<&Value>,
    favorite: Option<bool>,
    cover: Option<&str>,
    liked_episode_ids: Option<&Value>,
) -> Result<Vec<LocalSeries>, LocalLibrarySnapshot> {
    let series_id = id.trim();
    let title_trimmed = title.trim();
    if series_id.is_empty() || title_trimmed.is_empty() {
        return Err(LocalLibrarySnapshot {
            items: previous.to_vec(),
            error: "缺少剧集名称或编号，无法保存到本机。".to_string(),
        });
    }
    let existing = previous.iter().find(|item| item.id == series_id);
    let next_likes = match liked_episode_ids {
        None => existing
            .map(|item| item.liked_episode_ids.clone())
            .unwrap_or_default(),
        Some(value) => match parse_liked_ids(Some(value)) {
            Ok(ids) => ids,
            Err(()) => {
                return Err(LocalLibrarySnapshot {
                    items: previous.to_vec(),
                    error: "分集小红心数据格式不正确，本机记录未改动。".to_string(),
                });
            }
        },
    };
    let next_published = if valid_published_at(published_at) {
        published_at.and_then(Value::as_f64)
    } else {
        existing.and_then(|item| item.published_at)
    };
    let next_favorite =
        favorite.unwrap_or_else(|| existing.map(|item| item.favorite).unwrap_or(false));
    let next_cover = cover
        .filter(|value| {
            let lower = value.to_ascii_lowercase();
            lower.starts_with("http://") || lower.starts_with("https://")
        })
        .map(ToString::to_string)
        .or_else(|| existing.map(|item| item.cover.clone()))
        .unwrap_or_default();
    let mut items: Vec<LocalSeries> = previous
        .iter()
        .filter(|item| item.id != series_id)
        .cloned()
        .collect();
    items.push(LocalSeries {
        id: series_id.to_string(),
        title: title_trimmed.to_string(),
        published_at: next_published,
        favorite: next_favorite,
        cover: next_cover,
        liked_episode_ids: next_likes,
    });
    Ok(prune_library(items))
}

pub fn serialize_library(items: &[LocalSeries]) -> String {
    let values: Vec<Value> = items
        .iter()
        .map(|item| {
            json!({
                "id": item.id,
                "title": item.title,
                "published_at": item.published_at,
                "favorite": item.favorite,
                "cover": item.cover,
                "liked_episode_ids": item.liked_episode_ids,
            })
        })
        .collect();
    serde_json::to_string(&values).unwrap_or_else(|_| "[]".to_string())
}

pub fn remove_local_series(previous: &[LocalSeries], id: &str) -> Vec<LocalSeries> {
    previous
        .iter()
        .filter(|item| item.id != id)
        .cloned()
        .collect()
}

pub fn public_date_key(timestamp: Option<f64>) -> String {
    let Some(value) = timestamp.filter(|v| v.is_finite() && *v > 0.0) else {
        return String::new();
    };
    let Some(dt) = DateTime::<Utc>::from_timestamp_millis(value as i64) else {
        return String::new();
    };
    let shanghai = FixedOffset::east_opt(8 * 3600).unwrap();
    let local = dt.with_timezone(&shanghai);
    local.format("%Y-%m-%d").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_entries_gain_empty_heart_list_and_keep_existing_fields() {
        let old = r#"[{"id":"12345678","title":"Fixture","published_at":null,"favorite":true,"cover":"https://example.com/cover.jpg"}]"#;
        let snapshot = read_local_library(Some(old));
        assert_eq!(snapshot.error, "");
        assert_eq!(snapshot.items.len(), 1);
        assert!(snapshot.items[0].liked_episode_ids.is_empty());
        assert!(snapshot.items[0].favorite);
        let items = save_local_series(
            &snapshot.items,
            "12345678",
            "Fixture",
            Some(&json!(1762041600)),
            None,
            None,
            Some(&json!(["7500000000000000011"])),
        )
        .unwrap();
        assert!(items[0].favorite);
        assert_eq!(items[0].cover, "https://example.com/cover.jpg");
        assert_eq!(items[0].liked_episode_ids, vec!["7500000000000000011"]);

        let items =
            save_local_series(&items, "12345678", "Fixture", None, None, Some(""), None).unwrap();
        assert!(items[0].favorite);
        assert_eq!(items[0].liked_episode_ids, vec!["7500000000000000011"]);

        let items = save_local_series(
            &items,
            "12345678",
            "Fixture",
            None,
            None,
            None,
            Some(&json!([])),
        )
        .unwrap();
        assert!(items[0].liked_episode_ids.is_empty());
    }

    #[test]
    fn rejects_corrupt_stored_data_and_invalid_inputs() {
        let bad = read_local_library(Some("not json"));
        assert!(bad.error.contains("无法读取本机收藏与日历"));
        assert!(bad.items.is_empty());
        let bad_schema = read_local_library(Some(r#"[{"id":1}]"#));
        assert!(bad_schema.error.contains("格式不正确"));
        let err = save_local_series(&[], "", "X", None, None, None, None).unwrap_err();
        assert!(err.error.contains("缺少剧集名称或编号"));
        let snapshot = read_local_library(Some(
            r#"[{"id":"1","title":"T","published_at":null,"favorite":false,"cover":"","liked_episode_ids":["a"]}]"#,
        ));
        let err = save_local_series(
            &snapshot.items,
            "1",
            "T",
            None,
            None,
            None,
            Some(&json!(["", "a"])),
        )
        .unwrap_err();
        assert!(err.error.contains("分集小红心数据格式不正确"));
    }

    #[test]
    fn prunes_transient_series_while_keeping_favorites_and_hearts() {
        let mut items = Vec::new();
        for i in 0..510 {
            items.push(LocalSeries {
                id: format!("{i}"),
                title: format!("T{i}"),
                published_at: None,
                favorite: false,
                cover: String::new(),
                liked_episode_ids: Vec::new(),
            });
        }
        items.push(LocalSeries {
            id: "fav".to_string(),
            title: "Fav".to_string(),
            published_at: Some(1.0),
            favorite: true,
            cover: String::new(),
            liked_episode_ids: Vec::new(),
        });
        items.push(LocalSeries {
            id: "heart".to_string(),
            title: "Heart".to_string(),
            published_at: None,
            favorite: false,
            cover: String::new(),
            liked_episode_ids: vec!["ep".to_string()],
        });
        let pruned = prune_library(items);
        assert!(pruned.iter().any(|item| item.id == "fav"));
        assert!(pruned.iter().any(|item| item.id == "heart"));
        assert_eq!(pruned.len(), MAX_TRANSIENT_SERIES + 2);
        assert!(!pruned.iter().any(|item| item.id == "0"));
    }

    #[test]
    fn formats_shanghai_date_keys() {
        // 2025-11-01T16:00:00Z == 2025-11-02 00:00 in Asia/Shanghai.
        let ts = 1762012800.0 * 1000.0;
        assert_eq!(public_date_key(Some(ts)), "2025-11-02");
        assert_eq!(public_date_key(Some(0.0)), "");
        assert_eq!(public_date_key(None), "");
    }
}
