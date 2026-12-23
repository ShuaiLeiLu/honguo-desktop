use crate::extras::clean_text;
use regex::Regex;
use serde_json::{json, Map, Value};

pub fn valid_folder_id(value: Option<&Value>) -> String {
    let text = match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
    };
    let text = text.trim().to_string();
    if text.len() >= 1
        && text.len() <= 30
        && text.bytes().all(|b| b.is_ascii_digit())
        && text.bytes().any(|b| b != b'0')
    {
        text
    } else {
        String::new()
    }
}

fn response_data_allowing_empty(payload: &Value) -> Result<Option<Value>, String> {
    let Some(obj) = payload.as_object() else {
        return Err("红果账号接口返回格式异常".into());
    };
    if let Some(msg) = obj.get("message").and_then(|v| v.as_str()) {
        if !msg.trim().is_empty() && !msg.trim().eq_ignore_ascii_case("success") {
            let desc = obj
                .get("data")
                .and_then(|d| d.get("description"))
                .and_then(|v| v.as_str())
                .unwrap_or(msg);
            let clean = clean_text(Some(&Value::String(desc.into())), 500);
            return Err(if clean.is_empty() {
                "红果账号操作未完成".into()
            } else {
                clean
            });
        }
    }
    if let Some(code) = obj.get("code") {
        if let Some(c) = code.as_i64() {
            if c != 0 {
                let msg = obj.get("message").or_else(|| obj.get("msg"));
                let clean = clean_text(msg, 500);
                return Err(if clean.is_empty() {
                    format!("红果账号接口返回错误（{c}）")
                } else {
                    clean
                });
            }
        } else if let Some(s) = code.as_str() {
            if s != "0" {
                let msg = obj.get("message").or_else(|| obj.get("msg"));
                let clean = clean_text(msg, 500);
                return Err(if clean.is_empty() {
                    format!("红果账号接口返回错误（{s}）")
                } else {
                    clean
                });
            }
        }
    }
    match obj.get("data") {
        None | Some(Value::Null) => Ok(None),
        Some(v) if v.is_object() => Ok(Some(v.clone())),
        _ => Err("红果账号接口返回格式异常".into()),
    }
}

fn pick_field_str(source: Option<&Value>, keys: &[&str]) -> String {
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

fn pick_number(source: Option<&Value>, keys: &[&str]) -> f64 {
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
        _ => 0.0,
    }
}

pub fn clean_cover(value: &str) -> String {
    let text = value.trim();
    if text.is_empty() {
        return String::new();
    }
    let url = if text.starts_with("//") {
        format!("https:{text}")
    } else {
        text.to_string()
    };
    let parsed = match url::Url::parse(&url) {
        Ok(u) => u,
        Err(_) => return String::new(),
    };
    if !hg_sources::web_guard::is_public_media_url(&url) {
        return String::new();
    }
    let path = parsed.path();
    let heic = Regex::new(r"(?i)\.heic$").unwrap().is_match(path);
    if heic
        && Regex::new(r"(?i)-reading-sign\.fqnovelpic\.com$")
            .unwrap()
            .is_match(parsed.host_str().unwrap_or(""))
    {
        let source = path.split("~tplv-").next().unwrap_or(path);
        return format!("https://p3-novel.byteimg.com{source}~tplv-shrink:320:0.webp");
    }
    if heic {
        return String::new();
    }
    url
}

pub fn parse_favorites(payload: &Value) -> Result<Vec<Value>, String> {
    let Some(data) = response_data_allowing_empty(payload)? else {
        return Ok(Vec::new());
    };
    let obj = data.as_object().unwrap();
    if !obj.contains_key("video_shelf_info") {
        return Err("官方收藏数据格式已变化".into());
    }
    let rows = match obj.get("video_shelf_info") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.clone(),
        _ => return Err("官方收藏数据格式已变化".into()),
    };
    let re = Regex::new(r"^\d{1,30}$").unwrap();
    let mut parsed: Vec<(f64, Value)> = Vec::new();
    for row in &rows {
        let video = row
            .get("video_data")
            .filter(|v| v.is_object())
            .unwrap_or(row);
        let series_id = {
            let i = pick_field_str(Some(video), &["series_id"]);
            if i.is_empty() {
                pick_field_str(Some(row), &["series_id", "book_id"])
            } else {
                i
            }
        };
        let title = {
            let t = pick_field_str(Some(row), &["series_title"]);
            if !t.is_empty() {
                t
            } else {
                let t = pick_field_str(Some(video), &["title"]);
                if !t.is_empty() {
                    t
                } else {
                    pick_field_str(Some(row), &["book_name"])
                }
            }
        };
        if !re.is_match(&series_id) || !series_id.chars().any(|c| c != '0') || title.is_empty() {
            continue;
        }
        let cover_raw = {
            let c = pick_field_str(Some(row), &["series_cover_url"]);
            if !c.is_empty() {
                c
            } else {
                let c = pick_field_str(Some(video), &["cover", "cover_url", "thumb_url"]);
                if !c.is_empty() {
                    c
                } else {
                    pick_field_str(Some(row), &["thumb_url"])
                }
            }
        };
        let raw_count = video
            .get("episode_cnt")
            .or_else(|| video.get("episode_count"))
            .or_else(|| row.get("episode_cnt"))
            .map(num_v)
            .unwrap_or(0.0);
        let intro_raw = {
            let c = pick_field_str(Some(row), &["series_intro"]);
            if !c.is_empty() {
                c
            } else {
                let c = pick_field_str(Some(video), &["video_desc"]);
                if !c.is_empty() {
                    c
                } else {
                    pick_field_str(Some(row), &["abstract"])
                }
            }
        };
        let stamp = row
            .get("collect_time")
            .or_else(|| row.get("modify_time"))
            .map(num_v)
            .unwrap_or(0.0);
        let collected_at = if stamp > 0.0 && stamp < 10_000_000_000.0 {
            stamp * 1000.0
        } else {
            stamp
        };
        let item_id = {
            let s = pick_field_str(
                Some(row),
                &["book_id_str", "book_id", "series_id_str", "series_id"],
            );
            if s.is_empty() {
                series_id.clone()
            } else {
                s
            }
        };
        let book_type = row
            .get("book_type")
            .or_else(|| video.get("book_type"))
            .map(num_v)
            .unwrap_or(0.0);
        let content_type = row
            .get("content_type")
            .or_else(|| video.get("content_type"))
            .map(num_v)
            .unwrap_or(0.0);
        let mut item = Map::new();
        item.insert("series_id".into(), json!(series_id));
        item.insert("itemId".into(), json!(item_id));
        item.insert("series_title".into(), json!(title));
        item.insert("cover".into(), json!(clean_cover(&cover_raw)));
        item.insert(
            "intro".into(),
            json!(clean_text(Some(&Value::String(intro_raw)), 500)),
        );
        item.insert(
            "total".into(),
            json!(if raw_count.is_finite() && raw_count > 0.0 {
                raw_count.floor()
            } else {
                0.0
            }),
        );
        item.insert("collectedAt".into(), json!(collected_at));
        item.insert("account".into(), json!(true));
        item.insert("onShelf".into(), json!(true));
        item.insert(
            "bookType".into(),
            json!((if book_type > 0.0 {
                book_type.floor()
            } else {
                2.0
            })
            .max(1.0)),
        );
        item.insert(
            "contentType".into(),
            json!((if content_type > 0.0 {
                content_type.floor()
            } else {
                1.0
            })
            .max(1.0)),
        );
        item.insert("folderMemberships".into(), json!([]));
        item.insert("folderIds".into(), json!([]));
        item.insert("folderNames".into(), json!([]));
        item.insert("folderId".into(), json!(""));
        item.insert("folderName".into(), json!(""));
        parsed.push((collected_at, Value::Object(item)));
    }
    parsed.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (_, v) in parsed {
        let id = v
            .get("series_id")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        if seen.insert(id) {
            out.push(v);
        }
    }
    if !rows.is_empty() && out.is_empty() {
        return Err("官方收藏条目格式已变化".into());
    }
    Ok(out)
}

pub fn parse_bookshelf_folders(payload: &Value) -> Result<Vec<Value>, String> {
    let Some(data) = response_data_allowing_empty(payload)? else {
        return Ok(Vec::new());
    };
    let rows = data
        .get("folders")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for row in rows {
        let id = pick_field_str(Some(&row), &["folder_id_str", "folder_id"]);
        let name = pick_field_str(Some(&row), &["folder_name", "name"]);
        let valid_id = !id.is_empty()
            && id.len() <= 30
            && id.bytes().all(|b| b.is_ascii_digit())
            && id.bytes().any(|b| b != b'0');
        if !valid_id || name.is_empty() {
            continue;
        }
        let mut covers: Vec<String> = Vec::new();
        if let Some(items) = row.get("items").and_then(|v| v.as_array()) {
            for item in items.iter().take(4) {
                let raw = {
                    let c = pick_field_str(
                        Some(item),
                        &["series_cover_url", "thumb_url", "cover_url", "cover"],
                    );
                    if !c.is_empty() {
                        c
                    } else {
                        let vd = item.get("video_detail");
                        let c = pick_field_str(
                            vd,
                            &["series_cover_url", "thumb_url", "cover_url", "cover"],
                        );
                        if !c.is_empty() {
                            c
                        } else {
                            pick_field_str(
                                vd.and_then(|x| x.get("video_data")),
                                &["cover", "cover_url", "thumb_url"],
                            )
                        }
                    }
                };
                let c = clean_cover(&raw);
                if !c.is_empty() {
                    covers.push(c);
                }
            }
        }
        let own = clean_cover(&pick_field_str(
            Some(&row),
            &["folder_cover", "cover", "cover_url"],
        ));
        if covers.is_empty() && !own.is_empty() {
            covers.push(own);
        }
        let mut o = Map::new();
        o.insert("folder_id".into(), json!(id));
        o.insert("folder_name".into(), json!(name));
        o.insert(
            "item_count".into(),
            json!(pick_number(Some(&row), &["item_count", "count"]).floor()),
        );
        o.insert("covers".into(), json!(covers));
        out.push(Value::Object(o));
    }
    Ok(out)
}

pub fn folder_detail_payload(folder_id: &str, offset: f64, limit: f64) -> Result<Value, String> {
    if valid_folder_id(Some(&Value::String(folder_id.into()))).is_empty() {
        return Err("收藏夹编号无效".into());
    }
    let offset_i = (offset.max(0.0)).floor();
    let limit_i = (if limit > 0.0 { limit.floor() } else { 20.0 }).max(1.0);
    if let Ok(n) = folder_id.parse::<u64>() {
        if n > 0 && n <= 9007199254740991 && n.to_string() == folder_id {
            return Ok(
                json!({"folder_id": n, "offset": offset_i, "limit": limit_i, "has_detail": true}),
            );
        }
    }
    Ok(
        json!({"raw_json": format!("{{\"folder_id\":{folder_id},\"offset\":{offset_i},\"limit\":{limit_i},\"has_detail\":true}}")}),
    )
}

pub fn parse_bookshelf_folder_item(row: &Value, folder: Option<&Value>) -> Option<Value> {
    let video = row.get("video_detail").filter(|v| v.is_object());
    let video_data = video
        .and_then(|v| v.get("video_data"))
        .filter(|v| v.is_object());
    let series_id = {
        let s = pick_field_str(
            video_data,
            &["series_id_str", "series_id", "book_id_str", "book_id"],
        );
        if !s.is_empty() {
            s
        } else {
            let s = pick_field_str(
                video,
                &["series_id_str", "series_id", "book_id_str", "book_id"],
            );
            if !s.is_empty() {
                s
            } else {
                pick_field_str(
                    Some(row),
                    &["series_id_str", "series_id", "book_id_str", "book_id"],
                )
            }
        }
    };
    if series_id.is_empty()
        || series_id.len() > 30
        || !series_id.bytes().all(|b| b.is_ascii_digit())
        || !series_id.chars().any(|c| c != '0')
    {
        return None;
    }
    let title = {
        let t = pick_field_str(Some(row), &["series_title", "book_name", "title"]);
        if !t.is_empty() {
            t
        } else {
            let t = pick_field_str(video, &["series_title", "book_name", "title"]);
            if !t.is_empty() {
                t
            } else {
                pick_field_str(video_data, &["title", "book_name", "series_title"])
            }
        }
    };
    let cover_raw = {
        let c = pick_field_str(
            Some(row),
            &["series_cover_url", "thumb_url", "cover_url", "cover"],
        );
        if !c.is_empty() {
            c
        } else {
            let c = pick_field_str(
                video,
                &["series_cover_url", "thumb_url", "cover_url", "cover"],
            );
            if !c.is_empty() {
                c
            } else {
                pick_field_str(video_data, &["cover", "cover_url", "thumb_url"])
            }
        }
    };
    let raw_count = pick_number(Some(row), &["episode_cnt", "episode_count"])
        .max(pick_number(video, &["episode_cnt", "episode_count"]))
        .max(pick_number(video_data, &["episode_cnt", "episode_count"]));
    let item_id = {
        let s = pick_field_str(
            Some(row),
            &["item_id_str", "item_id", "book_id_str", "book_id"],
        );
        if s.is_empty() {
            series_id.clone()
        } else {
            s
        }
    };
    let book_type = row
        .get("book_type")
        .or_else(|| video.and_then(|v| v.get("book_type")))
        .map(num_v)
        .unwrap_or(0.0);
    let content_type = row
        .get("content_type")
        .or_else(|| video.and_then(|v| v.get("content_type")))
        .map(num_v)
        .unwrap_or(0.0);
    let book_type = (if book_type > 0.0 {
        book_type.floor()
    } else {
        2.0
    })
    .max(1.0);
    let content_type = (if content_type > 0.0 {
        content_type.floor()
    } else {
        1.0
    })
    .max(1.0);
    let fid = folder
        .and_then(|f| f.get("folder_id"))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            _ => v.to_string(),
        })
        .unwrap_or_default();
    let fname = folder
        .and_then(|f| f.get("folder_name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut o = Map::new();
    o.insert("series_id".into(), json!(series_id));
    o.insert("itemId".into(), json!(item_id));
    o.insert(
        "series_title".into(),
        json!(if title.is_empty() {
            format!("剧集 {series_id}")
        } else {
            title
        }),
    );
    o.insert("cover".into(), json!(clean_cover(&cover_raw)));
    o.insert("intro".into(), json!(""));
    o.insert(
        "total".into(),
        json!(if raw_count > 0.0 {
            raw_count.floor()
        } else {
            0.0
        }),
    );
    o.insert("collectedAt".into(), json!(0));
    o.insert("account".into(), json!(true));
    o.insert("onShelf".into(), json!(false));
    o.insert("bookType".into(), json!(book_type));
    o.insert("contentType".into(), json!(content_type));
    if !fid.is_empty() {
        let membership = json!({"folderId": fid, "folderName": fname, "itemId": o.get("itemId").unwrap(), "contentType": content_type, "bookType": book_type});
        o.insert("folderMemberships".into(), json!([membership]));
        o.insert("folderIds".into(), json!([fid]));
        o.insert("folderNames".into(), json!([fname]));
        o.insert("folderId".into(), json!(fid));
        o.insert("folderName".into(), json!(fname));
    } else {
        o.insert("folderMemberships".into(), json!([]));
        o.insert("folderIds".into(), json!([]));
        o.insert("folderNames".into(), json!([]));
        o.insert("folderId".into(), json!(""));
        o.insert("folderName".into(), json!(""));
    }
    Some(Value::Object(o))
}

pub fn merge_favorites(shelf_rows: &[Value], folder_rows: &[Value]) -> Vec<Value> {
    let mut merged: Vec<Value> = Vec::new();
    let put = |row: &Value, merged: &mut Vec<Value>| {
        let sid = row.get("series_id").and_then(|v| v.as_str()).unwrap_or("");
        if let Some(existing) = merged
            .iter_mut()
            .find(|x| x.get("series_id").and_then(|v| v.as_str()) == Some(sid))
        {
            let obj = existing.as_object_mut().unwrap();
            if obj
                .get("folderName")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .is_empty()
            {
                if let Some(fn_) = row.get("folderName").and_then(|v| v.as_str()) {
                    if !fn_.is_empty() {
                        obj.insert("folderName".into(), json!(fn_));
                        obj.insert(
                            "folderId".into(),
                            row.get("folderId").cloned().unwrap_or(json!("")),
                        );
                    }
                }
            }
            for key in ["folderIds", "folderNames"] {
                let mut cur: Vec<Value> = obj
                    .get(key)
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                for v in row
                    .get(key)
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default()
                {
                    if !cur.contains(&v) {
                        cur.push(v);
                    }
                }
                obj.insert(key.into(), Value::Array(cur));
            }
            let mut memberships: Vec<Value> = obj
                .get("folderMemberships")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            for m in row
                .get("folderMemberships")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default()
            {
                let dup = memberships.iter().any(|e| {
                    let id_eq = |k: &str, a: &Value, b: &Value| match (a.get(k), b.get(k)) {
                        (Some(Value::String(x)), Some(Value::String(y))) => x == y,
                        (Some(Value::Number(x)), Some(Value::Number(y))) => x == y,
                        (Some(Value::Number(x)), Some(Value::String(y))) => x.to_string() == *y,
                        (Some(Value::String(x)), Some(Value::Number(y))) => *x == y.to_string(),
                        _ => false,
                    };
                    id_eq("folderId", e, &m) && id_eq("itemId", e, &m)
                });
                if !dup {
                    memberships.push(m);
                }
            }
            obj.insert("folderMemberships".into(), Value::Array(memberships));
            if obj
                .get("itemId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .is_empty()
            {
                if let Some(v) = row.get("itemId").cloned() {
                    obj.insert("itemId".into(), v);
                }
            }
            if row.get("onShelf") == Some(&Value::Bool(true)) {
                obj.insert("onShelf".into(), json!(true));
            }
            for key in ["bookType", "contentType", "cover", "total", "intro"] {
                let missing = match obj.get(key) {
                    Some(Value::String(s)) => s.is_empty(),
                    Some(Value::Number(n)) => n.as_f64() == Some(0.0),
                    _ => true,
                };
                if missing {
                    if let Some(v) = row.get(key).cloned() {
                        obj.insert(key.into(), v);
                    }
                }
            }
            let a = obj
                .get("collectedAt")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let b = row
                .get("collectedAt")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            obj.insert("collectedAt".into(), json!(a.max(b)));
        } else {
            merged.push(row.clone());
        }
    };
    for r in shelf_rows {
        put(r, &mut merged);
    }
    for r in folder_rows {
        put(r, &mut merged);
    }
    merged.sort_by(|a, b| {
        let ta = a.get("collectedAt").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let tb = b.get("collectedAt").and_then(|v| v.as_f64()).unwrap_or(0.0);
        tb.partial_cmp(&ta).unwrap_or(std::cmp::Ordering::Equal)
    });
    merged
}

pub fn favorite_update_payload(
    series_id: &str,
    favorite: bool,
    modify_time: f64,
) -> Result<Value, String> {
    let id = valid_folder_id(Some(&Value::String(series_id.into())));
    if id.is_empty() {
        return Err("红果收藏剧集编号无效".into());
    }
    let mt = if modify_time != 0.0 && modify_time.is_finite() {
        modify_time
    } else {
        now_ms()
    };
    let mut entry = Map::new();
    entry.insert("book_id".into(), json!(id));
    entry.insert("book_type".into(), json!(2));
    entry.insert("modify_time".into(), json!(mt));
    entry.insert(
        "video_shelf_operate_type".into(),
        json!(if favorite { 0 } else { 1 }),
    );
    if !favorite {
        entry.insert("group_name".into(), json!(""));
    }
    let mut o = Map::new();
    o.insert("is_cancelled".into(), json!(false));
    if favorite {
        o.insert("shark_extra".into(), json!({
            "enter_from": "MainFragmentActivity", "previous_page": "", "page_list": "MainFragmentActivity",
            "is_active_behavior": "true", "inactive_type": "0"
        }));
    }
    o.insert(
        "update_bookshelf_video_list".into(),
        json!([Value::Object(entry)]),
    );
    Ok(Value::Object(o))
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as f64
}

pub fn folder_move_payload(
    item_id: &str,
    source_folder_id: &str,
    target_folder_id: &str,
    content_type: f64,
    book_type: f64,
    modify_time: f64,
) -> Result<Value, String> {
    let item = item_id.to_string();
    if valid_folder_id(Some(&Value::String(item.clone()))).is_empty() {
        return Err("收藏条目编号无效".into());
    }
    let source = valid_folder_id(Some(&Value::String(source_folder_id.into())));
    let target = valid_folder_id(Some(&Value::String(target_folder_id.into())));
    if source.is_empty() || target.is_empty() || source == target {
        return Err("请选择不同的来源和目标收藏夹".into());
    }
    let safe_book_type = (if book_type != 0.0 && book_type.is_finite() {
        book_type.floor()
    } else {
        2.0
    })
    .max(1.0);
    let safe_content_type = (if content_type != 0.0 && content_type.is_finite() {
        content_type.floor()
    } else {
        1.0
    })
    .max(1.0);
    let mt = if modify_time != 0.0 && modify_time.is_finite() {
        modify_time
    } else {
        now_ms()
    };
    let sn = source.parse::<f64>().ok().filter(|n| {
        n.is_finite() && n.fract() == 0.0 && *n >= -9007199254740991.0 && *n <= 9007199254740991.0
    });
    let tn = target.parse::<f64>().ok().filter(|n| {
        n.is_finite() && n.fract() == 0.0 && *n >= -9007199254740991.0 && *n <= 9007199254740991.0
    });
    if let (Some(sn), Some(tn)) = (sn, tn) {
        return Ok(json!({"operators": [{
            "operate_type": 3, "item_id": item, "folder_id": tn as i64, "book_type": safe_book_type as i64,
            "content_type": safe_content_type as i64, "origin_folder_id": sn as i64, "modify_time": mt
        }]}));
    }
    Ok(
        json!({"raw_json": format!("{{\"operators\":[{{\"operate_type\":3,\"item_id\":{},\"folder_id\":{target},\"book_type\":{safe_book_type},\"content_type\":{safe_content_type},\"origin_folder_id\":{source},\"modify_time\":{mt}}}]}}", serde_json::to_string(&item).unwrap())}),
    )
}

pub fn folder_remove_payload(
    item_id: &str,
    folder_ids: &[String],
    content_type: f64,
    book_type: f64,
) -> Result<Value, String> {
    if valid_folder_id(Some(&Value::String(item_id.into()))).is_empty() {
        return Err("收藏条目编号无效".into());
    }
    let mut ids: Vec<String> = Vec::new();
    for id in folder_ids {
        let v = valid_folder_id(Some(&Value::String(id.clone())));
        if !v.is_empty() && !ids.contains(&v) {
            ids.push(v);
        }
    }
    if ids.is_empty() {
        return Err("未找到收藏夹成员关系".into());
    }
    let safe_book_type = (if book_type != 0.0 && book_type.is_finite() {
        book_type.floor()
    } else {
        2.0
    })
    .max(1.0);
    let safe_content_type = (if content_type != 0.0 && content_type.is_finite() {
        content_type.floor()
    } else {
        1.0
    })
    .max(1.0);
    let all_safe = ids.iter().all(|s| {
        s.parse::<u64>()
            .ok()
            .map(|n| n <= 9007199254740991 && n.to_string() == *s)
            .unwrap_or(false)
    });
    if all_safe {
        let ops: Vec<Value> = ids
            .iter()
            .map(|id| {
                json!({
                    "operate_type":2, "item_id": item_id, "folder_id": id.parse::<u64>().unwrap(),
                    "book_type": safe_book_type as i64, "content_type": safe_content_type as i64
                })
            })
            .collect();
        return Ok(json!({"operators": ops}));
    }
    let item_json = serde_json::to_string(item_id).unwrap();
    let ops: Vec<String> = ids.iter().map(|id| format!("{{\"operate_type\":2,\"item_id\":{item_json},\"folder_id\":{id},\"book_type\":{safe_book_type},\"content_type\":{safe_content_type}}}")).collect();
    Ok(json!({"raw_json": format!("{{\"operators\":[{}]}}", ops.join(","))}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_empty_and_shelf_and_folders() {
        assert!(parse_favorites(&json!({"code":0,"data":null}))
            .unwrap()
            .is_empty());
        let shelf = parse_favorites(&json!({"code":0,"data":{"video_shelf_info":[
            {"series_title":"甲","book_id":"1001","collect_time":1700000000,"video_data":{"series_id":"1001","title":"甲","episode_cnt":12}},
            {"series_title":"乙","book_id":"1002","video_data":{"series_id":"1002","title":"乙"}}
        ]}})).unwrap();
        assert_eq!(shelf.len(), 2);
        assert_eq!(shelf[0]["series_id"], "1001");
        assert_eq!(shelf[0]["collectedAt"], 1700000000000.0);
        assert_eq!(shelf[1]["bookType"], 2.0);
        let folders = parse_bookshelf_folders(&json!({"code":0,"data":{"folders":[
            {"folder_id":"7499999999999999123","folder_name":"追剧","item_count":3,"items":[]}
        ]}}))
        .unwrap();
        assert_eq!(folders[0]["folder_id"], "7499999999999999123");
        assert_eq!(folders[0]["item_count"], 3.0);
    }

    #[test]
    fn folder_item_and_merge() {
        let row = json!({"item_id":"2001","book_type":5,"content_type":4,"video_detail":{"video_data":{"series_id":"1001","title":"剧 1001"}}});
        let folder = json!({"folder_id":"7","folder_name":"来源夹"});
        let item = parse_bookshelf_folder_item(&row, Some(&folder)).unwrap();
        assert_eq!(item["series_id"], "1001");
        assert_eq!(item["folderIds"][0], "7");
        assert_eq!(item["folderMemberships"][0]["bookType"], 5.0);
        let shelf = parse_favorites(&json!({"code":0,"data":{"video_shelf_info":[{"series_title":"剧 1001","book_id":"1001","video_data":{"series_id":"1001"}}]}})).unwrap();
        let merged = merge_favorites(&shelf, &[item]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0]["onShelf"], true);
        assert_eq!(merged[0]["folderIds"][0], "7");
    }

    #[test]
    fn payloads_preserve_large_ids_and_types() {
        let p = favorite_update_payload("7499999999999999123", false, 123.0).unwrap();
        assert_eq!(
            p["update_bookshelf_video_list"][0]["video_shelf_operate_type"],
            1
        );
        assert_eq!(p["update_bookshelf_video_list"][0]["group_name"], "");
        let small = folder_move_payload("2001", "7", "8", 4.0, 5.0, 99.0).unwrap();
        assert_eq!(small["operators"][0]["folder_id"], 8);
        assert_eq!(small["operators"][0]["origin_folder_id"], 7);
        let big = folder_move_payload(
            "2001",
            "7499999999999999123",
            "7499999999999999124",
            4.0,
            5.0,
            99.0,
        )
        .unwrap();
        assert!(big["raw_json"]
            .as_str()
            .unwrap()
            .contains("\"folder_id\":7499999999999999124"));
        let rem = folder_remove_payload("2001", &["7".into(), "8".into()], 4.0, 5.0).unwrap();
        assert_eq!(rem["operators"].as_array().unwrap().len(), 2);
        assert_eq!(rem["operators"][0]["content_type"], 4);
        assert_eq!(rem["operators"][0]["book_type"], 5);
        assert!(
            folder_detail_payload("7499999999999999123", 0.0, 20.0).unwrap()["raw_json"]
                .as_str()
                .unwrap()
                .contains("\"folder_id\":7499999999999999123")
        );
        assert_eq!(
            folder_detail_payload("7", 50.0, 20.0).unwrap()["folder_id"],
            7
        );
    }

    #[test]
    fn rejects_all_zero_series_ids() {
        let rows = parse_favorites(&json!({"code":0,"data":{"video_shelf_info":[
            {"series_id":"0","series_title":"坏收藏"},
            {"series_id":"000","series_title":"全零收藏"},
            {"series_id":"2001","series_title":"正常收藏"}
        ]}}))
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["series_id"], "2001");

        let zero_item = parse_bookshelf_folder_item(
            &json!({"item_id":"1","video_detail":{"video_data":{"series_id":"0","title":"坏剧"}}}),
            None,
        );
        assert!(zero_item.is_none());
        let padded_zero = parse_bookshelf_folder_item(
            &json!({"item_id":"1","video_detail":{"video_data":{"series_id":"000","title":"坏剧"}}}),
            None,
        );
        assert!(padded_zero.is_none());
        let valid_item = parse_bookshelf_folder_item(
            &json!({"item_id":"1","video_detail":{"video_data":{"series_id":"2001","title":"正常剧"}}}),
            None,
        )
        .unwrap();
        assert_eq!(valid_item["series_id"], "2001");
    }
}
