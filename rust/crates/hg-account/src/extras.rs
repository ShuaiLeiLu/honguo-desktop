use regex::Regex;
use serde_json::{json, Map, Value};

pub fn valid_numeric_id(value: Option<&Value>, min_len: usize, max_len: usize) -> String {
    let text = match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(v) => v.to_string(),
    };
    let text = text.trim();
    let b = text.as_bytes();
    if b.len() < min_len || b.len() > max_len {
        return String::new();
    }
    if b[0] == b'0' || !b.iter().all(|c| c.is_ascii_digit()) {
        return String::new();
    }
    text.to_string()
}

pub fn clean_text(value: Option<&Value>, limit: usize) -> String {
    let raw = match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
    };
    let re = Regex::new(r"<[^>]*>").unwrap();
    let s = re.replace_all(&raw, "");
    let s = s
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    let s = Regex::new(r"\s+")
        .unwrap()
        .replace_all(&s, " ")
        .trim()
        .to_string();
    s.chars().take(limit).collect()
}

pub fn check_no_control_chars(text: &str) -> Result<(), String> {
    for ch in text.encode_utf16() {
        if (ch < 32 && ch != 10) || (ch >= 127 && ch < 160) {
            return Err("内容包含不支持的控制字符".into());
        }
    }
    Ok(())
}

fn code_string(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => Some(v.to_string()),
    }
}

pub fn assert_ok_code(payload: &Value, fallback: &str) -> Result<Value, String> {
    let obj = payload
        .as_object()
        .ok_or_else(|| format!("{fallback}：响应格式异常"))?;
    let data = obj.get("data").cloned().unwrap_or(Value::Null);
    let data_err = data
        .as_object()
        .and_then(|d| d.get("error_code"))
        .and_then(code_string)
        .filter(|c| c != "0");
    let code = data_err.or_else(|| {
        obj.get("code")
            .and_then(code_string)
            .or_else(|| obj.get("error_code").and_then(code_string))
    });
    if let Some(c) = code {
        if c != "0" {
            let safe = Regex::new(r"^-?\d{1,6}$").unwrap().is_match(&c);
            return Err(format!(
                "{fallback}{}",
                if safe {
                    format!("（错误码 {c}）")
                } else {
                    String::new()
                }
            ));
        }
    }
    Ok(data)
}

pub fn build_create_folder_payload(name: &str) -> Result<Value, String> {
    let trimmed = clean_text(Some(&Value::String(name.into())), 20);
    if trimmed.is_empty() {
        return Err("收藏夹名称不能为空".into());
    }
    Ok(json!({"operate_type": 1, "operate_data": {"folder_name": trimmed}}))
}

pub fn build_rename_folder_payload(folder_id: &str, name: &str) -> Result<String, String> {
    let fid = valid_numeric_id(Some(&Value::String(folder_id.into())), 1, 30);
    let trimmed = clean_text(Some(&Value::String(name.into())), 20);
    if fid.is_empty() {
        return Err("收藏夹编号无效".into());
    }
    if trimmed.is_empty() {
        return Err("收藏夹名称不能为空".into());
    }
    let encoded = serde_json::to_string(&trimmed).unwrap();
    Ok(format!(
        "{{\"operate_type\":3,\"operate_data\":{{\"folder_id\":{fid},\"folder_name\":{encoded}}}}}"
    ))
}

pub fn build_delete_folders_payload(folder_ids: &[String]) -> Result<String, String> {
    let mut ids: Vec<String> = Vec::new();
    for id in folder_ids {
        let v = valid_numeric_id(Some(&Value::String(id.clone())), 1, 30);
        if !v.is_empty() && !ids.contains(&v) {
            ids.push(v);
        }
    }
    if ids.is_empty() || ids.len() > 20 {
        return Err("请选择要删除的收藏夹".into());
    }
    Ok(format!(
        "{{\"operate_type\":2,\"operate_data\":{{\"folder_ids\":[{}]}}}}",
        ids.join(",")
    ))
}

pub fn build_series_like_payload(
    series_id: &str,
    video_id: &str,
    liked: bool,
) -> Result<Value, String> {
    let sid = valid_numeric_id(Some(&Value::String(series_id.into())), 6, 30);
    if sid.is_empty() {
        return Err("剧集编号无效".into());
    }
    let vid = if video_id.is_empty() {
        String::new()
    } else {
        valid_numeric_id(Some(&Value::String(video_id.into())), 6, 30)
    };
    let target = if vid.is_empty() {
        sid.clone()
    } else {
        vid.clone()
    };
    let target_val = if target.chars().all(|c| c.is_ascii_digit()) && target.len() <= 15 {
        json!(target.parse::<u64>().unwrap_or(0))
    } else {
        json!(target)
    };
    Ok(json!({
        "action_type": if liked {3} else {4},
        "object_type": 6,
        "object_id": target_val,
        "book_id": sid,
        "video_id": target,
        "action_category": 0,
        "action_reason_remark": "",
        "has_aigc_content": false,
        "modify_count": 1,
        "business_param": {"shark_param": {
            "enter_from": "ShortSeriesDetailActivity",
            "previous_page": "MainFragmentActivity",
            "page_list": "MainFragmentActivity,ShortSeriesDetailActivity"
        }}
    }))
}

pub fn build_reservation_payload(item_id: &str, reserved: bool) -> Result<Value, String> {
    let id = valid_numeric_id(Some(&Value::String(item_id.into())), 6, 30);
    if id.is_empty() {
        return Err("预约剧集编号无效".into());
    }
    Ok(json!({
        "item_id": id, "item_type": 1, "op_type": if reserved {1} else {2}, "wish_list_all_del": 0,
        "shark_param": {"enter_from": "BulletActivity", "previous_page": "MainFragmentActivity", "page_list": "MainFragmentActivity,BulletActivity"}
    }))
}

fn num_or_zero(v: Option<f64>) -> f64 {
    v.unwrap_or(0.0)
}

pub fn build_publish_payload(
    kind: &str,
    series_id: &str,
    video_id: &str,
    text: &str,
    offset_ms: f64,
    duration_ms: f64,
    reply_comment_id: Option<&str>,
    reply_reply_id: Option<&str>,
    reply_user_id: Option<&str>,
) -> Result<(String, Value), String> {
    if !["comments", "danmaku", "replies", "danmaku-replies"].contains(&kind) {
        return Err("不支持的发送类型".into());
    }
    let sid = valid_numeric_id(Some(&Value::String(series_id.into())), 6, 30);
    let vid = valid_numeric_id(Some(&Value::String(video_id.into())), 6, 30);
    if sid.is_empty() || vid.is_empty() {
        return Err("剧集或分集编号无效，请重新打开播放器".into());
    }
    check_no_control_chars(text)?;
    let trimmed = text.trim();
    let max_len = if kind == "danmaku" || kind == "danmaku-replies" {
        50
    } else {
        500
    };
    let len = trimmed.encode_utf16().count();
    if trimmed.is_empty() || len > max_len {
        return Err(if max_len == 50 {
            "弹幕需为 1–50 字".into()
        } else {
            "评论需为 1–500 字".into()
        });
    }
    let raw_offset = num_or_zero(Some(offset_ms)).max(0.0).floor();
    let duration = num_or_zero(Some(duration_ms)).max(0.0).floor();
    let is_dm = kind == "danmaku" || kind == "danmaku-replies";
    if is_dm && duration > 0.0 && raw_offset > duration + 5000.0 {
        return Err("弹幕时间位置超出本集时长".into());
    }
    let offset = if is_dm && duration > 0.0 && raw_offset >= duration {
        (duration - 1.0).max(0.0)
    } else {
        raw_offset
    };
    if kind == "replies" || kind == "danmaku-replies" {
        let cid = valid_numeric_id(
            reply_comment_id.map(|s| Value::String(s.into())).as_ref(),
            5,
            30,
        );
        if cid.is_empty() {
            return Err("回复对象无效".into());
        }
        let dm_reply = kind == "danmaku-replies";
        let mut bp = Map::new();
        bp.insert("book_id".into(), json!(sid));
        bp.insert("ignore_urge_rule".into(), json!(false));
        bp.insert("text_feature".into(), json!({}));
        bp.insert("has_aigc_content".into(), json!(false));
        bp.insert("offset".into(), json!(if dm_reply { offset } else { 0.0 }));
        bp.insert("log_extra".into(), json!({}));
        if dm_reply {
            bp.insert("shark_param".into(), json!({"enter_from":"MainFragmentActivity","previous_page":"","page_list":"MainFragmentActivity"}));
        }
        let mut body = Map::new();
        body.insert("aid".into(), json!(8662));
        body.insert("group_id".into(), json!(vid));
        body.insert("group_type".into(), json!(30));
        body.insert("data_type".into(), json!(if dm_reply { 20 } else { 4 }));
        body.insert(
            "commit_source".into(),
            json!(if dm_reply { 1501 } else { 9 }),
        );
        body.insert("text".into(), json!(trimmed));
        body.insert("reply_to_comment_id".into(), json!(cid));
        body.insert("business_param".into(), Value::Object(bp));
        if !dm_reply {
            if let Some(r) = reply_reply_id {
                let rid = if r.is_empty() {
                    String::new()
                } else {
                    valid_numeric_id(Some(&Value::String(r.into())), 5, 30)
                };
                if !rid.is_empty() {
                    body.insert("reply_to_reply_id".into(), json!(rid));
                }
            }
        }
        if let Some(u) = reply_user_id {
            let uid = if u.is_empty() {
                String::new()
            } else {
                valid_numeric_id(Some(&Value::String(u.into())), 5, 30)
            };
            if !uid.is_empty() {
                body.insert("reply_to_userid".into(), json!(uid));
            }
        }
        return Ok((
            "/novel/commentapi/reply/add/v1/".into(),
            Value::Object(body),
        ));
    }
    let dm = kind == "danmaku";
    let mut bp = Map::new();
    bp.insert("book_id".into(), json!(sid));
    bp.insert("ignore_urge_rule".into(), json!(false));
    bp.insert("offset".into(), json!(if dm { offset } else { 0.0 }));
    if !dm {
        bp.insert("text_feature".into(), json!({}));
        bp.insert("has_aigc_content".into(), json!(false));
        bp.insert("preset_text_id".into(), json!(""));
        bp.insert("log_extra".into(), json!({}));
    }
    let mut body = Map::new();
    body.insert("aid".into(), json!(8662));
    body.insert("group_id".into(), json!(vid));
    body.insert("group_type".into(), json!(30));
    body.insert("data_type".into(), json!(if dm { 20 } else { 4 }));
    body.insert("commit_source".into(), json!(if dm { 1500 } else { 3 }));
    body.insert("text".into(), json!(trimmed));
    body.insert("business_param".into(), Value::Object(bp));
    Ok((
        "/novel/commentapi/comment/add/v1/".into(),
        Value::Object(body),
    ))
}

pub fn build_comment_like_payload(
    kind: &str,
    comment_id: &str,
    video_id: &str,
    liked: bool,
) -> Result<Value, String> {
    let cid = valid_numeric_id(Some(&Value::String(comment_id.into())), 5, 30);
    if cid.is_empty() {
        return Err("评论或弹幕编号无效".into());
    }
    if kind == "danmaku" {
        let vid = valid_numeric_id(Some(&Value::String(video_id.into())), 6, 30);
        if vid.is_empty() {
            return Err("缺少本集标识，无法点赞弹幕".into());
        }
        return Ok(json!({
            "object_id": cid, "object_type": 2, "action_type": if liked {8} else {9}, "comment_type": 20, "aid": 8662,
            "business_param": {"shark_param": {
                "enter_from": "MainFragmentActivity", "previous_page": "", "page_list": "MainFragmentActivity",
                "target": cid, "section_id": vid, "action_source": "default_digg_source"
            }}
        }));
    }
    Ok(json!({
        "object_id": cid, "object_type": 8, "action_type": if liked {8} else {9}, "comment_type": 4,
        "business_param": {"shark_param": {"enter_from": "MainFragmentActivity", "previous_page": "", "page_list": "MainFragmentActivity"}}
    }))
}

pub fn build_delete_comment_payload(kind: &str, comment_id: &str) -> Result<Value, String> {
    let cid = valid_numeric_id(Some(&Value::String(comment_id.into())), 5, 30);
    if cid.is_empty() {
        return Err("评论编号无效".into());
    }
    let (service_id, data_type) = match kind {
        "comments" => (4, 4),
        "replies" => (4, 9),
        "danmaku" => (20, 4),
        _ => return Err("不支持的删除类型".into()),
    };
    let mut obj = Map::new();
    obj.insert("comment_id".into(), json!(cid));
    obj.insert("service_id".into(), json!(service_id));
    obj.insert("data_type".into(), json!(data_type));
    if kind == "danmaku" {
        obj.insert("aid".into(), json!(8662));
    }
    Ok(Value::Object(obj))
}

pub fn build_follow_user_payload(user_id: &str, following: bool) -> Result<Value, String> {
    let uid = valid_numeric_id(Some(&Value::String(user_id.into())), 5, 30);
    if uid.is_empty() {
        return Err("创作者编号无效".into());
    }
    Ok(json!({
        "object_id": uid, "object_type": 1, "action_type": if following {25} else {26}, "aid": 8662,
        "business_param": {"shark_param": {
            "enter_from": "ShortSeriesDetailActivity", "previous_page": "MainFragmentActivity",
            "page_list": "MainFragmentActivity,ShortSeriesDetailActivity"
        }}
    }))
}

fn get_str(source: Option<&Value>, keys: &[&str]) -> String {
    let Some(s) = source else {
        return String::new();
    };
    for k in keys {
        if let Some(v) = s.get(*k) {
            match v {
                Value::String(t) if !t.trim().is_empty() => return t.trim().to_string(),
                Value::Number(n) => return n.to_string(),
                _ => {}
            }
        }
    }
    String::new()
}

fn get_num(source: Option<&Value>, keys: &[&str]) -> f64 {
    let Some(s) = source else {
        return 0.0;
    };
    for k in keys {
        if let Some(v) = s.get(*k) {
            let n = match v {
                Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
                Value::String(t) => t.trim().parse::<f64>().unwrap_or(f64::NAN),
                _ => f64::NAN,
            };
            if n.is_finite() && n > 0.0 {
                return n;
            }
        }
    }
    0.0
}

fn num_v(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.trim().parse().unwrap_or(0.0),
        Value::Bool(_) => 0.0,
        _ => 0.0,
    }
}

fn clean_cover_or_identity(value: &str, clean_cover: Option<&dyn Fn(&str) -> String>) -> String {
    match clean_cover {
        Some(f) => f(value),
        None => String::new(),
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|v| v != 0.0 && !v.is_nan()).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn truthy_field<'a>(item: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|key| item.get(*key).filter(|value| truthy(value)))
}

pub fn parse_likes_page(
    payload: &Value,
    clean_cover: Option<&dyn Fn(&str) -> String>,
) -> Result<Value, String> {
    let data = assert_ok_code(payload, "读取我的点赞失败")?;
    let rows = data
        .get("mixed_data_list")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut items = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in rows {
        let Some(video) = row.get("video_data").filter(|v| v.is_object()) else {
            continue;
        };
        let detail = video.get("video_detail").filter(|v| v.is_object());
        let sid = valid_numeric_id(
            detail
                .and_then(|d| d.get("series_id_str"))
                .or_else(|| video.get("series_id"))
                .or_else(|| detail.and_then(|d| d.get("series_id"))),
            6,
            30,
        );
        if sid.is_empty() || !seen.insert(sid.clone()) {
            continue;
        }
        let title_src = detail
            .and_then(|d| d.get("series_title"))
            .or_else(|| video.get("title"));
        let title = if title_src.is_some() {
            clean_text(title_src, 120)
        } else {
            format!("剧集 {sid}")
        };
        let cover_raw = detail
            .and_then(|d| d.get("series_cover"))
            .or_else(|| video.get("cover"));
        let cover_s = cover_raw.and_then(|v| v.as_str()).unwrap_or("");
        let cover = clean_cover_or_identity(cover_s, clean_cover);
        let intro_src = detail
            .and_then(|d| d.get("series_intro"))
            .or_else(|| video.get("video_desc"));
        let total = detail
            .and_then(|d| d.get("episode_cnt"))
            .map(num_v)
            .or_else(|| video.get("episode_cnt").map(num_v))
            .unwrap_or(0.0)
            .max(0.0);
        let mut item = Map::new();
        item.insert("series_id".into(), json!(sid));
        item.insert("series_title".into(), json!(title));
        item.insert("cover".into(), json!(cover));
        item.insert("intro".into(), json!(clean_text(intro_src, 300)));
        item.insert("total".into(), json!(total));
        items.push(Value::Object(item));
    }
    let next_offset = data.get("next_offset").map(num_v).unwrap_or(0.0);
    Ok(
        json!({"items": items, "hasMore": data.get("has_more")==Some(&Value::Bool(true)), "nextOffset": if next_offset.is_finite() { next_offset } else {0.0}}),
    )
}

pub fn parse_reservations_page(
    payload: &Value,
    online: bool,
    clean_cover: Option<&dyn Fn(&str) -> String>,
) -> Result<Value, String> {
    let data = assert_ok_code(payload, "读取我的预约失败")?;
    let rows = data
        .get("subscribe_items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut items = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in rows {
        if !row.is_object() || row.get("has_subscribed") == Some(&Value::Bool(false)) {
            continue;
        }
        let detail = row.get("subscribe_data").filter(|v| v.is_object());
        let video_detail = detail
            .and_then(|d| d.get("video_detail"))
            .filter(|v| v.is_object());
        let sid = valid_numeric_id(
            detail
                .and_then(|d| d.get("series_id"))
                .or_else(|| row.get("item_id")),
            6,
            30,
        );
        let reservation = valid_numeric_id(
            row.get("item_id")
                .or_else(|| detail.and_then(|d| d.get("series_id"))),
            6,
            30,
        );
        if sid.is_empty() || !seen.insert(sid.clone()) {
            continue;
        }
        let publish_at_raw = get_num(
            Some(&row),
            &["schedule_publish_time", "expected_publish_time"],
        );
        let publish_at = if publish_at_raw > 0.0 && publish_at_raw < 10_000_000_000.0 {
            publish_at_raw * 1000.0
        } else {
            publish_at_raw
        };
        let title_src = video_detail
            .and_then(|v| v.get("series_title"))
            .or_else(|| detail.and_then(|d| d.get("title")))
            .or_else(|| row.get("name"));
        let title = if title_src.is_some() {
            clean_text(title_src, 120)
        } else {
            format!("剧集 {sid}")
        };
        let cover_s = video_detail
            .and_then(|v| v.get("series_cover"))
            .or_else(|| detail.and_then(|d| d.get("cover")))
            .or_else(|| row.get("cover"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let is_online = row
            .get("is_online")
            .and_then(|v| v.as_bool())
            .unwrap_or(online);
        let total = video_detail
            .and_then(|v| v.get("episode_cnt"))
            .map(num_v)
            .or_else(|| detail.and_then(|d| d.get("episode_cnt")).map(num_v))
            .unwrap_or(0.0)
            .max(0.0);
        let mut item = Map::new();
        item.insert("series_id".into(), json!(sid));
        item.insert(
            "reservationId".into(),
            json!(if reservation.is_empty() {
                sid.clone()
            } else {
                reservation
            }),
        );
        item.insert("series_title".into(), json!(title));
        item.insert(
            "cover".into(),
            json!(clean_cover_or_identity(cover_s, clean_cover)),
        );
        let intro_src = video_detail
            .and_then(|v| v.get("series_intro"))
            .or_else(|| detail.and_then(|d| d.get("video_desc")))
            .or_else(|| row.get("item_desc"));
        item.insert("intro".into(), json!(clean_text(intro_src, 300)));
        item.insert("total".into(), json!(total));
        item.insert("online".into(), json!(is_online));
        item.insert(
            "note".into(),
            json!(clean_text(row.get("expected_rec_text"), 120)),
        );
        item.insert("publishAt".into(), json!(publish_at));
        items.push(Value::Object(item));
    }
    Ok(json!({
        "items": items,
        "hasMore": data.get("has_more")==Some(&Value::Bool(true)),
        "nextOffset": data.get("next_offset").map(num_v).unwrap_or(0.0),
        "onlineTotal": data.get("online_total_count").map(num_v).unwrap_or(0.0),
        "offlineTotal": data.get("offline_total_count").map(num_v).unwrap_or(0.0)
    }))
}

pub fn parse_message_unread(payload: &Value) -> Result<Value, String> {
    let data = assert_ok_code(payload, "读取未读消息数失败")?;
    let groups = data
        .get("msg_group_list")
        .and_then(|v| v.as_array())
        .or_else(|| data.get("group_list").and_then(|v| v.as_array()))
        .cloned()
        .unwrap_or_default();
    let mut mention = 0.0;
    let mut comment = 0.0;
    let mut like = 0.0;
    let mut fan = 0.0;
    let mut system = 0.0;
    for item in groups {
        let typ = item
            .get("msg_group_type")
            .or_else(|| item.get("type"))
            .map(num_v)
            .unwrap_or(0.0);
        let num = item
            .get("unread_count")
            .or_else(|| item.get("count"))
            .map(num_v)
            .unwrap_or(0.0)
            .max(0.0);
        match typ as i64 {
            1 => mention += num,
            2 => comment += num,
            3 => like += num,
            4 => fan += num,
            5 => system += num,
            _ => {}
        }
    }
    Ok(
        json!({"total": mention+comment+like+fan+system, "mention": mention, "comment": comment, "like": like, "fan": fan, "system": system}),
    )
}

pub fn parse_messages_page(
    payload: &Value,
    clean_cover: Option<&dyn Fn(&str) -> String>,
) -> Result<Value, String> {
    let data = assert_ok_code(payload, "读取我的消息失败")?;
    let rows = data
        .get("msg_list")
        .and_then(|v| v.as_array())
        .or_else(|| data.get("message_list").and_then(|v| v.as_array()))
        .or_else(|| data.get("list").and_then(|v| v.as_array()))
        .cloned()
        .unwrap_or_default();
    let mut items = Vec::new();
    for row in rows {
        if !row.is_object() {
            continue;
        }
        let id = get_str(Some(&row), &["msg_id_str", "msg_id", "id"]);
        let sender = row.get("from_user").or_else(|| row.get("user_info"));
        let raw_time = get_num(Some(&row), &["create_time", "timestamp"]);
        let sender_name_src = sender
            .and_then(|s| s.get("name"))
            .or_else(|| sender.and_then(|s| s.get("screen_name")))
            .or_else(|| row.get("from_user_name"));
        let sender_name = if sender_name_src.is_some() {
            clean_text(sender_name_src, 60)
        } else {
            "红果用户".into()
        };
        let sender_id = valid_numeric_id(
            sender
                .and_then(|s| s.get("user_id_str"))
                .or_else(|| sender.and_then(|s| s.get("user_id")))
                .or_else(|| row.get("from_user_id")),
            5,
            30,
        );
        let avatar_s = sender
            .and_then(|s| s.get("avatar_url"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let content_src = row
            .get("content")
            .or_else(|| row.get("text"))
            .or_else(|| row.get("desc"))
            .or_else(|| row.get("title"));
        let quote_src = row
            .get("quote_content")
            .or_else(|| row.get("origin_content"))
            .or_else(|| row.get("series_title"));
        let series_id = valid_numeric_id(
            row.get("book_id_str")
                .or_else(|| row.get("book_id"))
                .or_else(|| row.get("series_id")),
            6,
            30,
        );
        let typ = row
            .get("msg_group_type")
            .or_else(|| row.get("msg_type"))
            .map(num_v)
            .unwrap_or(0.0);
        let created = if raw_time > 0.0 && raw_time < 10_000_000_000.0 {
            raw_time * 1000.0
        } else {
            raw_time
        };
        let mut item = Map::new();
        item.insert(
            "id".into(),
            json!(if id.is_empty() {
                format!("{}-{}", raw_time, 0)
            } else {
                id
            }),
        );
        item.insert("type".into(), json!(typ));
        item.insert("senderName".into(), json!(sender_name));
        item.insert("senderId".into(), json!(sender_id));
        item.insert(
            "senderAvatar".into(),
            json!(clean_cover_or_identity(avatar_s, clean_cover)),
        );
        item.insert("content".into(), json!(clean_text(content_src, 240)));
        item.insert("quote".into(), json!(clean_text(quote_src, 120)));
        item.insert("seriesId".into(), json!(series_id));
        item.insert("createdAt".into(), json!(created));
        items.push(Value::Object(item));
    }
    let next_cursor = get_str(Some(&data), &["next_max_msg_id", "cursor"]);
    Ok(
        json!({"items": items, "hasMore": data.get("has_more")==Some(&Value::Bool(true)), "nextCursor": next_cursor}),
    )
}

pub fn parse_creator_profile(
    payload: &Value,
    clean_cover: Option<&dyn Fn(&str) -> String>,
) -> Result<Value, String> {
    let data = assert_ok_code(payload, "读取创作者主页失败")?;
    let ugc = data.get("ugc_user").filter(|v| v.is_object());
    let user = ugc
        .and_then(|u| u.get("base_info"))
        .filter(|v| v.is_object())
        .or(ugc)
        .or_else(|| {
            data.get("user_info")
                .and_then(|u| u.get("base_info"))
                .filter(|v| v.is_object())
        })
        .or_else(|| data.get("user_info").filter(|v| v.is_object()))
        .or_else(|| data.get("profile").filter(|v| v.is_object()))
        .unwrap_or(&data);
    let relation = ugc
        .and_then(|u| u.get("user_relation"))
        .filter(|v| v.is_object());
    let uid = valid_numeric_id(
        truthy_field(user, &["user_id_str", "user_id"])
            .or_else(|| ugc.and_then(|u| u.get("user_id")).filter(|v| truthy(v)))
            .or_else(|| data.get("user_id").filter(|v| truthy(v))),
        5,
        30,
    );
    if uid.is_empty() {
        return Err("未找到该创作者主页".into());
    }
    let name_src = truthy_field(user, &["user_name", "name", "screen_name", "nickname"]);
    let name = if name_src.is_some() {
        clean_text(name_src, 80)
    } else {
        "红果创作者".into()
    };
    let avatar_s = truthy_field(
        user,
        &["user_avatar", "expand_user_avatar", "avatar_url", "avatar"],
    )
    .and_then(|v| v.as_str())
    .unwrap_or("");
    let bio_src = user
        .get("description")
        .or_else(|| user.get("intro"))
        .or_else(|| user.get("signature"));
    let follow_status = user
        .get("follow_status")
        .filter(|v| !v.is_null())
        .or_else(|| {
            relation
                .and_then(|r| r.get("relation_type"))
                .filter(|v| !v.is_null())
        })
        .map(num_v)
        .unwrap_or(0.0);
    let following = user.get("is_following") == Some(&Value::Bool(true))
        || follow_status == 1.0
        || follow_status == 2.0;
    let followers = user
        .get("followers_count")
        .filter(|v| !v.is_null())
        .or_else(|| user.get("fans_count").filter(|v| !v.is_null()))
        .or_else(|| {
            relation
                .and_then(|r| r.get("fans_num"))
                .filter(|v| !v.is_null())
        })
        .map(num_v)
        .unwrap_or(0.0)
        .max(0.0);
    let followings = user
        .get("followings_count")
        .filter(|v| !v.is_null())
        .or_else(|| user.get("follow_count").filter(|v| !v.is_null()))
        .or_else(|| {
            relation
                .and_then(|r| r.get("follow_num"))
                .filter(|v| !v.is_null())
        })
        .map(num_v)
        .unwrap_or(0.0)
        .max(0.0);
    let likes = user
        .get("digg_count")
        .or_else(|| user.get("likes_count"))
        .map(num_v)
        .unwrap_or(0.0)
        .max(0.0);
    Ok(json!({
        "userId": uid, "name": name, "avatar": clean_cover_or_identity(avatar_s, clean_cover),
        "bio": clean_text(bio_src, 300), "following": following,
        "followersCount": followers, "followingCount": followings, "likesCount": likes
    }))
}

pub fn parse_creator_works(
    payload: &Value,
    clean_cover: Option<&dyn Fn(&str) -> String>,
) -> Result<Value, String> {
    let data = assert_ok_code(payload, "读取创作者作品失败")?;
    let rows = data
        .get("data_list")
        .and_then(|v| v.as_array())
        .or_else(|| data.get("book_list").and_then(|v| v.as_array()))
        .or_else(|| data.get("series_list").and_then(|v| v.as_array()))
        .or_else(|| data.get("items").and_then(|v| v.as_array()))
        .cloned()
        .unwrap_or_default();
    let mut items = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in rows {
        if !row.is_object() {
            continue;
        }
        let book = row
            .get("video_data")
            .or_else(|| row.get("book_info"))
            .or_else(|| row.get("series_info"))
            .unwrap_or(&row);
        let detail = book
            .get("video_detail")
            .filter(|v| v.is_object())
            .unwrap_or(book);
        let sid = valid_numeric_id(
            detail
                .get("series_id_str")
                .or_else(|| detail.get("series_id"))
                .or_else(|| detail.get("book_id_str"))
                .or_else(|| detail.get("book_id"))
                .or_else(|| row.get("series_id"))
                .or_else(|| row.get("book_id")),
            6,
            30,
        );
        if sid.is_empty() || !seen.insert(sid.clone()) {
            continue;
        }
        let title_src = detail
            .get("series_title")
            .or_else(|| detail.get("book_name"))
            .or_else(|| detail.get("title"));
        let title = if title_src.is_some() {
            clean_text(title_src, 120)
        } else {
            format!("剧集 {sid}")
        };
        let cover_s = detail
            .get("series_cover")
            .or_else(|| detail.get("thumb_url"))
            .or_else(|| detail.get("cover"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let intro_src = detail
            .get("series_intro")
            .or_else(|| detail.get("abstract"))
            .or_else(|| detail.get("video_desc"));
        let total = detail
            .get("episode_cnt")
            .or_else(|| detail.get("episode_count"))
            .or_else(|| detail.get("total"))
            .map(num_v)
            .unwrap_or(0.0)
            .max(0.0);
        let mut item = Map::new();
        item.insert("series_id".into(), json!(sid));
        item.insert("series_title".into(), json!(title));
        item.insert(
            "cover".into(),
            json!(clean_cover_or_identity(cover_s, clean_cover)),
        );
        item.insert("intro".into(), json!(clean_text(intro_src, 240)));
        item.insert("total".into(), json!(total));
        items.push(Value::Object(item));
    }
    Ok(
        json!({"items": items, "hasMore": data.get("has_more")==Some(&Value::Bool(true)), "nextCursor": get_str(Some(&data), &["cursor", "next_cursor"])}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_payloads_preserve_large_ids() {
        assert_eq!(
            build_create_folder_payload("追剧清单").unwrap(),
            json!({"operate_type":1,"operate_data":{"folder_name":"追剧清单"}})
        );
        let r = build_rename_folder_payload("7499999999999999123", "已看清单").unwrap();
        assert!(r.contains("\"folder_id\":7499999999999999123"));
        assert!(r.contains("\"operate_type\":3"));
        let d = build_delete_folders_payload(&[
            "7499999999999999123".into(),
            "7499999999999999124".into(),
        ])
        .unwrap();
        assert_eq!(d, "{\"operate_type\":2,\"operate_data\":{\"folder_ids\":[7499999999999999123,7499999999999999124]}}");
    }

    #[test]
    fn interaction_payloads_validate() {
        let (p, c) = build_publish_payload(
            "comments",
            "7412345678901234567",
            "7412345678901234999",
            "这部剧节奏很快",
            0.0,
            0.0,
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(p, "/novel/commentapi/comment/add/v1/");
        assert_eq!(c["data_type"], 4);
        let (_, dm) = build_publish_payload(
            "danmaku",
            "7412345678901234567",
            "7412345678901234999",
            "前方高能",
            12500.0,
            60000.0,
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(dm["data_type"], 20);
        assert_eq!(dm["business_param"]["offset"], 12500.0);
        let long = "a".repeat(55);
        assert!(build_publish_payload(
            "danmaku",
            "7412345678901234567",
            "7412345678901234999",
            &long,
            0.0,
            0.0,
            None,
            None,
            None
        )
        .unwrap_err()
        .contains("1–50 字"));
        let (rp, rb) = build_publish_payload(
            "replies",
            "7412345678901234567",
            "7412345678901234999",
            "同感",
            0.0,
            0.0,
            Some("7512345678901234567"),
            None,
            None,
        )
        .unwrap();
        assert_eq!(rp, "/novel/commentapi/reply/add/v1/");
        assert_eq!(rb["reply_to_comment_id"], "7512345678901234567");
        assert_eq!(
            build_comment_like_payload("comments", "7512345678901234567", "", true).unwrap()
                ["action_type"],
            8
        );
        assert_eq!(
            build_delete_comment_payload("danmaku", "7512345678901234567").unwrap()["service_id"],
            20
        );
        assert_eq!(
            build_series_like_payload("7412345678901234567", "", false).unwrap()["action_type"],
            4
        );
        assert_eq!(
            build_reservation_payload("7412345678901234567", true).unwrap()["op_type"],
            1
        );
        assert_eq!(
            build_follow_user_payload("9876543210", true).unwrap()["action_type"],
            25
        );
    }

    #[test]
    fn parses_pages() {
        let likes = parse_likes_page(&json!({"code":0,"data":{"has_more":true,"next_offset":20,"mixed_data_list":[{"video_data":{"video_detail":{"series_id_str":"7412345678901234567","series_title":"测试点赞剧","episode_cnt":60}}}]}}), None).unwrap();
        assert_eq!(likes["items"].as_array().unwrap().len(), 1);
        assert_eq!(likes["items"][0]["total"], 60.0);
        assert_eq!(likes["hasMore"], true);
        let resv = parse_reservations_page(&json!({"code":0,"data":{"online_total_count":1,"subscribe_items":[{"item_id":"7412345678901234567","is_online":true,"subscribe_data":{"series_id":"7412345678901234567","title":"预约上新剧"}}]}}), true, None).unwrap();
        assert_eq!(resv["items"].as_array().unwrap().len(), 1);
        assert_eq!(resv["onlineTotal"], 1.0);
        let unread = parse_message_unread(&json!({"code":0,"data":{"msg_group_list":[{"msg_group_type":2,"unread_count":3},{"msg_group_type":3,"unread_count":4}]}})).unwrap();
        assert_eq!(unread["total"], 7.0);
        assert_eq!(unread["comment"], 3.0);
        assert_eq!(unread["like"], 4.0);
        let msgs = parse_messages_page(&json!({"code":0,"data":{"has_more":false,"next_max_msg_id":"888888","msg_list":[{"msg_id_str":"999001","content":"赞了你的评论","from_user":{"name":"观众A","user_id_str":"123456"},"create_time":1700000000}]}}), None).unwrap();
        assert_eq!(msgs["items"][0]["id"], "999001");
        assert_eq!(msgs["items"][0]["senderName"], "观众A");
        let creator = parse_creator_profile(&json!({"code":0,"data":{"user_info":{"user_id_str":"123456","name":"创作者甲","followers_count":500,"is_following":true}}}), None).unwrap();
        assert_eq!(creator["name"], "创作者甲");
        assert_eq!(creator["following"], true);
        let works = parse_creator_works(&json!({"code":0,"data":{"data_list":[{"series_id_str":"7412345678901234567","series_title":"代表作","episode_cnt":80}]}}), None).unwrap();
        assert_eq!(works["items"][0]["series_title"], "代表作");
    }

    #[test]
    fn parses_creator_profile_ugc_base_info_and_relation() {
        let identity = |url: &str| url.to_string();
        let profile = parse_creator_profile(
            &json!({
                "code": 0,
                "data": {
                    "ugc_user": {
                        "user_id": "654321",
                        "base_info": {
                            "user_name": "创作者乙",
                            "user_avatar": "https://p26.douyinpic.com/avatar.jpg"
                        },
                        "user_relation": { "fans_num": 88, "follow_num": 12, "relation_type": 1 }
                    }
                }
            }),
            Some(&identity),
        )
        .unwrap();
        assert_eq!(profile["userId"], "654321");
        assert_eq!(profile["name"], "创作者乙");
        assert_eq!(profile["avatar"], "https://p26.douyinpic.com/avatar.jpg");
        assert_eq!(profile["followersCount"], 88.0);
        assert_eq!(profile["followingCount"], 12.0);
        assert_eq!(profile["following"], true);
    }
}
