//! Desktop UX pure logic compatible with `src/native/desktop-ux.js`.

use crate::boss_key::normalize_boss_key;
use crate::window_layout::{js_round, Bounds, WorkArea};
use base64::Engine;
use chrono::Local;
use std::fs;
use std::path::{Path, PathBuf};

pub const MIN_OPACITY: f64 = 0.25;
pub const MAX_OPACITY: f64 = 1.0;
pub const MAX_SCREENSHOT_BYTES: usize = 16 * 1024 * 1024;
pub const DEFAULT_PASSTHROUGH_KEY: &str = "CommandOrControl+Shift+T";

pub fn normalize_passthrough_key(
    accelerator: Option<&str>,
    platform: &str,
) -> Result<String, String> {
    let cleaned = accelerator.unwrap_or("").trim();
    if cleaned.is_empty() {
        return Ok(String::new());
    }
    if cleaned.len() > 64 {
        return Err("快捷键格式无效".to_string());
    }
    let validated = normalize_boss_key(true, cleaned, platform)?.accelerator;
    let parts: Vec<&str> = cleaned
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    let uses_command_or_control = parts
        .iter()
        .take(parts.len().saturating_sub(1))
        .any(|part| {
            matches!(
                part.to_ascii_lowercase().as_str(),
                "commandorcontrol" | "cmdorctrl"
            )
        });
    if !uses_command_or_control {
        return Ok(validated);
    }
    let platform_mod = if platform == "darwin" {
        "Command"
    } else {
        "Control"
    };
    let validated_parts: Vec<&str> = validated.split('+').collect();
    let mapped: Vec<String> = validated_parts
        .iter()
        .enumerate()
        .map(|(idx, part)| {
            if idx < validated_parts.len().saturating_sub(1) && *part == platform_mod {
                "CommandOrControl".to_string()
            } else {
                (*part).to_string()
            }
        })
        .collect();
    Ok(mapped.join("+"))
}

pub fn clamp_opacity(value: f64) -> f64 {
    if !value.is_finite() {
        return MAX_OPACITY;
    }
    let quantized = js_round(value * 100.0) / 100.0;
    quantized.clamp(MIN_OPACITY, MAX_OPACITY)
}

pub fn sanitize_filename_part(value: Option<&str>, fallback: &str) -> String {
    let raw = value.unwrap_or("");
    let mut cleaned = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || (ch as u32) <= 0x1f
        {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed: String = collapsed.chars().take(60).collect();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed
    }
}

pub fn compute_portrait_fit_bounds(
    current_bounds: Option<Bounds>,
    work_area: Option<WorkArea>,
    video_width: f64,
    video_height: f64,
) -> Result<Bounds, String> {
    if !video_width.is_finite()
        || !video_height.is_finite()
        || video_width <= 0.0
        || video_height <= 0.0
    {
        return Err("视频画面尺寸尚未就绪，请开始播放后再试".to_string());
    }
    let area = work_area.unwrap_or(WorkArea {
        x: 0,
        y: 0,
        width: 1280,
        height: 800,
    });
    let area = WorkArea {
        x: area.x,
        y: area.y,
        width: area.width.max(480),
        height: area.height.max(560),
    };
    let ratio = video_width / video_height;
    let max_height = (area.height as f64 * 0.88).floor().max(560.0);
    let max_width = (area.width as f64 * 0.88).floor().max(360.0);
    let chrome_height = 56.0;
    let current = current_bounds.unwrap_or(Bounds {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    });
    let preferred_height = max_height.min(
        (if current.height > 0 {
            current.height as f64
        } else {
            max_height
        })
        .max(600.0),
    );
    let mut video_h = (preferred_height - chrome_height).max(360.0);
    let mut width = js_round(video_h * ratio);
    if width > max_width {
        width = max_width;
        video_h = js_round(width / ratio);
    }
    let min_w: f64 = if ratio < 0.85 { 420.0_f64 } else { 520.0_f64 };
    width = min_w.max(width.min(max_width));
    let height = 560.0_f64.max(max_height.min(video_h + chrome_height));

    let width_i = width.round() as i64;
    let height_i = height.round() as i64;
    let cx = match current_bounds {
        Some(cb) => {
            let cw = if cb.width != 0 { cb.width } else { width_i };
            cb.x as f64 + js_round(cw as f64 / 2.0)
        }
        None => area.x as f64 + js_round(area.width as f64 / 2.0),
    };
    let cy = match current_bounds {
        Some(cb) => {
            let ch = if cb.height != 0 { cb.height } else { height_i };
            cb.y as f64 + js_round(ch as f64 / 2.0)
        }
        None => area.y as f64 + js_round(area.height as f64 / 2.0),
    };
    let x = (area.x as f64)
        .max((area.x + area.width - width_i) as f64)
        .min(cx - js_round(width_i as f64 / 2.0));
    let y = (area.y as f64)
        .max((area.y + area.height - height_i) as f64)
        .min(cy - js_round(height_i as f64 / 2.0));
    Ok(Bounds {
        x: x.round() as i64,
        y: y.round() as i64,
        width: width_i,
        height: height_i,
    })
}

pub fn parse_png_data_url(data_url: &str) -> Result<Vec<u8>, String> {
    let trimmed = data_url.trim();
    if trimmed.len() > (MAX_SCREENSHOT_BYTES as f64 * 1.4).ceil() as usize + 64 {
        return Err("截图大小超出限制".to_string());
    }
    let Some(encoded) = trimmed.strip_prefix("data:image/png;base64,") else {
        return Err("仅支持 PNG 格式截图".to_string());
    };
    if !encoded.chars().all(|ch| {
        ch.is_ascii_alphanumeric() || matches!(ch, '+' | '/' | '=' | '\r' | '\n' | ' ' | '\t')
    }) {
        return Err("仅支持 PNG 格式截图".to_string());
    }
    let compact: String = encoded.chars().filter(|ch| !ch.is_whitespace()).collect();
    let raw = base64::engine::general_purpose::STANDARD
        .decode(compact)
        .map_err(|_| "仅支持 PNG 格式截图".to_string())?;
    if raw.is_empty() || raw.len() > MAX_SCREENSHOT_BYTES {
        return Err("截图大小超出限制".to_string());
    }
    if raw.len() < 8 || raw[..8] != [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a] {
        return Err("截图内容不是有效的 PNG 图片".to_string());
    }
    Ok(raw)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenshotSaved {
    pub file_path: PathBuf,
    pub file_name: String,
}

pub fn save_video_screenshot(
    base_dir: &Path,
    data_url: &str,
    series_title: &str,
    vid_index: f64,
    sequence: u32,
) -> Result<ScreenshotSaved, String> {
    let raw = parse_png_data_url(data_url)?;
    if base_dir.as_os_str().is_empty() {
        return Err("无法定位本机图片保存目录".to_string());
    }
    let dir = base_dir.join("红果短剧截图");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let now = Local::now();
    let seq = sequence % 1000;
    let stamp = if seq == 0 {
        format!(
            "{}-{:03}",
            now.format("%Y%m%d-%H%M%S"),
            now.timestamp_subsec_millis()
        )
    } else {
        format!(
            "{}-{:03}-{}",
            now.format("%Y%m%d-%H%M%S"),
            now.timestamp_subsec_millis(),
            seq
        )
    };
    let title_part = sanitize_filename_part(Some(series_title), "红果短剧");
    let ep_part = if vid_index > 0.0 {
        format!("-第{}集", vid_index.floor() as i64)
    } else {
        String::new()
    };
    let file_name = format!("{title_part}{ep_part}-{stamp}.png");
    let file_path = dir.join(&file_name);
    fs::write(&file_path, raw).map_err(|e| e.to_string())?;
    Ok(ScreenshotSaved {
        file_path,
        file_name,
    })
}

/// Pure state machine shared by the desktop bridge and tests.
#[derive(Debug, Clone)]
pub struct DesktopState {
    pub opacity: f64,
    pub passthrough: bool,
    pub passthrough_key: String,
    pub passthrough_shortcut_registered: bool,
    pub keep_awake: bool,
    pub portrait_fitted: bool,
    pub pre_fit_bounds: Option<Bounds>,
    pub pre_fit_layout: String,
    pub screenshot_seq: u32,
}

impl Default for DesktopState {
    fn default() -> Self {
        Self {
            opacity: MAX_OPACITY,
            passthrough: false,
            passthrough_key: DEFAULT_PASSTHROUGH_KEY.to_string(),
            passthrough_shortcut_registered: false,
            keep_awake: false,
            portrait_fitted: false,
            pre_fit_bounds: None,
            pre_fit_layout: "landscape".to_string(),
            screenshot_seq: 0,
        }
    }
}

impl DesktopState {
    pub fn set_opacity(&mut self, value: f64) -> f64 {
        self.opacity = clamp_opacity(value);
        self.opacity
    }

    pub fn set_keep_awake(&mut self, enabled: bool) -> bool {
        self.keep_awake = enabled;
        self.keep_awake
    }

    pub fn next_screenshot_sequence(&mut self) -> u32 {
        self.screenshot_seq = (self.screenshot_seq + 1) % 1000;
        self.screenshot_seq
    }

    pub fn mark_portrait_fitted(&mut self, bounds: Bounds, layout: String) {
        self.pre_fit_bounds = Some(bounds);
        self.pre_fit_layout = layout;
        self.portrait_fitted = true;
    }

    pub fn restore_portrait(&mut self) -> Option<(Bounds, String)> {
        let previous = self.pre_fit_bounds.take()?;
        let layout = std::mem::take(&mut self.pre_fit_layout);
        self.portrait_fitted = false;
        Some((previous, layout))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";

    #[test]
    fn clamps_opacity_and_normalizes_passthrough_keys() {
        assert_eq!(clamp_opacity(0.1), 0.25);
        assert_eq!(clamp_opacity(0.666), 0.67);
        assert_eq!(clamp_opacity(1.5), 1.0);
        assert_eq!(clamp_opacity(f64::NAN), 1.0);
        assert_eq!(
            normalize_passthrough_key(Some("CommandOrControl+Shift+T"), "win32").unwrap(),
            "CommandOrControl+Shift+T"
        );
        assert_eq!(
            normalize_passthrough_key(Some("commandorcontrol+alt+p"), "darwin").unwrap(),
            "CommandOrControl+Alt+P"
        );
        assert_eq!(
            normalize_passthrough_key(Some("Alt+Shift+P"), "linux").unwrap(),
            "Alt+Shift+P"
        );
        assert!(normalize_passthrough_key(Some("T"), "linux").is_err());
        assert!(normalize_passthrough_key(Some("Space"), "linux").is_err());
        assert_eq!(normalize_passthrough_key(Some(""), "linux").unwrap(), "");
    }

    #[test]
    fn computes_centered_portrait_bounds_and_validates_dimensions() {
        let bounds = compute_portrait_fit_bounds(
            Some(Bounds {
                x: 100,
                y: 100,
                width: 1200,
                height: 800,
            }),
            Some(WorkArea {
                x: 0,
                y: 0,
                width: 1440,
                height: 900,
            }),
            720.0,
            1280.0,
        )
        .unwrap();
        assert!((360..=600).contains(&bounds.width));
        assert!((520..=900).contains(&bounds.height));
        assert!(bounds.x >= 0 && bounds.y >= 0);
        assert!(compute_portrait_fit_bounds(None, None, 0.0, 1280.0).is_err());
    }

    #[test]
    fn validates_png_data_url_and_saves_unique_screenshots() {
        let url = format!("data:image/png;base64,{SAMPLE_PNG}");
        let buf = parse_png_data_url(&url).unwrap();
        assert_eq!(buf[0], 0x89);
        assert_eq!(buf[1], 0x50);
        assert!(parse_png_data_url("data:image/jpeg;base64,AAAA")
            .unwrap_err()
            .contains("仅支持 PNG"));
        assert!(parse_png_data_url("data:image/png;base64,SGVsbG8gd29ybGQ=")
            .unwrap_err()
            .contains("有效的 PNG"));

        let dir = std::env::temp_dir().join(format!("hg-core-shot-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let first = save_video_screenshot(&dir, &url, "测试/短剧:01", 5.0, 1).unwrap();
        let second = save_video_screenshot(&dir, &url, "测试/短剧:01", 5.0, 2).unwrap();
        assert_ne!(first.file_name, second.file_name);
        assert!(first.file_name.contains("第5集"));
        assert!(first.file_path.exists());
        assert!(second.file_path.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitizes_filename_parts_and_respects_fallback() {
        assert_eq!(
            sanitize_filename_part(Some("  测/试:短剧 "), "fallback"),
            "测 试 短剧"
        );
        assert_eq!(sanitize_filename_part(Some("/:*?"), "红果短剧"), "红果短剧");
        assert_eq!(sanitize_filename_part(Some(""), "红果短剧"), "红果短剧");
    }
}
