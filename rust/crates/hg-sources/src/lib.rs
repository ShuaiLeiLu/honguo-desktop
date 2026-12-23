//! `hg-sources`: source registries, catalog/search/detail parsing, custom source
//! import, discovery helpers, danmaku parsing and official request signing.

pub mod abogus;
pub mod adapters;
pub mod app_playback_signature;
pub mod app_playback_v5;
pub mod app_race;
pub mod app_race_runtime;
pub mod app_runtime;
pub mod app_source;
pub mod catalog;
pub mod cover;
pub mod custom;
pub mod custom_import;
pub mod danmaku;
pub mod discover;
pub mod discovery;
pub mod hongguo;
pub mod live_adapters;
pub mod models;
pub mod ohg_sign;
pub mod openhongguo;
pub mod public_details;
pub mod sdk_playback;
pub mod search;
pub mod series_search;
pub mod sign;
pub mod text_export;
pub mod transport;
pub mod web_guard;
