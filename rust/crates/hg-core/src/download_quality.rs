//! Download quality options compatible with `src/native/download-quality.js`.

pub const DOWNLOAD_QUALITY_OPTIONS: [&str; 5] = ["auto", "1080p", "720p", "540p", "360p"];

pub fn normalize_download_quality(value: Option<&str>) -> Result<&'static str, String> {
    let raw = value.unwrap_or("auto");
    DOWNLOAD_QUALITY_OPTIONS
        .iter()
        .copied()
        .find(|option| *option == raw)
        .ok_or_else(|| "清晰度无效，请选择自动、1080p、720p、540p 或 360p".to_string())
}

pub fn meets_download_quality(
    width: Option<f64>,
    height: Option<f64>,
    quality: &str,
) -> Result<bool, String> {
    let normalized = normalize_download_quality(Some(quality))?;
    if normalized == "auto" {
        return Ok(true);
    }
    let width = width.unwrap_or(f64::NAN);
    let height = height.unwrap_or(f64::NAN);
    let valid = width.is_finite() && width > 0.0 && height.is_finite() && height > 0.0;
    if !valid {
        return Ok(false);
    }
    let required: f64 = normalized
        .trim_end_matches(|c: char| !c.is_ascii_digit())
        .parse()
        .unwrap_or(0.0);
    Ok(width.min(height) >= required)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_known_quality_values() {
        assert_eq!(normalize_download_quality(None).unwrap(), "auto");
        assert_eq!(normalize_download_quality(Some("1080p")).unwrap(), "1080p");
        assert!(normalize_download_quality(Some("compat")).is_err());
        assert!(normalize_download_quality(Some("4k"))
            .unwrap_err()
            .contains("清晰度无效"));
    }

    #[test]
    fn compares_short_side_against_requested_tier() {
        assert!(meets_download_quality(None, None, "auto").unwrap());
        assert!(meets_download_quality(Some(1920.0), Some(1080.0), "1080p").unwrap());
        assert!(!meets_download_quality(Some(1280.0), Some(720.0), "1080p").unwrap());
        assert!(meets_download_quality(Some(720.0), Some(1280.0), "720p").unwrap());
        assert!(!meets_download_quality(Some(0.0), Some(720.0), "540p").unwrap());
    }
}
