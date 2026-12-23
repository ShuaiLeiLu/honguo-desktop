//! Danmaku display/settings/blocking/grouping/layout model compatible with
//! `src/components/danmakuModel.mjs`.

use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

pub const BUILTIN_BLOCKED_WORDS: [&str; 43] = [
    "习近平",
    "習近平",
    "共产党",
    "共產黨",
    "中国共产党",
    "中共",
    "国民党",
    "國民黨",
    "民进党",
    "民進黨",
    "毛泽东",
    "毛澤東",
    "邓小平",
    "鄧小平",
    "江泽民",
    "江澤民",
    "胡锦涛",
    "胡錦濤",
    "李克强",
    "李克強",
    "蔡英文",
    "赖清德",
    "賴清德",
    "台独",
    "台獨",
    "港独",
    "港獨",
    "藏独",
    "藏獨",
    "疆独",
    "疆獨",
    "六四",
    "天安门事件",
    "天安門事件",
    "法轮功",
    "法輪功",
    "反共",
    "反华",
    "反華",
    "文革",
    "文化大革命",
    "政治局",
    "颠覆政权",
];
const EXTRA_BLOCKED_WORDS: [&str; 5] = ["顛覆政權", "操你妈", "操你媽", "傻逼", "傻屄"];

pub fn emoji_map() -> &'static [(&'static str, &'static str, Option<u32>)] {
    // name, emoji, official 8662 image id (None = Unicode fallback only)
    &[
        ("大笑", "😄", Some(22)),
        ("捂脸", "🤦", Some(25)),
        ("爱慕", "😍", Some(6)),
        ("赞", "👍", Some(32)),
        ("点赞", "👍", None),
        ("笑哭", "😂", Some(20)),
        ("笑", "😄", Some(3)),
        ("狗头", "🐶", None),
        ("doge", "🐶", None),
        ("666", "🙌", None),
        ("灵光一闪", "💡", None),
        ("灵机一动", "💡", None),
        ("滑稽", "🤪", None),
        ("看", "👀", None),
        ("盯", "👀", Some(40)),
        ("what", "😲", None),
        ("星星眼", "🤩", None),
        ("打脸", "🤕", None),
        ("思考", "🤔", Some(10)),
        ("疑问", "❓", None),
        ("什么", "❓", Some(4)),
        ("憨笑", "😁", None),
        ("呲牙", "😁", None),
        ("奸笑", "😏", Some(8)),
        ("坏笑", "😏", None),
        ("酷拽", "😎", None),
        ("酷", "😎", Some(13)),
        ("得意", "😌", None),
        ("偷笑", "🤭", Some(2)),
        ("捂嘴笑", "🤭", None),
        ("小鼓掌", "👏", None),
        ("鼓掌", "👏", Some(51)),
        ("比心", "🫰", None),
        ("爱心", "❤️", Some(33)),
        ("心", "❤️", None),
        ("送心", "💗", Some(17)),
        ("生气", "😠", None),
        ("怒", "😠", Some(24)),
        ("发怒", "😡", None),
        ("咒骂", "🤬", None),
        ("流泪", "😢", None),
        ("哭", "😭", Some(21)),
        ("泣不成声", "😭", None),
        ("泪奔", "😭", None),
        ("大哭", "😭", None),
        ("快哭了", "🥹", Some(19)),
        ("晕", "😵", None),
        ("困", "😪", None),
        ("睡", "😴", None),
        ("衰", "😩", None),
        ("绝望", "😩", None),
        ("擦汗", "😓", None),
        ("汗", "😓", None),
        ("抠鼻", "😤", None),
        ("抓狂", "😫", Some(28)),
        ("震惊", "😱", Some(16)),
        ("惊讶", "😮", None),
        ("ok", "👌", Some(31)),
        ("耶", "✌️", None),
        ("胜利", "✌️", None),
        ("微笑", "🙂", Some(1)),
        ("害羞", "😊", Some(5)),
        ("抱抱", "🤗", None),
        ("拥抱", "🤗", None),
        ("抱拳", "🙏", None),
        ("拜托", "🙏", None),
        ("握手", "🤝", None),
        ("白眼", "🙄", None),
        ("翻白眼", "🙄", Some(14)),
        ("鲜花", "🌹", None),
        ("玫瑰", "🌹", None),
        ("花", "🌸", None),
        ("送花", "🌹", Some(53)),
        ("加油", "💪", None),
        ("强", "💪", None),
        ("厉害", "👍", None),
        ("无语", "😑", None),
        ("叹气", "😮‍💨", None),
        ("吃瓜", "🍉", Some(39)),
        ("柠檬", "🍋", None),
        ("尴尬", "😅", None),
        ("暗中观察", "🕵️", None),
        ("心碎", "💔", None),
        ("伤心", "💔", Some(34)),
        ("礼物", "🎁", None),
        ("饱了", "😋", Some(44)),
        ("可爱", "🥰", None),
        ("可怜", "🥺", None),
        ("委屈", "🥺", Some(18)),
        ("没看够", "🥺", Some(52)),
        ("爽", "😆", Some(50)),
        ("开心", "😄", None),
        ("亲亲", "😘", None),
        ("飞吻", "😘", Some(7)),
        ("色", "😍", None),
        ("舔屏", "🤤", Some(23)),
        ("吐血", "🤮", None),
        ("再见", "👋", None),
        ("拜拜", "👋", None),
        ("鄙视", "😒", None),
        ("难过", "😞", None),
        ("撇嘴", "😕", Some(11)),
        ("调皮", "😜", None),
        ("做鬼脸", "😜", Some(12)),
        ("吐舌", "😛", None),
        ("皱眉", "😣", None),
        ("恐惧", "😨", Some(27)),
        ("惊呆", "😮", Some(15)),
        ("探究", "🧐", Some(37)),
        ("机智", "🤓", None),
        ("顶帖", "🔝", Some(47)),
        ("破涕为笑", "😂", None),
        ("尬笑", "😅", Some(9)),
        ("吐", "🤮", Some(26)),
        ("敬礼", "🫡", Some(29)),
        ("石化", "🗿", Some(30)),
        ("kiss", "💋", Some(35)),
        ("懂了", "💡", Some(36)),
        ("重拳出击", "👊", Some(38)),
        ("你细品", "🧐", Some(41)),
        ("赶稿中", "✍️", Some(42)),
        ("注意", "⚠️", Some(43)),
        ("码住", "📌", Some(45)),
        ("学会了", "📚", Some(46)),
        ("求爆更", "📣", Some(48)),
        ("求关注", "🙏", Some(49)),
        ("马上有福", "🐎", None),
    ]
}

fn comparable_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"[\s\u{200b}-\u{200f}\u{202a}-\u{202e}\u{2060}-\u{2069}\u{feff}]").unwrap()
    })
}

fn clean_text_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"[\u{0000}-\u{001f}\u{007f}\u{202a}-\u{202e}\u{2066}-\u{2069}]").unwrap()
    })
}

fn comparable(text: &str) -> String {
    let nfkc: String = text.nfkc().collect();
    comparable_re()
        .replace_all(&nfkc.to_lowercase(), "")
        .to_string()
}

pub fn clean_text(text: &str) -> String {
    let replaced = clean_text_re().replace_all(text, " ");
    replaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn normalize_danmaku_settings(value: Option<&Value>) -> Value {
    let obj = value.and_then(Value::as_object);
    let num = |key: &str, min: f64, max: f64, default: f64| -> f64 {
        obj.and_then(|o| o.get(key))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .map(|v| v.max(min).min(max))
            .unwrap_or(default)
    };
    let pick = |key: &str, allowed: &[&str], default: &str| -> String {
        obj.and_then(|o| o.get(key))
            .and_then(Value::as_str)
            .filter(|v| allowed.contains(v))
            .unwrap_or(default)
            .to_string()
    };
    let blocked_words = obj
        .and_then(|o| o.get("blockedWords"))
        .and_then(Value::as_str)
        .map(|s| s.chars().take(10000).collect::<String>())
        .unwrap_or_default();
    json!({
        "opacity": num("opacity", 20.0, 100.0, 80.0),
        "fontSize": num("fontSize", 16.0, 32.0, 22.0),
        "speed": num("speed", 0.5, 2.0, 1.0),
        "area": pick("area", &["quarter", "half", "full"], "half"),
        "density": pick("density", &["sparse", "normal", "dense"], "normal"),
        "motionMode": pick("motionMode", &["scroll", "system", "static"], "scroll"),
        "sensitiveFilter": obj.and_then(|o| o.get("sensitiveFilter")).and_then(Value::as_bool) != Some(false),
        "blockedWords": blocked_words,
    })
}

pub fn resolve_danmaku_reduced_motion(
    settings: Option<&Value>,
    system_reduced_motion: bool,
) -> bool {
    let mode = settings
        .and_then(|s| s.get("motionMode"))
        .and_then(Value::as_str);
    match mode {
        Some("static") => true,
        Some("system") => system_reduced_motion,
        _ => false,
    }
}

pub fn danmaku_display_text(value: &str, images: Option<&mut Vec<Value>>) -> String {
    let re = Regex::new(r"\[([^\[\]\r\n]{1,16})\]").unwrap();
    let mut images_vec: Vec<Value> = Vec::new();
    let mut removed: i64 = 0;
    let mut out = String::new();
    let mut cursor = 0usize;
    for caps in re.captures_iter(value) {
        let whole = caps.get(0).unwrap();
        out.push_str(&value[cursor..whole.start()]);
        let token = whole.as_str();
        let code = caps.get(1).unwrap().as_str();
        let name = code.to_lowercase();
        if let Some((_, emoji, id)) = emoji_map().iter().find(|(n, _, _)| *n == name) {
            if let Some(id) = id {
                // JS offset is UTF-16 code units; almost all emitted prefixes are ASCII/emoji.
                let offset_units =
                    (value[..whole.start()].encode_utf16().count() as i64 - removed).max(0);
                images_vec.push(json!({"offset": offset_units, "id": id, "emoji": emoji}));
            }
            out.push_str(emoji);
            removed += token.encode_utf16().count() as i64 - emoji.encode_utf16().count() as i64;
        } else {
            out.push_str(token);
        }
        cursor = whole.end();
    }
    out.push_str(&value[cursor..]);
    if let Some(list) = images {
        list.extend(images_vec);
    }
    out
}

pub fn comment_is_blocked(content: &str, settings: &Value) -> bool {
    let mut words: Vec<String> = Vec::new();
    if let Some(configured) = settings.get("blockedWords").and_then(Value::as_str) {
        let split = Regex::new(r"[\n,，;；]+").unwrap();
        for part in split.split(configured) {
            let c = comparable(part.trim());
            if !c.is_empty() {
                words.push(c);
            }
        }
    }
    if settings.get("sensitiveFilter").and_then(Value::as_bool) != Some(false) {
        for word in BUILTIN_BLOCKED_WORDS
            .iter()
            .chain(EXTRA_BLOCKED_WORDS.iter())
        {
            words.push(comparable(word));
        }
    }
    let text = comparable(content);
    words
        .iter()
        .any(|word| !word.is_empty() && text.contains(word))
}

pub fn group_danmaku(items: &[Value]) -> Vec<Value> {
    let mut groups: Vec<Value> = Vec::new();
    let mut latest: Vec<(String, usize, f64)> = Vec::new();
    for item in items {
        let content = item
            .get("content")
            .filter(|v| !v.is_null())
            .or_else(|| item.get("text"))
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default();
        let time = item.get("time").and_then(Value::as_f64).unwrap_or(f64::NAN);
        if let Some((_, idx, prev_time)) = latest.iter_mut().find(|(c, _, _)| *c == content) {
            if !time.is_finite() || (time - *prev_time) <= 5.0 {
                let count = groups[*idx]
                    .get("count")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    + 1;
                groups[*idx]["count"] = json!(count);
                continue;
            }
            let _ = idx;
        }
        let mut group = item.as_object().cloned().unwrap_or_else(Map::new);
        group.insert("count".into(), json!(1));
        let idx = groups.len();
        groups.push(Value::Object(group));
        if let Some(entry) = latest.iter_mut().find(|(c, _, _)| *c == content) {
            entry.1 = idx;
            entry.2 = time;
        } else {
            latest.push((content, idx, time));
        }
    }
    groups
}

pub fn danmaku_text(content: &str, count: u64, images: Option<&mut Vec<Value>>) -> String {
    let display = danmaku_display_text(content, images);
    let chars: Vec<char> = display.chars().collect();
    let text = if chars.len() > 80 {
        format!("{}…", chars[..79].iter().collect::<String>())
    } else {
        display
    };
    if count > 1 {
        format!("{text} × {count}")
    } else {
        text
    }
}

pub fn danmaku_line(content: &str, count: u64, font_size: f64) -> Value {
    let has_bracket = content.contains('[');
    let mut images: Vec<Value> = Vec::new();
    let text = danmaku_text(
        content,
        count,
        if has_bracket { Some(&mut images) } else { None },
    );
    let mut line = Map::new();
    if has_bracket {
        images.retain(|img| {
            let emoji = img.get("emoji").and_then(Value::as_str).unwrap_or("");
            let offset_units = img
                .get("offset")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .max(0) as usize;
            // Compare UTF-16 offset like JS startsWith.
            let prefix_units: usize = text[..text
                .char_indices()
                .map(|(i, _)| i)
                .find(|byte| text[..*byte].encode_utf16().count() >= offset_units)
                .unwrap_or(text.len())]
                .encode_utf16()
                .count();
            let _ = prefix_units;
            let head_units: Vec<u16> = text.encode_utf16().collect();
            let emoji_units: Vec<u16> = emoji.encode_utf16().collect();
            offset_units + emoji_units.len() <= head_units.len()
                && head_units[offset_units..offset_units + emoji_units.len()] == emoji_units[..]
        });
        line.insert("images".into(), Value::Array(images));
    }
    line.insert("text".into(), Value::String(text));
    let width = danmaku_width(
        line.get("text").and_then(Value::as_str).unwrap_or(""),
        line.get("images")
            .and_then(Value::as_array)
            .map(|v| v.as_slice())
            .unwrap_or(&[]),
        font_size,
    );
    line.insert("width".into(), json!(width));
    Value::Object(line)
}

pub fn danmaku_width(text: &str, images: &[Value], font_size: f64) -> f64 {
    let mut width = (text.chars().count() as f64 + 1.0) * font_size;
    for img in images {
        let emoji = img.get("emoji").and_then(Value::as_str).unwrap_or("");
        width += (16.0 / 14.0 - emoji.chars().count() as f64) * font_size + 2.0;
    }
    width
}

pub fn danmaku_layout(
    height: f64,
    settings: &Value,
    reduced_motion: bool,
    bottom_inset: Option<f64>,
) -> Value {
    let top = 12.0;
    let font_size = settings
        .get("fontSize")
        .and_then(Value::as_f64)
        .unwrap_or(22.0);
    let line_height = font_size + 12.0;
    let inset = bottom_inset.unwrap_or(76.0);
    let area_ratio = match settings
        .get("area")
        .and_then(Value::as_str)
        .unwrap_or("half")
    {
        "quarter" => 0.25,
        "full" => 1.0,
        _ => 0.5,
    };
    let bottom = (height - inset).min(height * area_ratio);
    let lanes = if reduced_motion {
        1
    } else {
        (((bottom - top) / line_height).floor() as i64).max(1) as u64
    };
    json!({"top": top, "lineHeight": line_height, "lanes": lanes})
}

pub fn create_comment_feed(series_id: &str, episode_id: &str) -> Value {
    json!({
        "seriesId": series_id, "episodeId": episode_id, "comments": [], "seen": [], "cursors": [], "cursor": Value::Null,
        "hasMore": true, "emptyPages": 0, "pages": 0, "loading": false, "loaded": false, "error": "", "notice": "",
        "lastRequest": 0, "animation": {"items": [], "cursor": 0, "nextId": 0, "cooldown": 0},
    })
}

pub fn append_comment_page(feed: &mut Value, data: &Value, settings: &Value) -> Result<(), String> {
    if data.get("success").and_then(Value::as_bool) != Some(true)
        || data.get("series_id").map(|v| v.as_str()).unwrap_or(None) != feed["seriesId"].as_str()
        || data.get("episode_id").map(|v| v.as_str()).unwrap_or(None) != feed["episodeId"].as_str()
        || !data.get("items").map(|v| v.is_array()).unwrap_or(false)
    {
        return Err("Invalid episode comment page".into());
    }
    let mut seen: Vec<String> = feed["seen"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| v.as_str().map(|s| s.to_string()))
        .collect();
    let mut comments = feed["comments"].as_array().cloned().unwrap_or_default();
    let mut accepted = 0u64;
    for item in data["items"].as_array().cloned().unwrap_or_default() {
        let Some(content_raw) = item.get("content").and_then(Value::as_str) else {
            continue;
        };
        let content = clean_text(content_raw);
        if content.is_empty() {
            continue;
        }
        let raw_id = item.get("id");
        let id = match raw_id {
            None | Some(Value::Null) => format!("text:{content}"),
            Some(Value::String(s)) if s.is_empty() => format!("text:{content}"),
            Some(Value::String(s)) => format!("id:{s}"),
            Some(Value::Number(n)) => format!("id:{n}"),
            Some(other) => format!("id:{}", other),
        };
        if seen.contains(&id) {
            continue;
        }
        seen.push(id.clone());
        comments.push(json!({"id": id, "content": content}));
        if !comment_is_blocked(&content, settings) {
            accepted += 1;
        }
    }
    feed["seen"] = Value::Array(seen.into_iter().map(Value::String).collect());
    feed["comments"] = Value::Array(comments.clone());
    feed["groupedComments"] = Value::Array(group_danmaku(&comments));
    feed["loaded"] = json!(true);
    let source_limited = data.get("source_limited").and_then(Value::as_bool) == Some(true);
    feed["sourceLimited"] = json!(source_limited);
    if source_limited {
        let notice = data
            .get("notice")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("公开网页仅提供部分评论，暂无可用后续页");
        feed["notice"] = json!(notice);
    }
    let pages = feed["pages"].as_u64().unwrap_or(0) + 1;
    feed["pages"] = json!(pages);
    let empty_pages = if accepted > 0 {
        0
    } else {
        feed["emptyPages"].as_u64().unwrap_or(0) + 1
    };
    feed["emptyPages"] = json!(empty_pages);
    let next = data
        .get("next_cursor")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let current_cursor = feed["cursor"].as_str().map(|s| s.to_string());
    let cursors: Vec<String> = feed["cursors"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| v.as_str().map(|s| s.to_string()))
        .collect();
    let has_more = data.get("has_more").and_then(Value::as_bool) == Some(true)
        && next.is_some()
        && next != current_cursor
        && !cursors.contains(next.as_ref().unwrap());
    if data.get("has_more").and_then(Value::as_bool) == Some(true) && !has_more {
        feed["notice"] = json!("评论游标未前进，已停止加载");
    }
    if has_more {
        let next_val = next.unwrap();
        feed["cursor"] = json!(next_val);
        let mut new_cursors = cursors;
        new_cursors.push(next_val);
        feed["cursors"] = Value::Array(new_cursors.into_iter().map(Value::String).collect());
    }
    feed["hasMore"] = json!(has_more);
    if has_more && empty_pages >= 5 {
        feed["error"] = json!("连续多页没有可显示的新评论，可继续加载");
    }
    if pages >= 500 {
        feed["hasMore"] = json!(false);
        feed["notice"] = json!("已达到本次评论加载上限");
    }
    Ok(())
}

pub fn retire_danmaku(state: &mut Value, reduced_motion: bool) {
    let mut items = state
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut replay = state
        .get("replayQueue")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    items.retain(|item| {
        let keep = if reduced_motion {
            item.get("age").and_then(Value::as_f64).unwrap_or(0.0) < 6.0
        } else {
            item.get("x").and_then(Value::as_f64).unwrap_or(0.0)
                + item.get("width").and_then(Value::as_f64).unwrap_or(0.0)
                > 0.0
        };
        if !keep && !reduced_motion {
            let content = item.get("content").cloned().unwrap_or(Value::Null);
            if !replay
                .iter()
                .any(|old| old.get("content") == Some(&content))
            {
                replay.push(item.clone());
            }
        }
        keep
    });
    state["items"] = Value::Array(items);
    state["replayQueue"] = Value::Array(replay);
}

pub fn take_danmaku_replay(
    state: &mut Value,
    settings: &Value,
    reduced_motion: bool,
    lanes: u64,
    pending: u64,
    current_time: f64,
) -> Option<Value> {
    if reduced_motion {
        return None;
    }
    let target = match settings
        .get("density")
        .and_then(Value::as_str)
        .unwrap_or("normal")
    {
        "sparse" => 1u64,
        "dense" => 6u64.max(lanes * 2),
        _ => 3u64,
    };
    let active_len = state
        .get("items")
        .and_then(Value::as_array)
        .map(|a| a.len() as u64)
        .unwrap_or(0);
    if active_len + pending >= target {
        return None;
    }
    let mut queue = state
        .get("replayQueue")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let active: Vec<Value> = state
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let index = queue.iter().position(|item| {
        let time_ok = item
            .get("entry")
            .and_then(|e| e.get("time"))
            .and_then(Value::as_f64)
            .map(|t| t <= current_time)
            .unwrap_or(true);
        let content = item.get("content").and_then(Value::as_str).unwrap_or("");
        time_ok
            && !comment_is_blocked(content, settings)
            && !active
                .iter()
                .any(|a| a.get("content").and_then(Value::as_str) == Some(content))
    });
    let picked = index.map(|idx| queue.remove(idx));
    state["replayQueue"] = Value::Array(queue);
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_settings_and_motion_modes() {
        let s = normalize_danmaku_settings(Some(
            &json!({"opacity": 200, "fontSize": 10, "speed": 0.1, "area": "bad", "motionMode": "system", "sensitiveFilter": false, "blockedWords": "x".repeat(20000)}),
        ));
        assert_eq!(s["opacity"], 100.0);
        assert_eq!(s["fontSize"], 16.0);
        assert_eq!(s["speed"], 0.5);
        assert_eq!(s["area"], "half");
        assert_eq!(s["motionMode"], "system");
        assert_eq!(s["sensitiveFilter"], false);
        assert_eq!(s["blockedWords"].as_str().unwrap().chars().count(), 10000);
        assert!(resolve_danmaku_reduced_motion(
            Some(&json!({"motionMode": "static"})),
            false
        ));
        assert!(resolve_danmaku_reduced_motion(
            Some(&json!({"motionMode": "system"})),
            true
        ));
        assert!(!resolve_danmaku_reduced_motion(
            Some(&json!({"motionMode": "system"})),
            false
        ));
        assert!(!resolve_danmaku_reduced_motion(
            Some(&json!({"motionMode": "scroll"})),
            true
        ));
    }

    #[test]
    fn replaces_official_emoji_tokens_and_records_image_offsets() {
        let mut images = Vec::new();
        let out = danmaku_display_text("你好[赞][微笑][未知][求爆更][马上有福]", Some(&mut images));
        assert_eq!(out, "你好👍🙂[未知]📣🐎");
        assert_eq!(images.len(), 3);
        assert_eq!(images[0]["id"], 32);
        assert_eq!(images[0]["emoji"], "👍");
        assert_eq!(images[0]["offset"], 2);
        assert_eq!(images[2]["id"], 48);
        // 马上有福 has Unicode fallback only.
        assert!(images.iter().all(|img| img["id"] != Value::Null));
        let line = danmaku_line("[赞]", 1, 22.0);
        assert_eq!(line["text"], "👍");
        assert_eq!(line["images"].as_array().unwrap().len(), 1);
        assert!(line["width"].as_f64().unwrap() > 0.0);
    }

    #[test]
    fn filters_blocked_words_with_nfkc_and_sensitive_toggle() {
        let settings = normalize_danmaku_settings(Some(
            &json!({"blockedWords": "坏词, 剧透\n测试", "sensitiveFilter": true}),
        ));
        assert!(comment_is_blocked("这里有剧 透", &settings));
        assert!(comment_is_blocked("坏词来了", &settings));
        assert!(comment_is_blocked("共產黨", &settings));
        assert!(!comment_is_blocked("普通评论", &settings));
        let off = normalize_danmaku_settings(Some(
            &json!({"sensitiveFilter": false, "blockedWords": "剧透"}),
        ));
        assert!(!comment_is_blocked("共产党", &off));
        assert!(comment_is_blocked("剧透", &off));
    }

    #[test]
    fn groups_duplicate_danmaku_within_five_seconds() {
        let items = vec![
            json!({"time": 1.0, "text": "哈哈", "content": "哈哈"}),
            json!({"time": 2.0, "text": "哈哈", "content": "哈哈"}),
            json!({"time": 8.0, "text": "哈哈", "content": "哈哈"}),
            json!({"time": 1.0, "text": "好", "content": "好"}),
        ];
        let groups = group_danmaku(&items);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0]["count"], 2);
        assert_eq!(groups[1]["count"], 1);
        assert_eq!(groups[2]["content"], "好");
    }

    #[test]
    fn computes_layout_and_appends_comment_pages_with_cursor_guard() {
        let layout = danmaku_layout(
            760.0,
            &json!({"fontSize": 22, "area": "half"}),
            false,
            Some(76.0),
        );
        assert_eq!(layout["top"], 12.0);
        assert_eq!(layout["lineHeight"], 34.0);
        assert_eq!(layout["lanes"], 10);
        let reduced = danmaku_layout(760.0, &json!({"fontSize": 22, "area": "full"}), true, None);
        assert_eq!(reduced["lanes"], 1);
        let settings = normalize_danmaku_settings(None);
        let mut feed = create_comment_feed("s1", "v1");
        append_comment_page(&mut feed, &json!({"success": true, "series_id": "s1", "episode_id": "v1",
            "items": [{"id": "a", "content": " 好\u{0}看 "}, {"id": "a", "content": "重复"}, {"content": "无编号"}],
            "source_limited": true, "has_more": true, "next_cursor": "c2"}), &settings).unwrap();
        assert_eq!(feed["comments"].as_array().unwrap().len(), 2);
        assert_eq!(feed["comments"][0]["content"], "好 看");
        assert_eq!(feed["hasMore"], true);
        assert_eq!(feed["cursor"], "c2");
        append_comment_page(
            &mut feed,
            &json!({"success": true, "series_id": "s1", "episode_id": "v1",
            "items": [], "has_more": true, "next_cursor": "c2"}),
            &settings,
        )
        .unwrap();
        assert_eq!(feed["hasMore"], false);
        assert_eq!(feed["notice"], "评论游标未前进，已停止加载");
    }
}

// ---------------------------------------------------------------------------
// Official timed danmaku feed/scheduler and comment scroll scheduler.
// Ported from `src/components/danmakuOfficial.mjs` and the remaining parts of
// `src/components/danmakuModel.mjs`.
// ---------------------------------------------------------------------------

pub const DANMAKU_SOURCES: [&str; 2] = ["official", "comments"];
pub const DEFAULT_DANMAKU_SOURCE: &str = "official";
pub const SOURCE_LABELS: [(&str, &str); 2] = [("official", "时间轴弹幕"), ("comments", "本集评论")];
pub const DANMAKU_SOURCE_STORAGE_KEY: &str = "hongguo:danmaku-source:v1";
pub const DANMAKU_SOURCE_CHANGE_EVENT: &str = "hongguo:danmaku-source-change";

pub const LANE_HEAD_GAP: f64 = 24.0;
pub const MAX_EMIT_PER_FRAME: usize = 4;
pub const STALE_SECONDS: f64 = 5.0;
pub const REDUCED_MOTION_READ_SECONDS: f64 = 6.0;

pub fn normalize_danmaku_source(value: &str) -> &'static str {
    match value {
        "official" => "official",
        "comments" => "comments",
        _ => DEFAULT_DANMAKU_SOURCE,
    }
}

pub fn normalize_danmaku_source_value(value: Option<&Value>) -> &'static str {
    value
        .and_then(Value::as_str)
        .map(normalize_danmaku_source)
        .unwrap_or(DEFAULT_DANMAKU_SOURCE)
}

pub fn parse_danmaku_source(raw: Option<&str>) -> &'static str {
    let Some(raw) = raw else {
        return DEFAULT_DANMAKU_SOURCE;
    };
    match serde_json::from_str::<Value>(raw) {
        Ok(value) => normalize_danmaku_source_value(Some(&value)),
        Err(_) => DEFAULT_DANMAKU_SOURCE,
    }
}

pub fn serialize_danmaku_source(value: &str) -> String {
    serde_json::to_string(normalize_danmaku_source(value)).unwrap_or_else(|_| "\"official\"".into())
}

pub fn default_danmaku_settings() -> Value {
    normalize_danmaku_settings(None)
}

fn emit_interval(density: &str) -> f64 {
    match density {
        "sparse" => 0.4,
        "dense" => 0.05,
        _ => 0.15,
    }
}

fn comment_emit_interval(density: &str) -> f64 {
    match density {
        "sparse" => 0.9,
        "dense" => 0.25,
        _ => 0.5,
    }
}

fn entry_time(entry: &Value) -> Option<f64> {
    entry
        .get("time")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
}

fn entry_text(entry: &Value) -> &str {
    entry.get("text").and_then(Value::as_str).unwrap_or("")
}

fn entry_count(entry: &Value) -> u64 {
    let count = entry.get("count");
    let value = count
        .and_then(Value::as_u64)
        .or_else(|| {
            count
                .and_then(Value::as_f64)
                .filter(|v| *v > 0.0)
                .map(|v| v as u64)
        })
        .unwrap_or(0);
    if value > 0 {
        value
    } else {
        1
    }
}

fn comment_content_and_count(comment: &Value) -> (String, u64) {
    match comment {
        Value::String(s) => (s.clone(), 1),
        _ => {
            let content = comment
                .get("content")
                .or_else(|| comment.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let count = comment
                .get("count")
                .and_then(Value::as_u64)
                .or_else(|| {
                    comment
                        .get("count")
                        .and_then(Value::as_f64)
                        .filter(|v| *v > 0.0)
                        .map(|v| v as u64)
                })
                .filter(|v| *v > 0)
                .unwrap_or(1);
            (content, count)
        }
    }
}

/// First index whose `time >= currentTime` (list sorted by time).
pub fn lower_bound_time(list: &[Value], current_time: f64) -> usize {
    let mut low = 0usize;
    let mut high = list.len();
    while low < high {
        let mid = (low + high) >> 1;
        let time = list[mid]
            .get("time")
            .and_then(Value::as_f64)
            .unwrap_or(f64::NAN);
        if time < current_time {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    low
}

pub fn create_official_feed(series_id: &str, vid: &str) -> Value {
    json!({
        "source": "official",
        "seriesId": series_id,
        "vid": vid,
        "danmaku": [],
        "loaded": false,
        "loading": false,
        "error": "",
        "notice": "",
        "truncated": false,
        "partial": false,
        "animation": {
            "items": [],
            "nextId": 0,
            "cursor": 0,
            "cooldown": 0,
            "lastTime": Value::Null,
        },
    })
}

fn value_to_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

pub fn append_official_page(feed: &mut Value, data: &Value) -> Result<(), String> {
    let invalid = || "Invalid official danmaku page".to_string();
    let obj = data.as_object().ok_or_else(invalid)?;
    if !obj.get("success").map(Value::is_boolean).unwrap_or(false)
        || !obj.get("items").map(Value::is_array).unwrap_or(false)
    {
        return Err(invalid());
    }
    let feed_series = feed
        .get("seriesId")
        .map(|v| value_to_string(Some(v)))
        .unwrap_or_default();
    let feed_vid = feed
        .get("vid")
        .map(|v| value_to_string(Some(v)))
        .unwrap_or_default();
    if value_to_string(obj.get("series_id")) != feed_series
        || value_to_string(obj.get("episode_id")) != feed_vid
    {
        return Err(invalid());
    }
    let incoming = obj
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut danmaku = feed
        .get("danmaku")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut seen: Vec<String> = danmaku
        .iter()
        .map(|item| {
            format!(
                "{:.3}|{}",
                item.get("time").and_then(Value::as_f64).unwrap_or(0.0),
                entry_text(item)
            )
        })
        .collect();
    for item in incoming {
        let Some(text) = item.get("text").and_then(Value::as_str) else {
            continue;
        };
        let Some(time) = item
            .get("time")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
        else {
            continue;
        };
        let key = format!("{time:.3}|{text}");
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        danmaku.push(item);
    }
    danmaku.sort_by(|a, b| {
        let at = a.get("time").and_then(Value::as_f64).unwrap_or(0.0);
        let bt = b.get("time").and_then(Value::as_f64).unwrap_or(0.0);
        at.partial_cmp(&bt).unwrap_or(std::cmp::Ordering::Equal)
    });
    feed["danmaku"] = Value::Array(danmaku.clone());
    feed["groupedDanmaku"] = Value::Array(group_danmaku(&danmaku));
    feed["loaded"] = json!(true);
    let truncated = obj.get("truncated").and_then(Value::as_bool) == Some(true);
    let partial = obj.get("partial").and_then(Value::as_bool) == Some(true);
    feed["truncated"] = json!(truncated);
    feed["partial"] = json!(partial);
    let notice_in = obj.get("notice").and_then(Value::as_str).unwrap_or("");
    let notice = if !notice_in.is_empty() {
        notice_in.to_string()
    } else if partial {
        "仅取得部分弹幕，可重试加载".to_string()
    } else if truncated {
        "已达到本次读取限制，仅展示部分弹幕".to_string()
    } else {
        String::new()
    };
    feed["notice"] = json!(notice);
    if let Some(animation) = feed.get_mut("animation").and_then(Value::as_object_mut) {
        animation.insert("lastTime".into(), Value::Null);
    }
    let success = obj.get("success").and_then(Value::as_bool).unwrap_or(false);
    let error = if success {
        String::new()
    } else {
        obj.get("error")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("弹幕加载失败")
            .to_string()
    };
    feed["error"] = json!(error);
    Ok(())
}

fn is_seek(last_time: Option<f64>, current_time: f64, elapsed: f64) -> bool {
    let Some(last_time) = last_time else {
        return true;
    };
    let jump = current_time - last_time;
    if jump < 0.0 {
        return true;
    }
    jump > elapsed * 3.0 + 1.0
}

#[derive(Clone, Debug)]
pub struct DanmakuOptions<'a> {
    pub width: f64,
    pub height: f64,
    pub settings: &'a Value,
    pub reduced_motion: bool,
    pub bottom_inset: Option<f64>,
    pub emitting: bool,
}

impl<'a> DanmakuOptions<'a> {
    pub fn new(width: f64, height: f64, settings: &'a Value, reduced_motion: bool) -> Self {
        Self {
            width,
            height,
            settings,
            reduced_motion,
            bottom_inset: None,
            emitting: true,
        }
    }

    pub fn with_bottom_inset(mut self, inset: f64) -> Self {
        self.bottom_inset = Some(inset);
        self
    }

    pub fn with_emitting(mut self, emitting: bool) -> Self {
        self.emitting = emitting;
        self
    }
}

fn layout_values(opts: &DanmakuOptions<'_>) -> (f64, f64, usize) {
    let layout = danmaku_layout(
        opts.height,
        opts.settings,
        opts.reduced_motion,
        opts.bottom_inset,
    );
    (
        layout["top"].as_f64().unwrap_or(12.0),
        layout["lineHeight"].as_f64().unwrap_or(34.0),
        layout["lanes"].as_u64().unwrap_or(1) as usize,
    )
}

pub fn resize_danmaku(
    state: &mut Value,
    before: &DanmakuOptions<'_>,
    after: &DanmakuOptions<'_>,
) -> bool {
    if after.width < 40.0 || after.height < 60.0 {
        return false;
    }
    let (top, line_height, lanes) = layout_values(after);
    let items = state
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut placed: Vec<Value> = Vec::new();
    for mut item in items {
        let width = item.get("width").and_then(Value::as_f64).unwrap_or(0.0);
        let old_x = item.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let old_lane = item.get("lane").and_then(Value::as_i64).unwrap_or(0);
        let x = if after.reduced_motion {
            12.0
        } else {
            after.width - (before.width - old_x) / (before.width + width) * (after.width + width)
        };
        let mut chosen: Option<usize> = None;
        for offset in 0..lanes {
            let lane = ((old_lane + offset as i64).rem_euclid(lanes as i64)) as usize;
            let collides = placed.iter().any(|other| {
                let other_lane = other.get("lane").and_then(Value::as_i64).unwrap_or(-1) as usize;
                if other_lane != lane {
                    return false;
                }
                let other_x = other.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                let other_width = other.get("width").and_then(Value::as_f64).unwrap_or(0.0);
                x < other_x + other_width + LANE_HEAD_GAP && x + width + LANE_HEAD_GAP > other_x
            });
            if !collides {
                chosen = Some(lane);
                break;
            }
        }
        let Some(lane) = chosen else { continue };
        item["x"] = json!(x);
        item["lane"] = json!(lane);
        item["y"] = json!(top + lane as f64 * line_height);
        placed.push(item);
    }
    state["items"] = Value::Array(placed);
    true
}

fn set_cooldown(state: &mut Value, value: f64) {
    state["cooldown"] = json!(value);
}

fn get_cooldown(state: &Value) -> f64 {
    state.get("cooldown").and_then(Value::as_f64).unwrap_or(0.0)
}

fn get_cursor(state: &Value) -> usize {
    state.get("cursor").and_then(Value::as_u64).unwrap_or(0) as usize
}

fn set_cursor(state: &mut Value, value: usize) {
    state["cursor"] = json!(value as u64);
}

fn get_next_id(state: &Value) -> u64 {
    state.get("nextId").and_then(Value::as_u64).unwrap_or(0)
}

fn set_next_id(state: &mut Value, value: u64) {
    state["nextId"] = json!(value);
}

fn item_is_visible_official(items: &[Value], entry: &Value, entry_index: usize) -> bool {
    let text = entry_text(entry);
    let time = entry_time(entry);
    let has_count = entry
        .get("count")
        .map(|v| {
            v.as_u64()
                .map(|n| n > 0)
                .or_else(|| v.as_f64().map(|n| n > 0.0))
                .unwrap_or(false)
        })
        .unwrap_or(false);
    items.iter().any(|item| {
        if item.get("entryIndex").and_then(Value::as_u64) == Some(entry_index as u64) {
            return true;
        }
        if has_count && item.get("content").and_then(Value::as_str) == Some(text) {
            return item.get("entry").and_then(entry_time) == time;
        }
        false
    })
}

pub fn advance_timed_danmaku(
    state: &mut Value,
    danmaku: &[Value],
    current_time: f64,
    elapsed: f64,
    opts: &DanmakuOptions<'_>,
) -> bool {
    if !(opts.width >= 40.0) || !(opts.height >= 60.0) {
        return false;
    }
    let list = danmaku;
    let delta = elapsed.max(0.0).min(0.25);
    let mut changed = false;
    let emitting = opts.emitting;
    if emitting {
        let last_time = state.get("lastTime").and_then(Value::as_f64);
        if is_seek(last_time, current_time, elapsed) {
            let cursor = lower_bound_time(list, current_time);
            set_cursor(state, cursor);
            set_cooldown(state, 0.0);
            let items_empty = state
                .get("items")
                .and_then(Value::as_array)
                .map(|a| a.is_empty())
                .unwrap_or(true);
            let queue_empty = state
                .get("replayQueue")
                .and_then(Value::as_array)
                .map(|a| a.is_empty())
                .unwrap_or(true);
            if !opts.reduced_motion && items_empty && queue_empty {
                let mut queue: Vec<Value> = Vec::new();
                let mut index = cursor as i64 - 1;
                while index >= 0 && queue.len() < 6 {
                    let entry = &list[index as usize];
                    let text = entry_text(entry);
                    let blocked = comment_is_blocked(text, opts.settings);
                    let duplicate = queue
                        .iter()
                        .any(|item| item.get("content").and_then(Value::as_str) == Some(text));
                    if !blocked && !duplicate {
                        queue.push(json!({"entry": entry.clone(), "content": text, "entryIndex": index as u64}));
                    }
                    index -= 1;
                }
                state["replayQueue"] = Value::Array(queue);
            }
        }
        state["lastTime"] = json!(current_time);
    }

    let before_len = state
        .get("items")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    if let Some(items) = state.get_mut("items").and_then(Value::as_array_mut) {
        for item in items.iter_mut() {
            let age = item.get("age").and_then(Value::as_f64).unwrap_or(0.0) + delta;
            item["age"] = json!(age);
            if !opts.reduced_motion {
                let speed = opts
                    .settings
                    .get("speed")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0);
                let x = item.get("x").and_then(Value::as_f64).unwrap_or(0.0) - 85.0 * speed * delta;
                item["x"] = json!(x);
            }
        }
    }
    retire_danmaku(state, opts.reduced_motion);
    let after_len = state
        .get("items")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    if before_len != after_len {
        changed = true;
    }
    let cooldown = (get_cooldown(state) - delta).max(0.0);
    set_cooldown(state, cooldown);
    let (top, line_height, lanes) = layout_values(opts);
    let font_size = opts
        .settings
        .get("fontSize")
        .and_then(Value::as_f64)
        .unwrap_or(22.0);

    let lane_free = |state: &Value, index: usize| -> bool {
        let items = state
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let occupants: Vec<&Value> = items
            .iter()
            .filter(|item| item.get("lane").and_then(Value::as_u64) == Some(index as u64))
            .collect();
        if occupants.is_empty() {
            return true;
        }
        let newest = occupants
            .iter()
            .max_by(|a, b| {
                let ax = a.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                let bx = b.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                ax.partial_cmp(&bx).unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap();
        let x = newest.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let width = newest.get("width").and_then(Value::as_f64).unwrap_or(0.0);
        x + width + LANE_HEAD_GAP <= opts.width
    };

    let mut emitted = 0usize;
    let stale_after = if opts.reduced_motion {
        REDUCED_MOTION_READ_SECONDS
    } else {
        STALE_SECONDS
    };
    while emitting && emitted < MAX_EMIT_PER_FRAME {
        let cursor = get_cursor(state);
        let mut entry = list.get(cursor).cloned();
        let mut replay_index: Option<usize> = None;
        let timed = entry
            .as_ref()
            .and_then(entry_time)
            .map(|t| t <= current_time)
            .unwrap_or(false);
        let stale = timed
            && entry
                .as_ref()
                .and_then(entry_time)
                .map(|t| current_time - t > stale_after)
                .unwrap_or(false);
        let blocked = timed
            && entry
                .as_ref()
                .map(|e| comment_is_blocked(entry_text(e), opts.settings))
                .unwrap_or(false);
        let visible = timed && {
            let items = state
                .get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            entry
                .as_ref()
                .map(|e| item_is_visible_official(&items, e, cursor))
                .unwrap_or(false)
        };
        if blocked || stale || visible {
            set_cursor(state, cursor + 1);
            continue;
        }
        if get_cooldown(state) > 0.0 {
            break;
        }
        let mut chosen_lane: Option<usize> = None;
        for lane in 0..lanes {
            if lane_free(state, lane) {
                chosen_lane = Some(lane);
                break;
            }
        }
        let Some(lane) = chosen_lane else { break };
        if !timed {
            if !(delta > 0.0) || list.is_empty() {
                break;
            }
            let ahead = lower_bound_time(list, current_time + 2.0);
            let pending = ahead.saturating_sub(cursor);
            let replay = take_danmaku_replay(
                state,
                opts.settings,
                opts.reduced_motion,
                lanes as u64,
                pending as u64,
                current_time,
            );
            let Some(replay_item) = replay else { break };
            let Some(replay_entry) = replay_item.get("entry").cloned() else {
                break;
            };
            let matched_index = list.iter().position(|item| {
                entry_time(item) == entry_time(&replay_entry)
                    && entry_text(item) == entry_text(&replay_entry)
            });
            if let Some(index) = matched_index {
                entry = Some(list[index].clone());
                replay_index = Some(index);
            } else {
                entry = Some(replay_entry);
                replay_index = replay_item
                    .get("entryIndex")
                    .and_then(Value::as_u64)
                    .map(|v| v as usize);
            }
        }
        let Some(entry_value) = entry else { break };
        let entry_index = if timed {
            cursor
        } else {
            replay_index.or(Some(cursor)).unwrap_or(0)
        };
        let text = entry_text(&entry_value).to_string();
        let count = entry_count(&entry_value);
        let line = danmaku_line(&text, count, font_size);
        let mut object = line.as_object().cloned().unwrap_or_default();
        let next_id = get_next_id(state);
        object.insert("id".into(), json!(next_id));
        object.insert("content".into(), json!(text));
        object.insert("entry".into(), entry_value.clone());
        object.insert("entryIndex".into(), json!(entry_index as u64));
        object.insert(
            "color".into(),
            entry_value.get("color").cloned().unwrap_or(Value::Null),
        );
        object.insert(
            "mode".into(),
            entry_value.get("mode").cloned().unwrap_or(Value::Null),
        );
        object.insert("lane".into(), json!(lane));
        object.insert(
            "x".into(),
            json!(if opts.reduced_motion {
                12.0
            } else {
                opts.width
            }),
        );
        object.insert("y".into(), json!(top + lane as f64 * line_height));
        object.insert("age".into(), json!(0.0));
        if let Some(items) = state.get_mut("items").and_then(Value::as_array_mut) {
            items.push(Value::Object(object));
        }
        set_next_id(state, next_id + 1);
        let density = opts
            .settings
            .get("density")
            .and_then(Value::as_str)
            .unwrap_or("normal");
        let cooldown_next = if opts.reduced_motion {
            REDUCED_MOTION_READ_SECONDS
        } else {
            emit_interval(density)
        };
        set_cooldown(state, cooldown_next);
        if timed {
            set_cursor(state, cursor + 1);
        }
        emitted += 1;
        changed = true;
    }
    changed
}

pub fn resolve_danmaku_status(data: &Value) -> String {
    let source = data
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("official");
    let flag = |key: &str| data.get(key).and_then(Value::as_bool).unwrap_or(false);
    let supported = flag("supported");
    let enabled = flag("enabled");
    let active = flag("active");
    let visible = flag("visible");
    let loading = flag("loading");
    let loaded = flag("loaded");
    let error = data.get("error").and_then(Value::as_str).unwrap_or("");
    let notice = data.get("notice").and_then(Value::as_str).unwrap_or("");
    let count = data.get("count").and_then(Value::as_u64).unwrap_or(0);
    if !supported {
        return if source == "official" {
            "仅红果来源的剧集支持弹幕".into()
        } else {
            "仅红果来源的当前集支持评论弹幕".into()
        };
    }
    if !enabled {
        return if source == "official" {
            "开启后按视频时间展示时间轴弹幕".into()
        } else {
            "开启后展示本集公开评论".into()
        };
    }
    if !active {
        return if source == "official" {
            "播放本集后显示弹幕".into()
        } else {
            "播放本集后显示评论弹幕".into()
        };
    }
    if !visible {
        return String::new();
    }
    if !error.is_empty() {
        return error.to_string();
    }
    if loading {
        return "正在加载弹幕…".into();
    }
    if !notice.is_empty() && count == 0 {
        return notice.to_string();
    }
    if !loaded {
        return "正在加载弹幕…".into();
    }
    if count == 0 {
        return if notice.is_empty() {
            "本集暂无弹幕".into()
        } else {
            notice.to_string()
        };
    }
    if notice.is_empty() {
        format!("已载入 {count} 条弹幕")
    } else {
        format!("已载入 {count} 条弹幕（{notice}）")
    }
}

/// Comment scroll scheduler (`advanceDanmaku` from `danmakuModel.mjs`).
pub fn advance_danmaku(
    state: &mut Value,
    comments: &[Value],
    elapsed: f64,
    opts: &DanmakuOptions<'_>,
) -> bool {
    if !(elapsed > 0.0) || comments.is_empty() || opts.width < 40.0 || opts.height < 60.0 {
        return false;
    }
    let delta = elapsed.min(0.25);
    let (top, line_height, lanes) = layout_values(opts);
    let before_len = state
        .get("items")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    let speed = opts
        .settings
        .get("speed")
        .and_then(Value::as_f64)
        .unwrap_or(1.0);
    if let Some(items) = state.get_mut("items").and_then(Value::as_array_mut) {
        for item in items.iter_mut() {
            let age = item.get("age").and_then(Value::as_f64).unwrap_or(0.0) + delta;
            item["age"] = json!(age);
            if !opts.reduced_motion {
                let x = item.get("x").and_then(Value::as_f64).unwrap_or(0.0) - 85.0 * speed * delta;
                item["x"] = json!(x);
            }
        }
    }
    retire_danmaku(state, opts.reduced_motion);
    let after_len = state
        .get("items")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    let mut changed = before_len != after_len;
    let cooldown = (get_cooldown(state) - delta).max(0.0);
    set_cooldown(state, cooldown);

    let items_for_lane = state
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let lane = (0..lanes).find(|index| {
        let y = top + (*index as f64) * line_height;
        !items_for_lane.iter().any(|item| {
            item.get("lane").and_then(Value::as_u64) == Some(*index as u64)
                || (item.get("y").and_then(Value::as_f64).unwrap_or(0.0) - y).abs() < line_height
        })
    });
    if get_cooldown(state) == 0.0 {
        if let Some(lane) = lane {
            let mut content = String::new();
            let mut count = 1u64;
            let mut cursor = get_cursor(state);
            while cursor < comments.len() {
                let comment = &comments[cursor];
                cursor += 1;
                let (full, candidate_count) = comment_content_and_count(comment);
                if !comment_is_blocked(&full, opts.settings) {
                    content = full;
                    count = candidate_count;
                    break;
                }
            }
            set_cursor(state, cursor);
            if content.is_empty() {
                if let Some(replayed) = take_danmaku_replay(
                    state,
                    opts.settings,
                    opts.reduced_motion,
                    lanes as u64,
                    0,
                    f64::INFINITY,
                ) {
                    if let Some(replayed_content) = replayed.get("content").and_then(Value::as_str)
                    {
                        content = replayed_content.to_string();
                        count = comments
                            .iter()
                            .find_map(|comment| {
                                let (text, count) = comment_content_and_count(comment);
                                (text == content).then_some(count)
                            })
                            .unwrap_or(1);
                    }
                }
            }
            if content.is_empty() {
                return changed;
            }
            let font_size = opts
                .settings
                .get("fontSize")
                .and_then(Value::as_f64)
                .unwrap_or(22.0);
            let line = danmaku_line(&content, count, font_size);
            let line_width = line.get("width").and_then(Value::as_f64).unwrap_or(0.0);
            let next_id = get_next_id(state);
            let x = if opts.reduced_motion {
                12.0
            } else if next_id == 0 {
                (opts.width - line_width - 12.0).max(12.0)
            } else {
                opts.width
            };
            let mut object = line.as_object().cloned().unwrap_or_default();
            object.insert("id".into(), json!(next_id));
            object.insert("content".into(), json!(content));
            object.insert("lane".into(), json!(lane));
            object.insert("x".into(), json!(x));
            object.insert("y".into(), json!(top + lane as f64 * line_height));
            object.insert("age".into(), json!(0.0));
            if let Some(items) = state.get_mut("items").and_then(Value::as_array_mut) {
                items.push(Value::Object(object));
            }
            set_next_id(state, next_id + 1);
            let density = opts
                .settings
                .get("density")
                .and_then(Value::as_str)
                .unwrap_or("normal");
            let cooldown_next = if opts.reduced_motion {
                REDUCED_MOTION_READ_SECONDS
            } else {
                comment_emit_interval(density)
            };
            set_cooldown(state, cooldown_next);
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod official_tests {
    use super::*;

    fn at(time: f64, text: &str) -> Value {
        json!({"time": time, "text": text, "color": "#FFFFFF", "mode": "scroll"})
    }

    fn play_to(state: &mut Value, list: &[Value], from: f64, to: f64, opts: &DanmakuOptions<'_>) {
        let step = 1.0 / 60.0;
        let mut time = from;
        while time <= to + 1e-9 {
            let clamped = time.min(to);
            advance_timed_danmaku(state, list, clamped, step, opts);
            time += step;
        }
    }

    #[test]
    fn official_source_labels_parse_and_lower_bound() {
        assert_eq!(normalize_danmaku_source("comments"), "comments");
        assert_eq!(normalize_danmaku_source("bad"), "official");
        assert_eq!(parse_danmaku_source(None), "official");
        assert_eq!(parse_danmaku_source(Some("\"comments\"")), "comments");
        assert_eq!(parse_danmaku_source(Some("bad")), "official");
        assert_eq!(serialize_danmaku_source("comments"), "\"comments\"");
        assert_eq!(SOURCE_LABELS[0], ("official", "时间轴弹幕"));
        let list = vec![at(1.0, "a"), at(3.0, "b"), at(3.5, "c"), at(9.0, "d")];
        assert_eq!(lower_bound_time(&list, 0.0), 0);
        assert_eq!(lower_bound_time(&list, 3.0), 1);
        assert_eq!(lower_bound_time(&list, 3.2), 2);
        assert_eq!(lower_bound_time(&list, 10.0), 4);
    }

    #[test]
    fn official_append_merges_dedups_sorts_groups_and_rejects_mismatch() {
        let series = "7503745441910017049";
        let vid = "7503780574541122622";
        let mut feed = create_official_feed(series, vid);
        let page = json!({"success": true, "series_id": series, "episode_id": vid,
            "items": [at(1.0, "好看"), at(4.0, "好看"), at(5.0, "其他"), at(7.0, "好看")]});
        append_official_page(&mut feed, &page).unwrap();
        append_official_page(&mut feed, &page).unwrap();
        assert_eq!(feed["danmaku"].as_array().unwrap().len(), 4);
        let grouped = feed["groupedDanmaku"].as_array().unwrap();
        assert_eq!(grouped[0]["time"], 1.0);
        assert_eq!(grouped[0]["text"], "好看");
        assert_eq!(grouped[0]["count"], 2);
        assert_eq!(grouped[1]["text"], "其他");
        assert_eq!(grouped[2]["text"], "好看");
        assert_eq!(grouped[2]["count"], 1);
        assert_eq!(feed["loaded"], true);

        let mut failed = create_official_feed(series, vid);
        append_official_page(&mut failed, &json!({"success": false, "series_id": series, "episode_id": vid, "items": [], "error": "弹幕接口不可用（HTTP 502）"})).unwrap();
        assert_eq!(failed["error"], "弹幕接口不可用（HTTP 502）");
        let mut mismatch = create_official_feed(series, vid);
        assert!(append_official_page(
            &mut mismatch,
            &json!({"success": true, "series_id": series, "episode_id": "999", "items": []})
        )
        .is_err());
        assert_eq!(mismatch["danmaku"].as_array().unwrap().len(), 0);
        assert!(append_official_page(
            &mut mismatch,
            &json!({"series_id": series, "episode_id": vid, "items": []})
        )
        .is_err());
        assert!(append_official_page(
            &mut mismatch,
            &json!({"success": true, "series_id": series, "episode_id": vid})
        )
        .is_err());

        let mut partial = create_official_feed(series, vid);
        append_official_page(&mut partial, &json!({"success": true, "series_id": series, "episode_id": vid, "items": [], "partial": true})).unwrap();
        assert!(partial["notice"].as_str().unwrap().contains("部分"));
        let mut truncated = create_official_feed(series, vid);
        append_official_page(&mut truncated, &json!({"success": true, "series_id": series, "episode_id": vid, "items": [], "truncated": true})).unwrap();
        assert!(truncated["notice"].as_str().unwrap().contains("限制"));
    }

    #[test]
    fn official_grouped_page_emits_only_when_due_and_does_not_redeliver_visible() {
        let series = "7503745441910017049";
        let vid = "7503780574541122622";
        let mut feed = create_official_feed(series, vid);
        let page = json!({"success": true, "series_id": series, "episode_id": vid,
            "items": [at(1.0, "好看"), at(4.0, "好看"), at(5.0, "其他"), at(7.0, "好看")]});
        append_official_page(&mut feed, &page).unwrap();
        let settings = default_danmaku_settings();
        let grouped = feed["groupedDanmaku"].as_array().unwrap().clone();
        let opts = DanmakuOptions::new(800.0, 600.0, &settings, false);
        {
            let state = feed.get_mut("animation").unwrap();
            assert!(advance_timed_danmaku(state, &grouped, 1.0, 0.016, &opts));
            assert_eq!(state["items"][0]["text"], "好看 × 2");
            assert_eq!(state["items"][0]["content"], "好看");
            assert!(state["items"][0]["width"].as_f64().unwrap() >= 6.0 * 22.0);
        }
        append_official_page(&mut feed, &page).unwrap();
        let grouped = feed["groupedDanmaku"].as_array().unwrap().clone();
        {
            let state = feed.get_mut("animation").unwrap();
            advance_timed_danmaku(state, &grouped, 1.0, 0.016, &opts);
            assert_eq!(state["items"].as_array().unwrap().len(), 1);
        }
        let mut state = create_official_feed(series, vid)["animation"].clone();
        let list = vec![at(10.0, "十秒")];
        play_to(&mut state, &list, 0.0, 5.0, &opts);
        assert_eq!(state["items"].as_array().unwrap().len(), 0);
        play_to(&mut state, &list, 5.0, 10.05, &opts);
        assert_eq!(state["items"][0]["text"], "十秒");
    }

    #[test]
    fn official_dense_sparse_lanes_and_stale_filter_behavior() {
        let settings = default_danmaku_settings();
        let opts = DanmakuOptions::new(800.0, 600.0, &settings, false);
        let mut state = create_official_feed("s", "v")["animation"].clone();
        let list = vec![at(0.0, "早就过去了"), at(20.0, "正常")];
        advance_timed_danmaku(&mut state, &list, 20.0, 0.016, &opts);
        assert_eq!(state["items"][0]["text"], "正常");
        let blocked_settings = normalize_danmaku_settings(Some(&json!({"blockedWords": "屏蔽我"})));
        let blocked_opts = DanmakuOptions::new(800.0, 600.0, &blocked_settings, false);
        let mut state = create_official_feed("s", "v")["animation"].clone();
        let list = vec![at(0.0, "屏蔽我"), at(0.0, "正常")];
        advance_timed_danmaku(&mut state, &list, 0.0, 0.016, &blocked_opts);
        assert_eq!(state["items"][0]["text"], "正常");
        let mut state = create_official_feed("s", "v")["animation"].clone();
        assert!(!advance_timed_danmaku(&mut state, &[], 1.0, 0.016, &opts));
        let tiny = DanmakuOptions::new(10.0, 10.0, &settings, false);
        assert!(!advance_timed_danmaku(
            &mut state,
            &[at(0.0, "x")],
            1.0,
            0.016,
            &tiny
        ));
        let mut pause_state = create_official_feed("s", "v")["animation"].clone();
        let pause_list = vec![at(0.0, "停住")];
        advance_timed_danmaku(&mut pause_state, &pause_list, 0.0, 0.016, &opts);
        play_to(&mut pause_state, &pause_list, 0.0, 1.0, &opts);
        let x = pause_state["items"][0]["x"].as_f64().unwrap();
        advance_timed_danmaku(&mut pause_state, &pause_list, 1.0, 0.0, &opts);
        assert_eq!(pause_state["items"][0]["x"].as_f64().unwrap(), x);
        let mut state = create_official_feed("s", "v")["animation"].clone();
        let long = "字".repeat(120);
        advance_timed_danmaku(&mut state, &[at(0.0, &long)], 0.0, 0.016, &opts);
        assert_eq!(
            state["items"][0]["text"].as_str().unwrap().chars().count(),
            80
        );
        assert_eq!(state["items"][0]["content"], long);
    }

    #[test]
    fn official_density_counts_and_lane_head_gap_reuse() {
        let settings = default_danmaku_settings();
        let full_opts = DanmakuOptions::new(1987.0, 1248.0, &settings, false);
        let list: Vec<Value> = (0..80).map(|_| at(0.0, &"长".repeat(70))).collect();
        let mut counts = Vec::new();
        for density in ["sparse", "normal", "dense"] {
            let settings =
                normalize_danmaku_settings(Some(&json!({"density": density, "area": "full"})));
            let opts = DanmakuOptions::new(1987.0, 1248.0, &settings, false);
            let mut state = create_official_feed("s", "v")["animation"].clone();
            play_to(&mut state, &list, 0.0, 1.0, &opts);
            counts.push(state["nextId"].as_u64().unwrap());
        }
        assert!(counts[0] >= 3 && counts[1] >= 6 && counts[2] >= 15);
        assert!(counts[0] < counts[1] && counts[1] < counts[2]);
        let dense = normalize_danmaku_settings(Some(
            &json!({"area": "half", "density": "dense", "fontSize": 20, "opacity": 25, "speed": 2}),
        ));
        let opts = DanmakuOptions::new(1987.0, 1248.0, &dense, false);
        let short_list: Vec<Value> = (0..10)
            .map(|i| at(i as f64 * 0.7, &format!("弹幕{i}")))
            .collect();
        let mut state = create_official_feed("s", "v")["animation"].clone();
        play_to(&mut state, &short_list, 0.0, 6.4, &opts);
        assert_eq!(state["nextId"].as_u64().unwrap(), 10);
        let items = state["items"].as_array().unwrap().clone();
        assert_eq!(
            items
                .iter()
                .map(|i| i["content"].as_str().unwrap())
                .collect::<Vec<_>>(),
            short_list
                .iter()
                .map(|i| i["text"].as_str().unwrap())
                .collect::<Vec<_>>()
        );
        let lanes: std::collections::HashSet<_> =
            items.iter().map(|i| i["lane"].as_u64().unwrap()).collect();
        assert_eq!(lanes.len(), 1);
        for index in 1..items.len() {
            let older = &items[index - 1];
            let newer = &items[index];
            let gap = newer["x"].as_f64().unwrap()
                - older["x"].as_f64().unwrap()
                - older["width"].as_f64().unwrap();
            assert!(gap >= 24.0 - 1e-6 && gap <= 45.0, "gap={gap}");
        }
        let _ = full_opts;
    }

    #[test]
    fn official_seek_forward_backward_replay_and_visibility() {
        let settings = default_danmaku_settings();
        let opts = DanmakuOptions::new(800.0, 600.0, &settings, false);
        let mut state = create_official_feed("s", "v")["animation"].clone();
        let list = vec![at(1.0, "keep rolling")];
        advance_timed_danmaku(&mut state, &list, 1.0, 0.016, &opts);
        let id = state["items"][0]["id"].clone();
        advance_timed_danmaku(&mut state, &list, 0.5, 0.0, &opts);
        advance_timed_danmaku(&mut state, &list, 1.0, 0.5, &opts);
        assert_eq!(state["items"].as_array().unwrap().len(), 1);
        assert_eq!(state["items"][0]["id"], id);

        let mut state = create_official_feed("s", "v")["animation"].clone();
        let list = vec![at(1.0, "a"), at(2.0, "b"), at(30.0, "c")];
        play_to(&mut state, &list, 0.0, 3.0, &opts);
        assert_eq!(state["items"].as_array().unwrap().len(), 2);
        assert_eq!(state["cursor"], 2);
        advance_timed_danmaku(&mut state, &list, 1.5, 0.0, &opts);
        assert_eq!(state["items"].as_array().unwrap().len(), 2);
        assert_eq!(state["cursor"], 1);

        let mut state = create_official_feed("s", "v")["animation"].clone();
        let list: Vec<Value> = (0..200)
            .map(|i| at(i as f64 + 1.0, &format!("弹幕{}", i + 1)))
            .collect();
        play_to(&mut state, &list, 0.0, 2.0, &opts);
        let resume_at = lower_bound_time(&list, 150.0);
        advance_timed_danmaku(&mut state, &list, 150.0, 0.016, &opts);
        assert!(state["items"].as_array().unwrap().len() <= 4);
        let cursor = state["cursor"].as_u64().unwrap() as usize;
        assert!(cursor >= resume_at && cursor <= resume_at + 4);

        let dense_settings =
            normalize_danmaku_settings(Some(&json!({"density": "dense", "speed": 2})));
        let dense_opts = DanmakuOptions::new(500.0, 300.0, &dense_settings, false);
        let mut state = create_official_feed("s", "v")["animation"].clone();
        let list = vec![
            at(0.0, "甲"),
            at(0.2, "乙"),
            at(0.4, "丙"),
            at(20.0, "新内容"),
        ];
        let mut replayed = false;
        for frame in 0..2400 {
            let time = frame as f64 / 60.0;
            advance_timed_danmaku(&mut state, &list, time, 1.0 / 60.0, &dense_opts);
            if time > 1.0 {
                assert!(!state["items"].as_array().unwrap().is_empty());
            }
            let items = state["items"].as_array().unwrap();
            let unique: std::collections::HashSet<_> = items
                .iter()
                .map(|i| i["content"].as_str().unwrap())
                .collect();
            assert_eq!(unique.len(), items.len());
            for item in items {
                assert!(item["entry"]["time"].as_f64().unwrap() <= time);
                if item["entry"]["time"] == list[0]["time"] && item["id"].as_u64().unwrap() > 0 {
                    replayed = true;
                }
            }
        }
        assert!(replayed);
        assert_eq!(state["cursor"].as_u64().unwrap() as usize, list.len());
    }

    #[test]
    fn official_resume_seeds_history_and_sparse_replay_and_reduced_motion() {
        let settings = default_danmaku_settings();
        let opts = DanmakuOptions::new(800.0, 600.0, &settings, false);
        let list = vec![
            at(25.484, "真实0"),
            at(64.009, "真实1"),
            at(78.148, "真实2"),
            at(78.694, "真实3"),
        ];
        let dense = normalize_danmaku_settings(Some(&json!({"density": "dense"})));
        let opts = DanmakuOptions::new(800.0, 600.0, &dense, false);
        let mut state = create_official_feed("s", "v")["animation"].clone();
        advance_timed_danmaku(&mut state, &list, 52.0, 0.0, &opts);
        assert_eq!(state["items"].as_array().unwrap().len(), 0);
        advance_timed_danmaku(&mut state, &list, 52.016, 0.016, &opts);
        assert_eq!(state["items"].as_array().unwrap().len(), 1);
        assert_eq!(state["items"][0]["entry"]["time"], 25.484);
        play_to(&mut state, &list, 52.032, 64.1, &opts);
        assert!(state["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["entry"]["time"] == 64.009));

        let list: Vec<Value> = vec![at(0.1, "早期"), at(0.2, "早期"), at(0.3, "屏蔽")]
            .into_iter()
            .chain((0..20).map(|i| at(1.0 + i as f64, &format!("历史{i}"))))
            .chain(std::iter::once(at(80.0, "未来")))
            .collect();
        let blocked =
            normalize_danmaku_settings(Some(&json!({"density": "dense", "blockedWords": "屏蔽"})));
        let blocked_opts = DanmakuOptions::new(800.0, 600.0, &blocked, false);
        let mut state = create_official_feed("s", "v")["animation"].clone();
        advance_timed_danmaku(&mut state, &list, 0.5, 0.016, &blocked_opts);
        assert_eq!(state["items"][0]["content"], "早期");
        assert_eq!(
            state["replayQueue"]
                .as_array()
                .map(|a| a.len())
                .unwrap_or(0),
            0
        );
        state["lastTime"] = Value::Null;
        state["items"] = json!([]);
        state["replayQueue"] = json!([]);
        advance_timed_danmaku(&mut state, &list, 52.0, 0.016, &blocked_opts);
        assert_eq!(state["items"].as_array().unwrap().len(), 1);
        assert!(
            state["items"].as_array().unwrap().len()
                + state["replayQueue"]
                    .as_array()
                    .map(|a| a.len())
                    .unwrap_or(0)
                <= 6
        );
        assert!(state["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["content"] != "屏蔽" && i["entry"]["time"].as_f64().unwrap() < 52.0));

        for (density, expected) in [("sparse", 1usize), ("normal", 3usize), ("dense", 6usize)] {
            let set = normalize_danmaku_settings(Some(&json!({"density": density})));
            let opts = DanmakuOptions::new(800.0, 600.0, &set, false);
            let list: Vec<Value> = (0..8).map(|i| at(i as f64, &format!("历史{i}"))).collect();
            let mut state = create_official_feed("s", "v")["animation"].clone();
            advance_timed_danmaku(
                &mut state,
                &list,
                52.0,
                0.016,
                &DanmakuOptions::new(800.0, 600.0, &set, false).with_emitting(false),
            );
            assert_eq!(state["items"].as_array().unwrap().len(), 0);
            assert_eq!(
                state["replayQueue"]
                    .as_array()
                    .map(|a| a.len())
                    .unwrap_or(0),
                0
            );
            play_to(&mut state, &list, 52.0, 53.0, &opts);
            assert_eq!(
                state["items"].as_array().unwrap().len(),
                expected,
                "density={density}"
            );
        }
        let mut reduced = create_official_feed("s", "v")["animation"].clone();
        let reduced_settings = default_danmaku_settings();
        let reduced_opts = DanmakuOptions::new(800.0, 600.0, &reduced_settings, true);
        let list: Vec<Value> = (0..8).map(|i| at(i as f64, &format!("历史{i}"))).collect();
        advance_timed_danmaku(&mut reduced, &list, 52.0, 0.016, &reduced_opts);
        assert_eq!(reduced["items"].as_array().unwrap().len(), 0);
        assert_eq!(
            reduced["replayQueue"]
                .as_array()
                .map(|a| a.len())
                .unwrap_or(0),
            0
        );
    }

    #[test]
    fn official_reduced_motion_status_and_resize() {
        let settings = default_danmaku_settings();
        let reduced_opts = DanmakuOptions::new(800.0, 600.0, &settings, true);
        let mut state = create_official_feed("s", "v")["animation"].clone();
        let list = vec![at(0.0, "一"), at(0.1, "二")];
        advance_timed_danmaku(&mut state, &list, 0.0, 0.016, &reduced_opts);
        assert_eq!(state["items"].as_array().unwrap().len(), 1);
        let first_id = state["items"][0]["id"].clone();
        assert_eq!(state["items"][0]["x"], 12.0);
        play_to(&mut state, &list, 0.0, 8.0, &reduced_opts);
        assert_eq!(state["items"].as_array().unwrap().len(), 1);
        assert_ne!(state["items"][0]["id"], first_id);
        assert_eq!(state["items"][0]["x"], 12.0);

        let base = json!({"source": "official", "supported": true, "enabled": true, "active": true, "visible": true, "loading": false, "notice": "", "loaded": true, "count": 0});
        let status = |patch: Value| {
            let mut data = base.clone();
            if let Some(obj) = patch.as_object() {
                for (k, v) in obj {
                    data[k] = v.clone();
                }
            }
            resolve_danmaku_status(&data)
        };
        assert_eq!(
            status(json!({"error": "弹幕接口不可用（HTTP 502）"})),
            "弹幕接口不可用（HTTP 502）"
        );
        assert_eq!(status(json!({"error": ""})), "本集暂无弹幕");
        assert!(status(json!({"count": 12, "notice": "上游仅返回部分结果"}))
            .contains("已载入 12 条弹幕"));
        assert!(status(json!({"count": 12, "notice": "上游仅返回部分结果"}))
            .contains("上游仅返回部分结果"));
        assert!(status(json!({"enabled": false})).contains("开启后"));
        assert!(status(json!({"supported": false})).contains("仅红果来源"));
        assert!(status(json!({"active": false})).contains("播放本集后"));
        assert_eq!(status(json!({"visible": false})), "");
        assert!(status(json!({"error": "", "loaded": false})).contains("正在加载"));
        assert!(status(json!({"source": "comments", "supported": false})).contains("评论弹幕"));

        let small = DanmakuOptions::new(800.0, 600.0, &settings, false);
        let full = DanmakuOptions::new(1987.0, 1248.0, &settings, false);
        let mut state = create_official_feed("s", "v")["animation"].clone();
        let list: Vec<Value> = (0..8).map(|i| at(i as f64, &format!("保留{i}"))).collect();
        play_to(&mut state, &list, 0.0, 5.0, &small);
        let ids: Vec<Value> = state["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].clone())
            .collect();
        let cursor = state["cursor"].clone();
        let last_time = state["lastTime"].clone();
        for (before, after) in [(&small, &full), (&full, &small)] {
            assert!(resize_danmaku(&mut state, before, after));
            let new_ids: Vec<Value> = state["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["id"].clone())
                .collect();
            assert_eq!(new_ids, ids);
            assert_eq!(state["cursor"], cursor);
            assert_eq!(state["lastTime"], last_time);
            assert!(state["items"].as_array().unwrap().iter().any(|i| {
                let x = i["x"].as_f64().unwrap();
                x < after.width && x + i["width"].as_f64().unwrap() > 0.0
            }));
            advance_timed_danmaku(&mut state, &list, last_time.as_f64().unwrap(), 0.0, after);
            let after_ids: Vec<Value> = state["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["id"].clone())
                .collect();
            assert_eq!(after_ids, ids);
        }
    }

    #[test]
    fn comment_scheduler_bounds_lanes_clamps_gaps_and_keeps_consumption() {
        let settings = default_danmaku_settings();
        let opts = DanmakuOptions::new(500.0, 300.0, &settings, false);
        let mut state = json!({"items": [], "cursor": 0, "nextId": 0, "cooldown": 0});
        let comments = vec![
            Value::String("短评论".into()),
            Value::String("长".repeat(79)),
        ];
        for _ in 0..600 {
            advance_danmaku(&mut state, &comments, 0.1, &opts);
            let items = state["items"].as_array().unwrap();
            assert!(items.len() <= 3);
            let lanes: std::collections::HashSet<_> =
                items.iter().map(|i| i["lane"].as_u64().unwrap()).collect();
            assert_eq!(lanes.len(), items.len());
        }
        let fresh: Vec<Value> = (0..100).map(|i| Value::String(i.to_string())).collect();
        advance_danmaku(&mut state, &fresh, 0.1, &opts);
        let x = state["items"][0]["x"].as_f64().unwrap();
        advance_danmaku(&mut state, &fresh, 0.0, &opts);
        assert_eq!(state["items"][0]["x"].as_f64().unwrap(), x);
        advance_danmaku(&mut state, &fresh, 100.0, &opts);
        assert!(x - state["items"][0]["x"].as_f64().unwrap() <= 34.0);

        let reduced_opts = DanmakuOptions::new(500.0, 300.0, &settings, true);
        let mut state = json!({"items": [], "cursor": 0, "nextId": 0, "cooldown": 0});
        let list = vec![Value::String("一".into()), Value::String("二".into())];
        advance_danmaku(&mut state, &list, 0.1, &reduced_opts);
        let first_id = state["items"][0]["id"].clone();
        for _ in 0..70 {
            advance_danmaku(&mut state, &list, 0.1, &reduced_opts);
        }
        assert_eq!(state["items"].as_array().unwrap().len(), 1);
        assert_ne!(state["items"][0]["id"], first_id);
        assert_eq!(state["items"][0]["x"], 12.0);
    }

    #[test]
    fn comment_resize_replay_append_and_density() {
        let settings =
            normalize_danmaku_settings(Some(&json!({"area": "full", "density": "dense"})));
        let large = DanmakuOptions::new(1987.0, 1248.0, &settings, false);
        let small = DanmakuOptions::new(500.0, 300.0, &settings, false);
        let mut state = json!({"items": [], "cursor": 0, "nextId": 0, "cooldown": 0});
        let comments: Vec<Value> = vec![Value::String("长".repeat(60)); 40];
        for _ in 0..70 {
            advance_danmaku(&mut state, &comments, 0.1, &large);
        }
        let cursor = state["cursor"].clone();
        assert!(state["items"].as_array().unwrap().len() > 6);
        let zero = DanmakuOptions::new(0.0, 300.0, &settings, false);
        assert!(!resize_danmaku(&mut state, &large, &zero));
        assert!(resize_danmaku(&mut state, &large, &small));
        assert!(!state["items"].as_array().unwrap().is_empty());
        assert_eq!(state["cursor"], cursor);
        for item in state["items"].as_array().unwrap() {
            assert!(
                item["y"].as_f64().unwrap() + settings["fontSize"].as_f64().unwrap() * 1.25
                    <= 300.0 - 76.0
            );
            assert!(
                item["x"].as_f64().unwrap() < 500.0
                    && item["x"].as_f64().unwrap() + item["width"].as_f64().unwrap() > 0.0
            );
        }
        let items = state["items"].as_array().unwrap();
        for i in 0..items.len() {
            for j in i + 1..items.len() {
                let a = &items[i];
                let b = &items[j];
                assert!(
                    a["lane"] != b["lane"]
                        || a["x"].as_f64().unwrap()
                            >= b["x"].as_f64().unwrap() + b["width"].as_f64().unwrap() + 24.0
                        || b["x"].as_f64().unwrap()
                            >= a["x"].as_f64().unwrap() + a["width"].as_f64().unwrap() + 24.0
                );
            }
        }

        let reduced_settings = default_danmaku_settings();
        let reduced_opts = DanmakuOptions::new(500.0, 300.0, &reduced_settings, true);
        let mut state = json!({"items": [], "cursor": 0, "nextId": 0, "cooldown": 0});
        let list = vec![
            Value::String("first".into()),
            Value::String("second".into()),
        ];
        for _ in 0..200 {
            advance_danmaku(&mut state, &list, 0.1, &reduced_opts);
        }
        assert_eq!(state["cursor"], 2);
        assert_eq!(state["items"].as_array().unwrap().len(), 0);
        let appended = vec![
            Value::String("first".into()),
            Value::String("second".into()),
            Value::String("third".into()),
        ];
        advance_danmaku(&mut state, &appended, 0.1, &reduced_opts);
        assert_eq!(state["items"][0]["text"], "third");

        let mut counts = Vec::new();
        for density in ["sparse", "normal", "dense"] {
            let set =
                normalize_danmaku_settings(Some(&json!({"density": density, "area": "full"})));
            let opts = DanmakuOptions::new(1987.0, 1248.0, &set, false);
            let mut state = json!({"items": [], "cursor": 0, "nextId": 0, "cooldown": 0});
            let comments: Vec<Value> = (0..40)
                .map(|i| Value::String(format!("comment {i}")))
                .collect();
            for _ in 0..120 {
                advance_danmaku(&mut state, &comments, 1.0 / 60.0, &opts);
            }
            let items = state["items"].as_array().unwrap();
            let unique: std::collections::HashSet<_> = items
                .iter()
                .map(|i| i["content"].as_str().unwrap())
                .collect();
            assert_eq!(unique.len(), items.len());
            counts.push(state["nextId"].as_u64().unwrap());
        }
        assert!(counts[0] >= 3 && counts[1] >= 4 && counts[2] >= 8);
        assert!(counts[0] < counts[1] && counts[1] < counts[2]);
    }

    #[test]
    fn comment_filter_feed_limited_source_and_rotation() {
        let settings = default_danmaku_settings();
        assert!(comment_is_blocked(
            &format!("{}{}", "普通内容".repeat(30), "台独"),
            &settings
        ));
        let custom = normalize_danmaku_settings(Some(
            &json!({"sensitiveFilter": false, "blockedWords": "  MyWORD\n自定义词  "}),
        ));
        assert!(comment_is_blocked("含有 myword 的评论", &custom));
        assert!(!comment_is_blocked("含有台独的评论", &custom));
        let opts = DanmakuOptions::new(500.0, 300.0, &settings, true);
        let mut state = json!({"items": [], "cursor": 0, "nextId": 0, "cooldown": 0});
        let comments = vec![
            json!({"content": format!("{}{}", "普通内容".repeat(30), "台独")}),
            json!({"content": "正常评论"}),
        ];
        advance_danmaku(&mut state, &comments, 0.1, &opts);
        assert_eq!(state["items"][0]["text"], "正常评论");
        assert_eq!(state["cursor"], 2);

        let mut feed = create_comment_feed("123456", "654321");
        let original = format!("{} END", "字".repeat(100));
        append_comment_page(&mut feed, &json!({"success": true, "series_id": "123456", "episode_id": "654321",
            "items": [{"id": "a", "content": original}, {"id": "b", "content": "  正常\n评论  "}, {"content": ""}, {"content": 3}],
            "has_more": false, "next_cursor": null, "source_limited": true, "notice": "官网仅提供部分评论"}), &settings).unwrap();
        assert_eq!(feed["sourceLimited"], true);
        assert_eq!(feed["notice"], "官网仅提供部分评论");
        assert_eq!(feed["hasMore"], false);
        assert_eq!(feed["comments"][0]["content"], original);
        assert_eq!(feed["comments"][1]["content"], "正常 评论");
        assert_eq!(feed["comments"].as_array().unwrap().len(), 2);
        let feed_opts = DanmakuOptions::new(500.0, 300.0, &settings, true);
        {
            let comments = feed["comments"].as_array().unwrap().clone();
            let animation = feed.get_mut("animation").unwrap();
            advance_danmaku(animation, &comments, 0.1, &feed_opts);
            assert_eq!(
                animation["items"][0]["text"]
                    .as_str()
                    .unwrap()
                    .chars()
                    .count(),
                80
            );
        }

        let rotation_settings =
            normalize_danmaku_settings(Some(&json!({"density": "dense", "speed": 2})));
        let rotation_opts = DanmakuOptions::new(500.0, 300.0, &rotation_settings, false);
        let mut state = json!({"items": [], "cursor": 0, "nextId": 0, "cooldown": 0});
        let comments: Vec<Value> = vec![
            Value::String("甲".into()),
            Value::String("乙".into()),
            Value::String("丙".into()),
        ];
        for frame in 0..1800 {
            advance_danmaku(&mut state, &comments, 1.0 / 60.0, &rotation_opts);
            if frame > 60 {
                assert!(!state["items"].as_array().unwrap().is_empty());
            }
            let items = state["items"].as_array().unwrap();
            let unique: std::collections::HashSet<_> = items
                .iter()
                .map(|i| i["content"].as_str().unwrap())
                .collect();
            assert_eq!(unique.len(), items.len());
        }
        assert!(state["nextId"].as_u64().unwrap() > 3);
        let mut comments4 = comments.clone();
        comments4.push(Value::String("新内容".into()));
        for _ in 0..60 {
            advance_danmaku(&mut state, &comments4, 1.0 / 60.0, &rotation_opts);
        }
        assert_eq!(state["cursor"], 4);
        assert!(state["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["content"] == "新内容"));
        let before = state.to_string();
        advance_danmaku(&mut state, &comments4, 0.0, &rotation_opts);
        assert_eq!(state.to_string(), before);
        state["items"] = json!([]);
        let blocked_settings = normalize_danmaku_settings(Some(
            &json!({"density": "dense", "speed": 2, "blockedWords": "甲,乙,丙,新内容"}),
        ));
        let blocked_opts = DanmakuOptions::new(500.0, 300.0, &blocked_settings, false);
        for _ in 0..600 {
            advance_danmaku(&mut state, &comments4, 1.0 / 60.0, &blocked_opts);
        }
        assert_eq!(state["items"].as_array().unwrap().len(), 0);
    }
}
