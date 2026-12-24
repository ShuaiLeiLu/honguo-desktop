//! App playback model parsing and spade decryption compatible with
//! `parseAppPlayModel`, `deriveContentKey`, `decryptSpadeUrl`, `checkedUrl` in
//! `src/native/app-source.js`.

use aes::cipher::{BlockDecrypt, KeyInit};
use aes::Aes128;
use base64::Engine;
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256, Sha512};
use url::Url;

pub const VIDEO_UA: &str = "com.phoenix.read/71332 (Linux; U; Android 16; zh_CN; 25053RT47C; Build/BP2A.250605.031.A3; Cronet/TTNetVersion:04657795 2026-01-23 QuicVersion:c67e9834 2025-09-08)";
pub const PLAYBACK_UA: &str = "com.phoenix.read/74332 (Linux; U; Android 16; zh_CN; 25053RT47C; Build/BP2A.250605.031.A3; Cronet/TTNetVersion:04657795 2026-01-23 QuicVersion:c67e9834 2025-09-08)";

#[derive(Clone, Debug)]
pub struct AppPlayError {
    pub code: String,
    pub message: String,
    pub quality: Option<String>,
    pub incomplete_encryption_metadata: bool,
    pub minimum_pixels: f64,
}

impl AppPlayError {
    fn new(code: &str, message: &str) -> Self {
        Self {
            code: code.to_string(),
            message: message.to_string(),
            quality: None,
            incomplete_encryption_metadata: false,
            minimum_pixels: 0.0,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct AppParseOptions {
    pub quality: Option<String>,
    pub allow_lower_quality: bool,
    pub prefer_h264: bool,
    pub prefer_codec: Option<String>,
    pub source_provider: Option<String>,
}

fn base64_decode_lenient(value: &str) -> Vec<u8> {
    let replaced = value.trim().replace('-', "+").replace('_', "/");
    let stripped: String = replaced.chars().filter(|c| !c.is_whitespace()).collect();
    let pad = (4 - (stripped.len() % 4)) % 4;
    let padded = format!("{stripped}{}", "=".repeat(pad));
    base64::engine::general_purpose::STANDARD
        .decode(padded)
        .unwrap_or_default()
}

fn str_field(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => {
            if *b {
                "true".into()
            } else {
                "false".into()
            }
        }
        Some(other) => other.to_string().trim().to_string(),
    }
}

fn first_truthy_str(values: &[Option<&Value>]) -> String {
    for value in values {
        let text = str_field(*value);
        if !text.is_empty() {
            return text;
        }
    }
    String::new()
}

fn js_number(value: Option<&Value>) -> f64 {
    match value {
        None | Some(Value::Null) => f64::NAN,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    }
}

fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|v| v != 0.0 && !v.is_nan()).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

fn clean_url(value: &str) -> String {
    value
        .replace("\\/", "/")
        .replace("\\u0026", "&")
        .replace("&amp;", "&")
}

pub fn derive_content_key(value: &str) -> Result<Vec<u8>, String> {
    let raw = base64_decode_lenient(value.trim());
    if raw.len() < 3 {
        return Err("spade_a too short".into());
    }
    let xor = (raw[0] ^ raw[1] ^ raw[2]) as i64;
    let mut v8 = raw.len() as i64 - xor + 47;
    v8 = v8.min(raw.len() as i64 - 1);
    if v8 < 33 {
        return Err("spade_a key length invalid".into());
    }
    let v8 = v8 as usize;
    let mut work = raw[1..1 + v8].to_vec();
    let mut a: u8 = 85;
    let mut b: u8 = 246;
    for i in 0..v8 {
        let old = work[i];
        let previous = if i & 1 == 1 { a } else { b };
        if i & 1 == 1 {
            a = old;
        } else {
            b = old;
        }
        let pop = i.count_ones() as i32;
        work[i] = (-21 - pop + (previous ^ old) as i32) as u8;
    }
    let hex_bytes = &work[1..33];
    let hex: String = hex_bytes.iter().map(|b| *b as char).collect();
    if !Regex::new(r"(?i)^[0-9a-f]{32}$").unwrap().is_match(&hex) {
        return Err("App 视频密钥格式无效".into());
    }
    let mut out = Vec::with_capacity(16);
    for i in 0..16 {
        let hi = hex.as_bytes()[i * 2] as char;
        let lo = hex.as_bytes()[i * 2 + 1] as char;
        out.push(((hi.to_digit(16).unwrap_or(0) << 4) | lo.to_digit(16).unwrap_or(0)) as u8);
    }
    Ok(out)
}

pub fn decrypt_spade_url(value: &str, seed: &[u8]) -> Result<String, String> {
    let encoded = value.trim();
    if encoded.is_empty() {
        return Ok(String::new());
    }
    let raw = base64_decode_lenient(encoded);
    if raw.len() < 5 {
        return Err("spade URL ciphertext too short".into());
    }
    if raw[0] != 0xa8 || raw[2] != 0x01 || raw[3] != 0x00 {
        return Err("spade URL header format error".into());
    }
    let cipher_len = ((raw.len() - 4) / 16) * 16;
    if cipher_len == 0 {
        return Err("spade URL ciphertext has no complete block".into());
    }
    let constants: Vec<u8> = hex_bytes("4dd4c2e6b83162090e52b3c7a6733ba41cb2462b829ab58a196b39db57177524f49baf7f08e8d68d26a72e37c1a95a2f1f05a51892aef2949732b62a38aadd58");
    let h1 = Sha512::digest(seed);
    let mut h2_input = h1.to_vec();
    h2_input.extend_from_slice(&constants);
    let h2 = Sha512::digest(&h2_input);
    let cipher = Aes128::new_from_slice(&h2[..16]).unwrap();
    let mut prev = [0u8; 16];
    prev.copy_from_slice(&h2[16..32]);
    let mut plaintext = Vec::with_capacity(cipher_len);
    for chunk in raw[4..4 + cipher_len].chunks_exact(16) {
        let mut block = aes::cipher::generic_array::GenericArray::clone_from_slice(chunk);
        cipher.decrypt_block(&mut block);
        for i in 0..16 {
            plaintext.push(block[i] ^ prev[i]);
        }
        prev.copy_from_slice(chunk);
    }
    if let Some(last) = plaintext.last().copied() {
        if (1..=16).contains(&last) && (last as usize) <= plaintext.len() {
            let new_len = plaintext.len() - last as usize;
            plaintext.truncate(new_len);
        }
    }
    while plaintext.last() == Some(&0) {
        plaintext.pop();
    }
    Ok(String::from_utf8_lossy(&plaintext).to_string())
}

fn hex_bytes(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for i in (0..bytes.len().saturating_sub(1)).step_by(2) {
        let hi = (bytes[i] as char).to_digit(16).unwrap_or(0) as u8;
        let lo = (bytes[i + 1] as char).to_digit(16).unwrap_or(0) as u8;
        out.push((hi << 4) | lo);
    }
    out
}

fn hex_string(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn checked_url(value: &str, domains: &[&str]) -> Result<String, AppPlayError> {
    let Ok(url) = Url::parse(value) else {
        return Err(AppPlayError::new(
            "INVALID_RESPONSE",
            "App 片源地址格式无效",
        ));
    };
    let host = url.host_str().unwrap_or("").to_string();
    let port_bad = url.port().map(|port| port != 443).unwrap_or(false);
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || port_bad
        || !domains
            .iter()
            .any(|d| host == *d || host.ends_with(&format!(".{d}")))
    {
        return Err(AppPlayError::new(
            "SECURITY_BLOCKED",
            "App 片源返回了不受支持的服务地址",
        ));
    }
    Ok(url.to_string())
}

fn normalize_quality(raw: Option<&str>) -> Result<&'static str, AppPlayError> {
    let value = raw.unwrap_or("auto");
    match value {
        "auto" => Ok("auto"),
        "1080p" => Ok("1080p"),
        "720p" => Ok("720p"),
        "540p" => Ok("540p"),
        "360p" => Ok("360p"),
        _ => Err(AppPlayError::new(
            "INVALID_OPTIONS",
            "清晰度无效，请选择自动、1080p、720p、540p 或 360p",
        )),
    }
}

fn meets(width: f64, height: f64, quality: &str) -> bool {
    if quality == "auto" {
        return true;
    }
    if !width.is_finite() || width <= 0.0 || !height.is_finite() || height <= 0.0 {
        return false;
    }
    let required: f64 = quality
        .trim_end_matches(|c: char| !c.is_ascii_digit())
        .parse()
        .unwrap_or(0.0);
    width.min(height) >= required
}

#[derive(Clone)]
struct Row {
    item: Value,
    codec: String,
    codec_rank: i32,
    quality: String,
    pixels: f64,
    def_pixels: f64,
    bitrate: f64,
    width: f64,
    height: f64,
}

fn row_meets(row: &Row, quality: &str) -> bool {
    meets(row.width, row.height, quality)
}

pub fn parse_app_play_model(
    info: Option<&Value>,
    vid: &str,
    options: &AppParseOptions,
    inline: bool,
    require_encryption_metadata: bool,
    minimum_pixels: f64,
) -> Result<Value, AppPlayError> {
    let requested = normalize_quality(options.quality.as_deref())?;
    let allow_lower = options.allow_lower_quality && requested != "auto";
    let prefer_h264 = options.prefer_h264;
    let prefer_hevc = !prefer_h264 && options.prefer_codec.as_deref() == Some("hevc");
    let Some(info) = info else {
        return Err(AppPlayError::new(
            "MISSING_MODEL",
            "App 接口未返回本集片源模型",
        ));
    };
    let video_list_items: Vec<Value> = match info.get("video_list") {
        Some(Value::Object(map)) => map.values().cloned().collect(),
        Some(Value::Array(arr)) => arr.clone(),
        _ => Vec::new(),
    };
    let mut compatible_rows: Vec<Row> = Vec::new();
    for idx in 0..video_list_items.len() {
        let item = video_list_items[idx].clone();
        let has_source = is_truthy(item.get("main_url"))
            || is_truthy(item.get("backup_url"))
            || item
                .get("backup_url_list")
                .map(|v| v.is_array())
                .unwrap_or(false);
        if !has_source {
            continue;
        }
        let meta = item.get("video_meta");
        let codec = first_truthy_str(&[
            item.get("codec_type"),
            meta.and_then(|m| m.get("codec_type")),
        ])
        .to_lowercase();
        let is_h264 = ["h264", "avc", "avc1"].contains(&codec.as_str());
        let is_hevc = ["hevc", "h265", "hvc1", "hev1", "bytevc1"].contains(&codec.as_str());
        let codec_rank = if is_h264 {
            if prefer_hevc {
                1
            } else {
                0
            }
        } else if is_hevc {
            if prefer_hevc {
                0
            } else {
                1
            }
        } else if codec == "bytevc2" {
            2
        } else {
            3
        };
        let quality = first_truthy_str(&[
            item.get("quality_desc"),
            item.get("definition"),
            meta.and_then(|m| m.get("definition")),
            item.get("height"),
            item.get("vheight"),
        ]);
        let pairs = [
            (item.get("vwidth"), item.get("vheight")),
            (item.get("width"), item.get("height")),
            (
                meta.and_then(|m| m.get("vwidth")),
                meta.and_then(|m| m.get("vheight")),
            ),
            (
                meta.and_then(|m| m.get("width")),
                meta.and_then(|m| m.get("height")),
            ),
        ];
        let mut dims = (0.0, 0.0);
        for (w, h) in pairs {
            let w = js_number(w);
            let h = js_number(h);
            if w.is_finite() && w > 0.0 && h.is_finite() && h > 0.0 {
                dims = (w, h);
                break;
            }
        }
        let (width, height) = dims;
        let pixels = if width != 0.0 && height != 0.0 {
            width.min(height)
        } else {
            Regex::new(r"\d+")
                .unwrap()
                .find(&quality)
                .and_then(|m| m.as_str().parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        let def_pixels = Regex::new(r"(?i)(\d+)\s*p")
            .unwrap()
            .captures(&quality)
            .and_then(|c| c[1].parse::<f64>().ok())
            .unwrap_or(0.0);
        let bitrate_raw = [
            item.get("bitrate"),
            item.get("real_bitrate"),
            meta.and_then(|m| m.get("bitrate")),
            meta.and_then(|m| m.get("real_bitrate")),
        ]
        .into_iter()
        .find(|v| is_truthy(*v));
        let bitrate = bitrate_raw
            .map(js_number)
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        let video_id_ok = info
            .get("video_id")
            .and_then(Value::as_str)
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        let duration = js_number(info.get("video_duration"));
        let bytevc2_ok = codec_rank != 2
            || (width > 0.0
                && height > 0.0
                && video_id_ok
                && duration.is_finite()
                && duration > 0.0);
        if codec_rank < 3
            && (minimum_pixels <= 0.0 || width.min(height) >= minimum_pixels)
            && bytevc2_ok
        {
            compatible_rows.push(Row {
                item,
                codec,
                codec_rank,
                quality,
                pixels,
                def_pixels,
                bitrate,
                width,
                height,
            });
        }
    }
    let mut rows: Vec<Row> = compatible_rows
        .iter()
        .filter(|row| allow_lower || row_meets(row, requested))
        .cloned()
        .collect();
    rows.sort_by(|a, b| {
        use std::cmp::Ordering;
        if requested == "auto" {
            let a_vc2 = a.codec_rank == 2;
            let b_vc2 = b.codec_rank == 2;
            if a_vc2 != b_vc2 {
                return (a_vc2 as i32).cmp(&(b_vc2 as i32));
            }
            let cmp = if prefer_h264 {
                a.codec_rank
                    .cmp(&b.codec_rank)
                    .then_with(|| b.pixels.partial_cmp(&a.pixels).unwrap_or(Ordering::Equal))
                    .then_with(|| {
                        b.def_pixels
                            .partial_cmp(&a.def_pixels)
                            .unwrap_or(Ordering::Equal)
                    })
                    .then_with(|| b.bitrate.partial_cmp(&a.bitrate).unwrap_or(Ordering::Equal))
            } else {
                b.pixels
                    .partial_cmp(&a.pixels)
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| a.codec_rank.cmp(&b.codec_rank))
                    .then_with(|| {
                        b.def_pixels
                            .partial_cmp(&a.def_pixels)
                            .unwrap_or(Ordering::Equal)
                    })
                    .then_with(|| b.bitrate.partial_cmp(&a.bitrate).unwrap_or(Ordering::Equal))
            };
            return cmp;
        }
        let a_meets = row_meets(a, requested);
        let b_meets = row_meets(b, requested);
        if a_meets != b_meets {
            return (b_meets as i32).cmp(&(a_meets as i32));
        }
        let a_pixels = a.width.min(a.height);
        let b_pixels = b.width.min(b.height);
        if a_meets && (a.codec_rank == 2) != (b.codec_rank == 2) {
            return ((a.codec_rank == 2) as i32).cmp(&((b.codec_rank == 2) as i32));
        }
        let pixel_cmp = if a_meets {
            a_pixels.partial_cmp(&b_pixels).unwrap_or(Ordering::Equal)
        } else {
            b_pixels.partial_cmp(&a_pixels).unwrap_or(Ordering::Equal)
        };
        pixel_cmp
            .then_with(|| a.codec_rank.cmp(&b.codec_rank))
            .then_with(|| {
                b.def_pixels
                    .partial_cmp(&a.def_pixels)
                    .unwrap_or(Ordering::Equal)
            })
            .then_with(|| b.bitrate.partial_cmp(&a.bitrate).unwrap_or(Ordering::Equal))
    });
    if rows.is_empty() {
        let strict_quality = !compatible_rows.is_empty() && requested != "auto" && !allow_lower;
        let any_vc2 = video_list_items.iter().any(|item| {
            let meta = item.get("video_meta");
            first_truthy_str(&[
                item.get("codec_type"),
                meta.and_then(|m| m.get("codec_type")),
            ])
            .to_lowercase()
                == "bytevc2"
        });
        let message = if strict_quality {
            format!("本集暂无尺寸可确认且满足 {requested} 的 H.264/HEVC 片源，未降级")
        } else if any_vc2 {
            "本集仅提供播放器不支持的 ByteVC2 编码，当前无法播放或下载，请在官方 App 观看".into()
        } else {
            "本集暂未提供兼容的 H.264/HEVC 片源".into()
        };
        let mut err = AppPlayError::new(
            if strict_quality {
                "QUALITY_UNAVAILABLE"
            } else {
                "NO_COMPATIBLE_SOURCE"
            },
            &message,
        );
        if strict_quality {
            err.quality = Some(requested.to_string());
        }
        return Err(err);
    }
    let best_pixels = rows[0].pixels;
    let selected_rows: Vec<Row> = if requested == "auto" || allow_lower {
        if best_pixels > 0.0 {
            rows.iter()
                .filter(|r| r.pixels == best_pixels)
                .cloned()
                .collect()
        } else {
            rows.iter().take(1).cloned().collect()
        }
    } else {
        rows.clone()
    };
    let mut last_error: Option<AppPlayError> = None;
    let mut incomplete = false;
    let mut variants: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let provider = options
        .source_provider
        .clone()
        .unwrap_or_else(|| "official".into());
    let key_seed = info
        .get("key_seed")
        .filter(|v| is_truthy(Some(v)))
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    for selected in selected_rows {
        let spade = first_truthy_str(&[
            selected.item.get("spade_a"),
            selected
                .item
                .get("encrypt_info")
                .and_then(|e| e.get("spade_a")),
        ]);
        let encrypt = selected
            .item
            .get("encrypt_info")
            .and_then(Value::as_object)
            .and_then(|o| o.get("encrypt"))
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or_else(|| selected.item.get("encrypt").cloned().unwrap_or(Value::Null));
        let encrypt_is_plain = matches!(encrypt, Value::Bool(false))
            || (encrypt.is_number() && encrypt.as_f64() == Some(0.0))
            || matches!(encrypt, Value::String(ref s) if s == "0" || s == "false");
        if require_encryption_metadata && spade.is_empty() && !encrypt_is_plain {
            if encrypt.is_null() {
                incomplete = true;
            }
            last_error = Some(AppPlayError::new(
                "INVALID_RESPONSE",
                "本集片源缺少有效解密信息",
            ));
            continue;
        }
        let key_result = if spade.is_empty() {
            Ok(None)
        } else {
            derive_content_key(&spade).map(Some)
        };
        let content_key = match key_result {
            Ok(k) => k,
            Err(message) => {
                last_error = Some(AppPlayError::new("INVALID_RESPONSE", &message));
                continue;
            }
        };
        let mut candidates: Vec<Value> = vec![
            selected
                .item
                .get("main_url")
                .cloned()
                .unwrap_or(Value::Null),
            selected
                .item
                .get("backup_url")
                .cloned()
                .unwrap_or(Value::Null),
            selected
                .item
                .get("backup_url_1")
                .cloned()
                .unwrap_or(Value::Null),
        ];
        if let Some(list) = selected
            .item
            .get("backup_url_list")
            .and_then(Value::as_array)
        {
            candidates.extend(list.iter().cloned());
        }
        for candidate in candidates {
            let Some(candidate_url) = candidate.as_str() else {
                continue;
            };
            if candidate_url.is_empty() {
                continue;
            }
            let media = if let Some(seed) = &key_seed {
                let seed_bytes = base64_decode_lenient(seed);
                match decrypt_spade_url(candidate_url, &seed_bytes) {
                    Ok(v) => v,
                    Err(message) => {
                        last_error = Some(AppPlayError::new("INVALID_RESPONSE", &message));
                        continue;
                    }
                }
            } else {
                clean_url(candidate_url)
            };
            let url = match checked_url(
                &media,
                &["qznovelvod.com", "fqnovelvod.com", "douyinvod.com"],
            ) {
                Ok(u) => u,
                Err(err) => {
                    last_error = Some(err);
                    continue;
                }
            };
            let content_key_hex = content_key.as_ref().map(|k| hex_string(k));
            let identity = format!("{url}:{}", content_key_hex.as_deref().unwrap_or(""));
            if seen.contains(&identity) {
                continue;
            }
            seen.push(identity);
            let codec_out = if selected.codec == "bytevc1" {
                "hevc".to_string()
            } else {
                selected.codec.clone()
            };
            let mut variant = json!({
                "url": url,
                "contentKey": content_key_hex,
                "codec": codec_out,
                "source": "app",
                "sourceProvider": provider,
                "vid": vid,
                "userAgent": if inline { PLAYBACK_UA } else { VIDEO_UA },
                "quality": if allow_lower {
                    if selected.width > 0.0 && selected.height > 0.0 {
                        format!("{}p", selected.width.min(selected.height) as i64)
                    } else {
                        String::new()
                    }
                } else if requested == "auto" {
                    selected.quality.clone()
                } else {
                    requested.to_string()
                },
            });
            if selected.width > 0.0 && selected.height > 0.0 {
                variant["width"] = json!(selected.width as i64);
                variant["height"] = json!(selected.height as i64);
            }
            if selected.codec == "bytevc2" {
                variant["width"] = json!(selected.width as i64);
                variant["height"] = json!(selected.height as i64);
                let duration = js_number(info.get("video_duration"));
                variant["duration"] = if duration.is_finite() {
                    json!(duration)
                } else {
                    Value::Null
                };
            }
            variants.push(variant);
        }
    }
    if !variants.is_empty() {
        let mut out = variants[0].clone();
        out["variants"] = Value::Array(variants);
        return Ok(out);
    }
    if let Some(err) = last_error {
        if err.code == "SECURITY_BLOCKED" {
            return Err(err);
        }
    }
    let mut err = AppPlayError::new("INVALID_RESPONSE", "本集片源地址或密钥无法解析");
    if incomplete {
        err.incomplete_encryption_metadata = true;
        err.minimum_pixels = rows[0].width.min(rows[0].height);
    }
    Err(err)
}

/// SHA-256 helper kept for future request-signature helpers (`md5` lives in `sign`).
#[allow(dead_code)]
fn sha256_hex(data: &[u8]) -> String {
    hex_string(&Sha256::digest(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_prefers_1080p_hevc_over_720p_h264_unless_prefer_h264() {
        let info = json!({
            "video_id": "v-1080-hevc",
            "video_duration": 60,
            "video_list": [
                {"codec_type": "h264", "quality_desc": "720p", "vwidth": 720, "vheight": 1280, "main_url": "https://qznovelvod.com/720.mp4", "encrypt_info": {"encrypt": false}},
                {"codec_type": "hevc", "quality_desc": "1080p", "vwidth": 1080, "vheight": 1920, "main_url": "https://qznovelvod.com/1080.mp4", "encrypt_info": {"encrypt": false}}
            ]
        });
        let auto = parse_app_play_model(
            Some(&info),
            "1",
            &AppParseOptions::default(),
            true,
            true,
            0.0,
        )
        .unwrap();
        assert_eq!(auto["url"], "https://qznovelvod.com/1080.mp4");
        assert_eq!(auto["width"], 1080);
        let compat = parse_app_play_model(
            Some(&info),
            "1",
            &AppParseOptions {
                prefer_h264: true,
                ..Default::default()
            },
            true,
            true,
            0.0,
        )
        .unwrap();
        assert_eq!(compat["url"], "https://qznovelvod.com/720.mp4");
        assert_eq!(compat["width"], 720);
    }

    #[test]
    fn equal_pixel_tier_prefers_definition_and_bitrate_and_truncates_variants() {
        let info = json!({
            "video_id": "same-720-tier",
            "video_duration": 60,
            "video_list": [
                {"codec_type": "bytevc1", "quality_desc": "360p", "vwidth": 640, "vheight": 360, "bitrate": 260000, "main_url": "https://qznovelvod.com/360.mp4", "encrypt_info": {"encrypt": false}},
                {"codec_type": "bytevc1", "quality_desc": "720p", "vwidth": 1280, "vheight": 720, "bitrate": 542105, "main_url": "https://qznovelvod.com/720-low.mp4", "encrypt_info": {"encrypt": false}},
                {"codec_type": "bytevc1", "quality_desc": "1080p", "vwidth": 1280, "vheight": 720, "bitrate": 683925, "main_url": "https://qznovelvod.com/1080-high.mp4", "encrypt_info": {"encrypt": false}}
            ]
        });
        let auto = parse_app_play_model(
            Some(&info),
            "1",
            &AppParseOptions::default(),
            true,
            true,
            0.0,
        )
        .unwrap();
        assert_eq!(auto["url"], "https://qznovelvod.com/1080-high.mp4");
        let variants = auto["variants"].as_array().unwrap();
        assert!(variants.iter().all(|v| v["width"]
            .as_i64()
            .unwrap_or(0)
            .min(v["height"].as_i64().unwrap_or(0))
            == 720));
        let lower = parse_app_play_model(
            Some(&info),
            "1",
            &AppParseOptions {
                quality: Some("1080p".into()),
                allow_lower_quality: true,
                ..Default::default()
            },
            true,
            true,
            0.0,
        )
        .unwrap();
        assert_eq!(lower["url"], "https://qznovelvod.com/1080-high.mp4");
        let variants = lower["variants"].as_array().unwrap();
        assert!(variants.iter().all(|v| v["width"]
            .as_i64()
            .unwrap_or(0)
            .min(v["height"].as_i64().unwrap_or(0))
            == 720));
    }

    #[test]
    fn rejects_private_media_and_reports_missing_encryption_and_quality_errors() {
        let info = json!({
            "video_id": "v",
            "video_duration": 60,
            "video_list": [
                {"codec_type": "h264", "quality_desc": "720p", "vwidth": 720, "vheight": 1280,
                    "main_url": "http://127.0.0.1/video.mp4", "encrypt_info": {"encrypt": false}}
            ]
        });
        let err = parse_app_play_model(
            Some(&info),
            "1",
            &AppParseOptions::default(),
            true,
            true,
            0.0,
        )
        .unwrap_err();
        assert_eq!(err.code, "SECURITY_BLOCKED");
        assert_eq!(err.message, "App 片源返回了不受支持的服务地址");

        let missing = json!({
            "video_id": "v",
            "video_duration": 60,
            "video_list": [
                {"codec_type": "h264", "quality_desc": "720p", "vwidth": 720, "vheight": 1280,
                    "main_url": "https://qznovelvod.com/720.mp4", "encrypt_info": {}}
            ]
        });
        let err = parse_app_play_model(
            Some(&missing),
            "1",
            &AppParseOptions::default(),
            true,
            true,
            0.0,
        )
        .unwrap_err();
        assert!(err.incomplete_encryption_metadata);
        assert_eq!(err.minimum_pixels, 720.0);
        assert_eq!(err.message, "本集片源地址或密钥无法解析");

        let strict = parse_app_play_model(
            Some(&missing),
            "1",
            &AppParseOptions {
                quality: Some("1080p".into()),
                ..Default::default()
            },
            true,
            false,
            0.0,
        )
        .unwrap_err();
        assert_eq!(strict.code, "QUALITY_UNAVAILABLE");
        assert_eq!(strict.quality.as_deref(), Some("1080p"));
        assert!(strict.message.contains("未降级"));

        let vc2_only = json!({
            "video_id": "",
            "video_duration": 60,
            "video_list": [
                {"codec_type": "bytevc2", "quality_desc": "720p", "vwidth": 1280, "vheight": 720,
                    "main_url": "https://qznovelvod.com/720-vc2.mp4", "encrypt_info": {"encrypt": false}}
            ]
        });
        let err = parse_app_play_model(
            Some(&vc2_only),
            "1",
            &AppParseOptions::default(),
            true,
            true,
            0.0,
        )
        .unwrap_err();
        assert_eq!(err.code, "NO_COMPATIBLE_SOURCE");
        assert!(err.message.contains("ByteVC2"));
        assert!(
            parse_app_play_model(None, "1", &AppParseOptions::default(), true, true, 0.0)
                .unwrap_err()
                .message
                .contains("未返回本集片源模型")
        );
    }

    #[test]
    fn decrypts_spade_url_with_known_header_and_checks_domains() {
        // Invalid header must be rejected deterministically.
        let bogus = base64::engine::general_purpose::STANDARD.encode([0u8; 20]);
        assert!(decrypt_spade_url(&bogus, b"seed")
            .unwrap_err()
            .contains("header"));
        assert!(checked_url("https://qznovelvod.com/a.mp4", &["qznovelvod.com"]).is_ok());
        assert_eq!(
            checked_url("https://evil.example/a.mp4", &["qznovelvod.com"])
                .unwrap_err()
                .code,
            "SECURITY_BLOCKED"
        );
        assert!(checked_url("https://u:p@qznovelvod.com/a.mp4", &["qznovelvod.com"]).is_err());
        assert!(checked_url("http://qznovelvod.com/a.mp4", &["qznovelvod.com"]).is_err());
        assert!(derive_content_key("AA").is_err());
        let _ = sha256_hex(b"test");
    }
}
