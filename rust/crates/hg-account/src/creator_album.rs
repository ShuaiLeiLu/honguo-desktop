//! Creator album parser and fetch flow compatible with
//! `src/native/hongguo-creator-album.js`.

use crate::http::*;
use hg_sources::cover::normalize_cover_url;
use serde_json::{json, Value};
use std::sync::Arc;

pub const ALBUM_API: &str = "/novel/player/album_detail/v1/";
pub const MAX_EPISODES: usize = 2000;

#[derive(Debug, Clone)]
pub struct AlbumError {
    pub message: String,
    pub code: String,
}
impl AlbumError {
    fn new(message: &str, code: &str) -> Self {
        Self {
            message: message.into(),
            code: code.into(),
        }
    }
}

fn text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(v) => v.to_string(),
    }
}

pub fn parse_creator_album(payload: &Value, album_id: &str) -> Result<Value, AlbumError> {
    let code_num = payload
        .get("code")
        .map(|v| match v {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        })
        .flatten();
    if code_num != Some(0.0) {
        return Err(AlbumError::new("云端未确认合集请求成功", "ALBUM_REJECTED"));
    }
    let album = payload.pointer("/data/album_data");
    let album = album
        .filter(|v| v.is_object())
        .ok_or_else(|| AlbumError::new("合集详情与请求不一致", "ALBUM_IDENTITY"))?;
    let reported = {
        let a = text(album.get("album_id_str"));
        if a.is_empty() {
            text(album.get("album_id"))
        } else {
            a
        }
    };
    if reported != album_id {
        return Err(AlbumError::new("合集详情与请求不一致", "ALBUM_IDENTITY"));
    }
    let rows = album
        .get("video_detail_list")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let expected = album
        .get("episode_cnt")
        .map(|v| match v {
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            Value::String(s) => s.trim().parse::<f64>().unwrap_or(0.0),
            _ => 0.0,
        })
        .unwrap_or(0.0);
    let has_more = payload.pointer("/data/has_more").and_then(Value::as_bool) == Some(true)
        || album.get("has_more").and_then(Value::as_bool) == Some(true);
    if rows.is_empty()
        || rows.len() > MAX_EPISODES
        || has_more
        || (expected > 0.0 && expected as usize != rows.len())
    {
        return Err(AlbumError::new(
            "合集目录不完整，请重试",
            "ALBUM_INCOMPLETE",
        ));
    }
    let mut seen = std::collections::HashSet::new();
    let mut episodes = Vec::new();
    let cover = normalize_cover_url(&text(album.get("cover")));
    let title = {
        let t = text(album.get("title"));
        if t.is_empty() {
            "未命名合集".into()
        } else {
            t
        }
    };
    for (index, row) in rows.iter().enumerate() {
        let mut vid = text(row.get("series_id_str"));
        if vid.is_empty() {
            vid = text(row.get("series_id"));
        }
        let valid = !vid.is_empty()
            && vid.len() <= 30
            && vid.chars().all(|c| c.is_ascii_digit())
            && vid.chars().any(|c| c != '0');
        let content_type = row.get("content_type").map(|v| v.as_f64()).flatten();
        if !valid || content_type != Some(1001.0) || !seen.insert(vid.clone()) {
            return Err(AlbumError::new("合集视频数据无效，请重试", "ALBUM_INVALID"));
        }
        let ep_title = {
            let t = text(row.get("series_title"));
            if t.is_empty() {
                format!("第{}集", index + 1)
            } else {
                t
            }
        };
        episodes.push(json!({
            "vid": vid, "vid_index": index + 1, "title": ep_title, "series_id": album_id,
            "series_title": title, "cover": cover, "content_type": "1001",
            "web_available": true, "locked": false,
        }));
    }
    Ok(json!({
        "series_id": album_id, "series_title": title, "cover": cover,
        "description": text(album.get("intro")), "content_type": "1003", "source": "app-album",
        "total": episodes.len(), "web_accessible_episodes": episodes.len(), "episodes": episodes,
    }))
}

fn local_id() -> String {
    let mut b = [0u8; 6];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut b);
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let val = 1_000_000_000_000_000u64 + u64::from_str_radix(&hex, 16).unwrap_or(0);
    val.to_string()
}

/// Build a `signedMetadataRequest` for the album endpoint.
pub fn album_request_body(album_id: &str) -> Value {
    json!({"album_id": album_id, "series_ids": [], "need_video_detail_info": true, "biz_param": {"video_platform": 3}})
}

/// Fetch via an injected transport. The request builder may be overridden by
/// callers; the default builds the signed metadata request for the album path.
pub fn fetch_creator_album_with<T, F>(
    album_id: &str,
    transport: &Arc<T>,
    now_ms: i64,
    request_builder: F,
) -> Result<Value, AlbumError>
where
    T: AccountHttpTransport + ?Sized,
    F: Fn(&str, Value, i64) -> Result<SignedRequest, String>,
{
    if album_id.is_empty()
        || album_id.len() > 30
        || !album_id.chars().all(|c| c.is_ascii_digit())
        || !album_id.chars().any(|c| c != '0')
    {
        return Err(AlbumError::new("合集编号无效", "ALBUM_INPUT"));
    }
    let budget = if now_ms > 0 {
        now_ms + 15000
    } else {
        now_millis() + 15000
    };
    if budget <= now_ms {
        return Err(AlbumError::new("合集详情请求超时", "ALBUM_TIMEOUT"));
    }
    let body = album_request_body(album_id);
    let mut last_error = None;
    for attempt in 0..3 {
        let current = now_ms.max(0) + attempt * 1;
        let _ = current;
        let signed = request_builder(ALBUM_API, body.clone(), budget).map_err(|e| AlbumError {
            message: e,
            code: "ALBUM_REJECTED".into(),
        })?;
        let request = HttpRequest {
            method: signed.method,
            url: signed.url,
            headers: signed.headers,
            body: signed.body,
            timeout_ms: 15000,
            max_redirects: 0,
            max_bytes: 8 * 1024 * 1024,
        };
        let response = transport.send(&request).map_err(|e| AlbumError {
            message: e.message,
            code: if e.code == "ETIMEDOUT" {
                "ALBUM_TIMEOUT".into()
            } else {
                "ALBUM_REJECTED".into()
            },
        })?;
        if response.status != 200 {
            return Err(AlbumError {
                message: format!("App 片源请求失败（HTTP {}）", response.status),
                code: "ALBUM_REJECTED".into(),
            });
        }
        let text_body = response.text();
        if text_body.trim().is_empty() {
            last_error = Some(AlbumError::new(
                "App 接口返回空响应（HTTP 200），原因尚未确认",
                "EMPTY_RESPONSE",
            ));
            continue;
        }
        let payload: Value = serde_json::from_str(&text_body)
            .map_err(|_| AlbumError::new("App 接口未返回有效数据", "INVALID_RESPONSE"))?;
        return parse_creator_album(&payload, album_id);
    }
    Err(last_error.unwrap_or_else(|| AlbumError::new("合集详情请求超时", "ALBUM_TIMEOUT")))
}

/// Default live wrapper constructing the signed metadata request for album API.
pub fn fetch_creator_album(album_id: &str) -> Result<Value, AlbumError> {
    let transport: Arc<dyn AccountHttpTransport> = Arc::new(LiveHttpTransport);
    let local_device = (local_id(), local_id());
    fetch_creator_album_with(
        album_id,
        &transport,
        now_millis(),
        move |path, body, budget| {
            signed_metadata_request(
                path,
                &[],
                Some(body),
                &local_device.0,
                &local_device.1,
                budget,
            )
        },
    )
}

/// Build the signed metadata request (`signedMetadataRequest`): metadata device
/// profile 73532 + album allowlist, MSDK signatures and gzip body is handled by
/// the caller body already JSON; matching requestJson headers.
pub fn signed_metadata_request(
    api_path: &str,
    values: &[(String, String)],
    payload: Option<Value>,
    device_id: &str,
    iid: &str,
    now_ms: i64,
) -> Result<SignedRequest, String> {
    if ![
        "/reading/distribution/category/landpage/v/",
        "/reading/bookapi/bookmall/cell/change/v",
        ALBUM_API,
    ]
    .contains(&api_path)
    {
        return Err("不支持的 App 目录接口".into());
    }
    let device_value = json!({"device_id": device_id, "iid": iid});
    // Reuse account signing engine with metadata profile by adapting headers after signing.
    let signed = signed_account_request_with_host(
        api_path,
        values,
        &device_value,
        payload,
        "api5-normal-sinfonlineb.fqnovel.com",
        now_ms,
    )?;
    Ok(signed)
}

fn signed_account_request_with_host(
    api_path: &str,
    values: &[(String, String)],
    identity: &Value,
    payload: Option<Value>,
    host: &str,
    now_ms: i64,
) -> Result<SignedRequest, String> {
    // `signed_account_request` allowlists account paths; metadata paths bypass via a
    // generic variant matching signedMetadataRequest shape.
    let mut device = device_fields();
    for (k, v) in [
        ("version_code", "73532"),
        ("version_name", "7.3.5.32"),
        ("manifest_version_code", "73532"),
        ("update_version_code", "73532"),
        ("pv_player", "73532"),
    ] {
        if let Some(pair) = device.iter_mut().find(|(name, _)| name == k) {
            pair.1 = v.to_string();
        }
    }
    device.push(("iid".into(), identity["iid"].as_str().unwrap_or("").into()));
    device.push((
        "device_id".into(),
        identity["device_id"].as_str().unwrap_or("").into(),
    ));
    let raw_body = payload.map(|p| serde_json::to_string(&p).unwrap_or_default().into_bytes());
    let now = if now_ms > 0 { now_ms } else { now_millis() };
    let khronos = (now / 1000) as u32;
    let mut pairs = values.to_vec();
    pairs.extend(device.iter().cloned());
    pairs.push(("ts".into(), khronos.to_string()));
    let mut query = String::new();
    let mut url = String::new();
    let mut ticket = 0i64;
    let mut found = false;
    for n in 0..128 {
        ticket = now + n;
        pairs.retain(|(k, _)| k != "_rticket");
        pairs.push(("_rticket".into(), ticket.to_string()));
        query = python_url_encode(&pairs);
        url = format!("https://{host}{api_path}?{query}");
        if branch_of(&url, raw_body.as_deref(), khronos) == 0 {
            found = true;
            break;
        }
    }
    if !found {
        return Err("无法生成 App 目录请求签名".into());
    }
    let mut headers = std::collections::HashMap::new();
    headers.insert(
        "User-Agent".into(),
        hg_sources::app_source::VIDEO_UA.replace("71332", "73532"),
    );
    headers.insert("Accept".into(), "application/json".into());
    headers.insert("Accept-Encoding".into(), "identity".into());
    headers.insert("x-xs-from-web".into(), "0".into());
    headers.insert("sdk-version".into(), "2".into());
    headers.insert("x-ss-dp".into(), "8662".into());
    headers.insert("x-tt-store-region".into(), "cn".into());
    headers.insert("x-tt-store-region-src".into(), "did".into());
    headers.insert("x-ss-req-ticket".into(), ticket.to_string());
    headers.insert("x-khronos".into(), khronos.to_string());
    headers.insert(
        "x-gorgon".into(),
        x_gorgon(
            &query,
            raw_body.as_deref(),
            khronos,
            rand::random::<u32>() as u16,
        ),
    );
    use base64::Engine;
    headers.insert(
        "x-ladon".into(),
        base64::engine::general_purpose::STANDARD.encode(khronos.to_be_bytes()),
    );
    headers.insert(
        "x-argus".into(),
        base64::engine::general_purpose::STANDARD.encode(khronos.to_le_bytes()),
    );
    headers.insert("x-helios".into(), helios(khronos, rand::random::<u32>()));
    headers.insert(
        "x-medusa".into(),
        crate::http::build_medusa(&url, raw_body.as_deref(), khronos, &device),
    );
    headers.insert("x-tt-dt".into(), String::new());
    if let Some(body) = &raw_body {
        headers.insert(
            "Content-Type".into(),
            "application/json; charset=utf-8".into(),
        );
        headers.insert("x-ss-stub".into(), md5_hex_upper(body));
    }
    let method = if raw_body.is_some() { "POST" } else { "GET" };
    Ok(SignedRequest {
        url,
        headers,
        body: raw_body,
        method: method.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn payload(rows: Vec<Value>) -> Value {
        json!({"code": 0, "data": {"album_data": {"album_id_str": "7001234567890123456", "title": "合集", "cover": "https://p3-novel.byteimg.com/a.jpg", "intro": "简介", "episode_cnt": rows.len(), "video_detail_list": rows}, "has_more": false}})
    }
    fn row(id: &str, ct: i64) -> Value {
        json!({"series_id_str": id, "series_title": format!("视频{id}"), "content_type": ct})
    }

    #[test]
    fn parses_creator_album_and_rejects_incomplete_or_invalid_rows() {
        let good = parse_creator_album(
            &payload(vec![
                row("7000000000000000001", 1001),
                row("7000000000000000002", 1001),
            ]),
            "7001234567890123456",
        )
        .unwrap();
        assert_eq!(good["content_type"], "1003");
        assert_eq!(good["source"], "app-album");
        assert_eq!(good["episodes"][1]["vid_index"], 2);
        assert_eq!(good["episodes"][1]["title"], "视频7000000000000000002");
        assert_eq!(
            parse_creator_album(&json!({"code": 1, "data": {}}), "1")
                .unwrap_err()
                .code,
            "ALBUM_REJECTED"
        );
        assert_eq!(
            parse_creator_album(&payload(vec![row("1", 1004)]), "7001234567890123456")
                .unwrap_err()
                .code,
            "ALBUM_INVALID"
        );
        assert_eq!(
            parse_creator_album(&payload(vec![]), "7001234567890123456")
                .unwrap_err()
                .code,
            "ALBUM_INCOMPLETE"
        );
        let mut dup = payload(vec![
            row("7000000000000000001", 1001),
            row("7000000000000000001", 1001),
        ]);
        assert_eq!(
            parse_creator_album(&dup, "7001234567890123456")
                .unwrap_err()
                .code,
            "ALBUM_INVALID"
        );
        dup["data"]["album_data"]["album_id_str"] = json!("7001234567890123457");
        assert_eq!(
            parse_creator_album(&dup, "7001234567890123456")
                .unwrap_err()
                .code,
            "ALBUM_IDENTITY"
        );
        let mut extra = payload(vec![row("7000000000000000001", 1001)]);
        extra["data"]["album_data"]["episode_cnt"] = json!(2);
        assert_eq!(
            parse_creator_album(&extra, "7001234567890123456")
                .unwrap_err()
                .code,
            "ALBUM_INCOMPLETE"
        );
        extra["data"]["album_data"]["episode_cnt"] = json!(1);
        extra["data"]["has_more"] = json!(true);
        assert_eq!(
            parse_creator_album(&extra, "7001234567890123456")
                .unwrap_err()
                .code,
            "ALBUM_INCOMPLETE"
        );
    }

    struct Mock {
        responses: Mutex<Vec<HttpResponse>>,
    }
    impl AccountHttpTransport for Mock {
        fn send(&self, _req: &HttpRequest) -> Result<HttpResponse, TransportError> {
            let mut q = self.responses.lock().unwrap();
            if q.len() > 1 {
                Ok(q.remove(0))
            } else {
                Ok(q[0].clone())
            }
        }
    }
    fn resp(status: u16, body: &str) -> HttpResponse {
        HttpResponse {
            status,
            headers: Default::default(),
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn fetch_creator_album_retries_once_on_empty_response_and_validates_inputs() {
        let mock = Arc::new(Mock {
            responses: Mutex::new(vec![
                resp(200, ""),
                resp(
                    200,
                    &payload(vec![row("7000000000000000001", 1001)]).to_string(),
                ),
            ]),
        });
        let builder = |path: &str, _body: Value, _budget: i64| {
            Ok(SignedRequest {
                url: format!("https://api.example{path}"),
                headers: Default::default(),
                body: Some(b"{}".to_vec()),
                method: "POST".into(),
            })
        };
        let result =
            fetch_creator_album_with("7001234567890123456", &mock, now_millis(), builder).unwrap();
        assert_eq!(result["total"], 1);
        assert!(fetch_creator_album_with("0", &mock, now_millis(), builder).is_err());
        assert!(fetch_creator_album_with("bad-id", &mock, now_millis(), builder).is_err());
        let mock_status = Arc::new(Mock {
            responses: Mutex::new(vec![resp(500, "")]),
        });
        assert_eq!(
            fetch_creator_album_with("7001234567890123456", &mock_status, now_millis(), builder)
                .unwrap_err()
                .code,
            "ALBUM_REJECTED"
        );
    }

    #[test]
    fn signed_metadata_request_uses_real_medusa_and_method_by_payload() {
        use base64::Engine;
        const VERSION: [u8; 20] = [
            0x03, 0x00, 0x00, 0x00, 0xf7, 0xe8, 0x5f, 0xfa, 0xd7, 0xd7, 0xdc, 0x3b, 0xd6, 0x2a,
            0xc8, 0x70, 0x57, 0xcf, 0x61, 0x18,
        ];
        let now = 1_700_000_000_000i64;
        let khronos = (now / 1000) as u32;
        let ts_bytes = khronos.to_le_bytes();
        let assert_medusa = |sig: &str| {
            assert!(!sig.is_empty());
            assert!(sig.len() > 40, "x-medusa too short: {}", sig.len());
            let raw = base64::engine::general_purpose::STANDARD
                .decode(sig)
                .expect("x-medusa base64");
            assert!(raw.len() > 100);
            for i in 0..20 {
                assert_eq!(raw[i], VERSION[i] ^ ts_bytes[i & 3], "prefix byte {i}");
            }
            assert_eq!(raw[22], 0);
            assert_eq!(raw[23], 1);
        };

        let get = signed_metadata_request(
            "/reading/bookapi/bookmall/cell/change/v",
            &[],
            None,
            "7400000000000000001",
            "7400000000000000002",
            now,
        )
        .unwrap();
        assert_eq!(get.method, "GET");
        assert!(get.body.is_none());
        assert!(!get.url.contains("cdid="));
        assert!(get.url.starts_with(
            "https://api5-normal-sinfonlineb.fqnovel.com/reading/bookapi/bookmall/cell/change/v?ac=wifi&channel=update_64&aid=8662&app_name=novelread&version_code=73532&version_name=7.3.5.32&"
        ));
        assert!(get.url.contains(
            "iid=7400000000000000002&device_id=7400000000000000001&ts=1700000000&_rticket="
        ));
        assert_eq!(
            get.headers.get("Accept-Encoding").map(String::as_str),
            Some("identity")
        );
        assert_eq!(get.headers.get("x-ss-dp").map(String::as_str), Some("8662"));
        assert_eq!(
            get.headers.get("x-tt-store-region").map(String::as_str),
            Some("cn")
        );
        assert_eq!(
            get.headers.get("x-tt-store-region-src").map(String::as_str),
            Some("did")
        );
        assert_eq!(
            get.headers.get("x-ladon").map(String::as_str),
            Some("ZVPxAA==")
        );
        assert_eq!(
            get.headers.get("x-argus").map(String::as_str),
            Some("APFTZQ==")
        );
        assert_eq!(
            get.headers.get("x-khronos").map(String::as_str),
            Some("1700000000")
        );
        assert!(get.headers["User-Agent"].starts_with("com.phoenix.read/73532 ("));
        assert!(get.headers["User-Agent"].contains("Cronet/TTNetVersion:"));
        assert_eq!(get.headers["x-gorgon"].len(), 52);
        assert!(!get.headers["x-helios"].is_empty());
        assert!(!get.headers.contains_key("x-ss-stub"));
        assert!(!get.headers.contains_key("Content-Type"));
        assert_eq!(crate::http::branch_of(&get.url, None, khronos), 0);
        assert_medusa(&get.headers["x-medusa"]);

        let payload = album_request_body("7001234567890123456");
        let post = signed_metadata_request(
            ALBUM_API,
            &[],
            Some(payload.clone()),
            "7400000000000000001",
            "7400000000000000002",
            now,
        )
        .unwrap();
        assert_eq!(post.method, "POST");
        let body = post.body.clone().unwrap();
        assert_eq!(
            String::from_utf8(body.clone()).unwrap(),
            payload.to_string()
        );
        assert_eq!(
            post.headers.get("Content-Type").map(String::as_str),
            Some("application/json; charset=utf-8")
        );
        assert_eq!(
            post.headers.get("x-ss-stub"),
            Some(&crate::http::md5_hex_upper(&body))
        );
        assert_eq!(post.headers.get("x-gorgon").unwrap().len(), 52);
        assert_eq!(crate::http::branch_of(&post.url, Some(&body), khronos), 0);
        assert!(!post.url.contains("cdid="));
        assert_medusa(&post.headers["x-medusa"]);

        assert!(signed_metadata_request(
            "/reading/user/info/v1/",
            &[],
            None,
            "7400000000000000001",
            "7400000000000000002",
            now,
        )
        .is_err());
    }
}
