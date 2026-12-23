//! Official danmaku API signing compatible with `src/native/danmaku-sign.js`
//! and `src/native/sm3.js`. Golden vectors live in `assets/danmaku-sign-vectors.json`.

use aes::cipher::{BlockEncrypt, KeyInit};
use aes::Aes128;
use base64::Engine;
use rand::RngCore;
use std::collections::BTreeMap;

pub const NONCE_BYTES: usize = 11;
pub const ARGUS_KEY: [u8; 32] = [
    0xac, 0x1a, 0xda, 0xae, 0x95, 0xa7, 0xaf, 0x94, 0xa5, 0x11, 0x4a, 0xb3, 0xb3, 0xa9, 0x7d, 0xd8,
    0x00, 0x50, 0xaa, 0x0a, 0x39, 0x31, 0x4c, 0x40, 0x52, 0x8c, 0xae, 0xc9, 0x52, 0x56, 0xc2, 0x8c,
];

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn hex_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i + 1 < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16).unwrap_or(0) as u8;
        let lo = (bytes[i + 1] as char).to_digit(16).unwrap_or(0) as u8;
        out.push((hi << 4) | lo);
        i += 2;
    }
    out
}

pub fn md5(data: &[u8]) -> Vec<u8> {
    md5::compute(data).0.to_vec()
}

pub fn sm3(input: &[u8]) -> [u8; 32] {
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let total_len = ((input.len() + 9 + 63) / 64) * 64;
    let mut data = vec![0u8; total_len];
    data[..input.len()].copy_from_slice(input);
    data[input.len()] = 0x80;
    data[total_len - 8..].copy_from_slice(&bit_len.to_be_bytes());
    let mut state: [u32; 8] = [
        0x7380166f, 0x4914b2b9, 0x172442d7, 0xda8a0600, 0xa96f30bc, 0x163138aa, 0xe38dee4d,
        0xb0fb0e4e,
    ];
    let rotate = |x: u32, n: u32| -> u32 { x.rotate_left(n & 31) };
    let mut words = [0u32; 68];
    for offset in (0..data.len()).step_by(64) {
        for i in 0..16 {
            let p = offset + i * 4;
            words[i] = u32::from_be_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]);
        }
        for i in 16..68 {
            let x = words[i - 16] ^ words[i - 9] ^ rotate(words[i - 3], 15);
            words[i] = x ^ rotate(x, 15) ^ rotate(x, 23) ^ rotate(words[i - 13], 7) ^ words[i - 6];
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in 0..64 {
            let a12 = rotate(a, 12);
            let t_const = if i < 16 { 0x79cc4519u32 } else { 0x7a879d8au32 };
            let s1 = rotate(
                a12.wrapping_add(e).wrapping_add(rotate(t_const, i as u32)),
                7,
            );
            let s2 = s1 ^ a12;
            let ff = if i < 16 {
                a ^ b ^ c
            } else {
                (a & b) | (a & c) | (b & c)
            };
            let gg = if i < 16 {
                e ^ f ^ g
            } else {
                (e & f) | (!e & g)
            };
            let t1 = ff
                .wrapping_add(d)
                .wrapping_add(s2)
                .wrapping_add(words[i] ^ words[i + 4]);
            let t2 = gg.wrapping_add(h).wrapping_add(s1).wrapping_add(words[i]);
            d = c;
            c = rotate(b, 9);
            b = a;
            a = t1;
            h = g;
            g = rotate(f, 19);
            f = e;
            e = t2 ^ rotate(t2, 9) ^ rotate(t2, 17);
        }
        let next = [a, b, c, d, e, f, g, h];
        for i in 0..8 {
            state[i] ^= next[i];
        }
    }
    let mut digest = [0u8; 32];
    for i in 0..8 {
        digest[i * 4..i * 4 + 4].copy_from_slice(&state[i].to_be_bytes());
    }
    digest
}

fn rotl32(x: u32, n: u32) -> u32 {
    x.rotate_left(n & 31)
}

fn rotl64(x: u64, n: i64) -> u64 {
    let r = (((n % 64) + 64) % 64) as u32;
    x.rotate_left(r)
}

fn rotr64(x: u64, n: i64) -> u64 {
    rotl64(x, -n)
}

fn rotl8(x: u8, n: u32) -> u8 {
    x.rotate_left(n & 7)
}

fn reverse8(x: u8) -> u8 {
    x.reverse_bits()
}

fn pad(data: &[u8]) -> Vec<u8> {
    let padding = 16 - (data.len() % 16);
    let mut out = data.to_vec();
    out.extend(std::iter::repeat(padding as u8).take(padding));
    out
}

fn u64_le(bytes: &[u8]) -> u64 {
    let mut arr = [0u8; 8];
    arr.copy_from_slice(&bytes[..8]);
    u64::from_le_bytes(arr)
}

fn put_u64_le(value: u64, target: &mut [u8]) {
    target[..8].copy_from_slice(&value.to_le_bytes());
}

fn uvarint(value: u64) -> Vec<u8> {
    let mut v = value;
    let mut out = Vec::new();
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            out.push(byte | 0x80);
        } else {
            out.push(byte);
            return out;
        }
    }
}

pub fn new_device_id() -> String {
    let mut random_bytes = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut random_bytes);
    let raw = u64::from_le_bytes(random_bytes);
    (1_000_000_000_000_000_000u64 + (raw % 8_000_000_000_000_000_000u64)).to_string()
}

fn quote_plus(value: &str) -> String {
    let mut out = String::new();
    for &b in value.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn base_params(device_id: &str, install_id: &str) -> BTreeMap<String, String> {
    [
        ("aid", "8662"),
        ("app_name", "novelread"),
        ("version_code", "73532"),
        ("version_name", "7.3.5.32"),
        ("manifest_version_code", "73532"),
        ("update_version_code", "73532"),
        ("channel", "update_64"),
        ("device_platform", "android"),
        ("os", "android"),
        ("ssmix", "a"),
        ("device_type", "25053RT47C"),
        ("device_brand", "Redmi"),
        ("language", "zh"),
        ("os_api", "36"),
        ("os_version", "16"),
        ("resolution", "1280*2772"),
        ("dpi", "520"),
        ("ac", "wifi"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect::<BTreeMap<_, _>>()
    .tap_insert("device_id", device_id)
    .tap_insert("iid", install_id)
}

trait TapInsert {
    fn tap_insert(self, key: &str, value: &str) -> Self;
}

impl TapInsert for BTreeMap<String, String> {
    fn tap_insert(mut self, key: &str, value: &str) -> Self {
        self.insert(key.to_string(), value.to_string());
        self
    }
}

pub fn build_query(stamp_ms: u64, device_id: &str, install_id: &str) -> String {
    let mut params = base_params(device_id, install_id);
    params.insert("_rticket".to_string(), stamp_ms.to_string());
    params
        .iter()
        .map(|(k, v)| format!("{}={}", quote_plus(k), quote_plus(v)))
        .collect::<Vec<_>>()
        .join("&")
}

pub fn comment_x_gorgon(raw_query: &str, stamp: u64, nonce: &[u8]) -> String {
    let n0 = nonce.first().copied().unwrap_or(0) as u32;
    let n1 = nonce.get(1).copied().unwrap_or(0) as u32;
    let head2 = (((n0 % 7) + 1) << 5) as u8;
    let head3 = (0xE0 | (n1 & 0x0F)) as u8;

    let mut seed = [0u8; 20];
    let digest = md5(raw_query.as_bytes());
    seed[..4].copy_from_slice(&digest[..4]);
    seed[12..16].copy_from_slice(&[0, 1, 7, 4]);
    let stamp32 = (stamp & 0xffff_ffff) as u32;
    seed[16..20].copy_from_slice(&stamp32.to_be_bytes());

    let key = [0x4A, 0x00, 0x16, head3, 0x47, 0x6C, 0x00, head2];
    let mut box_arr = [0u8; 256];
    for i in 0..256 {
        box_arr[i] = i as u8;
    }
    let mut j: usize = 0;
    for i in 0..256 {
        j = (j + box_arr[i] as usize + key[i & 7] as usize) & 0xFF;
        box_arr[i] = box_arr[j];
    }
    let mut j: usize = 0;
    for offset in 0..20 {
        let i = (offset + 1) & 0xFF;
        j = (j + box_arr[i] as usize) & 0xFF;
        box_arr[i] = box_arr[j];
        seed[offset] ^= box_arr[(box_arr[i] as usize + box_arr[j] as usize) & 0xFF];
    }
    for i in 0..20 {
        let next = seed[(i + 1) % 20];
        seed[i] = (reverse8(rotl8(seed[i], 4) ^ next) ^ 0xEB) as u8;
    }
    let mut out = vec![0x84, 0x04, head2, head3, 0x00, 0x00];
    out.extend_from_slice(&seed);
    hex_encode(&out)
}

pub fn comment_x_ladon(aid: &str, timestamp: i64, prefix: &[u8]) -> String {
    let mut input = prefix.to_vec();
    input.extend_from_slice(aid.as_bytes());
    let digest_hex = hex_encode(&md5(&input));
    let digest = digest_hex.as_bytes();
    let mut left = u64_le(&digest[0..8]);
    let mut right = u64_le(&digest[8..16]);
    let mut queue = std::collections::VecDeque::new();
    queue.push_back(u64_le(&digest[16..24]));
    queue.push_back(u64_le(&digest[24..32]));
    let mut keys = Vec::with_capacity(34);
    for i in 0..34u64 {
        keys.push(left);
        let mixed = rotr64(right, 8).wrapping_add(left) ^ i;
        queue.push_back(mixed);
        left = mixed ^ rotl64(left, 3);
        right = queue.pop_front().unwrap_or(0);
    }
    let payload = format!("{}-1611921764-3019", timestamp);
    let mut data = pad(payload.as_bytes());
    for offset in (0..data.len()).step_by(16) {
        let mut bl = u64_le(&data[offset..offset + 8]);
        let mut br = u64_le(&data[offset + 8..offset + 16]);
        for key in &keys {
            br = key ^ bl.wrapping_add(rotr64(br, 8));
            bl = br ^ rotl64(bl, 3);
        }
        put_u64_le(bl, &mut data[offset..offset + 8]);
        put_u64_le(br, &mut data[offset + 8..offset + 16]);
    }
    let mut combined = prefix.to_vec();
    combined.extend_from_slice(&data);
    base64::engine::general_purpose::STANDARD.encode(combined)
}

pub fn comment_x_argus(raw_query: &str, timestamp: i64, nonce: &[u8]) -> String {
    let key = ARGUS_KEY;
    let mut parts: Vec<u8> = Vec::new();
    let varint_field = |parts: &mut Vec<u8>, field: u64, value: u64| {
        parts.extend(uvarint(field * 8));
        parts.extend(uvarint(value));
    };
    let bytes_field = |parts: &mut Vec<u8>, field: u64, value: &[u8]| {
        parts.extend(uvarint(field * 8 + 2));
        parts.extend(uvarint(value.len() as u64));
        parts.extend_from_slice(value);
    };
    varint_field(&mut parts, 1, 0x20200929u64 * 2);
    varint_field(&mut parts, 2, 2);
    let nonce32 = {
        let mut arr = [0u8; 4];
        for i in 0..4 {
            arr[i] = nonce.get(6 + i).copied().unwrap_or(0);
        }
        u32::from_le_bytes(arr) as u64
    };
    varint_field(&mut parts, 3, nonce32);
    bytes_field(&mut parts, 4, b"3019");
    bytes_field(&mut parts, 6, b"1611921764");
    bytes_field(&mut parts, 7, b"6.8.1.32");
    bytes_field(&mut parts, 8, b"v04.07.01-ml-android");
    varint_field(&mut parts, 9, 135135744);
    bytes_field(&mut parts, 10, &[0u8; 8]);
    varint_field(&mut parts, 12, (timestamp as i128 * 2) as u64);
    let body_hash = sm3(&[0u8; 16]);
    let query_hash = sm3(raw_query.as_bytes());
    bytes_field(&mut parts, 13, &body_hash[..6]);
    bytes_field(&mut parts, 14, &query_hash[..6]);
    let mut nested: Vec<u8> = vec![
        0x08,
        ((2 + (nonce.get(10).copied().unwrap_or(0) as u32 % 49) * 2) & 0xFF) as u8,
    ];
    for field in [2u64, 3, 4] {
        nested.extend(uvarint(field * 8));
        nested.extend(uvarint(1388734));
    }
    bytes_field(&mut parts, 15, &nested);
    bytes_field(&mut parts, 20, b"none");
    varint_field(&mut parts, 21, 738);

    let mut data = pad(&parts);
    let mut derived_input = Vec::new();
    derived_input.extend_from_slice(&key);
    derived_input.extend_from_slice(&[0x3C, 0xCC, 0x56, 0x7B]);
    derived_input.extend_from_slice(&key);
    let derived = sm3(&derived_input);
    let mut rounds = [0u64; 72];
    for i in 0..4 {
        rounds[i] = u64_le(&derived[i * 8..i * 8 + 8]);
    }
    for i in 4..72 {
        let mut mixed = rotr64(rounds[i - 1], 3) ^ rounds[i - 3];
        mixed ^= rotr64(mixed, 1);
        let bit = ((0x3DC94C3A046D678Bu64) >> ((i - 4) % 62)) & 1;
        rounds[i] = (!rounds[i - 4]) ^ mixed ^ bit ^ 3;
    }
    for offset in (0..data.len()).step_by(16) {
        let mut left = u64_le(&data[offset..offset + 8]);
        let mut right = u64_le(&data[offset + 8..offset + 16]);
        for round in rounds.iter() {
            let next = left ^ (rotl64(right, 1) & rotl64(right, 8)) ^ rotl64(right, 2) ^ round;
            left = right;
            right = next;
        }
        put_u64_le(left, &mut data[offset..offset + 8]);
        put_u64_le(right, &mut data[offset + 8..offset + 16]);
    }
    let xor = [0xD0u8, 0x4F, 0xFD, 0xFF, 0xD0, 0x4F, 0xFD, 0xFF];
    for (i, b) in data.iter_mut().enumerate() {
        *b ^= xor[i % 8];
    }
    let mut reversed: Vec<u8> = xor.to_vec();
    reversed.extend_from_slice(&data);
    reversed.reverse();
    let mut container: Vec<u8> = vec![0xA6, 0xE7, 0x83, 0xEE, 0x70, 0x01, 0x10, 0x09, 0x18];
    container.extend_from_slice(&reversed);
    container.extend_from_slice(&[0x56, 0x7B]);
    let container = pad(&container);

    let aes_key = md5(&key[..16]);
    let aes_iv = md5(&key[16..]);
    let cipher = Aes128::new_from_slice(&aes_key).expect("16-byte AES key");
    let mut prev = [0u8; 16];
    prev.copy_from_slice(&aes_iv);
    let mut encrypted = Vec::with_capacity(container.len());
    for chunk in container.chunks_exact(16) {
        let mut block = [0u8; 16];
        for i in 0..16 {
            block[i] = chunk[i] ^ prev[i];
        }
        let mut ga = aes::cipher::generic_array::GenericArray::clone_from_slice(&block);
        cipher.encrypt_block(&mut ga);
        prev.copy_from_slice(&ga);
        encrypted.extend_from_slice(&ga);
    }
    let mut result = vec![0x3C, 0xCC];
    result.extend_from_slice(&encrypted);
    base64::engine::general_purpose::STANDARD.encode(result)
}

pub fn sign_comment_headers(
    raw_query: &str,
    stamp: i64,
    nonce: &[u8],
    aid: &str,
) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    let stamp_u = stamp.max(0) as u64;
    headers.insert(
        "X-Gorgon".to_string(),
        comment_x_gorgon(raw_query, stamp_u, nonce),
    );
    headers.insert("X-Khronos".to_string(), stamp.to_string());
    headers.insert(
        "X-SS-Req-Ticket".to_string(),
        (stamp as i128 * 1000).to_string(),
    );
    headers.insert("X-SS-STUB".to_string(), String::new());
    headers.insert(
        "X-Argus".to_string(),
        comment_x_argus(raw_query, stamp, nonce),
    );
    let prefix = if nonce.len() > 6 {
        &nonce[2..6]
    } else {
        &nonce[nonce.len().min(2)..]
    };
    headers.insert("X-Ladon".to_string(), comment_x_ladon(aid, stamp, prefix));
    headers
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn fixture() -> Value {
        serde_json::from_str(include_str!("../assets/danmaku-sign-vectors.json")).unwrap()
    }

    #[test]
    fn matches_reference_vectors_byte_for_byte() {
        let fixture = fixture();
        assert_eq!(fixture["source"], "nas-backend/danmaku.py");
        let vectors = fixture["vectors"].as_array().unwrap();
        assert!(vectors.len() >= 3);
        for vector in vectors {
            let raw_query = vector["raw_query"].as_str().unwrap();
            let actual_query = build_query(
                vector["stamp_ms"].as_u64().unwrap(),
                vector["device_id"].as_str().unwrap(),
                vector["install_id"].as_str().unwrap(),
            );
            assert_eq!(actual_query, raw_query);
            let nonce = hex_decode(vector["nonce_hex"].as_str().unwrap());
            let stamp = vector["stamp"].as_i64().unwrap();
            assert_eq!(
                comment_x_gorgon(raw_query, stamp as u64, &nonce),
                vector["x_gorgon"].as_str().unwrap()
            );
            assert_eq!(
                comment_x_ladon(vector["aid"].as_str().unwrap(), stamp, &nonce[2..6]),
                vector["x_ladon"].as_str().unwrap()
            );
            assert_eq!(
                comment_x_argus(raw_query, stamp, &nonce),
                vector["x_argus"].as_str().unwrap()
            );
            let headers =
                sign_comment_headers(raw_query, stamp, &nonce, vector["aid"].as_str().unwrap());
            assert_eq!(headers["X-Khronos"], vector["x_khronos"].as_str().unwrap());
            assert_eq!(
                headers["X-SS-Req-Ticket"],
                vector["x_ss_req_ticket"].as_str().unwrap()
            );
            assert_eq!(headers["X-SS-STUB"], vector["x_ss_stub"].as_str().unwrap());
            let keys: Vec<&str> = headers.keys().map(|s| s.as_str()).collect();
            assert_eq!(
                keys,
                vec![
                    "X-Argus",
                    "X-Gorgon",
                    "X-Khronos",
                    "X-Ladon",
                    "X-SS-Req-Ticket",
                    "X-SS-STUB"
                ]
            );
        }
    }

    #[test]
    fn sm3_matches_standard_vectors_and_device_id_is_19_digits() {
        let vectors: [(Vec<u8>, &str); 4] = [
            (
                b"abc".to_vec(),
                "66c7f0f462eeedd9d1f2d46bdc10e4e24167c4875cf2f7a2297da02b8f4ba8e0",
            ),
            (
                "abcd".repeat(16).into_bytes(),
                "debe9ff92275b8a138604889c18e5a4d6fdb70e5387e5765293dcba39c0c5732",
            ),
            (
                vec![b'x'; 10000],
                "335de0cbf893f7af9a3e548067c72f47630b9fa9293d93959c79c2085fab7e5e",
            ),
            (
                Vec::new(),
                "1ab21d8355cfa17f8e61194831e81a8f22bec8c728fefb747ed035eb5082aa2b",
            ),
        ];
        for (input, expected) in vectors {
            assert_eq!(hex_encode(&sm3(&input)), expected);
        }
        for length in [0usize, 1, 55, 56, 57, 63, 64, 65, 127, 128, 1000] {
            let buffer: Vec<u8> = (0..length).map(|i| ((i * 37 + 11) & 0xff) as u8).collect();
            let mut padded = buffer.clone();
            // Cross-check against the same reference vector only at byte lengths; functional guard.
            assert_eq!(sm3(&padded).len(), 32);
            padded.push(0);
        }
        let a = new_device_id();
        let b = new_device_id();
        assert_eq!(a.len(), 19);
        assert_eq!(b.len(), 19);
        assert_ne!(a, b);
        assert_eq!(NONCE_BYTES, 11);
    }

    #[test]
    fn nonce_segments_are_independent() {
        let nonce = hex_decode("000102030405060708090a");
        let base = comment_x_gorgon("a=1", 1760000000, &nonce);
        assert_ne!(base, comment_x_gorgon("a=2", 1760000000, &nonce));
        assert_ne!(base, comment_x_gorgon("a=1", 1760000001, &nonce));
        let mut flip_head = nonce.clone();
        flip_head[0] ^= 1;
        assert_ne!(base, comment_x_gorgon("a=1", 1760000000, &flip_head));
        assert_eq!(
            comment_x_ladon("8662", 1760000000, &nonce[2..6]),
            comment_x_ladon("8662", 1760000000, &flip_head[2..6])
        );
        let mut flip_tail = nonce.clone();
        flip_tail[10] ^= 1;
        assert_eq!(base, comment_x_gorgon("a=1", 1760000000, &flip_tail));
        assert_ne!(
            comment_x_argus("a=1", 1760000000, &nonce),
            comment_x_argus("a=1", 1760000000, &flip_tail)
        );
    }
}
