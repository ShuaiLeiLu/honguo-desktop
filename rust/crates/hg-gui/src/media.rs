//! Frame/audio adapter trait with an ffmpeg-backed implementation that can
//! decode a local video file, extract frames and play audio.
//!
//! Online playback uses a progressive disk cache (`ProgressiveMediaCache`)
//! that downloads on a background thread, supports cancellation/deduplication
//! and LRU capacity eviction. When the cached MP4 has its `moov` atom at the
//! front, decoding can start from a live pipe (`ffmpeg -i pipe:0`) as bytes
//! arrive; otherwise callers wait (via `prepare_media_async` / non-blocking
//! `MediaPrepareHandle`) for the complete local file.
//!
//! Audio falls back to a streaming PCM pipeline (`ffmpeg ... -f s16le pipe:1`)
//! connected directly to the system audio player on Linux, or to low-latency
//! rolling segments on macOS/Windows, so no whole-episode temporary WAV file is
//! ever written.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Frame {
    pub fn color_image(&self) -> egui::ColorImage {
        egui::ColorImage::from_rgba_unmultiplied(
            [self.width as usize, self.height as usize],
            &self.rgba,
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaInfo {
    pub duration: f32,
    pub width: u32,
    pub height: u32,
    pub video_codec: String,
    pub audio_codec: String,
    pub has_audio: bool,
}

impl MediaInfo {
    pub fn quality_label(&self) -> String {
        if self.width == 0 || self.height == 0 {
            "等待视频信息".into()
        } else {
            format!(
                "{}P（{} × {}）",
                self.width.min(self.height),
                self.width,
                self.height
            )
        }
    }
    pub fn aspect(&self) -> f32 {
        if self.height == 0 {
            16.0 / 9.0
        } else {
            self.width as f32 / self.height as f32
        }
    }
}

pub trait AudioControl: Send {
    fn stop(&mut self);
    fn is_active(&mut self) -> bool;
}

pub struct NullAudio;
impl AudioControl for NullAudio {
    fn stop(&mut self) {}
    fn is_active(&mut self) -> bool {
        false
    }
}

#[cfg(unix)]
fn configure_process_group(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

#[cfg(not(unix))]
fn configure_process_group(_cmd: &mut Command) {}

fn terminate_child_tree(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        if pid > 0 {
            // Children spawned with `process_group(0)` lead their own group,
            // so killing -pid also reaps helper shells/daemons they start.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub struct ChildAudio {
    child: Option<Child>,
}
impl AudioControl for ChildAudio {
    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            terminate_child_tree(&mut child);
        }
    }
    fn is_active(&mut self) -> bool {
        match self.child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }
}
impl Drop for ChildAudio {
    fn drop(&mut self) {
        self.stop();
    }
}

pub trait VideoStream: Send {
    fn stop(&mut self);
    fn is_running(&self) -> bool;
    /// Latest decoded frame: sequence number, frame and media timestamp.
    fn latest(&mut self) -> Option<(u64, Frame, f32)>;
    /// Configure background enhancement. `strength` follows the same 0..100
    /// scale as `hg_media::enhancement::normalize_enhancement`. Implementations
    /// should apply the change without restarting the decoder.
    fn set_enhancement(&self, _mode: &str, _strength: f32) {}
    /// Enable/disable background computation of the 40×24 ambient backdrop.
    fn set_ambient_enabled(&self, _enabled: bool) {}
    /// Latest decoded frame plus optional ambient backdrop and timestamp.
    fn latest_with_ambient(&mut self) -> Option<(u64, Frame, Option<Frame>, f32)> {
        self.latest().map(|(seq, frame, ts)| (seq, frame, None, ts))
    }
}

pub trait MediaEngine: Send {
    fn is_available(&self) -> bool;
    /// Configure the HTTP proxy route used when fetching remote media to the
    /// local cache: "direct", "system", or "fixed" with a proxy URL.
    fn set_media_proxy(&mut self, _mode: &str, _url: Option<&str>) {}
    /// Apply HTTP headers / HLS decryption context for subsequent online URL
    /// probes, frame extraction, audio playback and screenshots. Local file
    /// engines can ignore this default implementation.
    fn set_network_context(
        &mut self,
        _headers: &[(String, String)],
        _decryption_key: Option<&str>,
    ) {
    }
    fn probe(&mut self, path: &str) -> Result<MediaInfo, String>;
    fn extract_frame(&mut self, path: &str, position: f32, max_width: u32)
        -> Result<Frame, String>;
    fn start_audio(
        &mut self,
        path: &str,
        position: f32,
        volume: f32,
        muted: bool,
    ) -> Result<Box<dyn AudioControl>, String>;
    fn save_screenshot(
        &mut self,
        path: &str,
        position: f32,
        destination: &Path,
    ) -> Result<(), String>;
    /// Start a continuous decoded video stream for real-time rendering. Returns
    /// Err when the engine cannot stream (e.g. test mock engines fall back to
    /// periodic frame extraction).
    fn start_video_stream(
        &mut self,
        _path: &str,
        _start: f32,
        _max_width: u32,
        _rate: f32,
    ) -> Result<Box<dyn VideoStream>, String> {
        Err("engine does not support continuous video streaming".into())
    }
    fn start_audio_at_rate(
        &mut self,
        path: &str,
        position: f32,
        volume: f32,
        muted: bool,
        _rate: f32,
    ) -> Result<Box<dyn AudioControl>, String> {
        self.start_audio(path, position, volume, muted)
    }
    /// Begin preparing a media source on a background thread without blocking
    /// the UI. Engines that do not support progressive preparation can keep
    /// the default error implementation.
    fn prepare_media_async(&self, _path: &str) -> Result<MediaPrepareHandle, String> {
        Err("engine does not support async media preparation".into())
    }
}

fn command_path(env_key: &str, default: &str) -> String {
    std::env::var(env_key)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn program_available(program: &str) -> bool {
    let trimmed = program.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return is_executable_file(Path::new(trimmed));
    }
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&paths) {
        if is_executable_file(&dir.join(trimmed)) {
            return true;
        }
        #[cfg(target_os = "windows")]
        {
            if is_executable_file(&dir.join(format!("{trimmed}.exe"))) {
                return true;
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Progressive media cache
// ---------------------------------------------------------------------------

/// Default LRU capacity for completed media cache files (512 MB).
pub const DEFAULT_PROGRESSIVE_CACHE_BYTES: u64 = 512 * 1024 * 1024;
/// Bytes to buffer before attempting to start an MP4 from a live pipe.
pub const PROGRESSIVE_PREBUFFER_BYTES: u64 = 64 * 1024;
const MP4_DECIDE_MAX_BYTES: u64 = 1024 * 1024;
const PROGRESSIVE_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheKind {
    DirectMp4,
    Remux(String),
    Hls,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgressiveStatus {
    Pending,
    Downloading,
    Processing,
    Ready,
    Failed(String),
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrebufferState {
    Ready,
    Prebuffered,
    Cancelled,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProgressiveCacheStats {
    pub cache_dir: String,
    pub entries: usize,
    pub bytes: u64,
    pub max_bytes: u64,
    pub active_jobs: usize,
    pub total_jobs: usize,
}

/// Parameters for resolving a remote media URL into the progressive cache.
#[derive(Clone, Debug)]
pub struct ProgressiveRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub decryption_key: Option<String>,
    pub proxy_mode: hg_net::http::ProxyMode,
    pub ffmpeg: String,
}

impl ProgressiveRequest {
    pub fn new(url: &str) -> Self {
        Self {
            url: url.to_string(),
            headers: Vec::new(),
            decryption_key: None,
            proxy_mode: hg_net::http::ProxyMode::System,
            ffmpeg: command_path("HG_FFMPEG", "ffmpeg"),
        }
    }
    pub fn with_headers(mut self, headers: &[(String, String)]) -> Self {
        self.headers = headers.to_vec();
        self
    }
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
    pub fn with_decryption_key(mut self, key: Option<&str>) -> Self {
        self.decryption_key = key.filter(|k| !k.is_empty()).map(ToString::to_string);
        self
    }
    pub fn with_proxy(mut self, mode: hg_net::http::ProxyMode) -> Self {
        self.proxy_mode = mode;
        self
    }
    pub fn with_ffmpeg(mut self, ffmpeg: &str) -> Self {
        self.ffmpeg = ffmpeg.to_string();
        self
    }
    pub fn digest(&self) -> String {
        digest_for_media(&self.url, &self.headers, self.decryption_key.as_deref())
    }
    pub fn cache_kind(&self) -> CacheKind {
        classify_url(&self.url)
    }
}

pub fn digest_for_media(
    url: &str,
    headers: &[(String, String)],
    decryption_key: Option<&str>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    hasher.update([0u8]);
    for (k, v) in headers {
        hasher.update(k.as_bytes());
        hasher.update(b":");
        hasher.update(v.as_bytes());
        hasher.update([0u8]);
    }
    if let Some(key) = decryption_key {
        hasher.update(key.as_bytes());
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn classify_url(url: &str) -> CacheKind {
    let clean = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    if clean.contains(".m3u8") {
        return CacheKind::Hls;
    }
    for ext in ["webm", "mov", "flv", "ts", "mkv"] {
        if clean.ends_with(&format!(".{ext}")) {
            return CacheKind::Remux(ext.to_string());
        }
    }
    CacheKind::DirectMp4
}

#[derive(Debug, Clone)]
struct JobState {
    status: ProgressiveStatus,
    downloaded: u64,
    total: u64,
    error: String,
}

struct JobShared {
    digest: String,
    kind: CacheKind,
    part_path: PathBuf,
    raw_path: PathBuf,
    working_path: PathBuf,
    output_path: PathBuf,
    state: Mutex<JobState>,
    cond: Condvar,
    cancel: AtomicBool,
}

impl JobShared {
    fn lock_state(&self) -> std::sync::MutexGuard<'_, JobState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn status(&self) -> ProgressiveStatus {
        self.lock_state().status.clone()
    }
    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst) || matches!(self.status(), ProgressiveStatus::Cancelled)
    }
}

/// Shared handle to one background cache job. Cheap to clone; multiple
/// requests for the same URL share a single download.
#[derive(Clone)]
pub struct ProgressiveJob {
    shared: Arc<JobShared>,
}

impl std::fmt::Debug for ProgressiveJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProgressiveJob")
            .field("digest", &self.shared.digest)
            .field("kind", &self.shared.kind)
            .field("status", &self.status())
            .field("downloaded", &self.downloaded_bytes())
            .finish()
    }
}

impl ProgressiveJob {
    pub fn digest(&self) -> &str {
        &self.shared.digest
    }

    pub fn kind(&self) -> &CacheKind {
        &self.shared.kind
    }

    pub fn status(&self) -> ProgressiveStatus {
        self.shared.status()
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.status(), ProgressiveStatus::Ready)
    }

    pub fn is_failed(&self) -> bool {
        matches!(self.status(), ProgressiveStatus::Failed(_))
    }

    pub fn is_cancelled(&self) -> bool {
        self.shared.is_cancelled()
    }

    pub fn is_finished(&self) -> bool {
        matches!(
            self.status(),
            ProgressiveStatus::Ready | ProgressiveStatus::Failed(_) | ProgressiveStatus::Cancelled
        )
    }

    pub fn downloaded_bytes(&self) -> u64 {
        self.shared.lock_state().downloaded
    }

    pub fn total_bytes(&self) -> Option<u64> {
        let total = self.shared.lock_state().total;
        if total > 0 {
            Some(total)
        } else {
            None
        }
    }

    pub fn progress(&self) -> f32 {
        let st = self.shared.lock_state();
        match &st.status {
            ProgressiveStatus::Ready => 1.0,
            ProgressiveStatus::Processing => 0.92,
            ProgressiveStatus::Failed(_) | ProgressiveStatus::Cancelled => 0.0,
            ProgressiveStatus::Pending => 0.0,
            ProgressiveStatus::Downloading => {
                if st.total > 0 {
                    let ratio = (st.downloaded as f64 / st.total as f64).clamp(0.0, 1.0) as f32;
                    if matches!(self.shared.kind, CacheKind::DirectMp4) {
                        ratio.min(0.99)
                    } else {
                        (ratio * 0.85).min(0.85)
                    }
                } else {
                    0.0
                }
            }
        }
    }

    pub fn status_label(&self) -> String {
        let st = self.shared.lock_state();
        match &st.status {
            ProgressiveStatus::Pending => "等待缓冲".into(),
            ProgressiveStatus::Downloading => {
                if st.total > 0 {
                    let pct = ((st.downloaded as f64 / st.total as f64) * 100.0)
                        .clamp(0.0, 100.0)
                        .round() as u64;
                    format!("正在缓冲 {pct}%")
                } else if st.downloaded > 0 {
                    format!("已缓冲 {}", crate::util::format_bytes(st.downloaded as f64))
                } else {
                    "正在缓冲…".into()
                }
            }
            ProgressiveStatus::Processing => match &self.shared.kind {
                CacheKind::Hls => "正在缓存 HLS 并转封装…".into(),
                _ => "正在转封装视频…".into(),
            },
            ProgressiveStatus::Ready => "缓存已就绪".into(),
            ProgressiveStatus::Failed(err) => format!("缓冲失败：{err}"),
            ProgressiveStatus::Cancelled => "已取消缓冲".into(),
        }
    }

    pub fn output_path(&self) -> PathBuf {
        self.shared.output_path.clone()
    }

    pub fn part_path(&self) -> PathBuf {
        self.shared.part_path.clone()
    }

    pub fn cancel(&self) {
        let mut st = self.shared.lock_state();
        let in_flight = matches!(
            st.status,
            ProgressiveStatus::Pending
                | ProgressiveStatus::Downloading
                | ProgressiveStatus::Processing
        );
        if in_flight {
            self.shared.cancel.store(true, Ordering::SeqCst);
            st.status = ProgressiveStatus::Cancelled;
            self.shared.cond.notify_all();
        }
    }

    /// Block until the final local file is available.
    pub fn wait_complete(&self) -> Result<PathBuf, String> {
        let mut st = self.shared.lock_state();
        loop {
            match &st.status {
                ProgressiveStatus::Ready => return Ok(self.shared.output_path.clone()),
                ProgressiveStatus::Failed(err) => return Err(err.clone()),
                ProgressiveStatus::Cancelled => return Err("已取消媒体缓冲".into()),
                _ => {}
            }
            if self.shared.cancel.load(Ordering::SeqCst) {
                return Err("已取消媒体缓冲".into());
            }
            let (guard, _) = self
                .shared
                .cond
                .wait_timeout(st, Duration::from_millis(50))
                .unwrap_or_else(|p| p.into_inner());
            st = guard;
        }
    }

    /// Wait for the final file for at most `timeout`.
    pub fn wait_timeout(&self, timeout: Duration) -> Option<Result<PathBuf, String>> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.status() {
                ProgressiveStatus::Ready => return Some(Ok(self.output_path())),
                ProgressiveStatus::Failed(err) => return Some(Err(err)),
                ProgressiveStatus::Cancelled => return Some(Err("已取消媒体缓冲".into())),
                _ => {}
            }
            if Instant::now() >= deadline {
                return None;
            }
            let remaining = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(50));
            let st = self.shared.lock_state();
            let _ = self
                .shared
                .cond
                .wait_timeout(st, remaining)
                .unwrap_or_else(|p| p.into_inner());
        }
    }

    /// Wait until at least `target_bytes` have been written to the part file,
    /// or the job finishes.
    pub fn wait_for_prebuffer(&self, target_bytes: u64) -> Result<PrebufferState, String> {
        let mut st = self.shared.lock_state();
        loop {
            match &st.status {
                ProgressiveStatus::Ready => return Ok(PrebufferState::Ready),
                ProgressiveStatus::Failed(err) => return Err(err.clone()),
                ProgressiveStatus::Cancelled => return Err("已取消媒体缓冲".into()),
                _ => {}
            }
            if self.shared.cancel.load(Ordering::SeqCst) {
                return Err("已取消媒体缓冲".into());
            }
            if target_bytes == 0 || st.downloaded >= target_bytes {
                return Ok(PrebufferState::Prebuffered);
            }
            let (guard, _) = self
                .shared
                .cond
                .wait_timeout(st, Duration::from_millis(50))
                .unwrap_or_else(|p| p.into_inner());
            st = guard;
        }
    }

    fn available_prefix(&self, max_bytes: usize) -> Vec<u8> {
        let path = if self.shared.output_path.exists() {
            self.shared.output_path.clone()
        } else {
            self.shared.part_path.clone()
        };
        let Ok(file) = File::open(&path) else {
            return Vec::new();
        };
        let mut buf = Vec::with_capacity(max_bytes.min(256 * 1024));
        let mut limited = file.take(max_bytes as u64);
        if limited.read_to_end(&mut buf).is_err() {
            return Vec::new();
        }
        buf
    }

    pub fn open_reader(&self) -> ProgressiveReader {
        ProgressiveReader {
            job: self.clone(),
            offset: 0,
            stop: None,
        }
    }

    pub fn open_reader_with_stop(&self, stop: Arc<AtomicBool>) -> ProgressiveReader {
        ProgressiveReader {
            job: self.clone(),
            offset: 0,
            stop: Some(stop),
        }
    }
}

/// Sequential reader over a progressive cache job. Blocks until more bytes are
/// downloaded; returns `Ok(0)` only once the complete file has been consumed or
/// the job was cancelled.
pub struct ProgressiveReader {
    job: ProgressiveJob,
    offset: u64,
    stop: Option<Arc<AtomicBool>>,
}

impl ProgressiveReader {
    pub fn offset(&self) -> u64 {
        self.offset
    }

    pub fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, String> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self
                .stop
                .as_ref()
                .map(|flag| flag.load(Ordering::SeqCst))
                .unwrap_or(false)
            {
                return Ok(0);
            }
            let status = self.job.status();
            let (path, complete_file) = if self.job.shared.output_path.exists() {
                (self.job.shared.output_path.clone(), true)
            } else if self.job.shared.part_path.exists() {
                (self.job.shared.part_path.clone(), false)
            } else {
                (PathBuf::new(), false)
            };
            if !path.as_os_str().is_empty() {
                if let Ok(mut file) = File::open(&path) {
                    if file.seek(SeekFrom::Start(self.offset)).is_ok() {
                        let cap = buf.len().min(PROGRESSIVE_CHUNK_BYTES);
                        match file.read(&mut buf[..cap]) {
                            Ok(0) => {
                                if complete_file {
                                    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
                                    if self.offset >= len {
                                        return Ok(0);
                                    }
                                }
                            }
                            Ok(n) => {
                                self.offset += n as u64;
                                return Ok(n);
                            }
                            Err(err) => {
                                return Err(format!("读取渐进缓存失败：{err}"));
                            }
                        }
                    }
                }
            }
            match status {
                ProgressiveStatus::Failed(err) => return Err(err),
                ProgressiveStatus::Cancelled => return Ok(0),
                ProgressiveStatus::Ready => {
                    let len = fs::metadata(&self.job.shared.output_path)
                        .map(|m| m.len())
                        .map_err(|_| "媒体缓存文件不存在".to_string())?;
                    if self.offset >= len {
                        return Ok(0);
                    }
                    // Race with rename/read: retry after a tiny pause.
                    std::thread::sleep(Duration::from_millis(2));
                }
                ProgressiveStatus::Pending
                | ProgressiveStatus::Downloading
                | ProgressiveStatus::Processing => {
                    let st = self.job.shared.lock_state();
                    let _ = self
                        .job
                        .shared
                        .cond
                        .wait_timeout(st, Duration::from_millis(25))
                        .unwrap_or_else(|p| p.into_inner());
                }
            }
        }
    }
}

struct CacheInner {
    cache_dir: PathBuf,
    max_bytes: AtomicU64,
    jobs: Mutex<HashMap<String, Arc<JobShared>>>,
    access: Mutex<HashMap<PathBuf, u64>>,
    access_seq: AtomicU64,
}

/// Progressive download / LRU cache manager. Cheap to clone (shared state).
#[derive(Clone)]
pub struct ProgressiveMediaCache {
    inner: Arc<CacheInner>,
}

impl Default for ProgressiveMediaCache {
    fn default() -> Self {
        Self::new(crate::util::data_dir().join("media-cache"))
    }
}

impl ProgressiveMediaCache {
    pub fn new(cache_dir: impl Into<PathBuf>) -> Self {
        Self::with_max_bytes(cache_dir, DEFAULT_PROGRESSIVE_CACHE_BYTES)
    }

    pub fn with_max_bytes(cache_dir: impl Into<PathBuf>, max_bytes: u64) -> Self {
        Self {
            inner: Arc::new(CacheInner {
                cache_dir: cache_dir.into(),
                max_bytes: AtomicU64::new(max_bytes.max(1)),
                jobs: Mutex::new(HashMap::new()),
                access: Mutex::new(HashMap::new()),
                access_seq: AtomicU64::new(0),
            }),
        }
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.inner.cache_dir.clone()
    }

    pub fn max_bytes(&self) -> u64 {
        self.inner.max_bytes.load(Ordering::Relaxed)
    }

    pub fn set_max_bytes(&self, max_bytes: u64) {
        self.inner
            .max_bytes
            .store(max_bytes.max(1), Ordering::Relaxed);
        let _ = self.evict_lru(None);
    }

    fn touch_path(&self, path: &Path) {
        let rank = self.inner.access_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let mut access = self.inner.access.lock().unwrap_or_else(|p| p.into_inner());
        access.insert(path.to_path_buf(), rank);
    }

    pub fn lookup_complete(&self, digest: &str) -> Option<PathBuf> {
        let output = self.inner.cache_dir.join(format!("{digest}.mp4"));
        let len = output.metadata().map(|m| m.len()).unwrap_or(0);
        if len == 0 {
            return None;
        }
        self.touch_path(&output);
        Some(output)
    }

    fn build_job_shared(
        &self,
        digest: &str,
        kind: CacheKind,
        status: ProgressiveStatus,
        downloaded: u64,
        total: u64,
    ) -> Arc<JobShared> {
        let cache_dir = self.inner.cache_dir.clone();
        Arc::new(JobShared {
            digest: digest.to_string(),
            kind,
            part_path: cache_dir.join(format!("{digest}.part")),
            raw_path: cache_dir.join(format!("{digest}.raw")),
            working_path: cache_dir.join(format!("{digest}.working.mp4")),
            output_path: cache_dir.join(format!("{digest}.mp4")),
            state: Mutex::new(JobState {
                status,
                downloaded,
                total,
                error: String::new(),
            }),
            cond: Condvar::new(),
            cancel: AtomicBool::new(false),
        })
    }

    /// Start (or reuse) the background download for `request`.
    pub fn ensure_download(&self, request: ProgressiveRequest) -> Result<ProgressiveJob, String> {
        let digest = request.digest();
        let kind = request.cache_kind();

        {
            let mut jobs = self.inner.jobs.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(existing) = jobs.get(&digest) {
                let status = existing.status();
                match status {
                    ProgressiveStatus::Ready if existing.output_path.exists() => {
                        self.touch_path(&existing.output_path);
                        return Ok(ProgressiveJob {
                            shared: Arc::clone(existing),
                        });
                    }
                    ProgressiveStatus::Pending
                    | ProgressiveStatus::Downloading
                    | ProgressiveStatus::Processing => {
                        return Ok(ProgressiveJob {
                            shared: Arc::clone(existing),
                        });
                    }
                    _ => {
                        jobs.remove(&digest);
                    }
                }
            }
        }

        if let Some(output) = self.lookup_complete(&digest) {
            let len = output.metadata().map(|m| m.len()).unwrap_or(0);
            let shared = self.build_job_shared(&digest, kind, ProgressiveStatus::Ready, len, len);
            let job = ProgressiveJob {
                shared: Arc::clone(&shared),
            };
            let mut jobs = self.inner.jobs.lock().unwrap_or_else(|p| p.into_inner());
            jobs.insert(digest, shared);
            return Ok(job);
        }

        fs::create_dir_all(&self.inner.cache_dir)
            .map_err(|e| format!("无法创建媒体缓存目录：{e}"))?;

        let shared = self.build_job_shared(&digest, kind, ProgressiveStatus::Pending, 0, 0);
        let job = ProgressiveJob {
            shared: Arc::clone(&shared),
        };
        {
            let mut jobs = self.inner.jobs.lock().unwrap_or_else(|p| p.into_inner());
            jobs.insert(digest.clone(), Arc::clone(&shared));
        }

        let cache = self.clone();
        let thread_shared = Arc::clone(&shared);
        let thread_name = format!("hg-media-cache-{}", &digest[..8.min(digest.len())]);
        let spawned = std::thread::Builder::new()
            .name(thread_name)
            .spawn(move || run_progressive_job(cache, thread_shared, request));
        if let Err(err) = spawned {
            let message = format!("无法启动媒体缓存线程：{err}");
            finish_failed(&shared, message.clone());
            return Err(message);
        }
        Ok(job)
    }

    /// Evict oldest-accessed completed cache files until total bytes fit the
    /// configured capacity. `keep` (the actively playing file) is preserved.
    pub fn evict_lru(&self, keep: Option<&Path>) -> Vec<PathBuf> {
        let dir = &self.inner.cache_dir;
        let Ok(read_dir) = fs::read_dir(dir) else {
            return Vec::new();
        };
        let access_snapshot = self
            .inner
            .access
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let mut entries: Vec<(PathBuf, u64, u64, SystemTime)> = Vec::new();
        for entry in read_dir.flatten() {
            let path = entry.path();
            let is_mp4 = path
                .extension()
                .and_then(|s| s.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("mp4"))
                .unwrap_or(false);
            if !is_mp4 {
                continue;
            }
            if path
                .file_name()
                .and_then(|s| s.to_str())
                .map(|n| n.ends_with(".working.mp4"))
                .unwrap_or(false)
            {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() || meta.len() == 0 {
                continue;
            }
            let rank = access_snapshot.get(&path).copied().unwrap_or(0);
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            let accessed = meta.accessed().unwrap_or(modified);
            let stamp = if accessed > modified {
                accessed
            } else {
                modified
            };
            entries.push((path, meta.len(), rank, stamp));
        }
        let max_bytes = self.max_bytes();
        let mut total: u64 = entries.iter().map(|e| e.1).sum();
        if total <= max_bytes {
            return Vec::new();
        }
        entries.sort_by(|a, b| {
            if a.2 != b.2 {
                a.2.cmp(&b.2)
            } else {
                a.3.cmp(&b.3)
            }
        });
        let mut removed = Vec::new();
        for (path, size, _, _) in entries {
            if total <= max_bytes {
                break;
            }
            if let Some(keep_path) = keep {
                if path == keep_path {
                    continue;
                }
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(size);
                self.inner
                    .access
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&path);
                removed.push(path);
            }
        }
        removed
    }

    pub fn stats(&self) -> ProgressiveCacheStats {
        let mut entries = 0usize;
        let mut bytes = 0u64;
        if let Ok(read_dir) = fs::read_dir(&self.inner.cache_dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                let is_mp4 = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|ext| ext.eq_ignore_ascii_case("mp4"))
                    .unwrap_or(false);
                if !is_mp4
                    || path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .map(|n| n.ends_with(".working.mp4"))
                        .unwrap_or(false)
                {
                    continue;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if meta.is_file() && meta.len() > 0 {
                    entries += 1;
                    bytes += meta.len();
                }
            }
        }
        let jobs = self.inner.jobs.lock().unwrap_or_else(|p| p.into_inner());
        let active_jobs = jobs
            .values()
            .filter(|j| {
                matches!(
                    j.status(),
                    ProgressiveStatus::Pending
                        | ProgressiveStatus::Downloading
                        | ProgressiveStatus::Processing
                )
            })
            .count();
        ProgressiveCacheStats {
            cache_dir: self.inner.cache_dir.to_string_lossy().to_string(),
            entries,
            bytes,
            max_bytes: self.max_bytes(),
            active_jobs,
            total_jobs: jobs.len(),
        }
    }

    pub fn cancel_all(&self) {
        let jobs = self.inner.jobs.lock().unwrap_or_else(|p| p.into_inner());
        for job in jobs.values() {
            if matches!(
                job.status(),
                ProgressiveStatus::Pending
                    | ProgressiveStatus::Downloading
                    | ProgressiveStatus::Processing
            ) {
                job.cancel.store(true, Ordering::SeqCst);
                let mut st = job.lock_state();
                st.status = ProgressiveStatus::Cancelled;
                job.cond.notify_all();
            }
        }
    }
}

fn cache_registry() -> &'static Mutex<HashMap<PathBuf, ProgressiveMediaCache>> {
    static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, ProgressiveMediaCache>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Shared progressive cache manager for a specific cache directory.
pub fn progressive_cache_for(cache_dir: &Path) -> ProgressiveMediaCache {
    let key = cache_dir.to_path_buf();
    let mut registry = cache_registry().lock().unwrap_or_else(|p| p.into_inner());
    registry
        .entry(key.clone())
        .or_insert_with(|| ProgressiveMediaCache::new(key))
        .clone()
}

pub fn default_progressive_cache() -> ProgressiveMediaCache {
    progressive_cache_for(&crate::util::data_dir().join("media-cache"))
}

enum JobFailure {
    Cancelled,
    Failed(String),
}

fn set_job_status(shared: &Arc<JobShared>, status: ProgressiveStatus) {
    let mut st = shared.lock_state();
    st.status = status;
    shared.cond.notify_all();
}

fn update_job_progress(shared: &Arc<JobShared>, downloaded: u64, total: u64) {
    let mut st = shared.lock_state();
    st.downloaded = downloaded;
    if total > 0 {
        st.total = total;
    }
    shared.cond.notify_all();
}

fn finish_failed(shared: &Arc<JobShared>, message: String) {
    let mut st = shared.lock_state();
    if is_in_flight(&st.status) && !shared.cancel.load(Ordering::SeqCst) {
        st.status = ProgressiveStatus::Failed(message.clone());
        st.error = message;
    }
    shared.cond.notify_all();
}

fn finish_cancelled(shared: &Arc<JobShared>) {
    let mut st = shared.lock_state();
    if !matches!(st.status, ProgressiveStatus::Ready) {
        st.status = ProgressiveStatus::Cancelled;
    }
    shared.cond.notify_all();
}

fn finish_ready(shared: &Arc<JobShared>, bytes: u64, total: u64) {
    let mut st = shared.lock_state();
    st.status = ProgressiveStatus::Ready;
    st.downloaded = bytes;
    if total > 0 {
        st.total = total;
    }
    st.error.clear();
    shared.cond.notify_all();
}

fn is_in_flight(status: &ProgressiveStatus) -> bool {
    matches!(
        status,
        ProgressiveStatus::Pending | ProgressiveStatus::Downloading | ProgressiveStatus::Processing
    )
}

fn run_progressive_job(
    cache: ProgressiveMediaCache,
    shared: Arc<JobShared>,
    request: ProgressiveRequest,
) {
    if shared.cancel.load(Ordering::SeqCst) {
        finish_cancelled(&shared);
        return;
    }
    set_job_status(&shared, ProgressiveStatus::Downloading);
    match shared.kind.clone() {
        CacheKind::DirectMp4 => run_direct_mp4_job(&cache, &shared, &request),
        CacheKind::Remux(ext) => run_remux_job(&cache, &shared, &request, &ext),
        CacheKind::Hls => run_hls_job(&cache, &shared, &request),
    }
}

fn download_to_part(
    shared: &Arc<JobShared>,
    request: &ProgressiveRequest,
    destination: &Path,
) -> Result<u64, JobFailure> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| JobFailure::Failed(format!("无法创建媒体缓存目录：{e}")))?;
    }
    let _ = fs::remove_file(destination);
    let client =
        hg_net::http::build_client(&request.proxy_mode, 120_000).map_err(JobFailure::Failed)?;
    let mut builder = client.get(&request.url).timeout(Duration::from_secs(300));
    for (k, v) in &request.headers {
        let lower_k = k.to_ascii_lowercase();
        if matches!(lower_k.as_str(), "host" | "content-length" | "connection") {
            continue;
        }
        builder = builder.header(k.as_str(), v.as_str());
    }
    let mut resp = builder
        .send()
        .map_err(|e| JobFailure::Failed(format!("媒体下载失败：{e}")))?;
    if !resp.status().is_success() {
        return Err(JobFailure::Failed(format!(
            "媒体下载失败（HTTP {}）",
            resp.status().as_u16()
        )));
    }
    let total = resp.content_length().unwrap_or(0);
    update_job_progress(shared, 0, total);
    let mut file = File::create(destination)
        .map_err(|e| JobFailure::Failed(format!("无法写入媒体缓存：{e}")))?;
    let mut buf = vec![0u8; PROGRESSIVE_CHUNK_BYTES];
    let mut downloaded = 0u64;
    loop {
        if shared.cancel.load(Ordering::SeqCst) {
            drop(file);
            let _ = fs::remove_file(destination);
            return Err(JobFailure::Cancelled);
        }
        match resp.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Err(e) = file.write_all(&buf[..n]) {
                    drop(file);
                    let _ = fs::remove_file(destination);
                    return Err(JobFailure::Failed(format!("无法写入媒体缓存：{e}")));
                }
                downloaded += n as u64;
                update_job_progress(shared, downloaded, total);
            }
            Err(e) => {
                drop(file);
                let _ = fs::remove_file(destination);
                if shared.cancel.load(Ordering::SeqCst) {
                    return Err(JobFailure::Cancelled);
                }
                return Err(JobFailure::Failed(format!("媒体下载中断：{e}")));
            }
        }
    }
    if shared.cancel.load(Ordering::SeqCst) {
        drop(file);
        let _ = fs::remove_file(destination);
        return Err(JobFailure::Cancelled);
    }
    if downloaded == 0 {
        drop(file);
        let _ = fs::remove_file(destination);
        return Err(JobFailure::Failed("媒体下载失败：响应内容为空".into()));
    }
    file.sync_all().ok();
    drop(file);
    Ok(downloaded)
}

fn cleanup_job_artifacts(shared: &JobShared) {
    let _ = fs::remove_file(&shared.part_path);
    let _ = fs::remove_file(&shared.raw_path);
    let _ = fs::remove_file(&shared.working_path);
}

fn run_direct_mp4_job(
    cache: &ProgressiveMediaCache,
    shared: &Arc<JobShared>,
    request: &ProgressiveRequest,
) {
    match download_to_part(shared, request, &shared.part_path) {
        Ok(bytes) => {
            if shared.cancel.load(Ordering::SeqCst) {
                cleanup_job_artifacts(shared);
                finish_cancelled(shared);
                return;
            }
            if let Err(err) = fs::rename(&shared.part_path, &shared.output_path) {
                cleanup_job_artifacts(shared);
                finish_failed(shared, format!("媒体缓存落盘失败：{err}"));
                return;
            }
            cache.touch_path(&shared.output_path);
            finish_ready(shared, bytes, bytes);
            cache.evict_lru(Some(&shared.output_path));
        }
        Err(JobFailure::Cancelled) => {
            cleanup_job_artifacts(shared);
            finish_cancelled(shared);
        }
        Err(JobFailure::Failed(message)) => {
            cleanup_job_artifacts(shared);
            finish_failed(shared, message);
        }
    }
}

fn run_remux_job(
    cache: &ProgressiveMediaCache,
    shared: &Arc<JobShared>,
    request: &ProgressiveRequest,
    ext: &str,
) {
    match download_to_part(shared, request, &shared.part_path) {
        Ok(_bytes) => {
            if shared.cancel.load(Ordering::SeqCst) {
                cleanup_job_artifacts(shared);
                finish_cancelled(shared);
                return;
            }
            let _ = fs::remove_file(&shared.raw_path);
            if let Err(err) = fs::rename(&shared.part_path, &shared.raw_path) {
                cleanup_job_artifacts(shared);
                finish_failed(shared, format!("媒体缓存落盘失败：{err}"));
                return;
            }
            set_job_status(shared, ProgressiveStatus::Processing);
            let raw_string = shared.raw_path.to_string_lossy().to_string();
            let out_string = shared.working_path.to_string_lossy().to_string();
            let copy_args = hg_media::hls::remux_direct_copy_args(&raw_string, &out_string);
            let mut result = run_ffmpeg_cancellable(&request.ffmpeg, &copy_args, &shared.cancel);
            if shared.cancel.load(Ordering::SeqCst) {
                cleanup_job_artifacts(shared);
                finish_cancelled(shared);
                return;
            }
            if result.is_err() {
                let _ = fs::remove_file(&shared.working_path);
                let transcode_args =
                    hg_media::hls::remux_direct_transcode_args(&raw_string, &out_string);
                result = run_ffmpeg_cancellable(&request.ffmpeg, &transcode_args, &shared.cancel);
            }
            if shared.cancel.load(Ordering::SeqCst) {
                cleanup_job_artifacts(shared);
                finish_cancelled(shared);
                return;
            }
            match result {
                Ok(()) => {
                    let size = fs::metadata(&shared.working_path)
                        .map(|m| m.len())
                        .unwrap_or(0);
                    if size == 0 {
                        cleanup_job_artifacts(shared);
                        finish_failed(shared, format!("视频转换后没有生成有效 MP4（{ext}）"));
                        return;
                    }
                    let _ = fs::remove_file(&shared.raw_path);
                    if let Err(err) = fs::rename(&shared.working_path, &shared.output_path) {
                        cleanup_job_artifacts(shared);
                        finish_failed(shared, format!("媒体缓存落盘失败：{err}"));
                        return;
                    }
                    cache.touch_path(&shared.output_path);
                    finish_ready(shared, size, size);
                    cache.evict_lru(Some(&shared.output_path));
                }
                Err(err) => {
                    cleanup_job_artifacts(shared);
                    let message = if err.starts_with("无法启动 ffmpeg") || err == "已取消" {
                        err
                    } else {
                        format!("视频封装失败：{err}")
                    };
                    finish_failed(shared, message);
                }
            }
        }
        Err(JobFailure::Cancelled) => {
            cleanup_job_artifacts(shared);
            finish_cancelled(shared);
        }
        Err(JobFailure::Failed(message)) => {
            cleanup_job_artifacts(shared);
            finish_failed(shared, message);
        }
    }
}

fn run_hls_job(
    cache: &ProgressiveMediaCache,
    shared: &Arc<JobShared>,
    request: &ProgressiveRequest,
) {
    set_job_status(shared, ProgressiveStatus::Processing);
    let headers_for_fetch = request.headers.clone();
    let proxy = request.proxy_mode.clone();
    let cancel_for_fetch = Arc::clone(shared);
    let cancel_for_run = Arc::clone(shared);
    let output = shared.working_path.clone();
    let result = hg_media::hls::remux_hls_with(
        &request.url,
        &output,
        Some(&request.ffmpeg),
        &request.headers,
        |href, hdrs| {
            if cancel_for_fetch.cancel.load(Ordering::SeqCst) {
                return Err("已取消".into());
            }
            let mut req = hg_net::http::HttpRequest::get(href)
                .timeout_ms(60_000)
                .max_redirects(5)
                .max_bytes(64 * 1024 * 1024);
            for (k, v) in headers_for_fetch.iter().chain(hdrs.iter()) {
                req = req.header(k, v);
            }
            let resp = hg_net::http::request(&proxy, &req)?;
            Ok(hg_media::hls::HlsFetchResponse::new(
                resp.status,
                resp.headers.into_iter().collect(),
                resp.body,
            ))
        },
        |program, args| run_ffmpeg_cancellable(program, args, &cancel_for_run.cancel),
        None,
    );
    if shared.cancel.load(Ordering::SeqCst) {
        cleanup_job_artifacts(shared);
        finish_cancelled(shared);
        return;
    }
    match result {
        Ok(()) => {
            let size = fs::metadata(&shared.working_path)
                .map(|m| m.len())
                .unwrap_or(0);
            if size == 0 {
                cleanup_job_artifacts(shared);
                finish_failed(shared, "HLS 没有生成有效视频".into());
                return;
            }
            if let Err(err) = fs::rename(&shared.working_path, &shared.output_path) {
                cleanup_job_artifacts(shared);
                finish_failed(shared, format!("媒体缓存落盘失败：{err}"));
                return;
            }
            cache.touch_path(&shared.output_path);
            finish_ready(shared, size, size);
            cache.evict_lru(Some(&shared.output_path));
        }
        Err(err) => {
            cleanup_job_artifacts(shared);
            finish_failed(shared, err);
        }
    }
}

fn run_ffmpeg_cancellable(
    program: &str,
    args: &[String],
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    configure_process_group(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("无法启动 ffmpeg：{e}"))?;
    let stderr_pipe = child.stderr.take();
    let stderr_handle = std::thread::Builder::new()
        .name("hg-ffmpeg-stderr".into())
        .spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = stderr_pipe {
                let _ = pipe.read_to_string(&mut text);
            }
            text
        })
        .ok();
    let status = loop {
        if cancel.load(Ordering::SeqCst) {
            terminate_child_tree(&mut child);
            if let Some(handle) = stderr_handle {
                let _ = handle.join();
            }
            return Err("已取消".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(err) => {
                terminate_child_tree(&mut child);
                if let Some(handle) = stderr_handle {
                    let _ = handle.join();
                }
                return Err(format!("视频封装进程异常：{err}"));
            }
        }
    };
    let stderr = stderr_handle
        .map(|h| h.join().unwrap_or_default())
        .unwrap_or_default();
    if status.success() {
        Ok(())
    } else {
        Err(stderr.trim().to_string())
    }
}

// ---------------------------------------------------------------------------
// Non-blocking media preparation handle
// ---------------------------------------------------------------------------

/// Snapshot of a prepared media source returned by `MediaPrepareHandle`.
#[derive(Clone, Debug)]
pub struct PreparedMedia {
    /// Final local cache path. When `progressive` is true this path may not
    /// exist yet; playback should use the live progressive pipe instead.
    pub local_path: String,
    pub cache_hit: bool,
    pub keep_key: bool,
    pub progressive: bool,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub digest: String,
}

impl PreparedMedia {
    pub fn is_complete(&self) -> bool {
        !self.progressive
    }
}

enum PrepareInner {
    Immediate(Result<PreparedMedia, String>),
    Job {
        job: ProgressiveJob,
        keep_key: bool,
        kind: CacheKind,
        digest: String,
        cache_hit: bool,
    },
}

/// Non-blocking handle returned by `prepare_media_async`. Poll `progress`,
/// `status_label`/`try_take` from the UI thread; never blocks unless `wait` is
/// explicitly called.
#[derive(Clone)]
pub struct MediaPrepareHandle {
    inner: Arc<PrepareInner>,
}

impl MediaPrepareHandle {
    pub fn from_prepared(media: PreparedMedia) -> Self {
        Self {
            inner: Arc::new(PrepareInner::Immediate(Ok(media))),
        }
    }

    pub fn ready_local(path: &str) -> Self {
        Self::from_prepared(PreparedMedia {
            local_path: path.to_string(),
            cache_hit: false,
            keep_key: false,
            progressive: false,
            downloaded_bytes: 0,
            total_bytes: None,
            digest: String::new(),
        })
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(PrepareInner::Immediate(Err(message.into()))),
        }
    }

    fn for_job(
        job: ProgressiveJob,
        keep_key: bool,
        kind: CacheKind,
        digest: String,
        cache_hit: bool,
    ) -> Self {
        Self {
            inner: Arc::new(PrepareInner::Job {
                job,
                keep_key,
                kind,
                digest,
                cache_hit,
            }),
        }
    }

    fn job(&self) -> Option<&ProgressiveJob> {
        match self.inner.as_ref() {
            PrepareInner::Job { job, .. } => Some(job),
            PrepareInner::Immediate(_) => None,
        }
    }

    pub fn progress(&self) -> f32 {
        match self.inner.as_ref() {
            PrepareInner::Immediate(Ok(_)) => 1.0,
            PrepareInner::Immediate(Err(_)) => 0.0,
            PrepareInner::Job { job, .. } => job.progress(),
        }
    }

    pub fn downloaded_bytes(&self) -> u64 {
        self.job().map(|j| j.downloaded_bytes()).unwrap_or(0)
    }

    pub fn total_bytes(&self) -> Option<u64> {
        self.job().and_then(|j| j.total_bytes())
    }

    pub fn status_label(&self) -> String {
        match self.inner.as_ref() {
            PrepareInner::Immediate(Ok(_)) => "媒体已就绪".into(),
            PrepareInner::Immediate(Err(err)) => format!("准备失败：{err}"),
            PrepareInner::Job { job, .. } => job.status_label(),
        }
    }

    pub fn prepare_status_label(&self) -> String {
        self.status_label()
    }

    pub fn is_cancelled(&self) -> bool {
        match self.inner.as_ref() {
            PrepareInner::Immediate(_) => false,
            PrepareInner::Job { job, .. } => job.is_cancelled(),
        }
    }

    pub fn is_failed(&self) -> bool {
        match self.inner.as_ref() {
            PrepareInner::Immediate(result) => result.is_err(),
            PrepareInner::Job { job, .. } => matches!(
                job.status(),
                ProgressiveStatus::Failed(_) | ProgressiveStatus::Cancelled
            ),
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.try_take(), Some(Ok(_)))
    }

    /// Cancel an in-flight background download/remux.
    pub fn cancel(&self) {
        if let PrepareInner::Job { job, .. } = self.inner.as_ref() {
            job.cancel();
        }
    }

    fn snapshot(&self) -> Option<Result<PreparedMedia, String>> {
        match self.inner.as_ref() {
            PrepareInner::Immediate(result) => Some(result.clone()),
            PrepareInner::Job {
                job,
                keep_key,
                kind,
                digest,
                cache_hit,
                ..
            } => match job.status() {
                ProgressiveStatus::Ready => {
                    let len = job.downloaded_bytes();
                    let total = job.total_bytes().or(Some(len));
                    Some(Ok(PreparedMedia {
                        local_path: job.output_path().to_string_lossy().to_string(),
                        cache_hit: *cache_hit,
                        keep_key: *keep_key,
                        progressive: false,
                        downloaded_bytes: len,
                        total_bytes: total,
                        digest: digest.clone(),
                    }))
                }
                ProgressiveStatus::Failed(err) => Some(Err(err)),
                ProgressiveStatus::Cancelled => Some(Err("已取消媒体缓冲".into())),
                ProgressiveStatus::Pending | ProgressiveStatus::Processing => None,
                ProgressiveStatus::Downloading => {
                    if matches!(kind, CacheKind::DirectMp4) {
                        let downloaded = job.downloaded_bytes();
                        if downloaded >= PROGRESSIVE_PREBUFFER_BYTES {
                            let prefix = job.available_prefix(256 * 1024);
                            if mp4_moov_position(&prefix) == Some(true) {
                                return Some(Ok(PreparedMedia {
                                    local_path: job.output_path().to_string_lossy().to_string(),
                                    cache_hit: *cache_hit,
                                    keep_key: *keep_key,
                                    progressive: true,
                                    downloaded_bytes: downloaded,
                                    total_bytes: job.total_bytes(),
                                    digest: digest.clone(),
                                }));
                            }
                        }
                    }
                    None
                }
            },
        }
    }

    /// Non-blocking poll for a playable result.
    pub fn try_take(&self) -> Option<Result<PreparedMedia, String>> {
        self.snapshot()
    }

    /// Block until the cache file is completely materialized on disk (use
    /// `try_take`/`is_ready` for non-blocking progressive playability).
    pub fn wait(&self) -> Result<PreparedMedia, String> {
        match self.inner.as_ref() {
            PrepareInner::Immediate(result) => return result.clone(),
            PrepareInner::Job { .. } => {}
        }
        loop {
            if let Some(result) = self.try_take() {
                match result {
                    Ok(media) if media.progressive => {}
                    other => return other,
                }
            }
            if let Some(job) = self.job() {
                let _ = job.wait_timeout(Duration::from_millis(50));
            }
        }
    }

    /// Block for at most `timeout` waiting for a completely materialized file.
    pub fn wait_timeout(&self, timeout: Duration) -> Option<Result<PreparedMedia, String>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(result) = self.try_take() {
                match result {
                    Ok(media) if media.progressive => {}
                    other => return Some(other),
                }
            }
            if Instant::now() >= deadline {
                return None;
            }
            let job = self.job()?;
            let remaining = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(50));
            let _ = job.wait_timeout(remaining);
        }
    }
}

/// Parse top-level MP4 boxes in `header_bytes` to determine whether `moov`
/// appears before `mdat`. Returns `Some(true)` for faststart (moov first),
/// `Some(false)` for moov-at-end, or `None` when more bytes are needed / not
/// a recognizable MP4 prefix.
pub fn mp4_moov_position(header_bytes: &[u8]) -> Option<bool> {
    if header_bytes.len() < 8 || &header_bytes[4..8] != b"ftyp" {
        return None;
    }
    let mut offset = 0usize;
    while offset + 8 <= header_bytes.len() {
        let size32 = u32::from_be_bytes(header_bytes[offset..offset + 4].try_into().ok()?) as u64;
        let box_type = &header_bytes[offset + 4..offset + 8];
        let (size, header_len) = if size32 == 1 {
            if offset + 16 > header_bytes.len() {
                return None;
            }
            let large = u64::from_be_bytes(header_bytes[offset + 8..offset + 16].try_into().ok()?);
            (large, 16usize)
        } else if size32 == 0 {
            (0u64, 8usize)
        } else {
            (size32, 8usize)
        };
        if box_type == b"moov" {
            return Some(true);
        }
        if box_type == b"mdat" {
            return Some(false);
        }
        if size == 0 || size < header_len as u64 {
            return None;
        }
        let next = offset.checked_add(size as usize)?;
        if next > header_bytes.len() {
            return None;
        }
        offset = next;
    }
    None
}

// ---------------------------------------------------------------------------
// Frame enhancement / ambient blur (fixed-point, scratch-buffer reuse)
// ---------------------------------------------------------------------------

const ENHANCE_ORIGINAL: u8 = 0;
const ENHANCE_SHARPEN: u8 = 1;
const ENHANCE_ANIME4K: u8 = 2;

fn normalize_enhance_mode(mode: &str) -> u8 {
    match mode {
        "sharpen" => ENHANCE_SHARPEN,
        "anime4k" => ENHANCE_ANIME4K,
        _ => ENHANCE_ORIGINAL,
    }
}

fn normalize_enhance_strength(strength: f32) -> f32 {
    if strength.is_finite() {
        strength.clamp(0.0, 100.0)
    } else {
        50.0
    }
}

/// Reusable buffers for `enhance_buffers`, avoiding per-frame allocations.
#[derive(Debug, Default)]
pub struct EnhanceScratch {
    upsample: Vec<u8>,
}

impl EnhanceScratch {
    pub fn new() -> Self {
        Self::default()
    }
}

fn enhance_amount(mode: u8, strength: f32) -> f32 {
    let normalized = normalize_enhance_strength(strength);
    let adjusted = if mode == ENHANCE_ANIME4K {
        normalized * 0.65
    } else {
        normalized
    };
    // Matches `sharpen_kernel`: normalized strength (clamped again) / 100 * 0.7.
    adjusted.clamp(0.0, 100.0) / 100.0 * 0.7
}

/// 2× bilinear upscale specialized for the fixed 0/0.5 weights at 2× scale,
/// using exact integer rounding (matches the previous f32 implementation).
fn bilinear_upscale_2x(src: &[u8], w: usize, h: usize, dst: &mut [u8]) {
    let nw = w * 2;
    let nh = h * 2;
    if w == 0 || h == 0 || src.len() < w * h * 4 || dst.len() < nw * nh * 4 {
        return;
    }
    let dst_stride = nw * 4;
    for y in 0..nh {
        let y0 = (y >> 1).min(h - 1);
        let y1 = (y0 + 1).min(h - 1);
        let even_y = y & 1 == 0;
        let row0 = y0 * w * 4;
        let row1 = y1 * w * 4;
        let out_base = y * dst_stride;
        for x in 0..nw {
            let x0 = (x >> 1).min(w - 1);
            let x1 = (x0 + 1).min(w - 1);
            let even_x = x & 1 == 0;
            let i00 = row0 + x0 * 4;
            let i01 = row0 + x1 * 4;
            let i10 = row1 + x0 * 4;
            let i11 = row1 + x1 * 4;
            let di = out_base + x * 4;
            if even_x && even_y {
                dst[di..di + 4].copy_from_slice(&src[i00..i00 + 4]);
            } else if even_y {
                for c in 0..4 {
                    let sum = src[i00 + c] as u32 + src[i01 + c] as u32;
                    dst[di + c] = ((sum + 1) >> 1) as u8;
                }
            } else if even_x {
                for c in 0..4 {
                    let sum = src[i00 + c] as u32 + src[i10 + c] as u32;
                    dst[di + c] = ((sum + 1) >> 1) as u8;
                }
            } else {
                for c in 0..4 {
                    let sum = src[i00 + c] as u32
                        + src[i01 + c] as u32
                        + src[i10 + c] as u32
                        + src[i11 + c] as u32;
                    dst[di + c] = ((sum + 2) >> 2) as u8;
                }
            }
        }
    }
}

/// Fixed-point 3×3 cross sharpen convolution (alpha preserved).
fn sharpen_rgba(src: &[u8], dst: &mut [u8], w: usize, h: usize, amount: f32) {
    if w == 0 || h == 0 || src.len() < w * h * 4 || dst.len() < w * h * 4 {
        return;
    }
    if amount <= 0.0 || w < 3 || h < 3 {
        dst[..w * h * 4].copy_from_slice(&src[..w * h * 4]);
        return;
    }
    dst[..w * h * 4].copy_from_slice(&src[..w * h * 4]);
    const SCALE: i64 = 1 << 16;
    let center_i = ((1.0f32 + 4.0 * amount) * SCALE as f32).round() as i64;
    let side_i = (amount * SCALE as f32).round() as i64;
    let stride = w * 4;
    for y in 1..h - 1 {
        let up = (y - 1) * stride;
        let mid = y * stride;
        let down = (y + 1) * stride;
        for x in 1..w - 1 {
            let c = mid + x * 4;
            let l = c - 4;
            let r = c + 4;
            let u = up + x * 4;
            let d = down + x * 4;
            for ch in 0..3 {
                let center = src[c + ch] as i64;
                let sides = src[l + ch] as i64
                    + src[r + ch] as i64
                    + src[u + ch] as i64
                    + src[d + ch] as i64;
                let sum = center_i * center - side_i * sides;
                let value = if sum >= 0 {
                    (sum + (SCALE / 2)) / SCALE
                } else {
                    (sum - (SCALE / 2)) / SCALE
                };
                dst[c + ch] = value.clamp(0, 255) as u8;
            }
        }
    }
}

/// Enhance `raw` in place/into `out` reusing `scratch`. Returns output width
/// and height. When the mode is original, `raw` and `out` are swapped so the
/// decoded frame flows through with zero copies.
pub fn enhance_buffers(
    raw: &mut Vec<u8>,
    width: u32,
    height: u32,
    mode: u8,
    strength: f32,
    scratch: &mut EnhanceScratch,
    out: &mut Vec<u8>,
) -> (u32, u32) {
    let w = width.max(1) as usize;
    let h = height.max(1) as usize;
    let src_len = w * h * 4;
    if mode == ENHANCE_ORIGINAL || raw.len() < src_len {
        std::mem::swap(raw, out);
        return (width.max(1), height.max(1));
    }
    let amount = enhance_amount(mode, strength);
    if mode == ENHANCE_ANIME4K {
        let nw = w * 2;
        let nh = h * 2;
        let up_len = nw * nh * 4;
        if scratch.upsample.len() < up_len {
            scratch.upsample.resize(up_len, 0);
        }
        bilinear_upscale_2x(&raw[..src_len], w, h, &mut scratch.upsample[..up_len]);
        if amount <= 0.0 {
            std::mem::swap(&mut scratch.upsample, out);
            out.truncate(up_len);
            return ((nw) as u32, (nh) as u32);
        }
        if out.len() < up_len {
            out.resize(up_len, 0);
        }
        sharpen_rgba(
            &scratch.upsample[..up_len],
            &mut out[..up_len],
            nw,
            nh,
            amount,
        );
        out.truncate(up_len);
        ((nw) as u32, (nh) as u32)
    } else {
        if out.len() < src_len {
            out.resize(src_len, 0);
        }
        sharpen_rgba(&raw[..src_len], &mut out[..src_len], w, h, amount);
        out.truncate(src_len);
        (width.max(1), height.max(1))
    }
}

/// Real CPU pixel enhancement used for both sharpen and Anime4K 2x pipeline:
/// the latter performs a 2x bilinear upscale before the sharpen convolution.
pub fn enhance_frame(frame: &Frame, mode: &str, strength: f32) -> Frame {
    let mode_code = normalize_enhance_mode(mode);
    if mode_code == ENHANCE_ORIGINAL {
        return frame.clone();
    }
    let normalized_strength = normalize_enhance_strength(strength);
    let mut scratch = EnhanceScratch::new();
    let mut raw = frame.rgba.clone();
    let mut out = Vec::new();
    let (width, height) = enhance_buffers(
        &mut raw,
        frame.width,
        frame.height,
        mode_code,
        normalized_strength,
        &mut scratch,
        &mut out,
    );
    Frame {
        width,
        height,
        rgba: out,
    }
}

/// Box-downsample a frame to the 40×24 ambient backdrop.
pub fn ambient_blur_rgba(src: &[u8], width: u32, height: u32, dst: &mut [u8]) {
    const COLS: usize = 40;
    const ROWS: usize = 24;
    if dst.len() < COLS * ROWS * 4 {
        return;
    }
    let w = width.max(1) as usize;
    let h = height.max(1) as usize;
    if src.len() < w * h * 4 {
        dst[..COLS * ROWS * 4].fill(0);
        return;
    }
    let mut x_bounds = [(0usize, 1usize); COLS];
    for (gx, slot) in x_bounds.iter_mut().enumerate() {
        let x0 = gx * w / COLS;
        let x1 = (((gx + 1) * w / COLS).max(x0 + 1)).min(w);
        *slot = (x0, x1);
    }
    let mut y_bounds = [(0usize, 1usize); ROWS];
    for (gy, slot) in y_bounds.iter_mut().enumerate() {
        let y0 = gy * h / ROWS;
        let y1 = (((gy + 1) * h / ROWS).max(y0 + 1)).min(h);
        *slot = (y0, y1);
    }
    let src_stride = w * 4;
    for (gy, &(y0, y1)) in y_bounds.iter().enumerate() {
        for (gx, &(x0, x1)) in x_bounds.iter().enumerate() {
            let mut sum = [0u32; 4];
            let mut count = 0u32;
            for y in y0..y1 {
                let row = y * src_stride;
                for x in x0..x1 {
                    let idx = row + x * 4;
                    sum[0] += src[idx] as u32;
                    sum[1] += src[idx + 1] as u32;
                    sum[2] += src[idx + 2] as u32;
                    sum[3] += src[idx + 3] as u32;
                    count += 1;
                }
            }
            let di = (gy * COLS + gx) * 4;
            let divisor = count.max(1);
            dst[di] = (sum[0] / divisor) as u8;
            dst[di + 1] = (sum[1] / divisor) as u8;
            dst[di + 2] = (sum[2] / divisor) as u8;
            dst[di + 3] = (sum[3] / divisor) as u8;
        }
    }
}

/// Compute the 40×24 ambient backdrop Frame for `frame`.
pub fn compute_ambient_frame(frame: &Frame) -> Frame {
    let mut rgba = vec![0u8; 40 * 24 * 4];
    ambient_blur_rgba(&frame.rgba, frame.width, frame.height, &mut rgba);
    Frame {
        width: 40,
        height: 24,
        rgba,
    }
}

// ---------------------------------------------------------------------------
// Audio pipeline helpers
// ---------------------------------------------------------------------------

fn rate_or_default(rate: f32) -> f32 {
    if rate.is_finite() && rate > 0.0 {
        rate.clamp(0.25, 4.0)
    } else {
        1.0
    }
}

fn atempo_chain(speed: f32) -> String {
    let mut remain = speed;
    let mut chain: Vec<String> = Vec::new();
    while remain > 2.0 {
        chain.push("atempo=2.0".into());
        remain /= 2.0;
    }
    while remain < 0.5 {
        chain.push("atempo=0.5".into());
        remain /= 0.5;
    }
    chain.push(format!("atempo={remain:.4}"));
    chain.join(",")
}

fn audio_filters(volume: f32, speed: f32) -> Vec<String> {
    let vol = volume.clamp(0.0, 1.0);
    let mut filters: Vec<String> = Vec::new();
    if (vol - 1.0).abs() > 0.001 {
        filters.push(format!("volume={vol:.3}"));
    }
    if (speed - 1.0).abs() > 0.001 {
        filters.push(atempo_chain(speed));
    }
    filters
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrackedPoll {
    Running,
    Exited(ExitStatus),
    Stopped,
}

struct ProcessTracker {
    cancel: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    children: Mutex<HashMap<u64, Child>>,
    next_id: AtomicU64,
    temp_files: Mutex<HashSet<PathBuf>>,
    temp_dirs: Mutex<Vec<PathBuf>>,
}

impl ProcessTracker {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            cancel: Arc::new(AtomicBool::new(false)),
            active: Arc::new(AtomicBool::new(true)),
            children: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            temp_files: Mutex::new(HashSet::new()),
            temp_dirs: Mutex::new(Vec::new()),
        })
    }

    fn track(&self, mut child: Child) -> u64 {
        if self.cancel.load(Ordering::SeqCst) {
            terminate_child_tree(&mut child);
            return 0;
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        {
            let mut map = self.children.lock().unwrap_or_else(|p| p.into_inner());
            map.insert(id, child);
        }
        if self.cancel.load(Ordering::SeqCst) {
            self.kill_child(id);
            return 0;
        }
        id
    }

    fn spawn_tracked(&self, cmd: &mut Command) -> Result<u64, String> {
        configure_process_group(cmd);
        let child = cmd.spawn().map_err(|e| e.to_string())?;
        let id = self.track(child);
        if id == 0 {
            Err("已取消".into())
        } else {
            Ok(id)
        }
    }

    fn poll_child(&self, id: u64) -> TrackedPoll {
        if id == 0 {
            return TrackedPoll::Stopped;
        }
        if self.cancel.load(Ordering::SeqCst) {
            return TrackedPoll::Stopped;
        }
        let mut map = self.children.lock().unwrap_or_else(|p| p.into_inner());
        let Some(child) = map.get_mut(&id) else {
            return TrackedPoll::Stopped;
        };
        match child.try_wait() {
            Ok(Some(status)) => {
                map.remove(&id);
                TrackedPoll::Exited(status)
            }
            Ok(None) => TrackedPoll::Running,
            Err(_) => {
                map.remove(&id);
                TrackedPoll::Stopped
            }
        }
    }

    fn wait_child(&self, id: u64) -> Option<ExitStatus> {
        if id == 0 {
            return None;
        }
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                return None;
            }
            match self.poll_child(id) {
                TrackedPoll::Running => std::thread::sleep(Duration::from_millis(20)),
                TrackedPoll::Exited(status) => return Some(status),
                TrackedPoll::Stopped => return None,
            }
        }
    }

    fn kill_child(&self, id: u64) {
        if id == 0 {
            return;
        }
        let child = {
            let mut map = self.children.lock().unwrap_or_else(|p| p.into_inner());
            map.remove(&id)
        };
        if let Some(mut child) = child {
            terminate_child_tree(&mut child);
        }
    }

    fn register_file(&self, path: PathBuf) {
        let mut files = self.temp_files.lock().unwrap_or_else(|p| p.into_inner());
        files.insert(path);
    }

    fn unregister_file(&self, path: &Path) {
        let mut files = self.temp_files.lock().unwrap_or_else(|p| p.into_inner());
        files.remove(path);
    }

    fn register_dir(&self, path: PathBuf) {
        let mut dirs = self.temp_dirs.lock().unwrap_or_else(|p| p.into_inner());
        dirs.push(path);
    }

    fn cleanup_temp(&self) {
        let files: Vec<PathBuf> = {
            let mut guard = self.temp_files.lock().unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut *guard).into_iter().collect()
        };
        for file in files {
            let _ = fs::remove_file(file);
        }
        let dirs: Vec<PathBuf> = {
            let mut guard = self.temp_dirs.lock().unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut *guard)
        };
        for dir in dirs {
            let _ = fs::remove_dir_all(dir);
        }
    }

    fn shutdown(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.active.store(false, Ordering::SeqCst);
        let children: Vec<Child> = {
            let mut map = self.children.lock().unwrap_or_else(|p| p.into_inner());
            map.drain().map(|(_, child)| child).collect()
        };
        for mut child in children {
            terminate_child_tree(&mut child);
        }
        self.cleanup_temp();
    }
}

struct ProcessAudioControl {
    tracker: Arc<ProcessTracker>,
    threads: Vec<JoinHandle<()>>,
}

impl AudioControl for ProcessAudioControl {
    fn stop(&mut self) {
        self.tracker.shutdown();
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
        self.tracker.shutdown();
    }
    fn is_active(&mut self) -> bool {
        self.tracker.active.load(Ordering::SeqCst)
    }
}

impl Drop for ProcessAudioControl {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_progressive_feeder(
    stdin: ChildStdin,
    job: ProgressiveJob,
    stop: Arc<AtomicBool>,
    name: &str,
) -> Option<JoinHandle<()>> {
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            let mut reader = job.open_reader_with_stop(stop.clone());
            let mut buf = vec![0u8; PROGRESSIVE_CHUNK_BYTES];
            let mut stdin = stdin;
            while !stop.load(Ordering::SeqCst) {
                match reader.read_chunk(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if stdin.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            drop(stdin);
        })
        .ok()
}

fn spawn_progressive_feeder_untracked(
    stdin: ChildStdin,
    job: ProgressiveJob,
    stop: Arc<AtomicBool>,
    name: &str,
) {
    let _ = spawn_progressive_feeder(stdin, job, stop, name);
}

fn build_pcm_ffmpeg_args(
    cmd: &mut Command,
    input: &MediaInput,
    position: f32,
    volume: f32,
    speed: f32,
) {
    cmd.args(["-v", "error"]);
    if position > 0.01 {
        cmd.args(["-ss", &format!("{position:.3}")]);
    }
    if let Some(key) = input.key() {
        cmd.args(["-decryption_key", key]);
    }
    cmd.arg("-i").arg(input.ffmpeg_arg());
    cmd.arg("-vn");
    let filters = audio_filters(volume, speed);
    if !filters.is_empty() {
        cmd.arg("-af").arg(filters.join(","));
    }
    cmd.args(["-ac", "2", "-ar", "48000", "-f", "s16le", "pipe:1"]);
}

/// Spawn ffmpeg decoding to raw PCM `pipe:1` connected to `player_program`.
/// The player receives PCM on stdin; stop/Drop kills both processes and joins
/// all pump threads, leaving no temp files or child processes behind.
fn start_pcm_pipe_audio(
    ffmpeg: &str,
    input: &MediaInput,
    position: f32,
    volume: f32,
    speed: f32,
    player_program: &str,
    player_args: &[String],
) -> Result<Box<dyn AudioControl>, String> {
    let tracker = ProcessTracker::new();
    let mut player_cmd = Command::new(player_program);
    player_cmd
        .args(player_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    configure_process_group(&mut player_cmd);
    let mut player = player_cmd
        .spawn()
        .map_err(|e| format!("无法启动音频播放命令 {player_program}：{e}"))?;
    let Some(mut player_stdin) = player.stdin.take() else {
        terminate_child_tree(&mut player);
        return Err("无法连接音频播放管道".into());
    };
    let player_id = tracker.track(player);
    if player_id == 0 {
        tracker.shutdown();
        return Err("音频播放已取消".into());
    }

    let mut ffmpeg_cmd = Command::new(ffmpeg);
    build_pcm_ffmpeg_args(&mut ffmpeg_cmd, input, position, volume, speed);
    if input.is_progressive() {
        ffmpeg_cmd.stdin(Stdio::piped());
    } else {
        ffmpeg_cmd.stdin(Stdio::null());
    }
    ffmpeg_cmd.stdout(Stdio::piped()).stderr(Stdio::null());
    configure_process_group(&mut ffmpeg_cmd);
    let mut ffmpeg_child = match ffmpeg_cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            tracker.kill_child(player_id);
            tracker.shutdown();
            return Err(format!("无法启动 ffmpeg：{err}"));
        }
    };
    let Some(mut ffmpeg_stdout) = ffmpeg_child.stdout.take() else {
        tracker.kill_child(player_id);
        terminate_child_tree(&mut ffmpeg_child);
        tracker.shutdown();
        return Err("无法读取 ffmpeg 音频管道".into());
    };
    let ffmpeg_stdin = ffmpeg_child.stdin.take();
    let ffmpeg_id = tracker.track(ffmpeg_child);
    if ffmpeg_id == 0 {
        tracker.kill_child(player_id);
        tracker.shutdown();
        return Err("音频播放已取消".into());
    }

    let mut threads: Vec<JoinHandle<()>> = Vec::new();
    if let (Some(stdin), MediaInput::Progressive { job, .. }) = (ffmpeg_stdin, input) {
        if let Some(handle) =
            spawn_progressive_feeder(stdin, job.clone(), tracker.cancel.clone(), "hg-pcm-feed")
        {
            threads.push(handle);
        }
    }

    let cancel_pump = tracker.cancel.clone();
    if let Ok(handle) = std::thread::Builder::new()
        .name("hg-pcm-pump".into())
        .spawn(move || {
            let mut buf = [0u8; 32 * 1024];
            loop {
                if cancel_pump.load(Ordering::SeqCst) {
                    break;
                }
                match ffmpeg_stdout.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if player_stdin.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            drop(player_stdin);
        })
    {
        threads.push(handle);
    }

    let tracker_watch = Arc::clone(&tracker);
    if let Ok(handle) = std::thread::Builder::new()
        .name("hg-pcm-watch".into())
        .spawn(move || {
            let _ = tracker_watch.wait_child(player_id);
            if !tracker_watch.cancel.load(Ordering::SeqCst) {
                tracker_watch.kill_child(ffmpeg_id);
                tracker_watch.active.store(false, Ordering::SeqCst);
            }
        })
    {
        threads.push(handle);
    }

    Ok(Box::new(ProcessAudioControl { tracker, threads }))
}

#[cfg(target_os = "linux")]
fn linux_streaming_candidates() -> Vec<(String, Vec<String>)> {
    let raw_candidates: [(&str, &[&str]); 3] = [
        (
            "pw-cat",
            &[
                "--playback",
                "--raw",
                "--rate=48000",
                "--channels=2",
                "--format=s16",
                "-",
            ],
        ),
        (
            "paplay",
            &["--raw", "--rate=48000", "--channels=2", "--format=s16le"],
        ),
        ("aplay", &["-q", "-f", "S16_LE", "-r", "48000", "-c", "2"]),
    ];
    raw_candidates
        .iter()
        .filter(|(program, _)| program_available(program))
        .map(|(program, args)| {
            (
                program.to_string(),
                args.iter().map(|s| s.to_string()).collect(),
            )
        })
        .collect()
}

fn wav_player_candidates(path: &Path) -> Vec<(String, Vec<String>)> {
    let path_text = path.to_string_lossy().to_string();
    #[cfg(target_os = "macos")]
    {
        vec![("afplay".to_string(), vec![path_text])]
    }
    #[cfg(target_os = "windows")]
    {
        let escaped = path_text.replace('\'', "''");
        vec![(
            "powershell".to_string(),
            vec![
                "-NoProfile".to_string(),
                "-Command".to_string(),
                format!("$p = New-Object Media.SoundPlayer '{escaped}'; $p.PlaySync()"),
            ],
        )]
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        vec![
            ("paplay".to_string(), vec![path_text.clone()]),
            (
                "aplay".to_string(),
                vec!["-q".to_string(), path_text.clone()],
            ),
            ("pw-play".to_string(), vec![path_text]),
        ]
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", unix)))]
    {
        let _ = path_text;
        Vec::new()
    }
}

fn spawn_wav_player(tracker: &Arc<ProcessTracker>, path: &Path) -> Option<u64> {
    if tracker.cancel.load(Ordering::SeqCst) {
        return None;
    }
    for (program, args) in wav_player_candidates(path) {
        let mut cmd = Command::new(&program);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(id) = tracker.spawn_tracked(&mut cmd) {
            return Some(id);
        }
    }
    None
}

fn temp_audio_dir(tag: &str) -> PathBuf {
    static AUDIO_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = AUDIO_TMP_SEQ.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!(
        "hongguo-drama-audio-{}-{}-{}",
        std::process::id(),
        tag,
        seq
    ))
}

#[allow(clippy::too_many_arguments)]
fn generate_audio_segment(
    tracker: &Arc<ProcessTracker>,
    ffmpeg: &str,
    input: &MediaInput,
    start_pos: f32,
    input_dur: f32,
    volume: f32,
    speed: f32,
    dir: &Path,
    index: u32,
) -> Option<PathBuf> {
    if tracker.cancel.load(Ordering::SeqCst) {
        return None;
    }
    let path = dir.join(format!("seg-{index:05}.wav"));
    tracker.register_file(path.clone());
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-v", "error", "-y"]);
    if start_pos > 0.01 {
        cmd.args(["-ss", &format!("{start_pos:.3}")]);
    }
    if let Some(key) = input.key() {
        cmd.args(["-decryption_key", key]);
    }
    cmd.arg("-i").arg(input.ffmpeg_arg());
    cmd.arg("-vn");
    let filters = audio_filters(volume, speed);
    if !filters.is_empty() {
        cmd.arg("-af").arg(filters.join(","));
    }
    cmd.args([
        "-t",
        &format!("{input_dur:.3}"),
        "-ac",
        "2",
        "-ar",
        "48000",
        "-c:a",
        "pcm_s16le",
        "-f",
        "wav",
    ]);
    cmd.arg(&path);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let id = match tracker.spawn_tracked(&mut cmd) {
        Ok(id) => id,
        Err(_) => {
            tracker.unregister_file(&path);
            let _ = fs::remove_file(&path);
            return None;
        }
    };
    let status = tracker.wait_child(id);
    let ok = status.map(|s| s.success()).unwrap_or(false);
    let valid = ok && fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false);
    if !valid || tracker.cancel.load(Ordering::SeqCst) {
        tracker.unregister_file(&path);
        let _ = fs::remove_file(&path);
        return None;
    }
    Some(path)
}

/// Low-latency rolling segments for a complete local file (macOS/Windows or
/// Linux when no direct PCM player is available).
fn start_segmented_local_audio(
    ffmpeg: &str,
    input: &MediaInput,
    position: f32,
    volume: f32,
    speed: f32,
) -> Result<Box<dyn AudioControl>, String> {
    let tracker = ProcessTracker::new();
    let dir = temp_audio_dir("seg");
    fs::create_dir_all(&dir).map_err(|e| format!("无法创建音频临时目录：{e}"))?;
    tracker.register_dir(dir.clone());
    let tracker_thread = Arc::clone(&tracker);
    let ffmpeg = ffmpeg.to_string();
    let input = input.clone();
    let worker = std::thread::Builder::new()
        .name("hg-audio-seg".into())
        .spawn(move || {
            let segment_secs = 3.0f32;
            let input_dur = segment_secs * speed;
            let mut index = 0u32;
            let mut current = generate_audio_segment(
                &tracker_thread,
                &ffmpeg,
                &input,
                position,
                input_dur,
                volume,
                speed,
                &dir,
                index,
            );
            while let Some(segment_path) = current.take() {
                if tracker_thread.cancel.load(Ordering::SeqCst) {
                    tracker_thread.unregister_file(&segment_path);
                    let _ = fs::remove_file(&segment_path);
                    break;
                }
                let Some(player_id) = spawn_wav_player(&tracker_thread, &segment_path) else {
                    tracker_thread.unregister_file(&segment_path);
                    let _ = fs::remove_file(&segment_path);
                    break;
                };
                index += 1;
                let next_start = position + index as f32 * input_dur;
                let next = generate_audio_segment(
                    &tracker_thread,
                    &ffmpeg,
                    &input,
                    next_start,
                    input_dur,
                    volume,
                    speed,
                    &dir,
                    index,
                );
                let _ = tracker_thread.wait_child(player_id);
                tracker_thread.unregister_file(&segment_path);
                let _ = fs::remove_file(&segment_path);
                if tracker_thread.cancel.load(Ordering::SeqCst) {
                    if let Some(path) = next.as_ref() {
                        tracker_thread.unregister_file(path);
                        let _ = fs::remove_file(path);
                    }
                    break;
                }
                current = next;
            }
            tracker_thread.active.store(false, Ordering::SeqCst);
            tracker_thread.cleanup_temp();
        })
        .map_err(|e| format!("无法启动音频切片线程：{e}"))?;
    Ok(Box::new(ProcessAudioControl {
        tracker,
        threads: vec![worker],
    }))
}

/// Low-latency segment queue for a progressive live pipe input: ffmpeg's
/// segment muxer emits rolling 3s WAV files while the feed thread streams
/// downloaded bytes into `pipe:0`.
fn start_progressive_segment_audio(
    ffmpeg: &str,
    job: &ProgressiveJob,
    key: Option<&str>,
    position: f32,
    volume: f32,
    speed: f32,
) -> Result<Box<dyn AudioControl>, String> {
    let tracker = ProcessTracker::new();
    let dir = temp_audio_dir("pseg");
    fs::create_dir_all(&dir).map_err(|e| format!("无法创建音频临时目录：{e}"))?;
    tracker.register_dir(dir.clone());
    let tracker_thread = Arc::clone(&tracker);
    let ffmpeg = ffmpeg.to_string();
    let job = job.clone();
    let key = key.map(ToString::to_string);
    let worker = std::thread::Builder::new()
        .name("hg-audio-pseg".into())
        .spawn(move || {
            let cancel = Arc::clone(&tracker_thread.cancel);
            let mut cmd = Command::new(&ffmpeg);
            cmd.args(["-v", "error", "-y"]);
            if position > 0.01 {
                cmd.args(["-ss", &format!("{position:.3}")]);
            }
            if let Some(key) = key.as_deref().filter(|k| !k.is_empty()) {
                cmd.args(["-decryption_key", key]);
            }
            cmd.args(["-i", "pipe:0", "-vn"]);
            let filters = audio_filters(volume, speed);
            if !filters.is_empty() {
                cmd.arg("-af").arg(filters.join(","));
            }
            cmd.args([
                "-map",
                "0:a:0",
                "-f",
                "segment",
                "-segment_time",
                "3",
                "-reset_timestamps",
                "1",
                "-c:a",
                "pcm_s16le",
                "-ac",
                "2",
                "-ar",
                "48000",
                "-segment_format",
                "wav",
            ]);
            cmd.arg(dir.join("seg-%05d.wav").to_string_lossy().as_ref());
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            configure_process_group(&mut cmd);
            let mut child = match cmd.spawn() {
                Ok(child) => child,
                Err(_) => {
                    tracker_thread.active.store(false, Ordering::SeqCst);
                    tracker_thread.cleanup_temp();
                    return;
                }
            };
            let ffmpeg_stdin = child.stdin.take();
            let ffmpeg_id = tracker_thread.track(child);
            if ffmpeg_id == 0 {
                tracker_thread.cleanup_temp();
                return;
            }
            if let Some(stdin) = ffmpeg_stdin {
                spawn_progressive_feeder_untracked(stdin, job, Arc::clone(&cancel), "hg-pseg-feed");
            }
            let list_segments = |dir: &Path| -> Vec<(usize, PathBuf)> {
                let mut files = Vec::new();
                if let Ok(read_dir) = fs::read_dir(dir) {
                    for entry in read_dir.flatten() {
                        let path = entry.path();
                        if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                            if let Some(stem) = name
                                .strip_prefix("seg-")
                                .and_then(|s| s.strip_suffix(".wav"))
                            {
                                if let Ok(idx) = stem.parse::<usize>() {
                                    files.push((idx, path));
                                }
                            }
                        }
                    }
                }
                files.sort_by_key(|(idx, _)| *idx);
                files
            };
            let mut next_index = 0usize;
            let mut ffmpeg_exited = false;
            loop {
                if cancel.load(Ordering::SeqCst) {
                    break;
                }
                if !ffmpeg_exited {
                    match tracker_thread.poll_child(ffmpeg_id) {
                        TrackedPoll::Running => {}
                        TrackedPoll::Exited(_) | TrackedPoll::Stopped => {
                            ffmpeg_exited = true;
                        }
                    }
                }
                let mut files = list_segments(&dir);
                let mut progressed = false;
                while let Some(pos) = files.iter().position(|(idx, _)| *idx == next_index) {
                    let is_last = files.last().map(|(idx, _)| *idx) == Some(next_index);
                    if is_last && !ffmpeg_exited {
                        break;
                    }
                    let path = files[pos].1.clone();
                    let valid_len = fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false);
                    if !valid_len {
                        break;
                    }
                    if let Some(player_id) = spawn_wav_player(&tracker_thread, &path) {
                        let _ = tracker_thread.wait_child(player_id);
                    }
                    let _ = fs::remove_file(&path);
                    files.remove(pos);
                    next_index += 1;
                    progressed = true;
                    if cancel.load(Ordering::SeqCst) {
                        break;
                    }
                }
                if cancel.load(Ordering::SeqCst) {
                    break;
                }
                if ffmpeg_exited {
                    let has_more = list_segments(&dir)
                        .into_iter()
                        .any(|(idx, _)| idx >= next_index);
                    if !has_more {
                        break;
                    }
                }
                if !progressed {
                    std::thread::sleep(Duration::from_millis(40));
                }
            }
            tracker_thread.kill_child(ffmpeg_id);
            tracker_thread.active.store(false, Ordering::SeqCst);
            tracker_thread.cleanup_temp();
        })
        .map_err(|e| format!("无法启动渐进音频切片线程：{e}"))?;
    Ok(Box::new(ProcessAudioControl {
        tracker,
        threads: vec![worker],
    }))
}

// ---------------------------------------------------------------------------
// Input resolution & FfmpegEngine
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum MediaInput {
    Local {
        path: String,
        key: Option<String>,
    },
    Progressive {
        job: ProgressiveJob,
        key: Option<String>,
    },
}

impl MediaInput {
    fn ffmpeg_arg(&self) -> &str {
        match self {
            MediaInput::Local { path, .. } => path.as_str(),
            MediaInput::Progressive { .. } => "pipe:0",
        }
    }
    fn key(&self) -> Option<&str> {
        match self {
            MediaInput::Local { key, .. } | MediaInput::Progressive { key, .. } => {
                key.as_deref().filter(|k| !k.is_empty())
            }
        }
    }
    fn is_progressive(&self) -> bool {
        matches!(self, MediaInput::Progressive { .. })
    }
}

pub struct FfmpegEngine {
    ffmpeg: String,
    ffprobe: String,
    ffplay: String,
    cache: HashMap<String, MediaInfo>,
    fps_cache: HashMap<String, f32>,
    network_headers: Vec<(String, String)>,
    decryption_key: Option<String>,
    proxy_mode: hg_net::http::ProxyMode,
    cache_dir: PathBuf,
}

impl Default for FfmpegEngine {
    fn default() -> Self {
        Self::new()
    }
}

struct StreamFrame {
    seq: u64,
    frame: Frame,
    ambient: Option<Frame>,
    pos: f32,
}

struct FfmpegStreamShared {
    latest: Mutex<Option<StreamFrame>>,
    running: AtomicBool,
    child: Mutex<Option<Child>>,
    enhance_mode: AtomicU8,
    enhance_strength: AtomicU32,
    ambient_enabled: AtomicBool,
    feed_stop: Arc<AtomicBool>,
}

pub struct FfmpegVideoStream {
    shared: Arc<FfmpegStreamShared>,
    last_seq: u64,
}

impl VideoStream for FfmpegVideoStream {
    fn stop(&mut self) {
        self.shared.running.store(false, Ordering::SeqCst);
        self.shared.feed_stop.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.shared.child.lock() {
            if let Some(mut child) = guard.take() {
                terminate_child_tree(&mut child);
            }
        }
    }
    fn is_running(&self) -> bool {
        self.shared.running.load(Ordering::SeqCst)
    }
    fn latest(&mut self) -> Option<(u64, Frame, f32)> {
        let guard = self.shared.latest.lock().ok()?;
        let slot = guard.as_ref()?;
        if slot.seq == self.last_seq {
            return None;
        }
        self.last_seq = slot.seq;
        Some((slot.seq, slot.frame.clone(), slot.pos))
    }
    fn set_enhancement(&self, mode: &str, strength: f32) {
        let mode_code = normalize_enhance_mode(mode);
        let strength_norm = normalize_enhance_strength(strength);
        self.shared.enhance_mode.store(mode_code, Ordering::Relaxed);
        self.shared
            .enhance_strength
            .store(strength_norm.to_bits(), Ordering::Relaxed);
    }
    fn set_ambient_enabled(&self, enabled: bool) {
        self.shared
            .ambient_enabled
            .store(enabled, Ordering::Relaxed);
    }
    fn latest_with_ambient(&mut self) -> Option<(u64, Frame, Option<Frame>, f32)> {
        let guard = self.shared.latest.lock().ok()?;
        let slot = guard.as_ref()?;
        if slot.seq == self.last_seq {
            return None;
        }
        self.last_seq = slot.seq;
        Some((slot.seq, slot.frame.clone(), slot.ambient.clone(), slot.pos))
    }
}
impl Drop for FfmpegVideoStream {
    fn drop(&mut self) {
        self.stop();
    }
}

fn parse_frame_rate(text: &str) -> Option<f32> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed == "0/0" {
        return None;
    }
    let value = if let Some((num, den)) = trimmed.split_once('/') {
        let num: f64 = num.trim().parse().ok()?;
        let den: f64 = den.trim().parse().ok()?;
        if den <= 0.0 {
            return None;
        }
        (num / den) as f32
    } else {
        trimmed.parse::<f64>().ok()? as f32
    };
    if value.is_finite() && value > 0.0 {
        Some(value)
    } else {
        None
    }
}

fn ffmpeg_input_args(input: &MediaInput) -> (Vec<String>, bool) {
    let mut args: Vec<String> = Vec::new();
    if let Some(key) = input.key() {
        args.push("-decryption_key".into());
        args.push(key.to_string());
    }
    args.push("-i".into());
    args.push(input.ffmpeg_arg().to_string());
    (args, input.is_progressive())
}

fn run_probe_input(ffprobe: &str, input: &MediaInput) -> Result<Value, String> {
    let mut cmd = Command::new(ffprobe);
    cmd.args([
        "-v",
        "error",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
    ]);
    if let Some(key) = input.key() {
        cmd.arg("-decryption_key").arg(key);
    }
    let output = if let MediaInput::Progressive { job, .. } = input {
        cmd.arg("-i").arg("pipe:0");
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("无法启动 ffprobe：{e}"))?;
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("无法连接 ffprobe 输入管道".into());
        };
        let stop = Arc::new(AtomicBool::new(false));
        spawn_progressive_feeder_untracked(stdin, job.clone(), Arc::clone(&stop), "hg-probe-feed");
        let result = child.wait_with_output();
        stop.store(true, Ordering::SeqCst);
        result.map_err(|e| format!("媒体探测失败：{e}"))?
    } else {
        cmd.arg(input.ffmpeg_arg());
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd.output().map_err(|e| format!("无法启动 ffprobe：{e}"))?
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("媒体探测失败：{}", stderr.trim()));
    }
    serde_json::from_slice(&output.stdout).map_err(|e| format!("探测结果解析失败：{e}"))
}

fn run_ffmpeg_capture(
    program: &str,
    args: &[String],
    input: &MediaInput,
    spawn_error_label: &str,
) -> Result<std::process::Output, String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let MediaInput::Progressive { job, .. } = input {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("{spawn_error_label}：{e}"))?;
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{spawn_error_label}：无法连接输入管道"));
        };
        let stop = Arc::new(AtomicBool::new(false));
        spawn_progressive_feeder_untracked(stdin, job.clone(), Arc::clone(&stop), "hg-ffmpeg-feed");
        let result = child.wait_with_output();
        stop.store(true, Ordering::SeqCst);
        result.map_err(|e| format!("{spawn_error_label}：{e}"))
    } else {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd.output()
            .map_err(|e| format!("{spawn_error_label}：{e}"))
    }
}

impl FfmpegEngine {
    pub fn new() -> Self {
        Self {
            ffmpeg: command_path("HG_FFMPEG", "ffmpeg"),
            ffprobe: command_path("HG_FFPROBE", "ffprobe"),
            ffplay: command_path("HG_FFPLAY", "ffplay"),
            cache: HashMap::new(),
            fps_cache: HashMap::new(),
            network_headers: Vec::new(),
            decryption_key: None,
            proxy_mode: hg_net::http::ProxyMode::System,
            cache_dir: crate::util::data_dir().join("media-cache"),
        }
    }

    pub fn with_programs(ffmpeg: &str, ffprobe: &str, ffplay: &str) -> Self {
        Self {
            ffmpeg: ffmpeg.to_string(),
            ffprobe: ffprobe.to_string(),
            ffplay: ffplay.to_string(),
            cache: HashMap::new(),
            fps_cache: HashMap::new(),
            network_headers: Vec::new(),
            decryption_key: None,
            proxy_mode: hg_net::http::ProxyMode::System,
            cache_dir: crate::util::data_dir().join("media-cache"),
        }
    }

    pub fn with_cache_dir(mut self, cache_dir: impl Into<PathBuf>) -> Self {
        self.cache_dir = cache_dir.into();
        self
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.cache_dir.clone()
    }

    pub fn media_cache(&self) -> ProgressiveMediaCache {
        progressive_cache_for(&self.cache_dir)
    }

    fn is_remote(path: &str) -> bool {
        let lower = path.to_ascii_lowercase();
        lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("hongguo-stream://")
    }

    fn probe_cache_key(&self, path: &str) -> String {
        if Self::is_remote(path) {
            format!(
                "{}\u{1f}{:?}\u{1f}{:?}",
                path, self.network_headers, self.decryption_key
            )
        } else {
            path.to_string()
        }
    }

    fn progressive_request(&self, path: &str) -> ProgressiveRequest {
        ProgressiveRequest {
            url: path.to_string(),
            headers: self.network_headers.clone(),
            decryption_key: self.decryption_key.clone(),
            proxy_mode: self.proxy_mode.clone(),
            ffmpeg: self.ffmpeg.clone(),
        }
    }

    fn effective_key(&self, kind: &CacheKind) -> Option<String> {
        if matches!(kind, CacheKind::DirectMp4) {
            self.decryption_key.clone().filter(|k| !k.is_empty())
        } else {
            None
        }
    }

    /// Resolve a remote URL into either a complete local file or a live
    /// progressive pipe (faststart MP4 only). This is the synchronous path used
    /// by existing trait methods; UI code should use `prepare_media_async`.
    fn resolve_input_plan(&self, path: &str) -> Result<MediaInput, String> {
        if !Self::is_remote(path) {
            return Ok(MediaInput::Local {
                path: path.to_string(),
                key: None,
            });
        }
        let lower = path.to_ascii_lowercase();
        if lower.starts_with("hongguo-stream://") {
            return Err("内部流协议需要在解析时转换为直链".into());
        }
        let request = self.progressive_request(path);
        let digest = request.digest();
        let kind = request.cache_kind();
        let cache = self.media_cache();
        if let Some(output) = cache.lookup_complete(&digest) {
            return Ok(MediaInput::Local {
                path: output.to_string_lossy().to_string(),
                key: self.effective_key(&kind),
            });
        }
        let job = cache.ensure_download(request)?;
        match kind {
            CacheKind::Hls | CacheKind::Remux(_) => {
                let output = job.wait_complete()?;
                Ok(MediaInput::Local {
                    path: output.to_string_lossy().to_string(),
                    key: None,
                })
            }
            CacheKind::DirectMp4 => {
                let key = self.effective_key(&kind);
                let mut target = PROGRESSIVE_PREBUFFER_BYTES;
                loop {
                    match job.wait_for_prebuffer(target)? {
                        PrebufferState::Ready => {
                            return Ok(MediaInput::Local {
                                path: job.output_path().to_string_lossy().to_string(),
                                key,
                            });
                        }
                        PrebufferState::Cancelled => {
                            return Err("已取消媒体缓冲".into());
                        }
                        PrebufferState::Prebuffered => {}
                    }
                    let prefix = job.available_prefix(1024 * 1024);
                    match mp4_moov_position(&prefix) {
                        Some(true) => {
                            return Ok(MediaInput::Progressive { job, key });
                        }
                        Some(false) => {
                            let output = job.wait_complete()?;
                            return Ok(MediaInput::Local {
                                path: output.to_string_lossy().to_string(),
                                key,
                            });
                        }
                        None => {
                            if job.is_finished() {
                                let output = job.wait_complete()?;
                                return Ok(MediaInput::Local {
                                    path: output.to_string_lossy().to_string(),
                                    key,
                                });
                            }
                            let downloaded = job.downloaded_bytes();
                            if downloaded >= MP4_DECIDE_MAX_BYTES {
                                let output = job.wait_complete()?;
                                return Ok(MediaInput::Local {
                                    path: output.to_string_lossy().to_string(),
                                    key,
                                });
                            }
                            target = downloaded
                                .saturating_add(PROGRESSIVE_PREBUFFER_BYTES)
                                .max(target.saturating_mul(2));
                        }
                    }
                }
            }
        }
    }

    /// Begin preparing a media source asynchronously; never blocks on
    /// downloads or HLS remuxing.
    pub fn prepare_media_async(&self, path: &str) -> Result<MediaPrepareHandle, String> {
        if !Self::is_remote(path) {
            return Ok(MediaPrepareHandle::ready_local(path));
        }
        if path.to_ascii_lowercase().starts_with("hongguo-stream://") {
            return Ok(MediaPrepareHandle::failed(
                "内部流协议需要在解析时转换为直链",
            ));
        }
        let request = self.progressive_request(path);
        let digest = request.digest();
        let kind = request.cache_kind();
        let keep_key = self.effective_key(&kind).is_some();
        let cache = self.media_cache();
        if let Some(output) = cache.lookup_complete(&digest) {
            let len = output.metadata().map(|m| m.len()).unwrap_or(0);
            return Ok(MediaPrepareHandle::from_prepared(PreparedMedia {
                local_path: output.to_string_lossy().to_string(),
                cache_hit: true,
                keep_key,
                progressive: false,
                downloaded_bytes: len,
                total_bytes: Some(len),
                digest,
            }));
        }
        let job = cache.ensure_download(request)?;
        Ok(MediaPrepareHandle::for_job(
            job, keep_key, kind, digest, false,
        ))
    }

    fn extract_frame_input(
        &self,
        input: &MediaInput,
        safe_pos: f32,
        target_width: u32,
        target_height: u32,
    ) -> Result<Frame, String> {
        let (mut args, _) = ffmpeg_input_args(input);
        let mut full = vec![
            "-v".to_string(),
            "error".to_string(),
            "-ss".to_string(),
            format!("{safe_pos:.3}"),
        ];
        full.append(&mut args);
        full.extend(
            [
                "-frames:v",
                "1",
                "-vf",
                &format!("scale={target_width}:{target_height}"),
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        let output = run_ffmpeg_capture(&self.ffmpeg, &full, input, "无法启动 ffmpeg")?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("视频取帧失败：{}", stderr.trim()));
        }
        let expected = target_width as usize * target_height as usize * 4;
        if output.stdout.len() < expected {
            return Err(format!(
                "视频取帧数据不完整（{} / {} 字节）",
                output.stdout.len(),
                expected
            ));
        }
        Ok(Frame {
            width: target_width,
            height: target_height,
            rgba: output.stdout[..expected].to_vec(),
        })
    }

    fn saving_screenshot_input(
        &self,
        input: &MediaInput,
        position: f32,
        destination: &Path,
    ) -> Result<(), String> {
        let mut full = vec![
            "-y".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-ss".to_string(),
            format!("{:.3}", position.max(0.0)),
        ];
        if let Some(key) = input.key() {
            full.push("-decryption_key".into());
            full.push(key.to_string());
        }
        full.push("-i".into());
        full.push(input.ffmpeg_arg().to_string());
        full.extend(
            ["-frames:v", "1", "-update", "1"]
                .iter()
                .map(|s| s.to_string()),
        );
        full.push(destination.to_string_lossy().to_string());
        let output = run_ffmpeg_capture(&self.ffmpeg, &full, input, "无法启动 ffmpeg 截图")?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("截图失败：{}", stderr.trim()));
        }
        Ok(())
    }

    fn start_fallback_audio(
        &self,
        input: &MediaInput,
        position: f32,
        volume: f32,
        speed: f32,
    ) -> Result<Box<dyn AudioControl>, String> {
        #[cfg(target_os = "linux")]
        {
            let candidates = linux_streaming_candidates();
            let mut last_error: Option<String> = None;
            for (program, args) in candidates {
                match start_pcm_pipe_audio(
                    &self.ffmpeg,
                    input,
                    position,
                    volume,
                    speed,
                    &program,
                    &args,
                ) {
                    Ok(control) => return Ok(control),
                    Err(err) => last_error = Some(err),
                }
            }
            let _ = last_error;
        }
        match input {
            MediaInput::Progressive { job, key } => Ok(start_progressive_segment_audio(
                &self.ffmpeg,
                job,
                key.as_deref(),
                position,
                volume,
                speed,
            )?),
            MediaInput::Local { .. } => Ok(start_segmented_local_audio(
                &self.ffmpeg,
                input,
                position,
                volume,
                speed,
            )?),
        }
    }
}

impl MediaEngine for FfmpegEngine {
    fn is_available(&self) -> bool {
        Command::new(&self.ffprobe)
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    fn set_media_proxy(&mut self, mode: &str, url: Option<&str>) {
        self.proxy_mode = match (mode, url) {
            ("direct", _) => hg_net::http::ProxyMode::Direct,
            ("fixed", Some(u)) if !u.is_empty() => hg_net::http::ProxyMode::Fixed(u.to_string()),
            _ => hg_net::http::ProxyMode::System,
        };
    }

    fn set_network_context(&mut self, headers: &[(String, String)], decryption_key: Option<&str>) {
        self.network_headers = headers.to_vec();
        self.decryption_key = decryption_key
            .filter(|k| !k.is_empty())
            .map(ToString::to_string);
    }

    fn probe(&mut self, path: &str) -> Result<MediaInfo, String> {
        let cache_key = self.probe_cache_key(path);
        if let Some(info) = self.cache.get(&cache_key) {
            return Ok(info.clone());
        }
        let input = self.resolve_input_plan(path)?;
        if let MediaInput::Local { path: local, .. } = &input {
            if !Path::new(local).exists() {
                return Err(format!("本地媒体文件不存在：{path}"));
            }
        }
        let value = match run_probe_input(&self.ffprobe, &input) {
            Ok(value) => value,
            Err(err) => match &input {
                MediaInput::Progressive { job, key } => {
                    let output = job.wait_complete().map_err(|e| format!("{err}（{e}）"))?;
                    let local = MediaInput::Local {
                        path: output.to_string_lossy().to_string(),
                        key: key.clone(),
                    };
                    run_probe_input(&self.ffprobe, &local)
                        .map_err(|e2| format!("{e2}（流式探测失败：{err}）"))?
                }
                _ => return Err(err),
            },
        };
        let mut info = MediaInfo {
            duration: value
                .pointer("/format/duration")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<f32>().ok())
                .unwrap_or(0.0),
            ..MediaInfo::default()
        };
        let mut source_fps: Option<f32> = None;
        if let Some(streams) = value.get("streams").and_then(Value::as_array) {
            for stream in streams {
                let kind = stream
                    .get("codec_type")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if kind == "video" && info.width == 0 {
                    info.width = stream.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
                    info.height = stream.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
                    info.video_codec = stream
                        .get("codec_name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if info.duration <= 0.0 {
                        info.duration = stream
                            .get("duration")
                            .and_then(Value::as_str)
                            .and_then(|s| s.parse::<f32>().ok())
                            .unwrap_or(0.0);
                    }
                    source_fps = stream
                        .get("avg_frame_rate")
                        .and_then(Value::as_str)
                        .and_then(parse_frame_rate)
                        .or_else(|| {
                            stream
                                .get("r_frame_rate")
                                .and_then(Value::as_str)
                                .and_then(parse_frame_rate)
                        });
                } else if kind == "audio" && !info.has_audio {
                    info.has_audio = true;
                    info.audio_codec = stream
                        .get("codec_name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                }
            }
        }
        if let Some(fps) = source_fps {
            self.fps_cache.insert(cache_key.clone(), fps);
        }
        self.cache.insert(cache_key, info.clone());
        Ok(info)
    }

    fn extract_frame(
        &mut self,
        path: &str,
        position: f32,
        max_width: u32,
    ) -> Result<Frame, String> {
        let info = self.probe(path)?;
        if info.width == 0 || info.height == 0 {
            return Err("文件没有可解码的视频轨".into());
        }
        let target_width = info.width.min(max_width.max(64)) / 2 * 2;
        let ratio = info.height as f32 / info.width.max(1) as f32;
        let target_height = ((target_width as f32 * ratio).round() as u32).max(2) / 2 * 2;
        let safe_pos = if info.duration > 0.0 {
            position.clamp(0.0, (info.duration - 0.05).max(0.0))
        } else {
            position.max(0.0)
        };
        let input = self.resolve_input_plan(path)?;
        match self.extract_frame_input(&input, safe_pos, target_width, target_height) {
            Ok(frame) => Ok(frame),
            Err(err) => match &input {
                MediaInput::Progressive { job, key } => {
                    let output = job.wait_complete().map_err(|e| format!("{err}（{e}）"))?;
                    let local = MediaInput::Local {
                        path: output.to_string_lossy().to_string(),
                        key: key.clone(),
                    };
                    self.extract_frame_input(&local, safe_pos, target_width, target_height)
                        .map_err(|e2| format!("{e2}（流式取帧失败：{err}）"))
                }
                _ => Err(err),
            },
        }
    }

    fn start_audio(
        &mut self,
        path: &str,
        position: f32,
        volume: f32,
        muted: bool,
    ) -> Result<Box<dyn AudioControl>, String> {
        self.start_audio_at_rate(path, position, volume, muted, 1.0)
    }

    fn start_video_stream(
        &mut self,
        path: &str,
        start: f32,
        max_width: u32,
        rate: f32,
    ) -> Result<Box<dyn VideoStream>, String> {
        let info = self.probe(path)?;
        if info.width == 0 || info.height == 0 {
            return Err("文件没有可解码的视频轨".into());
        }
        let cache_key = self.probe_cache_key(path);
        let source_fps = self
            .fps_cache
            .get(&cache_key)
            .copied()
            .filter(|f| f.is_finite() && *f > 0.0)
            .unwrap_or(30.0);
        let target_fps = source_fps.clamp(1.0, 30.0);
        let target_width = info.width.min(max_width.max(160)) / 2 * 2;
        let ratio = info.height as f32 / info.width.max(1) as f32;
        let target_height = ((target_width as f32 * ratio).round() as u32).max(2) / 2 * 2;
        let input = self.resolve_input_plan(path)?;
        let speed = rate_or_default(rate);
        let fps_arg = if (target_fps - target_fps.round()).abs() < 0.01 {
            format!("{:.0}", target_fps.round())
        } else {
            format!("{target_fps:.3}")
        };
        let vf = format!("fps={fps_arg},scale={target_width}:{target_height}");
        let mut cmd = Command::new(&self.ffmpeg);
        cmd.args(["-v", "error"]);
        if start > 0.01 {
            cmd.args(["-ss", &format!("{start:.3}")]);
        }
        if let Some(key) = input.key() {
            cmd.args(["-decryption_key", key]);
        }
        cmd.args(["-i", input.ffmpeg_arg(), "-an", "-vf", &vf]);
        cmd.args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"]);
        if input.is_progressive() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::null());
        configure_process_group(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("无法启动视频流解码（ffmpeg）：{e}"))?;
        let ffmpeg_stdin = child.stdin.take();
        let mut stdout = match child.stdout.take() {
            Some(stdout) => stdout,
            None => {
                terminate_child_tree(&mut child);
                return Err("无法读取 ffmpeg 视频流".into());
            }
        };
        let shared = Arc::new(FfmpegStreamShared {
            latest: Mutex::new(None),
            running: AtomicBool::new(true),
            child: Mutex::new(None),
            enhance_mode: AtomicU8::new(ENHANCE_ORIGINAL),
            enhance_strength: AtomicU32::new(50.0f32.to_bits()),
            ambient_enabled: AtomicBool::new(false),
            feed_stop: Arc::new(AtomicBool::new(false)),
        });
        *shared.child.lock().unwrap_or_else(|p| p.into_inner()) = Some(child);
        if let (Some(stdin), MediaInput::Progressive { job, .. }) = (ffmpeg_stdin, &input) {
            spawn_progressive_feeder_untracked(
                stdin,
                job.clone(),
                Arc::clone(&shared.feed_stop),
                "hg-video-feed",
            );
        }
        let frame_len = target_width as usize * target_height as usize * 4;
        let thread_shared = Arc::clone(&shared);
        let thread_rate = speed;
        let spawn_result = std::thread::Builder::new()
            .name("hg-video-stream".into())
            .spawn(move || {
                let clock_start = Instant::now();
                let mut decode_buf = vec![0u8; frame_len];
                let mut out_rgba: Vec<u8> = Vec::new();
                let mut ambient_work: Vec<u8> = vec![0u8; 40 * 24 * 4];
                let mut scratch = EnhanceScratch::new();
                let mut seq = 0u64;
                while thread_shared.running.load(Ordering::SeqCst) {
                    if decode_buf.len() < frame_len {
                        decode_buf.resize(frame_len, 0);
                    }
                    let mut filled = 0usize;
                    let mut eof = false;
                    while filled < frame_len {
                        match stdout.read(&mut decode_buf[filled..frame_len]) {
                            Ok(0) => {
                                eof = true;
                                break;
                            }
                            Ok(n) => filled += n,
                            Err(_) => {
                                eof = true;
                                break;
                            }
                        }
                    }
                    if eof || filled < frame_len || !thread_shared.running.load(Ordering::SeqCst) {
                        break;
                    }
                    seq += 1;
                    // Pace output against a monotonic clock so timestamps track
                    // start + elapsed * rate without backlog accumulation.
                    let target_secs =
                        (seq - 1) as f64 / (target_fps as f64 * thread_rate.max(0.01) as f64);
                    loop {
                        if !thread_shared.running.load(Ordering::SeqCst) {
                            break;
                        }
                        let elapsed = clock_start.elapsed().as_secs_f64();
                        if elapsed >= target_secs {
                            break;
                        }
                        let remaining = (target_secs - elapsed).min(0.025);
                        std::thread::sleep(Duration::from_secs_f64(remaining));
                    }
                    if !thread_shared.running.load(Ordering::SeqCst) {
                        break;
                    }
                    let mode_code = thread_shared.enhance_mode.load(Ordering::Relaxed);
                    let strength =
                        f32::from_bits(thread_shared.enhance_strength.load(Ordering::Relaxed));
                    let ambient_on = thread_shared.ambient_enabled.load(Ordering::Relaxed);
                    let (out_w, out_h) = enhance_buffers(
                        &mut decode_buf,
                        target_width,
                        target_height,
                        mode_code,
                        strength,
                        &mut scratch,
                        &mut out_rgba,
                    );
                    let ambient = if ambient_on {
                        ambient_blur_rgba(&out_rgba, out_w, out_h, &mut ambient_work);
                        Some(Frame {
                            width: 40,
                            height: 24,
                            rgba: ambient_work.clone(),
                        })
                    } else {
                        None
                    };
                    let pos = start + clock_start.elapsed().as_secs_f32() * thread_rate;
                    let mut guard = thread_shared
                        .latest
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    let old = guard.take();
                    let new_frame = Frame {
                        width: out_w,
                        height: out_h,
                        rgba: std::mem::take(&mut out_rgba),
                    };
                    if let Some(old_slot) = old {
                        out_rgba = old_slot.frame.rgba;
                    }
                    *guard = Some(StreamFrame {
                        seq,
                        frame: new_frame,
                        ambient,
                        pos,
                    });
                }
                thread_shared.running.store(false, Ordering::SeqCst);
                thread_shared.feed_stop.store(true, Ordering::SeqCst);
                if let Ok(mut guard) = thread_shared.child.lock() {
                    if let Some(mut child) = guard.take() {
                        terminate_child_tree(&mut child);
                    }
                }
            });
        if let Err(err) = spawn_result {
            shared.running.store(false, Ordering::SeqCst);
            shared.feed_stop.store(true, Ordering::SeqCst);
            if let Ok(mut guard) = shared.child.lock() {
                if let Some(mut child) = guard.take() {
                    terminate_child_tree(&mut child);
                }
            }
            return Err(format!("无法启动视频流线程：{err}"));
        }
        Ok(Box::new(FfmpegVideoStream {
            shared,
            last_seq: 0,
        }))
    }

    fn start_audio_at_rate(
        &mut self,
        path: &str,
        position: f32,
        volume: f32,
        muted: bool,
        rate: f32,
    ) -> Result<Box<dyn AudioControl>, String> {
        if muted || volume <= 0.0 {
            return Ok(Box::new(NullAudio));
        }
        let vol = (volume.clamp(0.0, 1.0) * 100.0).round() as i32;
        let input = self.resolve_input_plan(path)?;
        let speed = rate_or_default(rate);
        if let MediaInput::Local { path: local, key } = &input {
            let mut cmd = Command::new(&self.ffplay);
            cmd.args([
                "-nodisp",
                "-autoexit",
                "-loglevel",
                "quiet",
                "-volume",
                &vol.to_string(),
                "-ss",
                &format!("{:.3}", position.max(0.0)),
            ]);
            if let Some(key) = key.as_deref().filter(|k| !k.is_empty()) {
                cmd.args(["-decryption_key", key]);
            }
            if (speed - 1.0).abs() > 0.001 {
                cmd.args(["-af", &atempo_chain(speed)]);
            }
            cmd.arg(local);
            configure_process_group(&mut cmd);
            if let Ok(child) = cmd
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                return Ok(Box::new(ChildAudio { child: Some(child) }));
            }
        }
        self.start_fallback_audio(&input, position, volume, speed)
    }

    fn save_screenshot(
        &mut self,
        path: &str,
        position: f32,
        destination: &Path,
    ) -> Result<(), String> {
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let input = self.resolve_input_plan(path)?;
        match self.saving_screenshot_input(&input, position, destination) {
            Ok(()) => Ok(()),
            Err(err) => match &input {
                MediaInput::Progressive { job, key } => {
                    let output = job.wait_complete().map_err(|e| format!("{err}（{e}）"))?;
                    let local = MediaInput::Local {
                        path: output.to_string_lossy().to_string(),
                        key: key.clone(),
                    };
                    self.saving_screenshot_input(&local, position, destination)
                        .map_err(|e2| format!("{e2}（流式截图失败：{err}）"))
                }
                _ => Err(err),
            },
        }
    }

    fn prepare_media_async(&self, path: &str) -> Result<MediaPrepareHandle, String> {
        FfmpegEngine::prepare_media_async(self, path)
    }
}

/// Deterministic in-memory engine used by headless tests and demo mode.
pub struct MockEngine {
    pub info: MediaInfo,
    pub audio_starts: usize,
    pub frames_extracted: usize,
}

impl Default for MockEngine {
    fn default() -> Self {
        Self {
            info: MediaInfo {
                duration: 120.0,
                width: 1080,
                height: 1920,
                video_codec: "h264".into(),
                audio_codec: "aac".into(),
                has_audio: true,
            },
            audio_starts: 0,
            frames_extracted: 0,
        }
    }
}

impl MockEngine {
    pub fn with_info(info: MediaInfo) -> Self {
        Self {
            info,
            audio_starts: 0,
            frames_extracted: 0,
        }
    }
}

impl MediaEngine for MockEngine {
    fn is_available(&self) -> bool {
        true
    }
    fn probe(&mut self, _path: &str) -> Result<MediaInfo, String> {
        Ok(self.info.clone())
    }
    fn extract_frame(
        &mut self,
        _path: &str,
        position: f32,
        max_width: u32,
    ) -> Result<Frame, String> {
        self.frames_extracted += 1;
        let width = max_width.min(self.info.width.max(64)).max(16);
        let height = ((width as f32 / self.info.aspect()).max(16.0)) as u32;
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        let shift = (position.sin().abs() * 40.0) as u8;
        for y in 0..height {
            for x in 0..width {
                let r = (x * 255 / width.max(1)) as u8 / 2 + shift;
                let g = (y * 255 / height.max(1)) as u8 / 2;
                let b = 90u8.saturating_add(shift);
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        Ok(Frame {
            width,
            height,
            rgba,
        })
    }
    fn start_audio(
        &mut self,
        _path: &str,
        _position: f32,
        _volume: f32,
        muted: bool,
    ) -> Result<Box<dyn AudioControl>, String> {
        if !muted {
            self.audio_starts += 1;
        }
        Ok(Box::new(NullAudio))
    }
    fn save_screenshot(
        &mut self,
        _path: &str,
        _position: f32,
        destination: &Path,
    ) -> Result<(), String> {
        if let Some(parent) = destination.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let header = b"P6\n2 2\n255\n\xc8\x38\x3d\xfa\xf9\xf7\x25\x25\x23\xae\x2b\x31";
        std::fs::write(destination, header).map_err(|e| e.to_string())
    }
    fn prepare_media_async(&self, path: &str) -> Result<MediaPrepareHandle, String> {
        Ok(MediaPrepareHandle::ready_local(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn mock_engine_produces_valid_frame_and_info() {
        let mut engine = MockEngine::default();
        let frame = engine.extract_frame("local.mp4", 5.0, 160).unwrap();
        assert_eq!(frame.width, 160);
        assert_eq!(frame.rgba.len(), (frame.width * frame.height * 4) as usize);
        let image = frame.color_image();
        assert_eq!(image.size, [frame.width as usize, frame.height as usize]);
        assert_eq!(engine.info.quality_label(), "1080P（1080 × 1920）");
        assert!(engine.probe("local.mp4").unwrap().has_audio);
    }

    #[test]
    fn ffmpeg_adapter_rejects_missing_file() {
        let mut engine = FfmpegEngine::new();
        let err = engine.probe("/definitely/not/here.mp4").unwrap_err();
        assert!(err.contains("不存在"));
        let _ = engine.is_available();
    }

    fn gradient_frame(width: u32, height: u32) -> Frame {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let r = ((x * 7 + y * 3) % 256) as u8;
                let g = ((x * 5 + y * 11) % 256) as u8;
                let b = ((x * 13 + y * 17) % 256) as u8;
                let a = 200u8.wrapping_add((x + y) as u8);
                rgba.extend_from_slice(&[r, g, b, a]);
            }
        }
        Frame {
            width,
            height,
            rgba,
        }
    }

    // Scalar reference matching the original implementation for correctness.
    fn reference_enhance(frame: &Frame, mode: &str, strength: f32) -> Frame {
        let normalized = hg_media::enhancement::normalize_enhancement(Some(
            &serde_json::json!({"mode": mode, "strength": strength}),
        ));
        if normalized.mode == "original" {
            return frame.clone();
        }
        let mut base = frame.clone();
        if normalized.mode == "anime4k" {
            let w = frame.width.max(1) as usize;
            let h = frame.height.max(1) as usize;
            let nw = w * 2;
            let nh = h * 2;
            let mut up = vec![0u8; nw * nh * 4];
            for y in 0..nh {
                let sy = (y as f32 / 2.0).min((h - 1) as f32);
                let y0 = sy.floor() as usize;
                let y1 = (y0 + 1).min(h - 1);
                let fy = sy - y0 as f32;
                for x in 0..nw {
                    let sx = (x as f32 / 2.0).min((w - 1) as f32);
                    let x0 = sx.floor() as usize;
                    let x1 = (x0 + 1).min(w - 1);
                    let fx = sx - x0 as f32;
                    for c in 0..4 {
                        let p00 = frame.rgba[(y0 * w + x0) * 4 + c] as f32;
                        let p10 = frame.rgba[(y0 * w + x1) * 4 + c] as f32;
                        let p01 = frame.rgba[(y1 * w + x0) * 4 + c] as f32;
                        let p11 = frame.rgba[(y1 * w + x1) * 4 + c] as f32;
                        let top = p00 + (p10 - p00) * fx;
                        let bot = p01 + (p11 - p01) * fx;
                        up[(y * nw + x) * 4 + c] =
                            (top + (bot - top) * fy).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
            base = Frame {
                width: nw as u32,
                height: nh as u32,
                rgba: up,
            };
        }
        let strength = if normalized.mode == "anime4k" {
            normalized.strength * 0.65
        } else {
            normalized.strength
        };
        let kernel = hg_media::enhancement::sharpen_kernel(strength);
        let w = base.width as usize;
        let h = base.height as usize;
        if w < 3 || h < 3 {
            return base;
        }
        let src = base.rgba.clone();
        let mut dst = src.clone();
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                for c in 0..3 {
                    let mut sum = 0.0f32;
                    let mut k = 0usize;
                    for dy in -1isize..=1 {
                        for dx in -1isize..=1 {
                            let px = (x as isize + dx) as usize;
                            let py = (y as isize + dy) as usize;
                            sum += src[(py * w + px) * 4 + c] as f32 * kernel[k] as f32;
                            k += 1;
                        }
                    }
                    dst[(y * w + x) * 4 + c] = sum.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        Frame {
            width: base.width,
            height: base.height,
            rgba: dst,
        }
    }

    #[test]
    fn enhanced_modes_match_reference_and_scratch_reuse() {
        let frame = gradient_frame(48, 32);
        let original = enhance_frame(&frame, "original", 50.0);
        assert_eq!(original, frame);
        for (mode, strength) in [("sharpen", 50.0), ("sharpen", 0.0), ("anime4k", 35.0)] {
            let actual = enhance_frame(&frame, mode, strength);
            let reference = reference_enhance(&frame, mode, strength);
            assert_eq!(actual.width, reference.width);
            assert_eq!(actual.height, reference.height);
            assert_eq!(actual.rgba.len(), reference.rgba.len());
            let mut max_diff = 0i32;
            for (a, b) in actual.rgba.iter().zip(reference.rgba.iter()) {
                max_diff = max_diff.max((*a as i32 - *b as i32).abs());
            }
            assert!(max_diff <= 1, "{mode} {strength} max_diff={max_diff}");
        }
        let sharpen = enhance_frame(&frame, "sharpen", 50.0);
        assert_ne!(sharpen.rgba, frame.rgba);
        let anime4k = enhance_frame(&frame, "anime4k", 35.0);
        assert_eq!((anime4k.width, anime4k.height), (96, 64));
    }

    #[test]
    fn enhance_anime4k_throughput_reuses_buffers() {
        let frame = gradient_frame(320, 180);
        let mut scratch = EnhanceScratch::new();
        let mut raw = frame.rgba.clone();
        let mut out = Vec::new();
        let iterations = 12;
        let started = Instant::now();
        let mut dims = (0, 0);
        for _ in 0..iterations {
            raw.clear();
            raw.extend_from_slice(&frame.rgba);
            dims = enhance_buffers(
                &mut raw,
                frame.width,
                frame.height,
                ENHANCE_ANIME4K,
                40.0,
                &mut scratch,
                &mut out,
            );
        }
        let elapsed = started.elapsed();
        assert_eq!(dims, (640, 360));
        assert_eq!(out.len(), 640 * 360 * 4);
        assert!(
            elapsed < Duration::from_secs(5),
            "anime4k too slow: {elapsed:?}"
        );
        let fps = iterations as f64 / elapsed.as_secs_f64();
        eprintln!(
            "enhance anime4k 320x180->640x360: {} iters in {:?} ({:.1} fps, scratch upsample {} bytes)",
            iterations,
            elapsed,
            fps,
            scratch.upsample.len()
        );
    }

    #[test]
    fn ambient_frame_matches_box_average() {
        let width = 80u32;
        let height = 48u32;
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&[
                    (x % 256) as u8,
                    (y % 256) as u8,
                    ((x + y) % 256) as u8,
                    255,
                ]);
            }
        }
        let frame = Frame {
            width,
            height,
            rgba,
        };
        let ambient = compute_ambient_frame(&frame);
        assert_eq!((ambient.width, ambient.height), (40, 24));
        assert_eq!(ambient.rgba.len(), 40 * 24 * 4);
        // Check cell (0,0): x in 0..2, y in 0..2.
        let expected_r = ((1 + 1) / 4) as u8;
        let expected_g = 0u8;
        let expected_b = ((1 + 1 + 2) / 4) as u8;
        assert_eq!(ambient.rgba[0], expected_r);
        assert_eq!(ambient.rgba[1], expected_g);
        assert_eq!(ambient.rgba[2], expected_b);
        assert_eq!(ambient.rgba[3], 255);
    }

    fn mktemp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "hg-gui-media-test-{}-{}-{}",
            std::process::id(),
            tag,
            seq
        ));
        fs::create_dir_all(&dir).ok();
        dir
    }

    #[test]
    fn progressive_cache_lru_evicts_oldest_and_reports_stats() {
        let dir = mktemp_dir("lru");
        let cache = ProgressiveMediaCache::with_max_bytes(&dir, 100);
        assert_eq!(cache.max_bytes(), 100);
        let a = dir.join("aaaa.mp4");
        let b = dir.join("bbbb.mp4");
        fs::write(&a, vec![1u8; 60]).unwrap();
        fs::write(&b, vec![2u8; 60]).unwrap();
        assert_eq!(cache.lookup_complete("aaaa"), Some(a.clone()));
        assert_eq!(cache.lookup_complete("bbbb"), Some(b.clone()));
        let removed = cache.evict_lru(None);
        assert_eq!(removed, vec![a.clone()]);
        assert!(!a.exists());
        assert!(b.exists());
        let stats = cache.stats();
        assert_eq!(stats.entries, 1);
        assert_eq!(stats.bytes, 60);
        assert_eq!(stats.max_bytes, 100);
        // Keep protects the active file.
        let c = dir.join("cccc.mp4");
        fs::write(&c, vec![3u8; 60]).unwrap();
        cache.lookup_complete("cccc");
        let removed_keep = cache.evict_lru(Some(&c));
        assert_eq!(removed_keep, vec![b.clone()]);
        assert!(c.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    struct TestHttpServer {
        url: String,
        requests: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl Drop for TestHttpServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn spawn_http_server(
        body: Vec<u8>,
        first_chunk: usize,
        delay_before_rest: Duration,
        rest_chunk: usize,
        rest_delay: Duration,
    ) -> TestHttpServer {
        use std::net::{Shutdown, TcpListener};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let requests_thread = Arc::clone(&requests);
        let stop_thread = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("hg-test-http".into())
            .spawn(move || {
                listener.set_nonblocking(true).ok();
                let body = Arc::new(body);
                while !stop_thread.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            requests_thread.fetch_add(1, Ordering::SeqCst);
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                            let mut buf = [0u8; 1024];
                            let mut request = Vec::new();
                            loop {
                                match stream.read(&mut buf) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        request.extend_from_slice(&buf[..n]);
                                        if request.windows(4).any(|w| w == b"\r\n\r\n") {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            if stream.write_all(header.as_bytes()).is_err() {
                                continue;
                            }
                            let first = first_chunk.min(body.len());
                            let mut aborted = stream.write_all(&body[..first]).is_err();
                            let _ = stream.flush();
                            if !aborted && first < body.len() {
                                if !delay_before_rest.is_zero() {
                                    let deadline = Instant::now() + delay_before_rest;
                                    while Instant::now() < deadline
                                        && !stop_thread.load(Ordering::SeqCst)
                                    {
                                        std::thread::sleep(Duration::from_millis(10));
                                    }
                                }
                                let chunk = rest_chunk.max(1);
                                let mut offset = first;
                                while offset < body.len()
                                    && !stop_thread.load(Ordering::SeqCst)
                                {
                                    let end = (offset + chunk).min(body.len());
                                    if stream.write_all(&body[offset..end]).is_err() {
                                        aborted = true;
                                        break;
                                    }
                                    let _ = stream.flush();
                                    offset = end;
                                    if !rest_delay.is_zero() {
                                        std::thread::sleep(rest_delay);
                                    }
                                }
                            }
                            let _ = aborted;
                            let _ = stream.shutdown(Shutdown::Both);
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })
            .unwrap();
        TestHttpServer {
            url: format!("http://{addr}/video.mp4"),
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn ffmpeg_available() -> bool {
        program_available(&command_path("HG_FFMPEG", "ffmpeg"))
            && program_available(&command_path("HG_FFPROBE", "ffprobe"))
    }

    fn generate_test_media(tag: &str, faststart: bool, large: bool) -> Option<PathBuf> {
        if !ffmpeg_available() {
            return None;
        }
        let dir = mktemp_dir(tag);
        let path = dir.join(format!("{tag}.mp4"));
        let mut cmd = Command::new(command_path("HG_FFMPEG", "ffmpeg"));
        cmd.args(["-v", "error", "-y"]);
        if large {
            cmd.args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=640x360:rate=30:duration=6",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=6",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "16",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-b:a",
                "128k",
                "-shortest",
            ]);
        } else {
            cmd.args([
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=320x180:rate=30:duration=2",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=2",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-b:a",
                "96k",
                "-shortest",
            ]);
        }
        if faststart {
            cmd.args(["-movflags", "+faststart"]);
        }
        cmd.arg(&path);
        let status = cmd.status().ok()?;
        if status.success() && path.exists() {
            Some(path)
        } else {
            None
        }
    }

    #[test]
    fn mp4_moov_position_detects_faststart_and_tail_moov() {
        let Some(fast) = generate_test_media("moovfast", true, false) else {
            return;
        };
        let Some(slow) = generate_test_media("moovslow", false, false) else {
            return;
        };
        let fast_bytes = fs::read(&fast).unwrap();
        let slow_bytes = fs::read(&slow).unwrap();
        assert_eq!(mp4_moov_position(&fast_bytes), Some(true));
        assert_eq!(mp4_moov_position(&slow_bytes), Some(false));
        assert_eq!(mp4_moov_position(&fast_bytes[..4]), None);
        let _ = fs::remove_dir_all(fast.parent().unwrap());
        let _ = fs::remove_dir_all(slow.parent().unwrap());
    }

    #[test]
    fn progressive_cache_dedup_downloads_once_and_cancel_cleans_part() {
        let Some(fixture) = generate_test_media("progfix", true, true) else {
            return;
        };
        let bytes = fs::read(&fixture).unwrap();
        let _ = fs::remove_dir_all(fixture.parent().unwrap());
        let server = spawn_http_server(
            bytes.clone(),
            bytes.len(),
            Duration::ZERO,
            0,
            Duration::ZERO,
        );
        let dir = mktemp_dir("dedup");
        let cache = ProgressiveMediaCache::with_max_bytes(&dir, DEFAULT_PROGRESSIVE_CACHE_BYTES);
        let request1 =
            ProgressiveRequest::new(&server.url).with_proxy(hg_net::http::ProxyMode::Direct);
        let job1 = cache.ensure_download(request1.clone()).unwrap();
        let job2 = cache.ensure_download(request1).unwrap();
        assert_eq!(job1.digest(), job2.digest());
        let out1 = job1.wait_complete().unwrap();
        let out2 = job2.wait_complete().unwrap();
        assert_eq!(out1, out2);
        assert!(out1.exists());
        assert_eq!(job1.status(), ProgressiveStatus::Ready);
        assert_eq!(job1.progress(), 1.0);
        assert_eq!(server.requests.load(Ordering::SeqCst), 1);
        assert_eq!(cache.lookup_complete(job1.digest()), Some(out1.clone()));

        // Cancellation: slow server with small first chunk.
        let cancel_server = spawn_http_server(
            bytes.clone(),
            16 * 1024,
            Duration::from_millis(50),
            16 * 1024,
            Duration::from_millis(100),
        );
        let cancel_request =
            ProgressiveRequest::new(&cancel_server.url).with_proxy(hg_net::http::ProxyMode::Direct);
        let cancel_job = cache.ensure_download(cancel_request).unwrap();
        let started = Instant::now();
        while cancel_job.downloaded_bytes() == 0 && started.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        cancel_job.cancel();
        assert!(cancel_job.is_cancelled());
        let deadline = Instant::now() + Duration::from_secs(3);
        while cancel_job.part_path().exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!cancel_job.part_path().exists());
        assert!(cancel_job.wait_complete().is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_media_async_local_and_progressive_pipe_over_http() {
        let dir = mktemp_dir("prepare");
        let mut engine = FfmpegEngine::new()
            .with_cache_dir(&dir)
            .with_cache_dir(dir.join("cache"));
        engine.set_media_proxy("direct", None);
        let local = engine.prepare_media_async("/tmp/movie.mp4").unwrap();
        assert!(local.is_ready());
        assert_eq!(local.progress(), 1.0);
        assert_eq!(local.status_label(), "媒体已就绪");
        let prepared = local.wait().unwrap();
        assert_eq!(prepared.local_path, "/tmp/movie.mp4");
        assert!(!prepared.progressive);

        let Some(fixture) = generate_test_media("progfix2", true, true) else {
            let _ = fs::remove_dir_all(&dir);
            return;
        };
        let bytes = fs::read(&fixture).unwrap();
        let _ = fs::remove_dir_all(fixture.parent().unwrap());
        assert!(bytes.len() > PROGRESSIVE_PREBUFFER_BYTES as usize * 2);
        let first_chunk = (bytes.len() / 3).max(PROGRESSIVE_PREBUFFER_BYTES as usize + 4096);
        let server = spawn_http_server(
            bytes.clone(),
            first_chunk,
            Duration::from_millis(700),
            64 * 1024,
            Duration::from_millis(20),
        );
        let handle = engine.prepare_media_async(&server.url).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut got_progressive = false;
        while Instant::now() < deadline {
            if let Some(Ok(media)) = handle.try_take() {
                if media.progressive {
                    got_progressive = true;
                    assert!(media.downloaded_bytes < media.total_bytes.unwrap_or(u64::MAX));
                    assert!(!handle.status_label().is_empty());
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(
            got_progressive,
            "expected progressive readiness before full download"
        );
        let complete = handle.wait().unwrap();
        assert!(!complete.progressive);
        assert!(Path::new(&complete.local_path).exists());
        // A second prepare hits the completed cache.
        let cached = engine.prepare_media_async(&server.url).unwrap();
        let cached_media = cached.wait().unwrap();
        assert!(cached_media.cache_hit);
        assert_eq!(cached_media.local_path, complete.local_path);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ffmpeg_stream_enhances_in_background_and_reports_ambient() {
        let Some(fixture) = generate_test_media("stream", true, false) else {
            return;
        };
        let dir = mktemp_dir("streamcache");
        let mut engine = FfmpegEngine::new().with_cache_dir(&dir);
        let info = engine.probe(&fixture.to_string_lossy()).unwrap();
        assert!(info.width >= 320 && info.height >= 180);
        assert!(info.duration > 1.5);
        let mut stream = engine
            .start_video_stream(&fixture.to_string_lossy(), 0.0, 320, 1.0)
            .unwrap();
        assert!(stream.is_running());
        let started = Instant::now();
        let mut first_ts: Option<f32> = None;
        let mut seen = 0u64;
        while seen == 0 && started.elapsed() < Duration::from_secs(4) {
            if let Some((_seq, frame, ts)) = stream.latest() {
                assert_eq!((frame.width, frame.height), (320, 180));
                first_ts = Some(ts);
                seen = 1;
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert_eq!(seen, 1, "video stream produced no frame");
        // Switch to Anime4K without restarting ffmpeg.
        stream.set_enhancement("anime4k", 40.0);
        let switch_started = Instant::now();
        let mut doubled = false;
        while switch_started.elapsed() < Duration::from_secs(3) {
            if let Some((_seq, frame, _ts)) = stream.latest() {
                if frame.width != 640 {
                    // A frame decoded just before the mode switch can still be
                    // in flight; wait for the next Anime4K frame.
                    continue;
                }
                assert_eq!((frame.width, frame.height), (640, 360));
                doubled = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        assert!(doubled, "background anime4k did not produce 2x frame");
        assert!(stream.is_running());
        // Ambient backdrop only computed when enabled.
        stream.set_enhancement("sharpen", 50.0);
        stream.set_ambient_enabled(true);
        let amb_started = Instant::now();
        let mut got_ambient = false;
        let mut later_ts: Option<f32> = None;
        while amb_started.elapsed() < Duration::from_secs(3) {
            if let Some((_seq, frame, ambient, ts)) = stream.latest_with_ambient() {
                if frame.width == 640 {
                    // A frame decoded just before the mode switch can still be
                    // in flight; wait for the next sharpen frame.
                    continue;
                }
                assert_eq!((frame.width, frame.height), (320, 180));
                let ambient = ambient.expect("ambient frame when enabled");
                assert_eq!((ambient.width, ambient.height), (40, 24));
                later_ts = Some(ts);
                got_ambient = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        assert!(got_ambient, "ambient frame missing");
        stream.set_ambient_enabled(false);
        let off_started = Instant::now();
        let mut got_without_ambient = false;
        while off_started.elapsed() < Duration::from_secs(3) {
            if let Some((_seq, frame, ambient, _ts)) = stream.latest_with_ambient() {
                assert_eq!((frame.width, frame.height), (320, 180));
                if ambient.is_none() {
                    got_without_ambient = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        assert!(got_without_ambient);
        let elapsed = started.elapsed().as_secs_f32();
        if let (Some(first), Some(later)) = (first_ts, later_ts) {
            assert!(
                later >= first,
                "timestamps must not go backwards: {first} -> {later}"
            );
            assert!(
                later - first <= elapsed + 0.5,
                "timestamp drift too large: {later} vs elapsed {elapsed}"
            );
        }
        stream.stop();
        assert!(!stream.is_running());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(fixture.parent().unwrap());
    }

    #[test]
    fn ffmpeg_progressive_pipe_streams_before_full_download() {
        let Some(fixture) = generate_test_media("pipefix", true, true) else {
            return;
        };
        let bytes = fs::read(&fixture).unwrap();
        let _ = fs::remove_dir_all(fixture.parent().unwrap());
        assert!(bytes.len() > PROGRESSIVE_PREBUFFER_BYTES as usize * 2);
        let first_chunk = (bytes.len() / 3).max(PROGRESSIVE_PREBUFFER_BYTES as usize + 4096);
        let server = spawn_http_server(
            bytes.clone(),
            first_chunk,
            Duration::from_millis(1100),
            64 * 1024,
            Duration::from_millis(10),
        );
        let dir = mktemp_dir("pipecache");
        let mut engine = FfmpegEngine::new().with_cache_dir(&dir);
        engine.set_media_proxy("direct", None);
        let plan = engine.resolve_input_plan(&server.url).unwrap();
        assert!(plan.is_progressive(), "faststart MP4 should use pipe");
        let request = engine.progressive_request(&server.url);
        let job = engine.media_cache().ensure_download(request).unwrap();
        let started = Instant::now();
        let mut stream = engine
            .start_video_stream(&server.url, 0.0, 320, 4.0)
            .unwrap();
        let mut got = false;
        while started.elapsed() < Duration::from_millis(900) {
            if let Some((_seq, frame, ts)) = stream.latest() {
                assert_eq!((frame.width, frame.height), (320, 180));
                got = true;
                eprintln!(
                    "progressive pipe first frame at {:?}, ts={ts:.3}, downloaded={}/{:?}",
                    started.elapsed(),
                    job.downloaded_bytes(),
                    job.total_bytes()
                );
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            got,
            "pipe stream produced no frame before download finished"
        );
        assert!(
            !job.is_ready(),
            "frame arrived only after complete download"
        );
        stream.stop();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ffmpeg_moov_at_end_waits_for_complete_cache() {
        let Some(fixture) = generate_test_media("tailfix", false, false) else {
            return;
        };
        let bytes = fs::read(&fixture).unwrap();
        let _ = fs::remove_dir_all(fixture.parent().unwrap());
        let server = spawn_http_server(bytes, usize::MAX, Duration::ZERO, 0, Duration::ZERO);
        let dir = mktemp_dir("tailcache");
        let mut engine = FfmpegEngine::new().with_cache_dir(&dir);
        engine.set_media_proxy("direct", None);
        let info = engine.probe(&server.url).unwrap();
        assert!(info.width > 0);
        let request = engine.progressive_request(&server.url);
        let job = engine.media_cache().ensure_download(request).unwrap();
        assert!(job.is_ready());
        assert!(!engine
            .resolve_input_plan(&server.url)
            .unwrap()
            .is_progressive());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn run_pcm_to_file(fixture: &Path, position: f32, speed: f32) -> (Vec<u8>, Duration) {
        let dir = mktemp_dir("pcm");
        let out = dir.join("out.pcm");
        let script = format!("cat > '{}'", out.to_string_lossy());
        let input = MediaInput::Local {
            path: fixture.to_string_lossy().to_string(),
            key: None,
        };
        let started = Instant::now();
        let mut control = start_pcm_pipe_audio(
            &command_path("HG_FFMPEG", "ffmpeg"),
            &input,
            position,
            1.0,
            speed,
            "sh",
            &["-c".to_string(), script],
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        while control.is_active() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!control.is_active(), "pcm pipeline did not finish");
        let elapsed = started.elapsed();
        control.stop();
        let bytes = fs::read(&out).unwrap_or_default();
        let _ = fs::remove_dir_all(&dir);
        (bytes, elapsed)
    }

    #[cfg(unix)]
    #[test]
    fn pcm_pipe_streams_raw_audio_with_seek_and_speed() {
        let Some(fixture) = generate_test_media("pcmfix", true, false) else {
            return;
        };
        let path = fixture.to_string_lossy().to_string();
        let (full, full_elapsed) = run_pcm_to_file(&fixture, 0.0, 1.0);
        // 2s * 48000Hz * 2ch * 2bytes = 384000 bytes (allow AAC edge padding).
        assert!(
            full.len() > 300_000 && full.len() <= 420_000,
            "unexpected pcm size {}",
            full.len()
        );
        eprintln!(
            "pcm pipe 2s audio: {} bytes in {:?}",
            full.len(),
            full_elapsed
        );
        let (half, _) = run_pcm_to_file(&fixture, 1.0, 1.0);
        assert!(
            half.len() > 120_000 && half.len() < 240_000,
            "seeked pcm size {}",
            half.len()
        );
        let (fast, _) = run_pcm_to_file(&fixture, 0.0, 2.0);
        assert!(
            fast.len() > 120_000 && fast.len() < 240_000,
            "2x pcm size {}",
            fast.len()
        );
        let _ = path;
        let _ = fs::remove_dir_all(fixture.parent().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn pcm_pipe_stop_kills_processes_promptly() {
        let Some(fixture) = generate_test_media("pcmstop", true, false) else {
            return;
        };
        let input = MediaInput::Local {
            path: fixture.to_string_lossy().to_string(),
            key: None,
        };
        let mut control = start_pcm_pipe_audio(
            &command_path("HG_FFMPEG", "ffmpeg"),
            &input,
            0.0,
            1.0,
            1.0,
            "sh",
            &["-c".to_string(), "sleep 30".to_string()],
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(150));
        let started = Instant::now();
        control.stop();
        let elapsed = started.elapsed();
        assert!(!control.is_active());
        assert!(
            elapsed < Duration::from_secs(2),
            "stop took too long: {elapsed:?}"
        );
        let _ = fs::remove_dir_all(fixture.parent().unwrap());
    }
}
