//! Pure-Rust port of the modular Douyin/Hongguo web request signing algorithm
//! (`a_bogus`) used by the official `hongguoduanju.com` search SDK.
//!
//! Algorithm behavior matches `abogus` 2.1.1 with injectable time/counter/rng;
//! the signing input is the URL query string (excluding `a_bogus`) plus body.

const ALPHABET_ABOGUS: &[u8; 64] =
    b"Dkdpgh2ZmsQB80/MfvV36XI1R45-WUAlEixNLwoqYTOPuzKFjJnry79HbGcaStCe";
const ALPHABET_PROBE: &[u8; 64] =
    b"ckdp1h4ZKsUB80/Mfvw36XIgR25+WQAlEi7NLboqYTOPuzmFjJnryx9HVGDaStCe";
const RC4_KEY: [u8; 1] = [211];
const PROBE_KEY: [u8; 2] = [3, 82];
const SUFFIX: &str = "dhzx";
const VERSION_STRING: &str = "1.0.1.19-fix.01";
const VERSION_EPOCH_MS: i64 = 1_721_836_800_000;

// field offsets in the 88-byte state
const FIELD_MARKER: usize = 24;
const FIELD_INK: usize = 22;
const FIELD_TIME_BUCKET: usize = 26;
const FIELD_COUNTER_BUCKET: usize = 27;
const FIELD_ELAPSED: usize = 28;
const FIELD_NOW: usize = 29;
const FIELD_PROBE: usize = 35;
const FIELD_RANDOM_FLAGS: usize = 38;
const FIELD_RANDOM_VALUES: usize = 40;
const FIELD_TRACK: usize = 44;
const FIELD_PARAMS_HASH: usize = 48;
const FIELD_PARAMS_SCAN_START: usize = 50;
const FIELD_PARAMS_SCAN_RESULT: usize = 51;
const FIELD_BODY_HASH: usize = 52;
const FIELD_BODY_SCAN_START: usize = 54;
const FIELD_BODY_SCAN_RESULT: usize = 55;
const FIELD_PROBE_HASH: usize = 56;
const FIELD_PROBE_SCAN_START: usize = 58;
const FIELD_PROBE_SCAN_RESULT: usize = 59;
const FIELD_INK_BYTES: usize = 60;
const FIELD_TAMPERED: usize = 66;
const FIELD_PAGE_ID: usize = 67;
const FIELD_AID: usize = 71;
const FIELD_FINGERPRINT_LENGTH: usize = 79;
const FIELD_MARKER_LENGTH: usize = 84;

const PLAIN_ORDER: [usize; 50] = [
    34, 44, 56, 61, 73, 29, 70, 45, 35, 49, 38, 66, 51, 68, 28, 48, 64, 47, 30, 71, 26, 55, 31, 69,
    59, 40, 62, 63, 27, 72, 41, 74, 57, 52, 42, 39, 33, 67, 53, 43, 65, 46, 36, 24, 60, 32, 79, 80,
    84, 85,
];
const CHECKSUM_ORDER: [usize; 50] = [
    24, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49,
    51, 52, 53, 55, 56, 57, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 79, 80,
    84, 85,
];

#[derive(Clone, Debug)]
pub struct ABogusEnv {
    pub aid: u32,
    pub page_id: u32,
    pub user_agent: String,
    pub platform: String,
    pub screen_width: u32,
    pub screen_height: u32,
    pub avail_width: u32,
    pub avail_height: u32,
    pub viewport_inner_width: u32,
    pub viewport_inner_height: u32,
    pub viewport_outer_width: u32,
    pub viewport_outer_height: u32,
    pub probe: u32,
    pub track: u32,
    pub random: [u8; 5],
    pub permission_own: &'static str,
    pub permission_proto: &'static str,
    pub permission_sealed: bool,
    pub tampered: bool,
    pub browser: &'static str,
}

impl ABogusEnv {
    /// Defaults matching the Hongguo site SDK (`aid=8662, pageId=48688`).
    pub fn hongguo(user_agent: &str) -> Self {
        Self {
            aid: 8662,
            page_id: 48688,
            user_agent: user_agent.to_string(),
            platform: "Win32".into(),
            screen_width: 1440,
            screen_height: 900,
            avail_width: 1440,
            avail_height: 900,
            viewport_inner_width: 800,
            viewport_inner_height: 600,
            viewport_outer_width: 1200,
            viewport_outer_height: 856,
            probe: 37,
            track: 14,
            random: [0, 0, 0, 0, 1],
            permission_own: "granted",
            permission_proto: "grnated",
            permission_sealed: true,
            tampered: true,
            browser: "Chrome",
        }
    }
}

pub fn random_ms_token() -> String {
    use base64::Engine;
    use rand::RngCore;
    let mut bytes = [0u8; 132];
    rand::thread_rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn browser_offset(browser: &str) -> u32 {
    match browser {
        "Chrome" => 0,
        "Firefox" => 40,
        "Safari" => 81,
        "Edge" => 125,
        "Huawei" => 170,
        _ => 210,
    }
}

fn rc4_douyin(input: &[u8], key: &[u8]) -> Vec<u8> {
    let t = key.len().min(256).max(1);
    let mut table: [u8; 256] = [0; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        *slot = 255u8.wrapping_sub(i as u8);
    }
    let mut o: u32 = 0;
    for s in 0..256usize {
        let c = table[s] as u32;
        o = (o.wrapping_mul(c + 1).wrapping_add(key[s % t] as u32)) & 255;
        let u = table[o as usize];
        table[s] = u;
        table[o as usize] = c as u8;
    }
    let mut out = Vec::with_capacity(input.len());
    let mut i: u32 = 0;
    let mut o: u32 = 0;
    for &byte in input {
        i = (i + 1) & 255;
        o = (o + table[i as usize] as u32) & 255;
        let c = table[i as usize];
        let u = table[o as usize];
        table[i as usize] = u;
        table[o as usize] = c;
        out.push(byte ^ table[((c as usize) + (u as usize)) & 255]);
    }
    out
}

fn custom_base64_encode(data: &[u8], alphabet: &[u8; 64]) -> String {
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4 + 4);
    let mut i = 0;
    while i + 3 <= data.len() {
        let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8) | data[i + 2] as u32;
        out.push(alphabet[((n >> 18) & 63) as usize] as char);
        out.push(alphabet[((n >> 12) & 63) as usize] as char);
        out.push(alphabet[((n >> 6) & 63) as usize] as char);
        out.push(alphabet[(n & 63) as usize] as char);
        i += 3;
    }
    match data.len() - i {
        1 => {
            let n = (data[i] as u32) << 16;
            out.push(alphabet[((n >> 18) & 63) as usize] as char);
            out.push(alphabet[((n >> 12) & 63) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8);
            out.push(alphabet[((n >> 18) & 63) as usize] as char);
            out.push(alphabet[((n >> 12) & 63) as usize] as char);
            out.push(alphabet[((n >> 6) & 63) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

fn transform_plain(plain: &[u8], rng: &mut dyn FnMut() -> f64) -> Vec<u8> {
    let mut out = vec![0u8; ((plain.len() + 2) / 3) * 4];
    let mut r = 0usize;
    let mut o = 0usize;
    while o + 2 < plain.len() {
        let a = ((rng() * 1000.0) as i64 & 255) as u8;
        let i = plain[o];
        let s = plain[o + 1];
        let c = plain[o + 2];
        out[r] = (a & 145) | (i & 110);
        out[r + 1] = (a & 66) | (s & 189);
        out[r + 2] = (a & 44) | (c & 211);
        out[r + 3] = (i & 145) | (s & 66) | (c & 44);
        r += 4;
        o += 3;
    }
    if o < plain.len() {
        out[r] = plain[o];
        r += 1;
        if o + 1 < plain.len() {
            out[r] = plain[o + 1];
            r += 1;
        }
    }
    out.truncate(r);
    out
}

fn env_browser_low(env: &ABogusEnv, rng: &mut dyn FnMut() -> f64) -> u8 {
    (((rng() * 40.0) as i64) + browser_offset(env.browser) as i64) as u8
}

fn env_browser_high(env: &ABogusEnv, rng: &mut dyn FnMut() -> f64) -> u8 {
    if env.random[4] & 64 != 0 {
        let r = (rng() * 109.0) as i64;
        (r + 110 + r % 2) as u8
    } else {
        let t = (rng() * 240.0) as i64;
        if t > 109 {
            (t + t % 2 + 1) as u8
        } else {
            t as u8
        }
    }
}

fn env_permission_byte(env: &ABogusEnv, rng: &mut dyn FnMut() -> f64) -> u8 {
    let mut t = ((rng() * 255.0) as i64 as u8) & 77;
    if !env.permission_own.is_empty() {
        if env.permission_own == "granted" {
            t |= 2;
        }
        if env.permission_sealed {
            t |= 16;
        }
    }
    if !env.permission_proto.is_empty() {
        if env.permission_proto == "grnated" {
            t |= 32;
        }
        if env.permission_sealed {
            t |= 128;
        }
    }
    t
}

fn g_mask(bytes: [u8; 2], mode: u32, env: &ABogusEnv, rng: &mut dyn FnMut() -> f64) -> [u8; 4] {
    let o = (rng() * 65535.0) as i64 as u32;
    let mut a = (o & 255) as u8;
    let mut i = ((o >> 8) & 255) as u8;
    if mode == 1 {
        i = env_browser_low(env, rng);
    }
    if mode == 2 {
        a = env_browser_high(env, rng);
        i = env_permission_byte(env, rng);
    }
    [
        (a & 170) | (bytes[0] & 85),
        (a & 85) | (bytes[0] & 170),
        (i & 170) | (bytes[1] & 85),
        (i & 85) | (bytes[1] & 170),
    ]
}

fn version_block(env: &ABogusEnv, rng: &mut dyn FnMut() -> f64) -> Vec<u8> {
    let parts: Vec<i64> = VERSION_STRING
        .split('.')
        .map(|part| part.parse::<f64>().ok().map(|v| v as i64).unwrap_or(0))
        .collect();
    let first = g_mask([parts[0] as u8, parts[1] as u8], 0, env, rng);
    let second = g_mask([parts[2] as u8, parts[3] as u8], 2, env, rng);
    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&first);
    out.extend_from_slice(&second);
    out
}

fn write_le(array: &mut [u8], offset: usize, value: i64, count: usize) {
    for i in 0..count {
        array[offset + i] = ((value >> (8 * i)) & 255) as u8;
    }
}

fn scan_byte(bytes: &[u8], start: usize, target: u8, fallback: u8, flag: u8, mask: u8) -> u8 {
    let mut i = start;
    let mut s = bytes.get(i).copied().unwrap_or(fallback);
    while s == target {
        i += 1;
        s = bytes.get(i).copied().unwrap_or(fallback);
    }
    if flag & mask != 0 {
        target
    } else {
        s
    }
}

fn encode_utf16_bytes(value: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len() * 2);
    for unit in value.encode_utf16() {
        if unit & 0xFF00 != 0 {
            out.push((unit >> 8) as u8);
            out.push((unit & 255) as u8);
        } else {
            out.push(unit as u8);
        }
    }
    out
}

fn counter_bucket(counter: i64) -> u8 {
    if counter > 10_745 {
        3
    } else if counter > 1_283 {
        4
    } else if counter > 139 {
        5
    } else {
        6
    }
}

fn probe_encoded(env: &ABogusEnv, user_agent: &str, probe: u32) -> String {
    let ua = user_agent.as_bytes();
    let key = [
        ((probe >> 8) & 255) as u8,
        (probe & 255) as u8,
        (env.track & 255) as u8,
    ];
    let encrypted = rc4_douyin(ua, &key);
    custom_base64_encode(&encrypted, ALPHABET_PROBE)
}

fn fingerprint_string(env: &ABogusEnv) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}",
        env.viewport_inner_width,
        env.viewport_inner_height,
        env.viewport_outer_width,
        env.viewport_outer_height,
        env.avail_width,
        env.avail_height,
        env.screen_width,
        env.screen_height,
        env.platform
    )
}

fn sm3_bytes(data: &[u8]) -> Vec<u8> {
    crate::ohg_sign::sm3_sum(data).to_vec()
}

fn double_hash_with_suffix(value: &str) -> Vec<u8> {
    let mut first = String::from(value);
    first.push_str(SUFFIX);
    let inner = sm3_bytes(first.as_bytes());
    sm3_bytes(&inner)
}

fn build_state(
    env: &ABogusEnv,
    query: &str,
    body: &str,
    now_ms: i64,
    init_at: i64,
    counter: i64,
    rng: &mut dyn FnMut() -> f64,
) -> (Vec<u8>, Vec<u8>) {
    let params = double_hash_with_suffix(query);
    let body_bytes = double_hash_with_suffix(body);
    let probe_base64 = probe_encoded(env, env.user_agent.trim(), env.probe);
    let probe = sm3_bytes(probe_base64.as_bytes());

    let mut state = vec![0u8; 88];
    state[FIELD_MARKER] = 41;
    let time_bucket =
        ((now_ms - VERSION_EPOCH_MS) as f64 / 1000.0 / 60.0 / 60.0 / 24.0 / 14.0) as i64;
    state[FIELD_TIME_BUCKET] = time_bucket as u8;
    let ink = if init_at > 0 { init_at - 1 } else { 1000 };
    state[FIELD_INK] = ink as u8;
    state[FIELD_COUNTER_BUCKET] = counter_bucket(counter);
    state[FIELD_ELAPSED] = if init_at > 0 {
        ((now_ms - init_at + 3) & 255) as u8
    } else {
        2
    };
    write_le(&mut state, FIELD_NOW, now_ms, 6);
    write_le(&mut state, FIELD_PROBE, env.probe as i64, 2);
    let random = env.random;
    write_le(&mut state, FIELD_RANDOM_FLAGS, random[4] as i64, 2);
    state[FIELD_RANDOM_VALUES] = random[0];
    state[FIELD_RANDOM_VALUES + 1] = random[1];
    state[FIELD_RANDOM_VALUES + 2] = random[2];
    state[FIELD_RANDOM_VALUES + 3] = random[3];
    write_le(&mut state, FIELD_TRACK, env.track as i64, 4);
    state[FIELD_TAMPERED] = if env.tampered { 3 } else { 12 };
    state[FIELD_PARAMS_HASH] = params.get(9).copied().unwrap_or(0);
    state[FIELD_PARAMS_HASH + 1] = params.get(18).copied().unwrap_or(0);
    state[FIELD_PARAMS_SCAN_START] = 3;
    state[FIELD_PARAMS_SCAN_RESULT] = scan_byte(&params, 3, 11, 12, random[4], 2);
    state[FIELD_BODY_HASH] = body_bytes.get(10).copied().unwrap_or(0);
    state[FIELD_BODY_HASH + 1] = body_bytes.get(19).copied().unwrap_or(0);
    state[FIELD_BODY_SCAN_START] = 4;
    state[FIELD_BODY_SCAN_RESULT] = scan_byte(&body_bytes, 4, 8, 9, random[4], 4);
    state[FIELD_PROBE_HASH] = probe.get(11).copied().unwrap_or(0);
    state[FIELD_PROBE_HASH + 1] = probe.get(21).copied().unwrap_or(0);
    state[FIELD_PROBE_SCAN_START] = 5;
    state[FIELD_PROBE_SCAN_RESULT] = scan_byte(&probe, 5, 12, 13, random[4], 8);
    write_le(&mut state, FIELD_INK_BYTES, ink, 6);
    write_le(&mut state, FIELD_PAGE_ID, env.page_id as i64, 4);
    write_le(&mut state, FIELD_AID, env.aid as i64, 4);

    let mut fingerprint = encode_utf16_bytes(&fingerprint_string(env));
    let mut marker = encode_utf16_bytes(&format!("{},", (now_ms + 3) & 255));
    write_le(
        &mut state,
        FIELD_FINGERPRINT_LENGTH,
        fingerprint.len() as i64,
        2,
    );
    write_le(&mut state, FIELD_MARKER_LENGTH, marker.len() as i64, 2);

    let version = version_block(env, rng);
    let mut checksum: u8 = 0;
    for b in version
        .iter()
        .chain(CHECKSUM_ORDER.iter().map(|idx| &state[*idx]))
    {
        checksum ^= *b;
    }
    let mut plain = Vec::with_capacity(PLAIN_ORDER.len() + fingerprint.len() + marker.len() + 1);
    for idx in PLAIN_ORDER {
        plain.push(state[idx]);
    }
    plain.append(&mut fingerprint);
    plain.append(&mut marker);
    plain.push(checksum);
    (plain, version)
}

/// Compute the `a_bogus` query parameter value for `query` (without `a_bogus`)
/// and request body. `now_ms` and `init_at_ms` are Unix milliseconds; a zero
/// `init_at_ms` uses `now_ms`. `counter` is the per-session call number.
pub fn abogus_with(
    query: &str,
    body: &str,
    env: &ABogusEnv,
    now_ms: i64,
    init_at_ms: i64,
    counter: i64,
    rng: &mut dyn FnMut() -> f64,
) -> String {
    let init_at = if init_at_ms > 0 { init_at_ms } else { now_ms };
    let (plain, version) = build_state(env, query, body, now_ms, init_at, counter, rng);
    let prefix = g_mask(PROBE_KEY, 1, env, rng);
    let transformed = transform_plain(&plain, rng);
    let mut combined = version.clone();
    combined.extend_from_slice(&transformed);
    let encrypted = rc4_douyin(&combined, &RC4_KEY);
    let mut out = Vec::with_capacity(prefix.len() + encrypted.len());
    out.extend_from_slice(&prefix);
    out.extend_from_slice(&encrypted);
    custom_base64_encode(&out, ALPHABET_ABOGUS)
}

pub fn abogus(query: &str, body: &str, env: &ABogusEnv) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    abogus_with(query, body, env, now, now, 1, &mut || rand::random::<f64>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed_env() -> ABogusEnv {
        ABogusEnv::hongguo("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36")
    }

    #[test]
    fn matches_reference_vectors_with_injected_time_and_rng() {
        let env = fixed_env();
        let mut rng = || 0.5;
        let now = 1_700_000_000_000i64;
        let first = abogus_with(
            "aid=8662&query=%E7%94%9C%E5%AE%A0&page=1&msToken=abc",
            "",
            &env,
            now,
            now - 5,
            1,
            &mut rng,
        );
        assert_eq!(first, "O7UfhzU7dNmfCdMbuKJm7r3UGHnMrPSfJBToWOX0SVhrK1taZeg2uOa2Jxq/suEmsRBWMF3Hsf0MbDVczY4k3K9pKmpDuOkRB4dn96XL0HhvTTkh9ZWiCitxwvsc0WGYQ5Q-E3LXIUUxIL53qqnkAlK9H/eq5KmMsrNfd5RUCx25g-kYVNGzSE==");
        let mut rng = || 0.5;
        let second = abogus_with(
            "aid=8662&query=test&page=1&msToken=xyz",
            "",
            &env,
            now,
            now - 5,
            1,
            &mut rng,
        );
        assert_eq!(second, "O7UfhzU7dNmfCdMbuKJm7r3UGHnMrPSfbBToWu00SVDUK1tOZeg2uOa2Jxq/suEmsRBWMF3Hsf0MbDVczY4k3K9pKmpDuOkRB4dn96XL0HhvTTkh9ZWiCitxwvsc0WGYQ5Q-E3LXIUUxIL53qqnkAlK9H/eq5KmMsrNfd5RUCx25g-kYVNGtHE==");
    }

    #[test]
    fn random_ms_token_matches_expected_length_and_alphabet() {
        let token = random_ms_token();
        assert_eq!(token.len(), 176);
        assert!(token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
        assert!(abogus("aid=8662&query=test&page=1", "", &fixed_env()).len() > 100);
    }
}
