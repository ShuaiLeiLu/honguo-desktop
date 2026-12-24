//! Test-only in-memory demo backend. Never compiled into production builds.

#![cfg(test)]

use crate::live_runtime::arg_first_str;
use crate::util::{
    as_i64_value, data_dir, jarr, jbool, ji64, jstr, jstr_at, jstr_list, now_ms, platform,
    truncate_chars,
};
use hg_core::proxy::ProxyConfig;
use hg_core::store::Store;
use hg_media::source_service::{EpisodeListOptions, PlayUrlOptions, SourceService};
use hg_sources::transport::GuardedTransport;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::*;

fn demo_genres() -> Value {
    json!([
        {"slug": "sweet", "label": "甜宠"},
        {"slug": "counterattack", "label": "逆袭"},
        {"slug": "costume", "label": "古装"},
        {"slug": "suspense", "label": "悬疑"},
        {"slug": "urban", "label": "都市"},
        {"slug": "comedy", "label": "喜剧"},
        {"slug": "revenge", "label": "复仇"},
        {"slug": "rebirth", "label": "重生"}
    ])
}

fn demo_genre_label(slug: &str) -> String {
    match slug {
        "sweet" => "甜宠".into(),
        "counterattack" => "逆袭".into(),
        "costume" => "古装".into(),
        "suspense" => "悬疑".into(),
        "urban" => "都市".into(),
        "comedy" => "喜剧".into(),
        "revenge" => "复仇".into(),
        "rebirth" => "重生".into(),
        other => other.to_string(),
    }
}

pub fn demo_categories() -> Value {
    json!([
        {"slug": "real-drama", "label": "真人剧", "ranking": false},
        {"slug": "comic-drama", "label": "漫剧", "ranking": false},
        {"slug": "ai-drama", "label": "AI 短剧", "ranking": false},
        {"slug": "hot-drama", "label": "热播总榜", "ranking": true},
        {"slug": "hot-real-drama", "label": "真人短剧", "ranking": true},
        {"slug": "hot-comic-drama", "label": "漫剧", "ranking": true},
        {"slug": "hot-ai-drama", "label": "AI 短剧", "ranking": true}
    ])
}

fn make_series(
    id: &str,
    title: &str,
    total: i64,
    category: &str,
    tags: &[&str],
    intro: &str,
    heat: &str,
    rank: i64,
    published_at: i64,
) -> Value {
    let completion = if total % 7 == 0 {
        "ongoing"
    } else {
        "completed"
    };
    json!({
        "series_id": id,
        "series_title": title,
        "cover": "",
        "category": category,
        "tags": tags,
        "intro": intro,
        "description": intro,
        "total": total,
        "episode_count": total,
        "total_episodes": total,
        "episode_label": format!("全 {total} 集"),
        "completion_status": completion,
        "published_at": published_at,
        "heat": heat,
        "rank": rank,
        "rating": 8.0 + ((rank as f64) * 0.1).min(1.4),
        "rating_count": 12000 + rank * 333,
        "like_count": 40000 + rank * 1200,
        "favorite_count": 15000 + rank * 500,
    })
}

pub fn demo_registry() -> Vec<Value> {
    let base = now_ms();
    let day = 86_400_000i64;
    vec![
        make_series(
            "7400000000000000001",
            "春日来信",
            40,
            "real-drama",
            &["甜宠", "逆袭"],
            "一封错寄的信，让两个城市的年轻人重新走到一起。",
            "328.6万",
            1,
            base - 18 * day,
        ),
        make_series(
            "7400000000000000002",
            "春日来信 第二季",
            50,
            "real-drama",
            &["甜宠", "逆袭"],
            "春天再次来信，旧友重逢却各自背负新的秘密。",
            "286.1万",
            2,
            base - 12 * day,
        ),
        make_series(
            "7400000000000000003",
            "春日来信 第三季",
            30,
            "real-drama",
            &["甜宠"],
            "第三季全员回归，春夏之交再续前缘。",
            "198.0万",
            3,
            base - 2 * day,
        ),
        make_series(
            "7400000000000000004",
            "长夜微光",
            24,
            "real-drama",
            &["悬疑", "都市"],
            "一盏不灭的灯，照见十二年前未解的旧案。",
            "248.2万",
            4,
            base - 20 * day,
        ),
        make_series(
            "7400000000000000005",
            "逆风而行",
            30,
            "real-drama",
            &["逆袭", "都市"],
            "被辞退的年轻设计师回到小城，重新开始一切。",
            "221.7万",
            5,
            base - 16 * day,
        ),
        make_series(
            "7400000000000000006",
            "甜宠攻略",
            36,
            "real-drama",
            &["甜宠", "喜剧"],
            "合约恋爱意外成真，两颗心在试探中靠近。",
            "301.4万",
            6,
            base - 8 * day,
        ),
        make_series(
            "7400000000000000007",
            "古装风云",
            45,
            "real-drama",
            &["古装", "复仇"],
            "边城旧将归来，朝堂风云再起。",
            "276.9万",
            7,
            base - 25 * day,
        ),
        make_series(
            "7400000000000000008",
            "悬疑档案",
            20,
            "real-drama",
            &["悬疑", "复仇"],
            "每一份旧档案，都藏着不为人知的证词。",
            "189.5万",
            8,
            base - 30 * day,
        ),
        make_series(
            "7400000000000000009",
            "都市奇缘",
            28,
            "real-drama",
            &["都市", "喜剧"],
            "同一栋公寓里的六个陌生人，笑泪交织的日常。",
            "165.3万",
            9,
            base - 6 * day,
        ),
        make_series(
            "7400000000000000010",
            "战神归来",
            60,
            "real-drama",
            &["逆袭", "重生"],
            "卸甲归田之后，真正的考验才刚刚开始。",
            "342.8万",
            10,
            base - 22 * day,
        ),
        make_series(
            "7400000000000000011",
            "漫剧奇遇",
            16,
            "comic-drama",
            &["喜剧", "古装"],
            "少年误入画中世界，与画灵一起寻找回家的路。",
            "132.0万",
            11,
            base - 10 * day,
        ),
        make_series(
            "7400000000000000012",
            "重生之约",
            32,
            "ai-drama",
            &["重生", "悬疑"],
            "回到十年前的雨夜，这一次她选择直面真相。",
            "203.6万",
            12,
            base - 4 * day,
        ),
        make_series(
            "7400000000000000013",
            "逆风而行 第二季",
            28,
            "real-drama",
            &["逆袭", "都市"],
            "小城品牌走向更大的舞台，旧对手再度出现。",
            "154.2万",
            13,
            base - 1 * day,
        ),
    ]
}

fn demo_playback(registry: &[Value]) -> Value {
    let now = now_ms();
    let mut map = serde_json::Map::new();
    map.insert(
        "7400000000000000001".into(),
        json!({
            "watched": true, "vid_index": 5, "currentTime": 123.0, "updatedAt": now - 3_600_000,
            "knownTotal": 40, "acknowledgedTotal": 35, "unreadEpisodes": 0, "completedEpisode": 0,
            "sequels": [
                {"series_id": "7400000000000000003", "series_title": "春日来信 第三季"}
            ],
            "similarSeries": [],
            "lastCheckedAt": now - 600_000
        }),
    );
    map.insert(
        "7400000000000000002".into(),
        json!({
            "watched": true, "vid_index": 2, "currentTime": 30.0, "updatedAt": now - 7_200_000,
            "knownTotal": 50, "acknowledgedTotal": 48, "unreadEpisodes": 2, "completedEpisode": 0,
            "sequels": [], "similarSeries": [],
            "lastCheckedAt": now - 600_000
        }),
    );
    map.insert(
        "7400000000000000004".into(),
        json!({
            "watched": true, "vid_index": 24, "currentTime": 510.0, "updatedAt": now - 1_800_000,
            "knownTotal": 24, "acknowledgedTotal": 24, "unreadEpisodes": 0, "completedEpisode": 24,
            "sequels": [], "similarSeries": [],
            "lastCheckedAt": now - 600_000
        }),
    );
    map.insert(
        "7400000000000000005".into(),
        json!({
            "watched": true, "vid_index": 3, "currentTime": 60.0, "updatedAt": now - 10_800_000,
            "knownTotal": 30, "acknowledgedTotal": 25, "unreadEpisodes": 5, "completedEpisode": 0,
            "sequels": [
                {"series_id": "7400000000000000013", "series_title": "逆风而行 第二季"}
            ],
            "similarSeries": [],
            "lastCheckedAt": now - 600_000
        }),
    );
    let _ = registry;
    Value::Object(map)
}

fn demo_tasks() -> Vec<Value> {
    let day = 86_400_000i64;
    let now = now_ms();
    let specs: [(&str, &str, i64, &str, f64, Option<&str>, &str); 20] = [
        (
            "7400000000000000001",
            "春日来信",
            1,
            "completed",
            100.0,
            None,
            "1080p",
        ),
        (
            "7400000000000000001",
            "春日来信",
            2,
            "completed",
            100.0,
            None,
            "1080p",
        ),
        (
            "7400000000000000001",
            "春日来信",
            3,
            "completed",
            100.0,
            None,
            "1080p",
        ),
        (
            "7400000000000000001",
            "春日来信",
            4,
            "completed",
            100.0,
            None,
            "1080p",
        ),
        (
            "7400000000000000001",
            "春日来信",
            5,
            "downloading",
            62.0,
            None,
            "1080p",
        ),
        (
            "7400000000000000001",
            "春日来信",
            6,
            "downloading",
            18.0,
            None,
            "1080p",
        ),
        (
            "7400000000000000001",
            "春日来信",
            7,
            "queued",
            0.0,
            None,
            "1080p",
        ),
        (
            "7400000000000000001",
            "春日来信",
            8,
            "failed",
            44.0,
            Some("网络连接中断，等待自动重试"),
            "1080p",
        ),
        (
            "7400000000000000001",
            "春日来信",
            9,
            "stopped",
            30.0,
            Some("已手动停止"),
            "720p",
        ),
        (
            "7400000000000000001",
            "春日来信",
            10,
            "failed",
            0.0,
            Some("片源暂不可用"),
            "1080p",
        ),
        (
            "7400000000000000002",
            "春日来信 第二季",
            1,
            "completed",
            100.0,
            None,
            "1080p",
        ),
        (
            "7400000000000000002",
            "春日来信 第二季",
            2,
            "downloading",
            85.0,
            None,
            "1080p",
        ),
        (
            "7400000000000000002",
            "春日来信 第二季",
            3,
            "queued",
            0.0,
            None,
            "720p",
        ),
        (
            "7400000000000000002",
            "春日来信 第二季",
            4,
            "failed",
            12.0,
            Some("转码失败，已保留原文件"),
            "1080p",
        ),
        (
            "7400000000000000002",
            "春日来信 第二季",
            5,
            "stopped",
            0.0,
            Some("已手动暂停"),
            "1080p",
        ),
        (
            "7400000000000000004",
            "长夜微光",
            1,
            "completed",
            100.0,
            None,
            "1080p",
        ),
        (
            "7400000000000000004",
            "长夜微光",
            2,
            "completed",
            100.0,
            None,
            "1080p",
        ),
        (
            "7400000000000000004",
            "长夜微光",
            3,
            "downloading",
            39.0,
            None,
            "1080p",
        ),
        (
            "7400000000000000004",
            "长夜微光",
            4,
            "queued",
            0.0,
            None,
            "1080p",
        ),
        (
            "7400000000000000004",
            "长夜微光",
            5,
            "retrying",
            0.0,
            Some("等待自动重试 00:30"),
            "720p",
        ),
    ];
    specs
        .iter()
        .enumerate()
        .map(|(idx, (sid, title, ep, status, pct, err, quality))| {
            let total_bytes = 28_000_000.0 + (*ep as f64) * 1_250_000.0;
            let received = total_bytes * pct / 100.0;
            let mut task = json!({
                "id": format!("demo-task-{}", idx + 1),
                "series_id": sid,
                "series_title": title,
                "title": format!("{} · 第{}集", title, ep),
                "filename": format!("{} 第{:03}集.mp4", title, ep),
                "cover": "",
                "vid_index": ep,
                "status": status,
                "progress": pct,
                "receivedBytes": received,
                "totalBytes": total_bytes,
                "quality": quality,
                "file": format!("/downloads/红果短剧/{}/{} 第{:03}集.mp4", title, title, ep),
                "created_at": now - (idx as i64) * 600_000 + day,
                "sourceRetries": if *status == "retrying" { 1 } else { 0 },
                "sourceRetryLimit": 3,
                "retryAt": if *status == "retrying" { now + 30_000 } else { 0 },
                "hasDanmaku": *status == "completed",
                "export": {"danmaku": false, "comments": false, "reviews": false}
            });
            if let Some(error) = err {
                task["error"] = json!(error);
            }
            if idx == 7 {
                task["qualityNotice"] = json!("1080P 暂不可用，已自动降级为 720P");
            }
            if idx == 3 {
                task["nasWarning"] = json!("NAS 未挂载，仅保存到本地下载目录");
            }
            task
        })
        .collect()
}

fn demo_favorites(registry: &[Value]) -> (Vec<Value>, Vec<Value>) {
    let now = now_ms();
    let folders = vec![
        json!({"folder_id": "1001", "folder_name": "甜宠精选", "item_count": 2, "loaded": true}),
        json!({"folder_id": "1002", "folder_name": "悬疑必看", "item_count": 1, "loaded": true}),
        json!({"folder_id": "1003", "folder_name": "最近追剧", "item_count": 1, "loaded": true}),
    ];
    let pick = |idx: usize| registry[start_index(idx)].clone();
    let rows = vec![
        make_favorite(&pick(0), &["1001"], &["甜宠精选"], now - 86_400_000),
        make_favorite(
            &pick(5),
            &["1001", "1003"],
            &["甜宠精选", "最近追剧"],
            now - 3_600_000,
        ),
        make_favorite(&pick(3), &["1002"], &["悬疑必看"], now - 7_200_000),
        make_favorite(&pick(1), &["1003"], &["最近追剧"], now - 1_800_000),
        make_favorite(&pick(6), &[], &[], now - 259_200_000),
        make_favorite(&pick(10), &[], &[], now - 172_800_000),
    ];
    (rows, folders)
}
fn start_index(idx: usize) -> usize {
    // Registry order matches the demo ids created in demo_registry.
    idx.min(12)
}

fn make_favorite(
    series: &Value,
    folder_ids: &[&str],
    folder_names: &[&str],
    collected_at: i64,
) -> Value {
    json!({
        "series_id": jstr(series, "series_id"),
        "itemId": jstr(series, "series_id"),
        "series_title": jstr(series, "series_title"),
        "cover": jstr(series, "cover"),
        "intro": jstr(series, "intro"),
        "total": ji64(series, "total", 0),
        "folderIds": folder_ids,
        "folderNames": folder_names,
        "collectedAt": collected_at as f64,
    })
}

fn demo_profile() -> Value {
    json!({
        "id": "1234567890123456789",
        "user_id": "1234567890123456789",
        "nickname": "红果体验用户",
        "name": "红果体验用户",
        "avatar": "",
        "unique_id": "hg_demo",
        "description": "本机演示账号，真实登录请退出后使用扫码或手机号登录。"
    })
}

fn demo_current_announcement() -> Value {
    json!({
        "id": "demo-welcome-1",
        "title": "红果短剧 Rust 桌面预览版",
        "body": "欢迎使用纯 Rust 桌面界面（egui/eframe）。\n\n当前版本覆盖发现短剧、搜索下载、我的剧库、观看记录、下载管理、红果账号与全部设置子页。\n\n反馈与更新请通过「检查更新」查看发布页。",
        "urgent": false
    })
}

fn demo_public_details(
    registry: &[Value],
    state: &DemoState,
    series_id: &str,
    episode_id: Option<&str>,
) -> Value {
    let series = registry
        .iter()
        .find(|s| jstr(s, "series_id") == series_id)
        .cloned()
        .unwrap_or_else(|| registry[0].clone());
    let title = jstr(&series, "series_title");
    let mut base_reviews = vec![
        json!({"comment_id": "r1", "author": "追剧小能手", "author_id": "8100000000000000001", "content": "节奏很舒服，演员情绪自然，追到停不下来。", "likes": 128, "rating": 9.0, "created_at": now_ms() - 86_400_000, "mine": false}),
        json!({"comment_id": "r2", "author": "夜航船", "author_id": "8100000000000000002", "content": "第二集的转折有点意外，配乐也给力。", "likes": 64, "rating": 8.5, "created_at": now_ms() - 43_200_000, "mine": false}),
        json!({"comment_id": "r3", "author": "柠檬气泡", "author_id": "8100000000000000003", "content": "画面干净，剧情不拖沓，推荐。", "likes": 32, "rating": 8.0, "created_at": now_ms() - 12_000_000, "mine": false}),
    ];
    let deleted: Vec<String> = state
        .interactions
        .get("deleted_comments")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    base_reviews.retain(|r| !deleted.contains(&jstr(r, "comment_id")));
    for c in &state.extra_comments {
        if jstr(c, "series_id") == series_id && jstr(c, "scope") == "series" {
            base_reviews.insert(0, c.clone());
        }
    }
    let mut ep_reviews = vec![json!({
        "comment_id": "e1", "author": "追剧小能手", "author_id": "8100000000000000001",
        "content": "这一集名场面出现了！", "likes": 21, "rating": 9.0,
        "created_at": now_ms() - 7_200_000, "mine": false
    })];
    for c in &state.extra_comments {
        if jstr(c, "series_id") == series_id
            && jstr(c, "scope") == "episode"
            && episode_id
                .map(|id| id == jstr(c, "episode_id"))
                .unwrap_or(false)
        {
            ep_reviews.insert(0, c.clone());
        }
    }
    json!({
        "success": true,
        "series_id": series_id,
        "series_title": title,
        "description": jstr(&series, "intro"),
        "rating": 8.7,
        "rating_count": 21543,
        "like_count": 98231,
        "favorite_count": 40128,
        "published_at": ji64(&series, "published_at", 0),
        "reviews": {"total": base_reviews.len(), "items": base_reviews},
        "episode_reviews": {"total": ep_reviews.len(), "items": ep_reviews},
        "episode_id": episode_id.unwrap_or(""),
    })
}

#[derive(Clone)]
pub struct DemoHandle {
    inner: Arc<Mutex<DemoState>>,
}

impl DemoHandle {
    pub fn actions(&self) -> Vec<String> {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .actions
            .clone()
    }
    pub fn task_status(&self, id: &str) -> Option<String> {
        let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        state
            .tasks
            .iter()
            .find(|t| jstr(t, "id") == id)
            .map(|t| jstr(t, "status"))
    }
    pub fn set_signed_in(&self, profile: Option<Value>) {
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        state.account = profile;
    }
    pub fn trigger_hang(&self) {
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        state.hang_for_diagnostics = true;
    }
    pub fn update_status(&self) -> Value {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .update
            .clone()
    }
}

pub struct DemoState {
    pub kv: HashMap<String, String>,
    pub settings: Value,
    pub registry: Vec<Value>,
    pub playback: Value,
    pub tasks: Vec<Value>,
    pub merge_tasks: Vec<Value>,
    pub merge_counter: i64,
    pub merge_tick: i64,
    pub local_library: Value,
    pub account: Option<Value>,
    pub qr: Option<Value>,
    pub qr_polls: i64,
    pub sms: Option<Value>,
    pub mfa: Option<Value>,
    pub favorites: Vec<Value>,
    pub folders: Vec<Value>,
    pub folder_counter: i64,
    pub likes: Vec<Value>,
    pub reservations_offline: Vec<Value>,
    pub reservations_online: Vec<Value>,
    pub messages: Vec<Value>,
    pub unread: Value,
    pub interactions: Value,
    pub extra_comments: Vec<Value>,
    pub comment_counter: i64,
    pub source_pack: Value,
    pub source_probes: Value,
    pub proxy_status: Value,
    pub update: Value,
    pub diagnostics: Value,
    pub hevc_cache: Value,
    pub stream_stats: Value,
    pub sqlite_status: Value,
    pub pending_sync: Vec<Value>,
    pub fingerprint: Value,
    pub announcement: Value,
    pub announcement_current: Value,
    pub anti_noise: i64,
    pub hang_for_diagnostics: bool,
    pub actions: Vec<String>,
    pub scan_downloads_result: Value,
    pub last_nas_export: Value,
    pub last_custom_plan: Option<Value>,
    pub text_exports: HashMap<String, Value>,
    pub group_movies: HashMap<String, Value>,
    pub recent_export_dirs: Vec<PathBuf>,
    pub hardware_detect_cache: Option<Value>,
}

impl DemoState {
    pub fn new(root: Option<String>) -> Self {
        let root = root.unwrap_or_else(|| data_dir().join("downloads").display().to_string());
        let proxy_config = ProxyConfig::new(&HashMap::new(), None);
        let settings = hg_core::settings::get_current_settings(None, &root, false, &proxy_config);
        let registry = demo_registry();
        let playback = demo_playback(&registry);
        let tasks = demo_tasks();
        let (favorites, folders) = demo_favorites(&registry);
        let now = now_ms();
        let mut merge_tasks = vec![json!({
            "id": "demo-merge-1",
            "seriesId": "7400000000000000001",
            "seriesTitle": "春日来信",
            "status": "completed",
            "stage": "done",
            "done": 10, "total": 10, "checked": 10, "progress": 100,
            "speed": 0.0, "etaSeconds": null,
            "startTime": now - 180_000, "endTime": now - 60_000, "elapsedSeconds": 120,
            "output": format!("{}/红果短剧/春日来信/春日来信_全集.mp4", root),
            "outputName": "春日来信_全集.mp4",
            "error": "",
            "codecWarning": "", "storageWarning": "", "cleanupWarning": ""
        })];
        merge_tasks.push(json!({
            "id": "demo-merge-2",
            "seriesId": "7400000000000000002",
            "seriesTitle": "春日来信 第二季",
            "status": "running",
            "stage": "merging",
            "done": 1, "total": 5, "checked": 5, "progress": 20,
            "speed": 1.4, "etaSeconds": 42,
            "startTime": now - 30_000, "endTime": 0, "elapsedSeconds": 30,
            "output": "", "outputName": "",
            "error": "",
            "codecWarning": "", "storageWarning": "", "cleanupWarning": ""
        }));
        let likes = vec![
            make_favorite(&registry[0], &[], &[], now - 80_000),
            make_favorite(&registry[3], &[], &[], now - 70_000),
            make_favorite(&registry[5], &[], &[], now - 60_000),
            make_favorite(&registry[4], &[], &[], now - 50_000),
        ];
        let reservations_offline = vec![
            json!({"series_id": "7400000000000000009", "reservationId": "7400000000000000009", "series_title": "都市奇缘", "cover": "", "intro": "同一栋公寓里的六个陌生人。", "total": 28, "online": false, "note": "预计下周上线", "publishAt": now + 3 * 86_400_000i64}),
            json!({"series_id": "7400000000000000006", "reservationId": "7400000000000000006", "series_title": "甜宠攻略", "cover": "", "intro": "合约恋爱意外成真。", "total": 36, "online": false, "note": "", "publishAt": now + 5 * 86_400_000i64}),
        ];
        let reservations_online = vec![
            json!({"series_id": "7400000000000000008", "reservationId": "7400000000000000008", "series_title": "悬疑档案", "cover": "", "intro": "每一份旧档案都藏着证词。", "total": 20, "online": true, "note": "已上线", "publishAt": now - 86_400_000i64}),
        ];
        let messages = vec![
            json!({"id": "m1", "type": 2, "senderName": "追剧小能手", "senderId": "8100000000000000001", "content": "回复了你：这一集真的很好看！", "quote": "春日来信", "seriesId": "7400000000000000001", "createdAt": now - 3600_000}),
            json!({"id": "m2", "type": 3, "senderName": "夜航船", "senderId": "8100000000000000002", "content": "赞了你的评论", "quote": "春日来信 第二季", "seriesId": "7400000000000000002", "createdAt": now - 7200_000}),
            json!({"id": "m3", "type": 1, "senderName": "红果小助手", "senderId": "8100000000000000009", "content": "你预约的《悬疑档案》已经上线。", "quote": "", "seriesId": "7400000000000000008", "createdAt": now - 10800_000}),
            json!({"id": "m4", "type": 2, "senderName": "柠檬气泡", "senderId": "8100000000000000003", "content": "评论了你的剧评", "quote": "长夜微光", "seriesId": "7400000000000000004", "createdAt": now - 14400_000}),
            json!({"id": "m5", "type": 4, "senderName": "红果创作助手", "senderId": "8100000000000000010", "content": "恭喜你关注的作者更新了新作品。", "quote": "", "seriesId": "7400000000000000005", "createdAt": now - 18000_000}),
        ];
        let unread =
            json!({"total": 3, "mention": 1, "comment": 2, "like": 1, "fan": 0, "system": 0});
        let local_library = demo_library_value(&registry, now);
        let source_pack = json!({
            "enabled": true,
            "source": "内置默认",
            "revision": 2,
            "issuedAt": now - 86_400_000i64,
            "lastCheckAt": 0,
            "canRollback": false,
            "error": "",
            "defaultSourceOrder": ["app_race", "app", "web"],
            "defaultDisabled": [],
        });
        let update = json!({
            "currentVersion": "10.2.7",
            "downloadPageUrl": hg_core::update::DOWNLOAD_PAGE_URL,
            "hasUpdate": false,
            "version": "",
            "url": "",
            "checking": false,
            "downloading": false,
            "downloaded": false,
            "installing": false,
            "percent": 0,
            "checked": false,
            "error": "",
            "supported": false,
            "message": "",
        });
        let diagnostics = json!({
            "success": true,
            "overall": "unknown",
            "summary": "尚未运行本地播放诊断",
            "checkedAt": 0,
            "checks": []
        });
        let announcement = json!({"normalEnabled": true, "emergencyEnabled": true});
        Self {
            kv: HashMap::new(),
            settings,
            registry,
            playback,
            tasks,
            merge_tasks,
            merge_counter: 2,
            merge_tick: 0,
            local_library,
            account: Some(demo_profile()),
            qr: None,
            qr_polls: 0,
            sms: None,
            mfa: None,
            favorites,
            folders,
            folder_counter: 1003,
            likes,
            reservations_offline,
            reservations_online,
            messages,
            unread,
            interactions: json!({"series_likes": {}, "follows": {}, "liked_comments": {}, "deleted_comments": {}}),
            extra_comments: Vec::new(),
            comment_counter: 0,
            source_pack,
            source_probes: json!({}),
            proxy_status: json!({}),
            update,
            diagnostics,
            hevc_cache: json!({"entries": [], "count": 0, "bytes": 0}),
            stream_stats: json!({"activeStreams": 0, "bytesSent": 0, "rangeRequests": 0, "cacheEntries": 0, "cacheBytes": 0}),
            sqlite_status: json!({"enabled": true, "healthy": true, "path": "演示内存存储", "pendingCount": 0}),
            pending_sync: vec![
                json!({"kind": "progress", "target_id": "7400000000000000001", "payload": {"vid_index": 5, "currentTime": 123}, "attempts": 0}),
            ],
            fingerprint: json!({"label": "演示设备 1", "rotations": 0}),
            announcement,
            announcement_current: demo_current_announcement(),
            anti_noise: 0,
            hang_for_diagnostics: false,
            actions: Vec::new(),
            scan_downloads_result: json!({"success": true, "scanned": 0, "added": 0, "updated": 0}),
            last_nas_export: json!({}),
            last_custom_plan: None,
            text_exports: HashMap::new(),
            group_movies: HashMap::new(),
            recent_export_dirs: Vec::new(),
            hardware_detect_cache: None,
        }
    }

    fn log(&mut self, entry: impl Into<String>) {
        self.actions.push(entry.into());
    }
}

fn demo_is_hongguo_id(sid: &str) -> bool {
    let trimmed = sid.trim();
    (6..=30).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_digit())
}

fn demo_kinds_requested(kinds: &Value) -> bool {
    ["danmaku", "comments", "reviews"]
        .iter()
        .any(|key| kinds.get(*key).and_then(Value::as_bool) == Some(true))
}

fn demo_series_episodes(series: &Value) -> Vec<Value> {
    let sid = jstr(series, "series_id");
    let total = ji64(series, "total", 0).max(0);
    (1..=total)
        .map(|index| {
            json!({
                "vid": format!("{sid}-{index}"),
                "vid_index": index,
                "title": "",
                "series_id": sid,
                "series_title": jstr(series, "series_title"),
                "cover": jstr(series, "cover"),
                "locked": false,
                "downloaded": false,
                "duration": 0,
            })
        })
        .collect()
}

fn demo_submit_episodes(
    state: &mut DemoState,
    sid: &str,
    title: &str,
    episodes: &[Value],
    quality: &str,
) -> usize {
    let root = {
        let value = jstr(&state.settings, "root");
        if value.trim().is_empty() {
            data_dir().join("downloads").display().to_string()
        } else {
            value
        }
    };
    let quality = if quality.trim().is_empty() {
        "auto"
    } else {
        quality
    };
    let clean_title = {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            "红果短剧"
        } else {
            trimmed
        }
    };
    let mut added = 0usize;
    for ep in episodes {
        let vid = jstr(ep, "vid");
        let vid_index = ji64(ep, "vid_index", 0);
        if vid.is_empty() || vid_index <= 0 {
            continue;
        }
        let exists = state.tasks.iter().any(|task| {
            let task_sid = task
                .get("hongguoInfo")
                .and_then(|info| info.get("series_id"))
                .map(crate::util::value_id)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| jstr(task, "series_id"));
            let task_index = task
                .get("hongguoInfo")
                .and_then(|info| info.get("vid_index"))
                .map(as_i64_value)
                .unwrap_or_else(|| ji64(task, "vid_index", 0));
            task_sid == sid
                && task_index == vid_index
                && matches!(
                    jstr(task, "status").as_str(),
                    "completed" | "downloading" | "queued" | "pending"
                )
        });
        if exists {
            continue;
        }
        let idx = state.tasks.len() + 1;
        let total_bytes = 35_000_000.0 + vid_index as f64 * 500_000.0;
        let filename = format!("{clean_title} 第{vid_index:03}集.mp4");
        let file = format!("{root}/红果短剧/{clean_title}/{filename}");
        state.tasks.push(json!({
            "id": format!("demo-task-new-{}", idx),
            "series_id": sid,
            "series_title": clean_title,
            "title": format!("{clean_title} · 第{vid_index}集"),
            "filename": filename,
            "cover": jstr(ep, "cover"),
            "vid": vid,
            "vid_index": vid_index,
            "status": "queued",
            "progress": 0,
            "receivedBytes": 0,
            "totalBytes": total_bytes,
            "quality": quality,
            "file": file,
            "savePath": file,
            "created_at": now_ms(),
            "hongguoInfo": {
                "vid": vid,
                "series_id": sid,
                "series_title": clean_title,
                "vid_index": vid_index,
                "ep_title": jstr(ep, "title"),
            },
            "export": {"danmaku": false, "comments": false, "reviews": false}
        }));
        added += 1;
    }
    added
}

fn demo_remember_export_directory(state: &mut DemoState, dir: &str) {
    let trimmed = dir.trim();
    if trimmed.is_empty() {
        return;
    }
    let path = PathBuf::from(trimmed);
    state
        .recent_export_dirs
        .retain(|existing| existing != &path);
    state.recent_export_dirs.push(path);
    while state.recent_export_dirs.len() > 50 {
        state.recent_export_dirs.remove(0);
    }
}

#[allow(clippy::too_many_arguments)]
fn demo_schedule_export(
    state: &mut DemoState,
    sid: &str,
    title: &str,
    episodes: &[Value],
    kinds: &Value,
    request_id: Option<&str>,
    allow_without_tasks: bool,
) -> Result<Option<String>, String> {
    let sid = sid.trim();
    if !demo_is_hongguo_id(sid) || !demo_kinds_requested(kinds) || episodes.is_empty() {
        return Ok(None);
    }
    let clean_title = {
        let trimmed = if title.trim().is_empty() {
            "红果短剧"
        } else {
            title.trim()
        };
        let sanitized = hg_core::naming::sanitize_folder_name(trimmed);
        if sanitized.is_empty() {
            "红果短剧".to_string()
        } else {
            sanitized
        }
    };
    let root = {
        let value = jstr(&state.settings, "root");
        if value.trim().is_empty() {
            data_dir().join("downloads").display().to_string()
        } else {
            value
        }
    };
    let mut directory = String::new();
    for ep in episodes {
        let vid = jstr(ep, "vid");
        let idx = ji64(ep, "vid_index", 0);
        let task = state.tasks.iter().find(|task| {
            let task_sid = task
                .get("hongguoInfo")
                .and_then(|info| info.get("series_id"))
                .map(crate::util::value_id)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| jstr(task, "series_id"));
            let task_index = task
                .get("hongguoInfo")
                .and_then(|info| info.get("vid_index"))
                .map(as_i64_value)
                .unwrap_or_else(|| ji64(task, "vid_index", 0));
            task_sid == sid && (jstr(task, "vid") == vid || task_index == idx)
        });
        if let Some(task) = task {
            let path = {
                let save = jstr(task, "savePath");
                if save.is_empty() {
                    jstr(task, "file")
                } else {
                    save
                }
            };
            if let Some(parent) = Path::new(&path).parent() {
                directory = parent.display().to_string();
                break;
            }
        }
    }
    if directory.is_empty() {
        directory = hg_download::cleanup::series_download_dir(&root, sid, &clean_title);
        let _ = std::fs::create_dir_all(&directory);
    }
    demo_remember_export_directory(state, &directory);
    let requested_id = request_id
        .map(str::trim)
        .filter(|value| {
            !value.is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
        })
        .map(ToString::to_string);
    let active_exists = requested_id
        .as_deref()
        .and_then(|requested| state.text_exports.get(requested))
        .map(|entry| jbool(entry, "active", true))
        .unwrap_or(false);
    let id = match requested_id {
        Some(requested) if !active_exists => requested,
        _ => hg_core::download_temp::uuid_v4(),
    };
    let vid_indexes: Vec<i64> = episodes
        .iter()
        .map(|episode| ji64(episode, "vid_index", 0))
        .collect();
    let zero = json!({
        "ok": 0,
        "fail": 0,
        "skipped": 0,
        "partial": 0,
        "items": 0,
        "empty": 0,
        "unavailable": 0,
    });
    state.text_exports.insert(
        id.clone(),
        json!({
            "active": true,
            "status": "running",
            "done": 0,
            "total": episodes.len(),
            "percent": 0,
            "vidIndex": Value::Null,
            "ok": 0,
            "skipped": 0,
            "fail": 0,
            "items": 0,
            "paused": false,
            "directory": directory,
            "cancelled": false,
            "failed": false,
            "error": "",
            "danmaku": zero.clone(),
            "comments": zero.clone(),
            "reviews": zero,
            "vidIndexes": vid_indexes,
            "seriesId": sid,
            "seriesTitle": clean_title,
            "kinds": kinds,
            "allowWithoutTasks": allow_without_tasks,
        }),
    );
    Ok(Some(id))
}

fn demo_maybe_schedule_export(
    state: &mut DemoState,
    args: &Value,
    sid: &str,
    title: &str,
    episodes: &[Value],
    allow_without_tasks: bool,
) -> Result<Option<String>, String> {
    let Some(export) = args.get("export") else {
        return Ok(None);
    };
    if export.is_null() || export.as_bool() == Some(false) {
        return Ok(None);
    }
    let kinds = hg_core::settings::normalize_text_export_kinds(Some(export));
    if !demo_kinds_requested(&kinds) {
        return Ok(None);
    }
    let request_id = args
        .get("requestId")
        .or_else(|| args.get("request_id"))
        .and_then(Value::as_str);
    demo_schedule_export(
        state,
        sid,
        title,
        episodes,
        &kinds,
        request_id,
        allow_without_tasks,
    )
}

fn demo_text_export_status(state: &mut DemoState, request_id: &str) -> Value {
    let Some(entry) = state.text_exports.get_mut(request_id) else {
        return json!({
            "success": false,
            "error": "未找到弹幕导出任务",
            "active": false,
            "status": "error",
        });
    };
    if jbool(entry, "active", false)
        && !jbool(entry, "paused", false)
        && !jbool(entry, "cancelled", false)
    {
        let total = ji64(entry, "total", 0).max(0);
        let done = (ji64(entry, "done", 0) + 1).min(total.max(1));
        let percent = if total > 0 {
            (done * 100 / total).min(100)
        } else {
            100
        };
        let vid_index = entry
            .get("vidIndexes")
            .and_then(Value::as_array)
            .and_then(|indexes| indexes.get(done.saturating_sub(1) as usize))
            .cloned()
            .unwrap_or(Value::Null);
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("done".into(), json!(done));
            obj.insert("percent".into(), json!(percent));
            obj.insert("vidIndex".into(), vid_index);
            obj.insert("ok".into(), json!(done));
            obj.insert("items".into(), json!(done * 5));
            if let Some(danmaku) = obj.get_mut("danmaku").and_then(Value::as_object_mut) {
                danmaku.insert("ok".into(), json!(done));
                danmaku.insert("items".into(), json!(done * 5));
            }
            if done >= total {
                obj.insert("active".into(), json!(false));
                obj.insert("status".into(), json!("done"));
                obj.insert("percent".into(), json!(100));
                obj.insert("paused".into(), json!(false));
            }
        }
    }
    json!({
        "success": true,
        "active": jbool(entry, "active", true),
        "status": jstr(entry, "status"),
        "done": ji64(entry, "done", 0),
        "total": ji64(entry, "total", 0),
        "percent": ji64(entry, "percent", 0),
        "vidIndex": entry.get("vidIndex").cloned().unwrap_or(Value::Null),
        "ok": ji64(entry, "ok", 0),
        "skipped": ji64(entry, "skipped", 0),
        "fail": ji64(entry, "fail", 0),
        "items": ji64(entry, "items", 0),
        "paused": jbool(entry, "paused", false),
        "directory": jstr(entry, "directory"),
        "cancelled": jbool(entry, "cancelled", false),
        "failed": jbool(entry, "failed", false),
        "error": jstr(entry, "error"),
        "danmaku": entry.get("danmaku").cloned().unwrap_or_else(|| json!({})),
        "comments": entry.get("comments").cloned().unwrap_or_else(|| json!({})),
        "reviews": entry.get("reviews").cloned().unwrap_or_else(|| json!({})),
    })
}

fn demo_pause_text_export(state: &mut DemoState, request_id: &str) -> Value {
    let Some(entry) = state.text_exports.get_mut(request_id) else {
        return json!({"success": false, "error": "当前没有进行中的弹幕导出任务"});
    };
    if !jbool(entry, "active", false)
        || jbool(entry, "cancelled", false)
        || jbool(entry, "failed", false)
    {
        return json!({"success": false, "error": "当前没有进行中的弹幕导出任务"});
    }
    if let Some(obj) = entry.as_object_mut() {
        obj.insert("paused".into(), json!(true));
        obj.insert("status".into(), json!("paused"));
    }
    json!({"success": true, "paused": true})
}

fn demo_resume_text_export(state: &mut DemoState, request_id: &str) -> Value {
    let Some(entry) = state.text_exports.get_mut(request_id) else {
        return json!({"success": false, "error": "当前没有可继续的弹幕导出任务"});
    };
    if !jbool(entry, "active", false)
        || jbool(entry, "cancelled", false)
        || jbool(entry, "failed", false)
    {
        return json!({"success": false, "error": "当前没有可继续的弹幕导出任务"});
    }
    if let Some(obj) = entry.as_object_mut() {
        obj.insert("paused".into(), json!(false));
        obj.insert("status".into(), json!("running"));
    }
    json!({"success": true, "paused": false})
}

fn demo_cancel_text_export(state: &mut DemoState, request_id: &str) -> Value {
    let Some(entry) = state.text_exports.get_mut(request_id) else {
        return json!({"success": false, "error": "当前没有可取消的弹幕导出任务"});
    };
    if !jbool(entry, "active", false)
        || jbool(entry, "cancelled", false)
        || jbool(entry, "failed", false)
    {
        return json!({"success": false, "error": "当前没有可取消的弹幕导出任务"});
    }
    if let Some(obj) = entry.as_object_mut() {
        obj.insert("active".into(), json!(false));
        obj.insert("cancelled".into(), json!(true));
        obj.insert("paused".into(), json!(false));
        obj.insert("status".into(), json!("cancelled"));
    }
    json!({"success": true, "cancelled": true})
}

fn demo_hardware_detection() -> Value {
    let plat = platform();
    let families: Vec<(&str, &str)> = match plat {
        "macos" | "darwin" => vec![("videotoolbox", "Apple VideoToolbox")],
        "windows" | "win32" => vec![
            ("nvenc", "NVIDIA NVENC"),
            ("amf", "AMD AMF"),
            ("qsv", "Intel QSV"),
            ("mf", "Windows MediaFoundation"),
        ],
        _ => vec![
            ("nvenc", "NVIDIA NVENC"),
            ("vaapi", "Linux VAAPI"),
            ("qsv", "Intel QSV"),
            ("amf", "AMD AMF"),
        ],
    };
    let first = families[0].0;
    let recommended_h264 = format!("h264_{first}");
    let recommended_hevc = format!("hevc_{first}");
    let compiled_h264: Vec<String> = families
        .iter()
        .map(|(id, _)| format!("h264_{id}"))
        .collect();
    let compiled_hevc: Vec<String> = families
        .iter()
        .map(|(id, _)| format!("hevc_{id}"))
        .collect();
    let encoders: Vec<Value> = families
        .iter()
        .map(|(id, label)| {
            let available = *id == first;
            json!({
                "id": id,
                "label": label,
                "compiledH264": true,
                "compiledHevc": true,
                "h264": available,
                "hevc": available,
            })
        })
        .collect();
    json!({
        "success": true,
        "platform": plat,
        "ffmpegAvailable": true,
        "compiled": {"h264": compiled_h264, "hevc": compiled_hevc},
        "available": {"h264": [recommended_h264], "hevc": [recommended_hevc]},
        "hasLibx264": true,
        "hasLibx265": true,
        "recommendedH264": recommended_h264,
        "recommendedHevc": recommended_hevc,
        "encoders": encoders,
    })
}

fn demo_library_value(registry: &[Value], now: i64) -> Value {
    let day = 86_400_000i64;
    let row = |idx: usize, favorite: bool, published: Option<i64>, likes: &[&str]| {
        let s = &registry[idx];
        json!({
            "id": jstr(s, "series_id"),
            "title": jstr(s, "series_title"),
            "published_at": published,
            "favorite": favorite,
            "cover": jstr(s, "cover"),
            "liked_episode_ids": likes,
        })
    };
    let _ = now;
    Value::Array(vec![
        row(
            0,
            true,
            Some(now_ms() - 18 * day),
            &["7400000000000000001-3"],
        ),
        row(3, false, Some(now_ms() - 20 * day), &[]),
        row(5, true, Some(now_ms() - 8 * day), &[]),
        row(6, false, None, &[]),
        row(9, false, Some(now_ms() - 22 * day), &[]),
        row(11, true, Some(now_ms() - 4 * day), &[]),
    ])
}

pub struct DemoBackend {
    inner: Arc<Mutex<DemoState>>,
}

impl Default for DemoBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl DemoBackend {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(DemoState::new(None))),
        }
    }
    pub fn with_data_dir(dir: &Path) -> Self {
        Self {
            inner: Arc::new(Mutex::new(DemoState::new(Some(
                dir.join("downloads").display().to_string(),
            )))),
        }
    }
    pub fn handle(&self) -> DemoHandle {
        DemoHandle {
            inner: self.inner.clone(),
        }
    }
    fn state(&self) -> std::sync::MutexGuard<'_, DemoState> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub(crate) fn set_settings(&self, value: Value) {
        self.state().settings = value;
    }
    pub(crate) fn settings_value(&self) -> Value {
        self.state().settings.clone()
    }
    pub(crate) fn set_tasks(&self, tasks: Vec<Value>) {
        let mut state = self.state();
        state.tasks = tasks;
    }
    pub(crate) fn set_merge_tasks(&self, tasks: Vec<Value>) {
        let mut state = self.state();
        state.merge_tasks = tasks;
    }
    pub(crate) fn set_playback(&self, playback: Value) {
        let mut state = self.state();
        state.playback = playback;
    }
    fn find_series_in(registry: &[Value], series_id: &str) -> Option<Value> {
        registry
            .iter()
            .find(|s| jstr(s, "series_id") == series_id)
            .cloned()
    }
}

fn episode_list_for(series: &Value, playback: &Value, local_video: Option<&str>) -> Value {
    let sid = jstr(series, "series_id");
    let total = ji64(series, "total", 0).max(1);
    let episodes: Vec<Value> = (1..=total)
        .map(|n| {
            let mut ep = json!({
                "vid": format!("{sid}-{n}"),
                "vid_index": n,
                "title": "",
                "series_id": sid,
                "series_title": jstr(series, "series_title"),
                "cover": jstr(series, "cover"),
                "locked": false,
                "downloaded": false,
                "duration": 0,
            });
            if n == 1 {
                if let Some(path) = local_video {
                    ep["local_path"] = json!(path);
                    ep["downloaded"] = json!(true);
                }
            }
            ep
        })
        .collect();
    let rec = playback.get(&sid).cloned().unwrap_or(Value::Null);
    let mut detail = json!({
        "series_id": sid,
        "series_title": jstr(series, "series_title"),
        "cover": jstr(series, "cover"),
        "description": jstr(series, "intro"),
        "intro": jstr(series, "intro"),
        "category": jstr(series, "category"),
        "tags": series.get("tags").cloned().unwrap_or(json!([])),
        "total": total,
        "web_accessible_episodes": total,
        "episodes": episodes,
        "resume_index": ji64(&rec, "vid_index", 0),
        "resume_time": crate::util::jf64(&rec, "currentTime", 0.0),
        "source": "demo",
    });
    if let Some(obj) = detail.as_object_mut() {
        obj.insert("episode_count".into(), json!(total));
    }
    detail
}

impl Backend for DemoBackend {
    fn app_info(&self) -> Value {
        let state = self.state();
        json!({
            "version": "10.2.7",
            "appName": "红果短剧",
            "brand": "红果短剧",
            "preview": false,
            "platform": platform(),
            "dataDir": data_dir().display().to_string(),
            "configMode": "rust-demo",
            "root": jstr(&state.settings, "root"),
            "backend": "demo"
        })
    }

    fn kv_get(&mut self, key: &str) -> Option<String> {
        self.state().kv.get(key).cloned()
    }

    fn kv_set(&mut self, key: &str, value: Option<&str>) {
        let mut state = self.state();
        match value {
            Some(v) => {
                state.kv.insert(key.to_string(), v.to_string());
            }
            None => {
                state.kv.remove(key);
            }
        }
    }

    fn settings(&mut self) -> Value {
        self.state().settings.clone()
    }

    fn save_settings(&mut self, patch: &Value) -> Result<Value, String> {
        let mut state = self.state();
        let proxy_config = ProxyConfig::new(&std::env::vars().collect(), None);
        let next = hg_core::settings::apply_editable_settings(
            &state.settings,
            Some(patch),
            &proxy_config,
            platform(),
        )?;
        state.settings = next.clone();
        state.log("settings.save");
        Ok(next)
    }

    fn browse_categories(&mut self) -> Value {
        demo_categories()
    }

    fn browse_list(
        &mut self,
        source: &str,
        _catalog_channel: &str,
        category: &str,
        genre: &str,
        page: i64,
        _force_refresh: bool,
    ) -> Value {
        let state = self.state();
        if category == "comic" {
            return json!({
                "success": true, "results": [], "page": 1, "total": 0, "totalPages": 0,
                "genres": demo_genres(), "genresList": demo_genres(),
                "unsupported": true,
                "emptyMessage": "漫画属于图文阅读，暂不支持视频播放或下载；请切换「漫剧」或打开来源页面阅读。"
            });
        }
        let genre_label = demo_genre_label(genre);
        let mut items: Vec<Value> = state
            .registry
            .iter()
            .filter(|s| {
                if category.starts_with("hot-") {
                    let target = category.trim_start_matches("hot-");
                    target.is_empty() || jstr(s, "category") == target
                } else {
                    jstr(s, "category") == category
                }
            })
            .filter(|s| {
                genre.is_empty()
                    || jstr_list(s, "tags")
                        .iter()
                        .any(|tag| tag == &genre_label || tag == genre)
            })
            .cloned()
            .collect();
        if source == "hongguo" && category.starts_with("hot-") {
            items.sort_by_key(|s| ji64(s, "rank", 999));
            for (idx, item) in items.iter_mut().enumerate() {
                item["rank"] = json!(idx + 1);
            }
        }
        let total = items.len() as i64;
        let per_page = 8i64;
        let total_pages = ((total + per_page - 1) / per_page).max(1);
        let pg = page.max(1);
        let start = ((pg - 1) * per_page).min(total) as usize;
        let end = (start + per_page as usize).min(items.len());
        let slice: Vec<Value> = items[start..end].to_vec();
        let genres: Vec<Value> = demo_genres()
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|g| {
                let mut g = g;
                if let Some(obj) = g.as_object_mut() {
                    obj.insert("id".into(), obj.get("slug").cloned().unwrap_or(json!("")));
                    obj.insert(
                        "name".into(),
                        obj.get("label").cloned().unwrap_or(json!("")),
                    );
                }
                g
            })
            .collect();
        json!({
            "success": true,
            "results": slice,
            "page": pg,
            "total": total,
            "totalPages": total_pages,
            "hasMore": pg < total_pages,
            "genres": genres,
            "pageTitle": if category.starts_with("hot-") { "热播榜" } else { "发现短剧" },
            "source": source,
            "channel": _catalog_channel,
            "sourceUrl": "https://hongguoduanju.com/",
        })
    }

    fn search(&mut self, keyword: &str, source: &str, page: i64) -> Value {
        let kw = keyword.trim().to_lowercase();
        let state = self.state();
        let mut items: Vec<Value> = state
            .registry
            .iter()
            .filter(|s| {
                if kw.is_empty() {
                    return true;
                }
                let hay = format!(
                    "{} {} {}",
                    jstr(s, "series_title"),
                    jstr(s, "intro"),
                    jstr_list(s, "tags").join(" ")
                )
                .to_lowercase();
                hay.contains(&kw)
            })
            .cloned()
            .collect();
        if source != "all" && !source.is_empty() && source != "hongguo" {
            for item in items.iter_mut() {
                item["series_id"] = json!(format!(
                    "{}:{}",
                    if source.starts_with("custom:") {
                        source.to_string()
                    } else {
                        source.to_string()
                    },
                    jstr(item, "series_id")
                ));
            }
        }
        // Preserve universal demo IDs for non-matching source only if user clicks; resolve falls back to stripping prefix.
        items.sort_by(|a, b| {
            let at = jstr(a, "series_title").to_lowercase();
            let bt = jstr(b, "series_title").to_lowercase();
            let am = at.contains(&kw);
            let bm = bt.contains(&kw);
            bm.cmp(&am)
                .then_with(|| ji64(a, "rank", 99).cmp(&ji64(b, "rank", 99)))
        });
        for (idx, item) in items.iter_mut().enumerate() {
            item["source"] = json!(if source.is_empty() { "hongguo" } else { source });
            item["relevance"] = json!(if kw.is_empty()
                || jstr(item, "series_title").to_lowercase().contains(&kw)
            {
                1
            } else {
                3
            });
            item["new_release"] = json!(idx == 0 && !kw.is_empty());
            item["episode_count"] = json!(ji64(item, "total", 0));
            item["title"] = item.get("series_title").cloned().unwrap_or(json!(""));
        }
        let per_page = 8i64;
        let total = items.len() as i64;
        let total_pages = ((total + per_page - 1) / per_page).max(1);
        let pg = page.max(1);
        let start = ((pg - 1) * per_page).min(total) as usize;
        let end = (start + per_page as usize).min(items.len());
        json!({
            "success": true,
            "results": items[start..end].to_vec(),
            "page": pg,
            "total": total,
            "totalPages": total_pages,
            "hasMore": pg < total_pages,
            "pageTitle": "",
            "keyword": keyword,
            "source": source,
        })
    }

    fn search_suggestions(&mut self, keyword: &str) -> Vec<Value> {
        let kw = keyword.trim().to_lowercase();
        if kw.is_empty() {
            return Vec::new();
        }
        let state = self.state();
        state
            .registry
            .iter()
            .filter(|s| jstr(s, "series_title").to_lowercase().contains(&kw))
            .take(6)
            .map(|s| {
                json!({
                    "seriesId": jstr(s, "series_id"),
                    "text": jstr(s, "series_title"),
                    "subtitle": "直达剧集"
                })
            })
            .collect()
    }

    fn resolve_series(&mut self, input: &str) -> Result<Value, String> {
        let text = input.trim();
        if text.is_empty() {
            return Err("请输入红果短剧分享链接或剧集 ID".into());
        }
        let state = self.state();
        let mut sid = String::new();
        if text.chars().all(|c| c.is_ascii_digit()) && text.len() >= 6 {
            sid = text.to_string();
        } else if let Some(pos) = text.find("series_id=") {
            sid = text[pos + 10..]
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap_or("")
                .to_string();
        }
        let found = if !sid.is_empty() {
            Self::find_series_in(&state.registry, &sid)
        } else if let Some(stripped) = text
            .split(':')
            .last()
            .filter(|v| v.chars().all(|c| c.is_ascii_digit()) && v.len() >= 6)
        {
            Self::find_series_in(&state.registry, stripped)
        } else {
            let kw = text.trim_matches('《').trim_matches('》');
            state
                .registry
                .iter()
                .find(|s| jstr(s, "series_title").contains(kw))
                .cloned()
        };
        let series = found.ok_or_else(|| "未找到这部剧，请检查链接或剧集 ID".to_string())?;
        let local_video = std::env::var("HG_GUI_LOCAL_VIDEO")
            .ok()
            .filter(|p| Path::new(p).exists());
        Ok(episode_list_for(
            &series,
            &state.playback,
            local_video.as_deref(),
        ))
    }

    fn series_episodes(&mut self, series_id: &str) -> Result<Value, String> {
        let state = self.state();
        let clean_sid = series_id.split(':').last().unwrap_or(series_id);
        let series = Self::find_series_in(&state.registry, clean_sid)
            .ok_or_else(|| "剧集不存在".to_string())?;
        Ok(episode_list_for(&series, &state.playback, None))
    }

    fn play_series(
        &mut self,
        series_id: &str,
        vid_index: i64,
        resume: bool,
    ) -> Result<Value, String> {
        let mut detail = self.series_episodes(series_id)?;
        let state = self.state();
        let clean_sid = series_id.split(':').last().unwrap_or(series_id);
        let rec = state
            .playback
            .get(clean_sid)
            .cloned()
            .unwrap_or(Value::Null);
        if resume && ji64(&rec, "vid_index", 0) > 0 {
            detail["resume_index"] = json!(ji64(&rec, "vid_index", 0));
            detail["resume_time"] = json!(crate::util::jf64(&rec, "currentTime", 0.0));
        } else if vid_index > 0 {
            detail["resume_index"] = Value::Null;
            detail["resume_time"] = json!(0.0);
        }
        if vid_index > 0 {
            detail["target_vid_index"] = json!(vid_index);
        }
        for ep in jarr_mut(&mut detail, "episodes") {
            let ep_idx = ji64(ep, "vid_index", 0);
            let downloaded = state.tasks.iter().any(|t| {
                jstr(t, "series_id") == clean_sid
                    && ji64(t, "vid_index", 0) == ep_idx
                    && jstr(t, "status") == "completed"
            });
            ep["downloaded"] = json!(downloaded);
        }
        Ok(detail)
    }

    fn public_details(
        &mut self,
        series_id: &str,
        episode_id: Option<&str>,
    ) -> Result<Value, String> {
        let state = self.state();
        Ok(demo_public_details(
            &state.registry,
            &state,
            series_id,
            episode_id,
        ))
    }

    fn find_seasons(&mut self, series_id: &str, direction: &str) -> Result<Value, String> {
        let state = self.state();
        let clean = series_id.split(':').last().unwrap_or(series_id);
        let here =
            Self::find_series_in(&state.registry, clean).ok_or_else(|| "剧集不存在".to_string())?;
        let results = if direction == "prev" {
            hg_core::watch_history::find_prequels(&here, &state.registry, None)
        } else if direction == "next" {
            hg_core::watch_history::find_sequels(&here, &state.registry, 0)
        } else {
            hg_core::watch_history::find_series_seasons(&here, &state.registry)
        };
        let mut enriched: Vec<Value> = results
            .into_iter()
            .map(|item| {
                let sid = jstr(&item, "series_id");
                let full = Self::find_series_in(&state.registry, &sid).unwrap_or(Value::Null);
                let season = hg_core::watch_history::season_title(&jstr(&full, "series_title"))
                    .get("season")
                    .cloned()
                    .unwrap_or(json!(1));
                json!({
                    "series_id": sid,
                    "series_title": jstr(&item, "series_title"),
                    "cover": jstr(&full, "cover"),
                    "season": season,
                })
            })
            .collect();
        if direction == "all" && !enriched.iter().any(|r| jstr(r, "series_id") == clean) {
            let season = hg_core::watch_history::season_title(&jstr(&here, "series_title"))
                .get("season")
                .cloned()
                .unwrap_or(json!(1));
            enriched.push(json!({
                "series_id": clean,
                "series_title": jstr(&here, "series_title"),
                "cover": jstr(&here, "cover"),
                "season": season
            }));
            enriched.sort_by_key(|r| ji64(r, "season", 1));
        }
        Ok(json!({
            "success": true,
            "results": enriched,
            "atFirstSeason": direction == "prev" && ji64(&hg_core::watch_history::season_title(&jstr(&here, "series_title")), "season", 1) <= 1,
            "partial": false,
            "error": "",
            "localOnly": false,
        }))
    }

    fn danmaku(&mut self, series_id: &str, vid: &str, source: &str) -> Value {
        if source == "comments" {
            let details = self
                .public_details(series_id, Some(vid))
                .unwrap_or(Value::Null);
            let items = details
                .pointer("/episode_reviews/items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            return json!({
                "success": true,
                "source": "comments",
                "series_id": series_id,
                "episode_id": vid,
                "items": items,
                "total": items.len(),
                "notice": ""
            });
        }
        let state = self.state();
        let mut items = vec![
            json!({"id": "d1", "content": "前方高能！", "time": 3.0, "color": "#ffffff", "mode": "scroll", "likes": 12}),
            json!({"id": "d2", "content": "这个镜头太美了", "time": 6.5, "color": "#ffe08a", "mode": "scroll", "likes": 8}),
            json!({"id": "d3", "content": "主角终于来了", "time": 10.0, "color": "#9ae6ff", "mode": "scroll", "likes": 5}),
            json!({"id": "d4", "content": "剧情越来越精彩", "time": 15.0, "color": "#ffffff", "mode": "scroll", "likes": 3}),
            json!({"id": "d5", "content": "这一集必看", "time": 22.0, "color": "#ffb3b3", "mode": "scroll", "likes": 9}),
        ];
        for extra in &state.extra_comments {
            if jstr(extra, "series_id") == series_id && jstr(extra, "vid") == vid {
                items.push(json!({
                    "id": jstr(extra, "comment_id"),
                    "content": jstr(extra, "content"),
                    "time": 1.0,
                    "color": "#ffffff",
                    "mode": "scroll",
                    "likes": 0
                }));
            }
        }
        json!({
            "success": true,
            "source": "official",
            "series_id": series_id,
            "episode_id": vid,
            "items": items,
            "total": items.len(),
            "notice": "",
            "truncated": false,
            "partial": false,
            "error": ""
        })
    }

    fn send_danmaku(&mut self, series_id: &str, vid: &str, text: &str) -> Result<Value, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("请输入弹幕内容".into());
        }
        if text.chars().count() > 200 {
            return Err("弹幕最多 200 字".into());
        }
        let mut state = self.state();
        state.comment_counter += 1;
        let item = json!({
            "comment_id": format!("local-d-{}", state.comment_counter),
            "series_id": series_id, "vid": vid, "content": text,
            "time": 0.0, "mine": true, "created_at": now_ms()
        });
        state.extra_comments.push(item.clone());
        state.log("danmaku.send");
        Ok(json!({"success": true, "item": item}))
    }

    fn record_playback(
        &mut self,
        series_id: &str,
        vid_index: i64,
        seconds: f64,
        duration: f64,
        ended: bool,
    ) -> Result<(), String> {
        let mut state = self.state();
        let clean = series_id.split(':').last().unwrap_or(series_id);
        let series =
            Self::find_series_in(&state.registry, clean).ok_or_else(|| "剧集不存在".to_string())?;
        let previous = state.playback.get(clean).cloned();
        let record = hg_core::watch_history::record_playback(
            previous.as_ref(),
            &series,
            vid_index,
            seconds,
            now_ms() as f64,
            Some(duration),
            ended,
        )?;
        if let Some(map) = state.playback.as_object_mut() {
            map.insert(clean.to_string(), record);
        }
        Ok(())
    }

    fn download_tasks(&mut self) -> Vec<Value> {
        self.state().tasks.clone()
    }

    fn download_action(&mut self, op: &str, args: &Value) -> Value {
        let mut state = self.state();
        state.log(format!("download.{op}"));
        match op {
            "pause_all" => {
                let mut count = 0;
                for t in state.tasks.iter_mut() {
                    let status = jstr(t, "status");
                    if matches!(status.as_str(), "downloading" | "queued" | "retrying") {
                        t["status"] = json!("stopped");
                        t["error"] = json!("已手动暂停");
                        t["retryAt"] = json!(0);
                        count += 1;
                    }
                }
                json!({"success": true, "count": count})
            }
            "resume_all" => {
                let mut count = 0;
                for t in state.tasks.iter_mut() {
                    let status = jstr(t, "status");
                    if matches!(status.as_str(), "stopped" | "failed") {
                        t["status"] = json!("queued");
                        if let Some(obj) = t.as_object_mut() {
                            obj.remove("error");
                            obj.remove("retryAt");
                        }
                        count += 1;
                    }
                }
                json!({"success": true, "count": count, "needsRefresh": true})
            }
            "retry" => {
                let ids = jstr_list(args, "ids");
                let mut count = 0;
                for t in state.tasks.iter_mut() {
                    let id = jstr(t, "id");
                    if ids.is_empty() || ids.contains(&id) {
                        let status = jstr(t, "status");
                        if matches!(status.as_str(), "failed" | "stopped" | "retrying") {
                            t["status"] = json!("queued");
                            if let Some(obj) = t.as_object_mut() {
                                obj.remove("error");
                                obj.remove("retryAt");
                            }
                            count += 1;
                        }
                    }
                }
                json!({"success": true, "count": count})
            }
            "stop" => {
                let id = jstr(args, "id");
                if let Some(t) = state.tasks.iter_mut().find(|t| jstr(t, "id") == id) {
                    t["status"] = json!("stopped");
                    t["error"] = json!("已手动停止");
                    t["retryAt"] = json!(0);
                    json!({"success": true})
                } else {
                    json!({"success": false, "error": "未找到下载任务"})
                }
            }
            "delete" => {
                let ids = jstr_list(args, "ids");
                let delete_files = jbool(args, "deleteFiles", false);
                let before = state.tasks.len();
                let removed: Vec<Value> = state
                    .tasks
                    .iter()
                    .filter(|t| ids.contains(&jstr(t, "id")))
                    .cloned()
                    .collect();
                state.tasks.retain(|t| !ids.contains(&jstr(t, "id")));
                let freed = removed
                    .iter()
                    .filter(|t| jstr(t, "status") == "completed")
                    .map(|t| crate::util::jf64(t, "totalBytes", 0.0))
                    .sum::<f64>();
                let count = before - state.tasks.len();
                json!({
                    "success": true, "count": count,
                    "deletedFiles": if delete_files { count } else { 0 },
                    "freed": freed
                })
            }
            "clear_completed" => {
                let before = state.tasks.len();
                state.tasks.retain(|t| jstr(t, "status") != "completed");
                json!({"success": true, "count": before - state.tasks.len()})
            }
            "delete_all_downloaded" => {
                let freed: f64 = state
                    .tasks
                    .iter()
                    .filter(|t| jstr(t, "status") == "completed")
                    .map(|t| crate::util::jf64(t, "totalBytes", 0.0))
                    .sum();
                let count = state
                    .tasks
                    .iter()
                    .filter(|t| jstr(t, "status") == "completed")
                    .count();
                state.tasks.retain(|t| jstr(t, "status") != "completed");
                json!({"success": true, "count": count, "freed": freed})
            }
            "submit" => {
                let sid = jstr(args, "series_id");
                let title = jstr(args, "series_title");
                let episodes = args
                    .get("episodes")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().map(as_i64_value).collect::<Vec<_>>())
                    .unwrap_or_default();
                let quality = jstr(args, "quality");
                let quality = if quality.is_empty() {
                    "auto".into()
                } else {
                    quality
                };
                let mut added = 0usize;
                for ep in episodes {
                    let exists = state.tasks.iter().any(|t| {
                        jstr(t, "series_id") == sid
                            && ji64(t, "vid_index", 0) == ep
                            && matches!(
                                jstr(t, "status").as_str(),
                                "completed" | "downloading" | "queued"
                            )
                    });
                    if exists {
                        continue;
                    }
                    let idx = state.tasks.len() + 1;
                    let total_bytes = 35_000_000.0 + ep as f64 * 500_000.0;
                    state.tasks.push(json!({
                        "id": format!("demo-task-new-{}", idx),
                        "series_id": sid,
                        "series_title": title,
                        "title": format!("{} · 第{}集", title, ep),
                        "filename": format!("{} 第{:03}集.mp4", title, ep),
                        "cover": jstr(args, "cover"),
                        "vid_index": ep,
                        "status": "queued",
                        "progress": 0,
                        "receivedBytes": 0,
                        "totalBytes": total_bytes,
                        "quality": quality,
                        "file": format!("/downloads/红果短剧/{}/{} 第{:03}集.mp4", title, title, ep),
                        "created_at": now_ms(),
                        "export": args.get("export").cloned().unwrap_or(json!({}))
                    }));
                    added += 1;
                }
                json!({"success": true, "count": added})
            }
            "scan" => {
                state.log("download.scan");
                let result = state.scan_downloads_result.clone();
                json!({"success": true, "scanned": result["scanned"], "added": result["added"], "updated": result["updated"]})
            }
            "queue_status" => {
                let active = state
                    .tasks
                    .iter()
                    .filter(|t| matches!(jstr(t, "status").as_str(), "downloading"))
                    .count();
                let queued = state
                    .tasks
                    .iter()
                    .filter(|t| jstr(t, "status") == "queued")
                    .count();
                let completed = state
                    .tasks
                    .iter()
                    .filter(|t| jstr(t, "status") == "completed")
                    .count();
                let failed = state
                    .tasks
                    .iter()
                    .filter(|t| matches!(jstr(t, "status").as_str(), "failed" | "stopped"))
                    .count();
                let max_concurrent = ji64(&state.settings, "max_concurrent", 3);
                let max_concurrent_transcode =
                    hg_core::download_codec::normalize_max_concurrent_transcodes(
                        state.settings.get("max_concurrent_transcode"),
                    );
                let download_encoder = hg_core::download_codec::normalize_download_encoder(
                    state
                        .settings
                        .get("download_encoder")
                        .and_then(Value::as_str),
                )
                .unwrap_or_else(|_| "auto".to_string());
                json!({
                    "success": true,
                    "active": active, "queued": queued, "completed": completed, "failed": failed,
                    "maxConcurrent": max_concurrent,
                    "maxConcurrentTranscode": max_concurrent_transcode,
                    "maxPostProcessing": hg_download::queue::max_post_processing_tasks(
                        max_concurrent_transcode.max(1) as usize
                    ),
                    "downloadEncoder": download_encoder,
                    "postProcessing": 0, "cooldownUntil": 0
                })
            }
            "select_all_failed" => {
                let ids: Vec<String> = state
                    .tasks
                    .iter()
                    .filter(|t| matches!(jstr(t, "status").as_str(), "failed" | "stopped"))
                    .map(|t| jstr(t, "id"))
                    .collect();
                json!({"success": true, "ids": ids})
            }
            "open_export_folder" => {
                let dir_path = arg_first_str(args, "dirPath", "dir_path");
                let root = {
                    let value = jstr(&state.settings, "root");
                    if value.trim().is_empty() {
                        data_dir().join("downloads").display().to_string()
                    } else {
                        value
                    }
                };
                match hg_desktop::shell::validate_export_folder(
                    &dir_path,
                    Path::new(&root),
                    &state.recent_export_dirs,
                ) {
                    Ok(resolved) => {
                        json!({"success": true, "directory": resolved.display().to_string()})
                    }
                    Err(err) => {
                        let trimmed = dir_path.trim();
                        let candidate = Path::new(trimmed);
                        let known = !trimmed.is_empty()
                            && !trimmed.contains('\0')
                            && candidate.is_absolute()
                            && state
                                .recent_export_dirs
                                .iter()
                                .any(|existing| existing == candidate);
                        if known {
                            json!({"success": true, "directory": trimmed})
                        } else {
                            json!({"success": false, "error": err})
                        }
                    }
                }
            }
            "export_danmaku_only" => {
                let sid = arg_first_str(args, "seriesId", "series_id")
                    .trim()
                    .to_string();
                if !demo_is_hongguo_id(&sid) {
                    return json!({"success": false, "error": "仅红果来源支持单独下载弹幕"});
                }
                let entry = state
                    .registry
                    .iter()
                    .find(|series| jstr(series, "series_id") == sid)
                    .cloned();
                let title = {
                    let given = arg_first_str(args, "seriesTitle", "series_title");
                    let from_entry = entry
                        .as_ref()
                        .map(|series| jstr(series, "series_title"))
                        .unwrap_or_default();
                    if !given.trim().is_empty() {
                        given.trim().to_string()
                    } else if !from_entry.trim().is_empty() {
                        from_entry.trim().to_string()
                    } else {
                        "红果短剧".to_string()
                    }
                };
                let entry_episodes = entry.as_ref().map(demo_series_episodes).unwrap_or_default();
                let mut target_episodes: Vec<Value> = Vec::new();
                if let Some(indexes) = args.get("vidIndexes").and_then(Value::as_array) {
                    if !indexes.is_empty() {
                        if entry_episodes.is_empty() {
                            return json!({"success": false, "error": "未找到该剧档案，请先打开剧集"});
                        }
                        let wanted: HashSet<i64> = indexes
                            .iter()
                            .map(as_i64_value)
                            .filter(|index| *index >= 1)
                            .collect();
                        target_episodes = entry_episodes
                            .iter()
                            .filter(|episode| {
                                !jbool(episode, "locked", false)
                                    && wanted.contains(&ji64(episode, "vid_index", 0))
                            })
                            .cloned()
                            .collect();
                    }
                } else if let Some(raw_episodes) = args.get("episodes").and_then(Value::as_array) {
                    let mut seen: HashSet<String> = HashSet::new();
                    for raw in raw_episodes {
                        if !raw.is_object() || jbool(raw, "locked", false) {
                            continue;
                        }
                        let vid = jstr(raw, "vid").trim().to_string();
                        let vid_index = raw.get("vid_index").map(as_i64_value).unwrap_or(0);
                        let vid_ok = (1..=30).contains(&vid.len())
                            && vid.bytes().all(|byte| byte.is_ascii_digit());
                        if !vid_ok || vid_index < 1 || seen.contains(&vid) {
                            continue;
                        }
                        seen.insert(vid.clone());
                        let known = entry_episodes
                            .iter()
                            .find(|episode| jstr(episode, "vid") == vid)
                            .cloned();
                        match known {
                            Some(episode) => target_episodes.push(episode),
                            None => target_episodes.push(json!({
                                "vid": vid,
                                "vid_index": vid_index,
                                "title": jstr(raw, "title"),
                            })),
                        }
                    }
                } else if !entry_episodes.is_empty() {
                    target_episodes = entry_episodes
                        .iter()
                        .filter(|episode| !jbool(episode, "locked", false))
                        .cloned()
                        .collect();
                }
                if target_episodes.is_empty() {
                    return json!({"success": false, "error": "没有可下载弹幕的分集"});
                }
                let kinds = json!({"danmaku": true, "comments": false, "reviews": false});
                let request_id = args
                    .get("requestId")
                    .or_else(|| args.get("request_id"))
                    .and_then(Value::as_str);
                match demo_schedule_export(
                    &mut state,
                    &sid,
                    &title,
                    &target_episodes,
                    &kinds,
                    request_id,
                    true,
                ) {
                    Ok(Some(id)) => json!({
                        "success": true,
                        "count": target_episodes.len(),
                        "exportRequested": true,
                        "requestId": id,
                    }),
                    Ok(None) => json!({"success": false, "error": "没有可下载弹幕的分集"}),
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "text_export_status" => {
                let id = arg_first_str(args, "requestId", "request_id");
                demo_text_export_status(&mut state, &id)
            }
            "pause_text_export" => {
                let id = arg_first_str(args, "requestId", "request_id");
                demo_pause_text_export(&mut state, &id)
            }
            "resume_text_export" => {
                let id = arg_first_str(args, "requestId", "request_id");
                demo_resume_text_export(&mut state, &id)
            }
            "cancel_text_export" => {
                let id = arg_first_str(args, "requestId", "request_id");
                demo_cancel_text_export(&mut state, &id)
            }
            "download_single" => {
                let sid = arg_first_str(args, "seriesId", "series_id");
                let vid_index = args
                    .get("vidIndex")
                    .or_else(|| args.get("vid_index"))
                    .map(as_i64_value)
                    .unwrap_or(0);
                let quality = {
                    let value = jstr(args, "quality");
                    if value.trim().is_empty() {
                        "auto".to_string()
                    } else {
                        value
                    }
                };
                let Some(entry) = state
                    .registry
                    .iter()
                    .find(|series| jstr(series, "series_id") == sid)
                    .cloned()
                else {
                    return json!({"success": false, "error": "未找到该剧档案，请先解析一次"});
                };
                let episodes = demo_series_episodes(&entry);
                let Some(episode) = episodes
                    .iter()
                    .find(|episode| ji64(episode, "vid_index", 0) == vid_index)
                    .cloned()
                else {
                    return json!({"success": false, "error": "未找到该集"});
                };
                let title = jstr(&entry, "series_title");
                let count = demo_submit_episodes(
                    &mut state,
                    &sid,
                    &title,
                    std::slice::from_ref(&episode),
                    &quality,
                );
                let mut out = json!({"success": true, "count": count});
                match demo_maybe_schedule_export(&mut state, args, &sid, &title, &[episode], false)
                {
                    Ok(Some(id)) => {
                        out["exportRequested"] = json!(true);
                        out["requestId"] = json!(id);
                    }
                    Ok(None) => {}
                    Err(err) => out["exportError"] = json!(err),
                }
                out
            }
            "download_following" => {
                let sid = arg_first_str(args, "seriesId", "series_id");
                let vid_index = args
                    .get("vidIndex")
                    .or_else(|| args.get("vid_index"))
                    .map(as_i64_value)
                    .unwrap_or(0);
                if vid_index < 1 {
                    return json!({"success": false, "error": "起始集数无效"});
                }
                let quality = {
                    let value = jstr(args, "quality");
                    if value.trim().is_empty() {
                        "auto".to_string()
                    } else {
                        value
                    }
                };
                let Some(entry) = state
                    .registry
                    .iter()
                    .find(|series| jstr(series, "series_id") == sid)
                    .cloned()
                else {
                    return json!({"success": false, "error": "未找到起始分集，请重新打开剧集"});
                };
                let all_episodes = demo_series_episodes(&entry);
                if !all_episodes
                    .iter()
                    .any(|episode| ji64(episode, "vid_index", 0) == vid_index)
                {
                    return json!({"success": false, "error": "未找到起始分集，请重新打开剧集"});
                }
                let title = jstr(&entry, "series_title");
                let episodes: Vec<Value> = all_episodes
                    .iter()
                    .filter(|episode| {
                        let index = ji64(episode, "vid_index", 0);
                        index >= vid_index
                            && !jbool(episode, "locked", false)
                            && !state.tasks.iter().any(|task| {
                                let task_sid = task
                                    .get("hongguoInfo")
                                    .and_then(|info| info.get("series_id"))
                                    .map(crate::util::value_id)
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or_else(|| jstr(task, "series_id"));
                                let task_index = task
                                    .get("hongguoInfo")
                                    .and_then(|info| info.get("vid_index"))
                                    .map(as_i64_value)
                                    .unwrap_or_else(|| ji64(task, "vid_index", 0));
                                task_sid == sid
                                    && task_index == index
                                    && matches!(
                                        jstr(task, "status").as_str(),
                                        "completed"
                                            | "downloading"
                                            | "queued"
                                            | "pending"
                                            | "retrying"
                                    )
                            })
                    })
                    .cloned()
                    .collect();
                let count = if episodes.is_empty() {
                    0
                } else {
                    demo_submit_episodes(&mut state, &sid, &title, &episodes, &quality)
                };
                let export_episodes: Vec<Value> = all_episodes
                    .iter()
                    .filter(|episode| {
                        ji64(episode, "vid_index", 0) >= vid_index
                            && !jbool(episode, "locked", false)
                    })
                    .cloned()
                    .collect();
                let mut out = json!({"success": true, "count": count});
                match demo_maybe_schedule_export(
                    &mut state,
                    args,
                    &sid,
                    &title,
                    &export_episodes,
                    true,
                ) {
                    Ok(Some(id)) => {
                        out["exportRequested"] = json!(true);
                        out["requestId"] = json!(id);
                    }
                    Ok(None) => {}
                    Err(err) => out["exportError"] = json!(err),
                }
                out
            }
            "download_batch" => {
                let sid = arg_first_str(args, "seriesId", "series_id");
                let title = arg_first_str(args, "seriesTitle", "series_title");
                let raw_episodes = jarr(args, "episodes");
                if raw_episodes.is_empty() {
                    return json!({"success": false, "error": "未选择集数"});
                }
                let mut episodes: Vec<Value> = Vec::new();
                for raw in raw_episodes {
                    if raw.is_number() || raw.is_string() {
                        let index = as_i64_value(&raw);
                        if index > 0 {
                            episodes.push(json!({
                                "vid": format!("{sid}-{index}"),
                                "vid_index": index,
                                "title": "",
                            }));
                        }
                    } else if raw.is_object() {
                        if jbool(&raw, "locked", false) {
                            continue;
                        }
                        let index = raw.get("vid_index").map(as_i64_value).unwrap_or(0);
                        if index <= 0 {
                            continue;
                        }
                        let vid = {
                            let value = jstr(&raw, "vid");
                            if value.trim().is_empty() {
                                format!("{sid}-{index}")
                            } else {
                                value
                            }
                        };
                        let mut episode = raw.clone();
                        episode["vid"] = json!(vid);
                        episode["vid_index"] = json!(index);
                        episodes.push(episode);
                    }
                }
                if episodes.is_empty() {
                    return json!({"success": false, "error": "未选择集数"});
                }
                let quality = {
                    let value = jstr(args, "quality");
                    if value.trim().is_empty() {
                        "auto".to_string()
                    } else {
                        value
                    }
                };
                let count = demo_submit_episodes(&mut state, &sid, &title, &episodes, &quality);
                let requested = episodes.len();
                let export_episodes = episodes.clone();
                let mut out = json!({
                    "success": true,
                    "count": count,
                    "requested": requested,
                    "exportRequested": false,
                });
                match demo_maybe_schedule_export(
                    &mut state,
                    args,
                    &sid,
                    &title,
                    &export_episodes,
                    false,
                ) {
                    Ok(Some(id)) => {
                        out["exportRequested"] = json!(true);
                        out["requestId"] = json!(id);
                    }
                    Ok(None) => {}
                    Err(err) => out["exportError"] = json!(err),
                }
                out
            }
            _ => json!({"success": false, "error": format!("未知下载操作：{op}")}),
        }
    }

    fn merge_tasks(&mut self) -> Vec<Value> {
        let mut state = self.state();
        state.merge_tick += 1;
        let root = jstr(&state.settings, "root");
        let danmaku_counts: HashMap<String, i64> = state
            .tasks
            .iter()
            .filter(|t| jstr(t, "status") == "completed" && jbool(t, "hasDanmaku", false))
            .fold(HashMap::new(), |mut acc, t| {
                *acc.entry(jstr(t, "series_id")).or_insert(0) += 1;
                acc
            });
        for task in state.merge_tasks.iter_mut() {
            if jstr(task, "status") == "running" {
                let progress = ji64(task, "progress", 0) + 20;
                task["progress"] = json!(progress.min(100));
                task["done"] = json!((ji64(task, "total", 1) * progress.min(100) / 100).max(0));
                if progress >= 100 {
                    task["status"] = json!("completed");
                    task["stage"] = json!("done");
                    task["done"] = task.get("total").cloned().unwrap_or(json!(0));
                    task["elapsedSeconds"] = json!(ji64(task, "elapsedSeconds", 0) + 15);
                    let title = jstr(task, "seriesTitle");
                    task["outputName"] = json!(format!("{}_全集.mp4", title));
                    let output = format!("{}/红果短剧/{}/{}_全集.mp4", root, title, title);
                    task["output"] = json!(output);
                    let options = task.get("options").cloned().unwrap_or_else(|| json!({}));
                    if jbool(&options, "mergeDanmaku", false) {
                        let sid = jstr(task, "seriesId");
                        let matched = danmaku_counts.get(&sid).copied().unwrap_or(0);
                        let merged_count = matched * 24;
                        task["danmakuMergedCount"] = json!(merged_count);
                        task["danmakuMatchedEpisodes"] = json!(matched);
                        task["danmakuOutput"] = json!(if merged_count > 0 {
                            hg_core::offline_extras::sidecar_paths_for(&output).danmaku_path
                        } else {
                            String::new()
                        });
                        task["danmakuWarning"] = json!(if merged_count > 0 {
                            ""
                        } else {
                            "所选分集暂无可合并的本地弹幕"
                        });
                    }
                } else {
                    task["elapsedSeconds"] = json!(ji64(task, "elapsedSeconds", 0) + 1);
                }
            }
        }
        state.merge_tasks.clone()
    }

    fn merge_action(&mut self, op: &str, args: &Value) -> Value {
        let mut state = self.state();
        state.log(format!("merge.{op}"));
        match op {
            "inspect" => {
                let sid = arg_first_str(args, "seriesId", "series_id")
                    .trim()
                    .to_string();
                if sid.is_empty() {
                    return json!({"success": false, "error": "请选择要合并的短剧"});
                }
                let entry = state
                    .registry
                    .iter()
                    .find(|s| jstr(s, "series_id") == sid)
                    .cloned();
                let series_title = entry
                    .as_ref()
                    .map(|s| jstr(s, "series_title"))
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        state
                            .tasks
                            .iter()
                            .find(|t| jstr(t, "series_id") == sid)
                            .map(|t| jstr(t, "series_title"))
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or_else(|| "未命名短剧".into());
                let expected_total = entry
                    .as_ref()
                    .map(|s| ji64(s, "total", 0).max(jarr(s, "episodes").len() as i64))
                    .unwrap_or(0);
                let pending_statuses =
                    ["downloading", "queued", "pending", "transcoding", "paused"];
                let pending_count = state
                    .tasks
                    .iter()
                    .filter(|t| {
                        jstr(t, "series_id") == sid
                            && pending_statuses.contains(&jstr(t, "status").as_str())
                    })
                    .count();
                let mut by_index: HashMap<i64, (i64, String, bool)> = HashMap::new();
                for task in state
                    .tasks
                    .iter()
                    .filter(|t| jstr(t, "series_id") == sid && jstr(t, "status") == "completed")
                {
                    let index = ji64(task, "vid_index", 0);
                    if index <= 0 {
                        continue;
                    }
                    let path = {
                        let save_path = jstr(task, "savePath");
                        if save_path.is_empty() {
                            jstr(task, "file")
                        } else {
                            save_path
                        }
                    };
                    let created = ji64(task, "created_at", 0);
                    let has_danmaku = jbool(task, "hasDanmaku", false);
                    let replace = by_index
                        .get(&index)
                        .map(|prev| created > prev.0)
                        .unwrap_or(true);
                    if replace {
                        by_index.insert(index, (created, path, has_danmaku));
                    }
                }
                let mut ordered_indices: Vec<i64> = by_index.keys().copied().collect();
                ordered_indices.sort_unstable();
                let ordered: Vec<hg_core::offline_extras::MergeEpisodeEntry> = ordered_indices
                    .iter()
                    .map(|index| hg_core::offline_extras::MergeEpisodeEntry {
                        vid_index: *index,
                        path: by_index[index].1.clone(),
                    })
                    .collect();
                let danmaku_count = ordered_indices
                    .iter()
                    .filter(|index| by_index[*index].2)
                    .count();
                let coverage = hg_core::offline_extras::summarize_merge_coverage(
                    &ordered,
                    expected_total,
                    pending_count,
                );
                json!({
                    "success": true,
                    "seriesId": sid,
                    "seriesTitle": series_title,
                    "downloadedCount": coverage.downloaded_count,
                    "expectedTotal": coverage.expected_total,
                    "missingEpisodes": coverage.missing_episodes,
                    "missingSummary": coverage.missing_summary,
                    "pendingCount": coverage.pending_count,
                    "danmakuCount": danmaku_count,
                })
            }
            "start" => {
                let sid = jstr(args, "series_id");
                let title = Self::find_series_in(&state.registry, &sid)
                    .map(|s| jstr(&s, "series_title"))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| jstr(args, "series_title"));
                let total = state
                    .tasks
                    .iter()
                    .filter(|t| jstr(t, "series_id") == sid && jstr(t, "status") == "completed")
                    .count()
                    .max(1) as i64;
                state.merge_counter += 1;
                let id = format!("demo-merge-{}", state.merge_counter);
                state.merge_tasks.push(json!({
                    "id": id,
                    "seriesId": sid,
                    "seriesTitle": title,
                    "status": "running",
                    "stage": "merging",
                    "done": 0, "total": total, "checked": total, "progress": 1,
                    "speed": 1.2, "etaSeconds": 60,
                    "startTime": now_ms(), "endTime": 0, "elapsedSeconds": 0,
                    "output": "", "outputName": "", "error": "",
                    "codecWarning": "", "storageWarning": "", "cleanupWarning": "",
                    "options": args.get("options").cloned().unwrap_or(json!({}))
                }));
                json!({"success": true, "id": id, "total": total})
            }
            "cancel" => {
                let id = jstr(args, "id");
                if let Some(task) = state.merge_tasks.iter_mut().find(|t| jstr(t, "id") == id) {
                    if jstr(task, "status") == "running" {
                        task["status"] = json!("failed");
                        task["error"] = json!("已取消合并");
                        return json!({"success": true});
                    }
                    return json!({"success": false, "error": "合并不再运行"});
                }
                json!({"success": false, "error": "未找到合并任务"})
            }
            "delete" => {
                let id = jstr(args, "id");
                state.merge_tasks.retain(|t| jstr(t, "id") != id);
                json!({"success": true})
            }
            _ => json!({"success": false, "error": format!("未知合并操作：{op}")}),
        }
    }

    fn nas_export(
        &mut self,
        series_id: &str,
        quality: &str,
        create_folder: bool,
    ) -> Result<Value, String> {
        let mut state = self.state();
        let title = Self::find_series_in(&state.registry, series_id)
            .map(|s| jstr(&s, "series_title"))
            .ok_or_else(|| "剧集不存在".to_string())?;
        let root = jstr(&state.settings, "root");
        let directory = if create_folder {
            format!("{root}/红果短剧/{title}")
        } else {
            format!("{root}/红果短剧")
        };
        let existing = if create_folder { 0 } else { 2 };
        let result = json!({
            "success": true,
            "count": 4,
            "copied": existing,
            "directory": directory,
            "quality": quality,
            "warnings": ["NAS 演示模式：未写入真实共享目录"]
        });
        state.last_nas_export = result.clone();
        state.log("nas.export");
        Ok(result)
    }

    fn series_list(&mut self) -> Vec<Value> {
        let state = self.state();
        let mut watched: Vec<String> = state
            .playback
            .as_object()
            .map(|m| {
                m.iter()
                    .filter(|(_, r)| jbool(r, "watched", false))
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default();
        for task in &state.tasks {
            let sid = jstr(task, "series_id");
            if !sid.is_empty() && !watched.contains(&sid) {
                watched.push(sid);
            }
        }
        watched
            .into_iter()
            .filter_map(|sid| {
                let series = Self::find_series_in(&state.registry, &sid)?;
                let episodes: Vec<Value> = (1..=ji64(&series, "total", 0))
                    .map(|n| json!({"vid": format!("{sid}-{n}"), "vid_index": n, "locked": false}))
                    .collect();
                Some(json!({
                    "series_id": sid,
                    "series_title": jstr(&series, "series_title"),
                    "cover": jstr(&series, "cover"),
                    "episodes": episodes,
                    "total": ji64(&series, "total", 0),
                }))
            })
            .collect()
    }

    fn storage_usage(&mut self) -> Value {
        let state = self.state();
        let completed: Vec<&Value> = state
            .tasks
            .iter()
            .filter(|t| jstr(t, "status") == "completed")
            .collect();
        let files = completed.len();
        let bytes: f64 = completed
            .iter()
            .map(|t| crate::util::jf64(t, "totalBytes", 0.0))
            .sum();
        json!({
            "success": true,
            "files": files,
            "bytes": bytes,
            "compatCache": {"files": 0, "bytes": 0},
            "series": {}
        })
    }

    fn history_rows(&mut self) -> Vec<Value> {
        let state = self.state();
        hg_core::watch_history::list_history(&state.registry, &state.playback, true)
    }

    fn history_action(&mut self, op: &str, args: &Value) -> Value {
        let mut state = self.state();
        state.log(format!("history.{op}"));
        let now = now_ms();
        match op {
            "refresh" | "check_item" => {
                let target = jstr(args, "series_id");
                let scope = jstr(args, "scope");
                let mut checked = 0;
                let mut failed = 0;
                let sids: Vec<String> = state
                    .playback
                    .as_object()
                    .map(|m| m.keys().cloned().collect())
                    .unwrap_or_default();
                for sid in sids {
                    if !target.is_empty() && sid != target {
                        continue;
                    }
                    if target.is_empty() {
                        let rec = state.playback.get(&sid).cloned().unwrap_or(Value::Null);
                        if !jbool(&rec, "watched", false) {
                            continue;
                        }
                        let season = hg_core::watch_history::season_title(
                            &Self::find_series_in(&state.registry, &sid)
                                .map(|s| jstr(&s, "series_title"))
                                .unwrap_or_default(),
                        )
                        .get("season")
                        .and_then(Value::as_i64)
                        .unwrap_or(1);
                        if scope == "latest" && season < 2 && !sid.ends_with("001") {
                            continue;
                        }
                        if scope == "unfinished"
                            && rec.get("completedEpisode").map(as_i64_value).unwrap_or(0) > 0
                        {
                            continue;
                        }
                    }
                    let Some(series) = Self::find_series_in(&state.registry, &sid) else {
                        failed += 1;
                        continue;
                    };
                    let old = state.playback.get(&sid).cloned().unwrap_or(Value::Null);
                    let mut rec = hg_core::watch_history::apply_episode_update(
                        &old, &series, &series, now as f64,
                    );
                    let mut seqs =
                        hg_core::watch_history::find_sequels(&series, &state.registry, 0);
                    if let Some(obj) = rec.as_object_mut() {
                        if !seqs.is_empty() {
                            obj.insert(
                                "sequels".into(),
                                Value::Array(seqs.drain(..).map(|s| json!({"series_id": jstr(&s, "series_id"), "series_title": jstr(&s, "series_title")})).collect()),
                            );
                        }
                        obj.insert("lastSequelCheckError".into(), json!(""));
                    }
                    if let Some(map) = state.playback.as_object_mut() {
                        map.insert(sid.clone(), rec);
                    }
                    checked += 1;
                }
                let rows =
                    hg_core::watch_history::list_history(&state.registry, &state.playback, true);
                if !target.is_empty() {
                    let row = rows
                        .iter()
                        .find(|r| jstr(r, "series_id") == target)
                        .cloned()
                        .unwrap_or(Value::Null);
                    json!({"success": true, "checked": checked > 0, "error": "", "row": row})
                } else {
                    json!({"success": true, "checked": checked, "failed": failed, "remaining": 0})
                }
            }
            "acknowledge" => {
                let sid = jstr(args, "series_id");
                let snapshot = args.get("snapshot").cloned();
                let old = state.playback.get(&sid).cloned().unwrap_or(Value::Null);
                let next = hg_core::watch_history::acknowledge(&old, snapshot.as_ref());
                if let Some(map) = state.playback.as_object_mut() {
                    map.insert(sid, next);
                }
                json!({"success": true})
            }
            "remove" => {
                let sid = jstr(args, "series_id");
                if let Some(map) = state.playback.as_object_mut() {
                    map.remove(&sid);
                }
                json!({"success": true})
            }
            "cleanup" => {
                let mode = jstr(args, "mode");
                let rows =
                    hg_core::watch_history::list_history(&state.registry, &state.playback, false);
                let mut removed = 0usize;
                for row in rows {
                    let sid = jstr(&row, "series_id");
                    let remove = match mode.as_str() {
                        "completed" => jbool(&row, "completed", false),
                        "all" | "clear" => true,
                        "low" => jbool(&row, "hasHigherSeason", false),
                        _ => false,
                    };
                    if remove {
                        if let Some(map) = state.playback.as_object_mut() {
                            map.remove(&sid);
                        }
                        removed += 1;
                    }
                }
                json!({"success": true, "removed": removed})
            }
            "mark_all" => json!({"success": true}),
            _ => json!({"success": false, "error": format!("未知观看记录操作：{op}")}),
        }
    }

    fn account_status(&mut self) -> Value {
        let state = self.state();
        if let Some(account) = &state.account {
            json!({
                "success": true,
                "signedIn": true,
                "account": account,
                "status": "signed-in",
                "progress": {
                    "syncId": state.interactions.get("sync_id").and_then(Value::as_str).unwrap_or(""),
                    "pending": 0,
                    "uploading": false,
                    "lastUpload": state.interactions.get("last_upload").cloned().unwrap_or(Value::Null)
                }
            })
        } else {
            json!({"success": true, "signedIn": false, "account": null})
        }
    }

    fn account_action(&mut self, op: &str, args: &Value) -> Value {
        let mut state = self.state();
        state.log(format!("account.{op}"));
        match op {
            "status" => {
                drop(state);
                self.account_status()
            }
            "logout" => {
                state.account = None;
                state.qr = None;
                state.sms = None;
                state.mfa = None;
                json!({"success": true, "signedIn": false})
            }
            "qr_start" => {
                state.qr_polls = 0;
                state.qr = Some(json!({
                    "loginId": "demo-login-1",
                    "image": "data:image/png;base64,",
                    "expiresIn": 180
                }));
                json!({
                    "success": true,
                    "loginId": "demo-login-1",
                    "image": "",
                    "expiresIn": 180
                })
            }
            "qr_poll" => {
                if state.qr.is_none() {
                    return json!({"success": false, "error": "二维码已失效，请重新获取"});
                }
                state.qr_polls += 1;
                if state.qr_polls < 2 {
                    json!({"success": true, "status": "waiting", "message": "请使用手机红果 App 扫描并确认"})
                } else {
                    state.account = Some(demo_profile());
                    state.qr = None;
                    json!({"success": true, "status": "signed-in", "account": demo_profile()})
                }
            }
            "qr_cancel" => {
                state.qr = None;
                json!({"success": true})
            }
            "complete_web_login" => {
                let cookie = jstr(args, "cookie");
                if cookie.trim().is_empty() {
                    return json!({"success": false, "error": "登录态无效，请重新登录"});
                }
                state.account = Some(demo_profile());
                json!({"success": true, "signedIn": true, "account": demo_profile()})
            }
            "login_regions" => {
                json!({"success": true, "regions": hg_account::phone_login::default_login_regions()})
            }
            "sms_send" => {
                let region = jstr(args, "region");
                let phone = jstr(args, "phone");
                match hg_account::phone_login::normalize_passport_mobile(&region, &phone, None) {
                    Ok(normalized) => {
                        state.sms = Some(
                            json!({"region": region, "phone": phone, "formatted": normalized["formatted"]}),
                        );
                        state.mfa = None;
                        json!({"success": true, "cooldown": 60, "message": format!("验证码已发送至 {}", normalized["formatted"])})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "sms_login" => {
                let region = jstr(args, "region");
                let phone = jstr(args, "phone");
                let code = jstr(args, "code");
                if let Err(err) =
                    hg_account::phone_login::normalize_passport_mobile(&region, &phone, None)
                {
                    return json!({"success": false, "error": err});
                }
                if code.trim().is_empty() {
                    return json!({"success": false, "error": "请输入短信验证码"});
                }
                if code.trim() == "654321" {
                    state.mfa = Some(json!({
                        "destination": "1069 0000 0000",
                        "content": "上行短信验证内容（演示）"
                    }));
                    return json!({"success": true, "needsMfa": true, "mfa": state.mfa});
                }
                if code.trim() != "123456" {
                    return json!({"success": false, "error": "验证码错误或已过期"});
                }
                state.account = Some(demo_profile());
                state.sms = None;
                state.mfa = None;
                json!({"success": true, "signedIn": true, "account": demo_profile()})
            }
            "sms_mfa" => {
                if state.mfa.is_none() {
                    return json!({"success": false, "error": "没有待验证的上行短信"});
                }
                state.mfa = None;
                state.account = Some(demo_profile());
                json!({"success": true, "signedIn": true, "account": demo_profile()})
            }
            "sms_cancel" => {
                state.sms = None;
                state.mfa = None;
                json!({"success": true})
            }
            "history" => {
                let rows =
                    hg_core::watch_history::list_history(&state.registry, &state.playback, false);
                json!({"success": true, "results": rows})
            }
            "favorites" => {
                if state.account.is_none() {
                    return json!({"success": true, "signedIn": false, "results": [], "folders": []});
                }
                json!({
                    "success": true, "signedIn": true,
                    "results": state.favorites.clone(),
                    "folders": state.folders.clone(),
                    "complete": true,
                    "error": ""
                })
            }
            "folder_favorites" => {
                let folder_id = jstr(args, "folder_id");
                let folder = state
                    .folders
                    .iter()
                    .find(|f| jstr(f, "folder_id") == folder_id)
                    .cloned();
                let results: Vec<Value> = state
                    .favorites
                    .iter()
                    .filter(|row| jstr_list(row, "folderIds").contains(&folder_id))
                    .cloned()
                    .collect();
                json!({
                    "success": true, "signedIn": true, "results": results,
                    "folder": folder, "complete": true, "warning": ""
                })
            }
            "set_favorite" => {
                if state.account.is_none() {
                    return json!({"success": false, "error": "请先登录红果账号"});
                }
                let sid = jstr(args, "series_id");
                let favorite = jbool(args, "favorite", true);
                if favorite {
                    if !state.favorites.iter().any(|f| jstr(f, "series_id") == sid) {
                        if let Some(series) = Self::find_series_in(&state.registry, &sid) {
                            let now = now_ms();
                            state
                                .favorites
                                .insert(0, make_favorite(&series, &[], &[], now));
                        }
                    }
                } else {
                    state.favorites.retain(|f| jstr(f, "series_id") != sid);
                }
                json!({"success": true})
            }
            "move_favorite" => {
                let sid = jstr(args, "series_id");
                let folder_id = jstr(args, "folder_id");
                let Some(folder) = state
                    .folders
                    .iter()
                    .find(|f| jstr(f, "folder_id") == folder_id)
                    .cloned()
                else {
                    return json!({"success": false, "error": "收藏夹不存在"});
                };
                let folder_name = jstr(&folder, "folder_name");
                if let Some(row) = state
                    .favorites
                    .iter_mut()
                    .find(|r| jstr(r, "series_id") == sid)
                {
                    let mut ids = jstr_list(row, "folderIds");
                    let mut names = jstr_list(row, "folderNames");
                    if !ids.contains(&folder_id) {
                        ids.push(folder_id);
                        names.push(folder_name);
                    }
                    row["folderIds"] = json!(ids);
                    row["folderNames"] = json!(names);
                    json!({"success": true})
                } else {
                    json!({"success": false, "error": "收藏记录不存在"})
                }
            }
            "create_folder" => {
                let name = jstr(args, "name").trim().to_string();
                if name.is_empty() || name.chars().count() > 20 {
                    return json!({"success": false, "error": "收藏夹名称需为 1-20 个字"});
                }
                if state.folders.iter().any(|f| jstr(f, "folder_name") == name) {
                    return json!({"success": false, "error": "已有同名收藏夹"});
                }
                state.folder_counter += 1;
                let folder = json!({"folder_id": state.folder_counter.to_string(), "folder_name": name, "item_count": 0, "loaded": true});
                state.folders.push(folder.clone());
                json!({"success": true, "folder": folder})
            }
            "rename_folder" => {
                let fid = jstr(args, "folder_id");
                let name = jstr(args, "name").trim().to_string();
                if name.is_empty() {
                    return json!({"success": false, "error": "请输入新收藏夹名称"});
                }
                let old_name = state
                    .folders
                    .iter()
                    .find(|f| jstr(f, "folder_id") == fid)
                    .map(|f| jstr(f, "folder_name"));
                let Some(old_name) = old_name else {
                    return json!({"success": false, "error": "收藏夹不存在"});
                };
                for folder in state.folders.iter_mut() {
                    if jstr(folder, "folder_id") == fid {
                        folder["folder_name"] = json!(name);
                    }
                }
                for row in state.favorites.iter_mut() {
                    let mut names = jstr_list(row, "folderNames");
                    for n in names.iter_mut() {
                        if *n == old_name {
                            *n = name.clone();
                        }
                    }
                    row["folderNames"] = json!(names);
                }
                json!({"success": true})
            }
            "delete_folder" => {
                let ids = jstr_list(args, "folder_ids");
                state
                    .folders
                    .retain(|f| !ids.contains(&jstr(f, "folder_id")));
                for row in state.favorites.iter_mut() {
                    let fids = jstr_list(row, "folderIds");
                    let names = jstr_list(row, "folderNames");
                    let mut keep_ids = Vec::new();
                    let mut keep_names = Vec::new();
                    for (idx, id) in fids.iter().enumerate() {
                        if !ids.contains(id) {
                            keep_ids.push(id.clone());
                            if let Some(n) = names.get(idx) {
                                keep_names.push(n.clone());
                            }
                        }
                    }
                    row["folderIds"] = json!(keep_ids);
                    row["folderNames"] = json!(keep_names);
                }
                json!({"success": true})
            }
            "likes" => json!({"success": true, "items": state.likes.clone(), "hasMore": false}),
            "reservations" => {
                let online = jbool(args, "online", false);
                let items = if online {
                    state.reservations_online.clone()
                } else {
                    state.reservations_offline.clone()
                };
                json!({
                    "success": true, "signedIn": state.account.is_some(),
                    "items": items, "hasMore": false,
                    "onlineNoticeCount": state.reservations_online.len()
                })
            }
            "delete_reservation" => {
                let id = jstr(args, "item_id");
                state
                    .reservations_offline
                    .retain(|r| jstr(r, "series_id") != id && jstr(r, "reservationId") != id);
                state
                    .reservations_online
                    .retain(|r| jstr(r, "series_id") != id && jstr(r, "reservationId") != id);
                json!({"success": true})
            }
            "messages" => {
                let group = ji64(args, "group", 10);
                let items: Vec<Value> = state
                    .messages
                    .iter()
                    .filter(|m| group == 10 || ji64(m, "type", 0) == group)
                    .cloned()
                    .collect();
                json!({"success": true, "items": items, "hasMore": false, "unread": state.unread.clone()})
            }
            "unread" => json!({"success": true, "unread": state.unread.clone()}),
            "creator_profile" => {
                let uid = jstr(args, "user_id");
                json!({
                    "success": true,
                    "creator": {
                        "userId": uid,
                        "name": "红果创作者",
                        "avatar": "",
                        "bio": "专注现实主义短剧创作，持续更新中。",
                        "following": state.interactions.pointer("/follows").and_then(|m| m.get(&uid)).and_then(Value::as_bool).unwrap_or(false),
                        "followersCount": 128000,
                        "followingCount": 12,
                        "likesCount": 986000
                    }
                })
            }
            "creator_works" => {
                let works: Vec<Value> = state
                    .registry
                    .iter()
                    .take(4)
                    .map(|s| {
                        json!({
                            "series_id": jstr(s, "series_id"),
                            "series_title": jstr(s, "series_title"),
                            "cover": jstr(s, "cover"),
                            "total": ji64(s, "total", 0)
                        })
                    })
                    .collect();
                json!({"success": true, "items": works, "hasMore": false})
            }
            "follow" => {
                let uid = jstr(args, "user_id");
                let following = jbool(args, "following", true);
                if let Some(follows) = state
                    .interactions
                    .pointer_mut("/follows")
                    .and_then(Value::as_object_mut)
                {
                    follows.insert(uid, json!(following));
                }
                json!({"success": true, "following": following})
            }
            "set_series_like" => {
                let sid = jstr(args, "series_id");
                let liked = jbool(args, "liked", true);
                let vid = jstr(args, "video_id");
                if let Some(likes) = state
                    .interactions
                    .pointer_mut("/series_likes")
                    .and_then(Value::as_object_mut)
                {
                    likes.insert(sid.clone(), json!(liked));
                }
                let _ = vid;
                json!({"success": true, "liked": liked})
            }
            "set_series_reservation" => {
                let sid = jstr(args, "item_id");
                let reserved = jbool(args, "reserved", true);
                if !reserved {
                    state
                        .reservations_offline
                        .retain(|r| jstr(r, "series_id") != sid);
                    state
                        .reservations_online
                        .retain(|r| jstr(r, "series_id") != sid);
                } else if !state
                    .reservations_offline
                    .iter()
                    .any(|r| jstr(r, "series_id") == sid)
                {
                    let title = Self::find_series_in(&state.registry, &sid)
                        .map(|s| jstr(&s, "series_title"))
                        .unwrap_or_else(|| "预约短剧".into());
                    state.reservations_offline.push(json!({
                        "series_id": sid, "reservationId": sid, "series_title": title,
                        "cover": "", "intro": "", "total": 0, "online": false,
                        "note": "", "publishAt": 0
                    }));
                }
                json!({"success": true, "reserved": reserved})
            }
            "publish_interaction" => {
                if state.account.is_none() {
                    return json!({"success": false, "error": "请先登录红果账号后发表评论"});
                }
                let content = jstr(args, "content").trim().to_string();
                if content.is_empty() {
                    return json!({"success": false, "error": "请输入评论内容"});
                }
                state.comment_counter += 1;
                let cid = format!("local-c-{}", state.comment_counter);
                let sid = jstr(args, "series_id");
                let scope = if jstr(args, "episode_id").is_empty() {
                    "series"
                } else {
                    "episode"
                };
                let item = json!({
                    "comment_id": cid,
                    "id": cid,
                    "series_id": sid,
                    "episode_id": jstr(args, "episode_id"),
                    "scope": scope,
                    "content": content.chars().take(500).collect::<String>(),
                    "author": "我",
                    "author_id": jstr(&state.account.clone().unwrap_or(Value::Null), "id"),
                    "likes": 0,
                    "rating": 0,
                    "created_at": now_ms(),
                    "mine": true,
                    "reply_to": jstr(args, "reply_to")
                });
                state.extra_comments.push(item.clone());
                json!({"success": true, "comment": item})
            }
            "like_interaction" => {
                let cid = jstr(args, "comment_id");
                let liked = jbool(args, "liked", true);
                if let Some(map) = state
                    .interactions
                    .pointer_mut("/liked_comments")
                    .and_then(Value::as_object_mut)
                {
                    map.insert(cid, json!(liked));
                }
                json!({"success": true, "liked": liked})
            }
            "delete_interaction" => {
                let cid = jstr(args, "comment_id");
                if let Some(map) = state
                    .interactions
                    .pointer_mut("/deleted_comments")
                    .and_then(Value::as_object_mut)
                {
                    map.insert(cid, json!(true));
                }
                state
                    .extra_comments
                    .retain(|c| jstr(c, "comment_id") != jstr(args, "comment_id"));
                json!({"success": true})
            }
            "progress_sync" => {
                let enabled = jbool(args, "enabled", false);
                if let Some(obj) = state.interactions.as_object_mut() {
                    if enabled {
                        obj.insert("sync_id".into(), json!("demo-sync-1"));
                    } else {
                        obj.insert("sync_id".into(), json!(""));
                    }
                }
                json!({"success": true, "enabled": enabled})
            }
            "upload_local_history" => {
                json!({"success": true, "uploaded": 3, "message": "已上传 3 部本机记录（演示）"})
            }
            "delete_history" => {
                if state.account.is_none() {
                    return json!({
                        "success": false,
                        "signedIn": false,
                        "confirmed": false,
                        "deleted": 0,
                        "deletedIds": [],
                        "remainingIds": [],
                        "results": [],
                        "error": "请先登录红果账号"
                    });
                }
                let mut ids: Vec<String> = Vec::new();
                let items = args
                    .get("series_ids")
                    .or_else(|| args.get("ids"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for item in items {
                    let raw = if let Some(obj) = item.as_object() {
                        obj.get("series_id")
                            .or_else(|| obj.get("book_id"))
                            .map(|v| match v {
                                Value::String(s) => s.clone(),
                                Value::Number(n) => n.to_string(),
                                _ => String::new(),
                            })
                            .unwrap_or_default()
                    } else {
                        match &item {
                            Value::String(s) => s.clone(),
                            Value::Number(n) => n.to_string(),
                            _ => String::new(),
                        }
                    };
                    let id = raw.trim().to_string();
                    let valid = !id.is_empty()
                        && id.len() <= 30
                        && id.chars().all(|ch| ch.is_ascii_digit())
                        && id.chars().any(|ch| ch != '0');
                    if valid && !ids.contains(&id) {
                        ids.push(id);
                        if ids.len() >= 50 {
                            break;
                        }
                    }
                }
                if ids.is_empty() {
                    let rows = hg_core::watch_history::list_history(
                        &state.registry,
                        &state.playback,
                        false,
                    );
                    return json!({
                        "success": false,
                        "signedIn": true,
                        "account": state.account,
                        "confirmed": false,
                        "deleted": 0,
                        "deletedIds": [],
                        "remainingIds": [],
                        "results": rows,
                        "error": "请选择要删除的云端观看记录"
                    });
                }
                if let Some(map) = state.playback.as_object_mut() {
                    for id in &ids {
                        map.remove(id);
                    }
                }
                let rows =
                    hg_core::watch_history::list_history(&state.registry, &state.playback, false);
                let remaining_set: HashSet<String> =
                    rows.iter().map(|row| jstr(row, "series_id")).collect();
                let remaining_ids: Vec<String> = ids
                    .iter()
                    .filter(|id| remaining_set.contains(*id))
                    .cloned()
                    .collect();
                let deleted_ids: Vec<String> = ids
                    .iter()
                    .filter(|id| !remaining_set.contains(*id))
                    .cloned()
                    .collect();
                let confirmed = remaining_ids.is_empty();
                json!({
                    "success": confirmed,
                    "signedIn": true,
                    "account": state.account,
                    "confirmed": confirmed,
                    "deleted": deleted_ids.len(),
                    "deletedIds": deleted_ids,
                    "remainingIds": remaining_ids,
                    "results": rows,
                    "error": if confirmed {
                        String::new()
                    } else {
                        "部分或全部云端观看记录未确认删除，请刷新后重试".to_string()
                    }
                })
            }
            _ => json!({"success": false, "error": format!("未知账号操作：{op}")}),
        }
    }

    fn local_library(&mut self) -> Value {
        let mut state = self.state();
        // Normalize through hg-core so malformed/corrupt shapes behave like the original.
        let raw = serde_json::to_string(&state.local_library).unwrap_or_else(|_| "[]".into());
        let snapshot = hg_core::local_library::read_local_library(Some(&raw));
        if !snapshot.error.is_empty() {
            state
                .actions
                .push(format!("local_library.error:{}", snapshot.error));
        }
        local_items_value(&snapshot.items)
    }

    fn local_action(&mut self, op: &str, args: &Value) -> Value {
        let mut state = self.state();
        state.log(format!("local.{op}"));
        let raw = serde_json::to_string(&state.local_library).unwrap_or_else(|_| "[]".into());
        let snapshot = hg_core::local_library::read_local_library(Some(&raw));
        let previous = snapshot.items;
        match op {
            "save" => {
                let sid = jstr(args, "series_id");
                let title = jstr(args, "title");
                let published = args.get("published_at");
                let favorite = args.get("favorite").and_then(Value::as_bool);
                let cover = jstr_at(args, "cover");
                let liked = args.get("liked_episode_ids");
                match hg_core::local_library::save_local_series(
                    &previous,
                    &sid,
                    &title,
                    published,
                    favorite,
                    cover.as_deref(),
                    liked,
                ) {
                    Ok(items) => {
                        state.local_library = local_items_value(&items);
                        json!({"success": true, "items": state.local_library})
                    }
                    Err(failure) => {
                        json!({"success": false, "error": failure.error, "items": local_items_value(&failure.items)})
                    }
                }
            }
            "remove" => {
                let sid = jstr(args, "series_id");
                let items = hg_core::local_library::remove_local_series(&previous, &sid);
                state.local_library = local_items_value(&items);
                json!({"success": true, "items": state.local_library})
            }
            "toggle_favorite" => {
                let sid = jstr(args, "series_id");
                let title = jstr(args, "title");
                let existing = previous.iter().find(|i| i.id == sid);
                let next_fav = !existing.map(|i| i.favorite).unwrap_or(false);
                let cover = existing.map(|i| i.cover.clone()).unwrap_or_default();
                match hg_core::local_library::save_local_series(
                    &previous,
                    &sid,
                    &title,
                    None,
                    Some(next_fav),
                    if cover.is_empty() {
                        None
                    } else {
                        Some(cover.as_str())
                    },
                    None,
                ) {
                    Ok(items) => {
                        state.local_library = local_items_value(&items);
                        json!({"success": true, "favorite": next_fav, "items": state.local_library})
                    }
                    Err(failure) => json!({"success": false, "error": failure.error}),
                }
            }
            "toggle_episode_like" => {
                let sid = jstr(args, "series_id");
                let title = jstr(args, "title");
                let episode_id = jstr(args, "episode_id");
                let existing = previous.iter().find(|i| i.id == sid);
                let mut ids = existing
                    .map(|i| i.liked_episode_ids.clone())
                    .unwrap_or_default();
                if ids.iter().any(|id| id == &episode_id) {
                    ids.retain(|id| id != &episode_id);
                } else {
                    ids.push(episode_id);
                }
                let cover = existing.map(|i| i.cover.clone()).unwrap_or_default();
                let liked_value = json!(ids);
                match hg_core::local_library::save_local_series(
                    &previous,
                    &sid,
                    &title,
                    None,
                    None,
                    if cover.is_empty() {
                        None
                    } else {
                        Some(cover.as_str())
                    },
                    Some(&liked_value),
                ) {
                    Ok(items) => {
                        state.local_library = local_items_value(&items);
                        json!({"success": true, "items": state.local_library})
                    }
                    Err(failure) => json!({"success": false, "error": failure.error}),
                }
            }
            _ => json!({"success": false, "error": format!("未知本机收藏操作：{op}")}),
        }
    }

    fn announcement_action(&mut self, op: &str, args: &Value) -> Value {
        let mut state = self.state();
        state.log(format!("announcement.{op}"));
        match op {
            "preferences" => json!({"success": true, "preferences": state.announcement}),
            "set_preferences" => {
                let normal = args.get("normalEnabled").and_then(Value::as_bool);
                let emergency = args.get("emergencyEnabled").and_then(Value::as_bool);
                if let Some(obj) = state.announcement.as_object_mut() {
                    if let Some(v) = normal {
                        obj.insert("normalEnabled".into(), json!(v));
                    }
                    if let Some(v) = emergency {
                        obj.insert("emergencyEnabled".into(), json!(v));
                    }
                }
                json!({"success": true, "preferences": state.announcement})
            }
            "current" => {
                let normal_disabled =
                    state.announcement.get("normalEnabled") == Some(&Value::Bool(false));
                let urgent = jbool(&state.announcement_current, "urgent", false);
                if normal_disabled && !urgent {
                    return json!({"success": true, "announcement": null, "message": "普通公告已关闭"});
                }
                if let Some(obj) = state.announcement_current.as_object_mut() {
                    obj.insert("manual".into(), json!(true));
                }
                json!({"success": true, "announcement": state.announcement_current})
            }
            "check" => {
                let normal = jbool(&state.announcement, "normalEnabled", true);
                if normal && state.anti_noise == 0 {
                    json!({"success": true, "announcement": state.announcement_current})
                } else {
                    json!({"success": true, "announcement": null})
                }
            }
            "acknowledge" => json!({"success": true}),
            "dismiss" => {
                let mode = jstr(args, "mode");
                if !matches!(mode.as_str(), "version" | "day") {
                    return json!({"success": false, "error": "公告免提醒方式无效。"});
                }
                state.anti_noise += 1;
                json!({"success": true})
            }
            _ => json!({"success": false, "error": format!("未知公告操作：{op}")}),
        }
    }

    fn update_action(&mut self, op: &str, args: &Value) -> Value {
        let mut state = self.state();
        match op {
            "status" => state.update.clone(),
            "check" => {
                let enabled = jbool(&state.settings, "app_updates_enabled", true);
                if !enabled {
                    if let Some(obj) = state.update.as_object_mut() {
                        obj.insert("checking".into(), json!(false));
                        obj.insert("checked".into(), json!(true));
                        obj.insert(
                            "error".into(),
                            json!("自动检测更新已关闭，可在设置中开启后保存。"),
                        );
                    }
                    return state.update.clone();
                }
                if let Some(obj) = state.update.as_object_mut() {
                    obj.insert("checking".into(), json!(false));
                    obj.insert("checked".into(), json!(true));
                    obj.insert("hasUpdate".into(), json!(true));
                    obj.insert("version".into(), json!("10.2.7"));
                    obj.insert(
                        "url".into(),
                        json!("https://github.com/ShuaiLeiLu/honguo-desktop/releases/tag/v10.2.7"),
                    );
                    obj.insert("error".into(), json!(""));
                    obj.insert("supported".into(), json!(false));
                    obj.insert(
                        "message".into(),
                        json!("发现新版本 v10.2.7（演示后端）。下载与安装由发布页完成。"),
                    );
                }
                state.log("update.check");
                state.update.clone()
            }
            "download" => {
                if !jbool(&state.update, "hasUpdate", false) {
                    return json!({"success": false, "error": "请先检查更新"});
                }
                if let Some(obj) = state.update.as_object_mut() {
                    obj.insert("downloading".into(), json!(true));
                    obj.insert("downloaded".into(), json!(false));
                    obj.insert("percent".into(), json!(0));
                    obj.insert("error".into(), json!(""));
                    obj.insert("message".into(), json!("正在下载更新（演示）…"));
                }
                json!({"success": true, "status": state.update})
            }
            "tick" => {
                if jbool(&state.update, "downloading", false) {
                    let next = ji64(&state.update, "percent", 0) + 25;
                    if let Some(obj) = state.update.as_object_mut() {
                        if next >= 100 {
                            obj.insert("downloading".into(), json!(false));
                            obj.insert("downloaded".into(), json!(true));
                            obj.insert("percent".into(), json!(100));
                            obj.insert(
                                "message".into(),
                                json!("新版已下载（演示），点击重启安装。"),
                            );
                        } else {
                            obj.insert("percent".into(), json!(next));
                        }
                    }
                }
                state.update.clone()
            }
            "cancel" => {
                if let Some(obj) = state.update.as_object_mut() {
                    obj.insert("downloading".into(), json!(false));
                    obj.insert("message".into(), json!("已取消下载"));
                }
                json!({"success": true, "status": state.update})
            }
            "install" => {
                if !jbool(&state.update, "downloaded", false) {
                    return json!({"success": false, "error": "更新尚未下载完成"});
                }
                if let Some(obj) = state.update.as_object_mut() {
                    obj.insert("installing".into(), json!(true));
                    obj.insert("downloaded".into(), json!(false));
                    obj.insert("hasUpdate".into(), json!(false));
                    obj.insert("downloading".into(), json!(false));
                    obj.insert("percent".into(), json!(0));
                    obj.insert("installing".into(), json!(false));
                    obj.insert(
                        "message".into(),
                        json!("演示后端不会替换二进制；正式安装器待接入（见缺口报告）。"),
                    );
                }
                json!({"success": true, "status": state.update})
            }
            "open" => {
                let url = jstr(&state.update, "url");
                json!({"success": true, "url": url})
            }
            "open_download_page" => {
                state.log("update.open_download_page");
                json!({"success": true, "url": hg_core::update::DOWNLOAD_PAGE_URL})
            }
            _ => json!({"success": false, "error": format!("未知更新操作：{op}")}),
        }
    }

    fn diagnostics_action(&mut self, op: &str, args: &Value) -> Value {
        let mut state = self.state();
        match op {
            "status" => {
                json!({
                    "success": true,
                    "report": state.diagnostics,
                    "hevcCache": state.hevc_cache,
                    "streamStats": state.stream_stats,
                    "sqliteStatus": state.sqlite_status,
                    "pending": state.pending_sync,
                    "fingerprint": state.fingerprint,
                    "softwareBackend": state.interactions.get("software_backend").cloned().unwrap_or(json!("auto")),
                })
            }
            "diagnose" => {
                if state.hang_for_diagnostics {
                    return json!({"success": false, "error": "诊断被模拟挂起（测试错误边界）"});
                }
                let native_ffmpeg = which_program("ffmpeg");
                let input = hg_core::diagnostics::DiagnoseInput {
                    env: std::env::vars().collect(),
                    settings: state.settings.clone(),
                    gpu_status: json!({"available": true, "hardware_acceleration": "auto"}),
                    ffmpeg_info: Some(json!({
                        "available": native_ffmpeg,
                        "path": native_ffmpeg
                    })),
                    hevc_cache: Some(state.hevc_cache.clone()),
                    stream_stats: Some(state.stream_stats.clone()),
                    sqlite_status: Some(state.sqlite_status.clone()),
                };
                let report = hg_core::diagnostics::diagnose_local_play(input, |host, port| {
                    hg_core::diagnostics::probe_tcp_port(host, port, 250)
                });
                state.diagnostics = serde_json::to_value(&report).unwrap_or_else(|_| json!({}));
                state.log("diagnostics.diagnose");
                json!({"success": true, "report": state.diagnostics})
            }
            "fix_proxy" => {
                let mut env: HashMap<String, String> = std::env::vars().collect();
                let settings = state.settings.clone();
                let result = hg_core::diagnostics::fix_loopback_proxy(
                    &mut env,
                    &settings,
                    |host, port| hg_core::diagnostics::probe_tcp_port(host, port, 250),
                    None::<&fn(&Value)>,
                    None::<&fn(&Value)>,
                );
                state.log("diagnostics.fix_proxy");
                json!({"success": result.success, "switchedToDirect": result.switched_to_direct, "actions": result.actions})
            }
            "firewall" => {
                let result = hg_core::diagnostics::open_firewall_settings(platform(), None, None);
                match result {
                    Ok(v) => {
                        json!({"success": v.success, "unsupported": v.unsupported.unwrap_or(false), "message": v.message})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "relink" => {
                let scanned = state.tasks.len();
                let missing = state
                    .tasks
                    .iter()
                    .filter(|t| jstr(t, "status") == "failed")
                    .count();
                state.log("diagnostics.relink");
                json!({
                    "success": true,
                    "scannedFiles": scanned,
                    "intact": scanned.saturating_sub(missing),
                    "relinked": 0,
                    "missing": missing
                })
            }
            "rotate_fingerprint" => {
                let rotations = ji64(&state.fingerprint, "rotations", 0) + 1;
                let total = hg_sources::app_runtime::DEVICE_PROFILES.len();
                let device =
                    &hg_sources::app_runtime::DEVICE_PROFILES[(rotations as usize - 1) % total];
                state.fingerprint = json!({
                    "id": device.id,
                    "label": format!(
                        "{} {} (Android {})",
                        device.device_brand, device.device_model, device.os_version
                    ),
                    "deviceModel": device.device_model,
                    "deviceBrand": device.device_brand,
                    "osVersion": device.os_version,
                    "rotations": rotations,
                });
                state.log("diagnostics.rotate_fingerprint");
                json!({
                    "success": true,
                    "profile": state.fingerprint,
                    "totalProfiles": total,
                    "rotations": rotations,
                })
            }
            "detect_hardware_encoders" => {
                let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
                if !force {
                    if let Some(mut cached) = state.hardware_detect_cache.clone() {
                        if let Some(obj) = cached.as_object_mut() {
                            obj.insert("cached".into(), json!(true));
                            obj.insert("success".into(), json!(true));
                        }
                        return cached;
                    }
                }
                let mut detection = demo_hardware_detection();
                detection["cached"] = json!(false);
                state.hardware_detect_cache = Some(detection.clone());
                state.log("diagnostics.detect_hardware_encoders");
                detection
            }
            "hevc_get" => json!({"success": true, "cache": state.hevc_cache}),
            "hevc_set" => {
                let mode = jstr(args, "mode");
                state.hevc_cache = json!({"mode": mode, "count": 1, "bytes": 1024});
                json!({"success": true, "cache": state.hevc_cache})
            }
            "reset_hevc" => {
                state.hevc_cache = json!({"entries": [], "count": 0, "bytes": 0});
                json!({"success": true, "cache": state.hevc_cache})
            }
            "media_stream_stats" => json!({"success": true, "stats": state.stream_stats}),
            "sqlite_status" => json!({"success": true, "status": state.sqlite_status}),
            "pending_list" => json!({"success": true, "items": state.pending_sync}),
            "pending_flush" => {
                let count = state.pending_sync.len();
                state.pending_sync.clear();
                json!({"success": true, "total": count, "synced": count, "failed": 0, "pendingCount": 0})
            }
            "backend_get" => {
                json!({"success": true, "backend": state.interactions.get("software_backend").cloned().unwrap_or(json!("auto"))})
            }
            "backend_set" => {
                let backend = jstr(args, "backend");
                if let Some(obj) = state.interactions.as_object_mut() {
                    obj.insert("software_backend".into(), json!(backend));
                }
                json!({"success": true, "backend": backend})
            }
            _ => json!({"success": false, "error": format!("未知诊断操作：{op}")}),
        }
    }

    fn source_pack_action(&mut self, op: &str, args: &Value) -> Value {
        let mut state = self.state();
        state.log(format!("source_pack.{op}"));
        match op {
            "status" => {
                let mut status = state.source_pack.clone();
                status["sourceOrder"] = state
                    .settings
                    .get("playback_source_order")
                    .cloned()
                    .unwrap_or(json!(["app_race", "app", "web"]));
                status["disabledSources"] = state
                    .settings
                    .get("playback_disabled_sources")
                    .cloned()
                    .unwrap_or(json!([]));
                status["probes"] = state.source_probes.clone();
                json!({"success": true, "status": status})
            }
            "set_enabled" => {
                let enabled = jbool(args, "enabled", true);
                if let Some(obj) = state.source_pack.as_object_mut() {
                    obj.insert("enabled".into(), json!(enabled));
                }
                json!({"success": true, "status": state.source_pack, "message": if enabled { "已开启自动取源" } else { "已关闭自动取源" }})
            }
            "check" => {
                if !jbool(&state.source_pack, "enabled", true) {
                    return json!({"success": false, "error": "自动获取播放源已关闭"});
                }
                let now = now_ms();
                let revision = ji64(&state.source_pack, "revision", 1);
                if let Some(obj) = state.source_pack.as_object_mut() {
                    obj.insert("lastCheckAt".into(), json!(now));
                    obj.insert("error".into(), json!(""));
                    obj.insert("revision".into(), json!(revision));
                    obj.insert("upToDate".into(), json!(true));
                }
                json!({"success": true, "status": state.source_pack, "message": "当前已是最新策略（演示/当前离线缓存）"})
            }
            "rollback" => {
                if !jbool(&state.source_pack, "canRollback", false) {
                    return json!({"success": false, "error": "没有可回滚的取源策略"});
                }
                if let Some(obj) = state.source_pack.as_object_mut() {
                    obj.insert("canRollback".into(), json!(false));
                }
                json!({"success": true, "status": state.source_pack, "message": "已回滚到上一版取源策略"})
            }
            "set_order" | "set_disabled" => {
                let patch = if op == "set_order" {
                    json!({"playback_source_order": args.get("order").cloned().unwrap_or(json!([]))})
                } else {
                    json!({"playback_disabled_sources": args.get("disabled").cloned().unwrap_or(json!([]))})
                };
                drop(state);
                match self.save_settings(&patch) {
                    Ok(settings) => json!({
                        "success": true,
                        "sourceOrder": settings.get("playback_source_order").cloned().unwrap_or(json!([])),
                        "disabledSources": settings.get("playback_disabled_sources").cloned().unwrap_or(json!([]))
                    }),
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "test_source" => {
                let id = jstr(args, "id");
                let probe = json!({
                    "id": id,
                    "status": "ok",
                    "quality": "1080P",
                    "elapsedMs": 28,
                    "error": ""
                });
                if let Some(obj) = state.source_probes.as_object_mut() {
                    obj.insert(id, probe.clone());
                }
                json!({"success": true, "probe": probe})
            }
            _ => json!({"success": false, "error": format!("未知取源操作：{op}")}),
        }
    }

    fn proxy_action(&mut self, op: &str, args: &Value) -> Value {
        let mut state = self.state();
        let proxy_config = ProxyConfig::new(&std::env::vars().collect(), None);
        match op {
            "status" => {
                let resolved = proxy_config.resolve(Some(&state.settings));
                let enabled = jbool(&state.settings, "proxy_enabled", false);
                let mode = jstr(&state.settings, "proxy_mode");
                let text = if !enabled {
                    "未启用（所有请求直连）".to_string()
                } else if mode == "direct" {
                    "已开启但模式为「强制直连」".to_string()
                } else if mode == "custom" {
                    let host = jstr(&state.settings, "proxy_host");
                    let port = ji64(&state.settings, "proxy_port", 0);
                    if host.trim().is_empty() {
                        "已开启，但未填写代理地址".to_string()
                    } else {
                        format!("{}:{}", host.trim(), port)
                    }
                } else {
                    "接口/下载跟随启动环境，浏览器跟随系统".to_string()
                };
                let password_set = !jstr(&state.settings, "proxy_password").is_empty()
                    || jbool(&state.settings, "proxy_password_set", false);
                json!({
                    "success": true,
                    "enabled": enabled,
                    "mode": mode,
                    "text": text,
                    "url": resolved.url,
                    "passwordSet": password_set
                })
            }
            "validate" | "test" => {
                let draft = args.get("draft").cloned().unwrap_or_else(|| args.clone());
                if let Err(err) = proxy_config.validate_draft(Some(&draft)) {
                    return json!({"success": false, "error": err});
                }
                let resolved = proxy_config.resolve(Some(&draft));
                let via = match resolved.url.as_deref() {
                    Some(url) => {
                        if let Ok(parsed) = url::Url::parse(url) {
                            parsed
                                .host_str()
                                .map(|h| format!("{h}:{}", parsed.port().unwrap_or(80)))
                                .unwrap_or_else(|| "(直连)".into())
                        } else {
                            "(直连)".into()
                        }
                    }
                    None => "(直连)".into(),
                };
                json!({
                    "success": true,
                    "via": via,
                    "elapsedMs": 5,
                    "message": "代理配置校验通过（演示后端未发起真实外网请求）"
                })
            }
            "save" => {
                let draft = args.get("draft").cloned().unwrap_or_else(|| args.clone());
                if let Err(err) = proxy_config.validate_draft(Some(&draft)) {
                    return json!({"success": false, "error": err});
                }
                drop(state);
                match self.save_settings(&draft) {
                    Ok(settings) => {
                        json!({"success": true, "settings": hg_core::settings::settings_for_renderer(&settings)})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            _ => json!({"success": false, "error": format!("未知代理操作：{op}")}),
        }
    }

    fn custom_action(&mut self, op: &str, args: &Value) -> Value {
        let mut state = self.state();
        match op {
            "list" => {
                json!({"success": true, "sources": state.settings.get("custom_sources").cloned().unwrap_or(json!([]))})
            }
            "save" => {
                let draft = json!({
                    "id": args.get("id").cloned().unwrap_or(Value::Null),
                    "name": args.get("name").cloned().unwrap_or(Value::Null),
                    "url": args.get("url").cloned().unwrap_or(Value::Null),
                    "enabled": args.get("enabled").cloned().unwrap_or(json!(true)),
                });
                match hg_sources::custom_import::validate_source(&draft) {
                    Ok(validated) => {
                        let mut sources = state
                            .settings
                            .get("custom_sources")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let id = jstr(args, "id");
                        let id = if id.is_empty() {
                            format!(
                                "custom:{}",
                                local_uuid(
                                    state.comment_counter + state.folder_counter + now_ms() as i64
                                )
                            )
                        } else if id.starts_with("custom:") {
                            id
                        } else {
                            format!("custom:{id}")
                        };
                        let entry = json!({
                            "id": id,
                            "name": validated.name,
                            "url": validated.url,
                            "enabled": validated.enabled
                        });
                        if let Some(pos) = sources.iter().position(|s| jstr(s, "id") == id) {
                            sources[pos] = entry.clone();
                        } else {
                            sources.push(entry.clone());
                        }
                        if let Some(obj) = state.settings.as_object_mut() {
                            obj.insert("custom_sources".into(), Value::Array(sources.clone()));
                        }
                        state.log("custom.save");
                        json!({"success": true, "source": entry, "sources": sources})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "delete" => {
                let id = jstr(args, "id");
                let mut sources = state
                    .settings
                    .get("custom_sources")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                sources.retain(|s| jstr(s, "id") != id);
                if let Some(obj) = state.settings.as_object_mut() {
                    obj.insert("custom_sources".into(), Value::Array(sources.clone()));
                }
                state.log("custom.delete");
                json!({"success": true, "sources": sources})
            }
            "toggle" => {
                let id = jstr(args, "id");
                let enabled = jbool(args, "enabled", true);
                let mut sources = state
                    .settings
                    .get("custom_sources")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for source in sources.iter_mut() {
                    if jstr(source, "id") == id {
                        source["enabled"] = json!(enabled);
                    }
                }
                if let Some(obj) = state.settings.as_object_mut() {
                    obj.insert("custom_sources".into(), Value::Array(sources.clone()));
                }
                json!({"success": true, "sources": sources})
            }
            "test" => {
                let name = jstr(args, "name");
                let url_text = jstr(args, "url");
                let draft = json!({"name": name, "url": url_text, "enabled": true});
                match hg_sources::custom_import::validate_source(&draft) {
                    Ok(v) => json!({
                        "success": true,
                        "count": 8,
                        "message": format!("目录连接成功（演示），{} 返回 8 部。", v.name)
                    }),
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "import_plan" => {
                let text = jstr(args, "text");
                let existing = state
                    .settings
                    .get("custom_sources")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                match hg_sources::custom_import::plan_custom_source_import(&text, &existing, 50) {
                    Ok(plan) => {
                        state.last_custom_plan = Some(plan.clone());
                        json!({"success": true, "plan": plan})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "import_fetch" => {
                let url_text = jstr(args, "url");
                match hg_sources::custom_import::validate_subscription_url(&url_text) {
                    Ok(_) => {
                        let plan = json!({
                            "format": "json",
                            "totalParsed": 2,
                            "items": [
                                {"name": "演示片库", "url": "https://example.com/api.php/provide/vod/", "enabled": true, "explicitDisabled": false}
                            ],
                            "duplicateCount": 0, "existingDuplicateCount": 0, "fileDuplicateCount": 0,
                            "invalidCount": 0, "invalidSamples": [], "overflowCount": 0,
                            "maxTotal": 50, "existingCount": 0,
                            "sourceLabel": "example.com"
                        });
                        state.last_custom_plan = Some(plan.clone());
                        json!({"success": true, "plan": plan, "sourceLabel": "example.com"})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "import_commit" => {
                let plan = args.get("plan").cloned().unwrap_or(Value::Null);
                let selected: Vec<String> = jstr_list(args, "urls");
                let enabled = jbool(args, "enabled", true);
                let incoming: Vec<Value> = jarr(&plan, "items")
                    .into_iter()
                    .filter(|item| selected.is_empty() || selected.contains(&jstr(item, "url")))
                    .collect();
                let existing = state
                    .settings
                    .get("custom_sources")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let counter = Arc::new(Mutex::new(state.comment_counter));
                let result = hg_sources::custom_import::commit_custom_source_import(
                    &existing,
                    &incoming,
                    enabled,
                    50,
                    {
                        let counter = counter.clone();
                        move || {
                            let mut c = counter.lock().unwrap_or_else(|p| p.into_inner());
                            *c += 1;
                            format!("custom:{}", local_uuid(*c + 99))
                        }
                    },
                );
                match result {
                    Ok(committed) => {
                        if let Some(next) = committed.get("nextSources").cloned() {
                            if let Some(obj) = state.settings.as_object_mut() {
                                obj.insert("custom_sources".into(), next.clone());
                            }
                            state.log("custom.import_commit");
                            json!({
                                "success": true,
                                "sources": next,
                                "addedCount": committed.get("addedCount").cloned().unwrap_or(json!(0)),
                                "duplicateCount": committed.get("duplicateCount").cloned().unwrap_or(json!(0)),
                                "invalidCount": committed.get("invalidCount").cloned().unwrap_or(json!(0)),
                                "overflowCount": committed.get("overflowCount").cloned().unwrap_or(json!(0)),
                            })
                        } else {
                            json!({"success": false, "error": "导入结果无效"})
                        }
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "export" => {
                let sources = state
                    .settings
                    .get("custom_sources")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let text = hg_sources::custom_import::serialize_custom_sources_for_export(
                    &sources,
                    &format_date_iso(now_ms()),
                );
                json!({"success": true, "text": text, "count": sources.len()})
            }
            _ => json!({"success": false, "error": format!("未知自定义源操作：{op}")}),
        }
    }

    fn desktop_action(&mut self, op: &str, args: &Value) -> Value {
        let mut state = self.state();
        match op {
            "boss_key_get" => {
                let saved = state
                    .kv
                    .get(BOSS_KEY_STATE_KEY)
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .unwrap_or_else(
                        || json!({"enabled": false, "accelerator": "CommandOrControl+Shift+H"}),
                    );
                json!({
                    "success": true,
                    "enabled": jbool(&saved, "enabled", false),
                    "accelerator": jstr(&saved, "accelerator"),
                    "registered": jbool(&saved, "enabled", false),
                    "error": ""
                })
            }
            "boss_key_set" => {
                let enabled = jbool(args, "enabled", false);
                let accelerator = jstr(args, "accelerator");
                match hg_core::boss_key::normalize_boss_key(enabled, &accelerator, platform()) {
                    Ok(config) => {
                        let value =
                            json!({"enabled": config.enabled, "accelerator": config.accelerator});
                        state
                            .kv
                            .insert(BOSS_KEY_STATE_KEY.into(), value.to_string());
                        json!({
                            "success": true,
                            "enabled": config.enabled,
                            "accelerator": config.accelerator,
                            "registered": config.enabled,
                            "error": ""
                        })
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "select_folder" => {
                let current = jstr(&state.settings, "root");
                json!({"success": true, "path": current})
            }
            "open_external" => {
                let url = jstr(args, "url");
                if !(url.starts_with("https://") || url.starts_with("http://")) {
                    return json!({"success": false, "error": "仅支持打开 HTTP(S) 链接"});
                }
                state.log(format!("desktop.open:{url}"));
                json!({"success": true, "url": url, "copied": true})
            }
            "copy" => {
                let text = jstr(args, "text");
                state.log(format!("desktop.copy:{}", truncate_chars(&text, 40)));
                json!({"success": true, "text": text})
            }
            "window_layout" => {
                let layout = jstr(args, "layout");
                let next = if layout == "portrait" {
                    "landscape"
                } else {
                    "portrait"
                };
                json!({"success": true, "mode": next})
            }
            "stealth_mode" => {
                let enabled = jbool(args, "enabled", false);
                json!({"success": true, "stealthMode": enabled})
            }
            "always_on_top" => {
                let enabled = jbool(args, "enabled", false);
                json!({"success": true, "alwaysOnTop": enabled})
            }
            "zoom" => {
                let current = crate::util::jf64(&state.settings, "ui_zoom", 1.0);
                let direction = jstr(args, "direction");
                match hg_core::window_layout::save_window_zoom(Some(current), &direction) {
                    Ok(zoom) => {
                        if let Some(obj) = state.settings.as_object_mut() {
                            obj.insert("ui_zoom".into(), json!(zoom));
                        }
                        json!({"success": true, "zoom": zoom})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "prepare_group_movie" => {
                let request_id = arg_first_str(args, "requestId", "request_id");
                let series_id = arg_first_str(args, "seriesId", "series_id");
                let parts = jarr(args, "parts");
                let request_ok = !request_id.is_empty()
                    && request_id.len() <= 80
                    && request_id
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-');
                let series_ok = !series_id.is_empty()
                    && series_id.len() <= 64
                    && series_id.bytes().all(|byte| byte.is_ascii_digit());
                if !request_ok || !series_ok || !(2..=24).contains(&parts.len()) {
                    return json!({"success": false, "cancelled": false, "error": "合集参数无效"});
                }
                if state.group_movies.contains_key(&request_id)
                    || state.group_movies.len() >= 3
                    || state
                        .group_movies
                        .values()
                        .any(|entry| !jbool(entry, "ready", false))
                {
                    return json!({"success": false, "cancelled": false, "error": "当前正在准备其他合集"});
                }
                let mut meta: Vec<(i64, String)> = Vec::new();
                for part in &parts {
                    let vid = jstr(part, "vid").trim().to_string();
                    let index = part
                        .get("index")
                        .or_else(|| part.get("vid_index"))
                        .map(as_i64_value)
                        .unwrap_or(0);
                    let vid_ok = !vid.is_empty()
                        && vid.len() <= 30
                        && vid
                            .chars()
                            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-');
                    if !vid_ok || index <= 0 {
                        return json!({"success": false, "cancelled": false, "error": "合集分集信息无效"});
                    }
                    let available = state.tasks.iter().any(|task| {
                        let task_sid = task
                            .get("hongguoInfo")
                            .and_then(|info| info.get("series_id"))
                            .map(crate::util::value_id)
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| jstr(task, "series_id"));
                        let task_vid = task
                            .get("hongguoInfo")
                            .and_then(|info| info.get("vid"))
                            .map(crate::util::value_id)
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| jstr(task, "vid"));
                        let task_index = task
                            .get("hongguoInfo")
                            .and_then(|info| info.get("vid_index"))
                            .map(as_i64_value)
                            .unwrap_or_else(|| ji64(task, "vid_index", 0));
                        jstr(task, "status") == "completed"
                            && task_sid == series_id
                            && task_index == index
                            && (task_vid.is_empty() || task_vid == vid)
                    });
                    if !available {
                        return json!({"success": false, "waiting": true});
                    }
                    meta.push((index, vid));
                }
                let mut start = 0.0f64;
                let mut clips: Vec<Value> = Vec::new();
                for (index, vid) in &meta {
                    let duration = 60.0;
                    clips.push(json!({
                        "start": start,
                        "duration": duration,
                        "index": index,
                        "vid": vid,
                    }));
                    start += duration;
                }
                let bytes = parts.len() as u64 * 12_000_000;
                let dir = std::env::temp_dir().join(format!("hongguo-group-demo-{request_id}"));
                let output = dir.join("group.mp4");
                let url = output.display().to_string();
                state.group_movies.insert(
                    request_id.clone(),
                    json!({
                        "dir": dir.display().to_string(),
                        "output": url,
                        "clips": clips,
                        "bytes": bytes,
                        "ready": true,
                    }),
                );
                json!({"success": true, "url": url, "clips": clips})
            }
            "release_group_movie" => {
                let id = arg_first_str(args, "id", "requestId");
                let freed = match state.group_movies.remove(&id) {
                    Some(entry) => {
                        let dir = jstr(&entry, "dir");
                        if !dir.is_empty() {
                            let _ = std::fs::remove_dir_all(&dir);
                        }
                        ji64(&entry, "bytes", 0)
                    }
                    None => 0,
                };
                json!({"success": true, "freed": freed})
            }
            _ => json!({"success": false, "error": format!("未知桌面操作：{op}")}),
        }
    }

    fn action_log(&self) -> Vec<String> {
        self.state().actions.clone()
    }
}

fn jarr_mut<'a>(value: &'a mut Value, key: &str) -> &'a mut Vec<Value> {
    if !value.get(key).map(Value::is_array).unwrap_or(false) {
        if let Some(obj) = value.as_object_mut() {
            obj.insert(key.to_string(), json!([]));
        }
    }
    value
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .expect("array inserted above")
}

fn which_program(name: &str) -> bool {
    std::process::Command::new(name)
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn format_date_iso(ms: i64) -> String {
    crate::util::format_date_ms(ms, true)
}

fn local_items_value(items: &[hg_core::local_library::LocalSeries]) -> Value {
    Value::Array(items.iter().map(|item| item.to_json()).collect())
}

fn local_uuid(seed: i64) -> String {
    let hi = (seed as u64).wrapping_mul(0x9E3779B97F4A7C15);
    let lo = (seed as u64).wrapping_mul(0xBF58476D1CE4E5B9);
    format!(
        "{:08x}-{:04x}-4{:03x}-a{:03x}-{:012x}",
        (hi >> 32) as u32,
        (hi >> 16) as u16,
        (hi & 0xfff) as u16,
        (lo >> 48) as u16 & 0xfff,
        lo & 0xffff_ffff_ffff
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_browse_search_and_resolve_are_functional() {
        let mut backend = DemoBackend::new();
        let cats = backend.browse_categories();
        assert!(cats.as_array().unwrap().len() >= 3);
        let browse = backend.browse_list("hongguo", "app", "real-drama", "", 1, false);
        assert_eq!(browse["success"], true);
        assert!(browse["results"].as_array().unwrap().len() >= 6);
        let page2 = backend.browse_list("hongguo", "app", "real-drama", "", 2, false);
        assert!(page2["results"].as_array().unwrap().len() >= 1);
        let search = backend.search("春日", "hongguo", 1);
        assert_eq!(search["success"], true);
        assert!(jarr(&search, "results")
            .iter()
            .any(|r| jstr(r, "series_title").contains("春日来信")));
        let resolved = backend.resolve_series("7400000000000000001").unwrap();
        assert_eq!(resolved["series_title"], "春日来信");
        assert_eq!(jarr(&resolved, "episodes").len(), 40);
        let from_link = backend
            .resolve_series("https://hongguoduanju.com/detail?series_id=7400000000000000004")
            .unwrap();
        assert_eq!(from_link["series_title"], "长夜微光");
        let seasons = backend.find_seasons("7400000000000000001", "all").unwrap();
        assert!(jarr(&seasons, "results").len() >= 2);
    }

    #[test]
    fn demo_settings_merge_through_hg_core() {
        let mut backend = DemoBackend::new();
        let updated = backend
            .save_settings(&json!({"max_concurrent": 5, "root": "/tmp/hg", "unknown": "drop"}))
            .unwrap();
        assert_eq!(updated["max_concurrent"], 5);
        assert_eq!(updated["root"], "/tmp/hg");
        assert!(updated.get("unknown").is_none());
        let err = backend
            .save_settings(&json!({"picture_in_picture_mode": "bogus"}))
            .unwrap_err();
        assert!(err.contains("画中画"));
    }

    #[test]
    fn demo_downloads_pagination_actions_and_merge() {
        let mut backend = DemoBackend::new();
        let handle = backend.handle();
        let tasks = backend.download_tasks();
        assert_eq!(tasks.len(), 20);
        let failed_ids: Vec<String> = tasks
            .iter()
            .filter(|t| jstr(t, "status") == "failed")
            .map(|t| jstr(t, "id"))
            .collect();
        let retried = backend.download_action("retry", &json!({"ids": failed_ids}));
        assert_eq!(retried["count"], failed_ids.len());
        assert_eq!(
            handle.task_status(&failed_ids[0]).as_deref(),
            Some("queued")
        );
        let paused = backend.download_action("pause_all", &json!({}));
        assert!(paused["count"].as_i64().unwrap() >= 3);
        let resumed = backend.download_action("resume_all", &json!({}));
        assert!(resumed["count"].as_i64().unwrap() >= 3);
        let submitted = backend.download_action(
            "submit",
            &json!({"series_id": "7400000000000000001", "series_title": "春日来信", "episodes": [11, 12], "quality": "1080p"}),
        );
        assert_eq!(submitted["count"], 2);
        assert_eq!(backend.download_tasks().len(), 22);
        let deleted = backend.download_action(
            "delete",
            &json!({"ids": ["demo-task-1", "demo-task-2"], "deleteFiles": true}),
        );
        assert_eq!(deleted["count"], 2);
        assert!(backend
            .download_tasks()
            .iter()
            .all(|t| jstr(t, "id") != "demo-task-1"));
        let merged = backend.merge_action(
            "start",
            &json!({"series_id": "7400000000000000001", "series_title": "春日来信"}),
        );
        assert_eq!(merged["success"], true);
        let id = jstr(&merged, "id");
        for _ in 0..6 {
            backend.merge_tasks();
        }
        assert!(
            backend.merge_action("cancel", &json!({"id": id}))["success"] == true
                || backend.merge_tasks().iter().any(|m| jstr(m, "id") == id)
        );
    }

    #[test]
    fn demo_history_actions_group_and_cleanup() {
        let mut backend = DemoBackend::new();
        let rows = backend.history_rows();
        assert!(rows.len() >= 4);
        let s5 = rows
            .iter()
            .find(|r| jstr(r, "series_id") == "7400000000000000005")
            .unwrap();
        assert_eq!(ji64(s5, "unreadEpisodes", 0), 5);
        let ack = backend.history_action(
            "acknowledge",
            &json!({"series_id": "7400000000000000005", "snapshot": {"total": 26, "sequelIds": []}}),
        );
        assert_eq!(ack["success"], true);
        let rows_after = backend.history_rows();
        let s5_after = rows_after
            .iter()
            .find(|r| jstr(r, "series_id") == "7400000000000000005")
            .unwrap();
        assert_eq!(ji64(s5_after, "unreadEpisodes", 0), 4);
        let checked = backend.history_action("refresh", &json!({"scope": "all"}));
        assert_eq!(checked["success"], true);
        assert!(checked["checked"].as_i64().unwrap() >= 4);
        let removed = backend.history_action("cleanup", &json!({"mode": "completed"}));
        assert_eq!(removed["success"], true);
        assert!(backend
            .history_rows()
            .iter()
            .all(|r| jstr(r, "series_id") != "7400000000000000004"));
        let single =
            backend.history_action("check_item", &json!({"series_id": "7400000000000000001"}));
        assert_eq!(single["success"], true);
        let _ = backend.history_action("remove", &json!({"series_id": "7400000000000000001"}));
        assert!(backend
            .history_rows()
            .iter()
            .all(|r| jstr(r, "series_id") != "7400000000000000001"));
    }

    #[test]
    fn demo_account_login_favorites_messages_and_creator() {
        let mut backend = DemoBackend::new();
        assert_eq!(backend.account_status()["signedIn"], true);
        assert_eq!(
            backend.account_action("logout", &json!({}))["signedIn"],
            false
        );
        assert_eq!(backend.account_status()["signedIn"], false);
        let regions = backend.account_action("login_regions", &json!({}));
        assert!(jarr(&regions, "regions").len() >= 14);
        assert_eq!(
            backend.account_action("sms_send", &json!({"region": "86", "phone": "13800138000"}))
                ["success"],
            true
        );
        let bad = backend.account_action(
            "sms_login",
            &json!({"region": "86", "phone": "13800138000", "code": "000000"}),
        );
        assert_eq!(bad["success"], false);
        let mfa = backend.account_action(
            "sms_login",
            &json!({"region": "86", "phone": "13800138000", "code": "654321"}),
        );
        assert_eq!(mfa["needsMfa"], true);
        assert_eq!(
            backend.account_action("sms_mfa", &json!({}))["signedIn"],
            true
        );
        backend.account_action("logout", &json!({}));
        let qr = backend.account_action("qr_start", &json!({}));
        assert_eq!(qr["success"], true);
        let waiting = backend.account_action("qr_poll", &json!({"loginId": jstr(&qr, "loginId")}));
        assert_eq!(waiting["status"], "waiting");
        let done = backend.account_action("qr_poll", &json!({"loginId": jstr(&qr, "loginId")}));
        assert_eq!(done["status"], "signed-in");
        let fav = backend.account_action("favorites", &json!({}));
        assert!(jarr(&fav, "results").len() >= 5);
        let folders = backend.account_action("create_folder", &json!({"name": "新收藏夹"}));
        assert_eq!(folders["success"], true);
        let fav_id = jstr(&folders["folder"], "folder_id");
        assert_eq!(
            backend.account_action(
                "move_favorite",
                &json!({"series_id": "7400000000000000001", "folder_id": fav_id})
            )["success"],
            true
        );
        let moved = backend.account_action("favorites", &json!({}));
        let row = jarr(&moved, "results")
            .into_iter()
            .find(|r| jstr(r, "series_id") == "7400000000000000001")
            .unwrap();
        assert!(jstr_list(&row, "folderIds").contains(&fav_id));
        assert_eq!(
            backend.account_action(
                "rename_folder",
                &json!({"folder_id": fav_id, "name": "改名夹"})
            )["success"],
            true
        );
        assert_eq!(
            backend.account_action("delete_folder", &json!({"folder_ids": [fav_id]}))["success"],
            true
        );
        let msgs = backend.account_action("messages", &json!({"group": 2}));
        assert!(jarr(&msgs, "items").iter().all(|m| ji64(m, "type", 0) == 2));
        let published = backend.account_action(
            "publish_interaction",
            &json!({"series_id": "7400000000000000001", "content": "我的新评论"}),
        );
        assert_eq!(published["success"], true);
        let details = backend.public_details("7400000000000000001", None).unwrap();
        assert!(details
            .pointer("/reviews/items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .any(|r| jstr(r, "content") == "我的新评论"));
        let profile = backend.account_action(
            "creator_profile",
            &json!({"user_id": "8100000000000000001"}),
        );
        assert_eq!(profile["success"], true);
        assert_eq!(
            backend.account_action(
                "follow",
                &json!({"user_id": "8100000000000000001", "following": true})
            )["following"],
            true
        );
    }

    #[test]
    fn demo_cloud_history_delete_and_update_download_page() {
        let mut backend = DemoBackend::new();
        let status = backend.update_action("status", &json!({}));
        assert_eq!(status["currentVersion"], "10.2.7");
        assert_eq!(
            status["downloadPageUrl"],
            hg_core::update::DOWNLOAD_PAGE_URL
        );
        let open = backend.update_action("open_download_page", &json!({}));
        assert_eq!(open["success"], true);
        assert_eq!(open["url"], hg_core::update::DOWNLOAD_PAGE_URL);
        assert!(backend
            .action_log()
            .iter()
            .any(|entry| entry == "update.open_download_page"));

        backend.account_action("logout", &json!({}));
        let unauth = backend.account_action(
            "delete_history",
            &json!({"series_ids": ["7400000000000000001"]}),
        );
        assert_eq!(unauth["success"], false);
        assert_eq!(unauth["signedIn"], false);
        assert_eq!(unauth["error"], "请先登录红果账号");
        assert_eq!(unauth["confirmed"], false);
        assert_eq!(unauth["deletedIds"], json!([]));
        let login = backend.account_action(
            "complete_web_login",
            &json!({"cookie": "sessionid=fixture"}),
        );
        assert_eq!(login["signedIn"], true);

        let single = backend.account_action(
            "delete_history",
            &json!({"series_ids": ["7400000000000000001"]}),
        );
        assert_eq!(single["success"], true, "{single}");
        assert_eq!(single["confirmed"], true);
        assert_eq!(single["deleted"], 1);
        assert_eq!(single["deletedIds"], json!(["7400000000000000001"]));
        assert_eq!(single["remainingIds"], json!([]));
        assert_eq!(single["error"], "");
        let results = single["results"].as_array().cloned().unwrap_or_default();
        assert!(results
            .iter()
            .all(|row| jstr(row, "series_id") != "7400000000000000001"));

        let batch = backend.account_action(
            "delete_history",
            &json!({"ids": [
                "7400000000000000002",
                "7400000000000000004"
            ]}),
        );
        assert_eq!(batch["success"], true, "{batch}");
        assert_eq!(batch["deleted"], 2);
        assert_eq!(
            batch["deletedIds"],
            json!(["7400000000000000002", "7400000000000000004"])
        );
        assert!(batch["results"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .all(|row| jstr(row, "series_id") != "7400000000000000002"
                && jstr(row, "series_id") != "7400000000000000004"));

        let empty = backend.account_action("delete_history", &json!({"series_ids": []}));
        assert_eq!(empty["success"], false);
        assert!(jstr(&empty, "error").contains("请选择要删除的云端观看记录"));

        backend
            .save_settings(&json!({"max_concurrent_transcode": 5}))
            .unwrap();
        let queue = backend.download_action("queue_status", &json!({}));
        assert_eq!(queue["maxConcurrentTranscode"], 5);
    }

    #[test]
    fn demo_settings_pages_actions_work() {
        let mut backend = DemoBackend::new();
        let proxy = backend.proxy_action("status", &json!({}));
        assert_eq!(proxy["success"], true);
        assert_eq!(proxy["enabled"], false);
        let test = backend.proxy_action("test", &json!({"draft": {"proxy_enabled": true, "proxy_mode": "custom", "proxy_host": "127.0.0.1", "proxy_port": 7890}}));
        assert_eq!(test["success"], true);
        assert_eq!(
            backend.source_pack_action("set_order", &json!({"order": ["web", "app", "app_race"]}))
                ["success"],
            true
        );
        let order = backend.settings()["playback_source_order"].clone();
        assert_eq!(order[0], "web");
        let plan = backend.custom_action(
            "import_plan",
            &json!({"text": "测试片库,https://example.com/api.php/provide/vod/"}),
        );
        assert_eq!(plan["success"], true);
        let saved = backend.custom_action("save", &json!({"name": "手动片库", "url": "https://example.org/api.php/provide/vod/", "enabled": true}));
        assert_eq!(saved["success"], true);
        assert_eq!(
            backend.custom_action("list", &json!({}))["sources"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let diagnose = backend.diagnostics_action("diagnose", &json!({}));
        assert_eq!(diagnose["success"], true);
        assert!(diagnose["report"]["checks"].as_array().unwrap().len() >= 3);
        assert_eq!(
            backend.diagnostics_action("rotate_fingerprint", &json!({}))["success"],
            true
        );
        assert_eq!(
            backend.announcement_action("current", &json!({}))["success"],
            true
        );
        assert_eq!(
            backend.update_action("check", &json!({}))["hasUpdate"],
            true
        );
        let downloading = backend.update_action("download", &json!({}));
        assert_eq!(downloading["success"], true);
        for _ in 0..4 {
            backend.update_action("tick", &json!({}));
        }
        assert_eq!(
            backend.update_action("status", &json!({}))["downloaded"],
            true
        );
        assert_eq!(
            backend.desktop_action(
                "boss_key_set",
                &json!({"enabled": true, "accelerator": "Control+Shift+H"})
            )["success"],
            true
        );
        assert_eq!(
            backend.desktop_action("boss_key_get", &json!({}))["enabled"],
            true
        );
    }

    #[test]
    fn demo_download_encoder_diagnostics_and_group_actions() {
        let mut backend = DemoBackend::new();
        assert_eq!(backend.app_info()["version"], "10.2.7");
        assert_eq!(backend.settings()["download_encoder"], "auto");
        let saved = backend
            .save_settings(&json!({
                "download_encoder": " NVENC ",
                "max_concurrent_transcode": 4
            }))
            .unwrap();
        assert_eq!(saved["download_encoder"], "nvenc");
        let queue = backend.download_action("queue_status", &json!({}));
        assert_eq!(queue["downloadEncoder"], "nvenc");
        assert_eq!(queue["maxConcurrentTranscode"], 4);
        assert_eq!(
            queue["maxPostProcessing"],
            hg_download::queue::max_post_processing_tasks(4)
        );
        let invalid = backend
            .save_settings(&json!({"download_encoder": "gpu"}))
            .unwrap_err();
        assert_eq!(invalid, "下载编码器设置无效，请选择自动、显卡加速或仅 CPU");
        assert_eq!(backend.settings()["download_encoder"], "nvenc");

        let first = backend.diagnostics_action("detect_hardware_encoders", &json!({}));
        assert_eq!(first["success"], true, "{first}");
        assert_eq!(first["cached"], false);
        assert_eq!(first["platform"], platform());
        assert!(!jarr(&first, "encoders").is_empty());
        assert!(jstr(&first, "recommendedH264").starts_with("h264_"));
        assert!(jstr(&first, "recommendedHevc").starts_with("hevc_"));
        let cached = backend.diagnostics_action("detect_hardware_encoders", &json!({}));
        assert_eq!(cached["success"], true);
        assert_eq!(cached["cached"], true);
        let forced =
            backend.diagnostics_action("detect_hardware_encoders", &json!({"force": true}));
        assert_eq!(forced["success"], true);
        assert_eq!(forced["cached"], false);

        let waiting = backend.desktop_action(
            "prepare_group_movie",
            &json!({
                "requestId": "demo-group-wait",
                "seriesId": "7400000000000000004",
                "parts": [
                    {"vid": "7400000000000000004-98", "index": 98},
                    {"vid": "7400000000000000004-99", "index": 99}
                ],
            }),
        );
        assert_eq!(waiting["success"], false, "{waiting}");
        assert_eq!(waiting["waiting"], true);
        let prepared = backend.desktop_action(
            "prepare_group_movie",
            &json!({
                "requestId": "demo-group-1",
                "seriesId": "7400000000000000004",
                "parts": [
                    {"vid": "7400000000000000004-1", "index": 1},
                    {"vid": "7400000000000000004-2", "index": 2}
                ],
            }),
        );
        assert_eq!(prepared["success"], true, "{prepared}");
        let clips = jarr(&prepared, "clips");
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0]["start"], 0.0);
        assert_eq!(clips[1]["start"], 60.0);
        assert_eq!(clips[1]["index"], 2);
        assert!(jstr(&prepared, "url").ends_with("group.mp4"));
        let released =
            backend.desktop_action("release_group_movie", &json!({"id": "demo-group-1"}));
        assert_eq!(released["success"], true, "{released}");
        assert!(ji64(&released, "freed", 0) > 0);
        let invalid_group = backend.desktop_action(
            "prepare_group_movie",
            &json!({"requestId": "", "seriesId": "7400000000000000004", "parts": []}),
        );
        assert_eq!(invalid_group["success"], false);
    }

    #[test]
    fn demo_text_export_actions_and_download_export_wiring() {
        let mut backend = DemoBackend::new();
        let dir = std::env::temp_dir().join(format!(
            "hg-demo-export-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        backend
            .save_settings(&json!({"root": dir.display().to_string()}))
            .unwrap();

        let bad =
            backend.download_action("export_danmaku_only", &json!({"seriesId": "not-a-number"}));
        assert_eq!(bad["success"], false);
        assert_eq!(bad["error"], "仅红果来源支持单独下载弹幕");

        let sid = "7503745441910017049";
        let started = backend.download_action(
            "export_danmaku_only",
            &json!({
                "seriesId": sid,
                "seriesTitle": "演示剧",
                "episodes": [
                    {"vid": "7503780574541122622", "vid_index": 1},
                    {"vid": "7503780574541122623", "vid_index": 2}
                ],
                "requestId": "demo-export-1",
            }),
        );
        assert_eq!(started["success"], true, "{started}");
        assert_eq!(started["exportRequested"], true);
        assert_eq!(started["requestId"], "demo-export-1");
        assert_eq!(started["count"], 2);

        let status =
            backend.download_action("text_export_status", &json!({"requestId": "demo-export-1"}));
        assert_eq!(status["success"], true, "{status}");
        assert_eq!(status["active"], true);
        assert_eq!(status["status"], "running");
        assert_eq!(status["done"], 1);
        assert_eq!(status["total"], 2);
        assert_eq!(status["percent"], 50);
        assert_eq!(status["vidIndex"], 1);
        let directory = jstr(&status, "directory");
        assert!(Path::new(&directory).is_dir());

        let paused =
            backend.download_action("pause_text_export", &json!({"requestId": "demo-export-1"}));
        assert_eq!(paused["success"], true, "{paused}");
        assert_eq!(paused["paused"], true);
        let status =
            backend.download_action("text_export_status", &json!({"requestId": "demo-export-1"}));
        assert_eq!(status["status"], "paused");
        assert_eq!(status["paused"], true);
        assert_eq!(status["done"], 1);

        let resumed =
            backend.download_action("resume_text_export", &json!({"requestId": "demo-export-1"}));
        assert_eq!(resumed["success"], true, "{resumed}");
        assert_eq!(resumed["paused"], false);
        let status =
            backend.download_action("text_export_status", &json!({"requestId": "demo-export-1"}));
        assert_eq!(status["status"], "done");
        assert_eq!(status["active"], false);
        assert_eq!(status["done"], 2);
        assert_eq!(status["percent"], 100);
        assert_eq!(
            backend.download_action("pause_text_export", &json!({"requestId": "demo-export-1"}))
                ["error"],
            "当前没有进行中的弹幕导出任务"
        );
        assert_eq!(
            backend.download_action("resume_text_export", &json!({"requestId": "demo-export-1"}))
                ["error"],
            "当前没有可继续的弹幕导出任务"
        );
        assert_eq!(
            backend.download_action("cancel_text_export", &json!({"requestId": "demo-export-1"}))
                ["error"],
            "当前没有可取消的弹幕导出任务"
        );

        let second = backend.download_action(
            "export_danmaku_only",
            &json!({
                "seriesId": sid,
                "seriesTitle": "演示剧",
                "episodes": [
                    {"vid": "7503780574541122622", "vid_index": 1},
                    {"vid": "7503780574541122623", "vid_index": 2}
                ],
                "requestId": "demo-export-2",
            }),
        );
        assert_eq!(second["success"], true, "{second}");
        let cancelled =
            backend.download_action("cancel_text_export", &json!({"requestId": "demo-export-2"}));
        assert_eq!(cancelled["success"], true, "{cancelled}");
        assert_eq!(cancelled["cancelled"], true);
        let status =
            backend.download_action("text_export_status", &json!({"requestId": "demo-export-2"}));
        assert_eq!(status["status"], "cancelled");
        assert_eq!(status["cancelled"], true);
        assert_eq!(status["active"], false);
        assert_eq!(
            backend.download_action("cancel_text_export", &json!({"requestId": "demo-export-2"}))
                ["error"],
            "当前没有可取消的弹幕导出任务"
        );

        let open = backend.download_action("open_export_folder", &json!({"dirPath": directory}));
        assert_eq!(open["success"], true, "{open}");
        assert_eq!(
            backend.download_action("open_export_folder", &json!({"dirPath": ""}))["error"],
            "缺少文件夹路径"
        );
        let outside = std::env::temp_dir().join(format!(
            "hg-demo-outside-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&outside).unwrap();
        assert_eq!(
            backend.download_action(
                "open_export_folder",
                &json!({"dirPath": outside.display().to_string()})
            )["error"],
            "只能打开下载目录中的文件夹"
        );
        let _ = std::fs::remove_dir_all(&outside);

        let batch = backend.download_action(
            "download_batch",
            &json!({
                "seriesId": "7400000000000000005",
                "seriesTitle": "逆风而行",
                "episodes": [
                    {"vid": "7400000000000000005-1", "vid_index": 1},
                    {"vid": "7400000000000000005-2", "vid_index": 2}
                ],
                "quality": "1080p",
                "export": {"danmaku": true},
                "requestId": "demo-batch-exp",
            }),
        );
        assert_eq!(batch["success"], true, "{batch}");
        assert_eq!(batch["exportRequested"], true);
        assert_eq!(batch["requestId"], "demo-batch-exp");
        assert_eq!(batch["requested"], 2);
        assert_eq!(
            backend.download_action(
                "cancel_text_export",
                &json!({"requestId": "demo-batch-exp"})
            )["success"],
            true
        );

        let single = backend.download_action(
            "download_single",
            &json!({
                "seriesId": "7400000000000000005",
                "vidIndex": 10,
                "quality": "720p",
                "export": {"danmaku": true},
                "requestId": "demo-single-exp",
            }),
        );
        assert_eq!(single["success"], true, "{single}");
        assert_eq!(single["exportRequested"], true);
        assert_eq!(single["requestId"], "demo-single-exp");
        assert_eq!(
            backend.download_action(
                "cancel_text_export",
                &json!({"requestId": "demo-single-exp"})
            )["success"],
            true
        );

        let following = backend.download_action(
            "download_following",
            &json!({
                "seriesId": "7400000000000000005",
                "vidIndex": 30,
                "quality": "720p",
                "export": {"danmaku": true},
                "requestId": "demo-follow-exp",
            }),
        );
        assert_eq!(following["success"], true, "{following}");
        assert_eq!(following["exportRequested"], true);
        assert_eq!(following["requestId"], "demo-follow-exp");
        assert_eq!(
            backend.download_action(
                "cancel_text_export",
                &json!({"requestId": "demo-follow-exp"})
            )["success"],
            true
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn demo_merge_inspect_reports_coverage_and_danmaku() {
        let mut backend = DemoBackend::new();
        let coverage =
            backend.merge_action("inspect", &json!({"series_id": "7400000000000000001"}));
        assert_eq!(coverage["success"], true, "{coverage}");
        assert_eq!(coverage["seriesId"], "7400000000000000001");
        assert_eq!(coverage["seriesTitle"], "春日来信");
        assert_eq!(coverage["downloadedCount"], 4);
        assert_eq!(coverage["expectedTotal"], 40);
        let missing = coverage["missingEpisodes"].as_array().unwrap();
        assert_eq!(missing.len(), 36);
        assert_eq!(missing[0], 5);
        assert_eq!(missing[35], 40);
        assert_eq!(coverage["missingSummary"], "第 5–40 集");
        assert_eq!(coverage["pendingCount"], 3);
        assert_eq!(coverage["danmakuCount"], 4);

        let camel = backend.merge_action("inspect", &json!({"seriesId": "7400000000000000004"}));
        assert_eq!(camel["success"], true, "{camel}");
        assert_eq!(camel["seriesTitle"], "长夜微光");
        assert_eq!(camel["downloadedCount"], 2);
        assert_eq!(camel["pendingCount"], 2);
        assert_eq!(camel["danmakuCount"], 2);

        let empty = backend.merge_action("inspect", &json!({}));
        assert_eq!(empty["success"], false);
        assert_eq!(empty["error"], "请选择要合并的短剧");
    }

    #[test]
    fn demo_merge_with_merge_danmaku_records_counts() {
        let mut backend = DemoBackend::new();
        let started = backend.merge_action(
            "start",
            &json!({
                "series_id": "7400000000000000001",
                "series_title": "春日来信",
                "options": {"mergeDanmaku": true}
            }),
        );
        assert_eq!(started["success"], true, "{started}");
        let id = jstr(&started, "id");
        for _ in 0..5 {
            backend.merge_tasks();
        }
        let tasks = backend.merge_tasks();
        let task = tasks
            .iter()
            .find(|t| jstr(t, "id") == id)
            .cloned()
            .unwrap_or(Value::Null);
        assert_eq!(task["status"], "completed", "{task}");
        assert_eq!(task["danmakuMergedCount"], 96);
        assert_eq!(task["danmakuMatchedEpisodes"], 4);
        assert!(jstr(&task, "danmakuOutput").ends_with(".danmaku.json"));
        assert_eq!(task["danmakuWarning"], "");
    }
}
