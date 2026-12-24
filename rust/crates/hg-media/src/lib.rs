#![recursion_limit = "512"]
//! `hg-media`: playback selection, stream cache, compat queue, encoders,
//! player state helpers, casting, HLS/local access and danmaku rendering model.

pub mod bytevc2;
pub mod casting;
pub mod compat;
pub mod danmaku_model;
pub mod enhancement;
pub mod ffmpeg;
pub mod group_movie;
pub mod hardware;
pub mod hls;
pub mod local_access;
pub mod online_play;
pub mod playback_device;
pub mod playback_signature;
pub mod playback_v5;
pub mod player_helpers;
pub mod player_state;
pub mod quality;
pub mod screenshot;
pub mod software_decode;
pub mod source_service;
pub mod stream_cache;
pub mod transcode;
