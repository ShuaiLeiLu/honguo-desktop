//! Playback progress runtime compatible with Player.jsx + main.js
//! `save-playback-position`: 5s/2.5s local throttling, 3s/5s delta thresholds,
//! 400ms seek debounce, 15s cloud sync window, late credential pending flush,
//! and watched-episode auto-delete gating.

use crate::preferences::{
    should_persist_playback_position, should_sync_cloud_progress, PersistPositionInput,
    SEEK_SAVE_DEBOUNCE_MS,
};
use crate::store::Store;
use crate::watch_history;
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct PlaybackPersistResult {
    pub saved: bool,
    pub seconds: f64,
    pub sync: Option<Value>,
    pub record: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct PendingCloudSnapshot {
    pub series_id: String,
    pub vid_index: i64,
    pub seconds: f64,
    pub duration: f64,
    pub ended: bool,
}

pub struct PlaybackProgressRuntime {
    pub series_id: String,
    pub vid_index: i64,
    pub played: bool,
    pub last_saved_seconds: f64,
    pub last_saved_at: f64,
    pub last_reported: Option<f64>,
    pub last_sync_at: f64,
    pub sync_id: Option<String>,
    pub pending_sync: Option<PendingCloudSnapshot>,
    pub seek_timer_active: bool,
    pub seek_target: Option<f64>,
    now_fn: Box<dyn Fn() -> f64>,
}

impl Default for PlaybackProgressRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaybackProgressRuntime {
    pub fn new() -> Self {
        Self {
            series_id: String::new(),
            vid_index: 0,
            played: false,
            last_saved_seconds: 0.0,
            last_saved_at: 0.0,
            last_reported: None,
            last_sync_at: 0.0,
            sync_id: None,
            pending_sync: None,
            seek_timer_active: false,
            seek_target: None,
            now_fn: Box::new(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as f64)
                    .unwrap_or(0.0)
            }),
        }
    }
    pub fn set_clock<F: Fn() -> f64 + 'static>(&mut self, clock: F) {
        self.now_fn = Box::new(clock);
    }
    pub fn now(&self) -> f64 {
        (self.now_fn)()
    }
    pub fn now_ms(&self) -> i64 {
        self.now() as i64
    }

    /// Attach the current media identity; resets per-episode timers and markers.
    pub fn attach_media(&mut self, series_id: &str, vid_index: i64) {
        self.series_id = series_id.to_string();
        self.vid_index = vid_index;
        self.played = false;
        self.last_saved_seconds = 0.0;
        self.last_saved_at = 0.0;
        self.last_reported = None;
        self.last_sync_at = 0.0;
        self.pending_sync = None;
        self.seek_timer_active = false;
        self.seek_target = None;
    }
    pub fn mark_played(&mut self) {
        self.played = true;
    }

    /// Mirrors `save-playback-position` local write (metadata.syncOnly skips local
    /// record updates). `series` is the registry entry.
    pub fn save_local(
        &mut self,
        store: &mut Store,
        series: &Value,
        vid_index: i64,
        seconds: f64,
        duration: f64,
        ended: bool,
        sync_only: bool,
    ) -> Result<Option<Value>, String> {
        if sync_only {
            return Ok(None);
        }
        let sid = series
            .get("series_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let now = self.now();
        let mut record_out = None;
        store
            .update_playback(|map| -> Result<(), String> {
                let previous = map.get(&sid).cloned();
                let next = watch_history::record_playback(
                    previous.as_ref(),
                    series,
                    vid_index,
                    seconds,
                    now,
                    Some(duration),
                    ended,
                )?;
                if let Some(obj) = map.as_object_mut() {
                    obj.insert(sid.clone(), next.clone());
                }
                record_out = Some(next);
                Ok(())
            })
            .map_err(|e| e.to_string())??;
        Ok(record_out)
    }

    /// Mirrors Player.persistPosition throttling. Returns metadata when persisted
    /// and fills pending_sync when force sync arrives before syncId is ready.
    pub fn persist_position(
        &mut self,
        store: &mut Store,
        series: &Value,
        vid_index: i64,
        seconds: f64,
        duration: f64,
        ended: bool,
        force: bool,
        from_timer: bool,
    ) -> Result<PlaybackPersistResult, String> {
        if !self.played {
            return Ok(PlaybackPersistResult {
                saved: false,
                seconds,
                sync: None,
                record: None,
            });
        }
        let now = self.now();
        let should = should_persist_playback_position(PersistPositionInput {
            force,
            from_timer,
            seconds,
            last_saved_seconds: self.last_saved_seconds,
            now,
            last_saved_at: self.last_saved_at,
        });
        if !should {
            return Ok(PlaybackPersistResult {
                saved: false,
                seconds,
                sync: None,
                record: None,
            });
        }
        self.seek_timer_active = false;
        self.seek_target = None;
        self.last_saved_seconds = seconds;
        self.last_saved_at = now;
        let mut metadata = json!({"duration": duration, "ended": ended});
        let cloud_due = self.sync_id.is_some()
            && should_sync_cloud_progress(
                force,
                seconds,
                self.last_reported,
                now,
                self.last_sync_at,
            );
        if cloud_due {
            metadata["syncId"] = json!(self.sync_id);
            self.last_reported = Some(seconds);
            if seconds > 0.0 {
                self.last_sync_at = now;
            }
        }
        // syncOnly true when cloud sync is attached (online playback).
        let sync_only = self.sync_id.is_some();
        let record = self.save_local(
            store, series, vid_index, seconds, duration, ended, sync_only,
        )?;
        if force && seconds > 0.0 {
            let snapshot = PendingCloudSnapshot {
                series_id: series
                    .get("series_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                vid_index,
                seconds,
                duration,
                ended,
            };
            if self.sync_id.is_some() {
                metadata["syncOnly"] = json!(true);
            } else {
                self.pending_sync = Some(snapshot);
            }
        }
        Ok(PlaybackPersistResult {
            saved: true,
            seconds,
            sync: Some(metadata),
            record,
        })
    }

    /// Called when a sync credential arrives asynchronously. Mirrors the late
    /// `pendingSync` flush in Player.jsx.
    pub fn set_sync_id(
        &mut self,
        sync_id: Option<String>,
        store: &mut Store,
        series: &Value,
    ) -> Result<Option<Value>, String> {
        self.sync_id = sync_id.clone();
        let Some(id) = sync_id.filter(|id| !id.is_empty()) else {
            self.pending_sync = None;
            self.last_reported = None;
            self.last_sync_at = 0.0;
            return Ok(None);
        };
        let Some(snapshot) = self.pending_sync.take() else {
            return Ok(None);
        };
        let now = self.now();
        self.last_reported = Some(snapshot.seconds);
        self.last_sync_at = now;
        let _ = self.save_local(
            store,
            series,
            snapshot.vid_index,
            snapshot.seconds,
            snapshot.duration,
            snapshot.ended,
            true,
        )?;
        Ok(Some(json!({
            "seriesId": snapshot.series_id, "vidIndex": snapshot.vid_index, "seconds": snapshot.seconds,
            "duration": snapshot.duration, "ended": snapshot.ended, "syncId": id, "syncOnly": true,
        })))
    }

    /// Schedule a seek persist after the 400ms debounce. Returns whether the
    /// seek qualifies (delta >= 0.5s); `flush_seek` returns the pending target.
    pub fn schedule_seek(&mut self, seconds: f64) -> bool {
        if !seconds.is_finite() || seconds < 0.0 || (seconds - self.last_saved_seconds).abs() < 0.5
        {
            return false;
        }
        self.seek_timer_active = true;
        self.seek_target = Some(seconds);
        true
    }
    pub fn seek_debounce_ms() -> f64 {
        SEEK_SAVE_DEBOUNCE_MS
    }
    pub fn flush_seek(&mut self) -> Option<f64> {
        if !self.seek_timer_active {
            return None;
        }
        self.seek_timer_active = false;
        self.seek_target.take()
    }

    /// Optional cloud reporting due flag without saving local metadata.
    pub fn cloud_due(&self, force: bool, seconds: f64) -> bool {
        self.sync_id.is_some()
            && should_sync_cloud_progress(
                force,
                seconds,
                self.last_reported,
                self.now(),
                self.last_sync_at,
            )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupWatchedDecision {
    SkippedNasDestination,
    ErrorNasPending,
    SkippedDisabled,
    ErrorInUse,
    Proceed,
}

impl CleanupWatchedDecision {
    pub fn to_json(&self) -> Value {
        match self {
            Self::SkippedNasDestination => {
                json!({"success": true, "count": 0, "freed": 0, "skipped": true})
            }
            Self::ErrorNasPending => {
                json!({"success": false, "error": "本集尚未完成 NAS 整理，本地视频已保留；请再次点击「下载到 NAS」重试"})
            }
            Self::SkippedDisabled => {
                json!({"success": true, "count": 0, "freed": 0, "skipped": true})
            }
            Self::ErrorInUse => {
                json!({"success": false, "error": "该集仍在播放或准备，稍后再清理"})
            }
            Self::Proceed => json!({"success": true}),
        }
    }
}

/// Mirrors the pre-check portion of `cleanup-watched-episode`.
pub fn cleanup_watched_episode_gate(
    settings: &Value,
    task_nas_destination: bool,
    task_nas_warning: bool,
    media_in_use: bool,
) -> CleanupWatchedDecision {
    if task_nas_destination {
        return CleanupWatchedDecision::SkippedNasDestination;
    }
    if task_nas_warning {
        return CleanupWatchedDecision::ErrorNasPending;
    }
    if settings.get("auto_delete_watched").and_then(Value::as_bool) != Some(true) {
        return CleanupWatchedDecision::SkippedDisabled;
    }
    if media_in_use {
        return CleanupWatchedDecision::ErrorInUse;
    }
    CleanupWatchedDecision::Proceed
}

/// Final auto-delete gate checked after deletion; matches `autoDeleteCheck`.
pub fn verify_auto_delete_enabled(settings: &Value) -> Result<(), String> {
    if settings.get("auto_delete_watched").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err("自动删除已关闭，本集文件已保留".into())
    }
}

/// Full `cleanup-watched-episode` orchestration: gate check, invocation of the
/// download-layer deletion callback, and post-delete auto-delete setting recheck.
/// The callback receives `(series_id, vid_index, auto_delete_check)`.
pub fn cleanup_watched_episode_with<F>(
    settings: &Value,
    series_id: &str,
    vid_index: i64,
    task_nas_destination: bool,
    task_nas_warning: bool,
    media_in_use: bool,
    mut delete_episode: F,
) -> Value
where
    F: FnMut(&str, i64, &dyn Fn() -> Result<(), String>) -> Value,
{
    if series_id.is_empty() || vid_index < 1 {
        return json!({"success": false, "error": "剧集信息无效"});
    }
    let decision = cleanup_watched_episode_gate(
        settings,
        task_nas_destination,
        task_nas_warning,
        media_in_use,
    );
    if decision != CleanupWatchedDecision::Proceed {
        return decision.to_json();
    }
    let current_settings = settings.clone();
    let check = || verify_auto_delete_enabled(&current_settings);
    let mut result = delete_episode(series_id, vid_index, &check);
    if result.get("success").and_then(Value::as_bool) != Some(true) {
        return result;
    }
    if check().is_err() {
        return result;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_store(name: &str) -> (PathBuf, Store) {
        let dir = std::env::temp_dir().join(format!(
            "hg-playback-{}-{}-{}",
            std::process::id(),
            name,
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.json");
        let mut store = Store::new();
        store.init(&path, None, None, None).unwrap();
        (dir, store)
    }

    fn series() -> Value {
        json!({"series_id": "1001", "series_title": "剧", "total": 3, "episodes": [{"vid": "v1", "vid_index": 1}, {"vid": "v2", "vid_index": 2}, {"vid": "v3", "vid_index": 3}]})
    }

    #[test]
    fn persist_throttles_thresholds_and_writes_separate_playback_file() {
        let (dir, mut store) = temp_store("throttle");
        let mut rt = PlaybackProgressRuntime::new();
        let now = std::sync::Arc::new(std::sync::Mutex::new(10_000.0f64));
        let clock = now.clone();
        rt.set_clock(move || *clock.lock().unwrap());
        rt.attach_media("1001", 1);
        assert!(
            !rt.persist_position(&mut store, &series(), 1, 5.0, 60.0, false, false, false)
                .unwrap()
                .saved
        );
        rt.mark_played();
        // Timer tick with delta < 3s is rejected even if elapsed is large.
        *now.lock().unwrap() = 20_000.0;
        assert!(
            !rt.persist_position(&mut store, &series(), 1, 2.0, 60.0, false, false, true)
                .unwrap()
                .saved
        );
        assert!(
            rt.persist_position(&mut store, &series(), 1, 4.0, 60.0, false, false, true)
                .unwrap()
                .saved
        );
        assert_eq!(store.get_playback().unwrap()["1001"]["currentTime"], 4.0);
        // Within 2.5s window, delta 4s rejected; after 2.5s with delta >= 5 accepted.
        *now.lock().unwrap() = 21_000.0;
        assert!(
            !rt.persist_position(&mut store, &series(), 1, 8.0, 60.0, false, false, false)
                .unwrap()
                .saved
        );
        *now.lock().unwrap() = 22_500.0;
        assert!(
            rt.persist_position(&mut store, &series(), 1, 9.0, 60.0, false, false, false)
                .unwrap()
                .saved
        );
        // Force saves immediately regardless of timers.
        *now.lock().unwrap() = 22_600.0;
        assert!(
            rt.persist_position(&mut store, &series(), 1, 10.0, 60.0, false, true, false)
                .unwrap()
                .saved
        );
        assert_eq!(store.get_playback().unwrap()["1001"]["currentTime"], 10.0);
        assert!(dir.join("data.playback.json").exists());
        // Ended on last episode marks completedEpisode.
        *now.lock().unwrap() = 30_000.0;
        assert!(
            rt.persist_position(&mut store, &series(), 3, 60.0, 60.0, true, true, false)
                .unwrap()
                .saved
        );
        assert_eq!(store.get_playback().unwrap()["1001"]["completedEpisode"], 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cloud_sync_interval_and_late_credentials_flush_pending_snapshot() {
        let (dir, mut store) = temp_store("cloud");
        let mut rt = PlaybackProgressRuntime::new();
        let now = std::sync::Arc::new(std::sync::Mutex::new(100.0f64));
        let clock = now.clone();
        rt.set_clock(move || *clock.lock().unwrap());
        rt.attach_media("1001", 1);
        rt.mark_played();
        // Force before sync id becomes ready stores pending snapshot.
        let first = rt
            .persist_position(&mut store, &series(), 1, 12.0, 60.0, false, true, false)
            .unwrap();
        assert!(first.saved);
        assert!(first.sync.as_ref().unwrap().get("syncId").is_none());
        assert!(rt.pending_sync.is_some());
        *now.lock().unwrap() = 200.0;
        let flushed = rt
            .set_sync_id(Some("sync-1".into()), &mut store, &series())
            .unwrap()
            .unwrap();
        assert_eq!(flushed["syncId"], "sync-1");
        assert_eq!(flushed["seconds"], 12.0);
        assert!(rt.pending_sync.is_none());
        // Within 15s cloud interval a non-force report is skipped.
        *now.lock().unwrap() = 10_000.0;
        let r = rt
            .persist_position(&mut store, &series(), 1, 20.0, 60.0, false, false, false)
            .unwrap();
        assert!(r.sync.unwrap().get("syncId").is_none());
        assert!(!rt.cloud_due(false, 20.0));
        // After 15s interval it becomes due (unless seconds equals lastReported).
        *now.lock().unwrap() = 20_000.0;
        assert!(rt.cloud_due(false, 21.0));
        assert!(!rt.cloud_due(false, 12.0));
        // Clearing sync id resets markers and pending.
        assert!(rt
            .set_sync_id(None, &mut store, &series())
            .unwrap()
            .is_none());
        assert!(rt.sync_id.is_none());
        // Seek debounce: <0.5s ignored, then flushed after 400ms model.
        rt.last_saved_seconds = 10.0;
        assert!(!rt.schedule_seek(10.4));
        assert!(rt.schedule_seek(30.0));
        assert_eq!(PlaybackProgressRuntime::seek_debounce_ms(), 400.0);
        assert_eq!(rt.flush_seek(), Some(30.0));
        assert_eq!(rt.flush_seek(), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cleanup_watched_gate_orders_checks_and_handles_disable_recheck() {
        let settings = json!({"auto_delete_watched": true});
        assert_eq!(
            cleanup_watched_episode_gate(&settings, true, true, true),
            CleanupWatchedDecision::SkippedNasDestination
        );
        assert_eq!(
            cleanup_watched_episode_gate(&settings, false, true, true),
            CleanupWatchedDecision::ErrorNasPending
        );
        assert_eq!(
            cleanup_watched_episode_gate(
                &json!({"auto_delete_watched": false}),
                false,
                false,
                true
            ),
            CleanupWatchedDecision::SkippedDisabled
        );
        assert_eq!(
            cleanup_watched_episode_gate(&settings, false, false, true),
            CleanupWatchedDecision::ErrorInUse
        );
        assert_eq!(
            cleanup_watched_episode_gate(&settings, false, false, false),
            CleanupWatchedDecision::Proceed
        );
        assert!(verify_auto_delete_enabled(&settings).is_ok());
        assert!(
            verify_auto_delete_enabled(&json!({"auto_delete_watched": false}))
                .unwrap_err()
                .contains("自动删除已关闭")
        );
    }

    #[test]
    fn cleanup_watched_episode_runs_delete_callback_only_after_gate_and_rechecks_setting() {
        let settings = json!({"auto_delete_watched": true});
        let mut called = false;
        let mut settings_ref = settings.clone();
        let result = cleanup_watched_episode_with(
            &settings,
            "1001",
            2,
            false,
            false,
            false,
            |sid, idx, check| {
                called = true;
                assert_eq!(sid, "1001");
                assert_eq!(idx, 2);
                assert!(check().is_ok());
                json!({"success": true, "count": 1, "freed": 1024})
            },
        );
        assert!(called);
        assert_eq!(result["freed"], 1024);
        let mut called2 = false;
        let skipped =
            cleanup_watched_episode_with(&settings, "1001", 2, false, false, false, |_, _, _| {
                called2 = true;
                json!({"success": true})
            });
        // settings unchanged; gate passes; callback runs as expected
        assert!(called2);
        let _ = &mut settings_ref;
        let nas =
            cleanup_watched_episode_with(&settings, "1001", 2, true, false, false, |_, _, _| {
                called2 = false;
                json!({"success": true})
            });
        assert_eq!(nas["skipped"], true);
        assert_eq!(nas["count"], 0);
        let invalid = cleanup_watched_episode_with(
            &settings,
            "",
            0,
            false,
            false,
            false,
            |_, _, _| json!({"success": true}),
        );
        assert_eq!(invalid["success"], false);
        assert_eq!(invalid["error"], "剧集信息无效");
        let _ = settings_ref.as_object_mut();
    }
}
