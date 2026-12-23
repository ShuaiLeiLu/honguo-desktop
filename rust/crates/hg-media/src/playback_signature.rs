//! Playback Argus/Ladon player signature (551) compatible with
//! `src/native/playback-signature.js`.

use aes::cipher::{BlockEncrypt, KeyInit};
use aes::Aes128;
use base64::Engine;
use hg_sources::sign::{md5, sm3};

pub const LICENSE_ID: i64 = 1611921764;
const SIGN_KEY: [u8; 32] = [
    0xfc, 0x78, 0xe0, 0xa9, 0x65, 0x7a, 0x0c, 0x74, 0x8c, 0xe5, 0x15, 0x59, 0x90, 0x3c, 0xcf, 0x03,
    0x51, 0x0e, 0x51, 0xd3, 0xcf, 0xf2, 0x32, 0xd7, 0x13, 0x43, 0xe8, 0x8a, 0x32, 0x1c, 0x53, 0x04,
];
const AES_KEY: [u8; 16] = [
    0xd3, 0x1e, 0x37, 0x18, 0x28, 0x8a, 0x10, 0x27, 0xba, 0xab, 0x59, 0xf1, 0x46, 0xa0, 0x9a, 0x9c,
];
const AES_IV: [u8; 16] = [
    0xea, 0x18, 0x0a, 0x03, 0x36, 0xed, 0x35, 0x2f, 0xcd, 0x24, 0xe4, 0xd5, 0x00, 0x18, 0xae, 0x54,
];
const MAGIC8: [u8; 8] = [0xf2, 0xf7, 0xfc, 0xff, 0xf2, 0xf7, 0xfc, 0xff];
const TAIL9: [u8; 9] = [0xea, 0xfb, 0x2c, 0xfe, 0x85, 0x68, 0x51, 0x91, 0x54];

fn u64_wrap(value: u64) -> u64 {
    value
}

fn rol64(value: u64, bits: u32) -> u64 {
    value.rotate_left(bits & 63)
}

fn ror64(value: u64, bits: u32) -> u64 {
    value.rotate_right(bits & 63)
}

fn le64(value: u64) -> [u8; 8] {
    value.to_le_bytes()
}

fn read_le64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

fn varint_u32(value: u64) -> Vec<u8> {
    let mut n = (value & 0xffff_ffff) as u32;
    let mut out = Vec::new();
    while n >= 128 {
        out.push(((n & 127) | 128) as u8);
        n >>= 7;
    }
    out.push(n as u8);
    out
}

fn varint_signed(value: i64) -> Vec<u8> {
    varint_u32((value as i128 & 0xffff_ffff) as u64)
}

#[derive(Default)]
pub struct ProtoBuf {
    parts: Vec<Vec<u8>>,
}

impl ProtoBuf {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn put_varint(&mut self, tag: u32, value: i64) -> &mut Self {
        self.parts.push(varint_u32((tag as u64) << 3));
        self.parts.push(varint_signed(value));
        self
    }

    pub fn put_varint_u64(&mut self, tag: u32, value: u64) -> &mut Self {
        self.parts.push(varint_u32((tag as u64) << 3));
        self.parts.push(varint_u32(value));
        self
    }

    pub fn put_bytes(&mut self, tag: u32, bytes: &[u8]) -> &mut Self {
        self.parts.push(varint_u32(((tag as u64) << 3) | 2));
        self.parts.push(varint_u32(bytes.len() as u64));
        self.parts.push(bytes.to_vec());
        self
    }

    pub fn put_utf8(&mut self, tag: u32, value: &str) -> &mut Self {
        self.put_bytes(tag, value.as_bytes())
    }

    pub fn put_protobuf(&mut self, tag: u32, value: &ProtoBuf) -> &mut Self {
        self.put_bytes(tag, &value.to_buf())
    }

    pub fn to_buf(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for part in &self.parts {
            out.extend_from_slice(part);
        }
        out
    }
}

pub fn simon_key_expansion(key: [u64; 4]) -> Vec<u64> {
    let mut expanded: Vec<u64> = key.to_vec();
    for i in 4..72 {
        let mut tmp = ror64(expanded[i - 1], 3) ^ expanded[i - 3];
        tmp ^= ror64(tmp, 1);
        let bit = (0x3dc9_4c3a_046d_678bu64 >> ((i - 4) % 62)) & 1;
        expanded.push(!expanded[i - 4] ^ tmp ^ bit ^ 3);
    }
    expanded
}

pub fn simon_encrypt(left: u64, right: u64, key: [u64; 4]) -> (u64, u64) {
    let mut x = left;
    let mut y = right;
    for round_key in simon_key_expansion(key) {
        let previous = y;
        y = x ^ (rol64(y, 1) & rol64(y, 8)) ^ rol64(y, 2) ^ round_key;
        x = previous;
    }
    (x, y)
}

fn pad16(data: &[u8]) -> Vec<u8> {
    let pad = 16 - data.len() % 16;
    let mut out = data.to_vec();
    out.extend(std::iter::repeat(pad as u8).take(pad));
    out
}

pub fn query_param(query: &str, name: &str) -> Option<String> {
    let decode = |value: &str| {
        let replaced = value.replace('+', " ");
        percent_encoding::percent_decode_str(&replaced)
            .decode_utf8()
            .map(|s| s.to_string())
            .unwrap_or_else(|_| value.to_string())
    };
    for part in query.split('&') {
        let key = match part.find('=') {
            Some(at) => &part[..at],
            None => part,
        };
        if decode(key) == name {
            return Some(decode(match part.find('=') {
                Some(at) => &part[at + 1..],
                None => "",
            }));
        }
    }
    None
}

pub fn parse_i64_field(value: Option<&str>, fallback: i64) -> i64 {
    let Some(text) = value else { return fallback };
    if let Ok(v) = text.parse::<i64>() {
        if v != 0 {
            return v;
        }
    }
    fallback
}

fn argus_body_hash(stub_hex: &str) -> Vec<u8> {
    if stub_hex.is_empty() {
        return sm3(&[0u8; 16])[..6].to_vec();
    }
    let bytes = if stub_hex.len() % 2 == 0 && stub_hex.chars().all(|c| c.is_ascii_hexdigit()) {
        (0..stub_hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&stub_hex[i..i + 2], 16).unwrap_or(0))
            .collect::<Vec<u8>>()
    } else {
        Vec::new()
    };
    sm3(&bytes)[..6].to_vec()
}

fn argus_query_hash(query: &str) -> Vec<u8> {
    if query.is_empty() {
        sm3(&[0u8; 16])[..6].to_vec()
    } else {
        sm3(query.as_bytes())[..6].to_vec()
    }
}

fn aes128_cbc_encrypt(data: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new(&AES_KEY.into());
    let mut previous = AES_IV;
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks(16) {
        let mut block = [0u8; 16];
        for i in 0..16 {
            block[i] = chunk[i] ^ previous[i];
        }
        let mut block_arr = block.into();
        cipher.encrypt_block(&mut block_arr);
        previous = block_arr.into();
        out.extend_from_slice(&previous);
    }
    out
}

pub fn argus_sign(
    query: &str,
    stub_hex: &str,
    ts: i64,
    aid: i64,
    license_id: i64,
    device_id: &str,
    install_id: &str,
    rand_field: i64,
) -> String {
    let mut bean = ProtoBuf::new();
    bean.put_varint(1, 1077940818)
        .put_varint(2, 2)
        .put_varint(3, rand_field)
        .put_utf8(4, &if aid == 0 { 1967 } else { aid }.to_string())
        .put_utf8(5, device_id)
        .put_utf8(
            6,
            &if license_id == 0 {
                LICENSE_ID
            } else {
                license_id
            }
            .to_string(),
        )
        .put_utf8(7, &query_param(query, "version_name").unwrap_or_default())
        .put_utf8(8, "v04.04.05-ov-android")
        .put_varint(9, 134744640)
        .put_bytes(10, &[0u8; 8])
        .put_varint(11, 0)
        .put_varint(12, ts << 1)
        .put_bytes(13, &argus_body_hash(stub_hex))
        .put_bytes(14, &argus_query_hash(query));
    let mut nested15 = ProtoBuf::new();
    nested15
        .put_varint(1, 1)
        .put_varint(2, 1)
        .put_varint(3, 1)
        .put_varint(7, 0xc792_eccc);
    bean.put_protobuf(15, &nested15)
        .put_utf8(16, install_id)
        .put_utf8(20, "none")
        .put_varint(21, 738);
    let mut nested23 = ProtoBuf::new();
    nested23
        .put_utf8(1, "NX551J")
        .put_varint(2, 8196)
        .put_varint(4, 0x80e0_d800);
    bean.put_protobuf(23, &nested23).put_varint(25, 2);
    let protobuf = pad16(&bean.to_buf());
    let key = [
        read_le64(&SIGN_KEY, 0),
        read_le64(&SIGN_KEY, 8),
        read_le64(&SIGN_KEY, 16),
        read_le64(&SIGN_KEY, 24),
    ];
    let mut framed = MAGIC8.to_vec();
    for at in (0..protobuf.len()).step_by(16) {
        let (x, y) = simon_encrypt(read_le64(&protobuf, at), read_le64(&protobuf, at + 8), key);
        framed.extend_from_slice(&le64(x));
        framed.extend_from_slice(&le64(y));
    }
    framed.extend_from_slice(&TAIL9);
    for i in 8..framed.len() {
        framed[i] ^= MAGIC8[i % 8];
    }
    framed.reverse();
    framed.extend_from_slice(b"ao");
    let padded = pad16(&framed);
    let encrypted = aes128_cbc_encrypt(&padded);
    let mut out = vec![0xf2, 0x81];
    out.extend_from_slice(&encrypted);
    base64::engine::general_purpose::STANDARD.encode(out)
}

pub fn ladon_encrypt(ts: i64, license_id: i64, aid: i64, random_bytes: [u8; 4]) -> String {
    let aid_text = aid.to_string();
    let mut digest_input = random_bytes.to_vec();
    digest_input.extend_from_slice(aid_text.as_bytes());
    let digest = md5(&digest_input);
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let ascii = hex.as_bytes().to_vec();
    let words = [
        read_le64(&ascii, 0),
        read_le64(&ascii, 8),
        read_le64(&ascii, 16),
        read_le64(&ascii, 24),
    ];
    let mut table = vec![words[0]];
    let mut queue = vec![words[2], words[3]];
    let mut b0 = words[0];
    let mut b8 = words[1];
    for i in 0..34u64 {
        let mut x8 = ror64(b8, 8).wrapping_add(b0) ^ i;
        queue.push(x8);
        x8 ^= rol64(b0, 3);
        table.push(x8);
        b0 = x8;
        b8 = queue.remove(0);
    }
    let input = pad16(format!("{ts}-{license_id}-{aid_text}").as_bytes());
    let mut out = Vec::with_capacity(input.len());
    for at in (0..input.len()).step_by(16) {
        let mut a = read_le64(&input, at);
        let mut b = read_le64(&input, at + 8);
        for i in 0..34 {
            b = table[i] ^ a.wrapping_add(ror64(b, 8));
            a = b ^ rol64(a, 3);
        }
        out.extend_from_slice(&le64(a));
        out.extend_from_slice(&le64(b));
    }
    let mut combined = random_bytes.to_vec();
    combined.extend_from_slice(&out);
    base64::engine::general_purpose::STANDARD.encode(combined)
}

pub fn sign_player(
    query: &str,
    body: Option<&[u8]>,
    ts: i64,
    rand_field: i64,
    ladon_random: [u8; 4],
) -> Vec<(String, String)> {
    let aid_value = query_param(query, "aid").unwrap_or_default();
    let aid = aid_value
        .parse::<i64>()
        .ok()
        .filter(|v| *v != 0)
        .unwrap_or(1967);
    let stub = match body {
        Some(bytes) if !bytes.is_empty() => {
            let digest = md5(bytes);
            digest
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        }
        _ => String::new(),
    };
    let mut headers = vec![
        (
            "x-ss-req-ticket".to_string(),
            (ts.wrapping_mul(1000)).to_string(),
        ),
        ("x-khronos".to_string(), ts.to_string()),
        (
            "x-ladon".to_string(),
            ladon_encrypt(ts, LICENSE_ID, aid, ladon_random),
        ),
        (
            "x-argus".to_string(),
            argus_sign(
                query,
                &stub,
                ts,
                aid,
                LICENSE_ID,
                &query_param(query, "device_id").unwrap_or_default(),
                "",
                rand_field,
            ),
        ),
    ];
    if !stub.is_empty() {
        headers.push(("x-ss-stub".to_string(), stub));
    }
    headers
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOLDEN: [(&str, i64, i64, &str); 4] = [
        ("aid=1967&device_id=dev_aaaaaaaa&iid=111", 1700000000, 659662259, "8oHyrVYEy1xDCDlx64ko40qC6JC9VYY/ZkjJzEl50iSFDw8Yfph1hupLxfKrA9GswSEz0Yi4goA7OQ4u+H8ECdOaQDL4GduQ3LULSq9Q4iSEGbS3L6G24GXChtnmPr6n46M2PLlKpXvF7uE0lhH4yD+X69FpdM41gQwx5Y5U3NdwXFaxlqYFszyp7dlUE6BEBWqwDsiAH8Jk9TGKr/jfHt4fVmMc9zRyNRdGeV0x6aP//x7aV+8Po8a/9KK3UNG5KEpmIgzRT6NUttkBP9gRNUh3"),
        ("aid=1967&device_id=dev_bbbbbbbbbbbbbbbb&iid=222", 1700000001, 1315257197, "8oGWgilKQHD4eCdd0VB0vBSbTAkv/3xWE2YWJkxic35CgXkxrUlMTz05HJAak5b5Xx9yxohnoAAcEX//MI9t7XBBtnPwOTaJzkJgBLaYOOotfI7YuqhsEbE5BB363bhKz/Qw/+MI5gH6pgdAXfsRj68u7Qwu3gqCY1NYstqNZFFVrph7dWtXDBYM1aoVEyfkYD2haoaOr9D/gl1zdzAAzbW7we6lr9/zFApbuNsbr2dagdUrQc51QNN0HBOtIkpVBVunDwXM8qR271Ei+Pa4EgKy"),
        ("aid=1967&device_id=X&iid=333", 1234567890, 554000487, "8oEOCRTb0LQf+M+MsliYu4M9kBzAlzXvFgL/Ub198hyoBGxYfNXLAENmH+K/10JQ+Rbhm2zRxNtNv5wVd885xcb6C6F10zp/9jVeGHGz8plz8W3UXHHNrFKjJptjQElGDbyaVLSKt56+HfwO7ENYMfjVv/5PNi1upVciiHqyOPDDAtwi/fZkwBoU1kC7RolMOuedn4lCg/s0CjnNvxFT0QpF/K0yoW3Zpu30tkadIET7WbZ3+7KT3c1yAA6RKWI4mmw="),
        ("aid=1967&device_id=test_device_id&iid=456&version_name=6.5.1.32", 1700000000, 420072733, "8oHu8LnZm0OtJJIaSr1427D+yeH70h5aZTVjoSW7MfFi/hk1LhjTqsEEWYpwcHfK4/2SXuJxTtopRcPeHzVpeFpUD4B4yxEG7REejpCZ1OqeAaLsw/lMebwUjUHrUjnAZCKq0QyimnwdiTiYIsH3GfiK/xlPcFcARqwX7RkI1qnnWUgiJVDEacSm8yhBat6MvDVOa7+U2MgcLu7Q26pFzX8VX5F+ryP76ETs1nRGLmlhHkwyiKb6CETstvGQnJgocgZBNNvlHD2/P+4LWjFMvhNK"),
    ];

    #[test]
    fn protobuf_vectors_match_js() {
        let bean = ProtoBuf::new();
        let mut bean = bean;
        bean.put_varint(1, 1077940818)
            .put_varint(2, 2)
            .put_varint(3, 305419896)
            .put_utf8(4, "1967")
            .put_utf8(5, "test_device_id")
            .put_utf8(6, "1611921764")
            .put_utf8(7, "")
            .put_utf8(8, "")
            .put_varint(9, 0)
            .put_utf8(10, "")
            .put_utf8(11, "")
            .put_varint(12, 3400000000)
            .put_bytes(13, &[0x10, 0x6e, 0x34, 0xa2, 0xb8, 0xc7])
            .put_bytes(14, &[0xac, 0x50, 0x95, 0xfc, 0x67, 0x4e]);
        let mut inner = ProtoBuf::new();
        inner
            .put_varint(1, 1)
            .put_varint(2, 1)
            .put_varint(3, 1)
            .put_varint(7, 0xc792eccc);
        bean.put_protobuf(15, &inner)
            .put_utf8(16, "")
            .put_utf8(20, "none")
            .put_varint(21, 738);
        let mut inner23 = ProtoBuf::new();
        inner23
            .put_utf8(1, "NX551J")
            .put_varint(2, 8196)
            .put_varint(4, 0x80e0d800);
        bean.put_protobuf(23, &inner23).put_varint(25, 2);
        let hex: String = bean.to_buf().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "08d2a4808204100218f8acd191012204313936372a0e746573745f6465766963655f6964320a313631313932313736343a004200480052005a006080c49fd50c6a06106e34a2b8c77206ac5095fc674e7a0c08011001180138ccd9cbbc0c820100a201046e6f6e65a801e205ba01110a064e583535314a1084402080b0838708c80102");
        let mut neg = ProtoBuf::new();
        neg.put_varint(1, -1).put_varint_u64(2, 4294967301);
        let hex2: String = neg.to_buf().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex2, "08ffffffff0f1005");
    }

    #[test]
    fn simon_and_ladon_vectors_match_js() {
        let key = [
            1111111111111111111u64,
            2222222222222222222,
            3333333333333333333,
            4444444444444444444,
        ];
        assert_eq!(
            simon_encrypt(1234567890123456789, 9876543210987654321, key),
            (6071150433487837324, 2027321285990159935)
        );
        let expanded = simon_key_expansion(key);
        assert_eq!(
            &expanded[68..],
            &[
                13679004903447286117u64,
                6988159389011166349,
                12845848347567849394,
                14469362449063813004
            ]
        );
        assert_eq!(
            ladon_encrypt(1700000000, LICENSE_ID, 1967, [1, 2, 3, 4]),
            "AQIDBKM7Y7bWnOIUXmTybD6/MpGbuge4sBwUJsyHVivhtMsH"
        );
    }

    #[test]
    fn argus_hash_and_ciphertext_vectors_match_js() {
        let hex = |v: &[u8]| v.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(&argus_body_hash("")), "106e34a2b8c7");
        assert_eq!(hex(&argus_query_hash("")), "106e34a2b8c7");
        assert_eq!(
            hex(&argus_query_hash("aid=1967&device_id=123")),
            "925b8d86b20f"
        );
        assert_eq!(
            hex(&argus_body_hash("ac3ef48caa08fa3ed5e025da69edc645")),
            "5048b6e949d0"
        );
        for (query, ts, rand_field, want) in GOLDEN {
            let device = query_param(query, "device_id").unwrap_or_default();
            assert_eq!(
                argus_sign(query, "", ts, 1967, LICENSE_ID, &device, "", rand_field),
                want
            );
            assert_eq!(
                argus_sign(
                    query,
                    "",
                    ts,
                    1967,
                    LICENSE_ID,
                    &device,
                    "",
                    rand_field + 4294967296
                ),
                want
            );
            let headers = sign_player(query, None, ts, rand_field, [1, 2, 3, 4]);
            assert_eq!(
                headers.iter().find(|(k, _)| k == "x-argus").unwrap().1,
                want
            );
        }
    }

    #[test]
    fn sign_player_binds_query_body_time_and_omits_iid_from_field16() {
        let query = "aid=1967&device_id=test_device_id&iid=456&version_name=6.5.1.32";
        let empty = sign_player(query, None, 1700000000, 420072733, [1, 2, 3, 4]);
        let zero = sign_player(query, Some(&[]), 1700000000, 420072733, [1, 2, 3, 4]);
        assert_eq!(empty, zero);
        assert_eq!(
            empty.iter().find(|(k, _)| k == "x-argus").unwrap().1,
            GOLDEN[3].3
        );
        assert_eq!(
            empty.iter().find(|(k, _)| k == "x-ladon").unwrap().1,
            "AQIDBKM7Y7bWnOIUXmTybD6/MpGbuge4sBwUJsyHVivhtMsH"
        );
        assert_eq!(
            empty.iter().find(|(k, _)| k == "x-khronos").unwrap().1,
            "1700000000"
        );
        assert_eq!(
            empty
                .iter()
                .find(|(k, _)| k == "x-ss-req-ticket")
                .unwrap()
                .1,
            "1700000000000"
        );
        assert!(empty.iter().all(|(k, _)| k != "x-ss-stub"));
        let raw = sign_player(
            query,
            Some(b"{\"x\":1}"),
            1700000000,
            420072733,
            [1, 2, 3, 4],
        );
        assert_eq!(
            raw.iter().find(|(k, _)| k == "x-ss-stub").unwrap().1,
            "ac3ef48caa08fa3ed5e025da69edc645"
        );
        assert_ne!(
            raw.iter().find(|(k, _)| k == "x-argus").unwrap().1,
            empty.iter().find(|(k, _)| k == "x-argus").unwrap().1
        );
        assert_ne!(
            raw.iter().find(|(k, _)| k == "x-ss-stub").unwrap().1,
            sign_player(
                query,
                Some(b"{ \"x\":1}"),
                1700000000,
                420072733,
                [1, 2, 3, 4]
            )
            .iter()
            .find(|(k, _)| k == "x-ss-stub")
            .unwrap()
            .1
        );
        let later = sign_player(query, None, 1700000001, 420072733, [1, 2, 3, 4]);
        assert_ne!(later, empty);
        assert_eq!(query_param(query, "aid").as_deref(), Some("1967"));
    }
}
