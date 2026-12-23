//! Request signing compatible with the openhongguo Go SDK
//! (`internal/protocol/sign`): medusa_v5, f13_v5/f13, medusa_device,
//! gorgon, helios, legacy medusa AES-V3, Argus/Ladon playback and playback_v5.
//!
//! The implementation is a direct port of the clean-room Go signer and is
//! pinned to the SDK-produced vectors embedded in the tests below.

use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use base64::Engine;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub const APP_ID: &str = "8662";
pub const PLAYBACK_V5_LICENSE: &str = "646637794";
pub const PLAYBACK_LICENSE_ID: &str = "1611921764";

const SBOX_B64: &str = "+n0Ia5xZs0sEXznQOEqRmQBnpiCf9U2Ccybu3xhmgzOAAxn72f6uqqmwUsYL83klTni0NqxdGieeiNu9PGPsSRXBMB/cuFbUbM3KCUPINaPvHvSW0vwOcnuUhNHqRVpiAj/TEoE0K91+5ijypUYTATsh9mE3KSoN7Yyvv51cuyR2D3XkU4nhmI2xmmVwT1RMWKtub4sjxAcRDLrPoKSO2AU9FLLadMPX577Wf95IFj6FkKFVt3dCIsmGUC4X+WQxLJvxbRxEaOPpqJOXyzJX6+Vxaq3AzMfF/WAdoi1Hp+JRaV56zgpBtpWP97mH4DoGEIq1+FvV8LyS/3wvwugbQOwb2r26mJEMsiuDQTRn+wrYdrVGBVlhI3WQhyrjUBVMrLF5667llUcEaPCGPVGLD8qO5LlO8hKCvA7V9+8oJc9bXelqVQLhM76T5/WtnT45JKji+hdX0HoNCDDWuKON/QeaxB5uImSX0h2wv0VmP2zd2yeApxHcpsVS+MC2yFwAc2B7oBkTqsk1SEvTpM2fmfMQREBUfin0Bh+iq6EvPPavhWI2IX9e3yAas7Tm/3KEj2UmlFp36kN4x0rMLBRrxuh0U/zUHM4xcAMYjJY4MonxOl/X+alpt2M3WMI7w3HLnpIBigtNiJu7T21v4P6lSd5WFgntnMEt7oF92XzRLkJbTcGmXepE/UVOG6E/0YnhfS+q26utWcuxzpooyeD2cDlK1/8w9d28VzsRjbLuALbmGlp8+d7EzS6Au7lMpZ+ECMZvQmzwJ+eLOpxR+2chdUExp8ogQyq3v9l68rX4jCwjg0+PYKAEEzcU4wHFY2ZcdIHfWL1okD3SszT0GZMyKdZJrg1L2AeerB4tC0C4crp2EHGo5FYdSP7lwkeR2ocmnR+Ia8CYviUJlzOjhRZef9xuVOn3qcjow3fQgivsAmKKkg4+sA8F8/GWeDiGNhg8JM8KtFPMYWWkx5TVFX5t73kiNRJqjlIGVXtGZFCV4gzt0xcDopuZ6xz8r9Rzafpf9ywev8jh8592gHFIqpStZPuJxmDDMrNN0uBE3V+oscdoIzTJbRJ/t+sVvqnReJOgDJKk10fjisJwqyZBmnmn2BSFj8BvVtCMEbkuPOKdzw7eA11GPs04Qw8zWtkaZWwiO/wwpojqN6K0jY5RnNZA7vn4hPSul+nKCkVnVwQvg1zVxcSCtqORmB9KrJaBbssbCQivGJVJfVTt+hYxOtq4ZvWl8f4QAQZ0zGPffCgl9s6yT4vlvIdpu4YhBwA25wtQWZsc6GJYGWHyvSdeuh3mmUI9DSq13Fsp8C1MU3tqc04/df9LoTUXVXI5INOw/e8C7Hd+5CvbkMEFnnrUUmskEw==";
const MEDUSA_SIGN_KEY_HEX: &str =
    "8ebdfa3806ecc5cee79423e6029ed82540bc2218bb7eaef71cb691f7aa8aa2f5";
const MEDUSA_AES_KEY_HEX: &str = "f1593376766ea98d34f31b057a9d5be4";
const MEDUSA_AES_IV_HEX: &str = "1fe109a4125283f418de9e051a969e12";

fn sbox() -> &'static [u8; 1024] {
    static VALUE: OnceLock<[u8; 1024]> = OnceLock::new();
    VALUE.get_or_init(|| {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(SBOX_B64)
            .expect("sbox");
        let mut out = [0u8; 1024];
        out.copy_from_slice(&raw);
        out
    })
}

const PLAYBACK_V5_MAGIC: [u8; 16] = [
    0x2d, 0x4b, 0x4f, 0xca, 0x49, 0x75, 0x0d, 0x43, 0x3f, 0xb5, 0xae, 0x2c, 0x22, 0x6d, 0xcc, 0x56,
];
const PLAYBACK_V5_SIGN_KEY: [u8; 32] = [
    0xb2, 0x3c, 0x2a, 0x47, 0x0a, 0x20, 0xd1, 0x05, 0xdc, 0x3f, 0x8c, 0x44, 0x38, 0xf8, 0x27, 0x2e,
    0xd4, 0x6d, 0x6c, 0x89, 0xff, 0xdc, 0xde, 0xdd, 0x51, 0x08, 0x69, 0x8d, 0x26, 0xe9, 0x48, 0x9d,
];

fn playback_v5_sbox() -> &'static [u8; 1024] {
    static VALUE: OnceLock<[u8; 1024]> = OnceLock::new();
    VALUE.get_or_init(|| {
        let raw = hex_decode(PLAYBACK_V5_SBOX_HEX).expect("playback v5 sbox");
        let mut out = [0u8; 1024];
        out.copy_from_slice(&raw);
        out
    })
}
const PLAYBACK_V5_SBOX_HEX: &str = "53290fe9e51f316f90f74a7e034d367784ab49237cd0135cdc632c322fd3be0e2624a417ecd9151a7ff64f60730a87f9445ec6ada2f865d22b696c4188f24c0df37b75510b939f6bc2fe6883e68bc8c722181ba0bdb08c9871b50c9a16b46eea8eed20ba4b8a14e0fcf1468dbbef05a93e5a9d7dcf06898635c1fd99f5de287a80c594daaab19b6279fbd75070cb52eb2555c456e39e7839853874e2f0013ac0b64742d8ca10e4b79c955de8b843ce4ed464a6a72ed508091c92e7b3eedd1e1dd12afac321618fa3d65f9167c982f43d66a53c6a1997585b346dbf9672ff37cdbc073b2dae11453304df00815476b2a13fccdb30b957a8acafe127400248591238922563e36406d37a24100b7902a028044e218453c2a399199c9d13dc40c55ba67e502273850ebdc1a2e2188b8f2d9e3cb909b8c46a2a9f4a6dd93007eafa65b7b3a881aa908cc74f0ad76bbbb58617c37012ca05a469fd44e62eecf1e4272ce860c0ae5eadf99b20d8f0234174006f3f110d7657d01645d4eff8f71471cbfe1cb2f52648727bf3c9de55153e031b4d61757db63dbf7782eeafe9018a8891362fb14759ac32bab03b349aeb5a377c5156be4c8dfbe13a684bda39cf836697c894545fe0f2491acea9fc6252f4ff1e0fe72bd2df6e67a7f635e5bcc6d1a5dd951d89960887a18eb40c785cdb1f80ed42299333ab98cdd67f316cd54346585dccd759fb722789b08807cc0fda293f7e5e1819bb0353517020b31d3d00374952bea2c421e862040a9ec892a05b266b7a0d0cc316f483b81af39715657ffe32ad8de0c13077646035236ee5363e5f900e9a7cf850a81cd9960b6df73317226f99eaa6fff15cec34acb98246639b918ab2851466a7cdfc4ad1b52c2ae95a58d3734e47ddd5b7560193f644ef9c408b7dee39b4d6aabf4de761e3252d4c7ba3843187745d55e6a5db05d42b45caed43c0c5d0b64bfa9d94a4a9d8f2f0e1a108dcfd288fd2bc1fc7bd675412138169cb09249875ba3b68cfb11180afae104fc9789571c6dfce02413886796ae21e3c488cc21b9f423a066c2eabf98e2fdeeb5776e4f5d09a515ba58cbbab3e37b09fd4f6d9244df80512e84cd7956be301cf64f1429d58577cc241f3a2c655144f81aaf95a4e108da894b38970561ae9002619fbbac91fa922ed202bfc62cb08e0de2a7f3631435f8b47c8a3c563b4db4071ce74c46da6fa696a9e282d1e825d663b93bfd56c48dce1884bb10fccea063929f746443fd830a4232e53da21a1f2d1bdfebc3a02c10a1b8ad31d04fd616590d272ac737e98eb33af60528716bee78ec0ee8699031177277d9cff32542c67caf5f44591681335ae0e178f3409a7803db83892dde5b9b7f0c750e24aef077badd678a09b850b84ec1597e4963cb5e675df1c0d6fb618496ecd76c35c798325590c2fb27a5e";

const ARGUS_SIGN_KEY: [u8; 32] = [
    0xfc, 0x78, 0xe0, 0xa9, 0x65, 0x7a, 0x0c, 0x74, 0x8c, 0xe5, 0x15, 0x59, 0x90, 0x3c, 0xcf, 0x03,
    0x51, 0x0e, 0x51, 0xd3, 0xcf, 0xf2, 0x32, 0xd7, 0x13, 0x43, 0xe8, 0x8a, 0x32, 0x1c, 0x53, 0x04,
];
const ARGUS_AES_KEY: [u8; 16] = [
    0xd3, 0x1e, 0x37, 0x18, 0x28, 0x8a, 0x10, 0x27, 0xba, 0xab, 0x59, 0xf1, 0x46, 0xa0, 0x9a, 0x9c,
];
const ARGUS_AES_IV: [u8; 16] = [
    0xea, 0x18, 0x0a, 0x03, 0x36, 0xed, 0x35, 0x2f, 0xcd, 0x24, 0xe4, 0xd5, 0x00, 0x18, 0xae, 0x54,
];
const ARGUS_MASK: [u8; 8] = [0xf2, 0xf7, 0xfc, 0xff, 0xf2, 0xf7, 0xfc, 0xff];
const ARGUS_TAIL: [u8; 9] = [0xea, 0xfb, 0x2c, 0xfe, 0x85, 0x68, 0x51, 0x91, 0x54];

const F13_V5_IV: [u32; 4] = [0x79e0f2fb, 0xc8b52570, 0xebc2f8cd, 0x7c104d93];
const F13_V5_FINAL: [u32; 4] = [0x19be4866, 0xe85986b4, 0xe19b326e, 0x71d1d7d4];
const F13_V5_PAD: [u8; 8] = [0x84, 0x96, 0x77, 0x9d, 0xd4, 0x15, 0x0b, 0xf8];
const F13_V5_K: [u32; 64] = [
    0xa7aefe20, 0x7149f1d6, 0x47e4ca07, 0xe9b58f67, 0x93b924de, 0xc614d0f5, 0x38afe0ef, 0xb2bbad73,
    0xe24444c3, 0x9d3aec9b, 0xdf7b37e4, 0xd8b16d40, 0xf8ac31b8, 0x76b9a90b, 0x31d833ee, 0x953fce64,
    0x6a6b2b48, 0x8c138276, 0x6d24a010, 0x18da124b, 0xbbeb82ee, 0x39f7ea56, 0x149f4fe1, 0x229946bc,
    0x0327f309, 0xf4f50e66, 0x62d569aa, 0x78419f92, 0x4db088a7, 0x7430a018, 0xf31d88f4, 0x2f4ed651,
    0x9b13fe59, 0x45c5910d, 0x374bf0ec, 0xd5a5b69e, 0xefaceb16, 0x714f4811, 0x4c98233b, 0xc9e6e7b1,
    0xd0623b3f, 0xdf5e4f6f, 0xccb31244, 0xaddab856, 0x6faf9c9e, 0x62804e10, 0x6fa7e29d, 0x7e429d51,
    0xcdb31e01, 0xb339e419, 0xe497a8a3, 0xebeca6bc, 0x1746cd57, 0xfbf4f54a, 0xd5ea2a8b, 0xb4f02ed2,
    0x0512b192, 0xefad4d29, 0xd59bec05, 0x2a1436e2, 0xfaea73c1, 0x1ebdbae8, 0x8ff257bd, 0x2d59351d,
];
const F13_V5_ORDER: [u8; 64] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 0, 10, 5, 14, 3, 4, 15, 13, 6, 1, 12, 8,
    9, 7, 11, 2, 8, 10, 3, 1, 14, 3, 7, 2, 5, 0, 13, 9, 11, 4, 15, 12, 8, 9, 15, 10, 2, 6, 5, 13,
    13, 1, 7, 3, 11, 14, 4, 12,
];
const F13_V5_SHIFT: [u8; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];
const BRANCH0_TT: [u32; 64] = [
    0xebb64faf, 0x07aadcc2, 0xcf3187bf, 0xe01138ff, 0x6d0bfcff, 0x5a30a3be, 0xb41ad638, 0x34180eb8,
    0xf233eb6f, 0xb1a584cc, 0xccc30dc7, 0x47d1db51, 0xd55653de, 0x70a84fa1, 0x57473c12, 0xf76f0288,
    0x2c077f0a, 0xda0dcad0, 0xfbb86f6c, 0xfdc4cf00, 0x688a020d, 0xe676c6a6, 0x8cd6338b, 0x1a3c8d0e,
    0xcce8b06b, 0x6ad0ed0b, 0xa0522717, 0xdc71ac83, 0x2285db71, 0xd5b4dda6, 0x736f8650, 0x6560306c,
    0x617ce2a6, 0xe423417e, 0x0a40e143, 0x544e4032, 0x88dffb2a, 0x716c1ae0, 0x4c467a88, 0x05b23bb3,
    0xe1d0b866, 0xbaa3dcb8, 0xae3374d3, 0xc3381a50, 0x1702f75b, 0xfe6da368, 0xf0b4cf48, 0x4e0ffbb8,
    0x72aad10d, 0x26c53a3d, 0xf2bce0f6, 0xb4557581, 0x4a257fdd, 0x8c3182a2, 0xab0b3b86, 0x3d5dfb14,
    0x4f103634, 0xd37b52d7, 0x444eff16, 0xeb0a33d1, 0x6ca86f6e, 0x00284ba7, 0x08387cfa, 0x5fb37586,
];
const BRANCH0_INIT: [u32; 8] = [
    0x7aba4fc8, 0x67166507, 0x6403fa00, 0x340f512f, 984304912, 3005047866, 2874125293, 2152413264,
];

// ---------------------------------------------------------------------------
// Primitives
// ---------------------------------------------------------------------------

pub fn rol32(value: u32, count: u32) -> u32 {
    value.rotate_left(count & 31)
}

pub fn ror32(value: u32, count: u32) -> u32 {
    value.rotate_right(count & 31)
}

pub fn ror64(value: u64, count: u64) -> u64 {
    value.rotate_right((count & 63) as u32)
}

pub fn reverse_bits(mut value: u8) -> u8 {
    let mut result = 0u8;
    for _ in 0..8 {
        result = (result << 1) | (value & 1);
        value >>= 1;
    }
    result
}

pub fn zigzag(value: i64) -> u64 {
    (value.wrapping_shl(1) ^ (value >> 63)) as u64
}

pub fn le32(value: u32) -> [u8; 4] {
    value.to_le_bytes()
}

pub fn be32(value: u32) -> [u8; 4] {
    value.to_be_bytes()
}

pub fn md5_raw(value: &[u8]) -> [u8; 16] {
    md5::compute(value).0
}

pub fn sm3_sum(value: &[u8]) -> [u8; 32] {
    crate::sign::sm3(value)
}

pub fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn hex_decode(text: &str) -> Result<Vec<u8>, String> {
    let bytes = text.trim().as_bytes();
    if bytes.len() % 2 != 0 {
        return Err("invalid hex".into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16).ok_or("invalid hex")? as u8;
        let lo = (bytes[i + 1] as char).to_digit(16).ok_or("invalid hex")? as u8;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Ok(out)
}

pub fn get_iv(mut value: u32, data: &[u8]) -> u32 {
    for (i, b) in data.iter().enumerate() {
        if i & 1 == 0 {
            value = (value >> 4) ^ value ^ value.wrapping_shl(6) ^ (*b as u32);
        } else {
            let inner = (value >> 7) ^ value ^ ((*b as u32) | value.wrapping_shl(12));
            value = !inner;
        }
    }
    value
}

pub fn sum_md5(data: &[u8]) -> u32 {
    let mut check: u32 = 0x20220420;
    for i in 0..12 {
        let temp;
        if i & 1 == 0 {
            temp = (check >> 3) ^ check;
            check = (data[i] as u32) ^ check.wrapping_shl(7);
        } else {
            temp = (check >> 5) ^ check;
            check = (data[i] as u32) | check.wrapping_shl(11);
            check = !check;
        }
        check ^= temp;
    }
    (check | 4) ^ 0x01000000
}

pub fn varint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while value > 127 {
        out.push(((value & 127) as u8) | 128);
        value >>= 7;
    }
    out.push(value as u8);
    out
}

pub fn proto_key(tag: u32, wire: u8) -> Vec<u8> {
    varint(((tag as u64) << 3) | (wire as u64))
}

pub fn proto_bytes(tag: u32, body: &[u8]) -> Vec<u8> {
    if body.is_empty() {
        return Vec::new();
    }
    let mut out = proto_key(tag, 2);
    out.extend_from_slice(&varint(body.len() as u64));
    out.extend_from_slice(body);
    out
}

pub fn proto_string(tag: u32, s: &str) -> Vec<u8> {
    proto_bytes(tag, s.as_bytes())
}

pub fn proto_sint(tag: u32, value: i64) -> Vec<u8> {
    let mut out = proto_key(tag, 0);
    out.extend_from_slice(&varint(zigzag(value)));
    out
}

pub fn proto_float(tag: u32, value: f32) -> Vec<u8> {
    let mut out = proto_key(tag, 5);
    out.extend_from_slice(&value.to_le_bytes());
    out
}

pub fn proto_empty(tag: u32) -> Vec<u8> {
    let mut out = proto_key(tag, 2);
    out.push(0);
    out
}

pub fn pb_varint(tag: u32, value: u64) -> Vec<u8> {
    let mut out = proto_key(tag, 0);
    out.extend_from_slice(&varint(value));
    out
}

pub fn pb_bytes(tag: u32, body: &[u8]) -> Vec<u8> {
    let mut out = proto_key(tag, 2);
    out.extend_from_slice(&varint(body.len() as u64));
    out.extend_from_slice(body);
    out
}

pub fn pb_string(tag: u32, s: &str) -> Vec<u8> {
    pb_bytes(tag, s.as_bytes())
}

fn concat(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

fn xor_bytes(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut out = a.to_vec();
    for i in 0..out.len() {
        out[i] ^= b[i % b.len()];
    }
    out
}

pub fn pkcs7(data: &[u8]) -> Vec<u8> {
    let pad = 16 - data.len() % 16;
    let mut out = data.to_vec();
    out.extend(std::iter::repeat(pad as u8).take(pad));
    out
}

pub(crate) fn aes128_cbc_encrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new_from_slice(key).expect("aes key");
    let mut previous = [0u8; 16];
    previous.copy_from_slice(iv);
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks_exact(16) {
        let mut block = [0u8; 16];
        for i in 0..16 {
            block[i] = chunk[i] ^ previous[i];
        }
        let mut ga = aes::cipher::generic_array::GenericArray::clone_from_slice(&block);
        cipher.encrypt_block(&mut ga);
        out.extend_from_slice(&ga);
        previous.copy_from_slice(&ga);
    }
    out
}

pub(crate) fn aes128_cbc_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new_from_slice(key).expect("aes key");
    let mut previous = [0u8; 16];
    previous.copy_from_slice(iv);
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks_exact(16) {
        let mut ga = aes::cipher::generic_array::GenericArray::clone_from_slice(chunk);
        cipher.decrypt_block(&mut ga);
        for i in 0..16 {
            out.push(ga[i] ^ previous[i]);
        }
        previous.copy_from_slice(chunk);
    }
    out
}

// ---------------------------------------------------------------------------
// Entropy and medusa environment
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct Entropy {
    pub env_launch: i64,
    pub env_pid: i64,
    pub now_secs: i64,
    pub message_random: u32,
    pub random: u32,
    pub packed_random: u32,
    pub gorgon_random: u32,
    pub helios_random: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MedusaDevice {
    pub app_version: String,
    pub model: String,
    pub brand: String,
    pub os_version: String,
    pub install_millis: i64,
    pub storage_gb: f32,
    pub storage_free_gb: f32,
    pub memory_gb: f32,
    pub memory_free_gb: f32,
}

#[derive(Clone, Debug)]
pub struct MedusaEnv {
    pub pid: i64,
    pub ppid: i64,
    pub launch_millis: i64,
    pub clock18: i64,
    pub clock19: i64,
    pub clock20: i64,
    pub channel: String,
    pub un_h: i64,
    pub fkd: i64,
    pub pd: i64,
    pub sts: i64,
    pub lp: String,
    pub fl: String,
    pub status: i64,
    pub device: Option<MedusaDevice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct MedusaRandom {
    pub message: u32,
    pub key: u32,
    pub packed: u32,
}

pub const MEDUSA_DEVICE_STATUS: i64 = 369;
pub const MEDUSA_EMULATOR_STATUS: i64 = 377;
const MEDUSA_V5_VERSION: i64 = 5;
const MEDUSA_V5_SDK_VERSION: &str = "v04.10.03-ml-android";
const MEDUSA_V5_SDK_CODE: i64 = 0x040a0300;
const MEDUSA_V5_ENV_VERSION: &str = "v04.10.03.04-bugfix";
const MEDUSA_V5_PACKED_HEAD: u8 = 0xca;
const NOT_SET: &str = "!notset!";
const UNSET_INT: i64 = -999999;
const NO_PERM: &str = "!noperm!";
const NO_PERM_INT: i64 = -888888;
const MEDUSA_INSTALL_ANCHOR: i64 = 1795440816000;
const MEDUSA_EMULATOR_FLAGS: [u8; 8] = [0x08, 0, 0, 0, 0, 0, 0, 0];
const MEDUSA_DEVICE_FLAGS: [u8; 8] = [0x04, 0x05, 0, 0, 0, 0, 0, 0];

pub fn draw_entropy(now_millis: i64) -> Entropy {
    use rand::RngCore;
    let mut buf = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut buf);
    let n = u64::from_le_bytes(buf[0..8].try_into().unwrap());
    Entropy {
        env_launch: 100 + (n % 21) as i64,
        env_pid: 10001 + (u16::from_le_bytes(buf[8..10].try_into().unwrap()) % 2000) as i64,
        now_secs: now_millis / 1000,
        message_random: u32::from_le_bytes(buf[0..4].try_into().unwrap()),
        random: u32::from_le_bytes(buf[4..8].try_into().unwrap()),
        packed_random: u32::from_le_bytes(buf[8..12].try_into().unwrap()),
        gorgon_random: u16::from_le_bytes(buf[12..14].try_into().unwrap()) as u32,
        helios_random: u32::from_le_bytes(buf[12..16].try_into().unwrap()),
    }
}

impl Entropy {
    pub fn medusa_random(&self) -> MedusaRandom {
        MedusaRandom {
            message: self.message_random & 0x7fffffff,
            key: self.random & 0x7fffffff,
            packed: self.packed_random & 0x7fffffff,
        }
    }
}

pub fn default_medusa_env(launch_millis: i64) -> MedusaEnv {
    MedusaEnv {
        pid: 4321,
        ppid: 1234,
        launch_millis,
        clock18: 766353820,
        clock19: 16,
        clock20: -1072050540,
        channel: "xiaomi_8662_64".into(),
        un_h: 2398682137,
        sts: 27,
        fkd: 1963693275,
        pd: 1442983616,
        lp: "2|520830913092|521433182354|2078052786776|1081701896".into(),
        fl: "0|0|2523408538|2586339478|997724116|0|0|0|0|606600138".into(),
        status: MEDUSA_DEVICE_STATUS,
        device: None,
    }
}

pub fn medusa_device_of(query: &str, device_id: &str) -> Option<MedusaDevice> {
    let model = query_value(query, "device_type");
    if model.is_empty() {
        return None;
    }
    use sha2::{Digest, Sha256};
    let mut input = Vec::new();
    input.extend_from_slice(b"medusa-device\0");
    input.extend_from_slice(device_id.as_bytes());
    let digest = Sha256::digest(&input);
    let pick = |i: usize, n: u32| -> u32 {
        u32::from_le_bytes(digest[i * 4..i * 4 + 4].try_into().unwrap()) % n
    };
    let storages = [106.83f32, 108.57, 229.36, 233.91, 487.62];
    let storage = storages[pick(0, 5) as usize] + (pick(1, 400) as f32) / 1000.0;
    let memories = [5.37f32, 7.42, 11.18, 15.07];
    let memory = memories[pick(2, 4) as usize] + (pick(3, 90) as f32) / 1000.0;
    const DAY: i64 = 24 * 60 * 60 * 1000;
    Some(MedusaDevice {
        app_version: query_value(query, "version_name"),
        model,
        brand: query_value(query, "device_brand"),
        os_version: query_value(query, "os_version"),
        install_millis: MEDUSA_INSTALL_ANCHOR - DAY - pick(4, (20 * DAY) as u32) as i64,
        storage_gb: storage,
        storage_free_gb: storage * (0.25 + (pick(5, 500) as f32) / 1000.0),
        memory_gb: memory,
        memory_free_gb: 0.35 + (pick(6, 900) as f32) / 1000.0,
    })
}

fn next_medusa_count() -> i64 {
    static COUNTER: AtomicI64 = AtomicI64::new(i64::MIN);
    let current = COUNTER.load(Ordering::SeqCst);
    if current == i64::MIN {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        let initial = 20 + (nanos % 100);
        let _ = COUNTER.compare_exchange(i64::MIN, initial, Ordering::SeqCst, Ordering::SeqCst);
    }
    COUNTER.fetch_add(1, Ordering::SeqCst) + 1
}

fn process_medusa_env() -> &'static MedusaEnv {
    static ENV: OnceLock<MedusaEnv> = OnceLock::new();
    ENV.get_or_init(|| {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let millis = now.as_millis() as i64;
        let nanos = now.as_nanos() as i64;
        let mut env = default_medusa_env(millis);
        env.pid = 3000 + nanos % 25000;
        env.ppid = 500 + (nanos / 25000) % 700;
        env
    })
}

pub fn request_medusa_env(query: &str, device_id: &str) -> MedusaEnv {
    let mut env = process_medusa_env().clone();
    env.device = medusa_device_of(query, device_id);
    env
}

impl MedusaEnv {
    pub fn flags(&self) -> [u8; 8] {
        if self.device.is_some() {
            MEDUSA_DEVICE_FLAGS
        } else {
            MEDUSA_EMULATOR_FLAGS
        }
    }
}

// ---------------------------------------------------------------------------
// AES-V3 (ordinary and playback_v5)
// ---------------------------------------------------------------------------

struct AesV3 {
    box_: [u8; 256],
    con2: [usize; 4],
    order: [usize; 16],
    keys: [[u8; 4]; 12],
}

fn expand_aes_with(key: &[u8], init: u32, box_: &[u8; 256]) -> [[u8; 4]; 12] {
    let init_bytes = le32(init);
    let mut initial = Vec::with_capacity(16);
    for _ in 0..4 {
        initial.extend_from_slice(&init_bytes);
    }
    let mut expanded = xor_bytes(&initial, key);
    expanded.extend(std::iter::repeat(0u8).take(32));
    let mut rounds: u32 = 8;
    for i in 4..12usize {
        let at = 4 * (i - 1);
        let mut a = expanded[at];
        let mut b = expanded[at + 1];
        let mut c = expanded[at + 2];
        let mut d = expanded[at + 3];
        if i & 3 == 0 {
            let t = (((init >> (rounds & 24)) ^ (box_[b as usize] as u32)) & 255) as u8;
            b = box_[c as usize];
            c = box_[d as usize];
            d = box_[a as usize];
            a = t;
        }
        rounds += 2;
        expanded[at + 4] = a ^ expanded[at - 12];
        expanded[at + 5] = b ^ expanded[at - 11];
        expanded[at + 6] = c ^ expanded[at - 10];
        expanded[at + 7] = d ^ expanded[at - 9];
    }
    let mut keys = [[0u8; 4]; 12];
    for i in 0..12 {
        keys[i].copy_from_slice(&expanded[i * 4..i * 4 + 4]);
    }
    keys
}

impl AesV3 {
    fn new_normal(key: &[u8], khronos: u32) -> Self {
        let word = (khronos & 3) as usize;
        let all = sbox();
        let mut box_ = [0u8; 256];
        box_.copy_from_slice(&all[word * 256..word * 256 + 256]);
        let con2_table = [[1usize, 0, 2, 3], [2, 0, 3, 1], [0, 1, 3, 2], [1, 0, 2, 3]];
        let order_table = [
            [0usize, 9, 14, 11, 4, 13, 2, 7, 8, 1, 6, 15, 12, 5, 10, 3],
            [0, 9, 14, 15, 4, 13, 2, 7, 8, 1, 6, 3, 12, 5, 10, 11],
            [0, 9, 14, 7, 4, 13, 2, 11, 8, 1, 6, 3, 12, 5, 10, 15],
            [0, 9, 14, 11, 4, 13, 2, 7, 8, 1, 6, 15, 12, 5, 10, 3],
        ];
        let init = [0xca025ddcu32, 0x823dc546, 0xc9420583, 0xc298225f][word];
        Self {
            box_,
            con2: con2_table[word],
            order: order_table[word],
            keys: expand_aes_with(key, init, &box_),
        }
    }

    fn new_playback_v5(key: &[u8], timestamp: u32) -> Self {
        let word = (timestamp & 3) as usize;
        let all = playback_v5_sbox();
        let mut box_ = [0u8; 256];
        box_.copy_from_slice(&all[word * 256..(word + 1) * 256]);
        let con2_table = [[2usize, 0, 3, 1], [1, 3, 2, 0], [3, 2, 1, 0], [2, 3, 1, 0]];
        let order_table = [
            [0usize, 9, 14, 15, 4, 13, 2, 7, 8, 1, 6, 3, 12, 5, 10, 11],
            [0, 9, 14, 11, 4, 13, 2, 3, 8, 1, 6, 15, 12, 5, 10, 7],
            [0, 9, 14, 3, 4, 13, 2, 15, 8, 1, 6, 11, 12, 5, 10, 7],
            [0, 9, 14, 15, 4, 13, 2, 3, 8, 1, 6, 11, 12, 5, 10, 7],
        ];
        let init = [0xbbb5de72u32, 0xd4638d5b, 0x92a5f73b, 0x89f8a1c9][word];
        Self {
            box_,
            con2: con2_table[word],
            order: order_table[word],
            keys: expand_aes_with(key, init, &box_),
        }
    }

    fn add_con(&self, state: &mut [[u8; 4]; 4], keys: &[[u8; 4]; 4]) {
        for i in 0..4 {
            for j in 0..4 {
                state[i][j] ^= keys[i][self.con2[j]];
            }
        }
    }

    fn sub(&self, state: &mut [[u8; 4]; 4]) {
        for i in 0..4 {
            for j in 0..4 {
                state[i][j] = self.box_[state[i][j] as usize];
            }
        }
        let old = *state;
        for i in 0..4 {
            state[i] = old[self.con2[i]];
        }
    }

    fn shift(&self, state: &mut [[u8; 4]; 4]) {
        let mut flat = [0u8; 16];
        for i in 0..4 {
            for j in 0..4 {
                flat[i * 4 + j] = state[i][j];
            }
        }
        for i in 0..16 {
            state[i / 4][i % 4] = flat[self.order[i]];
        }
    }

    fn shift_con(&self, state: &mut [[u8; 4]; 4]) {
        let old = *state;
        for i in 0..4 {
            for j in 0..4 {
                state[i][j] = old[i][self.con2[j]];
            }
        }
    }

    fn mix_columns(state: &mut [[u8; 4]; 4]) {
        fn xt(x: u8) -> u8 {
            let v = x.wrapping_shl(1);
            if x & 128 != 0 {
                v ^ 0x1b
            } else {
                v
            }
        }
        for i in 0..4 {
            let t = state[0][i] ^ state[1][i] ^ state[2][i] ^ state[3][i];
            let u = state[0][i];
            state[0][i] ^= t ^ xt(state[0][i] ^ state[1][i]);
            state[1][i] ^= t ^ xt(state[1][i] ^ state[2][i]);
            state[2][i] ^= t ^ xt(state[2][i] ^ state[3][i]);
            state[3][i] ^= t ^ xt(state[3][i] ^ u);
        }
    }

    fn block(&self, value: &[u8]) -> [u8; 16] {
        let mut state = [[0u8; 4]; 4];
        for i in 0..4 {
            state[i].copy_from_slice(&value[i * 4..i * 4 + 4]);
        }
        let k0: [[u8; 4]; 4] = self.keys[0..4].try_into().unwrap();
        self.add_con(&mut state, &k0);
        for i in 1..3 {
            self.sub(&mut state);
            self.shift(&mut state);
            if i == 1 {
                self.shift_con(&mut state);
                Self::mix_columns(&mut state);
            }
            let ki: [[u8; 4]; 4] = self.keys[i * 4..i * 4 + 4].try_into().unwrap();
            self.add_con(&mut state, &ki);
        }
        for i in 0..4 {
            for j in 0..4 {
                state[i][j] ^= self.keys[4 + i][j];
            }
        }
        let mut out = [0u8; 16];
        for i in 0..4 {
            out[i * 4..i * 4 + 4].copy_from_slice(&state[i]);
        }
        out
    }

    fn encrypt_normal(&self, data: &[u8], iv: &[u8]) -> Vec<u8> {
        let source = data.to_vec();
        let mut plaintext = [0u8; 32];
        for i in 0..31 {
            let at = i * 8;
            let n0 = (source[at] >> 4) & 2;
            let n1 = n0 | (source[at + 1] & 64);
            let n2 = n1 | ((source[at + 2] >> 2) & 1);
            let n3 = n2 | ((source[at + 3] << 3) & 128);
            let n4 = n3 | ((source[at + 4] >> 1) & 4);
            let n5 = n4 | ((source[at + 5] << 3) & 16);
            let n6 = n5 | ((source[at + 6] << 5) & 32);
            plaintext[i] = n6 | ((source[at + 7] >> 4) & 8);
        }
        plaintext[31] = 1;
        let mut blocks = Vec::with_capacity(32);
        let mut previous = iv.to_vec();
        for off in (0..32).step_by(16) {
            let value = self.block(&xor_bytes(&plaintext[off..off + 16], &previous));
            blocks.extend_from_slice(&value);
            previous = value.to_vec();
        }
        let mut out = source;
        for i in 0..31 {
            let at = i * 8;
            let k = blocks[i];
            out[at] &= 0xdf;
            out[at] |= (k << 4) & 32;
            out[at + 1] &= 0xbf;
            out[at + 1] |= k & 64;
            out[at + 2] &= 0xfb;
            out[at + 2] |= (k << 2) & 4;
            out[at + 3] &= 0xef;
            out[at + 3] |= (k >> 3) & 16;
            out[at + 4] &= 0xf7;
            out[at + 4] |= (k + k) & 8;
            out[at + 5] &= 0xfd;
            out[at + 5] |= (k >> 3) & 2;
            out[at + 6] &= 0xfe;
            out[at + 6] |= (k >> 5) & 1;
            out[at + 7] &= 0x7f;
            out[at + 7] |= (k << 4) & 128;
        }
        let mut result = vec![blocks[31]];
        result.extend_from_slice(&out);
        result
    }

    fn encrypt_playback_v5(&self, data: &[u8], iv: &[u8]) -> Vec<u8> {
        const WIRE: [usize; 8] = [6, 5, 3, 4, 2, 7, 1, 0];
        const COMPACT: [usize; 8] = [1, 7, 3, 6, 2, 0, 4, 5];
        let mut plain = [0u8; 32];
        for i in 0..31 {
            for j in 0..8 {
                let at = i * 8 + j;
                if at < data.len() {
                    plain[i] |= ((data[at] >> WIRE[j]) & 1) << COMPACT[j];
                }
            }
        }
        plain[31] = 1;
        let first = self.block(&xor_bytes(&plain[..16], iv));
        let mut next_plain = [0u8; 16];
        for i in 0..16 {
            next_plain[i] = plain[16 + i] ^ first[i];
        }
        let second = self.block(&next_plain);
        let mut bits = Vec::with_capacity(32);
        bits.extend_from_slice(&first);
        bits.extend_from_slice(&second);
        let mut out = data.to_vec();
        for i in 0..31 {
            for j in 0..8 {
                let at = i * 8 + j;
                if at < out.len() {
                    out[at] =
                        (out[at] & !(1 << WIRE[j])) | (((bits[i] >> COMPACT[j]) & 1) << WIRE[j]);
                }
            }
        }
        let mut result = vec![bits[31]];
        result.extend_from_slice(&out);
        result
    }
}

// ---------------------------------------------------------------------------
// f13_v5
// ---------------------------------------------------------------------------

pub fn f13_v5_variant(query_sm3: &[u8; 32], body_md5: &[u8; 16], ts: u32) -> u32 {
    get_iv(get_iv(get_iv(0x20230928, query_sm3), body_md5), &le32(ts)) & 15
}

pub fn f13_v5_supported(variant: u32) -> bool {
    variant == 5 || variant == 12
}

pub fn f13_v5_tail(head: &[u8; 16]) -> [u8; 4] {
    let mut h: u32 = 0x20220420;
    for (i, cb) in head[..8].iter().enumerate() {
        if i & 1 == 0 {
            h = h.wrapping_shl(7) ^ (*cb as u32) ^ (h >> 3) ^ h;
        } else {
            h = !((h.wrapping_shl(11) | (*cb as u32)) ^ (h >> 5) ^ h);
        }
    }
    let mut out = le32(h);
    out[0] &= 0xdb;
    out[3] ^= 1;
    out
}

fn ror8(value: u8, count: u32) -> u8 {
    let count = count & 7;
    if count == 0 {
        value
    } else {
        (value >> count) | (value << (8 - count))
    }
}

pub fn f13_v5_head_md5(query_sm3: &[u8; 32], body_md5: &[u8; 16], ts: u32) -> [u8; 16] {
    let mut input = [0u8; 52];
    input[..32].copy_from_slice(query_sm3);
    input[32..48].copy_from_slice(body_md5);
    input[48..52].copy_from_slice(&le32(ts));
    let w = |at: usize| -> u32 { u32::from_le_bytes(input[at..at + 4].try_into().unwrap()) };
    let mut pad = [0u8; 8];
    for (i, b) in F13_V5_PAD.iter().enumerate() {
        pad[i] = ror8(*b, (ts.wrapping_sub(1)) & 7);
    }
    let m: [u32; 16] = [
        w(36),
        w(32),
        u32::from_le_bytes(pad[0..4].try_into().unwrap()),
        w(24),
        w(40),
        w(28),
        u32::from_le_bytes(pad[4..8].try_into().unwrap()),
        w(44),
        w(0),
        w(4),
        w(8),
        0x1a0,
        w(48),
        w(16),
        w(20),
        w(12),
    ];
    let mut iv = [0u32; 4];
    for i in 0..4 {
        iv[i] = ror32(F13_V5_IV[i], ts.wrapping_add(2));
    }
    let (mut a, mut b, mut c, mut d) = (iv[0], iv[1], iv[2], iv[3]);
    for i in 0..64usize {
        let f = match i / 16 {
            0 => d ^ (b & (c ^ d)),
            1 => c ^ (d & (b ^ c)),
            2 => b ^ c ^ d,
            _ => c ^ (b | !d),
        };
        let k = ror32(F13_V5_K[i], ts.wrapping_add(3 + (i as u32 / 16)));
        let x = a
            .wrapping_add(f)
            .wrapping_add(m[F13_V5_ORDER[i] as usize])
            .wrapping_add(k);
        let old_b = b;
        let old_c = c;
        let new_b = old_b.wrapping_add(rol32(x, F13_V5_SHIFT[i] as u32));
        a = d;
        b = new_b;
        c = old_b;
        d = old_c;
    }
    let state = [a, b, c, d];
    let mut out = [0u8; 16];
    for i in 0..4 {
        let value = iv[i].wrapping_add(state[i]) ^ ror32(F13_V5_FINAL[i], ts.wrapping_add(8));
        out[i * 4..i * 4 + 4].copy_from_slice(&le32(value));
    }
    out
}

fn expand_words(data: &[u8]) -> Vec<u32> {
    let mut schedule: Vec<u32> = data
        .chunks_exact(4)
        .map(|c| u32::from_be_bytes(c.try_into().unwrap()))
        .collect();
    let mut di0 = schedule[0];
    for i in 0..112 {
        let di1 = schedule[i + 1];
        let di14 = schedule[i + 14];
        let r1 = rol32(di1, 14) ^ rol32(di1, 25) ^ (di1 >> 3);
        let r2 = rol32(di14, 13) ^ rol32(di14, 15) ^ (di14 >> 10);
        let next = di0
            .wrapping_add(schedule[i + 9])
            .wrapping_add(r1)
            .wrapping_add(r2);
        schedule.push(next);
        di0 = di1;
    }
    schedule
}

fn mix_rounds(
    mut state: Vec<u32>,
    rounds: &[u32; 11],
    di: &[u32],
    tt: &[u32],
    iv_v1: u32,
) -> Vec<u32> {
    for i in 0..rounds[0] {
        let base = iv_v1.wrapping_add(i);
        let w = di[(base & 127) as usize];
        let idx = |k: usize| rounds[k] as usize;
        let n1 = ((state[idx(3)] ^ state[idx(4)]) & state[idx(1)]) ^ state[idx(3)];
        let n2 = rol32(state[idx(1)], 26) ^ rol32(state[idx(1)], 21) ^ rol32(state[idx(1)], 7);
        let n4 = w
            .wrapping_add(n1)
            .wrapping_add(n2)
            .wrapping_add(tt[(base & 63) as usize])
            .wrapping_add(state[idx(5)]);
        let n5 = rol32(state[idx(2)], 30) ^ rol32(state[idx(2)], 19) ^ rol32(state[idx(2)], 10);
        let n6 =
            (state[idx(2)] & state[idx(6)]) | ((state[idx(2)] | state[idx(6)]) & state[idx(7)]);
        let n7 = n5.wrapping_add(n6);
        let old = state[idx(9)];
        let last_index = state.len() - 1;
        let last = state[last_index];
        for j in (1..state.len()).rev() {
            state[j] = state[j - 1];
        }
        state[0] = last;
        state[idx(10)] = n7.wrapping_add(n4);
        state[idx(8)] = old.wrapping_add(n4);
    }
    state
}

pub fn f13_v5_head_sha(query_sm3: &[u8; 32], body_md5: &[u8; 16], ts: u32) -> [u8; 16] {
    const SEED: u32 = 0x9d4a97c2;
    let count = SEED.wrapping_add(ts);
    let table: Vec<u32> = BRANCH0_TT
        .iter()
        .map(|v| ror32(*v, count.wrapping_add(1)))
        .collect();
    let mut pad = [0xfa, 0x45, 0x61, 0xd7];
    let shift = count.wrapping_add(2) & 7;
    for v in pad.iter_mut() {
        *v = (((*v as u16) | ((*v as u16) << 8)) >> shift) as u8;
    }
    let mut data = Vec::with_capacity(64);
    data.extend_from_slice(query_sm3);
    data.extend_from_slice(body_md5);
    data.extend_from_slice(&le32(ts));
    data.extend_from_slice(&pad);
    data.extend_from_slice(&[0, 0, 0, 0, 0, 0, 1, 0xa0]);
    let words = expand_words(&data);
    let initial: Vec<u32> = BRANCH0_INIT.iter().map(|v| ror32(*v, count)).collect();
    let state = mix_rounds(
        initial.clone(),
        &[96, 1, 3, 4, 0, 6, 5, 2, 0, 7, 7],
        &words,
        &table,
        SEED,
    );
    let mut result = [0u8; 32];
    for i in 0..8 {
        result[i * 4..i * 4 + 4].copy_from_slice(&state[i].wrapping_add(initial[i]).to_be_bytes());
    }
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = result[i] ^ result[i + 16];
    }
    out
}

pub fn f13_v5(query_sm3: &[u8; 32], body_md5: &[u8; 16], ts: u32) -> Option<[u8; 20]> {
    let head = match f13_v5_variant(query_sm3, body_md5, ts) {
        5 => f13_v5_head_md5(query_sm3, body_md5, ts),
        12 => f13_v5_head_sha(query_sm3, body_md5, ts),
        _ => return None,
    };
    let mut out = [0u8; 20];
    out[..16].copy_from_slice(&head);
    out[16..].copy_from_slice(&f13_v5_tail(&head));
    Some(out)
}

// ---------------------------------------------------------------------------
// medusa_v5
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct MedusaV5Input {
    pub query_sm3: [u8; 32],
    pub body_md5: [u8; 16],
    pub digest: [u8; 20],
    pub ts: u32,
}

pub fn new_medusa_v5_input(query: &str, body: Option<&[u8]>, ts: u32) -> Option<MedusaV5Input> {
    let query_sm3 = sm3_sum(query.as_bytes());
    let body_md5 = if let Some(body) = body {
        md5_raw(body)
    } else {
        [0u8; 16]
    };
    let digest = f13_v5(&query_sm3, &body_md5, ts)?;
    Some(MedusaV5Input {
        query_sm3,
        body_md5,
        digest,
        ts,
    })
}

pub fn key_hash(sign_key: &[u8], random: u32) -> ([u8; 32], [u8; 4]) {
    let mut buf = Vec::with_capacity(sign_key.len() * 2 + 4);
    buf.extend_from_slice(sign_key);
    buf.extend_from_slice(&le32(random));
    buf.extend_from_slice(sign_key);
    let hash = sm3_sum(&buf);
    let d1 = ((random >> 16) & 255) as u8;
    let mut d2: u32 = ((d1 as u32) << 11) | (random >> 24);
    d2 ^= (d1 as u32) >> 5;
    d2 ^= d1 as u32;
    d2 = !d2;
    (hash, le32(d2))
}

pub fn xmxor(data: &[u8], key: &[u8]) -> Vec<u8> {
    let n = data.len();
    if n == 0 {
        return Vec::new();
    }
    let mut encoded = vec![0u8; n];
    for i in 0..n {
        let at = (i * 4) & 28;
        let d0 = key[at];
        let d1 = key[at + 1];
        let mut d2 = (((((data[i] << 4) | (data[i] >> 4)) as u32) + d0 as u32) as u8);
        d2 = !d2 ^ d1;
        d2 = (d2 << 3) | (d2 >> 5);
        d2 = d2.wrapping_add(d1);
        d2 ^= d0;
        encoded[n - i - 1] = !d2;
    }
    if n < 4 {
        // The SDK always passes a long protobuf message; keep this total for tests.
        return encoded;
    }
    let last = encoded[n - 1] ^ encoded[n - 2];
    let first = encoded[0];
    encoded[0] = (!last).wrapping_add(first);
    encoded[1] = (encoded[0] ^ encoded[n - 1] ^ 254).wrapping_add(encoded[1]);
    let shifted = (encoded[1] << 3) | (encoded[1] >> 5);
    let fix2 = last.wrapping_sub(first) ^ (shifted ^ 2);
    encoded[2] = encoded[2].wrapping_add(fix2);
    for i in 0..n - 4 {
        let sh = (encoded[i + 2] << 3) | (encoded[i + 2] >> 5);
        let temp = sh ^ encoded[i + 1] ^ ((i + 3) as u8);
        encoded[i + 3] = (!temp).wrapping_add(encoded[i + 3]);
    }
    encoded[n - 1] ^= encoded[n - 2];
    let mut sum: u32 = 0;
    for item in &encoded[1..] {
        sum = sum.wrapping_add(*item as u32);
    }
    encoded[0] = ((encoded[0] ^ encoded[1]) as u32).wrapping_add(sum) as u8;
    encoded
}

fn medusa_v5_device_block(device_id: &str, env: &MedusaEnv, now_millis: i64) -> Vec<u8> {
    let d = env.device.as_ref().unwrap();
    let s = |tag: u32, value: &str| -> Vec<u8> {
        if value.is_empty() {
            proto_string(tag, NOT_SET)
        } else {
            proto_string(tag, value)
        }
    };
    let parts: Vec<Vec<u8>> = vec![
        proto_sint(1, 1),
        proto_string(3, APP_ID),
        proto_string(4, device_id),
        proto_string(5, NOT_SET),
        proto_string(6, NO_PERM),
        proto_sint(7, NO_PERM_INT),
        proto_sint(8, NO_PERM_INT),
        proto_sint(9, 2),
        proto_sint(10, NO_PERM_INT),
        proto_string(11, NOT_SET),
        proto_string(12, "Asia/Shanghai,8"),
        proto_string(13, "zh_CN"),
        proto_sint(14, 8),
        proto_float(16, d.storage_gb),
        proto_float(17, d.storage_free_gb),
        proto_float(18, d.memory_gb),
        proto_float(19, d.memory_free_gb),
        proto_float(20, d.storage_gb * 2.0),
        proto_float(21, d.storage_free_gb * 2.0),
        s(22, &d.os_version),
        proto_sint(23, 60),
        proto_sint(24, 10),
        proto_sint(25, d.install_millis),
        proto_sint(26, env.launch_millis + 540),
        proto_sint(27, d.install_millis),
        proto_sint(28, now_millis),
        proto_sint(29, 1),
        s(30, &d.model),
        s(31, &d.brand),
        proto_string(32, NOT_SET),
        proto_string(33, NOT_SET),
        proto_string(34, NOT_SET),
        s(35, &d.brand),
        proto_string(36, NOT_SET),
        proto_sint(38, 3),
        proto_sint(40, env.launch_millis),
    ];
    parts.concat()
}

fn medusa_v5_device(device_id: &str, env: &MedusaEnv) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&proto_sint(1, 1));
    out.extend_from_slice(&proto_string(3, APP_ID));
    out.extend_from_slice(&proto_string(4, device_id));
    for tag in 5..=40u32 {
        let part = match tag {
            5 | 6 | 11..=13 | 15 | 22 | 30..=37 => proto_string(tag, NOT_SET),
            7..=10 | 14 | 23..=25 | 27 | 29 | 38 => proto_sint(tag, UNSET_INT),
            16..=21 => proto_float(tag, UNSET_INT as f32),
            26 | 28 | 40 => proto_sint(tag, env.launch_millis),
            _ => Vec::new(),
        };
        out.extend_from_slice(&part);
    }
    out
}

fn medusa_v5_env(ts: u32, device_id: &str, env: &MedusaEnv, rnd: MedusaRandom) -> Vec<u8> {
    if env.device.is_some() {
        let mut uptime = (ts as i64) - env.launch_millis / 1000;
        if uptime < 1 {
            uptime = 1;
        }
        let version = env
            .device
            .as_ref()
            .map(|d| d.app_version.clone())
            .unwrap_or_default();
        let version = if version.is_empty() {
            NOT_SET.to_string()
        } else {
            version
        };
        let block = medusa_v5_device_block(
            device_id,
            env,
            (ts as i64) * 1000 + (rnd.message % 1000) as i64,
        );
        let parts: Vec<Vec<u8>> = vec![
            proto_sint(1, uptime),
            proto_string(6, MEDUSA_V5_ENV_VERSION),
            proto_sint(7, env.pid),
            proto_string(8, &env.channel),
            proto_bytes(12, &block),
            proto_empty(13),
            proto_string(14, &version),
            proto_sint(15, env.ppid),
            proto_sint(18, ts as i64 + env.clock18),
            proto_sint(19, ts as i64 + env.clock19),
            proto_sint(20, ts as i64 + env.clock20),
        ];
        return parts.concat();
    }
    let device = medusa_v5_device(device_id, env);
    let parts: Vec<Vec<u8>> = vec![
        proto_string(6, MEDUSA_V5_ENV_VERSION),
        proto_sint(7, env.pid),
        proto_string(8, &env.channel),
        proto_bytes(12, &device),
        proto_empty(13),
        proto_string(14, NOT_SET),
        proto_sint(15, env.ppid),
        proto_sint(18, ts as i64 + env.clock18),
        proto_sint(19, ts as i64 + env.clock19),
        proto_sint(20, ts as i64 + env.clock20),
    ];
    parts.concat()
}

pub fn medusa_v5_json(env: &MedusaEnv) -> String {
    let lp = serde_json::to_string(&env.lp).unwrap_or_else(|_| "\"\"".into());
    let fl = serde_json::to_string(&env.fl).unwrap_or_else(|_| "\"\"".into());
    format!(
        "{{\"cmr\":16777216,\"cmr2\":16777216,\"un_h\":{},\"vpn\":0,\"sts\":{},\"kd\":0,\"fkd\":{},\"pd\":{},\"lp\":{},\"fl\":{},\"dyn\":\"\",\"do\":0,\"tk\":true}}",
        env.un_h, env.sts, env.fkd, env.pd, lp, fl
    )
}

pub fn medusa_v5_message(
    input: &MedusaV5Input,
    device_id: &str,
    env: &MedusaEnv,
    rnd: MedusaRandom,
) -> Vec<u8> {
    const UNSET: i64 = 694367;
    let mut counters = concat(&[
        &proto_sint(1, UNSET),
        &proto_sint(2, UNSET),
        &proto_sint(3, UNSET),
        &proto_sint(5, UNSET),
    ]);
    let mut app_version = Vec::new();
    if env.device.is_some() {
        counters = concat(&[
            &proto_sint(1, next_medusa_count()),
            &proto_sint(2, 5),
            &proto_sint(3, UNSET),
            &proto_sint(5, UNSET),
        ]);
        app_version = proto_string(7, &env.device.as_ref().unwrap().app_version);
    }
    let ts = input.ts;
    let env_bytes = medusa_v5_env(ts, device_id, env, rnd);
    let json = medusa_v5_json(env);
    concat(&[
        &proto_bytes(1, &PLAYBACK_V5_MAGIC),
        &proto_sint(2, MEDUSA_V5_VERSION),
        &proto_sint(3, rnd.message as i64),
        &proto_string(4, APP_ID),
        &proto_string(5, device_id),
        &proto_string(6, PLAYBACK_V5_LICENSE),
        &app_version,
        &proto_string(8, MEDUSA_V5_SDK_VERSION),
        &proto_sint(9, MEDUSA_V5_SDK_CODE),
        &proto_bytes(10, &env.flags()),
        &proto_sint(12, ts as i64),
        &proto_bytes(13, &input.digest),
        &proto_bytes(14, &input.query_sm3[..6]),
        &proto_bytes(15, &counters),
        &proto_sint(17, ts as i64),
        &proto_string(20, "none"),
        &proto_sint(21, env.status),
        &proto_bytes(23, &env_bytes),
        &proto_string(24, &json),
    ])
}

pub fn seal_medusa_v5(
    message: &[u8],
    input: &MedusaV5Input,
    rnd: MedusaRandom,
    flags: &[u8],
) -> String {
    let ts = input.ts;
    let (hash, seed) = key_hash(&PLAYBACK_V5_SIGN_KEY, rnd.key);
    let mut transformed = Vec::new();
    transformed.extend_from_slice(flags);
    transformed.extend_from_slice(&xmxor(message, &hash));
    transformed.reverse();
    for i in 0..transformed.len() {
        transformed[i] ^= seed[(3 - (i & 3)) & 3];
    }
    let check = 0x18000001u32
        | (((input.query_sm3[0] & 63) as u32) << 14)
        | (((input.digest[0] & 63) as u32) << 8);
    let mut packed = Vec::new();
    packed.push(MEDUSA_V5_PACKED_HEAD);
    packed.extend_from_slice(&le32(rnd.packed));
    packed.extend_from_slice(&le32(check));
    packed.extend_from_slice(&transformed);
    packed.push((rnd.key >> 16) as u8);
    packed.push((rnd.key >> 24) as u8);
    let key = md5_raw(&PLAYBACK_V5_SIGN_KEY[..16]);
    let iv = md5_raw(&PLAYBACK_V5_SIGN_KEY[16..]);
    let cipher = AesV3::new_playback_v5(&key, ts);
    let encrypted = cipher.encrypt_playback_v5(&packed, &iv);
    let mut prefix = Vec::new();
    prefix.extend_from_slice(&le32(MEDUSA_V5_VERSION as u32));
    prefix.extend_from_slice(&PLAYBACK_V5_MAGIC);
    let time = le32(ts);
    for i in 0..prefix.len() {
        prefix[i] ^= time[i & 3];
    }
    let mut out = prefix;
    out.push(rnd.key as u8);
    out.push((rnd.key >> 8) as u8);
    out.push(0);
    out.push(1);
    out.extend_from_slice(&encrypted);
    base64::engine::general_purpose::STANDARD.encode(out)
}

pub fn assemble_medusa_v5(
    input: &MedusaV5Input,
    device_id: &str,
    env: &MedusaEnv,
    rnd: MedusaRandom,
) -> String {
    let message = medusa_v5_message(input, device_id, env, rnd);
    seal_medusa_v5(&message, input, rnd, &env.flags())
}

// ---------------------------------------------------------------------------
// x-gorgon and x-helios
// ---------------------------------------------------------------------------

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
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0usize;
    let mut j = 0usize;
    for value in data {
        i = (i + 1) & 255;
        let x = s[i];
        j = (j + x as usize) & 255;
        let y = s[j];
        s[i] = y;
        out.push(*value ^ s[(y as usize + y as usize) & 255]);
    }
    out
}

pub fn x_gorgon(
    query: &str,
    body: Option<&[u8]>,
    has_body: bool,
    khronos: u32,
    random: u32,
) -> String {
    x_gorgon_flags(
        query,
        body,
        has_body,
        khronos,
        random,
        &MEDUSA_EMULATOR_FLAGS,
    )
}

pub fn x_gorgon_flags(
    query: &str,
    body: Option<&[u8]>,
    has_body: bool,
    khronos: u32,
    random: u32,
    flags: &[u8; 8],
) -> String {
    let query_md5 = md5_raw(query.as_bytes());
    let mut body_md5 = [0u8; 16];
    if has_body {
        body_md5 = md5_raw(body.unwrap_or(&[]));
    }
    let mut input = Vec::with_capacity(20);
    input.extend_from_slice(&query_md5[..4]);
    input.extend_from_slice(&body_md5[..4]);
    input.extend_from_slice(&[0, 0, 0, 0]);
    input.extend_from_slice(&le32(MEDUSA_V5_SDK_CODE as u32));
    input.extend_from_slice(&be32(khronos));
    let key = [
        0x4a,
        flags[0],
        0x16,
        ((random >> 8) & 255) as u8,
        0x47,
        0x6c,
        flags[1],
        (random & 255) as u8,
    ];
    let mut out = rc4_gorgon(&input, &key);
    let n = out.len();
    for i in 0..n {
        let value = out[i];
        let swapped = (value >> 4) | (value << 4);
        let next = if i + 1 < n { out[i + 1] } else { out[0] };
        out[i] = !(reverse_bits(next ^ swapped) ^ 20);
    }
    let mut result = vec![
        0x84,
        0x04,
        (random & 255) as u8,
        ((random >> 8) & 255) as u8,
        flags[0],
        flags[1],
    ];
    result.extend_from_slice(&out);
    hex_encode(&result)
}

pub fn helios_v5(ts: u32, random: u32) -> String {
    let mut input = le32(random).to_vec();
    input.extend_from_slice(APP_ID.as_bytes());
    let seed = md5_raw(&input);
    let ascii = hex_encode(&seed).into_bytes();
    let words = [
        u64::from_le_bytes(ascii[0..8].try_into().unwrap()),
        u64::from_le_bytes(ascii[8..16].try_into().unwrap()),
        u64::from_le_bytes(ascii[16..24].try_into().unwrap()),
        u64::from_le_bytes(ascii[24..32].try_into().unwrap()),
    ];
    let table = diffuse(&words);
    let mut text = format!("{ts}-{PLAYBACK_V5_LICENSE}-{APP_ID}").into_bytes();
    let padding = 16 - text.len() % 16;
    text.extend(std::iter::repeat(padding as u8).take(padding));
    let mut out = le32(random).to_vec();
    for at in (0..text.len()).step_by(16) {
        let mut a = u64::from_le_bytes(text[at..at + 8].try_into().unwrap());
        let mut b = u64::from_le_bytes(text[at + 8..at + 16].try_into().unwrap());
        for key in table.iter().take(34) {
            b = *key ^ a.wrapping_add(ror64(b, 8));
            a = b ^ ror64(a, 61);
        }
        out.extend_from_slice(&a.to_le_bytes());
        out.extend_from_slice(&b.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(out)
}

fn diffuse(words: &[u64; 4]) -> Vec<u64> {
    let mut table = vec![words[0]];
    let mut b0 = words[0];
    let mut b8 = words[1];
    let mut queue = vec![words[2], words[3]];
    for i in 0..34u64 {
        let mut x8 = ror64(b8, 8).wrapping_add(b0);
        x8 ^= i;
        queue.push(x8);
        x8 ^= ror64(b0, 61);
        table.push(x8);
        b0 = x8;
        b8 = queue.remove(0);
    }
    table
}

// ---------------------------------------------------------------------------
// Request signing
// ---------------------------------------------------------------------------

const UNRESERVED: &str = "-_.!~*'()";

pub fn encode_component(s: &str) -> String {
    let mut out = String::new();
    for &c in s.as_bytes() {
        if c.is_ascii_alphanumeric() || UNRESERVED.as_bytes().contains(&c) {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

pub fn encode_query(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", encode_component(k), encode_component(v)))
        .collect::<Vec<_>>()
        .join("&")
}

pub fn query_value(query: &str, name: &str) -> String {
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        if k == name {
            return v.into_owned();
        }
    }
    String::new()
}

pub fn playback_aid(query: &str) -> String {
    let aid = query_value(query, "aid");
    if aid.is_empty() {
        "1967".to_string()
    } else {
        aid
    }
}

fn sign_request(
    path: &str,
    pairs: &[(String, String)],
    now_millis: i64,
    device_id: &str,
    version_name: &str,
    body: Option<&[u8]>,
    entropy: Option<&Entropy>,
) -> (String, BTreeMap<String, String>) {
    let _ = (path, version_name);
    let ent = if let Some(e) = entropy {
        e.clone()
    } else {
        draw_entropy(now_millis)
    };
    let has_body = body.is_some();
    let base = now_millis.max(0) as u64;
    let mut query = String::new();
    let mut ticket = base;
    let mut khronos = (ticket / 1000) as u32;
    let mut medusa_in: Option<MedusaV5Input> = None;
    for offset in 0..256u64 {
        ticket = base + offset;
        khronos = (ticket / 1000) as u32;
        let mut with_ticket = pairs.to_vec();
        with_ticket.push(("ts".to_string(), khronos.to_string()));
        with_ticket.push(("_rticket".to_string(), ticket.to_string()));
        query = encode_query(&with_ticket);
        if let Some(input) = new_medusa_v5_input(&query, body, khronos) {
            medusa_in = Some(input);
            break;
        }
    }
    let medusa_in = medusa_in.unwrap_or_else(|| {
        new_medusa_v5_input(&query, body, khronos).unwrap_or(MedusaV5Input {
            query_sm3: sm3_sum(query.as_bytes()),
            body_md5: if let Some(b) = body {
                md5_raw(b)
            } else {
                [0u8; 16]
            },
            digest: [0u8; 20],
            ts: khronos,
        })
    });
    let env = request_medusa_env(&query, device_id);
    let mut headers = BTreeMap::new();
    headers.insert(
        "Accept".into(),
        "application/json; charset=utf-8,application/x-protobuf".into(),
    );
    headers.insert("x-xs-from-web".into(), "0".into());
    headers.insert("x-ss-req-ticket".into(), ticket.to_string());
    headers.insert("x-tt-request-tag".into(), "t=0;n=0".into());
    headers.insert("sdk-version".into(), "2".into());
    headers.insert("passport-sdk-version".into(), "50561".into());
    headers.insert("x-vc-bdturing-sdk-version".into(), "3.7.2.cn".into());
    headers.insert("x-khronos".into(), khronos.to_string());
    headers.insert(
        "x-ladon".into(),
        base64::engine::general_purpose::STANDARD.encode(be32(khronos)),
    );
    headers.insert(
        "x-argus".into(),
        base64::engine::general_purpose::STANDARD.encode(le32(khronos)),
    );
    headers.insert(
        "x-gorgon".into(),
        x_gorgon_flags(
            &query,
            body,
            has_body,
            khronos,
            ent.gorgon_random,
            &env.flags(),
        ),
    );
    headers.insert("x-helios".into(), helios_v5(khronos, ent.helios_random));
    headers.insert(
        "x-medusa".into(),
        assemble_medusa_v5(&medusa_in, device_id, &env, ent.medusa_random()),
    );
    headers.insert("x-tt-dt".into(), String::new());
    if let Some(body) = body {
        headers.insert(
            "Content-Type".into(),
            "application/json; charset=UTF-8".into(),
        );
        headers.insert(
            "x-ss-stub".into(),
            hex_encode(&md5_raw(body)).to_uppercase(),
        );
    }
    (query, headers)
}

pub fn sign_get(
    pairs: &[(String, String)],
    now_millis: i64,
    device_id: &str,
    version_name: &str,
    entropy: Option<&Entropy>,
) -> (String, BTreeMap<String, String>) {
    sign_request(
        "/reading/bookapi/search/tab/v",
        pairs,
        now_millis,
        device_id,
        version_name,
        None,
        entropy,
    )
}

pub fn sign_post(
    path: &str,
    pairs: &[(String, String)],
    now_millis: i64,
    device_id: &str,
    version_name: &str,
    body: &[u8],
    entropy: Option<&Entropy>,
) -> (String, BTreeMap<String, String>) {
    sign_request(
        path,
        pairs,
        now_millis,
        device_id,
        version_name,
        Some(body),
        entropy,
    )
}

pub fn sign_playback_post(
    path: &str,
    pairs: &[(String, String)],
    now_millis: i64,
    device_id: &str,
    version_name: &str,
    body: &[u8],
    entropy: Option<&Entropy>,
) -> (String, BTreeMap<String, String>) {
    let (query, mut headers) = sign_request(
        path,
        pairs,
        now_millis,
        device_id,
        version_name,
        Some(body),
        entropy,
    );
    let khronos: u32 = headers
        .get("x-khronos")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body_md5 = if !body.is_empty() {
        md5_raw(body)
    } else {
        [0u8; 16]
    };
    let aid = playback_aid(&query);
    let mut random_bytes = [0u8; 4];
    use rand::RngCore;
    rand::thread_rng().fill_bytes(&mut random_bytes);
    let nonce = u32::from_le_bytes(random_bytes);
    headers.insert(
        "x-argus".into(),
        argus_header(
            &query,
            &body_md5,
            khronos,
            nonce,
            &aid,
            &query_value(&query, "device_id"),
            &query_value(&query, "iid"),
        ),
    );
    rand::thread_rng().fill_bytes(&mut random_bytes);
    let ladon_nonce = u32::from_le_bytes(random_bytes);
    headers.insert("x-ladon".into(), ladon_header(khronos, ladon_nonce, &aid));
    headers.remove("x-medusa");
    (query, headers)
}

pub fn argus_header(
    query: &str,
    body_md5: &[u8; 16],
    ts: u32,
    nonce: u32,
    aid: &str,
    device_id: &str,
    install_id: &str,
) -> String {
    let body_hash = sm3_sum(body_md5);
    let query_bytes: Vec<u8> = if query.is_empty() {
        vec![0u8; 16]
    } else {
        query.as_bytes().to_vec()
    };
    let query_hash = sm3_sum(&query_bytes);
    let counters = concat(&[
        &pb_varint(1, 1),
        &pb_varint(2, 1),
        &pb_varint(3, 1),
        &pb_varint(7, 0xc792eccc),
    ]);
    let device = concat(&[
        &pb_string(1, "NX551J"),
        &pb_varint(2, 8196),
        &pb_varint(4, 0x80e0d800),
    ]);
    let bean = concat(&[
        &pb_varint(1, 1077940818),
        &pb_varint(2, 2),
        &pb_varint(3, nonce as u64),
        &pb_string(4, aid),
        &pb_string(5, device_id),
        &pb_string(6, PLAYBACK_LICENSE_ID),
        &pb_string(7, &query_value(query, "version_name")),
        &pb_string(8, "v04.04.05-ov-android"),
        &pb_varint(9, 134744640),
        &pb_bytes(10, &[0u8; 8]),
        &pb_varint(11, 0),
        &pb_varint(12, (ts.wrapping_shl(1)) as u64),
        &pb_bytes(13, &body_hash[..6]),
        &pb_bytes(14, &query_hash[..6]),
        &pb_bytes(15, &counters),
        &pb_string(16, install_id),
        &pb_string(20, "none"),
        &pb_varint(21, 738),
        &pb_bytes(23, &device),
        &pb_varint(25, 2),
    ]);
    let mut plain = pkcs7(&bean);
    simon_encrypt(&mut plain);
    let mut frame = Vec::new();
    frame.extend_from_slice(&ARGUS_MASK);
    frame.extend_from_slice(&plain);
    frame.extend_from_slice(&ARGUS_TAIL);
    for i in ARGUS_MASK.len()..frame.len() {
        frame[i] ^= ARGUS_MASK[i % ARGUS_MASK.len()];
    }
    frame.reverse();
    let mut with_marker = frame;
    with_marker.extend_from_slice(&[0x61, 0x6f]);
    let frame = pkcs7(&with_marker);
    let encrypted = aes128_cbc_encrypt(&ARGUS_AES_KEY, &ARGUS_AES_IV, &frame);
    let mut out = vec![0xf2, 0x81];
    out.extend_from_slice(&encrypted);
    base64::engine::general_purpose::STANDARD.encode(out)
}

pub fn ladon_header(ts: u32, nonce: u32, aid: &str) -> String {
    let seed = le32(nonce);
    let mut digest_input = seed.to_vec();
    digest_input.extend_from_slice(aid.as_bytes());
    let digest = md5_raw(&digest_input);
    let hex_key = hex_encode(&digest).into_bytes();
    let mut keys = [0u64; 34];
    let mut k = u64::from_le_bytes(hex_key[0..8].try_into().unwrap());
    let mut pending = [
        u64::from_le_bytes(hex_key[8..16].try_into().unwrap()),
        u64::from_le_bytes(hex_key[16..24].try_into().unwrap()),
        u64::from_le_bytes(hex_key[24..32].try_into().unwrap()),
    ];
    for i in 0..34usize {
        keys[i] = k;
        let x = ror64(pending[0], 8).wrapping_add(k) ^ (i as u64);
        pending = [pending[1], pending[2], x];
        k = x ^ k.rotate_left(3);
    }
    let text = format!("{ts}-{PLAYBACK_LICENSE_ID}-{aid}");
    let mut plain = pkcs7(text.as_bytes());
    for at in (0..plain.len()).step_by(16) {
        let mut a = u64::from_le_bytes(plain[at..at + 8].try_into().unwrap());
        let mut b = u64::from_le_bytes(plain[at + 8..at + 16].try_into().unwrap());
        for rk in keys.iter() {
            b = *rk ^ a.wrapping_add(ror64(b, 8));
            a = b ^ a.rotate_left(3);
        }
        plain[at..at + 8].copy_from_slice(&a.to_le_bytes());
        plain[at + 8..at + 16].copy_from_slice(&b.to_le_bytes());
    }
    let mut out = seed.to_vec();
    out.extend_from_slice(&plain);
    base64::engine::general_purpose::STANDARD.encode(out)
}

fn simon_key_schedule() -> [u64; 72] {
    let mut k = [0u64; 72];
    for i in 0..4 {
        k[i] = u64::from_le_bytes(ARGUS_SIGN_KEY[i * 8..i * 8 + 8].try_into().unwrap());
    }
    const Z: u64 = 0x3dc94c3a046d678b;
    for i in 4..72 {
        let mut x = ror64(k[i - 1], 3) ^ k[i - 3];
        x ^= ror64(x, 1);
        k[i] = !k[i - 4] ^ x ^ ((Z >> ((i - 4) % 62)) & 1) ^ 3;
    }
    k
}

fn simon_encrypt(plain: &mut [u8]) {
    let keys = simon_key_schedule();
    for at in (0..plain.len()).step_by(16) {
        let mut a = u64::from_le_bytes(plain[at..at + 8].try_into().unwrap());
        let mut b = u64::from_le_bytes(plain[at + 8..at + 16].try_into().unwrap());
        for rk in keys.iter() {
            let next_a = b;
            let next_b = a ^ (b.rotate_left(1) & b.rotate_left(8)) ^ b.rotate_left(2) ^ *rk;
            a = next_a;
            b = next_b;
        }
        plain[at..at + 8].copy_from_slice(&a.to_le_bytes());
        plain[at + 8..at + 16].copy_from_slice(&b.to_le_bytes());
    }
}

pub fn sign_playback_v5(
    pairs: &[(String, String)],
    now_millis: i64,
    body: Option<&[u8]>,
    entropy: Option<&Entropy>,
) -> Result<(String, BTreeMap<String, String>), String> {
    if now_millis < 0 {
        return Err("playback V5 timestamp is negative".into());
    }
    let ts = (now_millis / 1000) as u32;
    let body_md5 = if body.is_some() {
        md5_raw(body.unwrap_or(&[]))
    } else {
        [0u8; 16]
    };
    let mut with_ticket = pairs.to_vec();
    let mut slot = None;
    for (i, (k, _)) in with_ticket.iter().enumerate() {
        if k == "_rticket" {
            slot = Some(i);
            break;
        }
    }
    let slot = slot.unwrap_or_else(|| {
        with_ticket.push(("_rticket".to_string(), String::new()));
        with_ticket.len() - 1
    });
    for offset in 0..1024i64 {
        with_ticket[slot].1 = (now_millis + offset).to_string();
        let query = encode_query(&with_ticket);
        let Some(medusa_in) = new_medusa_v5_input(&query, body, ts) else {
            continue;
        };
        let ent = if let Some(e) = entropy {
            e.clone()
        } else {
            draw_entropy(now_millis)
        };
        let mut headers = BTreeMap::new();
        headers.insert("x-khronos".into(), ts.to_string());
        headers.insert("x-helios".into(), helios_v5(ts, ent.helios_random));
        let device_id = query_value(&query, "device_id");
        headers.insert(
            "x-medusa".into(),
            assemble_medusa_v5(
                &medusa_in,
                &device_id,
                &request_medusa_env(&query, &device_id),
                ent.medusa_random(),
            ),
        );
        if let Some(body) = body {
            headers.insert(
                "Content-Type".into(),
                "application/json; charset=utf-8".into(),
            );
            headers.insert(
                "x-ss-stub".into(),
                hex_encode(&md5_raw(body)).to_uppercase(),
            );
        }
        return Ok((query, headers));
    }
    Err("playback V5 signing branch unavailable".into())
}

// ---------------------------------------------------------------------------
// Tests and SDK vectors
// ---------------------------------------------------------------------------

#[cfg(test)]
mod vectors {

    use super::*;

    const HEADERS_V5_TSV: &str = r###"# x-gorgon and x-helios from libmetasec_ml.so v04.10.03 (openhongguo-signer).
# Tab-separated: url, body hex or -, timestamp, x-gorgon, x-helios. The randoms are in the headers.
https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v?query=abc&aid=8662&device_id=1234567890123456&iid=1234567890123457&version_code=74332&version_name=7.4.3.32&ts=1763460000&_rticket=1763460000138	-	1763460000	8404404e0800f6030cd5f47e8608297fb2ddb2c48bc2b0975826	1XzNUi2r8kKRJQp9+56mJPL82zIHMvzd1XnT6Xd8B/srJo8r
https://api5-normal-sinfonlinea.fqnovel.com/novel/player/multi_video_model/player/v1?aid=8662&device_id=1234567890123456&iid=1234567890123457&version_name=7.4.3.32&device_platform=android&_rticket=1763460000123	7b2264725f7363656e65223a22706c61796572222c226d697865645f766964656f5f69645f6d6170223a7b2231303034223a5b2237343231303532363138383439363637225d7d7d	1763460000	8404004e0800b3e42f1f2a722d543b923da09c55ea6256937041	AhIPa+9QUH5Hm3IP8fv16LbOaFXjl1vSLBMJYZNhyrlBeEGg
https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v?query=abc&aid=8662&device_id=1234567890123456&iid=1234567890123457&version_code=74332&version_name=7.4.3.32&ts=1763460001&_rticket=1763460001144	-	1763460001	8404404e0800852e6f48f47e8608297fb2ddb2c48bc2b097d8e0	1XzNUrgMYejk2RozoF2qEYt3mlQHMvzd1XnT6Xd8B/srJo8r
https://api5-normal-sinfonlinea.fqnovel.com/novel/player/multi_video_model/player/v1?aid=8662&device_id=1234567890123456&iid=1234567890123457&version_name=7.4.3.32&device_platform=android&_rticket=1763460001128	7b2264725f7363656e65223a22706c61796572222c226d697865645f766964656f5f69645f6d6170223a7b2231303034223a5b2237343231303532363138383439363637225d7d7d	1763460001	8404004e080055429b522a722d543b923da09c55ea625693f02e	AhIPa0x+fsdpECp21cDYTIUXiFvjl1vSLBMJYZNhyrlBeEGg
https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v?query=abc&aid=8662&device_id=1234567890123456&iid=1234567890123457&version_code=74332&version_name=7.4.3.32&ts=1763460002&_rticket=1763460002128	-	1763460002	8404404e08002593bc1cf47e8608297fb2ddb2c48bc2b09718e9	1XzNUm3MZ1tsWiUNZCGVLm/AYxYHMvzd1XnT6Xd8B/srJo8r
https://api5-normal-sinfonlinea.fqnovel.com/novel/player/multi_video_model/player/v1?aid=8662&device_id=1234567890123456&iid=1234567890123457&version_name=7.4.3.32&device_platform=android&_rticket=1763460002125	7b2264725f7363656e65223a22706c61796572222c226d697865645f766964656f5f69645f6d6170223a7b2231303034223a5b2237343231303532363138383439363637225d7d7d	1763460002	8404004e080001b7603e2a722d543b923da09c55ea6256933008	AhIPayt/we3w/EDyzGwRlthUNxHjl1vSLBMJYZNhyrlBeEGg
https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v?query=abc&aid=8662&device_id=1234567890123456&iid=1234567890123457&version_code=74332&version_name=7.4.3.32&ts=1763460003&_rticket=1763460003126	-	1763460003	8404404e0800f0df30fff47e8608297fb2ddb2c48bc2b097984a	1XzNUu08DYj5LgUsc2WcDg6ZmWkHMvzd1XnT6Xd8B/srJo8r
https://api5-normal-sinfonlinea.fqnovel.com/novel/player/multi_video_model/player/v1?aid=8662&device_id=1234567890123456&iid=1234567890123457&version_name=7.4.3.32&device_platform=android&_rticket=1763460003125	7b2264725f7363656e65223a22706c61796572222c226d697865645f766964656f5f69645f6d6170223a7b2231303034223a5b2237343231303532363138383439363637225d7d7d	1763460003	8404004e08009f78398e2a722d543b923da09c55ea625693b079	AhIPa9c1r45vVWe3LCrnFUjT/OPjl1vSLBMJYZNhyrlBeEGg"###;
    const MEDUSA_V5_TSV: &str = r###"# x-medusa from libmetasec_ml.so v04.10.03 (openhongguo-signer, clock and rand pinned).
# Tab-separated: url, body hex or -, timestamp, device id, MedusaEnv JSON, MedusaRandom JSON, x-medusa.
https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v?query=abc&aid=8662&device_id=1234567890123456&iid=1234567890123457&version_code=74332&version_name=7.4.3.32&ts=1763460000&_rticket=1763460000138	-	1763460000	1234567890123456	{"PID":4321,"PPID":1234,"LaunchMillis":1763460000000,"Clock18":766353820,"Clock19":16,"Clock20":-1072050540,"Channel":"xiaomi_8662_64","UnH":2398682137,"Fkd":655280453,"Pd":-1533169987,"Sts":27,"Lp":"2|520830913092|521433182354|2078052786776|1081701896","Fl":"0|0|2523408538|2586339478|997724116|0|0|0|0|606600138"}	{"Message":1327614909,"Key":1605379809,"Packed":1001584842}	pUMcaY0IU6PpNhEqn/ayRYIu0D/hJgABRIrq+LI7gWQLGIrRvAIIPwSXY9xA3M0E2DfldWKZ0dNtJpq3/O6lCC/rYMalYwB5VPLIpQWzunlq8h4lnmaPVTR1Z4bDYEHmDyCuPQMxfkZZTk1LQo4HAtS2KNlaqkq306h/To6qmH0vF0xyU5xSU3yy9LDS1OxcdFbP+rlIaYwlvSOUhRhHuWAbtwZ4qLo8FvEVQuWCX4uYf4Rj7/PKXrApRWNcF1+Z0IeLLAG+cHSX+sbqYif945ozQAgxYUXTPTERSltPJNcey7Ps3SMlj/dCFl48alFLxzUew6nBaS8w1SOC1EAonbrPltODKv+DUFOj1tx4aHEWADWj4E/ipj9E+bd8nMhjnMPBgqjnqlO5s6pUJR3/JcvUwwqmS8ImnnULgtllXlDWfxUvM/89fJNrJzLfLkzYatioYaVYH0lOyJREvSCdRFo1grn2+suaRJtZcekR7OkV2EFbpLgUkZO/T7LS9hsoCSsbq+lT5v+z53K0hBBa9MET+tX2f86CL8RXNbUPXDO1rUzxEOfEehm0rKMI0UWnOqYU0aaY6GUcE//7ffq4L55UFtGkEAkyGFlQsP0KMQhZu7zW5fDkvB60mOKxxPBDOZbIJ8zvTgzn0jPUJgX8NlnxlSx8stNMH0/hDrl5WrqsAdqBTSyJUcOx4dX094SBvR9mZOQRelU77oHBKf37IzFcTacrwBdjx3ddfXYdCzOMqihPLQSSfy9C8LIRRVVxS8j0uFnGwNmJTv8+Ynx8qQ6JpGe24PLk1nHFc8kVjRe6hnDaB/7hZu06VJJHq0aq49tDNiIK6UPB8Wjif/eS41nrUIIA5IHpPhmkK4JdiUePTkfvEvt/2EWLL/HRLPCTNOnqtyWadxrPUlM9IV+M0mVh1PgDiJBMcFyMl0ekhWpJywqjA+Z+9L1WYe+n+7LvR0lvbCf3WKQXOr+HHYGJQxnkLl306VKNonfTG9E0QQIYPLxqnpgQvNIZ/3QAeUudj8iYZIqyJJaHH1IciJLmZK1+mSnrnAZsR4VRjml9CepK80iHPtWPYcU8rVJ/zZOExHNFhA5lL+JE9kLY9xbixCfEeuQq145bfxX/+n8V//KwXw==
https://api5-normal-sinfonlinea.fqnovel.com/novel/player/multi_video_model/player/v1?aid=8662&device_id=1234567890123456&iid=1234567890123457&version_name=7.4.3.32&device_platform=android&_rticket=1763460000123	7b2264725f7363656e65223a22706c61796572222c226d697865645f766964656f5f69645f6d6170223a7b2231303034223a5b2237343231303532363138383439363637225d7d7d	1763460000	1234567890123456	{"PID":4321,"PPID":1234,"LaunchMillis":1763460000000,"Clock18":766353820,"Clock19":16,"Clock20":-1072050540,"Channel":"xiaomi_8662_64","UnH":2398682137,"Fkd":655280453,"Pd":-1533169987,"Sts":27,"Lp":"2|520830913092|520830913496|2078052786776|1081701888","Fl":"0|0|2523408538|2586339478|997724116|0|0|0|0|128"}	{"Message":593892428,"Key":1766845771,"Packed":594242347}	pUMcaY0IU6PpNhEqn/ayRYIu0D9L7QABhMorY3sngegLGIgR4YFibk1VRSVB64KWQv5NeyMM9+ci3qxvrac5V3Fx+oJuDjVnrhiEXB07KZU62wcAI2XJQCpXyC6o38auWTPBal0BKj9HHJ7ux9CfpQy+YBuvUv8CuZcDaya9O93D12ZgcuBJvUgKD0UXzBQyHfq1efCGULF39Opqa60gmc0k3WPhnCe3bpinPT32c4rItYIKuRcoL+wxoo/VBjzv8E99XNjHm7vG+E5DyNw0cuJoEJ9WwhpA7vXkkvmtGCwM64FhCo3OmnEV2ZkmlOn1UvZH9JTgxGjWambVDGb442Ui9Pgzg5vQK5cf9bxaVodPaM+ZRnJkZ7u1N28hs+chcaVh/qKAVHBOFLzNRIDrol8cPMG8SxWIfPN+LRS+9HEVURcbMZoVA4iZrPmhlUzxv9uYXBP9swk0nmxdIvwN4X9c7azgAh/ZhktNK+Yq7EzsJS82KZyjiiRyIQcQMipI7+s3gDkFWGwRQkEfdoPh5LDffyar4NkLhBXh0qgfGIEPDou6RCsC+LhyeNZ0QhHKnW2oeFybn9tN/IjwSV2eEwlptB8b6n56v9jSjg2lV3uYc/suFIT/Khkj4VaCXjqmdPKYijqQLOO6YtvbkzCzAS3waVHq3aNKc75HdaEp03aH7XJyHVITsUraNM92bJVF8kRgOCMYenYmpl1vuaK4LN6jIk34saK7QAj/vc+5sKfx3FSmNii98I+7xCniWPLK7W3YtyZ1F6wmcqNbuH7dl8Z2S0iNXB/s5wTvfbJhzG1QqBdAoQXBc43o4lm8vnztv2f6SZWy0NCSIyFTqMdxyJnhoBXnD54ZhL0f5Oazdbrs680AAg2x8FqMfPxRJ9tzkumcHxW+Ad/n30+jLJ/Oo9S445OkzHD1EfugY3MwhDc6SE8NOKMy4AG7WhdwbI9B4ZBXioZLK0YBieRxZHnWtZvb1UJ0tXPlSl2KBo0xTCxpEI4jbdES3wMR3/cptl8m2p6dEt3OC/EzeWV9VwNiDfrYkMgKIKM/PrnpycLkc3Kg9yPaXNs1td9/1uNRr03rPbUvCdpEc/n6+g94/cVO9o4d//2H2//9h9NPaQ==
https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v?query=abc&aid=8662&device_id=1234567890123456&iid=1234567890123457&version_code=74332&version_name=7.4.3.32&ts=1763460001&_rticket=1763460001144	-	1763460001	1234567890123456	{"PID":4321,"PPID":1234,"LaunchMillis":1763460001000,"Clock18":766353820,"Clock19":16,"Clock20":-1072050540,"Channel":"xiaomi_8662_64","UnH":2398682137,"Fkd":4083905108,"Pd":399276915,"Sts":27,"Lp":"2|520830913092|521433182338|2078052788144|1081701896","Fl":"0|0|2523409778|1915578518|124225872|0|0|0|0|606600154"}	{"Message":1327614909,"Key":1605379809,"Packed":1001584842}	pEMcaYwIU6PoNhEqnvayRYMu0D/hJgAB6Irq8KI7AVIBGPmCpIjVXKgkMqd7XwXe11i+uuRt9e+4JU3J7fPtJjfYwAZiJkj7CWloOWA70qf07Vo861/Ko1elw/gNgylDuyVRBObSpXxxADkgPMFqI3G3xPxekJ5McHUQXAxLKERmgeGPMoNIej6I4hHsRVT+0hSYXAg4492q67AMIzlhnGRc0fDOuhla+LQ8Sr/f4jZmZlxwPoGJMQsWeqFOQm9kzrMtPmIcVygLXWyXPqU0JPzCLN86d02G7gUCzSe0pgt6a3DQzjz9RdkKVEYPeJ8QSh/BIFCiWtRMiO+EoRa+Xk8uDWy4w7R9eG+osf0XfaMuPO16Vwx2QL0pEcie6UC5M2cMU2qpm69uhkl/nu7uuT8YGGtHJBmIkYSWHLeDRrmw+h4PJKDXfTCInM2qE2nNJLCsavigbEm4YG7ot8O5hyliyFF6AZGWY4Gpz22cBTj1AW6YiJ9A3xTiJVcmyVcwhEDer41zgj9QR5EIB68pEd7BcNAhwwdbmTez5kbks5Ywa+b9zwIr0zRZ39TBdabfWYqVyqQiMg4Q2aRkK+rrhu0ZqsKhMh6v4Py0cU7RPcxiKSLTtmA+2WovEVS6ZeVPbT9Ieb8tpJq4jRvFh/zTd7uoOGskrIpzWFUPVBwZJeKU54RSKFNYy9lkUK7fdpzBpojC95UMQrqddSK4ArpBonqOLdVZhtKM/LxPJ5dP5wE4Pllr/Ka14zdp0JcaP4iyoVPzK8WU/9ELreM6L+3CzG5mOvvl2esGybT1PvKMG8/ve0MlClCSRCIZA85XWOgjAFA5kRQfUrbGOdRMf05eAZvQ9osvgfh8BCKyp/V1RAJfihASta53yMzIrSHVZj5dkg2ryJ6DQtBZTDRRYTzbiWjLvRLFDVoh3vBGmoBPu8sOKyc3WLO5Buuw5MX0mOS9JhiAtFKT1MNM3dAWjRYqS3nwgYVM4NTCU5SjDsmDTkquWT9CYDfK2EGQHf1MI2Ji6iG8qcCydSJWfHwN3U5mFj9RFgmVB/LLbRkaLrbK5qMG/dsEq/plBLId0aFFOdZ6FheDD23aDGRR6CYxYXOo32Fi5WW3ut36fxX/+n8V97Bf
https://api5-normal-sinfonlinea.fqnovel.com/novel/player/multi_video_model/player/v1?aid=8662&device_id=1234567890123456&iid=1234567890123457&version_name=7.4.3.32&device_platform=android&_rticket=1763460001128	7b2264725f7363656e65223a22706c61796572222c226d697865645f766964656f5f69645f6d6170223a7b2231303034223a5b2237343231303532363138383439363637225d7d7d	1763460001	1234567890123456	{"PID":4321,"PPID":1234,"LaunchMillis":1763460001000,"Clock18":766353820,"Clock19":16,"Clock20":-1072050540,"Channel":"xiaomi_8662_64","UnH":2398682137,"Fkd":4083905108,"Pd":399276915,"Sts":27,"Lp":"2|520830913092|520830913496|2078052788144|1081701888","Fl":"0|0|2523409778|1915578518|124225872|0|0|0|0|128"}	{"Message":593892428,"Key":1766845771,"Packed":594242347}	pEMcaYwIU6PoNhEqnvayRYMu0D9L7QAB84oLa3sngbkHWFfOnx6tdOk54RIt6hck6RBMu4X2p8RKw10bDN2ENbjcz4NIBQbicyY6PKn9KkpWtlPoMdrnTzDR9IbIM5DxZCR1URF/5BZVYE5rKrsYITfumfroCGcRKacwjS0YvEEnD2eetSMBNnwpaov/8u8UXCUrquD4062UzECfTIRvvnxMDbvjAoHG6TRvyQOA933r6kUtLkHmqhMOo/ZurSgp41CVVXnIgWsn5Mz0ortIcR7Fk8rAvELRqgF99QoA1/5ZWOv5GZqkvYL6tUG1I9TKru8BwWYnNaO4R+DxtizdhSC3PiciMT5uk7XCd3ppQPkmpuAhkVcRJgOy1pJuL0e3ZJia2/MsQSPAsgrdMwifnmui/GqgA0L9BbTO/vvxlr4Iw/8ReN3nVvWimRbwN49KJq+BF2Ei4llmvxbgeK5k48eYgqwUpg/6jhW2PT6BCAXDGCx0Od2Yl9YT3Y6Z9JqMuBbg5GKw3dRSM4yxz9tZzmjgz+s0UtQSSI8AVHwAHZnLU6xpOogUklOEI1W8hP5opMX1ZTB+TafBp9+SAmaP1z+XKKJr7we1t9SrftJIdHDs6uKAS9ONF2PGFcNjoeVSbW1yUY8F3PbDvT0Omjb5Vuysyf9+lFx7QgVIi1SXiFF0Vlm7SywXKItO0HM20blwfhR/D/qG5P/9wpjyEXsSlrC1zfs5Crmdm//0tYHQOFufUFMFLVdAcQd9e2HnO+XQL24Huni5El+jDk8fzwI0C/oIfbwZbyt9ZvqYh82XlwbBzISPSxxy8GMfgsLB8xgEnRxefokOMGSWtJgYep3UPJy+Riipa2qdVbznL0FEoMTxPpc2+AuOBBmhS23s8kLtHwiOU+qQSRcGeJZIqAGyKarWu9BYjDJF/YZyZbQ2HXNx0d2QyrYMuFOGgk/lCEynCCc+ELqhP6I0SDzqbT90X6vzZ4V/UMX0OUkf1hZCTVKxLjf1cGGhES6fKN/31pG35fVJFysC5KtTtacV1f8AW2drTw9zJ4r5/G+YioqEg3CvJB7Nhe7zXFBi0mu2/VdCS6ndYmgYIlMXRyT8gp1FSkDb//2H2//9j09p
https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v?query=abc&aid=8662&device_id=1234567890123456&iid=1234567890123457&version_code=74332&version_name=7.4.3.32&ts=1763460002&_rticket=1763460002128	-	1763460002	1234567890123456	{"PID":4321,"PPID":1234,"LaunchMillis":1763460002000,"Clock18":766353820,"Clock19":16,"Clock20":-1072050540,"Channel":"xiaomi_8662_64","UnH":2398682137,"Fkd":4237714359,"Pd":1431201792,"Sts":27,"Lp":"2|520830913092|521433182386|2078052793224|1081701896","Fl":"0|0|2523410762|1244752022|535117877|0|0|0|0|606600170"}	{"Message":1327614909,"Key":1605379809,"Packed":1001584842}	p0McaY8IU6PrNhEqnfayRYAu0D/hJgABu4rq8LI/geMLWLHKbAVQ/sKiKipeevoF/kEPJML1kmt4+EAmvnMXfINSYt6bnqVPDhKVJxY1KWW0JuWGCDG/P1cQTyv2LsywxhDId0fVbTqrZWiPUdZkSagUMq4r8u+kcESFDUIBAdo4gOSavJ+D2PErTcSoD214J5RJIxmYjt06UNuPOtFXuvrcTodeHyBt8se6DAJzQ56dSGF4aLQbq0jZWDphGTbc0px8XcmvAOIzbdbRW09nFVbBmLQ8XbsY6Qx2q6m5oSGUbS5bxRxkrr6nw2TeA6R92j8ylAd73ji+8qtvMyhop6r9NDUaDHW5Hq93zCD9SOuiL/jgucaHBpGRAQPRXTP9H00oT2+aCOOeev+1nyvAlhGRp2rBEDMOTuuvRYP8aHidXT9cXqOIhaHDVMETxUd1AjZ3ydFDGxKQ9bs+tWaXWqD8ttN5oJpukhkb4aPzsT1o5+Wh12lH+jcPLikt/PBxFAod5JHPem+rt8gRFyM8NvkU+tLOteC9wEyAM95Sb4VtvZRH7V7qgoRQZhFnGGoFQjvwc6dOX4rohX91ics9EOqAZC4JlLKT/N9Ast0FKTvIyNbU00crUTo6yJLC77goKhe1TYK3MofHbOYInZynd44OPzbGeUONYf0yZquR7z81MsoU0V1+/4MVBJ6TA4JN5RHOLyZeTi88/BBTLrtckA88LEyVnF+VuLoCNNkpF+c+47BwTFyzTkVCmuFnhQnTKmGauL/x015aV+SPgsqpjQLN8hHLReiZC9IFkJbOrDO6qhHlXz2ni0jKtlXX0C32aEM4ZbXZmi1Dh6Va/WvolLhR5JmsrC/kiNGoA99f+trSwfbpTQODx7l3vBFqb4R0H9cOX01o7bc2K+13GWdFt3fnyosRCooe7Gq5BA55VCMyafbmBZPX1APDd8yQJS/FmeF4fJwaQ4Y7uY+DbQYFpspX4ef5CFri0UvdV0nEToqjeSPT9CAjjXQdIYa5gl34skRCKlvrPi/kLAzOUve/0WrK8dznIOQv/b89VKNlj9YVJSvmyMO1rpFhk15/zZOExHNFhA5lL+JE9kLY9xbixCfEeuQq145QfxX/+n8V//KwXw==
https://api5-normal-sinfonlinea.fqnovel.com/novel/player/multi_video_model/player/v1?aid=8662&device_id=1234567890123456&iid=1234567890123457&version_name=7.4.3.32&device_platform=android&_rticket=1763460002125	7b2264725f7363656e65223a22706c61796572222c226d697865645f766964656f5f69645f6d6170223a7b2231303034223a5b2237343231303532363138383439363637225d7d7d	1763460002	1234567890123456	{"PID":4321,"PPID":1234,"LaunchMillis":1763460002000,"Clock18":766353820,"Clock19":16,"Clock20":-1072050540,"Channel":"xiaomi_8662_64","UnH":2398682137,"Fkd":4237714359,"Pd":1431201792,"Sts":27,"Lp":"2|520830913092|520830913496|2078052793224|1081701888","Fl":"0|0|2523410762|1244752022|535117877|0|0|0|0|128"}	{"Message":593892428,"Key":1766845771,"Packed":594242347}	p0McaY8IU6PrNhEqnfayRYAu0D9L7QABAoora2sjAYEEWL8mZsot2RQ65DcwZn/uBnR/UUzdhh1nBi7DWjg49sJFKSGS8vaX+YSU8QBOkQXXLhQFHo8p5yaECxzGPu86mttHPilW9HgnHPw1e9zjWDYcDsPnpCD0v/tILPmc1bGG0THR6InIWufaOzygxHFxP624GxIgarv9sUdDePhjT9+H7EYMDhD52Tk0yUnVhgQjKLsG0ECN86Cfkqg8bj7BEgyk3kUVsoQXDZF5dPfZwC0Mq68SDLDTGd97sCMRl+4Ig+cDk9d1DWUIJmWm4Hp9KJV5YhJuMlWMn3BaCu0Gl0mHxNYy6ektd16QeBEwsCTp9EBpMgEDD1lKqqby5Iwjinj2J/mjMiDuwbJod6S/LB+seVuvSRCiIP/KhBUf+qCVAg04IiPrP7N8qL6HZ7Ws6qzUpwj6juV2sF++QEqaN7okaxCHpYvYEuzECIh4rPiJWnFDPMF8q1IgwbY9iozVbXBlaYQDI7EyELRiCLXyZrV1LR48RG3CZk0BDbaukwzovPGfxxJGIYWiPcybJwP/Jm03hJRhECELcC5BIrfg+oBKFHuYWnw6vxjUfoT5LhSUjhhkW7Sn+DcMtotHu0gSw9tgNLeiCLDEQNChVfwbAL1z5bZRp+mifr5IDWG3501yeSNsvk2IcNkHSQl7RvFAhuDR0d9WvAoLe6aTBTvI+IjdZ+kSQtMBZJ+vgHa7SWp4XzMStJbWAe+ptFw3uSB7Tg9sMqb0m0udCPfXcLQzqvmyrqMxEMkWnqWr/uokLj9g+51jNtiwJQ4iN63M6dZrJTWePFrRvNzmvImnl2p93cUWeyaVg0gzA5+NHqNHF320UChydCgqSR7R0j7uk9AZNIcJxkfzPoj2YU+ypEroLFYyNZ6jcZ4fkK2TgJEG63r35XVjYd/uipb945ybSpWrsGDhryW7Dacsgf+h+UXQiXDRP2UifWeNFU9RKieYq7QMo4xuBd/KH00jiBuVjzJkm1YbGhDe8Ra2tIryznm2776VNr4GUycRRTnpycLkc3Kg9yPaXNs1td9/1uNRr03rPbUvCdpEc/n6+g94/cVO9o5t//2H2//9h9NPaQ==
https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v?query=abc&aid=8662&device_id=1234567890123456&iid=1234567890123457&version_code=74332&version_name=7.4.3.32&ts=1763460003&_rticket=1763460003126	-	1763460003	1234567890123456	{"PID":4321,"PPID":1234,"LaunchMillis":1763460003000,"Clock18":766353820,"Clock19":16,"Clock20":-1072050540,"Channel":"xiaomi_8662_64","UnH":2398682137,"Fkd":3565659216,"Pd":77815692,"Sts":27,"Lp":"2|520830913092|521433182370|2078052794336|1081701896","Fl":"0|0|2523411746|573925526|2539686290|0|0|0|0|606600186"}	{"Message":1327614909,"Key":1605379809,"Packed":1001584842}	pkMcaY4IU6PqNhEqnPayRYEu0D/hJgABborq8KI/gcwBGLfs2UR90ltmVoahK3/k804JEXu3efAi5fN0zag03LUN7sOpvmBLGghQ2WgaIBIZQgreS/2ccBEv0SvGIdYfO1R7rMpS/iPduXuhVRacTLbp7UfP9iHUP/DzEcbHqdXmNedLKRquF1UP8U9GQ0JWYdnd4rO/6fs+gfL0vb3gU2MIUjAvcmqzxVoHZDSo7T4sa+sPc3lYSBxGiOfJvQ67ntVP/t2sLpY4J403zR9l9UwxAlp3a10fLTPRibPVWo49zYGEqjZyIFdadu8X3IEB6kTZ8UFW32s6n2e1l/HYhzTvOUXiMfakjzoUgZ9RXvtTtFYua5BlRbsdjdmVj2uPWh/nZfcy13fb4vw3jiezG2CB9ILTnrsyOboca4HYSRf3u1DDl3hvcde6Z33jCHtFWdKJYIwIhrc++z/qkfXlXjwSX3z716WYAIVv/LkIdlZ4VloPH5fqk8cBzDZN8LJlhHR8ryx/RhxysAsInmKt92pH80t/twG253A4+D4YX9zZb3wsqGsKIhYapFOxai2jPJzFs2jPEm10Vn8gJdc7xlC1aUk7YjGHI8vJgPFcjcXVrPqTi8iN7WOS5CklvY3VHhvbyMYUaTx/2IkFEIHAUahT8a+6Ba48WZM7jhG6LthFYloi1pU/r7xihBN51wznCBr7sfksrCzc5HJKQtf5YCvDte3nagRXT/mzhvlcntpe6xJfldrOXeRkFp0F3K8rTazTtB7GB+VNihSv9VfSt4q5qw3kzq8Wkp/03vMlVCscmShhFP32w8Wgau+wR7TLFImA5HdIVvq/p9qDAOnjTHXpZjddv+SLMLlRJlmO/DvRtkCtH0vt/viaEBtgTejI6cBX4xW2Yfd+l7Iz/bgTwmJH5M1GRJdtGU//BU3irgZ4Vc/+padX+RVijEu/0PBUW/cEPZvh+bq8wcOP0Pbi7ykk2SHilWMHVuWwgSqX9IBU0ihjmrwvYCZM++JTb4l4k0FWiSWeI7JYibAfN+lyNR4CzXXJT/lgt6BrZRrd3/4K60qybYTbn9u8ucKuj9KKB3CMKSzz4AT4hlCl97ySc5mdbQx8Rv/6fxX/+n8dsF8=
https://api5-normal-sinfonlinea.fqnovel.com/novel/player/multi_video_model/player/v1?aid=8662&device_id=1234567890123456&iid=1234567890123457&version_name=7.4.3.32&device_platform=android&_rticket=1763460003125	7b2264725f7363656e65223a22706c61796572222c226d697865645f766964656f5f69645f6d6170223a7b2231303034223a5b2237343231303532363138383439363637225d7d7d	1763460003	1234567890123456	{"PID":4321,"PPID":1234,"LaunchMillis":1763460003000,"Clock18":766353820,"Clock19":16,"Clock20":-1072050540,"Channel":"xiaomi_8662_64","UnH":2398682137,"Fkd":3565659216,"Pd":77815692,"Sts":27,"Lp":"2|520830913092|520830913496|2078052794336|1081701888","Fl":"0|0|2523411746|573925526|2539686290|0|0|0|0|128"}	{"Message":593892428,"Key":1766845771,"Packed":594242347}	pkMcaY4IU6PqNhEqnPayRYEu0D9L7QABr4orY2snAXkDGHTFgeyv81UaKL+6vAVlws1IFg8MXbCgweYBdp2XbuX2bUyngMwyLI+X8hmDTjKr+JDJpgy78AvuSm4W6C/ULpr65nDuTOWg8TlLLWoCG49c6euz4Gj0hGg2L4HG6YB44wPBGBQyB7i3fm2HJmb1fqogeB7szNLHDK083oQXmMJQmArciet7M8ryhwdz0wKuTCv57Rp6sKy6kJpd0bV2BWtfp7dNqKCSSSCnPwXngat7rLEBnKWVtHbNYhWQ2wl5LX1+tHM5wV0HCOqenpca/a7Clj7ZLRxf+FTdaP+Gj4qrGWoelig6Hbwe4XlOja1FArxmzP+E470DiuIyvIhdd1u2fOEawXDZquzj56lBzoiM/1F3h7iv4ti/AD7A28STFEWKbQl758eFfVX1WfBG5LQAF+M3s8FwZvl34hYcyc3jnEgWU6nFGsGrmCeXRFC2+RE9bUe/Mcc4mpp5zmwQYVU+0KKrQtT8R0pK1XERMzzsZLMaGruQRGjEEJnSYQmQeJFmqjJWL6//I5nZ6qnhPok2LtpYBcYBgaGCw3kzXATWgrV6DSYb7rHAiQXgY5HxJLb1t07C+9A+QCCSjkpzyGCOsu/kdBN3Pnq0iQUWNwHho2jnrjFr6lGNyAB7JGFSVgRQvHs90WGh+jiBpPrwNtemhYLKCV3O/FnrmzWdxb4buec2b6B7Rnpo3VUP9X1uBAE6pcVbOrlST6IsoeFrjQM1B8SQ4LKdkzo4yN7OqQZMRDgFCiNBjOCdhC2W+H2+zaCuXUrJZi/qHrIt5dOx9vOJYKFoPGe5zz9JXFz/JYJWROHmWSlUWWpKvXk2/HUbF+fThEw/Q3eWT2ELSuBISZlpEZVV28cREemZVFuAms9rVHZgrRE4/YZhJPfIpk4WQplYz6YIPRRTmDAMbZ/UqMyRFKlDN77u/7hIeuNjMcTdNf3V8rAEBcakAZVwWParXjr/+x7EJ9HNZZ0jsnoE11c+svs+K/0yBY7tOUL+1B0fuFRSmzFm2zqwjatpIH2HvRC7p+OfONt6CB16rIrcyC/XxP03phW7cqUOvZTet4fb//2H2//1T2k="###;
    const F13_V5_TXT: &str = r###"# F13 vectors from libmetasec_ml.so: so+0x2aac34 called directly in the emulator
# with random inputs and timestamps. One per line:
# hex(query SM3 | body MD5 | LE32 timestamp) : variant : hex(field 13)
3fa96063d0ac15be4f03cab556eba5a6d17ffd548b37dc6ca29489dc8b95ad7dc8cc2755a73ff2ac70c9177b5c2cc23d796b9d30:0:f0bb5cac4471b8995a4181d9f514361a11f3af6f
13f8e2f46dd253aabfcc4cdff2582aced40b5ecc05e61919bd510c15df61418e5259cef69835fa0e62bba65a8dafdaf0b7431c69:0:5834ef592138e598e566f6ab22081e514a98f6c6
79e439a497f12c714444b83ab5ab52f538a9249b0d1449f9c32a162dbae59d6453079ba6a993898cfe389788a5268f97627f6ba2:0:1ff529778c9026953af1b1338482e18391657f4b
2e3def9d69a89bb8737d2aa3d27b39322f9bc1e46a55c9b44fd0ab1c494401446a7ce869fb74237d270b964e5a35ecf0d79caa6b:0:e2bc53535ac14a0e4773fe97266f368d5b519109
0d6f44703d6c4f04a4f3323329fc2e17df89bca7b99c650d68d56245c0d2567108f641b54d0088714736f2596e44a2778f2b2be1:0:9de1623a454e46af081af0b64f6be5fb13ef7173
609f131d5d7d4c9675e293e03a684891483d0ea1f13669a089a3c5c6e13c78f7d09c5795d92934acf221886d95deb45b13f68753:0:ac06b3dcd93621f2267d6dc7ef905a450a4aff97
6c5f1c98621fbf7aa6a02e8a66f57acd81074ee6ba91fbb74242a1e1b78f4e4a732fff87094c8be6a77f4384d116c716bd431c69:0:226ec8cef403117a4728b11ca9a9fe094ab0777e
0945ab87ab14bf0c6b08ce2e67031531ed4d7edbeca78c03640d5194020d618b2848cf4dda2dfc4af3db6c50dee19da51caf3547:0:d8aeb630eb9dc01bb29bbccbc160ea3e131587ab
a820c4aede5da884887fd5d1c5ab393076e739b1bc36953dcfbf228d0119654f08c0d97431f5160699c2ad0333c2b1482abea866:0:9cc579f08da8672bddf30196dbb303afd843caa2
b83e12f4ba52fd9c753d8ba0553d3a11a668e9575610e7d41da46e861d1ba4e8ff662031ac5c9a222fa3d16c4a0538bdad431c69:0:562fd4ee855dfab91e9e7eb7e7d28ea15a938010
72f70c13e8a8c742607a48300a90d6784542f29f1e151fda8bd25565e3350dc907af1e45df311c2df5ddd23d62db539c1d4442f5:0:65d92d9d8a0f9f2c6a70ac888d7ad1ff804a273e
3835c619ab687fc65fe8898345910d1b3383af9aceafe5e4ca430a46b41ca24052d01044fc34f4484971905b880ea583bb431c69:0:9978768c8020ec1e6d5532c155b139ffc9c1263b
75d5783e173b441f337085cceab5e9a40dabf93b5cd4df13111945f30d0659dff9b57489c029695c1f3a7f434d046f010f73776b:0:b80cba18c46cff341f66d1c0bf5404209924376c
fbeecf871575d6e89944bd631a44daa0215914186afa226184ea6ccf80c57978f48cf97905ef683f19506e9ab070f85a5030666f:0:80d08f4ecb798de245019823441dfc8943b07856
80db37cb404bcda607c61339d4c351c1343592bb613664df22a60f31b037317f8193d9647e9fc59441146e43469984c8f3a74e6a:0:3bab42478f7dee7c7ba8fd10018ed24fcae55965
eab8180e9299c2d2674c65a0c018e6fd4dcf9bd9f81c0dee12ec69b101204ec9d319f0f740dc992646834386b46de982ac431c69:0:c96638ab217fbd60227371a3afbe4a5e8a387957
d5142eb20d3288e9da2482fe7b322096b3e3371519956c981ccd513d62addbb3d00d9746fa7f7b5bc98f7812431ebcf3b2073a30:0:dc8ebc0843cf4b2e55aca3c749abb6019121838f
cb227b67b53d635e4d7566667478d5aff4824112c46f1aa17530aba3a5743661d3a990e21e9e9e2bd4d595f1294913c1b0431c69:0:1181fc9e39835d83d21ce6a9b6628457d34ce09e
b5c5c2404a0e0a460b2bbe3f2e318b8ffd62cdf25f1666129136cf7a3f271cfbbb9b4bd95226368bc2a63b5983259e108edc1e00:0:c0f4c1c01cbde58c081b3f4cf5a98b6f13231094
e6353543f8e6bf1d200b7b829f653dad157585cc6ef016f9419717077bfa784575aeb7333aca9a3c00af121b8f5dc04fa2431c69:0:6a2f2296ea67d083302ba46d327dad3210680ed6
e8cf1244df6cfae877aaf4578ee2a3ce615f908a76a4001a1075ff4f923c04bcf0c220d54895e7f88ec11d251abab04fac431c69:1:b4f2620f1d43a519a7caf575dce730aa53b143a3
9d06187bd15e6989f055cb024ec79832635e4e6a601ec533b7e6d887a67b20673a1f5a28646544a609f6763c3b3cfd31a6d87569:1:fc4b3ec74314d08b61c4831306900d8c8b8b4815
c0da2fdbc7f4e34943b9346e903a22bf03a15d687026927378e332f5e99287439a5ef3cae2b2c594facf1399868977d945328466:1:a34b81b65336339dd9b0d671cac95f5cda78fffd
6cbd34ead4924c721f3e15b16f60e8953afc5b2c8ee80d4f92b132b6c84fd9724a0d9fc006c656872211674aa76b7e5d41720574:1:ed53574708dd831104223477c850d22c02d61085
e8e9b94e20bc3e8c05e1f01f932de77970c634e104e1f3edd4b5f15be3db53c75799a4aecc39cf832aa85f9c89f3e005ee46116d:1:b73e2561ed46c4b9e26bfe61c4f57755cb6c2ad6
d1fb16b15f482e4bd7688671da5389fca0e0f973c94fb08d164595deb528d5c0e4599c92022f9b23fcaee959ee1cead9b51c469c:1:e283a0ebad5914898df58cad1cf7a6e5818853b8
f508ce1f1ab2016de5be4155b3fb3da73f7abfbcfc97be124ee5c2d220f2fbf94ea85795d3d08b2b316c055177e712e7b4431c69:1:4ae0e99a49ed1e05c011919ac1c17b94c944cbd5
b8e79a94ca5cbe27707414daa583f97f5ea3676f8c82d36141740d2c95ba139f3f81d67ee1866e0e38ef24c1c0f9f5be7e04fc6e:1:8c47c5876e6968ca7036b3a7e317e50c980f1916
d5300e383492e0482d4dcf9c7c22605dda867f6a0d14d8d200242b6e2b4da0628378dea78cde16bb508b0c3343cfa2c963635341:1:b5dfe0d823e997385431b0025cc2c18f53d7d2d4
7aafdad935b6bf7aa10179355fec8ab75e285be4b1f20fb7415349cd476724d30451b202178028168521c29023246ea66e88c941:1:6d6214b80550c046d1a53d6c1932f3b0d15a423d
337d804fb33d6edd3729a7c210434b56014e6ae1a2b41356e82f4891a93a70967c3818f7956cb6f9fd241960b1d57a3974952385:1:115b101aeb5b51e39f1ad74e7e59e213c2635bd1
7109e5500caf09b23d89b89c94ecb6da14a6fbc0a169f65f95948bec591a0c1d5b6eb1c41f387f6d95dd2d6bf404e5a1bb2e783a:1:8723f888d8499ea6bf0978dc54e8b491c01ef928
2d9ce147d76eb16c76ac71aec51c3960e65c0f03c5eb4a8c7561a4a7af402273e8519ac0db492830aaccd9a424160e1d61b5c86f:1:0c46a445ea95926f05f7e3e3c2d80b398b2fd0b9
f685fa5b26fcc290a1a2a3f4107add90050c323a3c86bf95d13b744ab72b38a0d3d4de3109022691d77009161d74683da8431c69:1:138ffe4a1796c2dfb05042ae9cc47b790bb6c55e
611cfdc19bc86a5b5fff7d413d70079b6a9fa1bce805af2bad3b13bb2401ae270ab995b777e0102fbf3d478e0ec364cea7431c69:1:8ae913a020b513595b876dc06e6c86935866a807
0fbdf6cb1f995b4326b77a9fb0a8d6a1ef07aab9183e105db7e9e34e7c268876b3f84375f8ef95ae43197838f57f54937c7c3a6b:1:052a6f08448cf617aa5199a45976532811b30ce1
cc7306203cdc9f46ffbd3a2dd9412ff8e9e8d7946d7e0024981a4d9a8597bc36b44f3919c62ae80f104fbeca188d6109ca431c69:1:eb50ea96a1a0fa2143def2bc04429749c8cfeb8b
9aadd2dc58c7b5462000ebd9ec790ccb090a9bc4242cf380f2293705d2f7ac3cac90b7bfae8af5e4b446a358b4c6ea15561d8b70:1:d17a82d6e674219f71b343eb6640468681951924
3844d7a6954bb2686e65a48b9050ca76173cc2576ffdd5941ceb12ec9a2bea4aebb008a1e5284680d0c7c418c6c7502cf8cc737b:1:7a18291d7ace6555e1eea7f3fe5c231b5a474fbd
30d37872c165841fbace496bd631261673f285a374b9f501de1d8d207a1f407a83bbbd309b4686d2c1efb661970a3cb7c8431c69:1:4ca8b4fa8acc3b75a46930c04affaafc1aeb280b
c907d36bdb37e45e4546be58833fdeabe5e2869d6fa1d3c9facc55e2dc3aa95b4bd7e4c003a190bfef9022d6538f74f36264acbc:2:c0e63fc3b97d74621f843fffc43fd03e5071992f
19b0a57a49692a0694e4bcbc60ed4a9ccea4e766c1e5141c86ab9f4cffa4d0686a383a0a3d1d6c81670bbde132137c18b0431c69:2:ed932791a765818494ec8b6bed5e9e3b98d123c4
6bb99f36a2f28bf41097963d91739c84b10b678fe5e80be5be30e47b624d6d8afc1114af9272c205bed30f845aaebb99dc431c69:2:7b111f7eabd6b2a2b615e5c43feccddb934d4dd0
17c953e6c1267f4a14fdbda0e2280093892c37c1c2ab5c2f4e66366bd5a31afdcf86f43ad408ff26d0adca23da3923862883a392:2:380e339b0ec0b9630e7709c0d785e45b9af9d6f5
c89059e6602c0982293a7d1f46268bf6ad0c8b3fa79bfa647f52b25a2ab5f43e61fe8de9d0cc31f0f52c3b2d986f55037294ec6f:2:1182280f1aeb11b826726fb04a6967cc82e8a148
975ccd26da8e6eac0581f2205b76378d875ba3d31625fe097b9f2af10f5b8785379b5ca935a6d17859e717cdfed1364bae431c69:2:fef330b1df0e2394ece4709d0121f6c68bf9700c
84c16724d9f9bcc0c3a7e00e32cd71f2ef77bbcb2062e00a24572d51fec6e9bb99ffde72f9707547bae18a39e37d232fca431c69:2:2a0ffee182ff51d3481596926dee381e11184b98
b6c1e9b3fa164e5d1bf00956ce694fdc6364fcd2f803c1b77f4c28b9d90b252e319866f0d6854e2056bbb53978b81a4aaa431c69:2:55708f489847e9217d27f207e1afb66a01482ad5
3a5ff8fac2e9ef494cac29be81d0ee69fbdd3f799742f3ce159b6aaa0496c6a44bcd10fc378e2244a459551fb92235c44dcef26e:2:3e754959bb9d155c4e96b439436cb39952305080
80e1929f98514c6a8e29046150e989f7b629e026676b26785b964c8948bf7c9ea41578200f8894a6de3157ecbdede21eae431c69:2:f0308d3e8b2d7b0c7e6d48a81eb4eaeac2c7bb89
cd4afd23a938c64652619613ba48813f203db6054005fb0fb13231816a8c666df28d13a853bdb91a10a600a742cadf97ab79104d:2:91dff846e643d12bb0222126e3f0f240d234b66d
eebfe3e71be8e624e68c5d9e3fa2278dd03b29cf047f700c9d918b1bdbe7439e94b703e9ecb9ba4efbfbf30e2158b386b9431c69:2:6a3540f76adc09d16d5e577534c59013014e5192
94a82128505db3d23181e53ad7b35ba98faa1d51d6874e8862bd1d6267144a94d174cb64951f88bf8fcdddedadf18c25d8431c69:2:c4d2e7fe309ec67aaa1e671cb1ccf17e5177ed6e
6ba68c7ddfd293a6847cf07f4564b5601c308b1029eff9ef1b4e4538ce76f74c14e03b72e671b08a227404cd7b9e8d5fc676fb6f:2:2a58382ee8a7b3b40116454561c6f21448812571
fae1830ba88305cd58446deddbc51e31f70f17afba9e4b827e2dcb1a9e0f7181f184e9199d6234008ef595a53216dfa635857a6b:2:52057dce13eff01e0f0189c24a72cb311bc11b10
d79c5ec00f431aad19d0e6b2abdc7c36366921c083305b81dcec90edaa8a3d054182aed7780d11e9d988346e00f9228ac5117b67:2:2d1374f316d9079962d6cdd3982757e748e870bf
7a2e31aa9620cfaad015a1c331c62bd177a030c872a2c8dcf15174e0490af1c76e24a08d86f60197c7ba33559f9ea5842d172267:2:5e3c1e247332d4de345fcd77904b0a02d17e364a
548be28c478bb5426e47428b9e83f65656ea797bea36b9b8f17caac2bc96a48080d3d7748e66ac18ea1b4be7535f1d2c869ff36b:2:626bc9c83114c131d3cff9cf0432e6c693980147
7dab3313830c0dd870634371ae141ecb3d64191ff1d233157651b919939c059808b00f9754949fc121c1fc6f833b93b023d668b5:2:105264e4c3ee0a0b325c64cf1b23699e9351c318
12a584ebdf4684daa774c7d628219457962b83820477d8879a9d977223f5a4e298b544fd48e3f71b652ad3b49afb5ac6d9db6490:2:5f1688d545d58040230b6edfd8e035725abc0fae
b75dc6a55d4bd1c5cfd318dea14911a6fee5cead53056e74fc7cb36b8ce54f4149d8bd74ee22d7fbd90f0f5a3f0a0fd5b8828067:3:d67b6793f763b1013e53da30c718f7e50a1aaa6b
7ca0bf9c56b7162de572287db4a18b1cfe7aeb1e4ca70c35c0f47152e58484bc9007b4ce98387e36b7dc077631afcd9dc12a9769:3:8ad9f518827278534b2cf00ce4b443381a69bdd4
00d74f8557a5eeefde398fc5c25a2241fb36770f0f1844198a0e46813823ef96ea803542f47840ab45af0af8663c6d9852904c72:3:03cfabdf1ac5a0cfff5f52715295a9d80bba14f1
086d7c43597e41e400daf8573bf7b23166669ebac11413a02eb50e529e30bff179d4af3858ac12bcddfd8add90ad3c1e76ad5df5:3:5d433d7993ad66a7fb25a4fcfdb278afdb23cc83
331daef04d8b21506662385ecc0f846b56b2b6ac7a08aa12864452dca72f8ccc571d22572682b8f5062b23bd68980cb6b9431c69:3:faab930a2526578cea94a7353a43c8f1437a08a9
378efef2fb33c541ac34d3b4497d79a50ebdfb9fe22445feeebe47ca06378a3485af78cbc0ce0325d67ad409ad3ed0b910054bc1:3:5ebf67dab8036bbd149b58a57467f4c14be61376
b347159ce6a27e301567eb1f29c990db0bfc9998c2b89486e63faaa67e1608ff2cbe711c1ec6d950dc42af0ca8ac813ca4431c69:3:58ca6ebc29ab8ee4200b9ff930ad6a0cdb8c22a7
a94e723dd12db2289534b98d2ca342a66eff1f6d0ed5cbdc6328813be33499a92da13dff3fca882fb2e48f2952b524092d17dc6a:3:5ce655ccc50905a86a2e5e92835524b2d0b956c4
9096df7153f161910f83e37379f439c4def776e6fd24f1913b13e01408d813f17f7aa08efb38a08361e2962ab3650202d1431c69:3:ec28c4f2991c7968e5c5fab1bfcf87749239ece0
5ac8610fa39ff0f0b81c3933d648309046d71afa648086d5f3ae00e9dc33974f1643d52b36ebc66e1420ba84d5389155a0431c69:3:7eded102f58806daf27c9a24a00d27a20123dc69
12d5d605cedfd88063aa6cabc2715014e3ddc019bb05aaa13e207a192467b596d9605589e1392261e8ebea01571fdbb7c5268d6a:3:1a3c04dbe37c026666207edb55d6c4a6184873f3
46c5646a0f703bb2afc0fccdd05ab1b41cf1c14f239d196d098238ab365fb8652225ac1cd79a1a63a34d4bea2835389c152b34fa:3:2cfb5c47f048e770d168985c20506ea148f1dd65
7dc719f75850f77cc3e093c7fabc4cd341d49c91efb727e051b8ee83a5093a9be332fd9d1cb36c05163bd251ac2ccfa4c1431c69:3:69f40702c8626aaba56c214b5a228a02da2cc14b
d0f5add489c1663b5558b9d8ba4e50c37ec69d3686e48600f61354d6b6e91c953d3fa1e537d21c9c1e4dd9fd0d297dd4aa431c69:3:be2df6143437463e27e60e598f3ce421d29b7d42
17fb430f18e59d19a3da2610fdd0189285d5a83a8f1e3a57b5c5c192a48ce1761df6d4bb49625b7c5febf1a6857cf8add5431c69:3:2047314fe994b3995e9cb296f0bd861481cebd81
56f2628f5610a37d924fadc2cae22bb84545b0d0f8150f2ca1d74d6270000182f413254a8689aa31045f46f8ec561d9a6c4fc865:3:783af1accff2a82b7b2dacc8b44e333a800dfb1e
b8c5929efec31cc33ee2a7ea894e6afb60c66f98468415f709d55385b6315d26ddba5a6d4b5e7470c07c35fd493c2651ca431c69:3:455fec0fcd6766307a09ca127924d96fdb5ab64e
21a2a5a385fe5b856c9f3101ded8a46dd1da4a9f3934b7de7e13dc1353b8e6b99ebd5585b939686a75e3b9a1cae561634e99ae38:3:c5db9ab8355d21861220bbf539f834c1db8b52d7
f3e570eae6ed119c98818098bdc2681c336fbcf56aa47b2deb6d20fa07cbfc8010837cd5ad93b599ba41a299d643bbb38cdcaa41:3:67dc1ec2eae0c56690cc9adb11d44020981ede91
4ac15f887cadb27a42ce2a42ba94682a3151f51a5084677da0ebbfe0b29c2623466a33275ab2ec501e60223d903a522aba431c69:3:d004c0108afedc0749873e6150c4463688428f08
99e78856051984ef02e27c3f9db8ee2f8370a3b53bbb1ea4854347d611693d0f3786968ef7eab5c9e9eab0dfebdfeba2b204d080:4:fb9ac0c58c8705ddc724117e7b2ff99e8236d60b
4cd5fbf026abebd46e968666431126ddf13a14332ca0c1301154bf612ec56827e1050bbb3f68a5aa9bfd0466f6893c9f87afd7ea:4:09ea4bca3299a1c9af7349ed445c084f8b6497e1
2112e3b069969cb31b5514d3c213653d48e0edea72fecefe2575565ed174d6787ea6aafc604d9e78bad731c0ec13213eb5d3b47d:4:e1ae94c5d3f2c080d707922885d72db7824d3cd4
8e2b3d15eaef36a24863fd65000aae906a9df142bc754d9a2192f277589e0d4c47c138ce6f9a5926c7002164138d7c00a8431c69:4:da26f2cf9b9849c31d34e8d10979e340d96fd108
71d391a7fd64ad5348b0b32435bf76383558a2a0ff6e5d04588d9fccd3f872a04a554258b843d602126213aab31eab8e1ea4a269:4:7b91db3aa3a3d14ab187681a038cd81a987cb2ae
3cb9741d9d323960c0772b1ecf22e0230d4cc1a47b393f06f363777def65d48e7955749e9ba3d0d9ff635eacc3a437521e4f86eb:4:f1bcfb833542531f209083bfbb62435091bb534f
aa466c04b255c5872bcf509c64e69e0e15b29ffbd6e13c66962a0d3e939bc53e0c2bf4c489b11ef8edf8b45dbc95ceb9d3fa0231:4:5efd308571ef372836c23b9df51692008377e512
3f32b68e8af3ca75e5c6341f8279977ddcf422322e83d0e5f58f2eaebbd17aedb2923b15a5d0f5501d994423b92f576b266ccc65:4:26dceac044d6a50c1ae46fb1e23fb555db7e88f5
456ff6b6acfadd1d54cd58e0796a6b8b5c99b477083c6c5d9a8d8609a666a0ebdc050cd37f97862e248f4cf15be93660aa88b948:4:197312166f7d1f179b3b94ac6ac3b89c012ecdca
c3bbc1fe40502f8db793663ee22422ae4c4309884a6de0a657ef664fbc28646a7dd603e46e57e1d25b0eab6817ddf6e86e71036b:4:9b33a0411325d079fe90f8369aa7d7f0d05b21f6
fdb08400eb03a5f6d78c3861c29c053e991f4a2a11244fa01d93030582611d144d128050f3bdb16f1bcbe94ce775add163659f9f:4:48e7f2f8c92c67b3f2706e8dd74fb9190174faba
dc66f64a0841d30b55243dc906aadbea0adeb5a45cfc330bc9142a07224341fb338428f2d0c31fe8eb7569812a4e147f6cb6f305:4:518be4c4d77a793d3260b1523627c6af4807b456
1eec8c82298c0c41ba34244b7293ff4f6449b9678ab26d94c1ff8d801e2b409cfa24c84307fb78e8fd18ce07f1f77a43c466c689:4:68af2983018b7e3681f2b22d97d5e32a1a4df895
6277ea11516154b80e6c8131c2598ee9c8a4c3085c539e18600bbda927d7c741417347924c1c6ded35407f7c47fa1ddeb51c9587:4:ebf5d53c9496ce332cafd4f33a08e9b65bcd167f
1dae42f556b510bc59f11285ad35789914e6e0be1e0f59562f38655aa772a324f0b907492860f308565addd043a16af49f821d6f:4:0336d08a8de68cfa1c18c21c0454f6f3406a0dc3
3653db6d3c3734fe801e74e2d38e5624e7f3ed146269a11c99b7a1488d60f7d22c086026103f6e380c75265a5bc3723fafc2616a:4:7bd0636a137b57aefd0f73dcbc3078daca5197b1
63dc3edc102c1a6d20b8c04637d9a0593d545d319434afe6792cd68682f776b6f0b04e159320a06d9b29b8415ce2960defafe066:4:d5a88770ae620dedd4ec9a078f22c4ec432bf84f
291c79334b37b7444096d43d574807af8e2e0864c413a253fe2238a567def89aa9b700283b7f44f57e6a74465816a55eb1fff370:4:e1ccb2b7a7fe48590b13eb8a6044d27a80281d77
82778b117c3ad7435a81203d989f2bd83bcebca00235a16d87c800ec874b62197a8d452753fe47b33a04f9c587d3bafcf0de486c:4:4406f755e502dc79665be7fa795886994ad79679
945a1fc78c7e45763dc62a4b8ade25112eda70ce6b125aea262fa3db16198ce09795d9df819f338490b00ab5c63a4df3442e9718:4:57c29fbf243d60201be669731ca661219115c6dc
7726ede5e1d4a6f0496bd9ee9c9bc78fb73a954ac3cd17d7869ea2ee647b7b631a37f77bcab869ebbb9a215327aaaf4e94fb3e70:5:a98bb813909f9e77891bc9b729d71f5749cf3c53
1dc64f38bc40021e2a2b4e3c61219cec99ce8eb555186598dbc7dc83407411f652fc0cb8a25bba5a3ffc6065675dd244b8709a70:5:1533220459c0e87ba6f45d54b64d34590af433d5
e36062702b8dda4c655ee91abb56a4fc86fdd6d151e5d865822cb01d9067b9f4eaf3572bc0321d97c42369fd4c3ff0b9577eb765:5:b94390621173b2eb4c34247a1811ca2710d9373d
d4af8542de4cd1eff60d1599140b49fc6d5ce429cb56c33211175a2c09a2bd66bf4e27df8039fa026c81de830a37aecb55cd4768:5:103002516115635bb4397b1de43b936a4b42e5f6
bfd8fccfd61a8a67db2988b35971e5986a06fca063477c948abae492da7bc27db57ba13d27eea2b11e98aa9d38b5004d0a7fdb69:5:48fced9ce15b54e63d28e6c04cbccfa79acbdb0a
01e04165639528e8048ed8aec3292d7a90131b96de6a8ff6d214a8284ac6f9aba361a899c0b4f88bc3b81ad77ab2f4c2db431c69:5:f44f386c337784e0dfeefc666d9ee81c0a95a3bd
3e02272b44d8b9b09532acb0013ac56fdb5d552a9e409410a0c1003d10faf0bee6596dae8f5ea6c2d8a5f854efd6d370d6431c69:5:e610d1abd936a5e155ef5224bed0721348e752b7
ba8cba29e119813a0d91110969f40c2f3618b33d54f6fd1d809f2b9ac4fc714b07b05a4ca605ab49ab885cc87647da7c3a73b068:5:677b705f6c8677acbef028b783b6a3859b281f93
6eb0e2d95a64e9552fee5dc876c5193930c6a542cb42dc6f8ab76969b07417fb9f863826f94e66ed2deb1e81f049c24dbb213674:5:9098f552367542f435909cda9d39749c82b17a26
b5b8d61826f6e0a90270afa5cf37a6f79770f742b9abbfa0c3422ed0fe953523bfe09886d4aeeba112eee8435dbcb9aac12effeb:5:dcb2c484e96ff313bc66b851aedd54319a95dfa6
4103ab48799802e1c9ccc56750b1f499b718dd6296c4266310ac7be804f483a2d51b732ec44248ce1af9f6f25607622b6e18f867:5:0f9a18cfb317e23840168bed0d9908d652585030
895bc1dd9b34a4394158c913156a3037d0e0636e4390433350f5ad4d2cd567a5cac073c46a63ea083d10bb782a4c2015d3431c69:5:a101db5deee36a8e2f17699f0c9b2dd442c9b12c
38c7f82f1c83f708aa457660204886965fd14f43063600e43637e0bc4eb0b38cae11c24bfe6096493a60f7ee80f95c8eb4431c69:5:75b08e08f3216d3ed01650475eabe3f7091ceda1
1bc1ffe07101ce116efeabfacbab701aeb4fbfe380538bb18d0230b847e938728f91f71373850f22945fd1c9d2ce8003392bf36d:5:036c46298027bfe712bcbf7d7f948f7200aa367d
629a903935ea449d47fc0dfb29fae31c6f5d112ea17e55285860cdd75b2a753849bbd8b2088fedb1479314d4d6f9f53e00e0d16b:5:49c53b1793cf51e14a21f744b228e70c5a275aa4
c498a5feb4adb9436ba33934c1c8b1ec93d4a356e219901c9da216a23a3bf78522a444026a6e127062d8ccf794ec4151fd9ecb6a:5:36b622e28f674295003579f7dba557afc19ad469
fbf750d1c11024d1840cbee84049eb701a9c042285a40bfdb049a194714981e13e7c50203f2ed3830822a73f6308a97c92606b3b:5:60bd8bae2e4fe8efa4031f1c482017978a18596c
ebfe5cadf33c000762109895f9af237ba2daa72a095f46d1b5db978f8a4ea3db07bab3b403c052eea1f645c1164f12361064ab13:5:fe117a8a25f2d26dc1ddf7021cdf23935acfd5ab
e48779a0364638d34e549a6c888be1760c6fb3fe2bab3db147cf797f986010f347bc837a91d903b1fa08c20c0456796bbb431c69:5:7fd4e3a67f4b0e60e4038c3db683756d89cc5d8f
ef0d169e76e206e550104a199273457e5a0314d1cd07437503f3356c52b1306f79764ca9e39bb262a24c6006a6886ef2a2431c69:5:60c5f6fe79661d16febbf3cb1858fd691367270b
938cb775737fc99bd354fb64a28bab0c831e52feb846ffec02aabdfb8bac5890be5cacd59e6905ae9fb91b994d58bfadbee6e4c2:6:04456a2d272140e62eba4970577b55195357b628
dba57635dde27059e77f10a2ca123b27f3e7fc8e7e45a5d25b198f2d8496c35bd882d3fa1d4c7c01bb8e4bbccf262b38a1431c69:6:4e46845e5e27462bb4f0e6e6a7f17d520b63f3e8
b32d86463b333dccdae051ab226d56dc9d2b6e397ab32210ca130c3d2d2c76e8e9b5292849249025844ce4a54979937824740082:6:9ff7b57d5ca7c84560b75cebefe55630c87d34e9
66d0c7c06f4c37e0c225de096b5e2ea8ae850d76a8373361aa1c086e8da42eea4bf08ec0eca4c091230f840300d6d7c23acb54a3:6:9cfbe8d2a89dd1f96264854c2816192849430fb6
7ca7d4fbf9ff4da260816b86c7f92b14b8f76889ee7718121563584348e7a586b5c3d00a7e71a9770b107be396960667a5431c69:6:d73e8af20b6beb573f2f6b31298e3cc381c3f99d
6beb957af9ca381e2377679fc0f823f88958ebfab9daedda385598c9604e59de624788cb01c45071869b5030693727a369580ddb:6:f90bafc10c11418f30b8a83a2b6debd710d4aa50
e017413d055e814e1b360fc84e6301aaa82ff7c155eb9d4f8238d4c4f7bd70aa7cbc73665a02f935efe308efcaa1ee16a7431c69:6:051587229a8c09197822a66428c538f953574a5a
15b1696c2ee0f4037a7a3978b6baa8d61f6012546e9c0e497a427611e1c95de7858b2e9aeb8c5a1aa5bab71a595ed325d3431c69:6:e32ef6db69214a04770c6aded986508d0abafa02
a819b90457e9cc211ff71e3f370be21f9dd26eb9d432bf0386e55cb5bacde64ec9f1b2757107202c0eb2dc8929e39957f018f2ed:6:7ae30e3568f5dcd129ed7157e8fda9779900d46a
70c96f46bd071e9908bb627856b5fa1dcb59d817ae7157d6d5e1ae66d07fdbf114c1f16da82ba5d9fc587bb21406535c6d24cb70:6:b8303f96cd6e65ff838814f8b0198af449cc8041
dabce48b93ef74b8e89dd9a0e80367c2a46212b84632faae67c564de3adbdb7ab026484f1708bf03c88836807dbeb8dca5431c69:6:0bd73635c67b4eed93b9947c178ba64801548a05
1e7c81b1139278617e8c30b080c767c41ff155f55b53d19eddea4f37fbc7e7a92305011aa66502e2ee55630057ccc1ad8053d465:6:b2ef2154d49702869709007bf511c1a7115ef7cb
3ac0c144743d5cb3a57086670db43369b57998adaa02cbe6e2e33993060263e33703577b313287bd6a07bb62c7da0ef4c8431c69:6:bdc7105b9457ff13676f871acda05f9d12991dd3
f57d4c330b75faaf1b660e99d17fe79edd63857289317af7df632445adfa70515bb1e5149fdf363817f17a031201500ffd79d570:6:6589626b0afe0561b4e789784c78e6ee9837bf30
ab3f08398b13de67c6e2254555ceb53b1ac55d040e424d6b36c1d0d783e01b1067bb637ab34dd58d253dafc2aa11c83e269fb36d:6:6c67cf833856a1ae3175e69bf0e290bb8049cb3a
79a33023d5b49571abad358229af01d7e6882e0b1d8071497e5b2643515b31b6574becbfc4a0d4111dc75b20fbb512aae461fc6e:6:62e852bc48dfc58569b70bc977f2129a531a214e
4e74359fc4f1b616138515d03a66e19e430a752a1a69ba7ca64b17489bf9e07cc739ea0bad39ad2853907656ade91693a6431c69:6:2971fd152d5a84c899349ae33cd97d721817d5f1
05465e11c7f61756b1a345b28c49aeb564829556e7af9cd068605192c2b6c3844b4b2ae1743f3caacf19d8135f1b2736b1431c69:6:39accd599bccd7d4ebd2e655090b7061c84cb44b
557ab8a54622d1e6fe33db6c623bfa731989881d5d9746f71bcc3262960d5bc26a972b5039785f1f0e775091ac4e0e0fc1431c69:6:798294cd48866c6b4479cd2f02c794999186b2cd
0fe579d1b9332a5caf1c65521200788d1a8e2d3fe05702c5f1c5f5e01c054e9059b53ee319a10db17a0d77819ed3c0c113e3dff3:6:125395f1223b991f14d18dedf0dd56a9c03e47a2
10d904e73cd1786c8022f9fd19d68a533403b7e01ab7cc043e42ac1f5639928126376c5778108a621b7e556a35f5e2dd4a9f297b:7:d63fcad2954b58fc67b33676a437c020c3355855
6698f2eb7a569d81d11c69cdb50d6394b3e824e1d4903544dc4037fd00cff471c3a45836c307c55292c26ef674f038ebb65b5646:7:66793ebb5425df5e752956ddd921e6334162b42a
5628c0140e3c80b9f9a817fbac2a0dc13bc56eac1e321a0eb20e91d4122808d7f13ef4f3374bfa3381a17340d06322bc49dc4970:7:1fbfbb5cb934568ef74c63b39e667339d8d8075e
6f2292b1bf0e527b4b0f3252bffe80677ccb05d4a3e3affce92ee89fa8a8c7905ad4f827ff37a368b395798c9ea8fec78e43e4ae:7:deddbde19d26e6a31f2f8cc63b93bb2543080760
675dc32786e958014cf2f9abac1d01bfadfe523c3e0596305aabd81c9dc43d83fb1edf65584b94901e545fb653a4926ba1431c69:7:a9975c6ec4b0bd171778d1e5154104a413e32c44
80337f620f31c0b8a78d0ad688beda858e97a3e1742234a892e5f956f65cd549e55f54e1f2f4dc1262e4e4363f8d909fa8723b1a:7:e3e32eb29554274fa23a49c2a4fa7fc40aab105d
74d22cc8e386db0cce9bc703d48390b7c852f78ba9829b4e7cc9a6908ce02305e2b984387798f15bc6c91ed4be8248f98b557bc1:7:ca0ad9e60e5f4a4f6d891a63132cbc88c82b20ae
01eb683b3dddcc2922e8d69e064ebcd2447df893d6927adca222e602653d987894426d1cd56027c9cac36d1aa992032ebe431c69:7:a4a915b30f56f6508306ece7d1b6732ec98534bd
38b9793a726b9498e6fa9ee00f68dff14f197ecc9c5f6fed18527966dfe2c9f069deaf51062c7c0952d6d04d33306943ba431c69:7:c191d79d5476708c999dfcd0f7886b74c1d617d9
433e244d3688fe233dce41f42f55d4af4cd5e4fc1cedce36211de4c2b4156cb2da99bf0337e39c54ca623f1480086ee5e275aa1e:7:fbb4529c9f0cb5c59e1b2e74f950cdda983f26e7
5a62647e073eefdcb089be649e61f9f8d0f7636a826fef6dcd9adae38d06d68d68a11fb2e266a9954d346c0b2fce5b7a5710bd68:7:ede52a7c6302e8d3f7f1d4412fd6a6e88118f35d
133ebbd315299ca6eb6346c4969c04dfcb112df472f348d3bfa679dca67812a3fb5a2881375319e2a1ae0bdddd764e3e9fcc4c53:7:9a48d95cfba55e2550ab7f012ab0f37901cd1983
386e77411bf04da31205edfdf6a9c4da8d91487732b6d1396fbadad1431e6d6074c868820e1f4816572b2a727e8fa5666edb5fa7:7:91b3667f9a8ef6bcef4eecf98f351218815c4c87
3fd4b156530c2754512748556410bdcfa33c56daa1482f6f8cf0733c6a35d168aa4301b693292c463107043967e56d58a252e166:7:c61cbbbaff32dbae4fc4474ab530cb8dc9d326a9
01012a81a5e7c94d498c194d1a935a82cbb8892d071b9456d6ab4e08b65e62226b7bca05ff35428d93941414cb6e9735f5586691:7:b3ff4704f84953ddfa66ac063433c1a759790091
9b079db8e76d13440fd5d057fdb48683aa192a8dfc26e8485829e8c51219e294ec9be02a25205cc9214124f1d4dccc4fc6431c69:7:9d580803e4b55b0f20dab949198db32081c8921f
c5707023639be2f2434fd683a43d14525d6abeb6cf275c8854b759643c46dc29fc31fdd3a3a1409b89f35c865a8a3ca3aa431c69:7:7b5680bcd75ad488a467d5e4dfa8a64241e904dd
79a3ce96fea233c30484638d5a56ade035cc5a47a8e043616aa31c0b5f92bc21cc7bc1b07d41cf3d03da13f4213dd8f3c9431c69:7:11e791abf4ec7d5665f5746c81509851d36cf8fd
d48141608b8ff79d43f8fe964428285c25698c7b128564040b176ecf9eb10555f8a66147a67e31a7e59c3894ad64706b6cc20c1e:7:37b22d52ac0cf94fa746ef739270d0858b6f7847
dae2d225b6262af657dbfcb1b3e16eeabc1e7a356434282662f998a2c660be9aa9f5668a67ed49f606393f33bc68c53dc3431c69:7:add9eaf18001e925345c673d1e8889a5d9a55216
bf25a347253fa827c4115c33f83f92bd0967176a6e594185fd7763465ced1fece031c03d94c41aa7d778a83d9c0cad631108de68:8:ca5ec5b757d910888f2ccf794e3fde4592f718de
d72490faeb19e375bf275c014f1a0e0d19817ab681b8c7da1b58304891f8941645f44142975182d94bb34c993ad90ffeac8c2c06:8:8c5e358072222f6c6995a0b482022e10d3e73bd8
4572bb0be5890a015e9cbfedda5182b6c952360261e56b54d4d8e1753cfce55daee6c719d9b48e1148a70e716f955fa14832cfcb:8:e0adaffdeaf34e1e1dbaf3340ed7b3d9d8cdf4de
65eb79fd03be37004060ee723ae6a5102c954280f9b3b76107f465f5ea5bbbc695b32bedac1b5e340f25f0dbc4dc4f9ca19e0dcc:8:c5cf3eff54c799764fbdb9c77abd6dfbd1ab742b
8bd45a354f12beb8816dda288d652ff357e5077995bba33f21150558ed5a8052f2b4716a33bc9f5e47b8e62a6268b987b6431c69:8:a8afe0d49ccc5b94001907d8de24b2dc51d0292a
2344d4ccbbe8518cf20b870e83c676f78514559c144107447da6431c1b14761a9c19764e7531a011b42cfabcbd06b210b604396c:8:ac72a2a95297b3a158d1b48df581ad36daa75021
bb6501ec1e1fcda487a958299f9ff09a1d12a0d9d46c1f2ddb568b326780ebab18efdb351796a594a9080417ce8c3daa3ab3136e:8:3ad4a6dab26d2972e486069c16db4699d9507704
872c270b25387ddbb4118fa031637a57cbc334ae3c7263eefb6bfb5f4970a4d9f54bcf3c96cf1d826f7d0031652bf764c7c9b469:8:010444b209dd1fb4d34e0f085a3938df191bdc07
8f86b4ba04cacd10a7f7f3bd3ce34b4fffc7ebdbe6954077d7cc712f10a88f31d90d1955489361ba02c9336cf4fe1a50ad980b6c:8:4d44d83421e295d21313fd50f6092dbd12d4c66b
b53cf91d3821d00f7fd693c8bae7bfcf5ba41ec2f8f4730ee177e8ff86c3be301c3ad2631beed5d5271bf4c6ccb47773de431c69:8:c7c15ad465a52cbc13226566d299afa6508eab53
8d5d3530b9f7355cf45f49de53e3124ffef280135e337f0bb8c9d1287aa5f1789ef122b5ef108b0357523d1317b97842c1a3e0f7:8:d6bde1c9e9e9e600f19d4e443c6f056a01981e5b
283e1b20f2a0997f48dafcec740d46e0af61354593966afbe6fcbe840c1ddff58869d32e18482aeaa7824c1a861bf42cef6dd60b:8:8348c9ee04dd5411cc4981b12d4ccf9b40fc3f98
8a243f0daab6a083040e8b9bd196c24d651687aa94af5913b14eaf4869d4286edd8aa7ffc9f0b90edc39450d1cc2e8fd661fea6a:8:70fd32bf6c0ec3e9fd25b4d893145e88c8eb8120
cc89df3f731fbbfc6bbc3e3acee99605189a5e86536a4bd74734d05d20d7c8ae7fdc9d33639aabb82481a3eb098b0365d36f1b86:8:5a164d637fd72811b77d145d217031188933f2c4
83efa5cdb944b53fc29b84bad71a869d0850d0b2746de4858b32e85314b5a04d33185672ee830d952f8273808741812ec5ab6c25:8:b05b9f8c10b0d0f36a8a65c041a5b72783d18a87
8d32b4ed6d4d30f3114ff125828d8aceb8de7c81a22e70aba547c5eae92fb7a2359657e8feb67fa108d29c124a9d3d4dd0431c69:8:0468b122c76d6ca8cc83c6d1085654b2c9c88d14
693480d6c808495abb644594db7337e253af6e055f93f180119be4c0bb8481a3b4a75b0a6df0f44d3ca69c382fec9a60f8049968:8:489ecdf7cdbf6c17c4059691dd5236b148af7c99
976ed228448f35d4bc616b4f4ff86f9dfae7b585b049e1ab80ea1724208ab3d018d367f4d067f1906e3cc9d7358cb351c7431c69:8:363cde2b094ea87edb14b74ba7f87bf6d17b1117
0d7349682c45f99a496ad79b69866c7b9c277bca429000c7e91c233e5ef3cc0ec8bc22d0f47799c319fc00bf46136a39b0437175:8:8fe3ac61a6295a50d4d9ef8b6fa74395dba55499
4e77afef4d9d700653e9506dbd5062361807682894404d760dc765644662baf1cbe60e4d0122754853ddee19912525bbff6f066d:8:9aa389afe23130405bb6969203dcc57082e17bad
07993a78049ec5b52c72fd4be75319e594feb578e8091e5a4bde27225a7f76b4a7ee262cd001a0c3ded1bb5f979b80a60a499db7:9:d1b27ca43a3ae7500e8f9beb4ad7c01149943794
a0596ab2aa371faae1643febcc0e9d992f4353c41fb0f5540369024b81002e50f9ad71da44e86a95879c79595d1ae7b5bc431c69:9:25d9562965961adfbb507389056a97ea92838aba
8d76b909d93eb0ff706e3c85cb911617a326f08bf9998e0a082b52cf186c11e3fc076028ab6ca4f1a71cb5fe82a761785b47f6ef:9:e85aaea831e87bc7bca14da1bb4f7ed002786d9d
eb04ab77cc576d899c49372bbed4de49ca7ea90edb9d745f95fe765e852094c3041238087b1d32595d1465bcba46431edd431c69:9:49c26948f3ea5f58a0e275e32d8ae26d9bd16e88
ffc07122b10a784ca237d4ee7c073598b969698b63604ffd77bf4ec5ecebf9999d13e10b9a47eaa7788ab33951c7927c220ec56b:9:f548b5292027eac3bdfd98496f324ee648f94972
ded00db831b26880525983e39713fbe7fe16f80972431599ef2e3ceb5357bb324ef6993bf13850a5402cee1c14a277ab220b5ccc:9:71d59d513e0d6453569e1d8389befb735b9c96ca
a7cfb2c742532afd32fd5b54e0d201bbadcdc3cdfe234021a796ebd738a5921d808078f11ea7a981096ce0f934b4f28eb3bb946d:9:75cb58b72da65926fc6aa26acdab2168829ab515
63a5e419b57e0ac92496eccc52449a216010b5071e35cadd1e70e69a789bbb7e368fd6ff29aa7ec07efdfcf1a2ae28decf431c69:9:32aaa9c8c6c0414f4931d376635fb3a399db4058
9413b54cb6c1462a57e7f9db2cc737de33f0a1f00233c9fe12328cf2be5ef456d7e64e770e0dda0794e1f9d681ca65190a9d0d25:9:ff905378e4218c3b314937e11daaec79591b3ee0
af0c8972c12e2792927e6f57e1650c0a0140ee2d966845875600cf8d480b1332952b8881c6433563211d162ebb96c2a6288f8d0d:9:b19d4ea0924b7715d5bc701d8f5597d55825d6c1
477fe12b2837465d0a7f3c1fa26a21192302c5ee8c0b1434a7d836bb2a8c59934629b519b662caed2a2382fece13c41ca0431c69:9:47474e2ed1f192e3bb862e7429f56b2fd3e5f04e
b1b3bd4065aeb81868846997a51889aff2767fd2aefa344808f19fc4a145040a11bc566966941a349ba6e258f710ac126d62c0e3:9:df32328accf0cb2961f289e09457eb9a8000eb5c
4baf4f1bf62987d023035a0f9aebeaf46e5fc27efc0466cc2a454fd31a8ac1245f8746178b329c1e1902e154e151ae888896d36c:9:23e65afd9ab1b9e0b34637547e1fda0c5b01a05c
47028e2a16d3dcd377cae1ebcf48a0f4bf7d56af535443fff7d91b8d61635f49c8c41d43fb62af67104dbf82607950ac42daff6b:9:a406cf1800f8ce6e41f514a1803d5960d2339552
fbafc414958e592477979cf0babfca2cb2019a9478c9fc7d758118b56bd0463fe2cd50aeb44eb140573c3e98cddc55dc0367ec65:9:327edbd899adc72949e31bc4679c553c53024e14
955041c234096b787b055fc19e2f8016b8cc63c478a4efe37505a01a9a04310f00d381cb1ca0ccc7c4f84bd1ce8ad8c726784f6a:9:0593af0c850a21c351a4790e73d5a520db916a1a
77a1b8271a085c8bc600b014aed1825883d9f9b7de0f8c2b80d925a6f2c8536dea027ab768c450ea80aa6ebee4118f655bf74cff:9:405d7a5a372ec97f1fe4ac87e40766000a65109c
28c6790b4d97723b1f6c454086ba1baf22607bdf4949814b2103930b9ce4b5a6f69403834f791bd1d71c2fe4d386a3c3e0eb155c:9:fb0d1e82e359ce82ad7bcc626ccc0389815bc2e0
4a9b8426a5dbd4dc675d776a950086c8873795a6b940b47108bba8e185ee4715ebfd308497e0075b7c835b56e6f17a4656d4ebaa:9:5402725b529565c03ebf8d5901e9f5e3c099569f
ff8028ba1878dc6709eda5d6f83a6f11792f10ad6135d08b7d6a3bf2658d2b49c5e7f5a9d306a39ebf05b925477364a6384eb76c:9:00ff9f159d46a07aecf6e2aa14fe3172c04d57c9
6772b89de18f3ad2bbb092900cfdad1b27b33c27b9bb5cde856c0a88203c935e3964e0c20fe825d156a2caeaa4227f36c25acb3c:10:78bbb40dfe93ac92917c3d7fe2c67c7783ee6e6a
6d5ce90c9eac73b3dd1c226ce1e5bb61364eb0ee96f67d46d1df1a2359b3fbd494c531224122abed04600f41c4c042b82e0b96c5:10:01ad408839e61a302391eb48483e89e100269bd4
18d9e20d8b1b801f4e4c44a51f82d25dd47aa57c3bd64fddd90dc2fe6f0119cb1253df7087ce83f14426c29c6208bab7b3431c69:10:c1062d5f32e7ea6bf00db70fc79d0b31c8a8afdd
e6e3c4b1f46c2169608581d4e121ffc18f1228ac78c244ccb87704a3919ee45abfff4b1f7f0258f1bc417c756634e1efb9431c69:10:ef852db823602213acbc6716408bc494c965e656
e1c404187c2c3647ef361008f4eb7bff535b3a369d801d107feb9c60d1788fd20dfa8ddac53c0c5cae790b32e5f9872edc431c69:10:1166f3ebb46799b7e68242cc5a2280d940cd17e2
deaaa72368f5a67557c99a86fd903ba694166cda6c7568e1cb88c2b5d160378707d65605f1fdfbbf4433437cad5d38252e5d2a18:10:0d6f65c2602d41ec037b390cd527418cd82274c6
10e5d9451ccd04641314b88493a8bcba7c15970bc93c0bda4a18822af48bbe6b0b04641d12a0f49f5818703bf40dd8ddb6431c69:10:e87f20f602e49b112b57cda63f9b78b8984adef0
7eb236ae3909388b8b385df8dfc35d6fcb1e6437505de845c44cafc7f6c7aa792af0e6a9636dc36f90b026b77f85cda74c59e965:10:e4ec720ec5627b681891b3a305ec41431341b1ca
d113c41c026e48b14bc711dd83b880107631b1111856aaa99fd9f21d77fe9d3cfb65ef69a01dc4eeb31856371a2043eeb4431c69:10:bdb78cb7c6b99ca92a47a43994c701de899ef115
a65c8ce98fe732c704063639b2cae123454bf2146177ce8fda389c71a74f4c54a89892d584814fdd371e03ce395cfe3c63fdc0d2:10:c4f4c1f8df46c35c475e9014ac51ed755054c4cd
561b102140c597f4d73c7456b69beabe71608952887fb10be2cb1dbf64a8563516b67b8f11e8c0b62ec76b31c1eb114b7c0751c4:10:fe2b03c3a7911399cb582cb9582cf058115ae4c8
185f7e27f2a190da080f8643d581cf03936ac25231140a0ff21b94d9eb7cc94b88cc03358c156b7c4b8e177df9a2ffdd2dc6806b:10:0800e15f2881393d1d75f6bb494e6a281aaf9eff
1b6d37fd621b936e1018393544714d249a5ac7ba8a1a126b56625d62795ffed5b7fcd5acd1f5afd289e8187ec5f56f84b93de46f:10:b001c338ebd92c2a54a7ebaeae98b3fac0ef751e
9acaf9c9d5d1186f2dc6147f0391ac53b75d7a0715bfb4a873b0bbddc6522ced0607c37142c41f4f63cf084d77242d622dbecd6a:10:9bf980888063e3478bf04094494d316c92730bdb
bcff578ceea2852d2e9e5555db98464c215fbd2d571f5bd1ea868619c093d784777001584f81831ee76fe8c351a8ebf8d0431c69:10:5486479897ab340da443a6ac40247aca59fb52f7
89811a7b55ef470c8349f981f05b9ae28c04848bb451d19355b13ed10dbe6440932776ecda97da1087fdb7a9cb491c1dc6431c69:10:59d81d98e6ea4c5e84c1e110d0b13031820518a3
a8d4ebcd7ed156b294f4b757b4e5e302b29b324259d598a5c2749dfb8364ccc9fc73b764965a3a87844be0537a519b2421c397ef:10:517643ee6a3517db2b3954a210ad6e8a48bee396
16bd1d7aaced9b5597d6e0212418e46386b3eae7b4dceb4a58af574f8095e2e38aee57f71a16d910fb398d5461f09d27ac56c165:10:313d6fb02fc9070da22fbb37deb61947112f1cd6
418ffcd69f72772ec08b091a3c1ac1a45de7d2836272585733c50424a187b87de556f77c4aaf8edb3d1ad82f4ceaadb6e6a09493:10:12ad021876c6f64c1c6ee7f61ee21089d09f4d87
25f1a101e6c213abff26617882ef4881cb57ef3d481d0f16b06afb55b2f25f02c47b90944e471f8406e7bab02531b5e8ca431c69:10:e4dbcdee3e60b7902c7eb099738cb84e9926b6e5
47e7b0658f25e45251db18f7a0c15f83a4a6d2bbe5b28196b8c04d263b50aee4e284c1517f74c818af3d4974ff8b5cc9a586bc6c:11:1f562500be5f7179b0740bdf4a1e3944d2055c2b
d5cc86358a6edd0952bd6c368e1d523a54f48aaec9a5a4507d5b034408657b3b2d3af0d9c1d135d6d3a54085c4426003769fad43:11:69875318a35b47f5602907d15ab2f306896974b6
33d333f190d480136b56eab93df329c3d363e9c3909e586fd21a5c0ae68a6ca6aefedd93bb9867d77e40c4ce747df091b2431c69:11:75fe5dff8ae0e7db0c7816ae7bb72b7802e1a5a3
c540eeb835be65e35dd6b72590bef575ca8eee0bc8e0b4f7239cfca17c9e61bd26d25ed4c68e4ad3bef48372dab185c709ff4970:11:dfd8d3f5a9bf2e9142187a8710ae8e181328e3f8
86020512699394680d48ebdd6fec921699c8d53af9dc85ce4bcd80099bb50dcc5895437bca1f4902ec466e23faf637fca9431c69:11:d35bf106dc9682f7999943ff985fbe2e483fe5a7
cbadec00895a5a463a7192604d3336d76d763e7e5cb521b97ee422053fee48b2ec9344c6dc04f80f56be1df09aebed5ccb7f3568:11:b7570ea5ac80301002915e93192c8369517b1718
bdf366434b15294c94070b40c7584c9bc5182574b43e843038cd6cfdb5d30d5bf6c7df8f0cb0a29eb4179008078d66224db37608:11:a1e06d3e234e925039ca3e022f15191e01dbde5d
c766207e52806a78c3208c1ad7f2c1734b7e372f79fe1538f131948255d92ed91340fc028aede5c4778b8650360bb819748b826b:11:1dd0256798b2f14e4e9d9a55287f9928d98158e9
6e3de363fd5254f40263eee52e0c5096036e261db3dfbfd58d0112f03f2f3765feeef9aba3849d981c5a0f8bf4ba5c84931a7f43:11:4c5c5f3b0a91898a460eca7b96bf44d910319ded
91b0882fa78898f2f4e6b67f9e0a83e4d91f319effed364218bed621cd91981af69e85d0f5ada8f1c707956b8bffefbca6431c69:11:8e13799e2a8fc55e320b307c066db60198318b2a
79ce0721afb234e6e4ed59be6f63fcfe3aed9c5dd43b66a1e4c72acd28913309bdc82a2cdc47d981cf4fdc711fbe72efad431c69:11:068278627f1a77ba7cbe57a07679836c59801388
c72282e4dc5e71aea6f8d17fa50432f82a0de4f8e0e78cda1b5361f01cd2701852e8fcadd1d930fa134d8384358d11c0d4431c69:11:604b2d497a33b976226c1dddbf30ec6993e9802b
612cbe496223d1f2b92866e0b8c373e2ec1cd2ad9d493fa90dd1cb52d9894d01cfc595a294d0a32dd8071c168171a8eb6472be6c:11:c0e7a1ee06284644e889a5d1de67b5d98af054c5
67c833a6f095b3f1f0dc56b19ddcf5748001bdc873349dfc9e16a8aaafe47a49ed09ab366258b2ad5db398f05b4ac7a695f3a586:11:b7d7f07d9e0917db138742cf174d7615882c2154
0123961616dbbc92016042b593b32d4111e7d8d270d1f4a1b45f5126bde6512d4d0b598075c12c73441425a5c69714b90ea2a86d:11:ad14073c9766f68184afba196cbc900c00dfc5bc
bbc12715059a68615a70d83000285e2024503c2f8ed90474bfaaf9d5f49303270f2b59f017a3e6756d9c4379fe65671acdcc64bb:11:fe472eaba7c91a757f20b1727ef471641a2bd221
3a396120212d89184f7537cf3c9f3321cfadf7f2d04037ebd2e63ff38ccaf6181d7c3c87c70815b7fdfbecd26153e1d3387c7a6a:11:f6eeddd9425834a83be9f39a7ba593a9dbd2925e
0bf1375ef91caeb029bb2dffabbb9aae6af67a561f043ac2e0304083594146c5c00a1b81076490c32abcc7f55ed6b441a5aa5167:11:edf9cb86cf75431d3ff9b1980962ceb4c3de76f0
1ec84222c72bf0cfe68daa6d72767ede2945c6a3f3934dd8ce4b5f05ef98815e134dc9183c73774daec6513d5e3c48d2e2876baa:11:f94014d00a5a7fe4230c418905c4850b91bb2da7
81b3b7606b4d074b1a5add331e947240afa2018f51449b2e93b25161e8f813b8cea27cf42e2deff730af7fc2924f25e1bfaa22bf:11:f9afcb3f916d408d396bf072d477599610f0ffaf
2f93e6a829558cb92d9bf1114ee7e87d0d6942e1ec3bb789a7a2b5bc1eb87b28bf139057eaa4b162aed4016e99d44b1c006f4a67:12:ea52b57a285f77fe0d88832dd05431040149a450
113ead29810a18a113bd29d54667825fb0c4a318e18087cc03e1d33ffc580b27350f565551e00b0046260b46ab7433f3f0e8ed6d:12:1b06ab72a39593f2927cbef97701cae7c060bdba
797ad5fcedd17ddc3ca34dd3fdd3726420ac074ac98f0cd0f1c653e5925e2d25490976c17e2e215b00a78edcab641f0e3191fa70:12:f44b67b54bb362be5663455a7db1732142657a81
e72096b67b81788eb8f4ccab2dd98b532d9f15ac72adf74dd59ff2da96a820e5bf13750c19fc754ace2f6008179b42115bf026e5:12:28614ac903b0a2a4df77b31d2abb98ecd2959a11
273e5a30d07e1f97896e874d0d06522c64e3e1b1c5c9ad98f751c106366e9c46a5d287c64ec4a6d1e82361c40a7162dfc918af6b:12:761261aaeba882cdfea6960c555ef01403fcf4eb
560da074a1117df1d57a807f5b3dfb53cbc06853e50bccaca6bad0cc4642140ff70cde8433ff8039a9723fc07bf480c5a3431c69:12:fcf40a777669551e7d2cc2511ea81207c847473d
8fac3105b01109447c80354f4f99737f0094c059d4a00038442fa04dd5e165876a4b7b3825ba1f35401c5585b3c56450b2431c69:12:dabc802f8ee8cdaad1569e6705dced1d1aaba5e8
c6ec84ec1a7654ef63009092c6fe027b94d15ab91d39f2db5191527f06341282abb81f31be94dbf0f53e7e75b9702849a7431c69:12:ba2db31dd50b8e1a939ecb8dbda3916b8b74da76
abc464c5f34647040d61e8dc9d948f1b23c6a0edb46a452f7ba5779fce4d757ae7253cb2d93746b3695493465ccdcdf76142e36c:12:fffe2ac127c4cacf4a3844b30da4502e9159027d
d4aa50146d2535bea038fecf61baa146c8e83fd11182df01060a7901b6d3de9ff1d99fe4753d513793e9f06f385f24a2ad431c69:12:c6dd3415575a2e06d24209c9119fcb485ac8b1f0
9ece71d8f004b4b012f4fdaef72e57b62754eae19d4b464411d09d853cb5b2fbe14a9c6ac2efa808da572a4829d65c82b1431c69:12:14d9b7b48d45aa09daaed9563feb27821bcb66d7
2e246b69253206ec3df5c77bd9d3cd1f0730b4419165310b35f8df6b296148017a07965684c4016033c991437bf2a0eed13ea24e:12:0de48d411670ae17f4ab4bd1161e9ebf908f98f8
e39d7759db132234fdd94965d90b473314de1de8e006115e17f7e7abf394ad42310741974f32796c6a9bb43b1f41a0c8a2e2d944:12:4577049b4ce50be1ebed201f9b019a1e932202d5
34b8125d2774b6c0e81f422e80338dd4b807141fd3a46436ca46bb180065096ca41acc23c78fdd51620c14c09d22ac03c5431c69:12:1a42293429b8501da489722a8dbcdfe4139474b0
1c9725aa8579fa8f565f4b98c57d5ac2b5d778bdc00c322165a0991f7c73b529d8d8da9b95fe7e992fe7cad635ac34b5f56a3fed:12:bc741f92e30d64bd9747c113f0dad8fd1999721d
1348c3636e383aba82575c853aacce71d946e286c68de2e21df1f095f3807a44acfcee506447f45f6020f98c48dda027c3431c69:12:11d3b9cb4857fd55fa38e8985b3f5c721bfbb897
a45d07bc6c49b56b9b5c5813ae341119b873b9a18672f765c85bab0384189c092c3c82d8371fc6163f040bbf4b470f72f7478c66:12:d5689e14cff3b776f13c8ea88c43ef901a91437a
f12481abc537ad94bce4c76dbf2e959e0e9034755912e33febd9b26bd5c31ccf508142c5b8cfe86271ae1403d6d4a999c4431c69:12:2ecab2c8e713c13ee9b429d5ff327543db567ae0
60d494246563cde9c23447dd901ae05dd172ec6c06db9ba4edaee069d723004e921b0c0076745c8e0da7fdfdbdc3333b3fc66c6e:12:346205d60371f41f912cb3518ffe87b590ec98a7
ffeb01ca878d130c7e247e3b42cba5c7ef5606eed20ca237a8c06de5a78bd1c903194fb1e3c3d25a1ef364ef5a9cffb657244369:12:8e09302381ca897db5de727d0e53cc5dcae9de00
e0f6c7e0498a6faef21bba199ac6bb1ba1d98e0608b72db0e59431b709854e14d5885afe8195912308a04135dfb945380eac359f:13:1e35dfdbee3df77eca451ab074f209fa18aca499
c0b4a98972ddd9e3e456573ea3391dd87513cb6ccb808c4e42b1a93144263a80c454a22770b1b9ef8e61ba5a10c675df0db77b6b:13:6fb152510ea041d337ab3f91afba6f3410ed4d9e
318309eca90b82456dbd2c07bc2ad94990045c8ed048aab4e96ecde2a4f532af74128b9631110ddde65b54ba8d3192e5e53a1c88:13:e96309706ec6211057edea5a1ed4af69030f71bb
dc5b88f03427457724b663979698e1664f5c3e5ae1bc8ee69e5a1f945ee96553acbb9dadffe4632d8c03cdd6379490e4a67ff867:13:20360f1035311738351bbfed6bb4317b0bf564d3
99f64b35809ee7e834467869705f518d41546deb22b9f94b91ac16633422e5fa65da463eaabb15cd71811eead8d365ccd8431c69:13:0116854c4f9bccd9f981c23c722340648869a634
822958661fa59bf42c9db794872813bbfb2a884dd0fea6a7976010bf2edde80ea0f46de42c9cc4c2cfc281b44a7f782ebc431c69:13:8524ff7bb846a0861a93710f99fee685d2953aff
a219706e687a51e3252943fabc91e1131c543eff9cc14ad8e11af3a68a5d60e4365a626012d021892acedf83a57f9c228edcf7b6:13:51d701d082f9c96faac0a8384cf2bf08c0fa8501
e91331ac94112e4507879c827b26e79b33c180ac80332c14600ec5535ff7472cf150e67eb832d1975026759288ba3c0f08ca3653:13:7224ab41786fa89763d32db243c468cd0bb9cf6c
9f4378373f8c479492e26545d2a8e82b8df69903456971caaec280f3b32c0cde60191af563c85327b1122ff25bd492ba896a61ce:13:7e407bcb6013695426601b6e139dae3e118eff22
807d3f9a06ae6b0c8821d6c8f8fd0b4835f332eada076273747b7a2ea2bece2ea79b61259feff5eb5a7cbdd4e4f0c3b8de08656c:13:afd483c37c0ba1317872f960b2acdbdd422aecdc
ef2a7c594194c149675420d87b3952242389758cc88a22bf961b71b48aee472db8b91cbad7548318f1399fd30b7b93c771e92d68:13:92bf8a4831ba5a0da36bcdeef9786bded0472e92
12594552540a22d07029da7d6998a9090ba8a4710acc78ee17397e2cd57648c4ed3724d2348289b8b063827a60f44d721ad64d6a:13:5c106fe8233388b83a3d9aaccff80fa082d55f42
aa8c16d53bca1d121b9462f88a07063d38a38762ee0a0549a13df7d3f13adc56adcb0a9e190950a5f2b7c19d26370464439eba6f:13:5c05f0c9ffd13017d504209018af5ddb5242cf44
6249551c216dbe8f525c35908a82d49e28a839b14bcda1bb055f09be38f26c72c9fd4ecc43e10235b9025feb5d8e39116386e267:13:5771dcb8c7893a81cf2b5d1daa73f7a75ab22645
6e1087308648dbf085a115fa2e99376977f89e82cdff014c944087cb23d7dff103ec978663371bd5946d3f06b903d31db7268377:13:cbfcc0d72134e6dfd3a4c736c484d128016da272
db7020ce27b26d9f33386ee8d9ee7f8a8c751296ecd19b853221edbfdaf54608ec0d7a5261592f27136cff354fd32ac801f7df20:13:a3b6f572c4170d865b8766e8cd92fa67927d4281
cf69bfb019e0b9a8444fc8361152c404e77c69c413960845ec11678bd8752b49bfd89aa930e40a9e685094554531867c855a9ebe:13:d161048a63717b8cf38d2677f91de8508a7b723f
3a203ed0a36ca538e3ce45a7423af3852bbbe7dfa7f55621d74c13bb9181d1ba4624606b3159905647b13c05416d3305a5431c69:13:2ffc4114f085d46c96fc7567762982a0d2850807
c6680f6482d2fd6b1741bb44b7a8a60ebd68652de10efd36524ef89ba9ff7a328b6163e5b5eaa0dc6811e58242a7eaea769f6717:13:6225fcc739976495f3f0f10479a6723f415fa909
0adaad83731423f3704a89fe4cc9ebfda52a14713320a59c8370110ebe666f7c5b3d9c75037e5558e70ebcf03b5cfb56dc431c69:13:84fc9306f6d1646a204291d4f9acd30ddb1c534a
084ac9d5cf90d2a805d77e0a779e07a714699031fbe39942b67b461372f4855b6d53351728b3627b10166959616da6aac8ba3a67:14:80e5e994e1879d16d3e65adb131542351ae2ce83
0c0cf68ad3567cf92d6b9329aa5578b223a083560828613aa82ad693cd3b85ab8d2e8a6c0525e0f8ead3e230933abaeae68e0d4f:14:9d06e57e8c7032e9eef5525de840ba614a7773d5
a554817d3f20fa2c095563a45cf67686c721c65efcfcc2c3b0e8d2143a4f56cc85f83bb2d7012286ef1a27d216971f596aa91029:14:f394a7f0e8852bdd847d34325eb468815bc7d24a
466add5dec3b07895ed8d7a1d7e423e412033e3954417ca2cf0c27a04f0b4b48193a95ae05072229d072ab9313cec7086e51c8bc:14:4d409743b87a9bd3dfb4f194e4d31e67d38a0c94
583b0a4083e4fcf61720ed67f6e81d630e5a3f8a1a4ab93c1f281715df3fe4681af8f9c11d256ee00355050ecddc2916b6431c69:14:61288a59c368903f6269f16c6d781a80802d2808
39e9ffb2e241a2f260fe859fe60dd63b97613c8400e545a2aa921ce865967973c35f6677a335d2cd7c4bee3f39567625a6431c69:14:cd2a8fcbb08fe0e82eb60fb095ca55099371ce6d
326e88025e1896bc3142913c61a24d510b4b5d612bd29428382a263ffd4818c92d406293721c01af6c814a890d7d5209b7431c69:14:7e9d33c841875848aabc87ef39a9eb16839f9b9c
8b605289a959c33d22ae2a21ecb031ae24bbe5a92c2fbd554ca74f2e7b40bdd12de28fc9fb781823d13fc40fe74d63a1d3431c69:14:cb9d4074c771379056caf966df64ef04c17ec1b4
474cc354ee638b4ba3830c80ac4030bcfa6ffc2edfb08b910bb62bdd51455e43e5e3662b16a20965ec4015f80079997efadc2b6d:14:a4a8252b14d2a82967bf51f0020797ba42c26666
0072d65f129f5a5f657d3cb416611e4f1065aa042a28ab948cfeb8cd89efec6ba496e168070520a6b272c61f647a4e79dd1cf96d:14:e26a03e6f3b4117b77b5c349d820b9b802939a01
eb191800f89f5ee2ed21e31d0dd201e3f559d7944634b18ea144e5c09a05ea175720f6c1ca94ebf4b5e9e6d3c3bfb9dec3431c69:14:88ed9263a4773962b5bc0f4356be960ad3e0ef95
e268f8502206c212518bb80c11e33b392f307ef0d13e9cba673cfb3e2a31f9487e0c59f063aa8c5d1f168fd9e6c7b25ac4b2a70e:14:e27da9c2c56cbb4dba0d34a574fda957111a0da9
047da264308efd76362ed60d674b698ce7185b1f82343fa2450f224c98a53235de25e2392244ac3ec600064935c64145921804c4:14:9645776c8cee5f1b870bcd8bb6f8d5ca5b7f6404
386c4a8110bbc522bc0a0e9cce24983199326f97a1986de9241eaf86ea09f76d741076f89f1e1af6bac89055228e52a2a2431c69:14:cc826db646ac702f03244aa4a36467c8dbea8fbb
ab0f7aaa50e239cc2fae034b00da54dc5da450b3194b18f751ef5052f7398b0dfeae25cb531a1565f99448c1ddb002cbaa431c69:14:d68c50ec7fb451dfd9ecb865dc4e6d1ad9869d57
557de9f2bef71bdec381ba134ff8c660b678771d414985e9b7205bc9dcff9f0debc0dfb34b74dc2807266a1d78a50efa3d785f4d:14:6ab356d7da852d71cc7311a9fc457b5ac141da7c
f642d91f188f831fdc4de2c0f7a856b3ddcfb2eb575a13cceaff1279c0138e08169c73ad1bc73b828efb16fd473d0aebe8042469:14:9033fb279d817c7341a36bbb79dbc5b6d8da728b
ab25d39c779c9bd521eb0b8d5d0c42669d552696bb19fbd7fc25873325864e79aeed1690d8603c27aed7d7e322585386b0431c69:14:6a1f9353d3dd6ef21e64bd4cdf3ccd734adbfb98
3e6c280205cbb4a539b1b1d42d599f4c109f7d2d858e9d40d0b187e7578d1f26a31b1d76334a38d4fd7e478eb73423f50afaaab1:14:19cfdfa81688222fda8ed3fa5e17d75f5126e9f0
4530967a28017aedb8d9f8feb46c12362288b0b12ce371c3b45ef31b0a27de3fbf4015aa7394d21f2969f699d9c67b2eb033a270:14:cedf2869cc038ee2bfea2a14ad32199dd8c9464c
031f1c4ef5d2e6589ecfb5d3c0ef9344238d00a9daf4158d7055f3ab513b14a7bb1cf41d939525cfd262beea299d6256d9431c69:15:5509f4e94054cf95b251cf72b9181cfe5053badf
ad2050bbc50b2d423c616cb1cd6ca0c1d2771d9eb2441be486f4f3b112335fb95a766e1ea972dcdef9afb3e527549abfcd431c69:15:03fd1c14c1b3d1c097be6ca0168eaed541581ba2
762210b2736aaaba9837a66b9fadfeb60c2d7041ead0598ee7c07fe2f632baa44e04fba220eba75b3b165f90d72f371d1f5c416b:15:04395077ef297e62fa166becb159f61bc2d0570b
c7f4d49b6a9da5096f51d432bad2645626baa94d511e922ce83f7bbb2075804744b46617599c6507261820b20265b960579938be:15:53a88e4b8dc279dcc0b7bc0215ec47e91ae99980
f50b7e7a56c44abb5d9fecb1eb3a3bc08dc9e8d06239ec627d9c0a096eb0b68ea98e224e067711843cb6603d35e684de092270b0:15:45f413fd9839c9a9edc34a33637ec7e81b183c25
dd26073de17e418b4bf04d379131705848992e0b3cd2fea8ae943560d9761dc44484e2205e60d587265d86b5dba7083564124867:15:9c435a881ba9abc908f8a54f8b674f164066dc0a
6c1c444b1725b8c7d9c49ca890fa04821516de4ed08babb78c02c311bb3e17c453dddb51e46f986a365d098dc29fe6255fd12b6c:15:4e6ca1a6f1d3903a4ece57bdb012eafb81752981
5807d322eff6891d79b28cd9ebb6d8fefb0227b706ac037a738d894e392f3a9ec1d9222ad669403cea9f600037c7fc37d1431c69:15:c16107e38e92d67b59207c7e3c97524f99d86223
dc1fc02ca1e392e72e9c4c6e12f10f4e5acc3c62ac9e4132fa73a79ffbd0a1e82c3441edc83b59af95461f0cf1499215c3431c69:15:8f631f6bad05e526c60883c03629cb401bbd8e90
d26938e3388944cea5a8ea4b25adb3cb4284b979f72e29cb85f0a11fa3af9b3f8897b613a06c6c8c01bbf57d275d3da1dc431c69:15:18a2d6bedc29bbcb44e2a5bb9b2f46bbc2c4f323
36515116621ea8946f8b6f0c5e4c9c9b78273dccbd6ed9ce2fa798a025ce437692cd9c8f45fd2f75dafc65c4eb10811c1fd13b85:15:0896a03bbcf2bd95cd0e256a4cd3e1d158c071fb
84cfa70c90ce8aa85a15f8deec4e92a05c2cbb68c8a9a1a5b479536a8e68d96326a1b89458854fbd3c7cb4b101a26a0dd6431c69:15:9d6813d78bf26257a4ac8319f804ac31d82dd413
092e9929d7e0a04708773210ac4ce8fd8f6d1cb5727dc5ae90e9916ec5f271b5b85f52967bbd067c2a7b8c9dff7e9cef06d49d8d:15:cccf1fee5cbe1096298006ece60ce7ef089f0969
22db64237c62e3c36c277dc724fc057febbdecda987d64db42e71c24615c522a5872137486f93b4e3327c8ed88fb12988255b265:15:a00d3503dad8ca9daa514237aab1518dc88316f9
72b2e59b6e33c6157c9d9d2169f83e7f0ad60197384a53d6d0d5a59b92b045e1a15f858344caadf72cf91216ef1290b6c2431c69:15:afe29c05d4f2075bd85a03deccb665a290c4f9d1
47943c8e51b7786dbf8e2ea907b9d8e3d45dc44ae1862150ccfd9f3c3e3812f31fa7df748164e87a7121a83a0725482087b7b36e:15:8773c9be4a8dd017b011b7590d94ed0b01fb62ba
4fee8ff17fee977b3b7187758fb355324f46ca74d6dfe444efc1d2f5a4ef93c85f780d96bf1fd97677ef647b47488452d99b1c4c:15:69861f7d4afaa2b2efe866ccac4151b19bf1abc9
27c68c0d2eb5b771d1b8d8160970bf635a0234637318a9a96c15878f119c6eb63b7ae65d1a9f6e6e06fae470d6c0b69d83d04d68:15:1aa75095226ffe7e70a145633fedf16189e255c8
882ea2e1d2f1a34a6f657dba87539947e8ef0160120b6ad7953dd8fd0279c8b371528b8daaad49c3518c049ec53abdee6d3f7fc5:15:d9ec89113c16f4de070638d363060bf21967c429
8590e8e8be5fabf63015d06948b7dbeb31e75494d8c5ab0deb381ee373d05779e6a507914323989552d4f69eb9f69904153a1766:15:2eecd87de027d502d9bf83a6918a48a6c2162e87
e70d289eafa40083928740f020b27d66efeb944bba48cfb1a504689568420e9a9517df1ffc7dbe7e2dc5919955102cabd07f5c0c:5:27993a4441144e160e51934b911e8ebbdaefc2d6
a9e3bc03f2e31f1374b454b5b0b6ff6e6994750c7c1ef1f3428003b1472d7ebda8220df014cca82df2f3c76519d0c2ce5d983195:5:dbb26cd3486683b8d7b98abb5b07697d41b41f2f
4909a0aa8155978ffb9d614e33c6021571321db9115c9d90bfc7c4587bf7fec0464fd85360efd214621e13dba72955e8a4431c69:5:a3bcdfe3e63dae314e7695dd5d720b6f032570c3
aff3437b3e0638e1e6c2c080b210290260a99b7117f271c412321cf2d3e483c12add457eed709419647ac3891b71cbcf264aad6c:5:9260989e6c2a4d78c417528ee7517231ca2905d7
d3e2975e98841417ab195e42f77d4322eff1b6c7f5db1d4a4778a1dd4ad4d922bccda4e2f6ab6c72fd3b3b3d290fc831c2084f67:5:18247fe199c57bd017c609f6508283a6c1f48491
b44b0bb06a157f123b41928df58e53256b3719910ff857f2679d4689011cb7433b365ad5794d144136f97a0e9b404e83a5431c69:5:d4ff1a6e49ee7d0aa350495f5908130dc94a7981
96ba9064c1cc882661991f442cc6854e36ef333e52f7c3aa270ca1b81ba661462ec90edd90474f8ee4634624c5e24e6258662792:5:06a6a07fb5aa177b72e4dd55189c4b9640449306
612d8e332a17cf86b0056b4c625fd586d3a0c8ffb5835e1e6de4c77ceccd71b9f5a1c4482b7228ad73405029d4941e36a96c3d70:5:45423d6a22c157d8be5c29ae66feb9db1a220b30
f156a359418dbc0a539e7ed320cdb3e48f4d66140138de299c2f3561848423c07f5d8797c65555fa52c3f5e6e335a7e2c3707a90:5:3abdc608d5d7a0a518b1b613b0657e66914e9867
a467173f4c260f1128c7ca834c7011261d48a4480e3a14b42377a914ba4dcb2fdb67db63fffd5d84b58bc4dff95ab172eff26b50:5:8e7e0d7e66a45c48fe583bb4f7e6bef5806d8b45
059b83a6f2f63be157187dc9861bc849bb879fe1718e2865714c593abd98e1139f345777ec192e0f0a6e33c800aa8372432f946c:5:af9a5da32d09ef5b071eeefaef1c6c53931dc023
4e1329c58eb2872dd805a9ee637cb36dda1517828aeb0f2a29ec22df49e0ff77bb967323ce1b85fb20f259e8c68823643acce672:5:f21861b524f282b26abba94c1c49b7481b4b22fa
65f442580c9584fc251a08d8a37d400802b01bd91f733125e131579fe4d79fefca2e72240e73ed7bd819ca036a7ec2afacc57f66:5:34a5fe29b39c685d6f003d3f9dfc1b901812c080
fe62022e8c0a19e78677c8b82d39810ae7fc77d257173fa98325f1ec8bc1a9ee5a5658600f7eef9351e51718e6c27312b3431c69:5:0348f30ade815e4f933bcc8b95c8f7d1c8a43ad1
5750137d8dff54e1e65aa3d13d56fc491985c48e935526474287ae2222885272826e387ec178bae5093ab064ad09697dccc15150:5:0f63a9d4a6fffcbaebb860a5ff788bf7d36ba3a8
d2765c958b708b23e5ce789199c5a4bf32905f4ca1716897379d5136b4492acc4f3ae7af6b1352d62e0a9dc2fddec054a745ee6a:5:934c4ee90b77490017da678f9096b18781971e4f
44ff020611611a1c84d81e396a4b17aa1d684b44a5b9fc5ef9935b6bc540d18a03a096c19a0b799dfb321db2c893c1cfb2d6a310:5:a6f65b45b229cfbe7bf02bb7d85f02489a032815
d0895102c97af7f00a8a38a73e23705e7be5fd563dd567c98048facb3f6dba73b2937329f138a33c2646d2fe48e83edfc7431c69:5:e4b6a7074bcab128f79bbf8758d2485982e4d911
ca1019d3a11b41aa3d8d3189d02e5b72bcee9062b290dba9bd871da24ea04d2cc87c20f3d73a8d9ee15eb8638db1e91dd1431c69:5:aaed0ca04ca1783d1588fd9fb10205df4342bb93
f886b6b49d58758b6fcf7656f81fcaff5a93ca0d673556122f065ad5ab3fa80b13d7755355be2162c0d6b5b53bb2d024b5431c69:5:57540395c653be160acb639c66c96dd08872d886
e7ed4002bf3826b4ac29cb698f8e998405c226ffc8b11d2075fadf46b01f530af883d0ab374f26260c5c86d568ea29cd306b4566:5:7010ec3202e5d19c099648a05771fab7912e3d70
1a07c7180f2943068d4b0a1bbf6700f152ffc2acdd085a28646de36d41a1e5647fa1f750c85acd50fbd9ac5e526901a2bf431c69:5:602eb37cbc3413efdcc739622e2a11924a1de9de
28a646dcd63bdb3f4455aa6792493ca2f3296dc2fa31b9c12d50df9a41b18f6abc5546fc6a9359b1062f182fe6b7c44202f2fd72:5:90f0e87993acf53e0893d1700ca7ec9f130e62cd
e8d67406318402ff35e36bba019e160246862cd519bb6fb87f0aaf6a1080d34e27b17267d40b5b9773534178c6ef48f7d952bcd1:5:df3925dd42123689e96202bd927efc9891a15ac7
eedeb8f87400da0036d86572e1cd4672fcf32040cb7a6277be8cd7359ace871b0dec587a02223bd77637a90d2307e3af4a1b89fc:5:e17502260cd8c312b378cd1c7ce409b6102d7c58
e932f6d3f5ca3fa608a1aeeb935d14f2f561270fde47ad2c509fef2a8ba11399fefd4c1d8930533932d594596521333f9c3a6a6b:5:9ce2b89e48b83a177b863de7e602b4de4ae44426
aec0f37410e67d8484b622d3b2942479a00c42a1fd78bd049f2d7679d1890ecad32c470871a4cb916b5383b51fba5c93dba8bf67:5:054cb5c95aa619727d41f8cfe0655f16d3c4e040
4c55c117e380ec24f255a591f3d7390d9d275f98733dd891360ea5c33ac8947977380247bf883e43f7ae4b6b27f5ebfd4759166d:5:9312c1cf4b9051222832ed7307da95a5d8aaa3d8
c9f2500005f7191bbfa0a5dbe867421a0502e28f748838f655c87ce9990ae3ce350b9c1e0af00d38311767c7c22ecf3e01f4da88:5:fd8a0e178e00056da1edbd0a74e6dcd890cd9737
358c8edfbd977ba51cb3af01e60516b0d9e704525333f99277ca9015f2f18fdee0b76d96150fb4ec89203c991880872dc039fef3:5:b164478e98b8e2d3a695477d8944798c8a9186cb
813c91f9bb6552653016e52d7e8b6343ea7f49393fecb67443ae20c4271f1ab6559aee01a18921fdbcf0667614815e7ca6431c69:5:0cca890b9a577bd936f491e146cce73dd3ba522b
7f38b105be2c1e317b42c51719616e33c1abb34e8e7531bd93ef69ed9142cdd782312b2cf70d807dcbdb60b5cb7b59742c68811a:5:85c6fcd19dd4a2538fd19505ae25643a9af740c5
3c33928dd070664f4951ca07e6bc063c83f9861af4a4ca5ff12e532756af3b94428d7efdd5b60810f42d2422bd688cda8827bc6b:5:3f08503ec1ffded85f07c9525e97a732594f6631
a88c355da1d95403d89bfbaa7ad2b75f4ea4d16ccec33614d9606694bd867fc575affa796d1d72ac826d327f1e6387a2f942241c:5:b418c8537044cfec4eef3d2e0299748dd378e979
3112bc8575f20ea9f3b309473de3ab7a5851c321be2a1bd24e7bd521fdb11f5f3f6613bc5c869765e785f44686a6ec3c854a2b66:5:ee9be87753408cef4a54467663ead88fd8ef9bf8
10d2168e7b3218812b08d7747a0ea1dc8be33a42d7f70bd6aeaa6a6b65c526c33bef9085ef6de6fdcf449af425d296ab012b276f:5:c337e608701a093627acfd6e3ca271a18ba98dac
af1b21c4f644495dac72b99156965af9b9a1a176d5c8a80d09a774e0778ab5406bdc16ff1a482c82328f3b483335a45ede431c69:5:cf0a4c5539b657e86a367ed9371a2ef81b81ce0f
1336bfe5b8e0aea192cdb9dbc27a652e31c2a452b2f579bf5cace8d35045b1befce6142c8798397b3f6723f88a0ad3a15ae2e424:5:7a275acb84f98b5c4498eb915e217783d3c63c1e
59fb6ac89c41939377501a044a58176c078d77aa515471f7a32de9262cf46baf8433e22d60647702fe1d960576aef1d3f6a12ab1:5:ca1296ad7550e712711afcb6cd99b42bd89346e0
d0ae149b826dd9eccbbeaffdf134d9027ee333de06c0c2d2816557ea8a94aaa963a19ba2ceb9e28ac3bdaff718a7df439f8ab265:5:28eac303ef393cbc4f9a8303ff673c3f9122b886"###;

    fn hx(s: &str) -> Vec<u8> {
        hex_decode(s).unwrap()
    }

    #[test]
    fn sm3_vectors_match_gmt_0004() {
        assert_eq!(
            hex_encode(&sm3_sum(b"abc")),
            "66c7f0f462eeedd9d1f2d46bdc10e4e24167c4875cf2f7a2297da02b8f4ba8e0"
        );
        assert_eq!(
            hex_encode(&sm3_sum(b"")),
            "1ab21d8355cfa17f8e61194831e81a8f22bec8c728fefb747ed035eb5082aa2b"
        );
        assert_eq!(
            hex_encode(&sm3_sum(&[0u8; 16])),
            "106e34a2b8c7bb13156cfdd0d91379dcc47543dcf9787c68ae5eb582620ae6e8"
        );
    }

    #[test]
    fn key_hash_xmxor_and_gorgon_helios_match_sdk() {
        let key = hx(MEDUSA_SIGN_KEY_HEX);
        let (hash, seed) = key_hash(&key, 2_378_451_149);
        assert_eq!(
            hex_encode(&hash),
            "1b35023431b99a949ab7b70fc50a30216076492a6229d102a7a33fa3a1104170"
        );
        assert_eq!(hex_encode(&seed), "b0dff9ff");
        let mixed = xmxor(b"0123456789abcdefghij", &hash);
        assert_eq!(
            hex_encode(&mixed),
            "5c69c37694106e8cbdb2e074619a1dda6c5a5a65"
        );

        let mut count = 0;
        for line in HEADERS_V5_TSV.lines() {
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            let raw_url = cols[0];
            let body = if cols[1] == "-" {
                None
            } else {
                Some(hx(cols[1]))
            };
            let ts: u32 = cols[2].parse().unwrap();
            let query = raw_url.split_once('?').map(|(_, q)| q).unwrap_or("");
            let gorgon_bytes = hx(cols[3]);
            let random = gorgon_bytes[2] as u32 | ((gorgon_bytes[3] as u32) << 8);
            assert_eq!(
                x_gorgon(query, body.as_deref(), body.is_some(), ts, random),
                cols[3]
            );
            let helios_raw = base64::engine::general_purpose::STANDARD
                .decode(cols[4])
                .unwrap();
            let hrand = u32::from_le_bytes(helios_raw[0..4].try_into().unwrap());
            assert_eq!(helios_v5(ts, hrand), cols[4]);
            count += 1;
        }
        assert!(count >= 8);
    }

    #[test]
    fn f13_v5_and_tail_match_sdk_vectors() {
        let mut heads = 0;
        let mut tails = 0;
        for line in F13_V5_TXT.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split(':').collect();
            let raw = hx(parts[0]);
            assert_eq!(raw.len(), 52);
            let variant: u32 = parts[1].parse().unwrap();
            let want = hx(parts[2]);
            assert_eq!(want.len(), 20);
            let mut qsm3 = [0u8; 32];
            qsm3.copy_from_slice(&raw[0..32]);
            let mut bmd5 = [0u8; 16];
            bmd5.copy_from_slice(&raw[32..48]);
            let ts = u32::from_le_bytes(raw[48..52].try_into().unwrap());
            let mut head = [0u8; 16];
            head.copy_from_slice(&want[0..16]);
            assert_eq!(hex_encode(&f13_v5_tail(&head)), parts[2][32..]);
            tails += 1;
            let got = match variant {
                5 => f13_v5_head_md5(&qsm3, &bmd5, ts),
                12 => f13_v5_head_sha(&qsm3, &bmd5, ts),
                _ => continue,
            };
            assert_eq!(&got[..], &head[..], "variant {variant} ts {ts}");
            heads += 1;
        }
        assert!(heads >= 80, "heads = {heads}");
        assert!(tails >= 360, "tails = {tails}");
        assert_eq!(
            f13_v5_variant(&[0u8; 32], &[0u8; 16], 1763460000) & 15,
            f13_v5_variant(&[0u8; 32], &[0u8; 16], 1763460000) & 15
        );
        for ts in 1763460000..1763460100u32 {
            let ok = f13_v5(&[0u8; 32], &[0u8; 16], ts).is_some();
            let v = f13_v5_variant(&[0u8; 32], &[0u8; 16], ts);
            assert_eq!(ok, f13_v5_supported(v));
        }
    }

    fn parse_env(v: &serde_json::Value) -> MedusaEnv {
        let num = |k: &str| {
            v.get(k)
                .and_then(|x| x.as_i64().or_else(|| x.as_u64().map(|n| n as i64)))
                .unwrap_or(0)
        };
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        MedusaEnv {
            pid: num("PID"),
            ppid: num("PPID"),
            launch_millis: num("LaunchMillis"),
            clock18: num("Clock18"),
            clock19: num("Clock19"),
            clock20: num("Clock20"),
            channel: s("Channel"),
            un_h: num("UnH"),
            fkd: num("Fkd"),
            pd: num("Pd"),
            sts: num("Sts"),
            lp: s("Lp"),
            fl: s("Fl"),
            status: MEDUSA_EMULATOR_STATUS,
            device: None,
        }
    }

    #[test]
    fn medusa_v5_matches_sdk_vectors() {
        let mut count = 0;
        for line in MEDUSA_V5_TSV.lines() {
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            assert_eq!(cols.len(), 7);
            let raw_url = cols[0];
            let body = if cols[1] == "-" {
                None
            } else {
                Some(hx(cols[1]))
            };
            let ts: u32 = cols[2].parse().unwrap();
            let device_id = cols[3];
            let env: serde_json::Value = serde_json::from_str(cols[4]).unwrap();
            let rnd: serde_json::Value = serde_json::from_str(cols[5]).unwrap();
            let env = parse_env(&env);
            let rnd = MedusaRandom {
                message: rnd["Message"].as_u64().unwrap() as u32,
                key: rnd["Key"].as_u64().unwrap() as u32,
                packed: rnd["Packed"].as_u64().unwrap() as u32,
            };
            let query = raw_url.split_once('?').map(|(_, q)| q).unwrap_or("");
            let input = new_medusa_v5_input(query, body.as_deref(), ts).expect("supported f13");
            assert_eq!(
                assemble_medusa_v5(&input, device_id, &env, rnd),
                cols[6],
                "vector {count}"
            );
            count += 1;
        }
        assert!(count >= 8);
    }

    #[test]
    fn default_env_device_layout_and_flags() {
        assert_eq!(default_medusa_env(0).status, MEDUSA_DEVICE_STATUS);
        let query = "device_platform=android&device_type=23127PN0CC&device_brand=Xiaomi&os_version=14&version_name=7.4.3.32&device_id=1234567890123456";
        assert!(
            medusa_device_of("aid=8662&device_id=1234567890123456", "1234567890123456").is_none()
        );
        let d = medusa_device_of(query, "1234567890123456").unwrap();
        assert_eq!(d.model, "23127PN0CC");
        assert_eq!(d.brand, "Xiaomi");
        assert_eq!(d.os_version, "14");
        assert_eq!(d.app_version, "7.4.3.32");
        let again = medusa_device_of(query, "1234567890123456").unwrap();
        assert_eq!(d, again);
        let other = medusa_device_of(query, "1234567890123457").unwrap();
        assert!(
            !(other.install_millis == d.install_millis
                && other.storage_free_gb == d.storage_free_gb)
        );
        assert!(d.install_millis < MEDUSA_INSTALL_ANCHOR);
        assert!(d.storage_free_gb < d.storage_gb);
        assert!(d.memory_free_gb < d.memory_gb);

        let input = new_medusa_v5_input(query, None, 1763460000).unwrap_or_else(|| MedusaV5Input {
            query_sm3: sm3_sum(query.as_bytes()),
            body_md5: [0u8; 16],
            digest: [0u8; 20],
            ts: 1763460000,
        });
        let mut env = default_medusa_env(1763459000000);
        let emulator = medusa_v5_message(&input, "1234567890123456", &env, MedusaRandom::default());
        env.device = Some(d.clone());
        let device = medusa_v5_message(&input, "1234567890123456", &env, MedusaRandom::default());
        for want in [
            proto_string(7, "7.4.3.32"),
            proto_bytes(10, &MEDUSA_DEVICE_FLAGS),
            proto_sint(21, MEDUSA_DEVICE_STATUS),
            proto_string(30, "23127PN0CC"),
            proto_string(31, "Xiaomi"),
            proto_string(22, "14"),
            proto_sint(1, 1000),
            proto_string(6, NO_PERM),
        ] {
            assert!(device.windows(want.len()).any(|w| w == want.as_slice()));
        }
        assert!(emulator
            .windows(proto_bytes(10, &MEDUSA_EMULATOR_FLAGS).len())
            .any(|w| w == proto_bytes(10, &MEDUSA_EMULATOR_FLAGS)));
        assert!(!emulator
            .windows(b"23127PN0CC".len())
            .any(|w| w == b"23127PN0CC"));
        let first = medusa_v5_message(&input, "1234567890123456", &env, MedusaRandom::default());
        let second = medusa_v5_message(&input, "1234567890123456", &env, MedusaRandom::default());
        assert_ne!(first, second);

        let emu_g = x_gorgon("a=1", None, false, 1763460000, 0x1234);
        assert_eq!(
            x_gorgon_flags(
                "a=1",
                None,
                false,
                1763460000,
                0x1234,
                &MEDUSA_EMULATOR_FLAGS
            ),
            emu_g
        );
        let dev_g = x_gorgon_flags("a=1", None, false, 1763460000, 0x1234, &MEDUSA_DEVICE_FLAGS);
        let dev_bytes = hx(&dev_g);
        assert_eq!(&dev_bytes[4..6], &[0x04, 0x05]);
        assert_ne!(&dev_g[12..], &emu_g[12..]);

        let pairs = vec![
            ("device_type".to_string(), "23127PN0CC".to_string()),
            ("device_brand".to_string(), "Xiaomi".to_string()),
            ("os_version".to_string(), "14".to_string()),
            ("version_name".to_string(), "7.4.3.32".to_string()),
            ("device_id".to_string(), "1234567890123456".to_string()),
        ];
        let (_, headers) = sign_get(&pairs, 1763460000138, "1234567890123456", "7.4.3.32", None);
        assert_eq!(&headers["x-gorgon"][8..12], "0405");
    }

    #[test]
    fn sign_post_covers_body_and_playback_v5_keeps_ticket_slot() {
        let ent = Entropy {
            now_secs: 1_700_000_000,
            gorgon_random: 0x1234,
            helios_random: 1,
            message_random: 1,
            random: 1,
            packed_random: 1,
            env_launch: 100,
            env_pid: 10001,
        };
        let body = br#"{"series_id":"1"}"#;
        let pairs = vec![("aid".to_string(), "8662".to_string())];
        let (query, headers) = sign_post(
            "/novel/player/video_detail/v1/",
            &pairs,
            1_700_000_000_123,
            "1",
            "7.3.9.32",
            body,
            Some(&ent),
        );
        assert_eq!(
            headers["x-ss-stub"],
            hex_encode(&md5_raw(body)).to_uppercase()
        );
        assert!(headers.contains_key("Content-Type"));
        assert!(query.contains("aid=8662") && query.contains("ts="));
        let (_, get_headers) = sign_get(&pairs, 1_700_000_000_123, "1", "7.3.9.32", Some(&ent));
        assert_ne!(get_headers["x-gorgon"], headers["x-gorgon"]);
        assert!(!get_headers.contains_key("x-ss-stub"));

        let body2 = b"gzip bytes";
        let pairs2 = vec![
            ("a".to_string(), "1".to_string()),
            ("_rticket".to_string(), String::new()),
            ("device_id".to_string(), "7100000000000001".to_string()),
        ];
        let (query, headers) =
            sign_playback_v5(&pairs2, 1_794_000_000_123, Some(body2), None).unwrap();
        assert!(query.starts_with("a=1&_rticket="));
        assert!(query.ends_with("&device_id=7100000000000001"));
        assert_eq!(query.matches("_rticket=").count(), 1);
        assert!(!headers["x-medusa"].is_empty());
        assert!(!headers["x-helios"].is_empty());
        assert_eq!(
            headers["x-ss-stub"],
            hex_encode(&md5_raw(body2)).to_uppercase()
        );
        let pairs3 = vec![
            ("a".to_string(), "1".to_string()),
            ("device_id".to_string(), "7100000000000001".to_string()),
        ];
        let (query2, _, _) = {
            let (q, h) = sign_playback_v5(&pairs3, 1_794_000_000_123, Some(body2), None).unwrap();
            (q, h.clone(), ())
        };
        assert!(query2.starts_with("a=1&device_id=7100000000000001&_rticket="));
    }

    #[test]
    fn ladon_and_argus_golden_vectors() {
        let nonce: u32 = 0x04030201;
        assert_eq!(
            ladon_header(1_700_000_000, nonce, "1967"),
            "AQIDBKM7Y7bWnOIUXmTybD6/MpGbuge4sBwUJsyHVivhtMsH"
        );
        assert_eq!(
            ladon_header(1_800_000_000, nonce, "8662"),
            "AQIDBPhgjvKhYEWp2lodHDSBnITF8APHUjBLe2ja98bNrRn+"
        );
        let no_body = [0u8; 16];
        let got = argus_header(
            "aid=1967&device_id=dev_aaaaaaaa&iid=111",
            &no_body,
            1_700_000_000,
            659662259,
            "1967",
            "dev_aaaaaaaa",
            "",
        );
        assert_eq!(
            got,
            "8oHyrVYEy1xDCDlx64ko40qC6JC9VYY/ZkjJzEl50iSFDw8Yfph1hupLxfKrA9GswSEz0Yi4goA7OQ4u+H8ECdOaQDL4GduQ3LULSq9Q4iSEGbS3L6G24GXChtnmPr6n46M2PLlKpXvF7uE0lhH4yD+X69FpdM41gQwx5Y5U3NdwXFaxlqYFszyp7dlUE6BEBWqwDsiAH8Jk9TGKr/jfHt4fVmMc9zRyNRdGeV0x6aP//x7aV+8Po8a/9KK3UNG5KEpmIgzRT6NUttkBP9gRNUh3"
        );
        let body = br#"{"video_id":"123","biz_param":{"video_platform":3}}"#;
        let got2 = argus_header(
            "aid=8662&device_id=7000000000000000001&iid=7000000000000000002&version_name=7.1.3.32&_rticket=1800000000999&ts=1800000000",
            &md5_raw(body),
            1_800_000_000,
            4294967295,
            "8662",
            "7000000000000000001",
            "7000000000000000002",
        );
        assert_eq!(
            got2,
            "8oGzD48Lx0I+DCXDwk+l2r54SBRLSexXn2DlWQdGZE1UFZXj1GWup1ztpbF3eGeKcJAItaddhQwgYm7odM2byEYHtJ0pNvNUAoumWtQPqducerNIGe0Hs3z5V7oJDVgEySh6Kqc69jI8T+zU13SblzavSSZGSegC030jul66JPvjsBGzZoerKy88GDYDbumRNPCtqnfztLNNlGwmnA+0Tv+dnBC1xJ9rIEBThybfhq8wL5YqxxstLwuLGffOIlbxoQdheycfZBDpJG5kiK4eX7b3gr+PVkmCZBkJleZIYDl22UQS7nQGJKyu/a0U2MC7oWo="
        );
        let got3 = argus_header("", &no_body, 1_700_000_000, 0, "1967", "", "");
        assert_eq!(
            got3,
            "8oHyrVYEy1xDCDlx64ko40qC6JC9VYY/ZkjJzEl50iSFDw8Yfph1hupLxfKrA9GswSEz0Yi4goA7OQ4u+H8ECdOaHRbHCQV+QFNgNz4TTRpioctLgrN97GbIKIQgZJjNRNiwbGqa+jIbLonncbTbsGIMv2WphwNMhXazKSewxik7/ecf0/SUOIiVd/3LhLMGeCIy+/ngOQr9VXnvmCb8HyzUbr01+pgwc1OKSfU29+FP4vYSq2WdmLCpvopUNQZhB8U="
        );
    }
}
