//! Cover URL normalization compatible with `src/native/cover-url.js`.

use regex::Regex;
use std::sync::OnceLock;
use url::Url;

fn known_host_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(^|\.)(fqnovelpic\.com|byteimg\.com)$").unwrap())
}

fn signed_reading_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)-reading-sign\.fqnovelpic\.com$").unwrap())
}

fn private_host_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(^|\.)(localhost|local|internal|lan|home)$").unwrap())
}

pub fn is_public_image_url(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    let host = url
        .host_str()
        .unwrap_or("")
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_lowercase();
    if host.is_empty() || host == "localhost" || private_host_re().is_match(&host) {
        return false;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                let [a, b, c, _] = v4.octets();
                !(a == 0
                    || a == 10
                    || a == 127
                    || a >= 224
                    || (a == 169 && b == 254)
                    || (a == 172 && (16..=31).contains(&b))
                    || (a == 192 && b == 168)
                    || (a == 192 && b == 0 && (c == 0 || c == 2))
                    || (a == 100 && (64..=127).contains(&b))
                    || (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
                    || (a == 203 && b == 0 && c == 113))
            }
            std::net::IpAddr::V6(v6) => {
                let first = v6.segments()[0];
                // Public IPv6 (global unicast) only; blocks loopback/ULA/link-local/mapped private.
                !(v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || (first & 0xfe00) == 0xfc00
                    || (first & 0xffc0) == 0xfe80
                    || (first & 0xff00) == 0xff00)
            }
        };
    }
    host.contains('.')
}

pub fn normalize_cover_url(value: &str) -> String {
    let raw = value.trim();
    if raw.is_empty() {
        return String::new();
    }
    let text = if let Some(rest) = raw.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        raw.to_string()
    };
    let lower = text.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return String::new();
    }
    let Ok(mut url) = Url::parse(&text) else {
        return String::new();
    };
    let _ = url.set_username("");
    let _ = url.set_password(None);
    let safe = url.to_string();
    if !is_public_image_url(&url) {
        return String::new();
    }
    let is_heic = url.path().to_ascii_lowercase().ends_with(".heic");
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    let is_known_host = known_host_re().is_match(&host);
    let path = url.path();
    let is_novel_pic = is_known_host && path.starts_with("/novel-pic/") && path.contains('~');
    let is_signed_reading_host = signed_reading_re().is_match(&host);
    if is_novel_pic && (is_heic || is_signed_reading_host) {
        let prefix = path.split('~').next().unwrap_or(path);
        return format!("https://p3-novel.byteimg.com{prefix}~tplv-shrink:640:0.image");
    }
    if is_heic {
        return String::new();
    }
    safe
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_signed_and_protocol_relative_novel_pic_urls() {
        assert_eq!(
            normalize_cover_url("https://p3-reading-sign.fqnovelpic.com/novel-pic/abc123~tplv-81nmtwyey9-superreso-aifit:400:0.heic?lk3s=1&x-expires=1700000000"),
            "https://p3-novel.byteimg.com/novel-pic/abc123~tplv-shrink:640:0.image"
        );
        assert_eq!(
            normalize_cover_url("https://p9-reading-sign.fqnovelpic.com/novel-pic/xyz789~tplv-shrink:640:0.jpeg?x-expires=1700000000&x-signature=deadbeef"),
            "https://p3-novel.byteimg.com/novel-pic/xyz789~tplv-shrink:640:0.image"
        );
        assert_eq!(
            normalize_cover_url("//p3-novel.byteimg.com/novel-pic/proto~tplv-resize:300:0.heic"),
            "https://p3-novel.byteimg.com/novel-pic/proto~tplv-shrink:640:0.image"
        );
    }

    #[test]
    fn drops_unknown_heic_and_private_urls_and_keeps_public_images() {
        assert_eq!(normalize_cover_url("https://img.example/a.heic?x=1"), "");
        assert_eq!(
            normalize_cover_url(
                "https://p3-novel.byteimg.com/novel-pic/ok~tplv-shrink:640:0.image"
            ),
            "https://p3-novel.byteimg.com/novel-pic/ok~tplv-shrink:640:0.image"
        );
        assert_eq!(
            normalize_cover_url("https://cdn.example.com/poster.jpg"),
            "https://cdn.example.com/poster.jpg"
        );
        assert_eq!(normalize_cover_url("javascript:alert(1)"), "");
        assert_eq!(normalize_cover_url("http://127.0.0.1/private.jpg"), "");
        assert_eq!(normalize_cover_url("http://192.168.1.2/private.jpg"), "");
        assert_eq!(normalize_cover_url("http://[::1]/private.jpg"), "");
        assert_eq!(normalize_cover_url(""), "");
    }
}
