//! International phone login protocol helpers compatible with
//! `src/native/phone-login.js`.

use regex::Regex;
use serde_json::{json, Value};

pub const SEND_CODE_PATH: &str = "/passport/mobile/send_code/v1/";
pub const SMS_LOGIN_PATH: &str = "/passport/mobile/sms_login/";
pub const UPSMS_VERIFY_PATH: &str = "/passport/upsms/verify/";
pub const ACCOUNT_INFO_PATH: &str = "/passport/account/info/v2/";
pub const REGIONS_SETTINGS_URL: &str = "https://is.snssdk.com/service/settings/v3/?app=1&device_platform=android&aid=8662&update_version_code=73932&version_code=73932&app_name=novelread&version_name=7.3.9.32&os=android&ssmix=a&language=zh&manifest_version_code=73932&resolution=1080*2190&host_abi=arm64-v8a";
pub const PASSPORT_HOSTS: [&str; 3] = [
    "api5-normal-sinfonlineb.fqnovel.com",
    "api5-normal-lq.fqnovel.com",
    "api5-normal-sinfonlinea.fqnovel.com",
];

pub fn default_login_regions() -> Vec<Value> {
    vec![
        json!({"code": "86", "name": "中国大陆", "iso": "cn", "min": 11, "max": 11}),
        json!({"code": "852", "name": "中国香港", "iso": "cn-hk", "min": 8, "max": 8}),
        json!({"code": "853", "name": "中国澳门", "iso": "cn-mo", "min": 8, "max": 8}),
        json!({"code": "886", "name": "中国台湾", "iso": "cn-tw", "min": 9, "max": 10}),
        json!({"code": "60", "name": "马来西亚", "iso": "my", "min": 9, "max": 10}),
        json!({"code": "65", "name": "新加坡", "iso": "sg", "min": 8, "max": 8}),
        json!({"code": "62", "name": "印度尼西亚", "iso": "id", "min": 10, "max": 13}),
        json!({"code": "95", "name": "缅甸", "iso": "mm", "min": 9, "max": 10}),
        json!({"code": "63", "name": "菲律宾", "iso": "ph", "min": 7, "max": 10}),
        json!({"code": "84", "name": "越南", "iso": "vn", "min": 9, "max": 10}),
        json!({"code": "855", "name": "柬埔寨", "iso": "kh", "min": 8, "max": 9}),
        json!({"code": "81", "name": "日本", "iso": "jp", "min": 9, "max": 11}),
        json!({"code": "82", "name": "韩国", "iso": "kr", "min": 8, "max": 11}),
        json!({"code": "971", "name": "阿拉伯联合酋长国", "iso": "ae", "min": 9, "max": 9}),
    ]
}

pub fn xor_encode(value: &str) -> String {
    value
        .as_bytes()
        .iter()
        .map(|b| format!("{:02x}", b ^ 0x05))
        .collect()
}

pub fn normalize_dial_code(value: &str) -> String {
    let digits: String = value.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || digits.len() > 4 {
        "86".to_string()
    } else {
        digits
    }
}

pub fn normalize_phone_digits(value: &str) -> String {
    value
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\n' | '\r' | '-' | '(' | ')' | '.'))
        .collect()
}

pub fn group_sizes_for_max(max_length: i64) -> Vec<usize> {
    if max_length == 10 {
        return vec![3, 4, 3];
    }
    if max_length == 11 {
        return vec![3, 4, 4];
    }
    if max_length > 0 && max_length % 4 == 0 {
        return vec![4; (max_length / 4) as usize];
    }
    let mut groups = Vec::new();
    let mut remaining = max_length.max(3);
    while remaining > 0 {
        let take = remaining.min(3) as usize;
        groups.push(take);
        remaining -= take as i64;
    }
    groups
}

pub fn format_local_number(digits: &str, max_length: i64) -> String {
    let groups = group_sizes_for_max(max_length);
    let chars: Vec<char> = digits.chars().collect();
    let mut parts: Vec<String> = Vec::new();
    let mut offset = 0usize;
    for size in groups {
        if offset >= chars.len() {
            break;
        }
        let end = (offset + size).min(chars.len());
        parts.push(chars[offset..end].iter().collect());
        offset = end;
    }
    if offset < chars.len() {
        parts.push(chars[offset..].iter().collect());
    }
    parts.join(" ")
}

pub fn find_region(regions: Option<&[Value]>, region_code: &str) -> Value {
    let code = normalize_dial_code(region_code);
    let fallback = default_login_regions();
    let list = regions.filter(|r| !r.is_empty()).unwrap_or(&fallback);
    list.iter()
        .find(|item| item.get("code").and_then(Value::as_str) == Some(code.as_str()))
        .cloned()
        .unwrap_or_else(
            || json!({"code": code, "name": format!("+{code}"), "iso": "", "min": 5, "max": 15}),
        )
}

pub fn normalize_passport_mobile(
    region_code: &str,
    raw_phone: &str,
    regions: Option<&[Value]>,
) -> Result<Value, String> {
    let region = find_region(regions, region_code);
    let code = region["code"].as_str().unwrap_or("86");
    let mut digits = normalize_phone_digits(raw_phone);
    let prefix = format!("+{code}");
    if digits.starts_with(&prefix) {
        digits = digits[prefix.len()..].to_string();
    } else if digits.starts_with('+') {
        digits = digits[1..].to_string();
    }
    if !Regex::new(r"^\d+$").unwrap().is_match(&digits) {
        return Err("请输入纯数字手机号".into());
    }
    if code == "86" {
        if digits.len() != 11 || !digits.starts_with('1') {
            return Err("请输入中国大陆 11 位手机号".into());
        }
        return Ok(
            json!({"region": region, "digits": digits, "formatted": format!("+86{digits}")}),
        );
    }
    let min = region["min"].as_i64().unwrap_or(5);
    let max = region["max"].as_i64().unwrap_or(15);
    if (digits.len() as i64) < min || (digits.len() as i64) > max {
        let range = if min == max {
            max.to_string()
        } else {
            format!("{min}~{max}")
        };
        return Err(format!("请输入 {range} 位手机号"));
    }
    Ok(json!({
        "region": region,
        "digits": digits,
        "formatted": format!("+{code}{}", format_local_number(&digits, max)),
    }))
}

fn sanitize_region_row(item: &Value) -> Option<Value> {
    let obj = item.as_object()?;
    let raw_code = obj
        .get("phone_code")
        .filter(|v| !v.is_null())
        .or_else(|| obj.get("code").filter(|v| !v.is_null()));
    let code: String = raw_code
        .map(|v| match v {
            Value::String(s) => s.chars().filter(|c| c.is_ascii_digit()).collect(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        })
        .unwrap_or_default();
    let name: String = obj
        .get("country_name")
        .filter(|v| !v.is_null())
        .or_else(|| obj.get("name").filter(|v| !v.is_null()))
        .map(|v| v.as_str().unwrap_or("").trim().chars().take(40).collect())
        .unwrap_or_default();
    if code.is_empty() || code.len() > 4 || name.is_empty() {
        return None;
    }
    let iso: String = obj
        .get("country_code_iso3")
        .filter(|v| !v.is_null())
        .or_else(|| obj.get("iso").filter(|v| !v.is_null()))
        .map(|v| {
            v.as_str()
                .unwrap_or("")
                .trim()
                .to_lowercase()
                .chars()
                .take(12)
                .collect()
        })
        .unwrap_or_default();
    let num = |key1: &str, key2: &str| -> Option<i64> {
        let v = obj
            .get(key1)
            .filter(|v| !v.is_null())
            .or_else(|| obj.get(key2).filter(|v| !v.is_null()))?;
        let f = match v {
            Value::Number(n) => n.as_f64()?,
            Value::String(s) => s.trim().parse::<f64>().ok()?,
            _ => return None,
        };
        if f.fract() == 0.0 {
            Some(f as i64)
        } else {
            None
        }
    };
    let min_raw = num("min_phone_number_count", "min");
    let min = min_raw
        .filter(|v| (4..=15).contains(v))
        .unwrap_or(if code == "86" { 11 } else { 6 });
    let max_raw = num("max_phone_number_count", "max");
    let max = max_raw
        .filter(|v| *v >= min && *v <= 15)
        .unwrap_or(min.max(if code == "86" { 11 } else { 12 }));
    Some(json!({"code": code, "name": name, "iso": iso, "min": min, "max": max}))
}

fn find_region_array(node: &Value, depth: usize) -> Option<Vec<Value>> {
    if depth > 6 {
        return None;
    }
    if let Some(arr) = node.as_array() {
        let parsed: Vec<Value> = arr.iter().filter_map(sanitize_region_row).collect();
        return if parsed.len() >= 3 {
            Some(parsed)
        } else {
            None
        };
    }
    if let Some(obj) = node.as_object() {
        for value in obj.values() {
            if value.is_object() || value.is_array() {
                if let Some(found) = find_region_array(value, depth + 1) {
                    return Some(found);
                }
            }
        }
    }
    None
}

pub fn parse_login_regions(payload: &Value) -> Vec<Value> {
    let candidates = payload
        .get("data")
        .and_then(|d| d.get("settings"))
        .filter(|v| v.is_object())
        .or_else(|| payload.get("settings").filter(|v| v.is_object()))
        .or_else(|| payload.get("data").filter(|v| v.is_object()));
    let candidates = candidates
        .and_then(|v| find_region_array(v, 0))
        .or_else(|| find_region_array(payload, 0));
    let defaults = default_login_regions();
    let Some(candidates) = candidates else {
        return defaults;
    };
    if candidates.is_empty() {
        return defaults;
    }
    let mut seen: Vec<String> = Vec::new();
    let mut merged: Vec<Value> = Vec::new();
    let mut push = |row: &Value, seen: &mut Vec<String>, merged: &mut Vec<Value>| {
        if let Some(code) = row.get("code").and_then(Value::as_str) {
            if seen.contains(&code.to_string()) {
                return;
            }
            seen.push(code.to_string());
            merged.push(row.clone());
        }
    };
    let cn = candidates
        .iter()
        .find(|item| item.get("code").and_then(Value::as_str) == Some("86"))
        .cloned()
        .unwrap_or_else(|| defaults[0].clone());
    push(&cn, &mut seen, &mut merged);
    for row in &candidates {
        push(row, &mut seen, &mut merged);
    }
    for fallback in &defaults {
        push(fallback, &mut seen, &mut merged);
    }
    merged
}

pub fn extract_region_headers(
    cookie_map: &std::collections::HashMap<String, String>,
) -> Vec<(String, String)> {
    let mut result = Vec::new();
    let Some(region) = cookie_map.get("store-region") else {
        return result;
    };
    if !Regex::new(r"(?i)^[a-z]{2}(?:-[a-z0-9]{1,10})?$")
        .unwrap()
        .is_match(region)
    {
        return result;
    }
    result.push(("x-tt-store-region".into(), region.clone()));
    if let Some(source) = cookie_map.get("store-region-src") {
        if source == "did" || source == "uid" {
            result.push(("x-tt-store-region-src".into(), source.clone()));
        }
    }
    result
}

fn short_text(value: Option<&Value>, max_length: usize) -> String {
    match value {
        Some(Value::String(s)) if !s.is_empty() && s.len() <= max_length => s.clone(),
        _ => String::new(),
    }
}

pub fn extract_business_code(root: &Value) -> Option<String> {
    let data = root.get("data").filter(|v| v.is_object());
    let candidates: Vec<Value> = [
        data.and_then(|d| d.get("error_code")),
        root.get("error_code"),
        root.get("code"),
    ]
    .into_iter()
    .flatten()
    .filter(|v| !v.is_null())
    .cloned()
    .collect();
    if candidates.is_empty() {
        return None;
    }
    let non_zero = candidates.iter().find(|v| match v {
        Value::String(s) => s != "0",
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::Bool(b) => *b,
        _ => false,
    });
    let picked = non_zero.unwrap_or(&candidates[0]);
    let text = match picked {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => return None,
    };
    if Regex::new(r"^-?\d{1,6}$").unwrap().is_match(&text) {
        Some(text)
    } else {
        None
    }
}

#[derive(Debug)]
pub struct UpsmsError {
    pub code: &'static str,
    pub message: String,
}

pub fn parse_upsms_challenge(root: &Value, now_ms: u64) -> Result<Option<Value>, UpsmsError> {
    let Some(data) = root.get("data").filter(|v| v.is_object()) else {
        return Ok(None);
    };
    let encrypt_uid = short_text(data.get("encrypt_uid"), 4096);
    let sms_code_key = short_text(data.get("sms_code_key"), 4096);
    if encrypt_uid.is_empty() || sms_code_key.is_empty() {
        return Ok(None);
    }
    let ways = data.get("verify_ways").and_then(Value::as_array);
    let Some(ways) = ways else {
        return Err(UpsmsError {
            code: "MFA_UNSUPPORTED",
            message: "红果要求额外验证，但未提供可用的验证方式".into(),
        });
    };
    if ways.is_empty() || ways.len() > 10 {
        return Err(UpsmsError {
            code: "MFA_UNSUPPORTED",
            message: "红果要求额外验证，但未提供可用的验证方式".into(),
        });
    }
    for way in ways {
        if !way.is_object() {
            continue;
        }
        let destination_raw = way.get("channel_mobile");
        let destination = match destination_raw {
            Some(Value::Array(arr)) => arr
                .first()
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        let content = short_text(way.get("sms_content"), 500);
        if Regex::new(r"^\+?\d{3,20}$")
            .unwrap()
            .is_match(destination.trim())
            && !content.is_empty()
        {
            let mut event_params = data.get("event_params").cloned().unwrap_or(Value::Null);
            if let Value::String(s) = &event_params {
                if s.len() <= 8192 {
                    event_params = serde_json::from_str(s).unwrap_or_else(|_| json!({}));
                }
            }
            let log_id = short_text(event_params.get("log_id"), 4096);
            return Ok(Some(json!({
                "encryptUid": encrypt_uid,
                "smsCodeKey": sms_code_key,
                "mobileTicket": short_text(data.get("mobile_ticket"), 4096),
                "logId": log_id,
                "destination": destination.trim(),
                "content": content,
                "expiresAt": now_ms + 300_000,
            })));
        }
    }
    Err(UpsmsError {
        code: "MFA_UNSUPPORTED",
        message: "红果要求的其他二次验证方式暂不支持，请在手机红果 App 检查账号状态".into(),
    })
}

#[derive(Debug)]
pub struct PassportError {
    pub message: String,
    pub business_code: Option<String>,
    pub captcha_required: bool,
    pub suggest_app_code: bool,
}

pub fn checked_passport_response(root: &Value, stage: &str) -> Result<Value, PassportError> {
    let Some(data) = root.get("data").filter(|v| v.is_object()) else {
        if root.get("data").map(|v| v.is_null()).unwrap_or(true)
            && root
                .get("message")
                .map(|v| v.as_str() == Some("success"))
                .unwrap_or(false)
        {
            // fallthrough below for non-error missing data
        }
        let code = extract_business_code(root);
        let message = root
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let has_error = message == "error" || code.as_deref().map(|c| c != "0").unwrap_or(false);
        if has_error {
            return Err(build_passport_error(root, code, stage));
        }
        return Err(PassportError {
            message: "红果账号响应缺少资料".into(),
            business_code: None,
            captcha_required: false,
            suggest_app_code: false,
        });
    };
    let code = extract_business_code(root);
    let message = root
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let has_error = message == "error" || code.as_deref().map(|c| c != "0").unwrap_or(false);
    if has_error {
        return Err(build_passport_error(root, code, stage));
    }
    Ok(data.clone())
}

fn build_passport_error(root: &Value, code: Option<String>, stage: &str) -> PassportError {
    let data = root.get("data").filter(|v| v.is_object());
    let has_captcha = data
        .map(|d| {
            d.get("verify_center_decision_conf")
                .map(|v| !v.is_null())
                .unwrap_or(false)
                || d.get("captcha").map(|v| !v.is_null()).unwrap_or(false)
        })
        .unwrap_or(false)
        || matches!(code.as_deref(), Some("1105") | Some("1104"));
    let fixed = match code.as_deref() {
        Some("7") => Some("红果暂时拒绝此次请求，请稍后再试"),
        Some("14") => Some("客户端参数未被红果接受，请稍后重试"),
        Some("1009") => Some("账号会话已过期，请重新登录"),
        Some("1045") => Some("红果尚未确认上行短信，如已发送请稍等片刻再重试"),
        Some("2003") => Some("验证码无效或已过期，请核对后重试"),
        Some("2004") => Some("验证码已过期，请重新获取"),
        Some("2006") => Some("短信发送过于频繁，请稍后再试"),
        _ => None,
    };
    let stage_label = match stage {
        "send" => "获取验证码",
        "login" => "短信登录",
        "verify" => "上行短信验证",
        "resume" => "验证后登录",
        "profile" => "核对登录账号",
        _ => "账号操作",
    };
    let base = if has_captcha {
        "本次发码触发了红果安全验证，请在手机红果 App 获取验证码后直接填回此处登录"
    } else {
        fixed.unwrap_or("红果未接受此次账号操作")
    };
    let detail = match &code {
        Some(c) => format!("{stage_label}；错误码 {c}"),
        None => stage_label.to_string(),
    };
    PassportError {
        message: format!("{base}（{detail}）"),
        business_code: code,
        captcha_required: has_captcha,
        suggest_app_code: stage == "send",
    }
}

pub fn normalize_passport_user_id(data: &Value) -> String {
    let raw = data
        .get("user_id_str")
        .filter(|v| !v.is_null())
        .or_else(|| data.get("user_id").filter(|v| !v.is_null()));
    let text = match raw {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    if Regex::new(r"^\d{1,30}$").unwrap().is_match(&text)
        && Regex::new(r"[1-9]").unwrap().is_match(&text)
    {
        text
    } else {
        String::new()
    }
}

pub fn validate_passport_redirect(url: &str) -> Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|_| "红果账号登录地址不受支持".to_string())?;
    let host = parsed.host_str().unwrap_or("");
    let port_bad = parsed.port().map(|p| p != 443).unwrap_or(false);
    let allowed_host = ["fqnovel.com", "snssdk.com"]
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")));
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || port_bad
        || !allowed_host
    {
        return Err("红果账号登录地址不受支持".into());
    }
    Ok(())
}

pub fn parse_json_response(
    status: u16,
    body: &str,
    fallback_error: &str,
) -> Result<Value, (u16, String)> {
    if status != 200 {
        return Err((
            status,
            format!(
                "{fallback_error}（HTTP {}）",
                if status == 0 {
                    "未知".to_string()
                } else {
                    status.to_string()
                }
            ),
        ));
    }
    if body.trim().is_empty() || body.len() > 2 * 1024 * 1024 {
        return Err((status, "红果账号响应异常".into()));
    }
    serde_json::from_str(body).map_err(|_| (status, "红果账号响应格式异常".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_normalizes_mobile_numbers() {
        assert_eq!(xor_encode("24"), "3731");
        assert_eq!(xor_encode("+8613800138000"), "2e3d3334363d353534363d353535");
        assert_eq!(
            normalize_passport_mobile("86", "138-0013 8000", None).unwrap()["formatted"],
            "+8613800138000"
        );
        assert_eq!(
            normalize_passport_mobile("886", "0912-345-678", None).unwrap()["formatted"],
            "+886091 2345 678"
        );
        assert_eq!(
            normalize_passport_mobile("852", "+852 6123 4567", None).unwrap()["formatted"],
            "+8526123 4567"
        );
        assert_eq!(
            normalize_passport_mobile("65", "91234567", None).unwrap()["formatted"],
            "+659123 4567"
        );
        assert!(normalize_passport_mobile("86", "23800138000", None)
            .unwrap_err()
            .contains("中国大陆 11 位手机号"));
        assert!(normalize_passport_mobile("852", "1234", None)
            .unwrap_err()
            .contains("8 位手机号"));
    }

    #[test]
    fn parses_remote_regions_with_defaults() {
        let parsed = parse_login_regions(&json!({"data": {"settings": {"login_region_list": [
            {"phone_code": "1", "country_name": "美国/加拿大", "country_code_iso3": "usa", "min_phone_number_count": 10, "max_phone_number_count": 10},
            {"phone_code": "886", "country_name": "中国台湾", "country_code_iso3": "twn", "min_phone_number_count": 9, "max_phone_number_count": 10},
            {"phone_code": "86", "country_name": "中国大陆", "country_code_iso3": "chn", "min_phone_number_count": 11, "max_phone_number_count": 11}
        ]}}}));
        assert_eq!(parsed[0]["code"], "86");
        assert!(parsed.iter().any(|i| i["code"] == "1" && i["max"] == 10));
        assert!(parsed.iter().any(|i| i["code"] == "852"));
        let fallback = parse_login_regions(&json!({"data": {}}));
        assert_eq!(fallback.len(), default_login_regions().len());
        assert_eq!(fallback[0]["code"], "86");
    }

    #[test]
    fn parses_upsms_and_checked_passport_captcha_errors() {
        let challenge = parse_upsms_challenge(&json!({"data": {
            "encrypt_uid": "uid", "sms_code_key": "key", "verify_ways": [{"channel_mobile": ["+8613800138000"], "sms_content": "发送到号码"}],
            "event_params": "{\"log_id\":\"log1\"}"
        }}), 1000).unwrap().unwrap();
        assert_eq!(challenge["destination"], "+8613800138000");
        assert_eq!(challenge["logId"], "log1");
        assert_eq!(challenge["expiresAt"], 301000);
        assert!(
            parse_upsms_challenge(
                &json!({"data": {"encrypt_uid": "u", "sms_code_key": "k", "verify_ways": []}}),
                0
            )
            .unwrap_err()
            .code
                == "MFA_UNSUPPORTED"
        );

        let err = checked_passport_response(&json!({"message": "error", "data": {
            "error_code": 1105, "description": "secret_phone_leak_0912345678", "verify_center_decision_conf": "{\"code\":\"slider\"}"
        }}), "send").unwrap_err();
        assert!(err.captcha_required);
        assert!(err.suggest_app_code);
        assert!(!err.message.contains("secret_phone_leak"));
        assert!(err.message.contains("手机红果 App"));
        assert_eq!(err.business_code.as_deref(), Some("1105"));
        assert!(normalize_passport_user_id(&json!({"user_id_str": "900123456789"})).len() == 12);
        assert_eq!(normalize_passport_user_id(&json!({"user_id": "0"})), "");
        assert!(
            validate_passport_redirect("https://api5-normal-sinfonlineb.fqnovel.com/x").is_ok()
        );
        assert!(validate_passport_redirect("https://evil.example/x").is_err());
        let mut cookies = std::collections::HashMap::new();
        cookies.insert("store-region".into(), "CN".into());
        cookies.insert("store-region-src".into(), "uid".into());
        let headers = extract_region_headers(&cookies);
        assert_eq!(headers[0], ("x-tt-store-region".into(), "CN".into()));
        assert_eq!(headers[1], ("x-tt-store-region-src".into(), "uid".into()));
    }
}
