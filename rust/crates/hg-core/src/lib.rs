//! `hg-core`: foundational data models, persistence, settings, security,
//! localization and pure logic ported from the Electron version.
//!
//! All modules expose behavior-compatible Rust APIs and tests mapped from
//! the original JavaScript unit tests (`*.test.cjs` / `__tests__`).

pub mod announcement;
pub mod atomic_json;
pub mod boss_key;
pub mod desktop;
pub mod diagnostics;
pub mod download_codec;
pub mod download_quality;
pub mod download_temp;
pub mod download_view;
pub mod error_text;
pub mod file_identity;
pub mod history_service;
pub mod history_view_model;
pub mod i18n;
pub mod ipc_security;
pub mod library;
pub mod local_library;
pub mod naming;
pub mod net_error;
pub mod offline_extras;
pub mod playback_progress;
pub mod portable_data;
pub mod preferences;
pub mod proxy;
pub mod search_history;
pub mod secret;
pub mod settings;
pub mod shortcuts;
pub mod sidebar;
pub mod source_order;
pub mod source_pack;
pub mod source_policy;
pub mod sqlite_store;
pub mod stealth;
pub mod store;
pub mod update;
pub mod watch_history;
pub mod window_layout;
