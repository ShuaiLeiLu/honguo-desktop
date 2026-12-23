//! Software update version comparison compatible with `src/native/app-update.js`.

use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

pub const RELEASES_URL: &str = "https://github.com/ShuaiLeiLu/honguo-desktop/releases";
pub const DOWNLOAD_PAGE_URL: &str = "https://jaoktom.cv/";

fn version_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^v?(\d+)\.(\d+)(?:\.(\d+))?$").unwrap())
}

fn display_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(\d+\.\d+)\.0$").unwrap())
}

pub fn version_parts(value: &str) -> Option<[u64; 3]> {
    let caps = version_re().captures(value)?;
    let major: u64 = caps[1].parse().ok()?;
    let minor: u64 = caps[2].parse().ok()?;
    let patch: u64 = caps
        .get(3)
        .map(|m| m.as_str())
        .unwrap_or("0")
        .parse()
        .ok()?;
    Some([major, minor, patch])
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableRelease {
    pub version: String,
    pub url: String,
}

pub fn available_release(data: Option<&Value>, current_version: &str) -> Option<AvailableRelease> {
    let data = data?.as_object()?;
    if data.get("draft").and_then(Value::as_bool) == Some(true)
        || data.get("prerelease").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let tag = data.get("tag_name").and_then(Value::as_str)?;
    let next = version_parts(tag)?;
    let current = version_parts(current_version)?;
    let difference = next.iter().zip(current.iter()).position(|(a, b)| a != b)?;
    if next[difference] < current[difference] {
        return None;
    }
    let stripped = tag.strip_prefix('v').unwrap_or(tag);
    let version = display_re().replace(stripped, "$1").to_string();
    let encoded = percent_encode(tag);
    Some(AvailableRelease {
        version,
        url: format!("{RELEASES_URL}/tag/{encoded}"),
    })
}

fn percent_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric()
            || matches!(ch, '-' | '_' | '.' | '!' | '~' | '*' | '\'' | '(' | ')')
        {
            out.push(ch);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compares_versions_and_rejects_drafts_or_older() {
        let release = json!({"draft": false, "prerelease": false, "tag_name": "v10.1.0"});
        let available = available_release(Some(&release), "10.0.3").unwrap();
        assert_eq!(available.version, "10.1");
        assert_eq!(
            available.url,
            "https://github.com/ShuaiLeiLu/honguo-desktop/releases/tag/v10.1.0"
        );
        assert_eq!(DOWNLOAD_PAGE_URL, "https://jaoktom.cv/");
        assert!(available_release(Some(&release), "10.1.0").is_none());
        assert!(available_release(Some(&release), "10.2.0").is_none());
        assert!(available_release(
            Some(&json!({"draft": true, "tag_name": "v10.9.0"})),
            "10.0.3"
        )
        .is_none());
        assert!(available_release(
            Some(&json!({"prerelease": true, "tag_name": "v10.9.0"})),
            "10.0.3"
        )
        .is_none());
        assert!(available_release(None, "10.0.3").is_none());
        assert_eq!(version_parts("v1.2.3"), Some([1, 2, 3]));
        assert_eq!(version_parts("bad"), None);
    }
}
