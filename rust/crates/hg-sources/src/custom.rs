//! Custom MacCMS V10 source client compatible with `src/native/custom-source.js`.

use crate::custom_import::{validate_source, DraftSource, MAX_CUSTOM_SOURCES};
use crate::web_guard::{guarded_media_request, is_public_media_url};
use hg_net::http::{HttpRequest, HttpResponse, ProxyMode};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;
use url::Url;

pub const USER_AGENT: &str = "Mozilla/5.0";
pub const REQUEST_TIMEOUT_MS: u64 = 12000;
pub const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

fn uuid_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^[a-f\d]{8}-[a-f\d]{4}-[a-f\d]{4}-[a-f\d]{4}-[a-f\d]{12}$").unwrap()
    })
}
fn id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{1,30}$").unwrap())
}
fn media_ext_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\.(mp4|m3u8|webm|mov|flv|ts|mkv)$").unwrap())
}
fn episode_key_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:第\s*)?(\d+)\s*(?:集|话|期)?$").unwrap())
}

fn plain_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => plain_text_str(text),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn plain_text_str(value: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"<[^>]*>").unwrap());
    re.replace_all(value, "").trim().to_string()
}

fn js_number(value: Option<&Value>) -> f64 {
    match value {
        None | Some(Value::Null) => 0.0,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::Bool(true)) => 1.0,
        Some(Value::Bool(false)) => 0.0,
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    }
}

fn value_string(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(_) => "[object Object]".to_string(),
    }
}

fn parse_int_prefix(value: &str) -> i64 {
    let trimmed = value.trim_start();
    let mut parsed = String::new();
    for (index, ch) in trimmed.chars().enumerate() {
        if index == 0 && (ch == '+' || ch == '-') {
            parsed.push(ch);
        } else if ch.is_ascii_digit() {
            parsed.push(ch);
        } else {
            break;
        }
    }
    parsed.parse::<i64>().unwrap_or(0)
}

fn decode_xml_plain_segment(value: &str) -> String {
    let hex_re = Regex::new(r"(?i)&#x([0-9a-f]+);").unwrap();
    let dec_re = Regex::new(r"&#(\d+);").unwrap();
    let named_re = Regex::new(r"&(lt|gt|amp|quot|apos);").unwrap();
    let replaced = hex_re
        .replace_all(value, |caps: &regex::Captures| {
            u32::from_str_radix(&caps[1], 16)
                .ok()
                .filter(|code| *code > 0 && *code <= 0x10ffff)
                .and_then(char::from_u32)
                .map(|ch| ch.to_string())
                .unwrap_or_default()
        })
        .to_string();
    let replaced = dec_re
        .replace_all(&replaced, |caps: &regex::Captures| {
            caps[1]
                .parse::<u32>()
                .ok()
                .filter(|code| *code > 0 && *code <= 0x10ffff)
                .and_then(char::from_u32)
                .map(|ch| ch.to_string())
                .unwrap_or_default()
        })
        .to_string();
    named_re
        .replace_all(&replaced, |caps: &regex::Captures| match &caps[1] {
            "lt" => "<",
            "gt" => ">",
            "amp" => "&",
            "quot" => "\"",
            "apos" => "'",
            _ => "",
        })
        .to_string()
}

/// Decode XML entities only outside CDATA blocks; CDATA literal text stays intact.
pub fn decode_xml_entities(value: &str) -> String {
    let mut result = String::new();
    let mut cursor = 0usize;
    while cursor < value.len() {
        let Some(relative) = value[cursor..].find("<![CDATA[") else {
            result.push_str(&decode_xml_plain_segment(&value[cursor..]));
            break;
        };
        let start = cursor + relative;
        if start > cursor {
            result.push_str(&decode_xml_plain_segment(&value[cursor..start]));
        }
        let body_start = start + 9;
        match value[body_start..].find("]]>") {
            None => {
                result.push_str(&value[body_start..]);
                break;
            }
            Some(end_relative) => {
                let end = body_start + end_relative;
                result.push_str(&value[body_start..end]);
                cursor = end + 3;
            }
        }
    }
    result
}

#[derive(Debug, Clone)]
struct XmlElement {
    attrs: String,
    body: String,
}

fn scan_xml_elements(xml: &str, tag_name: &str, max_count: usize) -> Vec<XmlElement> {
    let lower = xml.to_ascii_lowercase();
    let lower_tag = tag_name.to_ascii_lowercase();
    let open_token = format!("<{lower_tag}");
    let close_token = format!("</{lower_tag}>");
    let mut results = Vec::new();
    let mut cursor = 0usize;
    while cursor < xml.len() {
        let Some(open_rel) = lower[cursor..].find(&open_token) else {
            break;
        };
        let open_pos = cursor + open_rel;
        let after_name = open_pos + open_token.len();
        if let Some(boundary) = lower[after_name..].chars().next() {
            if !matches!(boundary, c if c.is_whitespace() || c == '>' || c == '/') {
                cursor = after_name;
                continue;
            }
        } else {
            break;
        }
        let Some(open_end_rel) = xml[after_name..].find('>') else {
            break;
        };
        let open_end = after_name + open_end_rel;
        if open_end > 0 && xml.as_bytes()[open_end - 1] == b'/' {
            cursor = open_end + 1;
            continue;
        }
        let Some(close_rel) = lower[open_end + 1..].find(&close_token) else {
            break;
        };
        let close_pos = open_end + 1 + close_rel;
        results.push(XmlElement {
            attrs: xml[after_name..open_end].to_string(),
            body: xml[open_end + 1..close_pos].to_string(),
        });
        cursor = close_pos + close_token.len();
        if results.len() > max_count {
            break;
        }
    }
    results
}

fn read_xml_tag(xml: &str, tag_name: &str) -> String {
    scan_xml_elements(xml, tag_name, 1)
        .into_iter()
        .next()
        .map(|element| decode_xml_entities(&element.body).trim().to_string())
        .unwrap_or_default()
}

fn read_xml_attr(attrs: &str, name: &str) -> String {
    let pattern = format!(
        r#"(?i)\b{}\s*=\s*(?:"([^"]*)"|'([^']*)')"#,
        regex::escape(name)
    );
    let re = Regex::new(&pattern).unwrap();
    let Some(caps) = re.captures(attrs) else {
        return String::new();
    };
    let value = caps
        .get(1)
        .or_else(|| caps.get(2))
        .map(|m| m.as_str())
        .unwrap_or("");
    decode_xml_plain_segment(value).trim().to_string()
}

/// Parse a MacCMS V10 XML response. Returns `None` when no `<list>` element is
/// present (mirrors the original `null` return).
pub fn parse_mac_cms_xml(raw_text: &str) -> Result<Option<Value>, String> {
    let text = raw_text.trim_start_matches('\u{feff}').trim();
    if !text.starts_with('<') {
        return Ok(None);
    }
    static DECL_RE: OnceLock<Regex> = OnceLock::new();
    let decl_re = DECL_RE.get_or_init(|| Regex::new(r"(?i)<!(?:DOCTYPE|ENTITY)\b").unwrap());
    if decl_re.is_match(text) {
        return Err("自定义源 XML 包含不受支持的声明".to_string());
    }
    let Some(list_element) = scan_xml_elements(text, "list", 1).into_iter().next() else {
        return Ok(None);
    };
    let video_elements = scan_xml_elements(&list_element.body, "video", 500);
    if video_elements.len() > 500 {
        return Err("自定义源返回的苹果 CMS 数据无效".to_string());
    }
    let mut list = Vec::new();
    for element in video_elements {
        let block = element.body;
        let mut flags = Vec::new();
        let mut urls = Vec::new();
        for dd in scan_xml_elements(&block, "dd", 32).into_iter().take(32) {
            let flag = read_xml_attr(&dd.attrs, "flag");
            let content = decode_xml_entities(&dd.body).trim().to_string();
            if !content.is_empty() {
                flags.push(flag);
                urls.push(content);
            }
        }
        let note = read_xml_tag(&block, "note");
        let digits: String = note.chars().filter(|c| c.is_ascii_digit()).collect();
        let vod_total = digits.parse::<i64>().unwrap_or(0);
        list.push(json!({
            "vod_id": read_xml_tag(&block, "id"),
            "vod_name": read_xml_tag(&block, "name"),
            "vod_pic": read_xml_tag(&block, "pic"),
            "type_name": read_xml_tag(&block, "type"),
            "vod_content": read_xml_tag(&block, "des"),
            "vod_total": vod_total,
            "vod_play_from": flags.join("$$$"),
            "vod_play_url": urls.join("$$$"),
        }));
    }
    let mut classes = Vec::new();
    if let Some(class_element) = scan_xml_elements(text, "class", 1).into_iter().next() {
        for ty in scan_xml_elements(&class_element.body, "ty", 500)
            .into_iter()
            .take(500)
        {
            classes.push(json!({
                "type_id": read_xml_attr(&ty.attrs, "id"),
                "type_name": decode_xml_entities(&ty.body).trim(),
            }));
        }
    }
    let page_attr = read_xml_attr(&list_element.attrs, "page");
    let page_count_attr = read_xml_attr(&list_element.attrs, "pagecount");
    let total_attr = read_xml_attr(&list_element.attrs, "recordcount");
    let mut obj = Map::new();
    obj.insert("code".to_string(), json!(1));
    if !page_attr.is_empty() {
        obj.insert("page".to_string(), json!(parse_int_prefix(&page_attr)));
    }
    obj.insert(
        "pagecount".to_string(),
        json!(if page_count_attr.is_empty() {
            0
        } else {
            parse_int_prefix(&page_count_attr)
        }),
    );
    obj.insert(
        "total".to_string(),
        json!(if total_attr.is_empty() {
            list.len() as i64
        } else {
            parse_int_prefix(&total_attr)
        }),
    );
    obj.insert("list".to_string(), Value::Array(list));
    obj.insert("class".to_string(), Value::Array(classes));
    Ok(Some(Value::Object(obj)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PayloadError {
    XmlFallback(String),
    Message(String),
}

fn parse_mac_cms_payload_result(raw_text: &str) -> Result<Value, PayloadError> {
    let trimmed = raw_text.trim_start_matches('\u{feff}').trim();
    if trimmed.starts_with('<') {
        return match parse_mac_cms_xml(trimmed) {
            Ok(Some(value)) => Ok(value),
            Ok(None) => Err(PayloadError::Message(
                "自定义源返回的苹果 CMS 数据无效".to_string(),
            )),
            Err(error) => Err(PayloadError::Message(error)),
        };
    }
    let data: Value = match serde_json::from_str(trimmed) {
        Ok(value) => value,
        Err(_) => {
            return Err(PayloadError::XmlFallback(
                "自定义源未返回有效 JSON 或 XML".to_string(),
            ))
        }
    };
    let valid = data.as_object().is_some()
        && js_number(data.get("code")) == 1.0
        && data
            .get("list")
            .and_then(Value::as_array)
            .map(|list| list.len() <= 500)
            .unwrap_or(false);
    if !valid {
        return Err(PayloadError::Message(
            "自定义源返回的苹果 CMS 数据无效".to_string(),
        ));
    }
    Ok(data)
}

pub fn parse_mac_cms_payload(raw_text: &str) -> Result<Value, String> {
    parse_mac_cms_payload_result(raw_text).map_err(|error| match error {
        PayloadError::XmlFallback(message) | PayloadError::Message(message) => message,
    })
}

pub fn source_id(value: &str) -> Result<String, String> {
    let parts: Vec<&str> = value.split(':').collect();
    let id = if parts.first().copied() == Some("custom") {
        parts.get(1).copied().unwrap_or("")
    } else {
        parts.first().copied().unwrap_or("")
    };
    if !uuid_re().is_match(id) {
        return Err("自定义源编号无效".to_string());
    }
    Ok(id.to_lowercase())
}

#[derive(Clone, Debug)]
pub struct CustomSourceConfig {
    pub id: String,
    pub name: String,
    pub url: String,
    pub enabled: bool,
}

impl CustomSourceConfig {
    fn from_draft(draft: DraftSource, fallback_id: Option<&str>) -> Self {
        Self {
            id: draft
                .id
                .unwrap_or_else(|| fallback_id.unwrap_or("").to_string()),
            name: draft.name,
            url: draft.url,
            enabled: draft.enabled,
        }
    }
}

pub fn assert_enabled(sources: &[Value], value: &str) -> Result<CustomSourceConfig, String> {
    let id = source_id(value)?;
    let source = sources.iter().find(|item| {
        item.get("id")
            .map(|id_val| value_string(Some(id_val)).to_lowercase() == id)
            .unwrap_or(false)
    });
    let Some(source) = source else {
        return Err("该自定义源已禁用或删除".to_string());
    };
    if source.get("enabled") != Some(&Value::Bool(true)) {
        return Err("该自定义源已禁用或删除".to_string());
    }
    let validated = validate_source(source)?;
    Ok(CustomSourceConfig::from_draft(validated, Some(&id)))
}

#[derive(Debug, Clone)]
pub struct CustomId {
    pub id: String,
    pub vod_id: String,
    pub series_id: String,
    pub line: usize,
    pub episode: usize,
}

pub fn parse_id(value: &str, episode: bool) -> Result<CustomId, String> {
    let parts: Vec<&str> = value.split(':').collect();
    let expected = if episode { 5 } else { 3 };
    if parts.first().copied() != Some("custom")
        || parts.len() != expected
        || parts
            .get(1)
            .map(|id| uuid_re().is_match(id))
            .unwrap_or(false)
            == false
        || parts.get(2).map(|id| id_re().is_match(id)).unwrap_or(false) == false
        || (episode
            && !parts[3..].iter().all(|part| {
                !part.is_empty() && part.len() <= 5 && part.chars().all(|c| c.is_ascii_digit())
            }))
    {
        return Err("自定义剧集编号无效".to_string());
    }
    let id = parts[1].to_lowercase();
    let vod_id = parts[2].to_string();
    let line = if episode {
        parts[3].parse().unwrap_or(0)
    } else {
        0
    };
    let episode_idx = if episode {
        parts[4].parse().unwrap_or(0)
    } else {
        0
    };
    Ok(CustomId {
        series_id: format!("custom:{id}:{vod_id}"),
        id,
        vod_id,
        line,
        episode: episode_idx,
    })
}

pub trait CustomSourceTransport: Send + Sync {
    fn get(&self, request: &HttpRequest) -> Result<HttpResponse, String>;
}

pub struct GuardedDirectTransport;

impl CustomSourceTransport for GuardedDirectTransport {
    fn get(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
        guarded_media_request(&ProxyMode::Direct, request, false)
    }
}

fn build_request_url(
    source_url: &str,
    params: &[(String, String)],
    format_mode: &str,
) -> Result<String, String> {
    let mut url =
        Url::parse(source_url).map_err(|_| "自定义源请求失败，请检查公网接口与网络".to_string())?;
    let removable = ["ac", "pg", "t", "wd", "ids", "at"];
    let existing: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| !removable.contains(&key.as_ref()))
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    {
        let mut pairs = url.query_pairs_mut();
        pairs.clear();
        for (key, value) in existing {
            pairs.append_pair(&key, &value);
        }
        pairs.append_pair("ac", "detail");
        for (key, value) in params {
            pairs.append_pair(key, value);
        }
        pairs.append_pair("at", format_mode);
    }
    Ok(url.to_string())
}

fn prefers_xml(source_url: &str) -> bool {
    let Ok(url) = Url::parse(source_url) else {
        return false;
    };
    url.path().to_ascii_lowercase().ends_with("/at/xml")
        || url
            .query_pairs()
            .any(|(key, value)| key == "at" && value.eq_ignore_ascii_case("xml"))
}

fn request_once<T: CustomSourceTransport>(
    transport: &T,
    source: &CustomSourceConfig,
    params: &[(String, String)],
    draft: bool,
    format_mode: &str,
    sources: &[Value],
) -> Result<Value, String> {
    let check = || -> Result<(), String> {
        if !draft {
            let current = assert_enabled(sources, &format!("custom:{}", source.id))?;
            if current.url != source.url {
                return Err("来源配置已变更，请重新加载".to_string());
            }
        }
        Ok(())
    };
    check()?;
    let url = build_request_url(&source.url, params, format_mode)?;
    let accept = if format_mode == "xml" {
        "application/xml, text/xml, */*"
    } else {
        "application/json, application/xml, text/xml"
    };
    let request = HttpRequest::get(&url)
        .header("Accept", accept)
        .header("User-Agent", USER_AGENT)
        .timeout_ms(REQUEST_TIMEOUT_MS)
        .max_redirects(5)
        .max_bytes(MAX_RESPONSE_BYTES);
    let response = match transport.get(&request) {
        Ok(response) => response,
        Err(error) => {
            if error.contains("超时") || error.contains("取消") {
                return Err("自定义源请求已取消或超时，请重试".to_string());
            }
            return Err("自定义源请求失败，请检查公网接口与网络".to_string());
        }
    };
    check()?;
    let text = response.text();
    parse_mac_cms_payload_result(&text).map_err(|error| match error {
        PayloadError::XmlFallback(message) | PayloadError::Message(message) => message,
    })
}

fn request<T: CustomSourceTransport>(
    transport: &T,
    source: &CustomSourceConfig,
    params: &[(String, String)],
    draft: bool,
    sources: &[Value],
) -> Result<Value, String> {
    if prefers_xml(&source.url) {
        return request_once(transport, source, params, draft, "xml", sources);
    }
    match request_once(transport, source, params, draft, "json", sources) {
        Ok(value) => Ok(value),
        Err(error) if error == "自定义源未返回有效 JSON 或 XML" => {
            request_once(transport, source, params, draft, "xml", sources)
        }
        Err(error) => Err(error),
    }
}

fn is_locked(item: &Value) -> bool {
    let locked = item.get("locked") == Some(&Value::Bool(true));
    let points_play = js_number(item.get("vod_points_play")) > 0.0;
    let points = js_number(item.get("vod_points")) > 0.0;
    let pwd = value_string(
        item.get("vod_pwd_play")
            .filter(|v| matches!(v, Value::String(s) if !s.trim().is_empty()))
            .or_else(|| {
                item.get("vod_pwd")
                    .filter(|v| matches!(v, Value::String(s) if !s.trim().is_empty()))
            }),
    );
    locked || points_play || points || !pwd.trim().is_empty()
}

fn normalize_item(item: &Value, source: &CustomSourceConfig) -> Option<Value> {
    let vod_id = value_string(item.get("vod_id"));
    let title = plain_text(item.get("vod_name"));
    if !id_re().is_match(&vod_id) || title.is_empty() {
        return None;
    }
    let cover = item
        .get("vod_pic")
        .and_then(Value::as_str)
        .filter(|value| is_public_media_url(value))
        .unwrap_or("")
        .to_string();
    let episode_count = js_number(item.get("vod_total"));
    let episode_count = if episode_count.is_finite() {
        episode_count
    } else {
        0.0
    };
    let intro = plain_text(item.get("vod_content"));
    let type_name = plain_text(item.get("type_name"));
    let mut obj = Map::new();
    obj.insert(
        "series_id".to_string(),
        json!(format!("custom:{}:{vod_id}", source.id)),
    );
    obj.insert("series_title".to_string(), json!(title));
    obj.insert("cover".to_string(), json!(cover));
    obj.insert(
        "episode_count".to_string(),
        if episode_count.fract() == 0.0 && episode_count.abs() < 9_007_199_254_740_992.0 {
            json!(episode_count as i64)
        } else {
            serde_json::Number::from_f64(episode_count)
                .map(Value::Number)
                .unwrap_or(json!(0))
        },
    );
    obj.insert("intro".to_string(), json!(intro));
    obj.insert(
        "tags".to_string(),
        if type_name.is_empty() {
            json!([])
        } else {
            json!([type_name])
        },
    );
    obj.insert("source".to_string(), json!(format!("custom:{}", source.id)));
    obj.insert("locked".to_string(), json!(is_locked(item)));
    Some(Value::Object(obj))
}

fn page_result(data: &Value, source: &CustomSourceConfig, page: i64) -> Result<Value, String> {
    if let Some(data_page) = data.get("page").filter(|v| !v.is_null()) {
        if js_number(Some(data_page)) != page as f64 {
            return Err("自定义源返回的页码不一致".to_string());
        }
    }
    let list = data
        .get("list")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut seen = Vec::new();
    let mut results = Vec::new();
    for item in &list {
        if let Some(normalized) = normalize_item(item, source) {
            let sid = normalized["series_id"].as_str().unwrap_or("").to_string();
            if seen.contains(&sid) {
                continue;
            }
            seen.push(sid);
            results.push(normalized);
        }
    }
    let total_pages = parse_int_prefix(&value_string(data.get("pagecount"))).max(0);
    let total = parse_int_prefix(&value_string(data.get("total"))).max(0);
    let has_more = !results.is_empty() && page < total_pages;
    let endpoint = Url::parse(&source.url)
        .map_err(|_| "接口需为不含账号密码的公网 HTTP 或 HTTPS 地址".to_string())?;
    let genres: Vec<Value> = data
        .get("class")
        .and_then(Value::as_array)
        .map(|classes| {
            classes
                .iter()
                .take(500)
                .filter(|item| {
                    id_re().is_match(&value_string(item.get("type_id")))
                        && !plain_text(item.get("type_name")).is_empty()
                })
                .map(|item| {
                    json!({
                        "slug": value_string(item.get("type_id")),
                        "label": plain_text(item.get("type_name")),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let mut obj = Map::new();
    obj.insert("success".to_string(), json!(true));
    obj.insert("results".to_string(), Value::Array(results));
    obj.insert("page".to_string(), json!(page));
    obj.insert("total".to_string(), json!(total));
    obj.insert("totalPages".to_string(), json!(total_pages));
    obj.insert("hasMore".to_string(), json!(has_more));
    obj.insert(
        "nextPage".to_string(),
        if has_more {
            json!(page + 1)
        } else {
            Value::Null
        },
    );
    obj.insert("genres".to_string(), Value::Array(genres));
    obj.insert("pageTitle".to_string(), json!(source.name));
    obj.insert(
        "sourceUrl".to_string(),
        json!(format!(
            "{}{}",
            endpoint.origin().ascii_serialization(),
            endpoint.path()
        )),
    );
    Ok(Value::Object(obj))
}

pub fn fetch_catalog_with<T: CustomSourceTransport>(
    transport: &T,
    sources: &[Value],
    source: &str,
    genre: &str,
    page: i64,
) -> Value {
    let result = (|| -> Result<Value, String> {
        let config = assert_enabled(sources, source)?;
        if !(1..=100000).contains(&page) || (!genre.is_empty() && !id_re().is_match(genre)) {
            return Err("自定义源分类或页码无效".to_string());
        }
        let mut params = vec![("pg".to_string(), page.to_string())];
        if !genre.is_empty() {
            params.push(("t".to_string(), genre.to_string()));
        }
        let data = request(transport, &config, &params, false, sources)?;
        page_result(&data, &config, page)
    })();
    match result {
        Ok(value) => value,
        Err(error) => json!({"success": false, "error": error}),
    }
}

pub fn fetch_catalog(sources: &[Value], source: &str, genre: &str, page: i64) -> Value {
    fetch_catalog_with(&GuardedDirectTransport, sources, source, genre, page)
}

pub fn search_series_with<T: CustomSourceTransport>(
    transport: &T,
    sources: &[Value],
    keyword: &str,
    source: &str,
    page: i64,
) -> Value {
    let result = (|| -> Result<Value, String> {
        let config = assert_enabled(sources, source)?;
        let wd = keyword.trim();
        if wd.is_empty() || wd.chars().count() > 200 || !(1..=100000).contains(&page) {
            return Err("自定义源搜索词或页码无效".to_string());
        }
        let params = vec![
            ("wd".to_string(), wd.to_string()),
            ("pg".to_string(), page.to_string()),
        ];
        let data = request(transport, &config, &params, false, sources)?;
        page_result(&data, &config, page)
    })();
    match result {
        Ok(value) => value,
        Err(error) => json!({"success": false, "error": error}),
    }
}

pub fn search_series(sources: &[Value], keyword: &str, source: &str, page: i64) -> Value {
    search_series_with(&GuardedDirectTransport, sources, keyword, source, page)
}

pub fn detail_with<T: CustomSourceTransport>(
    transport: &T,
    sources: &[Value],
    series_id: &str,
) -> Result<Value, String> {
    let id = parse_id(series_id, false)?;
    let source = assert_enabled(sources, &format!("custom:{}", id.id))?;
    let params = vec![("ids".to_string(), id.vod_id.clone())];
    let data = request(transport, &source, &params, false, sources)?;
    let list = data
        .get("list")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if list.len() != 1 || value_string(list[0].get("vod_id")) != id.vod_id {
        return Err("自定义源返回的剧集与请求不一致".to_string());
    }
    let item = list[0].clone();
    let normalized =
        normalize_item(&item, &source).ok_or_else(|| "自定义源详情无效".to_string())?;
    Ok(json!({
        "id": {
            "id": id.id,
            "vodId": id.vod_id,
            "seriesId": id.series_id,
            "line": id.line,
            "episode": id.episode,
        },
        "source": {
            "id": source.id,
            "name": source.name,
            "url": source.url,
            "enabled": source.enabled,
        },
        "item": item,
        "normalized": normalized,
    }))
}

pub fn detail(sources: &[Value], series_id: &str) -> Result<Value, String> {
    detail_with(&GuardedDirectTransport, sources, series_id)
}

fn episode_key(title: &str) -> String {
    if let Some(caps) = episode_key_re().captures(title) {
        let number = caps[1].parse::<i64>().unwrap_or(0);
        format!("number:{number}")
    } else {
        title.to_string()
    }
}

#[derive(Debug, Clone)]
struct MediaEpisode {
    title: String,
    key: String,
    url: String,
    format: String,
    line: usize,
    episode: usize,
}

#[derive(Debug, Clone)]
struct MediaLine {
    line: usize,
    name: String,
    episodes: Vec<MediaEpisode>,
}

fn media_lines(item: &Value) -> Vec<MediaLine> {
    let names: Vec<String> = value_string(item.get("vod_play_from"))
        .split("$$$")
        .map(|s| s.to_string())
        .collect();
    let mut lines = Vec::new();
    for (line_index, line) in value_string(item.get("vod_play_url"))
        .split("$$$")
        .take(32)
        .enumerate()
    {
        let mut episodes = Vec::new();
        for (episode_index, entry) in line.split('#').take(10000).enumerate() {
            let Some(split) = entry.find('$') else {
                continue;
            };
            if split == 0 {
                continue;
            }
            let title = plain_text_str(&entry[..split]);
            let value = entry[split + 1..].trim();
            if title.is_empty() || !is_public_media_url(value) {
                continue;
            }
            let Ok(url) = Url::parse(value) else {
                continue;
            };
            let path_lower = url.path().to_ascii_lowercase();
            let Some(ext_caps) = media_ext_re().captures(&path_lower) else {
                continue;
            };
            let extension = ext_caps[1].to_string();
            let format = if extension == "m3u8" {
                "hls".to_string()
            } else {
                extension
            };
            let key = episode_key(&title);
            episodes.push(MediaEpisode {
                title,
                key,
                url: url.to_string(),
                format,
                line: line_index,
                episode: episode_index,
            });
        }
        if !episodes.is_empty() {
            lines.push(MediaLine {
                line: line_index,
                name: plain_text_str(names.get(line_index).map(String::as_str).unwrap_or("")),
                episodes,
            });
        }
    }
    lines
}

fn native_format(format: &str) -> bool {
    matches!(format, "mp4" | "hls" | "webm" | "mov")
}

pub fn fetch_episode_list_with<T: CustomSourceTransport>(
    transport: &T,
    sources: &[Value],
    series_id: &str,
) -> Result<Value, String> {
    let detail_value = detail_with(transport, sources, series_id)?;
    let id = parse_id(series_id, false)?;
    let source = assert_enabled(sources, &format!("custom:{}", id.id))?;
    let item = detail_value["item"].clone();
    let normalized = detail_value["normalized"].clone();
    let mut lines = media_lines(&item);
    lines.sort_by(|a, b| {
        let a_native = if a.episodes.iter().any(|ep| native_format(&ep.format)) {
            1
        } else {
            0
        };
        let b_native = if b.episodes.iter().any(|ep| native_format(&ep.format)) {
            1
        } else {
            0
        };
        b.episodes
            .len()
            .cmp(&a.episodes.len())
            .then(b_native.cmp(&a_native))
    });
    let Some(first) = lines.first() else {
        return Err("该剧没有可直接播放的视频直链分集，不支持网页解析".to_string());
    };
    let mut seen = Vec::new();
    let mut episodes = Vec::new();
    for ep in &first.episodes {
        if seen.contains(&ep.key) {
            continue;
        }
        seen.push(ep.key.clone());
        episodes.push(json!({
            "vid": format!("{}:{}:{}", id.series_id, ep.line, ep.episode),
            "vid_index": episodes.len() + 1,
            "title": ep.title,
            "series_id": id.series_id,
            "series_title": normalized.get("series_title").cloned().unwrap_or(json!("")),
            "cover": normalized.get("cover").cloned().unwrap_or(json!("")),
            "locked": normalized.get("locked").cloned().unwrap_or(json!(false)),
            "source": normalized.get("source").cloned().unwrap_or(json!(format!("custom:{}", id.id))),
        }));
    }
    let mut obj = normalized.as_object().cloned().unwrap_or_default();
    obj.insert("total".to_string(), json!(episodes.len()));
    obj.insert("episodes".to_string(), Value::Array(episodes));
    let _ = source;
    Ok(Value::Object(obj))
}

pub fn fetch_episode_list(sources: &[Value], series_id: &str) -> Result<Value, String> {
    fetch_episode_list_with(&GuardedDirectTransport, sources, series_id)
}

pub fn fetch_play_url_single_with<T: CustomSourceTransport>(
    transport: &T,
    sources: &[Value],
    vid: &str,
    sid: Option<&str>,
) -> Value {
    let result = (|| -> Result<Value, String> {
        let id = parse_id(vid, true)?;
        if let Some(sid_value) = sid.filter(|value| !value.is_empty()) {
            if parse_id(sid_value, false)?.series_id != id.series_id {
                return Err("自定义分集不属于当前剧集".to_string());
            }
        }
        let detail_value = detail_with(transport, sources, &id.series_id)?;
        let source = assert_enabled(sources, &format!("custom:{}", id.id))?;
        let item = detail_value["item"].clone();
        if is_locked(&item) {
            return Ok(json!({
                "url": null,
                "source": "custom",
                "locked": true,
                "error": "该剧当前需付费或密码，请在来源平台确认观看权限",
            }));
        }
        let lines = media_lines(&item);
        let selected = lines
            .iter()
            .find(|line| line.line == id.line)
            .and_then(|line| line.episodes.iter().find(|ep| ep.episode == id.episode))
            .cloned();
        let Some(selected) = selected else {
            return Err("自定义源未找到可直接播放的分集".to_string());
        };
        let mut all: Vec<MediaEpisode> = vec![selected.clone()];
        for line in &lines {
            for episode in &line.episodes {
                if episode.key == selected.key {
                    all.push(episode.clone());
                }
            }
        }
        let mut unique: Vec<MediaEpisode> = Vec::new();
        for episode in all {
            if unique.iter().any(|existing| existing.url == episode.url) {
                continue;
            }
            unique.push(episode);
        }
        let referer = Url::parse(&source.url)
            .map(|url| format!("{}/", url.origin().ascii_serialization()))
            .unwrap_or_default();
        let candidates: Vec<Value> = unique
            .iter()
            .map(|episode| {
                json!({
                    "url": episode.url,
                    "format": episode.format,
                    "source": "custom",
                    "spadeA": null,
                    "codec": "",
                    "vid": format!("{}:{}:{}", id.series_id, episode.line, episode.episode),
                    "userAgent": USER_AGENT,
                    "referer": referer,
                })
            })
            .collect();
        let mut first = candidates[0].as_object().cloned().unwrap_or_default();
        first.insert("candidates".to_string(), Value::Array(candidates));
        Ok(Value::Object(first))
    })();
    match result {
        Ok(value) => value,
        Err(error) => json!({
            "url": null,
            "source": "custom",
            "spadeA": null,
            "codec": null,
            "error": error,
        }),
    }
}

pub fn fetch_play_url_single(sources: &[Value], vid: &str, sid: Option<&str>) -> Value {
    fetch_play_url_single_with(&GuardedDirectTransport, sources, vid, sid)
}

pub fn test_custom_source_with<T: CustomSourceTransport>(
    transport: &T,
    draft: &Value,
    sources: &[Value],
) -> Value {
    let result = (|| -> Result<Value, String> {
        let validated = validate_source(draft)?;
        let source = CustomSourceConfig::from_draft(validated, None);
        let params = vec![("pg".to_string(), "1".to_string())];
        let data = request(transport, &source, &params, true, sources)?;
        let page = page_result(&data, &source, 1)?;
        Ok(json!({
            "success": true,
            "count": data.get("list").and_then(Value::as_array).map(|list| list.len()).unwrap_or(0),
            "genres": page["genres"],
        }))
    })();
    match result {
        Ok(value) => value,
        Err(error) => json!({"success": false, "error": error}),
    }
}

pub fn test_custom_source(draft: &Value, sources: &[Value]) -> Value {
    test_custom_source_with(&GuardedDirectTransport, draft, sources)
}

/// Fetch and preview a subscription list over the checked direct path (1 MB limit).
pub fn fetch_custom_source_plan_live(
    raw_url: &str,
    existing_sources: &[Value],
) -> Result<Value, String> {
    let href = crate::custom_import::validate_subscription_url(raw_url)?;
    let request = HttpRequest::get(&href)
        .header("User-Agent", USER_AGENT)
        .timeout_ms(REQUEST_TIMEOUT_MS)
        .max_redirects(5)
        .max_bytes(crate::custom_import::MAX_IMPORT_FILE_BYTES + 1);
    let response = guarded_media_request(&ProxyMode::Direct, &request, false)
        .map_err(|_| "无法拉取订阅链接，请确认公网地址可访问".to_string())?;
    if response.status != 200 || response.body.len() > crate::custom_import::MAX_IMPORT_FILE_BYTES {
        return Err(if response.status != 200 {
            "无法拉取订阅链接，请确认公网地址可访问".to_string()
        } else {
            "订阅链接返回内容过大，请勿超过 1 MB".to_string()
        });
    }
    let parsed_url = Url::parse(&href).map_err(|_| "订阅链接格式无效".to_string())?;
    let path = parsed_url.path();
    let short_path = if path.is_empty() || path == "/" {
        ""
    } else {
        path
    };
    let host = parsed_url.host_str().unwrap_or("");
    let label: String = format!("{host}{short_path}").chars().take(80).collect();
    let preview = crate::custom_import::plan_custom_source_import(
        &response.text(),
        existing_sources,
        MAX_CUSTOM_SOURCES,
    )?;
    Ok(json!({"sourceLabel": label, "preview": preview}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const ID: &str = "12345678-1234-4234-9234-123456789abc";

    struct MockTransport {
        state: Arc<Mutex<MockState>>,
    }

    struct MockState {
        body: String,
        status: u16,
        requests: Vec<HttpRequest>,
        fail: Option<String>,
    }

    impl CustomSourceTransport for MockTransport {
        fn get(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
            let mut state = self.state.lock().unwrap();
            state.requests.push(request.clone());
            if let Some(error) = &state.fail {
                return Err(error.clone());
            }
            Ok(HttpResponse {
                status: state.status,
                headers: Default::default(),
                body: state.body.as_bytes().to_vec(),
                final_url: request.url.clone(),
            })
        }
    }

    fn config(enabled: bool) -> Value {
        json!({
            "id": ID,
            "name": "测试片库",
            "url": "https://api.example/api.php/provide/vod/",
            "enabled": enabled,
        })
    }

    fn body() -> Value {
        json!({
            "code": 1,
            "page": 1,
            "pagecount": 2,
            "total": 3,
            "class": [{"type_id": 2, "type_name": "短剧"}],
            "list": [{
                "vod_id": 12,
                "vod_name": "<b>测试剧</b>",
                "vod_pic": "https://images.example/cover.jpg",
                "type_name": "短剧",
                "vod_play_from": "解析$$$线路甲$$$线路乙",
                "vod_play_url": "第1集$https://parser.example/?url=x.mp4$$$第1集$https://cdn.example/one.mp4#第2集$https://cdn.example/two.m3u8$$$01$https://backup.example/one.m3u8#02$https://backup.example/two.mp4"
            }]
        })
    }

    fn fixture() -> (MockTransport, Arc<Mutex<MockState>>) {
        let state = Arc::new(Mutex::new(MockState {
            body: body().to_string(),
            status: 200,
            requests: Vec::new(),
            fail: None,
        }));
        (
            MockTransport {
                state: state.clone(),
            },
            state,
        )
    }

    #[test]
    fn validates_public_identity_and_parses_ids() {
        let validated =
            validate_source(&json!({"name": "片库", "url": "https://api.example"})).unwrap();
        assert_eq!(validated.url, "https://api.example/api.php/provide/vod/");
        for url in [
            "file:///tmp/a",
            "http://127.0.0.1/api",
            "http://10.2.3.4/api",
            "http://[::1]/",
            "http://localhost/",
            "https://u:p@api.example/",
            "javascript:alert(1)",
        ] {
            assert!(validate_source(&json!({"name": "x", "url": url})).is_err());
        }
        assert!(validate_source(
            &json!({"id": "../bad", "name": "x", "url": "https://api.example"})
        )
        .is_err());
        let id = parse_id(&format!("custom:{ID}:12"), false).unwrap();
        assert_eq!(id.series_id, format!("custom:{ID}:12"));
        let ep = parse_id(&format!("custom:{ID}:12:1:0"), true).unwrap();
        assert_eq!((ep.line, ep.episode), (1, 0));
        assert!(parse_id("hema:12", false).is_err());
        assert!(parse_id(&format!("custom:{ID}:12:1:100000"), true).is_err());
    }

    #[test]
    fn catalog_search_detail_and_playback_use_maccms_contract() {
        let (transport, state) = fixture();
        let sources = vec![config(true)];
        let source = format!("custom:{ID}");
        let catalog = fetch_catalog_with(&transport, &sources, &source, "2", 1);
        assert_eq!(catalog["success"], true);
        assert_eq!(
            catalog["results"][0]["series_id"],
            format!("custom:{ID}:12")
        );
        assert_eq!(catalog["results"][0]["series_title"], "测试剧");
        assert_eq!(catalog["genres"][0]["slug"], "2");
        assert_eq!(catalog["hasMore"], true);
        {
            let state = state.lock().unwrap();
            let url = Url::parse(&state.requests.last().unwrap().url).unwrap();
            let params: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
            assert_eq!(params.get("t").map(String::as_str), Some("2"));
            assert_eq!(params.get("ac").map(String::as_str), Some("detail"));
            assert_eq!(params.get("at").map(String::as_str), Some("json"));
        }
        let search = search_series_with(&transport, &sources, "故事", &source, 1);
        assert_eq!(search["success"], true);
        assert!(state
            .lock()
            .unwrap()
            .requests
            .last()
            .unwrap()
            .url
            .contains("wd="));
        let before = state.lock().unwrap().requests.len();
        assert_eq!(
            fetch_catalog_with(&transport, &sources, &source, "", -1)["success"],
            false
        );
        assert_eq!(state.lock().unwrap().requests.len(), before);

        let sid = format!("custom:{ID}:12");
        let episodes = fetch_episode_list_with(&transport, &sources, &sid).unwrap();
        assert_eq!(episodes["episodes"].as_array().unwrap().len(), 2);
        assert_eq!(episodes["episodes"][0]["vid"], format!("{sid}:1:0"));
        assert!(!episodes.to_string().contains("cdn.example"));
        let play = fetch_play_url_single_with(
            &transport,
            &sources,
            &episodes["episodes"][0]["vid"].as_str().unwrap(),
            Some(&sid),
        );
        assert_eq!(play["url"], "https://cdn.example/one.mp4");
        assert_eq!(play["format"], "mp4");
        assert_eq!(play["candidates"].as_array().unwrap().len(), 2);
        assert_eq!(play["candidates"][1]["format"], "hls");
        assert_eq!(
            fetch_play_url_single_with(&transport, &sources, &format!("{sid}:0:0"), Some(&sid))
                ["url"],
            Value::Null
        );
    }

    #[test]
    fn rechecks_config_and_locked_or_inconsistent_items() {
        let (transport, state) = fixture();
        let sources = vec![config(true)];
        let sid = format!("custom:{ID}:12");
        let vid = format!("{sid}:1:0");
        for wrong in [format!("custom:{ID}:999"), "hema:12".to_string()] {
            assert_eq!(
                fetch_play_url_single_with(&transport, &sources, &vid, Some(&wrong))["url"],
                Value::Null
            );
        }
        assert!(state.lock().unwrap().requests.is_empty());
        let mut changed = body();
        changed["list"][0]["vod_id"] = json!(999);
        state.lock().unwrap().body = changed.to_string();
        assert!(fetch_episode_list_with(&transport, &sources, &sid)
            .unwrap_err()
            .contains("不一致"));
        state.lock().unwrap().body = body().to_string();
        for flag in [
            json!({"vod_points_play": 5}),
            json!({"vod_pwd_play": "private"}),
            json!({"locked": true}),
        ] {
            let mut locked = body();
            for (key, value) in flag.as_object().unwrap() {
                locked["list"][0][key] = value.clone();
            }
            state.lock().unwrap().body = locked.to_string();
            let play = fetch_play_url_single_with(&transport, &sources, &vid, Some(&sid));
            assert_eq!(play["locked"], true);
        }
        state.lock().unwrap().body = body().to_string();
        let mut disabled_sources = vec![config(true)];
        disabled_sources[0]["enabled"] = json!(false);
        assert_eq!(
            fetch_catalog_with(
                &transport,
                &disabled_sources,
                &format!("custom:{ID}"),
                "",
                1
            )["success"],
            false
        );
        assert_eq!(
            fetch_play_url_single_with(&transport, &disabled_sources, &vid, Some(&sid))["url"],
            Value::Null
        );
        assert!(assert_enabled(&[], &format!("custom:{ID}")).is_err());
    }

    #[test]
    fn private_dns_redirects_invalid_bodies_and_secret_errors_are_sanitized() {
        let (transport, state) = fixture();
        let sources = vec![config(true)];
        let source = format!("custom:{ID}");
        for payload in [
            "<script>evil()</script>",
            r#"{"code":1}"#,
            r#"{"code":0,"msg":"secret"}"#,
            "null",
        ] {
            state.lock().unwrap().body = payload.to_string();
            let result = fetch_catalog_with(&transport, &sources, &source, "", 1);
            assert_eq!(result["success"], false);
            assert!(!result["error"].as_str().unwrap().contains("secret"));
        }
        state.lock().unwrap().fail = Some("https://api.example/?token=secret".to_string());
        let result = fetch_catalog_with(&transport, &sources, &source, "", 1);
        assert!(!result["error"].as_str().unwrap().contains("secret"));
        state.lock().unwrap().fail = None;
        state.lock().unwrap().body = body().to_string();
        let drafts: Vec<Value> = vec![];
        let probe = test_custom_source_with(&transport, &config(true), &drafts);
        assert_eq!(probe["success"], true);
        let saved = vec![config(true)];
        assert_eq!(
            fetch_catalog_with(&transport, &saved, &source, "", 1)["success"],
            true
        );
    }

    #[test]
    fn xml_payload_fallback_cdata_and_xxe_rejection() {
        let xml = [
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<rss version=\"5.1\">",
            "  <list page=\"1\" pagecount=\"3\" recordcount=\"50\">",
            "    <video>",
            "      <id>88</id>",
            "      <name>XML 短剧 &amp; 测试</name>",
            "      <type>古风</type>",
            "      <pic>https://images.example/xml.jpg</pic>",
            "      <note>全20集</note>",
            "      <des><![CDATA[原文 &amp; &#60;raw&#62;]]></des>",
            "      <dl><dd flag=\"线路WebM\"><![CDATA[第1集$https://cdn.example/ep1.webm#第2集$https://cdn.example/ep2.flv]]></dd></dl>",
            "    </video>",
            "  </list>",
            "  <class><ty id=\"9\"><![CDATA[短剧分类]]></ty></class>",
            "</rss>",
        ].join("\n");
        let parsed = parse_mac_cms_xml(&xml).unwrap().unwrap();
        assert_eq!(parsed["list"][0]["vod_name"], "XML 短剧 & 测试");
        assert_eq!(parsed["list"][0]["vod_content"], "原文 &amp; &#60;raw&#62;");
        assert_eq!(parsed["class"][0]["type_id"], "9");
        assert_eq!(parsed["page"], 1);
        assert_eq!(parsed["pagecount"], 3);
        assert_eq!(parsed["total"], 50);
        let malformed = format!(
            "<rss><list>{}</list></rss>",
            "<video><id>1</id>".repeat(5000)
        );
        let start = std::time::Instant::now();
        assert_eq!(
            parse_mac_cms_xml(&malformed).unwrap().unwrap()["list"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert!(start.elapsed().as_millis() < 500);
        let xxe = "<?xml version=\"1.0\"?><!DOCTYPE foo [<!ENTITY xxe SYSTEM \"file:///etc/passwd\">]><rss><list><video><id>1</id></video></list></rss>";
        assert!(parse_mac_cms_xml(xxe)
            .unwrap_err()
            .contains("不受支持的声明"));

        let (transport, state) = fixture();
        let sources = vec![config(true)];
        let source = format!("custom:{ID}");
        state.lock().unwrap().body = xml.clone();
        let catalog = fetch_catalog_with(&transport, &sources, &source, "", 1);
        assert_eq!(catalog["success"], true, "{}", catalog);
        let episodes =
            fetch_episode_list_with(&transport, &sources, &format!("custom:{ID}:88")).unwrap();
        assert_eq!(episodes["episodes"].as_array().unwrap().len(), 2);
        // Valid JSON with code=0 must not trigger a redundant XML fallback request.
        let before = state.lock().unwrap().requests.len();
        state.lock().unwrap().body = r#"{"code":0,"msg":"maintenance"}"#.to_string();
        let json_err = fetch_catalog_with(&transport, &sources, &source, "", 1);
        assert_eq!(json_err["success"], false);
        assert_eq!(state.lock().unwrap().requests.len(), before + 1);
        // Non-JSON triggers an XML fallback request.
        state.lock().unwrap().body = "not-json".to_string();
        let before = state.lock().unwrap().requests.len();
        assert_eq!(
            fetch_catalog_with(&transport, &sources, &source, "", 1)["success"],
            false
        );
        assert_eq!(state.lock().unwrap().requests.len(), before + 2);
    }
}
