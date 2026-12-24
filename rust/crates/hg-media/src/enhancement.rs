//! Video enhancement model (original/sharpen/Anime4K) compatible with
//! `src/videoEnhancement.js` and `src/native/playback-gpu.cjs`.

use serde_json::{json, Value};

pub const ENHANCEMENT_MODES: [&str; 3] = ["original", "sharpen", "anime4k"];
pub const ANIME4K_MAX_PIXELS: f64 = 1920.0 * 1080.0;

#[derive(Clone, Debug, PartialEq)]
pub struct EnhancementSettings {
    pub mode: String,
    pub strength: f64,
}

pub fn normalize_enhancement(value: Option<&Value>) -> EnhancementSettings {
    let strength = value
        .and_then(|v| v.get("strength"))
        .map(|v| match v {
            Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
            Value::String(s) => s.trim().parse::<f64>().unwrap_or(f64::NAN),
            Value::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            _ => f64::NAN,
        })
        .filter(|v| v.is_finite())
        .map(|v| v.max(0.0).min(100.0))
        .unwrap_or(50.0);
    let mode = value
        .and_then(|v| v.get("mode"))
        .and_then(Value::as_str)
        .filter(|m| ENHANCEMENT_MODES.contains(m))
        .unwrap_or("original")
        .to_string();
    EnhancementSettings { mode, strength }
}

pub fn effective_enhancement_mode(
    mode: &str,
    requires_opt_in: bool,
    opted_in: bool,
    suspended: bool,
) -> String {
    if mode == "anime4k" && (suspended || (requires_opt_in && !opted_in)) {
        "original".into()
    } else {
        mode.to_string()
    }
}

pub fn sharpen_kernel(strength: f64) -> [f64; 9] {
    let amount = normalize_enhancement(Some(&json!({"strength": strength}))).strength / 100.0 * 0.7;
    [
        0.0,
        -amount,
        0.0,
        -amount,
        1.0 + 4.0 * amount,
        -amount,
        0.0,
        -amount,
        0.0,
    ]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreconditionError {
    NoWebGpu,
    FrameNotReady,
    TooLarge,
    NoAdapter,
}

impl PreconditionError {
    pub fn message(&self) -> &'static str {
        match self {
            PreconditionError::NoWebGpu => "此运行环境未开放 WebGPU；已恢复原画，可使用锐化",
            PreconditionError::FrameNotReady => "视频画面尚未准备好，请稍后重新启用",
            PreconditionError::TooLarge => "Anime4K 暂支持 1080p 及以下片源；已恢复原画",
            PreconditionError::NoAdapter => "当前显卡无法启用 WebGPU；已恢复原画，可使用锐化",
        }
    }
}

pub fn validate_anime4k_preconditions(
    has_webgpu: bool,
    adapter_available: bool,
    width: f64,
    height: f64,
) -> Result<(), PreconditionError> {
    if !has_webgpu {
        return Err(PreconditionError::NoWebGpu);
    }
    if !(width > 0.0) || !(height > 0.0) {
        return Err(PreconditionError::FrameNotReady);
    }
    if width * height > ANIME4K_MAX_PIXELS {
        return Err(PreconditionError::TooLarge);
    }
    if !adapter_available {
        return Err(PreconditionError::NoAdapter);
    }
    Ok(())
}

/// Drains submitted GPU work before detach/destroy. Device loss or timeout
/// leaves shared backing resources alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DrainOutcome {
    SubmittedDone,
    Lost,
    Timeout,
}

#[derive(Clone, Debug)]
pub struct Anime4kDisposer {
    cached: Option<Result<bool, String>>,
}

impl Anime4kDisposer {
    pub fn new() -> Self {
        Self { cached: None }
    }

    pub fn is_disposed(&self) -> bool {
        self.cached.is_some()
    }

    /// First call drains once and caches the result; subsequent calls return
    /// the same outcome without touching the device.
    pub fn dispose(
        &mut self,
        outcome: DrainOutcome,
        detach: &mut dyn FnMut(),
        destroy: &mut dyn FnMut(),
    ) -> Result<bool, String> {
        if let Some(cached) = &self.cached {
            return cached.clone();
        }
        let result = match outcome {
            DrainOutcome::SubmittedDone => {
                detach();
                destroy();
                Ok(true)
            }
            DrainOutcome::Lost | DrainOutcome::Timeout => Ok(false),
        };
        self.cached = Some(result.clone());
        result
    }
}

impl Default for Anime4kDisposer {
    fn default() -> Self {
        Self::new()
    }
}

/// Synchronous model of `createAnime4KSession()` cleanup gating.
#[derive(Clone, Debug, Default)]
pub struct Anime4kSession {
    blocked: bool,
    pending_cleanups: usize,
    cleanup_failed: bool,
    subscribers_triggered: usize,
}

impl Anime4kSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_blocked(&self) -> bool {
        self.blocked
    }

    pub fn block(&mut self) {
        if !self.blocked {
            self.blocked = true;
            self.subscribers_triggered += 1;
        }
    }

    /// Retire a previous renderer. `Some(false)` (unsafe release/timeout)
    /// permanently blocks new initialization; `None` waits for cleanup.
    pub fn retire(&mut self, release_result: Option<Result<bool, String>>) {
        match release_result {
            Some(Ok(true)) => {}
            Some(Ok(false)) => self.cleanup_failed = true,
            Some(Err(_)) => self.cleanup_failed = true,
            None => self.pending_cleanups += 1,
        }
    }

    pub fn complete_pending(&mut self, result: Option<Result<bool, String>>) {
        self.pending_cleanups = self.pending_cleanups.saturating_sub(1);
        match result {
            Some(Ok(true)) => {}
            Some(Ok(false)) | Some(Err(_)) => self.cleanup_failed = true,
            None => {}
        }
    }

    pub fn ready(&mut self, cancelled: bool) -> bool {
        if self.cleanup_failed {
            self.block();
        }
        if cancelled {
            return false;
        }
        !self.blocked && self.pending_cleanups == 0 && !self.cleanup_failed
    }

    pub fn subscribers_triggered(&self) -> usize {
        self.subscribers_triggered
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiagnosticError {
    Slow,
    DeviceLost(&'static str),
    DimensionChanged,
    UploadNotSupported,
    ReleaseFailed,
}

impl DiagnosticError {
    pub fn message(&self) -> String {
        match self {
            DiagnosticError::Slow => "当前设备增强较慢；已恢复原画，可改用锐化".into(),
            DiagnosticError::DeviceLost("unknown") => {
                "显卡增强已停止（unknown）；已恢复原画".into()
            }
            DiagnosticError::DeviceLost(reason) => {
                format!("显卡增强已停止（{reason}）；已恢复原画")
            }
            DiagnosticError::DimensionChanged => "片源尺寸发生变化，正在重新准备 Anime4K".into(),
            DiagnosticError::UploadNotSupported => {
                "此片源暂不支持画质增强；已恢复原画，可改用锐化".into()
            }
            DiagnosticError::ReleaseFailed => "显卡增强未能安全释放；已恢复原画".into(),
        }
    }
}

/// Frame submission gate mirroring the GPU back-pressure and slow-frame logic.
#[derive(Clone, Debug)]
pub struct Anime4kFrameGate {
    pub width: f64,
    pub height: f64,
    pub uses_canvas: bool,
    pub in_flight: u32,
    pub slow_frames: u32,
    pub last_frame_at: f64,
    pub disposed: bool,
    pub gpu_lost: bool,
}

impl Anime4kFrameGate {
    pub fn new(width: f64, height: f64) -> Self {
        Self {
            width,
            height,
            uses_canvas: false,
            in_flight: 0,
            slow_frames: 0,
            last_frame_at: f64::NEG_INFINITY,
            disposed: false,
            gpu_lost: false,
        }
    }

    pub fn enable_canvas_bridge(&mut self) {
        self.uses_canvas = true;
    }

    pub fn begin_draw(
        &mut self,
        video_width: f64,
        video_height: f64,
        ready_state: i64,
        seeking: bool,
        paused: bool,
        now_ms: f64,
    ) -> Result<bool, DiagnosticError> {
        if self.disposed || ready_state < 2 || seeking {
            return Ok(false);
        }
        if video_width != self.width || video_height != self.height {
            return Err(DiagnosticError::DimensionChanged);
        }
        if self.uses_canvas && !paused && now_ms - self.last_frame_at < 1000.0 / 30.0 {
            return Ok(false);
        }
        if self.in_flight >= 2 {
            return Ok(false);
        }
        self.last_frame_at = now_ms;
        self.in_flight += 1;
        Ok(true)
    }

    pub fn finish_submitted(&mut self, now_ms: f64) -> Option<DiagnosticError> {
        let elapsed = now_ms - self.last_frame_at;
        self.in_flight = self.in_flight.saturating_sub(1);
        self.last_frame_at = now_ms;
        if self.disposed {
            return None;
        }
        if elapsed > 150.0 {
            self.slow_frames += 1;
        } else {
            self.slow_frames = 0;
        }
        if self.slow_frames >= 5 {
            Some(DiagnosticError::Slow)
        } else {
            None
        }
    }

    pub fn fail_submission(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
    }
}

pub fn enhancement_state_json(settings: &EnhancementSettings) -> Value {
    json!({"mode": settings.mode, "strength": settings.strength})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_modes_strength_and_opt_in() {
        assert_eq!(
            normalize_enhancement(None),
            EnhancementSettings {
                mode: "original".into(),
                strength: 50.0
            }
        );
        assert_eq!(
            normalize_enhancement(Some(&json!({"mode": "anime4k", "strength": 140}))),
            EnhancementSettings {
                mode: "anime4k".into(),
                strength: 100.0
            }
        );
        assert_eq!(
            normalize_enhancement(Some(&json!({"mode": "bad", "strength": -3}))).mode,
            "original"
        );
        assert_eq!(
            normalize_enhancement(Some(&json!({"mode": "sharpen", "strength": 0}))).strength,
            0.0
        );
        let options = (true, false, false);
        assert_eq!(
            effective_enhancement_mode("anime4k", options.0, options.1, options.2),
            "original"
        );
        assert_eq!(
            effective_enhancement_mode("anime4k", true, true, false),
            "anime4k"
        );
        assert_eq!(
            effective_enhancement_mode("anime4k", true, true, true),
            "original"
        );
        assert_eq!(
            effective_enhancement_mode("sharpen", true, false, true),
            "sharpen"
        );
        assert_eq!(
            effective_enhancement_mode("anime4k", false, false, false),
            "anime4k"
        );
    }

    #[test]
    fn sharpen_kernel_matches_strength() {
        let k = sharpen_kernel(50.0);
        let amount = 0.35;
        assert!((k[0]).abs() < 1e-12);
        assert!((k[1] + amount).abs() < 1e-12);
        assert!((k[4] - (1.0 + 4.0 * amount)).abs() < 1e-12);
        let k0 = sharpen_kernel(0.0);
        assert_eq!(k0, [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn validates_anime4k_preconditions() {
        assert_eq!(
            validate_anime4k_preconditions(false, true, 1280.0, 720.0),
            Err(PreconditionError::NoWebGpu)
        );
        assert_eq!(
            validate_anime4k_preconditions(true, true, 0.0, 720.0),
            Err(PreconditionError::FrameNotReady)
        );
        assert_eq!(
            validate_anime4k_preconditions(true, true, 3840.0, 2160.0),
            Err(PreconditionError::TooLarge)
        );
        assert_eq!(
            validate_anime4k_preconditions(true, false, 1280.0, 720.0),
            Err(PreconditionError::NoAdapter)
        );
        assert!(validate_anime4k_preconditions(true, true, 1920.0, 1080.0).is_ok());
        assert!(PreconditionError::TooLarge
            .message()
            .contains("1080p 及以下"));
    }

    #[test]
    fn disposer_drains_queue_before_detach_and_caches_once() {
        use std::cell::Cell;
        let mut disposer = Anime4kDisposer::new();
        let detached = Cell::new(false);
        let destroyed = Cell::new(false);
        let mut detach = || detached.set(true);
        let mut destroy = || destroyed.set(true);
        let first = disposer.dispose(DrainOutcome::SubmittedDone, &mut detach, &mut destroy);
        assert_eq!(first, Ok(true));
        assert!(detached.get() && destroyed.get());
        let second = disposer.dispose(DrainOutcome::Lost, &mut detach, &mut destroy);
        assert_eq!(second, Ok(true));

        let mut lost_disposer = Anime4kDisposer::new();
        let lost_detached = Cell::new(false);
        let lost_destroyed = Cell::new(false);
        let mut detach2 = || lost_detached.set(true);
        let mut destroy2 = || lost_destroyed.set(true);
        assert_eq!(
            lost_disposer.dispose(DrainOutcome::Lost, &mut detach2, &mut destroy2),
            Ok(false)
        );
        assert_eq!(
            lost_disposer.dispose(DrainOutcome::SubmittedDone, &mut detach2, &mut destroy2),
            Ok(false)
        );
        assert!(!lost_detached.get() && !lost_destroyed.get());

        let mut timeout_disposer = Anime4kDisposer::new();
        let timeout_detached = Cell::new(false);
        let timeout_destroyed = Cell::new(false);
        let mut detach3 = || timeout_detached.set(true);
        let mut destroy3 = || timeout_destroyed.set(true);
        assert_eq!(
            timeout_disposer.dispose(DrainOutcome::Timeout, &mut detach3, &mut destroy3),
            Ok(false)
        );
        assert!(!timeout_detached.get() && !timeout_destroyed.get());
    }

    #[test]
    fn session_waits_cleanup_and_blocks_on_unsafe_release() {
        let mut session = Anime4kSession::new();
        session.retire(None);
        assert!(!session.ready(false));
        session.complete_pending(Some(Ok(true)));
        assert!(session.ready(false));
        assert!(!session.ready(true));
        session.retire(Some(Ok(false)));
        assert!(!session.ready(false));
        assert!(session.is_blocked());
        assert_eq!(session.subscribers_triggered(), 1);
        let mut session2 = Anime4kSession::new();
        session2.retire(Some(Err("failed".into())));
        assert!(!session2.ready(false));
        assert!(session2.is_blocked());
        session2.block();
        assert_eq!(session2.subscribers_triggered(), 1);
    }

    #[test]
    fn frame_gate_limits_inflight_throttles_canvas_and_detects_slow_or_dimensions() {
        let mut gate = Anime4kFrameGate::new(1280.0, 720.0);
        assert_eq!(
            gate.begin_draw(1280.0, 720.0, 2, false, false, 0.0),
            Ok(true)
        );
        assert_eq!(
            gate.begin_draw(1280.0, 720.0, 2, false, false, 1.0),
            Ok(true)
        );
        assert_eq!(
            gate.begin_draw(1280.0, 720.0, 2, false, false, 2.0),
            Ok(false)
        );
        gate.finish_submitted(2.0);
        gate.finish_submitted(3.0);
        assert_eq!(
            gate.begin_draw(1920.0, 1080.0, 2, false, false, 4.0),
            Err(DiagnosticError::DimensionChanged)
        );
        assert_eq!(
            gate.begin_draw(1280.0, 720.0, 1, false, false, 4.0),
            Ok(false)
        );
        assert_eq!(
            gate.begin_draw(1280.0, 720.0, 2, true, false, 4.0),
            Ok(false)
        );
        gate.enable_canvas_bridge();
        assert_eq!(
            gate.begin_draw(1280.0, 720.0, 2, false, false, 4.0),
            Ok(false)
        );
        assert_eq!(
            gate.begin_draw(1280.0, 720.0, 2, false, false, 40.0),
            Ok(true)
        );
        gate.finish_submitted(40.0);
        assert_eq!(
            gate.begin_draw(1280.0, 720.0, 2, false, false, 50.0),
            Ok(false)
        );
        assert_eq!(
            gate.begin_draw(1280.0, 720.0, 2, false, false, 100.0),
            Ok(true)
        );
        gate.finish_submitted(300.0);
        assert_eq!(gate.slow_frames, 1);
        let mut slow = Anime4kFrameGate::new(1280.0, 720.0);
        for i in 0..5 {
            let t = i as f64 * 1000.0;
            assert_eq!(slow.begin_draw(1280.0, 720.0, 2, false, true, t), Ok(true));
            let result = slow.finish_submitted(t + 200.0);
            if i < 4 {
                assert!(result.is_none());
            } else {
                assert_eq!(result, Some(DiagnosticError::Slow));
            }
        }
    }
}
