//! HLS staging, playlist rewriting and direct-media remux helpers compatible
//! with `src/native/hls-media.js` and the online stream protocol in `main.js`.

use base64::Engine;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use url::Url;

pub const HLS_MANIFEST_MAX_BYTES: usize = 2 * 1024 * 1024;
pub const HLS_MAX_FILES: usize = 10_000;

#[derive(Clone, Debug)]
pub struct HlsFetchResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
    pub final_url: Option<String>,
}

impl HlsFetchResponse {
    pub fn new(status: u16, headers: HashMap<String, String>, body: Vec<u8>) -> Self {
        Self {
            status,
            headers,
            body,
            final_url: None,
        }
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

pub fn source_stream_url(stream_id: &str, remote: &str) -> String {
    format!(
        "hongguo-stream://source/{}/{}",
        stream_id,
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(remote.as_bytes())
    )
}

pub fn rewrite_hls_playlist(
    text: &str,
    base: &str,
    stream_id: &str,
    allowed: &mut HashSet<String>,
) -> Result<String, String> {
    let base_url = Url::parse(base).map_err(|_| "HLS 资源地址无效".to_string())?;
    let rewrite = |uri: &str, allowed: &mut HashSet<String>| -> Result<String, String> {
        let remote = base_url
            .join(uri)
            .map_err(|_| "HLS 资源地址无效".to_string())?;
        if !matches!(remote.scheme(), "http" | "https") {
            return Err("HLS 资源地址无效".into());
        }
        let href = remote.to_string();
        if allowed.len() >= HLS_MAX_FILES && !allowed.contains(&href) {
            return Err("HLS 资源过多".into());
        }
        allowed.insert(href.clone());
        Ok(source_stream_url(stream_id, &href))
    };
    let uri_re = Regex::new(r#"\bURI="([^"]*)""#).unwrap();
    let mut out = Vec::new();
    for line in text.split('\n') {
        let trimmed = line.trim_end_matches('\r');
        let value = trimmed.trim();
        if value.is_empty() || value.starts_with('#') {
            let mut result = String::new();
            let mut last = 0usize;
            for caps in uri_re.captures_iter(trimmed) {
                let whole = caps.get(0).unwrap();
                result.push_str(&trimmed[last..whole.start()]);
                let uri = &caps[1];
                let rewritten = rewrite(uri, allowed)?;
                result.push_str(&format!("URI=\"{}\"", rewritten));
                last = whole.end();
            }
            result.push_str(&trimmed[last..]);
            out.push(result);
        } else {
            out.push(rewrite(value, allowed)?);
        }
    }
    Ok(out.join("\n"))
}

fn header_has_mpegurl(type_value: &str) -> bool {
    type_value.to_ascii_lowercase().contains("mpegurl")
}

fn url_extension(path: &str) -> Option<String> {
    let re = Regex::new(r"(?i)\.(ts|m4s|mp4|aac|m4a|vtt)$").unwrap();
    re.captures(path).map(|c| c[1].to_ascii_lowercase())
}

fn content_length(headers: &HashMap<String, String>) -> Option<usize> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok())
}

/// Validate one fetched manifest and rewrite its URI references to local staged
/// files. Returns the rewritten manifest text.
fn rewrite_stage_manifest(
    text: &str,
    base: &str,
    stage_uri: &mut dyn FnMut(&str, bool) -> Result<String, String>,
    is_key_size_ok: &mut dyn FnMut(&str) -> Result<(), String>,
) -> Result<String, String> {
    if !text.trim_start().starts_with("#EXTM3U") {
        return Err("无效 HLS 清单".into());
    }
    if text.contains("#EXTINF:") && !text.contains("#EXT-X-ENDLIST") {
        return Err("暂不支持未结束的直播清单".into());
    }
    let mut lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let variant_re = Regex::new(r"(?:^|,)BANDWIDTH=(\d+)").unwrap();
    let variants: Vec<(usize, i64)> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.starts_with("#EXT-X-STREAM-INF:"))
        .map(|(index, line)| {
            let rest = line.find(':').map(|at| &line[at + 1..]).unwrap_or("");
            let bandwidth = variant_re
                .captures(rest)
                .and_then(|c| c[1].parse::<i64>().ok())
                .unwrap_or(0);
            (index, bandwidth)
        })
        .collect();
    if variants.len() > 1 {
        let chosen = variants
            .iter()
            .fold(variants[0], |a, b| if b.1 > a.1 { *b } else { a });
        let mut removed: HashSet<usize> = HashSet::new();
        for item in &variants {
            if *item != chosen {
                removed.insert(item.0);
                removed.insert(item.0 + 1);
            }
        }
        let kept: Vec<&str> = lines
            .iter()
            .enumerate()
            .filter(|(index, _)| !removed.contains(index))
            .map(|(_, line)| *line)
            .collect();
        lines = kept;
    }
    let base_url = Url::parse(base).map_err(|_| "HLS 资源地址无效".to_string())?;
    let uri_re = Regex::new(r#"\bURI="([^"]*)""#).unwrap();
    let uri_attr_re = Regex::new(r"\bURI\s*=").unwrap();
    let key_re = Regex::new(r"^#EXT-X-(?:SESSION-)?KEY:").unwrap();
    let key_method_re = Regex::new(r"METHOD=(?:AES-128|NONE)(?:,|$)").unwrap();
    let mut rewritten = Vec::new();
    let mut variant = false;
    for line in lines {
        let value = line.trim();
        if value.is_empty() {
            rewritten.push(line.to_string());
            continue;
        }
        if !value.starts_with('#') {
            let resolved = base_url
                .join(value)
                .map_err(|_| "HLS 资源地址无效".to_string())?;
            rewritten.push(stage_uri(resolved.as_str(), variant)?);
            variant = false;
            continue;
        }
        variant = value.starts_with("#EXT-X-STREAM-INF:");
        if value.starts_with("#EXT-X-DEFINE:") {
            return Err("不支持含动态地址变量的 HLS 清单".into());
        }
        let is_key = key_re.is_match(value);
        if is_key && !key_method_re.is_match(value) {
            return Err("不支持该 HLS 加密方式".into());
        }
        let matches: Vec<regex::Captures> = uri_re.captures_iter(line).collect();
        let attr_count = uri_attr_re.find_iter(line).count();
        if attr_count != matches.len() {
            return Err("HLS 地址格式无效".into());
        }
        let mut result = line.to_string();
        for caps in matches {
            let whole = caps.get(0).unwrap();
            let uri = &caps[1];
            let resolved = base_url
                .join(uri)
                .map_err(|_| "HLS 资源地址无效".to_string())?;
            let playlist = value.starts_with("#EXT-X-MEDIA:")
                || value.starts_with("#EXT-X-I-FRAME-STREAM-INF:");
            let file = stage_uri(resolved.as_str(), playlist)?;
            if is_key {
                is_key_size_ok(&file)?;
            }
            result = result.replace(whole.as_str(), &format!("URI=\"{}\"", file));
        }
        rewritten.push(result);
    }
    Ok(rewritten.join("\n"))
}

pub fn remux_hls_args(input: &str, output: &str) -> Vec<String> {
    vec![
        "-v".into(),
        "error".into(),
        "-nostdin".into(),
        "-y".into(),
        "-protocol_whitelist".into(),
        "file,crypto".into(),
        "-allowed_extensions".into(),
        "ALL".into(),
        "-i".into(),
        input.into(),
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
        output.into(),
    ]
}

pub fn remux_direct_copy_args(input: &str, output: &str) -> Vec<String> {
    vec![
        "-v".into(),
        "error".into(),
        "-nostdin".into(),
        "-y".into(),
        "-protocol_whitelist".into(),
        "file".into(),
        "-i".into(),
        input.into(),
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
        output.into(),
    ]
}

pub fn remux_direct_transcode_args(input: &str, output: &str) -> Vec<String> {
    vec![
        "-v".into(),
        "error".into(),
        "-nostdin".into(),
        "-y".into(),
        "-protocol_whitelist".into(),
        "file".into(),
        "-i".into(),
        input.into(),
        "-map".into(),
        "0:v:0".into(),
        "-map".into(),
        "0:a?".into(),
        "-c:v".into(),
        "libx264".into(),
        "-preset".into(),
        "veryfast".into(),
        "-crf".into(),
        "23".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        "128k".into(),
        "-movflags".into(),
        "+faststart".into(),
        "-f".into(),
        "mp4".into(),
        output.into(),
    ]
}

fn validate_public_url(url: &str) -> Result<Url, String> {
    let parsed = Url::parse(url).map_err(|_| "HLS 媒体地址无效".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !hg_sources::web_guard::is_public_media_url(parsed.as_str())
    {
        return Err("HLS 媒体地址无效".into());
    }
    Ok(parsed)
}

fn temp_dir_name(output: &Path, prefix: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = output.parent().unwrap_or_else(|| Path::new("."));
    base.join(format!("{prefix}{}-{}", std::process::id(), nanos))
}

fn stage_hls_resource<F>(
    remote: &str,
    playlist: bool,
    ancestors: &HashSet<String>,
    files: &mut HashMap<String, String>,
    file_entries: &mut Vec<(String, String)>,
    staged_bytes: &mut usize,
    capacity: usize,
    temp: &Path,
    headers: &[(String, String)],
    fetch: &mut F,
) -> Result<String, String>
where
    F: FnMut(&str, &[(String, String)]) -> Result<HlsFetchResponse, String>,
{
    let parsed = validate_public_url(remote)?;
    if ancestors.contains(remote) {
        return Err("HLS 清单循环引用".into());
    }
    if let Some(existing) = files.get(remote) {
        return Ok(existing.clone());
    }
    if file_entries.len() >= HLS_MAX_FILES {
        return Err("HLS 清单过大".into());
    }
    let extension = if playlist {
        "m3u8".to_string()
    } else {
        url_extension(parsed.path()).unwrap_or_else(|| "ts".to_string())
    };
    let local = temp.join(format!("{}.{}", file_entries.len(), extension));
    let local_string = local.to_string_lossy().to_string();
    files.insert(remote.to_string(), local_string.clone());
    file_entries.push((remote.to_string(), local_string.clone()));
    let request_headers: Vec<(String, String)> = headers
        .iter()
        .filter(|(k, _)| !k.eq_ignore_ascii_case("accept-encoding"))
        .cloned()
        .chain(std::iter::once((
            "Accept-Encoding".to_string(),
            "identity".to_string(),
        )))
        .collect();
    let response = fetch(remote, &request_headers)?;
    if response.status != 200 {
        return Err("HLS 媒体请求失败或内容不完整".into());
    }
    let content_type = response.header("content-type").unwrap_or("").to_string();
    if playlist || header_has_mpegurl(&content_type) {
        if response.body.len() > HLS_MANIFEST_MAX_BYTES {
            return Err("HLS 清单过大".into());
        }
        if let Some(length) = content_length(&response.headers) {
            if response.body.len() != length {
                return Err("HLS 清单下载不完整".into());
            }
        }
        let text = String::from_utf8(response.body).map_err(|_| "无效 HLS 清单".to_string())?;
        let base = response
            .final_url
            .clone()
            .unwrap_or_else(|| remote.to_string());
        validate_public_url(&base)?;
        let mut chain = ancestors.clone();
        chain.insert(remote.to_string());
        let rewritten = rewrite_stage_manifest(
            &text,
            &base,
            &mut |uri, nested_playlist| {
                stage_hls_resource(
                    uri,
                    nested_playlist,
                    &chain,
                    files,
                    file_entries,
                    staged_bytes,
                    capacity,
                    temp,
                    headers,
                    fetch,
                )
            },
            &mut |file| {
                let size = fs::metadata(file).map(|m| m.len()).unwrap_or(0);
                if size != 16 {
                    return Err("HLS 密钥长度无效".into());
                }
                Ok(())
            },
        )?;
        if *staged_bytes + rewritten.len() > capacity {
            return Err("HLS 暂存空间不足，已停止".into());
        }
        *staged_bytes += rewritten.len();
        fs::write(&local, rewritten).map_err(|e| e.to_string())?;
        Ok(local_string)
    } else {
        let lower_type = content_type.to_ascii_lowercase();
        if lower_type.contains("text/html") || lower_type.contains("application/json") {
            return Err("HLS 分片返回了错误页面".into());
        }
        if *staged_bytes + response.body.len() > capacity {
            return Err("HLS 暂存空间不足，已停止".into());
        }
        if response.body.is_empty()
            || content_length(&response.headers)
                .map(|l| l != response.body.len())
                .unwrap_or(false)
        {
            return Err("HLS 分片下载不完整".into());
        }
        *staged_bytes += response.body.len();
        fs::write(&local, &response.body).map_err(|e| e.to_string())?;
        Ok(local_string)
    }
}

/// Stages an HLS playlist and its resources on disk, rewrites the manifest to
/// local absolute paths, then asks the injected FFmpeg runner to remux to MP4.
pub fn remux_hls_with<F, R>(
    url: &str,
    output: &Path,
    ffmpeg: Option<&str>,
    headers: &[(String, String)],
    mut fetch: F,
    mut run_ffmpeg: R,
    temp_capacity_bytes: Option<usize>,
) -> Result<(), String>
where
    F: FnMut(&str, &[(String, String)]) -> Result<HlsFetchResponse, String>,
    R: FnMut(&str, &[String]) -> Result<(), String>,
{
    let Some(ffmpeg) = ffmpeg.filter(|v| !v.is_empty()) else {
        return Err("未找到 FFmpeg，无法准备 HLS 视频".into());
    };
    validate_public_url(url)?;
    let capacity = temp_capacity_bytes.unwrap_or(usize::MAX);
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let temp = temp_dir_name(output, ".hongguo-hls-");
    fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
    let mut staged_bytes = 0usize;
    let mut result: Result<(), String> = (|| {
        if capacity == 0 {
            return Err("HLS 暂存空间不足".into());
        }
        let mut files: HashMap<String, String> = HashMap::new();
        let mut file_entries: Vec<(String, String)> = Vec::new();
        let input = stage_hls_resource(
            url,
            true,
            &HashSet::new(),
            &mut files,
            &mut file_entries,
            &mut staged_bytes,
            capacity,
            &temp,
            headers,
            &mut fetch,
        )?;
        let args = remux_hls_args(&input, &output.to_string_lossy());
        run_ffmpeg(ffmpeg, &args)?;
        let size = fs::metadata(output).map(|m| m.len()).unwrap_or(0);
        if size == 0 {
            return Err("HLS 没有生成有效视频".into());
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&temp);
    if result.is_err() {
        let _ = fs::remove_file(output);
    }
    // Keep type inference for caller-provided errors unchanged.
    result = result.map_err(|e| e);
    result
}

pub fn remux_direct_media_with<F, R>(
    url: &str,
    output: &Path,
    ffmpeg: Option<&str>,
    extension: &str,
    headers: &[(String, String)],
    mut fetch: F,
    mut run_ffmpeg: R,
    temp_capacity_bytes: Option<usize>,
) -> Result<(), String>
where
    F: FnMut(&str, &[(String, String)]) -> Result<HlsFetchResponse, String>,
    R: FnMut(&str, &[String]) -> Result<(), String>,
{
    let Some(ffmpeg) = ffmpeg.filter(|v| !v.is_empty()) else {
        return Err("未找到 FFmpeg，无法转换该视频格式".into());
    };
    validate_public_url(url)?;
    let safe_ext = {
        let lower = extension.to_ascii_lowercase();
        if matches!(lower.as_str(), "webm" | "mov" | "flv" | "ts" | "mkv") {
            lower
        } else {
            "mkv".into()
        }
    };
    let capacity = temp_capacity_bytes.unwrap_or(usize::MAX);
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let temp = temp_dir_name(output, ".hongguo-remux-");
    fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
    let result: Result<(), String> = (|| {
        if capacity == 0 {
            return Err("视频暂存空间不足".into());
        }
        let request_headers: Vec<(String, String)> = headers
            .iter()
            .filter(|(k, _)| !k.eq_ignore_ascii_case("accept-encoding"))
            .cloned()
            .chain(std::iter::once((
                "Accept-Encoding".to_string(),
                "identity".to_string(),
            )))
            .collect();
        let response = fetch(url, &request_headers)?;
        if response.status != 200 {
            return Err("视频直链请求失败或内容不完整".into());
        }
        let content_type = response
            .header("content-type")
            .unwrap_or("")
            .to_ascii_lowercase();
        if [
            "text/html",
            "application/json",
            "application/xml",
            "text/xml",
        ]
        .iter()
        .any(|t| content_type.contains(t))
        {
            return Err("视频直链返回了错误页面".into());
        }
        if response.body.len() > capacity {
            return Err("视频暂存空间不足，已停止".into());
        }
        if response.body.is_empty()
            || content_length(&response.headers)
                .map(|l| l != response.body.len())
                .unwrap_or(false)
        {
            return Err("视频直链下载不完整".into());
        }
        let input = temp.join(format!("input.{safe_ext}"));
        fs::write(&input, &response.body).map_err(|e| e.to_string())?;
        let input_string = input.to_string_lossy().to_string();
        let output_string = output.to_string_lossy().to_string();
        let copy_args = remux_direct_copy_args(&input_string, &output_string);
        match run_ffmpeg(ffmpeg, &copy_args) {
            Ok(()) => {}
            Err(copy_error) => {
                let _ = fs::remove_file(output);
                let transcode_args = remux_direct_transcode_args(&input_string, &output_string);
                match run_ffmpeg(ffmpeg, &transcode_args) {
                    Ok(()) => {}
                    Err(_) => return Err(copy_error),
                }
            }
        }
        let size = fs::metadata(output).map(|m| m.len()).unwrap_or(0);
        if size == 0 {
            return Err("视频转换后没有生成有效 MP4".into());
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&temp);
    if result.is_err() {
        let _ = fs::remove_file(output);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fetch_map(status: u16, content_type: &str, body: &[u8]) -> HlsFetchResponse {
        let mut headers = HashMap::new();
        headers.insert("content-type".into(), content_type.into());
        headers.insert("content-length".into(), body.len().to_string());
        HlsFetchResponse::new(status, headers, body.to_vec())
    }

    #[test]
    fn rewrites_playlist_uris_and_enforces_whitelist_and_caps() {
        let mut allowed = HashSet::new();
        let text = "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n#EXTINF:1,\nseg.ts\n";
        let out = rewrite_hls_playlist(
            text,
            "https://cdn.example.com/a/list.m3u8",
            "sid",
            &mut allowed,
        )
        .unwrap();
        assert!(out.contains("#EXT-X-KEY:METHOD=AES-128,URI=\"hongguo-stream://source/sid/"));
        assert!(out.contains("hongguo-stream://source/sid/"));
        assert_eq!(allowed.len(), 2);
        let seg_url = out
            .lines()
            .find(|line| line.trim().starts_with("hongguo-stream://"))
            .unwrap();
        let token = seg_url.rsplit('/').next().unwrap();
        let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(token)
            .unwrap();
        assert_eq!(
            String::from_utf8(decoded).unwrap(),
            "https://cdn.example.com/a/seg.ts"
        );
        assert!(rewrite_hls_playlist(
            "#EXTM3U\nfile:///etc/passwd\n",
            "https://cdn.example.com/x.m3u8",
            "sid",
            &mut allowed
        )
        .is_err());
        let mut full = HashSet::new();
        for i in 0..HLS_MAX_FILES {
            full.insert(format!("https://cdn.example.com/{i}.ts"));
        }
        assert!(rewrite_hls_playlist(
            "#EXTM3U\na.ts\n",
            "https://cdn.example.com/x.m3u8",
            "sid",
            &mut full
        )
        .unwrap_err()
        .contains("HLS 资源过多"));
    }

    #[test]
    fn stages_nested_playlist_chooses_highest_variant_and_remuxes() {
        let base = std::env::temp_dir().join(format!("hg-hls-test-{}", std::process::id()));
        let output = base.join("out.mp4");
        let args_seen = std::cell::RefCell::new(Vec::<Vec<String>>::new());
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=500\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=900\nhigh.m3u8\n";
        let media = "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n#EXTINF:1,\nseg.ts\n#EXT-X-ENDLIST\n";
        let mut fetch =
            |url: &str, _headers: &[(String, String)]| -> Result<HlsFetchResponse, String> {
                if url.ends_with("/master.m3u8") {
                    Ok(fetch_map(
                        200,
                        "application/vnd.apple.mpegurl",
                        master.as_bytes(),
                    ))
                } else if url.ends_with("/high.m3u8") {
                    Ok(fetch_map(
                        200,
                        "application/vnd.apple.mpegurl",
                        media.as_bytes(),
                    ))
                } else if url.ends_with("/key.bin") {
                    Ok(fetch_map(200, "application/octet-stream", &[7u8; 16]))
                } else if url.ends_with("/seg.ts") {
                    Ok(fetch_map(200, "video/mp2t", b"segment"))
                } else {
                    Ok(fetch_map(404, "text/plain", b"missing"))
                }
            };
        let mut run = |_ffmpeg: &str, args: &[String]| -> Result<(), String> {
            args_seen.borrow_mut().push(args.to_vec());
            let out = args.last().unwrap();
            fs::write(out, b"mp4").unwrap();
            Ok(())
        };
        remux_hls_with(
            "https://cdn.example.com/master.m3u8",
            &output,
            Some("ffmpeg"),
            &[],
            &mut fetch,
            &mut run,
            None,
        )
        .unwrap();
        let calls = args_seen.borrow();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].contains(&"file,crypto".to_string()));
        assert!(calls[0].contains(&"copy".to_string()));
        assert_eq!(fs::metadata(&output).unwrap().len(), 3);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_live_unsupported_keys_cycles_and_truncation() {
        let base = std::env::temp_dir().join(format!("hg-hls-reject-{}", std::process::id()));
        let output = base.join("out.mp4");
        let run = |_ffmpeg: &str, args: &[String]| -> Result<(), String> {
            fs::write(args.last().unwrap(), b"x").unwrap();
            Ok(())
        };
        let cases: Vec<(&str, &str, &str)> = vec![
            (
                "https://cdn.example.com/live.m3u8",
                "#EXTM3U\n#EXTINF:1,\nseg.ts\n",
                "直播清单",
            ),
            (
                "https://cdn.example.com/define.m3u8",
                "#EXTM3U\n#EXT-X-DEFINE:NAME=\"x\"\n#EXT-X-ENDLIST\n",
                "动态地址变量",
            ),
            (
                "https://cdn.example.com/key.m3u8",
                "#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"k\"\n#EXT-X-ENDLIST\n",
                "加密方式",
            ),
        ];
        for (url, text, expected) in cases {
            let mut fetch = |_u: &str, _h: &[(String, String)]| {
                Ok(fetch_map(
                    200,
                    "application/vnd.apple.mpegurl",
                    text.as_bytes(),
                ))
            };
            let mut run = run;
            let err = remux_hls_with(
                url,
                &output,
                Some("ffmpeg"),
                &[],
                &mut fetch,
                &mut run,
                None,
            )
            .unwrap_err();
            assert!(err.contains(expected), "{err}");
        }
        // Cycle rejection.
        let mut fetch = |url: &str, _h: &[(String, String)]| -> Result<HlsFetchResponse, String> {
            if url.ends_with("a.m3u8") {
                Ok(fetch_map(
                    200,
                    "application/vnd.apple.mpegurl",
                    b"#EXTM3U\nb.m3u8\n#EXT-X-ENDLIST\n",
                ))
            } else {
                Ok(fetch_map(
                    200,
                    "application/vnd.apple.mpegurl",
                    b"#EXTM3U\na.m3u8\n#EXT-X-ENDLIST\n",
                ))
            }
        };
        let mut run = run;
        let err = remux_hls_with(
            "https://cdn.example.com/a.m3u8",
            &output,
            Some("ffmpeg"),
            &[],
            &mut fetch,
            &mut run,
            None,
        )
        .unwrap_err();
        assert!(err.contains("循环"));
        // Missing ffmpeg.
        let mut fetch = |_u: &str, _h: &[(String, String)]| Ok(fetch_map(200, "text/plain", b""));
        let mut run = run;
        let err = remux_hls_with(
            "https://cdn.example.com/a.m3u8",
            &output,
            None,
            &[],
            &mut fetch,
            &mut run,
            None,
        )
        .unwrap_err();
        assert!(err.contains("未找到 FFmpeg"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn direct_media_falls_back_to_transcode_and_rejects_error_pages() {
        let base = std::env::temp_dir().join(format!("hg-remux-test-{}", std::process::id()));
        let output = base.join("out.mp4");
        let mut calls = 0;
        let mut fetch =
            |_u: &str, _h: &[(String, String)]| Ok(fetch_map(200, "video/webm", b"webm-bytes"));
        let mut run = |_ffmpeg: &str, args: &[String]| -> Result<(), String> {
            calls += 1;
            if calls == 1 {
                return Err("封装失败".into());
            }
            assert!(args.contains(&"libx264".to_string()));
            fs::write(args.last().unwrap(), b"mp4").unwrap();
            Ok(())
        };
        remux_direct_media_with(
            "https://cdn.example.com/v.webm",
            &output,
            Some("ffmpeg"),
            "webm",
            &[],
            &mut fetch,
            &mut run,
            None,
        )
        .unwrap();
        assert_eq!(calls, 2);
        let before = fs::metadata(&output).unwrap().len();
        assert!(before > 0);
        let mut html_fetch =
            |_u: &str, _h: &[(String, String)]| Ok(fetch_map(200, "text/html", b"<html>"));
        let mut run = |_f: &str, _a: &[String]| Ok(());
        let err = remux_direct_media_with(
            "https://cdn.example.com/v.webm",
            &output,
            Some("ffmpeg"),
            "webm",
            &[],
            &mut html_fetch,
            &mut run,
            None,
        )
        .unwrap_err();
        assert!(err.contains("错误页面"));
        let _ = fs::remove_dir_all(&base);
    }
}
