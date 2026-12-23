//! Account favorites, folder, interaction, message and creator operations,
//! matching the remaining `createAccountService` methods in
//! `src/native/account-session.js`.

use crate::extras::*;
use crate::favorites::*;
use crate::http::{AccountHttpTransport, TransportError};
use crate::session::*;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

fn js_num(value: Option<&Value>) -> f64 {
    match value {
        None | Some(Value::Null) => 0.0,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        _ => f64::NAN,
    }
}
fn js_string(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(v) => v.to_string(),
    }
}
fn id_1_30(text: &str) -> bool {
    !text.is_empty() && text.len() <= 30 && text.chars().all(|c| c.is_ascii_digit())
}
fn is_retryable(error: &TransportError) -> bool {
    if let Some(status) = error.status {
        if [429u16, 502, 503, 504].contains(&status) {
            return true;
        }
    }
    error.code == "ETIMEDOUT" || error.code == "ECONNABORTED"
}

impl AccountService {
    fn require_signed_in(&mut self) -> Result<bool, String> {
        self.ensure_restored();
        Ok(self.credentials.is_some() && self.profile.is_some())
    }

    fn read_folder_detail(&mut self, token: u64, folder: &Value, deadline: i64) -> Value {
        let mut items: Vec<Value> = Vec::new();
        let mut offset: f64 = 0.0;
        let mut page_limit: f64 = 20.0;
        let mut ok_streak = 0;
        let mut complete = false;
        let mut error_text = String::new();
        let mut status = 0u16;
        let mut timed_out = false;
        let folder_id = js_string(folder.get("folder_id"));
        let mut name = js_string(folder.get("folder_name"));
        for _ in 0..500 {
            if token != self.generation {
                return json!({"items": items, "complete": false, "error": "", "status": 0, "timedOut": false, "folderName": name});
            }
            if self.now() >= deadline {
                timed_out = true;
                error_text = format!(
                    "收藏夹 {} 读取超时",
                    if name.is_empty() {
                        folder_id.clone()
                    } else {
                        name.clone()
                    }
                );
                break;
            }
            let mut raw = None;
            let mut loaded = false;
            while !loaded {
                if token != self.generation {
                    return json!({"items": items, "complete": false, "error": "", "status": 0, "timedOut": false, "folderName": name});
                }
                let payload =
                    folder_detail_payload(&folder_id, offset, page_limit).unwrap_or(Value::Null);
                match self.account_json(
                    "/reading/distribution/bookshelf_folder/detail/v1/",
                    &[],
                    AccountRequestOptions {
                        payload: Some(payload),
                        retryable: true,
                        deadline: Some(deadline),
                        ..Default::default()
                    },
                ) {
                    Ok(value) => {
                        raw = Some(value);
                        loaded = true;
                    }
                    Err(e) => {
                        if token != self.generation {
                            return json!({"items": items, "complete": false, "error": "", "status": 0, "timedOut": false, "folderName": name});
                        }
                        if is_retryable(&e) && page_limit > 5.0 && self.now() < deadline {
                            page_limit = (page_limit / 2.0).floor().max(5.0);
                            ok_streak = 0;
                            continue;
                        }
                        error_text = safe_message(&e.message, "收藏夹读取失败，请稍后重试");
                        status = e.status.unwrap_or(0);
                        if self.now() >= deadline || e.code == "ETIMEDOUT" {
                            timed_out = true;
                        }
                        break;
                    }
                }
            }
            if !loaded {
                break;
            }
            ok_streak += 1;
            if ok_streak >= 2 && page_limit < 20.0 {
                page_limit = (page_limit * 2.0).min(20.0);
                ok_streak = 0;
            }
            let data = response_data_allowing_empty(raw.as_ref().unwrap())
                .unwrap_or(None)
                .unwrap_or_else(|| json!({}));
            if name.is_empty() {
                let next_name = data
                    .get("folder_name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if !next_name.is_empty() {
                    name = next_name;
                }
            }
            let meta = if name != js_string(folder.get("folder_name")) {
                let mut f = folder.clone();
                f["folder_name"] = Value::String(name.clone());
                f
            } else {
                folder.clone()
            };
            for item in data
                .get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
            {
                if let Some(parsed) = parse_bookshelf_folder_item(&item, Some(&meta)) {
                    items.push(parsed);
                }
            }
            if data.get("has_more").and_then(Value::as_bool) != Some(true) {
                complete = true;
                break;
            }
            let next = js_num(data.get("next_offset"));
            if !next.is_finite() || next <= offset {
                error_text = format!(
                    "收藏夹 {} 分页数据无效，无法确认完整收藏",
                    if name.is_empty() {
                        folder_id.clone()
                    } else {
                        name.clone()
                    }
                );
                break;
            }
            offset = next;
        }
        if !complete && error_text.is_empty() {
            error_text = format!(
                "收藏夹 {} 分页数据无效，无法确认完整收藏",
                if name.is_empty() {
                    folder_id.clone()
                } else {
                    name.clone()
                }
            );
        }
        json!({"items": items, "complete": complete, "error": if complete { String::new() } else { error_text }, "status": status, "timedOut": timed_out, "folderName": name})
    }

    pub fn favorites(&mut self) -> Result<Value, String> {
        self.ensure_restored();
        if self.credentials.is_none() || self.profile.is_none() {
            return Ok(json!({"success": true, "signedIn": false, "account": null, "results": []}));
        }
        let token = self.generation;
        let target_user_id = js_string(self.profile.as_ref().and_then(|p| p.get("id")));
        let shelf_outcome: Result<Vec<Value>, String> = (|| {
            let params: Vec<(String, String)> =
                if id_1_30(&target_user_id) && target_user_id.chars().any(|c| c != '0') {
                    vec![("target_user_id".into(), target_user_id)]
                } else {
                    vec![]
                };
            match self.account_json(
                "/reading/bookapi/bookshelf/video/list/v1/",
                &params,
                AccountRequestOptions::default(),
            ) {
                Ok(raw) => parse_favorites(&raw),
                Err(first) => {
                    if token != self.generation {
                        return Err(first.message);
                    }
                    self.account_json(
                        "/reading/bookapi/bookshelf/video/info/v1/",
                        &[],
                        AccountRequestOptions::default(),
                    )
                    .map_err(|e| e.message)
                    .and_then(|raw| parse_favorites(&raw))
                }
            }
        })();
        let folder_result: Result<Value, String> = (|| {
            let list_start = self.now();
            let list_deadline = list_start + 20000;
            let mut folders: Vec<Value> = Vec::new();
            let mut offset: f64 = 0.0;
            let mut complete = false;
            let mut list_error = String::new();
            for _ in 0..50 {
                if self.now() >= list_deadline {
                    list_error = "收藏夹列表读取超时".into();
                    break;
                }
                match self.account_json("/reading/distribution/bookshelf_folder/list/v1/", &[], AccountRequestOptions {
                    payload: Some(json!({"offset": offset as i64, "count": 20, "preview_items_limit": 0, "has_detail": false})),
                    retryable: true, deadline: Some(list_deadline), ..Default::default()
                }) {
                    Ok(raw) => {
                        folders.extend(parse_bookshelf_folders(&raw)?);
                        let data = response_data_allowing_empty(&raw)?.unwrap_or_else(|| json!({}));
                        if data.get("has_more").and_then(Value::as_bool) != Some(true) { complete = true; break; }
                        let next = js_num(data.get("next_offset"));
                        if !next.is_finite() || next <= offset { list_error = "收藏夹列表分页数据无效，无法确认完整收藏".into(); break; }
                        offset = next;
                    }
                    Err(e) => return Ok(json!({"items": [], "folders": folders, "complete": false, "error": safe_message(&e.message, "读取收藏失败"), "status": e.status.unwrap_or(0)})),
                }
            }
            if !complete {
                return Ok(
                    json!({"items": [], "folders": folders, "complete": false, "error": if list_error.is_empty() { "收藏夹列表分页数据无效，无法确认完整收藏" } else { &list_error }}),
                );
            }
            let expected: f64 = folders
                .iter()
                .map(|f| js_num(f.get("item_count")).max(0.0))
                .sum();
            let budget = (expected * 60.0).max(20000.0).min(120000.0) as i64;
            let deadline = list_start
                + if expected > 0.0 {
                    budget
                } else if folders.len() > 5 {
                    (folders.len() as i64) * 4000
                } else {
                    20000
                };
            let mut results: Vec<Value> = Vec::new();
            for folder in &folders {
                if token != self.generation {
                    return Ok(
                        json!({"items": [], "folders": [], "complete": false, "error": "", "status": 0}),
                    );
                }
                if self.now() >= deadline {
                    results.push(json!({"items": [], "complete": false, "error": "收藏夹读取超时，已显示已读取部分", "status": 0, "timedOut": true, "folderName": js_string(folder.get("folder_name"))}));
                } else {
                    results.push(self.read_folder_detail(token, folder, deadline));
                }
            }
            if token != self.generation {
                return Ok(
                    json!({"items": [], "folders": [], "complete": false, "error": "", "status": 0}),
                );
            }
            let mut items: Vec<Value> = Vec::new();
            let mut annotated: Vec<Value> = Vec::new();
            let mut all_complete = true;
            let mut timed_out_any = false;
            let mut errors: Vec<String> = Vec::new();
            let mut partial_status = 0u16;
            for (index, folder) in folders.iter().enumerate() {
                let res = results.get(index).cloned().unwrap_or_else(|| json!({"items": [], "complete": false, "error": "收藏夹读取未完成", "status": 0}));
                let res_items = res["items"].as_array().cloned().unwrap_or_default();
                items.extend(res_items.iter().cloned());
                let loaded = res["complete"].as_bool() == Some(true);
                let res_error = js_string(res.get("error"));
                let mut ann = folder.clone();
                if let Some(obj) = ann.as_object_mut() {
                    obj.insert("loaded".into(), Value::Bool(loaded));
                    obj.insert("loaded_count".into(), json!(res_items.len()));
                    obj.insert(
                        "error".into(),
                        Value::String(if loaded {
                            String::new()
                        } else if res_error.is_empty() {
                            "收藏夹读取未完成".into()
                        } else {
                            res_error.clone()
                        }),
                    );
                }
                annotated.push(ann);
                if !loaded {
                    all_complete = false;
                    if res["timedOut"].as_bool() == Some(true) {
                        timed_out_any = true;
                    } else {
                        let msg = if res_error.is_empty() {
                            format!("收藏夹 {} 读取未完成", js_string(folder.get("folder_name")))
                        } else {
                            res_error
                        };
                        if !errors.contains(&msg) {
                            errors.push(msg);
                        }
                    }
                    if partial_status == 0 {
                        partial_status = res["status"].as_u64().unwrap_or(0) as u16;
                    }
                }
            }
            if timed_out_any && !all_complete {
                errors.push("收藏夹读取超时，已显示已读取部分".into());
            }
            Ok(
                json!({"items": items, "folders": annotated, "complete": all_complete, "error": errors.join("；"), "status": partial_status}),
            )
        })();
        if token != self.generation {
            return Ok(
                json!({"success": true, "signedIn": false, "account": null, "results": [], "complete": false}),
            );
        }
        let shelf_rows = shelf_outcome.clone().unwrap_or_default();
        let shelf_error = shelf_outcome.err();
        let (folder_rows, folders, mut folder_error, mut folder_status) = match &folder_result {
            Ok(res) => (
                res["items"].as_array().cloned().unwrap_or_default(),
                res["folders"].as_array().cloned().unwrap_or_default(),
                if res["complete"].as_bool() == Some(false) {
                    let msg = js_string(res.get("error"));
                    Some(if msg.is_empty() {
                        "收藏夹读取未完成".into()
                    } else {
                        msg
                    })
                } else {
                    None
                },
                res["status"].as_u64().unwrap_or(0) as u16,
            ),
            Err(error) => (vec![], vec![], Some(error.clone()), 0),
        };
        let folder_complete = folder_error.is_none();
        let merged = merge_favorites(&shelf_rows, &folder_rows);
        let degraded = folder_error.is_some() && ![404u16, 405].contains(&folder_status);
        if merged.is_empty() && shelf_error.is_some() && (folder_error.is_none() || degraded) {
            return Err(shelf_error.unwrap());
        }
        if merged.is_empty() && degraded && folder_complete {
            return Err(folder_error.unwrap_or_else(|| "收藏夹读取失败".into()));
        }
        let mut warnings: Vec<String> = Vec::new();
        if let Some(error) = &shelf_error {
            let msg = safe_message(error, "读取收藏失败");
            if !warnings.contains(&msg) {
                warnings.push(msg);
            }
        }
        if degraded {
            let msg = safe_message(folder_error.as_deref().unwrap_or(""), "收藏夹读取失败");
            if !warnings.contains(&msg) {
                warnings.push(msg);
            }
        }
        let _ = &mut folder_status;
        let mut extra = Map::new();
        extra.insert("results".into(), Value::Array(merged));
        extra.insert("folders".into(), Value::Array(folders));
        extra.insert(
            "complete".into(),
            Value::Bool(shelf_error.is_none() && !degraded && folder_complete),
        );
        extra.insert("warning".into(), Value::String(warnings.join("；")));
        Ok(self.public_account(extra))
    }

    pub fn favorite_folder(&mut self, folder_id: &str, folder_name: &str) -> Result<Value, String> {
        self.ensure_restored();
        if !self.require_signed_in()? {
            return Ok(
                json!({"success": false, "signedIn": false, "account": null, "results": [], "error": "请先登录红果账号"}),
            );
        }
        if !id_1_30(folder_id) || !folder_id.chars().any(|c| c != '0') {
            return Ok(json!({"success": false, "signedIn": true, "error": "收藏夹编号无效"}));
        }
        let token = self.generation;
        let res = self.read_folder_detail(
            token,
            &json!({"folder_id": folder_id, "folder_name": folder_name}),
            self.now() + 60000,
        );
        if token != self.generation {
            return Ok(
                json!({"success": true, "signedIn": false, "account": null, "results": [], "complete": false}),
            );
        }
        let complete = res["complete"].as_bool() == Some(true);
        let items = res["items"].as_array().cloned().unwrap_or_default();
        let name = {
            let n = js_string(res.get("folderName"));
            if n.is_empty() {
                folder_name.to_string()
            } else {
                n
            }
        };
        let err = js_string(res.get("error"));
        let meta = json!({"folder_id": folder_id, "folder_name": name, "loaded": complete, "loaded_count": items.len(), "error": if complete { String::new() } else { err.clone() }});
        if items.is_empty() && !complete {
            let mut value = self.public_account(Map::new());
            value["results"] = json!([]);
            value["folder"] = meta;
            value["complete"] = Value::Bool(false);
            value["success"] = Value::Bool(false);
            value["error"] = Value::String(if err.is_empty() {
                "收藏夹读取失败，请稍后重试".into()
            } else {
                err
            });
            return Ok(value);
        }
        let mut extra = Map::new();
        extra.insert("results".into(), Value::Array(items));
        extra.insert("folder".into(), meta);
        extra.insert("complete".into(), Value::Bool(complete));
        extra.insert(
            "warning".into(),
            Value::String(if complete { String::new() } else { err }),
        );
        Ok(self.public_account(extra))
    }

    pub fn set_favorite(&mut self, series_id: &str, favorite: bool) -> Result<Value, String> {
        self.ensure_restored();
        if !self.require_signed_in()? {
            return Ok(json!({"success": false, "signedIn": false, "error": "请先登录红果账号"}));
        }
        let token = self.generation;
        let before = match self.favorites() {
            Ok(v) => v,
            Err(e) => {
                return Ok(
                    json!({"success": false, "signedIn": false, "confirmed": false, "error": safe_message(&e, "账号操作失败")}),
                )
            }
        };
        if token != self.generation {
            return Ok(
                json!({"success": false, "signedIn": false, "confirmed": false, "error": "账号已切换，请刷新收藏"}),
            );
        }
        if before["success"] != true {
            return Ok(before);
        }
        if before.get("complete").and_then(Value::as_bool) == Some(false) {
            let mut v = before;
            v["success"] = Value::Bool(false);
            v["confirmed"] = Value::Bool(false);
            v["error"] = if js_string(v.get("warning")).is_empty() {
                Value::String("官方收藏读取不完整，未执行修改".into())
            } else {
                v["warning"].clone()
            };
            return Ok(v);
        }
        let rows = before["results"].as_array().cloned().unwrap_or_default();
        let row = rows
            .iter()
            .find(|r| r["series_id"].as_str() == Some(series_id))
            .cloned();
        let on_shelf = row
            .as_ref()
            .and_then(|r| r.get("onShelf"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if favorite && on_shelf {
            let mut v = before;
            v["confirmed"] = Value::Bool(true);
            v["favorite"] = Value::Bool(true);
            return Ok(v);
        }
        if !favorite && row.is_none() {
            let mut v = before;
            v["confirmed"] = Value::Bool(true);
            v["favorite"] = Value::Bool(false);
            return Ok(v);
        }
        let mut write_error = String::new();
        if favorite {
            if let Ok(payload) = favorite_update_payload(series_id, true, self.now() as f64) {
                if let Err(e) = self.account_json(
                    "/reading/bookapi/bookshelf/video/update/v1/",
                    &[],
                    AccountRequestOptions {
                        payload: Some(payload),
                        ..Default::default()
                    },
                ) {
                    write_error = e.message;
                }
            }
        } else if let Some(row) = &row {
            if on_shelf {
                if let Ok(payload) = favorite_update_payload(series_id, false, self.now() as f64) {
                    if let Err(e) = self.account_json(
                        "/reading/bookapi/bookshelf/video/update/v1/",
                        &[],
                        AccountRequestOptions {
                            payload: Some(payload),
                            ..Default::default()
                        },
                    ) {
                        write_error = e.message;
                    }
                }
            }
            let mut by_item: Vec<(String, Vec<String>, Option<Value>)> = Vec::new();
            for membership in row
                .get("folderMemberships")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
            {
                let mut item_id = js_string(membership.get("itemId"));
                if item_id.is_empty() {
                    let r = js_string(row.get("itemId"));
                    item_id = if r.is_empty() {
                        series_id.to_string()
                    } else {
                        r
                    };
                }
                let folder_id = js_string(membership.get("folderId"));
                if let Some(entry) = by_item.iter_mut().find(|(id, _, _)| id == &item_id) {
                    entry.1.push(folder_id);
                } else {
                    by_item.push((item_id, vec![folder_id], Some(membership)));
                }
            }
            for (item_id, folder_ids, membership) in by_item {
                let ct = js_num(
                    membership
                        .as_ref()
                        .and_then(|m| m.get("contentType"))
                        .filter(|v| !v.is_null())
                        .or_else(|| row.get("contentType")),
                );
                let bt_val = membership
                    .as_ref()
                    .and_then(|m| m.get("bookType"))
                    .filter(|v| !v.is_null())
                    .or_else(|| row.get("bookType"));
                let bt = if bt_val.is_some() {
                    js_num(bt_val)
                } else {
                    2.0
                };
                if let Ok(payload) = folder_remove_payload(&item_id, &folder_ids, ct, bt) {
                    if let Err(e) = self.account_json(
                        "/reading/distribution/bookshelf_folder/item/update/v1/",
                        &[],
                        AccountRequestOptions {
                            payload: Some(payload),
                            ..Default::default()
                        },
                    ) {
                        if write_error.is_empty() {
                            write_error = e.message;
                        }
                    }
                }
            }
        }
        if token != self.generation {
            return Ok(
                json!({"success": false, "signedIn": false, "error": "账号已切换，请刷新收藏"}),
            );
        }
        let after = match self.favorites() {
            Ok(v) => v,
            Err(e) => {
                return Ok(
                    json!({"success": false, "signedIn": false, "confirmed": false, "error": safe_message(&e, "账号操作失败")}),
                )
            }
        };
        if token != self.generation {
            return Ok(
                json!({"success": false, "signedIn": false, "error": "账号已切换，请刷新收藏"}),
            );
        }
        let matching: Vec<Value> = after["results"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r["series_id"].as_str() == Some(series_id))
            .collect();
        let present = !matching.is_empty();
        let shelf_present = matching
            .iter()
            .any(|r| r["onShelf"].as_bool() == Some(true));
        let confirmed = after.get("complete").and_then(Value::as_bool) != Some(false)
            && if favorite { shelf_present } else { !present };
        let mut v = after;
        v["confirmed"] = Value::Bool(confirmed);
        v["favorite"] = Value::Bool(favorite);
        if confirmed {
            v["success"] = Value::Bool(true);
        } else {
            v["success"] = Value::Bool(false);
            v["error"] = Value::String(safe_message(
                &write_error,
                if favorite {
                    "加入收藏结果未确认，请刷新后重试"
                } else {
                    "取消收藏结果未确认，请刷新后重试"
                },
            ));
        }
        Ok(v)
    }

    pub fn move_favorite(&mut self, opts: &Value) -> Result<Value, String> {
        self.ensure_restored();
        if !self.require_signed_in()? {
            return Ok(json!({"success": false, "signedIn": false, "error": "请先登录红果账号"}));
        }
        let token = self.generation;
        let before = match self.favorites() {
            Ok(v) => v,
            Err(e) => {
                return Ok(
                    json!({"success": false, "signedIn": false, "confirmed": false, "error": safe_message(&e, "账号操作失败")}),
                )
            }
        };
        if token != self.generation {
            return Ok(
                json!({"success": false, "signedIn": false, "confirmed": false, "error": "账号已切换，请刷新收藏"}),
            );
        }
        if before["success"] != true {
            return Ok(before);
        }
        if before.get("complete").and_then(Value::as_bool) == Some(false) {
            let mut v = before;
            v["success"] = Value::Bool(false);
            v["confirmed"] = Value::Bool(false);
            v["error"] = if js_string(v.get("warning")).is_empty() {
                Value::String("官方收藏读取不完整，未执行修改".into())
            } else {
                v["warning"].clone()
            };
            return Ok(v);
        }
        let item_id = js_string(opts.get("itemId"));
        let source = js_string(opts.get("sourceFolderId"));
        let target = js_string(opts.get("targetFolderId"));
        let ct = js_num(opts.get("content_type"));
        let bt = if opts.get("book_type").is_some() {
            js_num(opts.get("book_type"))
        } else {
            2.0
        };
        let mut write_error = String::new();
        if let Ok(payload) =
            folder_move_payload(&item_id, &source, &target, ct, bt, self.now() as f64)
        {
            if let Err(e) = self.account_json(
                "/reading/distribution/bookshelf_folder/item/update/v1/",
                &[],
                AccountRequestOptions {
                    payload: Some(payload),
                    ..Default::default()
                },
            ) {
                write_error = e.message;
            }
        }
        if token != self.generation {
            return Ok(
                json!({"success": false, "signedIn": false, "error": "账号已切换，请刷新收藏"}),
            );
        }
        let after = match self.favorites() {
            Ok(v) => v,
            Err(e) => {
                return Ok(
                    json!({"success": false, "signedIn": false, "confirmed": false, "error": safe_message(&e, "账号操作失败")}),
                )
            }
        };
        if token != self.generation {
            return Ok(
                json!({"success": false, "signedIn": false, "error": "账号已切换，请刷新收藏"}),
            );
        }
        let rows = after["results"].as_array().cloned().unwrap_or_default();
        let row = rows.iter().find(|r| {
            r["itemId"].as_str() == Some(item_id.as_str())
                || r.get("folderMemberships")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .any(|m| m["itemId"].as_str() == Some(item_id.as_str()))
                    })
                    .unwrap_or(false)
        });
        let confirmed = after.get("complete").and_then(Value::as_bool) != Some(false)
            && row
                .map(|r| {
                    let ids = r
                        .get("folderIds")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    ids.iter().any(|id| id.as_str() == Some(target.as_str()))
                        && !ids.iter().any(|id| id.as_str() == Some(source.as_str()))
                })
                .unwrap_or(false);
        let mut v = after;
        v["confirmed"] = Value::Bool(confirmed);
        if confirmed {
            v["success"] = Value::Bool(true);
        } else {
            v["success"] = Value::Bool(false);
            v["error"] = Value::String(safe_message(
                &write_error,
                "移动收藏夹结果未确认，请刷新后重试",
            ));
        }
        Ok(v)
    }

    fn folder_mutation(
        &mut self,
        payload: Result<Value, String>,
        fallback: &str,
    ) -> Result<Value, String> {
        self.ensure_restored();
        if !self.require_signed_in()? {
            return Ok(json!({"success": false, "signedIn": false, "error": "请先登录红果账号"}));
        }
        let payload = payload?;
        let raw = self
            .account_json(
                "/reading/distribution/bookshelf_folder/update/v1/",
                &[],
                AccountRequestOptions {
                    payload: Some(payload),
                    ..Default::default()
                },
            )
            .map_err(|e| e.message)?;
        assert_ok_code(&raw, fallback)?;
        self.favorites()
    }

    pub fn create_folder(&mut self, name: &str) -> Result<Value, String> {
        self.folder_mutation(build_create_folder_payload(name), "新建收藏夹失败")
    }
    pub fn rename_folder(&mut self, folder_id: &str, name: &str) -> Result<Value, String> {
        self.folder_mutation(
            build_rename_folder_payload(folder_id, name)
                .map(|s| serde_json::from_str(&s).unwrap_or(Value::Null)),
            "重命名收藏夹失败",
        )
    }
    pub fn delete_folders(&mut self, folder_ids: &[String]) -> Result<Value, String> {
        self.folder_mutation(
            build_delete_folders_payload(folder_ids)
                .map(|s| serde_json::from_str(&s).unwrap_or(Value::Null)),
            "删除收藏夹失败",
        )
    }

    fn unsigned(&mut self, result: Value) -> Result<bool, Value> {
        self.ensure_restored();
        if self.credentials.is_none() || self.profile.is_none() {
            return Err(result);
        }
        Ok(true)
    }

    pub fn get_likes(&mut self, offset: f64) -> Result<Value, String> {
        if let Err(v) = self.unsigned(json!({"success": true, "signedIn": false, "items": [], "hasMore": false, "nextOffset": 0})) { return Ok(v); }
        let safe_offset = offset.max(0.0).min(2000.0).floor() as i64;
        let raw = self
            .account_json(
                "/reading/ugc/action/mget/v",
                &[
                    ("object_type_list".into(), "6,15,10".into()),
                    ("action_type".into(), "3".into()),
                    ("offset".into(), safe_offset.to_string()),
                    ("count".into(), "100".into()),
                ],
                AccountRequestOptions {
                    host: Some("api5-normal-lq.fqnovel.com".into()),
                    ..Default::default()
                },
            )
            .map_err(|e| e.message)?;
        let clean_cover = |s: &str| clean_account_cover(Some(&Value::String(s.to_string())));
        let parsed = parse_likes_page(&raw, Some(&clean_cover))?;
        let mut extra = Map::new();
        if let Some(obj) = parsed.as_object() {
            for (k, v) in obj {
                extra.insert(k.clone(), v.clone());
            }
        }
        Ok(self.public_account(extra))
    }

    pub fn set_series_like(
        &mut self,
        series_id: &str,
        video_id: &str,
        liked: bool,
    ) -> Result<Value, String> {
        if let Err(v) =
            self.unsigned(json!({"success": false, "signedIn": false, "error": "请先登录红果账号"}))
        {
            return Ok(v);
        }
        let payload = build_series_like_payload(series_id, video_id, liked)?;
        let raw = self
            .account_json(
                "/novel/articleapi/do_action/v1/",
                &[],
                AccountRequestOptions {
                    payload: Some(payload),
                    ..Default::default()
                },
            )
            .map_err(|e| e.message)?;
        assert_ok_code(
            &raw,
            if liked {
                "点赞失败"
            } else {
                "取消点赞失败"
            },
        )?;
        Ok(json!({"success": true, "liked": liked}))
    }

    pub fn get_reservations(&mut self, online: bool, offset: f64) -> Result<Value, String> {
        if let Err(v) = self.unsigned(json!({"success": true, "signedIn": false, "items": [], "hasMore": false, "nextOffset": 0})) { return Ok(v); }
        let safe_offset = offset.max(0.0).min(2000.0).floor() as i64;
        let raw = self
            .account_json(
                "/reading/user/subscribe/list/v1/",
                &[
                    ("limit".into(), "20".into()),
                    ("offset".into(), safe_offset.to_string()),
                    ("subscribe_offset".into(), safe_offset.to_string()),
                    ("tab_type".into(), "13".into()),
                    ("subscribe_order_type".into(), "0".into()),
                    ("swipe_type".into(), "0".into()),
                    ("need_calendar_schema".into(), "false".into()),
                    ("is_online".into(), online.to_string()),
                ],
                AccountRequestOptions {
                    host: Some("api5-normal-lq.fqnovel.com".into()),
                    ..Default::default()
                },
            )
            .map_err(|e| e.message)?;
        let clean_cover = |s: &str| clean_account_cover(Some(&Value::String(s.to_string())));
        let parsed = parse_reservations_page(&raw, online, Some(&clean_cover))?;
        let mut extra = Map::new();
        if let Some(obj) = parsed.as_object() {
            for (k, v) in obj {
                extra.insert(k.clone(), v.clone());
            }
        }
        Ok(self.public_account(extra))
    }

    pub fn set_reservation(&mut self, item_id: &str, reserved: bool) -> Result<Value, String> {
        if let Err(v) =
            self.unsigned(json!({"success": false, "signedIn": false, "error": "请先登录红果账号"}))
        {
            return Ok(v);
        }
        let payload = build_reservation_payload(item_id, reserved)?;
        let raw = self
            .account_json(
                "/reading/bookapi/search/uncover_subscribe/v",
                &[],
                AccountRequestOptions {
                    payload: Some(payload),
                    gzip: true,
                    host: Some("api5-normal-lq.fqnovel.com".into()),
                    ..Default::default()
                },
            )
            .map_err(|e| e.message)?;
        assert_ok_code(
            &raw,
            if reserved {
                "预约失败"
            } else {
                "取消预约失败"
            },
        )?;
        Ok(json!({"success": true, "reserved": reserved}))
    }

    pub fn delete_reservations(&mut self, item_ids: &[Value]) -> Result<Value, String> {
        if let Err(v) =
            self.unsigned(json!({"success": false, "signedIn": false, "error": "请先登录红果账号"}))
        {
            return Ok(v);
        }
        let mut ids: Vec<String> = Vec::new();
        for id in item_ids {
            let valid = valid_numeric_id(Some(id), 6, 30);
            if !valid.is_empty() && !ids.contains(&valid) {
                ids.push(valid);
            }
        }
        if ids.is_empty() {
            return Err("请选择要删除的预约".into());
        }
        let raw = self
            .account_json(
                "/reading/user/subscribe/delete/v",
                &[],
                AccountRequestOptions {
                    payload: Some(json!({"tab_type": 13, "item_ids": ids})),
                    host: Some("api5-normal-lq.fqnovel.com".into()),
                    ..Default::default()
                },
            )
            .map_err(|e| e.message)?;
        assert_ok_code(&raw, "删除预约失败")?;
        Ok(json!({"success": true, "deleted": ids.len()}))
    }

    pub fn publish_interaction(&mut self, opts: &Value) -> Result<Value, String> {
        if let Err(v) =
            self.unsigned(json!({"success": false, "signedIn": false, "error": "请先登录红果账号"}))
        {
            return Ok(v);
        }
        let kind = opts
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("comments");
        let series_id = js_string(opts.get("seriesId"));
        let video_id = js_string(opts.get("videoId"));
        let text = opts.get("text").and_then(Value::as_str).unwrap_or("");
        let offset = js_num(opts.get("offsetMs"));
        let duration = js_num(opts.get("durationMs"));
        let reply = opts.get("replyTarget");
        let reply_comment = reply
            .and_then(|r| r.get("commentId"))
            .and_then(Value::as_str);
        let reply_reply = reply.and_then(|r| r.get("replyId")).and_then(Value::as_str);
        let reply_user = reply.and_then(|r| r.get("userId")).and_then(Value::as_str);
        let (path, body) = build_publish_payload(
            kind,
            &series_id,
            &video_id,
            text,
            offset,
            duration,
            reply_comment,
            reply_reply,
            reply_user,
        )?;
        let extra = HashMap::from([
            ("comment-source".into(), "4".to_string()),
            ("server-channel".into(), "18".to_string()),
        ]);
        let raw = self
            .account_json(
                &path,
                &[],
                AccountRequestOptions {
                    payload: Some(body),
                    extra_headers: extra,
                    ..Default::default()
                },
            )
            .map_err(|e| e.message)?;
        let data = assert_ok_code(&raw, "发送失败")?;
        let is_reply = kind == "replies" || kind == "danmaku-replies";
        let obj = data
            .get(if is_reply { "reply" } else { "comment" })
            .filter(|v| v.is_object())
            .unwrap_or(&data);
        let mut comment_id = js_string(obj.get("reply_id"));
        if comment_id.is_empty() {
            comment_id = js_string(obj.get("comment_id"));
        }
        Ok(
            json!({"success": true, "commentId": comment_id, "message": "已提交给红果，公开展示可能稍有延迟。"}),
        )
    }

    pub fn like_interaction(&mut self, opts: &Value) -> Result<Value, String> {
        let kind = opts
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("comments");
        let comment_id = js_string(opts.get("commentId"));
        let video_id = js_string(opts.get("videoId"));
        let liked = opts.get("liked").and_then(Value::as_bool) != Some(false);
        let payload = build_comment_like_payload(kind, &comment_id, &video_id, liked)?;
        if let Err(v) =
            self.unsigned(json!({"success": false, "signedIn": false, "error": "请先登录红果账号"}))
        {
            return Ok(v);
        }
        let extra = if kind == "danmaku" {
            HashMap::new()
        } else {
            HashMap::from([
                ("comment-source".into(), "4".to_string()),
                ("server-channel".into(), "18".to_string()),
            ])
        };
        let raw = self
            .account_json(
                "/novel/commentapi/comment/do_action/v1/",
                &[],
                AccountRequestOptions {
                    payload: Some(payload),
                    extra_headers: extra,
                    ..Default::default()
                },
            )
            .map_err(|e| e.message)?;
        assert_ok_code(
            &raw,
            if liked {
                "点赞失败"
            } else {
                "取消点赞失败"
            },
        )?;
        Ok(json!({"success": true, "liked": liked}))
    }

    pub fn delete_interaction(&mut self, opts: &Value) -> Result<Value, String> {
        let kind = opts
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("comments");
        let comment_id = js_string(opts.get("commentId"));
        let payload = build_delete_comment_payload(kind, &comment_id)?;
        if let Err(v) =
            self.unsigned(json!({"success": false, "signedIn": false, "error": "请先登录红果账号"}))
        {
            return Ok(v);
        }
        let raw = self
            .account_json(
                "/novel/commentapi/comment/del/v1/",
                &[],
                AccountRequestOptions {
                    payload: Some(payload),
                    ..Default::default()
                },
            )
            .map_err(|e| e.message)?;
        assert_ok_code(&raw, "删除失败")?;
        Ok(json!({"success": true}))
    }

    pub fn get_message_unread(&mut self) -> Result<Value, String> {
        if let Err(v) = self.unsigned(json!({"success": true, "signedIn": false, "counts": {"total": 0, "mention": 0, "comment": 0, "like": 0, "fan": 0, "system": 0}})) { return Ok(v); }
        let raw = self
            .account_json(
                "/reading/msgapi/getnewmsggroupcount/v",
                &[
                    ("skip_cache".into(), "false".into()),
                    ("im_merchant_msg_count".into(), "0".into()),
                    ("im_conversation_msg_count".into(), "0".into()),
                    ("is_pull_notifications".into(), "false".into()),
                    ("im_show_count".into(), "true".into()),
                    ("msg_group_list_type".into(), "2".into()),
                ],
                AccountRequestOptions {
                    host: Some("api5-normal-lq.fqnovel.com".into()),
                    ..Default::default()
                },
            )
            .map_err(|e| e.message)?;
        let mut extra = Map::new();
        extra.insert("counts".into(), parse_message_unread(&raw)?);
        Ok(self.public_account(extra))
    }

    pub fn get_messages(&mut self, group_type: i64, cursor: &str) -> Result<Value, String> {
        if let Err(v) = self.unsigned(json!({"success": true, "signedIn": false, "items": [], "hasMore": false, "nextCursor": ""})) { return Ok(v); }
        let safe_group = if [10, 2, 3, 1].contains(&group_type) {
            group_type
        } else {
            10
        };
        let raw = self
            .account_json(
                "/reading/msgapi/get_ugc_message/v",
                &[
                    ("msg_group_type".into(), safe_group.to_string()),
                    ("count".into(), "20".into()),
                    (
                        "cursor".into(),
                        if cursor.is_empty() {
                            "0".into()
                        } else {
                            cursor.to_string()
                        },
                    ),
                    ("before_session_read_max_msg_id".into(), "0".into()),
                ],
                AccountRequestOptions {
                    host: Some("api5-normal-lq.fqnovel.com".into()),
                    ..Default::default()
                },
            )
            .map_err(|e| e.message)?;
        let clean_cover = |s: &str| clean_account_cover(Some(&Value::String(s.to_string())));
        let parsed = parse_messages_page(&raw, Some(&clean_cover))?;
        let mut extra = Map::new();
        if let Some(obj) = parsed.as_object() {
            for (k, v) in obj {
                extra.insert(k.clone(), v.clone());
            }
        }
        Ok(self.public_account(extra))
    }

    pub fn get_user_profile(&mut self, user_id: &str) -> Result<Value, String> {
        let uid = valid_numeric_id(Some(&Value::String(user_id.into())), 5, 30);
        if uid.is_empty() {
            return Err("创作者编号无效".into());
        }
        if let Err(v) = self.unsigned(json!({"success": false, "signedIn": false, "error": "请先登录红果账号后查看创作者主页"})) { return Ok(v); }
        let raw = self
            .account_json(
                "/reading/user/profile/get/v",
                &[
                    ("target_user_id".into(), uid.clone()),
                    ("user_id".into(), uid),
                ],
                AccountRequestOptions {
                    host: Some("api5-normal-lq.fqnovel.com".into()),
                    ..Default::default()
                },
            )
            .map_err(|e| e.message)?;
        let clean_cover = |s: &str| clean_account_cover(Some(&Value::String(s.to_string())));
        let mut extra = Map::new();
        extra.insert(
            "creator".into(),
            parse_creator_profile(&raw, Some(&clean_cover))?,
        );
        Ok(self.public_account(extra))
    }

    pub fn get_user_works(&mut self, user_id: &str, cursor: &str) -> Result<Value, String> {
        let uid = valid_numeric_id(Some(&Value::String(user_id.into())), 5, 30);
        if uid.is_empty() {
            return Err("创作者编号无效".into());
        }
        if let Err(v) = self.unsigned(json!({"success": false, "signedIn": false, "error": "请先登录红果账号后查看创作者作品"})) { return Ok(v); }
        let raw = self
            .account_json(
                "/novel/commentapi/user/profile/v1/",
                &[
                    ("target_user_id".into(), uid),
                    ("tab_type".into(), "1".into()),
                    ("sub_tab_type".into(), "0".into()),
                    ("profile_user_type".into(), "1".into()),
                    ("count".into(), "20".into()),
                    (
                        "cursor".into(),
                        if cursor.is_empty() {
                            "0".into()
                        } else {
                            cursor.to_string()
                        },
                    ),
                    ("sort".into(), "0".into()),
                    ("is_video_tab_comment".into(), "1".into()),
                ],
                AccountRequestOptions {
                    host: Some("api5-normal-lq.fqnovel.com".into()),
                    ..Default::default()
                },
            )
            .map_err(|e| e.message)?;
        let clean_cover = |s: &str| clean_account_cover(Some(&Value::String(s.to_string())));
        let parsed = parse_creator_works(&raw, Some(&clean_cover))?;
        let mut extra = Map::new();
        if let Some(obj) = parsed.as_object() {
            for (k, v) in obj {
                extra.insert(k.clone(), v.clone());
            }
        }
        Ok(self.public_account(extra))
    }

    pub fn set_follow_user(&mut self, user_id: &str, following: bool) -> Result<Value, String> {
        if let Err(v) =
            self.unsigned(json!({"success": false, "signedIn": false, "error": "请先登录红果账号"}))
        {
            return Ok(v);
        }
        let uid = valid_numeric_id(Some(&Value::String(user_id.into())), 5, 30);
        if uid.is_empty() {
            return Err("创作者编号无效".into());
        }
        if self
            .profile
            .as_ref()
            .and_then(|p| p.get("id"))
            .and_then(Value::as_str)
            == Some(uid.as_str())
        {
            return Err("不能关注自己".into());
        }
        let payload = build_follow_user_payload(&uid, following)?;
        let raw = self
            .account_json(
                "/novel/commentapi/comment/do_action/v1/",
                &[],
                AccountRequestOptions {
                    payload: Some(payload),
                    host: Some("api5-normal-lq.fqnovel.com".into()),
                    ..Default::default()
                },
            )
            .map_err(|e| e.message)?;
        assert_ok_code(
            &raw,
            if following {
                "关注失败"
            } else {
                "取消关注失败"
            },
        )?;
        Ok(json!({"success": true, "following": following}))
    }
}
