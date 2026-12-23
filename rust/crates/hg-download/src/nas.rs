//! NAS export identity, filename, NFO parsing and index helpers compatible with
//! `src/native/nas-export.js`.

use crate::merge_runner::publish_merged_output;
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub const NAS_INDEX: &str = ".hongguo-nas.json";
pub const NAS_IDENTITY_LIMIT: usize = 256 * 1024;

pub fn directory_identity(directory: &Path) -> Result<(String, String, String), String> {
    let meta = fs::symlink_metadata(directory)
        .map_err(|_| "NAS 目录不可用，请重新挂载共享文件夹后重试".to_string())?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err("NAS 目录不能是符号链接或普通文件".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let birth = meta
            .created()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos().to_string())
            .unwrap_or_default();
        Ok((meta.dev().to_string(), meta.ino().to_string(), birth))
    }
    #[cfg(not(unix))]
    {
        _ = meta;
        Ok((
            String::new(),
            directory.to_string_lossy().to_string(),
            String::new(),
        ))
    }
}

pub fn directory_identity_current(
    directory: &Path,
    identity: Option<&(String, String, String)>,
) -> bool {
    let Some(identity) = identity else {
        return true;
    };
    match directory_identity(directory) {
        Ok(current) => &current == identity,
        Err(_) => false,
    }
}

pub fn xml_escape(value: &str) -> String {
    let cleaned = Regex::new(r"[\u{0000}-\u{0008}\u{000b}\u{000c}\u{000e}-\u{001f}]")
        .unwrap()
        .replace_all(value, "");
    cleaned
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub fn nas_identity(
    value: Option<&Value>,
    label: &str,
    max_length: usize,
) -> Result<String, String> {
    let text = match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
    };
    if text.is_empty()
        || text.chars().count() > max_length
        || text.trim() != text
        || Regex::new(r"[\u{0000}-\u{001f}\u{007f}]")
            .unwrap()
            .is_match(&text)
    {
        return Err(format!("NAS 分集{label}无效"));
    }
    Ok(text)
}

pub fn episode_identity(episode: &Value, series_id: &str) -> Result<(i64, String), String> {
    let target = nas_identity(Some(&Value::String(series_id.to_string())), "剧号", 256)?;
    if let Some(sid) = episode.get("series_id").filter(|v| !v.is_null()) {
        let sid_text = match sid {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        };
        if sid_text != target {
            return Err("NAS 剧集身份不匹配".into());
        }
    }
    let index = episode.get("vid_index").and_then(|v| match v {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    });
    let Some(index) = index.filter(|i| *i >= 1) else {
        return Err("NAS 分集编号无效".into());
    };
    let vid = nas_identity(episode.get("vid"), "身份", 512)?;
    Ok((index, vid))
}

pub fn nas_episode_filename(title: &str, season: i64, vid_index: i64) -> Result<String, String> {
    if vid_index < 1
        || season < 1
        || title.is_empty()
        || title
            != Path::new(title)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
    {
        return Err("NAS 分集信息无效".into());
    }
    Ok(format!("{title} S{season:02}E{vid_index:03}.mp4"))
}

pub fn image_extension(buffer: &[u8]) -> Result<&'static str, String> {
    if buffer.len() >= 3 && buffer[..3] == [0xff, 0xd8, 0xff] {
        return Ok("jpg");
    }
    if buffer.len() >= 8 && buffer[..8] == [137, 80, 78, 71, 13, 10, 26, 10] {
        return Ok("png");
    }
    if buffer.len() >= 12 && &buffer[..4] == b"RIFF" && &buffer[8..12] == b"WEBP" {
        return Ok("webp");
    }
    Err("来源未提供可用的 JPEG、PNG 或 WebP 封面".into())
}

pub fn has_hongguo_identity(value: &str, id: &str) -> bool {
    let no_comments = Regex::new(r"(?s)<!--[\s\S]*?-->")
        .unwrap()
        .replace_all(value, "");
    let re = Regex::new(r"(?is)<uniqueid\b([^>]*)>([\s\S]*?)</uniqueid\s*>").unwrap();
    let ids: Vec<String> = re
        .captures_iter(&no_comments)
        .filter(|c| {
            Regex::new(r#"(?i)\btype\s*=\s*(?:"hongguo"|'hongguo')"#)
                .unwrap()
                .is_match(&c[1])
        })
        .map(|c| c[2].trim().to_string())
        .collect();
    ids.len() == 1 && ids[0] == xml_escape(id)
}

#[derive(Clone, Debug, PartialEq)]
pub struct NasIndex {
    pub version: i64,
    pub series_id: String,
    pub episodes: Vec<(i64, String)>,
}

pub fn read_nas_index(file: &Path, series_id: &str) -> Result<NasIndex, String> {
    let series_id = nas_identity(Some(&Value::String(series_id.to_string())), "剧号", 256)?;
    let meta = match fs::symlink_metadata(file) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(NasIndex {
                version: 1,
                series_id,
                episodes: Vec::new(),
            });
        }
        Err(err) => return Err(err.to_string()),
    };
    if meta.file_type().is_symlink()
        || !meta.file_type().is_file()
        || meta.len() as usize > NAS_IDENTITY_LIMIT
    {
        return Err("NAS 身份索引是链接、过大的文件或无效文件，请检查后重试".into());
    }
    let text =
        fs::read_to_string(file).map_err(|_| "NAS 身份索引损坏，请检查后重试".to_string())?;
    let value: Value =
        serde_json::from_str(&text).map_err(|_| "NAS 身份索引损坏，请检查后重试".to_string())?;
    if value.get("version").and_then(Value::as_i64) != Some(1)
        || value.get("seriesId").and_then(Value::as_str) != Some(series_id.as_str())
        || value
            .get("episodes")
            .and_then(Value::as_array)
            .map(|a| a.len() > 10000 || !a.iter().all(|i| i.is_object()))
            .unwrap_or(true)
    {
        return Err("NAS 身份索引无法确认属于当前剧集，请为本剧选择单独文件夹".into());
    }
    let mut indexes: Vec<(i64, String)> = Vec::new();
    let mut vids: Vec<(String, i64)> = Vec::new();
    for item in value["episodes"].as_array().unwrap() {
        let index = item.get("index").and_then(|v| match v {
            Value::Number(n) => n.as_i64(),
            Value::String(s) => s.trim().parse::<i64>().ok(),
            _ => None,
        });
        let vid = nas_identity(item.get("vid"), "索引身份", 512)?;
        let Some(index) = index.filter(|v| *v >= 1) else {
            return Err("NAS 身份索引包含无效分集编号".into());
        };
        if indexes.iter().any(|(i, v)| *i == index && v != &vid)
            || vids.iter().any(|(v, i)| v == &vid && *i != index)
        {
            return Err("NAS 身份索引包含冲突的分集身份".into());
        }
        indexes.push((index, vid.clone()));
        vids.push((vid, index));
    }
    Ok(NasIndex {
        version: 1,
        series_id,
        episodes: indexes,
    })
}

pub fn write_nas_index(
    file: &Path,
    series_id: &str,
    mut episodes: Vec<(i64, String)>,
) -> Result<(), String> {
    match fs::symlink_metadata(file) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_file() => {
            return Err("NAS 身份索引是链接或无效文件，未写入".into());
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.to_string()),
    }
    episodes.sort_by_key(|(index, _)| *index);
    let list: Vec<(i64, String)> = episodes.into_iter().collect();
    let mut json_text = String::new();
    json_text.push_str("{\n  \"version\": 1,\n  \"seriesId\": ");
    json_text.push_str(&serde_json::to_string(series_id).unwrap_or_else(|_| "\"\"".into()));
    json_text.push_str(",\n  \"episodes\": ");
    if list.is_empty() {
        json_text.push_str("[]");
    } else {
        json_text.push_str("[\n");
        for (i, (index, vid)) in list.iter().enumerate() {
            json_text.push_str("    {\n      \"index\": ");
            json_text.push_str(&index.to_string());
            json_text.push_str(",\n      \"vid\": ");
            json_text.push_str(&serde_json::to_string(vid).unwrap_or_else(|_| "\"\"".into()));
            json_text.push_str("\n    }");
            if i + 1 < list.len() {
                json_text.push(',');
            }
            json_text.push('\n');
        }
        json_text.push_str("  ]");
    }
    json_text.push_str("\n}\n");
    if json_text.len() > NAS_IDENTITY_LIMIT {
        return Err("NAS 身份索引超过 256 KiB，未写入".into());
    }
    let dir = file.parent().unwrap_or_else(|| Path::new("."));
    let mut rng = rand::RngCore::next_u32(&mut rand::thread_rng());
    let temporary = dir.join(format!(".nas-index-{rng:08x}.tmp"));
    let write_result = (|| -> Result<(), String> {
        use std::io::Write;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut f = options.open(&temporary).map_err(|e| e.to_string())?;
        f.write_all(json_text.as_bytes())
            .map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        drop(f);
        fs::rename(&temporary, file).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    write_result
}

pub fn index_status(index: &NasIndex, episode: (i64, String)) -> (bool, bool) {
    let (index_num, vid) = episode;
    let by_index = index.episodes.iter().find(|(i, _)| *i == index_num);
    let by_vid = index.episodes.iter().find(|(_, v)| v == &vid);
    let conflict = by_index.map(|(_, v)| v != &vid).unwrap_or(false)
        || by_vid.map(|(i, _)| *i != index_num).unwrap_or(false);
    let matched = by_index.is_some() || by_vid.is_some();
    (conflict, matched)
}

pub fn write_missing(target: &Path, data: &[u8]) -> Result<(), String> {
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    let temp = dir.join(format!(
        ".nas-{:08x}.tmp",
        rand::RngCore::next_u32(&mut rand::thread_rng())
    ));
    let result = (|| -> Result<(), String> {
        use std::io::Write;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut f = options.open(&temp).map_err(|e| e.to_string())?;
        f.write_all(data).map_err(|e| e.to_string())?;
        drop(f);
        publish_merged_output(&temp, target).map_err(|e| e.to_string())
    })();
    let _ = fs::remove_file(&temp);
    match result {
        Ok(()) => Ok(()),
        Err(_) => {
            let meta = fs::symlink_metadata(target).map_err(|_| "NAS 写入失败".to_string())?;
            if meta.file_type().is_symlink() || !meta.file_type().is_file() || meta.len() == 0 {
                return Err("NAS 中已有无效的同名资料文件，请检查后重试".into());
            }
            Ok(())
        }
    }
}

pub fn build_tvshow_nfo(series: &Value, series_id: &str, description: &str) -> String {
    let title = series
        .get("series_title")
        .and_then(Value::as_str)
        .unwrap_or("");
    let plot = if description.is_empty() {
        String::new()
    } else {
        format!("\n  <plot>{}</plot>", xml_escape(description))
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<tvshow>\n  <title>{}</title>{}\n  <uniqueid type=\"hongguo\" default=\"true\">{}</uniqueid>\n</tvshow>\n",
        xml_escape(title),
        plot,
        xml_escape(series_id)
    )
}

pub fn read_tvshow_identity(directory: &Path, series_id: &str) -> Result<(bool, bool), String> {
    let file = directory.join("tvshow.nfo");
    let meta = match fs::symlink_metadata(&file) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok((false, false)),
        Err(err) => return Err(err.to_string()),
    };
    if meta.file_type().is_symlink()
        || !meta.file_type().is_file()
        || meta.len() as usize > NAS_IDENTITY_LIMIT
    {
        return Err("所选目录的剧集资料是链接、过大的文件或无效文件，请选择其他文件夹".into());
    }
    let text = fs::read_to_string(&file).map_err(|e| e.to_string())?;
    Ok((true, has_hongguo_identity(&text, series_id)))
}

pub fn copy_nas_episode_index(
    destination_directory: &Path,
    series_id: &str,
    episode: (i64, String),
) -> Result<(), String> {
    let file = destination_directory.join(NAS_INDEX);
    let index = read_nas_index(&file, series_id)?;
    let (conflict, matched) = index_status(&index, episode.clone());
    if conflict {
        return Err("NAS 身份索引中的分集身份冲突，未覆盖原有资料".into());
    }
    let mut episodes = index.episodes;
    if !matched {
        episodes.push(episode);
    }
    write_nas_index(&file, series_id, episodes)
}

// ===================== Full NAS export orchestration =====================

use crate::cleanup::{absolute_clean, path_inside};
use hg_core::download_temp::uuid_v4;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

fn identity_to_json(directory: &Path) -> Result<Value, String> {
    let (dev, ino, birth) = directory_identity(directory)?;
    Ok(json!({"dev": dev, "ino": ino, "birthtimeNs": birth}))
}

fn identity_matches_json(directory: &Path, identity: Option<&Value>) -> bool {
    let Some(identity) = identity else {
        return true;
    };
    let Ok((dev, ino, birth)) = directory_identity(directory) else {
        return false;
    };
    identity.get("dev").and_then(Value::as_str) == Some(dev.as_str())
        && identity.get("ino").and_then(Value::as_str) == Some(ino.as_str())
        && identity.get("birthtimeNs").and_then(Value::as_str) == Some(birth.as_str())
}

pub fn nas_directory_identity_current(destination: &Value) -> bool {
    let root = destination
        .get("root")
        .and_then(Value::as_str)
        .unwrap_or("");
    let directory = destination
        .get("directory")
        .and_then(Value::as_str)
        .unwrap_or("");
    identity_matches_json(Path::new(root), destination.get("rootIdentity"))
        && identity_matches_json(Path::new(directory), destination.get("directoryIdentity"))
}

pub fn nas_destination_current(destination: &Value, file: &str) -> bool {
    if !destination.is_object() {
        return false;
    }
    let root = destination
        .get("root")
        .and_then(Value::as_str)
        .unwrap_or("");
    let directory = destination
        .get("directory")
        .and_then(Value::as_str)
        .unwrap_or("");
    if root.is_empty() || directory.is_empty() {
        return false;
    }
    let device = destination
        .get("device")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let ok_meta = |path: &str| -> bool {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return false;
        };
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != device {
                return false;
            }
        }
        fs::canonicalize(path)
            .map(|p| p.display().to_string() == path)
            .unwrap_or(false)
    };
    if !ok_meta(root) || !ok_meta(directory) {
        return false;
    }
    if !nas_directory_identity_current(destination) {
        return false;
    }
    path_inside(directory, file)
}

fn check_root(destination: &Value) -> Result<(), String> {
    let root = destination
        .get("root")
        .and_then(Value::as_str)
        .unwrap_or("");
    let device = destination
        .get("device")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let result = (|| -> Result<(), ()> {
        if !Path::new(root).is_absolute() {
            return Err(());
        }
        let real = fs::canonicalize(root).map_err(|_| ())?;
        if real.display().to_string() != root {
            return Err(());
        }
        let meta = fs::metadata(root).map_err(|_| ())?;
        if !meta.is_dir() {
            return Err(());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != device {
                return Err(());
            }
        }
        if !identity_matches_json(Path::new(root), destination.get("rootIdentity")) {
            return Err(());
        }
        Ok(())
    })();
    result.map_err(|_| "NAS 目录不可用，请重新挂载共享文件夹后重试".to_string())
}

/// `checkNasDirectory`: validates root, target directory and saved identities.
pub fn check_nas_directory_value(destination: &Value) -> Result<PathBuf, String> {
    check_root(destination)?;
    let root = destination
        .get("root")
        .and_then(Value::as_str)
        .unwrap_or("");
    let directory = destination
        .get("directory")
        .and_then(Value::as_str)
        .unwrap_or("");
    let flat = destination
        .get("flat")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let relative = Path::new(directory)
        .strip_prefix(root)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "__invalid__".to_string());
    let relative = if relative == "." {
        String::new()
    } else {
        relative
    };
    if (relative.is_empty() && !flat)
        || relative == ".."
        || relative.starts_with("../")
        || Path::new(&relative).is_absolute()
        || (relative.contains('/')
            && Path::new(&relative)
                .parent()
                .map(|p| p.components().count() > 0)
                .unwrap_or(false))
    {
        return Err("NAS 目标目录无效".into());
    }
    let mut current = PathBuf::from(root);
    let mut segments: Vec<String> = Vec::new();
    if !relative.is_empty() {
        segments.push(relative);
    }
    for segment in segments {
        if segment == ".."
            || segment == "."
            || Path::new(&segment).file_name().and_then(|s| s.to_str()) != Some(segment.as_str())
        {
            return Err("NAS 子目录无效".into());
        }
        current = current.join(&segment);
        match fs::create_dir(&current) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
        let meta = fs::symlink_metadata(&current).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err("NAS 目录不能是符号链接或普通文件".into());
        }
    }
    if absolute_clean(&current) == absolute_clean(Path::new(directory))
        && !identity_matches_json(Path::new(directory), destination.get("directoryIdentity"))
    {
        return Err("NAS 目标目录已变化，请重新挂载后重试".into());
    }
    Ok(current)
}

fn directory_at_value(destination: &Value, name: &str) -> Result<PathBuf, String> {
    check_root(destination)?;
    let root = destination
        .get("root")
        .and_then(Value::as_str)
        .unwrap_or("");
    let directory = destination
        .get("directory")
        .and_then(Value::as_str)
        .unwrap_or("");
    let flat = destination
        .get("flat")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let relative = Path::new(directory)
        .strip_prefix(root)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "__invalid__".to_string());
    let relative = if relative == "." {
        String::new()
    } else {
        relative
    };
    if (relative.is_empty() && !flat)
        || relative == ".."
        || relative.starts_with("../")
        || Path::new(&relative).is_absolute()
        || (!relative.is_empty() && relative.contains('/'))
    {
        return Err("NAS 目标目录无效".into());
    }
    let mut current = PathBuf::from(root);
    let mut segments: Vec<String> = Vec::new();
    if !relative.is_empty() {
        segments.push(relative);
    }
    if !name.is_empty() {
        segments.push(name.to_string());
    }
    for segment in segments {
        if segment == ".."
            || segment == "."
            || Path::new(&segment).file_name().and_then(|s| s.to_str()) != Some(segment.as_str())
        {
            return Err("NAS 子目录无效".into());
        }
        current = current.join(&segment);
        match fs::create_dir(&current) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
        let meta = fs::symlink_metadata(&current).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err("NAS 目录不能是符号链接或普通文件".into());
        }
    }
    if absolute_clean(&current) == absolute_clean(Path::new(directory))
        && !identity_matches_json(Path::new(directory), destination.get("directoryIdentity"))
    {
        return Err("NAS 目标目录已变化，请重新挂载后重试".into());
    }
    Ok(current)
}

fn publish_file_checked(
    target: &Path,
    data: Option<&[u8]>,
    source: Option<&Path>,
) -> Result<(), std::io::Error> {
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    let temporary = dir.join(format!(".nas-{}.tmp", uuid_v4()));
    let result = (|| -> Result<(), std::io::Error> {
        if let Some(source) = source {
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            let mut out = options.open(&temporary)?;
            let mut input = fs::File::open(source)?;
            std::io::copy(&mut input, &mut out)?;
        } else {
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            use std::io::Write;
            let mut out = options.open(&temporary)?;
            out.write_all(data.unwrap_or(&[]))?;
        }
        publish_merged_output(&temporary, target)
    })();
    let _ = fs::remove_file(&temporary);
    result
}

fn write_missing_value(target: &Path, data: &[u8]) -> Result<(), String> {
    match publish_file_checked(target, Some(data), None) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let meta = fs::symlink_metadata(target).map_err(|_| "NAS 写入失败".to_string())?;
            if meta.file_type().is_symlink() || !meta.is_file() || meta.len() == 0 {
                return Err("NAS 中已有无效的同名资料文件，请检查后重试".into());
            }
            Ok(())
        }
        Err(error) => Err(error.to_string()),
    }
}

fn write_tvshow_identity_value(
    directory: &Path,
    series_id: &str,
    data: &[u8],
) -> Result<(), String> {
    let file = directory.join("tvshow.nfo");
    match publish_file_checked(&file, Some(data), None) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.to_string()),
    }
    let (exists, matches) = read_tvshow_identity(directory, series_id)?;
    if !exists || !matches {
        return Err("所选目录已有其他或无法确认归属的剧集资料，请为本剧选择单独的文件夹".into());
    }
    Ok(())
}

fn prepare_lock(directory: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|p| p.into_inner());
    guard
        .entry(directory.to_string())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

fn nas_index_write_lock(file: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|p| p.into_inner());
    guard
        .entry(file.to_string())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

fn read_episode_nfo(file: &Path, episode: &(i64, String)) -> Result<(bool, bool), String> {
    let meta = match fs::symlink_metadata(file) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((false, false)),
        Err(error) => return Err(error.to_string()),
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() as usize > NAS_IDENTITY_LIMIT
    {
        return Ok((true, false));
    }
    let text = fs::read_to_string(file).map_err(|e| e.to_string())?;
    Ok((true, has_hongguo_identity(&text, &episode.1)))
}

fn nas_episode_filename_value(destination: &Value, episode: &Value) -> Result<String, String> {
    let index = episode
        .get("vid_index")
        .and_then(|v| match v {
            Value::Number(n) => n
                .as_i64()
                .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64)),
            Value::String(s) => s.trim().parse::<i64>().ok(),
            _ => None,
        })
        .filter(|v| *v >= 1)
        .ok_or_else(|| "NAS 分集信息无效".to_string())?;
    let season = destination
        .get("season")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let title = destination
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("");
    nas_episode_filename(title, season, index)
}

fn episode_paths_value(destination: &Value, episode: &Value) -> Result<(PathBuf, PathBuf), String> {
    let filename = nas_episode_filename_value(destination, episode)?;
    let flat = destination
        .get("flat")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let season = destination
        .get("season")
        .and_then(Value::as_i64)
        .unwrap_or(1);
    let directory = if flat {
        directory_at_value(destination, "")?
    } else {
        directory_at_value(destination, &format!("Season {:02}", season))?
    };
    let stem = filename.strip_suffix(".mp4").unwrap_or(&filename);
    let stem_path = directory.join(stem);
    Ok((
        PathBuf::from(format!("{}.mp4", stem_path.display())),
        PathBuf::from(format!("{}.nfo", stem_path.display())),
    ))
}

fn sha256_file(file: &Path) -> Result<String, String> {
    let data = fs::read(file).map_err(|e| e.to_string())?;
    let digest = Sha256::digest(&data);
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

fn check_poster_url(value: &str) -> Result<url::Url, String> {
    let Ok(url) = url::Url::parse(value) else {
        return Err("封面地址无效".into());
    };
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("封面地址无效".into());
    }
    Ok(url)
}

/// Guarded poster download (12 MiB / 10s).
pub fn fetch_poster(value: &str) -> Result<Vec<u8>, String> {
    let url = check_poster_url(value)?;
    let request = hg_net::http::HttpRequest::get(url.as_str())
        .header("User-Agent", "Mozilla/5.0")
        .timeout_ms(10000)
        .max_redirects(4)
        .max_bytes(12 * 1024 * 1024);
    let response = hg_sources::web_guard::guarded_media_request(
        &hg_net::http::ProxyMode::System,
        &request,
        false,
    )
    .map_err(|e| e)?;
    if !(200..300).contains(&response.status) {
        return Err(format!("获取封面失败（HTTP {}）", response.status));
    }
    Ok(response.body)
}

fn prepare_once(
    destination: &Value,
    series: &Value,
    metadata_fetcher: &mut dyn FnMut(&str) -> Result<Value, String>,
    poster_fetcher: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<Vec<String>, String> {
    let directory = PathBuf::from(
        destination
            .get("directory")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let series_id = destination
        .get("seriesId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut warnings: Vec<String> = Vec::new();
    let (tv_exists, tv_matches) = read_tvshow_identity(&directory, series_id)?;
    if tv_exists && !tv_matches {
        return Err("所选目录已有其他或无法确认归属的剧集资料，请为本剧选择单独的文件夹".into());
    }
    let _ = read_nas_index(&directory.join(NAS_INDEX), series_id)?;
    let mut metadata = series.clone();
    if Regex::new(r"^\d{6,30}$").unwrap().is_match(series_id) {
        if let Ok(fresh) = metadata_fetcher(series_id) {
            if fresh.get("success").and_then(Value::as_bool) == Some(true) {
                if let (Some(base), Some(extra)) = (metadata.as_object_mut(), fresh.as_object()) {
                    for (k, v) in extra {
                        base.insert(k.clone(), v.clone());
                    }
                }
            }
        }
    }
    let description = metadata
        .get("description")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let plot = if description.is_empty() {
        String::new()
    } else {
        format!("\n  <plot>{}</plot>", xml_escape(&description))
    };
    let series_title = series
        .get("series_title")
        .and_then(Value::as_str)
        .unwrap_or("");
    let nfo = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<tvshow>\n  <title>{}</title>{}\n  <uniqueid type=\"hongguo\" default=\"true\">{}</uniqueid>\n</tvshow>\n",
        xml_escape(series_title),
        plot,
        xml_escape(series_id)
    );
    write_tvshow_identity_value(&directory, series_id, nfo.as_bytes())?;
    if !description.is_empty() {
        write_missing_value(
            &directory.join("简介.txt"),
            format!("{series_title}\n\n{description}\n").as_bytes(),
        )?;
    } else {
        warnings.push("来源暂未提供剧情简介，可再次点击补齐简介与剧集资料".into());
    }
    let poster_result = (|| -> Result<(), String> {
        let mut existing: Vec<bool> = Vec::new();
        for ext in ["jpg", "png", "webp"] {
            match fs::symlink_metadata(directory.join(format!("poster.{ext}"))) {
                Ok(meta) => existing
                    .push(meta.is_file() && !meta.file_type().is_symlink() && meta.len() > 0),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => existing.push(false),
                Err(error) => return Err(error.to_string()),
            }
        }
        if !existing.iter().any(|v| *v) {
            let cover = metadata
                .get("cover")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| series.get("cover").and_then(Value::as_str))
                .unwrap_or("");
            if cover.is_empty() {
                return Err("未提供封面".into());
            }
            let image = poster_fetcher(cover)?;
            let extension = image_extension(&image)?;
            write_missing_value(&directory.join(format!("poster.{extension}")), &image)?;
        }
        Ok(())
    })();
    if poster_result.is_err() {
        warnings.push("封面未能保存，可再次点击补齐".into());
    }
    Ok(warnings)
}

/// `prepareNasExport`. Returns `(destination, warnings)`.
pub fn prepare_nas_export(
    root: &str,
    folder_name: &str,
    series: &Value,
    create_folder: bool,
    metadata_fetcher: &mut dyn FnMut(&str) -> Result<Value, String>,
    poster_fetcher: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<(Value, Vec<String>), String> {
    let control = Regex::new(r"[\u{0000}-\u{001f}\u{007f}]").unwrap();
    if root.is_empty()
        || !Path::new(root).is_absolute()
        || folder_name.is_empty()
        || Path::new(folder_name).file_name().and_then(|s| s.to_str()) != Some(folder_name)
        || folder_name.chars().count() > 255
        || folder_name == "."
        || folder_name == ".."
        || control.is_match(folder_name)
    {
        return Err("NAS 目录或文件夹名称无效".into());
    }
    let real_root = fs::canonicalize(root)
        .map_err(|_| "NAS 目录不可用，请重新挂载共享文件夹后重试".to_string())?;
    let root_str = real_root.display().to_string();
    let root_meta = fs::metadata(&real_root)
        .map_err(|_| "NAS 目录不可用，请重新挂载共享文件夹后重试".to_string())?;
    if !root_meta.is_dir() {
        return Err("NAS 目录不可用，请重新挂载共享文件夹后重试".into());
    }
    let parsed = hg_sources::series_search::season_title(
        series
            .get("series_title")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let series_id = nas_identity(series.get("series_id"), "剧号", 256)?;
    #[cfg(unix)]
    let device = {
        use std::os::unix::fs::MetadataExt;
        root_meta.dev()
    };
    #[cfg(not(unix))]
    let device = 0u64;
    let root_identity = identity_to_json(&real_root)?;
    let directory = if create_folder {
        real_root.join(folder_name)
    } else {
        real_root.clone()
    };
    let title = Regex::new(r"-[a-f0-9]{12}$")
        .unwrap()
        .replace(folder_name, "")
        .to_string();
    let season = if parsed.get("invalid").and_then(Value::as_bool) == Some(true) {
        1
    } else {
        parsed.get("season").and_then(Value::as_i64).unwrap_or(1)
    };
    let mut destination = json!({
        "root": root_str,
        "device": device,
        "rootIdentity": root_identity,
        "directory": directory.display().to_string(),
        "flat": true,
        "seriesId": series_id,
        "title": title,
        "season": season,
    });
    let resolved_directory =
        fs::canonicalize(directory_at_value(&destination, "")?).map_err(|e| e.to_string())?;
    destination["directory"] = json!(resolved_directory.display().to_string());
    destination["directoryIdentity"] = identity_to_json(&resolved_directory)?;
    let lock = prepare_lock(&resolved_directory.display().to_string());
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    let warnings = prepare_once(&destination, series, metadata_fetcher, poster_fetcher)?;
    Ok((destination, warnings))
}

/// `inspectNasEpisode`: returns `{status: existing|missing|conflict, path}`.
pub fn inspect_nas_episode_value(destination: &Value, episode: &Value) -> Result<Value, String> {
    let series_id = destination
        .get("seriesId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let identity = episode_identity(episode, series_id)?;
    let (video, nfo) = episode_paths_value(destination, episode)?;
    let directory = PathBuf::from(
        destination
            .get("directory")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let index = read_nas_index(&directory.join(NAS_INDEX), series_id)?;
    let (index_conflict, index_matched) = index_status(&index, identity.clone());
    let (nfo_exists, nfo_matches) = read_episode_nfo(&nfo, &identity)?;
    let conflict = index_conflict || (nfo_exists && !nfo_matches);
    let matched = index_matched || nfo_matches;
    match fs::symlink_metadata(&video) {
        Ok(meta) => {
            if meta.is_file()
                && !meta.file_type().is_symlink()
                && meta.len() > 102400
                && !conflict
                && matched
            {
                Ok(json!({"status": "existing", "path": video.display().to_string()}))
            } else {
                Ok(json!({"status": "conflict", "path": video.display().to_string()}))
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(json!({
            "status": if conflict { "conflict" } else { "missing" },
            "path": video.display().to_string(),
        })),
        Err(error) => Err(error.to_string()),
    }
}

fn copy_episode_index_value(destination: &Value, episode: (i64, String)) -> Result<(), String> {
    let directory = destination
        .get("directory")
        .and_then(Value::as_str)
        .unwrap_or("");
    let series_id = destination
        .get("seriesId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let file = Path::new(directory).join(NAS_INDEX);
    let lock = nas_index_write_lock(&file.display().to_string());
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    let index = read_nas_index(&file, series_id)?;
    let (conflict, matched) = index_status(&index, episode.clone());
    if conflict {
        return Err("NAS 身份索引中的分集身份冲突，未覆盖原有资料".into());
    }
    let mut episodes = index.episodes;
    if !matched {
        episodes.push(episode);
    }
    write_nas_index(&file, series_id, episodes)
}

/// `copyNasEpisode`: returns `{copied, path}`.
pub fn copy_nas_episode_value(task: &Value, destination: &Value) -> Result<Value, String> {
    let info = task
        .get("hongguoInfo")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let series_id = destination
        .get("seriesId")
        .and_then(Value::as_str)
        .unwrap_or("");
    if info.get("series_id").and_then(Value::as_str) != Some(series_id) {
        return Err("NAS 剧集身份不匹配".into());
    }
    let identity = episode_identity(&info, series_id)?;
    let (video, nfo) = episode_paths_value(destination, &info)?;
    let directory = PathBuf::from(
        destination
            .get("directory")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let (tv_exists, tv_matches) = read_tvshow_identity(&directory, series_id)?;
    if !tv_exists || !tv_matches {
        return Err("NAS 剧集资料无法确认属于当前剧集，未写入分集资料".into());
    }
    let index = read_nas_index(&directory.join(NAS_INDEX), series_id)?;
    let (index_conflict, _) = index_status(&index, identity.clone());
    let (nfo_exists, nfo_matches) = read_episode_nfo(&nfo, &identity)?;
    if index_conflict || (nfo_exists && !nfo_matches) {
        return Err("NAS 同名分集身份冲突，已保留原有资料，未覆盖".into());
    }
    let save_path = task
        .get("savePath")
        .and_then(Value::as_str)
        .filter(|s| Path::new(s).is_absolute())
        .ok_or_else(|| "NAS 源视频路径无效".to_string())?;
    let source = Path::new(save_path);
    let mut copied = absolute_clean(source) != absolute_clean(&video);
    if !copied {
        let meta = fs::symlink_metadata(&video).map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.file_type().is_symlink() || meta.len() <= 102400 {
            return Err("NAS 同名视频是链接或无效文件，未写入分集资料".into());
        }
    } else {
        let meta = fs::symlink_metadata(source).map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.file_type().is_symlink() || meta.len() <= 102400 {
            return Err("NAS 源视频是链接或无效文件".into());
        }
    }
    if copied {
        match publish_file_checked(&video, None, Some(source)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let meta = fs::symlink_metadata(&video).map_err(|e| e.to_string())?;
                let original = fs::metadata(source).map_err(|e| e.to_string())?;
                let same = meta.is_file()
                    && !meta.file_type().is_symlink()
                    && meta.len() == original.len()
                    && sha256_file(&video)? == sha256_file(source)?;
                if !same {
                    return Err("NAS 中已有内容不同的同名视频，已保留原文件，未覆盖".into());
                }
                copied = false;
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    copy_episode_index_value(destination, identity)?;
    Ok(json!({"copied": copied, "path": video.display().to_string()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SID: &str = "7691228619774999999";

    #[test]
    fn generates_safe_filenames_and_parses_identity() {
        let ep = json!({"series_id": SID, "vid": "769124936409782991", "vid_index": 1});
        assert_eq!(
            episode_identity(&ep, SID).unwrap(),
            (1, "769124936409782991".into())
        );
        assert!(episode_identity(&json!({"vid": "x", "vid_index": 0}), SID).is_err());
        assert_eq!(
            nas_episode_filename("测试剧", 1, 2).unwrap(),
            "测试剧 S01E002.mp4"
        );
        assert!(nas_episode_filename("../x", 1, 1).is_err());
        assert_eq!(image_extension(&[0xff, 0xd8, 0xff, 1]), Ok("jpg"));
        assert_eq!(
            image_extension(&[137, 80, 78, 71, 13, 10, 26, 10]),
            Ok("png")
        );
        assert!(image_extension(b"GIF89a").is_err());
    }

    #[test]
    fn parses_hongguo_uniqueid_ignoring_comments_and_other_types() {
        assert!(has_hongguo_identity(
            &format!(
                "<tvshow><uniqueid type=\"hongguo\" default=\"true\">{SID}</uniqueid></tvshow>"
            ),
            SID
        ));
        assert!(!has_hongguo_identity(
            &format!("<tvshow><!-- {SID} --><uniqueid type=\"hongguo\">other</uniqueid></tvshow>"),
            SID
        ));
        assert!(!has_hongguo_identity(
            &format!("<tvshow><uniqueid type=\"imdb\">{SID}</uniqueid></tvshow>"),
            SID
        ));
        let nfo = build_tvshow_nfo(&json!({"series_title": "A&B"}), SID, "简介<1>");
        assert!(nfo.contains("<title>A&amp;B</title>"));
        assert!(nfo.contains("<plot>简介&lt;1&gt;</plot>"));
        assert!(has_hongguo_identity(&nfo, SID));
    }

    #[test]
    fn validates_and_merges_nas_index_with_conflict_detection() {
        let dir = std::env::temp_dir().join(format!(
            "hongguo-nas-test-{:08x}",
            rand::RngCore::next_u32(&mut rand::thread_rng())
        ));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join(NAS_INDEX);
        let index = read_nas_index(&file, SID).unwrap();
        assert!(index.episodes.is_empty());
        copy_nas_episode_index(&dir, SID, (1, "vid1".into())).unwrap();
        copy_nas_episode_index(&dir, SID, (2, "vid2".into())).unwrap();
        let index = read_nas_index(&file, SID).unwrap();
        assert_eq!(index.episodes, vec![(1, "vid1".into()), (2, "vid2".into())]);
        assert!(copy_nas_episode_index(&dir, SID, (1, "other".into())).is_err());
        assert!(read_nas_index(&file, "other").is_err());
        let (conflict, matched) = index_status(&index, (1, "vid1".into()));
        assert!(!conflict && matched);
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn prepare_and_copy_nas_episode_writes_metadata_index_and_detects_conflicts() {
        let root = std::env::temp_dir().join(format!(
            "hongguo-nas-e2e-{:08x}",
            rand::RngCore::next_u32(&mut rand::thread_rng())
        ));
        fs::create_dir_all(&root).unwrap();
        let root_real = fs::canonicalize(&root).unwrap();
        let series = json!({
            "series_id": SID,
            "series_title": "测试剧",
            "description": "简介 <1> & 说明",
            "cover": "https://example.com/cover.png",
        });
        let mut metadata = |_sid: &str| -> Result<Value, String> { Ok(json!({"success": false})) };
        let mut poster = |_url: &str| -> Result<Vec<u8>, String> {
            Ok(vec![137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 0])
        };
        let (destination, warnings) = prepare_nas_export(
            &root_real.display().to_string(),
            "测试剧",
            &series,
            true,
            &mut metadata,
            &mut poster,
        )
        .unwrap();
        assert!(warnings.is_empty());
        let directory = PathBuf::from(destination["directory"].as_str().unwrap());
        assert!(directory.is_dir());
        assert!(directory.join("tvshow.nfo").is_file());
        assert!(directory.join("简介.txt").is_file());
        let tvshow = fs::read_to_string(directory.join("tvshow.nfo")).unwrap();
        assert!(has_hongguo_identity(&tvshow, SID));
        assert!(nas_destination_current(
            &destination,
            &directory.join("测试剧 S01E001.mp4").display().to_string()
        ));
        // Source video must exceed the 100 KiB validity threshold.
        let source = root.join("source.mp4");
        fs::write(&source, vec![7u8; 102401]).unwrap();
        let task = json!({
            "savePath": source.display().to_string(),
            "hongguoInfo": {"series_id": SID, "vid": "769124936409782991", "vid_index": 1}
        });
        let copied = copy_nas_episode_value(&task, &destination).unwrap();
        assert_eq!(copied["copied"], json!(true));
        let video = directory.join("测试剧 S01E001.mp4");
        assert_eq!(copied["path"], json!(video.display().to_string()));
        assert_eq!(fs::metadata(&video).unwrap().len(), 102401);
        let index = read_nas_index(&directory.join(NAS_INDEX), SID).unwrap();
        assert_eq!(index.episodes, vec![(1, "769124936409782991".to_string())]);
        // Inspect reports existing after copy.
        let info = task["hongguoInfo"].clone();
        let inspected = inspect_nas_episode_value(&destination, &info).unwrap();
        assert_eq!(inspected["status"], json!("existing"));
        // Same destination with different source content is rejected without overwrite.
        let source2 = root.join("source2.mp4");
        fs::write(&source2, vec![9u8; 102401]).unwrap();
        let mut task2 = task.clone();
        task2["savePath"] = json!(source2.display().to_string());
        let err = copy_nas_episode_value(&task2, &destination).unwrap_err();
        assert!(err.contains("内容不同的同名视频") || err.contains("身份冲突"));
        // A different series cannot share the prepared folder.
        let series2 = json!({"series_id": "7691228619774888888", "series_title": "另一部剧"});
        let mut metadata2 = |_sid: &str| -> Result<Value, String> { Ok(json!({"success": false})) };
        let mut poster2 = |_url: &str| -> Result<Vec<u8>, String> { Err("no poster".into()) };
        let err = prepare_nas_export(
            &root_real.display().to_string(),
            "测试剧",
            &series2,
            true,
            &mut metadata2,
            &mut poster2,
        )
        .unwrap_err();
        assert!(err.contains("所选目录已有其他或无法确认归属的剧集资料"));
        // Directory replacement/tampering invalidates destination identity.
        let mut tampered = destination.clone();
        tampered["directoryIdentity"]["ino"] = json!("0");
        assert!(!nas_directory_identity_current(&tampered));
        let _ = fs::remove_dir_all(&root);
    }
}
