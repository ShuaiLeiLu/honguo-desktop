//! HTTP transport abstraction plus Hongguo App account/passport request
//! signing compatible with `signedAccountRequest` / `signedPassportRequest`
//! in `src/native/app-source.js`.

use base64::Engine;
use hg_net::http::{request as net_request, HttpRequest as NetRequest, ProxyMode};

use serde_json::{Map, Value};
use std::collections::HashMap;

pub const SEARCH_UA: &str =
    "com.phoenix.read/72232 (Linux; U; Android 16; zh_CN; 25053RT47C; Build/BP2A.250605.031.A3)";
pub const ACCOUNT_READ_HOSTS: [&str; 3] = [
    "api5-normal-sinfonlinea.fqnovel.com",
    "api5-normal-sinfonlineb.fqnovel.com",
    "api5-normal-sinfonlinec.fqnovel.com",
];
pub const PASSPORT_HOSTS: [&str; 3] = [
    "api5-normal-sinfonlineb.fqnovel.com",
    "api5-normal-lq.fqnovel.com",
    "api5-normal-sinfonlinea.fqnovel.com",
];

pub const ACCOUNT_API_ALLOWLIST: [&str; 29] = [
    "/reading/user/info/v1/",
    "/reading/bookapi/read_history/list/v1/",
    "/reading/bookapi/read_history/update/v1/",
    "/reading/bookapi/read_progress/list/v1/",
    "/reading/bookapi/read_progress/upload/v1/",
    "/reading/bookapi/multi-detail/v1/",
    "/reading/bookapi/bookshelf/video/info/v1/",
    "/reading/bookapi/bookshelf/video/info/v",
    "/reading/bookapi/bookshelf/video/list/v1/",
    "/reading/bookapi/bookshelf/video/update/v1/",
    "/reading/distribution/bookshelf_folder/list/v1/",
    "/reading/distribution/bookshelf_folder/detail/v1/",
    "/reading/distribution/bookshelf_folder/update/v1/",
    "/reading/distribution/bookshelf_folder/item/update/v1/",
    "/reading/ugc/action/mget/v",
    "/reading/user/subscribe/list/v1/",
    "/reading/user/subscribe/delete/v",
    "/reading/bookapi/search/uncover_subscribe/v",
    "/reading/bookapi/search/suggest/v",
    "/reading/user/share/short_url/",
    "/reading/user/profile/get/v",
    "/reading/msgapi/getnewmsggroupcount/v",
    "/reading/msgapi/get_ugc_message/v",
    "/novel/articleapi/do_action/v1/",
    "/novel/commentapi/comment/add/v1/",
    "/novel/commentapi/reply/add/v1/",
    "/novel/commentapi/comment/do_action/v1/",
    "/novel/commentapi/comment/del/v1/",
    "/novel/commentapi/user/profile/v1/",
];

pub const PASSPORT_API_ALLOWLIST: [&str; 4] = [
    "/passport/mobile/send_code/v1/",
    "/passport/mobile/sms_login/",
    "/passport/upsms/verify/",
    "/passport/account/info/v2/",
];

#[derive(Debug, Clone, Default)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: HashMap<String, String>,
    pub body: Option<Vec<u8>>,
    pub timeout_ms: u64,
    pub max_redirects: usize,
    pub max_bytes: usize,
}

impl HttpRequest {
    pub fn new(method: &str, url: &str) -> Self {
        Self {
            method: method.to_string(),
            url: url.to_string(),
            headers: HashMap::new(),
            body: None,
            timeout_ms: 15000,
            max_redirects: 0,
            max_bytes: 2 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn set_cookie_lines(&self) -> Vec<String> {
        self.headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            .flat_map(|(_, v)| {
                v.split('\n')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct TransportError {
    pub status: Option<u16>,
    pub code: String,
    pub message: String,
}

impl TransportError {
    pub fn status(status: u16, message: impl Into<String>) -> Self {
        Self {
            status: Some(status),
            code: String::new(),
            message: message.into(),
        }
    }
    pub fn code(code: &str, message: impl Into<String>) -> Self {
        Self {
            status: None,
            code: code.to_string(),
            message: message.into(),
        }
    }
    pub fn message(&self) -> String {
        self.message.clone()
    }
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

pub trait AccountHttpTransport: Send + Sync {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError>;
}

#[derive(Debug, Default)]
pub struct LiveHttpTransport;

impl AccountHttpTransport for LiveHttpTransport {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
        let mut net = NetRequest {
            method: if request.method.is_empty() {
                "GET".into()
            } else {
                request.method.clone()
            },
            url: request.url.clone(),
            headers: request.headers.clone(),
            body: request.body.clone(),
            timeout_ms: request.timeout_ms.max(1),
            max_redirects: request.max_redirects,
            max_bytes: request.max_bytes.max(1024),
        };
        if net
            .headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("accept-encoding"))
        {
            net.headers.remove("accept-encoding");
        }
        net.headers
            .insert("Accept-Encoding".into(), "identity".into());
        match net_request(&ProxyMode::System, &net) {
            Ok(resp) => Ok(HttpResponse {
                status: resp.status,
                headers: resp.headers,
                body: resp.body,
            }),
            Err(error) => {
                if error.contains("超时") || error.to_ascii_lowercase().contains("timeout") {
                    Err(TransportError::code("ETIMEDOUT", "请求超时"))
                } else {
                    Err(TransportError::code("ERR_NETWORK", error))
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct SignedRequest {
    pub url: String,
    pub headers: HashMap<String, String>,
    pub body: Option<Vec<u8>>,
    pub method: String,
}

pub fn device_fields() -> Vec<(String, String)> {
    [
        ("ac", "wifi"),
        ("channel", "update_64"),
        ("aid", "8662"),
        ("app_name", "novelread"),
        ("version_code", "71332"),
        ("version_name", "7.1.3.32"),
        ("device_platform", "android"),
        ("os", "android"),
        ("ssmix", "a"),
        ("device_type", "25053RT47C"),
        ("device_brand", "Redmi"),
        ("language", "zh"),
        ("os_api", "36"),
        ("os_version", "16"),
        ("manifest_version_code", "71332"),
        ("resolution", "1280*2772"),
        ("dpi", "520"),
        ("update_version_code", "71332"),
        ("host_abi", "arm64-v8a"),
        ("dragon_device_type", "phone"),
        ("pv_player", "71332"),
        ("compliance_status", "0"),
        ("need_personal_recommend", "1"),
        ("player_so_load", "1"),
        ("is_android_pad_screen", "0"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

fn python_encode_component(text: &str) -> String {
    let mut out = String::new();
    for b in text.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || "-_.~*".contains(c) {
            out.push(c);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

pub fn python_url_encode(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| {
            format!(
                "{}={}",
                python_encode_component(k),
                python_encode_component(v)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn md5_bytes(data: &[u8]) -> [u8; 16] {
    md5::compute(data).0
}

pub fn md5_hex_upper(data: &[u8]) -> String {
    md5_bytes(data).iter().map(|b| format!("{b:02X}")).collect()
}

fn le32(value: u32) -> [u8; 4] {
    value.to_le_bytes()
}
fn be32(value: u32) -> [u8; 4] {
    value.to_be_bytes()
}
fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn u32_from_i64(v: i64) -> u32 {
    (v as u64 & 0xffff_ffff) as u32
}
fn sm3(data: &[u8]) -> [u8; 32] {
    hg_sources::sign::sm3(data)
}

fn rol32(value: u32, count: u32) -> u32 {
    let n = count & 31;
    if n == 0 {
        value
    } else {
        value.rotate_left(n)
    }
}
fn ror32(value: u32, count: u32) -> u32 {
    let n = count & 31;
    if n == 0 {
        value
    } else {
        value.rotate_right(n)
    }
}
fn ror64(value: u64, count: u32) -> u64 {
    let n = count & 63;
    if n == 0 {
        value
    } else {
        value.rotate_right(n)
    }
}

fn get_iv(iv: u32, data: &[u8]) -> u32 {
    let mut value = iv;
    for (i, byte) in data.iter().enumerate() {
        if i & 1 == 0 {
            value = (value >> 4) ^ value ^ (value << 6) ^ (*byte as u32);
        } else {
            value = !((value >> 7) ^ value ^ ((*byte as u32) | (value << 12)));
        }
    }
    value
}

fn sum_md5(data: &[u8]) -> u32 {
    let mut check: u32 = 0x20220420;
    for i in 0..12usize {
        let byte = data.get(i).copied().unwrap_or(0) as u32;
        let temp = if i & 1 == 0 {
            (check >> 3) ^ check
        } else {
            (check >> 5) ^ check
        };
        check = if i & 1 == 0 {
            byte ^ (check << 7)
        } else {
            byte | (check << 11)
        };
        if i & 1 != 0 {
            check = !check;
        }
        check ^= temp;
    }
    (check | 4) ^ 0x1000000
}

const BRANCH2_SV: [u32; 64] = [
    0xa7aefe20, 0x7149f1d6, 0x47e4ca07, 0xe9b58f67, 0x93b924de, 0xc614d0f5, 0x38afe0ef, 0xb2bbad73,
    0xe24444c3, 0x9d3aec9b, 0xdf7b37e4, 0xd8b16d40, 0xf8ac31b8, 0x76b9a90b, 0x31d833ee, 0x953fce64,
    0x353595a4, 0x4609c13b, 0x36925008, 0x8c6d0925, 0x5df5c177, 0x1cfbf52b, 0x8a4fa7f0, 0x114ca35e,
    0x8193f984, 0x7a7a8733, 0x316ab4d5, 0x3c20cfc9, 0xa6d84453, 0x3a18500c, 0x798ec47a, 0x97a76b28,
    0x66c4ff96, 0x51716443, 0xdd2fc3b, 0xb5696da7, 0xbbeb3ac5, 0x5c53d204, 0xd32608ce, 0x7279b9ec,
    0xf4188ecf, 0xf7d793db, 0x332cc491, 0xab76ae15, 0x9bebe727, 0x18a01384, 0x5be9f8a7, 0x5f90a754,
    0x39b663c0, 0x36673c83, 0x7c92f514, 0x9d7d94d7, 0xe2e8d9aa, 0x5f7e9ea9, 0x7abd4551, 0x569e05da,
    0x40a25632, 0x3df5a9a5, 0xbab37d80, 0x454286dc, 0x3f5d4e78, 0x3d7b75d, 0xb1fe4af7, 0xa5ab26a3,
];
const BRANCH2_ORDERS_HEX: &str = "0f0704000908030a060b050d0e010c020f05080c0009020103070e060b0a0d04060500070c000a04080f010b0d09020e060b02050403080101070a000d0c090e0d070e0f0b0208030c0509010004060a0d0902060f0b0a040807000c0503010e0c090f07060f030e020d0405010b0a000c050a090e0802040407030f01060b000b0f0408020a0700090d06010e03050c0b060a0508020c03070f0e090d0001040906080f050800040a0b030d01020c0e090d0c0604070a03030f00080105020e01000d0f090a0b0e0402080703060c0501080a0c0f0905060b000304020e070d04080f000c0f0e0d0a01060207090503040205080d0b0a0606000e0f070c09030a08040f000b01060d0c0709030e05020a070b050f00020e0108030d0c0609040d070f08050f06040b0a0e0c090002030d0c020704010b0e0e08060f09050003";

fn hex_decode(hex: &str) -> Vec<u8> {
    let bytes = hex.as_bytes();
    (0..bytes.len() / 2)
        .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap_or(0))
        .collect()
}

fn md5_v3_step(kind: u8, a: u32, b: u32, c: u32, d: u32, m: u32, shift: u32, constant: u32) -> u32 {
    let f = match kind {
        0 => (b & c) | ((!b) & d),
        1 => (b & d) | (c & (!d)),
        2 => b ^ c ^ d,
        _ => c ^ (b | (!d)),
    };
    b.wrapping_add(rol32(
        a.wrapping_add(f).wrapping_add(m).wrapping_add(constant),
        shift,
    ))
}

fn md5_sum_v3(message: &[u8], count_v2: u32, orders: &[u8], count_v1: u32) -> [u8; 20] {
    let sv: Vec<u32> = BRANCH2_SV.iter().map(|v| ror32(*v, count_v1)).collect();
    let start = [
        ror32(0x79e0f2fb, count_v2),
        ror32(0xc8b52570, count_v2),
        ror32(0xebc2f8cd, count_v2),
        ror32(0x7c104d93, count_v2),
    ];
    let end_count = (count_v2 + 6) & 255;
    let end = [
        ror32(0x19be4866, end_count),
        ror32(0xe85986b4, end_count),
        ror32(0xe19b326e, end_count),
        ror32(0x71d1d7d4, end_count),
    ];
    let mut m = [0u32; 16];
    for i in 0..16 {
        let at = i * 4;
        let bytes = [
            message.get(at).copied().unwrap_or(0),
            message.get(at + 1).copied().unwrap_or(0),
            message.get(at + 2).copied().unwrap_or(0),
            message.get(at + 3).copied().unwrap_or(0),
        ];
        m[i] = u32::from_le_bytes(bytes);
    }
    let mut a = start[0];
    let mut b = start[1];
    let mut c = start[2];
    let mut d = start[3];
    let run = |kind: u8,
               shifts: [u32; 16],
               offset: usize,
               sv: &[u32],
               a: &mut u32,
               b: &mut u32,
               c: &mut u32,
               d: &mut u32| {
        for i in 0..16 {
            let order = orders[offset + i] as usize;
            let constant = sv[offset + i];
            let phase = i & 3;
            let next = match phase {
                0 => md5_v3_step(kind, *a, *b, *c, *d, m[order], shifts[i], constant),
                1 => md5_v3_step(kind, *d, *a, *b, *c, m[order], shifts[i], constant),
                2 => md5_v3_step(kind, *c, *d, *a, *b, m[order], shifts[i], constant),
                _ => md5_v3_step(kind, *b, *c, *d, *a, m[order], shifts[i], constant),
            };
            match phase {
                0 => *a = next,
                1 => *d = next,
                2 => *c = next,
                _ => *b = next,
            }
        }
    };
    run(
        0,
        [7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22],
        0,
        &sv,
        &mut a,
        &mut b,
        &mut c,
        &mut d,
    );
    run(
        1,
        [5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20],
        16,
        &sv,
        &mut a,
        &mut b,
        &mut c,
        &mut d,
    );
    run(
        2,
        [4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23],
        32,
        &sv,
        &mut a,
        &mut b,
        &mut c,
        &mut d,
    );
    run(
        3,
        [6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21],
        48,
        &sv,
        &mut a,
        &mut b,
        &mut c,
        &mut d,
    );
    let mut ret = [0u8; 16];
    ret[0..4].copy_from_slice(&((start[0].wrapping_add(a)) ^ end[0]).to_le_bytes());
    ret[4..8].copy_from_slice(&((start[1].wrapping_add(b)) ^ end[1]).to_le_bytes());
    ret[8..12].copy_from_slice(&((start[2].wrapping_add(c)) ^ end[2]).to_le_bytes());
    ret[12..16].copy_from_slice(&((start[3].wrapping_add(d)) ^ end[3]).to_le_bytes());
    let sum = sum_md5(&ret);
    let mut out = [0u8; 20];
    out[0..16].copy_from_slice(&ret);
    out[16..20].copy_from_slice(&le32(sum));
    out
}

fn branch2_f13(
    iv: u32,
    query_sm3: &[u8],
    body_md5: &[u8],
    ts_bytes: &[u8],
    khronos: u32,
) -> Vec<u8> {
    let v = ((iv & 13) * 86) as u32;
    let iv_v0 = (((v >> 15) & 255) + ((v >> 8) & 255)) as usize;
    let n1: u32 = [
        0x8980f29bu32,
        0xeb549c7f,
        0xb08726db,
        0xd40cb5e6,
        0xe8f559e4,
    ][iv_v0.min(4)];
    let count_v1 = n1.wrapping_add(khronos).wrapping_add(1) & 255;
    let count_v2 = n1.wrapping_add(khronos);
    let shift = (count_v2.wrapping_add(5)) & 7;
    let seed = [0x84u32, 0x96, 0x77, 0x9d, 0xd4, 0x15, 0x0b, 0xf8];
    let pad: Vec<u8> = seed
        .iter()
        .map(|value| (((value | (value << 8)) >> shift) & 255) as u8)
        .collect();
    let mut input = Vec::new();
    input.extend_from_slice(query_sm3);
    input.extend_from_slice(body_md5);
    input.extend_from_slice(ts_bytes);
    input.extend_from_slice(&pad);
    input.extend_from_slice(&hex_decode("a0010000"));
    let orders = hex_decode(BRANCH2_ORDERS_HEX);
    let start = iv_v0 * 64;
    let slice = &orders[start.min(orders.len()).min(orders.len().saturating_sub(64))
        ..(start + 64).min(orders.len())];
    md5_sum_v3(&input, count_v2, slice, count_v1).to_vec()
}

fn hash_f13(query_sm3: &[u8], body_md5: &[u8], ts_bytes: &[u8], khronos: u32) -> Vec<u8> {
    let iv = get_iv(get_iv(get_iv(0x20230928, query_sm3), body_md5), ts_bytes);
    let low = iv & 15;
    let iv_v0 = (low * 171) >> 9;
    let branch = low.wrapping_sub(iv_v0 * 3);
    if branch == 2 {
        return branch2_f13(iv, query_sm3, body_md5, ts_bytes, khronos);
    }
    if branch != 0 {
        let mut out = Vec::new();
        out.extend_from_slice(&query_sm3[..16.min(query_sm3.len())]);
        out.extend_from_slice(body_md5);
        let mut combined = Vec::new();
        combined.extend_from_slice(query_sm3);
        combined.extend_from_slice(body_md5);
        out.extend_from_slice(&le32(sum_md5(&combined)));
        return out;
    }
    let iv_v1_list = [
        0xc4a78580u32,
        0xb3c0fd39,
        0xc58c5686,
        0xc9aa3ba7,
        0xf5a7adf2,
        0x963c2ed1,
    ];
    let iv_v1 = iv_v1_list[iv_v0.min(5) as usize];
    let count_v1 = iv_v1.wrapping_add(khronos).wrapping_add(1) & 255;
    let count_v2 = iv_v1.wrapping_add(khronos);
    let tt02: [u32; 64] = [
        0xebb64faf, 0x7aadcc2, 0xcf3187bf, 0xe01138ff, 0x6d0bfcff, 0x5a30a3be, 0xb41ad638,
        0x34180eb8, 0xf233eb6f, 0xb1a584cc, 0xccc30dc7, 0x47d1db51, 0xd55653de, 0x70a84fa1,
        0x57473c12, 0xf76f0288, 0x2c077f0a, 0xda0dcad0, 0xfbb86f6c, 0xfdc4cf00, 0x688a020d,
        0xe676c6a6, 0x8cd6338b, 0x1a3c8d0e, 0xcce8b06b, 0x6ad0ed0b, 0xa0522717, 0xdc71ac83,
        0x2285db71, 0xd5b4dda6, 0x736f8650, 0x6560306c, 0x617ce2a6, 0xe423417e, 0xa40e143,
        0x544e4032, 0x88dffb2a, 0x716c1ae0, 0x4c467a88, 0x5b23bb3, 0xe1d0b866, 0xbaa3dcb8,
        0xae3374d3, 0xc3381a50, 0x1702f75b, 0xfe6da368, 0xf0b4cf48, 0x4e0ffbb8, 0x72aad10d,
        0x26c53a3d, 0xf2bce0f6, 0xb4557581, 0x4a257fdd, 0x8c3182a2, 0xab0b3b86, 0x3d5dfb14,
        0x4f103634, 0xd37b52d7, 0x444eff16, 0xeb0a33d1, 0x6ca86f6e, 0x284ba7, 0x8387cfa,
        0x5fb37586,
    ];
    let tt: Vec<u32> = tt02.iter().map(|v| ror32(*v, count_v1)).collect();
    let n0 = count_v2.wrapping_add(2) & 7;
    let seed = [0xfau32, 0x45, 0x61, 0xd7];
    let pad: Vec<u8> = seed
        .iter()
        .map(|value| (((value | (value << 8)) >> n0) & 255) as u8)
        .collect();
    let mut data = Vec::new();
    data.extend_from_slice(query_sm3);
    data.extend_from_slice(body_md5);
    data.extend_from_slice(ts_bytes);
    data.extend_from_slice(&pad);
    data.extend_from_slice(&hex_decode("00000000000001a0"));
    let mut di: Vec<u32> = data
        .chunks(4)
        .map(|c| {
            let mut arr = [0u8; 4];
            for (i, b) in c.iter().take(4).enumerate() {
                arr[i] = *b;
            }
            u32::from_be_bytes(arr)
        })
        .collect();
    let mut di0 = di[0];
    for i in 0..112 {
        let di1 = di[i + 1];
        let di14 = di[i + 14];
        let r1 = rol32(di1, 14) ^ rol32(di1, 25) ^ (di1 >> 3);
        let r2 = rol32(di14, 13) ^ rol32(di14, 15) ^ (di14 >> 10);
        let next = di0
            .wrapping_add(di[i + 9])
            .wrapping_add(r1)
            .wrapping_add(r2);
        di.push(next);
        di0 = di1;
    }
    let init_base: [u32; 8] = [
        0x7aba4fc8, 0x67166507, 0x6403fa00, 0x340f512f, 984304912, 3005047866, 2874125293,
        2152413264,
    ];
    let init: Vec<u32> = init_base.iter().map(|v| ror32(*v, count_v2 & 31)).collect();
    let chosen_list: [[i32; 11]; 6] = [
        [101, 5, 7, 6, 3, 2, 1, 0, 5, 4, 3],
        [96, 0, 6, 7, 5, 3, 2, 1, 5, 4, 4],
        [96, 7, 6, 2, 1, 4, 0, 5, 4, 3, 5],
        [99, 3, 6, 2, 4, 5, 1, 0, 0, 7, 6],
        [96, 0, 5, 6, 7, 3, 1, 2, 5, 4, 4],
        [100, 2, 0, 3, 5, 4, 6, 7, 2, 1, 5],
    ];
    let chosen = chosen_list[iv_v0.min(5) as usize];
    let mut d: Vec<u32> = init.clone();
    for i in 0..chosen[0] {
        let base = iv_v1.wrapping_add(i as u32);
        let n0v = di[(base & 127) as usize];
        let n1 = ((d[chosen[3] as usize] ^ d[chosen[4] as usize]) & d[chosen[1] as usize])
            ^ d[chosen[3] as usize];
        let n2 = rol32(d[chosen[1] as usize], 26)
            ^ rol32(d[chosen[1] as usize], 21)
            ^ rol32(d[chosen[1] as usize], 7);
        let n4 = n0v
            .wrapping_add(n1)
            .wrapping_add(n2)
            .wrapping_add(tt[(base & 63) as usize])
            .wrapping_add(d[chosen[5] as usize]);
        let n5 = rol32(d[chosen[2] as usize], 30)
            ^ rol32(d[chosen[2] as usize], 19)
            ^ rol32(d[chosen[2] as usize], 10);
        let n6 = (d[chosen[2] as usize] & d[chosen[6] as usize])
            | ((d[chosen[2] as usize] | d[chosen[6] as usize]) & d[chosen[7] as usize]);
        let n7 = n5.wrapping_add(n6);
        let old = d[chosen[9] as usize];
        let last = d.pop().unwrap();
        d.insert(0, last);
        d[chosen[10] as usize] = n7.wrapping_add(n4);
        d[chosen[8] as usize] = old.wrapping_add(n4);
    }
    let mut ret = [0u8; 32];
    for i in 0..8 {
        let val = d[i].wrapping_add(init[i]);
        ret[i * 4..i * 4 + 4].copy_from_slice(&val.to_be_bytes());
    }
    let mut folded = [0u8; 16];
    for i in 0..16 {
        folded[i] = ret[i] ^ ret[i + 16];
    }
    ret[..16].copy_from_slice(&folded);
    let mut out = Vec::new();
    out.extend_from_slice(&ret[..16]);
    let sum = sum_md5(&ret[..16]);
    out.extend_from_slice(&le32(sum));
    out
}

fn reverse_bits(value: u8) -> u8 {
    let mut result = 0u8;
    for i in 0..8 {
        result = (result << 1) | ((value >> i) & 1);
    }
    result
}

fn rc4_gorgon(data: &[u8], key: &[u8]) -> Vec<u8> {
    let mut s = [0u8; 256];
    for i in 0..256 {
        s[i] = i as u8;
    }
    let mut j = 0usize;
    for i in 0..256 {
        j = (j + s[i] as usize + key[i % key.len()] as usize) & 255;
        s[i] = s[j];
    }
    let mut i = 0usize;
    let mut j = 0usize;
    data.iter()
        .map(|value| {
            i += 1;
            let x = s[i];
            j += x as usize;
            let y = s[j & 255];
            s[i] = y;
            value ^ s[((y as usize) + (y as usize)) & 255]
        })
        .collect()
}

pub fn x_gorgon(query: &str, body: Option<&[u8]>, khronos: u32, random: u16) -> String {
    let qm = md5_bytes(query.as_bytes());
    let bm = body.map(md5_bytes).unwrap_or([0u8; 16]);
    let mut input = Vec::new();
    input.extend_from_slice(&qm[..4]);
    input.extend_from_slice(&bm[..4]);
    input.extend_from_slice(&[0u8; 4]);
    input.extend_from_slice(&67503104u32.to_le_bytes());
    input.extend_from_slice(&be32(khronos));
    let r16 = random as u32;
    let key = [
        0x4au8,
        0x40,
        0x16,
        ((r16 >> 8) & 255) as u8,
        0x47,
        0x6c,
        0x01,
        (r16 & 255) as u8,
    ];
    let mut out = rc4_gorgon(&input, &key);
    let n = out.len();
    for i in 0..n {
        let value = ((out[i] >> 4) | (out[i] << 4)) & 255;
        let next = if i + 1 < n { out[i + 1] } else { out[0] };
        out[i] = !(reverse_bits((next ^ value) & 255) ^ 20);
    }
    let mut result = vec![
        0x84,
        0x04,
        (r16 & 255) as u8,
        ((r16 >> 8) & 255) as u8,
        0x40,
        0x01,
    ];
    result.extend_from_slice(&out);
    result.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn helios(khronos: u32, random: u32) -> String {
    let mut data = Vec::new();
    data.extend_from_slice(&le32(random));
    data.extend_from_slice(b"8662");
    let digest = md5_bytes(&data);
    let hex = digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let ascii = hex.as_bytes();
    let words = [
        u64::from_le_bytes(ascii[0..8].try_into().unwrap()),
        u64::from_le_bytes(ascii[8..16].try_into().unwrap()),
        u64::from_le_bytes(ascii[16..24].try_into().unwrap()),
        u64::from_le_bytes(ascii[24..32].try_into().unwrap()),
    ];
    let mut table: Vec<u64> = vec![words[0]];
    let mut b0 = words[0];
    let mut b8 = words[1];
    let mut queue: Vec<u64> = vec![words[2], words[3]];
    for i in 0..34u64 {
        let mut x8 = ror64(b8, 8).wrapping_add(b0);
        x8 ^= i;
        queue.push(x8);
        x8 ^= ror64(b0, 61);
        table.push(x8);
        b0 = x8;
        b8 = queue.remove(0);
    }
    let text = format!("{khronos}-1588093228-8662");
    let pad_len = ((text.len() + 1 + 15) / 16) * 16;
    let pad_value = (16 - (text.len() % 16)) as u8;
    let mut pad = vec![pad_value; pad_len];
    pad[..text.len()].copy_from_slice(text.as_bytes());
    let mut output = vec![];
    for at in (0..pad.len()).step_by(16) {
        let mut a = u64::from_le_bytes(pad[at..at + 8].try_into().unwrap());
        let mut b = u64::from_le_bytes(pad[at + 8..at + 16].try_into().unwrap());
        for i in 0..34 {
            b = table[i] ^ a.wrapping_add(ror64(b, 8));
            a = b ^ ror64(a, 61);
        }
        output.extend_from_slice(&a.to_le_bytes());
        output.extend_from_slice(&b.to_le_bytes());
    }
    let mut out = le32(random).to_vec();
    out.extend_from_slice(&output);
    b64(&out)
}

pub fn branch_of(url: &str, body: Option<&[u8]>, khronos: u32) -> i32 {
    let body_md5 = body.map(md5_bytes).unwrap_or([0u8; 16]);
    let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
    let q = sm3(query.as_bytes());
    let iv = get_iv(get_iv(get_iv(0x20230928, &q), &body_md5), &le32(khronos));
    let low = (iv & 15) as i32;
    low - (((low * 171) >> 9) * 3)
}

pub fn validate_identity(identity: &Value) -> Result<(), String> {
    let device_id = identity
        .get("device_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let iid = identity.get("iid").and_then(Value::as_str).unwrap_or("");
    let cdid = identity.get("cdid").and_then(Value::as_str).unwrap_or("");
    let ok_id = |s: &str| {
        let ok_digits = !s.is_empty() && s.len() <= 30 && s.chars().all(|c| c.is_ascii_digit());
        let ok_nonzero = s.chars().any(|c| c != '0');
        ok_digits && ok_nonzero
    };
    if !ok_id(device_id)
        || !ok_id(iid)
        || cdid.len() != 36
        || !cdid.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
    {
        return Err("账号设备身份无效".into());
    }
    Ok(())
}

fn is_valid_cdid(s: &str) -> bool {
    s.len() == 36 && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

pub struct SignOptions<'a> {
    pub payload: Option<Value>,
    pub raw_payload: Option<String>,
    pub gzip: bool,
    pub host: &'a str,
    pub extra_headers: Option<HashMap<String, String>>,
    pub now_ms: i64,
}

impl<'a> Default for SignOptions<'a> {
    fn default() -> Self {
        Self {
            payload: None,
            raw_payload: None,
            gzip: false,
            host: "api5-normal-sinfonlinea.fqnovel.com",
            extra_headers: None,
            now_ms: 0,
        }
    }
}

pub fn signed_account_request(
    api_path: &str,
    values: &[(String, String)],
    identity: &Value,
    options: SignOptions<'_>,
) -> Result<SignedRequest, String> {
    if !ACCOUNT_API_ALLOWLIST.contains(&api_path) {
        return Err("不支持的账号接口".into());
    }
    validate_identity(identity)?;
    let write = options.payload.is_some() || options.raw_payload.is_some();
    let version_code = if write { "73932" } else { "72232" };
    let version_name = if write { "7.3.9.32" } else { "7.2.2.32" };
    let mut device: Vec<(String, String)> = device_fields();
    let set_device = |device: &mut Vec<(String, String)>, key: &str, val: String| {
        if let Some(pair) = device.iter_mut().find(|(k, _)| k == key) {
            pair.1 = val;
        } else {
            device.push((key.to_string(), val));
        }
    };
    set_device(&mut device, "version_code", version_code.into());
    set_device(&mut device, "version_name", version_name.into());
    set_device(&mut device, "manifest_version_code", version_code.into());
    set_device(&mut device, "update_version_code", version_code.into());
    set_device(&mut device, "pv_player", version_code.into());
    set_device(
        &mut device,
        "iid",
        identity["iid"].as_str().unwrap_or("").to_string(),
    );
    set_device(
        &mut device,
        "device_id",
        identity["device_id"].as_str().unwrap_or("").to_string(),
    );
    set_device(
        &mut device,
        "cdid",
        identity["cdid"].as_str().unwrap_or("").to_string(),
    );

    let raw_body: Option<Vec<u8>> = if write {
        let text = if let Some(raw) = &options.raw_payload {
            raw.clone()
        } else {
            serde_json::to_string(options.payload.as_ref().unwrap()).map_err(|e| e.to_string())?
        };
        let raw = text.into_bytes();
        if options.gzip {
            Some(gzip_bytes(&raw))
        } else {
            Some(raw)
        }
    } else {
        None
    };
    let now_ms = if options.now_ms > 0 {
        options.now_ms
    } else {
        now_millis()
    };
    let khronos = (now_ms / 1000) as u32;
    let mut pairs = values.to_vec();
    pairs.extend(device.iter().cloned());
    pairs.push(("ts".into(), khronos.to_string()));

    let mut query = String::new();
    let mut url = String::new();
    let mut request_ticket = 0i64;
    let mut found = false;
    for n in 0..128 {
        request_ticket = now_ms + n;
        pairs.retain(|(k, _)| k != "_rticket");
        pairs.push(("_rticket".into(), request_ticket.to_string()));
        query = python_url_encode(&pairs);
        url = format!("https://{}{}?{}", options.host, api_path, query);
        if branch_of(&url, raw_body.as_deref(), khronos) == 0 {
            found = true;
            break;
        }
    }
    if !found {
        return Err("无法生成账号请求签名".into());
    }
    let random: u16 = rand::random::<u32>() as u16;
    let mut headers = HashMap::new();
    headers.insert(
        "User-Agent".into(),
        SEARCH_UA.replace("72232", version_code),
    );
    headers.insert(
        "Accept".into(),
        "application/json; charset=utf-8,application/x-protobuf".into(),
    );
    headers.insert("x-ss-req-ticket".into(), request_ticket.to_string());
    headers.insert("x-tt-request-tag".into(), "t=0;n=0".into());
    headers.insert("sdk-version".into(), "2".into());
    headers.insert("passport-sdk-version".into(), "50561".into());
    headers.insert("x-xs-from-web".into(), "0".into());
    headers.insert("x-khronos".into(), khronos.to_string());
    headers.insert("x-ladon".into(), b64(&be32(khronos)));
    headers.insert("x-argus".into(), b64(&le32(khronos)));
    headers.insert(
        "x-gorgon".into(),
        x_gorgon(&query, raw_body.as_deref(), khronos, random),
    );
    headers.insert("x-helios".into(), helios(khronos, rand::random::<u32>()));
    headers.insert(
        "x-medusa".into(),
        build_medusa(&url, raw_body.as_deref(), khronos, &device),
    );
    headers.insert("x-tt-dt".into(), String::new());
    if let Some(body) = &raw_body {
        headers.insert(
            "Content-Type".into(),
            "application/json; charset=utf-8".into(),
        );
        headers.insert("x-ss-stub".into(), md5_hex_upper(body));
        if options.gzip {
            headers.insert("Content-Encoding".into(), "gzip".into());
        }
    }
    if let Some(extra) = options.extra_headers {
        for (k, v) in extra {
            if !v.is_empty() {
                headers.insert(k, v);
            }
        }
    }
    Ok(SignedRequest {
        url,
        headers,
        body: raw_body,
        method: if write { "POST".into() } else { "GET".into() },
    })
}

/// Real legacy Medusa signature matching `buildMedusa` in `src/native/app-source.js`
/// (AES-V3 + xmxor + keyHash + SM3 + getIv). Shared with `hg-sources` so account,
/// passport, search and metadata requests all emit the same wire format.
pub fn build_medusa(
    url: &str,
    body: Option<&[u8]>,
    khronos: u32,
    device: &[(String, String)],
) -> String {
    hg_sources::app_runtime::build_medusa(url, body, khronos, device)
}

pub fn build_medusa_with(
    url: &str,
    body: Option<&[u8]>,
    khronos: u32,
    device: &[(String, String)],
    entropy: &hg_sources::app_runtime::MedusaLegacyEntropy,
) -> String {
    hg_sources::app_runtime::build_medusa_with(url, body, khronos, device, entropy)
}

pub fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
    // Minimal stored gzip blocks; valid RFC1952 stream understood by servers that support gzip.
    let mut out = vec![0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff];
    let mut offset = 0usize;
    if raw.is_empty() {
        out.extend_from_slice(&[1, 0, 0, 0, 0xff, 0xff]);
    } else {
        while offset < raw.len() {
            let chunk = &raw[offset..raw.len().min(offset + 65535)];
            let last = if offset + chunk.len() >= raw.len() {
                1
            } else {
                0
            };
            out.push(last);
            let len = chunk.len() as u16;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(chunk);
            offset += chunk.len();
        }
    }
    let mut crc = 0xffff_ffffu32;
    for b in raw {
        crc ^= *b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb88320
            } else {
                crc >> 1
            };
        }
    }
    out.extend_from_slice(&(!crc).to_le_bytes());
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out
}

fn sorted_entries(pairs: &[(String, String)]) -> Vec<(String, String)> {
    let mut map: Vec<(String, String)> = HashMap::<String, String>::new().into_iter().collect();
    for (k, v) in pairs {
        if let Some(existing) = map.iter_mut().find(|(name, _)| name == k) {
            existing.1 = v.clone();
        } else {
            map.push((k.clone(), v.clone()));
        }
    }
    map.sort_by(|a, b| a.0.cmp(&b.0));
    map
}

pub struct PassportEnvelopeOptions<'a> {
    pub form: Option<&'a [(String, String)]>,
    pub session: Option<&'a [(String, String)]>,
    pub identity: &'a Value,
    pub host: &'a str,
    pub region_headers: &'a [(String, String)],
    pub csrf_token: &'a str,
    pub token: &'a str,
    pub cookie: &'a str,
    pub now_ms: i64,
}

pub fn signed_passport_request(
    api_path: &str,
    opts: PassportEnvelopeOptions<'_>,
) -> Result<SignedRequest, String> {
    if !PASSPORT_API_ALLOWLIST.contains(&api_path) {
        return Err("不支持的红果账号登录接口".into());
    }
    let is_post = api_path != "/passport/account/info/v2/";
    if is_post != opts.form.is_some() {
        return Err("红果账号登录请求方式无效".into());
    }
    validate_identity(opts.identity)?;
    let version_code = "73932";
    let mut device: Vec<(String, String)> = device_fields();
    let mut set = |key: &str, val: String| {
        if let Some(pair) = device.iter_mut().find(|(k, _)| k == key) {
            pair.1 = val;
        } else {
            device.push((key.to_string(), val));
        }
    };
    set("version_code", version_code.into());
    set("version_name", "7.3.9.32".into());
    set("manifest_version_code", version_code.into());
    set("update_version_code", version_code.into());
    set("pv_player", version_code.into());
    set("rom_version", "W528JS release-keys".into());
    set(
        "iid",
        opts.identity["iid"].as_str().unwrap_or("").to_string(),
    );
    set(
        "device_id",
        opts.identity["device_id"]
            .as_str()
            .unwrap_or("")
            .to_string(),
    );
    set(
        "cdid",
        opts.identity["cdid"].as_str().unwrap_or("").to_string(),
    );
    let now_ms = if opts.now_ms > 0 {
        opts.now_ms
    } else {
        now_millis()
    };
    let khronos = (now_ms / 1000) as u32;
    let include_app_in_form =
        api_path == "/passport/mobile/send_code/v1/" || api_path == "/passport/mobile/sms_login/";
    let sdk_query = [
        ("passport-sdk-version", "5051452"),
        ("use_new_token_expire_rule", "true"),
        ("cronet_version", "8d40f833_2026-03-03"),
        ("ttnet_version", "4.2.243.31-douyin"),
        ("use_store_region_cookie", "1"),
    ];
    let mut query = String::new();
    let mut url = String::new();
    let mut body: Option<Vec<u8>> = None;
    let mut request_ticket = 0i64;
    let mut found = false;
    for n in 0..256 {
        request_ticket = now_ms + n;
        let mut app_with_ticket = device.clone();
        app_with_ticket.push(("_rticket".into(), request_ticket.to_string()));
        app_with_ticket.push(("ts".into(), khronos.to_string()));
        let mut qpairs = app_with_ticket.clone();
        qpairs.extend(
            sdk_query
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string())),
        );
        let sorted_query = sorted_entries(&qpairs);
        query = python_url_encode(&sorted_query);
        url = format!("https://{}{}?{}", opts.host, api_path, query);
        if is_post {
            let mut form_pairs: Vec<(String, String)> = Vec::new();
            if include_app_in_form {
                form_pairs.extend(app_with_ticket.iter().cloned());
                if let Some(session) = opts.session {
                    form_pairs.extend(session.iter().cloned());
                }
            }
            if let Some(form) = opts.form {
                form_pairs.extend(form.iter().cloned());
            }
            let sorted_form = sorted_entries(&form_pairs);
            body = Some(python_url_encode(&sorted_form).into_bytes());
        } else {
            body = None;
        }
        if branch_of(&url, body.as_deref(), khronos) == 0 {
            found = true;
            break;
        }
    }
    if !found {
        return Err("无法生成账号登录签名".into());
    }
    let mut headers = HashMap::new();
    headers.insert(
        "User-Agent".into(),
        SEARCH_UA.replace("72232", version_code),
    );
    headers.insert(
        "Accept".into(),
        "application/json; charset=utf-8,application/x-protobuf".into(),
    );
    headers.insert("x-ss-dp".into(), "8662".into());
    headers.insert("x-ss-req-ticket".into(), request_ticket.to_string());
    headers.insert("x-tt-request-tag".into(), "t=0;n=1".into());
    let mut trace = vec![0u8; 24];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut trace);
    headers.insert(
        "x-tt-trace-id".into(),
        format!(
            "00-{}-{}-01",
            trace[..16]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            trace[16..]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        ),
    );
    headers.insert("passport-sdk-version".into(), "5051452".into());
    headers.insert("sdk-version".into(), "2".into());
    headers.insert("x-xs-from-web".into(), "0".into());
    headers.insert("x-vc-bdturing-sdk-version".into(), "4.0.3.cn".into());
    headers.insert("lc".into(), "101".into());
    let region = opts
        .region_headers
        .iter()
        .find(|(k, _)| k == "x-tt-store-region")
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| "cn".into());
    let region_src = opts
        .region_headers
        .iter()
        .find(|(k, _)| k == "x-tt-store-region-src")
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| "did".into());
    headers.insert("x-tt-store-region".into(), region);
    headers.insert("x-tt-store-region-src".into(), region_src);
    headers.insert("x-khronos".into(), khronos.to_string());
    headers.insert("x-ladon".into(), b64(&be32(khronos)));
    headers.insert("x-argus".into(), b64(&le32(khronos)));
    headers.insert(
        "x-gorgon".into(),
        x_gorgon(
            &query,
            body.as_deref(),
            khronos,
            rand::random::<u32>() as u16,
        ),
    );
    headers.insert("x-helios".into(), helios(khronos, rand::random::<u32>()));
    headers.insert(
        "x-medusa".into(),
        build_medusa(&url, body.as_deref(), khronos, &device),
    );
    headers.insert("x-tt-dt".into(), String::new());
    if let Some(body_bytes) = &body {
        headers.insert(
            "Content-Type".into(),
            "application/x-www-form-urlencoded; charset=UTF-8".into(),
        );
        headers.insert("x-ss-stub".into(), md5_hex_upper(body_bytes));
    }
    if !opts.csrf_token.is_empty() {
        headers.insert(
            "x-tt-passport-csrf-token".into(),
            opts.csrf_token.to_string(),
        );
    }
    if !opts.token.is_empty() {
        headers.insert("x-tt-token".into(), opts.token.to_string());
    }
    if !opts.cookie.is_empty() {
        headers.insert("Cookie".into(), opts.cookie.to_string());
    }
    Ok(SignedRequest {
        url,
        headers,
        body,
        method: if is_post { "POST".into() } else { "GET".into() },
    })
}

pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn encodes_query_like_python_quote_and_signs_allowlisted_account_calls() {
        let pairs = vec![("q".to_string(), "a b!'()~".to_string())];
        assert_eq!(python_url_encode(&pairs), "q=a%20b%21%27%28%29~");
        let identity = json!({"device_id": "123456789", "iid": "987654321", "cdid": "123e4567-e89b-12d3-a456-426614174000"});
        let signed = signed_account_request(
            "/reading/bookapi/bookshelf/video/list/v1/",
            &[("target_user_id".into(), "42".into())],
            &identity,
            SignOptions::default(),
        )
        .unwrap();
        assert!(signed.url.starts_with("https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/bookshelf/video/list/v1/?target_user_id=42&"));
        assert!(signed.headers.contains_key("x-gorgon"));
        assert!(signed.headers["x-ladon"].len() > 0);
        assert!(
            signed_account_request("/unknown", &[], &identity, SignOptions::default()).is_err()
        );
        assert!(signed_account_request(
            "/reading/bookapi/bookshelf/video/list/v1/",
            &[],
            &json!({"device_id":"0","iid":"1","cdid":"x"}),
            SignOptions::default()
        )
        .is_err());
        let post = signed_account_request(
            "/reading/bookapi/read_progress/upload/v1/",
            &[],
            &identity,
            SignOptions {
                payload: Some(json!({"books":[]})),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(post.method, "POST");
        assert!(post.headers.contains_key("x-ss-stub"));
        assert_eq!(
            post.headers["Content-Type"],
            "application/json; charset=utf-8"
        );
    }

    #[test]
    fn passport_envelope_sorts_entries_and_marks_post() {
        let identity = json!({"device_id": "123456789", "iid": "987654321", "cdid": "123e4567-e89b-12d3-a456-426614174000"});
        let form = vec![("b".into(), "2".into()), ("a".into(), "1".into())];
        let req = signed_passport_request(
            "/passport/mobile/sms_login/",
            PassportEnvelopeOptions {
                form: Some(&form),
                session: Some(&[]),
                identity: &identity,
                host: PASSPORT_HOSTS[0],
                region_headers: &[],
                csrf_token: "csrf",
                token: "",
                cookie: "c=1",
                now_ms: 1_700_000_000_000,
            },
        )
        .unwrap();
        assert_eq!(req.method, "POST");
        assert_eq!(req.headers["x-tt-passport-csrf-token"], "csrf");
        let body = String::from_utf8(req.body.unwrap()).unwrap();
        assert!(body.find("a=1").unwrap() < body.find("b=2").unwrap());
        assert!(req.url.contains("passport-sdk-version=5051452"));
        assert!(signed_passport_request(
            "/passport/account/info/v2/",
            PassportEnvelopeOptions {
                form: Some(&form),
                session: None,
                identity: &identity,
                host: PASSPORT_HOSTS[0],
                region_headers: &[],
                csrf_token: "",
                token: "",
                cookie: "",
                now_ms: 0,
            }
        )
        .is_err());
    }
}

#[cfg(test)]
mod legacy_medusa_tests {
    use super::*;
    use hg_sources::app_runtime::MedusaLegacyEntropy;
    use serde_json::json;

    fn hex_of(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn device_pairs(version_name: &str) -> Vec<(String, String)> {
        vec![
            ("device_id".to_string(), "7400000000000000001".to_string()),
            ("version_name".to_string(), version_name.to_string()),
        ]
    }

    fn golden_entropy(
        message_random: u32,
        env_launch: i64,
        env_pid: i64,
        key_random: u32,
        packed_random: u32,
    ) -> MedusaLegacyEntropy {
        MedusaLegacyEntropy {
            message_random,
            env_launch,
            env_pid,
            key_random,
            packed_random,
            now_secs: 1_700_000_000,
            process_nonce: "ERgfJi00O0JJUFdeZWxzeoGI".into(),
            process_started: 1_700_000_000_000,
        }
    }

    fn assert_medusa_wire(sig: &str, khronos: u32) {
        assert!(sig.len() > 40, "x-medusa too short: {}", sig.len());
        let raw = base64::engine::general_purpose::STANDARD
            .decode(sig)
            .expect("x-medusa base64");
        assert!(raw.len() > 100);
        let version = hex_decode("03000000f7e85ffad7d7dc3bd62ac87057cf6118");
        let ts = le32(khronos);
        for i in 0..20 {
            assert_eq!(raw[i], version[i] ^ ts[i & 3], "medusa prefix byte {i}");
        }
        assert_eq!(raw[22], 0);
        assert_eq!(raw[23], 1);
    }

    fn header(req: &SignedRequest, name: &str) -> Option<String> {
        req.headers.get(name).cloned()
    }

    #[test]
    fn real_build_medusa_matches_app_source_golden_vectors() {
        let get = build_medusa_with(
            "https://api5-normal-lq.fqnovel.com/reading/user/info/v1/?ac=wifi&a=1&ts=1700000000",
            None,
            1_700_000_000,
            &device_pairs("7.3.9.32"),
            &golden_entropy(530242871, 115, 10126, 3865470566, 1431655622),
        );
        assert_eq!(
            get,
            "A/FTZfcZDJ/XJo9e1tubFVc+Mn1mZgABmzXGVFVdAd+FGPyG9uGqRZhsmzXuDEJGkZj/4hkCLKHkBnwNp44t3uCeHPDYcHT2+j+2TeJ+PFhRhMpvN8IcLLzVKUmoHH/AYjNQPTsbqMrschMFzPGLQUoAdoyPiG0UsJZoB+it55Ve83WWfZGGmZmCC0+nYRMlD84i2goLNyPSm1Ey/00cedId43XH5VOZtMm/GXDgVG6TyLKa3jirQGkdyhNkOHhZ3nvGgA8Rg+kfrUDKszpx2n/pMmFHyzmfuuzGrGBDrxLMOlQjL/0FdhERxYW/ZPt8RgSkaPjONvVkDTwXM3qOR17IOpYLJvHZQ70zXvEP6bk7Xqr1LOuoVzG2Wg5dxN/vJ2jY3A71wusarJC3rxtRQ+sPKqYpUKN7xStbp+FnbtAs2dM0Bhgh5ACQ7ZdvVs8QrKPx0nojwD/Y0os5nEmdqYdSdk4C0uPLyv3kC8NdBVRcy9/1xky2EirgVd6BfxT0n4nl6GDq/+svMESUx8IsBZsuiYWVYXK2uidMdw0wDPYYtaXZJmsl46R2STqkF37zNUVpvDwdUrztKqu7weK3FKi0yBXumxV7KUH89k2QpPPqKmmm4oVBXExzuvnD3vDXTxaU3lwlp5OAa30/olpDSb4TESPZah9jc5tyuGxiwK3s3eHGFl/7YV/s5f3LgD5sMALGHDH2wzN8hC8EzST6JoBmMypNTe1vJCKN6dExMhJhIIHoKzyM49KfTXOaHflIpQHlndgwwmGYLY+ga6BdBQ5Znsw/7mMa0LGDUeQMg747ahBTvKwCcm/ddrbG8lH9ep+cnS5NZYu/KAQwtnTZwB8RBfaZrAYAEVxF1lKt+wp/eL6ywoIIOW0N1qVoPUYn3qVN7rxR5bh2lS+IskBv6249TCnuYnRwp57i9fYEWuxTaPpsuglEnd6M2SIhkP/FTWvWoYOmdR+oPsbodLJnEOkEv9An2Bu2nw4mppQPMaf0fP/8z3z//Y9m5g=="
        );
        let raw = base64::engine::general_purpose::STANDARD
            .decode(&get)
            .unwrap();
        assert_eq!(
            &raw[20..24],
            &[
                3865470566u32 as u8,
                ((3865470566u32 >> 8) & 255) as u8,
                0,
                1
            ]
        );

        let post = build_medusa_with(
            "https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/bookshelf/video/update/v1/?ac=wifi&a=1&ts=1700000000",
            Some(br#"{"books":[]}"#),
            1_700_000_000,
            &device_pairs("7.3.9.32"),
            &golden_entropy(
                1717986918,
                104,
                11601,
                2576980377,
                214748364,
            ),
        );
        assert_eq!(
            post,
            "A/FTZfcZDJ/XJo9e1tubFVc+Mn2ZmQAB7jWMyNwEA8OFGJ2FczgdeKZTo0SESx0iLaCt77FotYxyyrBbcvhDqV9SKqyVD3Zfwdu3wKIlpsVNKVTTn0V8Gyt5HcZmMSyU4xlDbBfrP+7UYoAdjAYwzUUeNC2BD8v6g8eO/oIIhrCwQvRM6Y/ryOCABIzFwtbNipOMU9ubgS4xlWDOEN8wtmxhrOleACw37POMd1CoP0k9PRH8a8/JEi+WnqaCLjySMKgNxpdCy71OyJo4XMU5Ui83Rt34aMFIRE+HSAc1udW+2Nfzh0HjRHtLcuSkbZ5EVb0JpI0NKliSqTkBlfxCzLuBV3p8BySJOP32onkxRRuPklJn9npJAdtUOAGm5n2/V9wSWErKjev/Yadl60M9wUcxCd6c6y3z4yWzUFx1pUGDE/b2D9+d71CKvxqcWE6pUgq8kubSeVrcHLP5V30fwF6m6E0XK3VBkFYBNeZP8jgKbFoWq0CxddYXuCMRIQDnDwKzEhwO8oCTmpdpp54YHzds3cvi5pNrFDFopzy4X4cGAHiJqds4rg8SBwY53/MSm5J/cJk4kEwEJMoQWiI6x7FAWgJj9HjCxpwxlnYZqyGGjfHUHLTkAxXxG2ezB68r6i6wySNf3W89RJ+p2UVTf784dSuGsMeUlISFYMThu6xpSzTEqCblA1prPKz7zE3kRclSXkZCwSgy9tS6aYYk1al/kE9hXj5F1SSmCTGvEDSaKdKaqHQ/ZTuA2Geca7atsd8tnHZ/QEeXKO4sIVsuGFd9DL6v5X0kfwPfuqC8RINbMETUR3lPFrVUQjJzlkXqcn7ZOvOPHjPNsWDrVR/vxcEyGD85gtE3RVKHYy6srVA7WEHrhjMDzfGP8KW3nqQ+YG3nMi0tg6YcOzpFBl75rt6r8jk55qcRj85u8PsgzIcq5hU2szrGE5T1smEjcIzl9316BPysupCxil7heY0NxcHTTy12qQP0VVmsEJqvuEY3+//7N/v/+neZmQ=="
        );
        assert_medusa_wire(&post, 1_700_000_000);

        let live = build_medusa(
            "https://api5-normal-lq.fqnovel.com/reading/user/info/v1/?foo=bar",
            None,
            1_700_000_000,
            &device_pairs("7.2.2.32"),
        );
        assert_medusa_wire(&live, 1_700_000_000);
    }

    #[test]
    fn legacy_primitives_match_app_source_golden_vectors() {
        let base = "https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v?query=abc&aid=8662&ts=";
        for (ts, body, expected) in [
            (1_700_000_000u32, None, 0i32),
            (1_700_000_002, None, 2),
            (1_700_000_005, None, 1),
            (1_700_000_000, Some(&b"{\"books\":[]}"[..]), 0),
            (1_700_000_004, Some(&b"{\"books\":[]}"[..]), 2),
            (1_700_000_007, Some(&b"{\"books\":[]}"[..]), 1),
        ] {
            let url = format!("{base}{ts}");
            assert_eq!(branch_of(&url, body, ts), expected, "ts={ts}");
        }

        let q_sm3 = hex_decode("bb3069b5a9ebb6bf054c4ad8375df954e0f101d9e061eafe3b6adcb3f9b64695");
        let body_md5 = hex_decode("9d46d6eebc33fb055a8c061a104535d5");
        for (ts, expected) in [
            (
                1_700_000_000u32,
                "bb3069b5a9ebb6bf054c4ad8375df9549d46d6eebc33fb055a8c061a104535d51fece3a2",
            ),
            (1_700_000_001, "4ce233136cd90145e0be8f12ae1607533c151201"),
            (1_700_000_003, "be936031ebda11bde16d50aa63e50e220ce7b030"),
        ] {
            let ts_bytes = le32(ts);
            assert_eq!(
                hex_of(&hash_f13(&q_sm3, &body_md5, &ts_bytes, ts)),
                expected
            );
        }

        assert_eq!(
            x_gorgon("ac=wifi&aid=8662&ts=1700000000", None, 1_700_000_000, 16384),
            "840400404001a493926e6d3ff2d66235404121f548c923b64818"
        );
        assert_eq!(
            x_gorgon(
                "ac=wifi&aid=8662&ts=1700000000",
                Some(br#"{"books":[]}"#),
                1_700_000_000,
                12345
            ),
            "840439304001d977d8b2b09d931b4b50121f10356c337451aa2a"
        );
        assert_eq!(
            x_gorgon("a=1&b=2", Some(b"a=1&b=2"), 1_700_000_002, 65535),
            "8404ffff4001104c366a672780685e23b16f83ef49c4e737f4d6"
        );
        assert_eq!(
            helios(1_700_000_000, 2_147_483_648),
            "AAAAgJlkGsrvaNRclaUPDyZ5A4o2zSz0yGS0xHZEbK0/CMNc"
        );
        assert_eq!(
            helios(1_700_000_001, 530242871),
            "N92aH0jaGXZlChUQjG6fJ+ezwhbOONNI+fx4xlQmRbAEqHre"
        );
    }

    #[test]
    fn signed_account_and_passport_requests_emit_real_medusa_and_golden_urls() {
        let identity = json!({
            "device_id": "7400000000000000001",
            "iid": "7400000000000000002",
            "cdid": "11111111-2222-4333-8444-555555555555"
        });
        let account = signed_account_request(
            "/reading/user/info/v1/",
            &[("foo".into(), "bar".into())],
            &identity,
            SignOptions {
                host: "api5-normal-lq.fqnovel.com",
                now_ms: 1_700_000_000_000,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            account.url,
            "https://api5-normal-lq.fqnovel.com/reading/user/info/v1/?foo=bar&ac=wifi&channel=update_64&aid=8662&app_name=novelread&version_code=72232&version_name=7.2.2.32&device_platform=android&os=android&ssmix=a&device_type=25053RT47C&device_brand=Redmi&language=zh&os_api=36&os_version=16&manifest_version_code=72232&resolution=1280*2772&dpi=520&update_version_code=72232&host_abi=arm64-v8a&dragon_device_type=phone&pv_player=72232&compliance_status=0&need_personal_recommend=1&player_so_load=1&is_android_pad_screen=0&iid=7400000000000000002&device_id=7400000000000000001&cdid=11111111-2222-4333-8444-555555555555&ts=1700000000&_rticket=1700000000001"
        );
        assert_eq!(account.method, "GET");
        assert_eq!(header(&account, "x-khronos").as_deref(), Some("1700000000"));
        assert_eq!(header(&account, "x-ladon").as_deref(), Some("ZVPxAA=="));
        assert_eq!(header(&account, "x-argus").as_deref(), Some("APFTZQ=="));
        assert_eq!(header(&account, "x-gorgon").unwrap().len(), 52);
        assert_medusa_wire(&header(&account, "x-medusa").unwrap(), 1_700_000_000);
        assert!(header(&account, "x-helios").unwrap().len() > 40);
        assert!(header(&account, "x-ss-stub").is_none());
        assert!(header(&account, "Content-Encoding").is_none());

        let write = signed_account_request(
            "/reading/bookapi/bookshelf/video/update/v1/",
            &[("target_user_id".into(), "42".into())],
            &identity,
            SignOptions {
                payload: Some(json!({"books": []})),
                host: "api5-normal-sinfonlinea.fqnovel.com",
                now_ms: 1_700_000_000_000,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            write.url,
            "https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/bookshelf/video/update/v1/?target_user_id=42&ac=wifi&channel=update_64&aid=8662&app_name=novelread&version_code=73932&version_name=7.3.9.32&device_platform=android&os=android&ssmix=a&device_type=25053RT47C&device_brand=Redmi&language=zh&os_api=36&os_version=16&manifest_version_code=73932&resolution=1280*2772&dpi=520&update_version_code=73932&host_abi=arm64-v8a&dragon_device_type=phone&pv_player=73932&compliance_status=0&need_personal_recommend=1&player_so_load=1&is_android_pad_screen=0&iid=7400000000000000002&device_id=7400000000000000001&cdid=11111111-2222-4333-8444-555555555555&ts=1700000000&_rticket=1700000000000"
        );
        assert_eq!(write.method, "POST");
        assert_eq!(write.body.as_deref(), Some(br#"{"books":[]}"#.as_slice()));
        assert_eq!(
            header(&write, "x-ss-stub").as_deref(),
            Some("9D46D6EEBC33FB055A8C061A104535D5")
        );
        assert_eq!(
            header(&write, "Content-Type").as_deref(),
            Some("application/json; charset=utf-8")
        );
        assert!(header(&write, "Content-Encoding").is_none());
        assert_eq!(
            branch_of(&write.url, write.body.as_deref(), 1_700_000_000),
            0
        );
        assert_medusa_wire(&header(&write, "x-medusa").unwrap(), 1_700_000_000);

        let zipped = signed_account_request(
            "/reading/bookapi/bookshelf/video/update/v1/",
            &[("target_user_id".into(), "42".into())],
            &identity,
            SignOptions {
                payload: Some(json!({"books": []})),
                gzip: true,
                host: "api5-normal-sinfonlinea.fqnovel.com",
                now_ms: 1_700_000_000_000,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(header(&zipped, "Content-Encoding").as_deref(), Some("gzip"));
        let body = zipped.body.as_deref().unwrap();
        assert_eq!(&body[..3], &[0x1f, 0x8b, 0x08]);
        assert_eq!(
            header(&zipped, "x-ss-stub").as_deref(),
            Some(md5_hex_upper(body).as_str())
        );
        assert_eq!(branch_of(&zipped.url, Some(body), 1_700_000_000), 0);
        assert_medusa_wire(&header(&zipped, "x-medusa").unwrap(), 1_700_000_000);
        assert_eq!(header(&zipped, "x-gorgon").unwrap().len(), 52);
        assert!(header(&zipped, "x-helios").unwrap().len() > 40);

        let form = vec![
            ("mobile".to_string(), "13800138000".to_string()),
            ("code".to_string(), "123456".to_string()),
        ];
        let passport = signed_passport_request(
            "/passport/mobile/sms_login/",
            PassportEnvelopeOptions {
                form: Some(&form),
                session: Some(&[]),
                identity: &identity,
                host: PASSPORT_HOSTS[0],
                region_headers: &[],
                csrf_token: "",
                token: "",
                cookie: "",
                now_ms: 1_700_000_000_000,
            },
        )
        .unwrap();
        assert_eq!(
            passport.url,
            "https://api5-normal-sinfonlineb.fqnovel.com/passport/mobile/sms_login/?_rticket=1700000000001&ac=wifi&aid=8662&app_name=novelread&cdid=11111111-2222-4333-8444-555555555555&channel=update_64&compliance_status=0&cronet_version=8d40f833_2026-03-03&device_brand=Redmi&device_id=7400000000000000001&device_platform=android&device_type=25053RT47C&dpi=520&dragon_device_type=phone&host_abi=arm64-v8a&iid=7400000000000000002&is_android_pad_screen=0&language=zh&manifest_version_code=73932&need_personal_recommend=1&os=android&os_api=36&os_version=16&passport-sdk-version=5051452&player_so_load=1&pv_player=73932&resolution=1280*2772&rom_version=W528JS%20release-keys&ssmix=a&ts=1700000000&ttnet_version=4.2.243.31-douyin&update_version_code=73932&use_new_token_expire_rule=true&use_store_region_cookie=1&version_code=73932&version_name=7.3.9.32"
        );
        assert_eq!(
            String::from_utf8(passport.body.clone().unwrap()).unwrap(),
            "_rticket=1700000000001&ac=wifi&aid=8662&app_name=novelread&cdid=11111111-2222-4333-8444-555555555555&channel=update_64&code=123456&compliance_status=0&device_brand=Redmi&device_id=7400000000000000001&device_platform=android&device_type=25053RT47C&dpi=520&dragon_device_type=phone&host_abi=arm64-v8a&iid=7400000000000000002&is_android_pad_screen=0&language=zh&manifest_version_code=73932&mobile=13800138000&need_personal_recommend=1&os=android&os_api=36&os_version=16&player_so_load=1&pv_player=73932&resolution=1280*2772&rom_version=W528JS%20release-keys&ssmix=a&ts=1700000000&update_version_code=73932&version_code=73932&version_name=7.3.9.32"
        );
        assert_eq!(passport.method, "POST");
        assert_eq!(
            header(&passport, "x-khronos").as_deref(),
            Some("1700000000")
        );
        assert_eq!(header(&passport, "x-gorgon").unwrap().len(), 52);
        assert_medusa_wire(&header(&passport, "x-medusa").unwrap(), 1_700_000_000);
        assert_eq!(
            header(&passport, "x-ss-stub").as_deref(),
            Some("B668AC94CACB5BA8461EFC103AC39B1A")
        );
        assert_eq!(
            header(&passport, "Content-Type").as_deref(),
            Some("application/x-www-form-urlencoded; charset=UTF-8")
        );
        assert!(header(&passport, "Content-Encoding").is_none());

        let passport_get = signed_passport_request(
            "/passport/account/info/v2/",
            PassportEnvelopeOptions {
                form: None,
                session: None,
                identity: &identity,
                host: PASSPORT_HOSTS[0],
                region_headers: &[],
                csrf_token: "",
                token: "",
                cookie: "",
                now_ms: 1_700_000_000_000,
            },
        )
        .unwrap();
        assert_eq!(passport_get.method, "GET");
        assert_eq!(branch_of(&passport_get.url, None, 1_700_000_000), 0);
        assert_medusa_wire(&header(&passport_get, "x-medusa").unwrap(), 1_700_000_000);
        assert!(header(&passport_get, "x-ss-stub").is_none());
        assert!(header(&passport_get, "Content-Type").is_none());
        assert!(header(&passport_get, "Content-Encoding").is_none());
    }
}
