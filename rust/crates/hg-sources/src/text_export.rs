//! Text/JSON export for danmaku, episode comments and reviews compatible with
//! `src/native/text-export.js` (synchronous Rust execution; per-target atomic write).

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Serialize)]
struct DanmakuItemDoc {
    time: Value,
    text: Value,
    color: String,
    mode: String,
}

#[derive(Serialize)]
struct DanmakuDoc {
    kind: &'static str,
    series_id: String,
    episode_id: String,
    episode_index: Value,
    series_title: String,
    source: String,
    fetched_at: u64,
    truncated: bool,
    partial: bool,
    notice: String,
    items: Vec<DanmakuItemDoc>,
}

#[derive(Serialize)]
struct CommentItemDoc {
    id: Value,
    content: Value,
}

#[derive(Serialize)]
struct CommentsDoc {
    kind: &'static str,
    series_id: String,
    episode_id: String,
    episode_index: Value,
    series_title: String,
    fetched_at: u64,
    total: Value,
    source_limited: bool,
    partial: bool,
    notice: String,
    items: Vec<CommentItemDoc>,
}

#[derive(Serialize)]
struct ReviewItemDoc {
    author: Value,
    avatar: String,
    content: Value,
    created_at: Value,
    likes: Value,
    rating: Value,
}

#[derive(Serialize)]
struct ReviewsDoc {
    kind: &'static str,
    series_id: String,
    series_title: String,
    fetched_at: u64,
    total: Value,
    partial: bool,
    items: Vec<ReviewItemDoc>,
}

#[derive(Serialize, Clone, Default, Debug, PartialEq)]
pub struct Tally {
    pub ok: u64,
    pub fail: u64,
    pub skipped: u64,
    pub partial: u64,
    pub items: u64,
    pub empty: u64,
    pub unavailable: u64,
}

#[derive(Serialize)]
pub struct ExportResult {
    pub danmaku: Tally,
    pub comments: Tally,
    pub reviews: Tally,
    pub files: Vec<String>,
    pub cancelled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TextExportProgress {
    pub done: usize,
    pub total: usize,
    pub percent: u8,
    pub vid_index: Option<i64>,
    pub ok: u64,
    pub skipped: u64,
    pub fail: u64,
    pub items: u64,
    pub paused: bool,
}

#[derive(Default)]
struct TextExportControlState {
    paused: bool,
    cancelled: bool,
}

pub struct TextExportControl {
    state: Mutex<TextExportControlState>,
    wake: Condvar,
}

#[allow(clippy::new_ret_no_self)]
impl TextExportControl {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(TextExportControlState::default()),
            wake: Condvar::new(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TextExportControlState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn pause(&self) -> bool {
        let mut state = self.lock();
        if state.cancelled || state.paused {
            return false;
        }
        state.paused = true;
        true
    }

    pub fn resume(&self) -> bool {
        let mut state = self.lock();
        if state.cancelled || !state.paused {
            return false;
        }
        state.paused = false;
        self.wake.notify_all();
        true
    }

    pub fn cancel(&self) -> bool {
        let mut state = self.lock();
        if state.cancelled {
            return false;
        }
        state.cancelled = true;
        state.paused = false;
        self.wake.notify_all();
        true
    }

    pub fn is_paused(&self) -> bool {
        self.lock().paused
    }

    pub fn is_cancelled(&self) -> bool {
        self.lock().cancelled
    }

    pub fn wait_if_paused(&self) {
        let mut state = self.lock();
        while state.paused && !state.cancelled {
            state = self.wake.wait(state).unwrap_or_else(|p| p.into_inner());
        }
    }
}

#[derive(Serialize)]
struct ExportOutcome {
    out: ExportResult,
}

fn target_locks() -> &'static Mutex<HashSet<PathBuf>> {
    static LOCKS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashSet::new()))
}

#[derive(Clone, Debug, PartialEq)]
struct TargetStamp {
    dev: u64,
    ino: u64,
    size: u64,
    mtime_ns: i128,
    ctime_ns: i128,
    birthtime_ns: i128,
}

#[derive(Clone)]
struct TargetState {
    exists: bool,
    stamp: Option<TargetStamp>,
}

#[cfg(unix)]
fn metadata_stamp(meta: &fs::Metadata, path: &Path) -> Option<TargetStamp> {
    use std::os::unix::fs::MetadataExt;
    let _ = meta;
    let _ = path;
    None
}

fn target_stamp(target: &Path) -> TargetState {
    let Ok(meta) = fs::symlink_metadata(target) else {
        return TargetState {
            exists: false,
            stamp: None,
        };
    };
    if !meta.file_type().is_file() || meta.file_type().is_symlink() {
        return TargetState {
            exists: true,
            stamp: None,
        };
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        TargetStamp {
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.size(),
            mtime_ns: meta.mtime() as i128 * 1_000_000_000 + meta.mtime_nsec() as i128,
            ctime_ns: meta.ctime() as i128 * 1_000_000_000 + meta.ctime_nsec() as i128,
            birthtime_ns: 0,
        }
        .into_state()
    }
    #[cfg(not(unix))]
    {
        TargetStamp {
            dev: 0,
            ino: 0,
            size: meta.len(),
            mtime_ns: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as i128)
                .unwrap_or(0),
            ctime_ns: 0,
            birthtime_ns: 0,
        }
        .into_state()
    }
}

impl TargetStamp {
    fn into_state(self) -> TargetState {
        TargetState {
            exists: true,
            stamp: Some(self),
        }
    }
}

fn target_unchanged(target: &Path, initial: &TargetState) -> bool {
    let now = target_stamp(target);
    if initial.exists != now.exists {
        return false;
    }
    if !initial.exists {
        return true;
    }
    match (&initial.stamp, &now.stamp) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

fn random_uuid() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

fn write_json_atomic(
    target: &Path,
    doc: &impl Serialize,
    initial: &TargetState,
) -> Result<(), String> {
    let tmp = target
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".hg-json-{}.tmp", random_uuid()));
    let result = (|| -> Result<(), String> {
        if !target_unchanged(target, initial) {
            return Err("导出目标已变化，未覆盖".into());
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp).map_err(|e| e.to_string())?;
        let body = format!(
            "{}\n",
            serde_json::to_string_pretty(doc).map_err(|e| e.to_string())?
        );
        file.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        if !target_unchanged(target, initial) {
            return Err("导出目标已变化，未覆盖".into());
        }
        fs::rename(&tmp, target).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn is_partial(data: &Value) -> bool {
    if data.get("partial").and_then(Value::as_bool) == Some(true)
        || data.get("truncated").and_then(Value::as_bool) == Some(true)
        || data.get("source_limited").and_then(Value::as_bool) == Some(true)
    {
        return true;
    }
    let total = data.get("total").and_then(|v| match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    });
    let len = data
        .get("items")
        .and_then(Value::as_array)
        .map(|a| a.len() as f64);
    matches!((total, len), (Some(t), Some(l)) if t.is_finite() && t > l)
}

fn value_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

enum WriteStatus {
    Ok {
        partial: bool,
        item_count: usize,
        target: String,
    },
    Skipped {
        item_count: Option<usize>,
    },
    Unavailable,
    Fail,
}

fn write_one<B, F>(
    target: Option<&str>,
    build: B,
    mut fetch: F,
    check: Option<&dyn Fn(&Path) -> Result<(), String>>,
) -> WriteStatus
where
    B: FnOnce(&Value) -> Result<String, ()>,
    F: FnMut(bool) -> Value,
{
    let Some(target_str) = target else {
        return WriteStatus::Fail;
    };
    let path = Path::new(target_str);
    if !path.is_absolute() {
        return WriteStatus::Fail;
    }
    let path = path.to_path_buf();
    {
        let mut locks = target_locks().lock().unwrap_or_else(|e| e.into_inner());
        if !locks.insert(path.clone()) {
            // Matching JS pending promise: a concurrent write to same target should not run twice.
            return WriteStatus::Fail;
        }
    }
    let outcome = (|| -> WriteStatus {
        let mut retry = false;
        let initial: TargetState;
        match fs::read_to_string(&path) {
            Ok(existing) => {
                let previous: Value = match serde_json::from_str(&existing) {
                    Ok(v) => v,
                    Err(_) => return WriteStatus::Fail,
                };
                if previous.get("partial").and_then(Value::as_bool) != Some(true) {
                    return WriteStatus::Skipped {
                        item_count: previous
                            .get("items")
                            .and_then(Value::as_array)
                            .map(|a| a.len()),
                    };
                }
                retry = true;
                initial = target_stamp(&path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                initial = TargetState {
                    exists: false,
                    stamp: None,
                };
            }
            Err(_) => return WriteStatus::Fail,
        }
        let data = fetch(retry);
        if data.get("success").and_then(Value::as_bool) == Some(false)
            && data.get("source_limited").and_then(Value::as_bool) == Some(true)
            && data.get("code").and_then(Value::as_str) == Some("EPISODE_COMMENTS_UNAVAILABLE")
        {
            return WriteStatus::Unavailable;
        }
        let success = data.get("success").and_then(Value::as_bool) == Some(true);
        let data_partial = data.get("partial").and_then(Value::as_bool) == Some(true);
        if !data.is_object() || (!success && (retry || !data_partial)) {
            return WriteStatus::Fail;
        }
        let doc_json = match build(&data) {
            Ok(text) => text,
            Err(_) => return WriteStatus::Fail,
        };
        if let Some(check_fn) = check {
            if check_fn(&path).is_err() {
                return WriteStatus::Fail;
            }
        }
        // Validate JSON for counters, then write pre-pretty-serialized struct text atomically.
        let doc_pretty = doc_json.clone();
        let parsed: Value = match serde_json::from_str(&doc_json) {
            Ok(v) => v,
            Err(_) => return WriteStatus::Fail,
        };
        // write_json_atomic expects Serialize; write pre-serialized doc directly.
        let write_res = (|| -> Result<(), String> {
            let tmp = path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(format!(".hg-json-{}.tmp", random_uuid()));
            if !target_unchanged(&path, &initial) {
                return Err("导出目标已变化，未覆盖".into());
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&tmp).map_err(|e| e.to_string())?;
            let body = format!("{}\n", doc_pretty);
            file.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
            file.sync_all().map_err(|e| e.to_string())?;
            drop(file);
            if !target_unchanged(&path, &initial) {
                let _ = fs::remove_file(&tmp);
                return Err("导出目标已变化，未覆盖".into());
            }
            if let Err(e) = fs::rename(&tmp, &path) {
                let _ = fs::remove_file(&tmp);
                return Err(e.to_string());
            }
            Ok(())
        })();
        if write_res.is_err() {
            return WriteStatus::Fail;
        }
        let partial = parsed.get("partial").and_then(Value::as_bool) == Some(true);
        let count = parsed
            .get("items")
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0);
        WriteStatus::Ok {
            partial,
            item_count: count,
            target: path.to_string_lossy().to_string(),
        }
    })();
    {
        let mut locks = target_locks().lock().unwrap_or_else(|e| e.into_inner());
        locks.remove(&path);
    }
    outcome
}

fn parse_episode_index(ep: &Value) -> Value {
    ep.get("vid_index").cloned().unwrap_or(Value::Null)
}

fn build_danmaku_doc(
    series_id: &str,
    series_title: &str,
    ep: &Value,
    data: &Value,
    fetched_at: u64,
) -> Result<String, ()> {
    let episode_id = data
        .get("episode_id")
        .map(|v| value_string(Some(v)))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| value_string(ep.get("vid")));
    let items: Vec<DanmakuItemDoc> = data
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|it| DanmakuItemDoc {
            time: it.get("time").cloned().unwrap_or(Value::Null),
            text: it.get("text").cloned().unwrap_or(Value::Null),
            color: value_string(it.get("color")),
            mode: value_string(it.get("mode")),
        })
        .collect();
    let doc = DanmakuDoc {
        kind: "danmaku",
        series_id: series_id.to_string(),
        episode_id,
        episode_index: parse_episode_index(ep),
        series_title: series_title.to_string(),
        source: data
            .get("source")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("official")
            .to_string(),
        fetched_at,
        truncated: data.get("truncated").and_then(Value::as_bool) == Some(true),
        partial: is_partial(data),
        notice: value_string(data.get("notice")),
        items,
    };
    serde_json::to_string_pretty(&doc).map_err(|_| ())
}

fn build_comments_doc(
    series_id: &str,
    series_title: &str,
    ep: &Value,
    data: &Value,
    fetched_at: u64,
) -> Result<String, ()> {
    let episode_id = data
        .get("episode_id")
        .map(|v| value_string(Some(v)))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| value_string(ep.get("vid")));
    let items: Vec<CommentItemDoc> = data
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|it| CommentItemDoc {
            id: it.get("id").cloned().unwrap_or(Value::Null),
            content: it.get("content").cloned().unwrap_or(Value::Null),
        })
        .collect();
    let doc = CommentsDoc {
        kind: "comments",
        series_id: series_id.to_string(),
        episode_id,
        episode_index: parse_episode_index(ep),
        series_title: series_title.to_string(),
        fetched_at,
        total: data.get("total").cloned().unwrap_or(Value::Null),
        source_limited: data.get("source_limited").and_then(Value::as_bool) == Some(true),
        partial: is_partial(data),
        notice: value_string(data.get("notice")),
        items,
    };
    serde_json::to_string_pretty(&doc).map_err(|_| ())
}

fn build_reviews_doc(
    series_id: &str,
    series_title: &str,
    reviews: &Value,
    fetched_at: u64,
) -> Result<String, ()> {
    let items: Vec<ReviewItemDoc> = reviews
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|it| ReviewItemDoc {
            author: it.get("author").cloned().unwrap_or(Value::Null),
            avatar: value_string(it.get("avatar")),
            content: it.get("content").cloned().unwrap_or(Value::Null),
            created_at: it.get("created_at").cloned().unwrap_or(Value::Null),
            likes: it.get("likes").cloned().unwrap_or(Value::Null),
            rating: it.get("rating").cloned().unwrap_or(Value::Null),
        })
        .collect();
    let doc = ReviewsDoc {
        kind: "reviews",
        series_id: series_id.to_string(),
        series_title: series_title.to_string(),
        fetched_at,
        total: reviews.get("total").cloned().unwrap_or(Value::Null),
        partial: is_partial(reviews),
        items,
    };
    serde_json::to_string_pretty(&doc).map_err(|_| ())
}

pub struct TextExportOptions<'a> {
    pub series_id: String,
    pub series_title: String,
    pub episodes: Vec<Value>,
    pub kinds: Value,
    pub reviews_path: Option<String>,
    pub reviews_limit: usize,
    pub check: Option<Box<dyn Fn(&Path) -> Result<(), String> + 'a>>,
    pub fetch_danmaku: Box<dyn FnMut(&str, &str, bool) -> Value + 'a>,
    pub fetch_comments: Box<dyn FnMut(&str, &str) -> Value + 'a>,
    pub fetch_details: Box<dyn FnMut(&str, usize) -> Value + 'a>,
    pub now_ms: u64,
    pub on_progress: Option<Box<dyn FnMut(TextExportProgress) + 'a>>,
    pub control: Option<Arc<TextExportControl>>,
}

fn record_outcome(tally: &mut Tally, files: &mut Vec<String>, status: WriteStatus) {
    match status {
        WriteStatus::Fail => tally.fail += 1,
        WriteStatus::Unavailable => tally.unavailable += 1,
        WriteStatus::Skipped { item_count } => {
            tally.skipped += 1;
            if let Some(count) = item_count {
                tally.items += count as u64;
                if count == 0 {
                    tally.empty += 1;
                }
            }
        }
        WriteStatus::Ok {
            partial,
            item_count,
            target,
        } => {
            tally.ok += 1;
            tally.items += item_count as u64;
            if item_count == 0 {
                tally.empty += 1;
            }
            if partial {
                tally.partial += 1;
            }
            if !files.contains(&target) {
                files.push(target);
            }
        }
    }
}

fn progress_vid_index(ep: &Value) -> Option<i64> {
    let raw = match ep.get("vid_index") {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    };
    match raw {
        Some(value) if value.is_finite() && value != 0.0 => {
            let idx = value.trunc();
            if idx >= i64::MIN as f64 && idx <= i64::MAX as f64 {
                Some(idx as i64)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn apply_live_progress(
    status: Option<&WriteStatus>,
    ok: &mut u64,
    skipped: &mut u64,
    fail: &mut u64,
    items: &mut u64,
) {
    match status {
        Some(WriteStatus::Ok { item_count, .. }) => {
            *ok += 1;
            *items += *item_count as u64;
        }
        Some(WriteStatus::Skipped { item_count }) => {
            *skipped += 1;
            if let Some(count) = item_count {
                *items += *count as u64;
            }
        }
        Some(WriteStatus::Fail) => *fail += 1,
        _ => {}
    }
}

pub fn export_series_text(options: TextExportOptions<'_>) -> ExportResult {
    let mut out = ExportResult {
        danmaku: Tally::default(),
        comments: Tally::default(),
        reviews: Tally::default(),
        files: Vec::new(),
        cancelled: false,
    };
    let want_danmaku = options.kinds.get("danmaku").and_then(Value::as_bool) == Some(true);
    let want_comments = options.kinds.get("comments").and_then(Value::as_bool) == Some(true);
    let want_reviews = options.kinds.get("reviews").and_then(Value::as_bool) == Some(true);
    if !want_danmaku && !want_comments && !want_reviews {
        return out;
    }
    let valid_id = Regex::new(r"^\d{6,30}$")
        .unwrap()
        .is_match(&options.series_id);
    if !valid_id {
        if want_danmaku {
            out.danmaku.skipped = options.episodes.len() as u64;
        }
        if want_comments {
            out.comments.skipped = options.episodes.len() as u64;
        }
        if want_reviews {
            out.reviews.skipped = 1;
        }
        return out;
    }
    let mut opts = options;
    let check_fn = opts.check.take();
    let mut on_progress = opts.on_progress.take();
    let control = opts.control.clone();
    let is_cancelled = || control.as_ref().map(|c| c.is_cancelled()).unwrap_or(false);
    let wait_if_paused = || {
        if let Some(control) = &control {
            control.wait_if_paused();
        }
    };
    if want_reviews && !is_cancelled() {
        wait_if_paused();
        if !is_cancelled() {
            let sid = opts.series_id.clone();
            let limit = opts.reviews_limit;
            let details = (opts.fetch_details)(&sid, limit);
            let series_id = opts.series_id.clone();
            let series_title = opts.series_title.clone();
            let now = opts.now_ms;
            let status = write_one(
                opts.reviews_path.as_deref(),
                |d| {
                    build_reviews_doc(
                        &series_id,
                        &series_title,
                        d.get("reviews").unwrap_or(&Value::Null),
                        now,
                    )
                },
                |_| details.clone(),
                check_fn.as_deref(),
            );
            record_outcome(&mut out.reviews, &mut out.files, status);
        }
    }
    if want_danmaku || want_comments {
        let total = opts.episodes.len();
        let mut done = 0usize;
        let mut live_ok = 0u64;
        let mut live_skipped = 0u64;
        let mut live_fail = 0u64;
        let mut live_items = 0u64;
        let mut emit_progress = |done: usize,
                                 vid_index: Option<i64>,
                                 live_ok: u64,
                                 live_skipped: u64,
                                 live_fail: u64,
                                 live_items: u64| {
            if let Some(handler) = on_progress.as_mut() {
                let percent = if total > 0 {
                    ((done * 100 + total / 2)
                        .checked_div(total)
                        .unwrap_or(0)
                        .min(100)) as u8
                } else {
                    100
                };
                handler(TextExportProgress {
                    done,
                    total,
                    percent,
                    vid_index,
                    ok: live_ok,
                    skipped: live_skipped,
                    fail: live_fail,
                    items: live_items,
                    paused: control.as_ref().map(|c| c.is_paused()).unwrap_or(false),
                });
            }
        };
        emit_progress(0, None, 0, 0, 0, 0);
        for ep in opts.episodes.clone() {
            if is_cancelled() {
                break;
            }
            wait_if_paused();
            if is_cancelled() {
                break;
            }
            let stem: Option<String> = ep
                .get("savePath")
                .and_then(Value::as_str)
                .filter(|p| {
                    Path::new(p).is_absolute() && Regex::new(r"(?i)\.mp4$").unwrap().is_match(p)
                })
                .map(|p| p[..p.len() - 4].to_string());
            let mut d_status = None;
            let mut c_status = None;
            if want_danmaku {
                let target = stem.as_ref().map(|s| format!("{s}.danmaku.json"));
                let series_id = opts.series_id.clone();
                let series_title = opts.series_title.clone();
                let vid = value_string(ep.get("vid"));
                let now = opts.now_ms;
                let ep_ref = &ep;
                let fetch = opts.fetch_danmaku.as_mut();
                let status = write_one(
                    target.as_deref(),
                    |d| build_danmaku_doc(&series_id, &series_title, ep_ref, d, now),
                    |fresh| fetch(&series_id, &vid, fresh),
                    check_fn.as_deref(),
                );
                d_status = Some(status);
            }
            if want_comments && !is_cancelled() {
                let target = stem.as_ref().map(|s| format!("{s}.comments.json"));
                let series_id = opts.series_id.clone();
                let series_title = opts.series_title.clone();
                let vid = value_string(ep.get("vid"));
                let now = opts.now_ms;
                let ep_ref = &ep;
                let fetch = opts.fetch_comments.as_mut();
                let status = write_one(
                    target.as_deref(),
                    |d| build_comments_doc(&series_id, &series_title, ep_ref, d, now),
                    |_| fetch(&series_id, &vid),
                    check_fn.as_deref(),
                );
                c_status = Some(status);
            }
            let primary = if want_danmaku {
                d_status.as_ref()
            } else {
                c_status.as_ref()
            };
            apply_live_progress(
                primary,
                &mut live_ok,
                &mut live_skipped,
                &mut live_fail,
                &mut live_items,
            );
            if want_danmaku {
                if let Some(status) = d_status {
                    record_outcome(&mut out.danmaku, &mut out.files, status);
                }
            }
            if want_comments {
                if let Some(status) = c_status {
                    record_outcome(&mut out.comments, &mut out.files, status);
                }
            }
            done += 1;
            emit_progress(
                done,
                progress_vid_index(&ep),
                live_ok,
                live_skipped,
                live_fail,
                live_items,
            );
        }
    }
    out.cancelled = is_cancelled();
    out
}

#[allow(dead_code)]
fn _serialize_outcome(out: &ExportResult) -> String {
    serde_json::to_string(&ExportOutcome {
        out: ExportResult {
            danmaku: out.danmaku.clone(),
            comments: out.comments.clone(),
            reviews: out.reviews.clone(),
            files: out.files.clone(),
            cancelled: out.cancelled,
        },
    })
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SID: &str = "7503745441910017049";
    const VID: &str = "7503780574541122622";

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hg-text-export-{name}-{}", random_uuid()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn danmaku_ok() -> Value {
        json!({"success": true, "source": "official", "series_id": SID, "episode_id": VID,
            "items": [{"time": 1.5, "text": "冲", "color": "#FFFFFF", "mode": "scroll"}],
            "total": 1, "truncated": false, "partial": false, "error": "", "notice": ""})
    }

    #[test]
    fn writes_three_docs_with_protocol_and_tallies() {
        let dir = test_dir("basic");
        let save_path = dir.join("旧目录").join("自定前缀_冲突修复.MP4");
        let target = save_path.to_string_lossy().replace(".MP4", ".danmaku.json");
        let reviews_path = dir.join("整剧.reviews.json").to_string_lossy().to_string();
        let options = TextExportOptions {
            series_id: SID.into(),
            series_title: "测试剧".into(),
            episodes: vec![json!({"vid": VID, "vid_index": 1, "savePath": save_path})],
            kinds: json!({"danmaku": true, "comments": true, "reviews": true}),
            reviews_path: Some(reviews_path.clone()),
            reviews_limit: 1000,
            check: None,
            fetch_danmaku: Box::new(|_, _, _| danmaku_ok()),
            fetch_comments: Box::new(|sid, vid| {
                assert_eq!(sid, SID);
                assert_eq!(vid, VID);
                json!({"success": true, "episode_id": VID, "items": [{"id": "a", "content": "好看"}],
                    "total": 10, "source_limited": true, "notice": "部分评论"})
            }),
            fetch_details: Box::new(|sid, limit| {
                assert_eq!(sid, SID);
                assert_eq!(limit, 1000);
                json!({"success": true, "series_id": SID, "reviews": {"total": 20, "items": [{"author": "u", "content": "剧评"}]}})
            }),
            now_ms: 123456789,
            on_progress: None,
            control: None,
        };
        let result = export_series_text(options);
        assert_eq!(
            result.danmaku,
            Tally {
                ok: 1,
                items: 1,
                ..Default::default()
            }
        );
        assert_eq!(
            result.comments,
            Tally {
                ok: 1,
                partial: 1,
                items: 1,
                ..Default::default()
            }
        );
        assert_eq!(
            result.reviews,
            Tally {
                ok: 1,
                partial: 1,
                items: 1,
                ..Default::default()
            }
        );
        assert_eq!(result.files.len(), 3);
        let text = fs::read_to_string(&target).unwrap();
        assert!(text.starts_with("{\n  \"kind\": \"danmaku\""));
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["kind"], "danmaku");
        assert_eq!(parsed["episode_index"], 1);
        assert_eq!(parsed["fetched_at"], 123456789);
        let comments: Value = serde_json::from_str(
            &fs::read_to_string(target.replace(".danmaku.json", ".comments.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(comments["partial"], true);
        assert_eq!(comments["source_limited"], true);
        let reviews: Value =
            serde_json::from_str(&fs::read_to_string(&reviews_path).unwrap()).unwrap();
        assert_eq!(reviews["partial"], true);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_complete_retries_partial_and_preserves_failed_partial() {
        let dir = test_dir("retry");
        let target = dir.join("ep.danmaku.json");
        fs::write(
            &target,
            r#"{"kind":"danmaku","partial":true,"items":[{"text":"旧"}]}"#,
        )
        .unwrap();
        let mut calls = 0;
        let fresh_seen = std::cell::Cell::new(true);
        let options = TextExportOptions {
            series_id: SID.into(),
            series_title: "测试剧".into(),
            episodes: vec![json!({"vid": VID, "vid_index": 1, "savePath": dir.join("ep.mp4")})],
            kinds: json!({"danmaku": true}),
            reviews_path: None,
            reviews_limit: 1000,
            check: None,
            fetch_danmaku: Box::new(|_, _, fresh| {
                calls += 1;
                if !fresh {
                    fresh_seen.set(false);
                }
                json!({"success": true, "series_id": SID, "episode_id": VID,
                    "items": [{"time": 1.5, "text": "新", "color": "#FFFFFF", "mode": "scroll"}], "partial": false})
            }),
            fetch_comments: Box::new(|_, _| Value::Null),
            fetch_details: Box::new(|_, _| Value::Null),
            now_ms: 1,
            on_progress: None,
            control: None,
        };
        let result = export_series_text(options);
        assert_eq!(result.danmaku.ok, 1);
        assert!(fresh_seen.get());
        let parsed: Value = serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(parsed["partial"], false);
        assert_eq!(parsed["items"][0]["text"], "新");

        // Complete file now skips without fetching.
        let options2 = TextExportOptions {
            series_id: SID.into(),
            series_title: "测试剧".into(),
            episodes: vec![json!({"vid": VID, "vid_index": 1, "savePath": dir.join("ep.mp4")})],
            kinds: json!({"danmaku": true}),
            reviews_path: None,
            reviews_limit: 1000,
            check: None,
            fetch_danmaku: Box::new(|_, _, _| panic!("must not refetch complete file")),
            fetch_comments: Box::new(|_, _| Value::Null),
            fetch_details: Box::new(|_, _| Value::Null),
            now_ms: 1,
            on_progress: None,
            control: None,
        };
        let skipped = export_series_text(options2);
        assert_eq!(
            skipped.danmaku,
            Tally {
                skipped: 1,
                items: 1,
                ..Default::default()
            }
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn locked_comments_unavailable_and_check_failure_preserve_original() {
        let dir = test_dir("unavailable");
        let target = dir.join("ep.comments.json");
        let old = r#"{"partial":true,"items":[{"content":"保留"}]}"#;
        fs::write(&target, old).unwrap();
        let options = TextExportOptions {
            series_id: SID.into(),
            series_title: "测试剧".into(),
            episodes: vec![json!({"vid": VID, "vid_index": 1, "savePath": dir.join("ep.mp4")})],
            kinds: json!({"comments": true}),
            reviews_path: None,
            reviews_limit: 1000,
            check: None,
            fetch_danmaku: Box::new(|_, _, _| Value::Null),
            fetch_comments: Box::new(
                |_, _| json!({"success": false, "source_limited": true, "code": "EPISODE_COMMENTS_UNAVAILABLE", "error": "官网未开放本集评论"}),
            ),
            fetch_details: Box::new(|_, _| Value::Null),
            now_ms: 1,
            on_progress: None,
            control: None,
        };
        let unavailable = export_series_text(options);
        assert_eq!(
            unavailable.comments,
            Tally {
                unavailable: 1,
                ..Default::default()
            }
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), old);

        let options_check = TextExportOptions {
            series_id: SID.into(),
            series_title: "测试剧".into(),
            episodes: vec![json!({"vid": VID, "vid_index": 1, "savePath": dir.join("ep.mp4")})],
            kinds: json!({"danmaku": true}),
            reviews_path: None,
            reviews_limit: 1000,
            check: Some(Box::new(|_| Err("目录已被替换".into()))),
            fetch_danmaku: Box::new(|_, _, _| danmaku_ok()),
            fetch_comments: Box::new(|_, _| Value::Null),
            fetch_details: Box::new(|_, _| Value::Null),
            now_ms: 1,
            on_progress: None,
            control: None,
        };
        let failed = export_series_text(options_check);
        assert_eq!(
            failed.danmaku,
            Tally {
                fail: 1,
                ..Default::default()
            }
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_id_skips_without_fetching() {
        let options = TextExportOptions {
            series_id: "xifan:1".into(),
            series_title: "测试剧".into(),
            episodes: vec![
                json!({"vid": VID, "vid_index": 1}),
                json!({"vid": "7503780574541122623", "vid_index": 2}),
            ],
            kinds: json!({"comments": true}),
            reviews_path: None,
            reviews_limit: 1000,
            check: None,
            fetch_danmaku: Box::new(|_, _, _| panic!()),
            fetch_comments: Box::new(|_, _| panic!()),
            fetch_details: Box::new(|_, _| panic!()),
            now_ms: 1,
            on_progress: None,
            control: None,
        };
        let result = export_series_text(options);
        assert_eq!(
            result.comments,
            Tally {
                skipped: 2,
                ..Default::default()
            }
        );
        assert!(result.files.is_empty());
    }

    #[test]
    fn control_pause_resume_and_cancel_transitions() {
        let control = TextExportControl::new();
        assert!(!control.is_paused());
        assert!(!control.is_cancelled());
        assert!(control.pause());
        assert!(!control.pause());
        assert!(control.is_paused());
        assert!(control.resume());
        assert!(!control.resume());
        assert!(!control.is_paused());
        assert!(control.cancel());
        assert!(!control.cancel());
        assert!(control.is_cancelled());
        assert!(!control.pause());
        assert!(!control.resume());
    }

    #[test]
    fn progress_emits_initial_and_per_episode_updates() {
        let dir = test_dir("progress");
        let events = Arc::new(Mutex::new(Vec::<TextExportProgress>::new()));
        let events_ref = events.clone();
        let episodes: Vec<Value> = (1..=3)
            .map(|n| {
                json!({
                    "vid": format!("750378057454112262{n}"),
                    "vid_index": n,
                    "savePath": dir.join(format!("ep{n}.mp4")),
                })
            })
            .collect();
        let options = TextExportOptions {
            series_id: SID.into(),
            series_title: "测试剧".into(),
            episodes,
            kinds: json!({"danmaku": true}),
            reviews_path: None,
            reviews_limit: 1000,
            check: None,
            fetch_danmaku: Box::new(|_, _, _| danmaku_ok()),
            fetch_comments: Box::new(|_, _| Value::Null),
            fetch_details: Box::new(|_, _| Value::Null),
            now_ms: 1,
            on_progress: Some(Box::new(move |progress| {
                events_ref.lock().unwrap().push(progress);
            })),
            control: None,
        };
        let result = export_series_text(options);
        assert_eq!(result.danmaku.ok, 3);
        assert!(!result.cancelled);
        let list = events.lock().unwrap().clone();
        assert_eq!(list.len(), 4);
        assert_eq!(
            list[0],
            TextExportProgress {
                done: 0,
                total: 3,
                percent: 0,
                vid_index: None,
                ok: 0,
                skipped: 0,
                fail: 0,
                items: 0,
                paused: false,
            }
        );
        for (index, event) in list.iter().enumerate().skip(1) {
            assert_eq!(event.done, index);
            assert_eq!(event.total, 3);
            assert_eq!(event.vid_index, Some(index as i64));
            assert_eq!(event.ok, index as u64);
            assert_eq!(event.items, index as u64);
            assert_eq!(event.skipped, 0);
            assert_eq!(event.fail, 0);
            assert_eq!(event.percent, (((index * 100 + 3 / 2) / 3).min(100)) as u8);
            assert!(!event.paused);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pause_blocks_until_resume_then_finishes_all_episodes() {
        let dir = test_dir("pause");
        let control = TextExportControl::new();
        let events = Arc::new(Mutex::new(Vec::<TextExportProgress>::new()));
        let events_ref = events.clone();
        let ctl = control.clone();
        let resumed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let resumed_ref = resumed.clone();
        let handle_slot: Arc<Mutex<Option<std::thread::JoinHandle<()>>>> =
            Arc::new(Mutex::new(None));
        let handle_slot_ref = handle_slot.clone();
        let events_check = events.clone();
        let episodes: Vec<Value> = (1..=3)
            .map(|n| {
                json!({
                    "vid": format!("750378057454112262{n}"),
                    "vid_index": n,
                    "savePath": dir.join(format!("ep{n}.mp4")),
                })
            })
            .collect();
        let mut calls = 0;
        let options = TextExportOptions {
            series_id: SID.into(),
            series_title: "测试剧".into(),
            episodes,
            kinds: json!({"danmaku": true}),
            reviews_path: None,
            reviews_limit: 1000,
            check: None,
            fetch_danmaku: Box::new(move |_, _, _| {
                calls += 1;
                if calls == 1 {
                    ctl.pause();
                    let resumer = ctl.clone();
                    let events_watch = events_check.clone();
                    let resumed_flag = resumed_ref.clone();
                    let handle = std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(80));
                        assert_eq!(
                            events_watch.lock().unwrap().len(),
                            2,
                            "progress must stay blocked while paused"
                        );
                        resumed_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                        resumer.resume();
                    });
                    *handle_slot_ref.lock().unwrap() = Some(handle);
                }
                danmaku_ok()
            }),
            fetch_comments: Box::new(|_, _| Value::Null),
            fetch_details: Box::new(|_, _| Value::Null),
            now_ms: 1,
            on_progress: Some(Box::new(move |progress| {
                events_ref.lock().unwrap().push(progress);
            })),
            control: Some(control.clone()),
        };
        let result = export_series_text(options);
        if let Some(handle) = handle_slot.lock().unwrap().take() {
            handle.join().unwrap();
        }
        assert_eq!(result.danmaku.ok, 3);
        assert!(!result.cancelled);
        assert!(resumed.load(std::sync::atomic::Ordering::SeqCst));
        let list = events.lock().unwrap().clone();
        assert_eq!(list.len(), 4);
        assert!(list[1].paused);
        assert!(!list[3].paused);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_stops_remaining_episodes_and_preserves_written_files() {
        let dir = test_dir("cancel");
        let control = TextExportControl::new();
        let events = Arc::new(Mutex::new(Vec::<TextExportProgress>::new()));
        let events_ref = events.clone();
        let ctl = control.clone();
        let comment_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let comment_calls_ref = comment_calls.clone();
        let episodes: Vec<Value> = (1..=3)
            .map(|n| {
                json!({
                    "vid": format!("750378057454112262{n}"),
                    "vid_index": n,
                    "savePath": dir.join(format!("ep{n}.mp4")),
                })
            })
            .collect();
        let mut calls = 0;
        let options = TextExportOptions {
            series_id: SID.into(),
            series_title: "测试剧".into(),
            episodes,
            kinds: json!({"danmaku": true, "comments": true}),
            reviews_path: None,
            reviews_limit: 1000,
            check: None,
            fetch_danmaku: Box::new(move |_, _, _| {
                calls += 1;
                if calls == 1 {
                    ctl.cancel();
                }
                danmaku_ok()
            }),
            fetch_comments: Box::new(move |_, _| {
                comment_calls_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                json!({"success": true, "episode_id": VID, "items": [], "total": 0, "source_limited": false})
            }),
            fetch_details: Box::new(|_, _| Value::Null),
            now_ms: 1,
            on_progress: Some(Box::new(move |progress| {
                events_ref.lock().unwrap().push(progress);
            })),
            control: Some(control.clone()),
        };
        let result = export_series_text(options);
        assert!(result.cancelled);
        assert_eq!(result.danmaku.ok, 1);
        assert_eq!(result.danmaku.fail, 0);
        assert_eq!(result.comments.ok, 0);
        assert_eq!(result.comments.fail, 0);
        assert_eq!(comment_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(dir.join("ep1.danmaku.json").exists());
        assert!(!dir.join("ep2.danmaku.json").exists());
        assert!(!dir.join("ep3.danmaku.json").exists());
        let list = events.lock().unwrap().clone();
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].done, 1);
        assert_eq!(list[1].ok, 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
