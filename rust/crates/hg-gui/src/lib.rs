//! `hg-gui`: pure-Rust desktop GUI (egui/eframe) for 红果短剧.
//!
//! The crate exposes its injectable [`backend::Backend`] trait, demo/live
//! backends, theme tokens, player/media state machines, application shell and
//! page rendering so both the binary entry and headless tests can drive the
//! same UI code.

pub mod app;
pub mod backend;
pub mod live_runtime;
pub mod media;
pub mod models;
pub mod pages;
pub mod player;
pub mod theme;
pub mod util;
pub mod window_effects;
