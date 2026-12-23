//! Folder/file naming compatible with `main.js` `sanitizeFolderName`/`renderName`.

use regex::Regex;
use std::sync::OnceLock;

fn invalid_chars_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"[<>:"/\\|?*\x00-\x1f]"#).unwrap())
}

fn trailing_dots_spaces_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[. ]+$").unwrap())
}

fn reserved_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\..*)?$").unwrap())
}

fn word_token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([A-Za-z]+(?:_[A-Za-z]+)*)").unwrap())
}

fn whitespace_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").unwrap())
}

fn zh_var_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"剧名|集数|标题").unwrap())
}

pub fn sanitize_folder_name(name: &str) -> String {
    let cleaned = invalid_chars_re().replace_all(name, "").to_string();
    let trimmed_start = cleaned.trim_start_matches(' ');
    let truncated: String = trimmed_start.chars().take(80).collect();
    let mut cleaned = trailing_dots_spaces_re()
        .replace(&truncated, "")
        .to_string();
    if reserved_name_re().is_match(&cleaned) {
        let prefixed = format!("_{cleaned}");
        cleaned = trailing_dots_spaces_re().replace(&prefixed, "").to_string();
    }
    cleaned
}

fn pad3(value: i64) -> String {
    if value < 0 {
        format!("{value:03}")
    } else {
        format!("{value:03}")
    }
}

pub fn render_name(
    format: &str,
    series_title: &str,
    vid_index: i64,
    ep_title: &str,
) -> Option<String> {
    let fmt = format.trim();
    if fmt.is_empty() {
        return None;
    }
    let series = series_title.trim();
    let episode = ep_title.trim();
    let vid = pad3(vid_index);
    let mut name = zh_var_re()
        .replace_all(fmt, |caps: &regex::Captures| match &caps[0] {
            "剧名" => "series_title".to_string(),
            "集数" => "vid_index".to_string(),
            "标题" => "ep_title".to_string(),
            other => other.to_string(),
        })
        .to_string();
    name = word_token_re()
        .replace_all(&name, |caps: &regex::Captures| {
            let token = &caps[1];
            match token {
                "series_title" => series.to_string(),
                "vid_index" => vid.clone(),
                "ep_title" => episode.to_string(),
                _ => token.to_string(),
            }
        })
        .to_string();
    name = invalid_chars_re().replace_all(&name, "_").to_string();
    name = whitespace_re().replace_all(&name, " ").into_owned();
    let trimmed = name.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_folder_names_and_reserved_windows_names() {
        assert_eq!(sanitize_folder_name("  短剧:第1集?"), "短剧第1集");
        assert_eq!(sanitize_folder_name("name. . "), "name");
        assert_eq!(sanitize_folder_name("CON"), "_CON");
        assert_eq!(sanitize_folder_name("nul.txt"), "_nul.txt");
        assert_eq!(sanitize_folder_name(""), "");
        let long = "剧".repeat(100);
        assert_eq!(sanitize_folder_name(&long).chars().count(), 80);
    }

    #[test]
    fn renders_chinese_and_english_name_templates() {
        assert_eq!(
            render_name("剧名 集数", "逆袭 短剧", 5, "标题剧").as_deref(),
            Some("逆袭 短剧 005")
        );
        assert_eq!(
            render_name("剧名_第N集", "测试", 3, "").as_deref(),
            Some("测试_第N集")
        );
        assert_eq!(
            render_name("series_title-vid_index-ep_title", "Show", 12, "Ep A").as_deref(),
            Some("Show-012-Ep A")
        );
        assert_eq!(
            render_name("{unknown} 剧名", "X", 1, "").map(|s| s.contains("剧名")),
            Some(false)
        );
        assert_eq!(
            render_name("剧名:集数?", "A/B", 2, "").as_deref(),
            Some("A_B_002_")
        );
        assert_eq!(render_name("   ", "A", 1, ""), None);
    }
}
