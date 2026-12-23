//! Injectable backend trait, in-memory demo backend and live HTTP/persistence
//! backend built on hg-core, hg-sources, hg-download and hg-account public APIs.

use crate::util::{
    as_i64_value, data_dir, jarr, jbool, ji64, jstr, jstr_at, jstr_list, now_ms, platform,
    truncate_chars,
};
use hg_core::proxy::ProxyConfig;
use hg_core::store::Store;
use hg_media::source_service::{EpisodeListOptions, PlayUrlOptions, SourceService};
use hg_sources::transport::GuardedTransport;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const SIDEBAR_COLLAPSED_KEY: &str = "hongguo:sidebar-collapsed:v1";
pub const THEME_KEY: &str = "hongguo-experience-preview:theme";
pub const POSTER_SIZE_KEY: &str = "hongguo-experience-preview:poster-size";
pub const HISTORY_PREFS_KEY: &str = "hongguo:watch-history-preferences";
pub const HISTORY_DECISIONS_KEY: &str = "hongguo:history-groups";
pub const IMMERSIVE_HIDDEN_KEY: &str = "hongguo:immersive-hidden:v1";
pub const IMMERSIVE_LOCK_KEY: &str = "hongguo:immersive-lock-series:v1";
pub const ONLINE_QUALITY_KEY: &str = "hongguo:online-quality";
pub const CATALOG_CHANNEL_KEY: &str = "hongguo.catalog.channel.v1";
pub const FEED_CHANNEL_KEY: &str = "hongguo.feed.catalog.channel.v1";
pub const DANMAKU_SOURCE_KEY: &str = "hongguo:danmaku-source";
pub const REDUCED_MOTION_KEY: &str = "hongguo:reduced-motion";
pub const BOSS_KEY_STATE_KEY: &str = "hongguo:boss-key-state";

pub trait Backend {
    fn app_info(&self) -> Value;
    fn kv_get(&mut self, key: &str) -> Option<String>;
    fn kv_set(&mut self, key: &str, value: Option<&str>);
    fn settings(&mut self) -> Value;
    fn save_settings(&mut self, patch: &Value) -> Result<Value, String>;
    fn browse_categories(&mut self) -> Value;
    fn browse_list(
        &mut self,
        source: &str,
        catalog_channel: &str,
        category: &str,
        genre: &str,
        page: i64,
        force_refresh: bool,
    ) -> Value;
    fn search(&mut self, keyword: &str, source: &str, page: i64) -> Value;
    fn search_suggestions(&mut self, keyword: &str) -> Vec<Value>;
    fn resolve_series(&mut self, input: &str) -> Result<Value, String>;
    fn series_episodes(&mut self, series_id: &str) -> Result<Value, String>;
    fn play_series(
        &mut self,
        series_id: &str,
        vid_index: i64,
        resume: bool,
    ) -> Result<Value, String>;
    /// Resolve a playable online media URL for one episode. Pure Rust backends
    /// override this; demo/offline backends return `{success:false}`.
    fn resolve_episode_play(&mut self, series_id: &str, vid: &str, quality: &str) -> Value {
        let _ = (series_id, vid, quality);
        json!({"success": false, "url": null, "error": "当前后端不支持在线取源"})
    }
    fn public_details(
        &mut self,
        series_id: &str,
        episode_id: Option<&str>,
    ) -> Result<Value, String>;
    fn find_seasons(&mut self, series_id: &str, direction: &str) -> Result<Value, String>;
    fn danmaku(&mut self, series_id: &str, vid: &str, source: &str) -> Value;
    fn send_danmaku(&mut self, series_id: &str, vid: &str, text: &str) -> Result<Value, String>;
    /// Send a danmaku anchored at the current playback offset (milliseconds)
    /// with the episode duration. Backends that only support untimed danmaku
    /// fall back to `send_danmaku`.
    fn send_danmaku_at(
        &mut self,
        series_id: &str,
        vid: &str,
        text: &str,
        offset_ms: u64,
        duration_ms: u64,
    ) -> Result<Value, String> {
        let _ = (offset_ms, duration_ms);
        self.send_danmaku(series_id, vid, text)
    }
    fn record_playback(
        &mut self,
        series_id: &str,
        vid_index: i64,
        seconds: f64,
        duration: f64,
        ended: bool,
    ) -> Result<(), String>;
    fn download_tasks(&mut self) -> Vec<Value>;
    fn download_action(&mut self, op: &str, args: &Value) -> Value;
    fn merge_tasks(&mut self) -> Vec<Value>;
    fn merge_action(&mut self, op: &str, args: &Value) -> Value;
    fn nas_export(
        &mut self,
        series_id: &str,
        quality: &str,
        create_folder: bool,
    ) -> Result<Value, String>;
    fn series_list(&mut self) -> Vec<Value>;
    fn storage_usage(&mut self) -> Value;
    fn history_rows(&mut self) -> Vec<Value>;
    fn history_action(&mut self, op: &str, args: &Value) -> Value;
    fn account_status(&mut self) -> Value;
    fn account_action(&mut self, op: &str, args: &Value) -> Value;
    fn local_library(&mut self) -> Value;
    fn local_action(&mut self, op: &str, args: &Value) -> Value;
    fn announcement_action(&mut self, op: &str, args: &Value) -> Value;
    fn update_action(&mut self, op: &str, args: &Value) -> Value;
    fn diagnostics_action(&mut self, op: &str, args: &Value) -> Value;
    fn source_pack_action(&mut self, op: &str, args: &Value) -> Value;
    fn proxy_action(&mut self, op: &str, args: &Value) -> Value;
    fn custom_action(&mut self, op: &str, args: &Value) -> Value;
    fn desktop_action(&mut self, op: &str, args: &Value) -> Value;
    fn action_log(&self) -> Vec<String> {
        Vec::new()
    }
}

#[cfg(test)]
mod demo;
#[cfg(test)]
pub use demo::DemoBackend;

pub mod live_backend;
pub use live_backend::LiveBackend;
