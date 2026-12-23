//! Playback V5 signature compatible with `src/native/playback-v5.js`
//! (N3urda/hongguoTV 18c37c2afd0567520135abcae312352542f09083 wire vectors).

use base64::Engine;
use flate2::read::GzDecoder;
use hg_sources::sign::sm3;
use serde_json::Value;
use std::io::Read;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

const MAGIC: [u8; 16] = [
    0x2d, 0x4b, 0x4f, 0xca, 0x49, 0x75, 0x0d, 0x43, 0x3f, 0xb5, 0xae, 0x2c, 0x22, 0x6d, 0xcc, 0x56,
];
const SIGN_KEY: [u8; 32] = [
    0xb2, 0x3c, 0x2a, 0x47, 0x0a, 0x20, 0xd1, 0x05, 0xdc, 0x3f, 0x8c, 0x44, 0x38, 0xf8, 0x27, 0x2e,
    0xd4, 0x6d, 0x6c, 0x89, 0xff, 0xdc, 0xde, 0xdd, 0x51, 0x08, 0x69, 0x8d, 0x26, 0xe9, 0x48, 0x9d,
];
const SBOX: [u8; 1024] = [
    0x53, 0x29, 0x0f, 0xe9, 0xe5, 0x1f, 0x31, 0x6f, 0x90, 0xf7, 0x4a, 0x7e, 0x03, 0x4d, 0x36, 0x77,
    0x84, 0xab, 0x49, 0x23, 0x7c, 0xd0, 0x13, 0x5c, 0xdc, 0x63, 0x2c, 0x32, 0x2f, 0xd3, 0xbe, 0x0e,
    0x26, 0x24, 0xa4, 0x17, 0xec, 0xd9, 0x15, 0x1a, 0x7f, 0xf6, 0x4f, 0x60, 0x73, 0x0a, 0x87, 0xf9,
    0x44, 0x5e, 0xc6, 0xad, 0xa2, 0xf8, 0x65, 0xd2, 0x2b, 0x69, 0x6c, 0x41, 0x88, 0xf2, 0x4c, 0x0d,
    0xf3, 0x7b, 0x75, 0x51, 0x0b, 0x93, 0x9f, 0x6b, 0xc2, 0xfe, 0x68, 0x83, 0xe6, 0x8b, 0xc8, 0xc7,
    0x22, 0x18, 0x1b, 0xa0, 0xbd, 0xb0, 0x8c, 0x98, 0x71, 0xb5, 0x0c, 0x9a, 0x16, 0xb4, 0x6e, 0xea,
    0x8e, 0xed, 0x20, 0xba, 0x4b, 0x8a, 0x14, 0xe0, 0xfc, 0xf1, 0x46, 0x8d, 0xbb, 0xef, 0x05, 0xa9,
    0x3e, 0x5a, 0x9d, 0x7d, 0xcf, 0x06, 0x89, 0x86, 0x35, 0xc1, 0xfd, 0x99, 0xf5, 0xde, 0x28, 0x7a,
    0x80, 0xc5, 0x94, 0xda, 0xaa, 0xb1, 0x9b, 0x62, 0x79, 0xfb, 0xd7, 0x50, 0x70, 0xcb, 0x52, 0xeb,
    0x25, 0x55, 0xc4, 0x56, 0xe3, 0x9e, 0x78, 0x39, 0x85, 0x38, 0x74, 0xe2, 0xf0, 0x01, 0x3a, 0xc0,
    0xb6, 0x47, 0x42, 0xd8, 0xca, 0x10, 0xe4, 0xb7, 0x9c, 0x95, 0x5d, 0xe8, 0xb8, 0x43, 0xce, 0x4e,
    0xd4, 0x64, 0xa6, 0xa7, 0x2e, 0xd5, 0x08, 0x09, 0x1c, 0x92, 0xe7, 0xb3, 0xee, 0xdd, 0x1e, 0x1d,
    0xd1, 0x2a, 0xfa, 0xc3, 0x21, 0x61, 0x8f, 0xa3, 0xd6, 0x5f, 0x91, 0x67, 0xc9, 0x82, 0xf4, 0x3d,
    0x66, 0xa5, 0x3c, 0x6a, 0x19, 0x97, 0x58, 0x5b, 0x34, 0x6d, 0xbf, 0x96, 0x72, 0xff, 0x37, 0xcd,
    0xbc, 0x07, 0x3b, 0x2d, 0xae, 0x11, 0x45, 0x33, 0x04, 0xdf, 0x00, 0x81, 0x54, 0x76, 0xb2, 0xa1,
    0x3f, 0xcc, 0xdb, 0x30, 0xb9, 0x57, 0xa8, 0xac, 0xaf, 0xe1, 0x27, 0x40, 0x02, 0x48, 0x59, 0x12,
    0x38, 0x92, 0x25, 0x63, 0xe3, 0x64, 0x06, 0xd3, 0x7a, 0x24, 0x10, 0x0b, 0x79, 0x02, 0xa0, 0x28,
    0x04, 0x4e, 0x21, 0x84, 0x53, 0xc2, 0xa3, 0x99, 0x19, 0x9c, 0x9d, 0x13, 0xdc, 0x40, 0xc5, 0x5b,
    0xa6, 0x7e, 0x50, 0x22, 0x73, 0x85, 0x0e, 0xbd, 0xc1, 0xa2, 0xe2, 0x18, 0x8b, 0x8f, 0x2d, 0x9e,
    0x3c, 0xb9, 0x09, 0xb8, 0xc4, 0x6a, 0x2a, 0x9f, 0x4a, 0x6d, 0xd9, 0x30, 0x07, 0xea, 0xfa, 0x65,
    0xb7, 0xb3, 0xa8, 0x81, 0xaa, 0x90, 0x8c, 0xc7, 0x4f, 0x0a, 0xd7, 0x6b, 0xbb, 0xb5, 0x86, 0x17,
    0xc3, 0x70, 0x12, 0xca, 0x05, 0xa4, 0x69, 0xfd, 0x44, 0xe6, 0x2e, 0xec, 0xf1, 0xe4, 0x27, 0x2c,
    0xe8, 0x60, 0xc0, 0xae, 0x5e, 0xad, 0xf9, 0x9b, 0x20, 0xd8, 0xf0, 0x23, 0x41, 0x74, 0x00, 0x6f,
    0x3f, 0x11, 0x0d, 0x76, 0x57, 0xd0, 0x16, 0x45, 0xd4, 0xef, 0xf8, 0xf7, 0x14, 0x71, 0xcb, 0xfe,
    0x1c, 0xb2, 0xf5, 0x26, 0x48, 0x72, 0x7b, 0xf3, 0xc9, 0xde, 0x55, 0x15, 0x3e, 0x03, 0x1b, 0x4d,
    0x61, 0x75, 0x7d, 0xb6, 0x3d, 0xbf, 0x77, 0x82, 0xee, 0xaf, 0xe9, 0x01, 0x8a, 0x88, 0x91, 0x36,
    0x2f, 0xb1, 0x47, 0x59, 0xac, 0x32, 0xba, 0xb0, 0x3b, 0x34, 0x9a, 0xeb, 0x5a, 0x37, 0x7c, 0x51,
    0x56, 0xbe, 0x4c, 0x8d, 0xfb, 0xe1, 0x3a, 0x68, 0x4b, 0xda, 0x39, 0xcf, 0x83, 0x66, 0x97, 0xc8,
    0x94, 0x54, 0x5f, 0xe0, 0xf2, 0x49, 0x1a, 0xce, 0xa9, 0xfc, 0x62, 0x52, 0xf4, 0xff, 0x1e, 0x0f,
    0xe7, 0x2b, 0xd2, 0xdf, 0x6e, 0x67, 0xa7, 0xf6, 0x35, 0xe5, 0xbc, 0xc6, 0xd1, 0xa5, 0xdd, 0x95,
    0x1d, 0x89, 0x96, 0x08, 0x87, 0xa1, 0x8e, 0xb4, 0x0c, 0x78, 0x5c, 0xdb, 0x1f, 0x80, 0xed, 0x42,
    0x29, 0x93, 0x33, 0xab, 0x98, 0xcd, 0xd6, 0x7f, 0x31, 0x6c, 0xd5, 0x43, 0x46, 0x58, 0x5d, 0xcc,
    0xd7, 0x59, 0xfb, 0x72, 0x27, 0x89, 0xb0, 0x88, 0x07, 0xcc, 0x0f, 0xda, 0x29, 0x3f, 0x7e, 0x5e,
    0x18, 0x19, 0xbb, 0x03, 0x53, 0x51, 0x70, 0x20, 0xb3, 0x1d, 0x3d, 0x00, 0x37, 0x49, 0x52, 0xbe,
    0xa2, 0xc4, 0x21, 0xe8, 0x62, 0x04, 0x0a, 0x9e, 0xc8, 0x92, 0xa0, 0x5b, 0x26, 0x6b, 0x7a, 0x0d,
    0x0c, 0xc3, 0x16, 0xf4, 0x83, 0xb8, 0x1a, 0xf3, 0x97, 0x15, 0x65, 0x7f, 0xfe, 0x32, 0xad, 0x8d,
    0xe0, 0xc1, 0x30, 0x77, 0x64, 0x60, 0x35, 0x23, 0x6e, 0xe5, 0x36, 0x3e, 0x5f, 0x90, 0x0e, 0x9a,
    0x7c, 0xf8, 0x50, 0xa8, 0x1c, 0xd9, 0x96, 0x0b, 0x6d, 0xf7, 0x33, 0x17, 0x22, 0x6f, 0x99, 0xea,
    0xa6, 0xff, 0xf1, 0x5c, 0xec, 0x34, 0xac, 0xb9, 0x82, 0x46, 0x63, 0x9b, 0x91, 0x8a, 0xb2, 0x85,
    0x14, 0x66, 0xa7, 0xcd, 0xfc, 0x4a, 0xd1, 0xb5, 0x2c, 0x2a, 0xe9, 0x5a, 0x58, 0xd3, 0x73, 0x4e,
    0x47, 0xdd, 0xd5, 0xb7, 0x56, 0x01, 0x93, 0xf6, 0x44, 0xef, 0x9c, 0x40, 0x8b, 0x7d, 0xee, 0x39,
    0xb4, 0xd6, 0xaa, 0xbf, 0x4d, 0xe7, 0x61, 0xe3, 0x25, 0x2d, 0x4c, 0x7b, 0xa3, 0x84, 0x31, 0x87,
    0x74, 0x5d, 0x55, 0xe6, 0xa5, 0xdb, 0x05, 0xd4, 0x2b, 0x45, 0xca, 0xed, 0x43, 0xc0, 0xc5, 0xd0,
    0xb6, 0x4b, 0xfa, 0x9d, 0x94, 0xa4, 0xa9, 0xd8, 0xf2, 0xf0, 0xe1, 0xa1, 0x08, 0xdc, 0xfd, 0x28,
    0x8f, 0xd2, 0xbc, 0x1f, 0xc7, 0xbd, 0x67, 0x54, 0x12, 0x13, 0x81, 0x69, 0xcb, 0x09, 0x24, 0x98,
    0x75, 0xba, 0x3b, 0x68, 0xcf, 0xb1, 0x11, 0x80, 0xaf, 0xae, 0x10, 0x4f, 0xc9, 0x78, 0x95, 0x71,
    0xc6, 0xdf, 0xce, 0x02, 0x41, 0x38, 0x86, 0x79, 0x6a, 0xe2, 0x1e, 0x3c, 0x48, 0x8c, 0xc2, 0x1b,
    0x9f, 0x42, 0x3a, 0x06, 0x6c, 0x2e, 0xab, 0xf9, 0x8e, 0x2f, 0xde, 0xeb, 0x57, 0x76, 0xe4, 0xf5,
    0xd0, 0x9a, 0x51, 0x5b, 0xa5, 0x8c, 0xbb, 0xab, 0x3e, 0x37, 0xb0, 0x9f, 0xd4, 0xf6, 0xd9, 0x24,
    0x4d, 0xf8, 0x05, 0x12, 0xe8, 0x4c, 0xd7, 0x95, 0x6b, 0xe3, 0x01, 0xcf, 0x64, 0xf1, 0x42, 0x9d,
    0x58, 0x57, 0x7c, 0xc2, 0x41, 0xf3, 0xa2, 0xc6, 0x55, 0x14, 0x4f, 0x81, 0xaa, 0xf9, 0x5a, 0x4e,
    0x10, 0x8d, 0xa8, 0x94, 0xb3, 0x89, 0x70, 0x56, 0x1a, 0xe9, 0x00, 0x26, 0x19, 0xfb, 0xba, 0xc9,
    0x1f, 0xa9, 0x22, 0xed, 0x20, 0x2b, 0xfc, 0x62, 0xcb, 0x08, 0xe0, 0xde, 0x2a, 0x7f, 0x36, 0x31,
    0x43, 0x5f, 0x8b, 0x47, 0xc8, 0xa3, 0xc5, 0x63, 0xb4, 0xdb, 0x40, 0x71, 0xce, 0x74, 0xc4, 0x6d,
    0xa6, 0xfa, 0x69, 0x6a, 0x9e, 0x28, 0x2d, 0x1e, 0x82, 0x5d, 0x66, 0x3b, 0x93, 0xbf, 0xd5, 0x6c,
    0x48, 0xdc, 0xe1, 0x88, 0x4b, 0xb1, 0x0f, 0xcc, 0xea, 0x06, 0x39, 0x29, 0xf7, 0x46, 0x44, 0x3f,
    0xd8, 0x30, 0xa4, 0x23, 0x2e, 0x53, 0xda, 0x21, 0xa1, 0xf2, 0xd1, 0xbd, 0xfe, 0xbc, 0x3a, 0x02,
    0xc1, 0x0a, 0x1b, 0x8a, 0xd3, 0x1d, 0x04, 0xfd, 0x61, 0x65, 0x90, 0xd2, 0x72, 0xac, 0x73, 0x7e,
    0x98, 0xeb, 0x33, 0xaf, 0x60, 0x52, 0x87, 0x16, 0xbe, 0xe7, 0x8e, 0xc0, 0xee, 0x86, 0x99, 0x03,
    0x11, 0x77, 0x27, 0x7d, 0x9c, 0xff, 0x32, 0x54, 0x2c, 0x67, 0xca, 0xf5, 0xf4, 0x45, 0x91, 0x68,
    0x13, 0x35, 0xae, 0x0e, 0x17, 0x8f, 0x34, 0x09, 0xa7, 0x80, 0x3d, 0xb8, 0x38, 0x92, 0xdd, 0xe5,
    0xb9, 0xb7, 0xf0, 0xc7, 0x50, 0xe2, 0x4a, 0xef, 0x07, 0x7b, 0xad, 0xd6, 0x78, 0xa0, 0x9b, 0x85,
    0x0b, 0x84, 0xec, 0x15, 0x97, 0xe4, 0x96, 0x3c, 0xb5, 0xe6, 0x75, 0xdf, 0x1c, 0x0d, 0x6f, 0xb6,
    0x18, 0x49, 0x6e, 0xcd, 0x76, 0xc3, 0x5c, 0x79, 0x83, 0x25, 0x59, 0x0c, 0x2f, 0xb2, 0x7a, 0x5e,
];
const HASH_TABLE: [u32; 64] = [
    0xebb64faf, 0x7aadcc2, 0xcf3187bf, 0xe01138ff, 0x6d0bfcff, 0x5a30a3be, 0xb41ad638, 0x34180eb8,
    0xf233eb6f, 0xb1a584cc, 0xccc30dc7, 0x47d1db51, 0xd55653de, 0x70a84fa1, 0x57473c12, 0xf76f0288,
    0x2c077f0a, 0xda0dcad0, 0xfbb86f6c, 0xfdc4cf00, 0x688a020d, 0xe676c6a6, 0x8cd6338b, 0x1a3c8d0e,
    0xcce8b06b, 0x6ad0ed0b, 0xa0522717, 0xdc71ac83, 0x2285db71, 0xd5b4dda6, 0x736f8650, 0x6560306c,
    0x617ce2a6, 0xe423417e, 0xa40e143, 0x544e4032, 0x88dffb2a, 0x716c1ae0, 0x4c467a88, 0x5b23bb3,
    0xe1d0b866, 0xbaa3dcb8, 0xae3374d3, 0xc3381a50, 0x1702f75b, 0xfe6da368, 0xf0b4cf48, 0x4e0ffbb8,
    0x72aad10d, 0x26c53a3d, 0xf2bce0f6, 0xb4557581, 0x4a257fdd, 0x8c3182a2, 0xab0b3b86, 0x3d5dfb14,
    0x4f103634, 0xd37b52d7, 0x444eff16, 0xeb0a33d1, 0x6ca86f6e, 0x284ba7, 0x8387cfa, 0x5fb37586,
];

fn md5(data: &[u8]) -> [u8; 16] {
    md5::compute(data).0
}

fn le32(value: u32) -> [u8; 4] {
    value.to_le_bytes()
}

fn rol32(value: u32, count: i32) -> u32 {
    value.rotate_left((count & 31) as u32)
}

fn ror32(value: u32, count: u32) -> u32 {
    value.rotate_right(count & 31)
}

fn ror64(value: u64, count: u32) -> u64 {
    value.rotate_right(count & 63)
}

fn read_le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn read_le64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

fn random_bytes<const N: usize>() -> [u8; N] {
    use rand::RngCore;
    let mut out = [0u8; N];
    rand::thread_rng().fill_bytes(&mut out);
    out
}

fn random32() -> u32 {
    u32::from_le_bytes(random_bytes::<4>())
}

fn varint(value: u64) -> Vec<u8> {
    let mut n = value;
    let mut out = Vec::new();
    while n > 127 {
        out.push(((n & 127) as u8) | 128);
        n >>= 7;
    }
    out.push(n as u8);
    out
}

enum ProtoVal<'a> {
    Sint(i64),
    Bytes(&'a [u8]),
}

fn proto(fields: &[(u32, ProtoVal<'_>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (tag, value) in fields {
        match value {
            ProtoVal::Sint(n) => {
                out.extend_from_slice(&varint((*tag as u64) * 8));
                let zz = if *n < 0 { (-*n) * 2 - 1 } else { *n * 2 };
                out.extend_from_slice(&varint(zz as u64));
            }
            ProtoVal::Bytes(bytes) => {
                if !bytes.is_empty() {
                    out.extend_from_slice(&varint((*tag as u64) * 8 + 2));
                    out.extend_from_slice(&varint(bytes.len() as u64));
                    out.extend_from_slice(bytes);
                }
            }
        }
    }
    out
}

pub fn get_iv(initial: u32, bytes: &[u8]) -> u32 {
    let mut value = initial;
    for (i, byte) in bytes.iter().enumerate() {
        value = if i & 1 == 0 {
            (value >> 4) ^ value ^ (value << 6) ^ (*byte as u32)
        } else {
            !((value >> 7) ^ value ^ ((*byte as u32) | (value << 12)))
        };
    }
    value
}

pub fn branch(query_hash: &[u8], body_hash: &[u8], ts: u32) -> u32 {
    get_iv(
        get_iv(get_iv(0x2023_0928, query_hash), body_hash),
        &le32(ts),
    ) & 15
}

fn sum_md5(bytes: &[u8]) -> u32 {
    let mut check: u32 = 0x2022_0420;
    for i in 0..12 {
        let temp = if i & 1 == 0 {
            (check >> 3) ^ check
        } else {
            (check >> 5) ^ check
        };
        check = (if i & 1 == 0 {
            (bytes[i] as u32) ^ (check << 7)
        } else {
            !((bytes[i] as u32) | (check << 11))
        }) ^ temp;
    }
    ((check | 4) ^ 0x0100_0000) as u32
}

pub fn hash_f13(query_hash: &[u8], body_hash: &[u8], ts: u32) -> Result<Vec<u8>, String> {
    if branch(query_hash, body_hash, ts) != 12 {
        return Err("Unsupported v5 hash branch".into());
    }
    let seed: u32 = 0x9d4a_97c2;
    let count = seed.wrapping_add(ts);
    let table: Vec<u32> = HASH_TABLE
        .iter()
        .map(|v| ror32(*v, count.wrapping_add(1)))
        .collect();
    let shift = (count.wrapping_add(2)) & 7;
    let pad: Vec<u8> = [0xfa, 0x45, 0x61, 0xd7]
        .iter()
        .map(|v| (((*v as u32) | ((*v as u32) << 8)) >> shift) as u8)
        .collect();
    let mut data = Vec::new();
    data.extend_from_slice(query_hash);
    data.extend_from_slice(body_hash);
    data.extend_from_slice(&le32(ts));
    data.extend_from_slice(&pad);
    data.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0x01, 0xa0]);
    let mut schedule: Vec<u32> = data
        .chunks_exact(4)
        .map(|c| u32::from_be_bytes(c.try_into().unwrap()))
        .collect();
    for i in 0..112 {
        let x = schedule[i + 1];
        let y = schedule[i + 14];
        let n = schedule[i]
            .wrapping_add(schedule[i + 9])
            .wrapping_add((rol32(x, 14) ^ rol32(x, 25) ^ (x >> 3)))
            .wrapping_add((rol32(y, 13) ^ rol32(y, 15) ^ (y >> 10)));
        schedule.push(n);
    }
    let initial_raw: [u32; 8] = [
        0x7aba_4fc8,
        0x6716_6507,
        0x6403_fa00,
        0x340f_512f,
        984304912,
        3005047866,
        2874125293,
        2152413264,
    ];
    let initial: Vec<u32> = initial_raw.iter().map(|v| ror32(*v, count)).collect();
    let mut state = initial.clone();
    for i in 0..96u32 {
        let base = seed.wrapping_add(i);
        let n1 = ((state[4] ^ state[0]) & state[1]) ^ state[4];
        let n2 = rol32(state[1], 26) ^ rol32(state[1], 21) ^ rol32(state[1], 7);
        let n4 = schedule[(base & 127) as usize]
            .wrapping_add(n1)
            .wrapping_add(n2)
            .wrapping_add(table[(base & 63) as usize])
            .wrapping_add(state[6]);
        let n5 = rol32(state[3], 30) ^ rol32(state[3], 19) ^ rol32(state[3], 10);
        let n6 = (state[3] & state[5]) | ((state[3] | state[5]) & state[2]);
        let old = state[7];
        state.rotate_right(1);
        state[7] = n5.wrapping_add(n6).wrapping_add(n4);
        state[0] = old.wrapping_add(n4);
    }
    let mut output = Vec::with_capacity(32);
    for i in 0..8 {
        output.extend_from_slice(&state[i].wrapping_add(initial[i]).to_be_bytes());
    }
    let mut folded = vec![0u8; 16];
    for i in 0..16 {
        folded[i] = output[i] ^ output[i + 16];
    }
    let mut result = folded.clone();
    result.extend_from_slice(&le32(sum_md5(&folded) | 0x20));
    Ok(result)
}

pub struct CarrierV5 {
    box_slice: [u8; 256],
    con: [usize; 4],
    order: [usize; 16],
    keys: [[u8; 4]; 12],
}

impl CarrierV5 {
    pub fn new(key: &[u8], ts: u32) -> Self {
        let word = (ts & 3) as usize;
        let mut box_slice = [0u8; 256];
        box_slice.copy_from_slice(&SBOX[word * 256..(word + 1) * 256]);
        let con = [[2usize, 0, 3, 1], [1, 3, 2, 0], [3, 2, 1, 0], [2, 3, 1, 0]][word];
        let order = [
            [0usize, 9, 14, 15, 4, 13, 2, 7, 8, 1, 6, 3, 12, 5, 10, 11],
            [0, 9, 14, 11, 4, 13, 2, 3, 8, 1, 6, 15, 12, 5, 10, 7],
            [0, 9, 14, 3, 4, 13, 2, 15, 8, 1, 6, 11, 12, 5, 10, 7],
            [0, 9, 14, 15, 4, 13, 2, 3, 8, 1, 6, 11, 12, 5, 10, 7],
        ][word];
        let initial = [0xbbb5_de72u32, 0xd463_8d5b, 0x92a5_f73b, 0x89f8_a1c9][word];
        let mut expanded = vec![0u8; 48];
        for i in 0..4 {
            for j in 0..4 {
                expanded[i * 4 + j] = le32(initial)[j] ^ key[(i * 4 + j) % key.len()];
            }
        }
        let mut rounds: u32 = 8;
        for i in 4..12 {
            let at = 4 * (i - 1);
            let mut a = expanded[at];
            let mut b = expanded[at + 1];
            let mut c = expanded[at + 2];
            let mut d = expanded[at + 3];
            if i & 3 == 0 {
                let temp =
                    (((initial >> (rounds & 24)) ^ (box_slice[b as usize] as u32)) & 255) as u8;
                b = box_slice[c as usize];
                c = box_slice[d as usize];
                d = box_slice[a as usize];
                a = temp;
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
        Self {
            box_slice,
            con,
            order,
            keys,
        }
    }

    fn block(&self, value: &[u8]) -> [u8; 16] {
        let mut rows = [[0u8; 4]; 4];
        for i in 0..4 {
            rows[i].copy_from_slice(&value[i * 4..i * 4 + 4]);
        }
        let add = |rows: &mut [[u8; 4]; 4], offset: usize| {
            for i in 0..4 {
                for j in 0..4 {
                    rows[i][j] ^= self.keys[offset + i][self.con[j]];
                }
            }
        };
        add(&mut rows, 0);
        for round in 1..=2 {
            let mut before = [[0u8; 4]; 4];
            for i in 0..4 {
                for j in 0..4 {
                    before[i][j] = self.box_slice[rows[i][j] as usize];
                }
            }
            let mut flat = [0u8; 16];
            for i in 0..4 {
                for j in 0..4 {
                    flat[i * 4 + j] = before[self.con[i]][j];
                }
            }
            let mut next = [[0u8; 4]; 4];
            for i in 0..4 {
                for j in 0..4 {
                    next[i][j] = flat[self.order[i * 4 + j]];
                }
            }
            rows = next;
            if round == 1 {
                let old = rows;
                for i in 0..4 {
                    for j in 0..4 {
                        rows[i][j] = old[i][self.con[j]];
                    }
                }
                let xt = |x: u8| -> u8 { (x << 1) ^ if x & 128 != 0 { 0x1b } else { 0 } };
                for i in 0..4 {
                    let t = rows[0][i] ^ rows[1][i] ^ rows[2][i] ^ rows[3][i];
                    let u = rows[0][i];
                    rows[0][i] ^= t ^ xt(rows[0][i] ^ rows[1][i]);
                    rows[1][i] ^= t ^ xt(rows[1][i] ^ rows[2][i]);
                    rows[2][i] ^= t ^ xt(rows[2][i] ^ rows[3][i]);
                    rows[3][i] ^= t ^ xt(rows[3][i] ^ u);
                }
            }
            add(&mut rows, round * 4);
        }
        for i in 0..4 {
            for j in 0..4 {
                rows[i][j] ^= self.keys[4 + i][j];
            }
        }
        let mut out = [0u8; 16];
        for i in 0..4 {
            out[i * 4..i * 4 + 4].copy_from_slice(&rows[i]);
        }
        out
    }

    pub fn encrypt(&self, source: &[u8], iv: &[u8]) -> Result<Vec<u8>, String> {
        if source.len() < 248 {
            return Err("V5 carrier requires at least 248 bytes".into());
        }
        let wire = [6usize, 5, 3, 4, 2, 7, 1, 0];
        let compact = [1usize, 7, 3, 6, 2, 0, 4, 5];
        let mut plaintext = [0u8; 32];
        for i in 0..31 {
            for j in 0..8 {
                plaintext[i] |= ((source[i * 8 + j] >> wire[j]) & 1) << compact[j];
            }
        }
        plaintext[31] = 1;
        let mut x0 = [0u8; 16];
        for i in 0..16 {
            x0[i] = plaintext[i] ^ iv[i % iv.len()];
        }
        let first = self.block(&x0);
        let mut x1 = [0u8; 16];
        for i in 0..16 {
            x1[i] = plaintext[16 + i] ^ first[i];
        }
        let second = self.block(&x1);
        let mut key = [0u8; 32];
        key[..16].copy_from_slice(&first);
        key[16..].copy_from_slice(&second);
        let mut output = source.to_vec();
        for i in 0..31 {
            for j in 0..8 {
                let at = i * 8 + j;
                let bit = (key[i] >> compact[j]) & 1;
                output[at] = (output[at] & !(1 << wire[j])) | (bit << wire[j]);
            }
        }
        let mut out = vec![key[31]];
        out.extend_from_slice(&output);
        Ok(out)
    }
}

fn xmxor(data: &[u8], key: &[u8]) -> Vec<u8> {
    let n = data.len();
    let mut encoded = vec![0u8; n];
    for i in 0..n {
        let at = (i * 4) & 28;
        let d0 = key[at];
        let d1 = key[at + 1];
        let mut value = (!(((((data[i] << 4) | (data[i] >> 4)) as u16) + d0 as u16) as u8)) ^ d1;
        value = (value << 3) | (value >> 5);
        encoded[n - i - 1] = !(value.wrapping_add(d1) ^ d0);
    }
    let last = encoded[n - 1] ^ encoded[n - 2];
    let first = encoded[0];
    encoded[0] = (!last).wrapping_add(first);
    encoded[1] = (encoded[0] ^ encoded[n - 1] ^ 254).wrapping_add(encoded[1]);
    let shifted = (encoded[1] << 3) | (encoded[1] >> 5);
    encoded[2] = encoded[2].wrapping_add((last.wrapping_sub(first)) ^ shifted ^ 2);
    for i in 0..n.saturating_sub(4) {
        let sh = (encoded[i + 2] << 3) | (encoded[i + 2] >> 5);
        let temp = sh ^ encoded[i + 1] ^ ((i + 3) as u8);
        encoded[i + 3] = (!temp).wrapping_add(encoded[i + 3]);
    }
    encoded[n - 1] ^= encoded[n - 2];
    let sum: u32 = encoded[1..].iter().map(|b| *b as u32).sum();
    encoded[0] = ((encoded[0] ^ encoded[1]) as u32).wrapping_add(sum) as u8;
    encoded
}

struct MedusaNonce {
    nonce: String,
    started: i64,
}

fn medusa_nonce() -> &'static MedusaNonce {
    static VALUE: OnceLock<MedusaNonce> = OnceLock::new();
    VALUE.get_or_init(|| {
        let bytes = random_bytes::<18>();
        let nonce = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        MedusaNonce { nonce, started }
    })
}

fn medusa(
    query_hash: &[u8],
    f13: &[u8],
    ts: u32,
    who: &[(String, String)],
    field21: u16,
    process_nonce: &MedusaNonce,
) -> String {
    let get = |key: &str| -> String {
        who.iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let flags = [0u8; 8];
    let device = proto(&[
        (1, ProtoVal::Sint(1)),
        (2, ProtoVal::Sint(2)),
        (3, ProtoVal::Bytes(b"8662")),
        (4, ProtoVal::Bytes(get("device_id").as_bytes())),
        (5, ProtoVal::Bytes(process_nonce.nonce.as_bytes())),
        (6, ProtoVal::Bytes(b"!noperm!")),
        (12, ProtoVal::Bytes(b"Asia/Shanghai,8")),
        (13, ProtoVal::Bytes(b"zh_CN")),
        (22, ProtoVal::Bytes(get("os_version").as_bytes())),
        (25, ProtoVal::Sint(process_nonce.started)),
        (30, ProtoVal::Bytes(get("device_type").as_bytes())),
        (31, ProtoVal::Bytes(b"HONOR")),
        (32, ProtoVal::Bytes(get("device_type").as_bytes())),
        (34, ProtoVal::Bytes(b"HONOR")),
    ]);
    let env = proto(&[
        (6, ProtoVal::Bytes(b"v04.10.03.04-bugfix")),
        (8, ProtoVal::Bytes(get("channel").as_bytes())),
        (12, ProtoVal::Bytes(&device)),
        (14, ProtoVal::Bytes(get("version_name").as_bytes())),
    ]);
    let nested15 = proto(&[
        (1, ProtoVal::Sint(1)),
        (2, ProtoVal::Sint(1)),
        (3, ProtoVal::Sint(1)),
        (5, ProtoVal::Sint(1)),
    ]);
    let rand_field = random32() as i32 as i64;
    let message = proto(&[
        (1, ProtoVal::Bytes(&MAGIC)),
        (2, ProtoVal::Sint(5)),
        (3, ProtoVal::Sint(rand_field)),
        (4, ProtoVal::Bytes(b"8662")),
        (5, ProtoVal::Bytes(get("device_id").as_bytes())),
        (6, ProtoVal::Bytes(b"646637794")),
        (7, ProtoVal::Bytes(get("version_name").as_bytes())),
        (8, ProtoVal::Bytes(b"v04.10.03-ml-android")),
        (9, ProtoVal::Sint(0x040a0300)),
        (10, ProtoVal::Bytes(&flags)),
        (12, ProtoVal::Sint(ts as i64)),
        (13, ProtoVal::Bytes(f13)),
        (14, ProtoVal::Bytes(&query_hash[..6.min(query_hash.len())])),
        (15, ProtoVal::Bytes(&nested15)),
        (17, ProtoVal::Sint(ts as i64)),
        (20, ProtoVal::Bytes(b"none")),
        (21, ProtoVal::Sint(field21 as i64)),
        (23, ProtoVal::Bytes(&env)),
        (24, ProtoVal::Bytes(br#"{"cmr":16777216,"cmr2":16777216,"un_h":11,"vpn":0,"kd":0,"dyn":"","do":1,"tk":true}"#)),
    ]);
    let nonce = random32();
    let high = (nonce >> 16) & 255;
    let mut hash_input = Vec::new();
    hash_input.extend_from_slice(&SIGN_KEY);
    hash_input.extend_from_slice(&le32(nonce));
    hash_input.extend_from_slice(&SIGN_KEY);
    let hash = sm3(&hash_input);
    let seed = le32(!(((high << 11) | (nonce >> 24)) ^ (high >> 5) ^ high));
    let mut transformed = Vec::new();
    transformed.extend_from_slice(&flags);
    transformed.extend_from_slice(&xmxor(&message, &hash));
    transformed.reverse();
    for i in 0..transformed.len() {
        transformed[i] ^= seed[(!(i as i32) & 3) as usize];
    }
    let check =
        0x1800_0001u32 | (((query_hash[0] & 63) as u32) << 14) | (((f13[0] & 63) as u32) << 8);
    let mut packed = vec![0xca];
    packed.extend_from_slice(&le32(random32()));
    packed.extend_from_slice(&le32(check));
    packed.extend_from_slice(&transformed);
    packed.push((nonce >> 16) as u8);
    packed.push((nonce >> 24) as u8);
    let carrier_key = md5(&SIGN_KEY[..16]);
    let carrier_iv = md5(&SIGN_KEY[16..]);
    let encrypted = match CarrierV5::new(&carrier_key, ts).encrypt(&packed, &carrier_iv) {
        Ok(v) => v,
        Err(_) => return String::new(),
    };
    let mut prefix = Vec::new();
    prefix.extend_from_slice(&le32(5));
    prefix.extend_from_slice(&MAGIC);
    let time = le32(ts);
    for i in 0..prefix.len() {
        prefix[i] ^= time[i & 3];
    }
    let mut out = prefix;
    out.push(nonce as u8);
    out.push((nonce >> 8) as u8);
    out.push(0);
    out.push(1);
    out.extend_from_slice(&encrypted);
    base64::engine::general_purpose::STANDARD.encode(out)
}

pub fn helios(ts: u32) -> String {
    let nonce = le32(random32());
    let mut input = nonce.to_vec();
    input.extend_from_slice(b"8662");
    let digest = md5(&input);
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let ascii = hex.into_bytes();
    let words = [
        read_le64(&ascii, 0),
        read_le64(&ascii, 8),
        read_le64(&ascii, 16),
        read_le64(&ascii, 24),
    ];
    let mut table = vec![words[0]];
    let mut queue: Vec<u64> = words.to_vec();
    let mut b0 = queue.remove(0);
    let mut b8 = queue.remove(0);
    for i in 0..34u64 {
        let mut value = ror64(b8, 8).wrapping_add(b0) ^ i;
        queue.push(value);
        value = value ^ ror64(b0, 61);
        table.push(value);
        b0 = value;
        b8 = queue.remove(0);
    }
    let text = format!("{ts}-646637794-8662");
    let mut data = text.into_bytes();
    let padding = 16 - data.len() % 16;
    data.extend(std::iter::repeat(padding as u8).take(padding));
    let mut output = Vec::with_capacity(data.len());
    for at in (0..data.len()).step_by(16) {
        let mut a = read_le64(&data, at);
        let mut b = read_le64(&data, at + 8);
        for i in 0..34 {
            b = table[i] ^ a.wrapping_add(ror64(b, 8));
            a = b ^ ror64(a, 61);
        }
        output.extend_from_slice(&a.to_le_bytes());
        output.extend_from_slice(&b.to_le_bytes());
    }
    let mut out = nonce.to_vec();
    out.extend_from_slice(&output);
    base64::engine::general_purpose::STANDARD.encode(out)
}

fn encode_component(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || "-_.~*".contains(ch) {
            out.push(ch);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

#[derive(Clone, Debug)]
pub struct PlaybackV5Input {
    pub base: String,
    pub values: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub now_ms: Option<i64>,
    pub field21: Option<u16>,
}

#[derive(Clone, Debug)]
pub struct PlaybackV5Signed {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

fn validate_values(values: &[(String, String)]) -> Result<Vec<(String, String)>, String> {
    if values.len() > 128 {
        return Err("Too many V5 query fields".into());
    }
    let mut out: Vec<(String, String)> = Vec::new();
    for (key, value) in values {
        if key.is_empty()
            || key.chars().count() > 128
            || value.chars().count() > 8192
            || key.chars().chain(value.chars()).any(|c| {
                let code = c as u32;
                code <= 0x1f || (0x7f..=0x9f).contains(&code)
            })
        {
            return Err(
                "V5 query fields must be bounded strings without control characters".into(),
            );
        }
        if out.iter().any(|(existing, _)| existing == key) {
            return Err("V5 query fields must be a plain string record".into());
        }
        out.push((key.clone(), value.clone()));
    }
    let get = |key: &str| out.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    for key in ["device_id", "iid"] {
        let value = get(key).unwrap_or_default();
        let valid = !value.is_empty()
            && value.chars().count() <= 30
            && value.as_bytes()[0] != b'0'
            && value.chars().all(|c| c.is_ascii_digit());
        if !valid {
            return Err(format!("V5 {key} must be a positive decimal string"));
        }
    }
    for key in [
        "cdid",
        "version_name",
        "channel",
        "os_version",
        "device_type",
    ] {
        let value = get(key).unwrap_or_default();
        if value.trim().is_empty() || value.chars().count() > 128 {
            return Err(format!("V5 {key} is required and must be bounded"));
        }
    }
    if let Some(aid) = get("aid") {
        if aid != "8662" {
            return Err("V5 aid must be 8662".into());
        }
    }
    Ok(out)
}

fn validate_gzip(body: &[u8]) -> Result<(), String> {
    if body.len() < 18
        || body.len() > 2 * 1024 * 1024
        || body[0] != 0x1f
        || body[1] != 0x8b
        || body[2] != 8
    {
        return Err("V5 body must be a bounded gzip Buffer".into());
    }
    let mut decoder = GzDecoder::new(body);
    let mut limited = (&mut decoder).take(2 * 1024 * 1024 + 1);
    let mut out = Vec::new();
    if limited.read_to_end(&mut out).is_err() || out.len() > 2 * 1024 * 1024 {
        return Err("V5 body must contain valid bounded gzip data".into());
    }
    Ok(())
}

pub fn sign_playback_v5(input: &PlaybackV5Input) -> Result<PlaybackV5Signed, String> {
    if input.base.len() > 8192
        || input
            .base
            .chars()
            .any(|c| c.is_whitespace() || c == '?' || c == '#')
    {
        return Err("V5 base must be an HTTPS URL without query or fragment".into());
    }
    let parsed =
        Url::parse(&input.base).map_err(|_| "V5 base must be a valid HTTPS URL".to_string())?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || (parsed.port().is_some() && parsed.port() != Some(443))
    {
        return Err("V5 base must use HTTPS without credentials or a custom port".into());
    }
    let now = input.now_ms.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    });
    if now < 0 || now / 1000 > 0x7fff_ffff {
        return Err(
            "V5 now must be nonnegative integer milliseconds within signed timestamp range".into(),
        );
    }
    let field21 = input.field21.unwrap_or(377);
    let mut who = validate_values(&input.values)?;
    let has_body = input.body.is_some();
    if let Some(body) = &input.body {
        validate_gzip(body)?;
    }
    let ts = (now / 1000) as u32;
    let body_hash = if has_body {
        md5(input.body.as_deref().unwrap())
    } else {
        md5(&[])
    };
    if let Some(entry) = who.iter_mut().find(|(k, _)| k == "ts") {
        entry.1 = ts.to_string();
    }
    let nonce = medusa_nonce();
    for offset in 0..1024i64 {
        let ticket = (now + offset).to_string();
        let mut query_parts: Vec<String> = Vec::new();
        let mut saw_ticket = false;
        for (key, value) in &who {
            if key == "_rticket" {
                saw_ticket = true;
                query_parts.push(format!(
                    "{}={}",
                    encode_component(key),
                    encode_component(&ticket)
                ));
            } else {
                query_parts.push(format!(
                    "{}={}",
                    encode_component(key),
                    encode_component(value)
                ));
            }
        }
        if !saw_ticket {
            query_parts.push(format!("_rticket={}", encode_component(&ticket)));
        }
        let query = query_parts.join("&");
        let query_hash = sm3(query.as_bytes());
        if branch(&query_hash, &body_hash, ts) != 12 {
            continue;
        }
        let f13 = hash_f13(&query_hash, &body_hash, ts)?;
        let mut url = parsed.as_str().to_string();
        url.push('?');
        url.push_str(&query);
        let mut headers = vec![
            ("x-khronos".to_string(), ts.to_string()),
            ("x-helios".to_string(), helios(ts)),
            (
                "x-medusa".to_string(),
                medusa(&query_hash, &f13, ts, &who, field21, nonce),
            ),
        ];
        if has_body {
            headers.push((
                "x-ss-stub".to_string(),
                body_hash.iter().map(|b| format!("{b:02X}")).collect(),
            ));
        }
        return Ok(PlaybackV5Signed { url, headers });
    }
    Err("Unable to select V5 playback signature branch within 1024 tickets".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn hex_decode(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    fn gzip(text: &str) -> Vec<u8> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(text.as_bytes()).unwrap();
        enc.finish().unwrap()
    }

    fn base_values() -> Vec<(String, String)> {
        vec![
            ("aid".into(), "8662".into()),
            ("app_name".into(), "novelread".into()),
            ("device_id".into(), "1234567890123456789".into()),
            ("iid".into(), "2234567890123456789".into()),
            ("cdid".into(), "synthetic-device".into()),
            ("version_name".into(), "7.4.3.32".into()),
            ("channel".into(), "vivo_8662_64".into()),
            ("os_version".into(), "12".into()),
            ("device_type".into(), "PGT-AN10".into()),
            ("_rticket".into(), "1".into()),
            ("text".into(), "中文 !*'()~ +&=%".into()),
            ("empty".into(), String::new()),
        ]
    }

    #[test]
    fn f13_vectors_match_all_timestamp_classes() {
        let text =
            include_str!("../../../../src/native/fixtures/playback-v5-vectors/signing-v5-f13.json");
        let rows: Vec<Value> = serde_json::from_str(text).unwrap();
        assert_eq!(rows.len(), 32);
        let mut classes = std::collections::HashSet::new();
        for row in &rows {
            let ts = row["ts"].as_u64().unwrap() as u32;
            classes.insert(ts & 31);
            let query = hex_decode(row["query"].as_str().unwrap());
            let body = hex_decode(row["body"].as_str().unwrap());
            let actual = hash_f13(&query, &body, ts).unwrap();
            assert_eq!(
                &actual[..16],
                &hex_decode(row["digest"].as_str().unwrap())[..],
                "f13 timestamp class"
            );
            assert_eq!(actual.len(), 20);
            assert_eq!(actual[16] & 0x24, 0x24);
        }
        assert_eq!(classes.len(), 32);
        let row = &rows[0];
        let mut wrong = hex_decode(row["query"].as_str().unwrap());
        let body = hex_decode(row["body"].as_str().unwrap());
        let ts = row["ts"].as_u64().unwrap() as u32;
        let mut rejected = false;
        for i in 0..=255u8 {
            wrong[0] = i;
            if branch(&wrong, &body, ts) == 12 {
                continue;
            }
            assert!(hash_f13(&wrong, &body, ts)
                .unwrap_err()
                .contains("Unsupported v5 hash branch"));
            rejected = true;
            break;
        }
        assert!(rejected);
    }

    #[test]
    fn carrier_vectors_match_all_timestamp_permutations() {
        let text = include_str!(
            "../../../../src/native/fixtures/playback-v5-vectors/signing-v5-carrier.json"
        );
        let rows: Vec<Value> = serde_json::from_str(text).unwrap();
        assert_eq!(rows.len(), 4);
        let mut perms = std::collections::HashSet::new();
        for row in &rows {
            let ts = row["ts"].as_u64().unwrap() as u32;
            perms.insert(ts & 3);
            let source = hex_decode(row["source"].as_str().unwrap());
            let before = source.clone();
            let key = hex_decode(row["key"].as_str().unwrap());
            let iv = hex_decode(row["iv"].as_str().unwrap());
            let actual = CarrierV5::new(&key, ts).encrypt(&source, &iv).unwrap();
            assert_eq!(actual, hex_decode(row["encrypted"].as_str().unwrap()));
            assert_eq!(source, before);
            assert_eq!(actual.len(), source.len() + 1);
        }
        assert_eq!(perms.len(), 4);
    }

    #[test]
    fn final_query_ticket_search_and_medusa_structure_bind_all_inputs() {
        let body = gzip(r#"{"mixed_video_id_map":{"1004":["123"]},"dr_scene":"player"}"#);
        let now = 1_800_000_000_000i64;
        for i in 0..32i64 {
            let now_i = now + i * 1000 + 999;
            let ts = (now_i / 1000) as u32;
            let signed = sign_playback_v5(&PlaybackV5Input {
                base: "https://example.test/model".into(),
                values: base_values(),
                body: Some(body.clone()),
                now_ms: Some(now_i),
                field21: None,
            })
            .unwrap();
            let (base, query) = signed.url.split_once('?').unwrap();
            assert_eq!(base, "https://example.test/model");
            let parsed = Url::parse(&signed.url).unwrap();
            let ticket: i64 = parsed
                .query_pairs()
                .find(|(k, _)| k == "_rticket")
                .unwrap()
                .1
                .parse()
                .unwrap();
            assert!(ticket >= now_i && ticket <= now_i + 1023);
            for previous in now_i..ticket {
                let candidate = query.replace(
                    &format!("_rticket={}", ticket),
                    &format!("_rticket={}", previous),
                );
                assert_ne!(branch(&sm3(candidate.as_bytes()), &md5(&body), ts), 12);
            }
            assert_eq!(branch(&sm3(query.as_bytes()), &md5(&body), ts), 12);
            assert!(query.contains("text=%E4%B8%AD%E6%96%87%20%21*%27%28%29~%20%2B%26%3D%25"));
            assert!(parsed.query_pairs().all(|(k, _)| k != "ts"));
            let headers = &signed.headers;
            assert_eq!(
                headers.iter().find(|(k, _)| k == "x-khronos").unwrap().1,
                ts.to_string()
            );
            assert_eq!(
                headers.iter().find(|(k, _)| k == "x-ss-stub").unwrap().1,
                md5(&body)
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<String>()
            );
            assert_eq!(headers.len(), 4);
            let medusa_bytes = base64::engine::general_purpose::STANDARD
                .decode(
                    headers
                        .iter()
                        .find(|(k, _)| k == "x-medusa")
                        .unwrap()
                        .1
                        .as_str(),
                )
                .unwrap();
            let mut prefix = medusa_bytes[..20].to_vec();
            let time = le32(ts);
            for at in 0..prefix.len() {
                prefix[at] ^= time[at & 3];
            }
            assert_eq!(u32::from_le_bytes(prefix[..4].try_into().unwrap()), 5);
            assert_eq!(&prefix[4..], &MAGIC);
        }
    }

    #[test]
    fn bodyless_and_field21_and_input_validation() {
        let now = 1_800_000_000_000i64;
        let bodyless = sign_playback_v5(&PlaybackV5Input {
            base: "https://example.test/model".into(),
            values: base_values(),
            body: None,
            now_ms: Some(now),
            field21: None,
        })
        .unwrap();
        let names: Vec<&str> = bodyless.headers.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, vec!["x-khronos", "x-helios", "x-medusa"]);
        let query = bodyless.url.split_once('?').unwrap().1;
        assert_eq!(
            branch(&sm3(query.as_bytes()), &md5(&[]), (now / 1000) as u32),
            12
        );
        let with312 = sign_playback_v5(&PlaybackV5Input {
            base: "https://example.test/model".into(),
            values: base_values(),
            body: None,
            now_ms: Some(now),
            field21: Some(312),
        })
        .unwrap();
        assert_ne!(with312.headers, bodyless.headers);
        let base = PlaybackV5Input {
            base: "https://example.test/model".into(),
            values: base_values(),
            body: None,
            now_ms: Some(now),
            field21: None,
        };
        for bad_base in [
            "http://example.test/model",
            "https://u:p@example.test/model",
            "https://example.test/model?x=1",
            "https://example.test/model#x",
            "https://example.test:444/model",
        ] {
            let mut input = base.clone();
            input.base = bad_base.into();
            assert!(sign_playback_v5(&input).is_err(), "{bad_base}");
        }
        let mut bad_values = base.clone();
        bad_values.values = vec![
            ("device_id".into(), "0".into()),
            ("iid".into(), "2".into()),
            ("cdid".into(), "c".into()),
            ("version_name".into(), "v".into()),
            ("channel".into(), "c".into()),
            ("os_version".into(), "12".into()),
            ("device_type".into(), "t".into()),
        ];
        assert!(sign_playback_v5(&bad_values).is_err());
        let mut bad_body = base.clone();
        bad_body.body = Some(b"{}".to_vec());
        assert!(sign_playback_v5(&bad_body).is_err());
        let mut bad_now = base.clone();
        bad_now.now_ms = Some(-1);
        assert!(sign_playback_v5(&bad_now).is_err());
    }
}
