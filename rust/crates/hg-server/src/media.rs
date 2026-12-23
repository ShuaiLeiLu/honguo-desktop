//! Media guard and default web media backend for the server.

use crate::storage::Storage;
use crate::{ApiError, STATUSES};
use hg_download::merge_plan::read_merge_info;
use hg_download::merge_runner::publish_merged_output;
use hg_download::parallel::{
    download_media_to_file, CdnLinePicker, DownloadError, DownloadOptions, MediaChunk, Semaphore,
};
use hg_net::http::{request_with_validator, HttpRequest, ProxyMode};
use hg_sources::cover::normalize_cover_url;
use regex::Regex;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

pub const MEDIA_DOMAINS: [&str; 7] = [
    "qznovelvod.com",
    "fqnovelvod.com",
    "douyinvod.com",
    "bytecdn.cn",
    "bytecdn.com",
    "ibytedtos.com",
    "bdcgslb.com",
];
pub const MAX_BYTES: u64 = 1024 * 1024 * 1024;
pub const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36";
pub const WEB_REFERER: &str = "https://hongguoduanju.com/";
pub const SITE_ORIGIN: &str = "https://hongguoduanju.com";

pub fn validate_media_url(value: &str) -> Result<Url, ApiError> {
    let url = Url::parse(value).map_err(|_| ApiError::fail("片源不属于允许的官方 HTTPS CDN"))?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some() && url.port() != Some(443)
    {
        return Err(ApiError::fail("片源不属于允许的官方 HTTPS CDN"));
    }
    let host = url.host_str().unwrap_or("").to_lowercase();
    let allowed = MEDIA_DOMAINS
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")));
    if !allowed || !hg_sources::web_guard::is_public_media_url(url.as_str()) {
        return Err(ApiError::fail("片源不属于允许的官方 HTTPS CDN"));
    }
    Ok(url)
}

pub fn validate_media_redirect(base: &str, location: &str) -> Result<String, ApiError> {
    let joined = Url::parse(base)
        .ok()
        .and_then(|b| b.join(location).ok())
        .map(|u| u.to_string())
        .ok_or_else(|| ApiError::fail("片源重定向地址无效"))?;
    validate_media_url(&joined)?;
    Ok(joined)
}

pub fn media_guard(value: &str) -> Result<Url, ApiError> {
    validate_media_url(value)
}

fn parse_episode_vid(value: &str) -> Option<String> {
    let re = Regex::new(r"^(?:\d{1,30}|v\d+_[A-Za-z0-9_-]{8,128})$").unwrap();
    if re.is_match(value) {
        Some(value.to_string())
    } else {
        None
    }
}

pub fn parse_series_from_html(html: &str, series_id: &str) -> Result<(Value, Value), ApiError> {
    if !series_id.is_empty()
        && (!series_id.chars().all(|c| c.is_ascii_digit()) || series_id.len() > 30)
    {
        return Err(ApiError::fail("只支持红果剧集标识"));
    }
    let router = hg_sources::catalog::read_router_data(html)
        .map_err(|_| ApiError::new("剧集目录无效", 502, None))?;
    let loader = router.get("loaderData").and_then(Value::as_object);
    let data = loader
        .and_then(|m| {
            m.get("player_(series_id)/page")
                .or_else(|| m.get("player_(series_id)/(vid)/page"))
                .or_else(|| m.get("detail_page"))
        })
        .filter(|v| v.is_object())
        .ok_or_else(|| ApiError::new("剧集目录无效", 502, None))?;
    let detail = data.get("seriesDetail").cloned().unwrap_or(Value::Null);
    let detail_sid = detail
        .get("series_id")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        })
        .unwrap_or_default();
    let valid_sid = !detail_sid.is_empty()
        && detail_sid.chars().all(|c| c.is_ascii_digit())
        && detail_sid.len() <= 30;
    let data_sid_mismatch = data
        .get("series_id")
        .filter(|v| !v.is_null())
        .map(|v| match v {
            Value::String(s) => s != series_id,
            Value::Number(n) => n.to_string() != series_id,
            _ => true,
        })
        .unwrap_or(false);
    if data.get("isSuccess").and_then(Value::as_bool) == Some(false)
        || !valid_sid
        || (!series_id.is_empty() && detail_sid != series_id)
        || data_sid_mismatch
    {
        return Err(ApiError::new(
            "官网返回的剧集与请求不一致或缺少剧集身份",
            502,
            None,
        ));
    }
    let Some(vid_list) = detail.get("vid_list").and_then(Value::as_array) else {
        return Err(ApiError::new(
            "官网页面未找到分集数据（vid_list）",
            502,
            None,
        ));
    };
    let mut vids: Vec<String> = Vec::new();
    for value in vid_list {
        let text = match value {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        };
        let Some(vid) = parse_episode_vid(&text) else {
            return Err(ApiError::new("官网分集数据异常", 502, None));
        };
        if vids.contains(&vid) {
            return Err(ApiError::new("官网分集数据异常", 502, None));
        }
        vids.push(vid);
    }
    if vids.is_empty() {
        return Err(ApiError::new("官网分集列表为空", 502, None));
    }
    let title = detail
        .get("series_name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("未命名短剧")
        .to_string();
    let cover_raw = detail
        .get("series_cover")
        .and_then(Value::as_str)
        .unwrap_or("");
    let cover = normalize_cover_url(cover_raw);
    let accessible_raw = detail.get("accessible_episode_cnt");
    let accessible_num = accessible_raw.and_then(|v| match v {
        Value::Number(n) => Some(n.as_u64().unwrap_or(0)),
        Value::String(s) if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) => {
            s.parse::<u64>().ok()
        }
        _ => None,
    });
    let web_accessible = accessible_num.map(|n| n.min(vids.len() as u64));
    let episode_count = detail
        .get("episode_cnt")
        .and_then(|v| v.as_f64())
        .filter(|n| *n > 0.0)
        .or_else(|| {
            detail
                .get("series_episode_info")
                .and_then(|v| v.get("episode_cnt"))
                .and_then(Value::as_f64)
                .filter(|n| *n > 0.0)
        })
        .map(|n| n as i64);
    let episodes: Vec<Value> = vids
        .iter()
        .enumerate()
        .map(|(i, vid)| {
            json!({
                "vid": vid,
                "vid_index": i + 1,
                "title": "",
                "series_id": series_id,
                "series_title": title,
                "cover": cover,
                "web_available": web_accessible.map(|n| (i as u64) < n),
            })
        })
        .collect();
    let complete = episode_count
        .map(|n| episodes.len() as i64 >= n)
        .unwrap_or(true);
    let list = json!({
        "series_id": series_id,
        "series_title": title,
        "cover": cover,
        "total": episodes.len(),
        "episode_count": episode_count,
        "complete": complete,
        "web_accessible_episodes": web_accessible,
        "episodes": episodes,
        "source": "web",
    });
    Ok((list, data.clone()))
}

pub fn parse_series_detail(result: &Value, id: &str) -> Result<Value, ApiError> {
    if result.get("series_id").and_then(Value::as_str) != Some(id) {
        return Err(ApiError::new("剧集目录无效", 502, None));
    }
    let Some(episodes_raw) = result.get("episodes").and_then(Value::as_array) else {
        return Err(ApiError::new("剧集目录无效", 502, None));
    };
    if episodes_raw.is_empty() || episodes_raw.len() > 1000 {
        return Err(ApiError::new("剧集目录无效", 502, None));
    }
    let mut seen = std::collections::HashSet::new();
    let mut episodes = Vec::new();
    for (index, episode) in episodes_raw.iter().enumerate() {
        let raw_vid = episode
            .get("vid")
            .and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .unwrap_or_default();
        let valid = !raw_vid.is_empty()
            && raw_vid.len() <= 30
            && raw_vid.chars().all(|c| c.is_ascii_digit());
        let idx = episode.get("vid_index").and_then(Value::as_f64);
        let locked = episode.get("locked") == Some(&Value::Bool(true));
        let sid_mismatch = episode
            .get("series_id")
            .and_then(Value::as_str)
            .map(|s| s != id)
            .unwrap_or(false);
        if !valid
            || seen.contains(&raw_vid)
            || idx != Some((index + 1) as f64)
            || sid_mismatch
            || locked
        {
            return Err(ApiError::new("分集身份、编号或权限校验失败", 502, None));
        }
        seen.insert(raw_vid.clone());
        episodes.push(json!({
            "vid": raw_vid,
            "vid_index": index + 1,
            "title": episode.get("title").and_then(Value::as_str).unwrap_or(""),
        }));
    }
    if result
        .get("total")
        .and_then(Value::as_f64)
        .map(|n| n != 0.0 && n as usize != episodes.len())
        .unwrap_or(false)
    {
        return Err(ApiError::new("剧集目录不完整", 502, None));
    }
    Ok(json!({
        "series_id": id,
        "series_title": result.get("series_title").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("未命名短剧"),
        "cover": result.get("cover").and_then(Value::as_str).unwrap_or(""),
        "total": episodes.len(),
        "episodes": episodes,
    }))
}

pub struct DownloadCtx {
    pub destination: PathBuf,
    pub directory: PathBuf,
    pub cancel: Arc<AtomicBool>,
    pub update: Arc<dyn Fn(i64) + Send + Sync>,
}

impl DownloadCtx {
    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
    fn check(&self) -> Result<(), ApiError> {
        if self.is_cancelled() {
            Err(ApiError::new("任务已取消", 499, Some("ERR_CANCELED")))
        } else {
            Ok(())
        }
    }
}

#[derive(Debug, Clone)]
pub struct MergeInput {
    pub path: PathBuf,
    pub quality: String,
    pub episode_index: i64,
}

pub struct MergeCtx {
    pub destination: PathBuf,
    pub directory: PathBuf,
    pub cancel: Arc<AtomicBool>,
    pub update: Arc<dyn Fn(i64) + Send + Sync>,
    pub inputs: Vec<MergeInput>,
}

impl MergeCtx {
    fn check(&self) -> Result<(), ApiError> {
        if self.cancel.load(Ordering::SeqCst) {
            Err(ApiError::new("任务已取消", 499, Some("ERR_CANCELED")))
        } else {
            Ok(())
        }
    }
}

pub trait MediaBackend: Send + Sync {
    fn series(&self, id: &str) -> Result<Value, ApiError>;
    fn download(&self, task: &Value, ctx: &DownloadCtx) -> Result<(), ApiError>;
    fn merge(&self, task: &Value, ctx: &MergeCtx) -> Result<(), ApiError>;
}

#[derive(Debug, Clone)]
pub struct Tools {
    pub ffmpeg: String,
    pub ffprobe: String,
    pub librempeg: String,
}

impl Default for Tools {
    fn default() -> Self {
        fn pick(env_name: &str, default: &str, fallback: &str) -> String {
            if let Ok(value) = std::env::var(env_name) {
                if !value.is_empty() {
                    return value;
                }
            }
            if Path::new(default).exists() {
                default.to_string()
            } else {
                fallback.to_string()
            }
        }
        Self {
            ffmpeg: pick("FFMPEG_PATH", "/usr/local/bin/ffmpeg", "ffmpeg"),
            ffprobe: pick("FFPROBE_PATH", "/usr/local/bin/ffprobe", "ffprobe"),
            librempeg: pick("LIBREMPEG_PATH", "/usr/local/bin/librempeg", "ffmpeg"),
        }
    }
}

#[derive(Clone)]
pub struct DefaultMedia {
    pub tools: Tools,
}

impl DefaultMedia {
    pub fn new() -> Self {
        Self {
            tools: Tools::default(),
        }
    }
}

fn tool_run(
    executable: &str,
    args: &[String],
    cancel: &AtomicBool,
    timeout_ms: u64,
) -> Result<(String, String), ApiError> {
    let mut child = Command::new(executable)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| ApiError::fail(format!("媒体工具执行失败（{}）", err.kind())))?;
    let stdout = child.stdout.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });
    let stderr = child.stderr.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });
    let started = std::time::Instant::now();
    let status = loop {
        if cancel.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ApiError::new("任务已取消", 499, Some("ERR_CANCELED")));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() > Duration::from_millis(timeout_ms) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ApiError::fail("媒体工具执行失败（超时）"));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => return Err(ApiError::fail("媒体工具执行失败（未知）")),
        }
    };
    let out = stdout.and_then(|h| h.join().ok()).unwrap_or_default();
    let err = stderr.and_then(|h| h.join().ok()).unwrap_or_default();
    if !status.success() {
        return Err(ApiError::fail(format!(
            "媒体工具执行失败（{}）",
            status.code().unwrap_or(-1)
        )));
    }
    Ok((
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    ))
}

pub fn probe_file(tools: &Tools, file: &Path, cancel: &AtomicBool) -> Result<Value, ApiError> {
    let args: Vec<String> = vec![
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-show_data_hash",
        "sha256",
        "-show_streams",
        "-show_format",
        "-of",
        "json",
        file.to_string_lossy().as_ref(),
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let (out, _) = tool_run(&tools.ffprobe, &args, cancel, 30_000)?;
    let parsed: Value = serde_json::from_str(&out).map_err(|_| ApiError::fail("视频元数据无效"))?;
    read_merge_info(&parsed).ok_or_else(|| ApiError::fail("视频元数据无效"))
}

pub fn verify_file(
    tools: &Tools,
    file: &Path,
    quality: &str,
    cancel: &AtomicBool,
    expected_duration: f64,
) -> Result<Value, ApiError> {
    let info = probe_file(tools, file, cancel)?;
    let duration = info.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
    let w = info.get("w").and_then(Value::as_f64).unwrap_or(0.0);
    let h = info.get("h").and_then(Value::as_f64).unwrap_or(0.0);
    if !(duration > 0.0 && w > 0.0 && h > 0.0) {
        return Err(ApiError::fail("视频缺少有效时长或画面尺寸"));
    }
    if !hg_core::download_quality::meets_download_quality(Some(w), Some(h), quality).unwrap_or(true)
    {
        return Err(ApiError::fail(format!(
            "实际视频不满足 {quality}，未自动降级"
        )));
    }
    if expected_duration > 0.0
        && duration < expected_duration - (1.0_f64).max(expected_duration * 0.01)
    {
        return Err(ApiError::fail("视频时长不完整"));
    }
    let args: Vec<String> = vec![
        "-v",
        "error",
        "-xerror",
        "-nostdin",
        "-protocol_whitelist",
        "file,pipe",
        "-threads",
        "2",
        "-i",
        file.to_string_lossy().as_ref(),
        "-t",
        "3",
        "-f",
        "null",
        "-",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let (_, err) = tool_run(&tools.ffmpeg, &args, cancel, 30_000)?;
    if !err.trim().is_empty() {
        return Err(ApiError::fail("视频解码检查失败"));
    }
    Ok(info)
}

fn fetch_site_html(path: &str, timeout_ms: u64) -> Result<String, ApiError> {
    let url = format!("{SITE_ORIGIN}{path}");
    let req = HttpRequest::get(&url)
        .header("User-Agent", WEB_UA)
        .header("Referer", WEB_REFERER)
        .timeout_ms(timeout_ms)
        .max_redirects(3)
        .max_bytes(2 * 1024 * 1024);
    let response =
        request_with_validator(&ProxyMode::System, &req, |requested, _, redirects, _| {
            if redirects > 0 && !hg_sources::web_guard::is_public_media_url(requested) {
                return Err("官网片源及其跳转、解析结果必须指向公网".into());
            }
            Ok(())
        })
        .map_err(|_| ApiError::new("剧集目录无效", 502, None))?;
    if response.status < 200 || response.status >= 300 {
        return Err(ApiError::new("剧集目录无效", 502, None));
    }
    Ok(response.text())
}

impl MediaBackend for DefaultMedia {
    fn series(&self, id: &str) -> Result<Value, ApiError> {
        let options = vec![
            format!("/player/{}", urlencoding_segment(id)),
            format!("/detail?series_id={}", urlencoding_segment(id)),
        ];
        let mut last_error = ApiError::new("剧集目录无效", 502, None);
        for path in options {
            match fetch_site_html(&path, 25_000) {
                Ok(html) => match parse_series_from_html(&html, id) {
                    Ok((list, _)) => return parse_series_detail(&list, id),
                    Err(err) => last_error = err,
                },
                Err(err) => last_error = err,
            }
        }
        Err(last_error)
    }

    fn download(&self, task: &Value, ctx: &DownloadCtx) -> Result<(), ApiError> {
        ctx.check()?;
        let destination = ctx.destination.clone();
        let quality = task
            .get("quality")
            .and_then(Value::as_str)
            .unwrap_or("auto");
        let series_id = task.get("seriesId").and_then(Value::as_str).unwrap_or("");
        let vid = task.get("vid").and_then(Value::as_str).unwrap_or("");
        let episode_index = task
            .get("episodeIndex")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if destination.exists() {
            verify_file(&self.tools, &destination, quality, &ctx.cancel, 0.0)?;
            return Ok(());
        }
        let detail = self.series(series_id)?;
        let matches = detail
            .get("episodes")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter().any(|e| {
                    e.get("vid").and_then(Value::as_str) == Some(vid)
                        && e.get("vid_index").and_then(Value::as_i64) == Some(episode_index)
                })
            })
            .unwrap_or(false);
        if !matches {
            return Err(ApiError::fail("分集目录已改变，请重新选集"));
        }
        ctx.check()?;
        let info = self.fetch_play_info(vid, series_id)?;
        ctx.check()?;
        let url = info
            .get("url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ApiError::fail(
                    info.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("未取得完整可用片源"),
                )
            })?;
        if info.get("locked") == Some(&Value::Bool(true))
            || info
                .get("vid")
                .and_then(Value::as_str)
                .map(|v| v != vid)
                .unwrap_or(false)
        {
            return Err(ApiError::new(
                info.get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("未取得完整可用片源"),
                502,
                info.get("code").and_then(Value::as_str),
            ));
        }
        validate_media_url(url)?;
        let work = make_temp_dir(&ctx.directory)?;
        let input = work.join("input.mp4");
        let output = work.join("output.mp4");
        let result = (|| -> Result<(), ApiError> {
            let ua = info
                .get("userAgent")
                .and_then(Value::as_str)
                .unwrap_or(WEB_UA)
                .to_string();
            let referer = info
                .get("referer")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let cancel = ctx.cancel.clone();
            let update = ctx.update.clone();
            let request_cb = |candidate: &Value,
                              start: usize,
                              end: usize|
             -> Result<MediaChunk, DownloadError> {
                if cancel.load(Ordering::SeqCst) {
                    return Err(DownloadError::new("ERR_CANCELED", "已取消下载"));
                }
                let candidate_url = candidate.get("url").and_then(Value::as_str).unwrap_or("");
                let req = HttpRequest::get(candidate_url)
                    .header("Range", &format!("bytes={start}-{end}"))
                    .header("User-Agent", &ua)
                    .header("Accept-Encoding", "identity")
                    .header("Referer", &referer)
                    .timeout_ms(60_000)
                    .max_redirects(5)
                    .max_bytes(end.saturating_sub(start) + 1);
                let response = request_with_validator(
                    &ProxyMode::System,
                    &req,
                    |requested, base, redirects, _| {
                        if redirects > 0 {
                            validate_media_redirect(base, requested).map_err(|e| e.message)?;
                        } else {
                            validate_media_url(requested)
                                .map_err(|e| e.code.unwrap_or_else(|| "SECURITY_BLOCKED".into()))?;
                        }
                        Ok(())
                    },
                )
                .map_err(|message| {
                    if let Some(status) = message
                        .strip_prefix("HTTP ")
                        .and_then(|s| s.parse::<u16>().ok())
                    {
                        DownloadError::new(
                            &format!("HTTP_{status}"),
                            &format!("Request failed with status code {status}"),
                        )
                    } else {
                        DownloadError::message(&message)
                    }
                })?;
                if response.status != 200 && response.status != 206 {
                    return Err(DownloadError::new(
                        &format!("HTTP_{}", response.status),
                        &format!("Request failed with status code {}", response.status),
                    ));
                }
                let content_type = response.header("content-type").unwrap_or("");
                if content_type.to_ascii_lowercase().contains("text/")
                    || content_type.to_ascii_lowercase().contains("json")
                {
                    return Err(DownloadError::message(
                        "片源响应不是完整视频或超过 1 GiB 上限",
                    ));
                }
                if response.body.len() as u64 > MAX_BYTES {
                    return Err(DownloadError::message("视频超过 1 GiB 上限"));
                }
                let content_length = response
                    .header("content-length")
                    .and_then(|v| v.parse::<u64>().ok());
                let content_range = response.header("content-range").unwrap_or("").to_string();
                Ok(MediaChunk {
                    status: response.status,
                    content_range,
                    content_length,
                    data: response.body,
                })
            };
            let options = DownloadOptions {
                cancel: Some(ctx.cancel.clone()),
                ..DownloadOptions::default()
            };
            let picker = Arc::new(CdnLinePicker::new());
            let semaphore = Semaphore::new(8);
            let progress = move |received: u64, total: u64| {
                if total > 0 {
                    update(((received as u128 * 75 / total as u128).min(75)) as i64);
                } else {
                    update(0);
                }
            };
            let downloaded = download_media_to_file(
                &info,
                input.to_string_lossy().as_ref(),
                request_cb,
                &options,
                picker,
                semaphore,
                Some(progress),
            )
            .map_err(|err| {
                if let Some(status) = err
                    .code
                    .strip_prefix("HTTP_")
                    .and_then(|s| s.parse::<u16>().ok())
                {
                    ApiError::new(err.message, 502, None).with_upstream_status(status)
                } else if err.code == "ERR_CANCELED" {
                    ApiError::new(err.message, 499, Some("ERR_CANCELED"))
                } else {
                    ApiError::fail(err.message)
                }
            })?;
            if downloaded.received_bytes == 0
                || (downloaded.total_bytes > 0
                    && downloaded.received_bytes != downloaded.total_bytes)
            {
                return Err(ApiError::fail("视频传输不完整"));
            }
            let key: Option<String> = info
                .get("contentKey")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .or_else(|| {
                    info.get("spadeA")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .and_then(|spade| {
                            hg_sources::app_source::derive_content_key(spade)
                                .ok()
                                .map(|bytes| {
                                    bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
                                })
                        })
                });
            if info
                .get("spadeA")
                .and_then(Value::as_str)
                .map(|s| !s.is_empty())
                .unwrap_or(false)
                && key.is_none()
            {
                return Err(ApiError::fail("解密信息无效"));
            }
            if let Some(k) = &key {
                if k.len() != 32 || !k.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(ApiError::fail("解密信息无效"));
                }
            }
            let codec = info.get("codec").and_then(Value::as_str).unwrap_or("");
            if codec == "bytevc2" {
                let args = hg_media::bytevc2::conversion_args(
                    Some("libx264"),
                    input.to_string_lossy().as_ref(),
                    output.to_string_lossy().as_ref(),
                    key.as_deref(),
                    false,
                    Some(MAX_BYTES as f64),
                    2,
                )
                .map_err(ApiError::fail)?;
                let ff = self.tools.librempeg.clone();
                tool_run(&ff, &args, &ctx.cancel, 120_000)?;
                (ctx.update)(95);
            } else if let Some(k) = key {
                let args: Vec<String> = vec![
                    "-v".into(),
                    "error".into(),
                    "-xerror".into(),
                    "-nostdin".into(),
                    "-protocol_whitelist".into(),
                    "file,pipe".into(),
                    "-decryption_key".into(),
                    k,
                    "-i".into(),
                    input.to_string_lossy().into_owned(),
                    "-map".into(),
                    "0:v:0".into(),
                    "-map".into(),
                    "0:a?".into(),
                    "-c".into(),
                    "copy".into(),
                    "-movflags".into(),
                    "+faststart".into(),
                    "-f".into(),
                    "mp4".into(),
                    output.to_string_lossy().into_owned(),
                ];
                tool_run(&self.tools.ffmpeg, &args, &ctx.cancel, 120_000)?;
            } else {
                fs_rename(&input, &output)?;
            }
            (ctx.update)(96);
            let expected_duration = info.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
            let actual = verify_file(
                &self.tools,
                &output,
                quality,
                &ctx.cancel,
                expected_duration,
            )?;
            let wanted_w = info.get("width").and_then(Value::as_f64).unwrap_or(0.0);
            let wanted_h = info.get("height").and_then(Value::as_f64).unwrap_or(0.0);
            if wanted_w > 0.0 && wanted_h > 0.0 {
                if actual.get("w").and_then(Value::as_f64) != Some(wanted_w)
                    || actual.get("h").and_then(Value::as_f64) != Some(wanted_h)
                {
                    return Err(ApiError::fail("实际画面尺寸与片源不一致"));
                }
            }
            ctx.check()?;
            publish_merged_output(&output, &destination)
                .map_err(|err| crate::storage::io_error(err))?;
            Ok(())
        })();
        let _ = std::fs::remove_dir_all(&work);
        result
    }

    fn merge(&self, _task: &Value, ctx: &MergeCtx) -> Result<(), ApiError> {
        ctx.check()?;
        let mut inputs = ctx.inputs.clone();
        inputs.sort_by_key(|t| t.episode_index);
        let mut paths = Vec::new();
        for input in &inputs {
            verify_file(&self.tools, &input.path, &input.quality, &ctx.cancel, 0.0)?;
            paths.push(input.path.clone());
        }
        let mut total_duration = 0.0;
        for path in &paths {
            let info = probe_file(&self.tools, path, &ctx.cancel)?;
            total_duration += info.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
        }
        if ctx.destination.exists() {
            verify_file(
                &self.tools,
                &ctx.destination,
                "auto",
                &ctx.cancel,
                total_duration,
            )?;
            return Ok(());
        }
        let staging = make_temp_dir(&ctx.directory)?;
        let merged = staging.join("merged.mp4");
        let list_file = staging.join("inputs.txt");
        let result = (|| -> Result<(), ApiError> {
            let mut list = String::new();
            for path in &paths {
                list.push_str(&format!(
                    "file '{}'\n",
                    path.to_string_lossy().replace('\'', "'\\''")
                ));
            }
            std::fs::write(&list_file, list).map_err(crate::storage::io_error)?;
            ctx.check()?;
            let args: Vec<String> = vec![
                "-v".into(),
                "error".into(),
                "-xerror".into(),
                "-nostdin".into(),
                "-f".into(),
                "concat".into(),
                "-safe".into(),
                "0".into(),
                "-i".into(),
                list_file.to_string_lossy().into_owned(),
                "-c:v".into(),
                "libx264".into(),
                "-preset".into(),
                "veryfast".into(),
                "-crf".into(),
                "23".into(),
                "-c:a".into(),
                "aac".into(),
                "-movflags".into(),
                "+faststart".into(),
                "-y".into(),
                merged.to_string_lossy().into_owned(),
            ];
            tool_run(&self.tools.ffmpeg, &args, &ctx.cancel, 600_000)?;
            (ctx.update)(96);
            verify_file(&self.tools, &merged, "auto", &ctx.cancel, total_duration)?;
            ctx.check()?;
            publish_merged_output(&merged, &ctx.destination)
                .map_err(|err| crate::storage::io_error(err))?;
            Ok(())
        })();
        let _ = std::fs::remove_dir_all(&staging);
        result
    }
}

fn fs_rename(from: &Path, to: &Path) -> Result<(), ApiError> {
    if to.exists() {
        return Err(ApiError::new(
            "目标文件已存在",
            409,
            Some("ARTIFACT_INVALID"),
        ));
    }
    std::fs::rename(from, to).map_err(crate::storage::io_error)
}

fn make_temp_dir(parent: &Path) -> Result<PathBuf, ApiError> {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    for _ in 0..16 {
        let mut rng = rand::thread_rng();
        let suffix: String = (0..6)
            .map(|_| {
                use rand::Rng;
                CHARS[rng.gen_range(0..CHARS.len())] as char
            })
            .collect();
        let dir = parent.join(format!(".download-{suffix}"));
        match std::fs::create_dir(&dir) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
                }
                return Ok(dir);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(crate::storage::io_error(err)),
        }
    }
    Err(ApiError::fail("无法创建临时下载目录"))
}

fn urlencoding_segment(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

impl DefaultMedia {
    pub fn fetch_play_info(&self, vid: &str, sid: &str) -> Result<Value, ApiError> {
        let valid = Regex::new(r"^(?:\d{1,30}|v\d+_[A-Za-z0-9_-]{8,128})$").unwrap();
        if !valid.is_match(vid) {
            return Err(ApiError::fail("分集编号无效"));
        }
        // Official public fallback endpoint.
        let req = HttpRequest {
            method: "POST".into(),
            url: format!("{SITE_ORIGIN}/api/video/protected/fallback-play-info"),
            headers: [
                ("User-Agent", WEB_UA),
                ("Accept", "application/json"),
                ("Content-Type", "application/json"),
                ("Referer", WEB_REFERER),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
            body: Some(serde_json::to_vec(&json!({"item_id": vid})).unwrap()),
            timeout_ms: 6000,
            max_redirects: 0,
            max_bytes: 64 * 1024,
        };
        if let Ok(response) =
            request_with_validator(&ProxyMode::System, &req, |requested, _, _, _| {
                if !hg_sources::web_guard::is_public_media_url(requested) {
                    return Err("public".into());
                }
                Ok(())
            })
        {
            if response.status == 200 {
                if let Ok(payload) = response.json() {
                    let status = payload
                        .pointer("/base_resp/StatusCode")
                        .and_then(Value::as_i64)
                        .or_else(|| payload.get("code").and_then(Value::as_i64))
                        .unwrap_or(0);
                    if status == 0 {
                        if let Some(url) = payload.get("main_url").and_then(Value::as_str) {
                            let normalized = url
                                .replace("\\/", "/")
                                .replace("\\u0026", "&")
                                .replace("&amp;", "&");
                            if validate_media_url(&normalized).is_ok() {
                                return Ok(json!({
                                    "url": normalized, "spadeA": null, "contentKey": null, "codec": "h264",
                                    "source": "web", "vid": vid, "quality": "360p", "width": 360, "height": 640,
                                    "userAgent": WEB_UA, "referer": WEB_REFERER,
                                }));
                            }
                        }
                    }
                }
            }
        }
        // Player page embedded ld+json VideoObject.
        let routes = [
            format!(
                "/player/{}/{}",
                urlencoding_segment(sid),
                urlencoding_segment(vid)
            ),
            format!("/player/_/{}", urlencoding_segment(vid)),
        ];
        for route in routes {
            let Ok(html) = fetch_site_html(&route, 4000) else {
                continue;
            };
            let Ok(router) = hg_sources::catalog::read_router_data(&html) else {
                continue;
            };
            let Some(data) = router
                .get("loaderData")
                .and_then(|l| l.get("player_(series_id)/(vid)/page"))
            else {
                continue;
            };
            let actual_sid = data
                .get("series_id")
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                })
                .unwrap_or_default();
            let data_vid = data
                .get("vid")
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                })
                .unwrap_or_default();
            let seo = data.get("publicVideoSeo");
            let seo_ok = seo.and_then(|s| s.get("available")) == Some(&Value::Bool(true))
                && seo
                    .and_then(|s| s.get("itemId"))
                    .map(|v| match v {
                        Value::String(s) => s == vid,
                        Value::Number(n) => n.to_string() == vid,
                        _ => false,
                    })
                    .unwrap_or(false)
                && seo
                    .and_then(|s| s.get("seriesId"))
                    .map(|v| match v {
                        Value::String(s) => s == &actual_sid,
                        Value::Number(n) => n.to_string() == actual_sid,
                        _ => false,
                    })
                    .unwrap_or(false);
            if data.get("isSuccess").and_then(Value::as_bool) == Some(false)
                || data_vid != vid
                || actual_sid.is_empty()
                || !actual_sid.chars().all(|c| c.is_ascii_digit())
                || (!sid.is_empty() && actual_sid != sid)
                || !seo_ok
            {
                continue;
            }
            if data.get("protectedPlayback") == Some(&Value::Bool(true)) {
                continue;
            }
            if let Some(video) = find_ld_video(&html, &actual_sid, vid) {
                let url = normalize_video_url(&video.0);
                if validate_media_url(&url).is_ok() {
                    return Ok(json!({
                        "url": url, "spadeA": null, "codec": "", "source": "web", "vid": vid,
                        "userAgent": WEB_UA, "referer": WEB_REFERER,
                    }));
                }
            }
        }
        Ok(
            json!({"url": null, "locked": false, "error": "官网公开兜底接口未返回有效片源", "vid": vid}),
        )
    }
}

fn normalize_video_url(raw: &str) -> String {
    raw.replace("\\/", "/")
        .replace("\\u0026", "&")
        .replace("&amp;", "&")
}

fn find_ld_video(html: &str, sid: &str, vid: &str) -> Option<(String,)> {
    let re = Regex::new(r#"(?is)<script\b([^>]*)>([\s\S]*?)</script\s*>"#).unwrap();
    let type_re = Regex::new(r#"(?i)\btype\s*=\s*["']application/ld\+json["']"#).unwrap();
    for caps in re.captures_iter(html) {
        if !type_re.is_match(&caps[1]) {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&caps[2]) else {
            continue;
        };
        let list = match &value {
            Value::Array(items) => items.clone(),
            _ => vec![value],
        };
        for video in list {
            if video.get("@type").and_then(Value::as_str) != Some("VideoObject") {
                continue;
            }
            let Some(content) = video.get("contentUrl").and_then(Value::as_str) else {
                continue;
            };
            let Ok(video_url) = Url::parse(&normalize_video_url(content)) else {
                continue;
            };
            let player_page_ok = |raw: &str| {
                let Ok(target) = Url::parse(raw) else {
                    return false;
                };
                let origin_ok = target.origin().ascii_serialization() == SITE_ORIGIN
                    && target.username().is_empty()
                    && target.password().is_none();
                origin_ok
                    && (target.path() == format!("/player/{sid}/{vid}")
                        || (target.path() == format!("/player/{sid}")
                            && video_url.origin().ascii_serialization() == SITE_ORIGIN
                            && video_url
                                .path()
                                .starts_with(&format!("/video/public/{vid}/"))))
            };
            let page = video.get("url").and_then(Value::as_str).unwrap_or("");
            if !player_page_ok(page) {
                continue;
            }
            if let Some(id) = video.get("@id").and_then(Value::as_str) {
                if !player_page_ok(id) {
                    continue;
                }
            }
            if !hg_sources::web_guard::is_public_media_url(video_url.as_str()) {
                continue;
            }
            return Some((video_url.to_string(),));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cdn_guard_blocks_arbitrary_destinations_and_redirect_escapes() {
        for url in [
            "http://v.qznovelvod.com/a.mp4",
            "https://127.0.0.1/a",
            "https://example.org/a",
            "https://qznovelvod.com.evil.org/a",
            "https://v.bdcgslb.com.evil.org/a",
            "http://v.bdcgslb.com/a",
            "https://user:pass@v.qznovelvod.com/a",
        ] {
            assert!(validate_media_url(url).is_err(), "must reject {url}");
        }
        assert!(validate_media_url("https://v.qznovelvod.com/a").is_ok());
        assert!(validate_media_redirect(
            "https://v.qznovelvod.com/a",
            "https://v.bdcgslb.com/video.mp4"
        )
        .is_ok());
        assert!(
            validate_media_redirect("https://v.bdcgslb.com/video.mp4", "https://127.0.0.1/")
                .is_err()
        );
        assert!(
            validate_media_redirect("https://v.qznovelvod.com/a", "https://127.0.0.1/").is_err()
        );
    }

    #[test]
    fn parses_series_and_validates_episode_identities() {
        let html = format!(
            "window._ROUTER_DATA={}",
            json!({"loaderData":{"player_(series_id)/page":{
                "isSuccess":true,"series_id":"123","seriesDetail":{
                    "series_id":"123","series_name":"安全/剧名","series_cover":"https://p3-novel.byteimg.com/a.heic",
                    "vid_list":["456","789"],"accessible_episode_cnt":"1","episode_cnt":2
                }
            }}})
        );
        let (list, _) = parse_series_from_html(&html, "123").unwrap();
        assert_eq!(list["episodes"].as_array().unwrap().len(), 2);
        let detail = parse_series_detail(&list, "123").unwrap();
        assert_eq!(detail["episodes"][0]["vid"], "456");
        assert_eq!(detail["series_title"], "安全/剧名");
        let mut bad = list.clone();
        bad["episodes"][0]["vid_index"] = json!(2);
        assert!(parse_series_detail(&bad, "123").is_err());
        let mut locked = list.clone();
        locked["episodes"][0]["locked"] = json!(true);
        assert!(parse_series_detail(&locked, "123").is_err());
    }

    #[test]
    fn media_guard_rejects_bad_port_and_accepts_443() {
        assert!(validate_media_url("https://v.qznovelvod.com:8443/a").is_err());
        assert!(validate_media_url("https://v.qznovelvod.com:443/a").is_ok());
    }
}
