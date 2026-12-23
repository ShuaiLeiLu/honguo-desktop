//! Sidebar module visibility and pure-watch mode compatible with
//! `src/sidebarModules.mjs`.

use serde_json::Value;
use std::collections::HashMap;

pub const SIDEBAR_VISIBILITY_STORAGE_KEY: &str = "hongguo:hidden-sidebar-items:v1";
pub const SIDEBAR_VISIBILITY_EVENT: &str = "hongguo-sidebar-visibility-changed";
pub const PURE_WATCH_MODE_STORAGE_KEY: &str = "hongguo:pure-watch-mode:v1";
pub const PURE_WATCH_HIDDEN_IDS: [&str; 3] = ["feed", "immersive", "account"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidebarModuleItem {
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
}

pub const SIDEBAR_MODULE_ITEMS: [SidebarModuleItem; 12] = [
    SidebarModuleItem {
        id: "browse",
        label: "发现短剧",
        group: "main",
    },
    SidebarModuleItem {
        id: "feed",
        label: "热播推荐",
        group: "main",
    },
    SidebarModuleItem {
        id: "immersive",
        label: "沉浸刷剧",
        group: "main",
    },
    SidebarModuleItem {
        id: "download",
        label: "搜索短剧",
        group: "main",
    },
    SidebarModuleItem {
        id: "player",
        label: "我的剧库",
        group: "main",
    },
    SidebarModuleItem {
        id: "history",
        label: "观看记录",
        group: "main",
    },
    SidebarModuleItem {
        id: "manager",
        label: "下载管理",
        group: "main",
    },
    SidebarModuleItem {
        id: "account",
        label: "红果账号",
        group: "main",
    },
    SidebarModuleItem {
        id: "diagnostics",
        label: "播放诊断",
        group: "main",
    },
    SidebarModuleItem {
        id: "collapse",
        label: "收起菜单",
        group: "tools",
    },
    SidebarModuleItem {
        id: "theme",
        label: "视觉风格",
        group: "tools",
    },
    SidebarModuleItem {
        id: "update",
        label: "检查更新",
        group: "tools",
    },
];

pub const MAIN_PAGE_IDS: [&str; 9] = [
    "browse",
    "feed",
    "immersive",
    "download",
    "player",
    "history",
    "manager",
    "account",
    "diagnostics",
];

pub fn is_valid_sidebar_id(id: &str) -> bool {
    SIDEBAR_MODULE_ITEMS.iter().any(|item| item.id == id)
}

pub fn sanitize_hidden_sidebar_items(ids: &[String]) -> Vec<String> {
    let mut result = Vec::new();
    for id in ids {
        if is_valid_sidebar_id(id) && !result.contains(id) {
            result.push(id.clone());
        }
    }
    result
}

pub trait KeyValueStorage {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&mut self, key: &str, value: String);
    fn remove(&mut self, key: &str);
}

impl KeyValueStorage for HashMap<String, String> {
    fn get(&self, key: &str) -> Option<String> {
        HashMap::get(self, key).cloned()
    }
    fn set(&mut self, key: &str, value: String) {
        self.insert(key.to_string(), value);
    }
    fn remove(&mut self, key: &str) {
        HashMap::remove(self, key);
    }
}

pub fn read_hidden_sidebar_items<S: KeyValueStorage>(storage: &S) -> Vec<String> {
    let Some(raw) = storage.get(SIDEBAR_VISIBILITY_STORAGE_KEY) else {
        return Vec::new();
    };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let ids: Vec<String> = items
        .into_iter()
        .filter_map(|item| item.as_str().map(ToString::to_string))
        .collect();
    sanitize_hidden_sidebar_items(&ids)
}

pub fn write_hidden_sidebar_items<S: KeyValueStorage>(
    hidden_ids: &[String],
    storage: &mut S,
) -> Vec<String> {
    let next = sanitize_hidden_sidebar_items(hidden_ids);
    if next.is_empty() {
        storage.remove(SIDEBAR_VISIBILITY_STORAGE_KEY);
    } else {
        storage.set(
            SIDEBAR_VISIBILITY_STORAGE_KEY,
            serde_json::to_string(&next).unwrap_or_else(|_| "[]".to_string()),
        );
    }
    next
}

pub fn toggle_sidebar_item_visibility<S: KeyValueStorage>(
    id: &str,
    storage: &mut S,
) -> Vec<String> {
    let mut next = read_hidden_sidebar_items(storage);
    if !is_valid_sidebar_id(id) {
        return next;
    }
    if let Some(pos) = next.iter().position(|item| item == id) {
        next.remove(pos);
    } else {
        next.push(id.to_string());
    }
    write_hidden_sidebar_items(&next, storage)
}

pub fn reset_hidden_sidebar_items<S: KeyValueStorage>(storage: &mut S) -> Vec<String> {
    write_hidden_sidebar_items(&[], storage)
}

pub fn read_pure_watch_mode<S: KeyValueStorage>(storage: &S) -> bool {
    storage
        .get(PURE_WATCH_MODE_STORAGE_KEY)
        .map(|value| value == "1")
        .unwrap_or(false)
}

pub fn write_pure_watch_mode<S: KeyValueStorage>(enabled: bool, storage: &mut S) -> bool {
    if enabled {
        storage.set(PURE_WATCH_MODE_STORAGE_KEY, "1".to_string());
    } else {
        storage.remove(PURE_WATCH_MODE_STORAGE_KEY);
    }
    enabled
}

pub fn is_pure_watch_hidden_page(id: &str) -> bool {
    PURE_WATCH_HIDDEN_IDS.contains(&id)
}

pub fn get_effective_hidden_sidebar_items(
    hidden_ids: &[String],
    pure_watch_mode: bool,
) -> Vec<String> {
    let mut effective = sanitize_hidden_sidebar_items(hidden_ids);
    if pure_watch_mode {
        for id in PURE_WATCH_HIDDEN_IDS {
            if !effective.contains(&id.to_string()) {
                effective.push(id.to_string());
            }
        }
    }
    effective
}

pub fn resolve_initial_page(hidden_ids: &[String]) -> &'static str {
    let hidden = sanitize_hidden_sidebar_items(hidden_ids);
    for id in MAIN_PAGE_IDS {
        if !hidden.contains(&id.to_string()) {
            return id;
        }
    }
    "settings"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility_persists_toggled_items_and_ignores_invalid_ids() {
        let mut storage = HashMap::new();
        assert!(read_hidden_sidebar_items(&storage).is_empty());
        let hidden = toggle_sidebar_item_visibility("feed", &mut storage);
        assert_eq!(hidden, vec!["feed"]);
        let hidden = toggle_sidebar_item_visibility("settings", &mut storage);
        assert_eq!(hidden, vec!["feed"]);
        storage.set(
            SIDEBAR_VISIBILITY_STORAGE_KEY,
            r#"["feed","settings","unknown","update"]"#.to_string(),
        );
        assert_eq!(read_hidden_sidebar_items(&storage), vec!["feed", "update"]);
        let hidden = toggle_sidebar_item_visibility("feed", &mut storage);
        assert_eq!(hidden, vec!["update"]);
        let hidden = reset_hidden_sidebar_items(&mut storage);
        assert!(hidden.is_empty());
        assert_eq!(storage.get(SIDEBAR_VISIBILITY_STORAGE_KEY), None);
    }

    #[test]
    fn initial_page_falls_back_to_first_visible_or_settings() {
        assert_eq!(resolve_initial_page(&[]), "browse");
        assert_eq!(resolve_initial_page(&["browse".to_string()]), "feed");
        let all_main: Vec<String> = MAIN_PAGE_IDS.iter().map(ToString::to_string).collect();
        assert_eq!(resolve_initial_page(&all_main), "settings");
        let mut storage = HashMap::new();
        assert_eq!(
            write_hidden_sidebar_items(&["browse".to_string(), "theme".to_string()], &mut storage)
                .len(),
            2
        );
    }

    #[test]
    fn pure_watch_mode_hides_three_pages_without_mutating_custom_preferences() {
        let mut storage = HashMap::new();
        assert!(!read_pure_watch_mode(&storage));
        write_hidden_sidebar_items(&["manager".to_string()], &mut storage);
        assert!(write_pure_watch_mode(true, &mut storage));
        assert!(read_pure_watch_mode(&storage));
        let effective =
            get_effective_hidden_sidebar_items(&read_hidden_sidebar_items(&storage), true);
        for id in PURE_WATCH_HIDDEN_IDS {
            assert!(effective.contains(&id.to_string()));
            assert!(is_pure_watch_hidden_page(id));
        }
        assert!(effective.contains(&"manager".to_string()));
        assert!(!is_pure_watch_hidden_page("browse"));
        assert!(!write_pure_watch_mode(false, &mut storage));
        let restored =
            get_effective_hidden_sidebar_items(&read_hidden_sidebar_items(&storage), false);
        assert_eq!(restored, vec!["manager"]);
    }
}
